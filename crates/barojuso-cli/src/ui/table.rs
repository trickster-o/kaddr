//! CSV·TSV·텍스트 표 읽기와 셀·열 한도.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DelimMode {
    Lines,
    Tsv,
    Csv,
}

impl DelimMode {
    pub(super) fn from_param(s: Option<&str>) -> Self {
        match s {
            Some("tsv") => Self::Tsv,
            Some("csv") => Self::Csv,
            _ => Self::Lines,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Lines => "lines",
            Self::Tsv => "tsv",
            Self::Csv => "csv",
        }
    }
}

pub(super) fn guess_delim_mode(text: &str) -> DelimMode {
    let mut non_empty = 0usize;
    let mut tab_lines = 0usize;
    let mut first_line_has_comma = false;
    for line in text.lines() {
        let trimmed = line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        if non_empty == 0 && trimmed.contains(',') {
            first_line_has_comma = true;
        }
        non_empty += 1;
        if trimmed.contains('\t') {
            tab_lines += 1;
        }
        if non_empty >= 10 {
            break;
        }
    }
    if non_empty == 0 {
        return DelimMode::Lines;
    }
    if tab_lines * 2 >= non_empty {
        return DelimMode::Tsv;
    }
    // 셀 내부 줄바꿈이 있는 정상 CSV도 정확히 판별하도록 CSV 레코드 단위로 앞 10행을 시험한다.
    let mut comma_cols = Vec::new();
    let probe = visit_table_rows(text, DelimMode::Csv, |_, _, cells| {
        if cells.iter().all(|c| c.trim().is_empty()) {
            return true;
        }
        comma_cols.push(cells.len());
        comma_cols.len() < 10
    });
    match probe {
        Ok(()) => {
            if let Some(&first) = comma_cols.first() {
                if first >= 2 && comma_cols.iter().all(|&c| c == first) {
                    return DelimMode::Csv;
                }
            }
        }
        Err(_) => {
            // 쉼표 구분 표로 보이지만 따옴표가 닫히지 않았거나 열 한도를 넘은 경우:
            // 호출부가 CSV 오류를 바로 알릴 수 있게 Csv로 돌려준다.
            if comma_cols.first().is_some_and(|&c| c >= 2) || first_line_has_comma {
                return DelimMode::Csv;
            }
        }
    }
    DelimMode::Lines
}

/// 전체 행 벡터를 메모리에 복제하지 않고 행 단위로 스트리밍 방문한다.
///
/// 콜백은 `(시작_물리_행, 끝_물리_행, 열_슬라이스)`를 받으며 `false`를 돌려주면 즉시 순회를 멈춘다.
/// CSV에서 따옴표가 닫히지 않은 채 끝나거나, TSV·CSV의 열 수가 [`excel::MAX_COLS`]를 넘으면
/// 시작 행 번호와 함께 `Err`를 돌려준다.
pub(super) fn visit_table_rows(
    text: &str,
    mode: DelimMode,
    mut on_row: impl FnMut(usize, usize, &[&str]) -> bool,
) -> std::result::Result<(), String> {
    match mode {
        DelimMode::Lines => {
            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                let mut cell = line.trim_end_matches('\r');
                if idx == 0 {
                    cell = cell.strip_prefix('\u{feff}').unwrap_or(cell);
                }
                if let Some(n) = excel::overlong_cell_chars(cell) {
                    return Err(cell_length_error("텍스트", line_no, n));
                }
                if !on_row(line_no, line_no, &[cell]) {
                    break;
                }
            }
            Ok(())
        }
        DelimMode::Tsv => {
            let mut cells: Vec<&str> = Vec::new();
            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                let mut clean = line.trim_end_matches('\r');
                if idx == 0 {
                    clean = clean.strip_prefix('\u{feff}').unwrap_or(clean);
                }
                cells.clear();
                cells.extend(clean.split('\t'));
                if let Some(n) = cells.iter().find_map(|c| excel::overlong_cell_chars(c)) {
                    return Err(cell_length_error("TSV", line_no, n));
                }
                if !fit_column_limit(&mut cells) {
                    return Err(format!(
                        "TSV {line_no}행의 열 수({}열)가 지원 한도({}열)를 넘었습니다",
                        cells.len(),
                        excel::MAX_COLS
                    ));
                }
                if !on_row(line_no, line_no, &cells) {
                    break;
                }
            }
            Ok(())
        }
        DelimMode::Csv => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(text);
            let mut row: Vec<String> = Vec::new();
            let mut field = String::new();
            let mut in_quotes = false;
            let mut phys_line = 1usize;
            let mut record_start_line = 1usize;
            let mut quote_start_line = 1usize;
            let mut at_record_start = true;
            let mut chars = text.chars().peekable();

            let flush_row = |start_line: usize,
                             end_line: usize,
                             row: &mut Vec<String>,
                             on_row: &mut dyn FnMut(usize, usize, &[&str]) -> bool|
             -> bool {
                let refs: Vec<&str> = row.iter().map(String::as_str).collect();
                let cont = on_row(start_line, end_line, &refs);
                row.clear();
                cont
            };

            while let Some(c) = chars.next() {
                if at_record_start {
                    record_start_line = phys_line;
                    at_record_start = false;
                }
                if in_quotes {
                    match c {
                        '"' => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                field.push('"');
                            } else {
                                in_quotes = false;
                            }
                        }
                        '\r' => {
                            field.push('\r');
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                                field.push('\n');
                            }
                            phys_line += 1;
                        }
                        '\n' => {
                            field.push('\n');
                            phys_line += 1;
                        }
                        _ => field.push(c),
                    }
                } else {
                    match c {
                        '"' if field.is_empty() => {
                            in_quotes = true;
                            quote_start_line = phys_line;
                        }
                        ',' => {
                            row.push(std::mem::take(&mut field));
                        }
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                            row.push(std::mem::take(&mut field));
                            let end_line = phys_line;
                            phys_line += 1;
                            at_record_start = true;
                            if !fit_column_limit(&mut row) {
                                return Err(csv_column_limit_error(record_start_line));
                            }
                            if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c))
                            {
                                return Err(cell_length_error("CSV", record_start_line, n));
                            }
                            if !flush_row(record_start_line, end_line, &mut row, &mut on_row) {
                                return Ok(());
                            }
                        }
                        '\n' => {
                            row.push(std::mem::take(&mut field));
                            let end_line = phys_line;
                            phys_line += 1;
                            at_record_start = true;
                            if !fit_column_limit(&mut row) {
                                return Err(csv_column_limit_error(record_start_line));
                            }
                            if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c))
                            {
                                return Err(cell_length_error("CSV", record_start_line, n));
                            }
                            if !flush_row(record_start_line, end_line, &mut row, &mut on_row) {
                                return Ok(());
                            }
                        }
                        _ => field.push(c),
                    }
                }
            }
            if in_quotes {
                return Err(format!(
                    "CSV {quote_start_line}행에서 열린 따옴표(\")가 파일 끝까지 닫히지 않았습니다"
                ));
            }
            if !field.is_empty() || !row.is_empty() {
                row.push(field);
                if !fit_column_limit(&mut row) {
                    return Err(csv_column_limit_error(record_start_line));
                }
                if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c)) {
                    return Err(cell_length_error("CSV", record_start_line, n));
                }
                let _ = flush_row(record_start_line, phys_line, &mut row, &mut on_row);
            }
            Ok(())
        }
    }
}

/// 열 수를 [`excel::MAX_COLS`] 안으로 맞춘다. 한도 밖 칸이 모두 비어 있으면 잘라 내고
/// `true`를, 값이 있는 칸이 남아 있으면(잘라 내면 값을 잃으므로) `false`를 돌려준다.
pub(super) fn fit_column_limit<T: AsRef<str>>(cells: &mut Vec<T>) -> bool {
    if cells.len() <= excel::MAX_COLS {
        return true;
    }
    if cells[excel::MAX_COLS..]
        .iter()
        .any(|c| !c.as_ref().is_empty())
    {
        return false;
    }
    cells.truncate(excel::MAX_COLS);
    true
}

pub(super) fn cell_length_error(kind: &str, line: usize, chars: usize) -> String {
    format!(
        "{kind} {line}행의 셀 길이({chars}자)가 지원 한도({}자)를 넘었습니다",
        excel::MAX_CELL_CHARS
    )
}

pub(super) fn csv_column_limit_error(record_start_line: usize) -> String {
    format!(
        "CSV {record_start_line}행의 열 수가 지원 한도({}열)를 넘었습니다",
        excel::MAX_COLS
    )
}

/// RFC 4180 스타일 CSV 파서 (테스트용).
#[cfg(test)]
pub(super) fn parse_csv_rows(text: &str) -> std::result::Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    visit_table_rows(text, DelimMode::Csv, |_, _, cells| {
        rows.push(cells.iter().map(|s| (*s).to_owned()).collect());
        true
    })?;
    Ok(rows)
}
