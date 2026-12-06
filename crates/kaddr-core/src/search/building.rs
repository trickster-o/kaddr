//! 건물명 기반 후보 좁히기와 지역 + 건물명 단독 조회.

use crate::db::{AddressDb, AddressEntry};
use crate::detail::{MAX_NAME_TOKENS, is_unit, same_name};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};

use super::region::{dong_kind, narrow_by_dong};
use super::tokenize::{is_number, parse_level};
use super::{Code, MatchResult, Status, finish, region_order};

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
    ) -> Option<MatchResult<'a>> {
        let mut last = None;
        for (at, len, fallback) in self.name_parts(tokens) {
            let found = self.search_name_at(tokens, at, len, base_explanation);
            let settled = found.as_ref().is_some_and(|r| r.status != Status::NotFound);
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
    ) -> Option<MatchResult<'a>> {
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
        if let Some(dong) = region.dong {
            // 도로명·건물번호가 없으므로 동 이름도 지역 조건으로 쓴다. 맞지 않는 후보는 뺀다.
            found.retain(|e| {
                dong_kind(e, dong).is_some() || region.dong_sigungus.contains(&e.sigungu())
            });
            if found.is_empty() {
                explanation.push(format!("동 이름: {dong}"));
            }
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        found.sort_by(region_order);
        region.explain_old_sigungu(&found, &mut explanation);
        Some(finish(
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
        ))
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

/// 건물번호(또는 지번) 뒤나 괄호 안에 후보의 건물명이 적혀 있으면 그 후보로 좁힌다.
/// `groups`는 따로 맞춰 볼 토큰 묶음이다. 왼쪽부터, 같은 위치에서는 긴 것부터 맞춰 보고 처음 맞은 이름만 쓴다.
/// 맞는 후보가 없거나 모든 후보가 같은 이름이면 그대로 둔다.
pub(super) fn narrow_by_building_name<'a, T>(
    found: &mut Vec<T>,
    entry: impl Fn(&T) -> AddressEntry<'a>,
    groups: &[&[&str]],
    explanation: &mut Vec<String>,
) {
    if found.len() < 2 {
        return;
    }
    for words in groups {
        for at in 0..words.len() {
            for len in (1..=(words.len() - at).min(MAX_NAME_TOKENS)).rev() {
                let part = &words[at..at + len];
                let named = |item: &T| entry(item).building_names().any(|n| same_name(part, n));
                let kept = found.iter().filter(|item| named(item)).count();
                if kept == 0 {
                    continue;
                }
                if kept < found.len() {
                    explanation.push(format!(
                        "건물명으로 좁힘: {} ({}곳 → {kept}곳)",
                        part.join(" "),
                        found.len()
                    ));
                    found.retain(|item| named(item));
                }
                return;
            }
        }
    }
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
