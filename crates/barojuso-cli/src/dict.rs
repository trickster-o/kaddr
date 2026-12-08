//! 로컬 사용자 사전 (`barojuso-dict.tsv`) — 내가 고친 주소 기억하기.
//!
//! 검토 화면에서 수동 확정·추천 채택하거나 사용자가 직접 등록한 매핑(사내 약칭, 자주 틀리는
//! 거래처 주소 등)을 사람도 열어 볼 수 있는 UTF-8 TSV 파일에 저장하고
//! 다음 단건 조회·일괄 정제(`baro search --dict`, `baro ui`)에서 자동으로 재사용한다.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use barojuso_core::parse::decode;
use barojuso_core::{AddressDb, AddressEntry, Detail, Status};

const HEADER: &str = "pattern\tmgmt_no\troad_address\tdetail\tnote";
/// 사전 파일 이름
pub const DICT_FILE: &str = "barojuso-dict.tsv";
/// 다른 프로세스가 잡은 사전 잠금을 기다리는 최대 시간
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// 이보다 오래된 잠금 파일은 비정상 종료로 남은 것으로 보고 지운다.
/// 정상 잠금은 파일 하나를 다시 쓰는 동안(수 밀리초)만 유지된다.
const LOCK_STALE: Duration = Duration::from_secs(60);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 사용자 사전 한 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictEntry {
    /// 사용자가 입력하는 원본 주소·별칭 패턴
    pub pattern: String,
    /// 영구 불변 25자리 건물관리번호 (DB에 있으면 최신 공식 주소·영문주소·정부 코드로 자동 연결)
    pub mgmt_no: String,
    /// 표시·예비용 표준 도로명주소. 관리번호가 없으면 이 주소를 검색해 하나로 확정될 때만 적용한다
    /// (DB에 없는 주소는 확인할 수 없으므로 적용하지 않는다).
    pub road_address: String,
    /// 고정 상세주소 (비어 있으면 입력 뒤에 붙은 상세주소를 그대로 이어 받는다)
    pub detail: String,
    /// 메모 (예: 거래처 약칭, 검토 탭 수동 확정, 옛 도로명 이력)
    pub note: String,
}

/// DB와 대조해 확정해도 된다고 확인한 사전 적중. [`UserDict::find`]가 만든다.
#[derive(Clone)]
pub struct DictMatch<'d, 'db> {
    pub entry: &'d DictEntry,
    /// 사전 항목이 가리키는 현재(폐지되지 않은) 주소
    pub address: AddressEntry<'db>,
    /// 표준 표기로 정리한 상세주소 (`3F` → `3층`)
    pub detail_text: String,
    pub detail: Option<Detail>,
    /// 정확 일치인지(`false`이면 앞부분 패턴 + 뒤쪽 상세주소 매칭)
    pub prefix_match: bool,
}

/// 사전 항목이 DB의 어떤 주소와 이어지는지.
#[derive(Clone, Copy)]
pub enum DbLink<'a> {
    /// 현재 주소와 이어진다.
    Active(AddressEntry<'a>),
    /// 관리번호가 가리키는 주소가 폐지되었다.
    Abolished,
    /// DB에서 찾지 못했다(없는 관리번호, 확정되지 않는 저장 주소).
    Missing,
}

impl DbLink<'_> {
    /// API·화면에 쓰는 상태 이름: `active`, `abolished`, `missing`.
    pub fn key(&self) -> &'static str {
        match self {
            DbLink::Active(_) => "active",
            DbLink::Abolished => "abolished",
            DbLink::Missing => "missing",
        }
    }
}

/// 사용자 사전 매칭 결과.
#[derive(Debug, Clone)]
pub struct DictHit<'a> {
    pub entry: &'a DictEntry,
    /// 적용할 상세주소 문자열 (사전 고정 상세주소 또는 입력 뒤쪽 상세주소)
    pub detail: String,
    /// 정확 일치인지(`false`이면 앞부분 패턴 + 뒤쪽 상세주소 매칭)
    pub prefix_match: bool,
}

/// 로컬 사용자 사전.
#[derive(Debug, Default, Clone)]
pub struct UserDict {
    path: Option<PathBuf>,
    entries: Vec<DictEntry>,
    by_key: HashMap<String, usize>,
}

impl UserDict {
    /// 파일에 저장하지 않는 메모리 전용 빈 사전 (테스트용).
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// 파일에서 사용자 사전을 읽는다. 파일이 아직 없으면 빈 사전을 돌려주고,
    /// 처음 항목을 저장할 때 파일을 만든다.
    pub fn load(path: PathBuf) -> Result<Self> {
        let mut dict = Self {
            path: Some(path.clone()),
            entries: Vec::new(),
            by_key: HashMap::new(),
        };
        if !path.exists() {
            return Ok(dict);
        }
        let bytes = fs::read(&path)
            .with_context(|| format!("사용자 사전 파일을 읽지 못했습니다: {}", path.display()))?;
        let text = decode(&bytes);
        for line in text.lines() {
            let trimmed = line.trim_matches(|c: char| c == '\r' || c == '\u{feff}');
            if trimmed.trim().is_empty() || trimmed.trim_start().starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = trimmed.split('\t').collect();
            if cols.first().map(|s| s.trim()) == Some("pattern") {
                continue;
            }
            let pattern = cols.first().map(|s| s.trim()).unwrap_or("");
            if pattern.is_empty() {
                continue;
            }
            let entry = DictEntry {
                pattern: pattern.to_owned(),
                mgmt_no: cols.get(1).map(|s| s.trim()).unwrap_or("").to_owned(),
                road_address: cols.get(2).map(|s| s.trim()).unwrap_or("").to_owned(),
                detail: cols.get(3).map(|s| s.trim()).unwrap_or("").to_owned(),
                note: cols.get(4).map(|s| s.trim()).unwrap_or("").to_owned(),
            };
            dict.insert_in_memory(entry);
        }
        Ok(dict)
    }

    /// 이전 버전이 쓰던 사전 경로(주소DB 옆 `<폴더>/barojuso-dict.tsv`).
    pub fn legacy_path_for(db_path: &Path) -> PathBuf {
        if db_path.is_dir() {
            db_path.join(DICT_FILE)
        } else {
            db_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join(DICT_FILE)
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn entries(&self) -> &[DictEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 입력 문자열을 사전 비교 키로 정규화한다 (공백 압축·ASCII 소문자).
    pub fn normalize_key(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut prev_space = true;
        for c in input.chars() {
            if c == '\u{feff}' {
                continue;
            }
            if c.is_whitespace() {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
                prev_space = false;
            }
        }
        if out.ends_with(' ') {
            out.pop();
        }
        out
    }

    /// 메모리에서만 항목을 넣거나 바꾸고, 같은 패턴의 이전 항목을 돌려준다.
    fn insert_in_memory(&mut self, entry: DictEntry) -> Option<DictEntry> {
        let key = Self::normalize_key(&entry.pattern);
        if key.is_empty() {
            return None;
        }
        if let Some(&idx) = self.by_key.get(&key) {
            Some(std::mem::replace(&mut self.entries[idx], entry))
        } else {
            let idx = self.entries.len();
            self.entries.push(entry);
            self.by_key.insert(key, idx);
            None
        }
    }

    /// 메모리에서만 항목을 지운다. 지운 항목이 있으면 `true`.
    fn remove_in_memory(&mut self, key: &str) -> bool {
        let Some(idx) = self.by_key.remove(key) else {
            return false;
        };
        self.entries.remove(idx);
        self.by_key.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.by_key.insert(Self::normalize_key(&e.pattern), i);
        }
        true
    }

    /// 항목을 추가하거나 같은 패턴을 갱신하고 디스크에 원자적으로 저장한다.
    /// 같은 패턴의 이전 항목이 있었으면 돌려준다(되돌리기용).
    ///
    /// 저장에 실패하면 현재 사전은 바뀌지 않는다.
    pub fn upsert(&mut self, entry: DictEntry) -> Result<Option<DictEntry>> {
        let key = Self::normalize_key(&entry.pattern);
        if key.is_empty() {
            anyhow::bail!("기억할 입력 패턴이 비어 있습니다");
        }
        if entry.mgmt_no.is_empty() && entry.road_address.is_empty() {
            anyhow::bail!("연결할 표준 주소 또는 건물관리번호가 필요합니다");
        }
        self.modify(|dict| {
            let previous = dict.insert_in_memory(entry);
            (previous, true)
        })
    }

    /// 패턴에 해당하는 항목을 삭제하고 디스크에 저장한다. 삭제된 항목이 있으면 `true`.
    /// 저장에 실패하면 현재 사전은 바뀌지 않는다.
    pub fn remove(&mut self, pattern: &str) -> Result<bool> {
        let key = Self::normalize_key(pattern);
        self.modify(|dict| {
            let removed = dict.remove_in_memory(&key);
            (removed, removed)
        })
    }

    /// 사전을 고친다. 파일에 연결된 사전이면 잠금을 잡고 디스크에서 다시 읽은 뒤 바꾸고 저장하므로,
    /// 다른 프로세스(다른 GUI 창, CLI)가 그사이 저장한 항목을 덮어쓰지 않는다.
    /// `change`는 결과와 저장이 필요한지를 돌려준다. 저장에 성공했을 때만 메모리 사전을 바꾼다.
    fn modify<T>(&mut self, change: impl FnOnce(&mut UserDict) -> (T, bool)) -> Result<T> {
        let Some(path) = self.path.clone() else {
            return Ok(change(self).0);
        };
        let _lock = DictLock::acquire(&path)?;
        let mut next = Self::load(path)?;
        let (out, changed) = change(&mut next);
        if changed {
            next.save()?;
        }
        *self = next;
        Ok(out)
    }

    /// 입력 주소와 일치하는 사용자 사전 항목을 찾는다.
    ///
    /// 1. 전체 문자열 정규화 키 정확 일치
    /// 2. 고정 상세주소가 없는 항목에 대해 `패턴 + 공백/쉼표 + 상세주소` 앞부분 최장 일치
    pub fn lookup(&self, input: &str) -> Option<DictHit<'_>> {
        if self.entries.is_empty() {
            return None;
        }
        let norm = Self::normalize_key(input);
        if norm.is_empty() {
            return None;
        }
        if let Some(&idx) = self.by_key.get(&norm) {
            let entry = &self.entries[idx];
            return Some(DictHit {
                entry,
                detail: entry.detail.clone(),
                prefix_match: false,
            });
        }

        // 앞부분 패턴 + 뒤쪽 상세주소 일치 (가장 긴 패턴 우선).
        // 공백·쉼표 자리마다 그 앞부분을 키로 찾으므로 사전 크기와 상관없이 입력 길이만큼만 찾는다.
        for (pos, c) in norm.char_indices().rev() {
            if c != ' ' && c != ',' {
                continue;
            }
            let Some(&idx) = self.by_key.get(&norm[..pos]) else {
                continue;
            };
            let entry = &self.entries[idx];
            if !entry.detail.is_empty() {
                continue;
            }
            let trailing = norm[pos..].trim_start_matches([' ', ',']).trim();
            if trailing.is_empty() {
                continue;
            }
            return Some(DictHit {
                entry,
                detail: trailing.to_owned(),
                prefix_match: true,
            });
        }
        None
    }

    /// 입력에 맞는 사전 항목을 찾고, DB와 대조해 확정해도 되는 경우만 돌려준다.
    ///
    /// - 항목이 현재 주소와 이어지지 않으면(폐지·미수록) 적용하지 않는다.
    /// - 앞부분 일치는 남은 입력이 동·층·호·건물명 같은 상세주소로만 읽히고,
    ///   원문을 그대로 검색했을 때 다른 건물로 확정되지 않을 때만 적용한다.
    ///   (`가나다로` → 12번 항목이 `가나다로 15-3`까지 잡지 않게 한다)
    ///
    /// `None`이면 호출한 쪽은 일반 검색으로 넘어간다.
    pub fn find<'d, 'db>(&'d self, db: &'db AddressDb, input: &str) -> Option<DictMatch<'d, 'db>> {
        let hit = self.lookup(input)?;
        let DbLink::Active(address) = link_entry(db, hit.entry) else {
            return None;
        };
        if hit.prefix_match && starts_with_bare_number(&hit.detail) {
            // 패턴 바로 뒤의 맨 번호(`12`, `15-3`)는 호수보다 건물번호일 가능성이 크다.
            return None;
        }
        if !hit.prefix_match {
            let (detail_text, detail) = parse_hit_detail(db, Some(address), &hit.detail);
            return Some(DictMatch {
                entry: hit.entry,
                address,
                detail_text,
                detail,
                prefix_match: false,
            });
        }

        let whole = db.search(input);
        if whole.status == Status::Confirmed
            && whole
                .best()
                .is_some_and(|e| e.mgmt_no() != address.mgmt_no())
        {
            return None;
        }
        let probe = db.search(&format!("{} {}", address.road_address(), hit.detail));
        let same_building = probe.status == Status::Confirmed
            && probe
                .best()
                .is_some_and(|e| e.mgmt_no() == address.mgmt_no());
        if !same_building || !probe.detail.other.is_empty() {
            return None;
        }
        let detail_text = probe.detail.text();
        Some(DictMatch {
            entry: hit.entry,
            address,
            detail_text: if detail_text.is_empty() {
                hit.detail.clone()
            } else {
                detail_text
            },
            detail: Some(probe.detail),
            prefix_match: true,
        })
    }

    /// 사전 전체를 UTF-8 TSV 문자열로 직렬화한다.
    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(64 + self.entries.len() * 120);
        out.push_str(HEADER);
        out.push('\n');
        for e in &self.entries {
            out.push_str(&clean_cell(&e.pattern));
            out.push('\t');
            out.push_str(&clean_cell(&e.mgmt_no));
            out.push('\t');
            out.push_str(&clean_cell(&e.road_address));
            out.push('\t');
            out.push_str(&clean_cell(&e.detail));
            out.push('\t');
            out.push_str(&clean_cell(&e.note));
            out.push('\n');
        }
        out
    }

    /// 사전 내용을 가리키는 짧은 버전 값(내용의 FNV-1a 64비트 해시, 16진수 16자리).
    /// 내용이 같으면 같고, 항목이 하나라도 바뀌면 달라진다. 감사 기록에 쓴다.
    pub fn revision(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.to_tsv().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        write_private_atomic(path, self.to_tsv().as_bytes())
            .with_context(|| format!("사용자 사전을 저장하지 못했습니다: {}", path.display()))
    }
}

/// 사용자별 앱 데이터 폴더(`barojuso` 하위 폴더). 찾지 못하면 `None`.
///
/// - Windows: `%LOCALAPPDATA%\barojuso`
/// - macOS: `~/Library/Application Support/barojuso`
/// - 그 밖: `$XDG_DATA_HOME/barojuso` 또는 `~/.local/share/barojuso`
///
/// 예전 이름(`kaddr`)으로 쓰던 폴더가 있으면 처음 한 번 새 이름으로 옮긴다([`move_legacy_app_dir`]).
pub fn app_data_dir() -> Option<PathBuf> {
    let dir = app_data_dir_from(|key| std::env::var_os(key))?;
    move_legacy_app_dir(&dir);
    Some(dir)
}

/// 예전 이름으로 쓰던 앱 데이터 폴더 이름.
const LEGACY_APP_DIR: &str = "kaddr";

/// 예전 이름으로 쓰던 파일과 지금 이름. 캐시·백업·옛 주소 기록·사전·작업 기록을 옮긴다.
const LEGACY_FILES: [(&str, &str); 8] = [
    ("kaddr.idx", "barojuso.idx"),
    ("kaddr.idx.prev", "barojuso.idx.prev"),
    ("kaddr.idx.prev2", "barojuso.idx.prev2"),
    ("kaddr-history.tsv", "barojuso-history.tsv"),
    ("kaddr-dict.tsv", "barojuso-dict.tsv"),
    ("kaddr-dict.tsv.lock", "barojuso-dict.tsv.lock"),
    ("kaddr-audit.jsonl", "barojuso-audit.jsonl"),
    ("kaddr-audit.1.jsonl", "barojuso-audit.1.jsonl"),
];

/// 새 폴더가 아직 없고 같은 위치에 예전 이름의 폴더가 있으면, 그 폴더와 안의 파일 이름을 새 이름으로 바꾼다.
/// 옮기지 못하면(다른 프로그램이 파일을 쓰는 중 등) 알리고 넘어간다. 파일은 지우지 않는다.
fn move_legacy_app_dir(dir: &Path) {
    let Some(legacy) = dir.parent().map(|p| p.join(LEGACY_APP_DIR)) else {
        return;
    };
    if dir.exists() || !legacy.is_dir() {
        return;
    }
    if let Err(err) = fs::rename(&legacy, dir) {
        eprintln!(
            "참고: 예전 데이터 폴더를 새 이름으로 옮기지 못했습니다({err}). 예전 프로그램을 모두 끈 뒤 다시 실행해 주세요: {}",
            legacy.display()
        );
        return;
    }
    for (old, new) in LEGACY_FILES {
        let (from, to) = (dir.join(old), dir.join(new));
        if from.is_file() && !to.exists() {
            if let Err(err) = fs::rename(&from, &to) {
                eprintln!(
                    "참고: {}의 이름을 {new}(으)로 바꾸지 못했습니다: {err}",
                    from.display()
                );
            }
        }
    }
}

fn app_data_dir_from(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let abs = |key: &str| {
        var(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        abs("LOCALAPPDATA").or_else(|| abs("APPDATA"))
    } else if cfg!(target_os = "macos") {
        abs("HOME").map(|home| home.join("Library").join("Application Support"))
    } else {
        abs("XDG_DATA_HOME").or_else(|| abs("HOME").map(|home| home.join(".local").join("share")))
    };
    base.map(|b| b.join("barojuso"))
}

/// `--dict`를 주지 않았을 때 쓸 사전 경로와, 사용자에게 알릴 안내문을 정한다.
///
/// 사용자별 앱 데이터 폴더의 [`DICT_FILE`]을 쓴다. 이전 버전이 주소DB 옆에 둔 사전이 있고
/// 새 위치에는 아직 없으면 새 위치로 복사한다. 이전 파일은 지우지 않고 안내만 한다.
pub fn resolve_default_path(db_path: &Path) -> (PathBuf, Option<String>) {
    resolve_default_path_in(app_data_dir().as_deref(), db_path)
}

fn resolve_default_path_in(app_dir: Option<&Path>, db_path: &Path) -> (PathBuf, Option<String>) {
    let legacy = UserDict::legacy_path_for(db_path);
    let Some(app_dir) = app_dir else {
        let note = format!(
            "참고: 사용자 데이터 폴더를 찾지 못해 주소DB 옆 사전 파일을 씁니다: {}",
            legacy.display()
        );
        return (legacy, Some(note));
    };
    let path = app_dir.join(DICT_FILE);
    if path == legacy || !legacy.is_file() {
        return (path, None);
    }
    if path.exists() {
        let note = format!(
            "참고: 주소DB 옆의 이전 사전 파일은 쓰지 않습니다. 지금 쓰는 사전은 {}입니다. 이전 파일이 필요 없으면 지워도 됩니다: {}",
            path.display(),
            legacy.display()
        );
        return (path, Some(note));
    }
    let copied = fs::read(&legacy).and_then(|bytes| write_private_atomic(&path, &bytes));
    match copied {
        Ok(()) => {
            let note = format!(
                "사전 파일을 사용자 데이터 폴더로 복사했습니다: {} → {}. 이전 파일은 더 이상 쓰지 않으니 확인한 뒤 지워도 됩니다",
                legacy.display(),
                path.display()
            );
            (path, Some(note))
        }
        Err(err) => {
            let note = format!(
                "경고: 사전 파일을 사용자 데이터 폴더({})로 복사하지 못해 이전 위치를 계속 씁니다 ({err}): {}",
                app_dir.display(),
                legacy.display()
            );
            (legacy, Some(note))
        }
    }
}

/// 폴더를 만든다. Unix에서는 새로 만드는 폴더를 소유자만 열 수 있게(0700) 만든다.
pub(crate) fn ensure_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// 같은 폴더의 임시 파일에 쓴 뒤 `path`로 바꿔 넣는다. 쓰는 도중 실패해도 기존 파일은 그대로다.
/// Unix에서 새 파일은 소유자만 읽고 쓸 수 있게(0600) 만들고, 이미 있던 파일은 원래 권한을 이어받는다.
fn write_private_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);

    let written = (|| -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            if let Ok(meta) = fs::metadata(path) {
                file.set_permissions(meta.permissions())?;
            }
        }
        Ok(())
    })();
    let result = written.and_then(|()| fs::rename(&tmp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// 사전 파일 옆의 잠금 파일(`barojuso-dict.tsv.lock`). 여러 프로세스가 같은 사전을 고칠 때
/// 한 번에 하나만 읽고-고치고-저장하게 한다. 놓으면(drop) 잠금 파일을 지운다.
struct DictLock {
    path: PathBuf,
}

impl DictLock {
    fn acquire(dict_path: &Path) -> Result<Self> {
        let mut lock_os = dict_path.as_os_str().to_os_string();
        lock_os.push(".lock");
        let path = PathBuf::from(lock_os);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            ensure_dir(parent)
                .with_context(|| format!("사전 폴더를 만들지 못했습니다: {}", parent.display()))?;
        }
        let started = Instant::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self { path });
                }
                // Windows는 지우는 중인 파일을 다시 만들 때 권한 오류를 낼 수 있어 함께 기다린다.
                Err(err)
                    if err.kind() == io::ErrorKind::AlreadyExists
                        || (err.kind() == io::ErrorKind::PermissionDenied && path.exists()) =>
                {
                    if lock_is_stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if started.elapsed() >= LOCK_WAIT {
                        anyhow::bail!(
                            "다른 프로그램이 사용자 사전을 고치는 중입니다. 잠시 후 다시 시도해 주세요. \
                             계속 실패하면 바로주소를 모두 끈 뒤 잠금 파일을 지워 주세요: {}",
                            path.display()
                        );
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("사전 잠금 파일을 만들지 못했습니다: {}", path.display())
                    });
                }
            }
        }
    }
}

impl Drop for DictLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// 잠금 파일이 [`LOCK_STALE`]보다 오래되었는지.
fn lock_is_stale(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > LOCK_STALE)
}

/// 첫 토큰이 `12`나 `15-3`처럼 숫자(와 하이픈)만으로 되어 있는지.
fn starts_with_bare_number(text: &str) -> bool {
    let first = text.split([' ', ',']).next().unwrap_or("");
    let mut parts = first.splitn(2, '-');
    let main = parts.next().unwrap_or("");
    let sub_ok = parts
        .next()
        .is_none_or(|sub| !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_digit()));
    !main.is_empty() && main.bytes().all(|b| b.is_ascii_digit()) && sub_ok
}

/// 사전 항목이 DB의 어떤 주소와 이어지는지 확인한다.
///
/// 관리번호가 있으면 관리번호로만 판단한다. 관리번호가 가리키는 주소가 폐지되었으면
/// 저장 주소로 다시 찾지 않는다(폐지 후 다른 건물이 같은 주소를 받았을 수 있다).
/// 관리번호가 없으면 저장 주소를 검색해 하나로 확정될 때만 이어진 것으로 본다.
pub fn link_entry<'a>(db: &'a AddressDb, entry: &DictEntry) -> DbLink<'a> {
    if !entry.mgmt_no.is_empty() {
        return match db.get(&entry.mgmt_no) {
            Some(found) if found.is_abolished() => DbLink::Abolished,
            Some(found) => DbLink::Active(found),
            None => DbLink::Missing,
        };
    }
    if !entry.road_address.is_empty() {
        let res = db.search(&entry.road_address);
        if res.status == Status::Confirmed {
            if let Some(found) = res.candidates.into_iter().next() {
                return DbLink::Active(found);
            }
        }
    }
    DbLink::Missing
}

/// 새 DB에서 폐지 또는 미수록이 되는 사용자 사전 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictImpactEntry {
    pub pattern: String,
    pub mgmt_no: String,
    pub road_address: String,
    pub note: String,
    /// 이전 DB에서의 연결 상태 (`active`, `abolished`, `missing`, 이전 DB가 없으면 `unknown`)
    pub old_state: &'static str,
    /// 새 DB에서의 연결 상태 (`abolished`, `missing`)
    pub new_state: &'static str,
}

/// 새 주소DB로 교체할 때 사용자 사전 항목에 미치는 영향 요약.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DictImpact {
    pub total_entries: usize,
    pub active_in_new: usize,
    pub abolished_in_new: usize,
    pub missing_in_new: usize,
    /// 이전 DB에서는 유효(`active`)했으나 새 DB에서 폐지·미수록이 되는 항목 수
    pub newly_broken: usize,
    /// 새 DB에서 폐지 또는 미수록이 되는 항목 목록
    pub broken: Vec<DictImpactEntry>,
}

/// 새 DB로 바꿀 때 사용자 사전 항목 중 폐지·미수록이 되는 항목을 점검한다.
pub fn inspect_impact(
    old_db: Option<&AddressDb>,
    new_db: &AddressDb,
    dict: &UserDict,
) -> DictImpact {
    let mut impact = DictImpact {
        total_entries: dict.entries().len(),
        ..DictImpact::default()
    };
    for entry in dict.entries() {
        let new_link = link_entry(new_db, entry);
        let new_state = match new_link {
            DbLink::Active(_) => {
                impact.active_in_new += 1;
                continue;
            }
            DbLink::Abolished => {
                impact.abolished_in_new += 1;
                "abolished"
            }
            DbLink::Missing => {
                impact.missing_in_new += 1;
                "missing"
            }
        };
        let old_state = old_db
            .map(|old| link_entry(old, entry).key())
            .unwrap_or("unknown");
        if old_state == "active" {
            impact.newly_broken += 1;
        }
        impact.broken.push(DictImpactEntry {
            pattern: entry.pattern.clone(),
            mgmt_no: entry.mgmt_no.clone(),
            road_address: entry.road_address.clone(),
            note: entry.note.clone(),
            old_state,
            new_state,
        });
    }
    impact
}

/// 주소DB와 이어지지 않아 적용되지 않는 사전 항목을 알리는 경고문. 모두 이어지면 `None`.
///
/// 폐지되었거나 DB에 없는 주소를 가리키는 항목은 검색에 쓰이지 않으므로, 사전을 읽을 때
/// 사용자가 알 수 있게 건수와 앞의 몇 개 패턴을 보여 준다.
pub fn inactive_warning(db: &AddressDb, dict: &UserDict) -> Option<String> {
    const SHOWN: usize = 3;
    let mut abolished = 0usize;
    let mut missing = 0usize;
    let mut examples = Vec::new();
    for entry in dict.entries() {
        match link_entry(db, entry) {
            DbLink::Active(_) => continue,
            DbLink::Abolished => abolished += 1,
            DbLink::Missing => missing += 1,
        }
        if examples.len() < SHOWN {
            examples.push(format!("\"{}\"", entry.pattern));
        }
    }
    let total = abolished + missing;
    if total == 0 {
        return None;
    }
    let more = if total > SHOWN {
        format!(" 외 {}개", total - SHOWN)
    } else {
        String::new()
    };
    Some(format!(
        "경고: 내 사전 항목 {total}개는 현재 주소DB와 이어지지 않아 적용되지 않습니다          (폐지 {abolished}, DB에 없음 {missing}). 예: {}{more}",
        examples.join(", ")
    ))
}

/// 사전 적중 시 상세주소 문자열과 파싱된 `Detail`을 함께 돌려준다 (`3F` → `3층` 등).
pub fn parse_hit_detail(
    db: &AddressDb,
    entry: Option<AddressEntry<'_>>,
    raw_detail: &str,
) -> (String, Option<Detail>) {
    let trimmed = raw_detail.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    if let Some(e) = entry {
        let probe = format!("{} {trimmed}", e.road_address());
        let detail = db.search(&probe).detail;
        let text = detail.full_text();
        if !text.is_empty() {
            return (text, Some(detail));
        }
    }
    (trimmed.to_owned(), None)
}

fn clean_cell(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            '\t' | '\r' | '\n' => ' ',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dict_upsert_prefix_lookup_remove_and_disk_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-dict-test-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("barojuso-dict.tsv");
        let _ = fs::remove_dir_all(&dir);
        let mut dict = UserDict::load(path.clone()).unwrap();
        assert!(dict.is_empty());

        dict.upsert(DictEntry {
            pattern: "가상구 우리본사".to_owned(),
            mgmt_no: "1199010100100020000000001".to_owned(),
            road_address: "서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)".to_owned(),
            detail: String::new(),
            note: "사내 약칭".to_owned(),
        })
        .unwrap();

        // 정확 일치 + 공백 정규화
        let exact = dict.lookup("  가상구   우리본사 ").unwrap();
        assert!(!exact.prefix_match);
        assert_eq!(exact.entry.mgmt_no, "1199010100100020000000001");
        assert!(exact.detail.is_empty());

        // 앞부분 패턴 + 뒤쪽 상세주소
        let pref = dict.lookup("가상구 우리본사, 3층 301호").unwrap();
        assert!(pref.prefix_match);
        assert_eq!(pref.detail, "3층 301호");

        // 디스크 재로드 왕복
        let reloaded = UserDict::load(path.clone()).unwrap();
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].note, "사내 약칭");

        // 삭제 후 반영
        let mut reloaded = reloaded;
        assert!(reloaded.remove("가상구 우리본사").unwrap());
        assert!(reloaded.is_empty());
        assert!(UserDict::load(path).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_leaves_dict_unchanged_and_upsert_returns_previous() {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-dict-fail-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 사전 폴더 자리에 파일이 있어 저장이 반드시 실패한다.
        let blocker = dir.join("blocker");
        fs::write(&blocker, "").unwrap();
        let entry = |mgmt: &str| DictEntry {
            pattern: "가상구 우리본사".to_owned(),
            mgmt_no: mgmt.to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: String::new(),
        };

        let mut broken = UserDict::load(blocker.join("barojuso-dict.tsv")).unwrap();
        assert!(broken.upsert(entry("1199010100100020000000001")).is_err());
        assert!(broken.is_empty());
        assert!(broken.lookup("가상구 우리본사").is_none());

        let mut dict = UserDict::load(dir.join("barojuso-dict.tsv")).unwrap();
        assert_eq!(
            dict.upsert(entry("1199010100100020000000001")).unwrap(),
            None
        );
        let previous = dict.upsert(entry("1199010100100010000000001")).unwrap();
        assert_eq!(
            previous.map(|e| e.mgmt_no),
            Some("1199010100100020000000001".to_owned())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-dict-{tag}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_entry(pattern: &str, mgmt_no: &str) -> DictEntry {
        DictEntry {
            pattern: pattern.to_owned(),
            mgmt_no: mgmt_no.to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: String::new(),
        }
    }

    #[test]
    fn two_handles_on_one_file_keep_each_others_changes() {
        let dir = scratch_dir("shared");
        let path = dir.join(DICT_FILE);
        // 같은 파일을 연 두 프로그램(예: GUI 창 두 개)이 번갈아 저장하는 상황
        let mut first = UserDict::load(path.clone()).unwrap();
        let mut second = UserDict::load(path.clone()).unwrap();
        first
            .upsert(sample_entry("가상구 본사", "1199010100100020000000001"))
            .unwrap();
        second
            .upsert(sample_entry("누리구 창고", "1199010100100010000000001"))
            .unwrap();
        // 두 번째 저장이 첫 번째 항목을 지우지 않는다.
        assert_eq!(UserDict::load(path.clone()).unwrap().entries().len(), 2);
        assert_eq!(second.entries().len(), 2);

        // 다른 쪽이 추가한 항목도 지울 수 있다.
        assert!(first.remove("누리구 창고").unwrap());
        let on_disk = UserDict::load(path.clone()).unwrap();
        assert_eq!(on_disk.entries().len(), 1);
        assert_eq!(on_disk.entries()[0].pattern, "가상구 본사");
        // 잠금 파일은 남지 않는다.
        assert!(!dir.join(format!("{DICT_FILE}.lock")).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_lock_left_by_crash_is_cleared() {
        let dir = scratch_dir("stale");
        let path = dir.join(DICT_FILE);
        let lock = dir.join(format!("{DICT_FILE}.lock"));
        let file = fs::File::create(&lock).unwrap();
        file.set_modified(std::time::SystemTime::now() - LOCK_STALE * 2)
            .unwrap();
        drop(file);

        let mut dict = UserDict::load(path.clone()).unwrap();
        dict.upsert(sample_entry("가상구 본사", "1199010100100020000000001"))
            .unwrap();
        assert_eq!(UserDict::load(path).unwrap().entries().len(), 1);
        assert!(!lock.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_path_moves_to_app_data_and_copies_legacy_dict_once() {
        let root = scratch_dir("migrate");
        let db_dir = root.join("db");
        let app_dir = root.join("app");
        fs::create_dir_all(&db_dir).unwrap();
        let db_path = db_dir.join("barojuso.idx");
        let legacy = db_dir.join(DICT_FILE);

        // 이전 사전이 없으면 새 위치만 정하고 아무 파일도 만들지 않는다.
        let (path, note) = resolve_default_path_in(Some(&app_dir), &db_path);
        assert_eq!(path, app_dir.join(DICT_FILE));
        assert!(note.is_none());
        assert!(!path.exists());

        // 이전 사전이 있으면 새 위치로 복사하고, 이전 파일은 남긴다.
        let mut old = UserDict::load(legacy.clone()).unwrap();
        old.upsert(sample_entry("가상구 본사", "1199010100100020000000001"))
            .unwrap();
        let (path, note) = resolve_default_path_in(Some(&app_dir), &db_path);
        assert_eq!(path, app_dir.join(DICT_FILE));
        assert!(note.unwrap().contains("복사했습니다"));
        assert!(legacy.is_file());
        assert_eq!(UserDict::load(path.clone()).unwrap().entries().len(), 1);

        // 이미 옮긴 뒤에는 다시 복사하지 않고(새 사전 내용 유지) 안내만 한다.
        let mut current = UserDict::load(path.clone()).unwrap();
        current
            .upsert(sample_entry("누리구 창고", "1199010100100010000000001"))
            .unwrap();
        let (again, note) = resolve_default_path_in(Some(&app_dir), &db_path);
        assert_eq!(again, path);
        assert!(note.unwrap().contains("쓰지 않습니다"));
        assert_eq!(UserDict::load(path).unwrap().entries().len(), 2);

        // 사용자 데이터 폴더를 모르면 이전 위치를 그대로 쓴다.
        let (fallback, note) = resolve_default_path_in(None, &db_path);
        assert_eq!(fallback, legacy);
        assert!(note.is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn app_data_dir_ignores_empty_and_relative_variables() {
        let root = std::env::temp_dir();
        let root_os = root.clone().into_os_string();
        let only =
            |key: &'static str, value: OsString| move |k: &str| (k == key).then(|| value.clone());
        assert_eq!(app_data_dir_from(|_| None), None);
        assert_eq!(app_data_dir_from(|_| Some(OsString::new())), None);
        assert_eq!(app_data_dir_from(|_| Some("relative".into())), None);
        let key = if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "HOME"
        };
        let found = app_data_dir_from(only(key, root_os)).unwrap();
        assert!(found.starts_with(&root));
        assert!(found.ends_with("barojuso"));
    }

    #[test]
    fn legacy_app_dir_moves_once_with_its_files() {
        let root = std::env::temp_dir().join(format!(
            "barojuso-legacy-dir-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let legacy = root.join(LEGACY_APP_DIR);
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("kaddr-dict.tsv"), "사전").unwrap();
        fs::write(legacy.join("kaddr.idx"), "캐시").unwrap();
        fs::write(legacy.join("다른 파일.txt"), "그대로").unwrap();

        let dir = root.join("barojuso");
        move_legacy_app_dir(&dir);
        assert!(!legacy.exists());
        assert_eq!(fs::read_to_string(dir.join(DICT_FILE)).unwrap(), "사전");
        assert_eq!(
            fs::read_to_string(dir.join("barojuso.idx")).unwrap(),
            "캐시"
        );
        assert!(dir.join("다른 파일.txt").is_file());

        // 새 폴더가 이미 있으면 예전 폴더를 건드리지 않는다.
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("kaddr-dict.tsv"), "나중 것").unwrap();
        move_legacy_app_dir(&dir);
        assert!(legacy.join("kaddr-dict.tsv").is_file());
        assert_eq!(fs::read_to_string(dir.join(DICT_FILE)).unwrap(), "사전");
        let _ = fs::remove_dir_all(&root);
    }
}
