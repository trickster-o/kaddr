//! 1순위 후보가 정답일 확률 추정치(신뢰도 점수) 계산과 범주형 신호 정의.
//!
//! 검색 과정에서 이미 아는 사실만 모아 [`ConfidenceKey`]를 만들고, 미리 보정한 정적 표
//! (`confidence_table::ENTRIES`)에서 가장 구체적인 일치 버킷을 찾는다.
//! 구체적인 버킷이 표에 없으면 정해진 순서대로 신호를 덜어 내며 상위 버킷으로 내려간다.
//!
//! 이 모듈의 형식과 함수는 보정 도구(`barojuso-eval calibrate`)가 쓰기 위해 공개한다.

use super::Code;
use super::typo::TypoKind;

/// 보정 표에 들어가는 처리 코드(확정·모호 6종). `NotFound`는 신뢰도가 `None`이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutcomeCode {
    /// 도로명주소로 확정 (`road`)
    Road,
    /// 지번주소로 확정 (`jibun`)
    Jibun,
    /// 건물명으로 확정 (`building_name`)
    BuildingName,
    /// 도로명 오타 교정으로 확정 (`corrected_road`)
    CorrectedRoad,
    /// 여러 지역에 후보 있음 (`multiple_regions`)
    MultipleRegions,
    /// 한 지역 안에 후보 여럿 (`multiple_buildings`)
    MultipleBuildings,
}

impl OutcomeCode {
    /// `Code`를 보정 대상 코드로 바꾼다. `NotFound` 계열이면 `None`.
    pub fn from_code(code: Code) -> Option<Self> {
        Some(match code {
            Code::Road => Self::Road,
            Code::Jibun => Self::Jibun,
            Code::BuildingName => Self::BuildingName,
            Code::CorrectedRoad => Self::CorrectedRoad,
            Code::MultipleRegions => Self::MultipleRegions,
            Code::MultipleBuildings => Self::MultipleBuildings,
            _ => return None,
        })
    }

    /// Rust 소스 코드 생성용 변형 이름.
    pub fn rust_name(self) -> &'static str {
        match self {
            Self::Road => "OutcomeCode::Road",
            Self::Jibun => "OutcomeCode::Jibun",
            Self::BuildingName => "OutcomeCode::BuildingName",
            Self::CorrectedRoad => "OutcomeCode::CorrectedRoad",
            Self::MultipleRegions => "OutcomeCode::MultipleRegions",
            Self::MultipleBuildings => "OutcomeCode::MultipleBuildings",
        }
    }
}

/// 후보를 찾아낸 검색 경로. 확정에서는 처리 코드와 같고, 모호에서 도로명·지번·건물명·오타를 구분한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchSource {
    /// 도로명주소 경로
    Road,
    /// 지번주소 경로
    Jibun,
    /// 건물명 단독 경로
    BuildingName,
    /// 도로명 오타 교정 경로
    CorrectedRoad,
}

impl MatchSource {
    /// 후보가 하나일 때의 처리 코드에서 검색 경로를 정한다.
    pub fn from_matched(code: Code) -> Self {
        match code {
            Code::Jibun => Self::Jibun,
            Code::BuildingName => Self::BuildingName,
            Code::CorrectedRoad => Self::CorrectedRoad,
            _ => Self::Road,
        }
    }

    /// Rust 소스 코드 생성용 변형 이름.
    pub fn rust_name(self) -> &'static str {
        match self {
            Self::Road => "MatchSource::Road",
            Self::Jibun => "MatchSource::Jibun",
            Self::BuildingName => "MatchSource::BuildingName",
            Self::CorrectedRoad => "MatchSource::CorrectedRoad",
        }
    }
}

/// 전체 후보 수(`total`) 구간.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CandBin {
    /// 후보 1건 (확정)
    One,
    /// 후보 2건
    Two,
    /// 후보 3~5건
    Few,
    /// 후보 6건 이상
    Many,
}

impl CandBin {
    /// 전체 후보 수에서 구간을 정한다.
    pub fn from_total(total: usize) -> Self {
        match total {
            0..=1 => Self::One,
            2 => Self::Two,
            3..=5 => Self::Few,
            _ => Self::Many,
        }
    }

    /// Rust 소스 코드 생성용 변형 이름.
    pub fn rust_name(self) -> &'static str {
        match self {
            Self::One => "CandBin::One",
            Self::Two => "CandBin::Two",
            Self::Few => "CandBin::Few",
            Self::Many => "CandBin::Many",
        }
    }
}

/// 도로명 오타 교정 방식.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Correction {
    /// 교정 없음
    #[default]
    None,
    /// 한 글자 안 한 자모 차이
    OneJamo,
    /// 숫자 뒤 `번길`↔`길`
    GilVariant,
    /// 한글 한 음절 빠짐
    MissingSyllable,
    /// 한글 한 음절 겹침
    ExtraSyllable,
    /// 한 글자 안 자모 둘 차이
    TwoJamo,
}

impl Correction {
    pub(super) fn from_typo(kind: TypoKind) -> Self {
        match kind {
            TypoKind::OneJamo => Self::OneJamo,
            TypoKind::GilVariant => Self::GilVariant,
            TypoKind::MissingSyllable => Self::MissingSyllable,
            TypoKind::ExtraSyllable => Self::ExtraSyllable,
            TypoKind::TwoJamo
            | TypoKind::SyllableSwap
            | TypoKind::JamoSequence
            | TypoKind::SuffixOmitted
            | TypoKind::SyllableSubstituted => Self::TwoJamo,
        }
    }

    /// Rust 소스 코드 생성용 변형 이름.
    pub fn rust_name(self) -> &'static str {
        match self {
            Self::None => "Correction::None",
            Self::OneJamo => "Correction::OneJamo",
            Self::GilVariant => "Correction::GilVariant",
            Self::MissingSyllable => "Correction::MissingSyllable",
            Self::ExtraSyllable => "Correction::ExtraSyllable",
            Self::TwoJamo => "Correction::TwoJamo",
        }
    }
}

/// 도로명·지번·건물명 앞에 적힌 지역의 깊이.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegionDepth {
    /// 지역 없음
    #[default]
    None,
    /// 시도만 적음
    Sido,
    /// 시군구까지 적음
    Sigungu,
    /// 읍면동까지 적음
    Emd,
}

impl RegionDepth {
    /// Rust 소스 코드 생성용 변형 이름.
    pub fn rust_name(self) -> &'static str {
        match self {
            Self::None => "RegionDepth::None",
            Self::Sido => "RegionDepth::Sido",
            Self::Sigungu => "RegionDepth::Sigungu",
            Self::Emd => "RegionDepth::Emd",
        }
    }
}

/// 검색 과정에서 수집하는 신뢰도 신호 (아직 후보 수·상세주소 반영 전).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SearchSignals {
    pub region_depth: RegionDepth,
    pub correction: Correction,
    pub narrowed_by_name: bool,
    pub dual_reading: bool,
    pub split_or_joined: bool,
    pub alias_or_admin: bool,
}

/// 검색 한 건의 전체 범주형 버킷 키.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConfidenceKey {
    /// 최종 처리 코드
    pub code: OutcomeCode,
    /// 검색 경로
    pub source: MatchSource,
    /// 전체 후보 수 구간
    pub cand_bin: CandBin,
    /// 오타 교정 방식
    pub correction: Correction,
    /// 건물명으로 후보를 좁혔는지
    pub narrowed_by_name: bool,
    /// 도로명·지번, 번지·호, 법정동·행정동 등 이중 해석이 있었는지
    pub dual_reading: bool,
    /// 상세주소에 해석하지 못한 토큰(`Detail::other`)이 남았는지
    pub has_other_detail: bool,
    /// 입력에 적힌 지역의 깊이
    pub region_depth: RegionDepth,
    /// 시도·시군구 약칭·옛 명칭이나 행정동(행정리·읍면→동 포함)을 썼는지
    pub alias_or_admin: bool,
    /// 붙여 쓴 입력을 나눴거나 띄어 쓴 도로명을 이어 읽었는지
    pub split_or_joined: bool,
}

/// 계층적 베타-이항 축소와 런타임 폴백에 쓰는 4단계 버킷 키.
///
/// `Code`(최상위) → `Core` → `Detail` → `Full`(가장 구체적) 순서로 신호가 더해진다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BucketKey {
    /// 0단계(최상위): 처리 코드
    Code(OutcomeCode),
    /// 1단계: 처리 코드 + 검색 경로 + 후보 수 구간 + 교정 종류
    Core {
        code: OutcomeCode,
        source: MatchSource,
        cand_bin: CandBin,
        correction: Correction,
    },
    /// 2단계: 1단계 + 건물명 좁힘 + 이중 해석 + 상세주소 미해석 토큰
    Detail {
        code: OutcomeCode,
        source: MatchSource,
        cand_bin: CandBin,
        correction: Correction,
        narrowed_by_name: bool,
        dual_reading: bool,
        has_other_detail: bool,
    },
    /// 3단계(전체): 2단계 + 지역 깊이 + 별칭/행정동 + 붙여 쓰기/띄어 쓰기
    Full(ConfidenceKey),
}

impl ConfidenceKey {
    /// 0단계(최상위) 버킷 키.
    pub fn code_key(self) -> BucketKey {
        BucketKey::Code(self.code)
    }

    /// 1단계 버킷 키.
    pub fn core_key(self) -> BucketKey {
        BucketKey::Core {
            code: self.code,
            source: self.source,
            cand_bin: self.cand_bin,
            correction: self.correction,
        }
    }

    /// 2단계 버킷 키.
    pub fn detail_key(self) -> BucketKey {
        BucketKey::Detail {
            code: self.code,
            source: self.source,
            cand_bin: self.cand_bin,
            correction: self.correction,
            narrowed_by_name: self.narrowed_by_name,
            dual_reading: self.dual_reading,
            has_other_detail: self.has_other_detail,
        }
    }

    /// 3단계(전체) 버킷 키.
    pub fn full_key(self) -> BucketKey {
        BucketKey::Full(self)
    }

    /// 가장 구체적인 키부터 최상위 키까지 조회 순서.
    pub fn ladder(self) -> [BucketKey; 4] {
        [
            self.full_key(),
            self.detail_key(),
            self.core_key(),
            self.code_key(),
        ]
    }
}

/// 보정 표의 한 항목. 행 단위 주소 정보는 담지 않고 집계 수와 확률만 저장한다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableEntry {
    /// 버킷 키
    pub key: BucketKey,
    /// 보정에 쓰인 표본 건수
    pub n: u32,
    /// 그중 1순위 후보가 정답이었던 건수
    pub k: u32,
    /// 계층적 베타-이항 사후 평균 확률 추정치
    pub p: f64,
}

/// 모호(`MultipleRegions`·`MultipleBuildings`) 결과의 신뢰도 상한.
/// 후보가 여럿인 결과가 자동 승인 임계값(0.90~0.99) 구간으로 넘어가지 않도록 제한한다.
pub const AMBIGUOUS_CAP: f64 = 0.85;

/// 지번 확정인데 뒤에 주소DB 건물명과 맞지 않는 미해석 꼬리(`Detail::other`)가 남은 경우의 신뢰도 상한.
///
/// 다른 필지의 단지·상가 이름이 적힌 입력은 확정 자체는 유지하되, 최상위 자동 승인 구간(`≥ 0.99`)에
/// 들어가지 않도록 보수적으로 상한을 둔다.
pub const JIBUN_UNPARSED_DETAIL_CAP: f64 = 0.985;

/// 정적 보정 표에서 `key`의 신뢰도 점수를 찾는다.
///
/// 가장 구체적인 버킷(`Full`)부터 상위 버킷(`Detail` → `Core` → `Code`) 순으로 내려가며
/// 처음 일치하는 항목의 확률을 돌려준다.
pub fn lookup(key: ConfidenceKey) -> f64 {
    lookup_in(super::confidence_table::ENTRIES, key)
}

/// 정렬된 `entries` 슬라이스에서 `key`의 신뢰도 점수를 찾는다. 교차 검증 평가에서도 사용한다.
pub fn lookup_in(entries: &[TableEntry], key: ConfidenceKey) -> f64 {
    let mut p = 0.5;
    for bucket in key.ladder() {
        if let Ok(i) = entries.binary_search_by_key(&bucket, |e| e.key) {
            p = entries[i].p;
            break;
        }
    }
    if matches!(
        key.code,
        OutcomeCode::MultipleRegions | OutcomeCode::MultipleBuildings
    ) {
        p = p.min(AMBIGUOUS_CAP);
    }
    // 지역·지번 오타 교정처럼 보정 표에 별도 버킷이 없는 교정 결과는 오타 거리에 따라 상한을 둔다.
    if key.correction != Correction::None && key.code != OutcomeCode::CorrectedRoad {
        let cap = match key.correction {
            Correction::OneJamo | Correction::GilVariant => 0.99,
            _ => 0.985,
        };
        p = p.min(cap);
    }
    if key.code == OutcomeCode::Jibun && key.has_other_detail {
        p = p.min(JIBUN_UNPARSED_DETAIL_CAP);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_covers_all_matched_codes() {
        let entries = super::super::confidence_table::ENTRIES;
        assert!(
            entries.windows(2).all(|w| w[0].key < w[1].key),
            "보정 표는 키 순으로 중복 없이 정렬되어 있어야 한다"
        );
        for e in entries {
            assert!(
                (0.0..=1.0).contains(&e.p) && e.p.is_finite(),
                "유효한 확률 범위: {e:?}"
            );
            assert!(e.k <= e.n, "정답 수는 건수를 넘을 수 없다: {e:?}");
            let root = match e.key {
                BucketKey::Code(c)
                | BucketKey::Core { code: c, .. }
                | BucketKey::Detail { code: c, .. } => c,
                BucketKey::Full(f) => f.code,
            };
            if matches!(
                root,
                OutcomeCode::MultipleRegions | OutcomeCode::MultipleBuildings
            ) {
                assert!(
                    e.p <= AMBIGUOUS_CAP + 1e-9,
                    "모호 버킷은 상한({AMBIGUOUS_CAP}) 이하여야 한다: {e:?}"
                );
            }
        }
        for code in [
            OutcomeCode::Road,
            OutcomeCode::Jibun,
            OutcomeCode::BuildingName,
            OutcomeCode::CorrectedRoad,
            OutcomeCode::MultipleRegions,
            OutcomeCode::MultipleBuildings,
        ] {
            assert!(
                entries
                    .binary_search_by_key(&BucketKey::Code(code), |e| e.key)
                    .is_ok(),
                "최상위 코드 버킷 누락: {code:?}"
            );
        }
    }

    #[test]
    fn lookup_falls_back_through_hierarchy() {
        let entries = [
            TableEntry {
                key: BucketKey::Code(OutcomeCode::Road),
                n: 100,
                k: 99,
                p: 0.99,
            },
            TableEntry {
                key: BucketKey::Core {
                    code: OutcomeCode::Road,
                    source: MatchSource::Road,
                    cand_bin: CandBin::One,
                    correction: Correction::None,
                },
                n: 80,
                k: 78,
                p: 0.975,
            },
        ];
        let key = ConfidenceKey {
            code: OutcomeCode::Road,
            source: MatchSource::Road,
            cand_bin: CandBin::One,
            correction: Correction::None,
            narrowed_by_name: false,
            dual_reading: false,
            has_other_detail: true,
            region_depth: RegionDepth::Sido,
            alias_or_admin: false,
            split_or_joined: false,
        };
        assert_eq!(lookup_in(&entries, key), 0.975);
        let fallback_key = ConfidenceKey {
            correction: Correction::OneJamo,
            ..key
        };
        assert_eq!(lookup_in(&entries, fallback_key), 0.99);
    }

    #[test]
    fn jibun_with_unparsed_detail_is_capped_below_high_auto_approve() {
        let entries = [
            TableEntry {
                key: BucketKey::Code(OutcomeCode::Road),
                n: 1000,
                k: 1000,
                p: 0.9999,
            },
            TableEntry {
                key: BucketKey::Code(OutcomeCode::Jibun),
                n: 1000,
                k: 1000,
                p: 0.9998,
            },
        ];
        let base = ConfidenceKey {
            code: OutcomeCode::Jibun,
            source: MatchSource::Jibun,
            cand_bin: CandBin::One,
            correction: Correction::None,
            narrowed_by_name: false,
            dual_reading: false,
            has_other_detail: false,
            region_depth: RegionDepth::Sigungu,
            alias_or_admin: false,
            split_or_joined: false,
        };
        assert_eq!(lookup_in(&entries, base), 0.9998);
        assert_eq!(
            lookup_in(
                &entries,
                ConfidenceKey {
                    has_other_detail: true,
                    ..base
                }
            ),
            JIBUN_UNPARSED_DETAIL_CAP
        );
        assert_eq!(
            lookup_in(
                &entries,
                ConfidenceKey {
                    code: OutcomeCode::Road,
                    source: MatchSource::Road,
                    has_other_detail: true,
                    ..base
                }
            ),
            0.9999
        );
    }
}
