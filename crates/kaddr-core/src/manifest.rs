//! 주소DB 배포 폴더의 `[자료건수]…txt` 파일 파싱과 적재 건수 검증.
//!
//! 행정안전부 주소DB 전체분 폴더에는 CP949 인코딩의 `[자료건수]주소DB(YYYY년 MM월 DD일 기준).txt`
//! 파일이 포함된다. 기준일과 4개 테이블 전체분 건수, 시도별 건수(도로명주소·지번·부가정보)를 읽어
//! 실제 적재한 [`AddressDb`] 건수와 대조한다.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use crate::db::{AddressDb, LoadReport, read_file, txt_files};
use crate::error::Result;
use crate::index::NONE;
use crate::parse::{self, FileKind};

/// `[자료건수]` 파일에서 읽어 낸 기대 건수와 기준일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountManifest {
    /// 읽은 자료건수 파일 경로
    pub path: PathBuf,
    /// 기준일 (`YYYY-MM-DD`, 예: `2026-11-30`). 본문·파일명 모두에 없으면 `None`.
    pub base_date: Option<String>,
    /// 도로명코드 전체분 건수
    pub road_codes: usize,
    /// 도로명주소 전체분 건수
    pub road_addresses: usize,
    /// 지번 전체분 건수
    pub jibuns: usize,
    /// 부가정보 전체분 건수
    pub extra_infos: usize,
    /// 시도별 도로명주소 건수 (파일에 적힌 라벨 순서)
    pub addresses_by_sido: Vec<(String, usize)>,
    /// 시도별 지번 건수 (파일에 적힌 라벨 순서)
    pub jibuns_by_sido: Vec<(String, usize)>,
    /// 시도별 부가정보 건수 (파일에 적힌 라벨 순서)
    pub extras_by_sido: Vec<(String, usize)>,
}

/// 폴더에서 `[자료건수]` 파일을 찾고 읽은 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestLoad {
    /// 정상적으로 파싱함
    Loaded(CountManifest),
    /// 폴더 안에 `[자료건수]` 파일이 없음
    Missing,
    /// 파일은 있으나 형식을 읽지 못함
    Unparseable { path: PathBuf, reason: String },
}

/// 자료건수 대조 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountItem {
    /// 구분 (`전체`, `도로명주소(시도별)`, `지번(시도별)`, `부가정보(시도별)`)
    pub section: String,
    /// 항목 이름 (테이블명 또는 시도 라벨)
    pub label: String,
    /// `[자료건수]` 파일에 적힌 기대 건수
    pub expected: usize,
    /// 실제 적재된 건수
    pub actual: usize,
}

impl CountItem {
    /// 기대값과 실제값이 일치하는지.
    pub fn is_match(&self) -> bool {
        self.expected == self.actual
    }

    /// `실제 - 기대`.
    pub fn diff(&self) -> isize {
        self.actual as isize - self.expected as isize
    }
}

/// 적재한 주소DB와 `[자료건수]` 파일의 대조 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountVerification {
    pub manifest_path: PathBuf,
    pub base_date: Option<String>,
    /// 비교한 전체 항목 (테이블 전체 4건 + 시도별 항목 + 누락/미연결 항목)
    pub items: Vec<CountItem>,
    /// 기대값과 실제값이 다른 항목만 추린 목록
    pub mismatches: Vec<CountItem>,
}

impl CountVerification {
    /// 모든 항목이 기대 건수와 정확히 일치하는지.
    pub fn is_ok(&self) -> bool {
        self.mismatches.is_empty()
    }

    /// 불일치 항목을 사람이 읽는 한 줄 문장 목록으로 돌려준다.
    pub fn mismatch_lines(&self) -> Vec<String> {
        self.mismatches
            .iter()
            .map(|item| {
                let diff = item.diff();
                let sign = if diff >= 0 { "+" } else { "" };
                format!(
                    "[{}] {}: 기대 {}건 / 실제 {}건 (차이 {}{}건)",
                    item.section, item.label, item.expected, item.actual, sign, diff
                )
            })
            .collect()
    }
}

/// 폴더에서 `[자료건수]…txt` 파일을 찾아 파싱한다.
pub fn load_manifest_from_dir(dir: impl AsRef<Path>) -> Result<ManifestLoad> {
    let files = txt_files(dir.as_ref())?;
    let mut candidates: Vec<PathBuf> = files
        .into_iter()
        .filter(|p| {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            name.contains("자료건수")
        })
        .collect();
    // `[자료건수]`로 시작하는 파일을 우선한다.
    candidates.sort_by_key(|p| {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        (!name.starts_with("[자료건수]"), p.clone())
    });

    let Some(path) = candidates.into_iter().next() else {
        return Ok(ManifestLoad::Missing);
    };

    let bytes = read_file(&path)?;
    let text = parse::decode(&bytes);
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    match parse_manifest_text(&text, Some(&file_name), path.clone()) {
        Ok(manifest) => Ok(ManifestLoad::Loaded(manifest)),
        Err(reason) => Ok(ManifestLoad::Unparseable { path, reason }),
    }
}

/// `[자료건수]` 텍스트 내용을 파싱한다.
pub fn parse_manifest_text(
    text: &str,
    filename_hint: Option<&str>,
    path: PathBuf,
) -> std::result::Result<CountManifest, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        RoadCode,
        RoadAddress,
        Jibun,
        ExtraInfo,
    }

    let mut base_date: Option<String> = None;
    let mut section = Section::None;
    let mut road_codes: Option<usize> = None;
    let mut road_addresses: Option<usize> = None;
    let mut jibuns: Option<usize> = None;
    let mut extra_infos: Option<usize> = None;
    let mut addresses_by_sido: Vec<(String, usize)> = Vec::new();
    let mut jibuns_by_sido: Vec<(String, usize)> = Vec::new();
    let mut extras_by_sido: Vec<(String, usize)> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if line.is_empty() {
            continue;
        }
        // 각주 시작이면 본문 표 파싱을 마친다.
        if line.starts_with('※') {
            break;
        }
        if base_date.is_none() {
            if let Some(d) = extract_iso_date(line) {
                base_date = Some(d);
            }
        }
        if line.chars().all(|c| c == '-' || c == '=' || c == '─') {
            continue;
        }

        if let Some(next_sec) = detect_section(line) {
            section = match next_sec {
                1 => Section::RoadCode,
                2 => Section::RoadAddress,
                3 => Section::Jibun,
                4 => Section::ExtraInfo,
                _ => section,
            };
            continue;
        }

        if section == Section::None {
            continue;
        }

        let Some((lhs, rhs)) = line.split_once(':') else {
            continue;
        };
        let key = lhs.trim();
        if key.is_empty() || key.contains("변동분") {
            continue;
        }
        let Some(count) = parse_count_number(rhs) else {
            continue;
        };

        if key == "전체분" {
            match section {
                Section::RoadCode => road_codes = Some(count),
                Section::RoadAddress => road_addresses = Some(count),
                Section::Jibun => jibuns = Some(count),
                Section::ExtraInfo => extra_infos = Some(count),
                Section::None => {}
            }
            continue;
        }

        match section {
            Section::RoadAddress => addresses_by_sido.push((key.to_owned(), count)),
            Section::Jibun => jibuns_by_sido.push((key.to_owned(), count)),
            Section::ExtraInfo => extras_by_sido.push((key.to_owned(), count)),
            Section::RoadCode | Section::None => {}
        }
    }

    if base_date.is_none() {
        if let Some(name) = filename_hint {
            base_date = extract_iso_date(name);
        }
    }

    let missing_sections: Vec<&str> = [
        (road_codes.is_none(), "1.도로명코드"),
        (road_addresses.is_none(), "2.주소"),
        (jibuns.is_none(), "3.지번"),
        (extra_infos.is_none(), "4.부가정보"),
    ]
    .into_iter()
    .filter_map(|(missing, name)| missing.then_some(name))
    .collect();

    if !missing_sections.is_empty() {
        return Err(format!(
            "전체분 건수 항목을 찾지 못했습니다 ({})",
            missing_sections.join(", ")
        ));
    }

    Ok(CountManifest {
        path,
        base_date,
        road_codes: road_codes.unwrap_or(0),
        road_addresses: road_addresses.unwrap_or(0),
        jibuns: jibuns.unwrap_or(0),
        extra_infos: extra_infos.unwrap_or(0),
        addresses_by_sido,
        jibuns_by_sido,
        extras_by_sido,
    })
}

/// 적재한 [`AddressDb`]의 실제 건수를 [`CountManifest`]와 대조한다.
///
/// `load_report`가 주어지면 파일에서 읽은 원본 행 수와 DB 저장 건수의 차이(예: 중복 도로명코드)도
/// 함께 반영한다. 시도별 건수는 행안부 배포 파일 기준인 건물의 도로명코드 시도명으로 집계한다.
pub fn verify_counts(
    db: &AddressDb,
    manifest: &CountManifest,
    load_report: Option<&LoadReport>,
) -> CountVerification {
    let stats = db.stats();
    let raw_road_codes = load_report
        .map(|r| {
            r.loaded
                .iter()
                .filter(|(_, k, _)| *k == FileKind::RoadCode)
                .map(|(_, _, n)| *n)
                .sum::<usize>()
        })
        .unwrap_or(stats.road_codes);

    let mut items = Vec::with_capacity(
        4 + manifest.addresses_by_sido.len()
            + manifest.jibuns_by_sido.len()
            + manifest.extras_by_sido.len(),
    );

    items.push(CountItem {
        section: "전체".to_owned(),
        label: "도로명코드".to_owned(),
        expected: manifest.road_codes,
        actual: raw_road_codes,
    });
    if raw_road_codes != stats.road_codes {
        items.push(CountItem {
            section: "전체".to_owned(),
            label: "도로명코드(고유 키)".to_owned(),
            expected: manifest.road_codes,
            actual: stats.road_codes,
        });
    }
    items.push(CountItem {
        section: "전체".to_owned(),
        label: "도로명주소".to_owned(),
        expected: manifest.road_addresses,
        actual: stats.road_addresses,
    });
    items.push(CountItem {
        section: "전체".to_owned(),
        label: "지번".to_owned(),
        expected: manifest.jibuns,
        actual: stats.jibuns,
    });
    items.push(CountItem {
        section: "전체".to_owned(),
        label: "부가정보".to_owned(),
        expected: manifest.extra_infos,
        actual: stats.extra_infos,
    });

    // 시도별 실제 건수 집계 (건물의 도로명코드 시도명 기준).
    let actual_sido = collect_sido_counts(db);

    verify_sido_section(
        "도로명주소(시도별)",
        &manifest.addresses_by_sido,
        &actual_sido.addresses,
        actual_sido.orphan_addresses,
        &mut items,
    );
    verify_sido_section(
        "지번(시도별)",
        &manifest.jibuns_by_sido,
        &actual_sido.jibuns,
        actual_sido.orphan_jibuns,
        &mut items,
    );
    verify_sido_section(
        "부가정보(시도별)",
        &manifest.extras_by_sido,
        &actual_sido.extras,
        actual_sido.orphan_extras,
        &mut items,
    );

    let mismatches = items.iter().filter(|it| !it.is_match()).cloned().collect();

    CountVerification {
        manifest_path: manifest.path.clone(),
        base_date: manifest.base_date.clone(),
        items,
        mismatches,
    }
}

/// 두 기준일(`YYYY-MM-DD`)을 비교한다. 둘 중 하나라도 형식이 없거나 다르면 `None`.
pub fn compare_base_dates(current: Option<&str>, next: Option<&str>) -> Option<Ordering> {
    let cur = current.filter(|s| is_iso_date(s))?;
    let nxt = next.filter(|s| is_iso_date(s))?;
    Some(cur.cmp(nxt))
}

/// 새 기준일이 현재 기준일보다 오래되었는지 (`next < current`).
pub fn is_older_base_date(current: Option<&str>, next: Option<&str>) -> bool {
    compare_base_dates(current, next) == Some(Ordering::Greater)
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

struct SidoActualCounts {
    addresses: BTreeMap<String, usize>,
    jibuns: BTreeMap<String, usize>,
    extras: BTreeMap<String, usize>,
    orphan_addresses: usize,
    orphan_jibuns: usize,
    orphan_extras: usize,
}

fn collect_sido_counts(db: &AddressDb) -> SidoActualCounts {
    let index = db.index();
    let mut addresses: BTreeMap<String, usize> = BTreeMap::new();
    let mut jibuns: BTreeMap<String, usize> = BTreeMap::new();
    let mut extras: BTreeMap<String, usize> = BTreeMap::new();
    let mut orphan_addresses = 0usize;
    let mut linked_jibuns = 0usize;
    let mut linked_extras = 0usize;

    for i in 0..db.addrs.len() {
        let road_idx = index.road_of[i];
        let (j_start, j_end) = index.jibun_range[i];
        let j_cnt = (j_end - j_start) as usize;
        let has_extra = index.extra_of[i] != NONE;

        if road_idx == NONE {
            orphan_addresses += 1;
            continue;
        }
        let sido = db.names.get(db.roads[road_idx as usize].sido);
        *addresses.entry(sido.to_owned()).or_insert(0) += 1;
        if j_cnt > 0 {
            *jibuns.entry(sido.to_owned()).or_insert(0) += j_cnt;
            linked_jibuns += j_cnt;
        }
        if has_extra {
            *extras.entry(sido.to_owned()).or_insert(0) += 1;
            linked_extras += 1;
        }
    }

    SidoActualCounts {
        addresses,
        jibuns,
        extras,
        orphan_addresses,
        orphan_jibuns: db.jibuns.len().saturating_sub(linked_jibuns),
        orphan_extras: db.extras.len().saturating_sub(linked_extras),
    }
}

fn verify_sido_section(
    section: &str,
    expected_list: &[(String, usize)],
    actual_map: &BTreeMap<String, usize>,
    orphan_count: usize,
    out: &mut Vec<CountItem>,
) {
    if expected_list.is_empty() {
        return;
    }
    let db_sidos: Vec<String> = actual_map.keys().cloned().collect();
    let mut matched_sidos: HashSet<String> = HashSet::new();

    for (label, expected) in expected_list {
        let resolved = resolve_manifest_sido(label, &db_sidos);
        let actual = match resolved {
            Some(ref official) => {
                matched_sidos.insert(official.clone());
                actual_map.get(official).copied().unwrap_or(0)
            }
            None => 0,
        };
        out.push(CountItem {
            section: section.to_owned(),
            label: label.clone(),
            expected: *expected,
            actual,
        });
    }

    // 자료건수 표에 없는데 실제 DB에 들어 있는 시도가 있으면 누락으로 알린다.
    for (sido, &actual) in actual_map {
        if !matched_sidos.contains(sido) && actual > 0 {
            out.push(CountItem {
                section: section.to_owned(),
                label: format!("{sido}(목록 외)"),
                expected: 0,
                actual,
            });
        }
    }
    if orphan_count > 0 {
        out.push(CountItem {
            section: section.to_owned(),
            label: "미연결".to_owned(),
            expected: 0,
            actual: orphan_count,
        });
    }
}

/// `[자료건수]` 파일의 시도 약칭(`서울`, `전남광주`, `경기` 등)을 DB의 공식 시도명으로 대응한다.
fn resolve_manifest_sido(label: &str, db_sidos: &[String]) -> Option<String> {
    if let Some(exact) = db_sidos.iter().find(|s| s.as_str() == label) {
        return Some(exact.clone());
    }
    let candidates: &[&str] = match label {
        "서울" => &["서울특별시"],
        "부산" => &["부산광역시"],
        "대구" => &["대구광역시"],
        "인천" => &["인천광역시"],
        "전남광주" | "광주전남" => &["전남광주통합특별시"],
        "광주" => &["광주광역시"],
        "대전" => &["대전광역시"],
        "울산" => &["울산광역시"],
        "세종" => &["세종특별자치시"],
        "경기" => &["경기도"],
        "강원" => &["강원특별자치도", "강원도"],
        "충북" => &["충청북도"],
        "충남" => &["충청남도"],
        "전북" => &["전북특별자치도", "전라북도"],
        "전남" => &["전라남도"],
        "경북" => &["경상북도"],
        "경남" => &["경상남도"],
        "제주" => &["제주특별자치도", "제주도"],
        _ => &[],
    };
    for &cand in candidates {
        if let Some(found) = db_sidos.iter().find(|s| s.as_str() == cand) {
            return Some(found.clone());
        }
    }
    // 가상 지명 등 테스트용 약칭: 접두 + 시도 접미사가 유일하게 맞으면 연결한다.
    let mut prefix_matches = db_sidos.iter().filter(|s| {
        if let Some(rest) = s.strip_prefix(label) {
            matches!(
                rest,
                "특별시" | "광역시" | "특별자치시" | "특별자치도" | "통합특별시" | "도"
            )
        } else {
            false
        }
    });
    if let Some(first) = prefix_matches.next() {
        if prefix_matches.next().is_none() {
            return Some(first.clone());
        }
    }
    None
}

fn detect_section(line: &str) -> Option<u8> {
    let trimmed = line.trim();
    let (num, rest) = trimmed.split_once('.')?;
    let n: u8 = num.trim().parse().ok()?;
    let title = rest.trim();
    match n {
        1 if title.contains("도로명코드") => Some(1),
        2 if title.contains("주소") => Some(2),
        3 if title.contains("지번") => Some(3),
        4 if title.contains("부가정보") => Some(4),
        _ => None,
    }
}

fn parse_count_number(raw: &str) -> Option<usize> {
    let trimmed = raw.trim().trim_end_matches('건').trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut digits = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c == ',' || c == '_' {
            continue;
        } else {
            return None;
        }
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// 문장이나 파일명에서 `YYYY년 MM월 DD일` 또는 `YYYY-MM-DD` 날짜를 찾아 `YYYY-MM-DD`로 정규화한다.
pub(crate) fn extract_iso_date(text: &str) -> Option<String> {
    // 1. `YYYY년 M월 D일` 형태
    if let Some(y_pos) = text.find('년') {
        let before_y = &text[..y_pos];
        let y_digits: String = before_y
            .chars()
            .rev()
            .skip_while(|c| c.is_whitespace())
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if y_digits.len() == 4 {
            let after_y = &text[y_pos + '년'.len_utf8()..];
            if let Some(m_pos) = after_y.find('월') {
                let m_str = after_y[..m_pos].trim();
                let after_m = &after_y[m_pos + '월'.len_utf8()..];
                if let Some(d_pos) = after_m.find('일') {
                    let d_str = after_m[..d_pos].trim();
                    if let (Ok(y), Ok(m), Ok(d)) = (
                        y_digits.parse::<u32>(),
                        m_str.parse::<u32>(),
                        d_str.parse::<u32>(),
                    ) {
                        if valid_ymd(y, m, d) {
                            return Some(format!("{y:04}-{m:02}-{d:02}"));
                        }
                    }
                }
            }
        }
    }

    // 2. `YYYY-MM-DD` 또는 `YYYY.MM.DD` 형태
    let bytes = text.as_bytes();
    if bytes.len() >= 10 {
        for i in 0..=bytes.len() - 10 {
            let sep = bytes[i + 4];
            if (sep == b'-' || sep == b'.')
                && bytes[i + 7] == sep
                && bytes[i..i + 4].iter().all(u8::is_ascii_digit)
                && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
                && bytes[i + 8..i + 10].iter().all(u8::is_ascii_digit)
            {
                let y = text[i..i + 4].parse::<u32>().ok()?;
                let m = text[i + 5..i + 7].parse::<u32>().ok()?;
                let d = text[i + 8..i + 10].parse::<u32>().ok()?;
                if valid_ymd(y, m, d) {
                    return Some(format!("{y:04}-{m:02}-{d:02}"));
                }
            }
        }
    }
    None
}

fn valid_ymd(y: u32, m: u32, d: u32) -> bool {
    (1900..=2999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = "\
2026년 11월 30일 기준 주소DB(구 매칭데이터) 데이터를 다음과 같이 제공합니다.

-------------------
1.도로명코드
전체분 : 4
변동분 : 1
-------------------
2. 주소
전체분 : 7
변동분 : 0
서울 : 4
경기 : 2
세종 : 1
-------------------
3. 지번
전체분 : 7
대표지번 변동분(신규,변경,폐지) : 0
서울 : 4
경기 : 2
세종 : 1
-------------------
4. 부가정보
전체분 : 6
변동분 : 0
서울 : 3
경기 : 2
세종 : 1
-------------------
※ 주소DB 전체분 안내
";

    #[test]
    fn parses_official_count_manifest_and_verifies_sample_db() {
        let manifest = parse_manifest_text(
            SAMPLE_MANIFEST,
            Some("[자료건수]주소DB(2026년 11월 30일 기준).txt"),
            PathBuf::from("manifest.txt"),
        )
        .expect("manifest parses");
        assert_eq!(manifest.base_date.as_deref(), Some("2026-11-30"));
        assert_eq!(manifest.road_codes, 4);
        assert_eq!(manifest.road_addresses, 7);
        assert_eq!(manifest.jibuns, 7);
        assert_eq!(manifest.extra_infos, 6);
        assert_eq!(manifest.addresses_by_sido.len(), 3);

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
        let (db, report) = AddressDb::load_dir_with_report(&dir).unwrap();
        let ver = verify_counts(&db, &manifest, Some(&report));
        assert!(ver.is_ok(), "mismatches: {:?}", ver.mismatches);
    }

    #[test]
    fn detects_count_mismatch_by_table_and_sido() {
        let bad = SAMPLE_MANIFEST
            .replace(
                "서울 : 4\n경기 : 2\n세종 : 1\n-------------------\n3.",
                "서울 : 5\n경기 : 2\n세종 : 1\n-------------------\n3.",
            )
            .replace("2. 주소\n전체분 : 7", "2. 주소\n전체분 : 8");
        let manifest = parse_manifest_text(&bad, None, PathBuf::from("bad.txt")).unwrap();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
        let (db, report) = AddressDb::load_dir_with_report(&dir).unwrap();
        let ver = verify_counts(&db, &manifest, Some(&report));
        assert!(!ver.is_ok());
        let lines = ver.mismatch_lines();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("도로명주소") && l.contains("기대 8건")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("도로명주소(시도별)") && l.contains("서울")),
            "{lines:?}"
        );
    }

    #[test]
    fn compares_base_dates_for_downgrade_warning() {
        assert!(is_older_base_date(Some("2026-11-30"), Some("2026-10-31")));
        assert!(!is_older_base_date(Some("2026-11-30"), Some("2026-11-30")));
        assert!(!is_older_base_date(Some("2026-11-30"), Some("2026-12-31")));
        assert!(!is_older_base_date(None, Some("2026-10-31")));
    }

    #[test]
    fn extracts_date_from_korean_or_iso_text() {
        assert_eq!(
            extract_iso_date("2026년 1월 5일 기준 주소DB"),
            Some("2026-01-05".to_owned())
        );
        assert_eq!(
            extract_iso_date("[자료건수]주소DB(2026년 11월 30일 기준).txt"),
            Some("2026-11-30".to_owned())
        );
        assert_eq!(
            extract_iso_date("기준일 2026-12-31"),
            Some("2026-12-31".to_owned())
        );
    }
}
