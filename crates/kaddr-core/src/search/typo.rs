//! 주소DB에 없는 도로명·동·리·지역 이름을 오타로 보고 고쳐 읽기.
//!
//! 도로명주소·지번·건물명 어느 것으로도 찾지 못했고, 대상 이름이 주소DB에 없을 때만 쓴다.
//! 도로명 오타는 1–3단계 후보를 함께 모아, 적은 지역에 그 건물번호가 있는 도로명이 둘 이상이면 모두
//! 후보로 둔다(가까운 단계가 앞). 1단계 후보 없이 2·3단계로만 고칠 때는 같은 자리 한 글자를 통째로 바꾼
//! 도로명도 경합 후보로 본다. 4단계는 1–3단계 후보가 없을 때만 본다.
//!
//! 1. 한 글자에서 초성·중성·종성 가운데 하나만 다름 (`세종대러` → `세종대로`, `백율로` → `백률로`),
//!    또는 숫자 뒤의 `번길`과 `길` (`사직로8번길` → `사직로8길`)
//! 2. 끝 글자가 아닌 한글 음절 하나가 빠지거나 더 들어감 (`세대로` → `세종대로`, `세종대대로` → `세종대로`)
//! 3. 세 글자 이상 도로명의 한 글자에서 자모 둘이 다름 (`세전대로` → `세종대로`, 시군구 이상 지역 필요)
//! 4. 시군구(또는 단층제 시도·동)가 적혀 있을 때 그 지역 도로명 안에서:
//!    - 인접 음절 자리 바꿈 (`종세대로` → `세종대로`)
//!    - 끝 글자 `로`·`길` 생략 (`세종대` → `세종대로`, `별빛로12번` → `별빛로12번길`)
//!    - 자모 열 Damerau-Levenshtein 거리 1–2 (`테헤라노` → `테헤란로`, `별빛ㄹ` → `별빛로`, `세조애로` → `세종대로`)
//!
//! 숫자·영문은 고치지 않는다(`1길`과 `11길`은 다른 도로다). 적은 지역에 그 건물번호가 있는 도로명만 후보로
//! 남긴다. 법정동·법정리·행정동 이름과도 그만큼 가깝고 그 이름으로 읽은 지번이 적은 지역에 있으면
//! 지번주소를 잘못 적었을 수도 있어 도로명으로 고치지 않는다.

use crate::db::AddressDb;
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};
use crate::pool::Sym;

use super::region::Region;
use super::road::numbered_after;
use super::tokenize::{is_number, is_road_piece, is_road_suffix, parse_jibun_list};

/// 오타를 고쳐 읽은 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TypoKind {
    /// 한 자모 차이 (`세종대러` → `세종대로`)
    OneJamo,
    /// 숫자 뒤 `번길`·`길` (`사직로8번길` → `사직로8길`)
    GilVariant,
    /// 한글 한 음절 빠짐 (`세대로` → `세종대로`)
    MissingSyllable,
    /// 한글 한 음절 겹침 (`세종대대로` → `세종대로`)
    ExtraSyllable,
    /// 한 글자 안 자모 둘 차이 (`세전대로` → `세종대로`)
    TwoJamo,
    /// 인접한 두 한글 음절의 자리 바꿈 (`종세대로` → `세종대로`)
    SyllableSwap,
    /// 끝 글자 `로`·`길` 생략 (`세종대` → `세종대로`, `별빛로12번` → `별빛로12번길`)
    SuffixOmitted,
    /// 자모 열 편집 거리 1–2 (`테헤라노` → `테헤란로`, `별빛ㄹ` → `별빛로`)
    JamoSequence,
    /// 같은 자리의 한 글자가 통째로 다름 (`가나1붙길` → `가나1안길`). 2·3단계 교정과 경합하는 후보로만 쓴다.
    SyllableSubstituted,
}

impl TypoKind {
    /// 교정 단계 (모듈 설명의 1–4). 후보가 여럿일 때 가까운 단계의 후보를 앞에 둔다.
    pub fn tier(self) -> u8 {
        match self {
            TypoKind::OneJamo | TypoKind::GilVariant => 1,
            TypoKind::MissingSyllable | TypoKind::ExtraSyllable => 2,
            TypoKind::TwoJamo => 3,
            // 한 글자를 통째로 바꾼 후보는 자모 둘 차이보다 멀다.
            TypoKind::SyllableSwap
            | TypoKind::SuffixOmitted
            | TypoKind::JamoSequence
            | TypoKind::SyllableSubstituted => 4,
        }
    }

    /// 설명 줄 끝에 붙일 방식 표시. 한 자모·`번길`/`길` 교정은 빈 문자열이다.
    pub fn note(self) -> &'static str {
        match self {
            TypoKind::OneJamo | TypoKind::GilVariant => "",
            TypoKind::MissingSyllable => " (한 글자 빠짐)",
            TypoKind::ExtraSyllable => " (한 글자 겹침)",
            TypoKind::TwoJamo => " (자모 둘 차이)",
            TypoKind::SyllableSwap => " (글자 순서 바뀜)",
            TypoKind::SuffixOmitted => " (끝 글자 생략)",
            TypoKind::JamoSequence => " (자모 열 유사)",
            TypoKind::SyllableSubstituted => " (한 글자 다름)",
        }
    }
}

/// 적은 이름과 비슷한 이름.
#[derive(Default)]
struct Similar<'a> {
    roads: Vec<(&'a str, TypoKind)>,
    /// 도로명이 아닌 법정동·법정리·행정동 이름
    places: Vec<&'a str>,
}

/// 고쳐 읽을 자리와 그 자리에 들어갈 수 있는 도로명.
pub(super) struct TypoRoads<'a> {
    pub at: usize,
    pub roads: Vec<(&'a str, TypoKind)>,
}

/// 고쳐 읽을 자리와 그 자리에 들어갈 수 있는 지번 동·리 이름.
pub(super) struct TypoPlaces<'a> {
    pub at: usize,
    pub places: Vec<&'a str>,
    pub kind: TypoKind,
}

impl AddressDb {
    /// 건물번호 앞의, 주소DB에 없는 이름을 고쳐 읽을 수 있는 도로명. 적은 지역에 그 건물번호가 있는
    /// 도로명만 둔다. 앞에서부터 처음으로 그런 도로명이 있는 자리를 돌려준다.
    pub(super) fn typo_roads<'a>(
        &'a self,
        tokens: &[&str],
        references: &[&str],
    ) -> Option<TypoRoads<'a>> {
        (0..tokens.len()).find_map(|at| self.typo_roads_at(tokens, at, references))
    }

    /// `at` 자리의 주소DB에 없는 이름을 고쳐 읽을 수 있는 도로명.
    pub(super) fn typo_roads_at<'a>(
        &'a self,
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> Option<TypoRoads<'a>> {
        let written = *tokens.get(at)?;
        // 띄어 쓴 도로명의 뒷부분 토큰(`번길`, `23길`, 숫자 뒤의 `가길`)은 도로명 전체가 아니다.
        if is_spaced_road_piece(tokens, at)
            || numbered_after(tokens, at).is_none()
            || self.names.lookup(written).is_some()
        {
            return None;
        }
        // 1–3단계 후보는 모두 모은다. 가까운 단계에서 후보가 나와도 다른 단계에 같은 건물번호를 가진
        // 도로명이 있으면(`가나1냐길` → `가나1나길`·`가나1가길`) 어느 쪽을 잘못 적었는지 정할 수 없다.
        // 후보는 가까운 단계부터 둔다. 후보가 나오기 전 단계에 지번 읽기가 있으면 고치지 않는다.
        let mut roads: Vec<(&'a str, TypoKind)> = Vec::new();
        // 1단계: 한 자모 차이·`번길`↔`길`.
        let one_jamo = self.similar_one_jamo(written);
        if self.has_jibun_reading(&one_jamo.places, tokens, at, references) {
            return None;
        }
        push_new(
            &mut roads,
            self.filter_matching_roads(one_jamo.roads, tokens, at, references),
        );
        // 2단계: 한 음절 빠짐·겹침.
        let syllable_edit = self.similar_syllable_edit(written);
        let found_before = !roads.is_empty();
        if !found_before && self.has_jibun_reading(&syllable_edit.places, tokens, at, references) {
            return None;
        }
        push_new(
            &mut roads,
            self.filter_matching_roads(syllable_edit.roads, tokens, at, references),
        );
        // 3단계 이후는 시군구(또는 단층제 시도·동)가 적혀 있을 때만 본다.
        let region = self.read_region(
            &tokens[..at],
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let has_sigungu = region.sigungu.is_some() || region.emd.is_some();
        if written.chars().count() > 2 && (has_sigungu || region.areas.is_some()) {
            let two_jamo = self.similar_two_jamo(written);
            let found_before = !roads.is_empty();
            if !found_before && self.has_jibun_reading(&two_jamo.places, tokens, at, references) {
                return None;
            }
            push_new(
                &mut roads,
                two_jamo
                    .roads
                    .into_iter()
                    .filter(|&(road, _)| {
                        self.road_part_at(tokens, at, road).is_some_and(|part| {
                            let draft = self.search_road(&part, tokens, references, Vec::new());
                            !draft.found.is_empty()
                                && (has_sigungu
                                    || draft.found.iter().all(|e| e.sigungu().is_empty()))
                        })
                    })
                    .collect(),
            );
        }
        // 1단계 후보가 없으면 같은 자리 한 글자를 통째로 바꾼 도로명도 같은 거리로 본다.
        // `가나1붙길`은 `가나1길`에서 한 글자가 더 들어간 것일 수도, `가나1안길`에서 한 글자를 바꾼 것일 수도 있다.
        // 이런 도로명은 경합 후보로만 두고 혼자서는 고쳐 읽지 않는다.
        if !roads.is_empty() && roads.iter().all(|&(_, kind)| kind.tier() >= 2) {
            push_new(
                &mut roads,
                self.filter_matching_roads(
                    self.similar_syllable_substituted(written),
                    tokens,
                    at,
                    references,
                ),
            );
        }
        if !roads.is_empty() {
            return Some(TypoRoads { at, roads });
        }
        // 4단계: 지역(시군구·단층제 시도·특정 동) 한정 자모 열 유사·음절 자리 바꿈·끝 글자 생략.
        self.typo_roads_by_jamo_seq(tokens, at, references, &region)
    }

    /// 4단계: 적은 지역에 속한 도로명 안에서 인접 음절 자리 바꿈, 끝 `로`·`길` 생략,
    /// 자모 열 Damerau-Levenshtein 거리 1–2 후보를 단일 패스로 찾는다.
    fn typo_roads_by_jamo_seq<'a>(
        &'a self,
        tokens: &[&str],
        at: usize,
        references: &[&str],
        region: &Region<'_>,
    ) -> Option<TypoRoads<'a>> {
        let written = tokens[at];
        let areas = self.area_syms_of(region);
        if areas.is_empty() {
            return None;
        }
        let wj = to_jamo(written);
        if wj.len() < 5 {
            return None;
        }
        let allow_dist2 = wj.len() >= 7;
        let max_dist = if allow_dist2 { 2 } else { 1 };
        let (tier4a, tier4b) = self.similar_jamo_in_areas_tiered(written, &wj, &areas, max_dist);

        // 4a: 음절 자리 바꿈, 끝 `로`·`길` 생략, 자모 열 거리 1.
        if self.has_jibun_reading(&tier4a.places, tokens, at, references) {
            return None;
        }
        let roads = self.filter_matching_roads(tier4a.roads, tokens, at, references);
        if !roads.is_empty() {
            return Some(TypoRoads { at, roads });
        }

        // 4b: 자모 열 거리 2 (3음절 이상, 자모 7개 이상일 때만).
        if !allow_dist2 {
            return None;
        }
        if self.has_jibun_reading(&tier4b.places, tokens, at, references) {
            return None;
        }
        let roads = self.filter_matching_roads(tier4b.roads, tokens, at, references);
        (!roads.is_empty()).then_some(TypoRoads { at, roads })
    }

    /// 지번 번호 앞의, 주소DB에 없는 동·리 이름을 적은 지역(시군구·단층제 시도) 안에서 고쳐 읽는다.
    pub(super) fn typo_jibun_places<'a>(
        &'a self,
        tokens: &[&str],
        references: &[&str],
    ) -> Option<TypoPlaces<'a>> {
        for at in 0..tokens.len() {
            let written = tokens[at];
            if self.names.lookup(written).is_some() || !has_jibun_number_after(tokens, at) {
                continue;
            }
            let region = self.read_region(&tokens[..at], |t| self.has_name(t, PLACE), |_| false);
            let areas = self.area_syms_of(&region);
            if areas.is_empty() {
                continue;
            }
            let wj = to_jamo(written);
            if wj.len() < 4 {
                continue;
            }
            // 1단계: 한 자모 차이 또는 자모 열 거리 1. 같은 거리의 도로명 읽기가 있으면 고치지 않는다.
            if self.has_road_reading_in_areas(written, &wj, &areas, tokens, at, references, 1) {
                continue;
            }
            let mut tier1 = self.similar_places_in_areas(written, &wj, &areas, 1, false);
            tier1.retain(|&place| self.matches_jibun(place, tokens, at, references));
            if !tier1.is_empty() {
                return Some(TypoPlaces {
                    at,
                    places: tier1,
                    kind: TypoKind::OneJamo,
                });
            }
            // 2단계: 음절 자리 바꿈 또는 자모 열 거리 2 (자모 6개 이상).
            if wj.len() >= 6 {
                if self.has_road_reading_in_areas(written, &wj, &areas, tokens, at, references, 2) {
                    continue;
                }
                let mut tier2 = self.similar_places_in_areas(written, &wj, &areas, 2, true);
                tier2.retain(|&place| self.matches_jibun(place, tokens, at, references));
                if !tier2.is_empty() {
                    return Some(TypoPlaces {
                        at,
                        places: tier2,
                        kind: TypoKind::TwoJamo,
                    });
                }
            }
        }
        None
    }

    /// 숫자 토큰 앞의 모르는 지역 토큰(시도·시군구)을 고친다. 유일하게 맞는 이름과 교정 방식을 돌려준다.
    pub(super) fn fix_region_tokens<'a>(
        &'a self,
        tokens: &[&str],
    ) -> Vec<(usize, &'a str, TypoKind)> {
        let stop = tokens
            .iter()
            .position(|t| is_number(t) || parse_jibun_list(t).is_some())
            .unwrap_or(tokens.len())
            .min(tokens.len().saturating_sub(1));
        let mut fixes = Vec::new();
        for at in 0..stop {
            let token = tokens[at];
            // 바로 뒤에 번호가 오면 도로명·동 이름 자리이므로 지역으로 고치지 않는다.
            if has_jibun_number_after(tokens, at) || numbered_after(tokens, at).is_some() {
                continue;
            }
            if self.is_region_name(token)
                || self.name_kinds(token) != 0
                || token.bytes().any(|b| b.is_ascii_digit())
            {
                continue;
            }
            let wj = to_jamo(token);
            if token.chars().count() < 3 || wj.len() < 6 {
                continue;
            }
            if let Some((fixed, kind)) = self.match_sido_typo(token, &wj) {
                fixes.push((at, fixed, kind));
                continue;
            }
            let prev = at.checked_sub(1).map(|p| {
                fixes
                    .iter()
                    .rev()
                    .find(|&&(i, _, _)| i == p)
                    .map_or(tokens[p], |&(_, s, _)| s)
            });
            if let Some(fixed) = self.match_sigungu_typo(token, &wj, prev) {
                fixes.push((at, fixed, TypoKind::OneJamo));
            }
        }
        fixes
    }

    fn match_sido_typo<'a>(&'a self, token: &str, wj: &[u32]) -> Option<(&'a str, TypoKind)> {
        let typo = self.typo_index();
        let mut exact1 = Vec::new();
        let mut near2 = Vec::new();
        for &sym in typo.sidos() {
            let sido = self.names.get(sym);
            let sj = to_jamo(sido);
            if one_jamo_apart(token, sido) || jamo_edit_distance_within(wj, &sj, 1).is_some() {
                exact1.push(sido);
            } else if sido.chars().count() >= 4
                && (one_hangul_deleted(token, sido)
                    || one_hangul_deleted(sido, token)
                    || jamo_edit_distance_within(wj, &sj, 2).is_some())
            {
                near2.push(sido);
            }
        }
        match exact1.as_slice() {
            [only] => Some((only, TypoKind::OneJamo)),
            [] => match near2.as_slice() {
                [only] => Some((only, TypoKind::TwoJamo)),
                _ => None,
            },
            _ => None,
        }
    }

    fn match_sigungu_typo<'a>(
        &'a self,
        token: &str,
        wj: &[u32],
        prev: Option<&str>,
    ) -> Option<&'a str> {
        let keys = &self.index().sigungu_keys;
        let mut hits: Vec<&'a str> = Vec::new();
        for sym in 1..crate::db::to_u32(keys.len()) {
            let key = keys.get(sym);
            if key.contains(' ') || key.chars().count() < 3 || !key.ends_with(['시', '군', '구'])
            {
                continue;
            }
            if one_jamo_apart(token, key) {
                hits.push(key);
                continue;
            }
            let kj = to_jamo(key);
            if jamo_edit_distance_within(wj, &kj, 1).is_some() {
                hits.push(key);
            }
        }
        if hits.len() > 1 {
            if let Some(prev) = prev {
                let paired: Vec<&'a str> = hits
                    .iter()
                    .copied()
                    .filter(|&cand| !self.sigungus_of_pair(prev, cand).is_empty())
                    .collect();
                if paired.len() == 1 {
                    return Some(paired[0]);
                }
            }
            return None;
        }
        hits.first().copied()
    }

    /// 적은 지역(`Region`)에서 시군구(또는 단층제 시도) 이름 번호를 모은다.
    pub(super) fn area_syms_of(&self, region: &Region<'_>) -> Vec<Sym> {
        let mut syms = Vec::new();
        let push_name = |syms: &mut Vec<Sym>, name: &str| {
            if let Some(sym) = self.names.lookup(name) {
                if !syms.contains(&sym) {
                    syms.push(sym);
                }
            }
        };
        for &s in &region.sigungus {
            push_name(&mut syms, s);
        }
        for area in region.sigungu_also {
            for &s in area.sigungus {
                push_name(&mut syms, s);
            }
        }
        if syms.is_empty() {
            if let Some(areas) = &region.areas {
                for area in areas {
                    if area.sigungus.is_empty() {
                        // 단층제 시도(세종 등)만 `roads_by_area`에 시도 번호로 들어 있다.
                        push_name(&mut syms, area.sido);
                    } else {
                        for &s in area.sigungus {
                            push_name(&mut syms, s);
                        }
                    }
                }
            }
        }
        // 시군구 없이 특정 동·읍면만 적은 경우(최대 5개 시군구 이하로 좁혀질 때만).
        if syms.is_empty() {
            if let Some(place_name) = region.emd.or(region.dong) {
                if let Some(place_sym) = self.names.lookup(place_name) {
                    let areas = self.typo_index().areas_of_place(place_sym);
                    if areas.len() <= 5 {
                        for sym in areas {
                            if !syms.contains(&sym) {
                                syms.push(sym);
                            }
                        }
                    }
                }
            }
        }
        syms
    }

    fn similar_jamo_in_areas_tiered<'a>(
        &'a self,
        written: &str,
        wj: &[u32],
        areas: &[Sym],
        max_dist: usize,
    ) -> (Similar<'a>, Similar<'a>) {
        let typo = self.typo_index();
        let mut t1 = Similar::default();
        let mut t2 = Similar::default();

        // 인접 한글 음절 자리 바꿈 (`종세대로` → `세종대로`)
        for swapped in adjacent_hangul_swaps(written) {
            if let Some(sym) = self.names.lookup(&swapped) {
                let kinds = self.index().kinds_of(sym);
                let name = self.names.get(sym);
                if kinds & ROAD != 0 && !t1.roads.iter().any(|&(r, _)| r == name) {
                    t1.roads.push((name, TypoKind::SyllableSwap));
                } else if kinds & (PLACE | ADMIN) != 0 && !t1.places.contains(&name) {
                    t1.places.push(name);
                }
            }
        }
        // 끝 글자 `로`·`길` 생략 (`별빛로12번` → `별빛로12번길`, `세종대` → `세종대로`)
        for suffix_cand in omitted_suffix_candidates(written) {
            if let Some(sym) = self.names.lookup(&suffix_cand) {
                let kinds = self.index().kinds_of(sym);
                let name = self.names.get(sym);
                if kinds & ROAD != 0 && !t1.roads.iter().any(|&(r, _)| r == name) {
                    t1.roads.push((name, TypoKind::SuffixOmitted));
                }
            }
        }

        let mut jamo_buf = Vec::with_capacity(32);
        for &area in areas {
            for sym in typo.roads_in_area(area) {
                let name = self.names.get(sym);
                // 끝에 온전한 글자가 더 붙은 이름(`들판로가` → `들판로`)은 자모 오타로 고치지 않는다.
                if name == written || written.starts_with(name) || !digits_match(written, name) {
                    continue;
                }
                to_jamo_into(name, &mut jamo_buf);
                match jamo_edit_distance_within(wj, &jamo_buf, max_dist) {
                    Some(1) if !t1.roads.iter().any(|&(r, _)| r == name) => {
                        t1.roads.push((name, TypoKind::JamoSequence));
                    }
                    Some(2) if !t2.roads.iter().any(|&(r, _)| r == name) => {
                        t2.roads.push((name, TypoKind::JamoSequence));
                    }
                    _ => {}
                }
            }
            for sym in typo.places_in_area(area) {
                let name = self.names.get(sym);
                if name == written || !digits_match(written, name) {
                    continue;
                }
                if self.index().kinds_of(sym) & ROAD != 0 {
                    continue;
                }
                to_jamo_into(name, &mut jamo_buf);
                match jamo_edit_distance_within(wj, &jamo_buf, max_dist) {
                    Some(1) => {
                        if !t1.places.contains(&name) {
                            t1.places.push(name);
                        }
                        if !t2.places.contains(&name) {
                            t2.places.push(name);
                        }
                    }
                    Some(2) if !t2.places.contains(&name) => {
                        t2.places.push(name);
                    }
                    _ => {}
                }
            }
        }
        (t1, t2)
    }

    fn similar_places_in_areas<'a>(
        &'a self,
        written: &str,
        wj: &[u32],
        areas: &[Sym],
        max_dist: usize,
        include_swap: bool,
    ) -> Vec<&'a str> {
        let typo = self.typo_index();
        let mut out = Vec::new();
        if include_swap {
            for swapped in adjacent_hangul_swaps(written) {
                if let Some(sym) = self.names.lookup(&swapped) {
                    if self.index().kinds_of(sym) & (PLACE | ADMIN) != 0 {
                        let name = self.names.get(sym);
                        if !out.contains(&name) {
                            out.push(name);
                        }
                    }
                }
            }
        }
        let mut jamo_buf = Vec::with_capacity(24);
        for &area in areas {
            for sym in typo.places_in_area(area) {
                let name = self.names.get(sym);
                if name == written || !digits_match(written, name) {
                    continue;
                }
                let matched = if max_dist == 1 && one_jamo_apart(written, name) {
                    true
                } else {
                    to_jamo_into(name, &mut jamo_buf);
                    jamo_edit_distance_within(wj, &jamo_buf, max_dist) == Some(max_dist)
                };
                if matched && !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    }

    fn matches_jibun(&self, place: &str, tokens: &[&str], at: usize, references: &[&str]) -> bool {
        let mut read = tokens.to_vec();
        read[at] = place;
        self.search_jibun(&read, references, None, &mut Vec::new())
            .is_some_and(|draft| !draft.found.is_empty())
    }

    fn has_jibun_reading(
        &self,
        places: &[&str],
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> bool {
        places
            .iter()
            .any(|&place| self.matches_jibun(place, tokens, at, references))
    }

    /// 같은 지역에 `max_dist` 이하로 가까운 도로명이 있고 그 건물번호도 있으면 `true`.
    /// 지번 오타 교정이 도로명 오타와 겹칠 때 임의로 지번을 고르지 않기 위한 대칭 가드다.
    #[allow(clippy::too_many_arguments)]
    fn has_road_reading_in_areas(
        &self,
        written: &str,
        wj: &[u32],
        areas: &[Sym],
        tokens: &[&str],
        at: usize,
        references: &[&str],
        max_dist: usize,
    ) -> bool {
        if numbered_after(tokens, at).is_none() {
            return false;
        }
        let typo = self.typo_index();
        let mut jamo_buf = Vec::with_capacity(24);
        for &area in areas {
            for sym in typo.roads_in_area(area) {
                let road = self.names.get(sym);
                if !digits_match(written, road) {
                    continue;
                }
                let close = if max_dist == 1 {
                    one_jamo_apart(written, road) || {
                        to_jamo_into(road, &mut jamo_buf);
                        jamo_edit_distance_within(wj, &jamo_buf, 1).is_some()
                    }
                } else {
                    one_jamo_apart(written, road) || two_jamo_apart(written, road) || {
                        to_jamo_into(road, &mut jamo_buf);
                        jamo_edit_distance_within(wj, &jamo_buf, max_dist).is_some()
                    }
                };
                if close
                    && self.road_part_at(tokens, at, road).is_some_and(|part| {
                        !self
                            .search_road(&part, tokens, references, Vec::new())
                            .found
                            .is_empty()
                    })
                {
                    return true;
                }
            }
        }
        false
    }

    fn filter_matching_roads<'a>(
        &'a self,
        candidates: Vec<(&'a str, TypoKind)>,
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> Vec<(&'a str, TypoKind)> {
        candidates
            .into_iter()
            .filter(|&(road, _)| {
                self.road_part_at(tokens, at, road).is_some_and(|part| {
                    let draft = self.search_road(&part, tokens, references, Vec::new());
                    !draft.found.is_empty()
                })
            })
            .collect()
    }

    /// 한 자모만 다른 도로명·동·리 이름과 `번길`·`길`만 다른 도로명.
    fn similar_one_jamo(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        for sym in self.typo_index().one_syllable_apart(written) {
            let name = self.names.get(sym);
            if !one_jamo_apart(written, name) {
                continue;
            }
            let kinds = index.kinds_of(sym);
            // 동 이름이기도 한 도로명(`세종로`)은 도로명으로 찾을 때 지번으로도 맞춰 본다.
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::OneJamo));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        let other = gil_variant(written).and_then(|name| self.names.lookup(&name));
        if let Some(sym) = other.filter(|&sym| index.kinds_of(sym) & ROAD != 0) {
            let name = self.names.get(sym);
            if !similar.roads.iter().any(|&(r, _)| r == name) {
                similar.roads.push((name, TypoKind::GilVariant));
            }
        }
        similar
    }

    /// 끝 글자가 아닌 한글 음절 하나가 빠지거나 더 들어간 도로명·동·리 이름.
    fn similar_syllable_edit(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        // 빠짐: 적은 이름의 한글 음절이 2개 이상일 때만 찾는다.
        if hangul_count(written) >= 2 {
            for sym in self.typo_index().one_syllable_longer(written) {
                let name = self.names.get(sym);
                if !one_hangul_deleted(written, name) {
                    continue;
                }
                let kinds = index.kinds_of(sym);
                if kinds & ROAD != 0 {
                    if !similar.roads.iter().any(|&(r, _)| r == name) {
                        similar.roads.push((name, TypoKind::MissingSyllable));
                    }
                } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                    similar.places.push(name);
                }
            }
        }
        // 겹침: 끝 글자가 아닌 한글 음절을 하나 뺀 이름이 주소DB에 있고 한글 2음절 이상일 때.
        let mut shortened = String::with_capacity(written.len());
        for (at, c) in written.char_indices() {
            if syllable(c).is_none() || at + c.len_utf8() == written.len() {
                continue;
            }
            shortened.clear();
            shortened.push_str(&written[..at]);
            shortened.push_str(&written[at + c.len_utf8()..]);
            if hangul_count(&shortened) < 2 {
                continue;
            }
            let Some(sym) = self.names.lookup(&shortened) else {
                continue;
            };
            let name = self.names.get(sym);
            let kinds = index.kinds_of(sym);
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::ExtraSyllable));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        similar
    }

    /// 같은 자리의 한 글자에서 자모가 둘 이상 다른 도로명.
    fn similar_syllable_substituted(&self, written: &str) -> Vec<(&str, TypoKind)> {
        let index = self.index();
        let mut roads: Vec<(&str, TypoKind)> = Vec::new();
        for sym in self.typo_index().one_syllable_apart(written) {
            let name = self.names.get(sym);
            if index.kinds_of(sym) & ROAD == 0
                || !(jamo_apart(written, name, 2) || jamo_apart(written, name, 3))
                || roads.iter().any(|&(r, _)| r == name)
            {
                continue;
            }
            roads.push((name, TypoKind::SyllableSubstituted));
        }
        roads
    }

    /// 한 글자 안에서 자모 둘이 다른 도로명·동·리 이름. 두 글자 이하 이름은 제외한다.
    fn similar_two_jamo(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        for sym in self.typo_index().one_syllable_apart(written) {
            let name = self.names.get(sym);
            if !two_jamo_apart(written, name) {
                continue;
            }
            let kinds = index.kinds_of(sym);
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::TwoJamo));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        similar
    }
}

pub(super) fn has_jibun_number_after(tokens: &[&str], at: usize) -> bool {
    let Some(&next) = tokens.get(at + 1) else {
        return false;
    };
    if next == "산" {
        return tokens
            .get(at + 2)
            .is_some_and(|t| is_number(t) || parse_jibun_list(t).is_some());
    }
    is_number(next) || parse_jibun_list(next).is_some()
}

/// `found` 가운데 `roads`에 없는 도로명을 순서대로 덧붙인다.
fn push_new<'a>(roads: &mut Vec<(&'a str, TypoKind)>, found: Vec<(&'a str, TypoKind)>) {
    for (road, kind) in found {
        if !roads.iter().any(|&(r, _)| r == road) {
            roads.push((road, kind));
        }
    }
}

fn is_spaced_road_piece(tokens: &[&str], at: usize) -> bool {
    let written = tokens[at];
    if matches!(written, "길" | "번길") {
        return true;
    }
    if written.starts_with(|c: char| c.is_ascii_digit()) {
        return is_road_piece(written);
    }
    at > 0 && tokens[at - 1].ends_with(|c: char| c.is_ascii_digit()) && is_road_suffix(written)
}

fn hangul_count(s: &str) -> usize {
    s.chars().filter(|&c| syllable(c).is_some()).count()
}

pub(super) fn digits_match(a: &str, b: &str) -> bool {
    a.bytes()
        .filter(u8::is_ascii_digit)
        .eq(b.bytes().filter(u8::is_ascii_digit))
}

/// 인접한 두 한글 음절의 자리를 바꾼 문자열 목록 (`종세대로` → `세종대로`).
fn adjacent_hangul_swaps(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    for i in 0..chars.len().saturating_sub(1) {
        if chars[i] != chars[i + 1]
            && syllable(chars[i]).is_some()
            && syllable(chars[i + 1]).is_some()
        {
            let mut swapped = chars.clone();
            swapped.swap(i, i + 1);
            out.push(swapped.into_iter().collect());
        }
    }
    out
}

/// 끝 글자 `로`·`길`이 빠진 도로명 후보 (`별빛로12번` → `별빛로12번길`, `세종대` → `세종대로`).
fn omitted_suffix_candidates(written: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(head) = written.strip_suffix('번') {
        if head.ends_with(|c: char| c.is_ascii_digit()) {
            out.push(format!("{written}길"));
        }
    }
    if hangul_count(written) >= 3 && !written.ends_with(['로', '길', '가']) {
        out.push(format!("{written}로"));
        out.push(format!("{written}길"));
    }
    out
}

/// 문자열을 두벌식 기준 정준 자모 열로 분해한다.
/// 초성과 종성에 같은 자음 번호를 써서 받침 밀림(`테헤란로` ↔ `테헤라노`)을 거리 1로 계산하고,
/// 겹모음·겹받침과 단독 호환 자모(`중부대ㄹ`)도 같은 번호로 풀어낸다.
pub(super) fn to_jamo(s: &str) -> Vec<u32> {
    let mut out = Vec::with_capacity(s.len());
    to_jamo_into(s, &mut out);
    out
}

pub(super) fn to_jamo_into(s: &str, out: &mut Vec<u32>) {
    // 중성 21종 → 기본 모음 ID (20..=33). 겹모음 7종은 두 타건으로 분해한다.
    const VOWELS: [&[u32]; 21] = [
        &[20],     // ㅏ
        &[21],     // ㅐ
        &[22],     // ㅑ
        &[23],     // ㅒ
        &[24],     // ㅓ
        &[25],     // ㅔ
        &[26],     // ㅕ
        &[27],     // ㅖ
        &[28],     // ㅗ
        &[28, 20], // ㅘ
        &[28, 21], // ㅙ
        &[28, 33], // ㅚ
        &[29],     // ㅛ
        &[30],     // ㅜ
        &[30, 24], // ㅝ
        &[30, 25], // ㅞ
        &[30, 33], // ㅟ
        &[31],     // ㅠ
        &[32],     // ㅡ
        &[32, 33], // ㅢ
        &[33],     // ㅣ
    ];
    // 종성 28종(0은 받침 없음) → 초성과 같은 자음 ID (1..=19). 겹받침은 두 자음으로 분해한다.
    const CODAS: [&[u32]; 28] = [
        &[],
        &[1],     // ㄱ
        &[2],     // ㄲ
        &[1, 10], // ㄳ
        &[3],     // ㄴ
        &[3, 13], // ㄵ
        &[3, 19], // ㄶ
        &[4],     // ㄷ
        &[6],     // ㄹ
        &[6, 1],  // ㄺ
        &[6, 7],  // ㄻ
        &[6, 8],  // ㄼ
        &[6, 10], // ㄽ
        &[6, 17], // ㄾ
        &[6, 18], // ㄿ
        &[6, 19], // ㅀ
        &[7],     // ㅁ
        &[8],     // ㅂ
        &[8, 10], // ㅄ
        &[10],    // ㅅ
        &[11],    // ㅆ
        &[12],    // ㅇ
        &[13],    // ㅈ
        &[15],    // ㅊ
        &[16],    // ㅋ
        &[17],    // ㅌ
        &[18],    // ㅍ
        &[19],    // ㅎ
    ];
    // 호환 자모 자음 30종 (U+3131 'ㄱ' ..= U+314E 'ㅎ')
    const COMPAT_CONSONANTS: [&[u32]; 30] = [
        &[1],     // ㄱ
        &[2],     // ㄲ
        &[1, 10], // ㄳ
        &[3],     // ㄴ
        &[3, 13], // ㄵ
        &[3, 19], // ㄶ
        &[4],     // ㄷ
        &[5],     // ㄸ
        &[6],     // ㄹ
        &[6, 1],  // ㄺ
        &[6, 7],  // ㄻ
        &[6, 8],  // ㄼ
        &[6, 10], // ㄽ
        &[6, 17], // ㄾ
        &[6, 18], // ㄿ
        &[6, 19], // ㅀ
        &[7],     // ㅁ
        &[8],     // ㅂ
        &[9],     // ㅃ
        &[8, 10], // ㅄ
        &[10],    // ㅅ
        &[11],    // ㅆ
        &[12],    // ㅇ
        &[13],    // ㅈ
        &[14],    // ㅉ
        &[15],    // ㅊ
        &[16],    // ㅋ
        &[17],    // ㅌ
        &[18],    // ㅍ
        &[19],    // ㅎ
    ];

    out.clear();
    for c in s.chars() {
        if let Some([cho, jung, jong]) = syllable(c) {
            out.push(cho + 1);
            out.extend_from_slice(VOWELS[jung as usize]);
            out.extend_from_slice(CODAS[jong as usize]);
        } else if ('\u{3131}'..='\u{314E}').contains(&c) {
            out.extend_from_slice(COMPAT_CONSONANTS[(u32::from(c) - 0x3131) as usize]);
        } else if ('\u{314F}'..='\u{3163}').contains(&c) {
            out.extend_from_slice(VOWELS[(u32::from(c) - 0x314F) as usize]);
        } else {
            out.push(0x100 + u32::from(c));
        }
    }
}

/// Optimal String Alignment (Damerau-Levenshtein) 거리가 `max_dist` 이하이면 그 거리를 돌려준다.
pub(super) fn jamo_edit_distance_within(a: &[u32], b: &[u32], max_dist: usize) -> Option<usize> {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > max_dist {
        return None;
    }
    if m == 0 {
        return (n <= max_dist).then_some(n);
    }
    if n == 0 {
        return (m <= max_dist).then_some(m);
    }
    const STACK_CAP: usize = 64;
    if n < STACK_CAP {
        let inf = max_dist + 1;
        let mut prev2 = [inf; STACK_CAP];
        let mut prev1 = [inf; STACK_CAP];
        let mut curr = [inf; STACK_CAP];
        for (j, slot) in prev1.iter_mut().take(n + 1).enumerate() {
            *slot = j;
        }
        return osa_dp(
            a,
            b,
            max_dist,
            &mut prev2[..=n],
            &mut prev1[..=n],
            &mut curr[..=n],
        );
    }
    let inf = max_dist + 1;
    let mut prev2 = vec![inf; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut curr = vec![inf; n + 1];
    osa_dp(a, b, max_dist, &mut prev2, &mut prev1, &mut curr)
}

fn osa_dp<'a>(
    a: &[u32],
    b: &[u32],
    max_dist: usize,
    mut prev2: &'a mut [usize],
    mut prev1: &'a mut [usize],
    mut curr: &'a mut [usize],
) -> Option<usize> {
    let m = a.len();
    let n = b.len();
    for i in 1..=m {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            curr[j] = best;
            if best < row_min {
                row_min = best;
            }
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    (prev1[n] <= max_dist).then_some(prev1[n])
}

/// `longer`에서 끝 글자가 아닌 한글 음절 하나를 빼면 `shorter`가 되는지.
fn one_hangul_deleted(shorter: &str, longer: &str) -> bool {
    if shorter.len() + 3 != longer.len() {
        return false;
    }
    let (Some(s_last), Some(l_last)) = (shorter.chars().next_back(), longer.chars().next_back())
    else {
        return false;
    };
    if s_last != l_last {
        return false;
    }
    let s_head = &shorter[..shorter.len() - s_last.len_utf8()];
    let l_head = &longer[..longer.len() - l_last.len_utf8()];
    let prefix = s_head
        .char_indices()
        .zip(l_head.char_indices())
        .take_while(|&((_, sc), (_, lc))| sc == lc)
        .last()
        .map_or(0, |((i, c), _)| i + c.len_utf8());
    let Some(skipped) = l_head[prefix..].chars().next() else {
        return false;
    };
    syllable(skipped).is_some() && l_head[prefix + skipped.len_utf8()..] == s_head[prefix..]
}

/// 한 글자에서만 다르고, 그 글자는 둘 다 한글 음절이며 초성·중성·종성 가운데 하나만 다른지.
pub(super) fn one_jamo_apart(a: &str, b: &str) -> bool {
    jamo_apart(a, b, 1)
}

/// 한 글자에서만 다르고, 그 글자는 둘 다 한글 음절이며 초성·중성·종성 가운데 둘만 다른지.
fn two_jamo_apart(a: &str, b: &str) -> bool {
    jamo_apart(a, b, 2)
}

fn jamo_apart(a: &str, b: &str, diff: usize) -> bool {
    let mut b_chars = b.chars();
    let mut differ = 0;
    for x in a.chars() {
        let Some(y) = b_chars.next() else {
            return false;
        };
        if x == y {
            continue;
        }
        differ += 1;
        let matched = match (syllable(x), syllable(y)) {
            (Some(x), Some(y)) => x.iter().zip(&y).filter(|(p, q)| p != q).count() == diff,
            _ => false,
        };
        if differ > 1 || !matched {
            return false;
        }
    }
    differ == 1 && b_chars.next().is_none()
}

/// 한글 음절의 (초성, 중성, 종성) 번호. 음절이 아니면 `None`.
fn syllable(c: char) -> Option<[u32; 3]> {
    let code = u32::from(c).checked_sub(u32::from('가'))?;
    (code < 11_172).then_some([code / 588, code / 28 % 21, code % 28])
}

/// 숫자 뒤의 `번길`을 `길`로, `길`을 `번길`로 바꾼 이름 (`사직로8번길` ↔ `사직로8길`).
fn gil_variant(name: &str) -> Option<String> {
    let after_digit = |stem: &str| stem.ends_with(|c: char| c.is_ascii_digit());
    if let Some(stem) = name.strip_suffix("번길") {
        return after_digit(stem).then(|| format!("{stem}길"));
    }
    let stem = name.strip_suffix('길')?;
    after_digit(stem).then(|| format!("{stem}번길"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_jamo_apart_allows_a_single_initial_vowel_or_final() {
        assert!(one_jamo_apart("세종대러", "세종대로"));
        assert!(one_jamo_apart("백율로", "백률로"));
        assert!(one_jamo_apart("중아로", "중앙로"));
        assert!(one_jamo_apart("중성로32번갈", "중성로32번길"));
        // 두 자모 이상, 두 글자 이상, 숫자·영문 차이는 고치지 않는다.
        assert!(!one_jamo_apart("세종대러", "세종대"));
        assert!(!one_jamo_apart("역삼둥", "역삼로"));
        assert!(!one_jamo_apart("세종대러", "새종대로"));
        assert!(!one_jamo_apart("가나로1길", "가나로2길"));
        assert!(!one_jamo_apart("가나A로", "가나B로"));
        assert!(!one_jamo_apart("세종로", "세종대로"));
        assert!(!one_jamo_apart("세종대로", "세종대로"));
    }

    #[test]
    fn two_jamo_apart_checks_exactly_two_jamo_in_one_syllable() {
        assert!(two_jamo_apart("세전대로", "세종대로"));
        assert!(two_jamo_apart("세도대로", "세종대로"));
        assert!(!two_jamo_apart("세너대로", "세종대로"));
        assert!(!two_jamo_apart("세단대로", "세종대로"));
        assert!(two_jamo_apart("세당대로", "세종대로"));
        assert!(!two_jamo_apart("세종대러", "세종대로"));
        assert!(!two_jamo_apart("새종대러", "세종대로"));
        assert!(!two_jamo_apart("가나로1길", "가나로2길"));
        assert!(!two_jamo_apart("세종대로", "세종대로"));
    }

    #[test]
    fn one_hangul_deleted_skips_last_char_and_non_hangul() {
        assert!(one_hangul_deleted("세대로", "세종대로"));
        assert!(one_hangul_deleted("종대로", "세종대로"));
        assert!(one_hangul_deleted("세종로", "세종대로"));
        assert!(one_hangul_deleted("세종대23길", "세종대로23길"));
        assert!(one_hangul_deleted("미로", "미로로"));
        assert!(!one_hangul_deleted("세종대", "세종대로"));
        assert!(!one_hangul_deleted("세종대로23", "세종대로23길"));
        assert!(!one_hangul_deleted("가나로1길", "가나로11길"));
        assert!(!one_hangul_deleted("세종대로", "세종대123로"));
        assert!(!one_hangul_deleted("세종대로", "세종대로"));
    }

    #[test]
    fn gil_and_beongil_swap_only_after_a_number() {
        assert_eq!(gil_variant("사직로8번길").as_deref(), Some("사직로8길"));
        assert_eq!(gil_variant("사직로8길").as_deref(), Some("사직로8번길"));
        assert_eq!(gil_variant("가로수길"), None);
        assert_eq!(gil_variant("세종대로"), None);
    }

    #[test]
    fn jamo_sequence_handles_coda_shift_and_unfinished_ime() {
        let dist = |a: &str, b: &str| jamo_edit_distance_within(&to_jamo(a), &to_jamo(b), 2);
        // 받침 밀림 (`테헤란로` ↔ `테헤라노`), 두 글자 경계 (`중앙로` ↔ `주앙로`), 미완성 자모 (`중부대ㄹ`)
        assert_eq!(dist("테헤라노", "테헤란로"), Some(1));
        assert_eq!(dist("주앙로", "중앙로"), Some(1));
        assert_eq!(dist("세조애로", "세종대로"), Some(1));
        assert_eq!(dist("별빛ㄹ", "별빛로"), Some(1));
        assert_eq!(dist("호곡로", "화곡로"), Some(1));
        assert_eq!(dist("세종대", "세종대로"), Some(2));
        assert_eq!(dist("팔달규", "팔달구"), Some(1));
        assert_eq!(dist("가나다로", "마바사로"), None);
    }

    #[test]
    fn adjacent_hangul_swaps_only_swap_hangul_syllables() {
        assert!(adjacent_hangul_swaps("종세대로").contains(&"세종대로".to_owned()));
        assert!(
            adjacent_hangul_swaps("별빛12길")
                .iter()
                .all(|s| s.contains("12"))
        );
    }
}
