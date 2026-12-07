//! 건물명 기반 후보 좁히기와 지역 + 건물명 단독 조회.

use crate::db::{AddressDb, AddressEntry};
use crate::detail::{MAX_NAME_TOKENS, is_unit, name_key, same_name};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};

use super::confidence::{ConfidenceKey, Correction, SearchSignals};
use super::region::{dong_kind, narrow_by_dong};
use super::tokenize::{is_number, parse_level};
use super::typo::{digits_match, jamo_edit_distance_within, one_jamo_apart, to_jamo, to_jamo_into};
use super::{Code, Draft, MatchResult, Status, narrow_by_postal_code, region_order};

impl AddressDb {
    /// 도로명·지번 없이 지역과 건물명만 적은 입력을 건물명으로 찾는다.
    /// 건물명으로 읽을 부분이 없거나 그 앞에 지역이 없으면 `None`.
    ///
    /// 건물명으로 읽을 부분은 [`Self::name_parts`] 순서로 맞춰 본다. 지역 이름 등으로 시작하는 부분
    /// (`산동면 게이트볼장`)에서 후보가 없으면 그 낱말을 지역으로 두고 다음 부분을 본다.
    pub(super) fn search_name<'a>(
        &'a self,
        tokens: &[&str],
        postal_code: Option<&str>,
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> Option<(MatchResult<'a>, Option<ConfidenceKey>)> {
        let mut last = None;
        for (at, len, fallback) in self.name_parts(tokens) {
            let found =
                self.search_name_at(tokens, at, len, postal_code, base_explanation, base_signals);
            let settled = found
                .as_ref()
                .is_some_and(|(r, _)| r.status != Status::NotFound);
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
        postal_code: Option<&str>,
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> Option<(MatchResult<'a>, Option<ConfidenceKey>)> {
        // `*`로 마스킹된 주소(`별빛로 ***`, `가상로 ***, ***동`)는 건물명만으로 추정하지 않는다.
        if tokens.iter().any(|t| is_masked_token(t)) {
            return None;
        }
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
        let mut explanation = base_explanation.to_vec();
        let mut force_unsure = false;
        let name = &tokens[at..at + len];
        explanation.push(format!(
            "도로명·지번이 없어 건물명으로 찾음: {}",
            name.join(" ")
        ));
        let in_region = |e: &AddressEntry<'_>| {
            region.matches(e.sido(), e.sigungu())
                && region.emd_matches(e.emd_name(), e.sigungu())
                && (roads.is_empty() || roads.contains(&e.road_name()))
        };
        let index = self.index();
        let written = name.concat();
        let mut found: Vec<AddressEntry<'_>> = index
            .buildings_named(&written)
            .iter()
            .filter_map(|&i| self.entry_at(i))
            .filter(|e| in_region(e))
            .collect();
        // 단지 이름 끝의 `아파트`는 붙여 쓰기도 빼기도 하므로 다른 쪽 이름의 건물도 후보로 둔다.
        // 같은 지역에 두 이름이 다 있으면(`은하`, `은하아파트`) 하나로 정하지 않는다.
        if let Some((other, stripped)) = apartment_toggled(&written) {
            let exact = !found.is_empty();
            for e in index
                .buildings_named(&other)
                .iter()
                .filter_map(|&i| self.entry_at(i))
            {
                // `아파트`를 적었는데 주소DB 이름에 없으면 공동주택인 건물만 그 단지로 본다.
                if in_region(&e)
                    && (!stripped || e.is_apartment())
                    && !found.iter().any(|f| f.cmp_mgmt_no(&e).is_eq())
                {
                    found.push(e);
                }
            }
            if !exact && !found.is_empty() {
                explanation.push(if stripped {
                    format!("건물명 끝의 `아파트`를 빼고 찾음: {other}")
                } else {
                    format!("건물명 끝에 `아파트`를 붙여 찾음: {other}")
                });
                // 적은 이름으로 시작하는 다른 건물(`은하타운`, `은하2차아파트`)이 같은 지역에 있으면
                // 어느 쪽인지 알 수 없으므로 함께 후보로 둔다.
                let base = if stripped {
                    other.as_str()
                } else {
                    written.as_str()
                };
                let areas = self.area_syms_of(&region);
                let typo = self.typo_index();
                let mut keys: Vec<&str> = Vec::new();
                for &area in &areas {
                    for bsym in typo.buildings_in_area(self, area) {
                        let key = index.building_keys.get(bsym);
                        if key.starts_with(base)
                            && key != written
                            && key != other
                            && !keys.contains(&key)
                        {
                            keys.push(key);
                        }
                    }
                }
                for key in keys {
                    for e in index
                        .buildings_named(key)
                        .iter()
                        .filter_map(|&i| self.entry_at(i))
                    {
                        if in_region(&e) && !found.iter().any(|f| f.cmp_mgmt_no(&e).is_eq()) {
                            found.push(e);
                        }
                    }
                }
                // 지역을 시군구로 좁히지 못해 비슷한 이름을 다 볼 수 없으면 확정하지 않는다.
                if areas.is_empty() {
                    explanation.push("지역이 넓어 비슷한 이름을 다 확인하지 못함".to_owned());
                    force_unsure = true;
                }
            }
        }
        if !roads.is_empty() {
            explanation.push(format!("도로명: {}", roads.join(", ")));
        }
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        let mut used_admin = false;
        if let Some(dong) = region.dong {
            // 도로명·건물번호가 없으므로 동 이름도 지역 조건으로 쓴다. 맞지 않는 후보는 뺀다.
            found.retain(|e| {
                dong_kind(e, dong).is_some() || region.dong_sigungus.contains(&e.sigungu())
            });
            if found.is_empty() {
                explanation.push(format!("동 이름: {dong}"));
            }
            used_admin = narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        found.sort_by(region_order);
        narrow_by_postal_code(&mut found, |e| *e, postal_code, &mut explanation);
        region.explain_old_sigungu(&found, &mut explanation);
        let signals = SearchSignals {
            region_depth: region.depth(),
            alias_or_admin: base_signals.alias_or_admin || region.used_alias(&found) || used_admin,
            split_or_joined: base_signals.split_or_joined,
            ..SearchSignals::default()
        };
        let mut draft = Draft::new(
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
        );
        draft.signals = signals;
        if force_unsure {
            draft.force_ambiguous = true;
        }
        Some(draft.finish_with_key())
    }

    /// 건물명 색인에 있는 부분의 (위치, 토큰 수, 다음 부분으로 넘어갈 수 있는지).
    /// 왼쪽부터, 같은 위치에서는 긴 것부터 늘어놓는다.
    ///
    /// 주소 낱말([`Self::is_address_word`])로만 된 부분은 건물명으로 읽지 않는다. 바로 뒤에 건물번호가
    /// 오는 부분도 건너뛴다. 도로명을 잘못 적은 것일 수 있다 (`세종대러 209`).
    /// 주소 낱말로 시작하지 않는 부분이 나오면 거기서 멈춘다. 그 뒤로는 넘어가지 않는다.
    pub(super) fn name_parts(&self, tokens: &[&str]) -> Vec<(usize, usize, bool)> {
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
                let named = !index.buildings_named(&key).is_empty()
                    || apartment_toggled(&key)
                        .is_some_and(|(other, _)| !index.buildings_named(&other).is_empty());
                if named {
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

    /// 정확한 건물명으로 찾지 못했을 때, 시군구(또는 단층제 시도·특정 동) 안에서
    /// 건물명 1자모 오타(4글자 이상) 또는 부분·축약 일치(`정부청사` → `정부서울청사`,
    /// `새빛동 새빛파이낸스` → `새빛파이낸스센터`)로 후보를 찾는다.
    ///
    /// 정확 일치가 아니므로 후보가 1곳이어도 자동 확정하지 않고 `모호`(`force_ambiguous`)로 돌려준다.
    pub(super) fn search_name_fuzzy<'a>(
        &'a self,
        tokens: &[&str],
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> Option<(MatchResult<'a>, Option<ConfidenceKey>)> {
        let at = tokens.iter().position(|t| !self.is_address_word(t))?;
        let mut end = at + 1;
        while end < tokens.len() && end - at < MAX_NAME_TOKENS && !self.is_address_word(tokens[end])
        {
            end += 1;
        }
        let query_tokens = &tokens[at..end];
        if tokens.iter().any(|t| is_masked_token(t)) {
            return None;
        }
        let query_key = name_key(&query_tokens.concat());
        if !query_key.chars().any(char::is_alphabetic) {
            return None;
        }

        let (roads, before): (Vec<&str>, Vec<&str>) = tokens[..at]
            .iter()
            .copied()
            .partition(|t| self.has_name(t, ROAD) && !self.is_region_name(t));
        let region = self.read_region(
            &before,
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let areas = self.area_syms_of(&region);
        if areas.is_empty() {
            return None;
        }
        let has_dong_or_emd = region.dong.is_some() || region.emd.is_some();
        let min_chars = if has_dong_or_emd { 2 } else { 3 };
        let q_chars = query_key.chars().count();
        if q_chars < min_chars {
            return None;
        }

        let token_keys: Vec<String> = query_tokens
            .iter()
            .map(|t| name_key(t))
            .filter(|k| !k.is_empty())
            .collect();
        let abbr_affix: Option<(String, String)> = {
            let chars: Vec<char> = query_key.chars().collect();
            if chars.len() >= 4 && chars.iter().all(|c| ('가'..='힣').contains(c)) {
                let prefix: String = chars[..2].iter().collect();
                let suffix: String = chars[chars.len() - 2..].iter().collect();
                Some((prefix, suffix))
            } else {
                None
            }
        };
        let abbr_ref = abbr_affix.as_ref().map(|(p, s)| (p.as_str(), s.as_str()));
        let allow_typo = q_chars >= 4;
        let qj = allow_typo.then(|| to_jamo(&query_key));

        let index = self.index();
        let typo = self.typo_index();
        let mut typo_keys: Vec<&str> = Vec::new();
        let mut partial_keys: Vec<&str> = Vec::new();
        let mut jamo_buf = Vec::with_capacity(32);

        for &area in &areas {
            for bsym in typo.buildings_in_area(self, area) {
                let cand_key = index.building_keys.get(bsym);
                if allow_typo && digits_match(&query_key, cand_key) {
                    let is_typo = one_jamo_apart(&query_key, cand_key)
                        || qj.as_deref().is_some_and(|qj| {
                            to_jamo_into(cand_key, &mut jamo_buf);
                            jamo_edit_distance_within(qj, &jamo_buf, 1).is_some()
                        });
                    if is_typo {
                        if !typo_keys.contains(&cand_key) {
                            typo_keys.push(cand_key);
                        }
                        continue;
                    }
                }
                if cand_key.len() > query_key.len()
                    && building_partial_match(&query_key, &token_keys, abbr_ref, cand_key)
                    && !partial_keys.contains(&cand_key)
                {
                    partial_keys.push(cand_key);
                }
            }
        }

        let collect = |keys: &[&str]| -> Vec<(AddressEntry<'a>, usize)> {
            let mut entries: Vec<(AddressEntry<'a>, usize)> = Vec::new();
            for &key in keys {
                let len_diff = key.len().abs_diff(query_key.len());
                for &i in index.buildings_named(key) {
                    let Some(e) = self.entry_at(i) else {
                        continue;
                    };
                    if !region.matches(e.sido(), e.sigungu())
                        || !region.emd_matches(e.emd_name(), e.sigungu())
                        || (!roads.is_empty() && !roads.contains(&e.road_name()))
                    {
                        continue;
                    }
                    if let Some(dong) = region.dong {
                        if dong_kind(&e, dong).is_none()
                            && !region.dong_sigungus.contains(&e.sigungu())
                        {
                            continue;
                        }
                    }
                    if !entries.iter().any(|(prev, _)| prev.cmp_mgmt_no(&e).is_eq()) {
                        entries.push((e, len_diff));
                    }
                }
            }
            entries.sort_by(|(a, da), (b, db)| da.cmp(db).then_with(|| region_order(a, b)));
            entries
        };

        let (matched_entries, is_typo) = {
            let t = collect(&typo_keys);
            if !t.is_empty() {
                (t, true)
            } else {
                let p = collect(&partial_keys);
                if p.is_empty() {
                    return None;
                }
                (p, false)
            }
        };

        let mut found: Vec<AddressEntry<'a>> =
            matched_entries.into_iter().map(|(e, _)| e).collect();
        let mut explanation = base_explanation.to_vec();
        let written = query_tokens.join(" ");
        explanation.push(if is_typo {
            format!("건물명 오타로 보고 고쳐 찾음: {written}")
        } else {
            format!("건물명 부분 일치로 찾음: {written}")
        });
        if !roads.is_empty() {
            explanation.push(format!("도로명: {}", roads.join(", ")));
        }
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        let used_admin = region.dong.is_some_and(|dong| {
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation)
        });
        region.explain_old_sigungu(&found, &mut explanation);
        let signals = SearchSignals {
            region_depth: region.depth(),
            correction: if is_typo {
                Correction::OneJamo
            } else {
                Correction::None
            },
            alias_or_admin: base_signals.alias_or_admin || region.used_alias(&found) || used_admin,
            split_or_joined: base_signals.split_or_joined,
            ..SearchSignals::default()
        };
        let n = found.len();
        let mut draft = Draft::new(
            found,
            explanation,
            &tokens[end..],
            Code::BuildingName,
            || {
                (
                    Code::NotInRegion,
                    "건물명은 있지만 적은 지역에 없습니다".to_owned(),
                )
            },
            |k| format!("비슷한 건물명이 {k}곳에 있습니다"),
        );
        // 정확 건물명 일치가 아니므로 후보가 1곳이어도 임의로 확정하지 않고 모호로 보여 준다.
        draft.force_ambiguous = true;
        if n == 1 {
            draft.ambiguous_reason = Some(if is_typo {
                "건물명 오타로 추정되는 후보 1곳을 보여 줍니다".to_owned()
            } else {
                "건물명 부분 일치 후보 1곳을 보여 줍니다".to_owned()
            });
        }
        draft.signals = signals;
        Some(draft.finish_with_key())
    }
}

/// 단지 이름 끝의 `아파트`를 붙이거나 뗀 이름 키와, 뗀 쪽인지.
/// 뗀 뒤 두 글자가 안 남거나 붙일 이름이 두 글자가 안 되면 `None`.
fn apartment_toggled(key: &str) -> Option<(String, bool)> {
    const SUFFIX: &str = "아파트";
    match key.strip_suffix(SUFFIX) {
        Some(head) if head.chars().count() >= 2 => Some((head.to_owned(), true)),
        Some(_) => None,
        None if key.chars().count() >= 2 => Some((format!("{key}{SUFFIX}"), false)),
        None => None,
    }
}

/// 개인정보 비식별 처리로 번호·이름이 `*`로 가려진 토큰인지 (`***`, `**-**`, `별빛로***길`, `*층`).
fn is_masked_token(token: &str) -> bool {
    if !token.contains('*') {
        return false;
    }
    token == "*"
        || token.contains("**")
        || token.chars().all(|c| c == '*' || c == '-')
        || token.ends_with(['길', '로', '동', '가', '리', '층', '호'])
}

/// 건물명 부분·축약 일치:
/// - 직접 포함 (`주공` in `주공아파트`, `서울청사` in `정부서울청사`)
/// - 여러 낱말 순서 포함 (`정부`, `청사` in `정부서울청사`)
/// - 4글자 이상 앞 2글자 + 뒤 2글자 축약 (`정부청사` → `정부...청사`)
fn building_partial_match(
    query_key: &str,
    token_keys: &[String],
    abbr_affix: Option<(&str, &str)>,
    cand_key: &str,
) -> bool {
    if cand_key.contains(query_key) {
        return true;
    }
    if token_keys.len() >= 2 && token_keys.iter().all(|t| t.chars().count() >= 2) {
        let mut rest = cand_key;
        let mut all_in_order = true;
        for tok in token_keys {
            match rest.find(tok.as_str()) {
                Some(pos) => rest = &rest[pos + tok.len()..],
                None => {
                    all_in_order = false;
                    break;
                }
            }
        }
        if all_in_order {
            return true;
        }
    }
    if let Some((prefix, suffix)) = abbr_affix {
        if cand_key.starts_with(prefix) && cand_key.ends_with(suffix) {
            return true;
        }
    }
    false
}

/// 건물 종류나 단지 안 시설을 가리키는 흔한 이름. 이런 이름은 다른 건물을 가리키는 근거로 쓰지 않는다.
const GENERIC_NAMES: [&str; 24] = [
    "상가",
    "상가동",
    "근린상가",
    "중심상가",
    "관리동",
    "관리사무소",
    "경비실",
    "본관",
    "별관",
    "신관",
    "주차장",
    "근린생활시설",
    "판매시설",
    "노인정",
    "경로당",
    "어린이집",
    "주택",
    "창고",
    "공장",
    "사무실",
    "부속동",
    "아파트",
    "빌라",
    "빌딩",
];

/// 다른 이름에 들어 있는지 맞춰 볼 건물명의 최소 글자 수.
const MIN_PARTIAL_CHARS: usize = 5;

/// 지번 뒤에 이름이 맞춰 보지 않을 만큼 흔한 건물 수. 이보다 많은 건물이 쓰는 이름은 흔한 이름으로 본다.
const MAX_NAME_HITS: usize = 2000;

impl AddressDb {
    /// 지번 뒤에 적은 건물명이 `chosen`이 아니라 같은 시군구·읍면동의 다른 건물 이름이면 그 건물들.
    /// `chosen`의 이름이 적혀 있거나 맞는 다른 건물이 없으면 비어 있다.
    ///
    /// 재개발로 필지가 바뀐 단지는 옛 지번과 새 단지 이름을 함께 적은 입력이 많다(`OO동 234 새빛아파트`).
    /// 옛 지번이 다른 건물의 관련지번으로 남아 있으면 지번만 보고 그 건물로 확정하면 틀린다.
    pub(super) fn other_buildings_named<'a>(
        &'a self,
        chosen: &AddressEntry<'a>,
        groups: &[&[&str]],
    ) -> Vec<AddressEntry<'a>> {
        // 고른 건물이 공동주택이면 같은 단지의 다른 필지 동일 수 있다. 상가를 가리키는 말이 있으면
        // 단지 이름 뒤에 상가를 적은 것(`OO아파트 상가동`)이라 고른 건물이 그 상가일 수 있다.
        // 단지 상가는 단지와 다른 필지·다른 도로에 있는 경우가 많아 도로나 지번으로는 가를 수 없다.
        let commercial = groups
            .iter()
            .flat_map(|w| w.iter())
            .any(|t| mentions_shop(t));
        if chosen.is_apartment()
            || commercial
            || chosen.building_names().any(|n| mentions_name(groups, n))
        {
            return Vec::new();
        }
        let index = self.index();
        let area = self.names.lookup(if chosen.sigungu().is_empty() {
            chosen.sido()
        } else {
            chosen.sigungu()
        });
        let nearby = |e: &AddressEntry<'_>| {
            e.sido() == chosen.sido()
                && e.sigungu() == chosen.sigungu()
                && e.emd_name() == chosen.emd_name()
        };
        for words in groups {
            for at in 0..words.len() {
                for len in (1..=(words.len() - at).min(MAX_NAME_TOKENS)).rev() {
                    let part = &words[at..at + len];
                    // 지역 이름 하나만으로는 건물명으로 보지 않는다. `새빛힐스 누리`처럼 이름 일부인 경우는 둔다.
                    if part.iter().any(|t| is_unit(t) || is_number(t))
                        || (len == 1 && self.is_region_name(part[0]))
                    {
                        continue;
                    }
                    let mut key: String = part.concat();
                    if let Some(stripped) = strip_glued_floor_ho(part[len - 1]) {
                        key = part[..len - 1].concat() + stripped;
                    }
                    if key.chars().count() < 3 || GENERIC_NAMES.contains(&key.as_str()) {
                        continue;
                    }
                    let hits = index.buildings_named(&key);
                    if hits.len() > MAX_NAME_HITS {
                        continue;
                    }
                    let mut others: Vec<AddressEntry<'a>> = Vec::new();
                    let mut elsewhere = false;
                    let gather =
                        |hits: &[u32], others: &mut Vec<AddressEntry<'a>>, elsewhere: &mut bool| {
                            for e in hits.iter().filter_map(|&i| self.entry_at(i)) {
                                if !nearby(&e) {
                                    *elsewhere = true;
                                } else if !e.cmp_mgmt_no(chosen).is_eq()
                                    && !others.iter().any(|o| o.cmp_mgmt_no(&e).is_eq())
                                {
                                    others.push(e);
                                }
                            }
                        };
                    gather(hits, &mut others, &mut elsewhere);
                    // 같은 시군구에 그 이름이 없으면 그 이름을 담은 단지 이름(`OO역 새빛타운` ← `새빛타운`)을
                    // 같은 시군구에서 찾는다.
                    let in_sigungu = |hits: &[u32]| {
                        hits.iter()
                            .filter_map(|&i| self.entry_at(i))
                            .any(|e| e.sido() == chosen.sido() && e.sigungu() == chosen.sigungu())
                    };
                    if !in_sigungu(hits) && key.chars().count() >= MIN_PARTIAL_CHARS {
                        if let Some(area) = area {
                            elsewhere = false;
                            for bsym in self.typo_index().buildings_in_area(self, area) {
                                let cand = index.building_keys.get(bsym);
                                if cand.len() > key.len() && cand.contains(key.as_str()) {
                                    let hits = index.buildings_by_sym(bsym);
                                    if hits.len() <= MAX_NAME_HITS {
                                        gather(hits, &mut others, &mut elsewhere);
                                    }
                                }
                            }
                        }
                    }
                    if others.is_empty() {
                        continue;
                    }
                    // 처음 맞은 이름만 본다. 다음 경우에는 다른 건물로 보지 않는다.
                    // - 다른 지역에도 있는 이름(`주공아파트`, `현대빌딩`): 같은 동 안에서도 다른 단지일 수 있다.
                    // - 공동주택 단지가 아닌 이름(시장·전시장·업무단지): 여러 필지에 걸친 한 시설의 다른 건물이다.
                    // - 그 단지가 고른 건물과 지번을 함께 쓴다: 고른 건물이 단지 안의 상가일 수 있다.
                    let apartment = |e: &AddressEntry<'_>| {
                        e.is_apartment() || e.building_names().any(|n| n.contains("아파트"))
                    };
                    let shares_lot = |e: &AddressEntry<'_>| {
                        e.jibuns().any(|a| {
                            chosen.jibuns().any(|b| {
                                a.place() == b.place()
                                    && a.is_mountain == b.is_mountain
                                    && a.main_no == b.main_no
                                    && a.sub_no == b.sub_no
                            })
                        })
                    };
                    if elsewhere || !others.iter().all(apartment) || others.iter().any(shares_lot) {
                        return Vec::new();
                    }
                    return others;
                }
            }
        }
        Vec::new()
    }
}

/// `groups`의 어느 묶음에 이름(`name`)이 그대로 적혀 있는지. 띄어 쓴 이름은 이어지는 토큰으로 맞춘다.
pub(super) fn mentions_name(groups: &[&[&str]], name: &str) -> bool {
    groups.iter().any(|words| {
        (0..words.len()).any(|at| {
            (1..=(words.len() - at).min(MAX_NAME_TOKENS))
                .any(|len| same_name(&words[at..at + len], name))
        })
    })
}

/// 건물명이 맞지 않아도 건물명만으로는 뺄 수 없는 후보를 가리는 조건.
pub(super) struct NameGuard<'f, T> {
    /// 적은 지번이 그 건물의 대표지번인지. 도로명으로 찾을 때는 언제나 `false`.
    pub representative: &'f dyn Fn(&T) -> bool,
    /// 건물이 적은 지역(시도·시군구) 안에 있는지. 다른 시군구 건물이 관련지번으로 들어온 후보를 가린다.
    pub in_region: &'f dyn Fn(&T) -> bool,
    /// 두 후보가 같은 필지(또는 도로명 경로에서 같은 시도·시군구·읍면동)에 있는지.
    /// 다른 법정동·다른 지번의 무관한 건물이 공동주택 단지 안의 상가나 무명 대표지번으로 오인되지 않게 한다.
    pub same_site: &'f dyn Fn(&T, &T) -> bool,
}

/// 상가·근린생활시설 건물을 가리키는 낱말. 공동주택 단지에서 음식점·상점이 든 건물은 대개 이런 이름이거나
/// 이름이 없어서, 단지 이름만 보고 공동주택 동으로 좁히면 틀린다.
const COMMERCIAL_WORDS: [&str; 4] = ["상가", "상업", "근린", "판매시설"];

/// 입력에 적힌 상가 건물 이름에 흔한 낱말(`OO아파트 스타프라자`). 주소DB의 건물명에서는 상가가 아닌
/// 건물에도 쓰여서, 입력 토큰을 볼 때만 [`COMMERCIAL_WORDS`]와 함께 쓴다.
const PLAZA_WORDS: [&str; 2] = ["프라자", "플라자"];

/// 입력 토큰이 상가 건물을 가리키는 말을 담고 있는지.
fn mentions_shop(token: &str) -> bool {
    COMMERCIAL_WORDS
        .iter()
        .chain(PLAZA_WORDS.iter())
        .any(|w| token.contains(w))
}

/// 건물명 뒤에 공백 없이 붙은 층·호 표기(`이레빌딩1층`, `새빛타워지하1층`, `별빛빌딩101호`)를 떼어 낸다.
/// `동`이나 `상가`는 건물명의 일부일 수 있으므로 떼지 않고 층·호만 뗀다.
fn strip_glued_floor_ho(token: &str) -> Option<&str> {
    let body = token
        .strip_suffix("호실")
        .or_else(|| token.strip_suffix('호'))
        .or_else(|| token.strip_suffix('층'))?;
    let is_floor = token.ends_with('층');
    let without_digits = if is_floor {
        body.trim_end_matches(|c: char| c.is_ascii_digit())
    } else {
        body.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-')
    };
    if without_digits.len() == body.len() {
        return None;
    }
    let head = if is_floor {
        without_digits
            .strip_suffix("지하")
            .or_else(|| without_digits.strip_suffix("지상"))
            .or_else(|| without_digits.strip_suffix(['B', 'b']))
            .unwrap_or(without_digits)
    } else {
        without_digits
    };
    if head.chars().count() < 2 || !head.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(head)
}

/// 건물번호(또는 지번) 뒤나 괄호 안에 후보의 건물명이 적혀 있으면 그 후보로 좁힌다.
/// `groups`는 따로 맞춰 볼 토큰 묶음이다. 왼쪽부터, 같은 위치에서는 긴 것부터 맞춰 보고 처음 맞은 이름만 쓴다.
/// 맞는 후보가 없거나 모든 후보가 같은 이름이면 그대로 둔다.
///
/// 이름이 맞지 않는 후보라도 다음 경우에는 빼지 않고 모두 남긴다 ([`why_kept`]).
/// - 빠질 후보만 적은 지역 안에 있다 (남을 후보는 관련지번으로 들어온 다른 시군구 건물).
/// - 적은 지번을 대표지번으로 쓰는 건물이 이름이 없어 빠진다.
/// - 공동주택만 남고, 같은 법정동·리(도로명 경로는 같은 읍면동)에서 빠질 후보 중에 그 단지의 상가일 수 있는 건물이 있다.
pub(super) fn narrow_by_building_name<'a, T>(
    found: &mut Vec<T>,
    entry: impl Fn(&T) -> AddressEntry<'a>,
    groups: &[&[&str]],
    guard: &NameGuard<'_, T>,
    explanation: &mut Vec<String>,
) -> bool {
    if found.len() < 2 {
        return false;
    }
    let mut candidate_buf: Vec<&str> = Vec::with_capacity(MAX_NAME_TOKENS);
    for (g, words) in groups.iter().enumerate() {
        for at in 0..words.len() {
            for len in (1..=(words.len() - at).min(MAX_NAME_TOKENS)).rev() {
                let raw_part = &words[at..at + len];
                let mut part_slice = raw_part;
                let mut kept = found
                    .iter()
                    .filter(|item| {
                        entry(item)
                            .building_names()
                            .any(|n| same_name(part_slice, n))
                    })
                    .count();
                if kept == 0 {
                    if let Some(stripped) = strip_glued_floor_ho(raw_part[len - 1]) {
                        candidate_buf.clear();
                        candidate_buf.extend_from_slice(&raw_part[..len - 1]);
                        candidate_buf.push(stripped);
                        part_slice = &candidate_buf;
                        kept = found
                            .iter()
                            .filter(|item| {
                                entry(item)
                                    .building_names()
                                    .any(|n| same_name(part_slice, n))
                            })
                            .count();
                    }
                }
                if kept == 0 {
                    continue;
                }
                if kept < found.len() {
                    let named = |item: &T| {
                        entry(item)
                            .building_names()
                            .any(|n| same_name(part_slice, n))
                    };
                    // 맞춘 이름 밖의 낱말. 상가를 가리키는 말이 있는지 본다.
                    let others = groups.iter().enumerate().flat_map(|(i, w)| {
                        w.iter()
                            .enumerate()
                            .filter(move |&(j, _)| i != g || j < at || j >= at + len)
                            .map(|(_, t)| *t)
                    });
                    let commercial = others.into_iter().any(mentions_shop);
                    let (kept_items, dropped): (Vec<&T>, Vec<&T>) =
                        found.iter().partition(|item| named(item));
                    if let Some(why) =
                        why_kept(&kept_items, &dropped, part_slice, commercial, &entry, guard)
                    {
                        explanation.push(format!(
                            "건물명으로 좁히지 않음: {} ({why})",
                            part_slice.join(" ")
                        ));
                        return false;
                    }
                    explanation.push(format!(
                        "건물명으로 좁힘: {} ({}곳 → {kept}곳)",
                        part_slice.join(" "),
                        found.len()
                    ));
                    found.retain(|item| named(item));
                    return true;
                }
                return false;
            }
        }
    }
    false
}

/// 건물명이 맞지 않은 후보(`dropped`)를 빼면 안 되는 이유. 빼도 되면 `None`.
fn why_kept<'a, T>(
    kept: &[&T],
    dropped: &[&T],
    part: &[&str],
    commercial: bool,
    entry: &impl Fn(&T) -> AddressEntry<'a>,
    guard: &NameGuard<'_, T>,
) -> Option<&'static str> {
    let in_region = |item: &&T| (guard.in_region)(item);
    if dropped.iter().any(in_region) && !kept.iter().any(in_region) {
        return Some("이름이 맞는 건물은 적은 지역 밖에 있습니다");
    }
    let on_same_site = |d: &&T| kept.iter().any(|k| (guard.same_site)(k, d));
    let representative = |item: &&T| (guard.representative)(item);
    let unnamed = |item: &&T| entry(item).building_names().next().is_none();
    if dropped.iter().any(|d| representative(d) && unnamed(d)) && !kept.iter().any(representative) {
        return Some("이 지번을 대표지번으로 쓰는 건물에 건물명이 없습니다");
    }
    // 공동주택 단지 이름은 단지 안의 상가동도 가리킨다. 가게는 대개 상가동에 있어서, 단지 이름만 보고
    // 공동주택 동으로 좁히면 틀린다. 공동주택 표시가 없는 옛 단지도 이름에 `아파트`가 있으면 단지로 본다.
    let apartment = |item: &&T| {
        let e = entry(item);
        e.is_apartment() || e.building_names().any(|n| n.contains("아파트"))
    };
    if kept.iter().all(apartment) {
        let key: String = part.concat();
        let contains_part = |d: &&T| {
            entry(d).building_names().any(|n| {
                let name = name_key(n);
                name.len() > key.len() && name.contains(&key)
            })
        };
        let commercial_name = |d: &&T| {
            entry(d)
                .building_names()
                .any(|n| COMMERCIAL_WORDS.iter().any(|w| n.contains(w)))
        };
        // 상가동일 수 있는 건물: 같은 필지(또는 같은 읍면동) 안에서 이름이 없거나, 이름에 상가를 가리키는
        // 말이나 단지 이름이 들어간 공동주택 아닌 건물. 공동주택 표시가 있어도 이름이 `단지 이름 + 상가`이면 상가동이다.
        let shop = |d: &&T| {
            on_same_site(d)
                && ((!entry(d).is_apartment()
                    && (commercial || unnamed(d) || contains_part(d) || commercial_name(d)))
                    || (contains_part(d) && commercial_name(d)))
        };
        if dropped.iter().any(shop) {
            return Some("공동주택 단지 안의 상가 건물일 수 있습니다");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{AddressDb, Code, Status};

    #[test]
    fn missing_region_keeps_base_explanation() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
        let db = AddressDb::load_dir(dir).unwrap();
        let r = db.search("가상파크 (가상동)");
        assert_eq!(r.status, Status::NotFound);
        assert_eq!(r.code, Code::MissingRegion);
        assert!(
            r.explanation.iter().any(|s| s == "괄호 안 무시: (가상동)"),
            "{:?}",
            r.explanation
        );
    }
}
