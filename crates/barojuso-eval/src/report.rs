//! 테스트셋 파일 읽기·쓰기와 정확도 집계.
//!
//! 테스트셋은 탭으로 구분한 텍스트다: `변형<TAB>정답 관리번호<TAB>입력[<TAB>정답 상세주소]`.
//! 넷째 칸은 상세주소 변형에만 있다 (v5부터). 세 칸짜리 예전 테스트셋도 그대로 읽는다.
//! 결과가 없어야 하는 입력은 정답 관리번호 자리에 [`NO_ANSWER`](`-`)를 적고 따로 집계한다 (v9부터).
//! 실제 입력 테스트셋(인허가 데이터 등)도 같은 형식으로 만들면 같은 도구로 잰다.

use std::fmt::Write as _;
use std::io::{BufRead, Write};

use anyhow::{Context, Result, bail};
use barojuso_core::{Code, MatchResult, Status};

use crate::variants::Kind;

const HEADER: &str = "kind\texpected\tinput\tdetail";
/// 행 단위 결과 TSV 머리줄. 입력 문자열은 기록하지 않는다.
pub const ROWS_HEADER: &str = "line\tkind\texpected\tstatus\tcode\tbest\ttotal\tconfidence";
/// 정답 관리번호 자리에 적는, 결과가 없어야 한다는 표시.
pub const NO_ANSWER: &str = "-";
/// v4까지의 머리줄
const OLD_HEADER: &str = "kind\texpected\tinput";

/// 테스트 한 건.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// 변형 이름 (`standard` 등)
    pub kind: String,
    /// 정답 도로명주소 관리번호. 결과가 없어야 하면 [`NO_ANSWER`].
    pub expected: String,
    pub input: String,
    /// 정답 상세주소 (`101동 1203호`). 상세주소 변형에만 있다.
    pub detail: Option<String>,
}

pub fn write_cases(out: &mut impl Write, cases: &[Case]) -> Result<()> {
    writeln!(
        out,
        "# barojuso-eval 테스트셋. 실제 주소DB에서 만들었으므로 저장소에 올리지 마세요."
    )?;
    writeln!(out, "{HEADER}")?;
    for c in cases {
        if c.input.contains(['\t', '\n']) {
            bail!("입력에 탭이나 줄바꿈이 있습니다: {:?}", c.input);
        }
        write!(out, "{}\t{}\t{}", c.kind, c.expected, c.input)?;
        if let Some(detail) = &c.detail {
            write!(out, "\t{detail}")?;
        }
        writeln!(out)?;
    }
    Ok(())
}

pub fn read_cases(input: impl BufRead) -> Result<Vec<Case>> {
    Ok(read_cases_with_lines(input)?
        .into_iter()
        .map(|(_, case)| case)
        .collect())
}

/// 테스트셋을 1부터 시작하는 파일 행 번호와 함께 읽는다.
pub fn read_cases_with_lines(input: impl BufRead) -> Result<Vec<(usize, Case)>> {
    let mut cases = Vec::new();
    for (i, line) in input.lines().enumerate() {
        let line = line.context("테스트셋을 읽지 못했습니다")?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line == HEADER || line == OLD_HEADER {
            continue;
        }
        let mut fields = line.splitn(4, '\t');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some(kind), Some(expected), Some(input), detail) => cases.push((
                i + 1,
                Case {
                    kind: kind.to_owned(),
                    expected: expected.to_owned(),
                    input: input.to_owned(),
                    detail: detail.map(str::to_owned),
                },
            )),
            _ => bail!(
                "{}번째 줄: 탭으로 구분된 세 칸이나 네 칸이어야 합니다",
                i + 1
            ),
        }
    }
    Ok(cases)
}

/// 변형 이름을 표에 쓸 설명으로 바꾼다. 모르는 이름은 그대로 쓴다.
fn kind_label(code: &str) -> &str {
    Kind::from_code(code)
        .map(Kind::label)
        .or_else(|| crate::adversarial::AdvKind::from_code(code).map(|k| k.label()))
        .or_else(|| crate::consumer::ConsKind::from_code(code).map(|k| k.label()))
        .unwrap_or(code)
}

/// 행 단위 결과 TSV의 머리줄을 쓴다.
pub fn write_rows_header(out: &mut impl Write) -> std::io::Result<()> {
    writeln!(out, "{ROWS_HEADER}")
}

/// 테스트 한 건의 행 단위 결과를 TSV 한 줄로 쓴다. 입력 문자열은 기록하지 않는다.
pub fn write_row(
    out: &mut impl Write,
    line: usize,
    case: &Case,
    result: &MatchResult<'_>,
) -> std::io::Result<()> {
    let best = result.best().map(|e| e.mgmt_no()).unwrap_or_default();
    let conf = result
        .confidence
        .map(|p| format!("{p:.4}"))
        .unwrap_or_default();
    writeln!(
        out,
        "{line}\t{}\t{}\t{}\t{}\t{best}\t{}\t{conf}",
        case.kind,
        case.expected,
        result.status.label(),
        result.code.code(),
        result.total
    )
}

/// 변형 하나의 집계.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub n: usize,
    /// 1순위 후보가 정답
    pub top1: usize,
    /// 상위 3개 안에 정답
    pub top3: usize,
    pub confirmed: usize,
    /// 확정이면서 정답 (확정인데 틀린 것이 가장 위험한 오류다)
    pub confirmed_correct: usize,
    pub ambiguous: usize,
    pub not_found: usize,
}

impl Tally {
    pub fn add(&mut self, result: &MatchResult<'_>, expected: &str) {
        self.n += 1;
        let rank = result
            .candidates
            .iter()
            .position(|e| e.mgmt_no() == expected);
        if rank == Some(0) {
            self.top1 += 1;
        }
        if rank.is_some_and(|r| r < 3) {
            self.top3 += 1;
        }
        match result.status {
            Status::Confirmed => {
                self.confirmed += 1;
                if rank == Some(0) {
                    self.confirmed_correct += 1;
                }
            }
            Status::Ambiguous => self.ambiguous += 1,
            Status::NotFound => self.not_found += 1,
        }
    }

    pub fn merge(&mut self, other: &Tally) {
        self.n += other.n;
        self.top1 += other.top1;
        self.top3 += other.top3;
        self.confirmed += other.confirmed;
        self.confirmed_correct += other.confirmed_correct;
        self.ambiguous += other.ambiguous;
        self.not_found += other.not_found;
    }
}

/// 결과가 없어야 하는 변형 하나의 집계 (정답 자리가 [`NO_ANSWER`]인 테스트).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NegativeTally {
    pub n: usize,
    pub not_found: usize,
    /// 없음이면서 처리 코드가 변형의 기대 코드([`Kind::expected_code`])와 같다
    pub code_ok: usize,
    pub ambiguous: usize,
    /// 확정 (있지도 않은 주소를 하나로 정한 것이므로 가장 위험한 오류다)
    pub confirmed: usize,
}

impl NegativeTally {
    pub fn add(&mut self, result: &MatchResult<'_>, expected_code: Option<Code>) {
        self.n += 1;
        match result.status {
            Status::Confirmed => self.confirmed += 1,
            Status::Ambiguous => self.ambiguous += 1,
            Status::NotFound => {
                self.not_found += 1;
                if expected_code == Some(result.code) {
                    self.code_ok += 1;
                }
            }
        }
    }

    pub fn merge(&mut self, other: &NegativeTally) {
        self.n += other.n;
        self.not_found += other.not_found;
        self.code_ok += other.code_ok;
        self.ambiguous += other.ambiguous;
        self.confirmed += other.confirmed;
    }
}

/// 상세주소 변형 하나의 집계 (정답 상세주소가 있는 테스트만).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DetailTally {
    pub n: usize,
    /// 동·층·호가 정답과 같고 미해석 토큰이 없다
    pub detail_correct: usize,
    /// 위에 더해 1순위 주소도 정답이다 (공식 표기 전체가 맞음)
    pub both_correct: usize,
}

impl DetailTally {
    pub fn add(&mut self, result: &MatchResult<'_>, expected: &str, expected_detail: &str) {
        self.n += 1;
        let detail_ok = result.detail.text() == expected_detail && result.detail.other.is_empty();
        if detail_ok {
            self.detail_correct += 1;
            if result.best().is_some_and(|e| e.mgmt_no() == expected) {
                self.both_correct += 1;
            }
        }
    }

    pub fn merge(&mut self, other: &DetailTally) {
        self.n += other.n;
        self.detail_correct += other.detail_correct;
        self.both_correct += other.both_correct;
    }
}

/// 실패한 예 하나.
#[derive(Debug, Clone)]
pub struct Miss {
    pub input: String,
    pub status: Status,
    /// 1순위 후보의 표기, 또는 없는 이유
    pub got: String,
}

/// 자동 승인 평가에 쓰는 신뢰도 임계값.
pub const AUTO_APPROVE_THRESHOLDS: [f64; 4] = [0.9, 0.95, 0.99, 0.999];

/// 신뢰도 구간(0.1 간격 10구간 중 하나)의 집계.
#[derive(Debug, Clone, Copy, Default)]
pub struct CalibrationBin {
    pub n: usize,
    pub sum_p: f64,
    pub correct: usize,
}

/// 신뢰도 보정 지표 집계 (`confidence`가 `Some`인 정답 있는 행 기준).
#[derive(Debug, Clone, Default)]
pub struct CalibrationStats {
    scored: usize,
    unscored: usize,
    brier_sum: f64,
    bins: [CalibrationBin; 10],
    confirmed_n: usize,
    confirmed_sum_p: f64,
    confirmed_correct: usize,
    /// [`AUTO_APPROVE_THRESHOLDS`]별 (승인 건수, 오답 건수)
    thresholds: [(usize, usize); 4],
}

impl CalibrationStats {
    /// `confidence`가 `Some`인 정답 있는 행 1건을 더한다.
    pub fn add_scored(&mut self, p: f64, top1_correct: bool, confirmed: bool) {
        self.scored += 1;
        let y = if top1_correct { 1.0 } else { 0.0 };
        self.brier_sum += (p - y) * (p - y);
        let idx = ((p * 10.0).floor() as usize).min(9);
        self.bins[idx].n += 1;
        self.bins[idx].sum_p += p;
        if top1_correct {
            self.bins[idx].correct += 1;
        }
        if confirmed {
            self.confirmed_n += 1;
            self.confirmed_sum_p += p;
            if top1_correct {
                self.confirmed_correct += 1;
            }
        }
        for (i, &thr) in AUTO_APPROVE_THRESHOLDS.iter().enumerate() {
            if p >= thr {
                self.thresholds[i].0 += 1;
                if !top1_correct {
                    self.thresholds[i].1 += 1;
                }
            }
        }
    }

    /// `NotFound`라서 `confidence`가 없는 정답 있는 행 수를 더한다.
    pub fn add_unscored(&mut self, count: usize) {
        self.unscored += count;
    }

    pub fn scored(&self) -> usize {
        self.scored
    }

    pub fn unscored(&self) -> usize {
        self.unscored
    }

    /// 0.1 간격 10구간 ECE (건수 가중 평균 `|평균 신뢰도 - 1순위 정답률|`).
    pub fn ece(&self) -> f64 {
        if self.scored == 0 {
            return 0.0;
        }
        let sum: f64 = self
            .bins
            .iter()
            .filter(|b| b.n > 0)
            .map(|b| {
                let avg_p = b.sum_p / b.n as f64;
                let acc = b.correct as f64 / b.n as f64;
                (avg_p - acc).abs() * b.n as f64
            })
            .sum();
        sum / self.scored as f64
    }

    /// Brier 점수.
    pub fn brier(&self) -> f64 {
        if self.scored == 0 {
            return 0.0;
        }
        self.brier_sum / self.scored as f64
    }

    /// 확정 행의 (건수, 평균 신뢰도, 실제 1순위 정답률).
    pub fn confirmed_calibration(&self) -> (usize, f64, f64) {
        if self.confirmed_n == 0 {
            return (0, 0.0, 0.0);
        }
        (
            self.confirmed_n,
            self.confirmed_sum_p / self.confirmed_n as f64,
            self.confirmed_correct as f64 / self.confirmed_n as f64,
        )
    }

    /// 임계값별 (임계값, 승인 건수, 오답 건수).
    pub fn threshold_rows(&self) -> [(f64, usize, usize); 4] {
        let mut out = [(0.0, 0, 0); 4];
        for i in 0..4 {
            out[i] = (
                AUTO_APPROVE_THRESHOLDS[i],
                self.thresholds[i].0,
                self.thresholds[i].1,
            );
        }
        out
    }

    /// "신뢰도 보정" 마크다운 보고서.
    pub fn format_markdown(&self) -> String {
        if self.scored == 0 {
            return String::new();
        }
        let total = self.scored + self.unscored;
        let mut s = String::new();
        let _ = writeln!(
            s,
            "- **ECE (10구간)**: {:.4} / **Brier 점수**: {:.5} (신뢰도 있음 {}건, 없음 {}건)",
            self.ece(),
            self.brier(),
            self.scored,
            self.unscored
        );
        let (cn, c_mean, c_acc) = self.confirmed_calibration();
        if cn > 0 {
            let _ = writeln!(
                s,
                "- **확정 행 평균 신뢰도**: {c_mean:.4} / **실제 정답률**: {c_acc:.4} (차이 {:+.4}, 확정 {cn}건)",
                c_mean - c_acc
            );
        }
        s.push('\n');
        s.push_str("| 신뢰도 구간 | 건수 | 평균 신뢰도 | 1순위 정답률 |\n");
        s.push_str("|---|---:|---:|---:|\n");
        for (i, b) in self.bins.iter().enumerate().filter(|(_, b)| b.n > 0) {
            let lo = i as f64 / 10.0;
            let hi = (i + 1) as f64 / 10.0;
            let avg_p = b.sum_p / b.n as f64;
            let acc = b.correct as f64 / b.n as f64;
            let _ = writeln!(
                s,
                "| {lo:.1}–{hi:.1} | {} | {avg_p:.4} | {:.1}% |",
                b.n,
                acc * 100.0
            );
        }
        s.push('\n');
        s.push_str("| 자동 승인 임계값 | 승인 건수 | 전체 비율 | 오답 수 |\n");
        s.push_str("|---|---:|---:|---:|\n");
        for (thr, approved, wrong) in self.threshold_rows() {
            let label = if thr == 0.999 {
                format!("≥ {thr:.3}")
            } else {
                format!("≥ {thr:.2}")
            };
            let _ = writeln!(
                s,
                "| {label} | {approved} | {} | {wrong} |",
                percent(approved, total)
            );
        }
        s
    }
}

/// 변형별 집계. 변형은 [`Kind::ALL`] 순서, 모르는 변형은 처음 나온 순서로 둔다.
#[derive(Debug, Default)]
pub struct Report {
    rows: Vec<(String, Tally, Vec<Miss>)>,
    /// 정답 상세주소가 있는 변형의 상세주소 집계와 틀린 예
    details: Vec<(String, DetailTally, Vec<Miss>)>,
    /// 결과가 없어야 하는 변형의 집계와 틀린 예
    negatives: Vec<(String, NegativeTally, Vec<Miss>)>,
    /// 정답이 있는 테스트의 처리 코드별 건수 ([`Code::ALL`] 순서)
    codes: [usize; Code::ALL.len()],
    /// 신뢰도 보정 집계 (정답이 있는 테스트)
    calibration: CalibrationStats,
    keep_misses: usize,
}

impl Report {
    pub fn new(keep_misses: usize) -> Self {
        let rows = Kind::ALL
            .iter()
            .map(|k| (k.code().to_owned(), Tally::default(), Vec::new()))
            .collect();
        Report {
            rows,
            details: Vec::new(),
            negatives: Vec::new(),
            codes: [0; Code::ALL.len()],
            calibration: CalibrationStats::default(),
            keep_misses,
        }
    }

    pub fn add(&mut self, case: &Case, result: &MatchResult<'_>) {
        if case.expected == NO_ANSWER {
            self.add_negative(case, result);
            return;
        }
        if let Some(i) = Code::ALL.iter().position(|&c| c == result.code) {
            self.codes[i] += 1;
        }
        let at = match self.rows.iter().position(|(k, ..)| *k == case.kind) {
            Some(at) => at,
            None => {
                self.rows
                    .push((case.kind.clone(), Tally::default(), Vec::new()));
                self.rows.len() - 1
            }
        };
        if let Some(expected_detail) = &case.detail {
            self.add_detail(case, expected_detail, result);
        }
        let (_, tally, misses) = &mut self.rows[at];
        let before = tally.top1;
        tally.add(result, &case.expected);
        let top1_ok = tally.top1 > before;
        match result.confidence {
            Some(p) => self
                .calibration
                .add_scored(p, top1_ok, result.status == Status::Confirmed),
            None => self.calibration.add_unscored(1),
        }
        if !top1_ok && misses.len() < self.keep_misses {
            let got = match (result.best(), &result.reason) {
                (Some(best), _) => best.road_address(),
                (None, Some(reason)) => reason.clone(),
                (None, None) => String::new(),
            };
            misses.push(Miss {
                input: case.input.clone(),
                status: result.status,
                got,
            });
        }
    }

    fn add_negative(&mut self, case: &Case, result: &MatchResult<'_>) {
        let at = match self.negatives.iter().position(|(k, ..)| *k == case.kind) {
            Some(at) => at,
            None => {
                self.negatives
                    .push((case.kind.clone(), NegativeTally::default(), Vec::new()));
                self.negatives.len() - 1
            }
        };
        let expected_code = Kind::from_code(&case.kind).and_then(Kind::expected_code);
        let (_, tally, misses) = &mut self.negatives[at];
        tally.add(result, expected_code);
        let ok = result.status == Status::NotFound
            && expected_code.is_none_or(|code| code == result.code);
        if !ok && misses.len() < self.keep_misses {
            let got = match result.best() {
                Some(best) => best.road_address(),
                None => format!(
                    "{} {}",
                    result.code.code(),
                    result.reason.as_deref().unwrap_or("")
                ),
            };
            misses.push(Miss {
                input: case.input.clone(),
                status: result.status,
                got,
            });
        }
    }

    pub fn negative_tally(&self, kind: &str) -> Option<&NegativeTally> {
        self.negatives
            .iter()
            .find(|(k, ..)| k == kind)
            .map(|(_, t, _)| t)
    }

    fn add_detail(&mut self, case: &Case, expected_detail: &str, result: &MatchResult<'_>) {
        let at = match self.details.iter().position(|(k, ..)| *k == case.kind) {
            Some(at) => at,
            None => {
                self.details
                    .push((case.kind.clone(), DetailTally::default(), Vec::new()));
                self.details.len() - 1
            }
        };
        let (_, tally, misses) = &mut self.details[at];
        let before = tally.detail_correct;
        tally.add(result, &case.expected, expected_detail);
        if tally.detail_correct == before && misses.len() < self.keep_misses {
            let d = &result.detail;
            misses.push(Miss {
                input: case.input.clone(),
                status: result.status,
                got: format!(
                    "상세주소 {:?}, 읽지 못함 {:?} (정답 {expected_detail:?})",
                    d.text(),
                    d.other
                ),
            });
        }
    }

    pub fn detail_tally(&self, kind: &str) -> Option<&DetailTally> {
        self.details
            .iter()
            .find(|(k, ..)| k == kind)
            .map(|(_, t, _)| t)
    }

    pub fn tally(&self, kind: &str) -> Option<&Tally> {
        self.rows
            .iter()
            .find(|(k, ..)| k == kind)
            .map(|(_, t, _)| t)
    }

    pub fn total(&self) -> Tally {
        let mut total = Tally::default();
        for (_, t, _) in &self.rows {
            total.merge(t);
        }
        total
    }

    /// 마크다운 표.
    pub fn table(&self) -> String {
        let mut s = String::new();
        s.push_str("| 변형 | 예 | 건수 | 1순위 정답 | 상위 3 안 정답 | 확정 | 확정 중 정답 | 모호 | 없음 |\n");
        s.push_str("|---|---|---:|---:|---:|---:|---:|---:|---:|\n");
        for (code, t, _) in self.rows.iter().filter(|(_, t, _)| t.n > 0) {
            let kind = Kind::from_code(code);
            let label = kind_label(code);
            let example = kind.map_or("", Kind::example);
            let _ = writeln!(s, "| {label} | {example} | {} |", row(t));
        }
        let _ = writeln!(s, "| **전체** | | {} |", row(&self.total()));
        s
    }

    /// 확정했는데 틀린 건수를 반올림 없이 적은 한 줄. 표의 백분율은 소수 첫째 자리까지라서
    /// 수만 건 중 몇 건이 틀려도 100.0%로 보인다.
    pub fn wrong_confirmed_line(&self) -> String {
        let by_kind: Vec<String> = self
            .rows
            .iter()
            .filter(|(_, t, _)| t.confirmed > t.confirmed_correct)
            .map(|(code, t, _)| {
                let label = kind_label(code);
                format!("{label} {}", t.confirmed - t.confirmed_correct)
            })
            .collect();
        let total = self.total();
        let wrong = total.confirmed - total.confirmed_correct;
        if by_kind.is_empty() {
            format!(
                "확정했는데 틀린 경우: {wrong}건 (확정 {}건 중)",
                total.confirmed
            )
        } else {
            format!(
                "확정했는데 틀린 경우: {wrong}건 (확정 {}건 중. {})",
                total.confirmed,
                by_kind.join(", ")
            )
        }
    }

    /// 상세주소 분리 표. 정답 상세주소가 있는 테스트가 없으면 빈 문자열.
    pub fn detail_table(&self) -> String {
        if self.details.is_empty() {
            return String::new();
        }
        let mut details = self.details.clone();
        details.sort_by_key(|(code, ..)| kind_order(code));
        let mut s = String::new();
        s.push_str("| 변형 | 건수 | 동·층·호 정답 | 주소와 동·층·호 모두 정답 |\n");
        s.push_str("|---|---:|---:|---:|\n");
        let mut total = DetailTally::default();
        for (code, t, _) in &details {
            let label = kind_label(code);
            let _ = writeln!(s, "| {label} | {} |", detail_row(t));
            total.merge(t);
        }
        let _ = writeln!(s, "| **전체** | {} |", detail_row(&total));
        s
    }

    /// 결과가 없어야 하는 변형의 표. 그런 테스트가 없으면 빈 문자열.
    pub fn negative_table(&self) -> String {
        if self.negatives.is_empty() {
            return String::new();
        }
        let mut negatives = self.negatives.clone();
        negatives.sort_by_key(|(code, ..)| kind_order(code));
        let mut s = String::new();
        s.push_str("| 변형 | 예 | 건수 | 없음 | 처리 코드 맞음 | 모호 | 확정 |\n");
        s.push_str("|---|---|---:|---:|---:|---:|---:|\n");
        let mut total = NegativeTally::default();
        for (code, t, _) in &negatives {
            let kind = Kind::from_code(code);
            let label = kind_label(code);
            let example = kind.map_or("", Kind::example);
            let expected = kind.and_then(Kind::expected_code);
            let code_ok = match expected {
                Some(c) => format!("{} (`{}`)", percent(t.code_ok, t.n), c.code()),
                None => "-".to_owned(),
            };
            let _ = writeln!(
                s,
                "| {label} | {example} | {} | {} | {code_ok} | {} | {} |",
                t.n,
                percent(t.not_found, t.n),
                percent(t.ambiguous, t.n),
                percent(t.confirmed, t.n)
            );
            total.merge(t);
        }
        let _ = writeln!(
            s,
            "| **전체** | | {} | {} | | {} | {} |",
            total.n,
            percent(total.not_found, total.n),
            percent(total.ambiguous, total.n),
            percent(total.confirmed, total.n)
        );
        s
    }

    /// 결과가 없어야 하는 입력을 확정한 건수를 반올림 없이 적은 한 줄.
    pub fn negative_confirmed_line(&self) -> String {
        let mut total = NegativeTally::default();
        for (_, t, _) in &self.negatives {
            total.merge(t);
        }
        format!(
            "결과가 없어야 하는 입력을 확정한 경우: {}건 ({}건 중)",
            total.confirmed, total.n
        )
    }

    /// 정답이 있는 테스트의 처리 코드 분포 표.
    pub fn code_table(&self) -> String {
        let total: usize = self.codes.iter().sum();
        let mut s = String::new();
        s.push_str("| 처리 코드 | 설명 | 건수 | 비율 |\n");
        s.push_str("|---|---|---:|---:|\n");
        for (code, &n) in Code::ALL.iter().zip(&self.codes).filter(|(_, n)| **n > 0) {
            let _ = writeln!(
                s,
                "| `{}` | {} | {n} | {} |",
                code.code(),
                code.label(),
                percent(n, total)
            );
        }
        s
    }

    /// 신뢰도 보정 집계.
    pub fn calibration(&self) -> &CalibrationStats {
        &self.calibration
    }

    /// 신뢰도 보정 마크다운 절. `confidence`가 있는 행이 없으면 빈 문자열.
    pub fn calibration_section(&self) -> String {
        self.calibration.format_markdown()
    }

    /// 변형별 실패 예. 주소를 틀린 예, 상세주소를 틀린 예, 결과가 없어야 하는데 다르게 나온 예 순이다.
    pub fn misses(&self) -> String {
        let mut s = String::new();
        let address = self.rows.iter().map(|(code, _, m)| (code, "", m));
        let detail = self
            .details
            .iter()
            .map(|(code, _, m)| (code, " 상세주소", m));
        let negative = self.negatives.iter().map(|(code, _, m)| (code, "", m));
        let all = address.chain(detail).chain(negative);
        for (code, suffix, misses) in all.filter(|(_, _, m)| !m.is_empty()) {
            let label = kind_label(code);
            let _ = writeln!(s, "[{label}{suffix}]");
            for m in misses {
                let _ = writeln!(s, "  {}  →  {}: {}", m.input, m.status.label(), m.got);
            }
        }
        s
    }
}

/// [`Kind::ALL`] 안의 순서. 모르는 변형은 맨 뒤.
fn kind_order(code: &str) -> usize {
    Kind::ALL
        .iter()
        .position(|k| k.code() == code)
        .unwrap_or(usize::MAX)
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        "-".to_owned()
    } else {
        format!("{:.1}%", part as f64 * 100.0 / whole as f64)
    }
}

fn detail_row(t: &DetailTally) -> String {
    format!(
        "{} | {} | {}",
        t.n,
        percent(t.detail_correct, t.n),
        percent(t.both_correct, t.n)
    )
}

fn row(t: &Tally) -> String {
    format!(
        "{} | {} | {} | {} | {} | {} | {}",
        t.n,
        percent(t.top1, t.n),
        percent(t.top3, t.n),
        percent(t.confirmed, t.n),
        percent(t.confirmed_correct, t.confirmed),
        percent(t.ambiguous, t.n),
        percent(t.not_found, t.n),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases_round_trip() {
        let cases = vec![
            Case {
                kind: "standard".into(),
                expected: "1".into(),
                input: "가나다로 12 (가상동)".into(),
                detail: None,
            },
            Case {
                kind: "detail".into(),
                expected: "2".into(),
                input: "가나다로12 101동 1203호".into(),
                detail: Some("101동 1203호".into()),
            },
        ];
        let mut buf = Vec::new();
        write_cases(&mut buf, &cases).unwrap();
        assert_eq!(read_cases(buf.as_slice()).unwrap(), cases);
    }

    #[test]
    fn reads_three_column_sets() {
        let old = "kind\texpected\tinput\nstandard\t1\t가나다로 12\n";
        let cases = read_cases(old.as_bytes()).unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].input, "가나다로 12");
        assert_eq!(cases[0].detail, None);
    }

    #[test]
    fn rejects_tabs_and_short_lines() {
        let bad = [Case {
            kind: "standard".into(),
            expected: "1".into(),
            input: "a\tb".into(),
            detail: None,
        }];
        assert!(write_cases(&mut Vec::new(), &bad).is_err());
        assert!(read_cases("standard\t1\n".as_bytes()).is_err());
    }

    #[test]
    fn detail_counts_only_a_clean_split() {
        let result = |dong: &str, other: &[&str]| MatchResult {
            status: Status::NotFound,
            code: Code::NotAddress,
            confidence: None,
            candidates: Vec::new(),
            total: 0,
            explanation: Vec::new(),
            reason: None,
            rest: String::new(),
            detail: barojuso_core::Detail {
                dong: Some(dong.to_owned()),
                ho: Some("1203".to_owned()),
                other: other.iter().map(|s| (*s).to_owned()).collect(),
                ..Default::default()
            },
        };
        let mut t = DetailTally::default();
        t.add(&result("101", &[]), "1", "101동 1203호");
        t.add(&result("102", &[]), "1", "101동 1203호");
        t.add(&result("101", &["상가"]), "1", "101동 1203호");
        assert_eq!(t.n, 3);
        assert_eq!(t.detail_correct, 1);
        // 후보가 없으면 주소까지 맞은 것은 아니다.
        assert_eq!(t.both_correct, 0);
    }

    #[test]
    fn wrong_confirmed_is_counted_exactly() {
        let mut report = Report::new(0);
        assert_eq!(
            report.wrong_confirmed_line(),
            "확정했는데 틀린 경우: 0건 (확정 0건 중)"
        );
        let tally = |confirmed, confirmed_correct| Tally {
            n: 30_000,
            confirmed,
            confirmed_correct,
            ..Tally::default()
        };
        report.rows[0].1 = tally(29_000, 29_000);
        let admin_jibun = Kind::AdminJibun.code();
        let row = report
            .rows
            .iter_mut()
            .find(|(code, _, _)| code == admin_jibun);
        row.unwrap().1 = tally(700, 693);
        // 표에서는 반올림해서 100.0%로 보이는 비율이다.
        assert_eq!(percent(29_693, 29_700), "100.0%");
        assert_eq!(
            report.wrong_confirmed_line(),
            "확정했는데 틀린 경우: 7건 (확정 29700건 중. 행정동 + 지번 7)"
        );
    }

    #[test]
    fn negatives_are_counted_apart() {
        let result = |code: Code| MatchResult {
            status: code.status(),
            code,
            confidence: None,
            candidates: Vec::new(),
            total: 0,
            explanation: Vec::new(),
            reason: None,
            rest: String::new(),
            detail: barojuso_core::Detail::default(),
        };
        let case = |kind: &str| Case {
            kind: kind.into(),
            expected: NO_ANSWER.into(),
            input: format!("{kind} 입력"),
            detail: None,
        };
        let mut report = Report::new(5);
        report.add(&case("region_only"), &result(Code::RegionOnly));
        report.add(&case("region_only"), &result(Code::NotAddress));
        // 기대 코드가 없는 변형(실제 입력 테스트셋 등)은 없음이기만 하면 된다.
        report.add(&case("custom"), &result(Code::NotAddress));

        let t = report.negative_tally("region_only").unwrap();
        assert_eq!((t.n, t.not_found, t.code_ok), (2, 2, 1));
        assert_eq!(report.negative_tally("custom").unwrap().not_found, 1);
        // 정답이 있는 표와 처리 코드 분포에는 넣지 않는다.
        assert_eq!(report.total().n, 0);
        assert_eq!(report.code_table().lines().count(), 2);
        assert_eq!(
            report.negative_confirmed_line(),
            "결과가 없어야 하는 입력을 확정한 경우: 0건 (3건 중)"
        );
        let misses = report.misses();
        assert!(misses.contains("region_only 입력  →  없음: not_address"));
        assert!(!misses.contains("custom 입력"));
    }

    #[test]
    fn percent_handles_empty() {
        assert_eq!(percent(0, 0), "-");
        assert_eq!(percent(1, 3), "33.3%");
    }

    #[test]
    fn calibration_computes_ece_brier_and_thresholds() {
        let mut stats = CalibrationStats::default();
        // 구간 0.9-1.0에 2건(0.95 정답, 0.99 오답 -> 평균 0.97, 정답률 0.50, 차이 0.47)
        stats.add_scored(0.95, true, true);
        stats.add_scored(0.99, false, true);
        // 구간 0.5-0.6에 2건(0.55 정답, 0.55 오답 -> 평균 0.55, 정답률 0.50, 차이 0.05)
        stats.add_scored(0.55, true, false);
        stats.add_scored(0.55, false, false);
        stats.add_unscored(1);

        assert!((stats.ece() - (0.47 * 2.0 + 0.05 * 2.0) / 4.0).abs() < 1e-9);
        let expected_brier =
            (0.05_f64.powi(2) + 0.99_f64.powi(2) + 0.45_f64.powi(2) + 0.55_f64.powi(2)) / 4.0;
        assert!((stats.brier() - expected_brier).abs() < 1e-9);
        let rows = stats.threshold_rows();
        assert_eq!(rows[0], (0.9, 2, 1));
        assert_eq!(rows[1], (0.95, 2, 1));
        assert_eq!(rows[2], (0.99, 1, 1));
        assert_eq!(rows[3], (0.999, 0, 0));
        let md = stats.format_markdown();
        assert!(md.contains("ECE (10구간)"), "{md}");
        assert!(md.contains("없음 1건"), "{md}");
    }
}
