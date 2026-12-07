//! 도로명·지번·건물명 앞에 적힌 지역(시도·시군구·읍면동) 해석과 후보 필터링.

use crate::alias::{Area, is_common_place_alias, sido_alias_readings, sigungu_alias_areas};
use crate::db::{AddressDb, AddressEntry};
use crate::index::{ADMIN, EUP_MYEON, PLACE, SIDO, SIGUNGU};
use crate::model::EmdKind;

use super::confidence::RegionDepth;

/// 도로명·지번·건물명 앞에 적힌 지역.
#[derive(Default)]
pub(super) struct Region<'t> {
    /// 시도 자리에서 정한 지역. `None`이면 제한하지 않는다.
    pub areas: Option<Vec<Area<'t>>>,
    /// 별칭으로 지역을 해석했을 때 입력에 적힌 원래 토큰
    pub area_alias: Option<&'t str>,
    /// 시군구 자리에 적힌 입력 (`종로구`, `수원 팔달구`, `강남`)
    pub sigungu: Option<String>,
    /// 그 입력이 가리키는 시군구명 (`수원` → `수원시 장안구` 등)
    pub sigungus: Vec<&'t str>,
    /// 옛 시군구명일 때 구역을 승계한 현재 시군구
    pub sigungu_also: &'static [Area<'static>],
    /// 도로명 경로에서는 읍면, 지번 경로에서는 법정읍면동
    pub emd: Option<&'t str>,
    /// 도로명 경로에서 읍면이 아닌 법정동·법정리·행정동 이름(후보 필터링 전용)
    pub dong: Option<&'t str>,
    /// `emd`, `dong`이 시군구 약칭이기도 할 때 그 시군구명 (`하동` → `하동군`).
    /// 장소 이름과 시군구 중 어느 쪽으로 읽어도 맞는 후보를 남긴다.
    pub emd_sigungus: Vec<&'t str>,
    pub dong_sigungus: Vec<&'t str>,
    pub unknown: Vec<&'t str>,
    /// 시도 편입으로 시도를 고쳐 읽은 경우(예: `경상북도 군위군` → `대구광역시 군위군`)
    pub transferred_sido: Option<(&'static str, &'static str, &'static str)>,
}

impl<'t> Region<'t> {
    /// 별칭으로 읽은 지역을 넣는다. 앞에서 정한 시도와 겹치면 그 시도 안으로 좁히고,
    /// 겹치지 않으면 뒤에 적은 쪽을 따른다.
    pub fn set_alias(&mut self, reading: &'static [Area<'static>], token: &'t str) {
        let narrowed: Vec<Area<'t>> = match &self.areas {
            Some(before) => reading
                .iter()
                .filter(|a| before.iter().any(|b| b.sido == a.sido))
                .copied()
                .collect(),
            None => Vec::new(),
        };
        self.areas = Some(if narrowed.is_empty() {
            reading.to_vec()
        } else {
            narrowed
        });
        self.area_alias = Some(token);
    }

    pub fn set_sigungu(
        &mut self,
        written: String,
        names: Vec<&'t str>,
        also: &'static [Area<'static>],
    ) {
        self.sigungu = Some(written);
        self.sigungus = names;
        self.sigungu_also = also;
    }

    /// 이미 읽은 시도·시군구가 관용 지명 별칭 구역(`alias_areas`)과 전혀 겹치지 않는지.
    /// 예: `울산광역시 동구 일산 ...`에서 `일산`은 경기도 고양시 별칭과 충돌하므로 무시한다.
    pub fn conflicts_with_alias(&self, alias_areas: &[Area<'_>]) -> bool {
        if let Some(areas) = &self.areas {
            let overlaps = alias_areas.iter().any(|a| {
                areas.iter().any(|r| {
                    r.sido == a.sido
                        && (r.sigungus.is_empty()
                            || a.sigungus.is_empty()
                            || a.sigungus.iter().any(|sg| r.sigungus.contains(sg)))
                })
            });
            if !overlaps {
                return true;
            }
        }
        if self.sigungu.is_some() {
            let sg_overlaps = self
                .sigungus
                .iter()
                .any(|sg| alias_areas.iter().any(|a| a.sigungus.contains(sg)));
            if !sg_overlaps {
                return true;
            }
        }
        false
    }

    /// 읽은 지역을 설명에 남긴다. `has_candidate`는 그 시군구에 후보가 있는지 알려 준다.
    pub fn explain(
        &self,
        emd_label: &str,
        has_candidate: impl Fn(&str) -> bool,
        explanation: &mut Vec<String>,
    ) {
        if let Some(areas) = &self.areas {
            let whole_sido = match areas.as_slice() {
                [a] if a.sigungus.is_empty() => Some(a.sido),
                _ => None,
            };
            let joined = || {
                let names: Vec<String> = areas.iter().map(ToString::to_string).collect();
                names.join(", ")
            };
            explanation.push(match (whole_sido, self.area_alias) {
                (Some(s), Some(alias)) => format!("시도: {s} (입력: {alias})"),
                (Some(s), None) => format!("시도: {s}"),
                (None, Some(alias)) => format!("지역: {} (입력: {alias})", joined()),
                (None, None) => format!("지역: {}", joined()),
            });
        }
        if let Some(s) = &self.sigungu {
            // 여러 시군구를 가리키는 이름이면 후보가 있는 시군구만 적는다 (`남구` → 대구 남구, 포항시 남구).
            // 후보가 없으면 적힌 이름과 같은 시군구명만 적는다.
            let narrowed: Vec<&str>;
            let shown: &[&str] = if self.sigungus.len() <= 1 {
                &self.sigungus
            } else if self.sigungus.iter().any(|&name| has_candidate(name)) {
                narrowed = self
                    .sigungus
                    .iter()
                    .copied()
                    .filter(|&name| has_candidate(name))
                    .collect();
                &narrowed
            } else if self.sigungus.contains(&s.as_str()) {
                narrowed = vec![s.as_str()];
                &narrowed
            } else {
                &self.sigungus
            };
            explanation.push(match shown {
                [] => format!("시군구: {s}"),
                [name] if name == s => format!("시군구: {s}"),
                names => format!("시군구: {} (입력: {s})", names.join(", ")),
            });
        }
        if let Some(s) = self.emd {
            explanation.push(if self.emd_sigungus.is_empty() {
                format!("{emd_label}: {s}")
            } else {
                format!(
                    "{emd_label}: {s} (시군구 약칭으로 읽으면 {})",
                    self.emd_sigungus.join(", ")
                )
            });
        }
        if !self.unknown.is_empty() {
            explanation.push(format!("모르는 부분 무시: {}", self.unknown.join(" ")));
        }
    }

    pub fn matches(&self, sido: &str, sigungu: &str) -> bool {
        self.areas
            .as_ref()
            .is_none_or(|areas| areas.iter().any(|a| a.contains(sido, sigungu)))
            && (self.sigungu.is_none()
                || self.sigungus.contains(&sigungu)
                || self.sigungu_also.iter().any(|a| a.contains(sido, sigungu)))
    }

    /// 읍면동 조건. 그 이름을 시군구 약칭으로도 읽으면 그 시군구의 후보도 맞는다.
    pub fn emd_matches(&self, emd: &str, sigungu: &str) -> bool {
        self.emd
            .is_none_or(|s| emd == s || self.emd_sigungus.contains(&sigungu))
    }

    /// 입력에 적힌 지역의 깊이(신뢰도 신호용).
    pub fn depth(&self) -> RegionDepth {
        if self.emd.is_some() || self.dong.is_some() {
            RegionDepth::Emd
        } else if self.sigungu.is_some() {
            RegionDepth::Sigungu
        } else if self.areas.is_some() {
            RegionDepth::Sido
        } else {
            RegionDepth::None
        }
    }

    /// 시도·시군구 약칭이나 옛 명칭을 통해 읽었는지(신뢰도 신호용).
    pub fn used_alias(&self, found: &[AddressEntry<'_>]) -> bool {
        if self.area_alias.is_some()
            || self.transferred_sido.is_some()
            || !self.emd_sigungus.is_empty()
            || !self.dong_sigungus.is_empty()
        {
            return true;
        }
        if let Some(written) = self.sigungu.as_deref() {
            if self.sigungus.len() > 1
                || self.sigungus.first().copied() != Some(written)
                || found.iter().any(|e| e.sigungu() != written)
            {
                return true;
            }
        }
        false
    }

    /// 옛 시군구명이나 편입된 행정구역으로 찾은 후보가 있으면 설명에 남긴다.
    pub fn explain_old_sigungu(&self, found: &[AddressEntry<'_>], explanation: &mut Vec<String>) {
        if let Some((from_sido, to_sido, sigungu)) = self.transferred_sido {
            if found
                .iter()
                .any(|e| e.sido() == to_sido && e.sigungu() == sigungu)
            {
                explanation.push(format!(
                    "행정구역 변경으로 봄: {from_sido} {sigungu} → {to_sido} {sigungu}"
                ));
            }
        }
        let Some(name) = self.sigungu.as_deref() else {
            return;
        };
        let via_alias = collect_matched_alias_areas(self.sigungu_also, |area| {
            found
                .iter()
                .any(|e| e.sigungu() != name && area.contains(e.sido(), e.sigungu()))
        });
        if !via_alias.is_empty() {
            let label = if is_common_place_alias(name) {
                "관용 지명으로 봄"
            } else {
                "옛 시군구명으로 봄"
            };
            explanation.push(format!("{label}: {name} → {}", via_alias.join(", ")));
        }
    }
}

fn collect_matched_alias_areas(
    sigungu_also: &[Area<'_>],
    has_match: impl Fn(&Area<'_>) -> bool,
) -> Vec<String> {
    sigungu_also
        .iter()
        .filter(|a| has_match(a))
        .map(ToString::to_string)
        .collect()
}

impl AddressDb {
    /// 앞부분 토큰에서 시도·시군구·읍면동을 해석한다. `is_emd`에 맞는 토큰은 `emd`(지역 조건),
    /// `is_dong`에 맞는 토큰은 `dong`(후보 필터링 전용)에 넣는다.
    ///
    /// 시군구명이 아니어도 시군구를 가리키는 이름(`수원시`, `팔달구`, `강남`)은 시군구로 읽는다. 다만 장소
    /// 이름이기도 하면(`하동`: 하동군이자 수원 하동) 장소 자리에 두고 시군구로도 읽는다.
    pub(super) fn read_region<'t>(
        &'t self,
        before: &[&'t str],
        is_emd: impl Fn(&str) -> bool,
        is_dong: impl Fn(&str) -> bool,
    ) -> Region<'t> {
        let mut region = Region::default();
        let mut i = 0;
        while i < before.len() {
            if let Some(&next) = before.get(i + 1) {
                // `화성시 만세구`, `수원 팔달구`: 두 토큰이 함께 가리키는 시군구.
                // 뒤 토큰이 장소 이름이면 (`고양 일산동`) 장소로 읽는다.
                let both = self.sigungus_of_pair(before[i], next);
                if !both.is_empty() && !is_emd(next) && !is_dong(next) {
                    region.set_sigungu(format!("{} {next}", before[i]), both, &[]);
                    i += 2;
                    continue;
                }
            }
            let token = before[i];
            let mut sigungu_also = sigungu_alias_areas(token);
            if !sigungu_also.is_empty()
                && is_common_place_alias(token)
                && region.conflicts_with_alias(sigungu_also)
            {
                sigungu_also = &[];
            }
            if self.has_name(token, SIDO) {
                region.areas = Some(vec![Area::whole(token)]);
                region.area_alias = None;
            } else if self.has_name(token, SIGUNGU) || !sigungu_also.is_empty() {
                region.set_sigungu(token.to_owned(), self.sigungus_named(token), sigungu_also);
            } else if is_emd(token) {
                region.emd = Some(token);
                region.emd_sigungus = self.sigungus_named(token);
            } else if is_dong(token) {
                region.dong = Some(token);
                region.dong_sigungus = self.sigungus_named(token);
            } else if let Some(reading) = self.alias_reading(token) {
                region.set_alias(reading, token);
            } else {
                match self.sigungus_named(token) {
                    named if named.is_empty() => region.unknown.push(token),
                    named => region.set_sigungu(token.to_owned(), named, &[]),
                }
            }
            i += 1;
        }
        // 경상북도 군위군 → 대구광역시 군위군 (2023-07-01 편입). 적재된 DB에 대구광역시 군위군이
        // 있고 경상북도 군위군이 없을 때만 전환한다.
        if region.sigungus.contains(&"군위군")
            && region
                .areas
                .as_deref()
                .is_some_and(|areas| areas == [Area::whole("경상북도")])
            && self.has_sido_sigungu("대구광역시", "군위군")
            && !self.has_sido_sigungu("경상북도", "군위군")
        {
            region.areas = Some(vec![Area::whole("대구광역시")]);
            region.transferred_sido = Some(("경상북도", "대구광역시", "군위군"));
        }
        region
    }

    fn has_sido_sigungu(&self, sido: &str, sigungu: &str) -> bool {
        let (Some(sido_sym), Some(sg_sym)) = (self.names.lookup(sido), self.names.lookup(sigungu))
        else {
            return false;
        };
        self.roads
            .iter()
            .any(|r| r.sido == sido_sym && r.sigungu == sg_sym)
    }

    /// `name`이 가리키는 시군구명 (이름순). 시군구를 가리키는 이름이 아니면 비어 있다.
    fn sigungus_named(&self, name: &str) -> Vec<&str> {
        let syms = self.index().sigungus_named(name);
        syms.iter().map(|&sym| self.names.get(sym)).collect()
    }

    /// 두 토큰이 함께 가리키는, 일반구가 있는 시의 시군구명 (`수원`과 `팔달구` → `수원시 팔달구`).
    /// `제주 제주시`처럼 공백 없는 시군구명은 두 토큰을 따로 읽는다.
    pub(super) fn sigungus_of_pair(&self, first: &str, second: &str) -> Vec<&str> {
        let index = self.index();
        let second = index.sigungus_named(second);
        if second.is_empty() {
            return Vec::new();
        }
        let first = index.sigungus_named(first);
        first
            .iter()
            .filter(|sym| second.contains(sym))
            .map(|&sym| self.names.get(sym))
            .filter(|name| name.contains(' '))
            .collect()
    }

    /// 붙여 쓴 토큰에서 떼어 낼 수 있는 지역 이름인지.
    pub(super) fn is_region_name(&self, piece: &str) -> bool {
        self.has_name(piece, SIDO | SIGUNGU | EUP_MYEON | PLACE | ADMIN)
            || self.alias_reading(piece).is_some()
            || !sigungu_alias_areas(piece).is_empty()
            || !self.index().sigungus_named(piece).is_empty()
    }

    /// 시도·시군구 이름(약칭 포함)인지. 읍면동·법정동 이름은 넣지 않는다.
    pub(super) fn is_upper_region_name(&self, piece: &str) -> bool {
        self.has_name(piece, SIDO | SIGUNGU)
            || self.alias_reading(piece).is_some()
            || !sigungu_alias_areas(piece).is_empty()
            || !self.index().sigungus_named(piece).is_empty()
    }

    /// 시도 별칭 해석 목록 중 적재된 주소DB에 시도가 모두 존재하는 첫 항목을 반환한다.
    fn alias_reading(&self, token: &str) -> Option<&'static [Area<'static>]> {
        sido_alias_readings(token)
            .iter()
            .copied()
            .find(|reading| reading.iter().all(|a| self.has_name(a.sido, SIDO)))
    }
}

/// 도로명 앞에 적힌 동 이름으로 후보를 필터링한다. 맞는 후보가 없으면 무시한다.
/// `sigungus`는 그 이름을 시군구 약칭으로 읽었을 때의 시군구명이다.
/// 행정동이나 시군구 약칭으로 맞은 후보가 있으면 `true`를 돌려준다.
pub(super) fn narrow_by_dong(
    found: &mut Vec<AddressEntry<'_>>,
    dong: &str,
    sigungus: &[&str],
    explanation: &mut Vec<String>,
) -> bool {
    if found.is_empty() {
        return false;
    }
    let kept: Vec<(AddressEntry<'_>, &str)> = found
        .iter()
        .filter_map(|e| {
            let kind = dong_kind(e, dong)
                .or_else(|| sigungus.contains(&e.sigungu()).then_some("시군구"))?;
            Some((*e, kind))
        })
        .collect();
    if kept.is_empty() {
        explanation.push(format!("후보와 맞지 않아 무시한 동 이름: {dong}"));
        return false;
    }
    let mut kinds: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for &(e, kind) in &kept {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
        let name = match kind {
            "행정동" => e.emd_name(),
            "시군구" => e.sigungu(),
            _ => continue,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    explanation.push(match kinds.as_slice() {
        ["행정동"] => format!("행정동: {dong} → 법정동 {}", names.join(", ")),
        ["시군구"] => format!("시군구: {} (입력: {dong})", names.join(", ")),
        _ => format!("{}: {dong}", kinds.join("·")),
    });
    let used_admin_or_alias = kinds.contains(&"행정동") || kinds.contains(&"시군구");
    *found = kept.into_iter().map(|(e, _)| e).collect();
    used_admin_or_alias
}

/// `dong`이 후보의 법정리·법정동·행정동 중 어느 이름인지. 법정 이름을 먼저 본다.
pub(super) fn dong_kind(e: &AddressEntry<'_>, dong: &str) -> Option<&'static str> {
    if e.jibuns().any(|j| j.legal_ri == dong) {
        Some("법정리")
    } else if (e.emd_kind() == EmdKind::Dong && e.emd_name() == dong)
        || e.jibuns()
            .any(|j| j.legal_ri.is_empty() && j.legal_emd == dong)
    {
        Some("법정동")
    } else if e.admin_dong_name() == dong {
        Some("행정동")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_sigungu_explanation_checks_every_alias_area() {
        let areas = [
            Area::part("인천광역시", &["제물포구"]),
            Area::part("경기도", &["새시군구"]),
        ];
        let candidates = [("인천광역시", "제물포구"), ("경기도", "새시군구")];
        let matched = collect_matched_alias_areas(&areas, |area| {
            candidates
                .iter()
                .any(|&(sido, sigungu)| sigungu != "중구" && area.contains(sido, sigungu))
        });
        assert_eq!(matched, ["인천광역시 제물포구", "경기도 새시군구"]);
    }
}
