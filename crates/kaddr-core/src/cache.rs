//! 적재·색인된 [`AddressDb`]의 바이너리 캐시 저장과 로드.
//!
//! 텍스트 주소DB 전체분을 매 실행마다 파싱하고 색인하는 비용(전국 기준 약 12초)을 피하기 위해,
//! 내부 압축 테이블과 색인을 버전이 붙은 little-endian 바이너리 파일로 저장·복원한다.
//! `unsafe` 없이 고정 크기 청크 버퍼로 순차 I/O를 수행하며, 로드 시 모든 길이·열거형·인덱스 경계를
//! 검증해 손상된 파일로 인한 패닉을 막는다.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::checksum::Xxh64;
use crate::db::{AddrRec, AddressDb, ExtraRec, JibunPlace, JibunRec, Registry, RoadRec, Stats};
use crate::error::{Error, Result};
use crate::index::{Index, NONE};
use crate::model::{BuildingLevel, EmdKind};
use crate::pool::{EMPTY, StrPool, Sym};

const MAGIC: &[u8; 8] = b"KADDRIDX";
const FOOTER: &[u8; 8] = b"KADDREND";
/// 파일 끝 8바이트가 끝 표식인지 확인한다. 파일이 너무 짧거나 표식이 없으면 잘린 파일로 본다.
fn ensure_footer(path: &Path, file_len: u64) -> Result<()> {
    let truncated = || Error::InvalidCache {
        path: path.to_path_buf(),
        reason: TRUNCATED_REASON.to_owned(),
    };
    if file_len < (MAGIC.len() + 4 + FOOTER.len()) as u64 {
        return Err(truncated());
    }
    let io_err = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io_err)?;
    file.seek(SeekFrom::End(-(FOOTER.len() as i64)))
        .map_err(io_err)?;
    let mut footer = [0u8; 8];
    file.read_exact(&mut footer).map_err(io_err)?;
    if &footer != FOOTER {
        return Err(truncated());
    }
    Ok(())
}

/// 파일이 중간에 끊겼을 때(복사·저장 도중 중단, 디스크 공간 부족) 보여 주는 안내.
const TRUNCATED_REASON: &str = "캐시 파일이 끝까지 저장되지 않아 뒷부분이 없습니다.      복사·저장이 도중에 끊겼거나 디스크 공간이 부족했을 수 있습니다.      원본 주소DB 폴더로 `kaddr build`를 다시 실행하거나, 백업(.prev)이 있으면 `kaddr rollback`으로 되돌려 주세요";
/// 현재 바이너리 캐시 파일 형식 버전.
pub const CACHE_VERSION: u32 = 4;
const VERSION: u32 = CACHE_VERSION;
const CHECKSUM_XXH64: u8 = 1;
const MAX_BASE_DATE_LEN: usize = 32;
const BUF_CAP: usize = 4 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 캐시 헤더에 기록하는 원본 테이블 건수 요약.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceCounts {
    pub road_codes: usize,
    pub road_addresses: usize,
    pub jibuns: usize,
    pub extra_infos: usize,
}

impl From<Stats> for SourceCounts {
    fn from(s: Stats) -> Self {
        Self {
            road_codes: s.road_codes,
            road_addresses: s.road_addresses,
            jibuns: s.jibuns,
            extra_infos: s.extra_infos,
        }
    }
}

/// 캐시 파일의 헤더 메타데이터.
///
/// v1~v3 캐시나 폴더에서 직접 적재한 DB는 기준일·빌드 시각·체크섬이 비어 있을 수 있다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheMeta {
    /// 캐시 형식 버전 (폴더 직접 적재는 0, v1~v4 캐시는 해당 버전)
    pub cache_version: u32,
    /// 기준일 (`YYYY-MM-DD`, 예: `2026-11-30`). 알 수 없으면 `None`.
    pub base_date: Option<String>,
    /// 캐시 빌드 시각 (Unix 초, UTC). 알 수 없으면 `None`.
    pub built_at: Option<u64>,
    /// 헤더에 기록된 원본 건수 요약. v1~v3이면 `None`.
    pub source_counts: Option<SourceCounts>,
    /// 본문 XXH64 체크섬. v1~v3이면 `None`.
    pub body_checksum: Option<u64>,
}

impl CacheMeta {
    /// 사람이 읽기 쉬운 기준일 문자열. 없으면 `"알 수 없음"`.
    pub fn base_date_label(&self) -> &str {
        self.base_date.as_deref().unwrap_or("알 수 없음")
    }
}

impl AddressDb {
    /// 캐시 파일 전체를 적재하지 않고 헤더 메타데이터와 끝 표식만 빠르게 읽는다.
    pub fn read_cache_meta(path: impl AsRef<Path>) -> Result<CacheMeta> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let file_len = file
            .metadata()
            .map_err(|source| Error::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        if file_len < (MAGIC.len() + 4 + FOOTER.len()) as u64 {
            return Err(Error::InvalidCache {
                path: path.to_path_buf(),
                reason: TRUNCATED_REASON.to_owned(),
            });
        }
        let mut r = Reader::new(path, BufReader::with_capacity(64 * 1024, file), file_len);
        let mut magic = [0u8; 8];
        r.read_raw(&mut magic)?;
        if &magic != MAGIC {
            return Err(r.corrupt("kaddr 캐시 파일 형식이 아닙니다"));
        }
        let version = r.read_u32()?;
        if !(1..=VERSION).contains(&version) {
            return Err(r.corrupt(format!(
                "지원하지 않는 캐시 버전입니다 (파일: v{version}, 지원: v1~v{VERSION}). 캐시를 다시 생성해 주세요"
            )));
        }
        let meta = if version >= 4 {
            r.read_v4_header(version)?.0
        } else {
            CacheMeta {
                cache_version: version,
                base_date: None,
                built_at: None,
                source_counts: None,
                body_checksum: None,
            }
        };

        // 파일 끝 표식(FOOTER)만 빠르게 확인해 명백히 잘린 파일을 걸러 낸다.
        let mut inner = r.input.into_inner();
        inner
            .seek(SeekFrom::End(-(FOOTER.len() as i64)))
            .map_err(|source| Error::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut footer = [0u8; 8];
        inner.read_exact(&mut footer).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if &footer != FOOTER {
            return Err(Error::InvalidCache {
                path: path.to_path_buf(),
                reason: TRUNCATED_REASON.to_owned(),
            });
        }
        Ok(meta)
    }

    /// 적재된 주소DB와 색인을 바이너리 캐시 v4 파일로 저장한다.
    ///
    /// 색인이 아직 만들어지지 않았다면 먼저 색인을 구축한다.
    /// 같은 폴더의 임시 파일에 기록한 뒤 이름을 바꾸므로, 저장 도중 실패해도 기존 파일이 깨지지 않는다.
    pub fn save_cache(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = PathBuf::from(tmp_os);

        if let Err(err) = self.write_cache_file(&tmp_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(source) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(Error::Io {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(())
    }

    /// 적재된 주소DB와 색인을 지정 경로에 직접 v4 형식으로 기록하고 기록한 메타데이터를 돌려준다.
    ///
    /// 교체 전 검증 흐름에서 임시 파일에 직접 쓴 뒤 다시 로드해 검증할 때 사용한다.
    pub fn write_cache_file(&self, path: impl AsRef<Path>) -> Result<CacheMeta> {
        let path = path.as_ref();
        let index = self.index();
        let built_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let source_counts = SourceCounts::from(self.stats());
        let base_date_str = self.meta.base_date.as_deref().unwrap_or("");
        let base_date_bytes = base_date_str.as_bytes();
        if base_date_bytes.len() > MAX_BASE_DATE_LEN {
            return Err(Error::InvalidCache {
                path: path.to_path_buf(),
                reason: "기준일 문자열이 너무 깁니다".to_owned(),
            });
        }

        let file = File::create(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut w = Writer::new(path, BufWriter::with_capacity(BUF_CAP, file));

        // v4 헤더
        w.write_raw(MAGIC)?;
        w.write_u32(VERSION)?;
        w.write_u32(base_date_bytes.len() as u32)?;
        w.write_raw(base_date_bytes)?;
        w.write_u64(built_at)?;
        w.write_u64(source_counts.road_codes as u64)?;
        w.write_u64(source_counts.road_addresses as u64)?;
        w.write_u64(source_counts.jibuns as u64)?;
        w.write_u64(source_counts.extra_infos as u64)?;
        w.write_raw(&[CHECKSUM_XXH64])?;
        let checksum_offset = (MAGIC.len() + 4 + 4 + base_date_bytes.len() + 8 + 32 + 1) as u64;
        w.write_u64(0)?;

        // 본문 체크섬 계산 시작 (헤더 뒤 ~ FOOTER 직전)
        w.start_hash();

        // AddressDb 본체
        w.write_pool(&self.names)?;
        w.write_roads(&self.roads)?;
        let mut road_keys: Vec<(u64, u32)> =
            self.road_by_key.iter().map(|(&k, &v)| (k, v)).collect();
        road_keys.sort_unstable_by_key(|&(k, _)| k);
        w.write_u64_u32_slice(&road_keys)?;
        w.write_u128_slice(&self.addr_mgmt)?;
        w.write_addrs(&self.addrs)?;
        w.write_u128_slice(&self.jibun_mgmt)?;
        w.write_jibuns(&self.jibuns)?;
        w.write_jibun_places(&self.jibun_places)?;
        w.write_u64_slice(&self.jibun_place_codes)?;
        w.write_u128_slice(&self.extra_mgmt)?;
        w.write_extras(&self.extras)?;
        w.write_u32_pair_slice(&self.registry_names)?;

        // Index
        w.write_u32_slice(&index.road_of)?;
        w.write_u32_slice(&index.extra_of)?;
        w.write_u32_slice(&index.jibun_order)?;
        w.write_u32_pair_slice(&index.jibun_range)?;
        w.write_u32_slice(&index.by_road)?;
        w.write_u32_slice(&index.road_start)?;
        w.write_u32_pair_slice(&index.by_jibun)?;
        w.write_u32_slice(&index.place_start)?;
        w.write_u32_pair_slice(&index.by_admin)?;
        w.write_u32_slice(&index.admin_start)?;
        w.write_bytes(&index.kinds)?;
        w.write_pool(&index.sigungu_keys)?;
        w.write_sigungu_targets(&index.sigungu_targets)?;
        w.write_pool(&index.building_keys)?;
        w.write_u32_slice(&index.by_building)?;
        w.write_u32_slice(&index.building_start)?;

        let body_checksum = w.finish_hash();
        w.write_raw(FOOTER)?;
        let mut file = w.into_file()?;

        // 헤더의 본문 체크섬 자리를 계산된 XXH64 값으로 채운다.
        file.seek(SeekFrom::Start(checksum_offset))
            .map_err(|source| Error::Io {
                path: path.to_path_buf(),
                source,
            })?;
        file.write_all(&body_checksum.to_le_bytes())
            .map_err(|source| Error::Io {
                path: path.to_path_buf(),
                source,
            })?;
        file.flush().map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;

        Ok(CacheMeta {
            cache_version: VERSION,
            base_date: self.meta.base_date.clone(),
            built_at: (built_at != 0).then_some(built_at),
            source_counts: Some(source_counts),
            body_checksum: Some(body_checksum),
        })
    }

    /// [`AddressDb::save_cache`]로 저장한 바이너리 캐시 파일(v1~v4)을 불러온다.
    ///
    /// 색인까지 함께 복원되므로 첫 검색 시 별도 색인 시간이 들지 않는다.
    /// v4 캐시는 본문 XXH64 체크섬과 헤더 건수 요약을 검증해 손상·잘림을 거절한다.
    pub fn load_cache(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let file_len = file
            .metadata()
            .map_err(|source| Error::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        // 본문을 읽기 전에 파일 끝 표식부터 확인해, 중간에 끊긴 파일을 분명한 안내와 함께 거절한다.
        ensure_footer(path, file_len)?;
        let mut r = Reader::new(path, BufReader::with_capacity(BUF_CAP, file), file_len);

        let mut magic = [0u8; 8];
        r.read_raw(&mut magic)?;
        if &magic != MAGIC {
            return Err(r.corrupt("kaddr 캐시 파일 형식이 아닙니다"));
        }
        let version = r.read_u32()?;
        if !(1..=VERSION).contains(&version) {
            return Err(r.corrupt(format!(
                "지원하지 않는 캐시 버전입니다 (파일: v{version}, 지원: v1~v{VERSION}). 캐시를 다시 생성해 주세요"
            )));
        }

        let (meta, expected_checksum) = if version >= 4 {
            let (meta, checksum) = r.read_v4_header(version)?;
            r.start_hash();
            (meta, Some(checksum))
        } else {
            (
                CacheMeta {
                    cache_version: version,
                    base_date: None,
                    built_at: None,
                    source_counts: None,
                    body_checksum: None,
                },
                None,
            )
        };

        // AddressDb 본체
        let names = r.read_pool()?;
        let n_names = names.len();
        let roads = r.read_roads(n_names, version)?;
        let n_roads = roads.len();
        let road_key_pairs = r.read_u64_u32_vec()?;
        let mut road_by_key = HashMap::with_capacity(road_key_pairs.len());
        for (k, v) in road_key_pairs {
            if v as usize >= n_roads {
                return Err(r.corrupt("도로명코드 인덱스가 범위를 벗어났습니다"));
            }
            road_by_key.insert(k, v);
        }
        let addr_mgmt = r.read_u128_vec()?;
        let addrs = r.read_addrs(n_names)?;
        if addr_mgmt.len() != addrs.len() {
            return Err(r.corrupt("도로명주소 관리번호와 행 수가 일치하지 않습니다"));
        }
        let n_addrs = addrs.len();
        let jibun_mgmt = r.read_u128_vec()?;
        let jibuns = r.read_jibuns()?;
        if jibun_mgmt.len() != jibuns.len() {
            return Err(r.corrupt("지번 관리번호와 행 수가 일치하지 않습니다"));
        }
        let n_jibuns = jibuns.len();
        let jibun_places = r.read_jibun_places(n_names)?;
        let n_places = jibun_places.len();
        if jibuns.iter().any(|j| j.place as usize >= n_places) {
            return Err(r.corrupt("지번 장소 인덱스가 범위를 벗어났습니다"));
        }
        // v1·v2 캐시에는 법정동코드가 없다. 알 수 없음(0)으로 두고 캐시를 다시 만들면 채워진다.
        let jibun_place_codes = if version >= 3 {
            let codes = r.read_u64_vec()?;
            if codes.len() != n_places {
                return Err(r.corrupt("지번 장소 법정동코드 수가 일치하지 않습니다"));
            }
            if codes.iter().any(|&c| c >= 10_000_000_000) {
                return Err(r.corrupt("법정동코드가 10자리를 넘습니다"));
            }
            codes
        } else {
            vec![0; n_places]
        };
        let mut jibun_place_ids = HashMap::with_capacity(n_places);
        for (idx, &place) in jibun_places.iter().enumerate() {
            jibun_place_ids.insert(place, idx as u32);
        }
        let extra_mgmt = r.read_u128_vec()?;
        let extras = r.read_extras(n_names)?;
        if extra_mgmt.len() != extras.len() {
            return Err(r.corrupt("부가정보 관리번호와 행 수가 일치하지 않습니다"));
        }
        let n_extras = extras.len();
        let registry_names = r.read_u32_pair_vec()?;
        let mut prev_row: Option<u32> = None;
        for &(row, sym) in &registry_names {
            if row as usize >= n_extras || sym as usize >= n_names {
                return Err(r.corrupt("건축물대장 건물명 인덱스가 범위를 벗어났습니다"));
            }
            if prev_row.is_some_and(|p| row <= p) {
                return Err(r.corrupt("건축물대장 건물명 목록이 정렬되어 있지 않습니다"));
            }
            prev_row = Some(row);
        }

        // Index
        let road_of = r.read_u32_vec()?;
        if road_of.len() != n_addrs || road_of.iter().any(|&v| v != NONE && v as usize >= n_roads) {
            return Err(r.corrupt("도로명코드 연결 색인이 손상되었습니다"));
        }
        let extra_of = r.read_u32_vec()?;
        if extra_of.len() != n_addrs
            || extra_of
                .iter()
                .any(|&v| v != NONE && v as usize >= n_extras)
        {
            return Err(r.corrupt("부가정보 연결 색인이 손상되었습니다"));
        }
        let jibun_order = r.read_u32_vec()?;
        if jibun_order.len() != n_jibuns || jibun_order.iter().any(|&j| j as usize >= n_jibuns) {
            return Err(r.corrupt("지번 순서 색인이 손상되었습니다"));
        }
        let jibun_range = r.read_u32_pair_vec()?;
        if jibun_range.len() != n_addrs
            || jibun_range
                .iter()
                .any(|&(s, e)| s > e || e as usize > n_jibuns)
        {
            return Err(r.corrupt("지번 범위 색인이 손상되었습니다"));
        }
        let by_road = r.read_u32_vec()?;
        if by_road.iter().any(|&i| i as usize >= n_addrs) {
            return Err(r.corrupt("도로명 역색인이 손상되었습니다"));
        }
        let road_start = r.read_u32_vec()?;
        validate_starts(&r, &road_start, n_names, by_road.len(), "도로명")?;

        let by_jibun = r.read_u32_pair_vec()?;
        if by_jibun
            .iter()
            .any(|&(j, i)| j as usize >= n_jibuns || i as usize >= n_addrs)
        {
            return Err(r.corrupt("지번 역색인이 손상되었습니다"));
        }
        let place_start = r.read_u32_vec()?;
        validate_starts(&r, &place_start, n_names, by_jibun.len(), "지번")?;

        let by_admin = r.read_u32_pair_vec()?;
        if by_admin
            .iter()
            .any(|&(j, i)| j as usize >= n_jibuns || i as usize >= n_addrs)
        {
            return Err(r.corrupt("행정동 역색인이 손상되었습니다"));
        }
        let admin_start = r.read_u32_vec()?;
        validate_starts(&r, &admin_start, n_names, by_admin.len(), "행정동")?;

        let kinds = r.read_bytes()?;
        if kinds.len() != n_names {
            return Err(r.corrupt("이름 종류 테이블 길이가 일치하지 않습니다"));
        }
        let sigungu_keys = r.read_pool()?;
        let sigungu_targets = r.read_sigungu_targets(sigungu_keys.len(), n_names)?;
        let building_keys = r.read_pool()?;
        let by_building = r.read_u32_vec()?;
        if by_building.iter().any(|&i| i as usize >= n_addrs) {
            return Err(r.corrupt("건물명 역색인이 손상되었습니다"));
        }
        let building_start = r.read_u32_vec()?;
        validate_starts(
            &r,
            &building_start,
            building_keys.len(),
            by_building.len(),
            "건물명",
        )?;

        let actual_checksum = r.finish_hash();

        let mut footer = [0u8; 8];
        r.read_raw(&mut footer)?;
        if &footer != FOOTER {
            return Err(r.corrupt(TRUNCATED_REASON));
        }
        if r.remaining != 0 {
            return Err(r.corrupt("캐시 파일 끝 표식 뒤에 알 수 없는 데이터가 붙어 있습니다"));
        }
        if let Some(expected) = expected_checksum {
            let actual = actual_checksum.unwrap_or(0);
            if actual != expected {
                return Err(r.corrupt(format!(
                    "캐시 본문 체크섬이 일치하지 않습니다 (기대: {expected:016x}, 실제: {actual:016x}). 파일이 손상되었을 수 있으니 캐시를 다시 생성해 주세요"
                )));
            }
        }
        if let Some(counts) = meta.source_counts {
            if counts.road_codes != n_roads
                || counts.road_addresses != n_addrs
                || counts.jibuns != n_jibuns
                || counts.extra_infos != n_extras
            {
                return Err(r.corrupt("캐시 헤더의 원본 건수 요약이 본문과 일치하지 않습니다"));
            }
        }

        let built = Index {
            road_of,
            extra_of,
            jibun_order,
            jibun_range,
            by_road,
            road_start,
            by_jibun,
            place_start,
            by_admin,
            admin_start,
            kinds,
            sigungu_keys,
            sigungu_targets,
            building_keys,
            by_building,
            building_start,
        };
        let index = OnceLock::new();
        let _ = index.set(built);

        Ok(AddressDb {
            names,
            roads,
            road_by_key,
            addr_mgmt,
            addrs,
            jibun_mgmt,
            jibuns,
            jibun_places,
            jibun_place_ids,
            jibun_place_codes,
            extra_mgmt,
            extras,
            registry_names,
            index,
            typo_index: OnceLock::new(),
            mgmt_order: OnceLock::new(),
            history: Default::default(),
            meta,
        })
    }
}

fn validate_starts(
    r: &Reader<'_>,
    starts: &[u32],
    keys: usize,
    items: usize,
    label: &str,
) -> Result<()> {
    if starts.len() != keys + 1 || starts[0] != 0 || starts[keys] as usize != items {
        return Err(r.corrupt(format!("{label} 색인 시작 위치 테이블이 손상되었습니다")));
    }
    if starts.windows(2).any(|w| w[0] > w[1]) {
        return Err(r.corrupt(format!("{label} 색인 시작 위치가 단조 증가하지 않습니다")));
    }
    Ok(())
}

fn encode_emd_kind(k: EmdKind) -> u8 {
    match k {
        EmdKind::EupMyeon => 0,
        EmdKind::Dong => 1,
        EmdKind::Unassigned => 2,
    }
}

fn decode_emd_kind(b: u8) -> Option<EmdKind> {
    match b {
        0 => Some(EmdKind::EupMyeon),
        1 => Some(EmdKind::Dong),
        2 => Some(EmdKind::Unassigned),
        _ => None,
    }
}

fn encode_level(l: BuildingLevel) -> u8 {
    match l {
        BuildingLevel::Ground => 0,
        BuildingLevel::Underground => 1,
        BuildingLevel::Aerial => 2,
        BuildingLevel::Water => 3,
    }
}

fn decode_level(b: u8) -> Option<BuildingLevel> {
    match b {
        0 => Some(BuildingLevel::Ground),
        1 => Some(BuildingLevel::Underground),
        2 => Some(BuildingLevel::Aerial),
        3 => Some(BuildingLevel::Water),
        _ => None,
    }
}

fn encode_registry(r: Registry) -> u8 {
    match r {
        Registry::Empty => 0,
        Registry::Same => 1,
        Registry::Other => 2,
    }
}

fn decode_registry(b: u8) -> Option<Registry> {
    match b {
        0 => Some(Registry::Empty),
        1 => Some(Registry::Same),
        2 => Some(Registry::Other),
        _ => None,
    }
}

fn decode_bool(b: u8) -> Option<bool> {
    match b {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

struct Writer<'p> {
    path: PathBuf,
    out: BufWriter<File>,
    scratch: Vec<u8>,
    hasher: Option<Xxh64>,
    _marker: std::marker::PhantomData<&'p ()>,
}

impl<'p> Writer<'p> {
    fn new(path: &'p Path, out: BufWriter<File>) -> Self {
        Writer {
            path: path.to_path_buf(),
            out,
            scratch: Vec::with_capacity(BUF_CAP),
            hasher: None,
            _marker: std::marker::PhantomData,
        }
    }

    fn start_hash(&mut self) {
        self.hasher = Some(Xxh64::new(0));
    }

    fn finish_hash(&mut self) -> u64 {
        self.hasher.take().map_or(0, |h| h.finish())
    }

    fn io(&self, source: std::io::Error) -> Error {
        Error::Io {
            path: self.path.clone(),
            source,
        }
    }

    fn write_raw(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes).map_err(|e| self.io(e))?;
        if let Some(h) = self.hasher.as_mut() {
            h.update(bytes);
        }
        Ok(())
    }

    fn into_file(self) -> Result<File> {
        let path = self.path;
        self.out.into_inner().map_err(|err| Error::Io {
            path,
            source: err.into_error(),
        })
    }

    fn write_u32(&mut self, v: u32) -> Result<()> {
        self.write_raw(&v.to_le_bytes())
    }

    fn write_u64(&mut self, v: u64) -> Result<()> {
        self.write_raw(&v.to_le_bytes())
    }

    fn write_len(&mut self, n: usize) -> Result<()> {
        self.write_raw(&(n as u64).to_le_bytes())
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.write_len(bytes.len())?;
        self.write_raw(bytes)
    }

    fn write_chunked<T>(
        &mut self,
        items: &[T],
        item_size: usize,
        mut encode: impl FnMut(&T, &mut Vec<u8>),
    ) -> Result<()> {
        self.write_len(items.len())?;
        let per_chunk = (BUF_CAP / item_size).max(1);
        for chunk in items.chunks(per_chunk) {
            self.scratch.clear();
            for item in chunk {
                encode(item, &mut self.scratch);
            }
            self.out.write_all(&self.scratch).map_err(|e| self.io(e))?;
            if let Some(h) = self.hasher.as_mut() {
                h.update(&self.scratch);
            }
        }
        Ok(())
    }

    fn write_u32_slice(&mut self, items: &[u32]) -> Result<()> {
        self.write_chunked(items, 4, |&v, buf| buf.extend_from_slice(&v.to_le_bytes()))
    }

    fn write_u64_slice(&mut self, items: &[u64]) -> Result<()> {
        self.write_chunked(items, 8, |&v, buf| buf.extend_from_slice(&v.to_le_bytes()))
    }

    fn write_u128_slice(&mut self, items: &[u128]) -> Result<()> {
        self.write_chunked(items, 16, |&v, buf| buf.extend_from_slice(&v.to_le_bytes()))
    }

    fn write_u32_pair_slice(&mut self, items: &[(u32, u32)]) -> Result<()> {
        self.write_chunked(items, 8, |&(a, b), buf| {
            buf.extend_from_slice(&a.to_le_bytes());
            buf.extend_from_slice(&b.to_le_bytes());
        })
    }

    fn write_u64_u32_slice(&mut self, items: &[(u64, u32)]) -> Result<()> {
        self.write_chunked(items, 12, |&(a, b), buf| {
            buf.extend_from_slice(&a.to_le_bytes());
            buf.extend_from_slice(&b.to_le_bytes());
        })
    }

    fn write_pool(&mut self, pool: &StrPool) -> Result<()> {
        let (buf, ends, table) = pool.raw_parts();
        self.write_bytes(buf.as_bytes())?;
        self.write_u32_slice(ends)?;
        self.write_u32_slice(table)
    }

    fn write_roads(&mut self, items: &[RoadRec]) -> Result<()> {
        self.write_chunked(items, 33, |r, buf| {
            buf.extend_from_slice(&r.road_name.to_le_bytes());
            buf.extend_from_slice(&r.sido.to_le_bytes());
            buf.extend_from_slice(&r.sigungu.to_le_bytes());
            buf.extend_from_slice(&r.emd_name.to_le_bytes());
            buf.extend_from_slice(&r.road_name_roman.to_le_bytes());
            buf.extend_from_slice(&r.sido_roman.to_le_bytes());
            buf.extend_from_slice(&r.sigungu_roman.to_le_bytes());
            buf.extend_from_slice(&r.emd_name_roman.to_le_bytes());
            buf.push(encode_emd_kind(r.emd_kind));
        })
    }

    fn write_addrs(&mut self, items: &[AddrRec]) -> Result<()> {
        self.write_chunked(items, 22, |a, buf| {
            buf.extend_from_slice(&a.road_key.to_le_bytes());
            buf.extend_from_slice(&a.main_no.to_le_bytes());
            buf.extend_from_slice(&a.sub_no.to_le_bytes());
            buf.extend_from_slice(&a.zone.to_le_bytes());
            buf.push(encode_level(a.level));
            buf.push(u8::from(a.abolished));
        })
    }

    fn write_jibuns(&mut self, items: &[JibunRec]) -> Result<()> {
        self.write_chunked(items, 14, |j, buf| {
            buf.extend_from_slice(&j.place.to_le_bytes());
            buf.extend_from_slice(&j.main_no.to_le_bytes());
            buf.extend_from_slice(&j.sub_no.to_le_bytes());
            buf.push(u8::from(j.is_mountain));
            buf.push(u8::from(j.is_representative));
        })
    }

    fn write_jibun_places(&mut self, items: &[JibunPlace]) -> Result<()> {
        self.write_chunked(items, 16, |p, buf| {
            buf.extend_from_slice(&p.sido.to_le_bytes());
            buf.extend_from_slice(&p.sigungu.to_le_bytes());
            buf.extend_from_slice(&p.legal_emd.to_le_bytes());
            buf.extend_from_slice(&p.legal_ri.to_le_bytes());
        })
    }

    fn write_extras(&mut self, items: &[ExtraRec]) -> Result<()> {
        self.write_chunked(items, 10, |e, buf| {
            buf.extend_from_slice(&e.building_name.to_le_bytes());
            buf.extend_from_slice(&e.admin_dong.to_le_bytes());
            buf.push(u8::from(e.is_apartment));
            buf.push(encode_registry(e.registry));
        })
    }

    fn write_sigungu_targets(&mut self, targets: &[Box<[Sym]>]) -> Result<()> {
        self.write_len(targets.len())?;
        for slice in targets {
            self.write_u32_slice(slice)?;
        }
        Ok(())
    }
}

struct Reader<'p> {
    path: PathBuf,
    input: BufReader<File>,
    remaining: u64,
    scratch: Vec<u8>,
    hasher: Option<Xxh64>,
    _marker: std::marker::PhantomData<&'p ()>,
}

impl<'p> Reader<'p> {
    fn new(path: &'p Path, input: BufReader<File>, file_len: u64) -> Self {
        Reader {
            path: path.to_path_buf(),
            input,
            remaining: file_len,
            scratch: Vec::new(),
            hasher: None,
            _marker: std::marker::PhantomData,
        }
    }

    fn start_hash(&mut self) {
        self.hasher = Some(Xxh64::new(0));
    }

    fn finish_hash(&mut self) -> Option<u64> {
        self.hasher.take().map(|h| h.finish())
    }

    fn corrupt(&self, reason: impl Into<String>) -> Error {
        Error::InvalidCache {
            path: self.path.clone(),
            reason: reason.into(),
        }
    }

    fn read_raw(&mut self, buf: &mut [u8]) -> Result<()> {
        let need = buf.len() as u64;
        if need > self.remaining {
            return Err(self.corrupt(TRUNCATED_REASON));
        }
        self.input.read_exact(buf).map_err(|source| Error::Io {
            path: self.path.clone(),
            source,
        })?;
        self.remaining -= need;
        if let Some(h) = self.hasher.as_mut() {
            h.update(buf);
        }
        Ok(())
    }

    fn read_u32(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.read_raw(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn read_u64(&mut self) -> Result<u64> {
        let mut b = [0u8; 8];
        self.read_raw(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn read_v4_header(&mut self, version: u32) -> Result<(CacheMeta, u64)> {
        let date_len = self.read_u32()? as usize;
        if date_len > MAX_BASE_DATE_LEN {
            return Err(self.corrupt("캐시 헤더의 기준일 길이가 올바르지 않습니다"));
        }
        let mut date_bytes = vec![0u8; date_len];
        if date_len > 0 {
            self.read_raw(&mut date_bytes)?;
        }
        let base_date = String::from_utf8(date_bytes)
            .map_err(|_| self.corrupt("캐시 헤더의 기준일이 올바른 UTF-8이 아닙니다"))?;
        let base_date = (!base_date.is_empty()).then_some(base_date);

        let built_at_raw = self.read_u64()?;
        let built_at = (built_at_raw != 0).then_some(built_at_raw);

        let to_usize = |v: u64, r: &Reader<'_>| -> Result<usize> {
            usize::try_from(v).map_err(|_| r.corrupt("헤더 건수가 메모리 범위를 벗어났습니다"))
        };
        let road_codes = to_usize(self.read_u64()?, self)?;
        let road_addresses = to_usize(self.read_u64()?, self)?;
        let jibuns = to_usize(self.read_u64()?, self)?;
        let extra_infos = to_usize(self.read_u64()?, self)?;

        let mut kind = [0u8; 1];
        self.read_raw(&mut kind)?;
        if kind[0] != CHECKSUM_XXH64 {
            return Err(self.corrupt(format!("지원하지 않는 체크섬 형식입니다 ({})", kind[0])));
        }
        let body_checksum = self.read_u64()?;

        let meta = CacheMeta {
            cache_version: version,
            base_date,
            built_at,
            source_counts: Some(SourceCounts {
                road_codes,
                road_addresses,
                jibuns,
                extra_infos,
            }),
            body_checksum: Some(body_checksum),
        };
        Ok((meta, body_checksum))
    }

    fn read_count(&mut self, item_size: usize) -> Result<usize> {
        let mut b = [0u8; 8];
        self.read_raw(&mut b)?;
        let count = u64::from_le_bytes(b);
        let bytes = count
            .checked_mul(item_size as u64)
            .ok_or_else(|| self.corrupt("항목 개수가 올바르지 않습니다"))?;
        if bytes > self.remaining {
            return Err(self.corrupt("파일 크기에 비해 항목 개수가 큽니다"));
        }
        usize::try_from(count).map_err(|_| self.corrupt("항목 개수가 메모리 범위를 벗어났습니다"))
    }

    fn read_bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.read_count(1)?;
        let mut buf = vec![0u8; len];
        self.read_raw(&mut buf)?;
        Ok(buf)
    }

    fn read_chunked<T>(
        &mut self,
        item_size: usize,
        mut decode: impl FnMut(&[u8]) -> Option<T>,
    ) -> Result<Vec<T>> {
        let count = self.read_count(item_size)?;
        let mut out = Vec::with_capacity(count);
        let per_chunk = (BUF_CAP / item_size).max(1);
        let mut left = count;
        while left > 0 {
            let take = left.min(per_chunk);
            let byte_len = take * item_size;
            self.scratch.resize(byte_len, 0);
            if byte_len as u64 > self.remaining {
                return Err(self.corrupt(TRUNCATED_REASON));
            }
            self.input
                .read_exact(&mut self.scratch[..byte_len])
                .map_err(|source| Error::Io {
                    path: self.path.clone(),
                    source,
                })?;
            self.remaining -= byte_len as u64;
            if let Some(h) = self.hasher.as_mut() {
                h.update(&self.scratch[..byte_len]);
            }
            for raw in self.scratch[..byte_len].chunks_exact(item_size) {
                let item =
                    decode(raw).ok_or_else(|| self.corrupt("레코드 값이 올바르지 않습니다"))?;
                out.push(item);
            }
            left -= take;
        }
        Ok(out)
    }

    fn read_u32_vec(&mut self) -> Result<Vec<u32>> {
        self.read_chunked(4, |b| Some(u32::from_le_bytes(b.try_into().ok()?)))
    }

    fn read_u64_vec(&mut self) -> Result<Vec<u64>> {
        self.read_chunked(8, |b| Some(u64::from_le_bytes(b.try_into().ok()?)))
    }

    fn read_u128_vec(&mut self) -> Result<Vec<u128>> {
        self.read_chunked(16, |b| Some(u128::from_le_bytes(b.try_into().ok()?)))
    }

    fn read_u32_pair_vec(&mut self) -> Result<Vec<(u32, u32)>> {
        self.read_chunked(8, |b| {
            Some((
                u32::from_le_bytes(b[0..4].try_into().ok()?),
                u32::from_le_bytes(b[4..8].try_into().ok()?),
            ))
        })
    }

    fn read_u64_u32_vec(&mut self) -> Result<Vec<(u64, u32)>> {
        self.read_chunked(12, |b| {
            Some((
                u64::from_le_bytes(b[0..8].try_into().ok()?),
                u32::from_le_bytes(b[8..12].try_into().ok()?),
            ))
        })
    }

    fn read_pool(&mut self) -> Result<StrPool> {
        let bytes = self.read_bytes()?;
        let buf = String::from_utf8(bytes)
            .map_err(|_| self.corrupt("문자열 풀이 올바른 UTF-8이 아닙니다"))?;
        let ends = self.read_u32_vec()?;
        let table = self.read_u32_vec()?;
        StrPool::from_raw_parts(buf, ends, table)
            .ok_or_else(|| self.corrupt("문자열 풀 구조가 손상되었습니다"))
    }

    fn read_roads(&mut self, n_names: usize, version: u32) -> Result<Vec<RoadRec>> {
        if version == 1 {
            return self.read_chunked(17, |b| {
                let road_name = u32::from_le_bytes(b[0..4].try_into().ok()?);
                let sido = u32::from_le_bytes(b[4..8].try_into().ok()?);
                let sigungu = u32::from_le_bytes(b[8..12].try_into().ok()?);
                let emd_name = u32::from_le_bytes(b[12..16].try_into().ok()?);
                let emd_kind = decode_emd_kind(b[16])?;
                if [road_name, sido, sigungu, emd_name]
                    .into_iter()
                    .any(|s| s as usize >= n_names)
                {
                    return None;
                }
                Some(RoadRec {
                    road_name,
                    sido,
                    sigungu,
                    emd_name,
                    road_name_roman: EMPTY,
                    sido_roman: EMPTY,
                    sigungu_roman: EMPTY,
                    emd_name_roman: EMPTY,
                    emd_kind,
                })
            });
        }
        self.read_chunked(33, |b| {
            let road_name = u32::from_le_bytes(b[0..4].try_into().ok()?);
            let sido = u32::from_le_bytes(b[4..8].try_into().ok()?);
            let sigungu = u32::from_le_bytes(b[8..12].try_into().ok()?);
            let emd_name = u32::from_le_bytes(b[12..16].try_into().ok()?);
            let road_name_roman = u32::from_le_bytes(b[16..20].try_into().ok()?);
            let sido_roman = u32::from_le_bytes(b[20..24].try_into().ok()?);
            let sigungu_roman = u32::from_le_bytes(b[24..28].try_into().ok()?);
            let emd_name_roman = u32::from_le_bytes(b[28..32].try_into().ok()?);
            let emd_kind = decode_emd_kind(b[32])?;
            if [
                road_name,
                sido,
                sigungu,
                emd_name,
                road_name_roman,
                sido_roman,
                sigungu_roman,
                emd_name_roman,
            ]
            .into_iter()
            .any(|s| s as usize >= n_names)
            {
                return None;
            }
            Some(RoadRec {
                road_name,
                sido,
                sigungu,
                emd_name,
                road_name_roman,
                sido_roman,
                sigungu_roman,
                emd_name_roman,
                emd_kind,
            })
        })
    }

    fn read_addrs(&mut self, n_names: usize) -> Result<Vec<AddrRec>> {
        self.read_chunked(22, |b| {
            let road_key = u64::from_le_bytes(b[0..8].try_into().ok()?);
            let main_no = u32::from_le_bytes(b[8..12].try_into().ok()?);
            let sub_no = u32::from_le_bytes(b[12..16].try_into().ok()?);
            let zone = u32::from_le_bytes(b[16..20].try_into().ok()?);
            let level = decode_level(b[20])?;
            let abolished = decode_bool(b[21])?;
            if zone as usize >= n_names {
                return None;
            }
            Some(AddrRec {
                road_key,
                main_no,
                sub_no,
                zone,
                level,
                abolished,
            })
        })
    }

    fn read_jibuns(&mut self) -> Result<Vec<JibunRec>> {
        self.read_chunked(14, |b| {
            Some(JibunRec {
                place: u32::from_le_bytes(b[0..4].try_into().ok()?),
                main_no: u32::from_le_bytes(b[4..8].try_into().ok()?),
                sub_no: u32::from_le_bytes(b[8..12].try_into().ok()?),
                is_mountain: decode_bool(b[12])?,
                is_representative: decode_bool(b[13])?,
            })
        })
    }

    fn read_jibun_places(&mut self, n_names: usize) -> Result<Vec<JibunPlace>> {
        self.read_chunked(16, |b| {
            let sido = u32::from_le_bytes(b[0..4].try_into().ok()?);
            let sigungu = u32::from_le_bytes(b[4..8].try_into().ok()?);
            let legal_emd = u32::from_le_bytes(b[8..12].try_into().ok()?);
            let legal_ri = u32::from_le_bytes(b[12..16].try_into().ok()?);
            if [sido, sigungu, legal_emd, legal_ri]
                .into_iter()
                .any(|s| s as usize >= n_names)
            {
                return None;
            }
            Some(JibunPlace {
                sido,
                sigungu,
                legal_emd,
                legal_ri,
            })
        })
    }

    fn read_extras(&mut self, n_names: usize) -> Result<Vec<ExtraRec>> {
        self.read_chunked(10, |b| {
            let building_name = u32::from_le_bytes(b[0..4].try_into().ok()?);
            let admin_dong = u32::from_le_bytes(b[4..8].try_into().ok()?);
            let is_apartment = decode_bool(b[8])?;
            let registry = decode_registry(b[9])?;
            if building_name as usize >= n_names || admin_dong as usize >= n_names {
                return None;
            }
            Some(ExtraRec {
                building_name,
                admin_dong,
                is_apartment,
                registry,
            })
        })
    }

    fn read_sigungu_targets(&mut self, n_keys: usize, n_names: usize) -> Result<Vec<Box<[Sym]>>> {
        let len = self.read_count(8)?;
        if len != n_keys {
            return Err(self.corrupt("시군구 약칭 테이블 길이가 일치하지 않습니다"));
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let syms = self.read_u32_vec()?;
            if syms.iter().any(|&s| s as usize >= n_names) {
                return Err(self.corrupt("시군구 약칭 대상이 범위를 벗어났습니다"));
            }
            out.push(syms.into_boxed_slice());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AddressDb {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
        AddressDb::load_dir(dir).expect("sample loads")
    }

    #[test]
    fn cache_round_trips_search_and_stats() {
        let db = sample();
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("sample.idx");
        db.save_cache(&cache).unwrap();
        // 기존 캐시 파일이 있어도 임시 파일 교체로 덮어쓸 수 있어야 한다.
        db.save_cache(&cache).unwrap();

        let loaded = AddressDb::load_cache(&cache).unwrap();
        assert_eq!(loaded.stats(), db.stats());
        assert!(
            loaded.index.get().is_some(),
            "색인까지 바로 복원되어야 한다"
        );

        for query in [
            "서울특별시 가상구 가나다로 15-3, 101동 1203호 (가상동, 가상파크)",
            "서울 가상구 가나다로12",
            "서울특별시 가상구 가상동 130",
            "가상구 가상파크",
            "세종 하늘대로 50",
            "부산광역시 가나다로 12",
            "가나도로 12",
            "아무말이나",
        ] {
            let a = db.search(query);
            let b = loaded.search(query);
            assert_eq!(a.status, b.status, "{query}");
            assert_eq!(a.code, b.code, "{query}");
            assert_eq!(a.total, b.total, "{query}");
            assert_eq!(a.preview_normalized(), b.preview_normalized(), "{query}");
            assert_eq!(a.explanation, b.explanation, "{query}");
            assert_eq!(a.reason, b.reason, "{query}");
            assert_eq!(a.detail, b.detail, "{query}");
            let codes = |r: &crate::MatchResult<'_>| {
                r.best()
                    .map(|e| (e.legal_dong_code(), e.pnu(), e.english_road_address()))
            };
            assert_eq!(codes(&a), codes(&b), "{query}");
        }
        let res = loaded.search("서울특별시 가상구 가나다로 15-3");
        let entry = res.best().unwrap();
        assert_eq!(entry.legal_dong_code().len(), 10);
        assert_eq!(entry.pnu().len(), 19);
    }

    #[test]
    fn cache_allows_adding_data_after_load() {
        let db = sample();
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("sample.idx");
        db.save_cache(&cache).unwrap();

        let mut loaded = AddressDb::load_cache(&cache).unwrap();
        let kind = loaded
            .add_text(
                "1199010100100010000000099|119901000001|01|0|99|0|09901||||0\n",
                "added.txt",
            )
            .unwrap();
        assert_eq!(kind, crate::parse::FileKind::RoadAddress);
        assert_eq!(
            loaded.search("가나다로 99").preview_normalized().as_deref(),
            Some("서울특별시 가상구 가나다로 99 (가상동)")
        );
    }

    #[test]
    fn rejects_corrupt_or_wrong_version_cache() {
        let db = sample();
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("sample.idx");
        db.save_cache(&cache).unwrap();
        let good = std::fs::read(&cache).unwrap();

        // 잘못된 매직
        let bad_magic = tmp.path().join("bad_magic.idx");
        std::fs::write(&bad_magic, b"NOTKADDR0000").unwrap();
        assert!(matches!(
            AddressDb::load_cache(&bad_magic),
            Err(Error::InvalidCache { .. })
        ));

        // 버전 불일치
        let mut bad_ver = good.clone();
        bad_ver[8..12].copy_from_slice(&999u32.to_le_bytes());
        let bad_ver_path = tmp.path().join("bad_ver.idx");
        std::fs::write(&bad_ver_path, &bad_ver).unwrap();
        assert!(matches!(
            AddressDb::load_cache(&bad_ver_path),
            Err(Error::InvalidCache { .. })
        ));

        // 잘린 파일
        let truncated = tmp.path().join("truncated.idx");
        std::fs::write(&truncated, &good[..good.len() / 2]).unwrap();
        match AddressDb::load_cache(&truncated) {
            Err(Error::InvalidCache { reason, .. }) => {
                assert!(reason.contains("끝까지 저장되지 않아"), "{reason}");
            }
            other => panic!("잘린 캐시를 거절해야 합니다: {:?}", other.err()),
        }
        match AddressDb::read_cache_meta(&truncated) {
            Err(Error::InvalidCache { reason, .. }) => {
                assert!(reason.contains("끝까지 저장되지 않아"), "{reason}");
            }
            other => panic!("잘린 캐시를 거절해야 합니다: {:?}", other.err()),
        }

        // 뒤에 쓰레기 바이트 추가
        let mut trailing = good.clone();
        trailing.push(0);
        let trailing_path = tmp.path().join("trailing.idx");
        std::fs::write(&trailing_path, &trailing).unwrap();
        assert!(matches!(
            AddressDb::load_cache(&trailing_path),
            Err(Error::InvalidCache { .. })
        ));

        // v4 본문 1바이트 손상(길이나 경계를 깨지 않는 문자열·우편번호 영역) → 체크섬 불일치 거절
        let mut bitflip = good.clone();
        let needle = "가상파크".as_bytes();
        let pos = bitflip
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("문자열 풀에 건물명이 들어 있어야 한다");
        // UTF-8 유효성을 유지하도록 ASCII 우편번호 '09902'를 '09903'으로 1바이트만 변조한다.
        let z_needle = b"09902";
        let z_pos = bitflip
            .windows(z_needle.len())
            .position(|w| w == z_needle)
            .unwrap_or(pos);
        bitflip[z_pos + 4] ^= 0x01;
        let bitflip_path = tmp.path().join("bitflip.idx");
        std::fs::write(&bitflip_path, &bitflip).unwrap();
        let err = AddressDb::load_cache(&bitflip_path).unwrap_err();
        let msg = err.to_string();
        assert!(
            matches!(err, Error::InvalidCache { .. }) && msg.contains("체크섬"),
            "체크섬 불일치로 거절되어야 한다: {msg}"
        );
    }

    #[test]
    fn v4_header_metadata_round_trips_and_fast_meta_reads() {
        let mut db = sample();
        db.set_base_date(Some("2026-11-30".to_owned()));
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("v4.idx");
        let written = db.write_cache_file(&cache).unwrap();
        assert_eq!(written.cache_version, 4);
        assert_eq!(written.base_date.as_deref(), Some("2026-11-30"));
        assert!(written.built_at.is_some());
        assert!(written.body_checksum.is_some());
        assert_eq!(written.source_counts, Some(SourceCounts::from(db.stats())));

        let fast = AddressDb::read_cache_meta(&cache).unwrap();
        assert_eq!(fast, written);

        let loaded = AddressDb::load_cache(&cache).unwrap();
        assert_eq!(loaded.meta(), &written);
        assert_eq!(loaded.base_date(), Some("2026-11-30"));
    }

    #[test]
    fn v3_cache_loads_with_unknown_base_date() {
        let mut db = sample();
        db.set_base_date(Some("2026-11-30".to_owned()));
        let tmp = tempfile::tempdir().unwrap();
        let v4_path = tmp.path().join("v4.idx");
        db.save_cache(&v4_path).unwrap();
        let v4_bytes = std::fs::read(&v4_path).unwrap();

        // v4 헤더를 빼고 버전을 3으로 바꾸면 v3 바이트와 본문 구조가 완전히 같다.
        let date_len = u32::from_le_bytes(v4_bytes[12..16].try_into().unwrap()) as usize;
        let body_start = 12 + 4 + date_len + 8 + 32 + 1 + 8;
        let mut v3_bytes = Vec::with_capacity(12 + v4_bytes.len() - body_start);
        v3_bytes.extend_from_slice(MAGIC);
        v3_bytes.extend_from_slice(&3u32.to_le_bytes());
        v3_bytes.extend_from_slice(&v4_bytes[body_start..]);

        let v3_path = tmp.path().join("v3.idx");
        std::fs::write(&v3_path, &v3_bytes).unwrap();

        let fast = AddressDb::read_cache_meta(&v3_path).unwrap();
        assert_eq!(fast.cache_version, 3);
        assert_eq!(fast.base_date, None);
        assert_eq!(fast.base_date_label(), "알 수 없음");

        let loaded = AddressDb::load_cache(&v3_path).unwrap();
        assert_eq!(loaded.meta().cache_version, 3);
        assert_eq!(loaded.base_date(), None);
        assert_eq!(loaded.meta().base_date_label(), "알 수 없음");
        assert_eq!(loaded.stats(), db.stats());
    }
}
