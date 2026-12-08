//! 라이브러리 공개 API 약속 테스트.
//!
//! - 확정이 아닌 결과에서 `confirmed`·`confirmed_normalized`는 주소를 돌려주지 않는다.
//! - `add_text`는 잘못된 행이 하나라도 있으면 아무 행도 더하지 않는다.

use std::path::Path;

use barojuso_core::{AddressDb, Code, Detail, MatchResult, Status};

fn sample() -> AddressDb {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
    AddressDb::load_dir(dir).expect("sample data loads")
}

/// 같은 도로명·건물번호가 두 지역에 있는 가상 DB
fn two_central_roads() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119902000001|중앙로|Jungang-ro|01|가상특별시|Gasang|가상구|Gasang-gu|가상동|Gasang-dong|1|101|0||||
419902000002|중앙로|Jungang-ro|01|나상도|Nasang|나상시|Nasang-si|나상동|Nasang-dong|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199020100100010000000001|119902000001|01|0|10|0|09911||||0
4199020100100010000000001|419902000002|01|0|10|0|19911||||0
",
        "address.txt",
    )
    .unwrap();
    db
}

#[test]
fn confirmed_result_exposes_the_address() {
    let db = sample();
    let result = db.search("가상구 가나다로 12, 3층");
    assert!(result.is_confirmed());
    let confirmed = result.confirmed().expect("confirmed");
    assert_eq!(
        confirmed.mgmt_no(),
        result.best().map(|e| e.mgmt_no()).unwrap()
    );
    let normalized = result.confirmed_normalized().expect("normalized");
    assert!(normalized.contains("가나다로 12, 3층"), "{normalized}");
}

#[test]
fn ambiguous_result_never_returns_an_address_as_confirmed() {
    let db = two_central_roads();
    let result = db.search("중앙로 10");
    assert_eq!(result.status, Status::Ambiguous);
    assert!(!result.is_confirmed());
    assert!(result.confirmed().is_none());
    assert!(result.confirmed_normalized().is_none());
    // 후보 미리 보기는 그대로 쓸 수 있다.
    assert!(result.best().is_some());
    assert!(result.preview_normalized().is_some());
}

#[test]
fn ambiguous_result_with_a_single_candidate_is_still_not_confirmed() {
    let db = sample();
    let mut result: MatchResult<'_> = db.search("가상구 가나다로 12");
    assert!(result.is_confirmed());
    // 후보가 하나뿐이어도 판정이 모호이면 확정 주소로 쓰지 않는다.
    result.status = Status::Ambiguous;
    result.code = Code::MultipleBuildings;
    result.candidates.truncate(1);
    assert_eq!(result.candidates.len(), 1);
    assert!(result.confirmed().is_none());
    assert!(result.confirmed_normalized().is_none());
    assert!(result.preview_normalized().is_some());
}

#[test]
fn not_found_result_has_nothing() {
    let db = sample();
    let result = db.search("없는시 없는구 없는로 999");
    assert_eq!(result.status, Status::NotFound);
    assert!(result.confirmed().is_none());
    assert!(result.confirmed_normalized().is_none());
    assert_eq!(result.detail, Detail::default());
}

#[test]
fn add_text_with_a_bad_row_leaves_the_db_unchanged() {
    let mut db = sample();
    let before = db.stats();
    let before_search = db.search("가상구 가나다로 12").confirmed_normalized();
    let new_row = "1199010100100090000000001|119901000001|01|0|90|0|09909||||0\n";
    let bad = format!("{new_row}11990101001000X0000000001|119901000001|01|0|91|0|09909||||0\n");

    let err = db.add_text(&bad, "address.txt").unwrap_err();
    assert!(err.to_string().contains("관리번호"), "{err}");
    // 앞의 정상 행도 들어가지 않았다.
    assert_eq!(db.stats(), before);
    assert!(db.get("1199010100100090000000001").is_none());
    assert_eq!(
        db.search("가상구 가나다로 12").confirmed_normalized(),
        before_search
    );

    // 고친 파일을 다시 더하면 한 번만 들어간다.
    db.add_text(new_row, "address.txt").unwrap();
    assert_eq!(db.stats().road_addresses, before.road_addresses + 1);
    assert!(db.get("1199010100100090000000001").is_some());
}
