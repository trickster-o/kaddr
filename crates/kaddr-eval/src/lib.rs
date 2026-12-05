//! kaddr 정확도 측정 도구.
//!
//! 1. [`generate`]: 실제 주소DB에서 주소를 뽑아 변형한 합성 테스트셋을 만든다.
//! 2. [`evaluate`]: 테스트셋의 입력을 검색해서 변형별 정확도를 집계한다.
//!
//! 테스트셋과 결과 파일은 저장소에 커밋하지 않는다.

pub mod report;
pub mod rng;
pub mod variants;

use kaddr_core::{AddressDb, AddressEntry};

use crate::report::{Case, Report};
use crate::rng::Rng;

/// 주소 `count`개를 뽑아 변형마다 테스트 한 건씩 만든다. 같은 DB와 시드면 결과가 같다.
pub fn generate(db: &AddressDb, count: usize, seed: u64) -> Vec<Case> {
    let entries: Vec<AddressEntry<'_>> = db.entries().collect();
    let mut rng = Rng::new(seed);
    let mut picked = rng.sample_indices(entries.len(), count);
    // 뽑은 순서가 아니라 DB 순서로 두면 파일을 비교하기 쉽다.
    picked.sort_unstable();
    let mut cases = Vec::new();
    for i in picked {
        let entry = &entries[i];
        for v in variants::variants(entry, &mut rng) {
            cases.push(Case {
                kind: v.kind.code().to_owned(),
                expected: entry.mgmt_no(),
                input: v.input,
                detail: v.detail,
            });
        }
    }
    cases
}

/// 테스트셋을 검색해서 집계한다. 변형마다 실패 예를 `keep_misses`개까지 모은다.
pub fn evaluate(db: &AddressDb, cases: &[Case], keep_misses: usize) -> Report {
    let mut report = Report::new(keep_misses);
    for case in cases {
        let result = db.search(&case.input);
        report.add(case, &result);
    }
    report
}
