//! 공공 인허가 데이터 CSV에서 실제 입력 테스트셋을 만든다.
//!
//! 인허가 데이터는 한 행에 도로명주소와 지번주소를 함께 적는다. 한쪽 주소가 높은 신뢰도로 확정되면
//! 그 관리번호를 정답으로 삼고 **다른 쪽 주소**를 입력으로 쓴다(교차 검증). 정답을 정할 때 쓴 쪽은
//! 입력에 들어가지 않으므로, 입력 쪽의 어려움은 그대로 남는다.
//!
//! 만든 파일은 실제 주소를 담으므로 저장소에 올리지 않는다. 최종 검증용으로 만든 파일은 행 단위
//! 결과나 실패 예를 보지 않고, 수용 시험 때 집계만 본다.

use std::io::BufRead;

use anyhow::{Context, Result, bail};
use barojuso_core::{AddressDb, Code, Status};

use crate::report::Case;
use crate::rng::Rng;

/// 인허가 CSV 한 행에서 쓰는 값.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseRow {
    pub road: String,
    pub jibun: String,
    /// 폐업·취소 등 영업 중이 아닌 사업장
    pub closed: bool,
}

/// 만들 테스트 건수.
#[derive(Debug, Clone, Copy)]
pub struct Quota {
    pub road: usize,
    pub jibun: usize,
    pub closed_road: usize,
    pub closed_jibun: usize,
}

/// CSV 한 줄을 칸으로 나눈다. 따옴표 안의 쉼표와 `""`를 처리한다.
pub fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    fields
}

fn decode_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => encoding_rs::EUC_KR.decode(bytes).0.into_owned(),
    }
}

/// 인허가 CSV를 읽어 도로명주소·지번주소가 모두 있는 행을 돌려준다.
/// 헤더에서 `도로명주소`(또는 `도로명전체주소`)·`지번주소`(또는 `소재지전체주소`)·`영업상태명` 열을 찾는다.
/// UTF-8과 CP949를 줄마다 판별한다. 따옴표 안 줄바꿈은 다음 줄과 이어 붙인다.
pub fn read_license_rows(input: impl BufRead) -> Result<Vec<LicenseRow>> {
    let mut lines = input.split(b'\n');
    let header = match lines.next() {
        Some(line) => decode_line(&line.context("CSV를 읽지 못했습니다")?),
        None => bail!("CSV가 비어 있습니다"),
    };
    let header = split_csv_line(header.trim_start_matches('\u{feff}').trim_end_matches('\r'));
    let find = |names: &[&str]| {
        header
            .iter()
            .position(|h| names.contains(&h.trim()))
            .with_context(|| format!("CSV 헤더에 {} 열이 없습니다", names.join(" 또는 ")))
    };
    let road_col = find(&["도로명주소", "도로명전체주소"])?;
    let jibun_col = find(&["지번주소", "소재지전체주소"])?;
    let state_col = find(&["영업상태명"])?;

    let mut rows = Vec::new();
    let mut pending = String::new();
    for line in lines {
        let line = decode_line(&line.context("CSV를 읽지 못했습니다")?);
        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(line.trim_end_matches('\r'));
        if pending.matches('"').count() % 2 == 1 {
            continue;
        }
        let fields = split_csv_line(&pending);
        pending.clear();
        let get = |i: usize| fields.get(i).map_or("", |s| s.trim());
        let (road, jibun, state) = (get(road_col), get(jibun_col), get(state_col));
        if road.is_empty() || jibun.is_empty() {
            continue;
        }
        rows.push(LicenseRow {
            road: road.to_owned(),
            jibun: jibun.to_owned(),
            closed: !state.contains("영업") || state.contains("폐업"),
        });
    }
    Ok(rows)
}

/// 한쪽 주소로 정답을 정할 수 있으면 그 관리번호. 정답은 확정이면서 처리 코드가 `expected_code`이고
/// 신뢰도가 `min_confidence` 이상일 때만 정한다(오타 교정·건물명 조회로 정한 정답은 쓰지 않는다).
fn gold(db: &AddressDb, text: &str, expected_code: Code, min_confidence: f64) -> Option<String> {
    let result = db.search(text);
    if result.status != Status::Confirmed
        || result.code != expected_code
        || result.confidence.is_none_or(|p| p < min_confidence)
    {
        return None;
    }
    result.best().map(|e| e.mgmt_no())
}

/// 행을 무작위 순서로 보며 할당량을 채운다. 한 행은 한 건만 만든다(같은 사업장의 도로명·지번이
/// 둘 다 들어가지 않게). 같은 DB·행·시드면 결과가 같다.
pub fn build_cases(
    db: &AddressDb,
    rows: &[LicenseRow],
    prefix: &str,
    quota: Quota,
    min_confidence: f64,
    seed: u64,
) -> Vec<Case> {
    let mut rng = Rng::new(seed);
    let order = rng.sample_indices(rows.len(), rows.len());
    let mut left = quota;
    let mut cases = Vec::new();
    for i in order {
        if left.road + left.jibun + left.closed_road + left.closed_jibun == 0 {
            break;
        }
        let row = &rows[i];
        let (want_road, want_jibun) = if row.closed {
            (&mut left.closed_road, &mut left.closed_jibun)
        } else {
            (&mut left.road, &mut left.jibun)
        };
        // 남은 할당량이 많은 쪽을 먼저 시도한다.
        let jibun_first = *want_jibun >= *want_road;
        let status = if row.closed { "closed_" } else { "" };
        for as_jibun in [jibun_first, !jibun_first] {
            let want = if as_jibun {
                &mut *want_jibun
            } else {
                &mut *want_road
            };
            if *want == 0 {
                continue;
            }
            let (input, other, other_code, kind) = if as_jibun {
                (&row.jibun, &row.road, Code::Road, "jibun")
            } else {
                (&row.road, &row.jibun, Code::Jibun, "road")
            };
            if input.contains(['\t', '\n']) {
                continue;
            }
            if let Some(expected) = gold(db, other, other_code, min_confidence) {
                *want -= 1;
                cases.push(Case {
                    kind: format!("{prefix}_{status}{kind}"),
                    expected,
                    input: input.clone(),
                    detail: None,
                });
                break;
            }
        }
    }
    cases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_line_keeps_quoted_commas_and_quotes() {
        assert_eq!(
            split_csv_line("a,\"서울특별시 가상구 가나다로 1, 2층\",\"x\"\"y\",,"),
            vec!["a", "서울특별시 가상구 가나다로 1, 2층", "x\"y", "", ""]
        );
    }

    #[test]
    fn reads_rows_with_both_addresses_and_status() {
        let csv = "\u{feff}관리번호,영업상태명,도로명주소,지번주소\n\
                   1,영업/정상,\"가상시 가나다로 1, 2층\",가상시 가상동 1-2\n\
                   2,폐업,가상시 가나다로 3,가상시 가상동 3\n\
                   3,영업/정상,,가상시 가상동 4\n";
        let rows = read_license_rows(csv.as_bytes()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].road, "가상시 가나다로 1, 2층");
        assert!(!rows[0].closed);
        assert!(rows[1].closed);
    }

    #[test]
    fn missing_column_is_an_error() {
        assert!(read_license_rows("관리번호,주소\n1,x\n".as_bytes()).is_err());
    }
}
