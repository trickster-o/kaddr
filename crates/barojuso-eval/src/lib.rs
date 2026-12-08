//! 바로주소 정확도 측정 도구.
//!
//! 1. [`generate`]: 실제 주소DB에서 주소를 뽑아 변형한 합성 테스트셋을 만든다.
//! 2. [`evaluate`]: 테스트셋의 입력을 검색해서 변형별 정확도를 집계한다.
//!
//! 테스트셋과 결과 파일은 저장소에 커밋하지 않는다.

pub mod adversarial;
pub mod calibrate;
pub mod classify;
pub mod consumer;
pub mod realset;
pub mod report;
pub mod rng;
pub mod variants;

use std::io::Write;

use anyhow::Result;
use barojuso_core::{AddressDb, AddressEntry};

use crate::classify::WrongClassTally;
use crate::report::{Case, NO_ANSWER, Report, write_row, write_rows_header};
use crate::rng::Rng;

/// 주소 `count`개를 뽑아 변형마다 테스트 한 건씩 만든다. 같은 DB와 시드면 결과가 같다.
pub fn generate(db: &AddressDb, count: usize, seed: u64) -> Vec<Case> {
    let entries: Vec<AddressEntry<'_>> = db.entries().collect();
    let mut sidos: Vec<&str> = Vec::new();
    for e in &entries {
        if !sidos.contains(&e.sido()) {
            sidos.push(e.sido());
        }
    }
    sidos.sort_unstable();
    let mut rng = Rng::new(seed);
    let mut picked = rng.sample_indices(entries.len(), count);
    // 뽑은 순서가 아니라 DB 순서로 두면 파일을 비교하기 쉽다.
    picked.sort_unstable();
    let mut cases = Vec::new();
    for i in picked {
        let entry = &entries[i];
        for v in variants::variants(entry, &mut rng) {
            // 오타를 낸 도로명이 같은 지역에 그 건물번호로 실제로 있으면 입력이 다른 건물의 올바른
            // 주소가 되어 정답이 성립하지 않는다. 고쳐 읽지 않고 도로명으로 다른 건물에 확정되는 입력은 뺀다.
            // 난수는 변형을 만들 때 이미 썼으므로 빼도 다른 테스트는 바뀌지 않는다.
            if v.kind.is_road_typo() && is_other_real_address(db, &v.input, &entry.mgmt_no()) {
                continue;
            }
            cases.push(Case {
                kind: v.kind.code().to_owned(),
                expected: entry.mgmt_no(),
                input: v.input,
                detail: v.detail,
            });
        }
        // 결과가 없어야 하는 입력은 맨 뒤에 둔다. 난수를 쓰지 않아 앞의 변형은 그대로다.
        for v in variants::negatives(entry, db, &sidos) {
            cases.push(Case {
                kind: v.kind.code().to_owned(),
                expected: NO_ANSWER.to_owned(),
                input: v.input,
                detail: None,
            });
        }
    }
    cases
}

/// 입력이 교정 없이 도로명주소로 `expected`가 아닌 건물에 확정되는지.
fn is_other_real_address(db: &AddressDb, input: &str, expected: &str) -> bool {
    let result = db.search(input);
    result.status == barojuso_core::Status::Confirmed
        && result.code == barojuso_core::Code::Road
        && result.best().is_some_and(|e| e.mgmt_no() != expected)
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

/// 테스트셋을 검색해서 집계하면서 한 건마다 결과를 TSV로 기록한다.
pub fn evaluate_rows(
    db: &AddressDb,
    cases: &[(usize, Case)],
    keep_misses: usize,
    out: &mut impl Write,
) -> Result<Report> {
    let (report, _) = evaluate_full(db, cases, keep_misses, Some(out), false)?;
    Ok(report)
}

/// 테스트셋을 검색해 정확도를 집계하고, 선택적으로 행 단위 TSV와 확정 오답 자동 분류를 함께 만든다.
pub fn evaluate_full(
    db: &AddressDb,
    cases: &[(usize, Case)],
    keep_misses: usize,
    mut rows_out: Option<&mut dyn Write>,
    classify_wrong: bool,
) -> Result<(Report, Option<WrongClassTally>)> {
    if let Some(mut out) = rows_out.as_deref_mut() {
        write_rows_header(&mut out)?;
    }
    let mut report = Report::new(keep_misses);
    let mut tally = classify_wrong.then(WrongClassTally::default);
    for (line, case) in cases {
        let result = db.search(&case.input);
        report.add(case, &result);
        if let Some(t) = tally.as_mut() {
            let expected_entry = (case.expected != NO_ANSWER
                && result.status == barojuso_core::Status::Confirmed
                && result.best().is_some_and(|e| e.mgmt_no() != case.expected))
            .then(|| db.get(&case.expected))
            .flatten();
            t.add(
                &case.kind,
                &case.expected,
                &case.input,
                &result,
                expected_entry.as_ref(),
            );
        }
        if let Some(mut out) = rows_out.as_deref_mut() {
            write_row(&mut out, *line, case, &result)?;
        }
    }
    Ok((report, tally))
}

/// 오답 사례집 TSV의 머리줄.
pub const WRONG_HEADER: &str = "set\tline\tkind\tcode\tconfidence\ttotal\tinput\tchosen\tchosen_jibun\texpected\texpected_jibun\texpected_state\tlabel\texplanation";

/// 확정했는데 틀린 테스트를 사례집 TSV로 쓴다. 쓴 건수를 돌려준다.
///
/// 원인을 분류하려면 입력과 양쪽 주소를 나란히 봐야 하므로, 행 단위 결과와 달리 입력 문자열을
/// 기록한다. 실제 주소가 담기므로 저장소에 올리지 않고, 최종 검증셋에는 쓰지 않는다.
pub fn write_wrong_confirmed(
    db: &AddressDb,
    set: &str,
    cases: &[(usize, Case)],
    out: &mut impl Write,
) -> Result<usize> {
    let mut written = 0;
    for (line, case) in cases {
        if case.expected == NO_ANSWER {
            continue;
        }
        let result = db.search(&case.input);
        let Some(chosen) = result.best() else {
            continue;
        };
        if result.status != barojuso_core::Status::Confirmed || chosen.mgmt_no() == case.expected {
            continue;
        }
        let expected = db.get(&case.expected);
        let state = match &expected {
            Some(e) if e.is_abolished() => "abolished",
            Some(_) => "active",
            None => "missing",
        };
        let conf = result
            .confidence
            .map(|p| format!("{p:.4}"))
            .unwrap_or_default();
        let fields = [
            set.to_owned(),
            line.to_string(),
            case.kind.clone(),
            result.code.code().to_owned(),
            conf,
            result.total.to_string(),
            case.input.clone(),
            chosen.road_address(),
            chosen.jibun_address().unwrap_or_default(),
            expected
                .as_ref()
                .map(AddressEntry::road_address)
                .unwrap_or_default(),
            expected
                .as_ref()
                .and_then(AddressEntry::jibun_address)
                .unwrap_or_default(),
            state.to_owned(),
            expected
                .as_ref()
                .map_or("missing", |e| label_agreement(e, &case.input).label())
                .to_owned(),
            result.explanation.join(" / "),
        ];
        let fields: Vec<String> = fields
            .into_iter()
            .map(|f| f.replace(['\t', '\n', '\r'], " "))
            .collect();
        writeln!(out, "{}", fields.join("\t"))?;
        written += 1;
    }
    Ok(written)
}

/// 입력 문자열이 정답 주소의 어느 표기와 맞는지. 실데이터 정답은 원천 데이터의 짝 주소에서
/// 왔으므로, 입력에 정답 건물의 도로명·건물번호나 지번이 보이지 않으면 정답 표기를 의심할 수 있다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelAgreement {
    /// 입력에 정답의 도로명과 건물번호가 있다.
    Road,
    /// 입력에 정답의 지번(대표 또는 관련지번)이 있다.
    Jibun,
    /// 둘 다 보이지 않는다.
    Neither,
}

impl LabelAgreement {
    pub fn label(self) -> &'static str {
        match self {
            Self::Road => "road",
            Self::Jibun => "jibun",
            Self::Neither => "neither",
        }
    }
}

/// 입력이 정답 주소의 도로명·건물번호나 지번을 담고 있는지 글자로 대조한다.
/// 도로명·지번 이름 쪽의 띄어쓰기는 무시하고, 번호 뒤 띄어쓰기는 경계로 본다(`8 1층`은 8).
/// 번호는 앞의 0과 `-0` 부번을 떼고 비교한다(`0055-0030` → `55-30`, `689-0` → `689`).
pub fn label_agreement(entry: &AddressEntry<'_>, input: &str) -> LabelAgreement {
    let input = &normalize_numbers(input);
    let road = entry.road_name();
    if has_number_after(input, road, entry.main_no(), entry.sub_no())
        || has_number_after(
            input,
            &format!("{road}지하"),
            entry.main_no(),
            entry.sub_no(),
        )
    {
        return LabelAgreement::Road;
    }
    for j in entry.jibuns() {
        let place = j.place();
        let at = if j.is_mountain {
            format!("{place}산")
        } else {
            place.to_owned()
        };
        if has_number_after(input, &at, j.main_no, j.sub_no) {
            return LabelAgreement::Jibun;
        }
    }
    LabelAgreement::Neither
}

/// 숫자열의 앞 0을 떼고, 뒤에 숫자가 이어지지 않는 `-0`을 지운다.
pub(crate) fn normalize_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            out.push(c);
            continue;
        }
        let mut run = String::from(c);
        while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
            run.push(d);
            chars.next();
        }
        let trimmed = run.trim_start_matches('0');
        let value = if trimmed.is_empty() { "0" } else { trimmed };
        if value == "0" && out.ends_with('-') {
            out.pop();
        } else {
            out.push_str(value);
        }
    }
    out
}

/// `text`에 `main[-sub]`가 숫자 경계로 나오고, 그 앞부분이 띄어쓰기를 빼면 `prefix`로 끝나는지.
fn has_number_after(text: &str, prefix: &str, main: u32, sub: u32) -> bool {
    let prefix: String = prefix.chars().filter(|c| !c.is_whitespace()).collect();
    if prefix.is_empty() {
        return false;
    }
    let number = if sub == 0 {
        main.to_string()
    } else {
        format!("{main}-{sub}")
    };
    text.match_indices(&number).any(|(at, _)| {
        let before = &text[..at];
        if before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit() || c == '-')
        {
            return false;
        }
        let mut chars = text[at + number.len()..].chars();
        let after_ok = match chars.next() {
            Some(c) if c.is_ascii_digit() => false,
            Some('-') => !chars.next().is_some_and(|c| c.is_ascii_digit()),
            _ => true,
        };
        let head: String = before.chars().filter(|c| !c.is_whitespace()).collect();
        after_ok && head.ends_with(&prefix)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 별빛로와 한 자모만 다른 별빛료가 함께 있는 가상 DB.
    fn neighbor_roads() -> AddressDb {
        let mut db = AddressDb::new();
        db.add_text(
            "\
119982000001|별빛로|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
119982000002|별빛료|A|01|가상특별시|A|누리구|A|누리동|A|1|101|0||||
",
            "road_code.txt",
        )
        .unwrap();
        db.add_text(
            "\
1199820100100010000000001|119982000001|01|0|5|0|09982||||0
1199820100100020000000001|119982000002|01|0|5|0|09982||||0
1199820100100030000000001|119982000001|01|0|9|0|09982||||0
",
            "address.txt",
        )
        .unwrap();
        db
    }

    #[test]
    fn typo_that_is_another_real_address_is_detected() {
        let db = neighbor_roads();
        let byeolbit_5 = "1199820100100010000000001";
        let byeolbit_9 = "1199820100100030000000001";
        // `별빛로 5`의 오타 `별빛료 5`는 다른 건물의 올바른 주소다.
        assert!(is_other_real_address(
            &db,
            "가상특별시 누리구 별빛료 5",
            byeolbit_5
        ));
        // 9번은 별빛료에 없어 고쳐 읽으므로 정답이 성립한다.
        assert!(!is_other_real_address(
            &db,
            "가상특별시 누리구 별빛료 9",
            byeolbit_9
        ));
        // 정답 건물 자신의 주소면 충돌이 아니다.
        assert!(!is_other_real_address(
            &db,
            "가상특별시 누리구 별빛로 5",
            byeolbit_5
        ));
    }
}
