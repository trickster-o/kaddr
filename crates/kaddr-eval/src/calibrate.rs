//! 신뢰도 보정 표 생성과 교차 검증.
//!
//! 검색 과정에서 모은 범주형 신호([`ConfidenceKey`])별 1순위 정답률을 계층적 베타-이항
//! 사후 평균으로 추정한다:
//!
//! `p = (k + m * p_parent) / (n + m)`
//!
//! 최상위(`BucketKey::Code`)는 라플라스 사전 `(k + 1) / (n + 2)`로 추정하고, 하위 단계
//! (`Core` → `Detail` → `Full`)는 상위 버킷 확률 `p_parent` 쪽으로 사전 강도 `m`만큼 당긴다.
//! 주 데이터(실데이터 Dev)에 거의 없는 처리 코드(`corrected_road`, `multiple_regions` 등)만
//! 보조 데이터(합성)로 채우며, 보조 데이터로만 채운 버킷에는 상한 [`SYNTHETIC_CAP`]을 둔다.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use kaddr_core::AddressDb;
use kaddr_core::search::confidence::{
    BucketKey, ConfidenceKey, OutcomeCode, TableEntry, lookup_in,
};

use crate::report::{CalibrationStats, Case, NO_ANSWER};

/// 하위 버킷을 상위 버킷 확률 쪽으로 당기는 사전 강도 (`m`).
///
/// 표본 20건에서 관측 비율과 상위 버킷 사전 확률이 같은 비중(50:50)을 갖는다.
/// 소수 표본 버킷의 과적합을 막고, 수백 건 이상인 버킷은 관측 비율을 그대로 따른다.
pub const PRIOR_STRENGTH: f64 = 20.0;

/// 합성 데이터로만 보정한 버킷의 신뢰도 상한.
/// 합성 오타는 실제 오타 분포와 다르다는 가정을 반영한다.
pub const SYNTHETIC_CAP: f64 = 0.99;

/// 주 데이터 보정 버킷의 확률 하한·상한 (추정치이므로 0·1 단정을 피한다).
const PROB_MIN: f64 = 0.0001;
const PROB_MAX: f64 = 0.9999;

/// 처리 코드 최상위 버킷을 주 데이터만으로 보정하기 위한 최소 표본 수.
/// 이보다 적고 보조 데이터(합성)가 있으면 보조 데이터로 채우고 상한을 둔다.
/// (하위 오타 유형 등이 충분히 모이지 않은 10여 건 표본으로 보조 사다리를 덮어쓰지 않도록 15건으로 둔다.)
const MIN_PRIMARY_ROOT: u32 = 15;

const ALL_OUTCOMES: [OutcomeCode; 6] = [
    OutcomeCode::Road,
    OutcomeCode::Jibun,
    OutcomeCode::BuildingName,
    OutcomeCode::CorrectedRoad,
    OutcomeCode::MultipleRegions,
    OutcomeCode::MultipleBuildings,
];

/// 보정에 쓰는 관측 1건 (주소 문자열이나 관리번호는 담지 않는다).
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    /// 테스트셋 파일의 1-based 행 번호 (교차 검증 분할 `line % folds`용)
    pub line: usize,
    /// 검색 신호 버킷 키
    pub key: ConfidenceKey,
    /// 1순위 후보가 정답인지
    pub correct: bool,
    /// 상태가 `Confirmed`인지
    pub confirmed: bool,
}

/// 관측 수집 결과.
#[derive(Debug, Default)]
pub struct Collected {
    /// `confidence`가 `Some`인 정답 있는 행
    pub samples: Vec<Sample>,
    /// `NotFound`라서 `confidence`가 `None`인 정답 있는 행 수
    pub unscored: usize,
}

/// 테스트셋에서 정답이 있는 행의 신뢰도 신호와 1순위 정답 여부를 모은다.
/// 결과가 없어야 하는 행(`expected == "-"`)은 보정에서 뺀다.
pub fn collect_samples(db: &AddressDb, cases: &[(usize, Case)]) -> Collected {
    let mut out = Collected::default();
    for (line, case) in cases {
        if case.expected == NO_ANSWER {
            continue;
        }
        let (result, key) = db.search_with_signals(&case.input);
        let Some(key) = key else {
            out.unscored += 1;
            continue;
        };
        let correct = result.best().is_some_and(|e| e.mgmt_no() == case.expected);
        out.samples.push(Sample {
            line: *line,
            key,
            correct,
            confirmed: result.status == kaddr_core::Status::Confirmed,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    n: u32,
    k: u32,
}

impl Counts {
    fn add(&mut self, correct: bool) {
        self.n += 1;
        if correct {
            self.k += 1;
        }
    }
}

fn aggregate(samples: &[Sample]) -> BTreeMap<BucketKey, Counts> {
    let mut map: BTreeMap<BucketKey, Counts> = BTreeMap::new();
    for s in samples {
        for key in s.key.ladder() {
            map.entry(key).or_default().add(s.correct);
        }
    }
    map
}

fn root_code(key: BucketKey) -> OutcomeCode {
    match key {
        BucketKey::Code(c)
        | BucketKey::Core { code: c, .. }
        | BucketKey::Detail { code: c, .. } => c,
        BucketKey::Full(full) => full.code,
    }
}

fn default_root_prob(code: OutcomeCode) -> f64 {
    match code {
        OutcomeCode::Road | OutcomeCode::Jibun => 0.95,
        OutcomeCode::BuildingName | OutcomeCode::CorrectedRoad => 0.90,
        OutcomeCode::MultipleRegions | OutcomeCode::MultipleBuildings => 0.50,
    }
}

/// 주 표본과 선택적 보조(합성) 표본으로 정렬된 보정 표를 만든다.
pub fn fit_table(primary: &[Sample], fallback: &[Sample]) -> Vec<TableEntry> {
    let pri = aggregate(primary);
    let fb = aggregate(fallback);
    let mut probs: BTreeMap<BucketKey, f64> = BTreeMap::new();
    let mut parent_n: BTreeMap<BucketKey, u32> = BTreeMap::new();
    let mut entries: Vec<TableEntry> = Vec::new();
    let mut root_uses_fallback: BTreeMap<OutcomeCode, bool> = BTreeMap::new();

    // 0단계(최상위): 처리 코드별 전체 비율.
    for code in ALL_OUTCOMES {
        let key = BucketKey::Code(code);
        let pc = pri.get(&key).copied().unwrap_or_default();
        let fc = fb.get(&key).copied().unwrap_or_default();
        let use_fb = pc.n < MIN_PRIMARY_ROOT && fc.n > 0;
        root_uses_fallback.insert(code, use_fb);
        let (counts, cap) = if use_fb {
            (fc, SYNTHETIC_CAP)
        } else {
            (pc, PROB_MAX)
        };
        let p = if counts.n == 0 {
            default_root_prob(code)
        } else {
            ((counts.k as f64 + 1.0) / (counts.n as f64 + 2.0)).clamp(PROB_MIN, cap)
        };
        probs.insert(key, p);
        parent_n.insert(key, counts.n);
        entries.push(TableEntry {
            key,
            n: counts.n,
            k: counts.k,
            p,
        });
    }

    // 1단계(Core) → 2단계(Detail) → 3단계(Full) 순으로 상위 확률 쪽으로 축소한다.
    let mut add_level = |level: u8| {
        let mut keys: Vec<BucketKey> = Vec::new();
        for (&key, _) in pri.iter().chain(fb.iter()) {
            let k_level = match key {
                BucketKey::Code(_) => 0,
                BucketKey::Core { .. } => 1,
                BucketKey::Detail { .. } => 2,
                BucketKey::Full(_) => 3,
            };
            if k_level != level {
                continue;
            }
            let use_fb = root_uses_fallback[&root_code(key)];
            let source = if use_fb { &fb } else { &pri };
            if source.contains_key(&key) {
                keys.push(key);
            }
        }
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let use_fb = root_uses_fallback[&root_code(key)];
            let (counts, cap) = if use_fb {
                (fb[&key], SYNTHETIC_CAP)
            } else {
                (pri[&key], PROB_MAX)
            };
            let parent = parent_of(key);
            let p_parent = probs[&parent];
            // 상위 버킷과 표본 수가 같으면(단일 분할) 같은 데이터를 중복 반영하지 않고 상위 확률을 물려받는다.
            if counts.n == parent_n[&parent] {
                probs.insert(key, p_parent);
                parent_n.insert(key, counts.n);
                continue;
            }
            let p = ((counts.k as f64 + PRIOR_STRENGTH * p_parent)
                / (counts.n as f64 + PRIOR_STRENGTH))
                .clamp(PROB_MIN, cap);
            probs.insert(key, p);
            parent_n.insert(key, counts.n);
            entries.push(TableEntry {
                key,
                n: counts.n,
                k: counts.k,
                p,
            });
        }
    };

    add_level(1);
    add_level(2);
    add_level(3);

    entries.sort_by_key(|e| e.key);
    entries
}

fn parent_of(key: BucketKey) -> BucketKey {
    match key {
        BucketKey::Code(code) => BucketKey::Code(code),
        BucketKey::Core { code, .. } => BucketKey::Code(code),
        BucketKey::Detail {
            code,
            source,
            cand_bin,
            correction,
            ..
        } => BucketKey::Core {
            code,
            source,
            cand_bin,
            correction,
        },
        BucketKey::Full(full) => full.detail_key(),
    }
}

/// 주 표본을 `line % folds`로 `folds`등분해 교차 검증 ECE·Brier·자동 승인 지표를 계산한다.
pub fn cross_validate(primary: &Collected, fallback: &[Sample], folds: usize) -> CalibrationStats {
    let mut stats = CalibrationStats::default();
    stats.add_unscored(primary.unscored);
    for fold in 0..folds {
        let mut train = Vec::with_capacity(primary.samples.len());
        let mut val = Vec::new();
        for &s in &primary.samples {
            if s.line % folds == fold {
                val.push(s);
            } else {
                train.push(s);
            }
        }
        let table = fit_table(&train, fallback);
        for s in val {
            let p = lookup_in(&table, s.key);
            stats.add_scored(p, s.correct, s.confirmed);
        }
    }
    stats
}

/// 보정 표를 결정적인 Rust 소스로 출력한다. 날짜·경로·행 단위 주소 정보는 넣지 않는다.
pub fn render_table_rs(entries: &[TableEntry]) -> String {
    let mut s = String::new();
    s.push_str("//! 신뢰도 보정 표 (자동 생성).\n");
    s.push_str("//!\n");
    s.push_str("//! Dev 실데이터를 기본으로 하고, 실데이터에 거의 없는 교정·다지역 모호 버킷만\n");
    s.push_str(
        "//! 합성 데이터(상한 0.99)로 보완해 계층적 베타-이항 사후 평균(m = 20)으로 추정했다.\n",
    );
    s.push_str(
        "//! 주소나 관리번호 같은 행 단위 정보는 포함하지 않으며 버킷별 집계 수만 담는다.\n",
    );
    s.push_str("//!\n");
    s.push_str("//! 다시 만드는 명령:\n");
    s.push_str("//! `cargo run --release -p kaddr-eval -- calibrate data/kaddr.idx data/eval/real_dev.tsv --fallback data/eval/synthetic.tsv --out crates/kaddr-core/src/search/confidence_table.rs`\n\n");
    s.push_str("use super::confidence::{\n");
    s.push_str("    BucketKey, CandBin, ConfidenceKey, Correction, MatchSource, OutcomeCode, RegionDepth,\n");
    s.push_str("    TableEntry,\n");
    s.push_str("};\n\n");
    s.push_str("/// 버킷 키 순으로 정렬된 보정 표.\n");
    s.push_str("pub const ENTRIES: &[TableEntry] = &[\n");
    for e in entries {
        s.push_str("    TableEntry {\n");
        let _ = writeln!(s, "        key: {},", render_key(e.key));
        let _ = writeln!(s, "        n: {},", e.n);
        let _ = writeln!(s, "        k: {},", e.k);
        let _ = writeln!(s, "        p: {:.6},", e.p);
        s.push_str("    },\n");
    }
    s.push_str("];\n");
    s
}

fn render_key(key: BucketKey) -> String {
    match key {
        BucketKey::Code(c) => format!("BucketKey::Code({})", c.rust_name()),
        BucketKey::Core {
            code,
            source,
            cand_bin,
            correction,
        } => format!(
            "BucketKey::Core {{\n            code: {},\n            source: {},\n            cand_bin: {},\n            correction: {},\n        }}",
            code.rust_name(),
            source.rust_name(),
            cand_bin.rust_name(),
            correction.rust_name(),
        ),
        BucketKey::Detail {
            code,
            source,
            cand_bin,
            correction,
            narrowed_by_name,
            dual_reading,
            has_other_detail,
        } => format!(
            "BucketKey::Detail {{\n            code: {},\n            source: {},\n            cand_bin: {},\n            correction: {},\n            narrowed_by_name: {narrowed_by_name},\n            dual_reading: {dual_reading},\n            has_other_detail: {has_other_detail},\n        }}",
            code.rust_name(),
            source.rust_name(),
            cand_bin.rust_name(),
            correction.rust_name(),
        ),
        BucketKey::Full(full) => format!(
            "BucketKey::Full(ConfidenceKey {{\n            code: {},\n            source: {},\n            cand_bin: {},\n            correction: {},\n            narrowed_by_name: {},\n            dual_reading: {},\n            has_other_detail: {},\n            region_depth: {},\n            alias_or_admin: {},\n            split_or_joined: {},\n        }})",
            full.code.rust_name(),
            full.source.rust_name(),
            full.cand_bin.rust_name(),
            full.correction.rust_name(),
            full.narrowed_by_name,
            full.dual_reading,
            full.has_other_detail,
            full.region_depth.rust_name(),
            full.alias_or_admin,
            full.split_or_joined,
        ),
    }
}

#[cfg(test)]
mod tests {
    use kaddr_core::search::confidence::{CandBin, Correction, MatchSource, RegionDepth};

    use super::*;

    fn sample(line: usize, code: OutcomeCode, correct: bool) -> Sample {
        Sample {
            line,
            key: ConfidenceKey {
                code,
                source: match code {
                    OutcomeCode::Jibun => MatchSource::Jibun,
                    OutcomeCode::BuildingName => MatchSource::BuildingName,
                    OutcomeCode::CorrectedRoad => MatchSource::CorrectedRoad,
                    _ => MatchSource::Road,
                },
                cand_bin: if matches!(
                    code,
                    OutcomeCode::MultipleRegions | OutcomeCode::MultipleBuildings
                ) {
                    CandBin::Two
                } else {
                    CandBin::One
                },
                correction: if code == OutcomeCode::CorrectedRoad {
                    Correction::OneJamo
                } else {
                    Correction::None
                },
                narrowed_by_name: false,
                dual_reading: false,
                has_other_detail: false,
                region_depth: RegionDepth::Sigungu,
                alias_or_admin: false,
                split_or_joined: false,
            },
            correct,
            confirmed: !matches!(
                code,
                OutcomeCode::MultipleRegions | OutcomeCode::MultipleBuildings
            ),
        }
    }

    #[test]
    fn synthetic_fallback_is_capped_and_deterministic() {
        let primary: Vec<Sample> = (0..50)
            .map(|i| sample(i, OutcomeCode::Road, true))
            .collect();
        let fallback: Vec<Sample> = (0..200)
            .map(|i| sample(i, OutcomeCode::CorrectedRoad, true))
            .collect();
        let t1 = fit_table(&primary, &fallback);
        let t2 = fit_table(&primary, &fallback);
        assert_eq!(render_table_rs(&t1), render_table_rs(&t2));
        assert!(t1.windows(2).all(|w| w[0].key < w[1].key));

        let corr = lookup_in(&t1, fallback[0].key);
        assert!(corr <= SYNTHETIC_CAP, "합성 전용 버킷 상한: {corr}");
        let road = lookup_in(&t1, primary[0].key);
        assert!(road > 0.95 && road <= PROB_MAX, "{road}");
    }

    #[test]
    fn cross_validation_scores_every_fold_once() {
        let mut samples = Vec::new();
        for i in 1..=25 {
            samples.push(sample(i, OutcomeCode::MultipleBuildings, i % 2 == 0));
        }
        let collected = Collected {
            samples,
            unscored: 3,
        };
        let stats = cross_validate(&collected, &[], 5);
        assert_eq!(stats.scored(), 25);
        assert_eq!(stats.unscored(), 3);
        assert!((0.0..=1.0).contains(&stats.ece()));
        assert!((0.0..=1.0).contains(&stats.brier()));
    }
}
