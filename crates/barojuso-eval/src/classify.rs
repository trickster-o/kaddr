//! 확정 오답의 자동 분류(집계 전용).
//!
//! 최종 검증셋의 행 내용을 열지 않고도 원본 도로명·지번 불일치와 엔진 의심 오류를
//! 가르기 위해, 확정했는데 정답 관리번호와 다른 행을 세 가지 유형으로 집계한다.
//! 입력 문자열이나 주소는 출력하지 않는다.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use barojuso_core::{AddressEntry, Code, MatchResult, Status};

use crate::{LabelAgreement, label_agreement, normalize_numbers};

/// 건물명 대조에서 특정 건물 고유 이름으로 보지 않는 일반 명사.
const GENERIC_NAMES: &[&str] = &[
    "상가",
    "상가동",
    "일반상가",
    "근린상가",
    "중심상가",
    "지하상가",
    "관리동",
    "관리사무소",
    "경비실",
    "본관",
    "별관",
    "신관",
    "주차장",
    "근린생활시설",
    "판매시설",
    "노인정",
    "경로당",
    "어린이집",
    "주택",
    "창고",
    "공장",
    "사무실",
    "부속동",
    "아파트",
    "빌라",
    "빌딩",
    "a동",
    "b동",
    "c동",
    "d동",
    "가동",
    "나동",
    "다동",
    "라동",
];

/// 단지·건물 이름 끝에서 떼어 어간을 볼 때 쓰는 접미사.
const COMPLEX_SUFFIXES: &[&str] = &["주공아파트", "아파트", "맨션", "타운", "빌라", "오피스텔"];

/// 확정 오답 한 건의 자동 분류 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrongClass {
    /// 적힌 도로명·건물번호 또는 적힌 지번 그대로의 건물을 찾았음(원본 짝 주소 불일치).
    AsWritten,
    /// 고른 건물과 정답 건물이 같은 지번을 쓰고, 한쪽은 공동주택이고 다른 쪽은 아님.
    AptShop,
    /// 위 둘로 설명되지 않는 나머지 전부(보수적으로 엔진 의심으로 집계).
    EngineSuspect,
}

impl WrongClass {
    /// 표에 쓰는 한국어 이름.
    pub fn label(self) -> &'static str {
        match self {
            Self::AsWritten => "적힌 대로 읽음",
            Self::AptShop => "공동주택/상가",
            Self::EngineSuspect => "엔진 의심",
        }
    }
}

/// 확정 오답 한 건을 기계적으로 분류한다.
///
/// 엔진 쪽 문제를 놓치지 않도록 보수적으로 판정한다:
/// - 도로명(`road`)·지번(`jibun`) 직접 조회가 아니면(오타 교정·건물명 단독 등) `EngineSuspect`.
/// - 고른 건물의 도로명·건물번호나 지번(대표·관련지번, `N번지 M호` 포함)이 입력에 없으면 `EngineSuspect`.
/// - 입력에 정답 건물의 고유 건물명이 있고 고른 건물명은 맞지 않거나 더 짧으면 `EngineSuspect`.
/// - 위 조건을 통과하고 같은 지번을 공유하며 공동주택 여부가 다르면 `AptShop`.
/// - 나머지는 `AsWritten`.
pub fn classify_wrong(
    result: &MatchResult<'_>,
    input: &str,
    chosen: &AddressEntry<'_>,
    expected: Option<&AddressEntry<'_>>,
) -> WrongClass {
    let Some(expected) = expected else {
        return WrongClass::EngineSuspect;
    };
    let read_match = match result.code {
        Code::Road => label_agreement(chosen, input) == LabelAgreement::Road,
        Code::Jibun => {
            label_agreement(chosen, input) == LabelAgreement::Jibun || has_beonji_ho(chosen, input)
        }
        _ => false,
    };
    if !read_match {
        return WrongClass::EngineSuspect;
    }

    let in_compact = compact(input);
    let chosen_name_len = matched_name_len(&in_compact, chosen);
    let expected_name_len = matched_name_len(&in_compact, expected);

    // 지번 입력에서 입력이 정답 건물명을 가리키는데 고른 건물명은 안 맞으면 공유 지번이어도 엔진 의심.
    if result.code == Code::Jibun && expected_name_len > 0 && chosen_name_len == 0 {
        return WrongClass::EngineSuspect;
    }

    if shares_jibun(chosen, expected) && chosen.is_apartment() != expected.is_apartment() {
        return WrongClass::AptShop;
    }

    if expected_name_len > 0 && expected_name_len > chosen_name_len {
        return WrongClass::EngineSuspect;
    }

    if result.code == Code::Jibun
        && chosen_name_len == 0
        && expected_name_hint_in_detail(
            &result.detail.other,
            result.detail.building_name.as_deref(),
            expected,
        )
    {
        return WrongClass::EngineSuspect;
    }

    WrongClass::AsWritten
}

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | ',' | '.' | '[' | ']'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn entry_names<'a>(entry: &AddressEntry<'a>) -> Vec<&'a str> {
    let mut names = Vec::new();
    let b = entry.building_name();
    if !b.is_empty() {
        names.push(b);
    }
    let r = entry.building_name_registry();
    if !r.is_empty() && r != b {
        names.push(r);
    }
    names
}

fn is_generic_name(key: &str) -> bool {
    key.chars().count() < 2 || GENERIC_NAMES.contains(&key)
}

/// 입력에 건물의 고유 건물명이 들어 있으면 그 최대 글자 수.
fn matched_name_len(input_compact: &str, entry: &AddressEntry<'_>) -> usize {
    let mut best = 0usize;
    for raw in entry_names(entry) {
        let key = compact(raw);
        if is_generic_name(&key) {
            continue;
        }
        if input_compact.contains(&key) {
            best = best.max(key.chars().count());
        }
    }
    best
}

/// 지번 뒤 상세·미해석 토큰이 정답 건물명의 단지 어간이나 앞 3글자 접두사와 겹치는지.
fn expected_name_hint_in_detail(
    detail_other: &[String],
    detail_building: Option<&str>,
    expected: &AddressEntry<'_>,
) -> bool {
    let mut tokens: Vec<String> = detail_other.iter().map(|s| compact(s)).collect();
    if let Some(b) = detail_building {
        tokens.push(compact(b));
    }
    tokens.retain(|t| t.chars().count() >= 3 && !is_generic_name(t));
    if tokens.is_empty() {
        return false;
    }
    let joined = tokens.concat();
    for raw in entry_names(expected) {
        let key = compact(raw);
        if is_generic_name(&key) {
            continue;
        }
        for suf in COMPLEX_SUFFIXES {
            if let Some(stem) = key.strip_suffix(suf) {
                if stem.chars().count() >= 3 && !is_generic_name(stem) && joined.contains(stem) {
                    return true;
                }
            }
        }
        let key_chars: Vec<char> = key.chars().collect();
        if key_chars.len() >= 4 {
            let prefix3: String = key_chars[..3].iter().collect();
            if !is_generic_name(&prefix3) && tokens.iter().any(|t| t.starts_with(&prefix3)) {
                return true;
            }
        }
    }
    false
}

/// 입력에 고른 건물의 지번이 `본번번지 부번호` 표기로 들어 있는지.
fn has_beonji_ho(entry: &AddressEntry<'_>, input: &str) -> bool {
    let normalized = normalize_numbers(input);
    let compact_in: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    for j in entry.jibuns() {
        if j.sub_no == 0 {
            continue;
        }
        let place: String = j.place().chars().filter(|c| !c.is_whitespace()).collect();
        if place.is_empty() {
            continue;
        }
        let san = if j.is_mountain { "산" } else { "" };
        let pat = format!("{place}{san}{}번지{}호", j.main_no, j.sub_no);
        if compact_in.contains(&pat) {
            return true;
        }
    }
    false
}

/// 두 건물이 같은 지번(시도·시군구·법정읍면동·법정리·산·본번·부번)을 하나 이상 공유하는지.
fn shares_jibun(a: &AddressEntry<'_>, b: &AddressEntry<'_>) -> bool {
    a.jibuns().any(|ja| {
        b.jibuns().any(|jb| {
            ja.sido == jb.sido
                && ja.sigungu == jb.sigungu
                && ja.legal_emd == jb.legal_emd
                && ja.legal_ri == jb.legal_ri
                && ja.is_mountain == jb.is_mountain
                && ja.main_no == jb.main_no
                && ja.sub_no == jb.sub_no
        })
    })
}

/// 유형 하나의 건수(전체, 신뢰도 0.99 이상, 신뢰도 0.999 이상).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassCounts {
    pub total: usize,
    pub ge_99: usize,
    pub ge_999: usize,
}

impl ClassCounts {
    fn add(&mut self, confidence: Option<f64>) {
        self.total += 1;
        if let Some(p) = confidence {
            if p >= 0.99 {
                self.ge_99 += 1;
            }
            if p >= 0.999 {
                self.ge_999 += 1;
            }
        }
    }
}

/// 변형 하나의 오답 분류 집계.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindWrongCounts {
    pub confirmed: usize,
    pub as_written: ClassCounts,
    pub apt_shop: ClassCounts,
    pub engine_suspect: ClassCounts,
}

impl KindWrongCounts {
    pub fn total_wrong(&self) -> usize {
        self.as_written.total + self.apt_shop.total + self.engine_suspect.total
    }
}

/// 테스트셋 전체의 확정 오답 자동 분류 집계. 행 내용과 주소는 저장하지 않는다.
#[derive(Debug, Clone, Default)]
pub struct WrongClassTally {
    confirmed: usize,
    as_written: ClassCounts,
    apt_shop: ClassCounts,
    engine_suspect: ClassCounts,
    by_kind: BTreeMap<String, KindWrongCounts>,
}

impl WrongClassTally {
    /// 정답이 있는 테스트 1건의 결과를 반영한다.
    pub fn add(
        &mut self,
        kind: &str,
        expected_mgmt: &str,
        input: &str,
        result: &MatchResult<'_>,
        expected_entry: Option<&AddressEntry<'_>>,
    ) {
        if expected_mgmt == crate::report::NO_ANSWER || result.status != Status::Confirmed {
            return;
        }
        self.confirmed += 1;
        let entry = self.by_kind.entry(kind.to_owned()).or_default();
        entry.confirmed += 1;
        let Some(chosen) = result.best() else {
            return;
        };
        if chosen.mgmt_no() == expected_mgmt {
            return;
        }
        let class = classify_wrong(result, input, chosen, expected_entry);
        match class {
            WrongClass::AsWritten => {
                self.as_written.add(result.confidence);
                entry.as_written.add(result.confidence);
            }
            WrongClass::AptShop => {
                self.apt_shop.add(result.confidence);
                entry.apt_shop.add(result.confidence);
            }
            WrongClass::EngineSuspect => {
                self.engine_suspect.add(result.confidence);
                entry.engine_suspect.add(result.confidence);
            }
        }
    }

    pub fn confirmed(&self) -> usize {
        self.confirmed
    }

    pub fn as_written(&self) -> ClassCounts {
        self.as_written
    }

    pub fn apt_shop(&self) -> ClassCounts {
        self.apt_shop
    }

    pub fn engine_suspect(&self) -> ClassCounts {
        self.engine_suspect
    }

    pub fn total_wrong(&self) -> usize {
        self.as_written.total + self.apt_shop.total + self.engine_suspect.total
    }

    /// 확정 1만 건당 건수. 확정이 0건이면 0.0.
    pub fn per_10k(&self, count: usize) -> f64 {
        if self.confirmed == 0 {
            0.0
        } else {
            count as f64 * 10_000.0 / self.confirmed as f64
        }
    }

    /// 마크다운 집계 표와 요약 줄. 입력 문자열·주소는 포함하지 않는다.
    pub fn format_markdown(&self) -> String {
        let mut s = String::new();
        let total = self.total_wrong();
        let total_99 = self.as_written.ge_99 + self.apt_shop.ge_99 + self.engine_suspect.ge_99;
        let total_999 = self.as_written.ge_999 + self.apt_shop.ge_999 + self.engine_suspect.ge_999;

        s.push_str(
            "| 분류 | 건수 | 오답 비중 | 확정 1만 건당 | 신뢰도 ≥ 0.99 | 신뢰도 ≥ 0.999 |\n",
        );
        s.push_str("|---|---:|---:|---:|---:|---:|\n");
        for (label, c) in [
            (WrongClass::AsWritten.label(), self.as_written),
            (WrongClass::AptShop.label(), self.apt_shop),
            (WrongClass::EngineSuspect.label(), self.engine_suspect),
        ] {
            let share = if total == 0 {
                "-".to_owned()
            } else {
                format!("{:.1}%", c.total as f64 * 100.0 / total as f64)
            };
            let _ = writeln!(
                s,
                "| {label} | {} | {share} | {:.1} | {} | {} |",
                c.total,
                self.per_10k(c.total),
                c.ge_99,
                c.ge_999
            );
        }
        let _ = writeln!(
            s,
            "| **전체** | **{total}** | **{}** | **{:.1}** | **{total_99}** | **{total_999}** |",
            if total == 0 { "-" } else { "100.0%" },
            self.per_10k(total)
        );
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "엔진 의심 확정 오답: {}건 (확정 {}건 중, 1만 건당 {:.1}건, 신뢰도 ≥ 0.999: {}건)",
            self.engine_suspect.total,
            self.confirmed,
            self.per_10k(self.engine_suspect.total),
            self.engine_suspect.ge_999
        );

        if self.by_kind.values().any(|k| k.total_wrong() > 0) {
            let _ = writeln!(s);
            s.push_str("| 변형 | 확정 | 확정 오답 | 적힌 대로 읽음 | 공동주택/상가 | 엔진 의심 | 엔진 의심(≥ 0.999) |\n");
            s.push_str("|---|---:|---:|---:|---:|---:|---:|\n");
            for (kind, k) in &self.by_kind {
                let _ = writeln!(
                    s,
                    "| {kind} | {} | {} | {} | {} | {} | {} |",
                    k.confirmed,
                    k.total_wrong(),
                    k.as_written.total,
                    k.apt_shop.total,
                    k.engine_suspect.total,
                    k.engine_suspect.ge_999
                );
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use barojuso_core::AddressDb;

    use super::*;

    /// 가상특별시 누리구 누리동 가상 DB.
    /// - 별빛로 10 (10-0): 지번 10 (비공동주택, 건물명 없음)
    /// - 별빛로 12 (12-0): 지번 12-3 (비공동주택, `하늘빌딩`)
    /// - 누리로 20 (20-0): 지번 20 (공동주택, `새빛아파트`)
    /// - 누리로 22 (22-0): 지번 20 (비공동주택, `새빛상가`) — 지번 20 공유
    /// - 누리로 30 (30-0): 지번 30 (공동주택, `은하맨션`)
    /// - 누리로 32 (32-0): 지번 31 (공동주택, `은하상가`) — 다른 필지
    /// - 누리로 40 (40-0): 지번 40 (비공동주택, 건물명 없음)
    /// - 누리로 42 (42-0): 지번 41 (공동주택, `푸른솔마을아파트`)
    /// - 별빛로 50 (50-0): 지번 50 (행정동 `누리1동`, 법정동 `가상동`)
    fn fixture_db() -> AddressDb {
        let mut db = AddressDb::new();
        db.add_text(
            "\
119983000001|별빛로|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119983000002|누리로|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119983000003|가상로|A|01|가상특별시|A|누리구|A|가상동|A|1|102|0||||
",
            "road_code.txt",
        )
        .unwrap();
        db.add_text(
            "\
1199830100100100000000001|119983000001|01|0|10|0|09983||||0
1199830100100120003000001|119983000001|01|0|12|0|09983||||0
1199830100100200000000001|119983000002|01|0|20|0|09983||||0
1199830100100200000000002|119983000002|01|0|22|0|09983||||0
1199830100100300000000001|119983000002|01|0|30|0|09983||||0
1199830100100310000000001|119983000002|01|0|32|0|09983||||0
1199830100100400000000001|119983000002|01|0|40|0|09983||||0
1199830100100410000000001|119983000002|01|0|42|0|09983||||0
1199830200100500000000001|119983000003|01|0|50|0|09983||||0
",
            "address.txt",
        )
        .unwrap();
        db.add_text(
            "\
1199830100100100000000001|1|1199830100|가상특별시|누리구|누리동||0|10|0|1
1199830100100120003000001|1|1199830100|가상특별시|누리구|누리동||0|12|3|1
1199830100100200000000001|1|1199830100|가상특별시|누리구|누리동||0|20|0|1
1199830100100200000000002|1|1199830100|가상특별시|누리구|누리동||0|20|0|1
1199830100100300000000001|1|1199830100|가상특별시|누리구|누리동||0|30|0|1
1199830100100310000000001|1|1199830100|가상특별시|누리구|누리동||0|31|0|1
1199830100100400000000001|1|1199830100|가상특별시|누리구|누리동||0|40|0|1
1199830100100410000000001|1|1199830100|가상특별시|누리구|누리동||0|41|0|1
1199830200100500000000001|1|1199830200|가상특별시|누리구|가상동||0|50|0|1
",
            "jibun.txt",
        )
        .unwrap();
        db.add_text(
            "\
1199830100100120003000001|1199835100|누리1동|09983|||하늘빌딩|하늘빌딩|0
1199830100100200000000001|1199835100|누리1동|09983|||새빛아파트|새빛아파트|1
1199830100100200000000002|1199835100|누리1동|09983|||새빛상가|새빛상가|0
1199830100100300000000001|1199835100|누리1동|09983|||은하맨션|은하맨션|1
1199830100100310000000001|1199835100|누리1동|09983|||은하상가|은하상가|1
1199830100100410000000001|1199835100|누리1동|09983|||푸른솔마을아파트|푸른솔마을아파트|1
1199830200100500000000001|1199835100|누리1동|09983|||||0
",
            "extra.txt",
        )
        .unwrap();
        db.build_index();
        db
    }

    const M_BYEOLBIT_10: &str = "1199830100100100000000001";
    const M_BYEOLBIT_12: &str = "1199830100100120003000001";
    const M_SAEBIT_APT: &str = "1199830100100200000000001";
    const M_SAEBIT_SHOP: &str = "1199830100100200000000002";
    const M_EUNHA_MANSION: &str = "1199830100100300000000001";
    const M_EUNHA_SHOP: &str = "1199830100100310000000001";
    const M_NURI_40: &str = "1199830100100400000000001";
    const M_PUREUN_APT: &str = "1199830100100410000000001";

    #[test]
    fn classifies_as_written_road_jibun_and_beonji_ho() {
        let db = fixture_db();
        // 도로명 그대로 읽음 (원본 불일치)
        let r = db.search("가상특별시 누리구 별빛로 10");
        assert_eq!(r.status, Status::Confirmed);
        assert_eq!(
            classify_wrong(
                &r,
                "가상특별시 누리구 별빛로 10",
                r.best().unwrap(),
                db.get(M_BYEOLBIT_12).as_ref()
            ),
            WrongClass::AsWritten
        );
        // 지번 `번지 호` 그대로 읽음 (원본 불일치)
        let inp = "가상특별시 누리구 누리동 12번지 3호";
        let r = db.search(inp);
        assert_eq!(r.status, Status::Confirmed);
        assert_eq!(
            classify_wrong(&r, inp, r.best().unwrap(), db.get(M_BYEOLBIT_10).as_ref()),
            WrongClass::AsWritten
        );
    }

    #[test]
    fn classifies_shared_jibun_apt_and_shop() {
        let db = fixture_db();
        let inp = "가상특별시 누리구 누리동 20 새빛상가 101호";
        let r = db.search(inp);
        assert_eq!(r.status, Status::Confirmed);
        assert_eq!(r.best().unwrap().mgmt_no(), M_SAEBIT_SHOP);
        assert_eq!(
            classify_wrong(&r, inp, r.best().unwrap(), db.get(M_SAEBIT_APT).as_ref()),
            WrongClass::AptShop
        );
    }

    #[test]
    fn flags_engine_suspect_for_conflicting_names_typos_and_admin_fallback() {
        let db = fixture_db();
        // 1. 지번(30: 은하맨션) + 같은 동 다른 필지 건물명(은하상가) → 엔진 의심
        let inp1 = "가상특별시 누리구 누리동 30 은하상가";
        let r1 = db.search(inp1);
        assert_eq!(r1.status, Status::Confirmed);
        assert_eq!(r1.best().unwrap().mgmt_no(), M_EUNHA_MANSION);
        assert_eq!(
            classify_wrong(&r1, inp1, r1.best().unwrap(), db.get(M_EUNHA_SHOP).as_ref()),
            WrongClass::EngineSuspect
        );

        // 2. 지번(40: 무명) + 다른 필지 단지 어간 + 상가동 (`푸른솔상가동` vs `푸른솔마을아파트`) → 엔진 의심
        let inp2 = "가상특별시 누리구 누리동 40 푸른솔상가동 101호";
        let r2 = db.search(inp2);
        assert_eq!(r2.status, Status::Confirmed);
        assert_eq!(r2.best().unwrap().mgmt_no(), M_NURI_40);
        assert_eq!(
            classify_wrong(&r2, inp2, r2.best().unwrap(), db.get(M_PUREUN_APT).as_ref()),
            WrongClass::EngineSuspect
        );

        // 3. 도로명 오타 교정으로 확정한 오답 → 엔진 의심
        let inp3 = "가상특별시 누리구 별빛료 10";
        let r3 = db.search(inp3);
        assert_eq!(r3.status, Status::Confirmed);
        assert_eq!(r3.code, Code::CorrectedRoad);
        assert_eq!(
            classify_wrong(
                &r3,
                inp3,
                r3.best().unwrap(),
                db.get(M_BYEOLBIT_12).as_ref()
            ),
            WrongClass::EngineSuspect
        );

        // 4. 행정동으로 다른 법정동 지번을 읽은 오답 → 엔진 의심
        let inp4 = "가상특별시 누리구 누리1동 50";
        let r4 = db.search(inp4);
        assert_eq!(r4.status, Status::Confirmed);
        assert_eq!(
            classify_wrong(
                &r4,
                inp4,
                r4.best().unwrap(),
                db.get(M_BYEOLBIT_10).as_ref()
            ),
            WrongClass::EngineSuspect
        );

        // 5. 도로명 입력의 괄호 등에 정답 건물명이 적혀 있는데 고른 건물에는 이름이 없으면 보수적으로 엔진 의심
        let inp5 = "가상특별시 누리구 별빛로 10 (하늘빌딩)";
        let r5 = db.search(inp5);
        assert_eq!(r5.status, Status::Confirmed);
        assert_eq!(
            classify_wrong(
                &r5,
                inp5,
                r5.best().unwrap(),
                db.get(M_BYEOLBIT_12).as_ref()
            ),
            WrongClass::EngineSuspect
        );
    }

    #[test]
    fn tally_formats_aggregates_without_leaking_addresses() {
        let db = fixture_db();
        let mut tally = WrongClassTally::default();
        let cases = [
            ("t_road", M_BYEOLBIT_12, "가상특별시 누리구 별빛로 10"),
            (
                "t_jibun",
                M_SAEBIT_APT,
                "가상특별시 누리구 누리동 20 새빛상가 101호",
            ),
            (
                "t_jibun",
                M_EUNHA_SHOP,
                "가상특별시 누리구 누리동 30 은하상가",
            ),
            ("t_road", M_BYEOLBIT_10, "가상특별시 누리구 별빛로 10"),
        ];
        for (kind, expected, input) in cases {
            let r = db.search(input);
            tally.add(kind, expected, input, &r, db.get(expected).as_ref());
        }
        assert_eq!(tally.confirmed(), 4);
        assert_eq!(tally.as_written().total, 1);
        assert_eq!(tally.apt_shop().total, 1);
        assert_eq!(tally.engine_suspect().total, 1);
        let md = tally.format_markdown();
        assert!(md.contains("적힌 대로 읽음 | 1"), "{md}");
        assert!(md.contains("공동주택/상가 | 1"), "{md}");
        assert!(md.contains("엔진 의심 | 1"), "{md}");
        assert!(md.contains("엔진 의심 확정 오답: 1건 (확정 4건 중"), "{md}");
        assert!(!md.contains("별빛로") && !md.contains("은하상가"), "{md}");
    }
}
