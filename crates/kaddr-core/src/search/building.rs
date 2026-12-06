//! 건물명 기반 후보 좁히기와 지역 + 건물명 단독 조회.

use crate::db::{AddressDb, AddressEntry};
use crate::detail::{MAX_NAME_TOKENS, is_unit, name_key, same_name};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};

use super::confidence::{ConfidenceKey, SearchSignals};
use super::region::{dong_kind, narrow_by_dong};
use super::tokenize::{is_number, parse_level};
use super::{Code, Draft, MatchResult, Status, region_order};

impl AddressDb {
    /// 도로명·지번 없이 지역과 건물명만 적은 입력을 건물명으로 찾는다.
    /// 건물명으로 읽을 부분이 없거나 그 앞에 지역이 없으면 `None`.
    ///
    /// 건물명으로 읽을 부분은 [`Self::name_parts`] 순서로 맞춰 본다. 지역 이름 등으로 시작하는 부분
    /// (`산동면 게이트볼장`)에서 후보가 없으면 그 낱말을 지역으로 두고 다음 부분을 본다.
    pub(super) fn search_name<'a>(
        &'a self,
        tokens: &[&str],
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> Option<(MatchResult<'a>, Option<ConfidenceKey>)> {
        let mut last = None;
        for (at, len, fallback) in self.name_parts(tokens) {
            let found = self.search_name_at(tokens, at, len, base_explanation, base_signals);
            let settled = found
                .as_ref()
                .is_some_and(|(r, _)| r.status != Status::NotFound);
            if settled || !fallback {
                return found.or(last);
            }
            last = found.or(last);
        }
        last
    }

    /// `tokens[at..at + len]`을 건물명으로, 그 앞을 지역으로 읽어 찾는다. 앞에 지역이 없으면 `None`.
    fn search_name_at<'a>(
        &'a self,
        tokens: &[&str],
        at: usize,
        len: usize,
        base_explanation: &[String],
        base_signals: SearchSignals,
    ) -> Option<(MatchResult<'a>, Option<ConfidenceKey>)> {
        // 앞에 적힌 도로명(건물번호가 없어 도로명으로는 찾지 못했다)은 무시하지 않고 후보 조건으로 쓴다.
        // 지역 이름이기도 하면(`세종로`: 도로명이자 법정동) 지금처럼 지역으로 읽는다.
        let (roads, before): (Vec<&str>, Vec<&str>) = tokens[..at]
            .iter()
            .copied()
            .partition(|t| self.has_name(t, ROAD) && !self.is_region_name(t));
        let region = self.read_region(
            &before,
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        // 건물명은 전국에서 겹치는 경우가 많아 지역 없이는 찾지 않는다.
        if region.areas.is_none()
            && region.sigungu.is_none()
            && region.emd.is_none()
            && region.dong.is_none()
        {
            return None;
        }
        let mut explanation = base_explanation.to_vec();
        let name = &tokens[at..at + len];
        explanation.push(format!(
            "도로명·지번이 없어 건물명으로 찾음: {}",
            name.join(" ")
        ));
        let mut found: Vec<AddressEntry<'_>> = self
            .index()
            .buildings_named(&name.concat())
            .iter()
            .filter_map(|&i| self.entry_at(i))
            .filter(|e| {
                region.matches(e.sido(), e.sigungu())
                    && region.emd_matches(e.emd_name(), e.sigungu())
                    && (roads.is_empty() || roads.contains(&e.road_name()))
            })
            .collect();
        if !roads.is_empty() {
            explanation.push(format!("도로명: {}", roads.join(", ")));
        }
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        let mut used_admin = false;
        if let Some(dong) = region.dong {
            // 도로명·건물번호가 없으므로 동 이름도 지역 조건으로 쓴다. 맞지 않는 후보는 뺀다.
            found.retain(|e| {
                dong_kind(e, dong).is_some() || region.dong_sigungus.contains(&e.sigungu())
            });
            if found.is_empty() {
                explanation.push(format!("동 이름: {dong}"));
            }
            used_admin = narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        found.sort_by(region_order);
        region.explain_old_sigungu(&found, &mut explanation);
        let signals = SearchSignals {
            region_depth: region.depth(),
            alias_or_admin: base_signals.alias_or_admin || region.used_alias(&found) || used_admin,
            split_or_joined: base_signals.split_or_joined,
            ..SearchSignals::default()
        };
        let mut draft = Draft::new(
            found,
            explanation,
            &tokens[at + len..],
            Code::BuildingName,
            // 건물명 색인에 있는 이름만 맞춰 보므로 그 이름의 건물은 어딘가에 있다.
            || {
                let reason = if roads.is_empty() {
                    "건물명은 있지만 적은 지역에 없습니다"
                } else {
                    "건물명은 있지만 적은 지역·도로명에 없습니다"
                };
                (Code::NotInRegion, reason.to_owned())
            },
            |n| format!("같은 건물명이 {n}곳에 있습니다"),
        );
        draft.signals = signals;
        Some(draft.finish_with_key())
    }

    /// 건물명 색인에 있는 부분의 (위치, 토큰 수, 다음 부분으로 넘어갈 수 있는지).
    /// 왼쪽부터, 같은 위치에서는 긴 것부터 늘어놓는다.
    ///
    /// 주소 낱말([`Self::is_address_word`])로만 된 부분은 건물명으로 읽지 않는다. 바로 뒤에 건물번호가
    /// 오는 부분도 건너뛴다. 도로명을 잘못 적은 것일 수 있다 (`세종대러 209`).
    /// 주소 낱말로 시작하지 않는 부분이 나오면 거기서 멈춘다. 그 뒤로는 넘어가지 않는다.
    pub(super) fn name_parts(&self, tokens: &[&str]) -> Vec<(usize, usize, bool)> {
        let index = self.index();
        let address: Vec<bool> = tokens.iter().map(|t| self.is_address_word(t)).collect();
        let numbered = |at: usize| {
            tokens
                .get(at)
                .is_some_and(|t| parse_level(t).is_some() || is_number(t))
        };
        let mut parts = Vec::new();
        let mut key = String::new();
        for at in 0..tokens.len() {
            for len in (1..=(tokens.len() - at).min(MAX_NAME_TOKENS)).rev() {
                if numbered(at + len) || address[at..at + len].iter().all(|&a| a) {
                    continue;
                }
                key.clear();
                tokens[at..at + len].iter().for_each(|t| key.push_str(t));
                if !index.buildings_named(&key).is_empty() {
                    parts.push((at, len, address[at]));
                    if !address[at] {
                        return parts;
                    }
                }
            }
        }
        parts
    }

    /// 주소에 쓰는 낱말인지: 지역 이름, 도로명, `지하`·`공중`·`수상`, 번호(`209`, `1번지`), 동·층·호.
    /// 숫자로만 된 건물명(`1번지`, `13-14`)도 실제로 있지만 건물명으로 읽지 않는다.
    fn is_address_word(&self, token: &str) -> bool {
        self.is_region_name(token)
            || self.has_name(token, ROAD)
            || parse_level(token).is_some()
            || is_number(token)
            || is_unit(token)
    }
}

/// `groups`의 어느 묶음에 이름(`name`)이 그대로 적혀 있는지. 띄어 쓴 이름은 이어지는 토큰으로 맞춘다.
pub(super) fn mentions_name(groups: &[&[&str]], name: &str) -> bool {
    groups.iter().any(|words| {
        (0..words.len()).any(|at| {
            (1..=(words.len() - at).min(MAX_NAME_TOKENS))
                .any(|len| same_name(&words[at..at + len], name))
        })
    })
}

/// 건물명이 맞지 않아도 건물명만으로는 뺄 수 없는 후보를 가리는 조건.
pub(super) struct NameGuard<'f, T> {
    /// 적은 지번이 그 건물의 대표지번인지. 도로명으로 찾을 때는 언제나 `false`.
    pub representative: &'f dyn Fn(&T) -> bool,
    /// 건물이 적은 지역(시도·시군구) 안에 있는지. 다른 시군구 건물이 관련지번으로 들어온 후보를 가린다.
    pub in_region: &'f dyn Fn(&T) -> bool,
}

/// 상가·근린생활시설 건물을 가리키는 낱말. 공동주택 단지에서 음식점·상점이 든 건물은 대개 이런 이름이거나
/// 이름이 없어서, 단지 이름만 보고 공동주택 동으로 좁히면 틀린다.
const COMMERCIAL_WORDS: [&str; 4] = ["상가", "상업", "근린", "판매시설"];

/// 건물번호(또는 지번) 뒤나 괄호 안에 후보의 건물명이 적혀 있으면 그 후보로 좁힌다.
/// `groups`는 따로 맞춰 볼 토큰 묶음이다. 왼쪽부터, 같은 위치에서는 긴 것부터 맞춰 보고 처음 맞은 이름만 쓴다.
/// 맞는 후보가 없거나 모든 후보가 같은 이름이면 그대로 둔다.
///
/// 이름이 맞지 않는 후보라도 다음 경우에는 빼지 않고 모두 남긴다 ([`why_kept`]).
/// - 빠질 후보만 적은 지역 안에 있다 (남을 후보는 관련지번으로 들어온 다른 시군구 건물).
/// - 적은 지번을 대표지번으로 쓰는 건물이 이름이 없어 빠진다.
/// - 공동주택만 남고, 빠질 후보 중에 그 단지의 상가일 수 있는 건물이 있다.
pub(super) fn narrow_by_building_name<'a, T>(
    found: &mut Vec<T>,
    entry: impl Fn(&T) -> AddressEntry<'a>,
    groups: &[&[&str]],
    guard: &NameGuard<'_, T>,
    explanation: &mut Vec<String>,
) -> bool {
    if found.len() < 2 {
        return false;
    }
    for (g, words) in groups.iter().enumerate() {
        for at in 0..words.len() {
            for len in (1..=(words.len() - at).min(MAX_NAME_TOKENS)).rev() {
                let part = &words[at..at + len];
                let named = |item: &T| entry(item).building_names().any(|n| same_name(part, n));
                let kept = found.iter().filter(|item| named(item)).count();
                if kept == 0 {
                    continue;
                }
                if kept < found.len() {
                    // 맞춘 이름 밖의 낱말. 상가를 가리키는 말이 있는지 본다.
                    let others = groups.iter().enumerate().flat_map(|(i, w)| {
                        w.iter()
                            .enumerate()
                            .filter(move |&(j, _)| i != g || j < at || j >= at + len)
                            .map(|(_, t)| *t)
                    });
                    let commercial = others
                        .into_iter()
                        .any(|t| COMMERCIAL_WORDS.iter().any(|w| t.contains(w)));
                    let (kept_items, dropped): (Vec<&T>, Vec<&T>) =
                        found.iter().partition(|item| named(item));
                    if let Some(why) =
                        why_kept(&kept_items, &dropped, part, commercial, &entry, guard)
                    {
                        explanation.push(format!(
                            "건물명으로 좁히지 않음: {} ({why})",
                            part.join(" ")
                        ));
                        return false;
                    }
                    explanation.push(format!(
                        "건물명으로 좁힘: {} ({}곳 → {kept}곳)",
                        part.join(" "),
                        found.len()
                    ));
                    found.retain(|item| named(item));
                    return true;
                }
                return false;
            }
        }
    }
    false
}

/// 건물명이 맞지 않은 후보(`dropped`)를 빼면 안 되는 이유. 빼도 되면 `None`.
fn why_kept<'a, T>(
    kept: &[&T],
    dropped: &[&T],
    part: &[&str],
    commercial: bool,
    entry: &impl Fn(&T) -> AddressEntry<'a>,
    guard: &NameGuard<'_, T>,
) -> Option<&'static str> {
    let in_region = |item: &&T| (guard.in_region)(item);
    if dropped.iter().any(in_region) && !kept.iter().any(in_region) {
        return Some("이름이 맞는 건물은 적은 지역 밖에 있습니다");
    }
    let representative = |item: &&T| (guard.representative)(item);
    let unnamed = |item: &&T| entry(item).building_names().next().is_none();
    if dropped.iter().any(|d| representative(d) && unnamed(d)) && !kept.iter().any(representative) {
        return Some("이 지번을 대표지번으로 쓰는 건물에 건물명이 없습니다");
    }
    if kept.iter().all(|k| entry(k).is_apartment()) {
        let key: String = part.concat();
        // 이름에 단지 이름이 들어간 다른 건물(`우성아파트 상가`)은 단지 이름만으로 가를 수 없다.
        let contains_part = |d: &&T| {
            entry(d).building_names().any(|n| {
                let name = name_key(n);
                name.len() > key.len() && name.contains(&key)
            })
        };
        let shop = |d: &&T| !entry(d).is_apartment() && (commercial || contains_part(d));
        if dropped.iter().any(shop) {
            return Some("공동주택 단지 안의 상가 건물일 수 있습니다");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{AddressDb, Code, Status};

    #[test]
    fn missing_region_keeps_base_explanation() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample");
        let db = AddressDb::load_dir(dir).unwrap();
        let r = db.search("가상파크 (가상동)");
        assert_eq!(r.status, Status::NotFound);
        assert_eq!(r.code, Code::MissingRegion);
        assert!(
            r.explanation.iter().any(|s| s == "괄호 안 무시: (가상동)"),
            "{:?}",
            r.explanation
        );
    }
}
