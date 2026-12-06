//! 가상 주소DB로 테스트셋 생성과 측정 전체 흐름을 확인한다.

use std::path::Path;

use kaddr_core::AddressDb;
use kaddr_eval::report::{ROWS_HEADER, read_cases, read_cases_with_lines, write_cases};
use kaddr_eval::{evaluate, evaluate_rows, generate};

fn sample() -> AddressDb {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kaddr-core/tests/fixtures/sample");
    AddressDb::load_dir(dir).expect("sample data loads")
}

#[test]
fn same_seed_gives_same_test_set() {
    let db = sample();
    assert_eq!(generate(&db, 4, 9), generate(&db, 4, 9));
    assert_ne!(generate(&db, 6, 1), generate(&db, 6, 2));
}

#[test]
fn generates_each_applicable_variant() {
    let db = sample();
    // 가상 데이터의 폐지되지 않은 주소는 6건이다. 더 달라고 해도 6건만 뽑는다.
    let cases = generate(&db, 100, 1);
    let count = |kind: &str| cases.iter().filter(|c| c.kind == kind).count();
    assert_eq!(count("standard"), 6);
    assert_eq!(count("jibun"), 6);
    assert_eq!(count("typo"), 6);
    assert_eq!(count("typo_glued"), 6);
    assert_eq!(count("typo_glued_all"), 6);
    assert_eq!(count("typo_missing"), 6);
    assert_eq!(count("typo_extra"), 6);
    assert_eq!(count("typo_two_jamo"), 6);
    // 시도 약칭은 세 시도 모두 있다. 옛 시도명은 강원·전북에만 있어서 0건이다.
    assert_eq!(count("sido_short"), 6);
    assert_eq!(count("old_sido"), 0);
    assert_eq!(count("no_sigungu"), 6);
    assert_eq!(count("short_no_sigungu"), 6);
    assert_eq!(count("old_no_sigungu"), 0);
    // 가상 데이터는 모든 주소에 시군구 건물명이 있다.
    assert_eq!(count("name_only"), 6);
    assert_eq!(count("jibun_name"), 6);
    assert_eq!(count("no_sigungu_name"), 6);
    // `번지` 변형. 부번을 호로 쓰는 변형은 대표지번에 부번이 있는 주소(가상동 123-4, 가상리 460-1)만 있다.
    assert_eq!(count("jibun_beonji"), 6);
    assert_eq!(count("road_beonji"), 6);
    assert_eq!(count("jibun_beonji_ho"), 2);
    assert!(
        cases
            .iter()
            .any(|c| c.input == "경기도 가상군 가상읍 가상리 460번지 1호")
    );
    // 결과가 없어야 하는 입력. 다른 시도는 이 DB의 세 시도 중에서 고른다.
    for kind in [
        "missing_number",
        "region_only",
        "no_such_number",
        "not_in_region",
    ] {
        assert_eq!(count(kind), 6, "{kind}");
    }
    assert!(
        cases
            .iter()
            .filter(|c| c.kind == "region_only")
            .all(|c| c.expected == "-")
    );
    assert!(
        cases
            .iter()
            .any(|c| c.input == "서울특별시 가상구 가나다로 10015")
    );
    assert!(
        cases
            .iter()
            .any(|c| c.input == "서울특별시 가상구 가상빌딩")
    );
    assert!(
        cases
            .iter()
            .any(|c| c.input == "경기도 가상군 가상읍 가상리 460-1 가상마을아파트")
    );
    assert!(cases.iter().any(|c| c.input == "서울특별시 가나다로 15-3"));
    assert!(cases.iter().any(|c| c.input == "경기 아자차로 101"));
    assert!(cases.iter().any(|c| c.input == "서울 마바사길 지하 7"));
    assert!(
        cases
            .iter()
            .any(|c| c.input == "서울특별시 가상구 가나다로15-3")
    );
    assert!(
        cases
            .iter()
            .any(|c| c.input.starts_with("서울특별시 가상구 가나다로 15-3, ")
                && c.input.ends_with("호 (가상동, 가상파크)"))
    );
}

#[test]
fn baseline_scores() {
    let db = sample();
    let cases = generate(&db, 100, 1);

    let mut buf = Vec::new();
    write_cases(&mut buf, &cases).unwrap();
    let cases = read_cases(buf.as_slice()).unwrap();

    let report = evaluate(&db, &cases, 2);
    let tally = |kind: &str| *report.tally(kind).unwrap();

    // 공식 표기는 모두 확정이고 맞아야 한다.
    let standard = tally("standard");
    assert_eq!(
        (standard.n, standard.confirmed, standard.confirmed_correct),
        (6, 6, 6)
    );
    // 공식 상세주소 표기(쉼표)를 찾는다.
    let official = tally("detail_official");
    assert_eq!((official.n, official.confirmed_correct), (6, 6));
    // 붙여 쓴 도로명·건물번호를 찾는다.
    let glued = tally("no_space");
    assert_eq!((glued.n, glued.confirmed_correct), (6, 6));
    // 지번주소 입력을 찾는다.
    let jibun = tally("jibun");
    assert_eq!((jibun.n, jibun.confirmed_correct), (6, 6));
    // 도로명·지번 없이 건물명만 적어도 찾는다.
    let by_name = tally("name_only");
    assert_eq!((by_name.n, by_name.confirmed_correct), (6, 6));
    // `번지`를 붙인 지번과 도로명 건물번호를 찾는다.
    for kind in ["jibun_beonji", "jibun_beonji_ho", "road_beonji"] {
        let t = tally(kind);
        assert_eq!(t.confirmed_correct, t.n, "{kind}");
    }
    // 도로명의 한 자모 오타, 한 글자 빠짐·겹침, 자모 둘 오타는 고쳐 읽는다 (붙여 쓴 입력 포함).
    for kind in [
        "typo",
        "typo_glued",
        "typo_glued_all",
        "typo_missing",
        "typo_extra",
        "typo_two_jamo",
    ] {
        let t = tally(kind);
        assert_eq!((t.n, t.confirmed_correct), (6, 6), "{kind}");
    }
    // 확정했는데 틀린 경우는 없어야 한다.
    let total = report.total();
    assert_eq!(total.confirmed, total.confirmed_correct);
    // 결과가 없어야 하는 입력은 따로 세고, 모두 없음이면서 기대한 처리 코드여야 한다.
    assert_eq!(total.n, cases.iter().filter(|c| c.expected != "-").count());
    for kind in [
        "missing_number",
        "region_only",
        "no_such_number",
        "not_in_region",
    ] {
        let t = report.negative_tally(kind).unwrap();
        assert_eq!((t.n, t.not_found, t.code_ok), (6, 6, 6), "{kind}");
    }
    assert!(report.negative_table().contains("| 지역만 |"));
    assert!(report.code_table().contains("| `road` |"));

    let table = report.table();
    assert!(table.contains("| 공식 표기 |"));
    assert!(
        !table.contains("옛 시도명"),
        "0건인 변형은 표에 넣지 않는다"
    );
    // 샘플 데이터의 변형은 모두 1순위로 찾는다. 실패 예 형식은 `report` 단위 테스트에서 본다.
    let misses = report.misses();
    assert!(misses.is_empty(), "{misses}");
}

#[test]
fn rows_dump_has_expected_columns_and_omits_input() {
    let db = sample();
    let cases = generate(&db, 100, 1);

    let mut tsv = Vec::new();
    write_cases(&mut tsv, &cases).unwrap();
    let numbered = read_cases_with_lines(tsv.as_slice()).unwrap();
    assert_eq!(numbered.len(), cases.len());
    // 주석 줄과 머리줄 다음이므로 첫 테스트는 3번째 줄이다.
    assert_eq!(numbered[0].0, 3);

    let mut rows_buf = Vec::new();
    let report = evaluate_rows(&db, &numbered, 0, &mut rows_buf).unwrap();
    assert_eq!(report.total().confirmed, report.total().confirmed_correct);

    let text = String::from_utf8(rows_buf).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(ROWS_HEADER));
    let data_lines: Vec<&str> = lines.collect();
    assert_eq!(data_lines.len(), cases.len());

    // 입력 문자열은 어떤 행에도 기록되지 않는다.
    for forbidden in ["가나다로", "가상빌딩", "마바사길"] {
        assert!(!text.contains(forbidden), "{forbidden} leaked into rows");
    }

    for (line, (expected_line, case)) in data_lines.iter().zip(&numbered) {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 8, "{line}");
        assert_eq!(cols[0], expected_line.to_string());
        assert_eq!(cols[1], case.kind);
        assert_eq!(cols[2], case.expected);
        assert!(matches!(cols[3], "확정" | "모호" | "없음"), "{line}");
        if cols[3] == "없음" {
            assert_eq!(cols[5], "", "{line}");
            assert_eq!(cols[6], "0", "{line}");
            assert_eq!(cols[7], "", "{line}");
        } else {
            assert_eq!(cols[5].len(), 25, "{line}");
            let p: f64 = cols[7].parse().expect("valid confidence float");
            assert!((0.0..=1.0).contains(&p), "{line}");
        }
    }
}
