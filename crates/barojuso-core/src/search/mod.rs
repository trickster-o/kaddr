//! 주소 문자열 검색 및 정규화.
//!
//! 입력 문자열에서 괄호 참고항목을 제거한 뒤 공백·쉼표·세미콜론으로 토큰화하고,
//! 붙여 쓴 도로명·건물번호와 지역 이름을 분리해 도로명주소 → 지번주소 → 건물명 순으로 조회한다.
//!
//! 주요 처리 범위:
//! - 공백·쉼표·세미콜론 구분 및 괄호 참고항목 무시
//! - 붙여 쓴 도로명·건물번호 분리(`세종대로209`, `마바사길지하7`, 도로명 오타 `세종대러209`·`종로구세종대러209`·`서울특별시종로구세종대러209`·`세대로209`·`마바사갈지하7` 포함)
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
//! - 띄어 쓴 도로명(`세종대로 23길`, `중성로32 번길`, `중성로 32 번길`). 이어 붙인 이름이 DB에 있을 때만 잇는다
//! - 주소DB에 없는 도로명의 오타: 한 글자의 자모 하나(`세종대러`), 숫자 뒤 `번길`·`길`, 한 글자 빠짐·겹침(`세대로`, `세종대대로`), 한 글자 안 자모 둘(`세전대로`, 시군구 이상 지역이 있을 때) (`typo` 모듈)
//! - 확정하면 안 되는 입력: 한 칸에 적은 두 주소, 다른 건물의 지번을 이어 적은 입력, 고칠 도로명이 둘 이상인 오타는 `Ambiguous`
//!
//! 아직 처리하지 않는 입력: 두 음절 이상에서 각각 틀린 오타.
//! 결과 형식과 설계 배경은 `docs/design.md`를 참고한다.

mod building;
#[doc(hidden)]
pub mod confidence;
mod confidence_table;
mod jibun;
mod noise;
mod region;
mod road;
mod suggest;
mod tokenize;
mod typo;

use std::cmp::Ordering;

use crate::db::{AddressDb, AddressEntry};
use crate::detail::{Detail, KnownNames};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD, SIDO, SIGUNGU};
use crate::model::{BuildingLevel, EmdKind};

pub use suggest::Suggestion;
pub use tokenize::parse_building_number;
pub(crate) use tokenize::strip_parentheses;

use confidence::{CandBin, ConfidenceKey, Correction, MatchSource, OutcomeCode, SearchSignals};
use road::RoadPart;

use tokenize::{
    glued_parts, glued_typo_parts, is_hanja_text, is_number, join_spaced_hyphen, legal_ri_of,
    parse_jibun_list, spaced_road_len, split_jibun_tail, strip_beonji, tokenize,
};

/// 결과에 담는 후보의 최대 수. 전체 후보 수는 [`MatchResult::total`]에 있다.
pub const MAX_CANDIDATES: usize = 10;

/// 검색할 입력의 최대 글자 수. 이보다 긴 입력은 해석하지 않고 `없음`으로 돌려준다.
///
/// 주소 한 줄은 비고를 붙여도 수백 자를 넘지 않는다. 붙여 쓴 지역 이름을 나누는 탐색은 토큰 길이에 비례해
/// 깊어지므로, 비정상적으로 긴 셀(로그·본문을 붙여 넣은 경우)이 검색 시간과 스택을 독차지하지 않게 막는다.
pub const MAX_INPUT_CHARS: usize = 500;

/// 입력이 [`MAX_INPUT_CHARS`]를 넘는지. 바이트 길이로 먼저 걸러 짧은 입력은 글자를 세지 않는다.
fn exceeds_input_limit(input: &str) -> bool {
    input.len() > MAX_INPUT_CHARS && input.chars().count() > MAX_INPUT_CHARS
}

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
    /// 확정: 주소DB에 없는 도로명을 오타로 보고 고쳐 읽어 찾았다. 고친 내용은 설명에 남는다.
    CorrectedRoad,
    /// 확정: 지금 주소DB에는 없는 옛 도로명주소를, 이전 판과 비교해 둔 기록으로 지금 주소로 바꿔 찾았다.
    /// 기록이 붙어 있을 때만 나온다([`AddressDb::set_history`]).
    OldAddress,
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
            Code::CorrectedRoad => "corrected_road",
            Code::OldAddress => "old_address",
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
            Code::CorrectedRoad => "도로명 오타를 고쳐 찾음",
            Code::OldAddress => "옛 도로명주소로 찾음",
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
            Code::Road
            | Code::Jibun
            | Code::BuildingName
            | Code::CorrectedRoad
            | Code::OldAddress => Status::Confirmed,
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
    pub const ALL: [Code; 14] = [
        Code::Road,
        Code::Jibun,
        Code::BuildingName,
        Code::CorrectedRoad,
        Code::OldAddress,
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
    /// 1순위 후보가 정답일 확률 추정치 (`Confirmed`·`Ambiguous`이면 `Some(0..=1)`, `NotFound`이면 `None`).
    /// 측정 데이터로 보정한 추정치이며 보장이 아니다.
    pub confidence: Option<f64>,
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
    /// 확정([`Status::Confirmed`])이면 `true`.
    pub fn is_confirmed(&self) -> bool {
        self.status == Status::Confirmed
    }

    /// 확정된 주소. 모호하거나 없으면 `None`이다.
    ///
    /// 결과를 저장하거나 자동으로 처리할 때는 이 메서드를 쓴다. 후보가 있어도 하나로 특정하지 못했으면
    /// 주소를 돌려주지 않는다.
    pub fn confirmed(&self) -> Option<&AddressEntry<'_>> {
        if self.is_confirmed() {
            self.candidates.first()
        } else {
            None
        }
    }

    /// 확정된 주소의 공식 표기에 읽어 낸 상세주소를 넣은 것.
    /// 예: `서울특별시 종로구 세종대로 209, 3층 (세종로)`. 모호하거나 없으면 `None`.
    pub fn confirmed_normalized(&self) -> Option<String> {
        self.confirmed()
            .map(|e| e.road_address_with_detail(&self.detail.full_text()))
    }

    /// 1순위 후보. **모호해도 첫 후보를 돌려주므로** 화면에 후보를 보여 줄 때만 쓴다.
    /// 확정된 주소만 원하면 [`MatchResult::confirmed`]를 쓴다.
    pub fn best(&self) -> Option<&AddressEntry<'_>> {
        self.candidates.first()
    }

    /// 1순위 후보의 공식 표기에 읽어 낸 동·층·호를 넣은 미리 보기.
    /// **모호해도 첫 후보로 만든다.** 확정된 주소만 원하면 [`MatchResult::confirmed_normalized`]를 쓴다.
    pub fn preview_normalized(&self) -> Option<String> {
        self.best()
            .map(|e| e.road_address_with_detail(&self.detail.text()))
    }
}

impl AddressDb {
    /// 행정동 이름의 `제` 표기 차이(`누리1동` ↔ `누리제1동`)를 주소DB의 행정동 이름으로 맞춘다.
    /// 주소DB에 그 행정동이 없으면 `None`.
    fn admin_dong_spelling(&self, token: &str) -> Option<&str> {
        let body = token.strip_suffix('동')?;
        let head = body.trim_end_matches(|c: char| c.is_ascii_digit());
        if head.len() == body.len() || head.is_empty() {
            return None;
        }
        let number = &body[head.len()..];
        let other = match head.strip_suffix('제') {
            Some(name) if !name.is_empty() => format!("{name}{number}동"),
            Some(_) => return None,
            None => format!("{head}제{number}동"),
        };
        let sym = self.names.lookup(&other)?;
        (self.index().kinds_of(sym) & ADMIN != 0).then(|| self.names.get(sym))
    }

    /// 주소 문자열을 검색한다. 도로명주소 → 지번주소 → 건물명 순으로 조회한다.
    pub fn search(&self, input: &str) -> MatchResult<'_> {
        self.search_with_signals(input).0
    }

    /// 주소 문자열을 검색하고 신뢰도 보정용 버킷 키도 함께 돌려준다.
    ///
    /// 보정 도구(`barojuso-eval calibrate`)가 표를 만들 때 쓰는 내부용 진입점이다.
    #[doc(hidden)]
    pub fn search_with_signals(&self, input: &str) -> (MatchResult<'_>, Option<ConfidenceKey>) {
        let (result, key) = self.search_plain(input);
        let retry = !self.history.is_empty()
            && !exceeds_input_limit(input)
            && matches!(
                result.code,
                Code::UnknownRoad
                    | Code::NoSuchNumber
                    | Code::NotInRegion
                    | Code::CorrectedRoad
                    | Code::MultipleRegions
                    | Code::MultipleBuildings
            );
        if retry {
            if let Some(old) = self.search_old_address(input, &result) {
                // 옛 주소로 바꾼 결과는 보정표의 버킷에 넣지 않는다.
                let key = if old.code == Code::OldAddress {
                    None
                } else {
                    key
                };
                return (old, key);
            }
        }
        (result, key)
    }

    /// 옛 도로명주소 기록을 보지 않는 검색.
    pub(crate) fn search_plain(&self, input: &str) -> (MatchResult<'_>, Option<ConfidenceKey>) {
        if exceeds_input_limit(input) {
            let (mut result, _) = self.search_plain("");
            result.reason = Some(format!(
                "입력이 너무 깁니다 ({}자). 주소는 {MAX_INPUT_CHARS}자까지 해석합니다",
                input.chars().count()
            ));
            return (result, None);
        }
        let mut explanation = Vec::new();
        let (cleaned, postal_code) = noise::clean_input_with_postal(input, &mut explanation);
        let source = cleaned.as_deref().unwrap_or(input);
        let joined = join_spaced_hyphen(source);
        if let Some((_, notes)) = &joined {
            for note in notes {
                explanation.push(format!("띄어 쓴 번호 이어 읽음: {note}"));
            }
        }
        let source = joined.as_ref().map_or(source, |(s, _)| s.as_str());
        let (text, references) = strip_parentheses(source);
        for reference in references.iter().filter(|r| !r.is_empty()) {
            explanation.push(format!("괄호 안 무시: ({reference})"));
        }
        // 괄호 안의 한자는 같은 읍면에 이름이 같은 법정리를 가를 때만 쓴다(`평사리(坪沙)`).
        let hanja: Vec<&str> = references
            .iter()
            .map(String::as_str)
            .filter(|r| is_hanja_text(r))
            .collect();
        // 괄호 안은 주소를 찾는 데 쓰지 않고, 후보가 여럿일 때 건물명으로만 본다.
        let references: Vec<&str> = references.iter().flat_map(|r| tokenize(r)).collect();
        let is_road = |road: &str| self.has_name(road, ROAD);
        let mut tokens = Vec::new();
        // 지역 이름을 붙여 쓴 토큰은 도로명이 나오기 전까지만 나눈다. 상세주소는 건드리지 않는다.
        let mut before_road = true;
        let mut split_or_joined = false;
        let raw = tokenize(&text);
        let mut next = 0;
        while let Some(&token) = raw.get(next) {
            next += 1;
            if let Some((road, len)) = self.spaced_road(&raw[next - 1..]) {
                let written = raw[next - 1..next - 1 + len].join(" ");
                explanation.push(format!("띄어 쓴 도로명 이어 읽음: {written} → {road}"));
                tokens.push(road);
                before_road = false;
                split_or_joined = true;
                next += len - 1;
                continue;
            }
            let kinds = self.name_kinds(token);
            if kinds != 0 {
                // 주소DB에 있는 이름은 나누지 않는다.
                tokens.push(token);
                before_road &= kinds & ROAD == 0;
                continue;
            }
            if let Some((number, tail)) = self.split_tail(token, tokens.last().copied()) {
                explanation.push(format!("붙여 쓴 부분 나눔: {token} → {number} {tail}"));
                tokens.extend([number, tail]);
                split_or_joined = true;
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
                    split_or_joined = true;
                    tokens.extend(parts);
                }
                None => tokens.push(token),
            }
        }

        let admin_ri = self.read_admin_ri(&mut tokens, &mut explanation);
        if !hanja.is_empty() {
            self.pick_hanja_places(&mut tokens, &hanja, &mut explanation);
        }

        let base_signals = SearchSignals {
            split_or_joined,
            alias_or_admin: admin_ri,
            ..SearchSignals::default()
        };
        let (res, key) = self.search_tokens(
            &tokens,
            &references,
            postal_code.as_deref(),
            &explanation,
            base_signals,
        );
        if matches!(
            res.code,
            Code::UnknownRoad | Code::MissingRegion | Code::MultipleRegions | Code::RegionOnly
        ) {
            let fixes = self.fix_region_tokens(&tokens);
            if !fixes.is_empty() {
                let mut fixed_tokens = tokens.clone();
                let mut fixed_exp = explanation.clone();
                let mut worst_corr = Correction::None;
                for (at, fixed, kind) in fixes {
                    fixed_exp.push(format!(
                        "지역 오타로 보고 고쳐 읽음: {} → {fixed}",
                        tokens[at]
                    ));
                    fixed_tokens[at] = fixed;
                    let corr = Correction::from_typo(kind);
                    if corr > worst_corr {
                        worst_corr = corr;
                    }
                }
                let mut retry_signals = base_signals;
                if retry_signals.correction == Correction::None {
                    retry_signals.correction = worst_corr;
                }
                let (retry_res, retry_key) = self.search_tokens(
                    &fixed_tokens,
                    &references,
                    postal_code.as_deref(),
                    &fixed_exp,
                    retry_signals,
                );
                let improved = match (res.status, retry_res.status) {
                    (Status::NotFound, Status::Confirmed | Status::Ambiguous) => true,
                    (Status::Ambiguous, Status::Confirmed) => true,
                    (Status::Ambiguous, Status::Ambiguous) => retry_res.total < res.total,
                    _ => false,
                };
                if improved {
                    return (retry_res, retry_key);
                }
            }
        }
        (res, key)
    }

    fn search_tokens<'a, 't>(
        &'a self,
        tokens: &[&'t str],
        references: &[&str],
        postal_code: Option<&str>,
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> (MatchResult<'a>, Option<ConfidenceKey>)
    where
        'a: 't,
    {
        let mut explanation = base_explanation.to_vec();
        let base_len = explanation.len();
        if let Some(road) = self.find_road_part(tokens) {
            let mut draft = self.search_by_road(
                &road,
                tokens,
                references,
                postal_code,
                explanation,
                base_len,
            );
            if draft.status() == Status::NotFound {
                let is_no_such_number = draft
                    .not_found
                    .as_ref()
                    .is_some_and(|(c, _)| *c == Code::NoSuchNumber);
                if let Some(branch) = self.search_omitted_branch_road(
                    &road,
                    tokens,
                    references,
                    &draft.explanation[..base_len],
                ) {
                    draft = branch;
                } else if is_no_such_number {
                    if let Some(sub_draft) =
                        self.search_road_sub_numbers(&road, tokens, &draft.explanation[..base_len])
                    {
                        draft = sub_draft;
                    }
                }
            }
            if !draft.force_ambiguous
                && !draft.signals.dual_reading
                && narrow_by_postal_code(
                    &mut draft.found,
                    |e| *e,
                    postal_code,
                    &mut draft.explanation,
                )
            {
                draft.recount_ambiguous_reason();
            }
            draft.signals.split_or_joined |= base_signals.split_or_joined;
            draft.signals.alias_or_admin |= base_signals.alias_or_admin;
            if draft.signals.correction == Correction::None {
                draft.signals.correction = base_signals.correction;
            }
            self.check_second_address(&mut draft, tokens);
            return draft.finish_with_key();
        }
        // 도로명·건물번호가 없으면 지번, 한자 없는 동명 법정리, 건물명 순으로 찾고, 그래도 없으면 무엇이 빠졌는지 가린다.
        if let Some(mut by_jibun) =
            self.search_jibun(tokens, references, postal_code, &mut explanation)
        {
            if by_jibun.status() == Status::NotFound {
                if let Some(hanja_draft) = self.search_jibun_without_hanja(
                    tokens,
                    references,
                    postal_code,
                    base_explanation,
                ) {
                    by_jibun = hanja_draft;
                }
            }
            by_jibun.signals.split_or_joined |= base_signals.split_or_joined;
            by_jibun.signals.alias_or_admin |= base_signals.alias_or_admin;
            if by_jibun.signals.correction == Correction::None {
                by_jibun.signals.correction = base_signals.correction;
            }
            self.check_second_address(&mut by_jibun, tokens);
            return by_jibun.finish_with_key();
        }
        explanation.truncate(base_len);
        if let Some(mut by_hanja) =
            self.search_jibun_without_hanja(tokens, references, postal_code, base_explanation)
        {
            by_hanja.signals.split_or_joined |= base_signals.split_or_joined;
            by_hanja.signals.alias_or_admin |= base_signals.alias_or_admin;
            if by_hanja.signals.correction == Correction::None {
                by_hanja.signals.correction = base_signals.correction;
            }
            self.check_second_address(&mut by_hanja, tokens);
            return by_hanja.finish_with_key();
        }
        // 행정동을 `제` 없이(`누리1동`) 적었으면 주소DB 표기(`누리제1동`)로 맞춰 지번을 다시 찾는다.
        // 찾은 경우에만 쓴다. 건물명 조회가 지번 뒤의 상호(`농협`)로 다른 동의 건물을 확정하지 않게 한다.
        if let Some((at, admin)) = tokens
            .iter()
            .enumerate()
            .find_map(|(i, t)| self.admin_dong_spelling(t).map(|a| (i, a)))
        {
            let mut fixed = tokens.to_vec();
            fixed[at] = admin;
            let mut admin_explanation = explanation.clone();
            admin_explanation.push(format!("행정동 표기 맞춤: {} → {admin}", tokens[at]));
            if let Some(mut draft) =
                self.search_jibun(&fixed, references, postal_code, &mut admin_explanation)
            {
                if draft.status() != Status::NotFound {
                    draft.signals.split_or_joined |= base_signals.split_or_joined;
                    draft.signals.alias_or_admin = true;
                    if draft.signals.correction == Correction::None {
                        draft.signals.correction = base_signals.correction;
                    }
                    self.check_second_address(&mut draft, &fixed);
                    return draft.finish_with_key();
                }
            }
        }
        if let Some(by_name) = self.search_name(tokens, postal_code, &explanation, base_signals) {
            if by_name.0.status != Status::NotFound {
                return by_name;
            }
            if let Some(fuzzy) = self.search_name_fuzzy(tokens, &explanation, base_signals) {
                return fuzzy;
            }
            return by_name;
        }
        let (code, reason) = self.why_unread(tokens);
        // 번호 앞의 이름을 모르면 도로명 오타인지 본다. 붙여 쓴 토큰(`세종대러209`)과
        // 띄어 쓴 도로명 오타(`세종대러 23길 5`)는 고칠 도로명이 나올 때만 변형해서 쓴다.
        let mut working = tokens.to_vec();
        let mut extra_split_or_joined = false;
        let mut written_label: Option<String> = None;
        let typo = if code == Code::UnknownRoad {
            if let Some(typo) = self.typo_roads(&working, references) {
                Some(typo)
            } else if let Some(typo) =
                self.glued_typo_roads(&mut working, references, &mut explanation)
            {
                extra_split_or_joined = true;
                Some(typo)
            } else if let Some((written, typo)) = self.spaced_typo_roads(&mut working, references) {
                extra_split_or_joined = true;
                written_label = Some(written);
                Some(typo)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(typo) = typo {
            let written = written_label.unwrap_or_else(|| working[typo.at].to_owned());
            if let [(road, kind)] = typo.roads[..] {
                let note = kind.note();
                explanation.push(format!(
                    "도로명 오타로 보고 고쳐 읽음: {written} → {road}{note}"
                ));
                working[typo.at] = road;
                if let Some(road) = self.road_part_at(&working, typo.at, road) {
                    let mut draft = self.search_by_road(
                        &road,
                        &working,
                        references,
                        postal_code,
                        explanation,
                        base_len,
                    );
                    if draft.matched == Code::Road {
                        draft.matched = Code::CorrectedRoad;
                    }
                    draft.signals.correction = Correction::from_typo(kind);
                    draft.signals.split_or_joined |=
                        base_signals.split_or_joined || extra_split_or_joined;
                    draft.signals.alias_or_admin |= base_signals.alias_or_admin;
                    self.check_second_address(&mut draft, &working);
                    return draft.finish_with_key();
                }
                return (not_found(explanation, code, reason), None);
            }
            // 고쳐 읽을 수 있는 도로명이 여럿이면 모두 후보로 둔다.
            let names: Vec<&str> = typo.roads.iter().map(|&(r, _)| r).collect();
            let correction = typo
                .roads
                .first()
                .map_or(Correction::None, |&(_, kind)| Correction::from_typo(kind));
            explanation.push(format!(
                "도로명 오타로 볼 수 있는 도로명이 여럿: {written} → {}",
                names.join(", ")
            ));
            let mut found = Vec::new();
            let mut next = typo.at + 1;
            let region_depth = self
                .read_region(
                    &working[..typo.at],
                    |t| self.has_name(t, EUP_MYEON),
                    |t| self.has_name(t, PLACE | ADMIN),
                )
                .depth();
            for (road, kind) in typo.roads {
                if let Some(road) = self.road_part_at(&working, typo.at, road) {
                    next = road.next;
                    let draft = self.search_road(&road, &working, references, Vec::new());
                    found.extend(draft.found.into_iter().map(|e| (kind.tier(), e)));
                }
            }
            // 가까운 교정 단계의 후보를 앞에 둔다.
            found.sort_by(|(ta, a), (tb, b)| ta.cmp(tb).then_with(|| region_order(a, b)));
            let found: Vec<AddressEntry<'_>> = found.into_iter().map(|(_, e)| e).collect();
            let mut draft = Draft::new(
                found,
                explanation,
                &working[next..],
                Code::CorrectedRoad,
                || (code, reason),
                |n| format!("오타로 볼 수 있는 도로명이 여럿이라 후보가 {n}곳입니다"),
            );
            draft.signals = SearchSignals {
                region_depth,
                correction,
                split_or_joined: base_signals.split_or_joined || extra_split_or_joined,
                alias_or_admin: base_signals.alias_or_admin,
                ..SearchSignals::default()
            };
            return draft.finish_with_key();
        }
        // 도로명 오타로 찾지 못했고 시군구 이상 지역이 있으면 지번 동·리 이름 오타인지 본다.
        if matches!(code, Code::UnknownRoad | Code::RegionOnly) {
            if let Some(tp) = self.typo_jibun_places(tokens, references) {
                let written = tokens[tp.at];
                let mut jibun_tokens = tokens.to_vec();
                if let [place] = tp.places[..] {
                    explanation.push(format!("동·리 오타로 보고 고쳐 읽음: {written} → {place}"));
                    jibun_tokens[tp.at] = place;
                    if let Some(mut draft) =
                        self.search_jibun(&jibun_tokens, references, postal_code, &mut explanation)
                    {
                        draft.signals.correction = Correction::from_typo(tp.kind);
                        draft.signals.split_or_joined |= base_signals.split_or_joined;
                        draft.signals.alias_or_admin |= base_signals.alias_or_admin;
                        self.check_second_address(&mut draft, &jibun_tokens);
                        return draft.finish_with_key();
                    }
                } else {
                    explanation.push(format!(
                        "동·리 오타로 볼 수 있는 이름이 여럿: {written} → {}",
                        tp.places.join(", ")
                    ));
                    let mut found = Vec::new();
                    let mut rest_len = 0usize;
                    let mut region_depth = confidence::RegionDepth::None;
                    for place in tp.places {
                        jibun_tokens[tp.at] = place;
                        if let Some(d) =
                            self.search_jibun(&jibun_tokens, references, None, &mut Vec::new())
                        {
                            region_depth = d.signals.region_depth;
                            rest_len = d.rest.len();
                            for entry in d.found {
                                if !found
                                    .iter()
                                    .any(|e: &AddressEntry<'_>| e.cmp_mgmt_no(&entry).is_eq())
                                {
                                    found.push(entry);
                                }
                            }
                        }
                    }
                    found.sort_by(region_order);
                    let rest = &tokens[tokens.len().saturating_sub(rest_len)..];
                    let mut draft = Draft::new(
                        found,
                        explanation,
                        rest,
                        Code::Jibun,
                        || (code, reason),
                        |n| format!("오타로 볼 수 있는 동·리가 여럿이라 후보가 {n}곳입니다"),
                    );
                    draft.signals = SearchSignals {
                        region_depth,
                        correction: Correction::from_typo(tp.kind),
                        split_or_joined: base_signals.split_or_joined,
                        alias_or_admin: base_signals.alias_or_admin,
                        ..SearchSignals::default()
                    };
                    return draft.finish_with_key();
                }
            }
        }
        // 정확한 건물명으로 찾지 못했고 지역 뒤에 주소 낱말이 아닌 글자가 있으면
        // 지역 한정 건물명 오타·부분 일치로 찾는다.
        if matches!(code, Code::RegionOnly | Code::MissingNumber) {
            if let Some(fuzzy) = self.search_name_fuzzy(tokens, &explanation, base_signals) {
                return fuzzy;
            }
        }
        (not_found(explanation, code, reason), None)
    }

    /// 한자 없이 적은 동명 법정리(`평사리 30-2`)를 주소DB의 한자 구별 법정리(`평사리(坪沙)`, `평사리(平沙)`)
    /// 모두에서 찾아 합친다. 한쪽에만 그 지번이 있으면 확정, 여럿이면 모호로 돌려준다.
    fn search_jibun_without_hanja<'a, 'r>(
        &'a self,
        tokens: &'r [&'r str],
        references: &[&str],
        postal_code: Option<&str>,
        base_explanation: &[String],
    ) -> Option<Draft<'a, 'r>>
    where
        'a: 'r,
    {
        for at in 0..tokens.len() {
            let token = tokens[at];
            if !token.ends_with('리') || !typo::has_jibun_number_after(tokens, at) {
                continue;
            }
            let variants: Vec<&'a str> = self
                .typo_index()
                .hanja_places_for(token)
                .map(|sym| self.names.get(sym))
                .collect();
            if variants.is_empty() {
                continue;
            }
            let mut matched_names: Vec<&'a str> = Vec::new();
            let mut found: Vec<AddressEntry<'a>> = Vec::new();
            let mut rest_len = 0usize;
            let mut region_depth = confidence::RegionDepth::None;
            let mut alias_or_admin = false;
            let mut trial = tokens.to_vec();
            for &variant in &variants {
                trial[at] = variant;
                if let Some(d) = self.search_jibun(&trial, references, None, &mut Vec::new()) {
                    if !d.found.is_empty() {
                        matched_names.push(variant);
                        region_depth = d.signals.region_depth;
                        alias_or_admin |= d.signals.alias_or_admin;
                        rest_len = d.rest.len();
                        for entry in d.found {
                            if !found
                                .iter()
                                .any(|e: &AddressEntry<'_>| e.cmp_mgmt_no(&entry).is_eq())
                            {
                                found.push(entry);
                            }
                        }
                    }
                }
            }
            if found.is_empty() {
                continue;
            }
            found.sort_by(region_order);
            let mut explanation = base_explanation.to_vec();
            explanation.push(format!(
                "한자 없이 적은 동명 법정리에서 찾음: {token} → {}",
                matched_names.join(", ")
            ));
            narrow_by_postal_code(&mut found, |e| *e, postal_code, &mut explanation);
            let rest = &tokens[tokens.len().saturating_sub(rest_len)..];
            let mut draft = Draft::new(
                found,
                explanation,
                rest,
                Code::Jibun,
                || {
                    (
                        Code::NoSuchNumber,
                        "동·리 이름은 있지만 그 지번이 없습니다".to_owned(),
                    )
                },
                |n| format!("한자 없는 동명 법정리에 후보가 {n}곳 있습니다"),
            );
            draft.signals = SearchSignals {
                region_depth,
                alias_or_admin,
                dual_reading: matched_names.len() > 1,
                ..SearchSignals::default()
            };
            return Some(draft);
        }
        None
    }

    /// 띄어 쓴 도로명에 오타나 `번길`·`길` 혼동이 있는 경우(`세종대러 23길 5`, `사직로 8번길 5`,
    /// `별빛러 12번길18-7`) 이어 붙여 도로명 오타 후보를 찾는다.
    fn spaced_typo_roads<'a, 't>(
        &'a self,
        tokens: &mut Vec<&'t str>,
        references: &[&str],
    ) -> Option<(String, typo::TypoRoads<'a>)>
    where
        'a: 't,
    {
        for at in 0..tokens.len() {
            // 1) 이미 띄어 쓴 도로명 모양(`세종대러 23길`, `중성로 32 번길`)
            if let Some(len) = spaced_road_len(&tokens[at..]) {
                let joined = tokens[at..at + len].concat();
                let mut merged = Vec::with_capacity(tokens.len() - len + 1);
                merged.extend_from_slice(&tokens[..at]);
                merged.push(joined.as_str());
                merged.extend_from_slice(&tokens[at + len..]);
                if let Some(typo) = self.typo_roads_at(&merged, at, references) {
                    let written = tokens[at..at + len].join(" ");
                    let first_road = typo.roads[0].0;
                    tokens.splice(at..at + len, std::iter::once(first_road));
                    return Some((written, typo));
                }
            }
            // 2) 뒤 토큰에 건물번호까지 붙여 쓴 경우(`별빛러 12번길18-7`)
            if at + 1 < tokens.len() {
                if let Some(parts) = glued_typo_parts(tokens[at + 1]) {
                    if spaced_road_len(&[tokens[at], parts[0]]) == Some(2) {
                        let joined = format!("{}{}", tokens[at], parts[0]);
                        let mut merged = Vec::with_capacity(tokens.len() + parts.len() - 2);
                        merged.extend_from_slice(&tokens[..at]);
                        merged.push(joined.as_str());
                        merged.extend_from_slice(&parts[1..]);
                        merged.extend_from_slice(&tokens[at + 2..]);
                        if let Some(typo) = self.typo_roads_at(&merged, at, references) {
                            let written = format!("{} {}", tokens[at], parts[0]);
                            let first_road = typo.roads[0].0;
                            let mut replacement = Vec::with_capacity(parts.len());
                            replacement.push(first_road);
                            replacement.extend_from_slice(&parts[1..]);
                            tokens.splice(at..at + 2, replacement);
                            return Some((written, typo));
                        }
                    }
                }
            }
        }
        None
    }

    /// 붙여 쓴 토큰(`세종대러209`, `별빛러8길5`, `마바사갈지하7`, `서울특별시종로구세종대러209`)을 나눠
    /// 도로명 오타 후보를 찾는다. 고칠 도로명이 나올 때만 `tokens`와 `explanation`을 갱신한다.
    fn glued_typo_roads<'a>(
        &'a self,
        tokens: &mut Vec<&str>,
        references: &[&str],
        explanation: &mut Vec<String>,
    ) -> Option<typo::TypoRoads<'a>> {
        for at in 0..tokens.len() {
            let token = tokens[at];
            if self.names.lookup(token).is_some() {
                continue;
            }
            let Some(parts) = glued_typo_parts(token) else {
                continue;
            };
            let expanded = replace_token(tokens, at, &parts);
            if let Some(typo) = self.typo_roads_at(&expanded, at, references) {
                explanation.push(format!("붙여 쓴 부분 나눔: {token} → {}", parts.join(" ")));
                *tokens = expanded;
                return Some(typo);
            }
        }
        // 지역 이름까지 붙여 쓴 오타(`종로구세종대러209`, `서울특별시종로구세종대러209`)는 앞에서부터
        // 지역 이름을 하나 이상 떼어 내고 남은 부분으로 오타 후보를 찾는다.
        for at in 0..tokens.len() {
            let token = tokens[at];
            if self.names.lookup(token).is_some() {
                continue;
            }
            if let Some((parts, typo)) = self.glued_region_typo_at(tokens, at, references) {
                let expanded = replace_token(tokens, at, &parts);
                explanation.push(format!("붙여 쓴 부분 나눔: {token} → {}", parts.join(" ")));
                *tokens = expanded;
                return Some(typo);
            }
        }
        None
    }

    fn glued_region_typo_at<'a, 't>(
        &'a self,
        tokens: &[&'t str],
        at: usize,
        references: &[&str],
    ) -> Option<(Vec<&'t str>, typo::TypoRoads<'a>)> {
        struct Ctx<'a, 't, 'r> {
            db: &'a AddressDb,
            tokens: &'r [&'t str],
            at: usize,
            after_numbered: bool,
            references: &'r [&'r str],
        }
        fn dfs<'a, 't>(
            ctx: &Ctx<'a, 't, '_>,
            from: usize,
            regions: &mut Vec<&'t str>,
            failed: &mut [bool],
        ) -> Option<(Vec<&'t str>, typo::TypoRoads<'a>)> {
            if failed[from] {
                return None;
            }
            let token = ctx.tokens[ctx.at];
            let rest = &token[from..];
            // 지역을 하나 이상 떼어 냈으면 먼저 남은 부분 전체를 오타 도로명으로 시험한다
            // (도로명 앞부분이 지역 이름과 같아도 잘려 나가지 않도록).
            if !regions.is_empty() && !rest.is_empty() {
                let tail = glued_typo_parts(rest).or_else(|| {
                    (ctx.after_numbered && rest.chars().any(|c| ('가'..='힣').contains(&c)))
                        .then(|| vec![rest])
                });
                if let Some(tail) = tail {
                    let road_at = ctx.at + regions.len();
                    let mut parts = Vec::with_capacity(regions.len() + tail.len());
                    parts.extend_from_slice(regions);
                    parts.extend_from_slice(&tail);
                    let expanded = replace_token(ctx.tokens, ctx.at, &parts);
                    if let Some(typo) = ctx.db.typo_roads_at(&expanded, road_at, ctx.references) {
                        return Some((parts, typo));
                    }
                }
            }
            for (i, c) in rest.char_indices().rev() {
                // 한 글자 조각은 지역 이름으로 자르지 않는다.
                if i == 0 {
                    break;
                }
                let end = from + i + c.len_utf8();
                let piece = &token[from..end];
                if !ctx.db.is_region_name(piece) {
                    continue;
                }
                regions.push(piece);
                if let Some(found) = dfs(ctx, end, regions, failed) {
                    return Some(found);
                }
                regions.pop();
            }
            failed[from] = true;
            None
        }

        let ctx = Ctx {
            db: self,
            tokens,
            at,
            after_numbered: road::numbered_after(tokens, at).is_some(),
            references,
        };
        let mut regions = Vec::new();
        let mut failed = vec![false; tokens[at].len() + 1];
        dfs(&ctx, 0, &mut regions, &mut failed)
    }

    /// 도로명·건물번호로 찾는다. 같은 입력을 지번으로도 읽을 수 있으면 지번으로도 찾아 맞춰 본다.
    fn search_by_road<'a, 'r>(
        &'a self,
        road: &RoadPart<'_>,
        tokens: &'r [&'r str],
        references: &[&str],
        postal_code: Option<&str>,
        explanation: Vec<String>,
        base_len: usize,
    ) -> Draft<'a, 'r> {
        let by_road = self.search_road(road, tokens, references, explanation);
        if by_road.status() != Status::NotFound {
            // 도로명 앞에 지번이 있거나(`봉선동 1028-10 봉선중앙로 63`), 도로명이 동 이름이기도 해서
            // 같은 토큰을 지번으로도 읽을 수 있으면(`남성로 62`) 지번으로도 찾아 맞춰 본다.
            // 도로명 앞의 지번은 번호까지 도로명 앞에 있다. 도로명 자리의 지번은 장소 이름부터 많아야
            // 세 토큰(`가상리 산 7`)이다. 그 범위까지만 훑는다.
            let end = if road.also_place {
                road.at + 3
            } else {
                road.at
            };
            let head = &tokens[..tokens.len().min(end)];
            let jibun = self.find_jibun_part(head).filter(|j| j.at <= road.at);
            let Some(jibun) = jibun else {
                return by_road;
            };
            let mut jibun_explanation = by_road.explanation[..base_len].to_vec();
            return match self.search_jibun(tokens, references, postal_code, &mut jibun_explanation)
            {
                Some(by_jibun) if by_jibun.status() != Status::NotFound => {
                    reconcile(by_road, &by_jibun, &jibun.text(), jibun.at == road.at)
                }
                _ => by_road,
            };
        }
        // 지번으로도 못 찾으면 도로명 쪽 이유를 알린다.
        let mut jibun_explanation = by_road.explanation[..base_len].to_vec();
        match self.search_jibun(tokens, references, postal_code, &mut jibun_explanation) {
            Some(by_jibun) if by_jibun.status() != Status::NotFound => by_jibun,
            _ => by_road,
        }
    }

    /// `○○로 10 5-2`처럼 가지도로명의 `번길`·`길`을 빠뜨린 입력을 보완해 찾는다.
    ///
    /// 원래 도로명·건물번호(`○○로 10`)와 지번으로 모두 찾지 못했고, 첫 번호가 지상 본번(부번·`번지`·앞자리 0 없음)이며
    /// 바로 뒤에 건물번호(`5-2`)가 이어질 때만 주소DB에 실존하는 `○○로10번길`·`○○로10길`로 다시 찾는다.
    /// 둘 다 맞으면 임의로 고르지 않고 모두 후보로 둔다.
    fn search_omitted_branch_road<'a, 'r>(
        &'a self,
        road: &RoadPart<'_>,
        tokens: &'r [&'r str],
        references: &[&str],
        base_explanation: &[String],
    ) -> Option<Draft<'a, 'r>> {
        if road.level != BuildingLevel::Ground
            || road.sub_no != 0
            || road.beonji
            || road.next != road.at + 2
            || tokens[road.at + 1].starts_with('0')
        {
            return None;
        }
        let numbered = road::numbered_after(tokens, road.at + 1)?;
        let mut matched: Vec<(&'a str, RoadPart<'a>, Draft<'a, 'r>)> = Vec::new();
        for suffix in ["번길", "길"] {
            let candidate = format!("{}{}{suffix}", road.road, road.main_no);
            let Some(sym) = self.names.lookup(&candidate) else {
                continue;
            };
            let kinds = self.index().kinds_of(sym);
            if kinds & ROAD == 0 {
                continue;
            }
            let branch = self.names.get(sym);
            let part = RoadPart {
                at: road.at,
                road: branch,
                level: numbered.level,
                main_no: numbered.main_no,
                sub_no: numbered.sub_no,
                beonji: numbered.beonji,
                next: numbered.next,
                also_place: kinds & (PLACE | ADMIN) != 0,
            };
            let draft = self.search_road(&part, tokens, references, Vec::new());
            if !draft.found.is_empty() {
                matched.push((branch, part, draft));
            }
        }
        match matched.len() {
            0 => None,
            1 => {
                let (branch, part, _) = matched.pop().unwrap();
                let mut explanation = base_explanation.to_vec();
                explanation.push(format!(
                    "도로명 오타로 보고 고쳐 읽음: {} {} → {branch} (번길·길 생략)",
                    road.road, road.main_no
                ));
                let mut draft = self.search_road(&part, tokens, references, explanation);
                if draft.matched == Code::Road {
                    draft.matched = Code::CorrectedRoad;
                }
                draft.signals.correction = Correction::GilVariant;
                draft.signals.split_or_joined = true;
                Some(draft)
            }
            _ => {
                let names: Vec<&str> = matched.iter().map(|&(b, _, _)| b).collect();
                let mut explanation = base_explanation.to_vec();
                explanation.push(format!(
                    "도로명 오타로 볼 수 있는 도로명이 여럿: {} {} → {} (번길·길 생략)",
                    road.road,
                    road.main_no,
                    names.join(", ")
                ));
                let region_depth = matched[0].2.signals.region_depth;
                let alias_or_admin = matched.iter().any(|(_, _, d)| d.signals.alias_or_admin);
                let mut found = Vec::new();
                for (_, _, d) in matched {
                    found.extend(d.found);
                }
                found.sort_by(region_order);
                let mut draft = Draft::new(
                    found,
                    explanation,
                    &tokens[numbered.next..],
                    Code::CorrectedRoad,
                    || {
                        (
                            Code::NoSuchNumber,
                            "도로명은 있지만 그 건물번호가 없습니다".to_owned(),
                        )
                    },
                    |n| format!("오타로 볼 수 있는 도로명이 여럿이라 후보가 {n}곳입니다"),
                );
                draft.signals = SearchSignals {
                    region_depth,
                    correction: Correction::GilVariant,
                    split_or_joined: true,
                    alias_or_admin,
                    ..SearchSignals::default()
                };
                Some(draft)
            }
        }
    }

    /// 건물번호(지번) 뒤에 주소가 하나 더 적혀 있으면(`… 가나로 1 / 누리시 다라로 5`) 그 주소도 찾는다.
    /// 다른 건물을 가리키면 임의로 하나를 고르지 않고 두 주소의 후보를 모두 둔다(앞 주소의 후보가 1순위).
    /// 같은 건물이면 확정을 유지한다. 찾은 뒤의 주소는 상세주소로 읽지 않는다.
    ///
    /// 뒤의 주소는 시도·시군구 이름이나 `도로명 건물번호`로 시작하고 도로명·지번 번호가 있는 부분으로 본다.
    /// 지역 없이 도로명부터 적었으면 앞 주소의 지역(입력 맨 앞의 시도·시군구·읍면)을 붙여 찾는다.
    fn check_second_address<'a>(&'a self, draft: &mut Draft<'a, '_>, tokens: &[&str]) {
        if draft.status() != Status::Confirmed {
            return;
        }
        let rest = draft.rest;
        let Some(at) = (0..rest.len()).find(|&i| {
            self.is_upper_region_name(rest[i]) || self.road_part_at(rest, i, rest[i]).is_some()
        }) else {
            return;
        };
        let mut chunk: Vec<&str> = Vec::new();
        if !self.is_upper_region_name(rest[at]) {
            chunk.extend(
                tokens
                    .iter()
                    .take_while(|t| self.is_upper_region_name(t) || self.has_name(t, EUP_MYEON)),
            );
        }
        chunk.extend_from_slice(&rest[at..]);
        // 지역 이름으로 시작하는 건물명(`누리 상가 2층`)은 주소가 아니다. 도로명·지번 번호가 있어야 한다.
        if self.find_road_part(&chunk).is_none() && self.find_jibun_part(&chunk).is_none() {
            return;
        }
        let (second, _) = self.search_tokens(&chunk, &[], None, &[], SearchSignals::default());
        if second.status == Status::NotFound {
            return;
        }
        let written = rest[at..].join(" ");
        draft.rest = &rest[..at];
        let first = draft.found[0];
        if second
            .candidates
            .iter()
            .any(|e| e.cmp_mgmt_no(&first).is_eq())
        {
            draft
                .explanation
                .push(format!("같은 건물의 주소가 한 번 더 적혀 있음: {written}"));
            return;
        }
        draft
            .explanation
            .push(format!("다른 주소도 적혀 있음: {written}"));
        draft.found.extend(second.candidates);
        draft.signals.dual_reading = true;
        draft.set_ambiguous_reason("한 칸에 적힌 두 주소가 서로 다른 건물을 가리킵니다");
    }

    /// 장소(법정동·법정리) 이름이면 주소DB에 저장된 그 이름.
    fn place_name(&self, name: &str) -> Option<&str> {
        let sym = self.names.lookup(name)?;
        (self.index().kinds_of(sym) & PLACE != 0).then(|| self.names.get(sym))
    }

    /// 지번 뒤에 붙여 쓴 꼬리말(`1562외3필지`, `48-좌측`)을 떼어 낸다. 앞 토큰(`prev`)이 동·리
    /// 이름이나 `산`일 때만.
    fn split_tail<'t>(&self, token: &'t str, prev: Option<&str>) -> Option<(&'t str, &'t str)> {
        let parts = split_jibun_tail(token)?;
        let prev = prev?;
        let after_place =
            prev == "산" || self.has_name(prev, PLACE | ADMIN) || self.legal_ri(prev).is_some();
        after_place.then_some(parts)
    }

    /// 주소DB에 없는 행정리(`광령1리`) 바로 뒤에 지번이 오면 숫자를 뺀 법정리(`광령리`)로 읽는다.
    /// 건물명의 일부(`가곡2리 마을회관`)일 수 있어 지번이 뒤따를 때만 바꾼다.
    fn read_admin_ri<'a>(&'a self, tokens: &mut [&'a str], explanation: &mut Vec<String>) -> bool {
        let mut changed = false;
        for i in 0..tokens.len().saturating_sub(1) {
            if !tokens[i].ends_with('리') {
                continue;
            }
            let next = tokens[i + 1];
            let numbered = next == "산" || is_number(next) || parse_jibun_list(next).is_some();
            if let Some(ri) = self.legal_ri(tokens[i]).filter(|_| numbered) {
                explanation.push(format!("행정리로 보고 법정리로 읽음: {} → {ri}", tokens[i]));
                tokens[i] = ri;
                changed = true;
            }
        }
        changed
    }

    /// 주소DB에 없는 행정리(`광령1리`)를 법정리 이름(`광령리`)으로. 그런 법정리가 있을 때만.
    fn legal_ri(&self, token: &str) -> Option<&str> {
        let ri = legal_ri_of(token)?;
        if self.name_kinds(token) != 0 {
            return None;
        }
        self.place_name(&ri)
    }

    /// 같은 읍면에 이름이 같은 법정리가 있어 이름 뒤에 한자를 붙여 구별한 경우(`평사리(坪沙)`,
    /// `평사리(平沙)`), 입력의 괄호 안 한자(`坪`, `坪沙`)로 하나가 정해지면 토큰을 그 이름으로 바꾼다.
    fn pick_hanja_places<'a>(
        &'a self,
        tokens: &mut [&'a str],
        hanja: &[&str],
        explanation: &mut Vec<String>,
    ) {
        // (괄호 앞 이름, 괄호 안 한자, 전체 이름). 전국에 몇 개뿐이라 그때그때 훑는다.
        let mut named: Vec<(&str, &str, &str)> = Vec::new();
        for place in &self.jibun_places {
            let name = self.names.get(place.name());
            let Some((key, rest)) = name.split_once('(') else {
                continue;
            };
            let inner = rest.trim_end_matches(')');
            if !named.iter().any(|&(_, _, n)| n == name) {
                named.push((key, inner, name));
            }
        }
        for token in tokens.iter_mut() {
            let picked: Vec<&str> = named
                .iter()
                .filter(|&&(key, inner, _)| {
                    key == *token && hanja.iter().any(|h| h.chars().all(|c| inner.contains(c)))
                })
                .map(|&(_, _, name)| name)
                .collect();
            if let [name] = picked[..] {
                explanation.push(format!("괄호 안 한자로 법정리를 고름: {token} → {name}"));
                *token = name;
            }
        }
    }

    /// 도로명주소·지번·건물명 어느 것으로도 읽지 못한 입력에서 무엇이 빠졌는지 가린다.
    fn why_unread(&self, tokens: &[&str]) -> (Code, String) {
        // 띄어 쓴 도로명(`중성로 99 번길 23`)을 이어 붙여도 주소DB에 없다.
        let spaced = (0..tokens.len()).find_map(|i| {
            let len = spaced_road_len(&tokens[i..])?;
            let numbered = tokens.get(i + len).is_some_and(|t| is_number(t));
            numbered.then(|| tokens[i..i + len].concat())
        });
        if let Some(road) = spaced {
            return (
                Code::UnknownRoad,
                format!("주소DB에 도로명 '{road}'이 없습니다"),
            );
        }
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

/// `tokens[at]`을 `parts`로 바꾼 새 토큰 목록.
fn replace_token<'t>(tokens: &[&'t str], at: usize, parts: &[&'t str]) -> Vec<&'t str> {
    let mut expanded = Vec::with_capacity(tokens.len() + parts.len() - 1);
    expanded.extend_from_slice(&tokens[..at]);
    expanded.extend_from_slice(parts);
    expanded.extend_from_slice(&tokens[at + 1..]);
    expanded
}

/// 후보가 여럿일 때 입력 앞쪽에 적혀 있던 5자리 우편번호(기초구역번호)와 일치하는 후보만 남긴다.
/// 일치하는 후보가 없거나(옛 우편번호·오입력) 모든 후보가 같으면 그대로 둔다.
pub(super) fn narrow_by_postal_code<'a, T>(
    found: &mut Vec<T>,
    entry: impl Fn(&T) -> AddressEntry<'a>,
    postal_code: Option<&str>,
    explanation: &mut Vec<String>,
) -> bool {
    let Some(zip) = postal_code else {
        return false;
    };
    if found.len() < 2 {
        return false;
    }
    let kept = found
        .iter()
        .filter(|item| entry(item).postal_code() == zip)
        .count();
    if kept == 0 || kept == found.len() {
        return false;
    }
    explanation.push(format!(
        "우편번호로 좁힘: {zip} ({}곳 → {kept}곳)",
        found.len()
    ));
    found.retain(|item| entry(item).postal_code() == zip);
    true
}

/// 후보 정렬 기준: 시도, 시군구, 관리번호.
pub(super) fn region_order(a: &AddressEntry<'_>, b: &AddressEntry<'_>) -> Ordering {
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

/// 후보가 여럿일 때의 코드: 지역이 갈리면 [`Code::MultipleRegions`], 아니면 [`Code::MultipleBuildings`].
fn ambiguous_code(found: &[AddressEntry<'_>]) -> Code {
    match found {
        [first, others @ ..] if others.iter().any(|e| area_of(e) != area_of(first)) => {
            Code::MultipleRegions
        }
        _ => Code::MultipleBuildings,
    }
}

/// 도로명으로 찾은 결과와 같은 입력을 지번으로 찾은 결과를 맞춰 본다. 후보를 자르기 전에 맞춰 봐야
/// 건물이 많은 필지(한 지번에 수백 채)에서도 겹치는 건물을 놓치지 않는다.
///
/// - `same_token`이 아니면 도로명과 지번을 둘 다 적은 것이다. 두 결과에 모두 있는 건물만 남기고,
///   겹치는 건물이 없으면 임의로 고르지 않고 두 결과를 모두 후보로 둔다.
/// - `same_token`이면 한 토큰을 도로명으로도 동 이름으로도 읽은 것이다. 두 읽기의 건물이 다르면
///   두 결과를 모두 후보로 둔다.
fn reconcile<'a, 'r>(
    mut by_road: Draft<'a, 'r>,
    by_jibun: &Draft<'a, '_>,
    jibun_text: &str,
    same_token: bool,
) -> Draft<'a, 'r> {
    let in_jibun = |e: &AddressEntry<'_>| by_jibun.found.iter().any(|j| j.cmp_mgmt_no(e).is_eq());
    let jibun_only: Vec<AddressEntry<'a>> = by_jibun
        .found
        .iter()
        .filter(|j| !by_road.found.iter().any(|r| r.cmp_mgmt_no(j).is_eq()))
        .copied()
        .collect();
    let both = by_road.found.iter().filter(|e| in_jibun(e)).count();
    if same_token {
        if jibun_only.is_empty() {
            return by_road;
        }
        by_road.signals.dual_reading = true;
        by_road
            .explanation
            .push(format!("동 이름으로도 읽음: 지번 {jibun_text}"));
        by_road.found.extend(jibun_only);
        by_road.set_ambiguous_reason("도로명주소로 읽은 건물과 지번주소로 읽은 건물이 다릅니다");
        return by_road;
    }
    by_road.signals.dual_reading = true;
    by_road
        .explanation
        .push(format!("지번도 적혀 있음: {jibun_text}"));
    if both == by_road.found.len() {
        return by_road;
    }
    if both > 0 {
        by_road.explanation.push(format!(
            "지번으로 좁힘: {jibun_text} ({}곳 → {both}곳)",
            by_road.found.len()
        ));
        by_road.found.retain(|e| in_jibun(e));
        by_road.set_ambiguous_reason("같은 도로명·건물번호·지번인 건물이 여럿입니다");
        return by_road;
    }
    by_road.found.extend(jibun_only);
    by_road.set_ambiguous_reason("도로명주소와 지번이 서로 다른 건물을 가리킵니다");
    by_road
}

/// 후보를 자르기 전의 검색 결과. [`Draft::finish_with_key`]로 [`MatchResult`]를 만든다.
pub(super) struct Draft<'a, 'r> {
    /// 정렬된 후보 전체
    pub found: Vec<AddressEntry<'a>>,
    pub explanation: Vec<String>,
    /// 건물번호(또는 지번) 뒤에 남은 토큰
    pub rest: &'r [&'r str],
    /// 후보가 하나일 때의 코드
    pub matched: Code,
    /// 후보가 없을 때의 코드와 이유. 후보가 없을 때만 채운다.
    pub not_found: Option<(Code, String)>,
    /// 후보가 여럿일 때의 이유. 후보가 여럿일 때만 채운다.
    pub ambiguous_reason: Option<String>,
    /// 후보가 1곳이어도 확정하지 않고 모호(`MultipleBuildings`)로 둘지 (부번 생략 등)
    pub force_ambiguous: bool,
    /// 신뢰도 보정용 검색 신호
    pub signals: SearchSignals,
}

impl<'a, 'r> Draft<'a, 'r> {
    /// `not_found`는 후보가 없을 때, `ambiguous_reason`은 후보가 여럿일 때만 부른다.
    pub fn new(
        found: Vec<AddressEntry<'a>>,
        explanation: Vec<String>,
        rest: &'r [&'r str],
        matched: Code,
        not_found: impl FnOnce() -> (Code, String),
        ambiguous_reason: impl FnOnce(usize) -> String,
    ) -> Self {
        let not_found = found.is_empty().then(not_found);
        let ambiguous_reason = (found.len() > 1).then(|| ambiguous_reason(found.len()));
        Draft {
            found,
            explanation,
            rest,
            matched,
            not_found,
            ambiguous_reason,
            force_ambiguous: false,
            signals: SearchSignals::default(),
        }
    }

    pub fn status(&self) -> Status {
        match self.found.len() {
            0 => Status::NotFound,
            1 if !self.force_ambiguous => Status::Confirmed,
            _ => Status::Ambiguous,
        }
    }

    /// 후보를 바꾼 뒤 모호 이유를 다시 정한다. 이유 끝에 후보 수를 붙인다.
    fn set_ambiguous_reason(&mut self, reason: &str) {
        let n = self.found.len();
        self.ambiguous_reason = (n > 1).then(|| format!("{reason} ({n}곳)"));
    }

    /// 후보를 좁힌 뒤 모호 사유는 그대로 두고 사유 속 마지막 후보 수(`N곳`)만 새 후보 수로 고친다.
    /// 후보가 하나만 남으면 사유를 지운다.
    fn recount_ambiguous_reason(&mut self) {
        let n = self.found.len();
        if n < 2 {
            self.ambiguous_reason = None;
            return;
        }
        let Some(reason) = self.ambiguous_reason.as_mut() else {
            return;
        };
        let Some(unit) = reason.rfind('곳') else {
            return;
        };
        let digits = reason[..unit]
            .bytes()
            .rev()
            .take_while(u8::is_ascii_digit)
            .count();
        if digits > 0 {
            reason.replace_range(unit - digits..unit, &n.to_string());
        }
    }

    /// 상태·처리 코드를 정하고 후보를 [`MAX_CANDIDATES`]개로 자른 뒤 상세주소와 신뢰도를 채운다.
    pub fn finish_with_key(self) -> (MatchResult<'a>, Option<ConfidenceKey>) {
        let Draft {
            mut found,
            mut explanation,
            rest,
            matched,
            not_found,
            ambiguous_reason,
            force_ambiguous,
            signals,
        } = self;
        let total = found.len();
        let (code, reason) = match found.as_slice() {
            [] => {
                // 후보가 없으면 `Draft::new`이 언제나 채운다.
                let (code, reason) = not_found.unwrap_or_else(|| {
                    let reason = "주소로 읽을 수 있는 부분이 없습니다";
                    (Code::NotAddress, reason.to_owned())
                });
                (code, Some(reason))
            }
            [_] if force_ambiguous => (Code::MultipleBuildings, ambiguous_reason),
            [_] => (matched, None),
            // 잘라 내기 전의 후보 전체로 가린다.
            many => (ambiguous_code(many), ambiguous_reason),
        };
        found.truncate(MAX_CANDIDATES);
        // 상세주소 자리의 건물명·법정동명은 후보에서 가져온다. 읍면은 본문에 들어가므로 참고항목이 아니다.
        let mut names = KnownNames::default();
        for e in &found {
            names.buildings.extend(e.building_names());
            if e.emd_kind() == EmdKind::Dong {
                names.references.push(e.emd_name());
            }
            names.regions.push((e.sido(), e.sigungu()));
        }
        let (detail, regions) = crate::detail::split_with_regions(rest, &names);
        if !regions.is_empty() {
            explanation.push(format!(
                "주소 뒤에 다시 적은 지역 이름은 상세주소에서 뺌: {}",
                regions.join(" ")
            ));
        }
        detail.explain(&mut explanation);
        let key = OutcomeCode::from_code(code).map(|outcome| ConfidenceKey {
            code: outcome,
            source: MatchSource::from_matched(matched),
            cand_bin: CandBin::from_total(if force_ambiguous { total.max(2) } else { total }),
            correction: signals.correction,
            narrowed_by_name: signals.narrowed_by_name,
            dual_reading: signals.dual_reading,
            // 신뢰도는 지역 이름을 빼기 전과 같게 둔다.
            has_other_detail: !detail.other.is_empty() || !regions.is_empty(),
            region_depth: signals.region_depth,
            alias_or_admin: signals.alias_or_admin,
            split_or_joined: signals.split_or_joined,
        });
        let confidence = key.map(confidence::lookup);
        (
            MatchResult {
                status: code.status(),
                code,
                confidence,
                candidates: found,
                total,
                explanation,
                reason,
                rest: rest.join(" "),
                detail,
            },
            key,
        )
    }
}

fn not_found<'a>(explanation: Vec<String>, code: Code, reason: String) -> MatchResult<'a> {
    MatchResult {
        status: code.status(),
        code,
        confidence: None,
        candidates: Vec::new(),
        total: 0,
        explanation,
        reason: Some(reason),
        rest: String::new(),
        detail: Detail::default(),
    }
}
