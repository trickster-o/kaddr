//! 주소 문자열 검색 및 정규화.
//!
//! 입력 문자열에서 괄호 참고항목을 제거한 뒤 공백·쉼표로 토큰화하고,
//! 붙여 쓴 도로명·건물번호를 분리해 도로명주소 → 지번주소 순으로 조회한다.
//!
//! 주요 처리 범위:
//! - 공백·쉼표 구분 및 괄호 참고항목 무시
//! - 붙여 쓴 도로명·건물번호 분리(`세종대로209`, `마바사길지하7` 등, DB에 있는 도로명일 때만 분리)
//! - 시도·시군구·읍면동까지 붙여 쓴 입력 분리(`서울특별시종로구세종대로209`)
//! - 시도 약칭 및 행정구역 개편 옛 명칭 매핑(`alias` 모듈)
//! - 시군구 약칭과 일반구가 있는 시의 시·구 이름(`종로`, `수원 팔달구`, `분당구`)
//! - 도로명 앞의 동 이름(법정동·법정리·행정동)으로 후보 필터링
//! - 도로명 미매칭 시 지번주소 조회(대표·관련지번, 산 지번, 법정동·행정동 이중 조회)
//! - 건물번호·지번 뒤나 괄호 안에 적힌 건물명으로 후보 좁히기(시군구 건물명·건축물대장 건물명)
//! - 도로명·지번 없이 지역과 건물명만 적은 입력 조회(`서울특별시 종로구 정부서울청사`)
//! - 매칭된 건물번호·지번 뒤 토큰의 상세주소 분리(`detail` 모듈)
//! - 결과를 어떻게 얻었는지, 왜 하나로 정하지 못했는지를 나눈 처리 코드([`Code`])
//! - `번지`를 붙인 지번(`77-6번지`, `77번지 6호`)과 도로명 건물번호 뒤에 잘못 붙인 `번지`
//!
//! 아직 처리하지 않는 입력: 오타.
//! 결과 형식과 설계 배경은 `docs/design.md`를 참고한다.

use std::cmp::Ordering;

use crate::alias::{Area, sido_alias_readings, sigungu_alias_areas};
use crate::db::{AddressDb, AddressEntry, JibunRef};
use crate::detail::{Detail, KnownNames, MAX_NAME_TOKENS, is_unit, same_name};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD, SIDO, SIGUNGU};
use crate::model::{BuildingLevel, EmdKind};

/// 결과에 담는 후보의 최대 수. 전체 후보 수는 [`MatchResult::total`]에 있다.
pub const MAX_CANDIDATES: usize = 10;

/// 찾은 결과의 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    /// 후보가 하나뿐이다.
    Confirmed,
    /// 후보가 여럿이라 하나로 정할 수 없다.
    Ambiguous,
    /// 맞는 주소가 없다.
    NotFound,
}

impl Status {
    /// `확정`, `모호`, `없음`
    pub fn label(self) -> &'static str {
        match self {
            Status::Confirmed => "확정",
            Status::Ambiguous => "모호",
            Status::NotFound => "없음",
        }
    }
}

/// 처리 코드. 결과를 어떻게 얻었는지, 하나로 정하지 못했다면 왜인지를 나눈 값이다.
/// 상태([`Status`])보다 잘게 나누며, 코드마다 상태가 하나로 정해진다([`Code::status`]).
///
/// 코드 문자열([`Code::code`])은 일괄 처리 결과에 그대로 적을 수 있게 바꾸지 않는다.
/// 코드는 앞으로 늘어날 수 있다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Code {
    /// 확정: 도로명과 건물번호로 찾았다.
    Road,
    /// 확정: 도로명주소로는 못 찾고 지번으로 찾았다.
    Jibun,
    /// 확정: 도로명·지번 없이 지역과 건물명으로 찾았다.
    BuildingName,
    /// 모호: 후보가 여러 지역(시도·시군구·읍면)에 걸쳐 있다. 지역을 더 적으면 좁혀진다.
    MultipleRegions,
    /// 모호: 후보가 한 지역 안에 여럿이다 (같은 지번의 여러 건물 등). 건물명을 적으면 좁혀질 수 있다.
    MultipleBuildings,
    /// 없음: 도로명과 건물번호(또는 지번, 건물명)는 주소DB에 있지만 적은 지역에는 없다.
    NotInRegion,
    /// 없음: 도로명(또는 동·리 이름)은 있지만 그 건물번호(지번)는 어디에도 없다.
    NoSuchNumber,
    /// 없음: 번호는 있지만 그 앞의 도로명·동 이름을 주소DB에서 찾지 못했다.
    UnknownRoad,
    /// 없음: 도로명이나 동·리 이름 뒤에 건물번호·지번이 없다.
    MissingNumber,
    /// 없음: 건물명은 있지만 지역이 없어 찾지 않았다. 건물명은 전국에서 겹치는 경우가 많다.
    MissingRegion,
    /// 없음: 지역 이름만 있다.
    RegionOnly,
    /// 없음: 주소로 읽을 수 있는 부분이 없다.
    NotAddress,
}

impl Code {
    /// 바뀌지 않는 영문 코드 (`road`, `multiple_regions`, `not_address` 등).
    pub fn code(self) -> &'static str {
        match self {
            Code::Road => "road",
            Code::Jibun => "jibun",
            Code::BuildingName => "building_name",
            Code::MultipleRegions => "multiple_regions",
            Code::MultipleBuildings => "multiple_buildings",
            Code::NotInRegion => "not_in_region",
            Code::NoSuchNumber => "no_such_number",
            Code::UnknownRoad => "unknown_road",
            Code::MissingNumber => "missing_number",
            Code::MissingRegion => "missing_region",
            Code::RegionOnly => "region_only",
            Code::NotAddress => "not_address",
        }
    }

    /// 사람이 읽는 짧은 설명.
    pub fn label(self) -> &'static str {
        match self {
            Code::Road => "도로명주소로 찾음",
            Code::Jibun => "지번주소로 찾음",
            Code::BuildingName => "건물명으로 찾음",
            Code::MultipleRegions => "여러 지역에 후보 있음",
            Code::MultipleBuildings => "한 지역에 후보 여럿",
            Code::NotInRegion => "적은 지역에 없음",
            Code::NoSuchNumber => "없는 건물번호·지번",
            Code::UnknownRoad => "모르는 도로명",
            Code::MissingNumber => "건물번호·지번 누락",
            Code::MissingRegion => "지역 누락",
            Code::RegionOnly => "지역만 있음",
            Code::NotAddress => "주소 아님",
        }
    }

    /// 이 코드의 상태.
    pub fn status(self) -> Status {
        match self {
            Code::Road | Code::Jibun | Code::BuildingName => Status::Confirmed,
            Code::MultipleRegions | Code::MultipleBuildings => Status::Ambiguous,
            Code::NotInRegion
            | Code::NoSuchNumber
            | Code::UnknownRoad
            | Code::MissingNumber
            | Code::MissingRegion
            | Code::RegionOnly
            | Code::NotAddress => Status::NotFound,
        }
    }

    /// 모든 코드. 상태 순(확정, 모호, 없음)이다.
    pub const ALL: [Code; 12] = [
        Code::Road,
        Code::Jibun,
        Code::BuildingName,
        Code::MultipleRegions,
        Code::MultipleBuildings,
        Code::NotInRegion,
        Code::NoSuchNumber,
        Code::UnknownRoad,
        Code::MissingNumber,
        Code::MissingRegion,
        Code::RegionOnly,
        Code::NotAddress,
    ];
}

/// 주소 문자열 하나를 찾은 결과.
#[derive(Debug, Clone)]
pub struct MatchResult<'a> {
    /// 상태. 언제나 `code.status()`와 같다.
    pub status: Status,
    /// 처리 코드
    pub code: Code,
    /// 후보. 시도·시군구·관리번호 순으로 정렬하고 최대 [`MAX_CANDIDATES`]개만 담는다.
    pub candidates: Vec<AddressEntry<'a>>,
    /// 잘라 내기 전의 후보 수
    pub total: usize,
    /// 입력을 어떻게 읽었는지 (예: `도로명: 세종대로`)
    pub explanation: Vec<String>,
    /// 상태가 모호이거나 없음일 때 그 이유
    pub reason: Option<String>,
    /// 건물번호 뒤에 남은 부분 (입력 그대로)
    pub rest: String,
    /// 건물번호 뒤에 남은 부분을 동·층·호, 건물명, 참고항목으로 분리한 결과
    pub detail: Detail,
}

impl MatchResult<'_> {
    /// 1순위 후보.
    pub fn best(&self) -> Option<&AddressEntry<'_>> {
        self.candidates.first()
    }

    /// 1순위 후보의 공식 표기에 읽어 낸 동·층·호를 넣은 것.
    /// 예: `서울특별시 종로구 세종대로 209, 3층 (세종로)`. 후보가 없으면 `None`.
    pub fn normalized(&self) -> Option<String> {
        self.best()
            .map(|e| e.road_address_with_detail(&self.detail.text()))
    }
}

/// 건물번호 `209`, `15-3`을 (본번, 부번)으로 읽는다.
pub fn parse_building_number(text: &str) -> Option<(u32, u32)> {
    let (main, sub) = text.split_once('-').unwrap_or((text, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(main) || !digits(sub) {
        return None;
    }
    Some((main.parse().ok()?, sub.parse().ok()?))
}

/// `번지`를 붙인 번호(`77-6번지`)에서 번호 부분과, `번지`가 붙어 있었는지를 돌려준다.
fn strip_beonji(token: &str) -> (&str, bool) {
    match token.strip_suffix("번지") {
        Some(number) => (number, true),
        None => (token, false),
    }
}

/// 건물번호·지번으로 읽을 수 있는 토큰인지: `209`, `15-3`, `산7`, `77-6번지`.
fn is_number(token: &str) -> bool {
    let token = token.strip_prefix('산').unwrap_or(token);
    parse_building_number(strip_beonji(token).0).is_some()
}

/// `6호`의 6. 숫자만 있는 호일 때만 읽는다.
fn ho_number(token: &str) -> Option<u32> {
    let digits = token.strip_suffix('호')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&n| n > 0)
}

fn parse_level(token: &str) -> Option<BuildingLevel> {
    match token {
        "지하" => Some(BuildingLevel::Underground),
        "공중" => Some(BuildingLevel::Aerial),
        "수상" => Some(BuildingLevel::Water),
        _ => None,
    }
}

/// 괄호와 그 안의 내용을 떼어 낸다. 떼어 낸 내용을 함께 돌려준다.
pub(crate) fn strip_parentheses(input: &str) -> (String, Vec<String>) {
    let mut kept = String::with_capacity(input.len());
    let mut removed = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in input.chars() {
        match c {
            '(' => {
                depth += 1;
                kept.push(' ');
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    removed.push(std::mem::take(&mut current).trim().to_owned());
                }
            }
            _ if depth > 0 => current.push(c),
            _ => kept.push(c),
        }
    }
    if depth > 0 {
        // 닫는 괄호가 없으면 떼어 내지 않고 그대로 둔다.
        kept.push_str(&current);
    }
    (kept, removed)
}

/// 공백과 쉼표로 토큰을 나눈다.
fn tokenize(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
}

const LEVEL_LABELS: [&str; 3] = ["지하", "공중", "수상"];

/// 붙여 쓴 토큰을 `[도로명] [지하|공중|수상] 건물번호`로 분리한다.
///
/// 분리하지 않으면 `None`. `is_road`는 DB에 존재하는 도로명인지 판별한다.
fn glued_parts(token: &str, is_road: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    if is_road(token) {
        return None;
    }
    let bytes = token.as_bytes();
    // 숫자가 아닌 글자 바로 뒤에서 숫자가 시작하는 위치. ASCII 숫자 위치라서 글자 경계다.
    let starts =
        (1..bytes.len()).filter(|&i| bytes[i].is_ascii_digit() && !bytes[i - 1].is_ascii_digit());
    for i in starts {
        let (prefix, number) = token.split_at(i);
        if parse_building_number(strip_beonji(number).0).is_none() {
            continue;
        }
        if is_road(prefix) {
            return Some(vec![prefix, number]);
        }
        for label in LEVEL_LABELS {
            let Some(road) = prefix.strip_suffix(label) else {
                continue;
            };
            let level = &prefix[road.len()..];
            if road.is_empty() {
                // `지하7`: 앞 토큰이 도로명이면 그대로 이어진다.
                return Some(vec![level, number]);
            }
            if is_road(road) {
                return Some(vec![road, level, number]);
            }
        }
    }
    None
}

/// 도로명과 건물번호의 위치.
struct RoadPart<'t> {
    at: usize,
    road: &'t str,
    level: BuildingLevel,
    main_no: u32,
    sub_no: u32,
    /// 건물번호 뒤에 `번지`를 붙여 썼는지
    beonji: bool,
    /// 건물번호 다음 토큰의 위치
    next: usize,
}

/// 도로명·지번 앞에 적힌 지역.
#[derive(Default)]
struct Region<'t> {
    /// 시도 자리에서 정한 지역. `None`이면 제한하지 않는다.
    areas: Option<Vec<Area<'t>>>,
    /// 별칭으로 지역을 해석했을 때 입력에 적힌 원래 토큰
    area_alias: Option<&'t str>,
    /// 시군구 자리에 적힌 입력 (`종로구`, `수원 팔달구`, `강남`)
    sigungu: Option<String>,
    /// 그 입력이 가리키는 시군구명 (`수원` → `수원시 장안구` 등)
    sigungus: Vec<&'t str>,
    /// 옛 시군구명일 때 구역을 승계한 현재 시군구
    sigungu_also: &'static [Area<'static>],
    /// 도로명 경로에서는 읍면, 지번 경로에서는 법정읍면동
    emd: Option<&'t str>,
    /// 도로명 경로에서 읍면이 아닌 법정동·법정리·행정동 이름(후보 필터링 전용)
    dong: Option<&'t str>,
    /// `emd`, `dong`이 시군구 약칭이기도 할 때 그 시군구명 (`하동` → `하동군`).
    /// 장소 이름과 시군구 중 어느 쪽으로 읽어도 맞는 후보를 남긴다.
    emd_sigungus: Vec<&'t str>,
    dong_sigungus: Vec<&'t str>,
    unknown: Vec<&'t str>,
}

impl<'t> Region<'t> {
    /// 별칭으로 읽은 지역을 넣는다. 앞에서 정한 시도와 겹치면 그 시도 안으로 좁히고,
    /// 겹치지 않으면 뒤에 적은 쪽을 따른다.
    fn set_alias(&mut self, reading: &'static [Area<'static>], token: &'t str) {
        let narrowed: Vec<Area<'t>> = match &self.areas {
            Some(before) => reading
                .iter()
                .filter(|a| before.iter().any(|b| b.sido == a.sido))
                .copied()
                .collect(),
            None => Vec::new(),
        };
        self.areas = Some(if narrowed.is_empty() {
            reading.to_vec()
        } else {
            narrowed
        });
        self.area_alias = Some(token);
    }

    fn set_sigungu(
        &mut self,
        written: String,
        names: Vec<&'t str>,
        also: &'static [Area<'static>],
    ) {
        self.sigungu = Some(written);
        self.sigungus = names;
        self.sigungu_also = also;
    }

    /// 읽은 지역을 설명에 남긴다. `has_candidate`는 그 시군구에 후보가 있는지 알려 준다.
    fn explain(
        &self,
        emd_label: &str,
        has_candidate: impl Fn(&str) -> bool,
        explanation: &mut Vec<String>,
    ) {
        if let Some(areas) = &self.areas {
            let whole_sido = match areas.as_slice() {
                [a] if a.sigungus.is_empty() => Some(a.sido),
                _ => None,
            };
            let joined = || {
                let names: Vec<String> = areas.iter().map(ToString::to_string).collect();
                names.join(", ")
            };
            explanation.push(match (whole_sido, self.area_alias) {
                (Some(s), Some(alias)) => format!("시도: {s} (입력: {alias})"),
                (Some(s), None) => format!("시도: {s}"),
                (None, Some(alias)) => format!("지역: {} (입력: {alias})", joined()),
                (None, None) => format!("지역: {}", joined()),
            });
        }
        if let Some(s) = &self.sigungu {
            // 여러 시군구를 가리키는 이름이면 후보가 있는 시군구만 적는다 (`남구` → 대구 남구, 포항시 남구).
            // 후보가 없으면 적힌 이름과 같은 시군구명만 적는다.
            let narrowed: Vec<&str>;
            let shown: &[&str] = if self.sigungus.len() <= 1 {
                &self.sigungus
            } else if self.sigungus.iter().any(|&name| has_candidate(name)) {
                narrowed = self
                    .sigungus
                    .iter()
                    .copied()
                    .filter(|&name| has_candidate(name))
                    .collect();
                &narrowed
            } else if self.sigungus.contains(&s.as_str()) {
                narrowed = vec![s.as_str()];
                &narrowed
            } else {
                &self.sigungus
            };
            explanation.push(match shown {
                [] => format!("시군구: {s}"),
                [name] if name == s => format!("시군구: {s}"),
                names => format!("시군구: {} (입력: {s})", names.join(", ")),
            });
        }
        if let Some(s) = self.emd {
            explanation.push(if self.emd_sigungus.is_empty() {
                format!("{emd_label}: {s}")
            } else {
                format!(
                    "{emd_label}: {s} (시군구 약칭으로 읽으면 {})",
                    self.emd_sigungus.join(", ")
                )
            });
        }
        if !self.unknown.is_empty() {
            explanation.push(format!("모르는 부분 무시: {}", self.unknown.join(" ")));
        }
    }

    fn matches(&self, sido: &str, sigungu: &str) -> bool {
        self.areas
            .as_ref()
            .is_none_or(|areas| areas.iter().any(|a| a.contains(sido, sigungu)))
            && (self.sigungu.is_none()
                || self.sigungus.contains(&sigungu)
                || self.sigungu_also.iter().any(|a| a.contains(sido, sigungu)))
    }

    /// 읍면동 조건. 그 이름을 시군구 약칭으로도 읽으면 그 시군구의 후보도 맞는다.
    fn emd_matches(&self, emd: &str, sigungu: &str) -> bool {
        self.emd
            .is_none_or(|s| emd == s || self.emd_sigungus.contains(&sigungu))
    }

    /// 옛 시군구명으로 찾은 후보가 있으면 설명에 남긴다. `found`는 후보의 (시도, 시군구).
    fn explain_old_sigungu<'e>(
        &self,
        mut found: impl Iterator<Item = (&'e str, &'e str)>,
        explanation: &mut Vec<String>,
    ) {
        let Some(name) = self.sigungu.as_deref() else {
            return;
        };
        let via_alias: Vec<String> = self
            .sigungu_also
            .iter()
            .filter(|a| {
                found
                    .by_ref()
                    .any(|(sido, sigungu)| sigungu != name && a.contains(sido, sigungu))
            })
            .map(ToString::to_string)
            .collect();
        if !via_alias.is_empty() {
            explanation.push(format!(
                "옛 시군구명으로 봄: {name} → {}",
                via_alias.join(", ")
            ));
        }
    }
}

/// 지번 장소와 번호의 위치.
#[derive(Clone, Copy)]
struct JibunPart<'t> {
    at: usize,
    place: &'t str,
    mountain: bool,
    main_no: u32,
    sub_no: u32,
    next: usize,
    /// `77번지 6호`처럼 부번 없는 번지 바로 뒤에 숫자만 있는 호가 오면 그 수. 부번으로도 호수로도 읽을 수 있다.
    ho: Option<u32>,
}

impl AddressDb {
    /// 주소 문자열을 검색한다. 도로명주소로 먼저 찾고, 없으면 지번주소로 조회한다.
    pub fn search(&self, input: &str) -> MatchResult<'_> {
        let mut explanation = Vec::new();
        let (text, references) = strip_parentheses(input);
        for reference in references.iter().filter(|r| !r.is_empty()) {
            explanation.push(format!("괄호 안 무시: ({reference})"));
        }
        // 괄호 안은 주소를 찾는 데 쓰지 않고, 후보가 여럿일 때 건물명으로만 본다.
        let references: Vec<&str> = references.iter().flat_map(|r| tokenize(r)).collect();
        let is_road = |road: &str| self.has_name(road, ROAD);
        let mut tokens = Vec::new();
        // 지역 이름을 붙여 쓴 토큰은 도로명이 나오기 전까지만 나눈다. 상세주소는 건드리지 않는다.
        let mut before_road = true;
        for token in tokenize(&text) {
            let kinds = self.name_kinds(token);
            if kinds != 0 {
                // 주소DB에 있는 이름은 나누지 않는다.
                tokens.push(token);
                before_road &= kinds & ROAD == 0;
                continue;
            }
            let parts = glued_parts(token, is_road).or_else(|| {
                before_road
                    .then(|| self.split_glued_region(token))
                    .flatten()
            });
            match parts {
                Some(parts) => {
                    explanation.push(format!("붙여 쓴 부분 나눔: {token} → {}", parts.join(" ")));
                    before_road &= !parts.iter().any(|t| is_road(t));
                    tokens.extend(parts);
                }
                None => tokens.push(token),
            }
        }

        let Some(road) = self.find_road_part(&tokens) else {
            // 도로명·건물번호가 없으면 지번, 건물명 순으로 찾고, 그래도 없으면 무엇이 빠졌는지 가린다.
            if let Some(by_jibun) = self.search_jibun(&tokens, &references, explanation.clone()) {
                return by_jibun;
            }
            if let Some(by_name) = self.search_name(&tokens, explanation.clone()) {
                return by_name;
            }
            let (code, reason) = self.why_unread(&tokens);
            return not_found(explanation, code, reason);
        };
        let by_road = self.search_road(&road, &tokens, &references, explanation.clone());
        if by_road.status != Status::NotFound {
            return by_road;
        }
        // 지번으로도 못 찾으면 도로명 쪽 이유를 알린다.
        match self.search_jibun(&tokens, &references, explanation) {
            Some(by_jibun) if by_jibun.status != Status::NotFound => by_jibun,
            _ => by_road,
        }
    }

    fn search_road<'a>(
        &'a self,
        road: &RoadPart<'_>,
        tokens: &[&str],
        references: &[&str],
        mut explanation: Vec<String>,
    ) -> MatchResult<'a> {
        explanation.push(format!("도로명: {}", road.road));
        if road.level != BuildingLevel::Ground {
            explanation.push(format!("건물 위치: {}", road.level.label()));
        }
        explanation.push(format!(
            "건물번호: {}",
            crate::format::building_number(road.main_no, road.sub_no)
        ));
        if road.beonji {
            explanation.push("건물번호 뒤 `번지` 무시 (도로명주소에는 쓰지 않음)".to_owned());
        }
        let region = self.read_region(
            &tokens[..road.at],
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let mut found: Vec<AddressEntry<'_>> = self
            .on_road(road.road)
            .filter(|e| {
                e.main_no() == road.main_no
                    && e.sub_no() == road.sub_no
                    && e.level() == road.level
                    && region.matches(e.sido(), e.sigungu())
                    && region.emd_matches(e.emd_name(), e.sigungu())
            })
            .collect();
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        if let Some(dong) = region.dong {
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        narrow_by_building_name(
            &mut found,
            |e| *e,
            &[&tokens[road.next..], references],
            &mut explanation,
        );
        found.sort_by(region_order);
        region.explain_old_sigungu(
            found.iter().map(|e| (e.sido(), e.sigungu())),
            &mut explanation,
        );
        finish(
            found,
            explanation,
            &tokens[road.next..],
            Code::Road,
            || {
                let numbered = self.on_road(road.road).any(|e| {
                    e.main_no() == road.main_no
                        && e.sub_no() == road.sub_no
                        && e.level() == road.level
                });
                if numbered {
                    let reason = "도로명과 건물번호는 있지만 적은 지역에 없습니다";
                    (Code::NotInRegion, reason.to_owned())
                } else {
                    let reason = "도로명은 있지만 그 건물번호가 없습니다";
                    (Code::NoSuchNumber, reason.to_owned())
                }
            },
            |n| format!("같은 도로명·건물번호가 {n}곳에 있습니다"),
        )
    }

    /// 지번주소로 찾는다. 지번으로 읽을 수 없는 입력이면 `None`.
    ///
    /// `77번지 6호`는 호를 부번으로 읽은 지번 77-6과, 77번지의 6호(호수) 중 후보가 있는 쪽을 쓴다.
    /// 둘 다 있으면 두 읽기의 후보를 모두 돌려준다.
    fn search_jibun<'a>(
        &'a self,
        tokens: &[&str],
        references: &[&str],
        mut explanation: Vec<String>,
    ) -> Option<MatchResult<'a>> {
        let written = self.find_jibun_part(tokens)?;
        // find_jibun_part는 주소DB에 있는 장소 이름만 돌려준다.
        let place = self.names.lookup(written.place)?;
        let region = self.read_region(
            &tokens[..written.at],
            |t| self.has_name(t, PLACE),
            |_| false,
        );

        let index = self.index();
        // 법정동(법정리)으로 읽은 후보와 행정동으로 읽은 후보.
        let read = |part: &JibunPart<'_>, region: &Region<'_>| {
            let key = (part.mountain, part.main_no, part.sub_no);
            let legal =
                self.jibun_candidates(index.jibun_hits(self, place, key), false, part, region);
            let mut admin =
                self.jibun_candidates(index.admin_jibun_hits(self, place, key), true, part, region);
            // 한 건물의 지번이 두 법정동에 걸쳐 있으면 두 읽기에서 모두 나온다. 법정동 쪽에 남긴다.
            admin.retain(|(e, _)| !legal.iter().any(|(l, _)| l.cmp_mgmt_no(e).is_eq()));
            (legal, admin)
        };
        let as_sub = written.ho.map(|ho| JibunPart {
            sub_no: ho,
            next: written.next + 1,
            ho: None,
            ..written
        });
        let (mut legal, mut admin) = read(&written, &region);
        let mut jibun = written;
        // `Some(true)`: 호를 부번으로도 호수로도 읽었다. `Some(false)`: 부번으로만 읽었다.
        let mut ho_reading = None;
        if let Some(as_sub) = as_sub {
            let (sub_legal, sub_admin) = read(&as_sub, &region);
            if !sub_legal.is_empty() || !sub_admin.is_empty() {
                let both = !legal.is_empty() || !admin.is_empty();
                // 부번으로 읽은 후보를 앞에 둔다. 주소DB 스키마에서 지번부번의 이름이 `호`다.
                let room_legal = std::mem::replace(&mut legal, sub_legal);
                let room_admin = std::mem::replace(&mut admin, sub_admin);
                for (e, j) in room_legal.into_iter().chain(room_admin) {
                    let seen = |list: &[(AddressEntry<'_>, JibunRef<'_>)]| {
                        list.iter().any(|(l, _)| l.cmp_mgmt_no(&e).is_eq())
                    };
                    if !seen(&legal) && !seen(&admin) {
                        if j.place() == jibun.place {
                            legal.push((e, j));
                        } else {
                            admin.push((e, j));
                        }
                    }
                }
                ho_reading = Some(both);
                jibun = as_sub;
            }
        }
        let number = crate::format::building_number(jibun.main_no, jibun.sub_no);
        let mountain = if jibun.mountain { "산 " } else { "" };
        explanation.push(format!(
            "도로명주소로 찾지 못해 지번으로 찾음: {} {mountain}{number}",
            jibun.place
        ));
        let ho_text = || format!("{mountain}{}번지 {}호", jibun.main_no, jibun.sub_no);
        match ho_reading {
            Some(false) => {
                explanation.push(format!("호를 부번으로 읽음: {} → {number}", ho_text()))
            }
            Some(true) => explanation.push(format!(
                "두 가지로 읽음: {} → 지번 {number}, {}번지의 {}호",
                ho_text(),
                jibun.main_no,
                jibun.sub_no
            )),
            None => {}
        }
        region.explain(
            "법정읍면동",
            |name| legal.iter().chain(&admin).any(|(e, _)| e.sigungu() == name),
            &mut explanation,
        );
        if !admin.is_empty() {
            let mut legal_names: Vec<&str> = Vec::new();
            for (_, j) in &admin {
                if !legal_names.contains(&j.legal_emd) {
                    legal_names.push(j.legal_emd);
                }
            }
            explanation.push(format!(
                "행정동으로{} 읽음: {} → 법정동 {}",
                if legal.is_empty() { "" } else { "도" },
                jibun.place,
                legal_names.join(", ")
            ));
        }
        // 법정동(법정리)으로 읽은 후보를 앞에 둔다. 지번주소는 법정동으로 적는 것이 공식 표기다.
        // 짝의 `bool`은 행정동으로 읽은 후보인지.
        let mut found_by: Vec<(AddressEntry<'_>, bool)> = legal
            .into_iter()
            .map(|(e, _)| (e, false))
            .chain(admin.into_iter().map(|(e, _)| (e, true)))
            .collect();
        narrow_by_building_name(
            &mut found_by,
            |&(e, _)| e,
            &[&tokens[jibun.next..], references],
            &mut explanation,
        );
        let both = found_by.iter().any(|&(_, by_admin)| by_admin)
            && found_by.iter().any(|&(_, by_admin)| !by_admin);
        let found: Vec<AddressEntry<'_>> = found_by.into_iter().map(|(e, _)| e).collect();
        region.explain_old_sigungu(
            found.iter().map(|e| (e.sido(), e.sigungu())),
            &mut explanation,
        );
        Some(finish(
            found,
            explanation,
            &tokens[jibun.next..],
            Code::Jibun,
            || {
                // 지역 조건 없이 다시 찾아 그 지번이 어딘가에 있는지 본다.
                let anywhere = Region::default();
                let exists = std::iter::once(written).chain(as_sub).any(|part| {
                    let (legal, admin) = read(&part, &anywhere);
                    !legal.is_empty() || !admin.is_empty()
                });
                if exists {
                    let reason = "지번은 있지만 적은 지역에 없습니다";
                    (Code::NotInRegion, reason.to_owned())
                } else {
                    let reason = "동·리 이름은 있지만 그 지번이 없습니다";
                    (Code::NoSuchNumber, reason.to_owned())
                }
            },
            |n| {
                if ho_reading == Some(true) {
                    format!("호를 부번으로 읽은 건물과 호수로 읽은 건물이 모두 있습니다 ({n}곳)")
                } else if both {
                    format!("법정동으로 읽은 건물과 행정동으로 읽은 건물이 모두 있습니다 ({n}곳)")
                } else {
                    format!("같은 지번에 건물이 {n}개 있습니다")
                }
            },
        ))
    }

    /// 지번 색인에서 찾은 짝을 후보로 바꾼다. 지역이 맞는 것만 남기고, 입력한 지번이 그 건물의
    /// 대표지번인 후보를 앞에 둔다. `by_admin`이면 장소 이름을 행정동으로 읽는다.
    ///
    /// 돌려주는 짝은 (후보, 입력한 지번과 맞은 지번).
    fn jibun_candidates<'a>(
        &'a self,
        hits: &[(u32, u32)],
        by_admin: bool,
        jibun: &JibunPart<'_>,
        region: &Region<'_>,
    ) -> Vec<(AddressEntry<'a>, JibunRef<'a>)> {
        let mut positions: Vec<u32> = hits.iter().map(|&(_, i)| i).collect();
        // 한 건물에 같은 지번이 두 번 있어도 한 번만 센다 (주소 순으로 정렬되어 있다).
        positions.dedup();
        let mut found: Vec<(AddressEntry<'a>, JibunRef<'a>)> = positions
            .into_iter()
            .filter_map(|i| self.entry_at(i))
            .filter_map(|e| {
                let matched = e.jibuns().find(|j| {
                    // 행정동으로 읽을 때는 그 행정동 안의 (이름이 다른) 법정동에서 찾는다.
                    let place_ok = if by_admin {
                        j.legal_ri.is_empty()
                            && j.legal_emd != jibun.place
                            && e.admin_dong_name() == jibun.place
                    } else {
                        j.place() == jibun.place
                    };
                    place_ok
                        && j.is_mountain == jibun.mountain
                        && j.main_no == jibun.main_no
                        && j.sub_no == jibun.sub_no
                        && region.matches(j.sido, j.sigungu)
                        && region.emd_matches(j.legal_emd, j.sigungu)
                })?;
                Some((e, matched))
            })
            .collect();
        // 같은 지번에 건물이 여럿이면, 그 지번이 대표지번인 건물을 앞에 둔다.
        found.sort_by(|(a, a_jibun), (b, b_jibun)| {
            (!a_jibun.is_representative)
                .cmp(&!b_jibun.is_representative)
                .then_with(|| region_order(a, b))
        });
        found
    }

    /// 도로명 다음에 건물번호가 오는 첫 위치를 찾는다.
    fn find_road_part<'t>(&self, tokens: &[&'t str]) -> Option<RoadPart<'t>> {
        (0..tokens.len()).find_map(|at| {
            let road = tokens[at];
            if !self.has_name(road, ROAD) {
                return None;
            }
            let (level, number_at) = match tokens.get(at + 1).and_then(|t| parse_level(t)) {
                Some(level) => (level, at + 2),
                None => (BuildingLevel::Ground, at + 1),
            };
            let (number, glued) = strip_beonji(tokens.get(number_at)?);
            let (main_no, sub_no) = parse_building_number(number)?;
            let spaced = !glued && tokens.get(number_at + 1) == Some(&"번지");
            let beonji = glued || spaced;
            // `번지`는 지번에 붙이는 말이다. 동·리 이름이기도 한 도로명(`세종로`)이면 지번으로 읽게 둔다.
            if beonji && self.has_name(road, PLACE | ADMIN) {
                return None;
            }
            Some(RoadPart {
                at,
                road,
                level,
                main_no,
                sub_no,
                beonji,
                next: number_at + 1 + usize::from(spaced),
            })
        })
    }

    /// 법정읍면동·법정리(또는 행정동) 다음에 (산) 지번이 오는 첫 위치를 찾는다. `산 7`, `산7`, `7번지`,
    /// `7 번지` 모두 읽는다. 부번 없는 번지 뒤의 `6호`는 [`JibunPart::ho`]에 둔다.
    fn find_jibun_part<'t>(&self, tokens: &[&'t str]) -> Option<JibunPart<'t>> {
        (0..tokens.len()).find_map(|at| {
            let place = tokens[at];
            if !self.has_name(place, PLACE | ADMIN) {
                return None;
            }
            let next = *tokens.get(at + 1)?;
            let (mountain, number, next_at) = if next == "산" {
                (true, *tokens.get(at + 2)?, at + 3)
            } else if let Some(number) = next.strip_prefix('산') {
                (true, number, at + 2)
            } else {
                (false, next, at + 2)
            };
            let (number, glued) = strip_beonji(number);
            let (main_no, sub_no) = parse_building_number(number)?;
            let spaced = !glued && tokens.get(next_at) == Some(&"번지");
            let next_at = next_at + usize::from(spaced);
            let ho = (glued || spaced) && !number.contains('-');
            Some(JibunPart {
                at,
                place,
                mountain,
                main_no,
                sub_no,
                next: next_at,
                ho: tokens
                    .get(next_at)
                    .filter(|_| ho)
                    .and_then(|t| ho_number(t)),
            })
        })
    }

    /// 도로명·지번 없이 지역과 건물명만 적은 입력을 건물명으로 찾는다.
    /// 건물명으로 읽을 부분이 없거나 그 앞에 지역이 없으면 `None`.
    ///
    /// 건물명으로 읽을 부분은 [`Self::name_parts`] 순서로 맞춰 본다. 지역 이름 등으로 시작하는 부분
    /// (`산동면 게이트볼장`)에서 후보가 없으면 그 낱말을 지역으로 두고 다음 부분을 본다.
    fn search_name<'a>(
        &'a self,
        tokens: &[&str],
        explanation: Vec<String>,
    ) -> Option<MatchResult<'a>> {
        let mut last = None;
        for (at, len, fallback) in self.name_parts(tokens) {
            let found = self.search_name_at(tokens, at, len, explanation.clone());
            let settled = found.as_ref().is_some_and(|r| r.status != Status::NotFound);
            if settled || !fallback {
                return found.or(last);
            }
            last = found.or(last);
        }
        last
    }

    /// `tokens[at..at + len]`을 건물명으로, 그 앞을 지역으로 읽어 찾는다. 앞에 지역이 없으면 `None`.
    fn search_name_at<'a>(
        &'a self,
        tokens: &[&str],
        at: usize,
        len: usize,
        mut explanation: Vec<String>,
    ) -> Option<MatchResult<'a>> {
        // 앞에 적힌 도로명(건물번호가 없어 도로명으로는 찾지 못했다)은 무시하지 않고 후보 조건으로 쓴다.
        // 지역 이름이기도 하면(`세종로`: 도로명이자 법정동) 지금처럼 지역으로 읽는다.
        let (roads, before): (Vec<&str>, Vec<&str>) = tokens[..at]
            .iter()
            .copied()
            .partition(|t| self.has_name(t, ROAD) && !self.is_region_name(t));
        let region = self.read_region(
            &before,
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        // 건물명은 전국에서 겹치는 경우가 많아 지역 없이는 찾지 않는다.
        if region.areas.is_none()
            && region.sigungu.is_none()
            && region.emd.is_none()
            && region.dong.is_none()
        {
            return None;
        }
        let name = &tokens[at..at + len];
        explanation.push(format!(
            "도로명·지번이 없어 건물명으로 찾음: {}",
            name.join(" ")
        ));
        let mut found: Vec<AddressEntry<'_>> = self
            .index()
            .buildings_named(&name.concat())
            .iter()
            .filter_map(|&i| self.entry_at(i))
            .filter(|e| {
                region.matches(e.sido(), e.sigungu())
                    && region.emd_matches(e.emd_name(), e.sigungu())
                    && (roads.is_empty() || roads.contains(&e.road_name()))
            })
            .collect();
        if !roads.is_empty() {
            explanation.push(format!("도로명: {}", roads.join(", ")));
        }
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        if let Some(dong) = region.dong {
            // 도로명·건물번호가 없으므로 동 이름도 지역 조건으로 쓴다. 맞지 않는 후보는 뺀다.
            found.retain(|e| {
                dong_kind(e, dong).is_some() || region.dong_sigungus.contains(&e.sigungu())
            });
            if found.is_empty() {
                explanation.push(format!("동 이름: {dong}"));
            }
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        found.sort_by(region_order);
        region.explain_old_sigungu(
            found.iter().map(|e| (e.sido(), e.sigungu())),
            &mut explanation,
        );
        Some(finish(
            found,
            explanation,
            &tokens[at + len..],
            Code::BuildingName,
            // 건물명 색인에 있는 이름만 맞춰 보므로 그 이름의 건물은 어딘가에 있다.
            || {
                let reason = if roads.is_empty() {
                    "건물명은 있지만 적은 지역에 없습니다"
                } else {
                    "건물명은 있지만 적은 지역·도로명에 없습니다"
                };
                (Code::NotInRegion, reason.to_owned())
            },
            |n| format!("같은 건물명이 {n}곳에 있습니다"),
        ))
    }

    /// 건물명 색인에 있는 부분의 (위치, 토큰 수, 다음 부분으로 넘어갈 수 있는지).
    /// 왼쪽부터, 같은 위치에서는 긴 것부터 늘어놓는다.
    ///
    /// 주소 낱말([`Self::is_address_word`])로만 된 부분은 건물명으로 읽지 않는다. 바로 뒤에 건물번호가
    /// 오는 부분도 건너뛴다. 도로명을 잘못 적은 것일 수 있다 (`세종대러 209`).
    /// 주소 낱말로 시작하지 않는 부분이 나오면 거기서 멈춘다. 그 뒤로는 넘어가지 않는다.
    fn name_parts(&self, tokens: &[&str]) -> Vec<(usize, usize, bool)> {
        let index = self.index();
        let address: Vec<bool> = tokens.iter().map(|t| self.is_address_word(t)).collect();
        let numbered = |at: usize| {
            tokens
                .get(at)
                .is_some_and(|t| parse_level(t).is_some() || is_number(t))
        };
        let mut parts = Vec::new();
        let mut key = String::new();
        for at in 0..tokens.len() {
            for len in (1..=(tokens.len() - at).min(MAX_NAME_TOKENS)).rev() {
                if numbered(at + len) || address[at..at + len].iter().all(|&a| a) {
                    continue;
                }
                key.clear();
                tokens[at..at + len].iter().for_each(|t| key.push_str(t));
                if !index.buildings_named(&key).is_empty() {
                    parts.push((at, len, address[at]));
                    if !address[at] {
                        return parts;
                    }
                }
            }
        }
        parts
    }

    /// 주소에 쓰는 낱말인지: 지역 이름, 도로명, `지하`·`공중`·`수상`, 번호(`209`, `1번지`), 동·층·호.
    /// 숫자로만 된 건물명(`1번지`, `13-14`)도 실제로 있지만 건물명으로 읽지 않는다.
    fn is_address_word(&self, token: &str) -> bool {
        self.is_region_name(token)
            || self.has_name(token, ROAD)
            || parse_level(token).is_some()
            || is_number(token)
            || is_unit(token)
    }

    /// 앞부분 토큰에서 시도·시군구·읍면동을 해석한다. `is_emd`에 맞는 토큰은 `emd`(지역 조건),
    /// `is_dong`에 맞는 토큰은 `dong`(후보 필터링 전용)에 넣는다.
    ///
    /// 시군구명이 아니어도 시군구를 가리키는 이름(`수원시`, `팔달구`, `강남`)은 시군구로 읽는다. 다만 장소
    /// 이름이기도 하면(`하동`: 하동군이자 수원 하동) 장소 자리에 두고 시군구로도 읽는다.
    fn read_region<'t>(
        &'t self,
        before: &[&'t str],
        is_emd: impl Fn(&str) -> bool,
        is_dong: impl Fn(&str) -> bool,
    ) -> Region<'t> {
        let mut region = Region::default();
        let mut i = 0;
        while i < before.len() {
            if let Some(&next) = before.get(i + 1) {
                // `화성시 만세구`, `수원 팔달구`: 두 토큰이 함께 가리키는 시군구.
                // 뒤 토큰이 장소 이름이면 (`고양 일산동`) 장소로 읽는다.
                let both = self.sigungus_of_pair(before[i], next);
                if !both.is_empty() && !is_emd(next) && !is_dong(next) {
                    region.set_sigungu(format!("{} {next}", before[i]), both, &[]);
                    i += 2;
                    continue;
                }
            }
            let token = before[i];
            let sigungu_also = sigungu_alias_areas(token);
            if self.has_name(token, SIDO) {
                region.areas = Some(vec![Area::whole(token)]);
                region.area_alias = None;
            } else if self.has_name(token, SIGUNGU) || !sigungu_also.is_empty() {
                region.set_sigungu(token.to_owned(), self.sigungus_named(token), sigungu_also);
            } else if is_emd(token) {
                region.emd = Some(token);
                region.emd_sigungus = self.sigungus_named(token);
            } else if is_dong(token) {
                region.dong = Some(token);
                region.dong_sigungus = self.sigungus_named(token);
            } else if let Some(reading) = self.alias_reading(token) {
                region.set_alias(reading, token);
            } else {
                match self.sigungus_named(token) {
                    named if named.is_empty() => region.unknown.push(token),
                    named => region.set_sigungu(token.to_owned(), named, &[]),
                }
            }
            i += 1;
        }
        region
    }

    /// `name`이 가리키는 시군구명 (이름순). 시군구를 가리키는 이름이 아니면 비어 있다.
    fn sigungus_named(&self, name: &str) -> Vec<&str> {
        let syms = self.index().sigungus_named(name);
        syms.iter().map(|&sym| self.names.get(sym)).collect()
    }

    /// 두 토큰이 함께 가리키는, 일반구가 있는 시의 시군구명 (`수원`과 `팔달구` → `수원시 팔달구`).
    /// `제주 제주시`처럼 공백 없는 시군구명은 두 토큰을 따로 읽는다.
    fn sigungus_of_pair(&self, first: &str, second: &str) -> Vec<&str> {
        let index = self.index();
        let second = index.sigungus_named(second);
        if second.is_empty() {
            return Vec::new();
        }
        let first = index.sigungus_named(first);
        first
            .iter()
            .filter(|sym| second.contains(sym))
            .map(|&sym| self.names.get(sym))
            .filter(|name| name.contains(' '))
            .collect()
    }

    /// 시도·시군구·읍면동 이름을 붙여 쓴 토큰을 나눈다 (`서울특별시종로구세종대로209`).
    ///
    /// 앞에서부터 지역 이름을 하나 이상 떼어 내고, 남은 부분이 비었거나 도로명(뒤에 건물번호가 붙어도 된다)
    /// 또는 (산) 번호일 때만 나눈다. 지역 이름은 긴 것부터 맞춰 본다. 나누지 않으면 `None`.
    /// 주소DB에 있는 이름 그대로인 토큰은 넘기지 않는다.
    fn split_glued_region<'t>(&self, token: &'t str) -> Option<Vec<&'t str>> {
        let mut parts = Vec::new();
        let mut failed = vec![false; token.len() + 1];
        // 지역 이름 하나뿐이면 (`서울`, `강원도`) 나눌 것이 없다.
        (self.cover_glued(token, 0, &mut parts, &mut failed) && parts.len() > 1).then_some(parts)
    }

    /// `token[from..]`을 지역 이름과 꼬리로 나눠 `parts`에 넣는다. 나눌 수 없던 시작 위치는
    /// `failed`에 적어 다시 보지 않는다.
    fn cover_glued<'t>(
        &self,
        token: &'t str,
        from: usize,
        parts: &mut Vec<&'t str>,
        failed: &mut [bool],
    ) -> bool {
        if failed[from] {
            return false;
        }
        let rest = &token[from..];
        if !parts.is_empty() {
            if let Some(tail) = self.glued_tail(rest) {
                parts.extend(tail);
                return true;
            }
        }
        let ends: Vec<usize> = rest
            .char_indices()
            .skip(1)
            .map(|(i, c)| from + i + c.len_utf8())
            .collect();
        for &end in ends.iter().rev() {
            let piece = &token[from..end];
            if !self.is_region_name(piece) {
                continue;
            }
            parts.push(piece);
            if self.cover_glued(token, end, parts, failed) {
                return true;
            }
            parts.pop();
        }
        failed[from] = true;
        false
    }

    /// 붙여 쓴 지역 이름 뒤에 올 수 있는 부분: 빈 문자열, 도로명, 건물번호를 붙인 도로명, (산) 번호(`번지` 포함).
    fn glued_tail<'t>(&self, rest: &'t str) -> Option<Vec<&'t str>> {
        let is_road = |road: &str| self.has_name(road, ROAD);
        if rest.is_empty() {
            return Some(Vec::new());
        }
        if is_road(rest) || is_number(rest) {
            return Some(vec![rest]);
        }
        glued_parts(rest, is_road)
    }

    /// 붙여 쓴 토큰에서 떼어 낼 수 있는 지역 이름인지.
    fn is_region_name(&self, piece: &str) -> bool {
        self.has_name(piece, SIDO | SIGUNGU | EUP_MYEON | PLACE | ADMIN)
            || self.alias_reading(piece).is_some()
            || !sigungu_alias_areas(piece).is_empty()
            || !self.index().sigungus_named(piece).is_empty()
    }

    /// 시도 별칭 해석 목록 중 적재된 주소DB에 시도가 모두 존재하는 첫 항목을 반환한다.
    fn alias_reading(&self, token: &str) -> Option<&'static [Area<'static>]> {
        sido_alias_readings(token)
            .iter()
            .copied()
            .find(|reading| reading.iter().all(|a| self.has_name(a.sido, SIDO)))
    }

    /// 도로명주소·지번·건물명 어느 것으로도 읽지 못한 입력에서 무엇이 빠졌는지 가린다.
    fn why_unread(&self, tokens: &[&str]) -> (Code, String) {
        if let Some(road) = tokens.iter().find(|t| self.has_name(t, ROAD)) {
            let reason = format!("도로명 '{road}' 바로 뒤에 건물번호가 없습니다");
            return (Code::MissingNumber, reason);
        }
        // 번호 앞에 무언가 적혀 있으면 도로명을 잘못 적었거나 주소DB에 없는 도로명이다.
        let numbered = tokens.iter().enumerate().any(|(i, token)| {
            let token = strip_beonji(token).0;
            let head = token.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
            parse_building_number(&token[head.len()..]).is_some() && (i > 0 || !head.is_empty())
        });
        if numbered {
            return (Code::UnknownRoad, "도로명을 찾지 못했습니다".to_owned());
        }
        let place = tokens.iter().find(|t| {
            let kinds = self.name_kinds(t);
            kinds & (PLACE | ADMIN) != 0 && kinds & (SIDO | SIGUNGU | EUP_MYEON) == 0
        });
        if let Some(place) = place {
            let reason = format!("동·리 이름 '{place}' 바로 뒤에 지번이 없습니다");
            return (Code::MissingNumber, reason);
        }
        if !self.name_parts(tokens).is_empty() {
            let reason = "건물명은 있지만 지역이 없어 찾지 않았습니다";
            return (Code::MissingRegion, reason.to_owned());
        }
        if tokens.iter().any(|t| self.is_region_name(t)) {
            let reason = "지역 이름 외에 도로명·지번·건물명이 없습니다";
            return (Code::RegionOnly, reason.to_owned());
        }
        let reason = "주소로 읽을 수 있는 부분이 없습니다";
        (Code::NotAddress, reason.to_owned())
    }
}

/// 건물번호(또는 지번) 뒤나 괄호 안에 후보의 건물명이 적혀 있으면 그 후보로 좁힌다.
/// `groups`는 따로 맞춰 볼 토큰 묶음이다. 왼쪽부터, 같은 위치에서는 긴 것부터 맞춰 보고 처음 맞은 이름만 쓴다.
/// 맞는 후보가 없거나 모든 후보가 같은 이름이면 그대로 둔다.
fn narrow_by_building_name<'a, T>(
    found: &mut Vec<T>,
    entry: impl Fn(&T) -> AddressEntry<'a>,
    groups: &[&[&str]],
    explanation: &mut Vec<String>,
) {
    if found.len() < 2 {
        return;
    }
    for words in groups {
        for at in 0..words.len() {
            for len in (1..=(words.len() - at).min(MAX_NAME_TOKENS)).rev() {
                let part = &words[at..at + len];
                let named = |item: &T| entry(item).building_names().any(|n| same_name(part, n));
                let kept = found.iter().filter(|item| named(item)).count();
                if kept == 0 {
                    continue;
                }
                if kept < found.len() {
                    explanation.push(format!(
                        "건물명으로 좁힘: {} ({}곳 → {kept}곳)",
                        part.join(" "),
                        found.len()
                    ));
                    found.retain(|item| named(item));
                }
                return;
            }
        }
    }
}

/// 도로명 앞에 적힌 동 이름으로 후보를 필터링한다. 맞는 후보가 없으면 무시한다.
/// `sigungus`는 그 이름을 시군구 약칭으로 읽었을 때의 시군구명이다.
fn narrow_by_dong(
    found: &mut Vec<AddressEntry<'_>>,
    dong: &str,
    sigungus: &[&str],
    explanation: &mut Vec<String>,
) {
    if found.is_empty() {
        return;
    }
    let kept: Vec<(AddressEntry<'_>, &str)> = found
        .iter()
        .filter_map(|e| {
            let kind = dong_kind(e, dong)
                .or_else(|| sigungus.contains(&e.sigungu()).then_some("시군구"))?;
            Some((*e, kind))
        })
        .collect();
    if kept.is_empty() {
        explanation.push(format!("후보와 맞지 않아 무시한 동 이름: {dong}"));
        return;
    }
    let mut kinds: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for &(e, kind) in &kept {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
        let name = match kind {
            "행정동" => e.emd_name(),
            "시군구" => e.sigungu(),
            _ => continue,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    explanation.push(match kinds.as_slice() {
        ["행정동"] => format!("행정동: {dong} → 법정동 {}", names.join(", ")),
        ["시군구"] => format!("시군구: {} (입력: {dong})", names.join(", ")),
        _ => format!("{}: {dong}", kinds.join("·")),
    });
    *found = kept.into_iter().map(|(e, _)| e).collect();
}

/// `dong`이 후보의 법정리·법정동·행정동 중 어느 이름인지. 법정 이름을 먼저 본다.
fn dong_kind(e: &AddressEntry<'_>, dong: &str) -> Option<&'static str> {
    let jibuns: Vec<JibunRef<'_>> = e.jibuns().collect();
    if jibuns.iter().any(|j| j.legal_ri == dong) {
        Some("법정리")
    } else if (e.emd_kind() == EmdKind::Dong && e.emd_name() == dong)
        || jibuns
            .iter()
            .any(|j| j.legal_ri.is_empty() && j.legal_emd == dong)
    {
        Some("법정동")
    } else if e.admin_dong_name() == dong {
        Some("행정동")
    } else {
        None
    }
}

/// 후보 정렬 기준: 시도, 시군구, 관리번호.
fn region_order(a: &AddressEntry<'_>, b: &AddressEntry<'_>) -> Ordering {
    (a.sido(), a.sigungu())
        .cmp(&(b.sido(), b.sigungu()))
        .then_with(|| a.cmp_mgmt_no(b))
}

/// 모호한 후보를 나누는 지역: 시도, 시군구, 읍면. 동 지역의 법정동은 넣지 않는다.
fn area_of<'e>(e: &AddressEntry<'e>) -> (&'e str, &'e str, &'e str) {
    let eup_myeon = match e.emd_kind() {
        EmdKind::EupMyeon => e.emd_name(),
        _ => "",
    };
    (e.sido(), e.sigungu(), eup_myeon)
}

/// 정렬된 후보 목록으로 결과를 조립한다. `rest`는 건물번호(또는 지번) 뒤에 남은 토큰이다.
/// `matched`는 후보가 하나일 때의 코드, `not_found`는 후보가 없을 때의 코드와 이유다.
fn finish<'a>(
    mut found: Vec<AddressEntry<'a>>,
    mut explanation: Vec<String>,
    rest: &[&str],
    matched: Code,
    not_found: impl FnOnce() -> (Code, String),
    ambiguous_reason: impl Fn(usize) -> String,
) -> MatchResult<'a> {
    let total = found.len();
    let (code, reason) = match found.as_slice() {
        [] => {
            let (code, reason) = not_found();
            (code, Some(reason))
        }
        [_] => (matched, None),
        // 잘라 내기 전의 후보 전체로 가린다.
        [first, others @ ..] => {
            let code = if others.iter().any(|e| area_of(e) != area_of(first)) {
                Code::MultipleRegions
            } else {
                Code::MultipleBuildings
            };
            (code, Some(ambiguous_reason(total)))
        }
    };
    found.truncate(MAX_CANDIDATES);
    // 상세주소 자리의 건물명·법정동명은 후보에서 가져온다. 읍면은 본문에 들어가므로 참고항목이 아니다.
    let mut names = KnownNames::default();
    for e in &found {
        names.buildings.extend(e.building_names());
        if e.emd_kind() == EmdKind::Dong {
            names.references.push(e.emd_name());
        }
    }
    let detail = crate::detail::split(rest, &names);
    detail.explain(&mut explanation);
    MatchResult {
        status: code.status(),
        code,
        candidates: found,
        total,
        explanation,
        reason,
        rest: rest.join(" "),
        detail,
    }
}

fn not_found<'a>(explanation: Vec<String>, code: Code, reason: String) -> MatchResult<'a> {
    MatchResult {
        status: code.status(),
        code,
        candidates: Vec::new(),
        total: 0,
        explanation,
        reason: Some(reason),
        rest: String::new(),
        detail: Detail::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_building_numbers() {
        assert_eq!(parse_building_number("209"), Some((209, 0)));
        assert_eq!(parse_building_number("15-3"), Some((15, 3)));
        assert_eq!(parse_building_number("209,"), None);
        assert_eq!(parse_building_number("15-"), None);
        assert_eq!(parse_building_number("열두"), None);
    }

    #[test]
    fn splits_glued_road_and_number() {
        let roads = ["세종대로", "세종대로23길", "마바사길"];
        let is_road = |r: &str| roads.contains(&r);
        let split = |t| glued_parts(t, is_road);

        assert_eq!(split("세종대로209"), Some(vec!["세종대로", "209"]));
        assert_eq!(split("세종대로209-1"), Some(vec!["세종대로", "209-1"]));
        assert_eq!(split("세종대로23길45"), Some(vec!["세종대로23길", "45"]));
        assert_eq!(split("마바사길지하7"), Some(vec!["마바사길", "지하", "7"]));
        assert_eq!(split("지하7"), Some(vec!["지하", "7"]));
        // `번지`는 번호에 붙여 둔다. 도로명 경로가 무시할지 정한다.
        assert_eq!(split("세종대로209번지"), Some(vec!["세종대로", "209번지"]));

        // 나누지 않는 것
        for token in [
            "세종대로",
            "세종대로23길",
            "101동",
            "3층",
            "지하1층",
            "모르는로12",
            "209",
            "세종대로209번",
        ] {
            assert_eq!(split(token), None, "{token}");
        }
    }

    #[test]
    fn commas_separate_like_spaces() {
        assert_eq!(tokenize("세종대로 209, 3층"), ["세종대로", "209", "3층"]);
        assert_eq!(tokenize("세종대로 209,3층"), ["세종대로", "209", "3층"]);
        assert_eq!(tokenize(" 서울특별시 ,종로구 "), ["서울특별시", "종로구"]);
    }

    #[test]
    fn strips_reference_items() {
        let (text, removed) = strip_parentheses("올림픽로 99 (잠실동, 잠실엘스)");
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["올림픽로", "99"]
        );
        assert_eq!(removed, ["잠실동, 잠실엘스"]);

        let (text, removed) = strip_parentheses("가나다로 12 (가상동");
        assert_eq!(text, "가나다로 12  가상동");
        assert!(removed.is_empty());
    }
}
