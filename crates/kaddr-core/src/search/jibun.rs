//! 지번(법정동·법정리·행정동) 기반 주소 조회.

use crate::db::{AddressDb, AddressEntry, JibunRef};
use crate::detail::is_unit;
use crate::index::{ADMIN, PLACE};

use super::building::{NameGuard, narrow_by_building_name};
use super::confidence::SearchSignals;
use super::region::Region;
use super::tokenize::{ho_number, parse_building_number, parse_jibun_list, strip_beonji};
use super::{Code, Draft, narrow_by_postal_code, region_order};

/// 지번 장소와 번호의 위치.
#[derive(Clone, Copy)]
pub(super) struct JibunPart<'t> {
    pub at: usize,
    pub place: &'t str,
    pub mountain: bool,
    pub main_no: u32,
    pub sub_no: u32,
    next: usize,
    /// `77번지 6호`처럼 부번 없는 번지 바로 뒤에 숫자만 있는 호가 오면 그 수. 부번으로도 호수로도 읽을 수 있다.
    ho: Option<u32>,
    /// 지번 여러 개를 한 토큰에 적었으면 그 표기(`217-2.3`). 본번·부번은 그 첫 지번이다.
    list: Option<&'t str>,
}

/// 지번으로 찾은 후보.
struct Found<'a> {
    entry: AddressEntry<'a>,
    /// 행정동으로 읽은 후보인지
    by_admin: bool,
    /// 적은 지번이 이 건물의 대표지번인지
    representative: bool,
    /// 맞은 지번의 법정동·법정리 키(시도, 시군구, 법정읍면동, 법정리).
    /// 건물명 좁히기에서 같은 법정동·리의 상가·무명 건물만 보호할 때 쓴다.
    site: (&'a str, &'a str, &'a str, &'a str),
}

impl JibunPart<'_> {
    /// `세종로 77-6`, `가상리 산 7` 같은 표기.
    pub fn text(&self) -> String {
        self.to_string()
    }
}

impl std::fmt::Display for JibunPart<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mountain = if self.mountain { "산 " } else { "" };
        write!(f, "{} {mountain}", self.place)?;
        match (self.list, self.sub_no) {
            (Some(list), _) => f.write_str(list),
            (None, 0) => write!(f, "{}", self.main_no),
            (None, sub_no) => write!(f, "{}-{sub_no}", self.main_no),
        }
    }
}

impl<'a> Found<'a> {
    fn new(entry: AddressEntry<'a>, jibun: JibunRef<'a>, by_admin: bool) -> Self {
        Found {
            entry,
            by_admin,
            representative: jibun.is_representative,
            site: (jibun.sido, jibun.sigungu, jibun.legal_emd, jibun.legal_ri),
        }
    }
}

impl AddressDb {
    /// 지번주소로 찾는다. 지번으로 읽을 수 없는 입력이면 `None`.
    ///
    /// `77번지 6호`는 호를 부번으로 읽은 지번 77-6과, 77번지의 6호(호수) 중 후보가 있는 쪽을 쓴다.
    /// 둘 다 있으면 두 읽기의 후보를 모두 돌려준다.
    pub(super) fn search_jibun<'a, 'r>(
        &'a self,
        tokens: &'r [&'r str],
        references: &[&str],
        postal_code: Option<&str>,
        explanation: &mut Vec<String>,
    ) -> Option<Draft<'a, 'r>> {
        let written = self.find_jibun_part(tokens)?;
        // find_jibun_part는 주소DB에 있는 장소 이름만 돌려준다.
        let place = self.names.lookup(written.place)?;
        let region = self.read_region(
            &tokens[..written.at],
            |t| self.has_name(t, PLACE),
            |_| false,
        );

        let index = self.index();
        // 법정동(법정리)으로 읽은 후보와 행정동으로 읽은 후보.
        let read = |part: &JibunPart<'_>, region: &Region<'_>| {
            let key = (part.mountain, part.main_no, part.sub_no);
            let legal =
                self.jibun_candidates(index.jibun_hits(self, place, key), false, part, region);
            let mut admin =
                self.jibun_candidates(index.admin_jibun_hits(self, place, key), true, part, region);
            // 한 건물의 지번이 두 법정동에 걸쳐 있으면 두 읽기에서 모두 나온다. 법정동 쪽에 남긴다.
            admin.retain(|(e, _)| !legal.iter().any(|(l, _)| l.cmp_mgmt_no(e).is_eq()));
            (legal, admin)
        };
        // 지번 여러 개(`217-2.3`, `71~73`)는 하나씩 찾아 합친다. 모두 한 건물을 가리킬 때만 확정된다.
        let listed: Vec<JibunPart<'_>> = written
            .list
            .and_then(parse_jibun_list)
            .unwrap_or_default()
            .into_iter()
            .map(|(main_no, sub_no)| JibunPart {
                main_no,
                sub_no,
                ..written
            })
            .collect();
        let parts = if listed.is_empty() {
            std::slice::from_ref(&written)
        } else {
            &listed[..]
        };
        let read_all = |parts: &[JibunPart<'_>], region: &Region<'_>| {
            let (mut legal, mut admin) = read(&parts[0], region);
            for part in &parts[1..] {
                let (more_legal, more_admin) = read(part, region);
                for (e, j) in more_legal.into_iter().chain(more_admin) {
                    let seen = |list: &[(AddressEntry<'_>, JibunRef<'_>)]| {
                        list.iter().any(|(l, _)| l.cmp_mgmt_no(&e).is_eq())
                    };
                    if !seen(&legal) && !seen(&admin) {
                        if j.place() == written.place {
                            legal.push((e, j));
                        } else {
                            admin.push((e, j));
                        }
                    }
                }
            }
            (legal, admin)
        };
        let as_sub = written.ho.map(|ho| JibunPart {
            sub_no: ho,
            next: written.next + 1,
            ho: None,
            ..written
        });
        let (mut legal, mut admin) = read_all(parts, &region);
        let mut jibun = written;
        // `Some(true)`: 호를 부번으로도 호수로도 읽었다. `Some(false)`: 부번으로만 읽었다.
        let mut ho_reading = None;
        if let Some(as_sub) = as_sub {
            let (sub_legal, sub_admin) = read(&as_sub, &region);
            if !sub_legal.is_empty() || !sub_admin.is_empty() {
                let both = !legal.is_empty() || !admin.is_empty();
                // 부번으로 읽은 후보를 앞에 둔다. 주소DB 스키마에서 지번부번의 이름이 `호`다.
                let room_legal = std::mem::replace(&mut legal, sub_legal);
                let room_admin = std::mem::replace(&mut admin, sub_admin);
                for (e, j) in room_legal.into_iter().chain(room_admin) {
                    let seen = |list: &[(AddressEntry<'_>, JibunRef<'_>)]| {
                        list.iter().any(|(l, _)| l.cmp_mgmt_no(&e).is_eq())
                    };
                    if !seen(&legal) && !seen(&admin) {
                        if j.place() == jibun.place {
                            legal.push((e, j));
                        } else {
                            admin.push((e, j));
                        }
                    }
                }
                ho_reading = Some(both);
                jibun = as_sub;
            }
        }
        let number = crate::format::building_number(jibun.main_no, jibun.sub_no);
        let mountain = if jibun.mountain { "산 " } else { "" };
        explanation.push(format!("도로명주소로 찾지 못해 지번으로 찾음: {jibun}"));
        if parts.len() > 1 {
            let numbers: Vec<String> = parts
                .iter()
                .map(|p| crate::format::building_number(p.main_no, p.sub_no))
                .collect();
            explanation.push(format!(
                "지번 여러 개로 읽음: {mountain}{}",
                numbers.join(", ")
            ));
        }
        let ho_text = || format!("{mountain}{}번지 {}호", jibun.main_no, jibun.sub_no);
        match ho_reading {
            Some(false) => {
                explanation.push(format!("호를 부번으로 읽음: {} → {number}", ho_text()))
            }
            Some(true) => explanation.push(format!(
                "두 가지로 읽음: {} → 지번 {number}, {}번지의 {}호",
                ho_text(),
                jibun.main_no,
                jibun.sub_no
            )),
            None => {}
        }
        region.explain(
            "법정읍면동",
            |name| legal.iter().chain(&admin).any(|(e, _)| e.sigungu() == name),
            explanation,
        );
        if !admin.is_empty() {
            let mut legal_names: Vec<&str> = Vec::new();
            for (_, j) in &admin {
                if !legal_names.contains(&j.legal_emd) {
                    legal_names.push(j.legal_emd);
                }
            }
            explanation.push(format!(
                "행정동으로{} 읽음: {} → 법정동 {}",
                if legal.is_empty() { "" } else { "도" },
                jibun.place,
                legal_names.join(", ")
            ));
        }
        let used_admin = !admin.is_empty();
        // 법정동(법정리)으로 읽은 후보를 앞에 둔다. 지번주소는 법정동으로 적는 것이 공식 표기다.
        let mut found_by: Vec<Found<'_>> = legal
            .into_iter()
            .map(|(e, j)| Found::new(e, j, false))
            .chain(admin.into_iter().map(|(e, j)| Found::new(e, j, true)))
            .collect();
        let guard = NameGuard {
            representative: &|f: &Found<'_>| f.representative,
            in_region: &|f: &Found<'_>| region.matches(f.entry.sido(), f.entry.sigungu()),
            same_site: &|a: &Found<'_>, b: &Found<'_>| a.site == b.site,
        };
        let narrowed_by_name = narrow_by_building_name(
            &mut found_by,
            |f| f.entry,
            &[&tokens[jibun.next..], references],
            &guard,
            explanation,
        );
        narrow_by_postal_code(&mut found_by, |f| f.entry, postal_code, explanation);
        let both = found_by.iter().any(|f| f.by_admin) && found_by.iter().any(|f| !f.by_admin);
        let mut found: Vec<AddressEntry<'_>> = found_by.into_iter().map(|f| f.entry).collect();
        // 지번 뒤에 이어 적은 지번(`182-25, 782-2`)이 다른 건물만 가리키면 어느 지번의 건물인지 정할 수 없다.
        // 같은 건물의 관련지번이거나 건물이 없는 필지면 확정을 유지한다.
        let mut other_lots = false;
        if let ([first], None, None) = (&found[..], written.list, ho_reading) {
            let first = *first;
            let mut others: Vec<AddressEntry<'_>> = Vec::new();
            for lot in trailing_lots(&tokens[jibun.next..], &jibun) {
                let (legal, admin) = read(&lot, &region);
                let owners: Vec<AddressEntry<'_>> =
                    legal.into_iter().chain(admin).map(|(e, _)| e).collect();
                if owners.is_empty() || owners.iter().any(|e| e.cmp_mgmt_no(&first).is_eq()) {
                    continue;
                }
                explanation.push(format!("뒤에 적은 지번 {lot}은 다른 건물의 지번임"));
                for e in owners {
                    if !others.iter().any(|o| o.cmp_mgmt_no(&e).is_eq()) {
                        others.push(e);
                    }
                }
            }
            other_lots = !others.is_empty();
            found.extend(others);
        }
        // 지번 뒤에 적은 건물명이 같은 읍면동의 다른 건물 이름이면 어느 건물인지 정할 수 없다.
        let mut other_name = false;
        if let [first] = found[..] {
            let others = self.other_buildings_named(&first, &[&tokens[jibun.next..], references]);
            if !others.is_empty() {
                explanation.push(format!(
                    "적은 건물명은 이 지번이 아닌 다른 건물의 이름임 ({}곳)",
                    others.len()
                ));
                found.extend(others);
                other_name = true;
            }
        }
        region.explain_old_sigungu(&found, explanation);
        let signals = SearchSignals {
            region_depth: region.depth(),
            narrowed_by_name,
            dual_reading: ho_reading == Some(true)
                || both
                || parts.len() > 1
                || other_lots
                || other_name,
            alias_or_admin: region.used_alias(&found) || used_admin,
            ..SearchSignals::default()
        };
        let mut draft = Draft::new(
            found,
            std::mem::take(explanation),
            &tokens[jibun.next..],
            Code::Jibun,
            || {
                // 지역 조건 없이 다시 찾아 그 지번이 어딘가에 있는지 본다.
                let anywhere = Region::default();
                let exists = parts.iter().copied().chain(as_sub).any(|part| {
                    let (legal, admin) = read(&part, &anywhere);
                    !legal.is_empty() || !admin.is_empty()
                });
                if exists {
                    let reason = "지번은 있지만 적은 지역에 없습니다";
                    (Code::NotInRegion, reason.to_owned())
                } else {
                    let reason = "동·리 이름은 있지만 그 지번이 없습니다";
                    (Code::NoSuchNumber, reason.to_owned())
                }
            },
            |n| {
                if other_name {
                    format!("적은 건물명이 이 지번의 건물이 아닌 다른 건물을 가리킵니다 ({n}곳)")
                } else if other_lots {
                    format!("이어 적은 지번들이 서로 다른 건물을 가리킵니다 ({n}곳)")
                } else if parts.len() > 1 {
                    format!("적은 지번들에 건물이 {n}개 있습니다")
                } else if ho_reading == Some(true) {
                    format!("호를 부번으로 읽은 건물과 호수로 읽은 건물이 모두 있습니다 ({n}곳)")
                } else if both {
                    format!("법정동으로 읽은 건물과 행정동으로 읽은 건물이 모두 있습니다 ({n}곳)")
                } else {
                    format!("같은 지번에 건물이 {n}개 있습니다")
                }
            },
        );
        draft.signals = signals;
        Some(draft)
    }

    /// 지번 색인에서 찾은 짝을 후보로 바꾼다. 지역이 맞는 것만 남기고, 입력한 지번이 그 건물의
    /// 대표지번인 후보를 앞에 둔다. `by_admin`이면 장소 이름을 행정동으로 읽는다.
    ///
    /// 돌려주는 짝은 (후보, 입력한 지번과 맞은 지번).
    fn jibun_candidates<'a>(
        &'a self,
        hits: &[(u32, u32)],
        by_admin: bool,
        jibun: &JibunPart<'_>,
        region: &Region<'_>,
    ) -> Vec<(AddressEntry<'a>, JibunRef<'a>)> {
        let mut positions: Vec<u32> = hits.iter().map(|&(_, i)| i).collect();
        // 한 건물에 같은 지번이 두 번 있어도 한 번만 센다 (주소 순으로 정렬되어 있다).
        positions.dedup();
        let mut found: Vec<(AddressEntry<'a>, JibunRef<'a>)> = positions
            .into_iter()
            .filter_map(|i| self.entry_at(i))
            .filter_map(|e| {
                let matched = e.jibuns().find(|j| {
                    // 행정동으로 읽을 때는 그 행정동 안의 (이름이 다른) 법정동에서 찾는다.
                    let place_ok = if by_admin {
                        j.legal_ri.is_empty()
                            && j.legal_emd != jibun.place
                            && e.admin_dong_name() == jibun.place
                    } else {
                        j.place() == jibun.place
                    };
                    place_ok
                        && j.is_mountain == jibun.mountain
                        && j.main_no == jibun.main_no
                        && j.sub_no == jibun.sub_no
                        && region.matches(j.sido, j.sigungu)
                        && region.emd_matches(j.legal_emd, j.sigungu)
                })?;
                Some((e, matched))
            })
            .collect();
        // 같은 지번에 건물이 여럿이면, 그 지번이 대표지번인 건물을 앞에 둔다.
        found.sort_by(|(a, a_jibun), (b, b_jibun)| {
            (!a_jibun.is_representative)
                .cmp(&!b_jibun.is_representative)
                .then_with(|| region_order(a, b))
        });
        found
    }

    /// 법정읍면동·법정리(또는 행정동) 다음에 (산) 지번이 오는 첫 위치를 찾는다. `산 7`, `산7`, `7번지`,
    /// `7 번지` 모두 읽는다. 부번 없는 번지 뒤의 `6호`는 [`JibunPart::ho`]에 둔다.
    pub(super) fn find_jibun_part<'t>(&self, tokens: &[&'t str]) -> Option<JibunPart<'t>> {
        (0..tokens.len()).find_map(|at| {
            let place = tokens[at];
            let next = *tokens.get(at + 1)?;
            let (mountain, number, next_at) = if next == "산" {
                (true, *tokens.get(at + 2)?, at + 3)
            } else if let Some(number) = next.strip_prefix('산') {
                (true, number, at + 2)
            } else {
                (false, next, at + 2)
            };
            let (number, glued) = strip_beonji(number);
            let (main_no, sub_no, list) = match parse_building_number(number) {
                Some((main_no, sub_no)) => (main_no, sub_no, None),
                None => {
                    let (main_no, sub_no) = *parse_jibun_list(number)?.first()?;
                    (main_no, sub_no, Some(number))
                }
            };
            // 이름 조회는 뒤에 번호가 올 때만 한다. 대부분의 토큰은 번호 앞이 아니다.
            if !self.has_name(place, PLACE | ADMIN) {
                return None;
            }
            let spaced = !glued && tokens.get(next_at) == Some(&"번지");
            let next_at = next_at + usize::from(spaced);
            let ho = (glued || spaced) && !number.contains('-') && list.is_none();
            Some(JibunPart {
                at,
                place,
                mountain,
                main_no,
                sub_no,
                next: next_at,
                ho: tokens
                    .get(next_at)
                    .filter(|_| ho)
                    .and_then(|t| ho_number(t)),
                list,
            })
        })
    }
}

/// 지번 바로 뒤에 이어 적은 지번들 (`182-25, 782-2`, `85-33, 34`, `250, 251`).
///
/// 하이픈이 있으면 그대로 읽는다. 하이픈 없는 수는 앞 지번에 부번이 있으면 같은 본번의 부번
/// (`85-33 34` → 85-34), 없으면 본번(`250 251` → 251)으로 읽되, 앞 번호보다 클 때만 읽는다.
/// 지번 나열은 대개 오름차순이고, 작은 수(`411-5 1`)는 층일 때가 많다.
/// 번호 묶음 바로 뒤가 층·호(`1,2층`, `101,102,103호`)면 묶음 전체를 층·호로 보고 지번으로 읽지 않는다.
/// `산`은 그 지번 앞에 적은 것만 읽고, 다섯 개까지만 읽는다.
fn trailing_lots<'t>(tokens: &[&str], first: &JibunPart<'t>) -> Vec<JibunPart<'t>> {
    const MAX_LOTS: usize = 5;
    let mut lots = Vec::new();
    let mut prev = *first;
    let mut i = 0;
    while lots.len() < MAX_LOTS {
        let mut mountain = tokens.get(i) == Some(&"산");
        if mountain {
            i += 1;
        }
        let Some(&written) = tokens.get(i) else {
            break;
        };
        let token = match written.strip_prefix('산') {
            Some(number) => {
                mountain = true;
                number
            }
            None => written,
        };
        let number = strip_beonji(token).0;
        let Some((main_no, sub_no)) = parse_building_number(number) else {
            // 번호 묶음 뒤의 층·호: 묶음이 층·호 나열이다.
            if written.starts_with(|c: char| c.is_ascii_digit())
                || written.starts_with(['층', '호'])
                || is_unit(written)
            {
                lots.clear();
            }
            break;
        };
        let (main_no, sub_no) = match (number.contains('-'), prev.sub_no) {
            (true, _) => (main_no, sub_no),
            (false, 0) if main_no > prev.main_no => (main_no, 0),
            (false, prev_sub) if prev_sub > 0 && main_no > prev_sub => (prev.main_no, main_no),
            _ => break,
        };
        let lot = JibunPart {
            mountain,
            main_no,
            sub_no,
            ho: None,
            list: None,
            ..*first
        };
        lots.push(lot);
        prev = lot;
        i += 1;
    }
    lots
}
