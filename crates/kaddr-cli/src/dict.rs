//! 로컬 사용자 사전 (`kaddr-dict.tsv`) — 내가 고친 주소 기억하기.
//!
//! 검토 화면에서 수동 확정·추천 채택하거나 사용자가 직접 등록한 매핑(사내 약칭, 자주 틀리는
//! 거래처 주소, 도로명 개명·신축 건물 등)을 사람도 열어 볼 수 있는 UTF-8 TSV 파일에 저장하고
//! 다음 단건 조회·일괄 정제(`kaddr search --dict`, `kaddr ui`)에서 자동으로 재사용한다.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use kaddr_core::parse::decode;
use kaddr_core::{AddressDb, AddressEntry, Detail};

const HEADER: &str = "pattern\tmgmt_no\troad_address\tdetail\tnote";
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 사용자 사전 한 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictEntry {
    /// 사용자가 입력하는 원본 주소·별칭 패턴
    pub pattern: String,
    /// 영구 불변 25자리 건물관리번호 (DB에 있으면 최신 공식 주소·영문주소·정부 코드로 자동 연결)
    pub mgmt_no: String,
    /// 표시·예비용 표준 도로명주소 (DB에 없는 신축 주소일 때도 사용)
    pub road_address: String,
    /// 고정 상세주소 (비어 있으면 입력 뒤에 붙은 상세주소를 그대로 이어 받는다)
    pub detail: String,
    /// 메모 (예: 거래처 약칭, 검토 탭 수동 확정, 옛 도로명 이력)
    pub note: String,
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

    /// DB 경로를 기준으로 기본 사전 경로(`<폴더>/kaddr-dict.tsv`)를 계산한다.
    pub fn default_path_for(db_path: &Path) -> PathBuf {
        if db_path.is_dir() {
            db_path.join("kaddr-dict.tsv")
        } else {
            db_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join("kaddr-dict.tsv")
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

    fn insert_in_memory(&mut self, entry: DictEntry) {
        let key = Self::normalize_key(&entry.pattern);
        if key.is_empty() {
            return;
        }
        if let Some(&idx) = self.by_key.get(&key) {
            self.entries[idx] = entry;
        } else {
            let idx = self.entries.len();
            self.entries.push(entry);
            self.by_key.insert(key, idx);
        }
    }

    /// 항목을 추가하거나 같은 패턴을 갱신하고 디스크에 원자적으로 저장한다.
    pub fn upsert(&mut self, entry: DictEntry) -> Result<()> {
        let key = Self::normalize_key(&entry.pattern);
        if key.is_empty() {
            anyhow::bail!("기억할 입력 패턴이 비어 있습니다");
        }
        if entry.mgmt_no.is_empty() && entry.road_address.is_empty() {
            anyhow::bail!("연결할 표준 주소 또는 건물관리번호가 필요합니다");
        }
        self.insert_in_memory(entry);
        self.save()
    }

    /// 패턴에 해당하는 항목을 삭제하고 디스크에 저장한다. 삭제된 항목이 있으면 `true`.
    pub fn remove(&mut self, pattern: &str) -> Result<bool> {
        let key = Self::normalize_key(pattern);
        let Some(idx) = self.by_key.remove(&key) else {
            return Ok(false);
        };
        self.entries.remove(idx);
        self.by_key.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.by_key.insert(Self::normalize_key(&e.pattern), i);
        }
        self.save()?;
        Ok(true)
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

        // 앞부분 패턴 + 뒤쪽 상세주소 일치 (가장 긴 패턴 우선)
        let mut best: Option<(usize, &DictEntry, &str)> = None;
        for (key, &idx) in &self.by_key {
            let entry = &self.entries[idx];
            if !entry.detail.is_empty() || key.len() >= norm.len() {
                continue;
            }
            let Some(rest) = norm.strip_prefix(key.as_str()) else {
                continue;
            };
            let sep_ok = rest.starts_with(' ') || rest.starts_with(',');
            if !sep_ok {
                continue;
            }
            let trailing = rest.trim_start_matches([' ', ',']).trim();
            if trailing.is_empty() {
                continue;
            }
            if best.is_none_or(|(best_len, _, _)| key.len() > best_len) {
                best = Some((key.len(), entry, trailing));
            }
        }
        best.map(|(_, entry, trailing)| DictHit {
            entry,
            detail: trailing.to_owned(),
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

    fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .with_context(|| format!("사전 폴더를 만들지 못했습니다: {}", parent.display()))?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = PathBuf::from(tmp_os);

        let content = self.to_tsv();
        let write_res = (|| -> std::io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(content.as_bytes())?;
            file.flush()
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err)
                .with_context(|| format!("사용자 사전을 저장하지 못했습니다: {}", path.display()));
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!("사용자 사전 파일을 교체하지 못했습니다: {}", path.display())
            });
        }
        Ok(())
    }
}

/// 사용자 사전 항목의 `mgmt_no`로 DB 항목을 찾는다.
pub fn resolve_entry<'a>(db: &'a AddressDb, entry: &DictEntry) -> Option<AddressEntry<'a>> {
    if !entry.mgmt_no.is_empty() {
        if let Some(found) = db.get(&entry.mgmt_no) {
            return Some(found);
        }
    }
    if !entry.road_address.is_empty() {
        let res = db.search(&entry.road_address);
        if res.status == kaddr_core::Status::Confirmed {
            return res.candidates.into_iter().next();
        }
    }
    None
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
        let text = detail.text();
        if !text.is_empty() {
            return (text, Some(detail));
        }
    }
    (trimmed.to_owned(), None)
}

/// 사전 적중 시 상세주소 문자열을 DB 표준 상세주소로 정규화한다 (`3F` → `3층` 등).
pub fn normalize_hit_detail(
    db: &AddressDb,
    entry: Option<AddressEntry<'_>>,
    raw_detail: &str,
) -> String {
    parse_hit_detail(db, entry, raw_detail).0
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
            "kaddr-dict-test-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("kaddr-dict.tsv");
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
}
