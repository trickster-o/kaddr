//! 손님 주소 모양 평가셋: 쇼핑몰 주문서처럼 사람이 직접 적은 배송 주소에서 흔한 모양을 주소DB에서 만든다.
//!
//! 일반 합성 변형([`crate::variants`])이 공식 표기의 생략·약칭·오타를 잰다면, 이 모듈은 아파트 이름과
//! 동·호만 적기, 주소 뒤 배송 메모, 호·동 순서 바꾸기처럼 주문서에 많은 모양을 잰다. 모든 입력은
//! 주소DB의 건물 하나에서 만들므로 정답 관리번호가 정해져 있다.

use std::collections::HashMap;

use barojuso_core::format::building_number;
use barojuso_core::{AddressDb, AddressEntry, EmdKind};

use crate::report::Case;
use crate::rng::Rng;
use crate::variants::Parts;

/// 손님 주소 모양의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConsKind {
    /// `시도 시군구 동 단지명 101동 1203호` (도로명·지번 없이)
    AptNameDongHo,
    /// `시군구 단지명아파트 101동 1203호`: 단지 이름 뒤 `아파트`를 붙이거나 뺌, 시도·동 없이
    AptNameSuffix,
    /// `도로명주소 단지명 101동 1203호`: 건물번호 뒤에 단지 이름과 동·호
    AptNameAfterNumber,
    /// `지번주소 단지명 101동 1203호`: 옛 지번주소 + 단지 이름 + 동·호
    AptJibunName,
    /// `도로명주소 1203호 101동`: 호를 먼저 적음
    HoBeforeDong,
    /// `도로명주소 상세주소 배송 메모`: 주소 뒤에 배송 요청을 붙임
    MemoTail,
    /// `서울시 종로구 …`: 특별시·광역시를 `○○시`로 적음
    SidoSi,
    /// `시도 시군구 법정동 도로명 번호`: 동 이름을 도로명 앞에 적음
    DongBeforeRoad,
}

impl ConsKind {
    pub const ALL: [ConsKind; 8] = [
        ConsKind::AptNameDongHo,
        ConsKind::AptNameSuffix,
        ConsKind::AptNameAfterNumber,
        ConsKind::AptJibunName,
        ConsKind::HoBeforeDong,
        ConsKind::MemoTail,
        ConsKind::SidoSi,
        ConsKind::DongBeforeRoad,
    ];

    /// 테스트셋 파일에 적는 이름.
    pub fn code(self) -> &'static str {
        match self {
            ConsKind::AptNameDongHo => "cons_apt_name_dongho",
            ConsKind::AptNameSuffix => "cons_apt_name_suffix",
            ConsKind::AptNameAfterNumber => "cons_apt_name_after_number",
            ConsKind::AptJibunName => "cons_apt_jibun_name",
            ConsKind::HoBeforeDong => "cons_ho_before_dong",
            ConsKind::MemoTail => "cons_memo_tail",
            ConsKind::SidoSi => "cons_sido_si",
            ConsKind::DongBeforeRoad => "cons_dong_before_road",
        }
    }

    pub fn from_code(code: &str) -> Option<ConsKind> {
        ConsKind::ALL.into_iter().find(|k| k.code() == code)
    }

    /// 표에 쓰는 설명.
    pub fn label(self) -> &'static str {
        match self {
            ConsKind::AptNameDongHo => "단지 이름 + 동·호 (번호 없이)",
            ConsKind::AptNameSuffix => "단지 이름 `아파트` 붙임·뺌 + 동·호",
            ConsKind::AptNameAfterNumber => "도로명주소 + 단지 이름 + 동·호",
            ConsKind::AptJibunName => "지번주소 + 단지 이름 + 동·호",
            ConsKind::HoBeforeDong => "호를 동보다 먼저",
            ConsKind::MemoTail => "주소 뒤 배송 메모",
            ConsKind::SidoSi => "특별시·광역시를 ○○시로",
            ConsKind::DongBeforeRoad => "동 이름 + 도로명",
        }
    }
}

/// 주소 뒤에 붙이는 배송 메모. 전화번호는 가상 번호만 쓴다.
const MEMOS: [&str; 8] = [
    "(문 앞에 놓아 주세요)",
    "부재 시 경비실에 맡겨 주세요",
    "공동현관 비밀번호 #1234",
    "배송 전 연락 바랍니다",
    "/ 010-0000-0000",
    "[택배함]",
    "문앞",
    "* 빠른 배송 부탁드립니다",
];

/// `서울특별시` → `서울시`처럼 특별시·광역시를 `○○시`로 줄인다. 해당하지 않으면 `None`.
fn sido_as_si(sido: &str) -> Option<String> {
    let head = sido
        .strip_suffix("특별시")
        .or_else(|| sido.strip_suffix("광역시"))?;
    Some(format!("{head}시"))
}

/// 단지 이름 뒤 `아파트`를 붙이거나 뺀다. 빼고 두 글자가 안 남으면 `None`.
fn toggle_apartment_suffix(name: &str) -> Option<String> {
    match name.strip_suffix("아파트") {
        Some(head) if head.trim().chars().count() >= 2 => Some(head.trim().to_owned()),
        Some(_) => None,
        None => Some(format!("{name}아파트")),
    }
}

/// 아파트 동·호. 동은 101~115동, 호는 1~25층의 1~4호.
fn draw_dong_ho(rng: &mut Rng) -> (u32, u32) {
    let dong = rng.range(101, 115);
    let ho = rng.range(1, 25) * 100 + rng.range(1, 4);
    (dong, ho)
}

/// 공식 표기에서 참고항목을 뺀 `시도 시군구 [읍면] 도로명 [지하] 번호`.
fn road_text(e: &AddressEntry<'_>, p: &Parts<'_>) -> String {
    p.body(Some(e.sido()), None, false)
}

/// `도로명 [지하] 번호`만.
fn road_tail(e: &AddressEntry<'_>) -> String {
    let level = e.level().label();
    let number = building_number(e.main_no(), e.sub_no());
    if level.is_empty() {
        format!("{} {number}", e.road_name())
    } else {
        format!("{} {level} {number}", e.road_name())
    }
}

/// 시군구·읍면 (있는 것만).
fn region_of<'a>(e: &AddressEntry<'a>) -> Vec<&'a str> {
    let mut region = Vec::new();
    if !e.sigungu().is_empty() {
        region.push(e.sigungu());
    }
    if e.emd_kind() == EmdKind::EupMyeon && !e.emd_name().is_empty() {
        region.push(e.emd_name());
    }
    region
}

/// 이름이 있는 공동주택인지. 글자가 두 개 이상인 한글·영숫자 이름만 쓴다(`101동`, 괄호·띄어쓰기 있는 이름 제외).
fn named_apartment<'a>(e: &AddressEntry<'a>) -> Option<&'a str> {
    let name = e.building_name().trim();
    (e.is_apartment()
        && name.chars().all(char::is_alphanumeric)
        && name.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        .then_some(name)
}

/// 이름 비교용: 띄어쓰기를 없애고 끝의 `아파트`를 뗀다. 사람은 이 말을 붙이기도 빼기도 하므로
/// 같은 이름으로 본다.
fn name_key(name: &str) -> String {
    let joined: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    match joined.strip_suffix("아파트") {
        Some(head) if head.chars().count() >= 2 => head.to_owned(),
        _ => joined,
    }
}

fn last_word(s: &str) -> &str {
    s.rsplit(' ').next().unwrap_or(s)
}

/// 주소 `count`개(일반 건물)와 이름 있는 공동주택 `count`개를 뽑아 손님 주소 모양을 만든다.
/// 같은 DB와 시드면 결과가 같다.
pub fn generate_consumer(db: &AddressDb, count: usize, seed: u64) -> Vec<Case> {
    let entries: Vec<AddressEntry<'_>> = db.entries().collect();
    let apartments: Vec<usize> = (0..entries.len())
        .filter(|&i| named_apartment(&entries[i]).is_some())
        .collect();
    // 이름(끝의 `아파트` 무시)이 같은 건물 수. 시도를 적는 모양은 (시도, 시군구, 이름),
    // 시도를 빼는 모양은 시군구 끝 단어가 같은 곳 전체(`남구`면 모든 시도의 `○○시 남구`·`남구`)로 센다. 공동주택이 아닌 건물과
    // 건축물대장 건물명도 센다. 하나뿐일 때만 이름만 적는 모양을 만든다(정답이 하나로 정해지게).
    let mut in_sido: HashMap<(&str, &str, String), usize> = HashMap::new();
    let mut any_sido: HashMap<(&str, String), usize> = HashMap::new();
    for e in &entries {
        let mut keys: Vec<String> = [e.building_name(), e.building_name_registry()]
            .into_iter()
            .map(name_key)
            .filter(|k| !k.is_empty())
            .collect();
        keys.dedup();
        for key in keys {
            *in_sido
                .entry((e.sido(), e.sigungu(), key.clone()))
                .or_default() += 1;
            *any_sido.entry((last_word(e.sigungu()), key)).or_default() += 1;
        }
    }

    let mut rng = Rng::new(seed);
    let mut cases = Vec::new();
    let mut push = |kind: ConsKind, expected: String, input: String| {
        cases.push(Case {
            kind: kind.code().to_owned(),
            expected,
            input,
            detail: None,
        });
    };

    // 일반 건물: 메모, 서울시 표기, 동 이름 + 도로명
    let mut picked = rng.sample_indices(entries.len(), count);
    picked.sort_unstable();
    for &i in &picked {
        let e = &entries[i];
        let p = Parts::new(e);
        let road = road_text(e, &p);
        let mgmt = e.mgmt_no();
        let detail = if e.is_apartment() {
            let (dong, ho) = draw_dong_ho(&mut rng);
            format!("{dong}동 {ho}호")
        } else {
            format!("{}층", rng.range(1, 5))
        };
        let memo = MEMOS[rng.below(MEMOS.len())];
        push(
            ConsKind::MemoTail,
            mgmt.clone(),
            format!("{road} {detail} {memo}"),
        );
        if let Some(si) = sido_as_si(e.sido()) {
            push(
                ConsKind::SidoSi,
                mgmt.clone(),
                format!("{si} {}", p.body(None, None, false)),
            );
        }
        if e.emd_kind() == EmdKind::Dong && !e.emd_name().is_empty() {
            let mut words: Vec<&str> = vec![e.sido()];
            words.extend(region_of(e));
            words.push(e.emd_name());
            push(
                ConsKind::DongBeforeRoad,
                mgmt.clone(),
                format!("{} {}", words.join(" "), road_tail(e)),
            );
        }
    }

    // 이름 있는 공동주택: 단지 이름 + 동·호
    let mut picked = rng.sample_indices(apartments.len(), count);
    picked.sort_unstable();
    for &k in &picked {
        let e = &entries[apartments[k]];
        let Some(name) = named_apartment(e) else {
            continue;
        };
        let p = Parts::new(e);
        let road = road_text(e, &p);
        let mgmt = e.mgmt_no();
        let (dong, ho) = draw_dong_ho(&mut rng);
        let dongho = format!("{dong}동 {ho}호");
        let key = name_key(name);
        let unique_in_sido = in_sido.get(&(e.sido(), e.sigungu(), key.clone())) == Some(&1);
        let unique_anywhere = any_sido.get(&(last_word(e.sigungu()), key)) == Some(&1);
        if unique_in_sido {
            let emd = if e.emd_kind() == EmdKind::Dong {
                e.emd_name()
            } else {
                ""
            };
            let mut region: Vec<&str> = vec![e.sido()];
            region.extend(region_of(e));
            if !emd.is_empty() {
                region.push(emd);
            }
            push(
                ConsKind::AptNameDongHo,
                mgmt.clone(),
                format!("{} {name} {dongho}", region.join(" ")),
            );
        }
        if unique_anywhere && !e.sigungu().is_empty() {
            if let Some(other) = toggle_apartment_suffix(name) {
                let region = region_of(e);
                push(
                    ConsKind::AptNameSuffix,
                    mgmt.clone(),
                    format!("{} {other} {dongho}", region.join(" ")),
                );
            }
        }
        push(
            ConsKind::AptNameAfterNumber,
            mgmt.clone(),
            format!("{road} {name} {dongho}"),
        );
        if let Some(jibun) = e.jibun_address() {
            push(
                ConsKind::AptJibunName,
                mgmt.clone(),
                format!("{jibun} {name} {dongho}"),
            );
        }
        push(
            ConsKind::HoBeforeDong,
            mgmt.clone(),
            format!("{road} {ho}호 {dong}동"),
        );
    }
    cases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sido_short_forms() {
        assert_eq!(sido_as_si("가상특별시").as_deref(), Some("가상시"));
        assert_eq!(sido_as_si("누리광역시").as_deref(), Some("누리시"));
        assert_eq!(sido_as_si("누리도"), None);
    }

    #[test]
    fn apartment_suffix_toggles() {
        assert_eq!(
            toggle_apartment_suffix("별빛마을아파트").as_deref(),
            Some("별빛마을")
        );
        assert_eq!(
            toggle_apartment_suffix("별빛마을").as_deref(),
            Some("별빛마을아파트")
        );
        assert_eq!(toggle_apartment_suffix("가아파트"), None);
    }

    #[test]
    fn codes_round_trip() {
        for kind in ConsKind::ALL {
            assert_eq!(ConsKind::from_code(kind.code()), Some(kind));
        }
    }

    #[test]
    fn generates_answerable_cases_from_fixture() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../barojuso-core/tests/fixtures/sample");
        let db = AddressDb::load_dir(dir).expect("sample loads");
        db.build_index();
        let cases = generate_consumer(&db, 50, 7);
        assert!(!cases.is_empty());
        assert!(cases.iter().all(|c| c.kind.starts_with("cons_")));
        assert!(cases.iter().all(|c| c.expected.len() == 25));
        assert_eq!(cases, generate_consumer(&db, 50, 7));
    }
}
