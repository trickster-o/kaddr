//! 가상 주소DB(tests/fixtures/sample)를 읽어 전체 흐름을 확인한다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use barojuso_core::{AddressDb, RoadQuery, Stats, check_dir};

fn sample_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample")
}

fn load() -> AddressDb {
    AddressDb::load_dir(sample_dir()).expect("sample data loads")
}

#[test]
fn loads_every_table() {
    assert_eq!(
        load().stats(),
        Stats {
            road_codes: 4,
            road_addresses: 7,
            jibuns: 7,
            extra_infos: 6,
            orphan_addresses: 0,
        }
    );
}

#[test]
fn formats_every_active_address() {
    let db = load();
    let mut got: Vec<String> = db.entries().map(|e| e.road_address()).collect();
    got.sort();
    let mut want = vec![
        "서울특별시 가상구 가나다로 12 (가상동)",
        "서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)",
        "서울특별시 가상구 마바사길 지하 7 (가상동)",
        "경기도 가상군 가상읍 아자차로 101",
        "경기도 가상군 가상읍 아자차로 103-2 (가상마을아파트)",
        "세종특별자치시 하늘대로 50 (새빛동)",
    ];
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn abolished_address_is_excluded() {
    let db = load();
    let found = db.find_by_road(&RoadQuery {
        road_name: "가나다로",
        main_no: 99,
        ..Default::default()
    });
    assert!(found.is_empty());
}

#[test]
fn finds_by_road_name_and_number_with_jibun_and_postal_code() {
    let db = load();
    let found = db.find_by_road(&RoadQuery {
        road_name: "가나다로",
        main_no: 15,
        sub_no: 3,
        ..Default::default()
    });
    assert_eq!(found.len(), 1);
    let entry = found[0];
    assert_eq!(
        entry.road_address(),
        "서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)"
    );
    assert_eq!(
        entry.jibun_address().as_deref(),
        Some("서울특별시 가상구 가상동 130")
    );
    assert_eq!(entry.postal_code(), "09902");
}

#[test]
fn representative_jibun_wins_over_related_jibun() {
    let db = load();
    let entry = db.get("1199010100100010000000001").expect("entry exists");
    assert_eq!(entry.jibuns().count(), 2);
    assert_eq!(
        entry.jibun_address().as_deref(),
        Some("서울특별시 가상구 가상동 123-4")
    );
}

#[test]
fn mountain_and_ri_jibun() {
    let db = load();
    let seoul = db.get("1199010100100030000000001").unwrap();
    assert_eq!(
        seoul.jibun_address().as_deref(),
        Some("서울특별시 가상구 가상동 산 7")
    );
    let gyeonggi = db.get("4199025000100010000000001").unwrap();
    assert_eq!(
        gyeonggi.jibun_address().as_deref(),
        Some("경기도 가상군 가상읍 가상리 456")
    );
}

#[test]
fn sido_filter_narrows_results() {
    let db = load();
    let query = |sido| RoadQuery {
        sido: Some(sido),
        road_name: "하늘대로",
        main_no: 50,
        ..Default::default()
    };
    assert_eq!(db.find_by_road(&query("세종특별자치시")).len(), 1);
    assert_eq!(db.find_by_road(&query("서울특별시")).len(), 0);
}

/// 실제 배포 파일이 CP949일 수 있어서, 같은 데이터를 CP949로 바꿔 저장해도 똑같이 읽히는지 본다.
#[test]
fn cp949_files_load_the_same_as_utf8() {
    let tmp = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(sample_dir()).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let (encoded, _, had_unmappable) = encoding_rs::EUC_KR.encode(&text);
        assert!(
            !had_unmappable,
            "{} has characters CP949 cannot hold",
            path.display()
        );
        std::fs::write(tmp.path().join(path.file_name().unwrap()), &encoded).unwrap();
    }
    let cp949 = AddressDb::load_dir(tmp.path()).unwrap();
    let utf8 = load();
    assert_eq!(cp949.stats(), utf8.stats());
    let mut a: Vec<String> = cp949.entries().map(|e| e.road_address()).collect();
    let mut b: Vec<String> = utf8.entries().map(|e| e.road_address()).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
}

/// 가상 데이터에 안내 파일을 섞은 폴더를 만든다. 실제 배포 폴더에는 `[자료건수]...txt`가 들어 있다.
fn sample_with_notice() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    for entry in std::fs::read_dir(sample_dir()).expect("sample dir") {
        let path = entry.expect("entry").path();
        std::fs::copy(&path, dir.path().join(path.file_name().unwrap())).expect("copy");
    }
    std::fs::write(
        dir.path().join("[자료건수]안내.txt"),
        "자료 건수 안내\n도로명코드 4건\n",
    )
    .expect("write notice");
    dir
}

#[test]
fn load_skips_files_that_are_not_address_db() {
    let dir = sample_with_notice();
    let (db, report) = AddressDb::load_dir_with_report(dir.path()).expect("loads");
    assert_eq!(db.stats().road_addresses, 7);
    assert_eq!(report.loaded.len(), 4);
    assert_eq!(report.skipped.len(), 1);
    assert!(report.skipped[0].ends_with("[자료건수]안내.txt"));
}

#[test]
fn check_reports_counts_and_links() {
    let dir = sample_with_notice();
    let r = check_dir(dir.path()).expect("checks");

    assert_eq!(r.files.len(), 4);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.road_codes, 4);
    assert_eq!(r.road_addresses, 7);
    assert_eq!(r.jibuns, 7);
    assert_eq!(r.representative_jibuns, 6);
    assert_eq!(r.extra_infos, 6);
    assert_eq!(r.mgmt_no_lengths, BTreeMap::from([(25, 7)]));
    assert_eq!(
        r.addresses_by_sido,
        BTreeMap::from([
            ("경기도".to_string(), 2),
            ("서울특별시".to_string(), 4),
            ("세종특별자치시".to_string(), 1),
        ])
    );

    // 연결이 끊긴 곳은 폐지된 주소 한 건뿐이다 (지번·부가정보를 일부러 넣지 않았다).
    assert_eq!(r.abolished_addresses, 1);
    assert_eq!(r.orphan_addresses, 0);
    assert_eq!(r.duplicate_addresses, 0);
    assert_eq!(r.duplicate_road_codes, 0);
    assert_eq!(r.jibuns_without_address, 0);
    assert_eq!(r.extras_without_address, 0);
    assert_eq!(r.addresses_without_representative_jibun, 1);
    assert_eq!(r.addresses_without_extra, 1);
    assert_eq!(r.problems().len(), 3);
}

#[test]
fn get_finds_every_address_by_management_number_and_marks_abolished() {
    let db = load();
    for entry in db.entries() {
        let found = db.get(&entry.mgmt_no()).expect("current address is found");
        assert_eq!(found.mgmt_no(), entry.mgmt_no());
        assert!(!found.is_abolished());
    }
    let abolished = db
        .get("1199010100100040000000001")
        .expect("abolished row is kept");
    assert!(abolished.is_abolished());
    assert!(db.get("1199010100199990000000001").is_none());
    assert!(db.get("관리번호").is_none());
}
