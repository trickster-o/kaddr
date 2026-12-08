//! 의존성 없이 쓰는 작은 JSON 해석기(요청 본문용).

use super::*;

/// 평탄한 JSON 객체(`{"key":"value", ...}`)에서 문자열 필드를 안전하게 추출한다.
pub(super) fn parse_json_object_strings(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return map;
    }
    loop {
        skip_json_ws(&mut chars);
        if matches!(chars.peek(), None | Some('}')) {
            break;
        }
        let Some(key) = parse_json_string_iter(&mut chars) else {
            break;
        };
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            break;
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('"') => {
                let Some(val) = parse_json_string_iter(&mut chars) else {
                    break;
                };
                map.insert(key, val);
            }
            Some(_) => {
                // null / 숫자 / 불리언 등 단순 리터럴은 쉼표나 닫는 중괄호까지 건너뛴다.
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '}' {
                        break;
                    }
                    chars.next();
                }
            }
            None => break,
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') | None => break,
            Some(_) => break,
        }
    }
    map
}

pub(super) fn skip_json_ws(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else {
            break;
        }
    }
}

pub(super) fn parse_json_string_iter(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<String> {
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let code = parse_json_hex4(chars)?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if chars.next() == Some('\\') && chars.next() == Some('u') {
                            let low = parse_json_hex4(chars)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        }
                    } else if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

pub(super) fn parse_json_hex4(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<u32> {
    let mut hex = String::with_capacity(4);
    for _ in 0..4 {
        hex.push(chars.next()?);
    }
    u32::from_str_radix(&hex, 16).ok()
}

/// `/api/export/xlsx` JSON 본문(`{"headers":[...],"rows":[[...]],"marks":[...]}`)을 파싱한다.
///
/// `marks`(선택)는 행마다 칠할 색(`"check"`·`"missing"`·빈 문자열)이다.
pub(super) fn parse_export_table_json(s: &str) -> std::result::Result<ExportTable, String> {
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return Err("내보내기 JSON 형식이 올바르지 않습니다".to_owned());
    }
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut marks: Vec<String> = Vec::new();
    loop {
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('}') => {
                chars.next();
                break;
            }
            None => return Err("내보내기 JSON이 닫히지 않았습니다".to_owned()),
            _ => {}
        }
        let key = parse_json_string_iter(&mut chars)
            .ok_or_else(|| "내보내기 JSON 키를 읽지 못했습니다".to_owned())?;
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            return Err("내보내기 JSON 콜론(:)이 빠졌습니다".to_owned());
        }
        skip_json_ws(&mut chars);
        match key.as_str() {
            "headers" => {
                headers = parse_json_string_array(&mut chars)?;
            }
            "marks" => {
                marks = parse_json_string_array(&mut chars)?;
            }
            "rows" => {
                if chars.next() != Some('[') {
                    return Err("내보내기 rows가 배열이 아닙니다".to_owned());
                }
                loop {
                    skip_json_ws(&mut chars);
                    match chars.peek().copied() {
                        Some(']') => {
                            chars.next();
                            break;
                        }
                        None => return Err("내보내기 rows 배열이 닫히지 않았습니다".to_owned()),
                        _ => {}
                    }
                    rows.push(parse_json_string_array(&mut chars)?);
                    skip_json_ws(&mut chars);
                    match chars.peek().copied() {
                        Some(',') => {
                            chars.next();
                        }
                        Some(']') => {
                            chars.next();
                            break;
                        }
                        _ => return Err("내보내기 rows 배열 구분자가 잘못되었습니다".to_owned()),
                    }
                }
            }
            _ => {
                return Err(format!("내보내기 JSON에 알 수 없는 필드가 있습니다: {key}"));
            }
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') => {
                chars.next();
                break;
            }
            _ => return Err("내보내기 JSON 객체 구분자가 잘못되었습니다".to_owned()),
        }
    }
    Ok(ExportTable {
        headers,
        rows,
        marks,
    })
}

/// 내보낼 표: 헤더, 행, 행마다 칠할 색 키.
pub(super) struct ExportTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub marks: Vec<String>,
}

pub(super) fn parse_json_string_array(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> std::result::Result<Vec<String>, String> {
    if chars.next() != Some('[') {
        return Err("내보내기 JSON 문자열 배열이 아닙니다".to_owned());
    }
    let mut out = Vec::new();
    loop {
        skip_json_ws(chars);
        match chars.peek().copied() {
            Some(']') => {
                chars.next();
                break;
            }
            None => return Err("내보내기 JSON 배열이 닫히지 않았습니다".to_owned()),
            Some('"') => {
                let val = parse_json_string_iter(chars)
                    .ok_or_else(|| "내보내기 JSON 문자열을 읽지 못했습니다".to_owned())?;
                out.push(val);
            }
            Some('n') => {
                // null 셀은 빈 문자열로 받는다.
                for expected in ['n', 'u', 'l', 'l'] {
                    if chars.next() != Some(expected) {
                        return Err("내보내기 JSON 값이 올바르지 않습니다".to_owned());
                    }
                }
                out.push(String::new());
            }
            _ => return Err("내보내기 JSON 셀 값이 문자열이 아닙니다".to_owned()),
        }
        skip_json_ws(chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some(']') => {
                chars.next();
                break;
            }
            _ => return Err("내보내기 JSON 배열 구분자가 잘못되었습니다".to_owned()),
        }
    }
    Ok(out)
}

/// 평탄한 JSON 객체에서 지정한 불리언 필드(`true` 또는 `"true"`)를 읽는다.
pub(super) fn parse_json_bool_field(s: &str, target_key: &str) -> bool {
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return false;
    }
    loop {
        skip_json_ws(&mut chars);
        if matches!(chars.peek(), None | Some('}')) {
            break;
        }
        let Some(key) = parse_json_string_iter(&mut chars) else {
            break;
        };
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            break;
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('"') => {
                let Some(val) = parse_json_string_iter(&mut chars) else {
                    break;
                };
                if key == target_key {
                    return val.eq_ignore_ascii_case("true") || val == "1";
                }
            }
            Some(_) => {
                let mut lit = String::new();
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '}' {
                        break;
                    }
                    lit.push(c);
                    chars.next();
                }
                if key == target_key {
                    return lit.trim().eq_ignore_ascii_case("true");
                }
            }
            None => break,
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') | None => break,
            Some(_) => break,
        }
    }
    false
}

pub(super) fn parse_json_string(s: &str) -> Option<String> {
    let mut chars = s.chars().peekable();
    parse_json_string_iter(&mut chars)
}
