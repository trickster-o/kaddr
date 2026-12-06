//! 입력 문자열의 괄호 제거, 토큰화, 붙여 쓴 도로명·지역 분절, 번호 파싱.

use crate::db::AddressDb;
use crate::index::ROAD;
use crate::model::BuildingLevel;

/// 건물번호 `209`, `15-3`을 (본번, 부번)으로 읽는다.
///
/// 본번 0은 읽지 않는다. 도로명주소에는 본번 0이 없고, 지번 테이블의 본번 0 행은 번호를 아직
/// 매기지 않은 택지로 보여 `마전동 0`처럼 적은 입력이 그 동의 엉뚱한 건물과 맞기 때문이다
/// (`docs/data-format.md` 실데이터 관찰 참고).
pub fn parse_building_number(text: &str) -> Option<(u32, u32)> {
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

/// 괄호와 그 안의 내용을 떼어 낸다. 떼어 낸 내용을 함께 돌려준다.
pub(crate) fn strip_parentheses(input: &str) -> (String, Vec<String>) {
    let mut kept = String::with_capacity(input.len());
    let mut removed = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in input.chars() {
        match c {
            '(' => {
                depth += 1;
                kept.push(' ');
            }
            ')' if depth > 0 => {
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
        // 닫는 괄호가 없으면 떼어 내지 않고 그대로 둔다.
        kept.push_str(&current);
    }
    (kept, removed)
}

/// 공백과 쉼표로 토큰을 나눈다.
pub(super) fn tokenize(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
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
