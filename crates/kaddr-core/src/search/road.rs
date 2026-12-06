//! 도로명 + 건물번호 기반 주소 조회.

use crate::db::{AddressDb, AddressEntry};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};
use crate::model::BuildingLevel;

use super::building::{NameGuard, narrow_by_building_name};
use super::region::narrow_by_dong;
use super::tokenize::{parse_building_number, parse_level, strip_beonji};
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
        (0..tokens.len()).find_map(|at| {
            let road = tokens[at];
            let (level, number_at) = match tokens.get(at + 1).and_then(|t| parse_level(t)) {
                Some(level) => (level, at + 2),
                None => (BuildingLevel::Ground, at + 1),
            };
            let (number, glued) = strip_beonji(tokens.get(number_at)?);
            let (main_no, sub_no) = parse_building_number(number)?;
            let spaced = !glued && tokens.get(number_at + 1) == Some(&"번지");
            let beonji = glued || spaced;
            // 이름 조회는 뒤에 건물번호가 올 때만 한다. 대부분의 토큰은 건물번호 앞이 아니다.
            let kinds = self.name_kinds(road);
            if kinds & ROAD == 0 {
                return None;
            }
            let also_place = kinds & (PLACE | ADMIN) != 0;
            // `번지`는 지번에 붙이는 말이고, 앞을 0으로 채운 번호(`0062`)는 건물번호 표기가 아니다.
            // 동·리 이름이기도 한 도로명(`세종로`, `남성로`)이면 지번으로 읽게 둔다.
            if (beonji || number.starts_with('0')) && also_place {
                return None;
            }
            Some(RoadPart {
                at,
                road,
                level,
                main_no,
                sub_no,
                beonji,
                next: number_at + 1 + usize::from(spaced),
                also_place,
            })
        })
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
        let mut found: Vec<AddressEntry<'_>> = self
            .on_road(road.road)
            .filter(|e| {
                e.main_no() == road.main_no
                    && e.sub_no() == road.sub_no
                    && e.level() == road.level
                    && region.matches(e.sido(), e.sigungu())
                    && region.emd_matches(e.emd_name(), e.sigungu())
            })
            .collect();
        region.explain(
            "읍면",
            |name| found.iter().any(|e| e.sigungu() == name),
            &mut explanation,
        );
        if let Some(dong) = region.dong {
            narrow_by_dong(&mut found, dong, &region.dong_sigungus, &mut explanation);
        }
        // 도로명주소에는 관련지번이 없고, 후보는 모두 적은 지역 안에 있다.
        let guard = NameGuard {
            representative: &|_| false,
            in_region: &|_| true,
        };
        narrow_by_building_name(
            &mut found,
            |e| *e,
            &[&tokens[road.next..], references],
            &guard,
            &mut explanation,
        );
        found.sort_by(region_order);
        region.explain_old_sigungu(&found, &mut explanation);
        Draft::new(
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
        )
    }
}
