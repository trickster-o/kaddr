//! 주소 앞뒤에 섞인 비주소 잡음(대괄호 태그, 우편번호 접두, 전화번호, 배송 메모) 정리.
//!
//! 정규식이나 외부 크레이트 없이 빠른 문자 스캔으로 처리하며, 잡음이 없는 일반 주소는
//! 할당 없이 통과한다.

/// 입력 문자열에서 주소 앞의 접두 라벨(`주소:`, `우)12345`), 대괄호 태그(`[03171]`, `[상호]`),
/// 전화번호(`02-1234-5678`, `010-1234-5678`, `1588-0000`), 배송 메모(`부재시 경비실`,
/// `문앞에 놔주세요`, `택배함 보관` 등)를 제거하고, 제거한 내역을 `explanation`에 남긴다.
///
/// 입력에 제거할 잡음이 전혀 없으면 `None`을 돌려주어 일반 경로의 추가 할당을 피한다.
pub(super) fn clean_input(input: &str, explanation: &mut Vec<String>) -> Option<String> {
    clean_input_with_postal(input, explanation).0
}

/// [`clean_input`]과 같되, 입력 앞쪽에서 떼어 낸 5자리 우편번호(기초구역번호)가 있으면 함께 돌려준다.
/// 모호 후보를 좁히는 보조 단서로만 쓰며, 후보와 맞지 않으면 무시한다.
pub(super) fn clean_input_with_postal(
    input: &str,
    explanation: &mut Vec<String>,
) -> (Option<String>, Option<String>) {
    if !might_have_noise(input) {
        return (None, None);
    }

    let mut changed = false;
    let mut postal_code: Option<String> = None;
    let mut work = input.to_owned();

    // 0. 전각 숫자(`０`–`９`)와 전각 하이픈(`－`)을 반각으로 정규화한다.
    if has_fullwidth_number(&work) {
        let mut has_digit = false;
        let mut has_hyphen = false;
        work = work
            .chars()
            .map(|c| match c {
                '０'..='９' => {
                    has_digit = true;
                    char::from(b'0' + (c as u32 - '０' as u32) as u8)
                }
                '－' => {
                    has_hyphen = true;
                    '-'
                }
                _ => c,
            })
            .collect();
        let msg = match (has_digit, has_hyphen) {
            (true, true) => "전각 숫자·하이픈을 반각으로 읽음",
            (true, false) => "전각 숫자를 반각으로 읽음",
            _ => "전각 하이픈을 반각으로 읽음",
        };
        explanation.push(msg.to_owned());
        changed = true;
    }

    // 1. 균형 잡힌 대괄호 `[...]` 제거 (`[03171]서울...`, `[배송지] ...`, `[가상상점] ...`).
    // 다만 입력 전체가 대괄호로 감싸여 있으면(`[서울특별시 종로구 세종대로 209]`) 지우지 않고 괄호만 푼다.
    if work.contains('[') && work.contains(']') {
        let (stripped, removed) = strip_square_brackets(&work);
        if !removed.is_empty() {
            if stripped.trim().is_empty() {
                work = removed.join(" ");
                changed = true;
            } else {
                for item in removed {
                    if !item.is_empty() {
                        if postal_code.is_none()
                            && item.len() == 5
                            && item.bytes().all(|b| b.is_ascii_digit())
                        {
                            postal_code = Some(item.clone());
                        }
                        explanation.push(format!("대괄호 안 무시: [{item}]"));
                    }
                }
                work = stripped;
                changed = true;
            }
        }
    }

    // 2. 앞쪽 접두 라벨(`주소:`, `도로명주소:`, `우)03171`, `우편번호 03171`, 단독 5자리 우편번호) 제거
    loop {
        let trimmed = work.trim_start();
        if let Some((label, rest)) = strip_leading_label(trimmed) {
            if !rest.trim().is_empty() {
                explanation.push(format!("비주소 잡음 제거: {label}"));
                work = rest.to_owned();
                changed = true;
                continue;
            }
        }
        if let Some((zip, rest)) = strip_leading_postal(trimmed) {
            if postal_code.is_none() {
                postal_code = Some(zip.to_owned());
            }
            explanation.push(format!("우편번호 무시: {zip}"));
            work = rest.to_owned();
            changed = true;
            continue;
        }
        break;
    }

    // 3. 토큰 단위 잡음(전화번호·연락처 라벨·배송 메모·단독 슬래시 구분자) 제거.
    // 괄호 안의 내용은 `strip_parentheses`가 처리하므로 여기서는 괄호 밖 토큰만 정리한다.
    let (cleaned, token_changed) = strip_token_noise(&work, explanation);
    if token_changed {
        work = cleaned;
        changed = true;
    }

    (changed.then_some(work), postal_code)
}

/// 일반 주소에서 빠르게 빠져나가기 위한 사전 검사.
fn might_have_noise(input: &str) -> bool {
    if has_fullwidth_number(input) {
        return true;
    }
    if input.contains('[') || input.contains(':') || input.contains(')') || input.contains('/') {
        return true;
    }
    // 2개 이상 하이픈(전화번호 `02-1234-5678`) 또는 대표번호 접두(`15`/`16`/`18`) 또는 5자리 우편번호
    let bytes = input.as_bytes();
    let mut hyphens = 0usize;
    for &b in bytes {
        if b == b'-' {
            hyphens += 1;
            if hyphens >= 2 {
                return true;
            }
        }
    }
    let trimmed = input.trim_start();
    if trimmed.len() >= 6
        && trimmed.as_bytes()[..5].iter().all(u8::is_ascii_digit)
        && trimmed.as_bytes()[5].is_ascii_whitespace()
    {
        return true;
    }
    // 대표전화(`1588-0000` 등) 또는 배송 메모 키워드 힌트
    if trimmed.contains('-')
        && (trimmed.contains("15") || trimmed.contains("16") || trimmed.contains("18"))
    {
        return true;
    }
    const MEMO_HINTS: &[&str] = &[
        "문앞",
        "문 앞",
        "배송",
        "부재",
        "택배함",
        "경비실",
        "수령",
        "비밀번호",
        "도착",
        "연락",
        "전화",
        "TEL",
        "Tel",
        "tel",
        "FAX",
        "팩스",
    ];
    MEMO_HINTS.iter().any(|hint| trimmed.contains(hint))
}

/// 전각 숫자(`０`–`９`)나 전각 하이픈(`－`)이 들어 있는지.
/// UTF-8에서 모두 `0xEF` 바이트로 시작하므로 일반 한글·ASCII 입력은 바이트 검색만으로 통과한다.
fn has_fullwidth_number(input: &str) -> bool {
    input.as_bytes().contains(&0xEF)
        && input
            .chars()
            .any(|c| ('０'..='９').contains(&c) || c == '－')
}

/// 균형 잡힌 `[...]` 블록을 공백으로 바꾸고 안의 문자열 목록을 돌려준다.
fn strip_square_brackets(input: &str) -> (String, Vec<String>) {
    let mut kept = String::with_capacity(input.len());
    let mut removed = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in input.chars() {
        match c {
            '[' => {
                depth += 1;
                if depth == 1 {
                    kept.push(' ');
                }
            }
            ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    removed.push(std::mem::take(&mut current).trim().to_owned());
                }
            }
            _ if depth > 0 => current.push(c),
            _ => kept.push(c),
        }
    }
    if depth > 0 {
        // 닫는 대괄호가 없으면 떼지 않고 되돌린다.
        kept.push('[');
        kept.push_str(&current);
    }
    (kept, removed)
}

/// 맨 앞의 주소 라벨(`주소:`, `도로명주소:`, `우)`, `우편번호:` 등)을 떼어 낸다.
fn strip_leading_label(text: &str) -> Option<(&str, &str)> {
    const LABELS: &[&str] = &[
        "도로명주소:",
        "지번주소:",
        "배송지주소:",
        "배송주소:",
        "우편번호:",
        "우편번호",
        "도로명:",
        "배송지:",
        "소재지:",
        "주소지:",
        "주소:",
        "위치:",
        "지번:",
        "우)",
    ];
    for &label in LABELS {
        if let Some(rest) = text.strip_prefix(label) {
            if label == "우편번호" {
                let after = rest.trim_start();
                if after.len() >= 5 && after.as_bytes()[..5].iter().all(u8::is_ascii_digit) {
                    return Some((label, after));
                }
                continue;
            }
            return Some((label, rest));
        }
    }
    None
}

/// 맨 앞에 단독으로 온 5자리 우편번호(`03171 서울특별시...`)를 떼어 낸다.
/// 뒤에 한글이 이어질 때만 우편번호로 본다(단독 숫자 입력은 건드리지 않는다).
fn strip_leading_postal(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    if bytes.len() < 7 || !bytes[..5].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let after = &text[5..];
    // `우)03171서울...`처럼 바로 한글이 붙거나 공백 뒤 한글이 오는 경우
    let rest = if after.starts_with(char::is_whitespace) {
        after.trim_start()
    } else if after.chars().next().is_some_and(is_hangul) {
        after
    } else {
        return None;
    };
    if rest.chars().next().is_some_and(is_hangul) {
        Some((&text[..5], rest))
    } else {
        None
    }
}

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 공백으로 나눈 토큰에서 전화번호·연락처 라벨·배송 메모 구문·잡음 주변 단독 `/`를 제거한다.
/// 괄호 `(...)` 안의 토큰은 건드리지 않는다.
fn strip_token_noise(text: &str, explanation: &mut Vec<String>) -> (String, bool) {
    let raw: Vec<&str> = text.split_whitespace().collect();
    if raw.is_empty() {
        return (text.to_owned(), false);
    }

    // 괄호 깊이를 토큰별로 추적해 괄호 안은 건드리지 않는다.
    let mut in_paren = vec![false; raw.len()];
    let mut depth = 0usize;
    for (i, tok) in raw.iter().enumerate() {
        if depth > 0 || tok.contains('(') || tok.contains(')') {
            let started_inside = depth > 0;
            for c in tok.chars() {
                if c == '(' {
                    depth += 1;
                } else if c == ')' && depth > 0 {
                    depth -= 1;
                }
            }
            in_paren[i] = started_inside || tok.starts_with('(') || tok.ends_with(')');
        }
    }

    let mut drop = vec![false; raw.len()];
    let mut removed_labels: Vec<String> = Vec::new();
    let mut saw_number_before = false;

    // A. 전화번호 + 바로 앞의 연락처 라벨(`TEL`, `전화` 등) 제거
    for i in 0..raw.len() {
        if in_paren[i] {
            continue;
        }
        let tok = raw[i].trim_end_matches([',', ';']);
        let prev_label = i > 0 && !in_paren[i - 1] && is_phone_label(raw[i - 1]);
        let is_phone = is_three_part_phone(tok)
            || (is_rep_phone(tok) && (prev_label || saw_number_before || i == 0));
        if is_phone {
            drop[i] = true;
            if prev_label && !drop[i - 1] {
                drop[i - 1] = true;
                removed_labels.push(format!("{} {tok}", raw[i - 1]));
            } else {
                removed_labels.push(tok.to_owned());
            }
            continue;
        }
        if tok.chars().any(|c| c.is_ascii_digit()) {
            saw_number_before = true;
        }
    }

    // B. 명확한 한국어 배송·부재 메모 구문 제거
    let mut i = 0;
    while i < raw.len() {
        if in_paren[i] || drop[i] {
            i += 1;
            continue;
        }
        if let Some(len) = match_memo_phrase(&raw[i..], &in_paren[i..], &drop[i..]) {
            let phrase = raw[i..i + len].join(" ");
            for d in &mut drop[i..i + len] {
                *d = true;
            }
            removed_labels.push(phrase);
            i += len;
            continue;
        }
        i += 1;
    }

    if removed_labels.is_empty() {
        return (text.to_owned(), false);
    }

    // C. 제거된 잡음 양옆이나 맨 앞·뒤에 남은 단독 구분자(`/`, `|`, `-`) 정리
    for i in 0..raw.len() {
        if !drop[i] && matches!(raw[i], "/" | "|" | "-") {
            let adj_dropped = (i > 0 && drop[i - 1])
                || (i + 1 < raw.len() && drop[i + 1])
                || i == 0
                || i + 1 == raw.len();
            if adj_dropped {
                drop[i] = true;
            }
        }
    }

    for item in removed_labels {
        explanation.push(format!("비주소 잡음 제거: {item}"));
    }

    let kept: Vec<&str> = raw
        .into_iter()
        .enumerate()
        .filter_map(|(i, tok)| (!drop[i]).then_some(tok))
        .collect();
    (kept.join(" "), true)
}

fn is_phone_label(tok: &str) -> bool {
    let t = tok.trim_end_matches([':', '.']);
    matches!(
        t,
        "TEL"
            | "Tel"
            | "tel"
            | "T"
            | "HP"
            | "H.P"
            | "FAX"
            | "Fax"
            | "fax"
            | "전화"
            | "전화번호"
            | "연락처"
            | "팩스"
            | "문의"
    )
}

/// `02-1234-5678`, `010-1234-5678`, `031-987-6543`, `0507-1234-5678` 형식.
fn is_three_part_phone(tok: &str) -> bool {
    let mut parts = tok.split('-');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|ch| ch.is_ascii_digit());
    if !all_digits(a) || !all_digits(b) || !all_digits(c) {
        return false;
    }
    if !(3..=4).contains(&b.len()) || c.len() != 4 {
        return false;
    }
    matches!(
        a,
        "02" | "010"
            | "011"
            | "016"
            | "017"
            | "018"
            | "019"
            | "031"
            | "032"
            | "033"
            | "041"
            | "042"
            | "043"
            | "044"
            | "051"
            | "052"
            | "053"
            | "054"
            | "055"
            | "061"
            | "062"
            | "063"
            | "064"
            | "070"
            | "080"
    ) || (a.len() == 4 && a.starts_with("050"))
}

/// `1588-0000`, `1544-1234`, `1600-1234`, `1899-1234` 같은 한국 대표전화 형식.
fn is_rep_phone(tok: &str) -> bool {
    let Some((a, b)) = tok.split_once('-') else {
        return false;
    };
    if b.len() != 4 || !b.bytes().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    matches!(
        a,
        "1522"
            | "1544"
            | "1566"
            | "1577"
            | "1588"
            | "1599"
            | "1600"
            | "1644"
            | "1660"
            | "1661"
            | "1666"
            | "1668"
            | "1670"
            | "1688"
            | "1800"
            | "1811"
            | "1833"
            | "1855"
            | "1877"
            | "1899"
    )
}

/// 현재 위치에서 시작하는 명확한 배송·부재 메모 구문의 토큰 수.
fn match_memo_phrase(tokens: &[&str], in_paren: &[bool], drop: &[bool]) -> Option<usize> {
    const PHRASES: &[&[&str]] = &[
        // 3어절
        &["문", "앞에", "놔주세요"],
        &["문", "앞에", "놓아주세요"],
        &["문", "앞에", "두세요"],
        &["문", "앞", "보관"],
        &["배송", "전", "연락주세요"],
        &["배송", "전", "연락"],
        &["배송", "시", "연락주세요"],
        &["도착", "전", "연락주세요"],
        &["부재", "시", "경비실"],
        &["부재", "시", "문앞"],
        &["부재", "시", "택배함"],
        &["부재", "시", "연락주세요"],
        // 2어절
        &["문앞에", "놔주세요"],
        &["문앞에", "놓아주세요"],
        &["문앞에", "두세요"],
        &["문앞", "보관"],
        &["배송전", "연락주세요"],
        &["배송전", "연락"],
        &["배송시", "연락주세요"],
        &["도착전", "연락주세요"],
        &["도착시", "연락주세요"],
        &["부재시", "경비실"],
        &["부재시", "문앞"],
        &["부재시", "택배함"],
        &["부재시", "연락주세요"],
        &["경비실에", "맡겨주세요"],
        &["경비실", "보관"],
        &["택배함", "보관"],
        &["무인택배함", "보관"],
        &["현관", "비밀번호"],
        &["공동현관", "비밀번호"],
        // 1어절
        &["방문수령"],
        &["직접수령"],
        &["문앞배송"],
        &["새벽배송"],
        &["부재시경비실"],
        &["택배함보관"],
        &["배송전연락"],
        &["배송전연락주세요"],
        &["문앞에놔주세요"],
    ];

    for phrase in PHRASES {
        let len = phrase.len();
        if tokens.len() < len {
            continue;
        }
        let ok = (0..len).all(|k| {
            !in_paren[k] && !drop[k] && tokens[k].trim_end_matches([',', '.', '!']) == phrase[k]
        });
        if ok {
            // `현관 비밀번호 #1234*` / `공동현관 비밀번호 1234`처럼 바로 뒤에 붙은 비밀번호 토큰도 함께 제거한다.
            if phrase.last() == Some(&"비밀번호")
                && tokens.len() > len
                && !in_paren[len]
                && !drop[len]
                && is_door_code_token(tokens[len])
            {
                return Some(len + 1);
            }
            return Some(len);
        }
    }
    None
}

/// 현관 비밀번호 뒤에 따라오는 코드 토큰인지 (`1234`, `#1234*`, `1234#`).
fn is_door_code_token(tok: &str) -> bool {
    let t = tok.trim_matches([',', '.', '!', '(', ')']);
    !t.is_empty()
        && t.len() <= 20
        && t.bytes().any(|b| b.is_ascii_digit())
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | '*' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_address_has_zero_noise() {
        let mut exp = Vec::new();
        assert_eq!(
            clean_input("서울특별시 종로구 세종대로 209", &mut exp),
            None
        );
        assert!(exp.is_empty());
    }

    #[test]
    fn strips_brackets_labels_postal_phones_and_memos() {
        let mut exp = Vec::new();
        let cleaned = clean_input(
            "[가상상점] 우)03171 서울특별시 종로구 세종대로 209 3층 / TEL 02-1234-5678 / 부재시 경비실",
            &mut exp,
        )
        .unwrap();
        assert_eq!(cleaned, "서울특별시 종로구 세종대로 209 3층");
        assert!(exp.len() >= 4, "{exp:?}");
    }

    #[test]
    fn unwraps_whole_bracketed_address_and_strips_door_password_code() {
        let mut exp = Vec::new();
        let unwrapped = clean_input("[서울특별시 종로구 세종대로 209]", &mut exp).unwrap();
        assert_eq!(unwrapped, "서울특별시 종로구 세종대로 209");

        let mut exp2 = Vec::new();
        let pw = clean_input(
            "서울특별시 종로구 세종대로 209 3층 공동현관 비밀번호 #1234*",
            &mut exp2,
        )
        .unwrap();
        assert_eq!(pw, "서울특별시 종로구 세종대로 209 3층");
        assert!(
            exp2.iter().any(|l| l.contains("공동현관 비밀번호 #1234*")),
            "{exp2:?}"
        );

        let mut exp3 = Vec::new();
        assert_eq!(clean_input("[가상구 별빛로 10", &mut exp3), None);
    }

    #[test]
    fn keeps_bare_digits_and_jibun_lists_intact() {
        let mut exp = Vec::new();
        assert_eq!(clean_input("12345", &mut exp), None);
        assert_eq!(clean_input("가상구 새빛동 12/14", &mut exp), None);
    }

    #[test]
    fn normalizes_fullwidth_digits_and_hyphen() {
        let mut exp = Vec::new();
        let cleaned = clean_input("가상특별시 가상구 별빛대로 ２０９－１", &mut exp).unwrap();
        assert_eq!(cleaned, "가상특별시 가상구 별빛대로 209-1");
        assert!(exp.iter().any(|l| l.contains("전각")));

        let mut exp2 = Vec::new();
        let digits_only = clean_input("가상구 별빛대로 ２０９", &mut exp2).unwrap();
        assert_eq!(digits_only, "가상구 별빛대로 209");
        assert!(exp2.iter().any(|l| l == "전각 숫자를 반각으로 읽음"));
    }
}
