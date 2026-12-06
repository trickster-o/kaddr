//! 상세주소 파싱.
//!
//! DB에서 도로명·건물번호(또는 지번)를 먼저 매칭한 뒤, 뒤에 남은 토큰을 동·층·호와
//! 건물명·참고항목으로 분리한다. 매칭 후보 판정에는 사용하지 않는다.
//!
//! 표기 근거 (`docs/data-format.md`의 "상세주소 (동·층·호)"):
//! - 상세주소는 동번호, 층수, 호수 순서로 쓴다. 호수에 층수의 뜻이 있으면 층수를 생략할 수 있다.
//! - 층수를 생략할 때는 `동`·`호`를 빼고 동번호와 호수를 `-`로 이어 쓸 수 있다.
//!   `101-1203`은 `101동 1203호`로 해석한다.
//! - 동번호는 숫자로 붙이고, 순서가 상관없으면 한글(가·나·다)로도 붙인다.
//!
//! 지원 표기:
//!
//! | 입력 | 파싱 결과 |
//! |---|---|
//! | `101동`, `A동`, `가동` | 동 |
//! | `3층`, `지하1층`, `지하 1층`, `B1층` | 층 (지하는 음수) |
//! | `1203호`, `B101호` | 호 |
//! | `101동1203호`, `3층301호` | 붙여 쓴 동·층·호 |
//! | `101-1203` | 동·호 (공식 줄임 표기) |
//! | 후보의 건물명·공동주택명 | 건물명 (공백 무시 비교) |
//! | 후보의 법정동명 | 참고항목 (괄호 없이 적힌 경우) |
//!
//! 숫자만 있는 토큰(`1203`)처럼 판별할 수 없는 값은 버리지 않고 [`Detail::other`]에 남긴다.

use std::fmt::Write as _;

/// 건물번호 뒤에 적힌 상세주소를 나눈 것.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detail {
    /// 동번호 (`101`, `A`, `가`). 끝의 `동`은 뺀다.
    pub dong: Option<String>,
    /// 층수. 지하는 음수다 (`지하 2층` → -2).
    pub floor: Option<i32>,
    /// 호수 (`1203`, `B101`). 끝의 `호`는 뺀다.
    pub ho: Option<String>,
    /// 후보의 건물명·공동주택명과 같은 부분 (DB에 적힌 이름)
    pub building_name: Option<String>,
    /// 후보의 법정동명과 같은 부분. 참고항목을 괄호 없이 적은 것이다.
    pub reference: Option<String>,
    /// 해석하지 못한 토큰 (입력 순서 유지)
    pub other: Vec<String>,
}

impl Detail {
    /// 아무것도 없는지.
    pub fn is_empty(&self) -> bool {
        *self == Detail::default()
    }

    /// 동·층·호를 공식 순서로 띄어 쓴 것: `101동 1203호`, `3층`, `지하1층 101호`. 없으면 빈 문자열.
    ///
    /// 층을 적지 않았으면 호수에서 짐작해 넣지 않는다. 호수가 층수로 시작한다는 보장이 없다.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut push = |part: std::fmt::Arguments<'_>| {
            if !out.is_empty() {
                out.push(' ');
            }
            let _ = out.write_fmt(part);
        };
        if let Some(dong) = &self.dong {
            push(format_args!("{dong}동"));
        }
        match self.floor {
            Some(n) if n < 0 => push(format_args!("지하{}층", -n)),
            Some(n) => push(format_args!("{n}층")),
            None => {}
        }
        if let Some(ho) = &self.ho {
            push(format_args!("{ho}호"));
        }
        out
    }

    /// 읽은 내용을 설명 줄로.
    pub(crate) fn explain(&self, explanation: &mut Vec<String>) {
        let text = self.text();
        if !text.is_empty() {
            explanation.push(format!("상세주소: {text}"));
        }
        if let Some(name) = &self.building_name {
            explanation.push(format!("건물명: {name}"));
        }
        if let Some(reference) = &self.reference {
            explanation.push(format!("참고항목: {reference}"));
        }
        if !self.other.is_empty() {
            explanation.push(format!(
                "상세주소로 읽지 못한 부분: {}",
                self.other.join(" ")
            ));
        }
    }
}

/// 후보에서 가져온, 상세주소 자리에 올 수 있는 이름.
#[derive(Debug, Default)]
pub(crate) struct KnownNames<'a> {
    /// 건물명·공동주택명
    pub buildings: Vec<&'a str>,
    /// 법정동명
    pub references: Vec<&'a str>,
}

/// 건물명을 비교할 때 쓰는 키. 입력을 토큰으로 나눌 때처럼 괄호와 그 안의 내용을 떼고 공백과 쉼표를 뺀다
/// (`신도시2배수지(구래)` → `신도시2배수지`, `동원빌딩,평양오토바이` → `동원빌딩평양오토바이`).
pub(crate) fn name_key(name: &str) -> String {
    let keep = |c: &char| !c.is_whitespace() && *c != ',';
    if !name.contains('(') {
        return name.chars().filter(keep).collect();
    }
    let (kept, _) = crate::search::strip_parentheses(name);
    kept.chars().filter(keep).collect()
}

/// 토큰들을 이어 붙인 문자열이 이름과 같은지 [`name_key`]로 비교한다.
pub(crate) fn same_name(parts: &[&str], name: &str) -> bool {
    let key = name_key(name);
    let written = parts
        .iter()
        .flat_map(|p| p.chars())
        .filter(|&c| !c.is_whitespace() && c != ',');
    !key.is_empty() && written.eq(key.chars())
}

/// 건물명으로 매칭할 최대 토큰 수 (`가나 다라 아파트`처럼 띄어 쓴 이름)
pub(crate) const MAX_NAME_TOKENS: usize = 5;

/// 건물번호 뒤에 남은 토큰을 상세주소로 분리한다.
pub(crate) fn split(tokens: &[&str], names: &KnownNames<'_>) -> Detail {
    let mut detail = Detail::default();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        // `지하 1층`: 두 토큰에 걸친 지하층
        if token == "지하" {
            if let Some([Part::Floor(n)]) =
                tokens.get(i + 1).and_then(|t| parse_units(t)).as_deref()
            {
                if *n > 0 && detail.floor.is_none() {
                    detail.floor = Some(-n);
                    i += 2;
                    continue;
                }
            }
        }
        if let Some(parts) = parse_units(token) {
            if detail.accepts(&parts) {
                detail.apply(parts);
                i += 1;
                continue;
            }
        }
        if let Some((len, name)) = building_name_at(&tokens[i..], &names.buildings) {
            if detail.building_name.is_none() {
                detail.building_name = Some(name.to_owned());
                i += len;
                continue;
            }
        }
        if detail.reference.is_none() {
            if let Some(name) = names.references.iter().find(|n| same_name(&[token], n)) {
                detail.reference = Some((*name).to_owned());
                i += 1;
                continue;
            }
        }
        detail.other.push(token.to_owned());
        i += 1;
    }
    detail
}

/// `tokens` 앞부분이 건물명과 일치하면 (토큰 수, DB 건물명)을 반환한다. 긴 후보부터 비교한다.
fn building_name_at<'n>(tokens: &[&str], buildings: &[&'n str]) -> Option<(usize, &'n str)> {
    (1..=tokens.len().min(MAX_NAME_TOKENS))
        .rev()
        .find_map(|len| {
            buildings
                .iter()
                .find(|name| same_name(&tokens[..len], name))
                .map(|name| (len, *name))
        })
}

/// 동·층·호 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Dong(String),
    Floor(i32),
    Ho(String),
}

impl Detail {
    /// 이미 채워진 필드와 겹치지 않는지 확인한다. 겹치면 해당 토큰 전체를 보류한다.
    fn accepts(&self, parts: &[Part]) -> bool {
        parts.iter().all(|p| match p {
            Part::Dong(_) => self.dong.is_none(),
            Part::Floor(_) => self.floor.is_none(),
            Part::Ho(_) => self.ho.is_none(),
        })
    }

    fn apply(&mut self, parts: Vec<Part>) {
        for p in parts {
            match p {
                Part::Dong(d) => self.dong = Some(d),
                Part::Floor(f) => self.floor = Some(f),
                Part::Ho(h) => self.ho = Some(h),
            }
        }
    }
}

/// 동·층·호로만 이루어진 토큰인지 (`101동`, `3층301호`, `101-1203`).
pub(crate) fn is_unit(token: &str) -> bool {
    parse_units(token).is_some()
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 토큰 하나를 동·층·호로 파싱한다. 토큰 전체를 소비하지 못하면 `None`.
fn parse_units(token: &str) -> Option<Vec<Part>> {
    // 공식 줄임 표기 `101-1203` (끝에 `호`를 붙인 `101-1203호`도 받는다)
    if let Some((dong, ho)) = token.split_once('-') {
        let ho = ho.strip_suffix('호').unwrap_or(ho);
        return (is_digits(dong) && is_digits(ho))
            .then(|| vec![Part::Dong(dong.to_owned()), Part::Ho(ho.to_owned())]);
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut rest = token;
    while !rest.is_empty() {
        let (at, unit) = rest
            .char_indices()
            .find(|&(_, c)| matches!(c, '동' | '층' | '호'))?;
        let body = &rest[..at];
        let part = match unit {
            '동' => Part::Dong(dong_body(body)?.to_owned()),
            '층' => Part::Floor(floor_body(body)?),
            _ => Part::Ho(ho_body(body)?.to_owned()),
        };
        // 한 토큰에 같은 단위(동/층/호)가 중복되면 파싱하지 않는다.
        if parts
            .iter()
            .any(|p| std::mem::discriminant(p) == std::mem::discriminant(&part))
        {
            return None;
        }
        parts.push(part);
        rest = &rest[at + unit.len_utf8()..];
    }
    (!parts.is_empty()).then_some(parts)
}

/// 동번호: 숫자, 로마자 한 글자, 한글 한 글자 (`101`, `A`, `가`).
fn dong_body(body: &str) -> Option<&str> {
    let mut chars = body.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_ascii_alphabetic() || ('가'..='힣').contains(&c),
        _ => false,
    };
    (is_digits(body) || single).then_some(body)
}

/// 층수: `3`, `지하1`, `B1` (지하는 음수).
fn floor_body(body: &str) -> Option<i32> {
    let (sign, digits) = match body.strip_prefix("지하") {
        Some(d) => (-1, d),
        None => match body.strip_prefix(['B', 'b']) {
            Some(d) => (-1, d),
            None => (1, body),
        },
    };
    if !is_digits(digits) {
        return None;
    }
    let n: i32 = digits.parse().ok()?;
    (n > 0).then_some(sign * n)
}

/// 호수: 숫자, 앞에 로마자 한 글자를 붙인 것 (`1203`, `B101`, `A12`).
fn ho_body(body: &str) -> Option<&str> {
    let digits = body
        .strip_prefix(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(body);
    is_digits(digits).then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_plain(text: &str) -> Detail {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        split(&tokens, &KnownNames::default())
    }

    #[test]
    fn name_key_ignores_spaces_commas_and_parentheses() {
        assert_eq!(name_key("가상 하이츠"), "가상하이츠");
        assert_eq!(name_key("새벽빌딩(본관)"), "새벽빌딩");
        assert_eq!(name_key("해돋이빌딩, 달빛상회"), "해돋이빌딩달빛상회");
        assert_eq!(name_key("(본관)"), "");
        assert!(same_name(
            &["해돋이빌딩", "달빛상회"],
            "해돋이빌딩,달빛상회"
        ));
        assert!(same_name(&["새벽빌딩"], "새벽빌딩(본관)"));
        assert!(!same_name(&["해돋이빌딩"], "해돋이빌딩,달빛상회"));
        assert!(!same_name(&[""], "(본관)"));
    }

    #[test]
    fn dong_floor_ho() {
        let d = split_plain("101동 1203호");
        assert_eq!(d.dong.as_deref(), Some("101"));
        assert_eq!(d.ho.as_deref(), Some("1203"));
        assert_eq!(d.floor, None);
        assert_eq!(d.text(), "101동 1203호");
        assert_eq!(split_plain("3층").text(), "3층");
        assert_eq!(split_plain("3층 301호").text(), "3층 301호");
        assert_eq!(split_plain("A동 B101호").text(), "A동 B101호");
        assert_eq!(split_plain("가동 2층").text(), "가동 2층");
    }

    #[test]
    fn glued_and_official_short_forms() {
        assert_eq!(split_plain("101동1203호").text(), "101동 1203호");
        assert_eq!(split_plain("3층301호").text(), "3층 301호");
        assert_eq!(split_plain("101-1203").text(), "101동 1203호");
        assert_eq!(split_plain("101-1203호").text(), "101동 1203호");
    }

    #[test]
    fn basement_floors() {
        for input in ["지하 1층", "지하1층", "B1층", "b1층"] {
            let d = split_plain(input);
            assert_eq!(d.floor, Some(-1), "{input}");
            assert_eq!(d.text(), "지하1층", "{input}");
        }
        // `지하` 뒤에 층이 없으면 나누지 않는다.
        assert_eq!(split_plain("지하").other, ["지하"]);
    }

    #[test]
    fn unknown_parts_stay_as_they_are() {
        let d = split_plain("1203 101동 상가 3층 4층");
        assert_eq!(d.text(), "101동 3층");
        assert_eq!(d.other, ["1203", "상가", "4층"]);
        // 법정동·행정동처럼 보이는 이름은 동번호가 아니다.
        assert_eq!(split_plain("역삼1동").other, ["역삼1동"]);
        assert_eq!(split_plain("가나동").other, ["가나동"]);
        // 한 토큰에 같은 단위가 중복되면 파싱하지 않는다.
        assert_eq!(split_plain("1동2동").other, ["1동2동"]);
        assert_eq!(split_plain("0층").other, ["0층"]);
        assert!(split_plain("").is_empty());
    }

    #[test]
    fn building_and_reference_names_come_from_the_candidate() {
        let names = KnownNames {
            buildings: vec!["가상 하이츠"],
            references: vec!["가상동"],
        };
        let tokens = ["가상하이츠", "101동", "1203호", "가상동"];
        let d = split(&tokens, &names);
        assert_eq!(d.building_name.as_deref(), Some("가상 하이츠"));
        assert_eq!(d.reference.as_deref(), Some("가상동"));
        assert_eq!(d.text(), "101동 1203호");
        assert!(d.other.is_empty());
        // 띄어 쓴 건물명도 한 이름으로 본다.
        let d = split(&["가상", "하이츠", "3층"], &names);
        assert_eq!(d.building_name.as_deref(), Some("가상 하이츠"));
        assert_eq!(d.text(), "3층");
    }

    #[test]
    fn explanation_lines() {
        let mut lines = Vec::new();
        split_plain("101-1203 상가").explain(&mut lines);
        assert_eq!(
            lines,
            ["상세주소: 101동 1203호", "상세주소로 읽지 못한 부분: 상가"]
        );
    }
}
