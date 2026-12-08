//! 주소 문자열 검색 통합 테스트.

use std::path::Path;

use barojuso_core::{AddressDb, Code, Status};

fn sample() -> AddressDb {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
    AddressDb::load_dir(dir).expect("sample data loads")
}

fn confirmed_mgmt_no(db: &AddressDb, input: &str) -> String {
    let result = db.search(input);
    assert_eq!(result.status, Status::Confirmed, "{input}: {result:?}");
    result.best().unwrap().mgmt_no()
}

#[test]
fn every_standard_address_finds_itself() {
    let db = sample();
    for entry in db.entries() {
        let input = entry.road_address();
        assert_eq!(confirmed_mgmt_no(&db, &input), entry.mgmt_no(), "{input}");
    }
}

#[test]
fn reads_parts_of_the_official_format() {
    let db = sample();
    let result = db.search("서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)");
    assert_eq!(
        result.explanation,
        [
            "괄호 안 무시: (가상동, 가상파크)",
            "도로명: 가나다로",
            "건물번호: 15-3",
            "시도: 서울특별시",
            "시군구: 가상구",
        ]
    );
    assert_eq!(result.rest, "");
    assert_eq!(result.reason, None);
}

#[test]
fn road_and_number_alone_are_enough_when_unique() {
    let db = sample();
    assert_eq!(
        confirmed_mgmt_no(&db, "가나다로 15-3"),
        "1199010100100020000000001"
    );
}

#[test]
fn eup_myeon_in_the_body_narrows_the_search() {
    let db = sample();
    assert_eq!(
        confirmed_mgmt_no(&db, "경기도 가상군 가상읍 아자차로 101"),
        "4199025000100010000000001"
    );
    assert_eq!(db.search("다른읍 아자차로 101").status, Status::Confirmed);
}

#[test]
fn underground_must_be_written() {
    let db = sample();
    assert_eq!(
        confirmed_mgmt_no(&db, "마바사길 지하 7"),
        "1199010100100030000000001"
    );
    // 공식 표기는 지하 건물에 반드시 "지하"를 적으므로, 빠지면 지상 7번을 찾고 없다고 답한다.
    let result = db.search("마바사길 7");
    assert_eq!(result.status, Status::NotFound);
    assert_eq!(result.code, Code::NoSuchNumber);
    assert_eq!(
        result.reason.as_deref(),
        Some("도로명은 있지만 그 건물번호가 없습니다")
    );
}

#[test]
fn keeps_what_follows_the_building_number() {
    let db = sample();
    let result = db.search("서울특별시 가상구 가나다로 12 3층 301호");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.rest, "3층 301호");
    assert_eq!(result.detail.floor, Some(3));
    assert_eq!(result.detail.ho.as_deref(), Some("301"));
    assert!(
        result
            .explanation
            .contains(&"상세주소: 3층 301호".to_owned())
    );
}

/// 건물번호 뒤를 동·층·호, 건물명, 참고항목으로 분리하고 공식 표기로 재조합한다.
#[test]
fn detail_address_is_split_and_written_officially() {
    let db = sample();
    let official = "서울특별시 가상구 가나다로 15-3, 101동 1203호 (가상동, 가상파크)";
    for input in [
        official,
        "가나다로 15-3 101동 1203호",
        "가나다로 15-3 101동1203호",
        "가나다로 15-3, 101-1203",
        "가나다로 15-3 가상파크 101동 1203호",
        "가나다로 15-3 101-1203 가상동",
    ] {
        let result = db.search(input);
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.detail.text(), "101동 1203호", "{input}");
        assert!(
            result.detail.other.is_empty(),
            "{input}: {:?}",
            result.detail
        );
        assert_eq!(
            result.preview_normalized().as_deref(),
            Some(official),
            "{input}"
        );
    }
    let result = db.search("가나다로 15-3 가상파크 101동 1203호 가상동");
    assert_eq!(result.detail.building_name.as_deref(), Some("가상파크"));
    assert_eq!(result.detail.reference.as_deref(), Some("가상동"));

    // 지하층과 읽지 못한 부분
    let result = db.search("가나다로 12 지하 1층 상가");
    assert_eq!(result.detail.text(), "지하1층");
    assert_eq!(result.detail.other, ["상가"]);
    assert!(
        result
            .explanation
            .contains(&"상세주소로 읽지 못한 부분: 상가".to_owned()),
        "{:?}",
        result.explanation
    );
    // 상세주소가 없으면 참고항목까지의 표기와 같다.
    let result = db.search("가나다로 12");
    assert!(result.detail.is_empty());
    assert_eq!(
        result.preview_normalized(),
        Some(result.best().unwrap().road_address())
    );
    // 찾지 못하면 나누지 않는다.
    let result = db.search("없는로 1 3층");
    assert_eq!(result.status, Status::NotFound);
    assert!(result.detail.is_empty());
    assert_eq!(result.preview_normalized(), None);
}

#[test]
fn shop_style_detail_addresses() {
    let db = sample();
    // 지상층, 층 뒤의 하이픈 호수, 건물 부분 동
    for (input, text) in [
        ("가나다로 12, 지상2층", "2층"),
        ("가나다로 12, 1층 114-2호", "1층 114-2호"),
        ("가나다로 12, 지층 B01호", "지하1층 B01호"),
        ("가나다로 12, 상가동 1층 102호", "상가동 1층 102호"),
        ("가나다로 12, 1 층", "1층"),
    ] {
        let result = db.search(input);
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.detail.text(), text, "{input}");
        assert!(
            result.detail.other.is_empty(),
            "{input}: {:?}",
            result.detail
        );
    }
    // 여러 개를 적은 호는 하나를 골라 넣지 않고 그대로 둔다.
    let result = db.search("가나다로 12, 1층 102,103호");
    assert_eq!(result.detail.text(), "1층");
    assert_eq!(result.detail.other, ["102", "103호"]);
    assert!(
        result
            .preview_normalized()
            .is_some_and(|n| n.contains(", 1층") && !n.contains("103호")),
        "{:?}",
        result.preview_normalized()
    );
}

#[test]
fn ignores_unknown_parts_and_says_so() {
    let db = sample();
    let result = db.search("어딘가 가상구 가나다로 12");
    assert_eq!(result.status, Status::Confirmed);
    assert!(
        result
            .explanation
            .contains(&"모르는 부분 무시: 어딘가".to_owned())
    );
}

#[test]
fn wrong_region_is_not_found() {
    let db = sample();
    assert_eq!(db.search("경기도 가나다로 12").status, Status::NotFound);
}

#[test]
fn abolished_addresses_are_not_found() {
    let db = sample();
    assert_eq!(db.search("가나다로 99").status, Status::NotFound);
}

/// 공식 상세주소 표기(건물번호 뒤 쉼표)를 처리한다.
#[test]
fn official_detail_address_with_comma() {
    let db = sample();
    let result = db.search("서울특별시 가상구 가나다로 15-3, 101동 1203호 (가상동, 가상파크)");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199010100100020000000001"
    );
    assert_eq!(result.rest, "101동 1203호");

    for input in ["가나다로 12, 3층", "가나다로 12,3층", "가나다로 12 ,3층"] {
        let result = db.search(input);
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.rest, "3층", "{input}");
    }
}

#[test]
fn commas_elsewhere_are_only_separators() {
    let db = sample();
    let result = db.search("서울특별시, 가상구, 가나다로 12");
    assert_eq!(result.status, Status::Confirmed);
    assert!(
        !result
            .explanation
            .iter()
            .any(|e| e.starts_with("모르는 부분")),
        "{:?}",
        result.explanation
    );
}

/// 붙여 쓴 도로명과 건물번호를 분리한다.
#[test]
fn glued_road_and_number() {
    let db = sample();
    for (input, mgmt_no) in [
        ("가나다로12", "1199010100100010000000001"),
        (
            "서울특별시 가상구 가나다로15-3",
            "1199010100100020000000001",
        ),
        ("마바사길지하7", "1199010100100030000000001"),
        ("마바사길 지하7", "1199010100100030000000001"),
        (
            "경기도 가상군 가상읍 아자차로103-2",
            "4199025000100020000000001",
        ),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }

    let result = db.search("가나다로15-3,3층");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.rest, "3층");
    assert_eq!(
        result.explanation[0],
        "붙여 쓴 부분 나눔: 가나다로15-3 → 가나다로 15-3"
    );
}

/// 시도·시군구·읍면동까지 붙여 쓴 입력을 나눈다.
#[test]
fn glued_region_names() {
    let db = sample();
    for (input, mgmt_no) in [
        ("서울특별시가상구가나다로12", "1199010100100010000000001"),
        ("서울가상구가나다로15-3", "1199010100100020000000001"),
        ("서울특별시가상구 가나다로 12", "1199010100100010000000001"),
        ("서울특별시가상구마바사길지하7", "1199010100100030000000001"),
        (
            "경기도가상군가상읍아자차로103-2",
            "4199025000100020000000001",
        ),
        // 지번주소
        ("서울특별시가상구가상동123-4", "1199010100100010000000001"),
        ("서울특별시가상구가상동산7", "1199010100100030000000001"),
        ("경기도가상군가상읍가상리456", "4199025000100010000000001"),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }
    let result = db.search("서울특별시가상구가나다로12");
    assert_eq!(
        result.explanation[0],
        "붙여 쓴 부분 나눔: 서울특별시가상구가나다로12 → 서울특별시 가상구 가나다로 12"
    );

    // 도로명 뒤에 붙여 쓴 지역 이름은 상세주소 자리라서 나누지 않는다.
    let result = db.search("가나다로 12 가상구가상동");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.rest, "가상구가상동");
    // 모르는 글자가 섞이면 나누지 않는다.
    let result = db.search("서울특별시어딘가가나다로12");
    assert_eq!(result.status, Status::NotFound);
    // 별칭 하나는 나눌 것이 없다.
    let result = db.search("서울 가나다로 12");
    assert!(
        !result.explanation.iter().any(|e| e.starts_with("붙여 쓴")),
        "{:?}",
        result.explanation
    );
}

#[test]
fn detail_parts_are_not_split() {
    let db = sample();
    let result = db.search("가나다로 12 101동 1203호 지하1층");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.rest, "101동 1203호 지하1층");
    assert!(
        !result.explanation.iter().any(|e| e.starts_with("붙여 쓴")),
        "{:?}",
        result.explanation
    );
}

/// 도로명주소로 찾지 못하면 지번주소로 조회한다.
#[test]
fn jibun_address_input() {
    let db = sample();
    for (input, mgmt_no) in [
        // 대표지번
        (
            "서울특별시 가상구 가상동 123-4",
            "1199010100100010000000001",
        ),
        // 관련지번도 같은 건물을 가리킨다
        ("가상동 123-5", "1199010100100010000000001"),
        // 산 지번: 띄어 쓰거나 붙여 써도 된다
        ("서울특별시 가상구 가상동 산 7", "1199010100100030000000001"),
        ("가상동 산7", "1199010100100030000000001"),
        // 법정리가 있으면 법정리 뒤의 번호
        (
            "경기도 가상군 가상읍 가상리 456",
            "4199025000100010000000001",
        ),
        ("가상리 460-1", "4199025000100020000000001"),
        // 세종시는 시군구가 없다
        ("세종특별자치시 새빛동 77", "3699010100100010000000001"),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }

    let result = db.search("서울특별시 가상구 가상동 123-4, 2층");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.rest, "2층");
    assert_eq!(result.detail.floor, Some(2));
    assert!(
        result
            .explanation
            .contains(&"도로명주소로 찾지 못해 지번으로 찾음: 가상동 123-4".to_owned()),
        "{:?}",
        result.explanation
    );
}

#[test]
fn jibun_must_match_mountain_and_region() {
    let db = sample();
    // 산 7은 있지만 대지 7은 없다.
    let result = db.search("가상동 7");
    assert_eq!(result.status, Status::NotFound);
    assert_eq!(result.code, Code::NoSuchNumber);
    assert_eq!(
        result.reason.as_deref(),
        Some("동·리 이름은 있지만 그 지번이 없습니다")
    );
    // 가상동 123-4는 가상구에 있다.
    let result = db.search("경기도 가상군 가상동 123-4");
    assert_eq!(result.status, Status::NotFound);
    assert_eq!(result.code, Code::NotInRegion);
    assert_eq!(
        result.reason.as_deref(),
        Some("지번은 있지만 적은 지역에 없습니다")
    );
}

#[test]
fn road_address_comes_first() {
    let db = sample();
    let result = db.search("가나다로 12");
    assert!(
        !result
            .explanation
            .iter()
            .any(|e| e.contains("지번으로 찾음"))
    );
}

#[test]
fn not_handled_yet() {
    let db = sample();
    // 두 글자 이상 틀린 오타
    let result = db.search("가너도로 12");
    assert_eq!(result.status, Status::NotFound);
    assert_eq!(result.reason.as_deref(), Some("도로명을 찾지 못했습니다"));
    assert_eq!(
        db.search("가나다로 3층").reason.as_deref(),
        Some("도로명 '가나다로' 바로 뒤에 건물번호가 없습니다")
    );
}

/// 상태마다 처리 코드가 결과를 어떻게 얻었는지, 무엇이 빠졌는지를 나눈다.
#[test]
fn codes_tell_how_and_why() {
    let db = sample();
    for (input, code, reason) in [
        ("가나다로 12", Code::Road, None),
        ("서울특별시 가상구 가상동 123-4", Code::Jibun, None),
        // 가나다로 12는 가상특별시에 있다.
        (
            "경기도 가나다로 12",
            Code::NotInRegion,
            Some("도로명과 건물번호는 있지만 적은 지역에 없습니다"),
        ),
        (
            "가나다로 98",
            Code::NoSuchNumber,
            Some("도로명은 있지만 그 건물번호가 없습니다"),
        ),
        // 폐지된 주소는 적재하지 않으므로 없는 건물번호다.
        ("가나다로 99", Code::NoSuchNumber, None),
        ("가나도로 12", Code::CorrectedRoad, None),
        ("하늘로 12", Code::UnknownRoad, None),
        ("가상구 하늘로12", Code::UnknownRoad, None),
        ("서울특별시 가상구 가나다로", Code::MissingNumber, None),
        (
            "서울특별시 가상구 가상동",
            Code::MissingNumber,
            Some("동·리 이름 '가상동' 바로 뒤에 지번이 없습니다"),
        ),
        (
            "서울특별시 가상구",
            Code::RegionOnly,
            Some("지역 이름 외에 도로명·지번·건물명이 없습니다"),
        ),
        ("경기도 가상군 가상읍", Code::RegionOnly, None),
        (
            "부재 시 경비실에 맡겨 주세요",
            Code::NotAddress,
            Some("주소로 읽을 수 있는 부분이 없습니다"),
        ),
        ("-", Code::NotAddress, None),
        ("010-0000-0000", Code::NotAddress, None),
        // 번호만 있으면 도로명을 잘못 적었다고 보기 어렵다.
        ("12345", Code::NotAddress, None),
        ("", Code::NotAddress, None),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, code, "{input}: {result:?}");
        assert_eq!(result.status, code.status(), "{input}");
        if let Some(reason) = reason {
            assert_eq!(result.reason.as_deref(), Some(reason), "{input}");
        }
    }

    // 1:N은 후보가 여러 지역에 걸쳤는지로 나눈다.
    assert_eq!(
        two_central_roads().search("중앙로 10").code,
        Code::MultipleRegions
    );
    assert_eq!(
        shared_jibun().search("공유동 5").code,
        Code::MultipleBuildings
    );
    let db = building_names();
    assert_eq!(db.search("가상구 별빛타워").code, Code::BuildingName);
    assert_eq!(db.search("가상구 주택").code, Code::MultipleBuildings);
}

#[test]
fn code_strings_are_unique() {
    let mut seen = std::collections::HashSet::new();
    for code in Code::ALL {
        assert!(seen.insert(code.code()), "{code:?}");
        assert!(!code.label().is_empty());
    }
}

/// 지번 하나를 건물 두 채가 함께 쓰는 가상 DB.
/// 공유동 5는 12번 건물의 대표지번이고, 10번 건물에는 관련지번이다.
fn shared_jibun() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "119903000001|공유로|Gongyu-ro|01|가상특별시|Gasang|가상구|Gasang-gu|공유동|Gongyu-dong|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "1199030100100010000000001|119903000001|01|0|10|0|09921||||0
1199030100100020000000001|119903000001|01|0|12|0|09922||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "1199030100100010000000001|1|1199030100|가상특별시|가상구|공유동||0|4|0|1
1199030100100010000000001|2|1199030100|가상특별시|가상구|공유동||0|5|0|0
1199030100100020000000001|1|1199030100|가상특별시|가상구|공유동||0|5|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db
}

#[test]
fn shared_jibun_is_ambiguous_with_owner_first() {
    let db = shared_jibun();
    let result = db.search("공유동 5");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.total, 2);
    assert_eq!(
        result.reason.as_deref(),
        Some("같은 지번에 건물이 2개 있습니다")
    );
    assert_eq!(
        result.candidates[0].mgmt_no(),
        "1199030100100020000000001",
        "대표지번인 건물이 먼저"
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "공유동 4"),
        "1199030100100010000000001"
    );
}

/// 같은 도로명이 두 지역에 있는 가상 DB.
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
fn same_road_in_two_regions_is_ambiguous() {
    let db = two_central_roads();
    let result = db.search("중앙로 10");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.total, 2);
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(
        result.reason.as_deref(),
        Some("같은 도로명·건물번호가 2곳에 있습니다")
    );
    // 후보는 시도 이름순
    assert_eq!(result.candidates[0].sido(), "가상특별시");
}

#[test]
fn region_resolves_the_ambiguity() {
    let db = two_central_roads();
    assert_eq!(
        confirmed_mgmt_no(&db, "나상시 중앙로 10"),
        "4199020100100010000000001"
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "가상특별시 중앙로 10"),
        "1199020100100010000000001"
    );
}

#[test]
fn adding_data_rebuilds_the_index() {
    let mut db = two_central_roads();
    assert_eq!(db.search("중앙로 20").status, Status::NotFound);
    db.add_text(
        "1199020100100020000000001|119902000001|01|0|20|0|09912||||0\n",
        "more.txt",
    )
    .unwrap();
    assert_eq!(db.search("중앙로 20").status, Status::Confirmed);
}

/// 시도 약칭·옛 이름을 정규화한다.
#[test]
fn sido_short_names_become_official() {
    let db = sample();
    let result = db.search("서울 가나다로 12");
    assert_eq!(result.status, Status::Confirmed);
    assert!(
        result
            .explanation
            .contains(&"시도: 서울특별시 (입력: 서울)".to_owned()),
        "{:?}",
        result.explanation
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "경기 가상군 가상읍 아자차로 101"),
        "4199025000100010000000001"
    );
    // 별칭으로 정한 시도도 걸러 내는 데 쓴다.
    assert_eq!(db.search("경기 가나다로 12").status, Status::NotFound);
}

/// 강원·전북에 같은 도로명이 있는 가상 DB. 시도명은 실제 이름, 나머지는 지어낸 이름이다.
fn two_provinces(gangwon: &str, jeonbuk: &str) -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        &format!(
            "519904000001|중앙로|Jungang-ro|01|{gangwon}|Gangwon|가상시|Gasang-si|가상동|Gasang-dong|1|101|0||||
529904000002|중앙로|Jungang-ro|01|{jeonbuk}|Jeonbuk|나상시|Nasang-si|나상동|Nasang-dong|1|101|0||||
"
        ),
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "5199040100100010000000001|519904000001|01|0|10|0|29911||||0
5299040100100010000000001|529904000002|01|0|10|0|59911||||0
",
        "address.txt",
    )
    .unwrap();
    db
}

#[test]
fn old_and_short_sido_names_resolve_ambiguity() {
    let db = two_provinces("강원특별자치도", "전북특별자치도");
    assert_eq!(db.search("중앙로 10").status, Status::Ambiguous);
    for (input, mgmt_no) in [
        ("강원특별자치도 중앙로 10", "5199040100100010000000001"),
        ("강원도 중앙로 10", "5199040100100010000000001"),
        ("강원 중앙로 10", "5199040100100010000000001"),
        ("전라북도 중앙로 10", "5299040100100010000000001"),
        ("전북 중앙로 10", "5299040100100010000000001"),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }
    // `광주`가 가리킬 시도(전남광주통합특별시·경기도)가 이 DB에 없어서 모르는 부분이 된다.
    let result = db.search("광주 중앙로 10");
    assert_eq!(result.status, Status::Ambiguous);
    assert!(
        result
            .explanation
            .contains(&"모르는 부분 무시: 광주".to_owned())
    );
}

#[test]
fn aliases_follow_the_loaded_db() {
    // 개편 전 주소DB라면 약칭은 옛 시도명으로 바뀐다.
    let db = two_provinces("강원도", "전라북도");
    assert_eq!(
        confirmed_mgmt_no(&db, "강원 중앙로 10"),
        "5199040100100010000000001"
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "강원도 중앙로 10"),
        "5199040100100010000000001"
    );
    // 이 DB에 없는 새 이름은 바꿀 곳이 없어서 모르는 부분이 된다.
    assert_eq!(
        db.search("강원특별자치도 중앙로 10").status,
        Status::Ambiguous
    );
}

/// 통합·분리된 지역마다 `중앙로 10`이 있는 가상 DB. 시도·시군구명은 실제 이름, 도로와 번호는 지어낸 것이다.
fn merged_regions(gwangju: &str, jeonnam: &str) -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        &format!(
            "122109000001|중앙로|Jungang-ro|01|{gwangju}|A|동구|A|가상동|A|1|101|0||||
121109000002|중앙로|Jungang-ro|01|{jeonnam}|A|목포시|A|나상동|A|1|101|0||||
416109000003|중앙로|Jungang-ro|01|경기도|A|광주시|A|다상동|A|1|101|0||||
281259000004|중앙로|Jungang-ro|01|인천광역시|A|제물포구|A|라상동|A|1|101|0||||
111409000005|중앙로|Jungang-ro|01|서울특별시|A|중구|A|마상동|A|1|101|0||||
282759000006|중앙로|Jungang-ro|01|인천광역시|A|서해구|A|바상동|A|1|101|0||||
"
        ),
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "2921010100100010000000001|122109000001|01|0|10|0|69911||||0
4611010100100010000000002|121109000002|01|0|10|0|58911||||0
4161010100100010000000003|416109000003|01|0|10|0|12711||||0
2811010100100010000000004|281259000004|01|0|10|0|22311||||0
1114010100100010000000005|111409000005|01|0|10|0|04511||||0
2826010100100010000000006|282759000006|01|0|10|0|22711||||0
",
        "address.txt",
    )
    .unwrap();
    db
}

const GWANGJU_DONGGU: &str = "2921010100100010000000001";
const MOKPO: &str = "4611010100100010000000002";
const GYEONGGI_GWANGJU: &str = "4161010100100010000000003";
const JEMULPO: &str = "2811010100100010000000004";
const SEOUL_JUNGGU: &str = "1114010100100010000000005";
const SEOHAE: &str = "2826010100100010000000006";

fn candidates(db: &AddressDb, input: &str) -> Vec<String> {
    db.search(input)
        .candidates
        .iter()
        .map(|e| e.mgmt_no())
        .collect()
}

/// 통합된 시도의 옛 이름은 기존 소속 구역만 가리킨다.
#[test]
fn old_names_of_a_merged_sido_cover_only_their_part() {
    let db = merged_regions("전남광주통합특별시", "전남광주통합특별시");
    assert_eq!(db.search("중앙로 10").total, 6);
    assert_eq!(
        confirmed_mgmt_no(&db, "광주광역시 중앙로 10"),
        GWANGJU_DONGGU
    );
    assert_eq!(confirmed_mgmt_no(&db, "전라남도 중앙로 10"), MOKPO);
    assert_eq!(confirmed_mgmt_no(&db, "전남 중앙로 10"), MOKPO);
    // 통합특별시의 약칭은 전체를 가리킨다.
    let mut whole = candidates(&db, "광주특별시 중앙로 10");
    whole.sort();
    assert_eq!(whole, [GWANGJU_DONGGU, MOKPO]);
    // 옛 이름과 맞지 않는 시군구를 함께 적으면 없다.
    assert_eq!(
        db.search("광주광역시 목포시 중앙로 10").status,
        Status::NotFound
    );

    let result = db.search("광주광역시 중앙로 10");
    assert!(
        result.explanation.contains(
            &"지역: 전남광주통합특별시 동구·서구·남구·북구·광산구 (입력: 광주광역시)".to_owned()
        ),
        "{:?}",
        result.explanation
    );
    let result = db.search("전라남도 중앙로 10");
    assert!(
        result
            .explanation
            .contains(&"지역: 전남광주통합특별시 시군구 22곳 (입력: 전라남도)".to_owned()),
        "{:?}",
        result.explanation
    );
}

/// `광주` 단독 입력은 옛 광주광역시와 경기도 광주시를 함께 조회한다.
#[test]
fn gwangju_alone_may_be_either_gwangju() {
    let db = merged_regions("전남광주통합특별시", "전남광주통합특별시");
    let result = db.search("광주 중앙로 10");
    assert_eq!(result.status, Status::Ambiguous);
    let mut found = candidates(&db, "광주 중앙로 10");
    found.sort();
    assert_eq!(found, [GWANGJU_DONGGU, GYEONGGI_GWANGJU]);
    // 앞에 적은 시도 안으로 좁힌다.
    assert_eq!(
        confirmed_mgmt_no(&db, "경기 광주 중앙로 10"),
        GYEONGGI_GWANGJU
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "경기도 광주 중앙로 10"),
        GYEONGGI_GWANGJU
    );
    let result = db.search("경기 광주 중앙로 10");
    assert!(
        result
            .explanation
            .contains(&"지역: 경기도 광주시 (입력: 광주)".to_owned()),
        "{:?}",
        result.explanation
    );
    // 시군구를 적으면 그쪽으로 정해진다.
    assert_eq!(
        confirmed_mgmt_no(&db, "광주 동구 중앙로 10"),
        GWANGJU_DONGGU
    );
    assert_eq!(confirmed_mgmt_no(&db, "광주시 중앙로 10"), GYEONGGI_GWANGJU);
    // `광주`는 광주시의 약칭이기도 하지만, 뒤에 시군구명이 오면 시도 자리의 별칭으로 읽는다.
    let result = db.search("광주 광주시 중앙로 10");
    assert_eq!(result.best().unwrap().mgmt_no(), GYEONGGI_GWANGJU);
    assert!(
        has_line(&result, "시군구: 광주시")
            && result.explanation.iter().any(|e| e.starts_with("지역:")),
        "{:?}",
        result.explanation
    );
}

/// 개편 전 주소DB에서는 옛 시도명이 그대로 시도명으로 동작한다.
#[test]
fn merged_sido_aliases_follow_the_loaded_db() {
    let db = merged_regions("광주광역시", "전라남도");
    assert_eq!(
        confirmed_mgmt_no(&db, "광주광역시 중앙로 10"),
        GWANGJU_DONGGU
    );
    assert_eq!(confirmed_mgmt_no(&db, "전남 중앙로 10"), MOKPO);
    let mut found = candidates(&db, "광주 중앙로 10");
    found.sort();
    assert_eq!(found, [GWANGJU_DONGGU, GYEONGGI_GWANGJU]);
}

/// 인천 옛 구 이름은 승계된 현재 구와 타 시도의 동명 구를 함께 조회한다.
#[test]
fn incheon_old_gu_names() {
    let db = merged_regions("전남광주통합특별시", "전남광주통합특별시");
    assert_eq!(confirmed_mgmt_no(&db, "인천광역시 중구 중앙로 10"), JEMULPO);
    assert_eq!(confirmed_mgmt_no(&db, "인천 동구 중앙로 10"), JEMULPO);
    assert_eq!(confirmed_mgmt_no(&db, "인천 서구 중앙로 10"), SEOHAE);
    assert_eq!(confirmed_mgmt_no(&db, "서울 중구 중앙로 10"), SEOUL_JUNGGU);
    // 시도 없이 적으면 서울 중구와 옛 인천 중구가 모두 후보다.
    let mut found = candidates(&db, "중구 중앙로 10");
    found.sort();
    assert_eq!(found, [SEOUL_JUNGGU, JEMULPO]);

    let result = db.search("인천광역시 중구 중앙로 10");
    assert!(
        result
            .explanation
            .contains(&"옛 시군구명으로 봄: 중구 → 인천광역시 제물포구·영종구".to_owned()),
        "{:?}",
        result.explanation
    );
    // 지금 이름으로 찾았으면 옛 이름 설명을 붙이지 않는다.
    let result = db.search("서울 중구 중앙로 10");
    assert!(
        !result
            .explanation
            .iter()
            .any(|line| line.starts_with("옛 시군구명")),
        "{:?}",
        result.explanation
    );
}

/// 행정동과 법정동이 엇갈리는 가상 DB.
///
/// - 행정동 가람동은 법정동 가람동과 나래동을 함께 맡는다. 가람동 5와 나래동 5가 모두 있다.
/// - 행정동 다솜1동은 법정동 다솜동을 맡는다 (행정동에만 있는 이름).
/// - 이음로 7이 가상구 이음동(행정동 이음1동)과 나상구 새말동에 하나씩 있다.
fn admin_dongs() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119904000001|가람로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
119904000002|나래로|A|01|가상특별시|A|가상구|A|나래동|A|1|101|0||||
119904000003|다솜로|A|01|가상특별시|A|가상구|A|다솜동|A|1|101|0||||
119904000004|이음로|A|01|가상특별시|A|가상구|A|이음동|A|1|101|0||||
119914000005|이음로|A|01|가상특별시|A|나상구|A|새말동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199040100100050000000001|119904000001|01|0|10|0|09941||||0
1199040200100050000000001|119904000002|01|0|20|0|09942||||0
1199040200100080000000001|119904000002|01|0|22|0|09943||||0
1199040300100120000000001|119904000003|01|0|30|0|09944||||0
1199040400100070000000001|119904000004|01|0|7|0|09945||||0
1199140100100070000000001|119914000005|01|0|7|0|09946||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199040100100050000000001|1|1199040100|가상특별시|가상구|가람동||0|5|0|1
1199040200100050000000001|1|1199040200|가상특별시|가상구|나래동||0|5|0|1
1199040200100080000000001|1|1199040200|가상특별시|가상구|나래동||0|8|0|1
1199040300100120000000001|1|1199040300|가상특별시|가상구|다솜동||0|12|0|1
1199040400100070000000001|1|1199040400|가상특별시|가상구|이음동||0|7|0|1
1199140100100070000000001|1|1199140100|가상특별시|나상구|새말동||0|7|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199040100100050000000001|1199051100|가람동|09941|||||0
1199040200100050000000001|1199051100|가람동|09942|||||0
1199040200100080000000001|1199051100|가람동|09943|||||0
1199040300100120000000001|1199051200|다솜1동|09944|||||0
1199040400100070000000001|1199051300|이음1동|09945|||||0
1199140100100070000000001|1199151100|새말동|09946|||||0
",
        "extra.txt",
    )
    .unwrap();
    db
}

const GARAM_5: &str = "1199040100100050000000001";
const NARAE_5: &str = "1199040200100050000000001";
const NARAE_8: &str = "1199040200100080000000001";
const DASOM_12: &str = "1199040300100120000000001";
const IEUM_7: &str = "1199040400100070000000001";
const SAEMAL_7: &str = "1199140100100070000000001";

fn has_line(result: &barojuso_core::MatchResult<'_>, line: &str) -> bool {
    result.explanation.iter().any(|e| e == line)
}

/// 지번주소의 동 이름을 법정동·행정동 양쪽으로 조회한다.
#[test]
fn admin_dong_in_a_jibun_address() {
    let db = admin_dongs();

    // 행정동에만 있는 이름
    let result = db.search("가상특별시 가상구 다솜1동 12");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), DASOM_12);
    assert!(
        has_line(&result, "행정동으로 읽음: 다솜1동 → 법정동 다솜동"),
        "{:?}",
        result.explanation
    );

    // 법정동 가람동에는 8이 없고, 행정동 가람동 안의 나래동에 있다.
    let result = db.search("가람동 8");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), NARAE_8);
    assert!(has_line(&result, "행정동으로 읽음: 가람동 → 법정동 나래동"));

    // 두 읽기가 다른 건물을 가리키면 모호. 공식 표기인 법정동 쪽이 앞이다.
    let result = db.search("가람동 5");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(candidates(&db, "가람동 5"), [GARAM_5, NARAE_5]);
    assert_eq!(
        result.reason.as_deref(),
        Some("법정동으로 읽은 건물과 행정동으로 읽은 건물이 모두 있습니다 (2곳)")
    );
    assert!(has_line(
        &result,
        "행정동으로도 읽음: 가람동 → 법정동 나래동"
    ));

    // 행정동 이름이 아닌 법정동은 그대로
    assert_eq!(confirmed_mgmt_no(&db, "나래동 5"), NARAE_5);
    // 지역이 맞지 않으면 행정동으로도 찾지 않는다.
    assert_eq!(db.search("나상구 다솜1동 12").status, Status::NotFound);
}

/// 도로명 앞의 동 이름으로 후보를 필터링하고, 맞는 후보가 없으면 무시한다.
#[test]
fn dong_name_narrows_a_road_address() {
    let db = admin_dongs();
    assert_eq!(candidates(&db, "가상특별시 이음로 7"), [IEUM_7, SAEMAL_7]);

    let result = db.search("가상특별시 이음1동 이음로 7");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), IEUM_7);
    assert!(
        has_line(&result, "행정동: 이음1동 → 법정동 이음동"),
        "{:?}",
        result.explanation
    );

    let result = db.search("새말동 이음로 7");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), SAEMAL_7);
    assert!(has_line(&result, "법정동: 새말동"));

    // 가람동은 있는 이름이지만 이음로 7의 동이 아니다.
    let result = db.search("가람동 이음로 7");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.total, 2);
    assert!(has_line(&result, "후보와 맞지 않아 무시한 동 이름: 가람동"));
}

/// 시군구 약칭과 일반구가 있는 시를 확인하는 가상 DB. `한빛로 10`이 시군구 네 곳에 있다.
///
/// - 다솜시는 일반구(이음구·새말구)가 있는 시다. 가상특별시에도 새말구가 있다 (`누리로 1`만 있다).
/// - 새동군의 약칭 `새동`은 나래구의 법정동 이름이기도 하다. `한빛로 20`이 두 곳에 하나씩 있다.
fn short_sigungus() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119905000001|한빛로|A|01|가상특별시|A|가람구|A|가람동|A|1|101|0||||
119915000002|한빛로|A|01|가상특별시|A|나래구|A|나래동|A|1|101|0||||
119915000002|한빛로|A|02|가상특별시|A|나래구|A|새동|A|1|102|0||||
419905000003|한빛로|A|01|나상도|A|다솜시 이음구|A|이음동|A|1|101|0||||
419915000004|한빛로|A|01|나상도|A|다솜시 새말구|A|새말동|A|1|101|0||||
439905000005|한빛로|A|01|나상도|A|새동군|A|새동읍|A|0|250|0||||
119925000006|누리로|A|01|가상특별시|A|새말구|A|누리동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199050100100100000000001|119905000001|01|0|10|0|09951||||0
1199150100100100000000001|119915000002|01|0|10|0|09952||||0
1199150200100200000000001|119915000002|02|0|20|0|09953||||0
4199050100100100000000001|419905000003|01|0|10|0|19951||||0
4199150100100100000000001|419915000004|01|0|10|0|19952||||0
4399025000100200000000001|439905000005|01|0|20|0|19953||||0
1199250100100010000000001|119925000006|01|0|1|0|09954||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199150200100200000000001|1|1199150200|가상특별시|나래구|새동||0|20|0|1
4399025000100200000000001|1|4399025021|나상도|새동군|새동읍|새동리|0|20|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db
}

const GARAM_GU_10: &str = "1199050100100100000000001";
const NARAE_GU_10: &str = "1199150100100100000000001";
const SAEDONG_20: &str = "1199150200100200000000001";
const IEUM_GU_10: &str = "4199050100100100000000001";
const SAEMAL_GU_10: &str = "4199150100100100000000001";
const SAEDONG_GUN_20: &str = "4399025000100200000000001";

fn sorted_candidates(db: &AddressDb, input: &str) -> Vec<String> {
    let mut found = candidates(db, input);
    found.sort();
    found
}

/// 시군구 약칭(끝의 시·군·구를 뗀 이름)과 일반구가 있는 시의 시·구 이름을 시군구로 읽는다.
#[test]
fn short_sigungu_names() {
    let db = short_sigungus();
    assert_eq!(db.search("한빛로 10").total, 4);
    for (input, mgmt_no) in [
        ("가람 한빛로 10", GARAM_GU_10),
        ("가상특별시 나래 한빛로 10", NARAE_GU_10),
        // 일반구가 있는 시는 시 이름을 줄이거나, 구 이름만 적어도 된다.
        ("다솜 이음구 한빛로 10", IEUM_GU_10),
        ("다솜시 이음구 한빛로 10", IEUM_GU_10),
        ("다솜시 이음 한빛로 10", IEUM_GU_10),
        ("이음구 한빛로 10", IEUM_GU_10),
        ("새말 한빛로 10", SAEMAL_GU_10),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }
    // 시 이름만 적으면 그 시의 구가 모두 후보다.
    for input in ["다솜 한빛로 10", "다솜시 한빛로 10"] {
        assert_eq!(
            sorted_candidates(&db, input),
            [IEUM_GU_10, SAEMAL_GU_10],
            "{input}"
        );
    }
    // 설명에는 후보가 있는 시군구만 적는다.
    let result = db.search("가상특별시 다솜 한빛로 10");
    assert_eq!(result.status, Status::NotFound);
    assert!(
        has_line(&result, "시군구: 다솜시 새말구, 다솜시 이음구 (입력: 다솜)"),
        "{:?}",
        result.explanation
    );
    let result = db.search("이음 한빛로 10");
    assert!(
        has_line(&result, "시군구: 다솜시 이음구 (입력: 이음)"),
        "{:?}",
        result.explanation
    );
    let result = db.search("가람 한빛로 10");
    assert!(
        has_line(&result, "시군구: 가람구 (입력: 가람)"),
        "{:?}",
        result.explanation
    );
    let result = db.search("다솜 이음구 한빛로 10");
    assert!(
        has_line(&result, "시군구: 다솜시 이음구 (입력: 다솜 이음구)"),
        "{:?}",
        result.explanation
    );
    // 시군구명이 그대로 다른 시의 구 이름이기도 하면, 후보가 있는 쪽을 적는다.
    let result = db.search("새말구 한빛로 10");
    assert_eq!(result.best().unwrap().mgmt_no(), SAEMAL_GU_10);
    assert!(
        has_line(&result, "시군구: 다솜시 새말구 (입력: 새말구)"),
        "{:?}",
        result.explanation
    );
    let result = db.search("가상특별시 새말구 한빛로 10");
    assert_eq!(result.status, Status::NotFound);
    assert!(
        has_line(&result, "시군구: 새말구"),
        "{:?}",
        result.explanation
    );
    // 약칭도 시군구명처럼 지역 조건이다.
    assert_eq!(db.search("가람 한빛로 20").status, Status::NotFound);
    // 붙여 쓴 입력에서도 읽는다.
    assert_eq!(
        confirmed_mgmt_no(&db, "나상도다솜시이음구한빛로10"),
        IEUM_GU_10
    );
    assert_eq!(confirmed_mgmt_no(&db, "다솜이음구한빛로10"), IEUM_GU_10);
}

/// 동 이름이기도 한 시군구 약칭은 두 가지로 읽고, 둘 다 맞으면 모호로 돌려준다.
#[test]
fn short_sigungu_that_is_also_a_dong() {
    let db = short_sigungus();
    let result = db.search("새동 한빛로 20");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(
        sorted_candidates(&db, "새동 한빛로 20"),
        [SAEDONG_20, SAEDONG_GUN_20]
    );
    assert!(
        has_line(&result, "법정동·시군구: 새동"),
        "{:?}",
        result.explanation
    );

    let result = db.search("나상도 새동 한빛로 20");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), SAEDONG_GUN_20);
    assert!(
        has_line(&result, "시군구: 새동군 (입력: 새동)"),
        "{:?}",
        result.explanation
    );
    let result = db.search("가상특별시 새동 한빛로 20");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), SAEDONG_20);
    assert!(has_line(&result, "법정동: 새동"));

    // 지번주소 앞에서도 시군구로 읽을 수 있다.
    let result = db.search("새동 새동리 20");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), SAEDONG_GUN_20);
    assert!(
        has_line(&result, "법정읍면동: 새동 (시군구 약칭으로 읽으면 새동군)"),
        "{:?}",
        result.explanation
    );
}

/// 건물명으로 찾는 가상 DB. 가상구에 별빛동·은하동, 나상구에 나상동이 있다.
///
/// - 별빛동 5: 별빛타워(대표지번)와 별빛상가(관련지번)가 함께 쓴다. 별빛상가의 건축물대장 건물명은 은하빌딩이다.
/// - 누리로 7: 가상구(누리센터)와 나상구(누리마트)에 모두 있다.
/// - 은하로: 같은 이름 `주택` 두 채, 괄호·쉼표가 들어간 이름, 도로명과 같은 이름 `은하로`가 있다.
/// - 경로당: 가상구 별빛동에는 `경로당`, 나상구에는 `별빛동 경로당`이 있다.
fn building_names() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119906000001|별빛로|A|01|가상특별시|A|가상구|A|별빛동|A|1|101|0||||
119906000002|은하로|A|01|가상특별시|A|가상구|A|은하동|A|1|101|0||||
119906000003|누리로|A|01|가상특별시|A|가상구|A|은하동|A|1|101|0||||
119916000004|누리로|A|01|가상특별시|A|나상구|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199060100100050000000001|119906000001|01|0|10|0|09961||||0
1199060100100060000000001|119906000001|01|0|12|0|09961||||0
1199060100100070000000001|119906000001|01|0|14|0|09961||||0
1199060200100010000000001|119906000002|01|0|1|0|09962||||0
1199060200100020000000001|119906000002|01|0|2|0|09962||||0
1199060200100030000000001|119906000002|01|0|3|0|09962||||0
1199060200100040000000001|119906000002|01|0|4|0|09962||||0
1199060200100050000000001|119906000002|01|0|5|0|09962||||0
1199060200100060000000001|119906000002|01|0|6|0|09962||||0
1199060200100070000000001|119906000003|01|0|7|0|09962||||0
1199160100100070000000001|119916000004|01|0|7|0|09963||||0
1199160100100080000000001|119916000004|01|0|8|0|09963||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199060100100050000000001|1|1199060100|가상특별시|가상구|별빛동||0|5|0|1
1199060100100060000000001|1|1199060100|가상특별시|가상구|별빛동||0|6|0|1
1199060100100060000000001|2|1199060100|가상특별시|가상구|별빛동||0|5|0|0
1199060100100070000000001|1|1199060100|가상특별시|가상구|별빛동||0|7|0|1
1199060200100010000000001|1|1199060200|가상특별시|가상구|은하동||0|1|0|1
1199060200100020000000001|1|1199060200|가상특별시|가상구|은하동||0|2|0|1
1199060200100030000000001|1|1199060200|가상특별시|가상구|은하동||0|3|0|1
1199060200100040000000001|1|1199060200|가상특별시|가상구|은하동||0|4|0|1
1199060200100050000000001|1|1199060200|가상특별시|가상구|은하동||0|5|0|1
1199060200100060000000001|1|1199060200|가상특별시|가상구|은하동||0|6|0|1
1199060200100070000000001|1|1199060200|가상특별시|가상구|은하동||0|7|0|1
1199160100100070000000001|1|1199160100|가상특별시|나상구|나상동||0|7|0|1
1199160100100080000000001|1|1199160100|가상특별시|나상구|나상동||0|8|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199060100100050000000001|1199061100|별빛동|09961|||별빛타워|별빛타워|0
1199060100100060000000001|1199061100|별빛동|09961|||은하빌딩|별빛상가|0
1199060100100070000000001|1199061100|별빛동|09961||||경로당|0
1199060200100010000000001|1199062100|은하동|09962||||주택|0
1199060200100020000000001|1199062100|은하동|09962||||주택|0
1199060200100030000000001|1199062100|은하동|09962||||새벽빌딩(본관)|0
1199060200100040000000001|1199062100|은하동|09962||||해돋이빌딩|0
1199060200100050000000001|1199062100|은하동|09962||||해돋이빌딩,달빛상회|0
1199060200100060000000001|1199062100|은하동|09962||||은하로|0
1199060200100070000000001|1199062100|은하동|09962||||누리센터|0
1199160100100070000000001|1199161100|나상동|09963||||누리마트|0
1199160100100080000000001|1199161100|나상동|09963||||별빛동 경로당|0
",
        "extra.txt",
    )
    .unwrap();
    db
}

const TOWER: &str = "1199060100100050000000001";
const SHOPS: &str = "1199060100100060000000001";
const SENIOR_CENTER: &str = "1199060100100070000000001";
const HOUSE_1: &str = "1199060200100010000000001";
const HOUSE_2: &str = "1199060200100020000000001";
const DAWN: &str = "1199060200100030000000001";
const SUNRISE: &str = "1199060200100040000000001";
const SUNRISE_MOON: &str = "1199060200100050000000001";
const NURI_MART: &str = "1199160100100070000000001";

#[test]
fn building_name_registry() {
    let db = building_names();
    let name = |mgmt_no: &str| {
        let e = db.get(mgmt_no).unwrap();
        (e.building_name(), e.building_name_registry())
    };
    assert_eq!(name(TOWER), ("별빛타워", "별빛타워"));
    assert_eq!(name(SHOPS), ("별빛상가", "은하빌딩"));
    assert_eq!(name(HOUSE_1), ("주택", ""));
}

/// 도로명·건물번호나 지번의 후보가 여럿이면 뒤에 적힌 건물명으로 좁힌다.
#[test]
fn building_name_narrows_candidates() {
    let db = building_names();
    assert_eq!(db.search("별빛동 5").total, 2);
    assert_eq!(db.search("누리로 7").total, 2);
    for (input, mgmt_no) in [
        ("별빛동 5 별빛타워", TOWER),
        ("가상구 별빛동 5 별빛 타워", TOWER),
        ("별빛동 5 별빛상가", SHOPS),
        // 건축물대장 건물명
        ("별빛동 5 은하빌딩", SHOPS),
        // 괄호 안에 적은 건물명
        ("별빛동 5 (별빛상가)", SHOPS),
        // 같은 도로명·건물번호가 두 시군구에 있다.
        ("가상특별시 누리로 7 누리마트", NURI_MART),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }
    let result = db.search("별빛동 5 별빛타워 3층");
    assert!(
        has_line(&result, "건물명으로 좁힘: 별빛타워 (2곳 → 1곳)"),
        "{:?}",
        result.explanation
    );
    assert_eq!(result.detail.floor, Some(3));
    assert_eq!(result.detail.building_name.as_deref(), Some("별빛타워"));
    // 건축물대장 건물명도 상세주소의 건물명으로 읽는다.
    let result = db.search("별빛로 12 은하빌딩 2층");
    assert_eq!(result.detail.building_name.as_deref(), Some("은하빌딩"));
    assert_eq!(result.detail.floor, Some(2));
    // 후보의 건물명이 아니면 좁히지 않는다.
    let result = db.search("별빛동 5 모르는빌딩");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.total, 2);
}

/// 도로명·지번 없이 지역과 건물명만 적은 입력.
#[test]
fn building_name_without_road_or_jibun() {
    let db = building_names();
    for (input, mgmt_no) in [
        ("가상특별시 가상구 별빛타워", TOWER),
        ("가상구 별빛 타워", TOWER),
        ("가상특별시 별빛타워 3층", TOWER),
        // 건축물대장 건물명
        ("가상구 은하빌딩", SHOPS),
        // 괄호는 떼고 비교한다.
        ("가상구 새벽빌딩(본관)", DAWN),
        // 쉼표는 띄어 쓴 것과 같다. 앞부분만 같은 `해돋이빌딩`으로 읽지 않는다.
        ("가상구 해돋이빌딩,달빛상회", SUNRISE_MOON),
        ("가상구 해돋이빌딩", SUNRISE),
        // `별빛동 경로당`은 나상구에만 있으므로, 별빛동을 동 이름으로 두고 `경로당`을 찾는다.
        ("가상구 별빛동 경로당", SENIOR_CENTER),
    ] {
        assert_eq!(confirmed_mgmt_no(&db, input), mgmt_no, "{input}");
    }
    let result = db.search("가상특별시 별빛타워 3층");
    assert!(
        has_line(&result, "도로명·지번이 없어 건물명으로 찾음: 별빛타워"),
        "{:?}",
        result.explanation
    );
    assert_eq!(result.detail.floor, Some(3));

    let result = db.search("가상구 주택");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(sorted_candidates(&db, "가상구 주택"), [HOUSE_1, HOUSE_2]);
    assert_eq!(
        result.reason.as_deref(),
        Some("같은 건물명이 2곳에 있습니다")
    );

    let result = db.search("나상구 별빛타워");
    assert_eq!(result.status, Status::NotFound);
    assert_eq!(result.code, Code::NotInRegion);
    assert_eq!(
        result.reason.as_deref(),
        Some("건물명은 있지만 적은 지역에 없습니다")
    );
}

/// 건물명으로 읽지 않는 입력.
#[test]
fn building_name_is_not_guessed() {
    let db = building_names();
    for (input, code, reason) in [
        // 지역이 없으면 찾지 않는다.
        (
            "별빛타워",
            Code::MissingRegion,
            "건물명은 있지만 지역이 없어 찾지 않았습니다",
        ),
        // 주소 낱말(여기서는 도로명)은 건물명으로 읽지 않는다. 은하로 6의 건물명이 `은하로`다.
        (
            "가상특별시 은하로",
            Code::MissingNumber,
            "도로명 '은하로' 바로 뒤에 건물번호가 없습니다",
        ),
        // 바로 뒤에 번호가 오면 도로명을 잘못 적은 것일 수 있다.
        (
            "가상구 별빛타워 10",
            Code::UnknownRoad,
            "도로명을 찾지 못했습니다",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.status, Status::NotFound, "{input}: {result:?}");
        assert_eq!(result.code, code, "{input}");
        assert_eq!(result.reason.as_deref(), Some(reason), "{input}");
    }
}

/// `번지` 표기를 시험하는 가상 DB.
///
/// - 번지동 7(번지로 1)과 7-6(번지로 2)이 모두 있다. 8-3(번지로 3)은 8이 없고, 9(번지로 4)는 9-2가 없다.
/// - 번지로 1의 시군구 건물명은 `1번지`다.
/// - `세종로`는 가상구의 법정동이자 나상시의 도로명이다. 세종로 77-6은 두 곳에 모두 있다.
fn beonji() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119907000001|번지로|A|01|가상특별시|A|가상구|A|번지동|A|1|101|0||||
119907000002|종로길|A|01|가상특별시|A|가상구|A|세종로|A|1|101|0||||
419907000003|세종로|A|01|나상도|A|나상시|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199070100100070000000001|119907000001|01|0|1|0|09971||||0
1199070100100070006000001|119907000001|01|0|2|0|09971||||0
1199070100100080003000001|119907000001|01|0|3|0|09971||||0
1199070100100090000000001|119907000001|01|0|4|0|09971||||0
1199070200100770006000001|119907000002|01|0|5|0|09972||||0
4199070100100010000000001|419907000003|01|0|77|6|49971||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199070100100070000000001|1|1199070100|가상특별시|가상구|번지동||0|7|0|1
1199070100100070006000001|1|1199070100|가상특별시|가상구|번지동||0|7|6|1
1199070100100080003000001|1|1199070100|가상특별시|가상구|번지동||0|8|3|1
1199070100100090000000001|1|1199070100|가상특별시|가상구|번지동||0|9|0|1
1199070200100770006000001|1|1199070200|가상특별시|가상구|세종로||0|77|6|1
4199070100100010000000001|1|4199070100|나상도|나상시|나상동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "1199070100100070000000001|1199071100|번지동|09971||||1번지|0\n",
        "extra.txt",
    )
    .unwrap();
    db
}

const BEONJI_7: &str = "1199070100100070000000001";
const BEONJI_7_6: &str = "1199070100100070006000001";
const BEONJI_8_3: &str = "1199070100100080003000001";
const BEONJI_9: &str = "1199070100100090000000001";
const SEJONG_DONG: &str = "1199070200100770006000001";
const SEJONG_ROAD: &str = "4199070100100010000000001";

#[test]
fn beonji_after_jibun() {
    let db = beonji();
    for input in [
        "번지동 7-6번지",
        "번지동 7-6 번지",
        "번지동7-6번지",
        "가상특별시가상구번지동7-6번지",
        "가상구 번지동 7-6번지, 3층",
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::Jibun, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), BEONJI_7_6, "{input}");
    }
    assert_eq!(
        db.search("가상구 번지동 7-6번지, 3층").detail.floor,
        Some(3)
    );
    // 부번이 있으면 뒤의 호는 호수다.
    let result = db.search("번지동 7-6번지 2호");
    assert_eq!(result.best().unwrap().mgmt_no(), BEONJI_7_6);
    assert_eq!(result.detail.ho.as_deref(), Some("2"));
    assert_eq!(db.search("번지동 10번지").code, Code::NoSuchNumber);
}

/// `7번지 6호`의 호는 부번(지번 7-6)으로도 호수(7번지의 6호)로도 읽을 수 있다.
#[test]
fn beonji_ho_is_read_both_ways() {
    let db = beonji();
    // 8번지는 없고 8-3만 있다.
    let result = db.search("번지동 8번지 3호");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), BEONJI_8_3);
    assert!(
        has_line(&result, "호를 부번으로 읽음: 8번지 3호 → 8-3"),
        "{:?}",
        result.explanation
    );
    assert_eq!(result.detail.ho, None);
    // 9-2는 없으므로 2호는 호수다.
    let result = db.search("번지동 9번지 2호");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(result.best().unwrap().mgmt_no(), BEONJI_9);
    assert_eq!(result.detail.ho.as_deref(), Some("2"));
    // 둘 다 있으면 고르지 않는다. 부번으로 읽은 후보가 앞이다.
    let result = db.search("번지동 7번지 6호");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.code, Code::MultipleBuildings);
    let candidates: Vec<String> = result.candidates.iter().map(|e| e.mgmt_no()).collect();
    assert_eq!(candidates, [BEONJI_7_6, BEONJI_7]);
    assert_eq!(
        result.reason.as_deref(),
        Some("호를 부번으로 읽은 건물과 호수로 읽은 건물이 모두 있습니다 (2곳)")
    );
    assert!(
        has_line(&result, "두 가지로 읽음: 7번지 6호 → 지번 7-6, 7번지의 6호"),
        "{:?}",
        result.explanation
    );
}

/// 도로명주소에는 `번지`를 쓰지 않지만, 건물번호 뒤에 붙여 써도 읽는다.
#[test]
fn beonji_after_road_number() {
    let db = beonji();
    for input in [
        "번지로 2번지",
        "번지로 2 번지",
        "번지로2번지",
        "가상구 번지로 2번지 3층",
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::Road, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), BEONJI_7_6, "{input}");
        assert!(
            has_line(
                &result,
                "건물번호 뒤 `번지` 무시 (도로명주소에는 쓰지 않음)"
            ),
            "{input}: {:?}",
            result.explanation
        );
    }
    // `세종로`는 도로명이자 동 이름이다. `번지`가 붙으면 지번으로만 읽는다.
    assert_eq!(confirmed_mgmt_no(&db, "세종로 77-6번지"), SEJONG_DONG);
    // 없으면 두 가지로 읽고, 두 건물이 다르면 지역으로 가른다.
    let result = db.search("세종로 77-6");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.code, Code::MultipleRegions);
    assert_eq!(confirmed_mgmt_no(&db, "나상시 세종로 77-6"), SEJONG_ROAD);
    assert_eq!(confirmed_mgmt_no(&db, "가상구 세종로 77-6"), SEJONG_DONG);
}

/// 숫자로만 된 건물명(`1번지`)은 건물명으로 읽지 않는다.
#[test]
fn numbers_are_not_building_names() {
    let db = beonji();
    let result = db.search("가상특별시 가상구 1번지");
    assert_eq!(result.code, Code::UnknownRoad, "{result:?}");
    // 도로명 뒤의 `1번지`는 건물번호다.
    assert_eq!(confirmed_mgmt_no(&db, "가상구 번지로 1번지"), BEONJI_7);
}

/// 건물명 앞의 도로명은 무시하지 않고 후보 조건으로 쓴다.
#[test]
fn road_before_building_name_is_a_condition() {
    let db = building_names();
    // 별빛타워는 별빛로 10에 있다.
    let result = db.search("가상구 별빛로 별빛타워");
    assert_eq!(result.code, Code::BuildingName, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), TOWER);
    assert!(
        has_line(&result, "도로명: 별빛로"),
        "{:?}",
        result.explanation
    );

    let result = db.search("가상구 은하로 별빛타워");
    assert_eq!(result.code, Code::NotInRegion, "{result:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some("건물명은 있지만 적은 지역·도로명에 없습니다")
    );
}

/// 확정하면 안 되는 입력을 가리는 가상 DB. 가상구에 단지동·남빛로(법정동), 나상구에 나상동이 있다.
///
/// - 단지동 7: 별빛아파트(대표지번)와 이름 없는 건물(관련지번)이 함께 쓴다.
/// - 단지동 9: 은하아파트(대표지번)와 `은하아파트 상가`(관련지번)가 함께 쓴다.
/// - 단지동 11: 이름 없는 건물(대표지번)과 시장빌딩(관련지번)이 함께 쓴다.
/// - 단지동 3: 가상구 푸른아파트(대표지번)와, 건축물대장 건물명이 `주공아파트`인 나상구 건물(관련지번)이 함께 쓴다.
/// - 단지동 0: 본번 0인 지번. 새빛마을의 대표지번이다.
/// - 남빛로: 단지동의 도로명이자 법정동 이름이다. 도로명 `남빛로 62`와 지번 `남빛로 62`는 다른 건물이다.
fn guarded() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119907000001|단지로|A|01|가상특별시|A|가상구|A|단지동|A|1|101|0||||
119907000002|남빛로|A|01|가상특별시|A|가상구|A|단지동|A|1|101|0||||
119907000003|다른로|A|01|가상특별시|A|가상구|A|남빛로|A|1|101|0||||
119917000004|경계로|A|01|가상특별시|A|나상구|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199070100100070000000001|119907000001|01|0|1|0|09971||||0
1199070100100080000000001|119907000001|01|0|3|0|09971||||0
1199070100100090000000001|119907000001|01|0|5|0|09971||||0
1199070100100100000000001|119907000001|01|0|7|0|09971||||0
1199070100100110000000001|119907000001|01|0|9|0|09971||||0
1199070100100120000000001|119907000001|01|0|11|0|09971||||0
1199070100100030000000001|119907000001|01|0|13|0|09971||||0
1199070100100000000000001|119907000001|01|0|15|0|09971||||0
1199070100100200000000001|119907000002|01|0|62|0|09972||||0
1199070200100620000000001|119907000003|01|0|35|0|09973||||0
1199170100100010000000001|119917000004|01|0|1|0|09974||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199070100100070000000001|1|1199070100|가상특별시|가상구|단지동||0|7|0|1
1199070100100080000000001|1|1199070100|가상특별시|가상구|단지동||0|8|0|1
1199070100100080000000001|2|1199070100|가상특별시|가상구|단지동||0|7|0|0
1199070100100090000000001|1|1199070100|가상특별시|가상구|단지동||0|9|0|1
1199070100100100000000001|1|1199070100|가상특별시|가상구|단지동||0|10|0|1
1199070100100100000000001|2|1199070100|가상특별시|가상구|단지동||0|9|0|0
1199070100100110000000001|1|1199070100|가상특별시|가상구|단지동||0|11|0|1
1199070100100120000000001|1|1199070100|가상특별시|가상구|단지동||0|12|0|1
1199070100100120000000001|2|1199070100|가상특별시|가상구|단지동||0|11|0|0
1199070100100030000000001|1|1199070100|가상특별시|가상구|단지동||0|3|0|1
1199070100100000000000001|1|1199070100|가상특별시|가상구|단지동||0|0|0|1
1199070100100200000000001|1|1199070100|가상특별시|가상구|단지동||0|20|0|1
1199070200100620000000001|1|1199070200|가상특별시|가상구|남빛로||0|62|0|1
1199170100100010000000001|1|1199170100|가상특별시|나상구|나상동||0|1|0|1
1199170100100010000000001|2|1199070100|가상특별시|가상구|단지동||0|3|0|0
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199070100100070000000001|1199071100|단지동|09971|||별빛아파트|별빛아파트|1
1199070100100080000000001|1199071100|단지동|09971|||||0
1199070100100090000000001|1199071100|단지동|09971|||은하아파트|은하아파트|1
1199070100100100000000001|1199071100|단지동|09971||||은하아파트 상가|0
1199070100100110000000001|1199071100|단지동|09971|||||0
1199070100100120000000001|1199071100|단지동|09971||||시장빌딩|0
1199070100100030000000001|1199071100|단지동|09971|||푸른아파트|푸른아파트|1
1199070100100000000000001|1199071100|단지동|09971||||새빛마을|0
1199170100100010000000001|1199171100|나상동|09974|||주공아파트|나상주공|1
",
        "extra.txt",
    )
    .unwrap();
    db
}

const STAR_APT: &str = "1199070100100070000000001";
const GALAXY_SHOPS: &str = "1199070100100100000000001";
const BLUE_APT: &str = "1199070100100030000000001";
const NEW_TOWN: &str = "1199070100100000000000001";
const NAMBIT_ROAD_62: &str = "1199070100100200000000001";
const NAMBIT_JIBUN_62: &str = "1199070200100620000000001";

fn ambiguous_because(db: &AddressDb, input: &str, line: &str) {
    let result = db.search(input);
    assert_eq!(result.status, Status::Ambiguous, "{input}: {result:?}");
    assert!(has_line(&result, line), "{input}: {:?}", result.explanation);
}

/// 지번 본번 0은 번호를 매기지 않은 자리표시자라 지번으로 읽지 않는다.
#[test]
fn jibun_main_number_zero_is_not_read() {
    let db = guarded();
    for input in ["단지동 0", "가상구 단지동 0번지", "단지동 0-0"] {
        assert_eq!(db.search(input).status, Status::NotFound, "{input}");
    }
    // 건물명이 함께 적혀 있으면 지역 + 건물명으로 찾는다.
    let result = db.search("가상구 단지동 0 새빛마을");
    assert_eq!(result.code, Code::BuildingName);
    assert_eq!(result.best().unwrap().mgmt_no(), NEW_TOWN);
}

/// 공동주택 단지 이름만으로는 그 단지의 상가 건물을 빼지 않는다.
#[test]
fn apartment_name_does_not_rule_out_its_shops() {
    let db = guarded();
    let why = "건물명으로 좁히지 않음: 별빛아파트 (공동주택 단지 안의 상가 건물일 수 있습니다)";
    ambiguous_because(&db, "단지동 7 별빛아파트 상가동 101호", why);
    ambiguous_because(&db, "단지동 7 별빛아파트 근린생활시설 2층", why);
    // 같은 지번의 이름 없는 건물은 상가동일 수 있어 상가를 가리키는 말이 없어도 빼지 않는다.
    ambiguous_because(&db, "단지동 7 별빛아파트 101동 1203호", why);
    assert_eq!(
        db.search("단지동 7 별빛아파트 101동 1203호").candidates[0].mgmt_no(),
        STAR_APT
    );
    // 이름에 단지 이름이 들어간 상가는 단지 이름만으로 가를 수 없다.
    ambiguous_because(
        &db,
        "단지동 9 은하아파트",
        "건물명으로 좁히지 않음: 은하아파트 (공동주택 단지 안의 상가 건물일 수 있습니다)",
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "단지동 9 은하아파트 상가 102호"),
        GALAXY_SHOPS
    );
}

/// 적은 지번을 대표지번으로 쓰는 건물이 이름이 없으면 건물명으로 빼지 않는다.
#[test]
fn unnamed_owner_of_the_jibun_is_kept() {
    let db = guarded();
    ambiguous_because(
        &db,
        "단지동 11 2층 시장빌딩",
        "건물명으로 좁히지 않음: 시장빌딩 (이 지번을 대표지번으로 쓰는 건물에 건물명이 없습니다)",
    );
}

/// 다른 시군구 건물이 관련지번으로 들어와도, 건물명으로 적은 지역의 건물을 밀어내지 않는다.
#[test]
fn building_name_does_not_leave_the_written_region() {
    let db = guarded();
    let result = db.search("가상구 단지동 3 주공아파트");
    assert_eq!(result.status, Status::Ambiguous);
    assert_eq!(result.code, Code::MultipleRegions);
    assert!(
        has_line(
            &result,
            "건물명으로 좁히지 않음: 주공아파트 (이름이 맞는 건물은 적은 지역 밖에 있습니다)"
        ),
        "{:?}",
        result.explanation
    );
    assert_eq!(
        confirmed_mgmt_no(&db, "가상구 단지동 3 푸른아파트"),
        BLUE_APT
    );
}

/// 동 이름이기도 한 도로명은 지번으로도 읽어, 두 읽기의 건물이 다르면 고르지 않는다.
#[test]
fn road_that_is_also_a_dong_name() {
    let db = guarded();
    let result = db.search("가상구 남빛로 62");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some("도로명주소로 읽은 건물과 지번주소로 읽은 건물이 다릅니다 (2곳)")
    );
    assert!(has_line(&result, "동 이름으로도 읽음: 지번 남빛로 62"));
    let mut found: Vec<String> = result.candidates.iter().map(|e| e.mgmt_no()).collect();
    found.sort();
    assert_eq!(found, [NAMBIT_ROAD_62, NAMBIT_JIBUN_62]);
    // 앞을 0으로 채운 번호와 `번지`는 지번 표기다.
    for input in ["가상구 남빛로 0062 1층", "가상구 남빛로 62번지"] {
        assert_eq!(confirmed_mgmt_no(&db, input), NAMBIT_JIBUN_62, "{input}");
    }
}

/// 도로명 앞에 지번도 적혀 있으면 둘이 같은 건물을 가리킬 때만 확정한다.
#[test]
fn jibun_written_before_the_road() {
    let db = guarded();
    let result = db.search("가상구 단지동 20 (1층) 남빛로 62");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.code, Code::Road);
    assert_eq!(result.best().unwrap().mgmt_no(), NAMBIT_ROAD_62);
    assert!(has_line(&result, "지번도 적혀 있음: 단지동 20"));

    let result = db.search("가상구 단지동 20 단지로 1");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some("도로명주소와 지번이 서로 다른 건물을 가리킵니다 (2곳)")
    );
    // 지번이 주소DB에 없으면 도로명으로 찾은 결과를 쓴다.
    assert_eq!(
        confirmed_mgmt_no(&db, "가상구 단지동 999 단지로 1"),
        STAR_APT
    );
}

/// 한 지번을 건물 13채가 함께 쓰는 가상 DB. 후보가 [`barojuso_core::MAX_CANDIDATES`]개를 넘는다.
///
/// - 큰동 1: 큰단지로 1(대표지번)과 큰단지로 3 ~ 23(관련지번) 12채, 나상구 먼로 1(관련지번).
/// - 큰단지로 101: 큰동 50에 있는 다른 건물.
fn big_parcel() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "119908000001|큰단지로|A|01|가상특별시|A|가상구|A|큰동|A|1|101|0||||
119918000002|먼로|A|01|가상특별시|A|나상구|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\n1199080100100010000000001|119908000001|01|0|1|0|09981||||0
1199080100100020000000001|119908000001|01|0|3|0|09981||||0
1199080100100030000000001|119908000001|01|0|5|0|09981||||0
1199080100100040000000001|119908000001|01|0|7|0|09981||||0
1199080100100050000000001|119908000001|01|0|9|0|09981||||0
1199080100100060000000001|119908000001|01|0|11|0|09981||||0
1199080100100070000000001|119908000001|01|0|13|0|09981||||0
1199080100100080000000001|119908000001|01|0|15|0|09981||||0
1199080100100090000000001|119908000001|01|0|17|0|09981||||0
1199080100100100000000001|119908000001|01|0|19|0|09981||||0
1199080100100110000000001|119908000001|01|0|21|0|09981||||0
1199080100100120000000001|119908000001|01|0|23|0|09981||||0
1199180100100130000000001|119918000002|01|0|1|0|09982||||0
1199080100100140000000001|119908000001|01|0|101|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\n1199080100100010000000001|1|1199080100|가상특별시|가상구|큰동||0|1|0|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|큰동||0|102|0|1
1199080100100020000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100030000000001|1|1199080100|가상특별시|가상구|큰동||0|103|0|1
1199080100100030000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100040000000001|1|1199080100|가상특별시|가상구|큰동||0|104|0|1
1199080100100040000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100050000000001|1|1199080100|가상특별시|가상구|큰동||0|105|0|1
1199080100100050000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100060000000001|1|1199080100|가상특별시|가상구|큰동||0|106|0|1
1199080100100060000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100070000000001|1|1199080100|가상특별시|가상구|큰동||0|107|0|1
1199080100100070000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100080000000001|1|1199080100|가상특별시|가상구|큰동||0|108|0|1
1199080100100080000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100090000000001|1|1199080100|가상특별시|가상구|큰동||0|109|0|1
1199080100100090000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100100000000001|1|1199080100|가상특별시|가상구|큰동||0|110|0|1
1199080100100100000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100110000000001|1|1199080100|가상특별시|가상구|큰동||0|111|0|1
1199080100100110000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100120000000001|1|1199080100|가상특별시|가상구|큰동||0|112|0|1
1199080100100120000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199180100100130000000001|1|1199180100|가상특별시|나상구|나상동||0|1|0|1
1199180100100130000000001|2|1199080100|가상특별시|가상구|큰동||0|1|0|0
1199080100100140000000001|1|1199080100|가상특별시|가상구|큰동||0|50|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db
}

/// 지번 후보가 많아도 잘라 내기 전의 후보 전체로 도로명 결과와 맞춰 본다.
#[test]
fn jibun_and_road_are_compared_before_truncation() {
    let db = big_parcel();
    let by_jibun = db.search("큰동 1");
    assert_eq!(by_jibun.total, 13);
    // 큰단지로 23은 지번 후보 중 12번째라 잘라 낸 10개 안에 없다.
    assert!(
        !by_jibun
            .candidates
            .iter()
            .any(|e| e.mgmt_no() == "1199080100100120000000001")
    );
    let result = db.search("큰동 1 큰단지로 23");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.code, Code::Road);
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199080100100120000000001"
    );

    // 겹치는 건물이 없으면 두 결과 전체가 후보다. 다른 시군구 후보는 잘린 뒤쪽에 있어도 지역이 갈린다.
    let result = db.search("큰동 1 큰단지로 101");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.total, 14);
    assert_eq!(result.candidates.len(), barojuso_core::MAX_CANDIDATES);
    assert_eq!(result.code, Code::MultipleRegions);
    assert_eq!(
        result.reason.as_deref(),
        Some("도로명주소와 지번이 서로 다른 건물을 가리킵니다 (14곳)")
    );
}

/// 면 지역과, 면 일부가 동으로 나뉜 지역이 함께 있는 가상 DB.
/// 새터면에는 법정리 들판리와, 이름이 같아 한자로 구별한 가람리(加藍)·가람리(佳覽)가 있다.
/// 새터로·별내로는 새터면에서 나뉜 새터동에 있다.
fn countryside() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
459903000001|들판길|A|01|가상도|A|누리시|A|새터면|A|0|310|0||||
459903000002|새터로|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
459903000003|별내로|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4599031021000120000000001|459903000001|01|0|1|0|09981||||0
4599031021000300002000001|459903000001|01|0|3|0|09981||||0
4599031021000300003000001|459903000001|01|0|5|0|09981||||0
4599031021000310000000001|459903000001|01|0|7|0|09981||||0
4599031021000400000000001|459903000001|01|0|9|0|09981||||0
4599031022000050000000001|459903000001|01|0|11|0|09981||||0
4599031023000050000000001|459903000001|01|0|13|0|09981||||0
4599010100000100000000001|459903000002|01|0|10|0|09982||||0
4599010100000500000000001|459903000003|01|0|5|0|09982||||0
4599010100000510000000001|459903000003|01|0|7|0|09982||||0
4599010100000520000000001|459903000003|01|0|9|0|09982||||0
4599010100000530000000001|459903000003|01|1|9|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
4599031021000120000000001|1|4599031021|가상도|누리시|새터면|들판리|0|12|0|1
4599031021000300002000001|1|4599031021|가상도|누리시|새터면|들판리|0|30|2|1
4599031021000300003000001|1|4599031021|가상도|누리시|새터면|들판리|0|30|3|1
4599031021000310000000001|1|4599031021|가상도|누리시|새터면|들판리|0|31|0|1
4599031021000400000000001|1|4599031021|가상도|누리시|새터면|들판리|0|40|0|1
4599031022000050000000001|1|4599031022|가상도|누리시|새터면|가람리(加藍)|0|5|0|1
4599031023000050000000001|1|4599031023|가상도|누리시|새터면|가람리(佳覽)|0|5|0|1
4599010100000100000000001|1|4599010100|가상도|누리시|새터동||0|10|0|1
4599010100000500000000001|1|4599010100|가상도|누리시|새터동||0|50|0|1
4599010100000510000000001|1|4599010100|가상도|누리시|새터동||0|51|0|1
4599010100000520000000001|1|4599010100|가상도|누리시|새터동||0|52|0|1
4599010100000530000000001|1|4599010100|가상도|누리시|새터동||0|53|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
4599031021000400000000001|4599031000|새터면|09981||||들판2리마을회관|0
4599010100000510000000001|4599010100|새터동|09982||||별내빌딩|0
",
        "extra.txt",
    )
    .unwrap();
    db
}

const FIELD_12: &str = "4599031021000120000000001";
const FIELD_31: &str = "4599031021000310000000001";
const VILLAGE_HALL: &str = "4599031021000400000000001";
const GARAM_ADD: &str = "4599031022000050000000001";
const GARAM_FINE: &str = "4599031023000050000000001";
const SAETEO_10: &str = "4599010100000100000000001";
const BYEOLNAE_5: &str = "4599010100000500000000001";
const BYEOLNAE_UNDER_9: &str = "4599010100000530000000001";

#[test]
fn underground_number_falls_back_to_the_ground_building() {
    let db = countryside();
    let result = db.search("누리시 별내로 지하 5");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), BYEOLNAE_5);
    assert!(has_line(&result, "지하 건물번호가 없어 지상 건물로 찾음"));
    // 그 번호의 지하 건물이 있으면 지하 건물이다.
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 별내로 지하 9"),
        BYEOLNAE_UNDER_9
    );
    // 같은 도로의 다른 건물 이름을 적었으면 지상 건물로 바꿔 읽지 않는다.
    let result = db.search("누리시 별내로 지하 5 별내빌딩");
    assert_eq!(result.status, Status::NotFound, "{result:?}");
    assert_eq!(result.code, Code::NoSuchNumber);
}

#[test]
fn eup_myeon_split_into_a_dong() {
    let db = countryside();
    let result = db.search("가상도 누리시 새터면 새터로 10");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), SAETEO_10);
    assert!(has_line(
        &result,
        "읍면 '새터면'에 없어 같은 시군구의 '새터동'에서 찾음 (읍면 일부가 동으로 바뀐 지역)"
    ));
    // 시군구를 적지 않으면 옮겨 찾지 않는다.
    assert_eq!(db.search("새터면 새터로 10").status, Status::NotFound);
}

#[test]
fn jibun_lists_and_glued_tails() {
    let db = countryside();
    let result = db.search("누리시 새터면 들판리 12.13");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), FIELD_12);
    assert!(has_line(&result, "지번 여러 개로 읽음: 12, 13"));
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 새터면 들판리 31~33"),
        FIELD_31
    );
    let result = db.search("누리시 새터면 들판리 30-2.3");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some("적은 지번들에 건물이 2개 있습니다")
    );

    let result = db.search("누리시 새터면 들판리 12외3필지");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), FIELD_12);
    assert!(has_line(
        &result,
        "붙여 쓴 부분 나눔: 12외3필지 → 12 외3필지"
    ));
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 새터면 들판리 31-좌측"),
        FIELD_31
    );
}

#[test]
fn administrative_ri_is_read_as_the_legal_ri() {
    let db = countryside();
    let result = db.search("누리시 새터면 들판2리 12");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), FIELD_12);
    assert!(has_line(
        &result,
        "행정리로 보고 법정리로 읽음: 들판2리 → 들판리"
    ));
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 새터면 들판2리 12외2필지"),
        FIELD_12
    );
    // 뒤에 지번이 없으면 건물명의 일부로 둔다.
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 새터면 들판2리 마을회관"),
        VILLAGE_HALL
    );
}

#[test]
fn hanja_tells_same_named_ri_apart() {
    let db = countryside();
    let result = db.search("누리시 새터면 가람리(加藍) 5");
    assert_eq!(result.status, Status::Confirmed, "{result:?}");
    assert_eq!(result.best().unwrap().mgmt_no(), GARAM_ADD);
    assert!(has_line(
        &result,
        "괄호 안 한자로 법정리를 고름: 가람리 → 가람리(加藍)"
    ));
    // 이름 중간에 한자를 넣은 표기
    assert_eq!(
        confirmed_mgmt_no(&db, "누리시 새터면 가람(佳)리 5"),
        GARAM_FINE
    );
}

/// 오타를 고쳐 읽는 시험용 데이터. 가상도 누리시의 새터면(들판로)과 새터동(별빛로8길, 가람로, 가름로).
fn typo_roads() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "459903000011|들판로|A|01|가상도|A|누리시|A|새터면|A|0|310|0||||
459903000012|별빛로8길|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
459903000013|가람로|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
459903000014|가름로|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "4599031021000300000000011|459903000011|01|0|7|0|09981||||0
4599031021000400000000011|459903000011|01|0|12|0|09981||||0
4599031021000120000000011|459903000011|01|0|20|0|09981||||0
4599010100000100000000011|459903000012|01|0|5|0|09982||||0
4599010100000200000000011|459903000013|01|0|5|0|09982||||0
4599010100000210000000011|459903000014|01|0|5|0|09982||||0
4599010100000220000000011|459903000013|01|0|9|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "4599031021000300000000011|1|4599031021|가상도|누리시|새터면|들판리|0|30|0|1
4599031021000400000000011|1|4599031021|가상도|누리시|새터면|들판리|0|40|0|1
4599031021000120000000011|1|4599031021|가상도|누리시|새터면|들판리|0|12|0|1
4599010100000100000000011|1|4599010100|가상도|누리시|새터동||0|10|0|1
4599010100000200000000011|1|4599010100|가상도|누리시|새터동||0|20|0|1
4599010100000210000000011|1|4599010100|가상도|누리시|새터동||0|21|0|1
4599010100000220000000011|1|4599010100|가상도|누리시|새터동||0|22|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db
}

#[test]
fn one_jamo_typo_in_a_road_name_is_corrected() {
    let db = typo_roads();
    for (input, road, mgmt) in [
        (
            "누리시 새터면 들판러 7",
            "들판러 → 들판로",
            "4599031021000300000000011",
        ),
        ("가럼로 9", "가럼로 → 가람로", "4599010100000220000000011"),
        // 숫자 뒤의 `번길`과 `길`
        (
            "별빛로8번길 5",
            "별빛로8번길 → 별빛로8길",
            "4599010100000100000000011",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        let line = format!("도로명 오타로 보고 고쳐 읽음: {road}");
        assert!(result.explanation.contains(&line), "{input}: {result:?}");
    }
    assert_eq!(
        db.search("누리시 새터면 들판러 7, 2층")
            .preview_normalized()
            .as_deref(),
        Some("가상도 누리시 새터면 들판로 7, 2층")
    );
}

#[test]
fn typo_is_not_guessed_when_unsure() {
    let db = typo_roads();
    // 가람로 5와 가름로 5가 모두 있으면 둘 다 후보로 둔다.
    let result = db.search("가럼로 5");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 2);
    assert!(
        result
            .explanation
            .iter()
            .any(|line| line.contains("오타로 볼 수 있는 도로명이 여럿")),
        "{result:?}"
    );
    // 들판리 12도 있어서 지번을 잘못 적었을 수도 있다.
    assert_eq!(db.search("새터면 들판러 12").code, Code::UnknownRoad);
    // 그 건물번호가 없는 도로명으로는 고치지 않는다.
    assert_eq!(db.search("새터면 들판러 99").code, Code::UnknownRoad);
    // 적은 지역에 없는 도로명으로는 고치지 않는다.
    assert_eq!(db.search("새터면 가럼로 9").code, Code::UnknownRoad);
    // 주소DB에 있는 도로명은 번호가 없어도 다른 도로명으로 고치지 않는다.
    assert_eq!(db.search("가름로 9").code, Code::NoSuchNumber);
}

#[test]
fn glued_road_typo_is_corrected() {
    let db = typo_roads();
    let result = db.search("누리시 새터면 들판러7");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "4599031021000300000000011"
    );
    assert!(
        has_line(&result, "붙여 쓴 부분 나눔: 들판러7 → 들판러 7"),
        "{:?}",
        result.explanation
    );
    assert!(
        has_line(&result, "도로명 오타로 보고 고쳐 읽음: 들판러 → 들판로"),
        "{:?}",
        result.explanation
    );
    assert_eq!(
        db.search("누리시 새터면 들판러7, 2층")
            .preview_normalized()
            .as_deref(),
        Some("가상도 누리시 새터면 들판로 7, 2층")
    );

    // 가지 도로명(`별빛로8길`)과 숫자 뒤 `번길`·`길`의 붙여 쓴 오타도 고쳐 읽는다.
    for (input, split, fixed) in [
        (
            "별빛러8길5",
            "붙여 쓴 부분 나눔: 별빛러8길5 → 별빛러8길 5",
            "도로명 오타로 보고 고쳐 읽음: 별빛러8길 → 별빛로8길",
        ),
        (
            "별빛로8번길5",
            "붙여 쓴 부분 나눔: 별빛로8번길5 → 별빛로8번길 5",
            "도로명 오타로 보고 고쳐 읽음: 별빛로8번길 → 별빛로8길",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(
            result.best().unwrap().mgmt_no(),
            "4599010100000100000000011",
            "{input}"
        );
        assert!(
            has_line(&result, split),
            "{input}: {:?}",
            result.explanation
        );
        assert!(
            has_line(&result, fixed),
            "{input}: {:?}",
            result.explanation
        );
    }

    // 지하를 붙여 쓴 오타(`마바사갈지하7`)도 나눈 뒤 고쳐 읽는다.
    let sample_db = sample();
    let result = sample_db.search("서울특별시 가상구 마바사갈지하7");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert!(has_line(
        &result,
        "붙여 쓴 부분 나눔: 마바사갈지하7 → 마바사갈 지하 7"
    ));
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 마바사갈 → 마바사길"
    ));

    // 후보가 둘이면 확정하지 않는다.
    let result = db.search("가럼로5");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 2);

    // 들판리 12가 실존하므로 지번 오타일 수 있어 고치지 않고 나누지도 않는다.
    let result = db.search("새터면 들판러12");
    assert_eq!(result.code, Code::UnknownRoad, "{result:?}");
    assert!(
        !result
            .explanation
            .iter()
            .any(|line| line.starts_with("붙여 쓴 부분 나눔:"))
    );

    // 두 자모 이상 틀린 붙여 쓴 입력은 원래 이유 그대로 못 찾는다.
    let result = sample_db.search("가너도로12");
    assert_eq!(result.code, Code::UnknownRoad, "{result:?}");
    assert_eq!(result.reason.as_deref(), Some("도로명을 찾지 못했습니다"));
    assert!(
        !result
            .explanation
            .iter()
            .any(|line| line.starts_with("붙여 쓴 부분 나눔:"))
    );
}

#[test]
fn missing_and_extra_syllable_typos_are_corrected() {
    let db = typo_roads();
    for (input, fixed, mgmt) in [
        (
            "누리시 새터면 들로 7",
            "도로명 오타로 보고 고쳐 읽음: 들로 → 들판로 (한 글자 빠짐)",
            "4599031021000300000000011",
        ),
        (
            "가상도 누리시 별빛8길 5",
            "도로명 오타로 보고 고쳐 읽음: 별빛8길 → 별빛로8길 (한 글자 빠짐)",
            "4599010100000100000000011",
        ),
        (
            "누리시 새터면 들들판로 7",
            "도로명 오타로 보고 고쳐 읽음: 들들판로 → 들판로 (한 글자 겹침)",
            "4599031021000300000000011",
        ),
        (
            "가상도 누리시 가람람로 9",
            "도로명 오타로 보고 고쳐 읽음: 가람람로 → 가람로 (한 글자 겹침)",
            "4599010100000220000000011",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert!(
            has_line(&result, fixed),
            "{input}: {:?}",
            result.explanation
        );
    }

    // 붙여 쓴 입력에서도 한 글자 빠짐·겹침을 고쳐 읽는다.
    let result = db.search("누리시 새터면 들로7");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "4599031021000300000000011"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 들로 → 들판로 (한 글자 빠짐)"
    ));

    let result = db.search("누리시 새터면 들들판로7");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "4599031021000300000000011"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 들들판로 → 들판로 (한 글자 겹침)"
    ));
}

#[test]
fn missing_and_extra_syllable_typos_keep_guards() {
    let db = typo_roads();
    // `가로`는 가람로·가름로 두 도로명에서 한 글자가 빠진 이름이라 모호로 둔다.
    let result = db.search("가로 5");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 2);

    // 마지막 음절 빠짐·겹침과 숫자 빠짐·겹침은 고치지 않는다.
    for input in [
        "누리시 새터면 들판 7",
        "누리시 새터면 들판로가 7",
        "가상도 누리시 별빛로길 5",
        "가상도 누리시 별빛로88길 5",
        "누리시 새터면 로 7",
    ] {
        assert_eq!(db.search(input).code, Code::UnknownRoad, "{input}");
    }

    // 한 자모 후보가 있으면 빠짐·겹침 후보를 섞지 않고, 지번으로도 읽히면 고치지 않는다.
    let mut guarded_db = AddressDb::new();
    guarded_db
        .add_text(
            "\
119909000001|가람로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
119909000002|가럼나로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
119909000003|남빛큰로|A|01|가상특별시|A|가상구|A|남빛새로|A|1|101|0||||
119909000004|남빛가나로|A|01|가상특별시|A|가상구|A|남빛로|A|1|101|0||||
",
            "road_code.txt",
        )
        .unwrap();
    guarded_db
        .add_text(
            "\
1199090100100090000000001|119909000001|01|0|9|0|09991||||0
1199090100100100000000001|119909000002|01|0|9|0|09991||||0
1199090200100100000000001|119909000003|01|0|10|0|09992||||0
1199090300100100000000001|119909000004|01|0|10|0|09993||||0
",
            "address.txt",
        )
        .unwrap();
    guarded_db
        .add_text(
            "\
1199090100100090000000001|1|1199090100|가상특별시|가상구|가람동||0|9|0|1
1199090100100100000000001|1|1199090100|가상특별시|가상구|가람동||0|10|0|1
1199090200100100000000001|1|1199090200|가상특별시|가상구|남빛새로||0|10|0|1
1199090300100100000000001|1|1199090300|가상특별시|가상구|남빛로||0|10|0|1
",
            "jibun.txt",
        )
        .unwrap();

    // `가럼로`는 한 자모(가람로)와 빠짐(가럼나로)에 모두 가깝고 둘 다 9번이 있어 어느 쪽인지 정할 수 없다.
    // 가까운 단계(한 자모)의 후보를 앞에 둔다.
    let result = guarded_db.search("가상구 가럼로 9");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199090100100090000000001"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 볼 수 있는 도로명이 여럿: 가럼로 → 가람로, 가럼나로"
    ));

    // `남빛로 10`은 법정동 `남빛새로 10`(빠짐)으로도 읽히므로 고치지 않는다.
    assert_eq!(
        guarded_db.search("가상구 남빛로 10").code,
        Code::Jibun,
        "남빛로는 실제 법정동이므로 지번으로 읽힌다"
    );
    // `남빛가로 10`은 도로명 `남빛가나로`(빠짐)이자 법정동 `남빛로`(겹침)라 고치지 않는다.
    assert_eq!(
        guarded_db.search("가상구 남빛가로 10").code,
        Code::UnknownRoad
    );
    // `남빛큰새로 10`이 아니라 법정동 `남빛새로`에서 빠짐으로 읽히는 `남빛새`는 끝 글자 규칙으로 제외되지만,
    // `빛새로 10`은 법정동 `남빛새로 10`(빠짐)과 충돌한다.
    let mut missing_jibun_db = AddressDb::new();
    missing_jibun_db
        .add_text(
            "119909000005|새빛큰로|A|01|가상특별시|A|가상구|A|새빛작로|A|1|101|0||||\n",
            "road_code.txt",
        )
        .unwrap();
    missing_jibun_db
        .add_text(
            "1199090500100100000000001|119909000005|01|0|10|0|09995||||0\n",
            "address.txt",
        )
        .unwrap();
    missing_jibun_db
        .add_text(
            "1199090500100100000000001|1|1199090500|가상특별시|가상구|새빛작로||0|10|0|1\n",
            "jibun.txt",
        )
        .unwrap();
    // `빛길`처럼 두 글자 `○길`도 앞에 숫자가 없으면 띄어 쓴 도로명 조각이 아니므로 빠짐 오타로 고쳐 읽는다.
    let mut short_gil_db = AddressDb::new();
    short_gil_db
        .add_text(
            "119909000006|한빛길|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||\n",
            "road_code.txt",
        )
        .unwrap();
    short_gil_db
        .add_text(
            "1199090600100100000000001|119909000006|01|0|10|0|09996||||0\n",
            "address.txt",
        )
        .unwrap();
    let result = short_gil_db.search("가상구 빛길 10");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199090600100100000000001"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 빛길 → 한빛길 (한 글자 빠짐)"
    ));
    // 숫자 뒤에 오는 `빛길`은 띄어 쓴 도로명 끝부분이라 고쳐 읽지 않는다.
    assert_eq!(
        short_gil_db.search("가상구 가람로 3 빛길 10").code,
        Code::UnknownRoad
    );
}

#[test]
fn two_jamo_in_one_syllable_typo_is_corrected() {
    let db = typo_roads();
    for (input, fixed, mgmt) in [
        (
            "누리시 새터면 들폭로 7",
            "도로명 오타로 보고 고쳐 읽음: 들폭로 → 들판로 (자모 둘 차이)",
            "4599031021000300000000011",
        ),
        (
            "누리시 가방로 9",
            "도로명 오타로 보고 고쳐 읽음: 가방로 → 가람로 (자모 둘 차이)",
            "4599010100000220000000011",
        ),
        (
            "누리시 새터면 들폭로7",
            "도로명 오타로 보고 고쳐 읽음: 들폭로 → 들판로 (자모 둘 차이)",
            "4599031021000300000000011",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert!(
            has_line(&result, fixed),
            "{input}: {:?}",
            result.explanation
        );
    }

    // 단층제 시도(시군구가 비어 있는 세종특별자치시)는 시도만으로 확정된다.
    let sample_db = sample();
    let result = sample_db.search("세종특별자치시 하납대로 50");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(result.status, Status::Confirmed);
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "3699010100100010000000001"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 하납대로 → 하늘대로 (자모 둘 차이)"
    ));
}

#[test]
fn two_jamo_typo_requires_region_and_keeps_guards() {
    let db = typo_roads();
    // 지역이 없거나 시도·동만 있고 시군구·읍면이 없으면 확정하지 않는다.
    for input in [
        "들폭로 7",
        "가방로 9",
        "가상도 들폭로 7",
        "가상도 새터동 가방로 9",
    ] {
        let result = db.search(input);
        assert_ne!(result.status, Status::Confirmed, "{input}: {result:?}");
        assert_eq!(result.code, Code::UnknownRoad, "{input}");
    }

    // 후보가 둘이면 모호로 둔다 (`링`은 `람`·`름` 모두와 자모 둘 차이).
    let result = db.search("누리시 가링로 5");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 2);

    // `들판락 12`는 도로명 `들판로 12`와 법정리 `들판리 12` 모두와 자모 둘 차이라 고치지 않는다.
    assert_eq!(db.search("누리시 새터면 들판락 12").code, Code::UnknownRoad);
    // `들판리 7`은 없으므로 도로명 `들판로 7`로 확정한다.
    assert_eq!(
        db.search("누리시 새터면 들판락 7").code,
        Code::CorrectedRoad
    );

    // 두 글자 도로명은 고치지 않고, 2단계(빠짐) 후보가 있으면 3단계(자모 둘)를 섞지 않는다.
    let mut guarded_db = AddressDb::new();
    guarded_db
        .add_text(
            "\
119909100001|중로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
119909100002|가나대로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
119909100003|가당로|A|01|가상특별시|A|가상구|A|가람동|A|1|101|0||||
",
            "road_code.txt",
        )
        .unwrap();
    guarded_db
        .add_text(
            "\
1199091100100100000000001|119909100001|01|0|10|0|09991||||0
1199091100100090000000001|119909100002|01|0|9|0|09991||||0
1199091100100110000000001|119909100003|01|0|9|0|09991||||0
",
            "address.txt",
        )
        .unwrap();
    // 두 글자 도로명 `중로`의 자모 둘 오타 `잔로`는 고치지 않는다.
    assert_eq!(guarded_db.search("가상구 잔로 10").code, Code::UnknownRoad);
    // `가대로 9`는 `가나대로`(빠짐)와 `가당로`(자모 둘)에 모두 가깝고 둘 다 9번이 있어 모호하다.
    // 가까운 단계(빠짐)의 후보를 앞에 둔다.
    let result = guarded_db.search("가상구 가대로 9");
    assert_eq!(result.status, Status::Ambiguous, "{result:?}");
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199091100100090000000001"
    );
    assert!(has_line(
        &result,
        "도로명 오타로 볼 수 있는 도로명이 여럿: 가대로 → 가나대로, 가당로"
    ));
}

#[test]
fn region_glued_road_typo_is_corrected() {
    let db = typo_roads();
    for (input, split, fixed, mgmt) in [
        (
            "누리시새터면들판러7",
            "붙여 쓴 부분 나눔: 누리시새터면들판러7 → 누리시 새터면 들판러 7",
            "도로명 오타로 보고 고쳐 읽음: 들판러 → 들판로",
            "4599031021000300000000011",
        ),
        (
            "가상도누리시새터면들판러7",
            "붙여 쓴 부분 나눔: 가상도누리시새터면들판러7 → 가상도 누리시 새터면 들판러 7",
            "도로명 오타로 보고 고쳐 읽음: 들판러 → 들판로",
            "4599031021000300000000011",
        ),
        (
            "가상도누리시별빛러8길5",
            "붙여 쓴 부분 나눔: 가상도누리시별빛러8길5 → 가상도 누리시 별빛러8길 5",
            "도로명 오타로 보고 고쳐 읽음: 별빛러8길 → 별빛로8길",
            "4599010100000100000000011",
        ),
        (
            "가상도누리시새터면들판러 7",
            "붙여 쓴 부분 나눔: 가상도누리시새터면들판러 → 가상도 누리시 새터면 들판러",
            "도로명 오타로 보고 고쳐 읽음: 들판러 → 들판로",
            "4599031021000300000000011",
        ),
        (
            "가상도누리시새터면들폭로7",
            "붙여 쓴 부분 나눔: 가상도누리시새터면들폭로7 → 가상도 누리시 새터면 들폭로 7",
            "도로명 오타로 보고 고쳐 읽음: 들폭로 → 들판로 (자모 둘 차이)",
            "4599031021000300000000011",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.status, Status::Confirmed, "{input}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert!(
            has_line(&result, split),
            "{input}: {:?}",
            result.explanation
        );
        assert!(
            has_line(&result, fixed),
            "{input}: {:?}",
            result.explanation
        );
    }

    // 상세주소와 지하 붙여 쓰기에도 동작한다.
    assert_eq!(
        db.search("가상도누리시새터면들판러7, 2층")
            .preview_normalized()
            .as_deref(),
        Some("가상도 누리시 새터면 들판로 7, 2층")
    );
    let sample_db = sample();
    let result = sample_db.search("서울특별시가상구마바사갈지하7");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert!(has_line(
        &result,
        "붙여 쓴 부분 나눔: 서울특별시가상구마바사갈지하7 → 서울특별시 가상구 마바사갈 지하 7"
    ));
    assert!(has_line(
        &result,
        "도로명 오타로 보고 고쳐 읽음: 마바사갈 → 마바사길"
    ));

    // 도로명 앞부분이 지역 이름(`세종` 등)과 겹쳐도 도로명을 쪼개지 않고 고쳐 읽는다.
    let mut prefix_db = AddressDb::new();
    prefix_db
        .add_text(
            "119909200001|가상대로|A|01|가상특별시|A|가상구|A|가상동|A|1|101|0||||\n",
            "road_code.txt",
        )
        .unwrap();
    prefix_db
        .add_text(
            "1199092100100100000000001|119909200001|01|0|10|0|09991||||0\n",
            "address.txt",
        )
        .unwrap();
    let result = prefix_db.search("가상특별시가상구가상대러10");
    assert_eq!(result.code, Code::CorrectedRoad, "{result:?}");
    assert_eq!(
        result.best().unwrap().mgmt_no(),
        "1199092100100100000000001"
    );

    // 고칠 수 없는 붙여 쓴 입력(자모 셋 이상 차이)은 나누지 않고 원래 이유 그대로 못 찾는다.
    let result = sample_db.search("서울특별시가상구가너도루12");
    assert_eq!(result.code, Code::UnknownRoad, "{result:?}");
    assert!(
        !result
            .explanation
            .iter()
            .any(|line| line.starts_with("붙여 쓴 부분 나눔:"))
    );
}

#[test]
fn confidence_is_populated_only_when_candidates_exist() {
    let db = sample();
    let confirmed = db.search("서울특별시 가상구 가나다로 12");
    assert_eq!(confirmed.status, Status::Confirmed);
    let p_road = confirmed.confidence.expect("확정은 신뢰도가 있다");
    assert!(p_road > 0.99 && p_road < 1.0, "{p_road}");

    let typo = db.search("서울특별시 가상구 가나다러 12");
    assert_eq!(typo.code, Code::CorrectedRoad);
    let p_typo = typo.confidence.expect("오타 교정도 신뢰도가 있다");
    assert!(p_typo > 0.9 && p_typo <= 0.99, "{p_typo}");

    let not_found = db.search("서울특별시 가상구 가나다로 9999");
    assert_eq!(not_found.status, Status::NotFound);
    assert_eq!(not_found.confidence, None);

    let amb_db = typo_roads();
    let ambiguous = amb_db.search("가럼로 5");
    assert_eq!(ambiguous.status, Status::Ambiguous);
    let p_amb = ambiguous.confidence.expect("모호도 신뢰도가 있다");
    assert!(p_amb > 0.0 && p_amb < p_road, "{p_amb} vs {p_road}");
}

/// 띄어 쓴 도로명 시험용 데이터. 가상도 누리시 새터동의 별빛로, 별빛로8길, 별빛로12번길.
fn branch_roads() -> AddressDb {
    let mut db = AddressDb::new();
    db.add_text(
        "\
459903000021|별빛로|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
459903000022|별빛로8길|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
459903000023|별빛로12번길|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4599010100000300000000021|459903000021|01|0|8|0|09982||||0
4599010100000310000000021|459903000021|01|0|9|0|09982||||0
4599010100000320000000021|459903000022|01|0|5|0|09982||||0
4599010100000330000000021|459903000023|01|0|3|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
4599010100000300000000021|1|4599010100|가상도|누리시|새터동||0|30|0|1
4599010100000310000000021|1|4599010100|가상도|누리시|새터동||0|31|0|1
4599010100000320000000021|1|4599010100|가상도|누리시|새터동||0|32|0|1
4599010100000330000000021|1|4599010100|가상도|누리시|새터동||0|33|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db
}

#[test]
fn spaced_branch_road_names_are_joined() {
    let db = branch_roads();
    for (input, mgmt) in [
        ("별빛로 8길 5", "4599010100000320000000021"),
        ("별빛로8 길 5", "4599010100000320000000021"),
        ("누리시 별빛로 8 길 5", "4599010100000320000000021"),
        ("별빛로 12번길 3", "4599010100000330000000021"),
        ("별빛로12 번길 3", "4599010100000330000000021"),
        ("별빛로 12 번길 3", "4599010100000330000000021"),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::Road, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert!(
            result
                .explanation
                .iter()
                .any(|line| line.starts_with("띄어 쓴 도로명 이어 읽음:")),
            "{input}: {result:?}"
        );
    }
    assert_eq!(db.search("별빛로 8 길 5, 2층").detail.text(), "2층");
    // 띄어 쓰지 않은 건물번호는 그대로 읽는다.
    assert_eq!(
        confirmed_mgmt_no(&db, "별빛로 8"),
        "4599010100000300000000021"
    );
}

#[test]
fn number_before_a_road_suffix_is_not_a_building_number() {
    let db = branch_roads();
    // 별빛로 9는 있지만 `9 길`은 도로명의 일부다. 별빛로9길은 없다.
    for input in ["별빛로 9 길 5", "별빛로9 길 5"] {
        let result = db.search(input);
        assert_eq!(result.code, Code::UnknownRoad, "{input}: {result:?}");
        assert_eq!(
            result.reason.as_deref(),
            Some("주소DB에 도로명 '별빛로9길'이 없습니다"),
            "{input}"
        );
    }
}

#[test]
fn omitted_branch_suffix_is_corrected_with_guards() {
    let mut db = branch_roads();
    // 별빛로12번길에 부번이 있는 건물(18-7) 추가.
    db.add_text(
        "4599010100000340000000021|459903000023|01|0|18|7|09982||||0\n",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "4599010100000340000000021|1|4599010100|가상도|누리시|새터동||0|34|0|1\n",
        "jibun.txt",
    )
    .unwrap();

    // 별빛로 12는 없지만 별빛로12번길 3·18-7은 있으므로 `번길` 생략으로 고쳐 읽는다.
    for (input, mgmt, detail) in [
        ("별빛로 12 3", "4599010100000330000000021", ""),
        ("별빛로12 3", "4599010100000330000000021", ""),
        ("누리시 별빛로 12 18-7", "4599010100000340000000021", ""),
        (
            "누리시 별빛로 12 18-7 3층",
            "4599010100000340000000021",
            "3층",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert_eq!(result.detail.text(), detail, "{input}");
        assert!(
            result
                .explanation
                .iter()
                .any(|line| line.contains("번길·길 생략")),
            "{input}: {:?}",
            result.explanation
        );
    }

    // 원래 도로명·건물번호(`별빛로 8`)가 실제로 있으면 가지도로로 바꾸지 않는다.
    let existing = db.search("별빛로 8 5");
    assert_eq!(existing.code, Code::Road, "{existing:?}");
    assert_eq!(
        existing.best().unwrap().mgmt_no(),
        "4599010100000300000000021"
    );

    // 첫 번호에 `번지`·`지하`·앞자리 0이 붙으면 가지도로 번호로 보지 않는다.
    for blocked in ["별빛로 12번지 3", "별빛로 지하 12 3", "별빛로 012 3"] {
        let result = db.search(blocked);
        assert_eq!(result.status, Status::NotFound, "{blocked}: {result:?}");
    }

    // `별빛로12번길 3`과 `별빛로12길 3`이 둘 다 있으면 임의로 고르지 않고 모호로 둔다.
    db.add_text(
        "459903000024|별빛로12길|A|01|가상도|A|누리시|A|새터동|A|1|101|0||||\n",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "4599010100000350000000021|459903000024|01|0|3|0|09982||||0\n",
        "address.txt",
    )
    .unwrap();
    let ambiguous = db.search("누리시 별빛로 12 3");
    assert_eq!(ambiguous.status, Status::Ambiguous, "{ambiguous:?}");
    assert_eq!(ambiguous.code, Code::MultipleBuildings);
    assert_eq!(ambiguous.total, 2);
}

#[test]
fn spaced_road_typos_and_gil_variants_are_corrected() {
    let db = branch_roads();
    for (input, mgmt, detail) in [
        ("누리시 별빛러 8길 5", "4599010100000320000000021", ""),
        ("누리시 별빛로 8번길 5", "4599010100000320000000021", ""),
        ("누리시 별빛러 12번길 3", "4599010100000330000000021", ""),
        ("누리시 별빛러 12 번길 3", "4599010100000330000000021", ""),
        ("누리시 별빛로 12길 3", "4599010100000330000000021", ""),
        (
            "누리시 별빛러 12번길3 2층",
            "4599010100000330000000021",
            "2층",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert_eq!(result.detail.text(), detail, "{input}");
    }
}

#[test]
fn jamo_sequence_swap_and_omitted_suffix_typos_work_in_region() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119908000001|테헤란로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119908000002|세종대로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119908000003|별빛대로12번길|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119908000004|화곡로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|119908000001|01|0|152|0|09981||||0
1199080100100020000000001|119908000002|01|0|209|0|09981||||0
1199080100100030000000001|119908000003|01|0|18|7|09981||||0
1199080100100040000000001|119908000004|01|0|10|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1|1199080100|가상특별시|가상구|새빛동||0|101|0|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|새빛동||0|102|0|1
1199080100100030000000001|1|1199080100|가상특별시|가상구|새빛동||0|103|0|1
1199080100100040000000001|1|1199080100|가상특별시|가상구|새빛동||0|104|0|1
",
        "jibun.txt",
    )
    .unwrap();

    for (input, mgmt) in [
        // 받침 밀림 (`테헤란로` → `테헤라노`)
        ("가상구 테헤라노 152", "1199080100100010000000001"),
        // 두 글자 경계 (`세종대로` → `세조애로`), 2자모 분산 (`새종대러`)
        ("가상구 세조애로 209", "1199080100100020000000001"),
        ("가상구 새종대러 209", "1199080100100020000000001"),
        // 인접 한글 음절 자리 바꿈 (`종세대로` → `세종대로`)
        ("가상구 종세대로 209", "1199080100100020000000001"),
        // 끝 글자 `로`·`길` 생략 (`세종대` → `세종대로`, `별빛대로12번` → `별빛대로12번길`)
        ("가상구 세종대 209", "1199080100100020000000001"),
        ("가상구 별빛대로12번 18-7", "1199080100100030000000001"),
        // 미완성 자모 (`별빛대ㄹ 12번길 18-7`)
        ("가상구 별빛대ㄹ 12번길 18-7", "1199080100100030000000001"),
        // 겹모음 1타 누락 (`화곡로` → `호곡로`)
        ("가상구 호곡로 10", "1199080100100040000000001"),
    ] {
        let result = db.search(input);
        assert_eq!(result.code, Code::CorrectedRoad, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
    }

    // 시군구·동 없이 4단계 자모 열 오타는 고치지 않는다.
    assert_eq!(db.search("테헤라노 152").code, Code::UnknownRoad);
    assert_eq!(db.search("종세대로 209").code, Code::UnknownRoad);
}

#[test]
fn region_and_jibun_typos_are_corrected_with_guards() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
411150000001|중앙로|A|01|경기도|A|수원시 팔달구|A|새빛동|A|1|101|0||||
411170000001|중앙로|A|01|경기도|A|수원시 영통구|A|별빛동|A|1|101|0||||
411350000001|중앙로|A|01|경기도|A|성남시 분당구|A|푸른동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4111510100100100000000001|411150000001|01|0|10|0|16001||||0
4111710100100100000000001|411170000001|01|0|10|0|16002||||0
4113510100100100000000001|411350000001|01|0|10|0|13001||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
4111510100100100000000001|1|4111510100|경기도|수원시 팔달구|새빛동||0|32|0|1
4111710100100100000000001|1|4111710100|경기도|수원시 영통구|별빛동||0|32|0|1
4113510100100100000000001|1|4113510100|경기도|성남시 분당구|푸른동||0|77|6|1
",
        "jibun.txt",
    )
    .unwrap();

    // 시군구 오타로 모호(`MultipleRegions`: 팔달구·영통구)였던 도로명을 해당 시군구로 좁힌다.
    let reg = db.search("경기도 수원시 팔달규 중앙로 10");
    assert_eq!(reg.status, Status::Confirmed, "{reg:?}");
    assert_eq!(reg.best().unwrap().mgmt_no(), "4111510100100100000000001");
    assert!(reg.confidence.unwrap() <= 0.99);
    assert!(
        reg.explanation
            .iter()
            .any(|line| line.contains("지역 오타로 보고 고쳐 읽음: 팔달규 → 팔달구")),
        "{:?}",
        reg.explanation
    );

    // 시군구 오타 + 도로명 오타 동시 복원.
    let both = db.search("경기도 성남시 분당규 중아로 10");
    assert_eq!(both.code, Code::CorrectedRoad, "{both:?}");
    assert_eq!(both.best().unwrap().mgmt_no(), "4113510100100100000000001");

    // 지번 동 이름 오타 (`새빛둥` → `새빛동`, `푸르농` → `푸른동` 받침 밀림).
    let jib1 = db.search("수원시 팔달구 새빛둥 32");
    assert_eq!(jib1.code, Code::Jibun, "{jib1:?}");
    assert_eq!(jib1.best().unwrap().mgmt_no(), "4111510100100100000000001");
    assert!(jib1.confidence.unwrap() <= 0.99);

    let jib2 = db.search("성남시 분당구 푸르농 77-6");
    assert_eq!(jib2.code, Code::Jibun, "{jib2:?}");
    assert_eq!(jib2.best().unwrap().mgmt_no(), "4113510100100100000000001");
    assert!(jib2.confidence.unwrap() <= 0.99);

    // 2자모 거리·음절 자리 바꿈 지번 동 오타는 1자모 상한(0.99)보다 더 보수적인 상한(0.985)을 받는다.
    let jib_two = db.search("수원시 팔달구 새빗둥 32");
    assert_eq!(jib_two.code, Code::Jibun, "{jib_two:?}");
    assert_eq!(
        jib_two.best().unwrap().mgmt_no(),
        "4111510100100100000000001"
    );
    assert!(
        jib_two.confidence.unwrap() <= 0.985,
        "2-jamo jibun typo confidence should be <= 0.985: {:?}",
        jib_two.confidence
    );

    let jib_swap = db.search("수원시 팔달구 빛새동 32");
    assert_eq!(jib_swap.code, Code::Jibun, "{jib_swap:?}");
    assert_eq!(
        jib_swap.best().unwrap().mgmt_no(),
        "4111510100100100000000001"
    );
    assert!(
        jib_swap.confidence.unwrap() <= 0.985,
        "swapped jibun typo confidence should be <= 0.985: {:?}",
        jib_swap.confidence
    );

    // 시군구 오타 + 지번 동 이름 오타 동시 복원.
    let reg_jib = db.search("경기도 수원시 팔달규 새빛둥 32");
    assert_eq!(reg_jib.code, Code::Jibun, "{reg_jib:?}");
    assert_eq!(
        reg_jib.best().unwrap().mgmt_no(),
        "4111510100100100000000001"
    );

    // 시군구 없는 지번 동 오타는 고치지 않는다.
    assert_eq!(db.search("새빛둥 32").code, Code::UnknownRoad);
}

#[test]
fn common_place_aliases_and_gunwi_transfer_work() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
412850000001|가상호수로|A|01|경기도|A|고양시 일산동구|A|장항동|A|1|101|0||||
481250000001|가상해안로|A|01|경상남도|A|창원시 마산합포구|A|해운동|A|1|101|0||||
411350000001|가상역로|A|01|경기도|A|성남시 분당구|A|백현동|A|1|101|0||||
281850000001|가상대로|A|01|인천광역시|A|연수구|A|송도동|A|1|101|0||||
411170000001|가상중앙로|A|01|경기도|A|수원시 영통구|A|이의동|A|1|101|0||||
282600000001|가상수변로|A|01|인천광역시|A|서해구|A|청라동|A|1|101|0||||
411310000001|가상광장로|A|01|경기도|A|성남시 수정구|A|창곡동|A|1|101|0||||
277200000001|가상길|A|01|대구광역시|A|군위군|A|가상읍|A|0|101|0||||
470000000001|안동길|A|01|경상북도|A|안동시|A|중구동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4128510100100010000000001|412850000001|01|0|7|0|10403||||0
4812510100100010000000001|481250000001|01|0|3|0|51769||||0
4113510100100010000000001|411350000001|01|0|16|0|13529||||0
2818510100100010000000001|281850000001|01|0|15|0|21998||||0
4111710100100010000000001|411170000001|01|0|14|0|16508||||0
2826010100100010000000001|282600000001|01|0|25|0|22762||||0
4113110100100010000000001|411310000001|01|0|10|0|13640||||0
2772025000100010000000001|277200000001|01|0|1|0|43118||||0
4717010100100010000000001|470000000001|01|0|1|0|36690||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
4128510100100010000000001|1|4128510100|경기도|고양시 일산동구|장항동||0|1|0|1
4812510100100010000000001|1|4812510100|경상남도|창원시 마산합포구|해운동||0|1|0|1
4113510100100010000000001|1|4113510100|경기도|성남시 분당구|백현동||0|1|0|1
2818510100100010000000001|1|2818510100|인천광역시|연수구|송도동||0|1|0|1
4111710100100010000000001|1|4111710100|경기도|수원시 영통구|이의동||0|1|0|1
2826010100100010000000001|1|2826010100|인천광역시|서해구|청라동||0|1|0|1
4113110100100010000000001|1|4113110100|경기도|성남시 수정구|창곡동||0|1|0|1
2772025000100010000000001|1|2772025021|대구광역시|군위군|가상읍|가상리|0|1|0|1
4717010100100010000000001|1|4717010100|경상북도|안동시|중구동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();

    for (input, mgmt, note) in [
        (
            "일산 가상호수로 7",
            "4128510100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "마산 가상해안로 3",
            "4812510100100010000000001",
            "옛 시군구명으로 봄",
        ),
        (
            "마산시 가상해안로 3",
            "4812510100100010000000001",
            "옛 시군구명으로 봄",
        ),
        (
            "판교 가상역로 16",
            "4113510100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "송도 가상대로 15",
            "2818510100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "광교 가상중앙로 14",
            "4111710100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "청라 가상수변로 25",
            "2826010100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "위례 가상광장로 10",
            "4113110100100010000000001",
            "관용 지명으로 봄",
        ),
        (
            "경상북도 군위군 가상읍 가상길 1",
            "2772025000100010000000001",
            "행정구역 변경으로 봄: 경상북도 군위군 → 대구광역시 군위군",
        ),
        (
            "경북 군위군 가상읍 가상길 1",
            "2772025000100010000000001",
            "행정구역 변경으로 봄: 경상북도 군위군 → 대구광역시 군위군",
        ),
    ] {
        let result = db.search(input);
        assert_eq!(result.status, Status::Confirmed, "{input}: {result:?}");
        assert_eq!(result.best().unwrap().mgmt_no(), mgmt, "{input}");
        assert!(
            result.explanation.iter().any(|l| l.contains(note)),
            "{input}: {:?}",
            result.explanation
        );
    }
}

#[test]
fn common_place_alias_does_not_hijack_other_region_dong() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
412850000001|가상호수로|A|01|경기도|A|고양시 일산동구|A|장항동|A|1|101|0||||
311700000001|가상바다로|A|01|울산광역시|A|동구|A|일산동|A|1|101|0||||
447700000001|가상들판길|A|01|충청남도|A|서천군|A|판교면|A|0|101|0||||
471110000001|가상해변로|A|01|경상북도|A|포항시 남구|A|송도동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4128510100100010000000001|412850000001|01|0|7|0|10403||||0
3117010100100010000000001|311700000001|01|0|14|0|44001||||0
4477031000100010000000001|447700000001|01|0|8|0|33601||||0
4711110100100010000000001|471110000001|01|0|2|0|37701||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
4128510100100010000000001|1|4128510100|경기도|고양시 일산동구|장항동||0|1|0|1
3117010100100010000000001|1|3117010100|울산광역시|동구|일산동||0|1|0|1
4477031000100010000000001|1|4477031021|충청남도|서천군|판교면|가상리|0|1|0|1
4711110100100010000000001|1|4711110100|경상북도|포항시 남구|송도동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();

    // 앞에 다른 시도·시군구가 적혀 있으면 관용 지명(`일산`·`판교`·`송도`)이
    // 그 지역의 동·면 줄임 표기를 가로채지 않는다.
    for (input, mgmt) in [
        (
            "울산광역시 동구 일산 가상바다로 14",
            "3117010100100010000000001",
        ),
        ("울산 일산 가상바다로 14", "3117010100100010000000001"),
        (
            "충청남도 서천군 판교 가상들판길 8",
            "4477031000100010000000001",
        ),
        (
            "경상북도 포항시 남구 송도 가상해변로 2",
            "4711110100100010000000001",
        ),
    ] {
        let res = db.search(input);
        assert_eq!(res.status, Status::Confirmed, "{input}: {res:?}");
        assert_eq!(res.best().unwrap().mgmt_no(), mgmt, "{input}");
    }

    // 충돌하지 않는 시도·시군구와 함께 적거나 단독으로 적은 관용 지명은 그대로 동작한다.
    for input in [
        "일산 가상호수로 7",
        "경기도 일산 가상호수로 7",
        "고양시 일산 가상호수로 7",
    ] {
        let res = db.search(input);
        assert_eq!(res.status, Status::Confirmed, "{input}: {res:?}");
        assert_eq!(
            res.best().unwrap().mgmt_no(),
            "4128510100100010000000001",
            "{input}"
        );
    }
}

#[test]
fn hanja_same_name_ri_works_without_parentheses() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
479900000001|가상길|A|01|가상도|A|가상시|A|가상읍|A|0|101|0||||
489900000001|나상길|A|01|가상도|A|나상군|A|나상면|A|0|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
4799025000100010000000001|479900000001|01|0|1|0|38001||||0
4799025000100020000000001|479900000001|01|0|2|0|38001||||0
4799025000100030000000001|479900000001|01|0|3|0|38001||||0
4899025000100010000000001|489900000001|01|0|1|0|52001||||0
",
        "address.txt",
    )
    .unwrap();
    // 나상군 나상면에는 괄호 없는 `평사리`가 따로 있고, 가상시 가상읍에는 `평사리(坪沙)`·`평사리(平沙)`가 있다.
    db.add_text(
        "\
4799025000100010000000001|1|4799025031|가상도|가상시|가상읍|평사리(坪沙)|0|30|2|1
4799025000100020000000001|1|4799025031|가상도|가상시|가상읍|평사리(坪沙)|0|10|0|1
4799025000100030000000001|1|4799025032|가상도|가상시|가상읍|평사리(平沙)|0|10|0|1
4899025000100010000000001|1|4899025031|가상도|나상군|나상면|평사리|0|5|0|1
",
        "jibun.txt",
    )
    .unwrap();

    // 한쪽 동명 법정리에만 있는 지번은 한자 없이도 확정한다.
    let one = db.search("가상시 가상읍 평사리 30-2");
    assert_eq!(one.status, Status::Confirmed, "{one:?}");
    assert_eq!(one.code, Code::Jibun);
    assert_eq!(one.best().unwrap().mgmt_no(), "4799025000100010000000001");

    // 읍 이름만 있어도 찾는다.
    let eup_only = db.search("가상읍 평사리 30-2");
    assert_eq!(eup_only.status, Status::Confirmed, "{eup_only:?}");
    assert_eq!(
        eup_only.best().unwrap().mgmt_no(),
        "4799025000100010000000001"
    );

    // 양쪽 동명 법정리에 모두 있는 지번은 모호로 돌려준다.
    let both = db.search("가상읍 평사리 10");
    assert_eq!(both.status, Status::Ambiguous, "{both:?}");
    assert_eq!(both.total, 2);

    // 괄호 없는 `평사리`가 있는 지역은 기존대로 찾는다.
    let plain = db.search("나상군 나상면 평사리 5");
    assert_eq!(plain.status, Status::Confirmed, "{plain:?}");
    assert_eq!(plain.best().unwrap().mgmt_no(), "4899025000100010000000001");
}

#[test]
fn omitted_road_sub_number_returns_ambiguous_candidates_only() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119908000001|별빛로12번길|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119918000001|별빛로12번길|A|01|가상특별시|A|나상구|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|119908000001|01|0|54|7|09981||||0
1199080100100020000000001|119908000001|01|0|20|3|09981||||0
1199080100100030000000001|119908000001|01|0|20|1|09981||||0
1199080100100040000000001|119908000001|01|0|80|1|09981||||0
1199080100100050000000001|119908000001|01|0|80|2|09981||||0
1199080100100060000000001|119908000001|01|0|80|3|09981||||0
1199080100100070000000001|119908000001|01|0|80|4|09981||||0
1199080100100080000000001|119908000001|01|0|80|5|09981||||0
1199080100100090000000001|119908000001|01|0|80|6|09981||||0
1199180100100010000000001|119918000001|01|0|54|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1|1199080100|가상특별시|가상구|새빛동||0|1|0|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|새빛동||0|2|0|1
1199080100100030000000001|1|1199080100|가상특별시|가상구|새빛동||0|3|0|1
1199080100100040000000001|1|1199080100|가상특별시|가상구|새빛동||0|4|0|1
1199080100100050000000001|1|1199080100|가상특별시|가상구|새빛동||0|5|0|1
1199080100100060000000001|1|1199080100|가상특별시|가상구|새빛동||0|6|0|1
1199080100100070000000001|1|1199080100|가상특별시|가상구|새빛동||0|7|0|1
1199080100100080000000001|1|1199080100|가상특별시|가상구|새빛동||0|8|0|1
1199080100100090000000001|1|1199080100|가상특별시|가상구|새빛동||0|9|0|1
1199180100100010000000001|1|1199180100|가상특별시|나상구|나상동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();

    // 다른 지역(`나상구`)에 `별빛로12번길 54` 본번 건물이 있으면 `NotInRegion`이므로
    // 가상구의 부번 후보(`54-7`)로 임의로 넘어가지 않는다.
    assert_eq!(db.search("가상구 별빛로12번길 54").code, Code::NotInRegion);

    // 다른 지역에도 본번(`20`)이 없을 때만 부번 오름차순으로 모호 후보를 보여 준다.
    let multi = db.search("가상구 별빛로12번길 20");
    assert_eq!(multi.status, Status::Ambiguous, "{multi:?}");
    assert_eq!(multi.total, 2);
    assert_eq!(multi.candidates[0].sub_no(), 1);
    assert_eq!(multi.candidates[1].sub_no(), 3);
    assert!(multi.confidence.unwrap() <= 0.85);

    // 부번 후보가 상한(5곳)을 넘으면 노이즈가 커지므로 돌려주지 않는다.
    assert_eq!(db.search("가상구 별빛로12번길 80").code, Code::NoSuchNumber);

    // 부번을 정확히 적으면 확정한다.
    let exact = db.search("가상구 별빛로12번길 54-7");
    assert_eq!(exact.status, Status::Confirmed, "{exact:?}");
    assert_eq!(exact.best().unwrap().mgmt_no(), "1199080100100010000000001");

    // 시군구 없이 또는 `번지` 표기에서는 부번 후보를 찾지 않는다.
    assert_eq!(db.search("별빛로12번길 20").code, Code::NoSuchNumber);
    assert_eq!(
        db.search("가상구 별빛로12번길 20번지").code,
        Code::NoSuchNumber
    );
}

#[test]
fn region_scoped_building_typo_and_partial_match_work_with_guards() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119908000001|가상대로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119918000001|나상대로|A|01|가상특별시|A|나상구|A|나상동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|119908000001|01|0|209|0|09981||||0
1199080100100020000000001|119908000001|01|0|10|0|09981||||0
1199080100100030000000001|119908000001|01|0|12|0|09981||||0
1199080100100040000000001|119908000001|01|0|50|0|09981||||0
1199180100100010000000001|119918000001|01|0|1|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1|1199080100|가상특별시|가상구|새빛동||0|1|0|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|새빛동||0|2|0|1
1199080100100030000000001|1|1199080100|가상특별시|가상구|새빛동||0|3|0|1
1199080100100040000000001|1|1199080100|가상특별시|가상구|새빛동||0|4|0|1
1199180100100010000000001|1|1199180100|가상특별시|나상구|나상동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1199080100|새빛동||09981||정부서울청사|정부서울청사|0
1199080100100020000000001|1199080100|새빛동||09981||주공1단지아파트|주공1단지아파트|1
1199080100100030000000001|1199080100|새빛동||09981||주공2단지아파트|주공2단지아파트|1
1199080100100040000000001|1199080100|새빛동||09981||별빛타워본관|별빛타워본관|0
1199180100100010000000001|1199180100|나상동||09982||별빛타워|별빛타워|0
",
        "extra.txt",
    )
    .unwrap();

    // 정확한 건물명은 기존대로 확정한다.
    let exact = db.search("가상구 정부서울청사");
    assert_eq!(exact.status, Status::Confirmed, "{exact:?}");
    assert_eq!(exact.code, Code::BuildingName);
    assert_eq!(exact.best().unwrap().mgmt_no(), "1199080100100010000000001");

    // 4글자 이상 건물명 1자모 오타: 후보가 1곳이어도 확정하지 않고 모호(신뢰도 상한 ≤ 0.85)로 돌려준다.
    let typo = db.search("가상구 정부서율청사");
    assert_eq!(typo.status, Status::Ambiguous, "{typo:?}");
    assert_eq!(typo.code, Code::MultipleBuildings);
    assert_eq!(typo.total, 1);
    assert_eq!(typo.candidates[0].mgmt_no(), "1199080100100010000000001");
    assert!(typo.confidence.unwrap() <= 0.85);

    // 4글자 이상 앞·뒤 축약 일치 + 상세주소 유지: 부분 일치도 확정하지 않고 모호로 돌려준다.
    let abbr = db.search("가상구 정부청사 3층");
    assert_eq!(abbr.status, Status::Ambiguous, "{abbr:?}");
    assert_eq!(abbr.code, Code::MultipleBuildings);
    assert_eq!(abbr.total, 1);
    assert_eq!(abbr.candidates[0].mgmt_no(), "1199080100100010000000001");
    assert!(abbr.confidence.unwrap() <= 0.85);
    assert_eq!(abbr.detail.text(), "3층");

    // 지역 오타 + 건물명 부분 일치 동시 복원(모호 후보).
    let both = db.search("가상특별시 가상규 정부청사");
    assert_eq!(both.status, Status::Ambiguous, "{both:?}");
    assert_eq!(both.total, 1);
    assert_eq!(both.candidates[0].mgmt_no(), "1199080100100010000000001");
    assert!(both.confidence.unwrap() <= 0.85);

    // 동이 적혀 있으면 2글자 부분 일치도 허용하며, 여럿이면 모호로 돌려준다.
    let multi = db.search("가상구 새빛동 주공");
    assert_eq!(multi.status, Status::Ambiguous, "{multi:?}");
    assert_eq!(multi.total, 2);
    assert!(multi.confidence.unwrap() <= 0.85);

    // 다른 지역에 정확히 같은 이름(`별빛타워`)이 있어도 적은 지역의 부분 일치(`별빛타워본관`)를 모호 후보로 찾는다.
    let cross = db.search("가상구 별빛타워");
    assert_eq!(cross.status, Status::Ambiguous, "{cross:?}");
    assert_eq!(cross.total, 1);
    assert_eq!(cross.candidates[0].mgmt_no(), "1199080100100040000000001");
    assert!(cross.confidence.unwrap() <= 0.85);

    // 지역이 없거나 동 없이 2글자뿐이면 찾지 않는다.
    assert_eq!(db.search("정부청사").status, Status::NotFound);
    assert_eq!(db.search("정부서율청사").status, Status::NotFound);
    assert_eq!(db.search("가상구 주공").status, Status::NotFound);
}

#[test]
fn non_address_noise_and_masked_inputs_are_handled_safely() {
    let mut db = AddressDb::new();
    db.add_text(
        "119908000001|가상대로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||\n",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|119908000001|01|0|209|0|09981||||0
1199080100100020000000001|119908000001|01|0|50|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1|1199080100|가상특별시|가상구|새빛동||0|77|6|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|새빛동||0|10|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1199080100|새빛동||09981||정부서울청사|정부서울청사|0
1199080100100020000000001|1199080100|새빛동||09981||경비실|경비실|0
",
        "extra.txt",
    )
    .unwrap();

    // 대괄호 태그, 전체 대괄호 감싸기, 우편번호 접두, 라벨, 전화번호, 배송 메모(현관 비밀번호 포함)를 정리하고
    // 상세주소(`3층`)만 남긴다.
    for input in [
        "[09981]가상특별시 가상구 가상대로 209 3층",
        "[가상특별시 가상구 가상대로 209 3층]",
        "[배송지] 우)09981 가상특별시 가상구 가상대로 209, 3층 / TEL 02-1234-5678 / 택배함 보관",
        "주소:가상특별시 가상구 가상대로 209 3층 010-1234-5678 문앞에 놔주세요",
        "09981 가상특별시 가상구 가상대로 209 3층 1588-0000 부재시 경비실",
        "가상특별시 가상구 가상대로 209 3층 공동현관 비밀번호 #1234*",
    ] {
        let res = db.search(input);
        assert_eq!(res.status, Status::Confirmed, "{input}: {res:?}");
        assert_eq!(res.best().unwrap().mgmt_no(), "1199080100100010000000001");
        assert_eq!(res.detail.text(), "3층", "{input}: {:?}", res.detail);
        assert!(res.detail.other.is_empty(), "{input}: {:?}", res.detail);
    }

    // `부재시 경비실`은 배송 메모로 제거되어 `경비실` 건물명으로 잘못 확정되지 않는다.
    let memo_only = db.search("가상특별시 가상구 부재시 경비실");
    assert_eq!(memo_only.status, Status::NotFound, "{memo_only:?}");
    assert_eq!(memo_only.code, Code::RegionOnly);

    // `*` 마스킹 주소는 건물명만으로 잘못 확정하지 않는다.
    let masked = db.search("가상특별시 가상구 가상대로 ***, 정부서울청사 *층");
    assert_eq!(masked.status, Status::NotFound, "{masked:?}");

    // 도로명·건물번호가 정상이고 뒤의 호수만 마스킹된 경우는 그대로 찾는다.
    let partial_mask = db.search("가상특별시 가상구 가상대로 209, ***호");
    assert_eq!(partial_mask.status, Status::Confirmed, "{partial_mask:?}");
    assert_eq!(
        partial_mask.best().unwrap().mgmt_no(),
        "1199080100100010000000001"
    );
}

#[test]
fn tier2_suggest_rescues_swapped_omitted_suffix_and_heavy_typos() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119908000001|별빛로|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
119908000002|별빛로12번길|A|01|가상특별시|A|가상구|A|새빛동|A|1|101|0||||
269908000001|별빛로|A|01|나상광역시|A|나상구|A|바다동|A|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|119908000001|01|0|152|0|09981||||0
1199080100100020000000001|119908000002|01|0|54|7|09981||||0
2699080100100010000000001|269908000001|01|0|152|0|49981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100010000000001|1|1199080100|가상특별시|가상구|새빛동||0|1|0|1
1199080100100020000000001|1|1199080100|가상특별시|가상구|새빛동||0|2|0|1
2699080100100010000000001|1|2699080100|나상광역시|나상구|바다동||0|1|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "1199080100100010000000001|1199080100|새빛동||09981||새빛파이낸스센터|새빛파이낸스센터|0\n",
        "extra.txt",
    )
    .unwrap();

    // 1. 순서 뒤바뀜 (`도로명 번호 시도 시군구`)
    let swapped = db.suggest("별빛로 152 가상특별시 가상구", 5);
    assert!(!swapped.is_empty());
    assert_eq!(swapped[0].entry.mgmt_no(), "1199080100100010000000001");

    // 2. 도로명 접미사(`로`) 생략
    let no_suf = db.suggest("가상구 별빛 152", 5);
    assert!(!no_suf.is_empty());
    assert_eq!(no_suf[0].entry.mgmt_no(), "1199080100100010000000001");

    // 3. 음절 자리 바꿈 + 모음 오타 동시 발생 (`별빛로12번길` → `빛밸로12번길`)
    let heavy = db.suggest("가상구 빛밸로12번길 54-7", 5);
    assert!(!heavy.is_empty(), "{heavy:?}");
    assert_eq!(heavy[0].entry.mgmt_no(), "1199080100100020000000001");

    // 4. 건물번호 누락 + 도로명 + 부분 건물명
    let bldg = db.suggest("가상구 별빛로 파이낸스센터", 5);
    assert!(!bldg.is_empty(), "{bldg:?}");
    assert_eq!(bldg[0].entry.mgmt_no(), "1199080100100010000000001");

    // 5. 주소 단서가 없거나 마스킹된 입력에는 빈 목록을 돌려준다.
    for noise in [
        "안녕하세요",
        "010-1234-5678",
        "가상특별시 가상구",
        "가상특별시 가상구 별빛로 ***",
    ] {
        assert!(db.suggest(noise, 5).is_empty(), "{noise}");
    }
}

#[test]
fn english_road_address_official_codes_and_autocomplete_work() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119908000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
119908000002|별빛로12번길|Byeolbit-ro 12beon-gil|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100770006000001|119908000001|01|0|209|0|09981||||0
1199080100100770007000001|119908000001|01|0|20|0|09981||||0
1199080100100770008000001|119908000002|01|0|54|7|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100770006000001|1|1199580100|가상특별시|가상구|새빛동||0|81|2|1
1199080100100770006000001|2|1199580100|가상특별시|가상구|새빛동||0|77|6|0
1199080100100770007000001|1|1199580100|가상특별시|가상구|새빛동||1|15|0|1
1199080100100770008000001|1|1199580100|가상특별시|가상구|새빛동||0|77|8|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "1199080100100770006000001|1199080100|새빛동||09981||가상정부청사|가상정부청사|0\n",
        "extra.txt",
    )
    .unwrap();

    let res = db.search("가상구 별빛대로 209");
    let entry = res.best().unwrap();
    assert_eq!(entry.road_code(), "119908000001");
    assert_eq!(entry.emd_seq(), "01");
    // 관리번호 앞자리(옛 코드 `1199080100`, 옛 지번 77-6)가 아니라 현재 대표지번으로 만든다.
    assert_eq!(entry.legal_dong_code(), "1199580100");
    assert_eq!(entry.pnu(), "1199580100100810002");
    let mountain = db.search("가상구 별빛대로 20");
    assert_eq!(mountain.best().unwrap().pnu(), "1199580100200150000");
    assert_eq!(
        entry.english_road_address(),
        "209, Byeolbit-daero, Gasang-gu, Gasang"
    );

    // 자동완성: 부분 도로명, 도로명+번호 접두, 부분 건물명, 마스킹 차단
    let ac_road = db.autocomplete("가상구 별빛", 5);
    assert!(!ac_road.is_empty(), "{ac_road:?}");
    assert!(ac_road.iter().any(|e| e.road_name() == "별빛대로"));

    let ac_num = db.autocomplete("가상구 별빛대로 20", 5);
    assert!(ac_num.iter().any(|e| e.main_no() == 20));
    assert!(ac_num.iter().any(|e| e.main_no() == 209));

    let ac_bldg = db.autocomplete("가상구 가상정부", 5);
    assert_eq!(ac_bldg.len(), 1);
    assert_eq!(ac_bldg[0].mgmt_no(), "1199080100100770006000001");

    // 마지막 토큰이 시군구 약칭(`가상`)과 겹쳐도 도로명·건물명 접두어로 자동완성한다.
    let ac_overlap = db.autocomplete("가상구 가상", 5);
    assert!(!ac_overlap.is_empty(), "{ac_overlap:?}");

    assert!(db.autocomplete("가상구 별빛대로 ***", 5).is_empty());
}

#[test]
fn legal_code_is_unknown_when_same_place_has_different_codes() {
    let mut db = AddressDb::new();
    db.add_text(
        "119908000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "1199080100100770006000001|119908000001|01|0|209|0|09981||||0
1199080100100770007000001|119908000001|01|0|20|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    // 이름이 같은 장소에 서로 다른 법정동코드가 들어오면 어느 쪽도 고르지 않는다.
    db.add_text(
        "1199080100100770006000001|1|1199080100|가상특별시|가상구|새빛동||0|77|6|1
1199080100100770007000001|1|1199580100|가상특별시|가상구|새빛동||0|77|7|1
",
        "jibun.txt",
    )
    .unwrap();

    let res = db.search("가상구 별빛대로 209");
    let entry = res.best().unwrap();
    assert_eq!(entry.legal_dong_code(), "");
    assert_eq!(entry.pnu(), "");
}

#[test]
fn fullwidth_digits_and_hyphen_match_road_and_jibun() {
    let mut db = AddressDb::new();
    db.add_text(
        "119908000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛1가|Saebit1ga|1|101|0||||\n",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100770006000001|119908000001|01|0|209|1|09981||||0
1199080100100770007000001|119908000001|01|0|15|0|09981||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199080100100770006000001|1|1199080100|가상특별시|가상구|새빛1가||0|77|6|1
1199080100100770007000001|1|1199080100|가상특별시|가상구|새빛1가||1|10|2|1
",
        "jibun.txt",
    )
    .unwrap();

    // 전각 도로명 건물번호(본번·부번·붙여 쓰기)
    let r1 = db.search("가상특별시 가상구 별빛대로 ２０９－１");
    assert_eq!(r1.status, Status::Confirmed);
    assert_eq!(r1.best().unwrap().mgmt_no(), "1199080100100770006000001");

    let r2 = db.search("가상특별시 가상구 별빛대로１５");
    assert_eq!(r2.status, Status::Confirmed);
    assert_eq!(r2.best().unwrap().mgmt_no(), "1199080100100770007000001");

    // 전각 지번(동 이름 안의 전각 숫자와 산 지번 포함)
    let r3 = db.search("가상특별시 가상구 새빛１가 ７７－６");
    assert_eq!(r3.status, Status::Confirmed);
    assert_eq!(r3.best().unwrap().mgmt_no(), "1199080100100770006000001");

    let r4 = db.search("가상특별시 가상구 새빛１가 산 １０－２");
    assert_eq!(r4.status, Status::Confirmed);
    assert_eq!(r4.best().unwrap().mgmt_no(), "1199080100100770007000001");

    // 본번 0은 전각이어도 읽지 않는다.
    let r5 = db.search("가상특별시 가상구 새빛１가 ０");
    assert_eq!(r5.status, Status::NotFound);
}

#[test]
fn building_name_narrowing_scopes_shop_guard_to_same_site() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119909000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
119909000002|달빛로|Dalbit-ro|01|가상특별시|Gasang|가상구|Gasang-gu|달빛동|Dalbit-dong|1|102|0||||
119910000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|누리구|Nuri-gu|누리동|Nuri-dong|1|103|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100100000000001|119909000001|01|0|10|0|09981||||0
1199090100100100000000002|119909000002|01|0|20|0|09982||||0
1199100100100100000000001|119910000001|01|0|10|0|09983||||0
",
        "address.txt",
    )
    .unwrap();
    // 행정동 `새빛동`이 법정동 `새빛동`과 `달빛동`을 함께 관할하며, 두 법정동 모두 10번지가 있다.
    db.add_text(
        "\
1199090100100100000000001|1|1199090100|가상특별시|가상구|새빛동||0|10|0|1
1199090100100100000000002|1|1199090200|가상특별시|가상구|달빛동||0|10|0|1
1199100100100100000000001|1|1199100100|가상특별시|누리구|누리동||0|10|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100100000000001|1199095100|새빛동|09981|||가상하늘채|가상하늘채|1
1199090100100100000000002|1199095100|새빛동|09982|||||0
1199100100100100000000001|1199105100|누리동|09983|||||0
",
        "extra.txt",
    )
    .unwrap();

    // 다른 법정동(`달빛동 10`)의 무명 건물은 `새빛동 10 가상하늘채`의 단지 상가가 아니므로 확정된다.
    let by_jibun = db.search("가상특별시 가상구 새빛동 10 가상하늘채");
    assert_eq!(by_jibun.status, Status::Confirmed, "{by_jibun:?}");
    assert_eq!(
        by_jibun.best().unwrap().mgmt_no(),
        "1199090100100100000000001"
    );

    // 도로명 경로에서도 다른 시군구(`누리구`)의 무명 건물은 상가로 보지 않아 확정된다.
    let by_road = db.search("가상특별시 별빛대로 10 가상하늘채");
    assert_eq!(by_road.status, Status::Confirmed, "{by_road:?}");
    assert_eq!(
        by_road.best().unwrap().mgmt_no(),
        "1199090100100100000000001"
    );
}

#[test]
fn building_name_narrowing_strips_glued_floor_without_bypassing_shop_guard() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119909000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
119909000002|달빛로|Dalbit-ro|01|가상특별시|Gasang|가상구|Gasang-gu|달빛동|Dalbit-dong|1|102|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100500000000001|119909000001|01|0|50|0|09981||||0
1199090100100500000000002|119909000001|01|0|52|0|09981||||0
1199090100100600000000001|119909000001|01|0|60|0|09981||||0
1199090100100600000000002|119909000002|01|0|60|0|09982||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100500000000001|1|1199090100|가상특별시|가상구|새빛동||0|50|0|1
1199090100100500000000002|1|1199090100|가상특별시|가상구|새빛동||0|50|0|1
1199090100100600000000001|1|1199090100|가상특별시|가상구|새빛동||0|60|0|1
1199090100100600000000002|1|1199090200|가상특별시|가상구|달빛동||0|60|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100500000000001|1199095100|새빛동|09981|||별빛아파트|별빛아파트|1
1199090100100500000000002|1199095100|새빛동|09981|||별빛상가|별빛상가|0
1199090100100600000000001|1199095100|새빛동|09981|||누리빌딩|누리빌딩|0
1199090100100600000000002|1199095100|새빛동|09982|||||0
",
        "extra.txt",
    )
    .unwrap();

    // 건물명 뒤에 층·호가 공백 없이 붙은 경우(`누리빌딩1층`)는 건물명을 읽어 좁힌다.
    let glued = db.search("가상특별시 가상구 새빛동 60 누리빌딩1층");
    assert_eq!(glued.status, Status::Confirmed, "{glued:?}");
    assert_eq!(glued.best().unwrap().mgmt_no(), "1199090100100600000000001");

    // 같은 법정동 안의 상가 보호는 층·호가 붙어도 그대로 유지한다.
    let guarded = db.search("가상특별시 가상구 새빛동 50 별빛아파트1층");
    assert_eq!(guarded.status, Status::Ambiguous, "{guarded:?}");

    // `상가`를 붙여 쓴 토큰(`별빛아파트상가105호`)은 `상가`를 떼어 내 아파트로 오확정하지 않는다.
    let safe = db.search("가상특별시 가상구 새빛동 50 별빛아파트상가105호");
    assert_eq!(safe.status, Status::Ambiguous, "{safe:?}");
}

#[test]
fn postal_code_narrows_ambiguous_candidates_safely() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119909000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
119909000002|달빛로|Dalbit-ro|01|가상특별시|Gasang|가상구|Gasang-gu|달빛동|Dalbit-dong|1|102|0||||
119910000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|누리구|Nuri-gu|누리동|Nuri-dong|1|103|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100900000000001|119909000001|01|0|90|0|09981||||0
1199090100100900000000002|119909000002|01|0|90|0|09982||||0
1199100100100900000000001|119910000001|01|0|90|0|09983||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100900000000001|1|1199090100|가상특별시|가상구|새빛동||0|90|0|1
1199090100100900000000002|1|1199090200|가상특별시|가상구|달빛동||0|90|0|1
1199100100100900000000001|1|1199100100|가상특별시|누리구|누리동||0|90|0|1
",
        "jibun.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100900000000001|1199095100|새빛동|09981|||가상회관|가상회관|0
1199090100100900000000002|1199095100|새빛동|09982|||가상회관|가상회관|0
1199100100100900000000001|1199105100|누리동|09983|||누리회관|누리회관|0
",
        "extra.txt",
    )
    .unwrap();

    // 지번(법정동·행정동 중복): `[09981]`로 확정
    let jibun_zip = db.search("[09981] 가상특별시 가상구 새빛동 90");
    assert_eq!(jibun_zip.status, Status::Confirmed, "{jibun_zip:?}");
    assert_eq!(
        jibun_zip.best().unwrap().mgmt_no(),
        "1199090100100900000000001"
    );

    // 도로명(시군구 생략): `우)09983`으로 확정
    let road_zip = db.search("우)09983 가상특별시 별빛대로 90");
    assert_eq!(road_zip.status, Status::Confirmed, "{road_zip:?}");
    assert_eq!(
        road_zip.best().unwrap().mgmt_no(),
        "1199100100100900000000001"
    );

    // 건물명 단독 조회: `09982`로 확정
    let name_zip = db.search("09982 가상특별시 가상구 가상회관");
    assert_eq!(name_zip.status, Status::Confirmed, "{name_zip:?}");
    assert_eq!(
        name_zip.best().unwrap().mgmt_no(),
        "1199090100100900000000002"
    );

    // 맞지 않는 우편번호는 무시하며 없음으로 바꾸지 않는다.
    let wrong_zip = db.search("[99999] 가상특별시 가상구 새빛동 90");
    assert_eq!(wrong_zip.status, Status::Ambiguous, "{wrong_zip:?}");

    // 한 칸에 두 주소가 적힌 입력은 우편번호가 있어도 확정하지 않는다.
    let two_addr = db.search("[09981] 가상특별시 가상구 별빛대로 90, 가상특별시 가상구 달빛로 90");
    assert_eq!(two_addr.status, Status::Ambiguous, "{two_addr:?}");
}

#[test]
fn postal_code_narrowing_keeps_reason_and_updates_count() {
    let mut db = AddressDb::new();
    db.add_text(
        "\
119909000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|가상구|Gasang-gu|새빛동|Saebit-dong|1|101|0||||
119910000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|누리구|Nuri-gu|누리동|Nuri-dong|1|102|0||||
119911000001|별빛대로|Byeolbit-daero|01|가상특별시|Gasang|한빛구|Hanbit-gu|한빛동|Hanbit-dong|1|103|0||||
",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100900000000001|119909000001|01|0|90|0|09981||||0
1199100100100900000000001|119910000001|01|0|90|0|09981||||0
1199110100100900000000001|119911000001|01|0|90|0|09983||||0
",
        "address.txt",
    )
    .unwrap();
    db.add_text(
        "\
1199090100100900000000001|1|1199090100|가상특별시|가상구|새빛동||0|90|0|1
1199100100100900000000001|1|1199100100|가상특별시|누리구|누리동||0|90|0|1
1199110100100900000000001|1|1199110100|가상특별시|한빛구|한빛동||0|90|0|1
",
        "jibun.txt",
    )
    .unwrap();

    let without_zip = db.search("가상특별시 별빛대로 90");
    assert_eq!(without_zip.status, Status::Ambiguous, "{without_zip:?}");
    let reason = without_zip.reason.clone().unwrap();
    assert!(reason.contains("3곳"), "{reason}");

    // 우편번호로 3곳에서 2곳으로 좁혀도 사유 문구는 그대로 두고 후보 수만 고친다.
    let with_zip = db.search("우)09981 가상특별시 별빛대로 90");
    assert_eq!(with_zip.status, Status::Ambiguous, "{with_zip:?}");
    assert_eq!(with_zip.candidates.len(), 2, "{with_zip:?}");
    assert_eq!(with_zip.reason, Some(reason.replace("3곳", "2곳")));
}
