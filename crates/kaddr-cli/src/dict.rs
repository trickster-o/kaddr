//! 로컬 사용자 사전 (`kaddr-dict.tsv`) — 내가 고친 주소 기억하기.
//!
//! 검토 화면에서 수동 확정·추천 채택하거나 사용자가 직접 등록한 매핑(사내 약칭, 자주 틀리는
//! 거래처 주소 등)을 사람도 열어 볼 수 있는 UTF-8 TSV 파일에 저장하고
//! 다음 단건 조회·일괄 정제(`kaddr search --dict`, `kaddr ui`)에서 자동으로 재사용한다.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use kaddr_core::parse::decode;
use kaddr_core::{AddressDb, AddressEntry, Detail, Status};

const HEADER: &str = "pattern\tmgmt_no\troad_address\tdetail\tnote";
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

    /// 항목을 추가하거나 같은 패턴을 갱신하고 디스크에 원자적으로 저장한다.
    /// 같은 패턴의 이전 항목이 있었으면 돌려준다(되돌리기용).
    ///
    /// 바꾼 사본을 먼저 저장하고, 저장에 성공했을 때만 메모리 사전에 반영한다.
    /// 저장에 실패하면 현재 사전은 바뀌지 않는다.
    pub fn upsert(&mut self, entry: DictEntry) -> Result<Option<DictEntry>> {
        let key = Self::normalize_key(&entry.pattern);
        if key.is_empty() {
            anyhow::bail!("기억할 입력 패턴이 비어 있습니다");
        }
        if entry.mgmt_no.is_empty() && entry.road_address.is_empty() {
            anyhow::bail!("연결할 표준 주소 또는 건물관리번호가 필요합니다");
        }
        let mut next = self.clone();
        let previous = next.insert_in_memory(entry);
        next.save()?;
        *self = next;
        Ok(previous)
    }

    /// 패턴에 해당하는 항목을 삭제하고 디스크에 저장한다. 삭제된 항목이 있으면 `true`.
    /// 저장에 실패하면 현재 사전은 바뀌지 않는다.
    pub fn remove(&mut self, pattern: &str) -> Result<bool> {
        let key = Self::normalize_key(pattern);
        if !self.by_key.contains_key(&key) {
            return Ok(false);
        }
        let mut next = self.clone();
        if let Some(idx) = next.by_key.remove(&key) {
            next.entries.remove(idx);
        }
        next.by_key.clear();
        for (i, e) in next.entries.iter().enumerate() {
            next.by_key.insert(Self::normalize_key(&e.pattern), i);
        }
        next.save()?;
        *self = next;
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

    #[test]
    fn failed_save_leaves_dict_unchanged_and_upsert_returns_previous() {
        let dir = std::env::temp_dir().join(format!(
            "kaddr-dict-fail-{}-{}",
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

        let mut broken = UserDict::load(blocker.join("kaddr-dict.tsv")).unwrap();
        assert!(broken.upsert(entry("1199010100100020000000001")).is_err());
        assert!(broken.is_empty());
        assert!(broken.lookup("가상구 우리본사").is_none());

        let mut dict = UserDict::load(dir.join("kaddr-dict.tsv")).unwrap();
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
}
