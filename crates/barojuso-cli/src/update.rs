//! 주소DB 월별 갱신·검증·안전 교체·되돌리기 공통 엔진 (CLI·GUI 공용).
//!
//! 1. 폴더 검증과 `[자료건수]…txt` 파싱 (건수 불일치 시 실패, 파일 부재·파싱 실패는 `force`일 때만 진행)
//! 2. 새 DB 적재·색인 및 실제 건수 대조
//! 3. 기준일 역행 경고 및 이전 DB 대비 건물 추가·폐지·변경, 사용자 사전 영향 미리 보기
//! 4. 대상 캐시와 같은 폴더의 임시 파일에 v4 캐시 기록 → 다시 로드해 체크섬·건수 검증
//! 5. 기존 캐시를 `<캐시>.prev`에 보관한 뒤 원자적으로 교체(실패 시 기존 캐시 복원).
//!    그 전 백업은 `<캐시>.prev2`로 한 세대 더 남긴다.
//! 6. 백업을 다시 로드해 검증한 뒤 한 번에 되돌리기

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use barojuso_core::{
    AddressChange, AddressDb, CacheMeta, CountVerification, DbDiff, ManifestLoad, Stats,
    is_older_base_date, load_manifest_from_dir, verify_counts,
};

use crate::dict::{self, DictImpact, UserDict};
use crate::history_file;

static SWAP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 보관하는 백업 세대 수 (`.prev`, `.prev2`).
pub const BACKUP_GENERATIONS: u8 = 2;

/// 기존 캐시 백업 파일 경로 (`<캐시>.prev`).
pub fn backup_path_for(cache_path: &Path) -> PathBuf {
    backup_path_generation(cache_path, 1)
}

/// `generation`번째 백업 파일 경로. 1은 `<캐시>.prev`(가장 최근), 2는 `<캐시>.prev2`.
pub fn backup_path_generation(cache_path: &Path, generation: u8) -> PathBuf {
    let mut os = cache_path.as_os_str().to_os_string();
    if generation <= 1 {
        os.push(".prev");
    } else {
        os.push(format!(".prev{generation}"));
    }
    PathBuf::from(os)
}

/// 사용자가 DB 검증·빌드를 취소했음을 나타내는 오류. `anyhow::Error::is::<Cancelled>()`로 구분한다.
#[derive(Debug)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DB 검증·빌드를 취소했습니다")
    }
}

impl std::error::Error for Cancelled {}

/// 백업 캐시 요약 정보 (헤더만 빠르게 읽어 확인).
#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub meta: CacheMeta,
}

/// 백업 파일(`<캐시>.prev`)이 존재하고 헤더가 유효하면 정보를 돌려준다.
pub fn inspect_backup(cache_path: &Path) -> Option<BackupInfo> {
    let path = backup_path_for(cache_path);
    let file_meta = fs::metadata(&path).ok()?;
    if !file_meta.is_file() {
        return None;
    }
    let meta = AddressDb::read_cache_meta(&path).ok()?;
    Some(BackupInfo { meta })
}

/// 입력 폴더 경로가 실제로 존재하는 디렉터리인지 검증하고 정규화된 경로를 돌려준다.
///
/// 이 경로는 읽기 전용으로 주소DB 파일만 읽는 데 쓰이며, 캐시 쓰기 대상에는 쓰이지 않는다.
pub fn validate_source_dir(dir: &Path) -> Result<PathBuf> {
    let raw = dir.to_string_lossy();
    if raw.trim().is_empty() {
        bail!("주소DB 폴더 경로를 입력해 주세요");
    }
    if raw.contains('\0') {
        bail!("폴더 경로에 사용할 수 없는 문자가 들어 있습니다");
    }
    let meta =
        fs::metadata(dir).with_context(|| format!("폴더를 찾을 수 없습니다: {}", dir.display()))?;
    if !meta.is_dir() {
        bail!(
            "파일이 아니라 주소DB 폴더 경로를 지정해 주세요: {}",
            dir.display()
        );
    }
    fs::canonicalize(dir)
        .with_context(|| format!("폴더 경로를 확인하지 못했습니다: {}", dir.display()))
}

/// 임시 파일 작성과 재로드 검증까지 끝낸 갱신 준비 결과.
///
/// [`StagedUpdate::commit`]을 부르지 않고 버리면 임시 캐시 파일이 자동으로 지워진다.
pub struct StagedUpdate {
    tmp_path: PathBuf,
    target_cache: PathBuf,
    committed: bool,
    /// 재로드·체크섬·건수 검증을 통과한 새 DB. [`StagedUpdate::release_memory`] 뒤에는 `None`이며
    /// 교체할 때 임시 캐시에서 다시 읽는다.
    verified_db: Option<AddressDb>,
    /// 검증을 통과한 새 DB의 건수
    pub stats: Stats,
    /// 새 캐시 헤더 메타데이터
    pub meta: CacheMeta,
    /// 새 캐시 파일 크기 (바이트)
    pub file_size: u64,
    /// 경고 문구 (자료건수 부재·파싱 실패 강제 진행, 기준일 역행 등)
    pub warnings: Vec<String>,
    /// 자료건수 대조 결과 (`[자료건수]` 파일이 정상 파싱된 경우)
    pub verification: Option<CountVerification>,
    /// 이전 DB 대비 건물 추가·폐지·변경 영향 요약
    pub diff: Option<DbDiff>,
    /// 사용자 사전 영향 요약
    pub dict_impact: Option<DictImpact>,
    /// 이번 교체로 쓰이지 않게 되는 도로명주소. 교체할 때 옛 주소 기록 파일에 더한다.
    pub address_changes: Vec<AddressChange>,
    pub load_secs: f64,
    pub index_secs: f64,
    pub save_secs: f64,
    pub verify_secs: f64,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

/// 새 주소DB 폴더를 적재·검증하고 임시 파일에 v4 캐시를 기록·재로드 검증까지 마친다.
///
/// 쓰기는 반드시 `target_cache`가 있는 폴더의 임시 파일에만 수행한다.
/// - `[자료건수]` 파일의 건수가 하나라도 다르면 항상 실패한다.
/// - `[자료건수]` 파일이 없거나 형식을 못 읽으면 경고하며 `force == true`일 때만 진행한다.
pub fn prepare_update(
    source_dir: &Path,
    target_cache: &Path,
    current_db: Option<&AddressDb>,
    user_dict: Option<&UserDict>,
    force: bool,
    on_progress: impl FnMut(&str, u8),
) -> Result<StagedUpdate> {
    let never = AtomicBool::new(false);
    prepare_update_cancellable(
        source_dir,
        target_cache,
        current_db,
        user_dict,
        force,
        &never,
        on_progress,
    )
}

/// [`prepare_update`]와 같고, `cancel`이 켜지면 다음 단계로 넘어가기 전에 멈추고
/// [`Cancelled`] 오류를 돌려준다. 그때까지 쓴 임시 캐시 파일은 지운다.
pub fn prepare_update_cancellable(
    source_dir: &Path,
    target_cache: &Path,
    current_db: Option<&AddressDb>,
    user_dict: Option<&UserDict>,
    force: bool,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&str, u8),
) -> Result<StagedUpdate> {
    let check_cancel = || -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        Ok(())
    };
    on_progress("폴더와 자료건수 파일 확인 중", 5);
    let canon_dir = validate_source_dir(source_dir)?;

    let mut warnings: Vec<String> = Vec::new();
    let manifest = match load_manifest_from_dir(&canon_dir).with_context(|| {
        format!(
            "자료건수 파일을 확인하지 못했습니다: {}",
            canon_dir.display()
        )
    })? {
        ManifestLoad::Loaded(m) => Some(m),
        ManifestLoad::Missing => {
            let msg = "폴더에 [자료건수] 파일이 없어 건수 검증을 할 수 없으며 기준일을 '알 수 없음'으로 둡니다.";
            if !force {
                bail!(
                    "{msg} 강제 옵션(--force)을 지정했을 때만 자료건수 파일 없이 진행할 수 있습니다"
                );
            }
            warnings.push(format!("경고: {msg}"));
            None
        }
        ManifestLoad::Unparseable { path, reason } => {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let msg = format!(
                "자료건수 파일({name}) 형식을 읽지 못해 기준일을 '알 수 없음'으로 둡니다: {reason}"
            );
            if !force {
                bail!(
                    "{msg}. 강제 옵션(--force)을 지정했을 때만 건수 검증 없이 진행할 수 있습니다"
                );
            }
            warnings.push(format!("경고: {msg}"));
            None
        }
    };

    check_cancel()?;
    on_progress("새 주소DB 원본 파일 적재 중", 15);
    let t_load = Instant::now();
    let (mut new_db, load_report) = AddressDb::load_dir_with_report(&canon_dir)
        .with_context(|| format!("주소DB를 읽지 못했습니다: {}", canon_dir.display()))?;
    let load_secs = t_load.elapsed().as_secs_f64();

    if new_db.stats().road_addresses == 0 {
        bail!(
            "폴더에서 도로명주소 데이터를 찾지 못했습니다: {}",
            canon_dir.display()
        );
    }

    // 자료건수 파일이 정상이면 기준일을 기록하고, 없거나 못 읽었으면 기준일을 알 수 없음으로 둔다.
    let base_date = manifest.as_ref().and_then(|m| m.base_date.clone());
    new_db.set_base_date(base_date.clone());
    if manifest.is_some() && base_date.is_none() {
        warnings.push(
            "경고: 자료건수 파일에서 기준일을 찾지 못해 기준일을 '알 수 없음'으로 둡니다."
                .to_owned(),
        );
    }

    check_cancel()?;
    on_progress("검색 색인 구축 중", 45);
    let t_index = Instant::now();
    new_db.build_index();
    let index_secs = t_index.elapsed().as_secs_f64();

    check_cancel()?;
    on_progress("자료건수 대조 중", 60);
    let verification = if let Some(ref m) = manifest {
        let ver = verify_counts(&new_db, m, Some(&load_report));
        if !ver.is_ok() {
            let details = ver.mismatch_lines().join("\n  ");
            bail!(
                "자료건수 검증에 실패했습니다 ({}개 항목 불일치):\n  {details}",
                ver.mismatches.len()
            );
        }
        Some(ver)
    } else {
        None
    };

    if let Some(cur) = current_db {
        if is_older_base_date(cur.base_date(), new_db.base_date()) {
            warnings.push(format!(
                "경고: 새 DB 기준일({})이 현재 DB 기준일({})보다 오래되었습니다.",
                new_db.meta().base_date_label(),
                cur.meta().base_date_label()
            ));
        }
    }

    check_cancel()?;
    on_progress("갱신 영향 미리 보기 계산 중", 70);
    let diff = current_db.map(|cur| cur.diff(&new_db));
    let address_changes = current_db
        .map(|cur| cur.address_changes(&new_db))
        .unwrap_or_default();
    let dict_impact = user_dict.map(|d| dict::inspect_impact(current_db, &new_db, d));

    check_cancel()?;
    on_progress("임시 파일에 캐시 v4 기록 중", 80);
    if let Some(parent) = target_cache.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("캐시 폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    let tmp_path = unique_sibling(target_cache, "tmp");
    let expected_stats = new_db.stats();

    let t_save = Instant::now();
    let written_meta = match new_db.write_cache_file(&tmp_path) {
        Ok(m) => m,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "임시 캐시 파일을 저장하지 못했습니다: {}",
                    tmp_path.display()
                )
            });
        }
    };
    let save_secs = t_save.elapsed().as_secs_f64();
    let file_size = fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);

    // 원본 적재 메모리를 먼저 해제해 재로드 시 메모리 피크를 줄인다.
    drop(new_db);
    if let Err(err) = check_cancel() {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    on_progress("임시 캐시 다시 로드 및 체크섬·건수 검증 중", 92);
    let t_verify = Instant::now();
    let verified_db = match AddressDb::load_cache(&tmp_path) {
        Ok(db) => db,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).context("임시 캐시 재로드 검증에 실패했습니다");
        }
    };
    let verify_secs = t_verify.elapsed().as_secs_f64();

    if verified_db.stats() != expected_stats {
        let _ = fs::remove_file(&tmp_path);
        bail!(
            "임시 캐시 재로드 건수가 적재 건수와 다릅니다 (적재: {:?}, 재로드: {:?})",
            expected_stats,
            verified_db.stats()
        );
    }
    if let Some(ref m) = manifest {
        let reload_ver = verify_counts(&verified_db, m, None);
        if !reload_ver.is_ok() {
            let _ = fs::remove_file(&tmp_path);
            bail!(
                "임시 캐시 재로드 후 자료건수 검증에 실패했습니다:\n  {}",
                reload_ver.mismatch_lines().join("\n  ")
            );
        }
    }

    if let Err(err) = check_cancel() {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    on_progress("검증 완료 — 교체 준비됨", 100);
    Ok(StagedUpdate {
        tmp_path,
        target_cache: target_cache.to_path_buf(),
        committed: false,
        stats: verified_db.stats(),
        verified_db: Some(verified_db),
        meta: written_meta,
        file_size,
        warnings,
        verification,
        diff,
        dict_impact,
        address_changes,
        load_secs,
        index_secs,
        save_secs,
        verify_secs,
    })
}

impl StagedUpdate {
    /// 검증한 새 DB를 메모리에서 내려놓는다. 미리 보기를 띄워 두고 사용자의 교체 결정을 기다리는 동안
    /// 새 DB(전국 기준 1GB 이상)를 들고 있지 않게 한다. 교체할 때 임시 캐시를 다시 읽어 검증한다.
    pub fn release_memory(&mut self) {
        self.verified_db = None;
    }

    /// 검증된 임시 캐시를 본 캐시 위치로 교체한다.
    ///
    /// 기존 캐시가 있으면 먼저 `<캐시>.prev`로 보관한 뒤 교체하며(그 전 백업은 `<캐시>.prev2`로 옮긴다),
    /// 마지막 이름 바꾸기에 실패하면 기존 캐시와 이전 백업을 원래대로 복원한다.
    ///
    /// 교체한 뒤 이번에 바뀐 옛 도로명주소를 기록 파일([`history_file`])에 더하고, 쌓인 기록을 새 DB에 붙인다.
    /// 기록 파일을 저장하지 못해도 교체는 이미 끝났으므로 표준 오류에 알리기만 한다.
    pub fn commit(mut self) -> Result<(AddressDb, Option<PathBuf>)> {
        let mut new_db = match self.verified_db.take() {
            Some(db) => db,
            None => self.reload_verified()?,
        };
        let backup_path = backup_path_for(&self.target_cache);
        let had_existing = self.target_cache.exists();

        let backup_created = if had_existing {
            let old_backup_stash = if backup_path.exists() {
                let stash = unique_sibling(&backup_path, "old");
                fs::rename(&backup_path, &stash).with_context(|| {
                    format!(
                        "이전 백업 파일을 옮기지 못했습니다: {}",
                        backup_path.display()
                    )
                })?;
                Some(stash)
            } else {
                None
            };

            if let Err(err) = fs::rename(&self.target_cache, &backup_path) {
                if let Some(stash) = old_backup_stash {
                    let _ = fs::rename(&stash, &backup_path);
                }
                return Err(err).with_context(|| {
                    format!(
                        "기존 캐시를 백업하지 못했습니다: {} → {}",
                        self.target_cache.display(),
                        backup_path.display()
                    )
                });
            }

            if let Err(err) = fs::rename(&self.tmp_path, &self.target_cache) {
                // 교체 실패 시 기존 캐시와 이전 백업을 복원한다.
                let _ = fs::rename(&backup_path, &self.target_cache);
                if let Some(stash) = old_backup_stash {
                    let _ = fs::rename(&stash, &backup_path);
                }
                return Err(err).with_context(|| {
                    format!(
                        "새 캐시로 교체하지 못했습니다 (기존 캐시는 복원됨): {}",
                        self.target_cache.display()
                    )
                });
            }

            // 이전 백업은 한 세대 뒤(`.prev2`)로 남긴다. 옮기지 못하면 지운다.
            if let Some(stash) = old_backup_stash {
                let older = backup_path_generation(&self.target_cache, 2);
                if fs::rename(&stash, &older).is_err() {
                    let _ = fs::remove_file(&stash);
                }
            }
            Some(backup_path)
        } else {
            fs::rename(&self.tmp_path, &self.target_cache).with_context(|| {
                format!(
                    "새 캐시 파일을 배치하지 못했습니다: {}",
                    self.target_cache.display()
                )
            })?;
            None
        };

        self.committed = true;
        match history_file::append(&self.target_cache, &self.address_changes) {
            Ok(history) => {
                if !history.is_empty() {
                    new_db.set_history(history);
                }
            }
            Err(err) => eprintln!("경고: 옛 주소 기록을 더하지 못했습니다: {err:#}"),
        }
        Ok((new_db, backup_created))
    }

    /// 메모리에서 내려놓은 새 DB를 임시 캐시에서 다시 읽고, 검증 때와 같은 내용인지 확인한다.
    fn reload_verified(&self) -> Result<AddressDb> {
        let db = AddressDb::load_cache(&self.tmp_path).with_context(|| {
            format!(
                "검증해 둔 임시 캐시를 다시 읽지 못했습니다. 검증을 다시 실행해 주세요: {}",
                self.tmp_path.display()
            )
        })?;
        if db.stats() != self.stats || db.meta().body_checksum != self.meta.body_checksum {
            bail!("검증한 뒤 임시 캐시가 바뀌었습니다. 검증을 다시 실행해 주세요");
        }
        Ok(db)
    }
}

/// `<캐시>.prev` 백업을 재로드·체크섬 검증한 뒤 현재 캐시와 맞바꿔 되돌린다.
///
/// 되돌린 뒤에도 직전 캐시가 `.prev`에 남으므로 필요하면 다시 앞으로 돌릴 수 있다.
pub fn rollback_cache(target_cache: &Path) -> Result<(AddressDb, PathBuf)> {
    rollback_cache_generation(target_cache, 1)
}

/// `generation`번째 백업(1: `.prev`, 2: `.prev2`)을 검증한 뒤 현재 캐시와 맞바꿔 되돌린다.
/// 현재 캐시는 그 백업 자리에 남는다.
pub fn rollback_cache_generation(
    target_cache: &Path,
    generation: u8,
) -> Result<(AddressDb, PathBuf)> {
    if generation == 0 || generation > BACKUP_GENERATIONS {
        bail!("백업 세대는 1부터 {BACKUP_GENERATIONS}까지 지정할 수 있습니다");
    }
    let backup_path = backup_path_generation(target_cache, generation);
    if !backup_path.is_file() {
        bail!(
            "되돌릴 이전 캐시 백업 파일이 없습니다: {}",
            backup_path.display()
        );
    }

    // 백업 파일이 손상되지 않았는지 전체 로드·체크섬 검증을 먼저 마친다.
    let mut restored_db = AddressDb::load_cache(&backup_path).with_context(|| {
        format!(
            "백업 캐시 검증에 실패해 되돌릴 수 없습니다: {}",
            backup_path.display()
        )
    })?;

    if target_cache.exists() {
        let stash = unique_sibling(target_cache, "rollback");
        fs::rename(target_cache, &stash).with_context(|| {
            format!(
                "현재 캐시를 임시 위치로 옮기지 못했습니다: {}",
                target_cache.display()
            )
        })?;
        if let Err(err) = fs::rename(&backup_path, target_cache) {
            let _ = fs::rename(&stash, target_cache);
            return Err(err).with_context(|| {
                format!(
                    "백업 캐시를 복원하지 못했습니다 (현재 캐시 유지됨): {}",
                    target_cache.display()
                )
            });
        }
        // 직전 캐시를 새 백업(`.prev`)으로 남긴다. 실패해도 복원 자체는 완료되었다.
        let _ = fs::rename(&stash, &backup_path);
    } else {
        fs::rename(&backup_path, target_cache).with_context(|| {
            format!(
                "백업 캐시를 복원하지 못했습니다: {}",
                target_cache.display()
            )
        })?;
    }

    history_file::attach(&mut restored_db, target_cache);
    Ok((restored_db, backup_path))
}

/// Unix 초(UTC)를 외부 의존성 없이 `YYYY-MM-DD HH:MM:SS UTC` 문자열로 바꾼다.
pub fn format_unix_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Howard Hinnant civil_from_days (1970-01-01 기준)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02} UTC")
}

fn unique_sibling(path: &Path, tag: &str) -> PathBuf {
    let seq = SWAP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".{tag}.{}.{seq}", std::process::id()));
    PathBuf::from(os)
}

/// 주소DB 폴더를 찾아볼 때 내려갈 하위 폴더 깊이 (시작 폴더 = 0).
const SCAN_MAX_DEPTH: usize = 2;
/// 주소DB 폴더를 찾을 때 열어 볼 폴더 수 상한.
const SCAN_MAX_DIRS: usize = 4000;
/// 돌려줄 후보 수 상한.
const SCAN_MAX_RESULTS: usize = 20;

/// 이 PC에서 찾은 주소DB 폴더 후보.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FoundSources {
    /// 압축을 풀어 둔 주소DB 폴더
    pub dirs: Vec<PathBuf>,
    /// 아직 풀지 않은 주소DB 압축 파일 (이름에 `주소`가 들어간 `.zip`)
    pub zips: Vec<PathBuf>,
}

/// 폴더가 주소DB를 담고 있는지: `[자료건수]` 파일이나 `주소_*.txt` 파일이 있으면 주소DB 폴더로 본다.
fn looks_like_address_db(names: &[String]) -> bool {
    names.iter().any(|n| {
        n.starts_with("[자료건수]")
            || (n.starts_with("주소_") && n.to_ascii_lowercase().ends_with(".txt"))
    })
}

/// 첫 설정 화면에서 보여 줄 주소DB 폴더 후보를 찾는다.
///
/// 다운로드·바탕 화면·문서처럼 사용자가 내려받은 파일을 둘 만한 폴더(`roots`)에서
/// 하위 [`SCAN_MAX_DEPTH`]단계까지만 살펴보며, 파일 내용은 읽지 않고 이름만 본다.
pub fn find_address_db_sources(roots: &[PathBuf]) -> FoundSources {
    let mut found = FoundSources::default();
    let mut visited = 0usize;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
        roots.iter().map(|r| (r.clone(), 0)).collect();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    while let Some((dir, depth)) = queue.pop_front() {
        if visited >= SCAN_MAX_DIRS || found.dirs.len() >= SCAN_MAX_RESULTS {
            break;
        }
        let key = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen.insert(key) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        visited += 1;
        let mut names = Vec::new();
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if !name.starts_with('.') {
                    subdirs.push(entry.path());
                }
            } else if ft.is_file() {
                if name.to_ascii_lowercase().ends_with(".zip")
                    && name.contains("주소")
                    && found.zips.len() < SCAN_MAX_RESULTS
                {
                    found.zips.push(entry.path());
                }
                names.push(name);
            }
        }
        if looks_like_address_db(&names) {
            found.dirs.push(dir);
            continue;
        }
        if depth < SCAN_MAX_DEPTH {
            subdirs.sort();
            queue.extend(subdirs.into_iter().map(|d| (d, depth + 1)));
        }
    }
    found
}

/// 이 PC에서 주소DB를 찾아볼 기본 폴더들 (있는 것만).
pub fn default_source_roots(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut roots = Vec::new();
    if let Some(home) = home {
        for sub in [
            "Downloads",
            "Desktop",
            "Documents",
            "OneDrive/Desktop",
            "OneDrive/바탕 화면",
            "OneDrive/Documents",
            "OneDrive/문서",
        ] {
            roots.push(home.join(sub));
        }
    }
    if let Some(dir) = exe_dir {
        roots.push(dir.to_path_buf());
    }
    roots.retain(|p| p.is_dir());
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::DictEntry;

    fn write_fixture_dir(
        dir: &Path,
        base_date_kr: Option<&str>,
        road_codes: &str,
        addrs: &str,
        jibuns: &str,
        extras: &str,
        manifest: Option<&str>,
    ) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("road_code.txt"), road_codes).unwrap();
        fs::write(dir.join("address.txt"), addrs).unwrap();
        fs::write(dir.join("jibun.txt"), jibuns).unwrap();
        fs::write(dir.join("extra.txt"), extras).unwrap();
        if let Some(m) = manifest {
            let fname = match base_date_kr {
                Some(d) => format!("[자료건수]주소DB({d} 기준).txt"),
                None => "[자료건수]주소DB.txt".to_owned(),
            };
            fs::write(dir.join(fname), m).unwrap();
        }
    }

    fn make_two_month_fixtures(root: &Path) -> (PathBuf, PathBuf) {
        // 이전 달 (2026-10-31): 가상특별시 2건, 누리도 1건 (총 3건)
        let prev = root.join("month_prev");
        let prev_roads = "\
910001000001|은하로|Eunha-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
920001000001|들꽃로|Deulkkot-ro|01|누리도|Nuri-do|누리군|Nuri-gun|새솔읍|Saesol-eup|0|250|0||||\n";
        let prev_addrs = "\
9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
9100010100100020000000001|910001000001|01|0|20|0|91002||||1\n\
9200025000100010000000001|920001000001|01|0|5|0|92001||||0\n";
        let prev_jibuns = "\
9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|1|1\n\
9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n\
9200025000100010000000001|1|9200025021|누리도|누리군|새솔읍|초록리|0|50|0|1\n";
        let prev_extras = "\
9100010100100010000000001|9100051000|별빛1동|91001|||구빌딩|구빌딩|0\n\
9100010100100020000000001|9100051000|별빛1동|91002|||별빛파크|별빛파크|1\n\
9200025000100010000000001|9200025000|새솔읍|92001||||새솔회관|0\n";
        let prev_manifest = "\
2026년 10월 31일 기준 주소DB 데이터를 다음과 같이 제공합니다.
-------------------
1.도로명코드
전체분 : 2
-------------------
2. 주소
전체분 : 3
가상 : 2
누리 : 1
-------------------
3. 지번
전체분 : 3
가상 : 2
누리 : 1
-------------------
4. 부가정보
전체분 : 3
가상 : 2
누리 : 1
";
        write_fixture_dir(
            &prev,
            Some("2026년 10월 31일"),
            prev_roads,
            prev_addrs,
            prev_jibuns,
            prev_extras,
            Some(prev_manifest),
        );

        // 다음 달 (2026-11-30):
        // - 9100010100100010000000001: 건물명 변경 (구빌딩 → 신빌딩)
        // - 9100010100100020000000001: 폐지 (변경사유코드 63)
        // - 9100010100100030000000001: 신규 추가 (은하로 30)
        // - 9200025000100010000000001: 누리도 건물 삭제(미수록)
        // - 9200025000100020000000001: 누리도 신규 추가 (들꽃로 7)
        let next = root.join("month_next");
        let next_addrs = "\
9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
9100010100100020000000001|910001000001|01|0|20|0|91002|63|20261115||1\n\
9100010100100030000000001|910001000001|01|0|30|0|91003||||0\n\
9200025000100020000000001|920001000001|01|0|7|0|92002||||0\n";
        let next_jibuns = "\
9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|1|1\n\
9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n\
9100010100100030000000001|1|9100010100|가상특별시|가상구|별빛동||0|30|0|1\n\
9200025000100020000000001|1|9200025021|누리도|누리군|새솔읍|초록리|0|52|0|1\n";
        let next_extras = "\
9100010100100010000000001|9100051000|별빛1동|91001|||신빌딩|신빌딩|0\n\
9100010100100020000000001|9100051000|별빛1동|91002|||별빛파크|별빛파크|1\n\
9100010100100030000000001|9100051000|별빛1동|91003||||별빛도서관|0\n\
9200025000100020000000001|9200025000|새솔읍|92002||||새솔도서관|0\n";
        let next_manifest = "\
2026년 11월 30일 기준 주소DB 데이터를 다음과 같이 제공합니다.
-------------------
1.도로명코드
전체분 : 2
-------------------
2. 주소
전체분 : 4
가상 : 3
누리 : 1
-------------------
3. 지번
전체분 : 4
가상 : 3
누리 : 1
-------------------
4. 부가정보
전체분 : 4
가상 : 3
누리 : 1
";
        write_fixture_dir(
            &next,
            Some("2026년 11월 30일"),
            prev_roads,
            next_addrs,
            next_jibuns,
            next_extras,
            Some(next_manifest),
        );
        (prev, next)
    }

    #[test]
    fn monthly_update_preview_swap_downgrade_warning_and_rollback() {
        let root = std::env::temp_dir().join(format!(
            "barojuso-update-test-{}-{}",
            std::process::id(),
            SWAP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let (prev_dir, next_dir) = make_two_month_fixtures(&root);
        let cache_path = root.join("barojuso.idx");

        // 1. 이전 달 DB로 초기 캐시 v4 생성
        let staged_prev =
            prepare_update(&prev_dir, &cache_path, None, None, false, |_, _| {}).unwrap();
        assert_eq!(staged_prev.meta.base_date.as_deref(), Some("2026-10-31"));
        assert!(staged_prev.warnings.is_empty());
        let (prev_db, backup) = staged_prev.commit().unwrap();
        assert!(backup.is_none());
        assert!(cache_path.is_file());

        // 사용자 사전 3건: 유지 1건(변경), 폐지 1건, 미수록 1건
        let mut dict = UserDict::in_memory();
        dict.upsert(DictEntry {
            pattern: "가상구 본사".to_owned(),
            mgmt_no: "9100010100100010000000001".to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: "유지".to_owned(),
        })
        .unwrap();
        dict.upsert(DictEntry {
            pattern: "가상구 별빛파크".to_owned(),
            mgmt_no: "9100010100100020000000001".to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: "폐지 예정".to_owned(),
        })
        .unwrap();
        dict.upsert(DictEntry {
            pattern: "누리군 옛 회관".to_owned(),
            mgmt_no: "9200025000100010000000001".to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: "삭제 예정".to_owned(),
        })
        .unwrap();

        // 2. 다음 달 DB 갱신 미리 보기 확인
        let staged_next = prepare_update(
            &next_dir,
            &cache_path,
            Some(&prev_db),
            Some(&dict),
            false,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(staged_next.meta.base_date.as_deref(), Some("2026-11-30"));
        assert!(staged_next.warnings.is_empty());

        let diff = staged_next.diff.as_ref().expect("diff");
        assert_eq!(diff.old_total, 3);
        assert_eq!(diff.new_total, 3);
        assert_eq!(diff.added, 2); // 은하로 30, 들꽃로 7
        assert_eq!(diff.abolished, 2); // 별빛파크(63), 새솔회관(삭제)
        assert_eq!(diff.changed, 1); // 구빌딩 → 신빌딩
        assert_eq!(diff.unchanged, 0);
        assert_eq!(diff.by_sido.len(), 2);
        let gasang = diff
            .by_sido
            .iter()
            .find(|s| s.sido == "가상특별시")
            .unwrap();
        assert_eq!((gasang.added, gasang.abolished, gasang.changed), (1, 1, 1));
        let nuri = diff.by_sido.iter().find(|s| s.sido == "누리도").unwrap();
        assert_eq!((nuri.added, nuri.abolished, nuri.changed), (1, 1, 0));

        let dimp = staged_next.dict_impact.as_ref().expect("dict_impact");
        assert_eq!(dimp.total_entries, 3);
        assert_eq!(dimp.active_in_new, 1);
        assert_eq!(dimp.abolished_in_new, 1);
        assert_eq!(dimp.missing_in_new, 1);
        assert_eq!(dimp.newly_broken, 2);
        assert_eq!(dimp.broken.len(), 2);
        // 폐지·삭제된 두 건물의 옛 도로명주소를 기억한다(건물명만 바뀐 건물은 넣지 않는다).
        assert_eq!(staged_next.address_changes.len(), 2);

        // 3. 안전 교체 + .prev 백업 생성 확인
        let (next_db, backup) = staged_next.commit().unwrap();
        let backup_path = backup.expect("backup created");
        assert_eq!(backup_path, backup_path_for(&cache_path));
        assert_eq!(next_db.base_date(), Some("2026-11-30"));
        assert!(next_db.search("가상구 은하로 30").best().is_some());
        assert!(history_file::path_for(&cache_path).is_file());
        assert_eq!(next_db.history().len(), 2);

        let binfo = inspect_backup(&cache_path).expect("backup info");
        assert_eq!(binfo.meta.base_date.as_deref(), Some("2026-10-31"));

        // 4. 오래된 기준일(2026-10-31)로 교체 시도 시 경고 생성 확인
        let downgrade = prepare_update(
            &prev_dir,
            &cache_path,
            Some(&next_db),
            None,
            false,
            |_, _| {},
        )
        .unwrap();
        assert!(
            downgrade
                .warnings
                .iter()
                .any(|w| w.contains("오래되었습니다")),
            "{:?}",
            downgrade.warnings
        );
        // 커밋하지 않고 버리면 임시 파일이 지워지고 현재 캐시는 2026-11-30 그대로여야 한다.
        let tmp_check = downgrade.tmp_path.clone();
        drop(downgrade);
        assert!(!tmp_check.exists());
        assert_eq!(
            AddressDb::read_cache_meta(&cache_path)
                .unwrap()
                .base_date
                .as_deref(),
            Some("2026-11-30")
        );

        // 5. 한 번의 명령으로 이전 DB(2026-10-31)로 되돌리기
        let (rolled, _) = rollback_cache(&cache_path).unwrap();
        assert_eq!(rolled.base_date(), Some("2026-10-31"));
        assert_eq!(rolled.history().len(), 2);
        assert!(rolled.search("가상구 은하로 30").best().is_none());
        assert!(rolled.search("누리군 들꽃로 5").best().is_some());
        // 되돌린 뒤 .prev에는 직전 2026-11-30 캐시가 남아 있어야 한다.
        assert_eq!(
            inspect_backup(&cache_path)
                .unwrap()
                .meta
                .base_date
                .as_deref(),
            Some("2026-11-30")
        );

        // 6. 백업 파일이 손상되었으면 되돌리기가 거절되고 현재 캐시(2026-10-31)가 그대로 유지되어야 한다.
        let bp = backup_path_for(&cache_path);
        let mut bad_backup = fs::read(&bp).unwrap();
        let last = bad_backup.len() - 16;
        bad_backup[last] ^= 0xFF;
        fs::write(&bp, &bad_backup).unwrap();
        assert!(rollback_cache(&cache_path).is_err());
        assert_eq!(
            AddressDb::load_cache(&cache_path).unwrap().base_date(),
            Some("2026-10-31")
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// `root` 안에 남은 캐시 관련 파일 이름(`barojuso.idx`로 시작) 목록
    fn cache_files(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("barojuso.idx"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn cancel_released_staging_and_two_backup_generations() {
        let root = std::env::temp_dir().join(format!(
            "barojuso-update-gen-{}-{}",
            std::process::id(),
            SWAP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let (prev_dir, next_dir) = make_two_month_fixtures(&root);
        let cache_path = root.join("barojuso.idx");

        // 1. 시작 전에 취소하면 아무 파일도 만들지 않는다.
        let cancelled = AtomicBool::new(true);
        let err = prepare_update_cancellable(
            &prev_dir,
            &cache_path,
            None,
            None,
            false,
            &cancelled,
            |_, _| {},
        )
        .err()
        .expect("cancelled");
        assert!(err.is::<Cancelled>());
        assert!(cache_files(&root).is_empty());

        // 임시 캐시를 쓰는 단계에서 취소하면 쓴 임시 파일을 지우고 멈춘다.
        let cancel = AtomicBool::new(false);
        let err = prepare_update_cancellable(
            &prev_dir,
            &cache_path,
            None,
            None,
            false,
            &cancel,
            |_, pct| {
                if pct >= 80 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .err()
        .expect("cancelled");
        assert!(err.is::<Cancelled>());
        assert!(cache_files(&root).is_empty(), "{:?}", cache_files(&root));

        // 2. 새 DB를 메모리에서 내려놓은 뒤에도 교체할 수 있다(임시 캐시를 다시 읽는다).
        // 기준일이 없는 세 번째 DB는 자료건수 파일을 뺀 사본으로 만든다.
        let unknown_dir = root.join("month_unknown");
        fs::create_dir_all(&unknown_dir).unwrap();
        for entry in fs::read_dir(&prev_dir).unwrap() {
            let p = entry.unwrap().path();
            let name = p.file_name().unwrap().to_owned();
            if !name.to_string_lossy().contains("자료건수") {
                fs::copy(&p, unknown_dir.join(name)).unwrap();
            }
        }
        let mut current: Option<AddressDb> = None;
        for (dir, force) in [(&prev_dir, false), (&next_dir, false), (&unknown_dir, true)] {
            let mut staged =
                prepare_update(dir, &cache_path, current.as_ref(), None, force, |_, _| {}).unwrap();
            staged.release_memory();
            let (db, _) = staged.commit().unwrap();
            current = Some(db);
        }
        let base_of = |p: &Path| AddressDb::read_cache_meta(p).unwrap().base_date;
        assert_eq!(base_of(&cache_path), None);
        assert_eq!(
            base_of(&backup_path_generation(&cache_path, 1)).as_deref(),
            Some("2026-11-30")
        );
        assert_eq!(
            base_of(&backup_path_generation(&cache_path, 2)).as_deref(),
            Some("2026-10-31")
        );

        // 3. 검증한 뒤 임시 캐시가 바뀌었으면 교체하지 않는다.
        let mut tampered = prepare_update(
            &next_dir,
            &cache_path,
            current.as_ref(),
            None,
            false,
            |_, _| {},
        )
        .unwrap();
        tampered.release_memory();
        fs::write(&tampered.tmp_path, b"broken").unwrap();
        assert!(tampered.commit().is_err());
        assert_eq!(base_of(&cache_path), None);

        // 4. 두 세대 전 백업으로도 되돌릴 수 있고, 현재 캐시는 그 자리에 남는다.
        let (rolled, kept) = rollback_cache_generation(&cache_path, 2).unwrap();
        assert_eq!(rolled.base_date(), Some("2026-10-31"));
        assert_eq!(kept, backup_path_generation(&cache_path, 2));
        assert_eq!(base_of(&kept), None);
        assert!(rollback_cache_generation(&cache_path, 3).is_err());
        assert!(rollback_cache_generation(&cache_path, 0).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_manifest_requires_force_and_mismatch_always_fails() {
        let root = std::env::temp_dir().join(format!(
            "barojuso-manifest-fail-{}-{}",
            std::process::id(),
            SWAP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let (prev_dir, _) = make_two_month_fixtures(&root);
        let cache_path = root.join("barojuso.idx");

        // 자료건수 파일 삭제 → force 없으면 실패, force 있으면 경고 + 기준일 없음으로 통과
        for entry in fs::read_dir(&prev_dir).unwrap() {
            let p = entry.unwrap().path();
            if p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("자료건수")
            {
                fs::remove_file(p).unwrap();
            }
        }
        assert!(prepare_update(&prev_dir, &cache_path, None, None, false, |_, _| {}).is_err());
        let forced = prepare_update(&prev_dir, &cache_path, None, None, true, |_, _| {}).unwrap();
        assert_eq!(forced.meta.base_date, None);
        assert_eq!(forced.meta.base_date_label(), "알 수 없음");
        assert!(forced.warnings.iter().any(|w| w.contains("[자료건수]")));
        drop(forced);

        // 건수가 틀린 자료건수 파일 → force를 켜도 반드시 실패해야 한다.
        let wrong_manifest = "\
2026년 10월 31일 기준 주소DB
1.도로명코드
전체분 : 2
2. 주소
전체분 : 99
가상 : 98
누리 : 1
3. 지번
전체분 : 3
4. 부가정보
전체분 : 3
";
        fs::write(prev_dir.join("[자료건수]주소DB.txt"), wrong_manifest).unwrap();
        let err = prepare_update(&prev_dir, &cache_path, None, None, true, |_, _| {})
            .err()
            .expect("mismatch must fail")
            .to_string();
        assert!(err.contains("자료건수 검증에 실패"), "{err}");
        assert!(err.contains("기대 99건 / 실제 3건"), "{err}");
        assert!(err.contains("가상"), "{err}");

        // 형식을 읽지 못하는 자료건수 파일 → force 없으면 실패, force 있으면 경고 + 기준일 알 수 없음
        fs::write(
            prev_dir.join("[자료건수]주소DB.txt"),
            "읽을 수 없는 안내문\n",
        )
        .unwrap();
        assert!(prepare_update(&prev_dir, &cache_path, None, None, false, |_, _| {}).is_err());
        let forced_bad =
            prepare_update(&prev_dir, &cache_path, None, None, true, |_, _| {}).unwrap();
        assert_eq!(forced_bad.meta.base_date, None);
        assert!(
            forced_bad
                .warnings
                .iter()
                .any(|w| w.contains("형식을 읽지 못해"))
        );
        drop(forced_bad);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn formats_unix_utc_correctly() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_unix_utc(1_764_547_200), "2025-12-01 00:00:00 UTC");
    }

    #[test]
    fn finds_extracted_address_db_folders_and_unextracted_zips() {
        let root = std::env::temp_dir().join(format!(
            "barojuso-find-sources-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let downloads = root.join("Downloads");
        // 하위 1단계: [자료건수] 파일이 있는 폴더
        let a = downloads.join("202611_주소DB_전체분");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("[자료건수]주소DB(2026년 11월 30일 기준).txt"), "").unwrap();
        // 하위 2단계: 주소_*.txt만 있는 폴더
        let b = downloads.join("자료").join("주소DB");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("주소_가상특별시.txt"), "").unwrap();
        // 3단계 아래는 찾지 않는다.
        let deep = downloads.join("x").join("y").join("z");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("주소_누리도.txt"), "").unwrap();
        // 주소DB가 아닌 폴더와 풀지 않은 압축 파일
        fs::create_dir_all(downloads.join("사진")).unwrap();
        fs::write(downloads.join("202612_주소DB_전체분.zip"), "").unwrap();
        fs::write(downloads.join("다른자료.zip"), "").unwrap();

        let found = find_address_db_sources(&[downloads.clone(), root.join("없는 폴더")]);
        assert_eq!(found.dirs, vec![a.clone(), b.clone()]);
        assert_eq!(found.zips, vec![downloads.join("202612_주소DB_전체분.zip")]);
        let _ = fs::remove_dir_all(&root);
    }
}
