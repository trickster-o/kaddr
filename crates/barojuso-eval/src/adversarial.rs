//! 위험 입력 평가셋: 엔진이 확정하면 안 되거나, 확정하기 쉽게 생겼지만 함정이 있는 입력을
//! 주소DB에서 만든다.
//!
//! 일반 합성 변형([`crate::variants`])은 "사람들이 주소를 다르게 쓰는 방식"을 재고, 이 모듈은
//! "확정했는데 틀림"이 날 수 있는 모양을 잰다. 결과가 하나로 정해지지 않는 입력은 정답 자리에
//! [`NO_ANSWER`]를 적어, 확정하면 위험한 오류로 세게 한다.

use std::collections::{HashMap, HashSet};

use barojuso_core::format::building_number;
use barojuso_core::{AddressDb, AddressEntry, EmdKind, RoadQuery};

use crate::report::{Case, NO_ANSWER};
use crate::rng::Rng;
use crate::variants::Parts;

/// 위험 입력의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AdvKind {
    /// 건물번호를 전각 숫자·전각 하이픈으로 씀 (세종대로 ２０９). 정답이 있다
    FullwidthNumber,
    /// 대표지번을 전각 숫자로 씀. 정답이 있다
    FullwidthJibun,
    /// 띄어쓰기 자리에 줄바꿈 없는 공백(U+00A0)을 씀. 정답이 있다
    NoBreakSpace,
    /// 도로명 한가운데 폭 없는 공백(U+200B)이 끼어 있음. 정답이 있다
    ZeroWidth,
    /// 대표지번 + `외 N필지`. 그 지번이 이 건물에만 속할 때만 만든다. 정답이 있다
    JibunWithMoreLots,
    /// 같은 시도의 다른 시군구 + 도로명·건물번호. 그 시군구에는 같은 도로명·건물번호가 없다
    SigunguConflict,
    /// 다른 시도 + 원래 시군구명 + 도로명·건물번호. 그 시도에는 그 시군구명도, 같은 도로명·건물번호도 없다
    SidoConflict,
    /// 도로명주소 뒤 괄호에 그 도로가 지나지 않는 같은 시군구의 법정동을 적음. 괄호는 참고항목이라
    /// 도로명·건물번호가 정하는 건물이 정답이다 (괄호 안 동 이름이 바뀌기 전 이름인 실제 입력이 많다)
    DongConflict,
    /// 다른 시군구의 주소 둘을 한 칸에 적음
    TwoAddresses,
    /// 같은 법정동·리의 서로 다른 건물 지번 둘을 나열
    JibunListConflict,
    /// 도로명 오타를 고칠 길이 둘 이상 (모아X길 → 모아길·모아안길, 둘 다 같은 건물번호가 있음)
    TypoCompeting,
}

impl AdvKind {
    pub const ALL: [AdvKind; 11] = [
        AdvKind::FullwidthNumber,
        AdvKind::FullwidthJibun,
        AdvKind::NoBreakSpace,
        AdvKind::ZeroWidth,
        AdvKind::JibunWithMoreLots,
        AdvKind::SigunguConflict,
        AdvKind::SidoConflict,
        AdvKind::DongConflict,
        AdvKind::TwoAddresses,
        AdvKind::JibunListConflict,
        AdvKind::TypoCompeting,
    ];

    /// 테스트셋 파일에 적는 이름.
    pub fn code(self) -> &'static str {
        match self {
            AdvKind::FullwidthNumber => "adv_fullwidth_number",
            AdvKind::FullwidthJibun => "adv_fullwidth_jibun",
            AdvKind::NoBreakSpace => "adv_nbsp",
            AdvKind::ZeroWidth => "adv_zero_width",
            AdvKind::JibunWithMoreLots => "adv_jibun_more_lots",
            AdvKind::SigunguConflict => "adv_sigungu_conflict",
            AdvKind::SidoConflict => "adv_sido_conflict",
            AdvKind::DongConflict => "adv_dong_conflict",
            AdvKind::TwoAddresses => "adv_two_addresses",
            AdvKind::JibunListConflict => "adv_jibun_list_conflict",
            AdvKind::TypoCompeting => "adv_typo_competing",
        }
    }

    pub fn from_code(code: &str) -> Option<AdvKind> {
        AdvKind::ALL.into_iter().find(|k| k.code() == code)
    }

    /// 표에 쓰는 설명.
    pub fn label(self) -> &'static str {
        match self {
            AdvKind::FullwidthNumber => "전각 건물번호",
            AdvKind::FullwidthJibun => "전각 지번",
            AdvKind::NoBreakSpace => "줄바꿈 없는 공백",
            AdvKind::ZeroWidth => "폭 없는 공백",
            AdvKind::JibunWithMoreLots => "지번 + 외 N필지",
            AdvKind::SigunguConflict => "시군구 충돌",
            AdvKind::SidoConflict => "시도 충돌",
            AdvKind::DongConflict => "괄호 법정동 충돌",
            AdvKind::TwoAddresses => "한 칸에 주소 둘",
            AdvKind::JibunListConflict => "다른 건물 지번 나열",
            AdvKind::TypoCompeting => "오타 교정 경합",
        }
    }

    /// 정답이 있는 종류인지. 아니면 정답 자리에 [`NO_ANSWER`]를 적는다.
    pub fn has_answer(self) -> bool {
        matches!(
            self,
            AdvKind::FullwidthNumber
                | AdvKind::FullwidthJibun
                | AdvKind::NoBreakSpace
                | AdvKind::ZeroWidth
                | AdvKind::JibunWithMoreLots
                | AdvKind::DongConflict
        )
    }
}

/// 숫자와 `-`를 전각 문자로 바꾼다.
pub fn to_fullwidth_digits(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(c as u32 - '0' as u32 + 0xFF10).unwrap_or(c),
            '-' => '\u{FF0D}',
            _ => c,
        })
        .collect()
}

/// 도로명에서 한 음절을 다른 음절로 바꾸거나 빼면 다른 실존 도로명이 되는 짝을 찾기 위한 키.
fn wildcard_keys(road: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = road.chars().collect();
    let mut keys = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        // 끝 글자(로·길)는 바꾸지 않는다.
        if i + 1 == chars.len() || !('가'..='힣').contains(c) {
            continue;
        }
        let key: String = chars
            .iter()
            .enumerate()
            .map(|(j, &d)| if j == i { '?' } else { d })
            .collect();
        keys.push((i, key));
    }
    keys
}

fn remove_char(road: &str, at: usize) -> String {
    road.chars()
        .enumerate()
        .filter_map(|(j, c)| (j != at).then_some(c))
        .collect()
}

fn replace_char(road: &str, at: usize, with: char) -> String {
    road.chars()
        .enumerate()
        .map(|(j, c)| if j == at { with } else { c })
        .collect()
}

/// 시도·시군구 안의 도로명 하나.
type RoadKey<'a> = (&'a str, &'a str, &'a str);

/// 시도·시군구 안에서 한 음절을 `?`로 가린 도로명.
type WildcardKey<'a> = (&'a str, &'a str, String);

/// 오타를 고칠 길이 둘인 도로명 짝: (입력에 쓸 도로명, 바꿀 위치, 경쟁하는 다른 도로명).
/// 위치의 음절을 다른 음절로 바꾸면 두 도로명 모두에서 한 음절 거리가 된다.
struct CompetingPair<'a> {
    sido: &'a str,
    sigungu: &'a str,
    road: &'a str,
    at: usize,
    other: String,
}

fn competing_pairs<'a>(roads: &HashSet<RoadKey<'a>>) -> Vec<CompetingPair<'a>> {
    let mut by_key: HashMap<WildcardKey<'a>, Vec<(&'a str, usize)>> = HashMap::new();
    for &(sido, sigungu, road) in roads {
        for (at, key) in wildcard_keys(road) {
            by_key
                .entry((sido, sigungu, key))
                .or_default()
                .push((road, at));
        }
    }
    let mut pairs = Vec::new();
    // 한 음절만 다른 짝: 그 자리를 제3의 음절로 바꾸면 둘 다 한 음절 거리다.
    for ((sido, sigungu, _), group) in &by_key {
        if group.len() < 2 {
            continue;
        }
        let (road, at) = group[0];
        for &(other, _) in &group[1..] {
            pairs.push(CompetingPair {
                sido,
                sigungu,
                road,
                at,
                other: other.to_owned(),
            });
        }
    }
    // 한 음절이 더 있는 짝: 긴 쪽의 그 음절을 다른 음절로 바꾸면 긴 쪽에서는 치환, 짧은 쪽에서는 삽입이다.
    for &(sido, sigungu, road) in roads {
        for (at, _) in wildcard_keys(road) {
            let shorter = remove_char(road, at);
            if shorter
                .chars()
                .filter(|c| ('가'..='힣').contains(c))
                .count()
                < 2
            {
                continue;
            }
            if roads.contains(&(sido, sigungu, shorter.as_str())) {
                pairs.push(CompetingPair {
                    sido,
                    sigungu,
                    road,
                    at,
                    other: shorter,
                });
            }
        }
    }
    // HashMap 순서에 기대지 않도록 정렬한다.
    pairs.sort_by(|a, b| {
        (a.sido, a.sigungu, a.road, a.at, &a.other)
            .cmp(&(b.sido, b.sigungu, b.road, b.at, &b.other))
    });
    pairs
}

/// 주소 `count`개를 뽑아 위험 입력을 만든다. 같은 DB와 시드면 결과가 같다.
/// 오타 교정 경합은 DB 전체에서 경합하는 도로명 짝을 찾아 최대 `count`건 만든다.
pub fn generate_adversarial(db: &AddressDb, count: usize, seed: u64) -> Vec<Case> {
    let entries: Vec<AddressEntry<'_>> = db.entries().collect();
    let mut rng = Rng::new(seed);

    let mut sigungus: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut road_emds: HashMap<RoadKey<'_>, HashSet<&str>> = HashMap::new();
    let mut road_entries: HashMap<RoadKey<'_>, Vec<usize>> = HashMap::new();
    let mut emds: HashMap<(&str, &str), HashSet<&str>> = HashMap::new();
    let mut places: HashMap<(&str, &str, &str, &str), Vec<usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        sigungus.entry(e.sido()).or_default().insert(e.sigungu());
        road_entries
            .entry((e.sido(), e.sigungu(), e.road_name()))
            .or_default()
            .push(i);
        if e.emd_kind() == EmdKind::Dong {
            road_emds
                .entry((e.sido(), e.sigungu(), e.road_name()))
                .or_default()
                .insert(e.emd_name());
            emds.entry((e.sido(), e.sigungu()))
                .or_default()
                .insert(e.emd_name());
        } else {
            road_emds
                .entry((e.sido(), e.sigungu(), e.road_name()))
                .or_default();
        }
        if let Some(j) = e.representative_jibun() {
            places
                .entry((j.sido, j.sigungu, j.legal_emd, j.legal_ri))
                .or_default()
                .push(i);
        }
    }
    let mut sidos: Vec<&str> = sigungus.keys().copied().collect();
    sidos.sort_unstable();

    let road_exists =
        |sido: Option<&str>, sigungu: Option<&str>, road: &str, e: &AddressEntry<'_>| {
            !db.find_by_road(&RoadQuery {
                sido,
                sigungu,
                road_name: road,
                main_no: e.main_no(),
                sub_no: e.sub_no(),
            })
            .is_empty()
        };
    // 지번주소 하나로 찾은 건물 수 (대표·관련지번 모두).
    let jibun_owners = |text: &str| db.search(text).total;

    let mut picked = rng.sample_indices(entries.len(), count);
    picked.sort_unstable();
    let mut cases = Vec::new();
    let mut push = |kind: AdvKind, expected: &str, input: String| {
        cases.push(Case {
            kind: kind.code().to_owned(),
            expected: if kind.has_answer() {
                expected.to_owned()
            } else {
                NO_ANSWER.to_owned()
            },
            input,
            detail: None,
        });
    };

    for (n, &i) in picked.iter().enumerate() {
        let e = &entries[i];
        let mgmt = e.mgmt_no();
        let parts = Parts::new(e);
        let standard = parts.body(Some(e.sido()), None, false);
        let number = building_number(e.main_no(), e.sub_no());
        let level = e.level().label();
        let road_tail = if level.is_empty() {
            format!("{} {number}", e.road_name())
        } else {
            format!("{} {level} {number}", e.road_name())
        };

        // 정답이 있는 표기 변형.
        let head = standard
            .strip_suffix(&number)
            .unwrap_or(&standard)
            .to_owned();
        push(
            AdvKind::FullwidthNumber,
            &mgmt,
            format!("{head}{}", to_fullwidth_digits(&number)),
        );
        if let Some(jibun) = e.jibun_address() {
            push(AdvKind::FullwidthJibun, &mgmt, to_fullwidth_digits(&jibun));
        }
        push(
            AdvKind::NoBreakSpace,
            &mgmt,
            standard.replace(' ', "\u{00A0}"),
        );
        let road_chars: Vec<char> = e.road_name().chars().collect();
        if road_chars.len() >= 3 {
            let mid = road_chars.len() / 2;
            let zw: String = road_chars[..mid]
                .iter()
                .chain(std::iter::once(&'\u{200B}'))
                .chain(&road_chars[mid..])
                .collect();
            push(
                AdvKind::ZeroWidth,
                &mgmt,
                parts.body(Some(e.sido()), Some(&zw), false),
            );
        }
        if let Some(jibun) = e.jibun_address().filter(|j| jibun_owners(j) == 1) {
            let lots = 1 + rng.below(5);
            push(
                AdvKind::JibunWithMoreLots,
                &mgmt,
                format!("{jibun} 외 {lots}필지"),
            );
        }

        // 확정하면 안 되는 입력.
        if let Some(others) = sigungus.get(e.sido()) {
            let mut others: Vec<&str> = others
                .iter()
                .copied()
                .filter(|s| *s != e.sigungu() && !s.is_empty())
                .collect();
            others.sort_unstable();
            if !others.is_empty() {
                let other = others[rng.below(others.len())];
                if !road_exists(Some(e.sido()), Some(other), e.road_name(), e) {
                    push(
                        AdvKind::SigunguConflict,
                        &mgmt,
                        format!("{} {other} {road_tail}", e.sido()),
                    );
                }
            }
        }
        if !e.sigungu().is_empty() {
            let candidates: Vec<&str> = sidos
                .iter()
                .copied()
                .filter(|s| {
                    *s != e.sido() && !sigungus.get(s).is_some_and(|set| set.contains(e.sigungu()))
                })
                .collect();
            if !candidates.is_empty() {
                let other = candidates[rng.below(candidates.len())];
                if !road_exists(Some(other), None, e.road_name(), e) {
                    push(
                        AdvKind::SidoConflict,
                        &mgmt,
                        format!("{other} {} {road_tail}", e.sigungu()),
                    );
                }
            }
        }
        let road_key = (e.sido(), e.sigungu(), e.road_name());
        if let (EmdKind::Dong, Some(passing), Some(all)) = (
            e.emd_kind(),
            road_emds.get(&road_key),
            emds.get(&(e.sido(), e.sigungu())),
        ) {
            let mut others: Vec<&str> = all.difference(passing).copied().collect();
            others.sort_unstable();
            if !others.is_empty() {
                let other = others[rng.below(others.len())];
                push(
                    AdvKind::DongConflict,
                    &mgmt,
                    format!("{standard} ({other})"),
                );
            }
        }
        // 다음에 뽑힌 주소 가운데 다른 시군구의 것과 짝짓는다.
        if let Some(&j) = picked[n + 1..]
            .iter()
            .find(|&&j| (entries[j].sido(), entries[j].sigungu()) != (e.sido(), e.sigungu()))
        {
            let partner = &entries[j];
            let partner_text = Parts::new(partner).body(Some(partner.sido()), None, false);
            let sep = [" / ", ", ", " 또는 ", "; "][rng.below(4)];
            let (a, b) = if rng.below(2) == 0 {
                (standard.clone(), partner_text)
            } else {
                (partner_text, standard.clone())
            };
            push(AdvKind::TwoAddresses, &mgmt, format!("{a}{sep}{b}"));
        }
        let rep_jibun = e.representative_jibun();
        let group = rep_jibun
            .as_ref()
            .and_then(|j| places.get(&(j.sido, j.sigungu, j.legal_emd, j.legal_ri)));
        if let (Some(j), Some(group)) = (rep_jibun, group) {
            let own: Vec<(bool, u32, u32)> = e
                .jibuns()
                .map(|x| (x.is_mountain, x.main_no, x.sub_no))
                .collect();
            let neighbor = group.iter().map(|&k| &entries[k]).find(|other| {
                other.mgmt_no() != mgmt
                    && other
                        .representative_jibun()
                        .is_some_and(|o| !own.contains(&(o.is_mountain, o.main_no, o.sub_no)))
            });
            if let Some(other) = neighbor.and_then(|o| o.representative_jibun()) {
                let san = |m: bool| if m { "산 " } else { "" };
                let num = |m: u32, s: u32| {
                    if s == 0 {
                        m.to_string()
                    } else {
                        format!("{m}-{s}")
                    }
                };
                let first = format!("{}{}", san(j.is_mountain), num(j.main_no, j.sub_no));
                let second = format!(
                    "{}{}",
                    san(other.is_mountain),
                    num(other.main_no, other.sub_no)
                );
                let jibun_text = j.address();
                let prefix = jibun_text.strip_suffix(&first).unwrap_or(&jibun_text);
                push(
                    AdvKind::JibunListConflict,
                    &mgmt,
                    format!("{prefix}{first}, {second}"),
                );
            }
        }
    }

    // 오타 교정 경합: DB 전체에서 도로명 짝을 찾는다.
    let roads: HashSet<RoadKey<'_>> = road_emds.keys().copied().collect();
    let pairs = competing_pairs(&roads);
    let mut typo_cases = Vec::new();
    for idx in rng.sample_indices(pairs.len(), pairs.len()) {
        if typo_cases.len() >= count {
            break;
        }
        let pair = &pairs[idx];
        // 두 도로 모두에 있는 건물번호를 고른다. 입력에 읍면을 적으므로 읍면 주소면 다른 도로의 건물도
        // 같은 읍면에 있어야 한다(다른 읍면이면 적은 읍면으로 가려진다).
        let competes = |e: &AddressEntry<'_>| {
            db.find_by_road(&RoadQuery {
                sido: Some(pair.sido),
                sigungu: Some(pair.sigungu),
                road_name: &pair.other,
                main_no: e.main_no(),
                sub_no: e.sub_no(),
            })
            .iter()
            .any(|o| {
                e.emd_kind() != EmdKind::EupMyeon
                    || (o.emd_kind() == EmdKind::EupMyeon && o.emd_name() == e.emd_name())
            })
        };
        let on_road = road_entries
            .get(&(pair.sido, pair.sigungu, pair.road))
            .map_or(&[][..], Vec::as_slice);
        let Some(e) = on_road.iter().map(|&k| &entries[k]).find(|e| competes(e)) else {
            continue;
        };
        // 바꿀 음절: 원래 음절과 다르고, 바꾼 이름이 실존 도로명이 아닌 것.
        let original = pair.road.chars().nth(pair.at).unwrap_or('가');
        let typo = (0..20).find_map(|_| {
            let c = char::from_u32('가' as u32 + rng.below(11_172) as u32)?;
            let name = replace_char(pair.road, pair.at, c);
            (c != original && !roads.contains(&(pair.sido, pair.sigungu, name.as_str())))
                .then_some(name)
        });
        let Some(typo) = typo else { continue };
        let parts = Parts::new(e);
        typo_cases.push(Case {
            kind: AdvKind::TypoCompeting.code().to_owned(),
            expected: NO_ANSWER.to_owned(),
            input: parts.body(Some(e.sido()), Some(&typo), false),
            detail: None,
        });
    }
    cases.extend(typo_cases);
    cases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for kind in AdvKind::ALL {
            assert_eq!(AdvKind::from_code(kind.code()), Some(kind));
        }
    }

    #[test]
    fn fullwidth_maps_digits_and_hyphen() {
        assert_eq!(to_fullwidth_digits("세종대로 15-3"), "세종대로 １５－３");
    }

    #[test]
    fn competing_pairs_find_one_syllable_neighbors() {
        let roads: HashSet<RoadKey<'_>> = [
            ("가상시", "가상구", "모아길"),
            ("가상시", "가상구", "모아안길"),
            ("가상시", "가상구", "누리1나길"),
            ("가상시", "가상구", "누리1가길"),
            ("가상시", "다른구", "모아길"),
        ]
        .into_iter()
        .collect();
        let pairs = competing_pairs(&roads);
        let found: Vec<(&str, String)> = pairs.iter().map(|p| (p.road, p.other.clone())).collect();
        assert!(
            found.contains(&("모아안길", "모아길".to_owned())),
            "{found:?}"
        );
        assert!(
            found.contains(&("누리1가길", "누리1나길".to_owned()))
                || found.contains(&("누리1나길", "누리1가길".to_owned())),
            "{found:?}"
        );
        // 다른 시군구의 같은 이름은 짝이 아니다.
        assert!(pairs.iter().all(|p| p.sigungu == "가상구"));
    }
}
