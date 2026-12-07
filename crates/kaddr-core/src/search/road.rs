//! 도로명 + 건물번호 기반 주소 조회.

use crate::db::{AddressDb, AddressEntry};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};
use crate::model::{BuildingLevel, EmdKind};

use super::building::{NameGuard, mentions_name, narrow_by_building_name};
use super::confidence::SearchSignals;
use super::region::{Region, narrow_by_dong};
use super::tokenize::{
    is_road_suffix, parse_building_number, parse_level, spaced_road_len, strip_beonji,
};
use super::{Code, Draft, region_order};

/// 도로명과 건물번호의 위치.
pub(super) struct RoadPart<'t> {
    pub at: usize,
    pub road: &'t str,
    pub level: BuildingLevel,
    pub main_no: u32,
    pub sub_no: u32,
    /// 건물번호 뒤에 `번지`를 붙여 썼는지
    pub beonji: bool,
    /// 건물번호 다음 토큰의 위치
    pub next: usize,
    /// 도로명이 동·리 이름(법정동·법정리·행정동)이기도 한지
    pub also_place: bool,
}

impl AddressDb {
    /// 도로명 다음에 건물번호가 오는 첫 위치를 찾는다.
    pub(super) fn find_road_part<'t>(&self, tokens: &[&'t str]) -> Option<RoadPart<'t>> {
        (0..tokens.len()).find_map(|at| self.road_part_at(tokens, at, tokens[at]))
    }

    /// 띄어 쓴 도로명(`세종대로 23길`)을 이어 붙인 주소DB의 도로명과 이어 붙인 토큰 수.
    pub(super) fn spaced_road(&self, tokens: &[&str]) -> Option<(&str, usize)> {
        let len = spaced_road_len(tokens)?;
        let sym = self.names.lookup(&tokens[..len].concat())?;
        (self.index().kinds_of(sym) & ROAD != 0).then(|| (self.names.get(sym), len))
    }

    /// `at` 자리를 도로명 `road`로 읽고 그 뒤의 건물번호를 읽는다. `road`가 주소DB의 도로명이 아니면 `None`.
    pub(super) fn road_part_at<'t>(
        &self,
        tokens: &[&'t str],
        at: usize,
        road: &'t str,
    ) -> Option<RoadPart<'t>> {
        let numbered = numbered_after(tokens, at)?;
        // 이름 조회는 뒤에 건물번호가 올 때만 한다. 대부분의 토큰은 건물번호 앞이 아니다.
        let kinds = self.name_kinds(road);
        if kinds & ROAD == 0 {
            return None;
        }
        let also_place = kinds & (PLACE | ADMIN) != 0;
        // `번지`는 지번에 붙이는 말이고, 앞을 0으로 채운 번호(`0062`)는 건물번호 표기가 아니다.
        // 동·리 이름이기도 한 도로명(`세종로`, `남성로`)이면 지번으로 읽게 둔다.
        if (numbered.beonji || numbered.zero_padded) && also_place {
            return None;
        }
        Some(RoadPart {
            at,
            road,
            level: numbered.level,
            main_no: numbered.main_no,
            sub_no: numbered.sub_no,
            beonji: numbered.beonji,
            next: numbered.next,
            also_place,
        })
    }

    /// 적은 지역에서 도로명·건물번호·건물 위치가 맞는 건물. `emd`는 읍면 조건을 맞춰 보는 방법이다.
    fn numbered_on_road(
        &self,
        road: &RoadPart<'_>,
        level: BuildingLevel,
        region: &Region<'_>,
        emd: impl Fn(&AddressEntry<'_>) -> bool,
    ) -> Vec<AddressEntry<'_>> {
        self.on_road(road.road)
            .filter(|e| {
                e.main_no() == road.main_no
                    && e.sub_no() == road.sub_no
                    && e.level() == level
                    && region.matches(e.sido(), e.sigungu())
                    && emd(e)
            })
            .collect()
    }

    pub(super) fn search_road<'a, 'r>(
        &'a self,
        road: &RoadPart<'_>,
        tokens: &'r [&'r str],
        references: &[&str],
        mut explanation: Vec<String>,
    ) -> Draft<'a, 'r> {
        explanation.push(format!("도로명: {}", road.road));
        if road.level != BuildingLevel::Ground {
            explanation.push(format!("건물 위치: {}", road.level.label()));
        }
        explanation.push(format!(
            "건물번호: {}",
            crate::format::building_number(road.main_no, road.sub_no)
        ));
        if road.beonji {
            explanation.push("건물번호 뒤 `번지` 무시 (도로명주소에는 쓰지 않음)".to_owned());
        }
        let region = self.read_region(
            &tokens[..road.at],
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let written_emd = |e: &AddressEntry<'_>| region.emd_matches(e.emd_name(), e.sigungu());
        let mut level = road.level;
        let mut found = self.numbered_on_road(road, level, &region, written_emd);
        // 지하층 가게를 `지하 229`처럼 적은 입력. 그 번호의 지하 건물이 없을 때만 지상 건물로 찾는다.
        // 적은 건물명이 같은 도로의 다른 건물 이름이면 그 번호가 다른 건물을 가리킬 수 있어 찾지 않는다.
        let words = [&tokens[road.next..], references];
        let mut fallback_used = false;
        if found.is_empty() && level == BuildingLevel::Underground {
            let ground = self.numbered_on_road(road, BuildingLevel::Ground, &region, written_emd);
            let named_elsewhere = || {
                self.on_road(road.road).any(|e| {
                    region.matches(e.sido(), e.sigungu())
                        && !ground.iter().any(|g| g.cmp_mgmt_no(&e).is_eq())
                        && e.building_names().any(|n| mentions_name(&words, n))
                })
            };
            if !ground.is_empty() && !named_elsewhere() {
                explanation.push("지하 건물번호가 없어 지상 건물로 찾음".to_owned());
                level = BuildingLevel::Ground;
                found = ground;
                fallback_used = true;
            }
        }
        // 읍면 일부가 동으로 나뉜 지역(`평택시 고덕면` → `고덕동`). 시군구를 적었고, 적은 읍면 이름의
        // `읍`·`면`을 `동`으로 바꾼 동에 있을 때만 그 동의 건물로 찾는다.
        if let (true, Some(written), Some(_)) = (found.is_empty(), region.emd, &region.sigungu) {
            let dong = written
                .strip_suffix('읍')
                .or_else(|| written.strip_suffix('면'))
                .filter(|stem| !stem.is_empty())
                .map(|stem| format!("{stem}동"))
                .filter(|dong| self.has_name(dong, PLACE));
            if let Some(dong) = dong {
                let split_off =
                    |e: &AddressEntry<'_>| e.emd_kind() == EmdKind::Dong && e.emd_name() == dong;
                let moved = self.numbered_on_road(road, level, &region, split_off);
                if !moved.is_empty() {
                    explanation.push(format!(
                        "읍면 '{written}'에 없어 같은 시군구의 '{dong}'에서 찾음 (읍면 일부가 동으로 바뀐 지역)"
                    ));
                    found = moved;
                    fallback_used = true;
                }
            }
        }
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        let used_admin = region.dong.is_some_and(|dong| {
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation)
        });
        // 도로명주소에는 관련지번이 없고, 후보는 모두 적은 지역 안에 있다.
        let guard = NameGuard {
            representative: &|_| false,
            in_region: &|_| true,
            same_site: &|a: &AddressEntry<'_>, b: &AddressEntry<'_>| {
                (a.sido(), a.sigungu(), a.emd_name()) == (b.sido(), b.sigungu(), b.emd_name())
            },
        };
        let narrowed_by_name =
            narrow_by_building_name(&mut found, |e| *e, &words, &guard, &mut explanation);
        found.sort_by(region_order);
        region.explain_old_sigungu(&found, &mut explanation);
        let signals = SearchSignals {
            region_depth: region.depth(),
            narrowed_by_name,
            alias_or_admin: region.used_alias(&found) || used_admin || fallback_used,
            ..SearchSignals::default()
        };
        let mut draft = Draft::new(
            found,
            explanation,
            &tokens[road.next..],
            Code::Road,
            || {
                let numbered = self.on_road(road.road).any(|e| {
                    e.main_no() == road.main_no
                        && e.sub_no() == road.sub_no
                        && e.level() == road.level
                });
                if numbered {
                    let reason = "도로명과 건물번호는 있지만 적은 지역에 없습니다";
                    (Code::NotInRegion, reason.to_owned())
                } else {
                    let reason = "도로명은 있지만 그 건물번호가 없습니다";
                    (Code::NoSuchNumber, reason.to_owned())
                }
            },
            |n| format!("같은 도로명·건물번호가 {n}곳에 있습니다"),
        );
        draft.signals = signals;
        draft
    }

    /// 본번만 적은 도로명주소(`○○로 54`)가 없고 시군구 이상 지역이 적혀 있을 때,
    /// 같은 도로·지역에 부번이 붙은 건물(`54-1`, `54-7` 등)이 있으면 `모호` 후보로 제시한다.
    /// 부번 생략 입력을 함부로 확정하지 않도록 후보가 1곳이어도 `force_ambiguous`로 둔다.
    pub(super) fn search_road_sub_numbers<'a, 'r>(
        &'a self,
        road: &RoadPart<'_>,
        tokens: &'r [&'r str],
        base_explanation: &[String],
    ) -> Option<Draft<'a, 'r>> {
        if road.sub_no != 0 || road.beonji {
            return None;
        }
        let region = self.read_region(
            &tokens[..road.at],
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let has_sigungu = region.sigungu.is_some() || region.emd.is_some();
        let single_tier_sido = region
            .areas
            .as_deref()
            .is_some_and(|areas| !areas.is_empty());
        if !has_sigungu && !single_tier_sido {
            return None;
        }
        let mut found: Vec<AddressEntry<'a>> = self
            .on_road(road.road)
            .filter(|e| {
                e.main_no() == road.main_no
                    && e.sub_no() > 0
                    && e.level() == road.level
                    && region.matches(e.sido(), e.sigungu())
                    && region.emd_matches(e.emd_name(), e.sigungu())
                    && (has_sigungu || e.sigungu().is_empty())
            })
            .collect();
        // 부번이 너무 많은 본번(큰 도로의 철거·없는 본번 등)은 검토 잡음이 크므로 5곳 이하일 때만 제시한다.
        const MAX_SUB_NUMBER_CANDIDATES: usize = 5;
        if found.is_empty() || found.len() > MAX_SUB_NUMBER_CANDIDATES {
            return None;
        }
        let mut explanation = base_explanation.to_vec();
        explanation.push(format!("도로명: {}", road.road));
        if road.level != BuildingLevel::Ground {
            explanation.push(format!("건물 위치: {}", road.level.label()));
        }
        explanation.push(format!(
            "건물번호 '{}'가 없어 부번이 붙은 건물을 후보로 찾음",
            road.main_no
        ));
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        let used_admin = region.dong.is_some_and(|dong| {
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation)
        });
        found.sort_by(|a, b| a.sub_no().cmp(&b.sub_no()).then_with(|| region_order(a, b)));
        region.explain_old_sigungu(&found, &mut explanation);
        let n = found.len();
        let mut draft = Draft::new(
            found,
            explanation,
            &tokens[road.next..],
            Code::Road,
            || {
                (
                    Code::NoSuchNumber,
                    "도로명은 있지만 그 건물번호가 없습니다".to_owned(),
                )
            },
            |k| format!("부번이 생략된 것 같아 부번이 붙은 후보 {k}곳을 보여 줍니다"),
        );
        draft.force_ambiguous = true;
        if n == 1 {
            draft.ambiguous_reason =
                Some("부번이 생략된 것 같아 부번이 붙은 후보 1곳을 보여 줍니다".to_owned());
        }
        draft.signals = SearchSignals {
            region_depth: region.depth(),
            alias_or_admin: region.used_alias(&draft.found) || used_admin,
            ..SearchSignals::default()
        };
        Some(draft)
    }
}

/// 토큰 `at` 뒤에 적힌 건물번호. 사이의 `지하`·`지상`과 뒤의 `번지`도 읽는다.
pub(super) struct Numbered {
    pub level: BuildingLevel,
    pub main_no: u32,
    pub sub_no: u32,
    /// 건물번호 뒤에 `번지`를 붙였거나 띄어 썼는지
    pub beonji: bool,
    /// 앞을 0으로 채운 번호인지 (`0062`)
    pub zero_padded: bool,
    /// 건물번호 다음 토큰의 위치
    pub next: usize,
}

pub(super) fn numbered_after(tokens: &[&str], at: usize) -> Option<Numbered> {
    let (level, number_at) = match tokens.get(at + 1).and_then(|t| parse_level(t)) {
        Some(level) => (level, at + 2),
        None => (BuildingLevel::Ground, at + 1),
    };
    let (number, glued) = strip_beonji(tokens.get(number_at)?);
    let (main_no, sub_no) = parse_building_number(number)?;
    // `중성로 32 번길`: 번호가 도로명의 일부다.
    if tokens.get(number_at + 1).is_some_and(|t| is_road_suffix(t)) {
        return None;
    }
    let spaced = !glued && tokens.get(number_at + 1) == Some(&"번지");
    Some(Numbered {
        level,
        main_no,
        sub_no,
        beonji: glued || spaced,
        zero_padded: number.starts_with('0'),
        next: number_at + 1 + usize::from(spaced),
    })
}
