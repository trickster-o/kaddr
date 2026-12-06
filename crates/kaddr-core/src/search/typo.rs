//! 주소DB에 없는 도로명을 오타로 보고 고쳐 읽기.
//!
//! 도로명주소·지번·건물명 어느 것으로도 찾지 못했고, 건물번호 앞의 이름이 주소DB에 없을 때만 쓴다.
//! 우선순위가 높은 쪽에서 후보가 나오면 아래 단계는 보지 않는다.
//!
//! 1. 한 글자에서 초성·중성·종성 가운데 하나만 다름 (`세종대러` → `세종대로`, `백율로` → `백률로`),
//!    또는 숫자 뒤의 `번길`과 `길` (`사직로8번길` → `사직로8길`)
//! 2. 끝 글자가 아닌 한글 음절 하나가 빠지거나 더 들어감 (`세대로` → `세종대로`, `세종대대로` → `세종대로`)
//! 3. 세 글자 이상 도로명의 한 글자에서 자모 둘이 다름 (`세전대로` → `세종대로`). 시군구 이상의 지역이
//!    적혀 있을 때만 고쳐 읽는다.
//!
//! 숫자·영문은 고치지 않는다(`1길`과 `11길`은 다른 도로다). 적은 지역에 그 건물번호가 있는 도로명만 후보로
//! 남긴다. 법정동·법정리·행정동 이름과도 그만큼 가깝고(`남산뢔` → `남산로`·`남산리`) 그 이름으로 읽은 지번이
//! 적은 지역에 있으면 지번주소를 잘못 적었을 수도 있어 고치지 않는다.

use crate::db::AddressDb;
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};

use super::road::numbered_after;
use super::tokenize::{is_road_piece, is_road_suffix};

/// 오타를 고쳐 읽은 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TypoKind {
    /// 한 자모 차이 (`세종대러` → `세종대로`)
    OneJamo,
    /// 숫자 뒤 `번길`·`길` (`사직로8번길` → `사직로8길`)
    GilVariant,
    /// 한글 한 음절 빠짐 (`세대로` → `세종대로`)
    MissingSyllable,
    /// 한글 한 음절 겹침 (`세종대대로` → `세종대로`)
    ExtraSyllable,
    /// 한 글자 안 자모 둘 차이 (`세전대로` → `세종대로`)
    TwoJamo,
}

impl TypoKind {
    /// 설명 줄 끝에 붙일 방식 표시. 한 자모·`번길`/`길` 교정은 빈 문자열이다.
    pub fn note(self) -> &'static str {
        match self {
            TypoKind::OneJamo | TypoKind::GilVariant => "",
            TypoKind::MissingSyllable => " (한 글자 빠짐)",
            TypoKind::ExtraSyllable => " (한 글자 겹침)",
            TypoKind::TwoJamo => " (자모 둘 차이)",
        }
    }
}

/// 적은 이름과 비슷한 이름.
#[derive(Default)]
struct Similar<'a> {
    roads: Vec<(&'a str, TypoKind)>,
    /// 도로명이 아닌 법정동·법정리·행정동 이름
    places: Vec<&'a str>,
}

/// 고쳐 읽을 자리와 그 자리에 들어갈 수 있는 도로명.
pub(super) struct TypoRoads<'a> {
    pub at: usize,
    pub roads: Vec<(&'a str, TypoKind)>,
}

impl AddressDb {
    /// 건물번호 앞의, 주소DB에 없는 이름을 고쳐 읽을 수 있는 도로명. 적은 지역에 그 건물번호가 있는
    /// 도로명만 둔다. 앞에서부터 처음으로 그런 도로명이 있는 자리를 돌려준다.
    pub(super) fn typo_roads<'a>(
        &'a self,
        tokens: &[&str],
        references: &[&str],
    ) -> Option<TypoRoads<'a>> {
        (0..tokens.len()).find_map(|at| self.typo_roads_at(tokens, at, references))
    }

    /// `at` 자리의 주소DB에 없는 이름을 고쳐 읽을 수 있는 도로명.
    pub(super) fn typo_roads_at<'a>(
        &'a self,
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> Option<TypoRoads<'a>> {
        let written = *tokens.get(at)?;
        // 띄어 쓴 도로명의 뒷부분 토큰(`번길`, `23길`, 숫자 뒤의 `가길`)은 도로명 전체가 아니다.
        if is_spaced_road_piece(tokens, at)
            || numbered_after(tokens, at).is_none()
            || self.names.lookup(written).is_some()
        {
            return None;
        }
        // 1단계: 한 자모 차이·`번길`↔`길`. 지번 읽기가 있으면 더 먼 오타로 넘어가지 않는다.
        let one_jamo = self.similar_one_jamo(written);
        if self.has_jibun_reading(&one_jamo.places, tokens, at, references) {
            return None;
        }
        let roads = self.filter_matching_roads(one_jamo.roads, tokens, at, references);
        if !roads.is_empty() {
            return Some(TypoRoads { at, roads });
        }
        // 2단계: 한 음절 빠짐·겹침. 1단계 후보가 없을 때만 본다.
        let syllable_edit = self.similar_syllable_edit(written);
        if self.has_jibun_reading(&syllable_edit.places, tokens, at, references) {
            return None;
        }
        let roads = self.filter_matching_roads(syllable_edit.roads, tokens, at, references);
        if !roads.is_empty() {
            return Some(TypoRoads { at, roads });
        }
        // 3단계: 한 글자 안 자모 둘 차이. 세 글자 이상이고 시군구 이상 지역이 적혀 있을 때만 본다.
        if written.chars().count() <= 2 {
            return None;
        }
        let region = self.read_region(
            &tokens[..at],
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let has_sigungu = region.sigungu.is_some() || region.emd.is_some();
        if !has_sigungu && region.areas.is_none() {
            return None;
        }
        let two_jamo = self.similar_two_jamo(written);
        if self.has_jibun_reading(&two_jamo.places, tokens, at, references) {
            return None;
        }
        let roads: Vec<(&'a str, TypoKind)> = two_jamo
            .roads
            .into_iter()
            .filter(|&(road, _)| {
                self.road_part_at(tokens, at, road).is_some_and(|part| {
                    let draft = self.search_road(&part, tokens, references, Vec::new());
                    !draft.found.is_empty()
                        && (has_sigungu || draft.found.iter().all(|e| e.sigungu().is_empty()))
                })
            })
            .collect();
        (!roads.is_empty()).then_some(TypoRoads { at, roads })
    }

    fn has_jibun_reading(
        &self,
        places: &[&str],
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> bool {
        places.iter().any(|&place| {
            let mut read = tokens.to_vec();
            read[at] = place;
            self.search_jibun(&read, references, &mut Vec::new())
                .is_some_and(|draft| !draft.found.is_empty())
        })
    }

    fn filter_matching_roads<'a>(
        &'a self,
        candidates: Vec<(&'a str, TypoKind)>,
        tokens: &[&str],
        at: usize,
        references: &[&str],
    ) -> Vec<(&'a str, TypoKind)> {
        candidates
            .into_iter()
            .filter(|&(road, _)| {
                self.road_part_at(tokens, at, road).is_some_and(|part| {
                    let draft = self.search_road(&part, tokens, references, Vec::new());
                    !draft.found.is_empty()
                })
            })
            .collect()
    }

    /// 한 자모만 다른 도로명·동·리 이름과 `번길`·`길`만 다른 도로명.
    fn similar_one_jamo(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        for sym in self.typo_index().one_syllable_apart(written) {
            let name = self.names.get(sym);
            if !one_jamo_apart(written, name) {
                continue;
            }
            let kinds = index.kinds_of(sym);
            // 동 이름이기도 한 도로명(`세종로`)은 도로명으로 찾을 때 지번으로도 맞춰 본다.
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::OneJamo));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        let other = gil_variant(written).and_then(|name| self.names.lookup(&name));
        if let Some(sym) = other.filter(|&sym| index.kinds_of(sym) & ROAD != 0) {
            let name = self.names.get(sym);
            if !similar.roads.iter().any(|&(r, _)| r == name) {
                similar.roads.push((name, TypoKind::GilVariant));
            }
        }
        similar
    }

    /// 끝 글자가 아닌 한글 음절 하나가 빠지거나 더 들어간 도로명·동·리 이름.
    fn similar_syllable_edit(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        // 빠짐: 적은 이름의 한글 음절이 2개 이상일 때만 찾는다.
        if hangul_count(written) >= 2 {
            for sym in self.typo_index().one_syllable_longer(written) {
                let name = self.names.get(sym);
                if !one_hangul_deleted(written, name) {
                    continue;
                }
                let kinds = index.kinds_of(sym);
                if kinds & ROAD != 0 {
                    if !similar.roads.iter().any(|&(r, _)| r == name) {
                        similar.roads.push((name, TypoKind::MissingSyllable));
                    }
                } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                    similar.places.push(name);
                }
            }
        }
        // 겹침: 끝 글자가 아닌 한글 음절을 하나 뺀 이름이 주소DB에 있고 한글 2음절 이상일 때.
        let mut shortened = String::with_capacity(written.len());
        for (at, c) in written.char_indices() {
            if syllable(c).is_none() || at + c.len_utf8() == written.len() {
                continue;
            }
            shortened.clear();
            shortened.push_str(&written[..at]);
            shortened.push_str(&written[at + c.len_utf8()..]);
            if hangul_count(&shortened) < 2 {
                continue;
            }
            let Some(sym) = self.names.lookup(&shortened) else {
                continue;
            };
            let name = self.names.get(sym);
            let kinds = index.kinds_of(sym);
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::ExtraSyllable));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        similar
    }

    /// 한 글자 안에서 자모 둘이 다른 도로명·동·리 이름. 두 글자 이하 이름은 제외한다.
    fn similar_two_jamo(&self, written: &str) -> Similar<'_> {
        let index = self.index();
        let mut similar = Similar::default();
        for sym in self.typo_index().one_syllable_apart(written) {
            let name = self.names.get(sym);
            if !two_jamo_apart(written, name) {
                continue;
            }
            let kinds = index.kinds_of(sym);
            if kinds & ROAD != 0 {
                if !similar.roads.iter().any(|&(r, _)| r == name) {
                    similar.roads.push((name, TypoKind::TwoJamo));
                }
            } else if kinds & (PLACE | ADMIN) != 0 && !similar.places.contains(&name) {
                similar.places.push(name);
            }
        }
        similar
    }
}

fn is_spaced_road_piece(tokens: &[&str], at: usize) -> bool {
    let written = tokens[at];
    if matches!(written, "길" | "번길") {
        return true;
    }
    if written.starts_with(|c: char| c.is_ascii_digit()) {
        return is_road_piece(written);
    }
    at > 0 && tokens[at - 1].ends_with(|c: char| c.is_ascii_digit()) && is_road_suffix(written)
}

fn hangul_count(s: &str) -> usize {
    s.chars().filter(|&c| syllable(c).is_some()).count()
}

/// `longer`에서 끝 글자가 아닌 한글 음절 하나를 빼면 `shorter`가 되는지.
fn one_hangul_deleted(shorter: &str, longer: &str) -> bool {
    if shorter.len() + 3 != longer.len() {
        return false;
    }
    let (Some(s_last), Some(l_last)) = (shorter.chars().next_back(), longer.chars().next_back())
    else {
        return false;
    };
    if s_last != l_last {
        return false;
    }
    let s_head = &shorter[..shorter.len() - s_last.len_utf8()];
    let l_head = &longer[..longer.len() - l_last.len_utf8()];
    let prefix = s_head
        .char_indices()
        .zip(l_head.char_indices())
        .take_while(|&((_, sc), (_, lc))| sc == lc)
        .last()
        .map_or(0, |((i, c), _)| i + c.len_utf8());
    let Some(skipped) = l_head[prefix..].chars().next() else {
        return false;
    };
    syllable(skipped).is_some() && l_head[prefix + skipped.len_utf8()..] == s_head[prefix..]
}

/// 한 글자에서만 다르고, 그 글자는 둘 다 한글 음절이며 초성·중성·종성 가운데 하나만 다른지.
fn one_jamo_apart(a: &str, b: &str) -> bool {
    jamo_apart(a, b, 1)
}

/// 한 글자에서만 다르고, 그 글자는 둘 다 한글 음절이며 초성·중성·종성 가운데 둘만 다른지.
fn two_jamo_apart(a: &str, b: &str) -> bool {
    jamo_apart(a, b, 2)
}

fn jamo_apart(a: &str, b: &str, diff: usize) -> bool {
    let mut b_chars = b.chars();
    let mut differ = 0;
    for x in a.chars() {
        let Some(y) = b_chars.next() else {
            return false;
        };
        if x == y {
            continue;
        }
        differ += 1;
        let matched = match (syllable(x), syllable(y)) {
            (Some(x), Some(y)) => x.iter().zip(&y).filter(|(p, q)| p != q).count() == diff,
            _ => false,
        };
        if differ > 1 || !matched {
            return false;
        }
    }
    differ == 1 && b_chars.next().is_none()
}

/// 한글 음절의 (초성, 중성, 종성) 번호. 음절이 아니면 `None`.
fn syllable(c: char) -> Option<[u32; 3]> {
    let code = u32::from(c).checked_sub(u32::from('가'))?;
    (code < 11_172).then_some([code / 588, code / 28 % 21, code % 28])
}

/// 숫자 뒤의 `번길`을 `길`로, `길`을 `번길`로 바꾼 이름 (`사직로8번길` ↔ `사직로8길`).
fn gil_variant(name: &str) -> Option<String> {
    let after_digit = |stem: &str| stem.ends_with(|c: char| c.is_ascii_digit());
    if let Some(stem) = name.strip_suffix("번길") {
        return after_digit(stem).then(|| format!("{stem}길"));
    }
    let stem = name.strip_suffix('길')?;
    after_digit(stem).then(|| format!("{stem}번길"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_jamo_apart_allows_a_single_initial_vowel_or_final() {
        assert!(one_jamo_apart("세종대러", "세종대로"));
        assert!(one_jamo_apart("백율로", "백률로"));
        assert!(one_jamo_apart("중아로", "중앙로"));
        assert!(one_jamo_apart("중성로32번갈", "중성로32번길"));
        // 두 자모 이상, 두 글자 이상, 숫자·영문 차이는 고치지 않는다.
        assert!(!one_jamo_apart("세종대러", "세종대"));
        assert!(!one_jamo_apart("역삼둥", "역삼로"));
        assert!(!one_jamo_apart("세종대러", "새종대로"));
        assert!(!one_jamo_apart("가나로1길", "가나로2길"));
        assert!(!one_jamo_apart("가나A로", "가나B로"));
        assert!(!one_jamo_apart("세종로", "세종대로"));
        assert!(!one_jamo_apart("세종대로", "세종대로"));
    }

    #[test]
    fn two_jamo_apart_checks_exactly_two_jamo_in_one_syllable() {
        // 중성·종성 둘 다름 (`전` ↔ `종`), 초성·중성 둘 다름 (`간` ↔ `존` 아님, `산` ↔ `손` 1, `산` ↔ `종` 3)
        assert!(two_jamo_apart("세전대로", "세종대로"));
        assert!(two_jamo_apart("세도대로", "세종대로")); // 초성·종성 (`도` vs `종`: ㄷ↔ㅈ, ∅↔ㅇ)
        assert!(!two_jamo_apart("세너대로", "세종대로")); // 초·중·종 셋 다름
        assert!(!two_jamo_apart("세단대로", "세종대로")); // 셋 다름
        assert!(two_jamo_apart("세당대로", "세종대로")); // 초성·중성 (`당` vs `종`: ㄷ↔ㅈ, ㅏ↔ㅗ, ㅇ=ㅇ)
        // 한 자모 차이, 두 음절 차이, 숫자 차이는 제외한다.
        assert!(!two_jamo_apart("세종대러", "세종대로"));
        assert!(!two_jamo_apart("새종대러", "세종대로"));
        assert!(!two_jamo_apart("가나로1길", "가나로2길"));
        assert!(!two_jamo_apart("세종대로", "세종대로"));
    }

    #[test]
    fn one_hangul_deleted_skips_last_char_and_non_hangul() {
        assert!(one_hangul_deleted("세대로", "세종대로"));
        assert!(one_hangul_deleted("종대로", "세종대로"));
        assert!(one_hangul_deleted("세종로", "세종대로"));
        assert!(one_hangul_deleted("세종대23길", "세종대로23길"));
        assert!(one_hangul_deleted("미로", "미로로"));
        // 마지막 음절 빠짐과 숫자 빠짐은 고치지 않는다.
        assert!(!one_hangul_deleted("세종대", "세종대로"));
        assert!(!one_hangul_deleted("세종대로23", "세종대로23길"));
        assert!(!one_hangul_deleted("가나로1길", "가나로11길"));
        assert!(!one_hangul_deleted("세종대로", "세종대123로"));
        assert!(!one_hangul_deleted("세종대로", "세종대로"));
    }

    #[test]
    fn gil_and_beongil_swap_only_after_a_number() {
        assert_eq!(gil_variant("사직로8번길").as_deref(), Some("사직로8길"));
        assert_eq!(gil_variant("사직로8길").as_deref(), Some("사직로8번길"));
        assert_eq!(gil_variant("가로수길"), None);
        assert_eq!(gil_variant("세종대로"), None);
    }
}
