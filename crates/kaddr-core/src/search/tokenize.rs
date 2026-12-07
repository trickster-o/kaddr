//! 입력 문자열의 괄호 제거, 토큰화, 붙여 쓴 도로명·지역 분절, 번호 파싱.

use crate::db::AddressDb;
use crate::index::ROAD;
use crate::model::BuildingLevel;

/// 건물번호 `209`, `15-3`(전각 숫자·하이픈 `２０９`, `１５－３` 포함)을 (본번, 부번)으로 읽는다.
///
/// 본번 0은 읽지 않는다. 도로명주소에는 본번 0이 없고, 지번 테이블의 본번 0 행은 번호를 아직
/// 매기지 않은 택지로 보여 `마전동 0`처럼 적은 입력이 그 동의 엉뚱한 건물과 맞기 때문이다
/// (`docs/data-format.md` 실데이터 관찰 참고).
pub fn parse_building_number(text: &str) -> Option<(u32, u32)> {
    if !text.is_ascii() {
        if !text.as_bytes().contains(&0xEF) {
            return None;
        }
        let normalized: String = text
            .chars()
            .map(|c| match c {
                '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
                '－' => '-',
                _ => c,
            })
            .collect();
        return parse_building_number_ascii(&normalized);
    }
    parse_building_number_ascii(text)
}

fn parse_building_number_ascii(text: &str) -> Option<(u32, u32)> {
    let (main, sub) = text.split_once('-').unwrap_or((text, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(main) || !digits(sub) {
        return None;
    }
    let main_no: u32 = main.parse().ok()?;
    if main_no == 0 {
        return None;
    }
    Some((main_no, sub.parse().ok()?))
}

/// `번지`를 붙인 번호(`77-6번지`)에서 번호 부분과, `번지`가 붙어 있었는지를 돌려준다.
pub(super) fn strip_beonji(token: &str) -> (&str, bool) {
    match token.strip_suffix("번지") {
        Some(number) => (number, true),
        None => (token, false),
    }
}

/// 건물번호·지번으로 읽을 수 있는 토큰인지: `209`, `15-3`, `산7`, `77-6번지`.
pub(super) fn is_number(token: &str) -> bool {
    let token = token.strip_prefix('산').unwrap_or(token);
    parse_building_number(strip_beonji(token).0).is_some()
}

/// `6호`의 6. 숫자만 있는 호일 때만 읽는다.
pub(super) fn ho_number(token: &str) -> Option<u32> {
    let digits = token.strip_suffix('호')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&n| n > 0)
}

pub(super) fn parse_level(token: &str) -> Option<BuildingLevel> {
    match token {
        "지하" => Some(BuildingLevel::Underground),
        "공중" => Some(BuildingLevel::Aerial),
        "수상" => Some(BuildingLevel::Water),
        _ => None,
    }
}

/// 숫자 사이에 띄어 쓴 하이픈(`77 - 6`, `77 -6`, `77- 6`)을 붙여 읽는다(`77-6`).
/// 바뀌면 바뀐 부분 설명과 함께 새 문자열을 돌려준다.
pub(super) fn join_spaced_hyphen(input: &str) -> Option<(String, Vec<String>)> {
    if !input.contains('-') {
        return None;
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut notes = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' {
            // 하이픈 앞뒤 공백 범위
            let mut l = i;
            while l > 0 && chars[l - 1] == ' ' {
                l -= 1;
            }
            let mut r = i + 1;
            while r < chars.len() && chars[r] == ' ' {
                r += 1;
            }
            let spaced = l < i || r > i + 1;
            let digit_before = l > 0 && chars[l - 1].is_ascii_digit();
            let digit_after = r < chars.len() && chars[r].is_ascii_digit();
            // 앞 번호가 이미 하이픈으로 이어진 번호(`77-6 -8`)의 일부면 붙이지 않는다.
            let left_start = chars[..l]
                .iter()
                .rposition(|c| !c.is_ascii_digit())
                .map_or(0, |p| p + 1);
            let standalone_left = left_start == 0 || chars[left_start - 1] == ' ';
            if spaced && digit_before && digit_after && standalone_left {
                // 이미 넣은 하이픈 앞 공백을 지운다.
                while out.ends_with(' ') {
                    out.pop();
                }
                let left: String = chars[..l]
                    .iter()
                    .rev()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let right: String = chars[r..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                let written: String = chars[l - left.chars().count()..r + right.chars().count()]
                    .iter()
                    .collect();
                notes.push(format!("{written} → {left}-{right}"));
                out.push('-');
                i = r;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    (!notes.is_empty()).then_some((out, notes))
}

/// 괄호와 그 안의 내용을 떼어 낸다. 떼어 낸 내용을 함께 돌려준다.
///
/// 괄호 자리는 공백으로 둔다. 다만 한글 사이에 한자만 든 괄호(`평사(坪)리`)는 이름 중간에 한자를
/// 덧붙인 것이라 공백 없이 앞뒤를 이어 붙인다(`평사리`).
pub(crate) fn strip_parentheses(input: &str) -> (String, Vec<String>) {
    if !input.contains('(') {
        return (input.to_owned(), Vec::new());
    }
    let mut kept = String::with_capacity(input.len());
    let mut removed = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for (at, c) in input.char_indices() {
        match c {
            '(' => {
                depth += 1;
                if depth == 1 {
                    kept.push(' ');
                }
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let inner = std::mem::take(&mut current).trim().to_owned();
                    let between_hangul = kept[..kept.len() - 1]
                        .chars()
                        .next_back()
                        .is_some_and(is_hangul)
                        && input[at + 1..].chars().next().is_some_and(is_hangul);
                    if between_hangul && is_hanja_text(&inner) {
                        kept.pop();
                    }
                    removed.push(inner);
                }
            }
            _ if depth > 0 => current.push(c),
            _ => kept.push(c),
        }
    }
    if depth > 0 {
        // 닫는 괄호가 없으면 떼어 내지 않고 그대로 둔다.
        kept.push_str(&current);
    }
    (kept, removed)
}

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 한자로만 된 글자열인지 (CJK 통합 한자, 확장 A, 호환 한자).
pub(super) fn is_hanja_text(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{3400}'..='\u{4DBF}').contains(&c)
                || ('\u{F900}'..='\u{FAFF}').contains(&c)
        })
}

/// 행정리 이름(`광령1리`)의 법정리 이름 후보(`광령리`). 끝이 `<숫자>리`가 아니면 `None`.
pub(super) fn legal_ri_of(token: &str) -> Option<String> {
    let head = token.strip_suffix('리')?;
    let stem = head.trim_end_matches(|c: char| c.is_ascii_digit());
    if stem.len() == head.len() || stem.is_empty() {
        return None;
    }
    Some(format!("{stem}리"))
}

/// 지번 뒤에 붙여 쓴 꼬리말을 떼어 낸다: `1562외3필지` → (`1562`, `외3필지`),
/// `116-외1` → (`116`, `외1`), `48-좌측` → (`48`, `좌측`). 앞부분이 지번 번호가 아니면 `None`.
pub(super) fn split_jibun_tail(token: &str) -> Option<(&str, &str)> {
    token.char_indices().find_map(|(i, c)| {
        let (number, tail) = token.split_at(i);
        // `-` 뒤에 한글이 오거나, 번호 바로 뒤에 `외`가 오는 자리
        let (number, tail) = if c == '-' {
            let tail = &tail[1..];
            tail.chars()
                .next()
                .is_some_and(is_hangul)
                .then_some((number, tail))?
        } else if c == '외' {
            (number, tail)
        } else {
            return None;
        };
        is_number(number).then_some((number, tail))
    })
}

/// 지번 여러 개를 한 토큰에 적은 표기를 지번 목록으로 읽는다.
///
/// - `.`과 `/`로 나열: `217-2.3` → 217-2, 217-3 (부번이 있으면 뒤의 숫자는 같은 본번의 부번),
///   `12/14` → 12, 14
/// - `~`로 범위: `71~73` → 71, 72, 73, `647-2~4` → 647-2, 647-3, 647-4. 범위는 10개까지만 편다.
///
/// 이런 표기가 아니거나 읽을 수 없으면 `None`.
pub(super) fn parse_jibun_list(text: &str) -> Option<Vec<(u32, u32)>> {
    const MAX_RANGE: u32 = 10;
    const MAX_LIST: usize = 20;
    if !text.contains(['.', '~', '/']) {
        return None;
    }
    let digits = |s: &str| -> Option<u32> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let mut list: Vec<(u32, u32)> = Vec::new();
    // 앞 항목에 부번이 있었으면 그 본번
    let mut main_of_sub: Option<u32> = None;
    for item in text.split(['.', '/']) {
        let (from, to) = match item.split_once('~') {
            Some((from, to)) => (from, Some(to)),
            None => (item, None),
        };
        let (main, sub, has_sub) = match (parse_building_number(from), main_of_sub) {
            (Some((main, sub)), _) if from.contains('-') => (main, sub, true),
            (_, Some(main)) => (main, digits(from)?, true),
            (Some((main, _)), None) => (main, 0, false),
            (None, None) => return None,
        };
        let end = match to {
            None => {
                if has_sub {
                    sub
                } else {
                    main
                }
            }
            Some(to) if to.contains('-') => {
                let (to_main, to_sub) = parse_building_number(to)?;
                if to_main != main || !has_sub {
                    return None;
                }
                to_sub
            }
            Some(to) => digits(to)?,
        };
        let start = if has_sub { sub } else { main };
        if end < start || end - start >= MAX_RANGE {
            return None;
        }
        for n in start..=end {
            let jibun = if has_sub { (main, n) } else { (n, 0) };
            if jibun.0 == 0 {
                return None;
            }
            if !list.contains(&jibun) {
                list.push(jibun);
            }
        }
        main_of_sub = has_sub.then_some(main);
    }
    (2..=MAX_LIST).contains(&list.len()).then_some(list)
}

/// 공백·쉼표·세미콜론으로 토큰을 나눈다.
pub(super) fn tokenize(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|t| !t.is_empty())
        .collect()
}

/// 띄어 쓴 도로명이 될 수 있으면 앞에서부터 이어 붙일 토큰 수. 모양만 보며, 이어 붙인 이름이 주소DB의
/// 도로명인지는 부르는 쪽이 본다.
///
/// - `세종대로 23길`, `중성로 32번길`: 뒤 토큰이 숫자로 시작해 `길`로 끝난다 (2)
/// - `세종대로23 길`, `중성로32 번길`: 앞 토큰이 숫자로 끝나고 뒤 토큰이 `길`·`번길`이다 (2)
/// - `중성로 32 번길`: 숫자만 있는 토큰 뒤에 `길`·`번길`이 온다 (3)
pub(super) fn spaced_road_len(tokens: &[&str]) -> Option<usize> {
    let (first, second) = (*tokens.first()?, *tokens.get(1)?);
    let digit = |c: char| c.is_ascii_digit();
    // 대부분의 토큰은 뒤 토큰 모양에서 걸러진다.
    let len = if (second.starts_with(digit) && second.ends_with('길'))
        || (first.ends_with(digit) && is_road_suffix(second))
    {
        2
    } else if second.bytes().all(|b| b.is_ascii_digit())
        && tokens.get(2).is_some_and(|t| is_road_suffix(t))
    {
        3
    } else {
        return None;
    };
    // 앞 토큰은 도로명의 앞부분이라 한글이 있다(`2순환로`는 되고 `12`는 안 된다).
    first
        .chars()
        .any(|c| ('가'..='힣').contains(&c))
        .then_some(len)
}

/// 띄어 쓴 도로명의 뒷부분: 숫자 뒤에 붙는 말(`길`, `번길`, `가길`)이나 그 앞에 숫자를 붙인 것(`23길`).
pub(super) fn is_road_piece(token: &str) -> bool {
    is_road_suffix(token.trim_start_matches(|c: char| c.is_ascii_digit()))
}

/// 도로명 끝에서 숫자 뒤에 붙는 말만 따로 적은 토큰: `길`, `번길`, `가길`.
pub(super) fn is_road_suffix(token: &str) -> bool {
    let mut chars = token.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('길'), None, None) => true,
        (Some(c), Some('길'), None) => ('가'..='힣').contains(&c),
        _ => false,
    }
}

const LEVEL_LABELS: [&str; 3] = ["지하", "공중", "수상"];

/// 붙여 쓴 토큰을 `[도로명] [지하|공중|수상] 건물번호`로 분리한다.
///
/// 분리하지 않으면 `None`. `is_road`는 DB에 존재하는 도로명인지 판별한다.
pub(super) fn glued_parts(token: &str, is_road: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    if is_road(token) {
        return None;
    }
    let bytes = token.as_bytes();
    // 숫자가 아닌 글자 바로 뒤에서 숫자가 시작하는 위치. ASCII 숫자 위치라서 글자 경계다.
    let starts =
        (1..bytes.len()).filter(|&i| bytes[i].is_ascii_digit() && !bytes[i - 1].is_ascii_digit());
    for i in starts {
        let (prefix, number) = token.split_at(i);
        if parse_building_number(strip_beonji(number).0).is_none() {
            continue;
        }
        if is_road(prefix) {
            return Some(vec![prefix, number]);
        }
        for label in LEVEL_LABELS {
            let Some(road) = prefix.strip_suffix(label) else {
                continue;
            };
            let level = &prefix[road.len()..];
            if road.is_empty() {
                // `지하7`: 앞 토큰이 도로명이면 그대로 이어진다.
                return Some(vec![level, number]);
            }
            if is_road(road) {
                return Some(vec![road, level, number]);
            }
        }
    }
    None
}

/// 오타일 수 있는 붙여 쓴 토큰을 `[앞부분] [지하|공중|수상] 건물번호`로 나눈다.
///
/// 앞부분에 한글이 들어 있고 뒤가 건물번호(`번지` 포함)일 때만 나눈다.
/// `별빛러8길5`처럼 도로명 안에 숫자가 있으면 번호로 읽히지 않는 앞 숫자는 건너뛰고 `5`에서 나눈다.
pub(super) fn glued_typo_parts(token: &str) -> Option<Vec<&str>> {
    let bytes = token.as_bytes();
    let starts =
        (1..bytes.len()).filter(|&i| bytes[i].is_ascii_digit() && !bytes[i - 1].is_ascii_digit());
    for i in starts {
        let (prefix, number) = token.split_at(i);
        if parse_building_number(strip_beonji(number).0).is_none() {
            continue;
        }
        for label in LEVEL_LABELS {
            if let Some(road) = prefix.strip_suffix(label) {
                if !road.is_empty() && road.chars().any(is_hangul) {
                    let level = &prefix[road.len()..];
                    return Some(vec![road, level, number]);
                }
            }
        }
        if prefix.chars().any(is_hangul) {
            return Some(vec![prefix, number]);
        }
    }
    None
}

impl AddressDb {
    /// 시도·시군구·읍면동 이름을 붙여 쓴 토큰을 나눈다 (`서울특별시종로구세종대로209`).
    ///
    /// 앞에서부터 지역 이름을 하나 이상 떼어 내고, 남은 부분이 비었거나 도로명(뒤에 건물번호가 붙어도 된다)
    /// 또는 (산) 번호일 때만 나눈다. 지역 이름은 긴 것부터 맞춰 본다. 나누지 않으면 `None`.
    /// 주소DB에 있는 이름 그대로인 토큰은 넘기지 않는다.
    pub(super) fn split_glued_region<'t>(&self, token: &'t str) -> Option<Vec<&'t str>> {
        let mut parts = Vec::new();
        let mut failed = vec![false; token.len() + 1];
        // 지역 이름 하나뿐이면 (`서울`, `강원도`) 나눌 것이 없다.
        (self.cover_glued(token, 0, &mut parts, &mut failed) && parts.len() > 1).then_some(parts)
    }

    /// `token[from..]`을 지역 이름과 꼬리로 나눠 `parts`에 넣는다. 나눌 수 없던 시작 위치는
    /// `failed`에 적어 다시 보지 않는다.
    fn cover_glued<'t>(
        &self,
        token: &'t str,
        from: usize,
        parts: &mut Vec<&'t str>,
        failed: &mut [bool],
    ) -> bool {
        if failed[from] {
            return false;
        }
        let rest = &token[from..];
        if !parts.is_empty() {
            if let Some(tail) = self.glued_tail(rest) {
                parts.extend(tail);
                return true;
            }
        }
        for (i, c) in rest.char_indices().rev() {
            // 한 글자 조각은 지역 이름으로 자르지 않는다.
            if i == 0 {
                break;
            }
            let end = from + i + c.len_utf8();
            let piece = &token[from..end];
            if !self.is_region_name(piece) {
                continue;
            }
            parts.push(piece);
            if self.cover_glued(token, end, parts, failed) {
                return true;
            }
            parts.pop();
        }
        failed[from] = true;
        false
    }

    /// 붙여 쓴 지역 이름 뒤에 올 수 있는 부분: 빈 문자열, 도로명, 건물번호를 붙인 도로명, (산) 번호(`번지` 포함).
    fn glued_tail<'t>(&self, rest: &'t str) -> Option<Vec<&'t str>> {
        let is_road = |road: &str| self.has_name(road, ROAD);
        if rest.is_empty() {
            return Some(Vec::new());
        }
        if is_road(rest) || is_number(rest) {
            return Some(vec![rest]);
        }
        glued_parts(rest, is_road)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_building_numbers() {
        assert_eq!(parse_building_number("209"), Some((209, 0)));
        assert_eq!(parse_building_number("15-3"), Some((15, 3)));
        assert_eq!(parse_building_number("209,"), None);
        assert_eq!(parse_building_number("15-"), None);
        assert_eq!(parse_building_number("열두"), None);
        // 본번 0은 자리표시자다. 부번 0은 적어도 된다.
        assert_eq!(parse_building_number("0"), None);
        assert_eq!(parse_building_number("00"), None);
        assert_eq!(parse_building_number("0-5"), None);
        assert_eq!(parse_building_number("27-0"), Some((27, 0)));
        // 전각 숫자·하이픈도 반각과 동일하게 읽는다.
        assert_eq!(parse_building_number("２０９"), Some((209, 0)));
        assert_eq!(parse_building_number("１５－３"), Some((15, 3)));
        assert_eq!(parse_building_number("０"), None);
    }

    #[test]
    fn reads_jibun_lists() {
        assert_eq!(parse_jibun_list("217-2.3"), Some(vec![(217, 2), (217, 3)]));
        assert_eq!(
            parse_jibun_list("230-1.2.11"),
            Some(vec![(230, 1), (230, 2), (230, 11)])
        );
        assert_eq!(parse_jibun_list("12/14"), Some(vec![(12, 0), (14, 0)]));
        assert_eq!(
            parse_jibun_list("71~73"),
            Some(vec![(71, 0), (72, 0), (73, 0)])
        );
        assert_eq!(
            parse_jibun_list("647-2~647-4"),
            Some(vec![(647, 2), (647, 3), (647, 4)])
        );
        assert_eq!(parse_jibun_list("5-1.6-2"), Some(vec![(5, 1), (6, 2)]));
        for text in [
            "217-2", "1~100", "73~71", "217-2.", "8.0", "0.1", "2.3층", "1-2~3-4",
        ] {
            assert_eq!(parse_jibun_list(text), None, "{text}");
        }
    }

    #[test]
    fn splits_jibun_tails() {
        assert_eq!(split_jibun_tail("1562외3필지"), Some(("1562", "외3필지")));
        assert_eq!(split_jibun_tail("280-6외3필"), Some(("280-6", "외3필")));
        assert_eq!(split_jibun_tail("116-외1"), Some(("116", "외1")));
        assert_eq!(split_jibun_tail("48-좌측"), Some(("48", "좌측")));
        assert_eq!(split_jibun_tail("산7외2필지"), Some(("산7", "외2필지")));
        for token in ["101동", "15-3", "외3필지", "3층", "가-1"] {
            assert_eq!(split_jibun_tail(token), None, "{token}");
        }
    }

    #[test]
    fn administrative_ri_to_legal_ri() {
        assert_eq!(legal_ri_of("광령1리").as_deref(), Some("광령리"));
        assert_eq!(legal_ri_of("창선12리").as_deref(), Some("창선리"));
        assert_eq!(legal_ri_of("광령리"), None);
        assert_eq!(legal_ri_of("1리"), None);
    }

    #[test]
    fn hanja_inside_a_name_is_joined() {
        let (kept, removed) = strip_parentheses("진량읍 평사(坪)리 30-2");
        assert_eq!(kept, "진량읍 평사리 30-2");
        assert_eq!(removed, ["坪"]);
        let (kept, _) = strip_parentheses("평사리(坪沙) 30-2");
        assert_eq!(kept, "평사리  30-2");
        // 한자가 아니거나 한글 사이가 아니면 공백으로 둔다.
        assert_eq!(
            strip_parentheses("세종대로 209(세종로)3층").0,
            "세종대로 209 3층"
        );
        assert_eq!(strip_parentheses("가나(다)라").0, "가나 라");
    }

    #[test]
    fn splits_glued_road_and_number() {
        let roads = ["세종대로", "세종대로23길", "마바사길"];
        let is_road = |r: &str| roads.contains(&r);
        let split = |t| glued_parts(t, is_road);

        assert_eq!(split("세종대로209"), Some(vec!["세종대로", "209"]));
        assert_eq!(split("세종대로209-1"), Some(vec!["세종대로", "209-1"]));
        assert_eq!(split("세종대로23길45"), Some(vec!["세종대로23길", "45"]));
        assert_eq!(split("마바사길지하7"), Some(vec!["마바사길", "지하", "7"]));
        assert_eq!(split("지하7"), Some(vec!["지하", "7"]));
        // `번지`는 번호에 붙여 둔다. 도로명 경로가 무시할지 정한다.
        assert_eq!(split("세종대로209번지"), Some(vec!["세종대로", "209번지"]));

        // 나누지 않는 것
        for token in [
            "세종대로",
            "세종대로23길",
            "101동",
            "3층",
            "지하1층",
            "모르는로12",
            "209",
            "세종대로209번",
        ] {
            assert_eq!(split(token), None, "{token}");
        }
    }

    #[test]
    fn splits_glued_typo_candidates() {
        assert_eq!(
            glued_typo_parts("세종대러209"),
            Some(vec!["세종대러", "209"])
        );
        assert_eq!(
            glued_typo_parts("세종대러209-1"),
            Some(vec!["세종대러", "209-1"])
        );
        assert_eq!(glued_typo_parts("별빛러8길5"), Some(vec!["별빛러8길", "5"]));
        assert_eq!(
            glued_typo_parts("별빛로8번길5"),
            Some(vec!["별빛로8번길", "5"])
        );
        assert_eq!(
            glued_typo_parts("마바사갈지하7"),
            Some(vec!["마바사갈", "지하", "7"])
        );
        assert_eq!(
            glued_typo_parts("들판러7번지"),
            Some(vec!["들판러", "7번지"])
        );
        for token in [
            "세종대러",
            "209",
            "A209",
            "세종대러0",
            "세종대러209번",
            "지하1층",
        ] {
            assert_eq!(glued_typo_parts(token), None, "{token}");
        }
    }

    #[test]
    fn spaced_branch_road_shapes() {
        assert_eq!(spaced_road_len(&["세종대로", "23길", "47"]), Some(2));
        assert_eq!(spaced_road_len(&["중성로", "32번길"]), Some(2));
        assert_eq!(spaced_road_len(&["솔매로", "31가길"]), Some(2));
        assert_eq!(spaced_road_len(&["세종대로23", "길", "47"]), Some(2));
        assert_eq!(spaced_road_len(&["중성로32", "번길"]), Some(2));
        assert_eq!(spaced_road_len(&["중성로", "32", "번길", "23"]), Some(3));
        assert_eq!(spaced_road_len(&["세종대로", "209"]), None);
        assert_eq!(spaced_road_len(&["세종대로", "209", "3층"]), None);
        assert_eq!(spaced_road_len(&["12", "길"]), None);
        assert_eq!(spaced_road_len(&["2순환로", "410번길"]), Some(2));
        assert!(is_road_piece("23길") && is_road_piece("번길") && !is_road_piece("2순환로410번길"));
        assert_eq!(spaced_road_len(&["세종대로"]), None);
        assert!(is_road_suffix("길") && is_road_suffix("번길") && is_road_suffix("가길"));
        assert!(!is_road_suffix("길동") && !is_road_suffix("1길") && !is_road_suffix("새로운길"));
    }

    #[test]
    fn commas_separate_like_spaces() {
        assert_eq!(tokenize("세종대로 209, 3층"), ["세종대로", "209", "3층"]);
        assert_eq!(tokenize("세종대로 209,3층"), ["세종대로", "209", "3층"]);
        assert_eq!(tokenize(" 서울특별시 ,종로구 "), ["서울특별시", "종로구"]);
    }

    #[test]
    fn strips_reference_items() {
        let (text, removed) = strip_parentheses("올림픽로 99 (잠실동, 잠실엘스)");
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["올림픽로", "99"]
        );
        assert_eq!(removed, ["잠실동, 잠실엘스"]);

        let (text, removed) = strip_parentheses("가나다로 12 (가상동");
        assert_eq!(text, "가나다로 12  가상동");
        assert!(removed.is_empty());
    }
}
