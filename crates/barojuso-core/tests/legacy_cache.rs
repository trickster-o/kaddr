//! 예전 버전으로 만든 캐시(v1~v3)를 지금 버전이 그대로 읽는지 확인한다.
//!
//! `tests/fixtures/legacy-cache/sample-vN.idx`는 해당 캐시 버전을 쓰던 시점의 `baro build`로
//! `tests/fixtures/sample`을 저장한 파일이다. 캐시 형식을 바꿀 때 이 파일은 다시 만들지 않는다.
//!
//! 예전 형식에 없던 값은 빈 값으로 읽힌다.
//! - v1: 영문 도로명주소, 법정동코드·PNU 없음
//! - v2: 법정동코드·PNU 없음

use std::path::{Path, PathBuf};

use barojuso_core::{AddressDb, AddressEntry, MatchResult};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

const QUERIES: &[&str] = &[
    "가상구 가나다로 12, 3층",
    "서울 가상구 가나다로 15-3 101동 1203호",
    "가상동 130",
    "가상구 마바사길 지하 7",
    "경기 가상군 가상읍 아자차로 101",
    "아자차로 103-2",
    "세종 하늘대로 50",
    "가상파크",
    "가상구 가나다러 12",
    "없는시 없는구 없는로 999",
];

/// 해당 캐시 버전에 들어 있는 값만 모은다.
fn entry_fields(e: &AddressEntry<'_>, version: u32) -> Vec<String> {
    let mut fields = vec![
        e.mgmt_no().to_string(),
        e.road_address(),
        e.jibun_address().unwrap_or_default(),
        e.postal_code().to_string(),
        e.road_code().to_string(),
        e.admin_dong_name().to_string(),
        e.building_name().to_string(),
    ];
    if version >= 2 {
        fields.push(e.english_road_address());
    }
    if version >= 3 {
        fields.push(e.legal_dong_code().to_string());
        fields.push(e.pnu().to_string());
    }
    fields
}

fn summary(result: &MatchResult<'_>, version: u32) -> String {
    let candidates: Vec<Vec<String>> = result
        .candidates
        .iter()
        .map(|e| entry_fields(e, version))
        .collect();
    format!(
        "{:?} {:?} {:?} {:?} {:?}",
        result.status,
        result.code,
        result.confirmed_normalized(),
        result.total,
        candidates
    )
}

#[test]
fn legacy_caches_load_and_search_like_the_source_folder() {
    let source = AddressDb::load_dir(fixtures().join("sample")).expect("sample loads");
    for version in 1..=3u32 {
        let path = fixtures().join(format!("legacy-cache/sample-v{version}.idx"));

        let meta = AddressDb::read_cache_meta(&path).expect("meta");
        assert_eq!(meta.cache_version, version);
        assert_eq!(meta.base_date, None);

        let db = AddressDb::load_cache(&path)
            .unwrap_or_else(|e| panic!("v{version} 캐시를 읽지 못했습니다: {e}"));
        assert_eq!(db.stats(), source.stats(), "v{version}");
        assert_eq!(db.meta().cache_version, version);
        for q in QUERIES {
            let result = db.search(q);
            assert_eq!(
                summary(&result, version),
                summary(&source.search(q), version),
                "v{version} 캐시에서 {q:?} 결과가 다릅니다"
            );
            for e in &result.candidates {
                if version < 2 {
                    assert_eq!(e.english_road_address(), "", "v{version}");
                }
                if version < 3 {
                    assert!(
                        e.legal_dong_code().is_empty() && e.pnu().is_empty(),
                        "v{version}"
                    );
                }
            }
        }
    }
}
