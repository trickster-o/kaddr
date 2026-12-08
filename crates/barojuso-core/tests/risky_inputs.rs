//! 확정하면 안 되는 입력(한 칸에 주소 둘, 다른 건물 지번 나열, 오타 교정 경합, 단지 안 상가,
//! 다른 건물의 이름)과 흔한 표기 흔들림(띄어 쓴 부번, `제` 없는 행정동) 통합 테스트.

use barojuso_core::{AddressDb, MatchResult, Status};

/// 가상특별시 누리구 누리동의 가상 DB.
///
/// - 누리로 10: 대표지번 3, 관련지번 4 / 별빛로 5: 대표지번 7
/// - 가나1나길 5·가나1가길 5: `가나1냐길`에서 한 자모·자모 둘 차이
/// - 다라2길 5·7, 다라2안길 5: `다라2붙길`에서 한 글자 겹침·한 글자 다름
/// - 지번 20: 공동주택 표시가 없는 옛 단지 `샛별아파트`와 `샛별상가`가 함께 쓴다.
/// - 지번 30: 공동주택 `새솔아파트`와 `새솔교회`가 함께 쓴다.
/// - 누리로 40: 지번 40-12
/// - 별빛로 50: 지번 50, 건물명 없음 / 별빛로 52: 지번 51, 공동주택 `은하아파트`
/// - 별빛로 54: 지번 53, 공동주택 `누리역 새빛마을아파트`
/// - 행정동은 `누리1동` 하나다.
fn nuri() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119981000001|누리로|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119981000002|별빛로|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119981000003|가나1나길|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119981000004|가나1가길|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119981000005|다라2길|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119981000006|다라2안길|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199810100100030000000001|119981000001|01|0|10|0|09981||||0
1199810100100070000000001|119981000002|01|0|5|0|09981||||0
1199810100100110000000001|119981000003|01|0|5|0|09981||||0
1199810100100120000000001|119981000004|01|0|5|0|09981||||0
1199810100100130000000001|119981000005|01|0|5|0|09981||||0
1199810100100140000000001|119981000006|01|0|5|0|09981||||0
1199810100100150000000001|119981000005|01|0|7|0|09981||||0
1199810100100200000000001|119981000001|01|0|20|0|09981||||0
1199810100100200000000002|119981000001|01|0|22|0|09981||||0
1199810100100300000000001|119981000002|01|0|30|0|09981||||0
1199810100100300000000002|119981000002|01|0|32|0|09981||||0
1199810100100400000000001|119981000001|01|0|40|0|09981||||0
1199810100100500000000001|119981000002|01|0|50|0|09981||||0
1199810100100510000000001|119981000002|01|0|52|0|09981||||0
1199810100100530000000001|119981000002|01|0|54|0|09981||||0
1199810100100600000000001|119981000001|01|0|60|0|09981||||0
1199810100100610000000001|119981000001|01|0|62|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199810100100030000000001|1|1199810100|가상특별시|누리구|누리동||0|3|0|1
1199810100100030000000001|2|1199810100|가상특별시|누리구|누리동||0|4|0|0
1199810100100070000000001|1|1199810100|가상특별시|누리구|누리동||0|7|0|1
1199810100100110000000001|1|1199810100|가상특별시|누리구|누리동||0|11|0|1
1199810100100120000000001|1|1199810100|가상특별시|누리구|누리동||0|12|0|1
1199810100100130000000001|1|1199810100|가상특별시|누리구|누리동||0|13|0|1
1199810100100140000000001|1|1199810100|가상특별시|누리구|누리동||0|14|0|1
1199810100100150000000001|1|1199810100|가상특별시|누리구|누리동||0|15|0|1
1199810100100200000000001|1|1199810100|가상특별시|누리구|누리동||0|20|0|1
1199810100100200000000002|1|1199810100|가상특별시|누리구|누리동||0|20|0|1
1199810100100300000000001|1|1199810100|가상특별시|누리구|누리동||0|30|0|1
1199810100100300000000002|1|1199810100|가상특별시|누리구|누리동||0|30|0|1
1199810100100400000000001|1|1199810100|가상특별시|누리구|누리동||0|40|12|1
1199810100100500000000001|1|1199810100|가상특별시|누리구|누리동||0|50|0|1
1199810100100510000000001|1|1199810100|가상특별시|누리구|누리동||0|51|0|1
1199810100100530000000001|1|1199810100|가상특별시|누리구|누리동||0|53|0|1
1199810100100600000000001|1|1199810100|가상특별시|누리구|누리동||0|60|0|1
1199810100100610000000001|1|1199810100|가상특별시|누리구|누리동||0|61|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199810100100200000000001|1199851000|누리1동|09981|||샛별아파트|샛별아파트|0
1199810100100200000000002|1199851000|누리1동|09981|||샛별상가|샛별상가|0
1199810100100300000000001|1199851000|누리1동|09981|||새솔아파트|새솔아파트|1
1199810100100300000000002|1199851000|누리1동|09981|||새솔교회|새솔교회|0
1199810100100510000000001|1199851000|누리1동|09981|||은하아파트|은하아파트|1
1199810100100530000000001|1199851000|누리1동|09981|||누리역 새빛마을아파트|누리역 새빛마을아파트|1
1199810100100600000000001|1199851000|누리1동|09981|||달빛|달빛|1
1199810100100610000000001|1199851000|누리1동|09981|||구름|구름|0
",
        "extra.txt",
    )
    .unwrap();
    db
}

const NURI_10: &str = "1199810100100030000000001";
const BYEOLBIT_5: &str = "1199810100100070000000001";
const GANA_NA_5: &str = "1199810100100110000000001";
const GANA_GA_5: &str = "1199810100100120000000001";
const DARA_5: &str = "1199810100100130000000001";
const DARA_AN_5: &str = "1199810100100140000000001";
const DARA_7: &str = "1199810100100150000000001";
const OLD_APT: &str = "1199810100100200000000001";
const OLD_SHOPS: &str = "1199810100100200000000002";
const SAESOL_APT: &str = "1199810100100300000000001";
const NURI_40: &str = "1199810100100400000000001";
const BYEOLBIT_50: &str = "1199810100100500000000001";
const EUNHA_APT: &str = "1199810100100510000000001";
const SAEBIT_APT: &str = "1199810100100530000000001";
const DALBIT_APT: &str = "1199810100100600000000001";
const SAESOL_CHURCH: &str = "1199810100100300000000002";

fn has_line(result: &MatchResult<'_>, line: &str) -> bool {
    result.explanation.iter().any(|l| l == line)
}

fn confirmed(db: &AddressDb, input: &str) -> String {
    let result = db.search(input);
    assert_eq!(result.status, Status::Confirmed, "{input}: {result:?}");
    result.best().unwrap().mgmt_no()
}

/// 모호 결과의 후보 관리번호 (순서대로).
fn ambiguous(db: &AddressDb, input: &str, reason: &str) -> Vec<String> {
    let result = db.search(input);
    assert_eq!(result.status, Status::Ambiguous, "{input}: {result:?}");
    assert_eq!(result.reason.as_deref(), Some(reason), "{input}");
    result.candidates.iter().map(|e| e.mgmt_no()).collect()
}

#[test]
fn two_addresses_in_one_cell_are_ambiguous() {
    let db = nuri();
    let found = ambiguous(
        &db,
        "가상특별시 누리구 누리로 10, 가상특별시 누리구 별빛로 5",
        "한 칸에 적힌 두 주소가 서로 다른 건물을 가리킵니다 (2곳)",
    );
    assert_eq!(found, [NURI_10, BYEOLBIT_5]);
    // 시군구 없이 도로명부터 다시 적어도 두 번째 주소로 본다.
    ambiguous(
        &db,
        "가상특별시 누리구 누리로 10; 별빛로 5",
        "한 칸에 적힌 두 주소가 서로 다른 건물을 가리킵니다 (2곳)",
    );
}

#[test]
fn same_building_written_twice_stays_confirmed() {
    let db = nuri();
    let input = "가상특별시 누리구 누리로 10, 누리구 누리동 3";
    assert_eq!(confirmed(&db, input), NURI_10);
    assert!(has_line(
        &db.search(input),
        "같은 건물의 주소가 한 번 더 적혀 있음: 누리구 누리동 3"
    ));
    // 지역 이름으로 시작하는 건물명은 번호가 없으면 두 번째 주소가 아니다.
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리로 10 누리 상가 2층"),
        NURI_10
    );
}

#[test]
fn lots_of_other_buildings_are_ambiguous() {
    let db = nuri();
    let found = ambiguous(
        &db,
        "가상특별시 누리구 누리동 3, 7",
        "이어 적은 지번들이 서로 다른 건물을 가리킵니다 (2곳)",
    );
    assert_eq!(found, [NURI_10, BYEOLBIT_5]);
    assert!(has_line(
        &db.search("가상특별시 누리구 누리동 3, 7"),
        "뒤에 적은 지번 누리동 7은 다른 건물의 지번임"
    ));
    // 같은 건물의 관련지번을 이어 적은 것은 확정한다.
    assert_eq!(confirmed(&db, "가상특별시 누리구 누리동 3, 4"), NURI_10);
    // 층·호 목록은 지번 나열이 아니다.
    assert_eq!(confirmed(&db, "가상특별시 누리구 누리동 3 7,8층"), NURI_10);
    assert_eq!(confirmed(&db, "가상특별시 누리구 누리동 3 7,8호"), NURI_10);
}

#[test]
fn typo_corrections_from_different_tiers_compete() {
    let db = nuri();
    // 한 자모 차이(가나1나길)와 자모 둘 차이(가나1가길)에 모두 5번이 있다. 가까운 쪽이 먼저다.
    let found = ambiguous(
        &db,
        "가상특별시 누리구 가나1냐길 5",
        "오타로 볼 수 있는 도로명이 여럿이라 후보가 2곳입니다",
    );
    assert_eq!(found, [GANA_NA_5, GANA_GA_5]);
    // 한 글자 겹침(다라2길)과 한 글자 다름(다라2안길)에 모두 5번이 있다.
    let found = ambiguous(
        &db,
        "가상특별시 누리구 다라2붙길 5",
        "오타로 볼 수 있는 도로명이 여럿이라 후보가 2곳입니다",
    );
    assert_eq!(found, [DARA_5, DARA_AN_5]);
    // 7번은 다라2길에만 있어 그대로 고쳐 읽는다. 한 글자 다른 도로명은 혼자서는 고치지 않는다.
    assert_eq!(confirmed(&db, "가상특별시 누리구 다라2붙길 7"), DARA_7);
    assert_eq!(
        db.search("가상특별시 누리구 다라2붙길 9").status,
        Status::NotFound
    );
}

#[test]
fn old_complex_name_does_not_rule_out_its_shops() {
    let db = nuri();
    let result = db.search("가상특별시 누리구 누리동 20 샛별아파트");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert!(
        has_line(
            &result,
            "건물명으로 좁히지 않음: 샛별아파트 (공동주택 단지 안의 상가 건물일 수 있습니다)"
        ),
        "{:?}",
        result.explanation
    );
    assert_eq!(result.candidates[0].mgmt_no(), OLD_APT);
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리동 20 샛별상가"),
        OLD_SHOPS
    );
    // 같은 지번의 다른 건물이 상가로 보이지 않으면 단지 이름으로 좁힌다.
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리동 30 새솔아파트 101동 1203호"),
        SAESOL_APT
    );
}

#[test]
fn overlong_input_is_not_searched() {
    let db = nuri();
    // 한도 안쪽은 그대로 찾는다.
    assert_eq!(
        confirmed(&db, "누리구 누리로 10"),
        "1199810100100030000000001"
    );

    // 붙여 쓴 긴 토큰이 한도를 넘으면 해석하지 않고 이유와 함께 `없음`으로 돌려준다.
    let long = format!(
        "누리구 누리로 10 {}",
        "가상특별시누리구".repeat(barojuso_core::MAX_INPUT_CHARS)
    );
    let result = db.search(&long);
    assert_eq!(result.status, Status::NotFound);
    assert!(
        result
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("너무 깁니다")),
        "{:?}",
        result.reason
    );
    assert!(db.suggest(&long, 5).is_empty());
    assert!(db.autocomplete(&long, 5).is_empty());
}

#[test]
fn spaced_hyphen_is_read_as_sub_number() {
    let db = nuri();
    for input in [
        "가상특별시 누리구 누리동 40 - 12",
        "가상특별시 누리구 누리동 40 -12 3층",
        "가상특별시 누리구 누리동 40- 12",
    ] {
        assert_eq!(confirmed(&db, input), NURI_40, "{input}");
    }
    assert!(has_line(
        &db.search("가상특별시 누리구 누리동 40 - 12"),
        "띄어 쓴 번호 이어 읽음: 40 - 12 → 40-12"
    ));
    // 이미 부번까지 적은 번호 뒤의 `-3`은 다른 번호 목록이라 잇지 않는다.
    let result = db.search("가상특별시 누리구 누리동 40-12 -3");
    assert!(
        !result
            .explanation
            .iter()
            .any(|l| l.starts_with("띄어 쓴 번호 이어 읽음")),
        "{:?}",
        result.explanation
    );
}

#[test]
fn admin_dong_without_je_is_matched() {
    let db = nuri();
    let result = db.search("가상특별시 누리구 누리제1동 51");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), EUNHA_APT);
    assert!(
        has_line(&result, "행정동 표기 맞춤: 누리제1동 → 누리1동"),
        "{:?}",
        result.explanation
    );
}

#[test]
fn building_name_of_another_lot_is_ambiguous() {
    let db = nuri();
    // 지번 50의 건물에는 이름이 없고, 적은 이름은 같은 동 지번 51의 공동주택이다.
    let found = ambiguous(
        &db,
        "가상특별시 누리구 누리동 50 은하아파트",
        "적은 건물명이 이 지번의 건물이 아닌 다른 건물을 가리킵니다 (2곳)",
    );
    assert_eq!(found, [BYEOLBIT_50, EUNHA_APT]);
    // 지번만 적거나 단지의 상가를 가리키는 말이 있으면 지번대로 확정한다.
    assert_eq!(confirmed(&db, "가상특별시 누리구 누리동 50"), BYEOLBIT_50);
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리동 50 은하아파트 상가 101호"),
        BYEOLBIT_50
    );
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리동 51 은하아파트"),
        EUNHA_APT
    );
    // 단지 이름 일부만 적어도(`새빛마을아파트` ← `누리역 새빛마을아파트`) 같은 동의 다른 단지로 본다.
    let found = ambiguous(
        &db,
        "가상특별시 누리구 누리동 50 새빛마을아파트",
        "적은 건물명이 이 지번의 건물이 아닌 다른 건물을 가리킵니다 (2곳)",
    );
    assert_eq!(found, [BYEOLBIT_50, SAEBIT_APT]);
    // 다섯 글자보다 짧은 일부(`새빛마을`)는 맞춰 보지 않는다.
    assert_eq!(
        confirmed(&db, "가상특별시 누리구 누리동 50 새빛마을"),
        BYEOLBIT_50
    );
}

#[test]
fn apartment_suffix_is_optional_in_complex_names() {
    let db = nuri();
    // 주소DB 이름 `은하아파트`를 `은하`로, `달빛`(공동주택)을 `달빛아파트`로 적어도 찾는다.
    assert_eq!(confirmed(&db, "누리구 은하 101동 201호"), EUNHA_APT);
    assert_eq!(confirmed(&db, "누리구 달빛아파트 102동 301호"), DALBIT_APT);
    // 공동주택이 아닌 `구름`은 `구름아파트`로 적은 단지로 보지 않는다.
    assert_ne!(
        db.search("누리구 구름아파트 101동").status,
        Status::Confirmed
    );
    // `새솔`로 시작하는 건물이 `새솔아파트`, `새솔교회` 둘이면 하나로 정하지 않는다.
    let result = db.search("누리구 새솔 101동 201호");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    let found: Vec<String> = result.candidates.iter().map(|e| e.mgmt_no()).collect();
    assert!(found.contains(&SAESOL_APT.to_owned()), "{found:?}");
    assert!(found.contains(&SAESOL_CHURCH.to_owned()), "{found:?}");
}
