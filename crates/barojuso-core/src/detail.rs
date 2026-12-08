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
//! | `101동`, `A동`, `가동`, `제1동` | 동 |
//! | `상가동`, `상가1동`, `주건축물제1동` | 동 (건물 부분 이름) |
//! | `3층`, `지상3층`, `지하1층`, `지하 1층`, `지1층`, `B1층`, `B1`, `지층` | 층 (지하는 음수) |
//! | `1203호`, `B101호`, `B-141호` | 호 |
//! | `101동1203호`, `3층301호` | 붙여 쓴 동·층·호 |
//! | `1 층`, `102 호` | 단위만 띄어 쓴 층·호 |
//! | `101-1203` | 동·호 (공식 줄임 표기) |
//! | `1층 114-2호` | 층·호 (동·층 뒤의 하이픈 번호는 호수) |
//! | 후보의 건물명·공동주택명 | 건물명 (공백 무시 비교) |
//! | 후보의 법정동명 | 참고항목 (괄호 없이 적힌 경우) |
//!
//! 숫자만 있는 토큰(`1203`)처럼 판별할 수 없는 값, `1층일부`의 `일부` 같은 보조어, 여러 개나 범위로 적은
//! 층·호(`104 105호`, `1~3층`)는 버리지 않고 [`Detail::other`]에 남긴다.

use std::borrow::Cow;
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

    /// 동·층·호로 해석하지 못한 원문 꼬리 토큰을 공백으로 이어 돌려준다. 없으면 빈 문자열.
    pub fn other_text(&self) -> String {
        self.other.join(" ")
    }

    /// 해석하지 못한 상세주소 토큰([`Detail::other`])이 남아 있는지.
    pub fn has_unparsed(&self) -> bool {
        !self.other.is_empty()
    }

    /// 해석한 동·층·호와 미해석 원문 꼬리([`Detail::other`])를 모두 포함한 상세주소 문자열.
    ///
    /// 예: `1층 별관 접수처`, `별관 접수처`, `101동 1203호`. 둘 다 없으면 빈 문자열.
    pub fn full_text(&self) -> String {
        let parsed = self.text();
        if self.other.is_empty() {
            return parsed;
        }
        let tail = self.other_text();
        if parsed.is_empty() {
            tail
        } else {
            format!("{parsed} {tail}")
        }
    }

    /// 동·층·호 비교용 정규화 키.
    ///
    /// 빌라 등에서 `A동`과 `가동`, `B동`과 `나동`을 섞어 적는 경우를 같은 동으로 비교할 수 있도록
    /// 영문 한 글자(`A`–`N`)와 한글 동(`가`–`하`)을 공통 순번으로 맞춘 값을 함께 지원한다.
    pub fn canonical_dong_key(&self) -> Option<String> {
        let dong = self.dong.as_deref()?;
        Some(canonical_dong_token(dong))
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
    /// 후보의 (시도, 시군구). 건물번호 뒤에 지역 이름을 다시 적은 입력(`세종대로 209 서울 종로구`)에서
    /// 그 이름을 상세주소로 붙이지 않는 데 쓴다. 비어 있으면 지역 이름을 따로 보지 않는다.
    pub regions: Vec<(&'a str, &'a str)>,
}

/// 토큰이 모든 후보의 시도·시군구 이름(약칭·옛 이름 포함)인지.
fn is_candidate_region(token: &str, regions: &[(&str, &str)]) -> bool {
    !regions.is_empty()
        && regions.iter().all(|&(sido, sigungu)| {
            token == sido
                || (!sigungu.is_empty() && sigungu.split(' ').any(|part| part == token))
                || crate::alias::sido_alias_readings(token)
                    .iter()
                    .any(|reading| reading.iter().any(|area| area.contains(sido, sigungu)))
                || crate::alias::sigungu_alias_areas(token)
                    .iter()
                    .any(|area| area.contains(sido, sigungu))
        })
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
    let keep = |c: &char| !c.is_whitespace() && *c != ',';
    let written = parts.iter().flat_map(|p| p.chars()).filter(keep);
    if name.contains('(') {
        let key = name_key(name);
        return !key.is_empty() && written.eq(key.chars());
    }
    // 괄호가 없으면 키를 만들지 않고 바로 비교한다.
    let mut key = name.chars().filter(keep).peekable();
    key.peek().is_some() && written.eq(key)
}

/// 건물명으로 매칭할 최대 토큰 수 (`가나 다라 아파트`처럼 띄어 쓴 이름)
pub(crate) const MAX_NAME_TOKENS: usize = 5;

/// 건물번호 뒤에 남은 토큰을 상세주소로 분리한다.
///
/// 같은 층이나 호를 여러 개 적었으면(`104 105호`, `1 2층`, `102호 103호`) 하나를 골라 채우지 않고
/// 그 토큰들을 [`Detail::other`]에 그대로 둔다. 범위(`1~3층`)도 읽지 않고 그대로 둔다.
#[cfg(test)]
pub(crate) fn split(tokens: &[&str], names: &KnownNames<'_>) -> Detail {
    split_with_regions(tokens, names).0
}

/// [`split`]과 같고, 후보의 지역 이름이라 상세주소에서 뺀 토큰도 함께 돌려준다.
pub(crate) fn split_with_regions<'t>(
    tokens: &[&'t str],
    names: &KnownNames<'_>,
) -> (Detail, Vec<&'t str>) {
    let mut detail = Detail::default();
    let mut regions = Vec::new();
    if tokens.is_empty() {
        return (detail, regions);
    }
    let mut items = read_items(tokens, names);
    mark_lists(&mut items);
    for item in items {
        match item.kind {
            Kind::Units(parts) => detail.apply(parts),
            Kind::Name(name) => detail.building_name = Some(name.to_owned()),
            Kind::Reference(name) => detail.reference = Some(name.to_owned()),
            Kind::Region => regions.push(item.text),
            Kind::Number | Kind::Listed | Kind::Other => {
                if item.piece {
                    detail.other.push(item.text.to_owned());
                } else {
                    let words = &tokens[item.at..item.at + item.len];
                    detail.other.extend(words.iter().map(|w| (*w).to_owned()));
                }
            }
        }
    }
    (detail, regions)
}

/// 상세주소를 읽은 단위. 토큰 하나, 띄어 쓴 두세 토큰(`지하 1층`, `102 호`), 또는 토큰의 일부.
struct Item<'t, 'n> {
    at: usize,
    len: usize,
    /// 첫 토큰, 또는 토큰의 일부
    text: &'t str,
    /// 토큰 하나를 나눈 일부인지 (`1층일부`의 `1층`, `일부`)
    piece: bool,
    /// 단위 없이 번호만 적었는지 (`104`, `B101`, `1-13`, `지상1`)
    bare: bool,
    /// `101-1203`처럼 동·호를 하이픈으로 이은 줄임 표기로 읽었는지
    short_form: bool,
    kind: Kind<'n>,
}

enum Kind<'n> {
    Units(Vec<Part>),
    /// 동·층·호로 읽지 못한 번호
    Number,
    Name(&'n str),
    Reference(&'n str),
    /// 후보의 시도·시군구 이름. 상세주소에 넣지 않는다.
    Region,
    /// 여러 개를 적은 층·호의 일부
    Listed,
    Other,
}

impl<'t, 'n> Item<'t, 'n> {
    fn new(at: usize, len: usize, text: &'t str, kind: Kind<'n>) -> Self {
        Item {
            at,
            len,
            text,
            piece: false,
            bare: false,
            short_form: false,
            kind,
        }
    }

    /// 층이나 호 하나만 담았으면 그 단위
    fn single(&self) -> Option<&Part> {
        match &self.kind {
            Kind::Units(parts) if parts.len() == 1 => parts.first(),
            _ => None,
        }
    }

    fn has(&self, unit: &Part) -> bool {
        match &self.kind {
            Kind::Units(parts) => parts
                .iter()
                .any(|p| std::mem::discriminant(p) == std::mem::discriminant(unit)),
            _ => false,
        }
    }
}

/// 층·호 뒤에 붙여 쓰는 보조어. 뜻을 정할 수 없어 [`Detail::other`]에 남긴다(`1층일부` → 1층, `일부`).
const AUX_WORDS: [&str; 6] = ["일부호", "일부", "전체호", "전체", "전부호", "전부"];

fn read_items<'t, 'n>(tokens: &[&'t str], names: &KnownNames<'n>) -> Vec<Item<'t, 'n>> {
    let mut items = Vec::with_capacity(tokens.len());
    let mut named = false;
    let mut referenced = false;
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        let find_reference = || {
            let found = names.references.iter().find(|n| same_name(&[token], n));
            found.filter(|_| !referenced)
        };
        // 후보의 법정동명이면 동번호로 읽지 않는다(`신관동`).
        let mut reference = token.ends_with('동').then(find_reference).flatten();
        if reference.is_none() {
            if let Some(item) = units_at(tokens, i) {
                i += item.len;
                items.push(item);
                continue;
            }
            // `1층일부`: 동·층·호 뒤에 붙인 보조어
            let aux = AUX_WORDS.iter().find_map(|w| {
                let head = token.strip_suffix(w).filter(|h| !h.is_empty())?;
                Some((head, &token[head.len()..], parse_units(head)?))
            });
            if let Some((head, word, parts)) = aux {
                let mut units = Item::new(i, 1, head, Kind::Units(parts));
                units.piece = true;
                let mut rest = Item::new(i, 1, word, Kind::Other);
                rest.piece = true;
                items.extend([units, rest]);
                i += 1;
                continue;
            }
            if bare_number(token) {
                let mut item = Item::new(i, 1, token, Kind::Number);
                item.bare = true;
                items.push(item);
                i += 1;
                continue;
            }
            if !named {
                if let Some((len, name)) = building_name_at(&tokens[i..], &names.buildings) {
                    named = true;
                    items.push(Item::new(i, len, token, Kind::Name(name)));
                    i += len;
                    continue;
                }
            }
        }
        if reference.is_none() && is_candidate_region(token, &names.regions) {
            items.push(Item::new(i, 1, token, Kind::Region));
            i += 1;
            continue;
        }
        if !token.ends_with('동') {
            reference = find_reference();
        }
        let kind = match reference {
            Some(name) => {
                referenced = true;
                Kind::Reference(name)
            }
            None => Kind::Other,
        };
        items.push(Item::new(i, 1, token, kind));
        i += 1;
    }
    items
}

/// `tokens[i]`부터 동·층·호를 읽는다.
fn units_at<'t>(tokens: &[&'t str], i: usize) -> Option<Item<'t, 'static>> {
    let token = tokens[i];
    let floor = |len, n| Item::new(i, len, token, Kind::Units(vec![Part::Floor(n)]));
    // `지하 1층`, `지상 1층`, `지하 2 층`: 층 앞에 띄어 쓴 지하·지상
    let sign = match token {
        "지하" => Some(-1),
        "지상" => Some(1),
        _ => None,
    };
    if let Some(sign) = sign {
        if let Some((n, len)) = floor_at(tokens, i + 1).filter(|&(n, _)| n > 0) {
            return Some(floor(1 + len, sign * n));
        }
    }
    // `1 층`, `102 호`, `상가 동`: 단위만 띄어 쓴 것
    if let Some(part) = tokens.get(i + 1).and_then(|unit| spaced_unit(token, unit)) {
        return Some(Item::new(i, 2, token, Kind::Units(vec![part])));
    }
    // 층을 생략한 지하층 `B1`. 두 자리(`B01`, `B15`)는 대개 호수라 읽지 않는다.
    let basement = token
        .strip_prefix(['B', 'b'])
        .filter(|d| d.len() == 1)
        .and_then(|d| d.parse::<i32>().ok())
        .filter(|&n| n > 0);
    if let Some(n) = basement {
        return Some(floor(1, -n));
    }
    let parts = parse_units(token)?;
    let mut item = Item::new(i, 1, token, Kind::Units(parts));
    item.bare = bare_number(token);
    item.short_form = short_form(token).is_some();
    Some(item)
}

/// `tokens[i]`부터 층수 하나: `1층`, 또는 띄어 쓴 `1 층`. (층수, 토큰 수)
fn floor_at(tokens: &[&str], i: usize) -> Option<(i32, usize)> {
    let token = tokens.get(i)?;
    if let Some([Part::Floor(n)]) = parse_units(token).as_deref() {
        return Some((*n, 1));
    }
    if tokens.get(i + 1) == Some(&"층") && is_digits(token) {
        return Some((token.parse().ok()?, 2));
    }
    None
}

/// 번호 뒤에 단위만 띄어 쓴 것(`1 층`, `102 호`, `상가 동`).
fn spaced_unit(body: &str, unit: &str) -> Option<Part> {
    match unit {
        "동" => dong_body(body).map(Part::Dong),
        "층" | "F" | "f" => floor_body(body).map(Part::Floor),
        "호" | "호실" => ho_body(body).map(Part::Ho),
        _ => None,
    }
}

/// 여러 개를 적은 층·호를 찾아 [`Kind::Listed`]로 바꾼다.
fn mark_lists(items: &mut [Item<'_, '_>]) {
    // 동·층이 함께 적혀 있으면(앞이든 뒤든) `114-2호`처럼 `호`가 붙은 하이픈 번호는
    // 동·호 줄임 표기가 아니라 호수다(`1층 114-2호`, `114-2호 1층`, `114-2호 203동`).
    let has_explicit_dong_or_floor = items.iter().any(|item| {
        !item.short_form
            && matches!(
                &item.kind,
                Kind::Units(parts)
                    if parts.iter().any(|p| matches!(p, Part::Dong(_) | Part::Floor(_)))
            )
    });
    let mut after_dong_or_floor = false;
    for item in items.iter_mut() {
        let short_form = item.short_form;
        let has_ho_suffix = item.text.ends_with("호실") || item.text.ends_with('호');
        let Kind::Units(parts) = &mut item.kind else {
            continue;
        };
        if short_form && (after_dong_or_floor || (has_explicit_dong_or_floor && has_ho_suffix)) {
            if let [Part::Dong(dong), Part::Ho(ho)] = parts.as_slice() {
                *parts = vec![Part::Ho(format!("{dong}-{ho}"))];
            }
        }
        after_dong_or_floor |= parts
            .iter()
            .any(|p| matches!(p, Part::Dong(_) | Part::Floor(_)));
    }
    // 단위 없는 번호 바로 뒤에 층·호가 오면 함께 적은 것이다(`104 105호`, `1 2층`).
    for at in 0..items.len() {
        let like: fn(&str) -> bool = match items[at].single() {
            Some(Part::Floor(_)) if !items[at].bare => floor_like,
            Some(Part::Ho(_)) if !items[at].bare => ho_like,
            _ => continue,
        };
        let numbers = items[..at]
            .iter()
            .rev()
            .take_while(|item| item.bare && !item.piece && like(item.text))
            .count();
        if numbers > 0 {
            for item in &mut items[at - numbers..=at] {
                item.kind = Kind::Listed;
            }
        }
    }
    // 같은 단위가 여러 번 나와도 함께 적은 것이다(`102호 103호`, `3층 4층`).
    for unit in [
        Part::Dong(String::new()),
        Part::Floor(0),
        Part::Ho(String::new()),
    ] {
        if items.iter().filter(|item| item.has(&unit)).count() > 1 {
            for item in items.iter_mut().filter(|item| item.has(&unit)) {
                item.kind = Kind::Listed;
            }
        }
    }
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

/// 전각 숫자·전각 하이픈을 ASCII로 정규화한다. 해당 문자가 없으면 할당하지 않는다.
fn normalize_fullwidth(s: &str) -> Cow<'_, str> {
    let needs = s
        .chars()
        .any(|c| ('０'..='９').contains(&c) || matches!(c, '－' | '―' | '–' | '—'));
    if !needs {
        return Cow::Borrowed(s);
    }
    let out: String = s
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            '－' | '―' | '–' | '—' => '-',
            _ => c,
        })
        .collect();
    Cow::Owned(out)
}

/// 배송지 변화구 숫자 정규화:
/// - `2.0.8`처럼 한 자리 숫자를 점(`.`)으로 2번 이상 띄어 적은 경우 → `208`
/// - `2o8`, `5oo1`처럼 숫자와 섞여 들어간 알파벳 `o`/`O` → `208`, `5001`
///
/// 순수 문자 `O`나 소수점 `1.5`는 건드리지 않는다.
fn normalize_quirky_digits(s: &str) -> Option<String> {
    if is_digits(s) {
        return Some(s.to_owned());
    }
    if s.contains('.') {
        let mut dots = 0usize;
        let mut out = String::with_capacity(s.len());
        let mut parts = s.split('.');
        for part in &mut parts {
            if part.len() != 1 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            out.push_str(part);
            dots += 1;
        }
        // 최소 `2.0.8` 형태(세 조각, 점 2개 이상)만 허용해 `1.5층` 같은 소수와 구별한다.
        return (dots >= 3).then_some(out);
    }
    if s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b == b'o' || b == b'O')
        && s.bytes()
            .all(|b| b.is_ascii_digit() || b == b'o' || b == b'O')
    {
        let fixed: String = s
            .bytes()
            .map(|b| {
                if b == b'o' || b == b'O' {
                    '0'
                } else {
                    b as char
                }
            })
            .collect();
        return Some(fixed);
    }
    None
}

/// 한글로 읽어 적은 숫자 한 글자.
fn korean_digit(c: char) -> Option<u32> {
    Some(match c {
        '영' | '공' => 0,
        '일' => 1,
        '이' => 2,
        '삼' => 3,
        '사' => 4,
        '오' => 5,
        '육' | '륙' => 6,
        '칠' => 7,
        '팔' => 8,
        '구' => 9,
        _ => return None,
    })
}

/// 한글로 읽어 적은 번호를 숫자로 바꾼다(`이백팔` → `208`, `오천백일` → `5101`, `십오` → `15`,
/// `일공일` → `101`). `max`보다 큰 값은 받지 않는다.
///
/// 한 글자(`이`, `삼`)와 두 글자 숫자 나열(`사이`, `오일`)은 이름이나 낱말일 수 있어 `single`일 때만
/// 받는다. 자릿수 단위(`십`·`백`·`천`)를 쓴 표기는 두 글자부터, 단위 없이 숫자만 나열한 표기는 세 글자부터 받는다.
fn korean_number(s: &str, single: bool, max: u32) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    let unit = |c: char| match c {
        '십' => Some(10),
        '백' => Some(100),
        '천' => Some(1000),
        _ => None,
    };
    let value = if chars.iter().any(|&c| unit(c).is_some()) {
        if chars.len() < 2 && !single {
            return None;
        }
        let mut total = 0u32;
        let mut digit: Option<u32> = None;
        let mut last_unit = u32::MAX;
        for &c in &chars {
            if let Some(u) = unit(c) {
                // 자릿수는 큰 단위에서 작은 단위로만 온다(`백십`은 되고 `십백`은 안 된다).
                let d = digit.take().unwrap_or(1);
                if u >= last_unit || d == 0 {
                    return None;
                }
                total += d * u;
                last_unit = u;
            } else {
                if digit.is_some() {
                    return None;
                }
                digit = Some(korean_digit(c)?);
            }
        }
        match digit {
            Some(0) => return None,
            Some(d) => total + d,
            None => total,
        }
    } else {
        if chars.len() < 3 && !(single && chars.len() == 1) {
            return None;
        }
        let digits: String = chars
            .iter()
            .map(|&c| korean_digit(c).map(|d| char::from(b'0' + d as u8)))
            .collect::<Option<_>>()?;
        return (digits.parse::<u32>().ok()? <= max).then_some(digits);
    };
    (1..=max).contains(&value).then(|| value.to_string())
}

/// 영문 동 이름을 소리 나는 대로 적은 것(`에이동`, `비동`, `씨동`, `디동`).
fn spoken_letter(s: &str) -> Option<char> {
    Some(match s {
        "에이" => 'A',
        "비" => 'B',
        "씨" => 'C',
        "디" => 'D',
        _ => return None,
    })
}

/// 빌라 등에서 `A동`↔`가동`, `B동`↔`나동` 혼용 비교용 정규화 키.
fn canonical_dong_token(dong: &str) -> String {
    const KO_ORDER: [char; 14] = [
        '가', '나', '다', '라', '마', '바', '사', '아', '자', '차', '카', '타', '파', '하',
    ];
    let mut chars = dong.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if let Some(pos) = KO_ORDER.iter().position(|&k| k == c) {
            return format!("#{}", pos + 1);
        }
        let up = c.to_ascii_uppercase();
        if ('A'..='N').contains(&up) {
            return format!("#{}", (up as u8 - b'A') as usize + 1);
        }
    }
    dong.to_ascii_uppercase()
}

/// 공식 줄임 표기 `101-1203`(끝에 `호`·`호실`, 전각 숫자, `2o8-5oo1호` 포함)의 (동, 호).
fn short_form(token: &str) -> Option<(String, String)> {
    let norm = normalize_fullwidth(token);
    let (dong, ho) = norm.split_once('-')?;
    let ho = ho
        .strip_suffix("호실")
        .or_else(|| ho.strip_suffix('호'))
        .unwrap_or(ho);
    let dong = normalize_quirky_digits(dong)?;
    let ho = normalize_quirky_digits(ho)?;
    Some((dong, ho))
}

/// 단위 없이 층이나 호의 번호만 적은 토큰인지 (`104`, `B101`, `1-13`, `C-104`, `지상1`).
fn bare_number(token: &str) -> bool {
    !token.contains(['동', '층', '호', 'F', 'f']) && (ho_like(token) || floor_like(token))
}

fn ho_like(token: &str) -> bool {
    ho_body(token).is_some()
}

fn floor_like(token: &str) -> bool {
    token.ends_with(|c: char| c.is_ascii_digit()) && floor_body(token).is_some()
}

/// 토큰 하나를 동·층·호로 파싱한다. 토큰 전체를 소비하지 못하면 `None`.
fn parse_units(token: &str) -> Option<Vec<Part>> {
    let norm = normalize_fullwidth(token);
    let token = norm.as_ref();
    if let Some((dong, ho)) = short_form(token) {
        return Some(vec![Part::Dong(dong), Part::Ho(ho)]);
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut rest = token;
    while !rest.is_empty() {
        let (at, unit) = rest.char_indices().find(|&(idx, c)| {
            matches!(c, '동' | '층' | '호')
                || (matches!(c, 'F' | 'f')
                    && idx > 0
                    && rest.as_bytes()[..idx]
                        .last()
                        .is_some_and(u8::is_ascii_digit))
        })?;
        let body = &rest[..at];
        let (part, step) = match unit {
            '동' => (Part::Dong(dong_body(body)?), unit.len_utf8()),
            '층' | 'F' | 'f' => (Part::Floor(floor_body(body)?), unit.len_utf8()),
            _ => {
                // `301호실`은 `301호`와 동일하게 읽는다.
                let after = &rest[at + unit.len_utf8()..];
                let extra = if after.starts_with('실') {
                    '실'.len_utf8()
                } else {
                    0
                };
                (Part::Ho(ho_body(body)?), unit.len_utf8() + extra)
            }
        };
        // 한 토큰에 같은 단위(동/층/호)가 중복되면 파싱하지 않는다.
        if parts
            .iter()
            .any(|p| std::mem::discriminant(p) == std::mem::discriminant(&part))
        {
            return None;
        }
        parts.push(part);
        rest = &rest[at + step..];
    }
    (!parts.is_empty()).then_some(parts)
}

/// 동 이름으로 쓰는 건물 부분 이름(`상가동`, `주건축물제1동`). 주소DB의 법정동·행정동 이름과 섞이지 않게
/// 정해 둔 말만 받는다.
const BUILDING_PARTS: [&str; 18] = [
    "상가",
    "종합상가",
    "단지내상가",
    "주상가",
    "판매시설",
    "근린생활시설",
    "근생",
    "생활편익시설",
    "업무시설",
    "주건축물",
    "주건물",
    "부속건축물",
    "본관",
    "별관",
    "신관",
    "쇼핑몰",
    "백화점",
    "클럽하우스",
];

/// 동번호: 숫자, 로마자 한 글자, 한글 한 글자 (`101`, `A`, `가`). 앞의 `제`는 뗀다(`제1동`).
/// 건물 부분 이름 뒤에 번호를 붙인 것(`상가1`, `상가A`, `근린생활시설-1`, `주건축물제1`, `주2`)과
/// 배송지 변화구(`2.0.8`, `2o8`, 소문자 `a`)도 정규화해 받는다.
fn dong_body(body: &str) -> Option<String> {
    let norm = normalize_fullwidth(body);
    let body = norm.as_ref();
    let plain = |s: &str| -> Option<String> {
        if let Some(digits) = normalize_quirky_digits(s) {
            return Some(digits);
        }
        // `이백팔동`. 천 단위(`삼천동`, `구천동`)는 실제 법정동 이름이 많아 받지 않는다.
        if let Some(digits) = korean_number(s, false, 999) {
            return Some(digits);
        }
        if let Some(letter) = spoken_letter(s) {
            return Some(letter.to_string());
        }
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_uppercase().to_string()),
            (Some(c), None) if ('가'..='힣').contains(&c) => Some(c.to_string()),
            _ => None,
        }
    };
    if let Some(p) = plain(body) {
        return Some(p);
    }
    if let Some(number) = body.strip_prefix('제').and_then(plain) {
        return Some(number);
    }
    // 건물 부분 이름 + 번호
    let named = body.strip_prefix('제').unwrap_or(body);
    let suffix = BUILDING_PARTS
        .iter()
        .filter_map(|w| named.strip_prefix(w))
        .chain(named.strip_prefix('주').filter(|n| is_digits(n)))
        .min_by_key(|s| s.len())?;
    let suffix = suffix.strip_prefix('제').unwrap_or(suffix);
    let suffix = suffix.strip_prefix('-').unwrap_or(suffix);
    let alpha = suffix.len() == 1 && suffix.bytes().all(|b| b.is_ascii_alphabetic());
    if suffix.is_empty() || is_digits(suffix) {
        return Some(body.to_owned());
    }
    if alpha {
        let prefix_len = body.len() - suffix.len();
        return Some(format!(
            "{}{}",
            &body[..prefix_len],
            suffix.to_ascii_uppercase()
        ));
    }
    None
}

/// 층수: `3`, `지상3`, `지하1`, `지1`, `B1` (지하는 음수). 앞의 `제`는 뗀다(`제2층`).
/// 층수 없이 지하층만 적은 `지층`·`지하층`은 지하 1층으로 본다.
fn floor_body(body: &str) -> Option<i32> {
    let norm = normalize_fullwidth(body);
    let body = norm.strip_prefix('제').unwrap_or(norm.as_ref());
    if body == "지하" || body == "지" {
        return Some(-1);
    }
    let (sign, digits) = if let Some(d) = body.strip_prefix("지하") {
        (-1, d)
    } else if let Some(d) = body.strip_prefix("지상") {
        (1, d)
    } else if let Some(d) = body.strip_prefix('지') {
        (-1, d)
    } else if let Some(d) = body.strip_prefix(['B', 'b']) {
        (-1, d)
    } else {
        (1, body)
    };
    // `삼층`, `십오층`처럼 한글로 읽어 적은 층수도 받는다.
    let korean = (!is_digits(digits))
        .then(|| korean_number(digits, true, 200))
        .flatten();
    let digits = korean.as_deref().unwrap_or(digits);
    if !is_digits(digits) {
        return None;
    }
    let n: i32 = digits.parse().ok()?;
    (n > 0).then_some(sign * n)
}

/// 호수: 숫자, 앞에 로마자 한 글자를 붙인 것, 하이픈으로 이은 것
/// (`1203`, `B101`, `114-2`, `B-141`, `B126-1`) 및 변화구(`5.1.0.1`, `5oo1`, `b101`).
/// 앞의 `제`는 뗀다(`제1호`).
fn ho_body(body: &str) -> Option<String> {
    let norm = normalize_fullwidth(body);
    let body = norm.strip_prefix('제').unwrap_or(norm.as_ref());
    if let Some(digits) = normalize_quirky_digits(body) {
        return Some(digits);
    }
    // `오천백일호`, `일공일호`
    if let Some(digits) = korean_number(body, false, 9999) {
        return Some(digits);
    }
    if let Some(first) = body.chars().next().filter(|c| c.is_ascii_alphabetic()) {
        let rest = &body[first.len_utf8()..];
        let (has_dash, num_part) = match rest.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, rest),
        };
        if !num_part.is_empty() && num_part.split('-').all(is_digits) {
            let up = first.to_ascii_uppercase();
            return Some(if has_dash {
                format!("{up}-{num_part}")
            } else {
                format!("{up}{num_part}")
            });
        }
        return None;
    }
    body.split('-').all(is_digits).then(|| body.to_owned())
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
        let d = split_plain("1203 101동 상가 3층");
        assert_eq!(d.text(), "101동 3층");
        assert_eq!(d.other, ["1203", "상가"]);
        // 법정동·행정동처럼 보이는 이름은 동번호가 아니다.
        assert_eq!(split_plain("역삼1동").other, ["역삼1동"]);
        assert_eq!(split_plain("가나동").other, ["가나동"]);
        // 한 토큰에 같은 단위가 중복되면 파싱하지 않는다.
        assert_eq!(split_plain("1동2동").other, ["1동2동"]);
        assert_eq!(split_plain("0층").other, ["0층"]);
        assert!(split_plain("").is_empty());
    }

    #[test]
    fn hyphenated_ho_after_dong_or_floor() {
        // 동·층 뒤의 하이픈 번호는 동·호 줄임 표기가 아니라 호수다.
        assert_eq!(split_plain("1층 114-2호").text(), "1층 114-2호");
        assert_eq!(split_plain("6층 991-002호").text(), "6층 991-002호");
        assert_eq!(split_plain("203동 1층 2-112호").text(), "203동 1층 2-112호");
        assert_eq!(split_plain("2동 102-2호").text(), "2동 102-2호");
        assert_eq!(split_plain("1층114-2호").text(), "1층 114-2호");
        // 로마자를 붙인 하이픈 호수
        assert_eq!(split_plain("1층 B-141호").ho.as_deref(), Some("B-141"));
        assert_eq!(split_plain("B126-1호").ho.as_deref(), Some("B126-1"));
        // 동·층이 앞에 없으면 공식 줄임 표기다.
        assert_eq!(split_plain("101-1203").text(), "101동 1203호");
    }

    #[test]
    fn above_ground_and_basement_words() {
        for (input, text) in [
            ("지상2층", "2층"),
            ("지상 1층", "1층"),
            ("제2층", "2층"),
            ("지1층", "지하1층"),
            ("제지1층", "지하1층"),
            ("지층", "지하1층"),
            ("지하층", "지하1층"),
            ("지하 2 층", "지하2층"),
            ("B1", "지하1층"),
            ("B1 101호", "지하1층 101호"),
            ("1 층", "1층"),
            ("102 호", "102호"),
            ("108 동", "108동"),
            ("제1호", "1호"),
        ] {
            let d = split_plain(input);
            assert_eq!(d.text(), text, "{input}");
            assert!(d.other.is_empty(), "{input}: {:?}", d.other);
        }
        // 두 자리 `B01`은 대개 호수라 층으로 읽지 않는다.
        assert_eq!(split_plain("B01").other, ["B01"]);
    }

    #[test]
    fn several_floors_or_rooms_are_kept_as_written() {
        for (input, text, other) in [
            ("104 105호", "", &["104", "105호"][..]),
            ("3층 306 307호", "3층", &["306", "307호"]),
            ("1 2층", "", &["1", "2층"]),
            ("지상1 2층", "", &["지상1", "2층"]),
            ("102호 103호", "", &["102호", "103호"]),
            ("1층 102 호 103호", "1층", &["102", "호", "103호"]),
            ("3층 4층", "", &["3층", "4층"]),
            ("1층 1-7 1-13 1-14호", "1층", &["1-7", "1-13", "1-14호"]),
            ("지하1층 B101 B102호", "지하1층", &["B101", "B102호"]),
            ("1~3층", "", &["1~3층"]),
            ("1-2층", "", &["1-2층"]),
            ("지하1층 B105~106호", "지하1층", &["B105~106호"]),
        ] {
            let d = split_plain(input);
            assert_eq!(d.text(), text, "{input}");
            assert_eq!(d.other, other, "{input}");
        }
    }

    #[test]
    fn building_part_dong_names() {
        for (input, text) in [
            ("상가동 1층", "상가동 1층"),
            ("상가 동", "상가동"),
            ("상가1동", "상가1동"),
            ("상가A동", "상가A동"),
            ("판매시설동", "판매시설동"),
            ("근린생활시설-1동", "근린생활시설-1동"),
            ("주건축물제1동 2층", "주건축물제1동 2층"),
            ("주2동", "주2동"),
            ("제1동", "1동"),
        ] {
            let d = split_plain(input);
            assert_eq!(d.text(), text, "{input}");
            assert!(d.other.is_empty(), "{input}: {:?}", d.other);
        }
        // 정해 둔 건물 부분 이름이 아니면 동번호로 읽지 않는다.
        assert_eq!(split_plain("주차동").other, ["주차동"]);
        // 후보의 법정동명이면 참고항목이다.
        let names = KnownNames {
            references: vec!["신관동"],
            ..KnownNames::default()
        };
        let d = split(&["신관동", "2층"], &names);
        assert_eq!(d.reference.as_deref(), Some("신관동"));
        assert_eq!(d.text(), "2층");
    }

    #[test]
    fn region_names_written_after_the_number_are_not_detail() {
        let names = KnownNames {
            regions: vec![("가상특별시", "가상구")],
            ..KnownNames::default()
        };
        for (tokens, text, dropped) in [
            (&["가상특별시", "가상구"][..], "", 2),
            (&["3층", "가상구"][..], "3층", 1),
            (&["가상구", "101동", "1203호"][..], "101동 1203호", 1),
        ] {
            let (d, regions) = split_with_regions(tokens, &names);
            assert_eq!(d.text(), text, "{tokens:?}");
            assert!(d.other.is_empty(), "{tokens:?}: {:?}", d.other);
            assert_eq!(regions.len(), dropped, "{tokens:?}");
        }
        // 약칭도 후보의 시도면 뺀다.
        let seoul = KnownNames {
            regions: vec![("서울특별시", "종로구")],
            ..KnownNames::default()
        };
        let (d, regions) = split_with_regions(&["서울", "종로구"], &seoul);
        assert!(d.is_empty());
        assert_eq!(regions, ["서울", "종로구"]);
        // 후보와 다른 지역 이름은 그대로 남긴다.
        let (d, regions) = split_with_regions(&["부산", "누리구"], &seoul);
        assert_eq!(d.other, ["부산", "누리구"]);
        assert!(regions.is_empty());
        // 후보가 여럿이면 모든 후보의 지역일 때만 뺀다.
        let two = KnownNames {
            regions: vec![("서울특별시", "종로구"), ("서울특별시", "중구")],
            ..KnownNames::default()
        };
        let (d, _) = split_with_regions(&["서울", "종로구"], &two);
        assert_eq!(d.other, ["종로구"]);
    }

    #[test]
    fn auxiliary_words_after_a_unit() {
        let d = split_plain("1층일부");
        assert_eq!(d.text(), "1층");
        assert_eq!(d.other, ["일부"]);
        let d = split_plain("101호일부호");
        assert_eq!(d.text(), "101호");
        assert_eq!(d.other, ["일부호"]);
        let d = split_plain("지하1층 일부호");
        assert_eq!(d.text(), "지하1층");
        assert_eq!(d.other, ["일부호"]);
    }

    #[test]
    fn building_and_reference_names_come_from_the_candidate() {
        let names = KnownNames {
            buildings: vec!["가상 하이츠"],
            references: vec!["가상동"],
            ..KnownNames::default()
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

    #[test]
    fn real_delivery_detail_variants_are_normalized() {
        for (input, expected) in [
            // 영문 층 표기 및 호실
            ("3F", "3층"),
            ("3f 301호실", "3층 301호"),
            ("B1F 102호", "지하1층 102호"),
            ("3F301호", "3층 301호"),
            // 동·호수 역순 및 하이픈 호수 역순
            ("1002호 102동", "102동 1002호"),
            ("1002호102동", "102동 1002호"),
            ("114-2호 1층", "1층 114-2호"),
            ("114-2호 203동", "203동 114-2호"),
            // 소문자 알파벳 동·호 대문자 정규화
            ("a동 b101호", "A동 B101호"),
            ("상가a동 2F", "상가A동 2층"),
            // 배송지 특이 표기(점 구분, 숫자 0↔알파벳 o 오타, 전각 숫자)
            ("2.0.8동 5.1.0.1호", "208동 5101호"),
            ("2o8동 5oo1호", "208동 5001호"),
            ("2o8-5oo1호", "208동 5001호"),
            ("１０１동 １２０３호", "101동 1203호"),
            ("１０１－１２０３", "101동 1203호"),
        ] {
            let d = split_plain(input);
            assert_eq!(d.text(), expected, "{input}: {d:?}");
            assert!(d.other.is_empty(), "{input}: {:?}", d.other);
        }

        // 순수 알파벳 O동과 소수점 층수(1.5층)는 오해석하지 않는다.
        assert_eq!(split_plain("O동").text(), "O동");
        assert_eq!(split_plain("1.5층").other, ["1.5층"]);

        // 영문·한글 동 혼용 비교 키(`A동` ↔ `가동`, `B동` ↔ `나동`)
        assert_eq!(
            split_plain("A동 201호").canonical_dong_key(),
            split_plain("가동 201호").canonical_dong_key()
        );
        assert_eq!(
            split_plain("b동").canonical_dong_key(),
            split_plain("나동").canonical_dong_key()
        );
        assert_ne!(
            split_plain("A동").canonical_dong_key(),
            split_plain("나동").canonical_dong_key()
        );
    }

    #[test]
    fn korean_numerals_and_spoken_letters() {
        for (input, expected) in [
            ("이백팔동 오천백일호", "208동 5101호"),
            ("백일동 천이백삼호", "101동 1203호"),
            ("십오동 이층", "15동 2층"),
            ("이백일동 일공일호", "201동 101호"),
            ("삼층", "3층"),
            ("지하일층", "지하1층"),
            ("에이동 101호", "A동 101호"),
            ("비동 202호", "B동 202호"),
            ("씨동", "C동"),
        ] {
            let d = split_plain(input);
            assert_eq!(d.text(), expected, "{input}: {d:?}");
            assert!(d.other.is_empty(), "{input}: {:?}", d.other);
        }
        // 동 표기 혼용 비교 키: `에이동` = `A동` = `가동`
        assert_eq!(
            split_plain("에이동").canonical_dong_key(),
            split_plain("가동").canonical_dong_key()
        );
        // 한 글자·두 글자 나열과 천 단위 동은 이름일 수 있어 숫자로 바꾸지 않는다.
        assert_eq!(split_plain("이동").text(), "이동");
        assert_eq!(split_plain("삼천동").other, ["삼천동"]);
        assert_eq!(split_plain("구천동").other, ["구천동"]);
        assert_eq!(split_plain("천호동").other, ["천호동"]);
        assert_eq!(split_plain("사이호").other, ["사이호"]);
        assert_eq!(split_plain("십백동").other, ["십백동"]);
    }

    #[test]
    fn full_text_preserves_unparsed_tail_without_changing_text() {
        let only_other = split_plain("별관 접수처");
        assert_eq!(only_other.text(), "");
        assert_eq!(only_other.other_text(), "별관 접수처");
        assert_eq!(only_other.full_text(), "별관 접수처");
        assert!(only_other.has_unparsed());

        let mixed = split_plain("1층 별관 접수처");
        assert_eq!(mixed.text(), "1층");
        assert_eq!(mixed.other_text(), "별관 접수처");
        assert_eq!(mixed.full_text(), "1층 별관 접수처");
        assert!(mixed.has_unparsed());

        let clean = split_plain("101동 1203호");
        assert_eq!(clean.text(), "101동 1203호");
        assert_eq!(clean.other_text(), "");
        assert_eq!(clean.full_text(), "101동 1203호");
        assert!(!clean.has_unparsed());
    }
}
