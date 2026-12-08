//! 2층 점수 기반 유연 주소 추천 엔진 (`AddressDb::suggest`).
//!
//! 1층 엄격 조회(`AddressDb::search`)가 `NotFound`를 돌려주는 불완전·역순·접미사 생략·심한 오타
//! 입력에 대해, 입력 전체에서 지역·도로명·지번·건물명·번호 단서를 순서와 무관하게 추출하고
//! 후보를 점수화해 상위 추천 목록을 만든다.
//!
//! 이 결과는 자동 확정용이 아니라 사용자 선택·검토용 참고 후보다.

use std::cmp::Ordering;

use crate::db::{AddressDb, AddressEntry};
use crate::detail::{is_unit, name_key};
use crate::index::{ADMIN, EUP_MYEON, PLACE, ROAD};
use crate::pool::Sym;

use super::noise;
use super::region::{Region, dong_kind};
use super::region_order;
use super::tokenize::{
    parse_building_number, parse_level, strip_beonji, strip_parentheses, tokenize,
};
use super::typo::{digits_match, jamo_edit_distance_within, to_jamo, to_jamo_into};

/// 추천 후보를 채택할 최소 점수. 주소 단서가 거의 없는 잡음 입력에는 빈 목록을 돌려준다.
const MIN_SUGGEST_SCORE: f64 = 0.40;

/// 2층 유연 추천 엔진([`AddressDb::suggest`])이 돌려주는 후보 한 건.
#[derive(Debug, Clone)]
pub struct Suggestion<'a> {
    /// 추천 주소 항목
    pub entry: AddressEntry<'a>,
    /// 0.0..=0.99 추천 적합도 점수 (높을수록 입력 단서와 많이 맞음; 확정 신뢰도와는 별개)
    pub score: f64,
    /// 이 후보를 추천한 근거 설명
    pub reasons: Vec<String>,
}

/// 입력에서 순서와 무관하게 뽑은 주소 단서.
struct Clues<'t> {
    region: Region<'t>,
    areas: Vec<Sym>,
    has_mountain: bool,
    exact_roads: Vec<&'t str>,
    exact_places: Vec<&'t str>,
    numbers: Vec<(u32, u32)>,
    /// 도로명 어간·오타 도로명·건물명 후보로 쓸 텍스트 토큰
    text_tokens: Vec<&'t str>,
    /// 괄호 안에 들어 있던 참고 토큰
    references: Vec<&'t str>,
    /// `*` 마스킹 토큰이 포함되었는지
    has_masked: bool,
}

impl AddressDb {
    /// 실시간 자동완성용 경량 후보 목록을 최대 `limit`건 돌려준다.
    ///
    /// 입력 도중의 부분 도로명(`세종대`), 도로명 + 번호 접두(`세종대로 20`), 지역 + 부분 건물명(`종로 정부서울`),
    /// 그리고 1층 매칭·오타 입력을 모두 아울러 빠르게 후보를 제안한다.
    pub fn autocomplete(&self, input: &str, limit: usize) -> Vec<AddressEntry<'_>> {
        let trimmed = input.trim();
        let limit = limit.min(20);
        if limit == 0 || trimmed.chars().count() < 2 || super::exceeds_input_limit(trimmed) {
            return Vec::new();
        }

        let mut out: Vec<AddressEntry<'_>> = Vec::with_capacity(limit);
        let mut seen: Vec<u128> = Vec::with_capacity(limit);
        fn push_unique<'a>(
            out: &mut Vec<AddressEntry<'a>>,
            seen: &mut Vec<u128>,
            entry: AddressEntry<'a>,
        ) {
            let key = entry.mgmt_key();
            if !seen.contains(&key) {
                seen.push(key);
                out.push(entry);
            }
        }

        // 1. 1층 정확 조회 결과가 있으면 먼저 넣는다.
        let res = self.search(trimmed);
        for entry in res.candidates {
            if out.len() >= limit {
                return out;
            }
            push_unique(&mut out, &mut seen, entry);
        }

        // 2. 부분 도로명·번호 접두·건물명 접두로 나머지 칸을 채운다.
        let mut dummy_exp = Vec::new();
        let cleaned = noise::clean_input(trimmed, &mut dummy_exp);
        let source = cleaned.as_deref().unwrap_or(trimmed);
        let (text, raw_refs) = strip_parentheses(source);
        let references: Vec<&str> = raw_refs.iter().flat_map(|r| tokenize(r)).collect();
        let is_road = |road: &str| self.has_name(road, ROAD);
        let raw = tokenize(&text);
        let mut tokens: Vec<&str> = Vec::with_capacity(raw.len() + 2);
        let mut idx = 0;
        while let Some(&tok) = raw.get(idx) {
            idx += 1;
            if let Some((road, len)) = self.spaced_road(&raw[idx - 1..]) {
                tokens.push(road);
                idx += len - 1;
                continue;
            }
            if self.name_kinds(tok) != 0 {
                tokens.push(tok);
                continue;
            }
            if let Some(parts) =
                super::tokenize::glued_parts(tok, is_road).or_else(|| self.split_glued_region(tok))
            {
                tokens.extend(parts);
                continue;
            }
            tokens.push(tok);
        }
        if tokens.is_empty() {
            return out;
        }
        let region_fixes = self.fix_region_tokens(&tokens);
        for (at, fixed, _) in region_fixes {
            tokens[at] = fixed;
        }
        let mut clues = self.extract_clues(&tokens, &references);
        if clues.has_masked {
            return out;
        }

        // 마지막 토큰이 시도/시군구 이름과 겹쳐 지역으로 소비된 경우(`종로 세종` → `종로` + 도로명 접두 `세종`)
        // 앞쪽 토큰들만 지역으로 읽고 마지막 토큰을 도로명·건물명 접두어로 되살린다.
        if clues.exact_roads.is_empty() && clues.text_tokens.is_empty() && tokens.len() >= 2 {
            let last = tokens[tokens.len() - 1];
            let mut prefix_clues = self.extract_clues(&tokens[..tokens.len() - 1], &references);
            if !prefix_clues.areas.is_empty()
                || prefix_clues.region.areas.is_some()
                || prefix_clues.region.sigungu.is_some()
                || !prefix_clues.region.sigungus.is_empty()
            {
                prefix_clues.text_tokens.push(last);
                clues = prefix_clues;
            }
        }

        // 마지막 토큰이 숫자(또는 `본번-부번` 접두)이면 건물번호 접두 필터로 사용한다.
        let num_prefix: Option<&str> = tokens.last().copied().filter(|t| {
            let s = t.strip_suffix('-').unwrap_or(t);
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        });
        let matches_num_prefix = |entry: &AddressEntry<'_>| -> bool {
            let Some(pref) = num_prefix else {
                return true;
            };
            let bno = crate::format::building_number(entry.main_no(), entry.sub_no());
            bno.starts_with(pref)
        };

        // 2a. 정확한 도로명이 이미 입력된 경우: 해당 도로의 건물번호 접두 후보를 채운다.
        if !clues.exact_roads.is_empty() && out.len() < limit {
            for &road in &clues.exact_roads {
                let mut entries: Vec<AddressEntry<'_>> = self
                    .on_road(road)
                    .filter(|e| {
                        clues.region.matches(e.sido(), e.sigungu()) && matches_num_prefix(e)
                    })
                    .collect();
                entries.sort_by_key(|e| (e.main_no(), e.sub_no()));
                for entry in entries {
                    if out.len() >= limit {
                        break;
                    }
                    push_unique(&mut out, &mut seen, entry);
                }
            }
        }

        // 2b. 부분 도로명 접두/포함 검색 (지역이 있으면 해당 지역 도로만, 없으면 전체 도로명에서).
        let text_query: String = clues
            .text_tokens
            .iter()
            .copied()
            .filter(|t| !t.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            .collect::<Vec<_>>()
            .join("");
        if out.len() < limit && text_query.chars().count() >= 2 {
            let index = self.index();
            let mut matched_roads: Vec<(u8, usize, Sym)> = Vec::new();
            if !clues.areas.is_empty() {
                let typo = self.typo_index();
                for &area in &clues.areas {
                    for road_sym in typo.roads_in_area(area) {
                        let name = self.names.get(road_sym);
                        let rank = if name == text_query {
                            0
                        } else if name.starts_with(&text_query) {
                            1
                        } else if name.contains(&text_query) {
                            2
                        } else {
                            continue;
                        };
                        matched_roads.push((rank, name.len(), road_sym));
                    }
                }
            } else {
                let mut prefix_hits = 0usize;
                for sym in 1..crate::db::to_u32(self.names.len()) {
                    if index.kinds_of(sym) & ROAD == 0 {
                        continue;
                    }
                    let name = self.names.get(sym);
                    let rank = if name == text_query {
                        0
                    } else if name.starts_with(&text_query) {
                        prefix_hits += 1;
                        1
                    } else if prefix_hits < limit * 2 && name.contains(&text_query) {
                        2
                    } else {
                        continue;
                    };
                    matched_roads.push((rank, name.len(), sym));
                    if prefix_hits >= limit * 4 {
                        break;
                    }
                }
            }
            matched_roads.sort_unstable();
            matched_roads.dedup_by_key(|x| x.2);

            let per_road = if num_prefix.is_some() { 3 } else { 1 };
            for &(_, _, road_sym) in matched_roads.iter().take(limit * 3) {
                if out.len() >= limit {
                    break;
                }
                let mut cands: Vec<AddressEntry<'_>> = index
                    .on_road(road_sym)
                    .iter()
                    .filter_map(|&i| self.entry_at(i))
                    .filter(|e| {
                        clues.region.matches(e.sido(), e.sigungu()) && matches_num_prefix(e)
                    })
                    .collect();
                cands.sort_by_key(|e| (e.main_no(), e.sub_no()));
                for entry in cands.into_iter().take(per_road) {
                    if out.len() >= limit {
                        break;
                    }
                    push_unique(&mut out, &mut seen, entry);
                }
            }

            // 2c. 부분 건물명 접두/포함 검색 (남은 칸이 있을 때).
            let bkey = name_key(&text_query);
            if out.len() < limit && bkey.chars().count() >= 2 && num_prefix.is_none() {
                let mut b_hits: Vec<(u8, usize, Sym)> = Vec::new();
                if !clues.areas.is_empty() {
                    let typo = self.typo_index();
                    for &area in &clues.areas {
                        for bsym in typo.buildings_in_area(self, area) {
                            let cand = index.building_keys.get(bsym);
                            let rank = if cand == bkey {
                                0
                            } else if cand.starts_with(&bkey) {
                                1
                            } else if bkey.chars().count() >= 3 && cand.contains(&bkey) {
                                2
                            } else {
                                continue;
                            };
                            b_hits.push((rank, cand.len(), bsym));
                        }
                    }
                } else {
                    for bsym in 1..crate::db::to_u32(index.building_keys.len()) {
                        let cand = index.building_keys.get(bsym);
                        let rank = if cand == bkey {
                            0
                        } else if cand.starts_with(&bkey) {
                            1
                        } else {
                            continue;
                        };
                        b_hits.push((rank, cand.len(), bsym));
                        if b_hits.len() >= limit * 4 {
                            break;
                        }
                    }
                }
                b_hits.sort_unstable();
                b_hits.dedup_by_key(|x| x.2);
                for &(_, _, bsym) in b_hits.iter().take(limit * 2) {
                    if out.len() >= limit {
                        break;
                    }
                    for &addr_i in index.buildings_by_sym(bsym) {
                        let Some(entry) = self.entry_at(addr_i) else {
                            continue;
                        };
                        if !clues.region.matches(entry.sido(), entry.sigungu()) {
                            continue;
                        }
                        push_unique(&mut out, &mut seen, entry);
                        break;
                    }
                }
            }
        }

        // 2d. 앞 토큰이 지역 약칭(`종로`)이면서 도로명과 겹치고, 마지막 토큰(`세종`)이 시도·지역과 겹쳐
        //     2a~2c에서 후보가 비었을 때: 앞 토큰의 시군구/지역 안에서 마지막 토큰을 도로명 접두어로 찾는다.
        if out.is_empty() && tokens.len() >= 2 {
            let last = tokens[tokens.len() - 1];
            if last.chars().count() >= 2 && !last.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
                let index = self.index();
                let prefix_clues = self.extract_clues(&tokens[..tokens.len() - 1], &references);
                let mut areas = prefix_clues.areas;
                for &tok in &tokens[..tokens.len() - 1] {
                    for &sg in index.sigungus_named(tok) {
                        if !areas.contains(&sg) {
                            areas.push(sg);
                        }
                    }
                }
                if !areas.is_empty() {
                    let typo = self.typo_index();
                    let mut matched_roads: Vec<(u8, usize, Sym)> = Vec::new();
                    for &area in &areas {
                        for road_sym in typo.roads_in_area(area) {
                            let name = self.names.get(road_sym);
                            let rank = if name == last {
                                0
                            } else if name.starts_with(last) {
                                1
                            } else if name.contains(last) {
                                2
                            } else {
                                continue;
                            };
                            matched_roads.push((rank, name.len(), road_sym));
                        }
                    }
                    matched_roads.sort_unstable();
                    matched_roads.dedup_by_key(|x| x.2);
                    for &(_, _, road_sym) in matched_roads.iter().take(limit * 3) {
                        if out.len() >= limit {
                            break;
                        }
                        let mut cands: Vec<AddressEntry<'_>> = index
                            .on_road(road_sym)
                            .iter()
                            .filter_map(|&i| self.entry_at(i))
                            .filter(|e| {
                                let area_sym = if !e.sigungu().is_empty() {
                                    self.names.lookup(e.sigungu())
                                } else {
                                    self.names.lookup(e.sido())
                                };
                                area_sym.is_some_and(|a| areas.contains(&a))
                            })
                            .collect();
                        cands.sort_by_key(|e| (e.main_no(), e.sub_no()));
                        if let Some(entry) = cands.into_iter().next() {
                            push_unique(&mut out, &mut seen, entry);
                        }
                    }
                }
            }
        }

        // 3. 위 경로에서 아무것도 못 찾았으면 2층 유연 추천으로 오타·어순 뒤바뀜까지 보완한다.
        if out.is_empty() {
            for s in self.suggest(trimmed, limit) {
                if out.len() >= limit {
                    break;
                }
                push_unique(&mut out, &mut seen, s.entry);
            }
        }

        out
    }

    /// 1층 엄격 조회([`Self::search`])로 찾지 못한 불완전·역순·접미사 생략·심한 오타 입력에 대해
    /// 입력의 지역·도로명·지번·건물명·번호 단서를 점수화해 상위 `limit`개 추천 후보를 돌려준다.
    ///
    /// 반환 목록은 자동 확정용이 아니라 사용자 선택·검토용 참고 후보다.
    /// 주소 단서가 부족하거나 `limit == 0`이면 빈 벡터를 돌려준다.
    pub fn suggest(&self, input: &str, limit: usize) -> Vec<Suggestion<'_>> {
        if limit == 0 || input.trim().is_empty() || super::exceeds_input_limit(input) {
            return Vec::new();
        }
        let mut dummy_exp = Vec::new();
        let cleaned = noise::clean_input(input, &mut dummy_exp);
        let source = cleaned.as_deref().unwrap_or(input);
        let (text, raw_refs) = strip_parentheses(source);
        let references: Vec<&str> = raw_refs.iter().flat_map(|r| tokenize(r)).collect();

        // 띄어 쓴 도로명·붙여 쓴 지역/도로명을 먼저 정리한다.
        let is_road = |road: &str| self.has_name(road, ROAD);
        let raw = tokenize(&text);
        let mut tokens: Vec<&str> = Vec::with_capacity(raw.len() + 2);
        let mut idx = 0;
        while let Some(&tok) = raw.get(idx) {
            idx += 1;
            if let Some((road, len)) = self.spaced_road(&raw[idx - 1..]) {
                tokens.push(road);
                idx += len - 1;
                continue;
            }
            if self.name_kinds(tok) != 0 {
                tokens.push(tok);
                continue;
            }
            // 뒤에 번호가 또 오면(`별빛로45 6` ← `별빛로45번길 6`) 도로명+가지번호 어간을 쪼개지 않는다.
            let next_is_num = raw.get(idx).is_some_and(|n| {
                let (raw_num, _) = strip_beonji(n.strip_prefix('산').unwrap_or(n));
                parse_building_number(raw_num).is_some()
            });
            if !next_is_num {
                if let Some(parts) = super::tokenize::glued_parts(tok, is_road)
                    .or_else(|| self.split_glued_region(tok))
                {
                    tokens.extend(parts);
                    continue;
                }
            } else if let Some(parts) = self.split_glued_region(tok) {
                tokens.extend(parts);
                continue;
            }
            tokens.push(tok);
        }
        if tokens.is_empty() {
            return Vec::new();
        }

        // 지역 토큰 오타(`종로규` → `종로구`)가 있으면 먼저 고쳐 둔다.
        let region_fixes = self.fix_region_tokens(&tokens);
        if !region_fixes.is_empty() {
            for (at, fixed, _) in region_fixes {
                tokens[at] = fixed;
            }
        }

        let clues = self.extract_clues(&tokens, &references);

        // 비지역 단서(도로명·번호·텍스트)가 전혀 없으면 추천하지 않는다.
        if clues.exact_roads.is_empty() && clues.numbers.is_empty() && clues.text_tokens.is_empty()
        {
            return Vec::new();
        }

        let mut pool: Vec<Suggestion<'_>> = Vec::new();

        // 전략 1: 순서 무관 정확한 도로명 + 번호(또는 인근 번호·건물명)
        self.suggest_by_exact_road(&clues, &mut pool);

        // 전략 2: 순서 무관 정확한 지번(동·리 + 번호)
        self.suggest_by_exact_jibun(&clues, &mut pool);

        // 전략 3: 지역 한정 유연 도로명·동리 매칭 (접미사 생략, 심한 자모/음절 오타, 가지도로 어간)
        self.suggest_by_fuzzy_road_and_place(&clues, &mut pool);

        // 전략 4: 지역 한정 유연 건물명 매칭 (번호 누락·부분·오타 건물명)
        if !clues.has_masked {
            self.suggest_by_fuzzy_building(&clues, &mut pool);
        }

        // 관리번호 기준 중복 제거 (최고 점수 유지)
        pool.retain(|s| s.score >= MIN_SUGGEST_SCORE);
        pool.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| region_order(&a.entry, &b.entry))
        });

        let mut deduped: Vec<Suggestion<'_>> = Vec::with_capacity(limit.min(pool.len()));
        for item in pool {
            if !deduped
                .iter()
                .any(|prev| prev.entry.cmp_mgmt_no(&item.entry).is_eq())
            {
                deduped.push(item);
                if deduped.len() >= limit {
                    break;
                }
            }
        }
        deduped
    }

    fn extract_clues<'a, 't>(&'a self, tokens: &[&'t str], references: &[&'t str]) -> Clues<'t>
    where
        'a: 't,
    {
        let has_masked = tokens.iter().any(|t| t.contains('*'));
        let has_standalone_number = tokens.iter().any(|&tok| {
            let (raw_num, _) = strip_beonji(tok.strip_prefix('산').unwrap_or(tok));
            parse_building_number(raw_num).is_some()
        });
        let is_num_tok = |tok: &str| {
            let (raw_num, _) = strip_beonji(tok.strip_prefix('산').unwrap_or(tok));
            parse_building_number(raw_num).is_some()
        };

        // 도로명·번호가 아닌 토큰을 모아 지역 단서를 순서와 무관하게 읽는다.
        // 이미 시군구 토큰이 나왔는데 뒤에 `<토큰> <번호>` 모양(`누리시 별빛 10-2`)이 오면
        // 그 토큰은 지역 별칭이 아니라 도로명·동 이름 어간일 가능성이 높으므로 지역 해석에서 제외한다.
        let mut saw_official_sigungu = false;
        let mut region_candidates: Vec<&'t str> = Vec::with_capacity(tokens.len());
        for (i, &t) in tokens.iter().enumerate() {
            if is_num_tok(t)
                || is_unit(t)
                || parse_level(t).is_some()
                || t == "산"
                || (self.has_name(t, ROAD) && !self.is_region_name(t))
            {
                continue;
            }
            let next_is_num = tokens.get(i + 1).is_some_and(|n| is_num_tok(n));
            if saw_official_sigungu && next_is_num && !self.has_name(t, EUP_MYEON | PLACE | ADMIN) {
                continue;
            }
            if self.has_name(t, crate::index::SIGUNGU) {
                saw_official_sigungu = true;
            }
            region_candidates.push(t);
        }
        let region = self.read_region(
            &region_candidates,
            |t| self.has_name(t, EUP_MYEON),
            |t| self.has_name(t, PLACE | ADMIN),
        );
        let mut areas = self.area_syms_of(&region);
        if areas.is_empty() {
            if let Some(dong) = region.dong {
                if let Some(sym) = self.names.lookup(dong) {
                    let dong_areas = self.typo_index().areas_of_place(sym);
                    if !dong_areas.is_empty() && dong_areas.len() <= 8 {
                        areas = dong_areas;
                    }
                }
            }
        }

        let mut exact_roads = Vec::new();
        let mut exact_places = Vec::new();
        let mut numbers = Vec::new();
        let mut text_tokens = Vec::new();
        let mut has_mountain = false;

        for (i, &tok) in tokens.iter().enumerate() {
            if tok == "산" {
                has_mountain = true;
                continue;
            }
            if parse_level(tok).is_some() {
                continue;
            }
            // `산7`, `209`, `37-10`, `77-6번지`는 `is_unit`(`동-호` 줄임 표기)보다 먼저 번호로 읽는다.
            let (raw_num, _) = strip_beonji(tok.strip_prefix('산').unwrap_or(tok));
            if let Some(num) = parse_building_number(raw_num) {
                if tok.starts_with('산') {
                    has_mountain = true;
                }
                if !numbers.contains(&num) {
                    numbers.push(num);
                }
                continue;
            }
            if is_unit(tok) {
                continue;
            }
            // 따로 적은 번호가 없을 때만 붙여 쓴 `테헤란152`에서 어간과 번호를 분리한다.
            // `별빛6 36-2`처럼 뒤에 번호가 따로 있으면 `별빛6`은 도로명 어간 그대로 둔다.
            if !has_standalone_number {
                if let Some((stem, num)) = split_stem_and_number(tok) {
                    if stem.chars().count() >= 2 && !text_tokens.contains(&stem) {
                        text_tokens.push(stem);
                    }
                    if !numbers.contains(&num) {
                        numbers.push(num);
                    }
                    continue;
                }
            }
            if self.has_name(tok, ROAD) && !exact_roads.contains(&tok) {
                exact_roads.push(tok);
            }
            if self.has_name(tok, PLACE | ADMIN) && !exact_places.contains(&tok) {
                exact_places.push(tok);
            }
            // 시도·시군구 자체(`누리시`, `가상도`)는 제외하고, 그 외 비지역 토큰이나
            // 번호 바로 앞 토큰(`누리시 별빛 10-2`, `가상시 중앙 10-1`)을 텍스트 단서로 보관한다.
            let next_is_num = tokens.get(i + 1).is_some_and(|t| is_num_tok(t));
            let is_sido_or_sigungu = self.has_name(tok, crate::index::SIDO | crate::index::SIGUNGU);
            let is_pure_region = is_sido_or_sigungu
                || (self.is_region_name(tok) && !self.has_name(tok, ROAD) && !next_is_num);
            if !is_pure_region
                && !tok.contains('*')
                && tok.chars().any(char::is_alphabetic)
                && !text_tokens.contains(&tok)
            {
                text_tokens.push(tok);
            }
        }

        Clues {
            region,
            areas,
            has_mountain,
            exact_roads,
            exact_places,
            numbers,
            text_tokens,
            references: references.to_vec(),
            has_masked,
        }
    }

    /// 전략 1: 순서 무관 정확한 도로명 + 번호(정확·부번 차이·인근 번호) 또는 도로명 + 건물명.
    fn suggest_by_exact_road<'a>(&'a self, clues: &Clues<'_>, pool: &mut Vec<Suggestion<'a>>) {
        let has_region = clues.region.areas.is_some()
            || clues.region.sigungu.is_some()
            || clues.region.emd.is_some();

        for &road in &clues.exact_roads {
            if !clues.numbers.is_empty() {
                let mut exact_in_region = 0usize;
                let mut nearby: Vec<(u32, AddressEntry<'a>, (u32, u32))> = Vec::new();
                for entry in self.on_road(road) {
                    let reg_ok = clues.region.matches(entry.sido(), entry.sigungu())
                        && clues.region.emd_matches(entry.emd_name(), entry.sigungu());
                    if has_region && !reg_ok {
                        continue;
                    }
                    for &(main_no, sub_no) in &clues.numbers {
                        if entry.main_no() == main_no && entry.sub_no() == sub_no {
                            exact_in_region += 1;
                            let (mut score, mut reasons) = self.region_score(clues, &entry);
                            score += 0.38;
                            reasons.push(format!("도로명 일치: {road}"));
                            score += 0.30;
                            reasons.push(format!("건물번호 일치: {}", fmt_num(main_no, sub_no)));
                            score += building_bonus(clues, &entry, &mut reasons);
                            pool.push(Suggestion {
                                entry,
                                score: clamp_score(score),
                                reasons,
                            });
                        } else if entry.main_no() == main_no {
                            let (mut score, mut reasons) = self.region_score(clues, &entry);
                            score += 0.38;
                            reasons.push(format!("도로명 일치: {road}"));
                            score += 0.21;
                            reasons.push(format!(
                                "본번 일치(부번 차이): {}",
                                fmt_num(entry.main_no(), entry.sub_no())
                            ));
                            score += building_bonus(clues, &entry, &mut reasons);
                            pool.push(Suggestion {
                                entry,
                                score: clamp_score(score),
                                reasons,
                            });
                        } else {
                            let diff = entry.main_no().abs_diff(main_no);
                            if diff <= 20 && nearby.len() < 32 {
                                nearby.push((diff, entry, (main_no, sub_no)));
                            }
                        }
                    }
                }
                if exact_in_region == 0 && !nearby.is_empty() {
                    nearby.sort_by_key(|&(d, _, _)| d);
                    for (diff, entry, (wanted_main, _)) in nearby.into_iter().take(4) {
                        let (mut score, mut reasons) = self.region_score(clues, &entry);
                        score += 0.36;
                        reasons.push(format!("도로명 일치: {road}"));
                        score += 0.14 * (1.0 - f64::from(diff) / 25.0);
                        reasons.push(format!(
                            "인근 건물번호: {} → {}",
                            wanted_main,
                            fmt_num(entry.main_no(), entry.sub_no())
                        ));
                        score += building_bonus(clues, &entry, &mut reasons);
                        pool.push(Suggestion {
                            entry,
                            score: clamp_score(score),
                            reasons,
                        });
                    }
                }
            }

            // 번호가 없어도 도로명 + 건물명 단서가 있으면 해당 도로 위 건물명으로 찾는다.
            let bldg_clues: Vec<&str> = clues
                .text_tokens
                .iter()
                .copied()
                .filter(|&t| t != road && t.chars().count() >= 2)
                .collect();
            if !bldg_clues.is_empty() && !clues.has_masked {
                let bq = BuildingQuery::new(&bldg_clues);
                if bq.chars.len() >= 2 {
                    let mut cand_chars = Vec::with_capacity(32);
                    let mut scored_on_road: Vec<(f64, AddressEntry<'a>, String)> = Vec::new();
                    for entry in self.on_road(road) {
                        if has_region
                            && (!clues.region.matches(entry.sido(), entry.sigungu())
                                || !clues.region.emd_matches(entry.emd_name(), entry.sigungu()))
                        {
                            continue;
                        }
                        let mut best_sim = 0.0f64;
                        let mut matched_name = "";
                        for bname in entry.building_names() {
                            let sim = building_similarity(&bq, &name_key(bname), &mut cand_chars);
                            if sim > best_sim {
                                best_sim = sim;
                                matched_name = bname;
                            }
                        }
                        if best_sim >= 0.45 {
                            scored_on_road.push((best_sim, entry, matched_name.to_owned()));
                        }
                    }
                    scored_on_road.sort_by(|a, b| {
                        b.0.partial_cmp(&a.0)
                            .unwrap_or(Ordering::Equal)
                            .then_with(|| region_order(&a.1, &b.1))
                    });
                    for (sim, entry, bname) in scored_on_road.into_iter().take(6) {
                        let (mut score, mut reasons) = self.region_score(clues, &entry);
                        score += 0.34;
                        reasons.push(format!("도로명 일치: {road}"));
                        score += 0.34 * sim;
                        reasons.push(format!("건물명 유사: {bname}"));
                        pool.push(Suggestion {
                            entry,
                            score: clamp_score(score),
                            reasons,
                        });
                    }
                }
            }
        }
    }

    /// 전략 2: 순서 무관 정확한 지번(동·리 + 번호).
    fn suggest_by_exact_jibun<'a>(&'a self, clues: &Clues<'_>, pool: &mut Vec<Suggestion<'a>>) {
        if clues.exact_places.is_empty() || clues.numbers.is_empty() {
            return;
        }
        let has_region = clues.region.areas.is_some()
            || clues.region.sigungu.is_some()
            || clues.region.emd.is_some();
        let index = self.index();
        for &place in &clues.exact_places {
            let Some(sym) = self.names.lookup(place) else {
                continue;
            };
            for &(main_no, sub_no) in &clues.numbers {
                let mut check = |hits: &[(u32, u32)], label: &str| {
                    for &(_, addr_i) in hits.iter().take(12) {
                        let Some(entry) = self.entry_at(addr_i) else {
                            continue;
                        };
                        if has_region
                            && (!clues.region.matches(entry.sido(), entry.sigungu())
                                || !clues.region.emd_matches(entry.emd_name(), entry.sigungu()))
                        {
                            continue;
                        }
                        let (mut score, mut reasons) = self.region_score(clues, &entry);
                        score += 0.34;
                        reasons.push(format!("{label}: {place}"));
                        score += 0.28;
                        reasons.push(format!("지번 일치: {}", fmt_num(main_no, sub_no)));
                        score += building_bonus(clues, &entry, &mut reasons);
                        pool.push(Suggestion {
                            entry,
                            score: clamp_score(score),
                            reasons,
                        });
                    }
                };
                check(
                    index.jibun_hits(self, sym, (clues.has_mountain, main_no, sub_no)),
                    "법정동·리 일치",
                );
                check(
                    index.admin_jibun_hits(self, sym, (clues.has_mountain, main_no, sub_no)),
                    "행정동 일치",
                );
            }
        }
    }

    /// 전략 3: 지역 한정 유연 도로명·동리 매칭 (접미사 생략 `테헤란` → `테헤란로`,
    /// 심한 음절/자모 오타 `빛밸12번길` → `별빛12번길`, 가지도로 어간 `별빛 12`).
    fn suggest_by_fuzzy_road_and_place<'a>(
        &'a self,
        clues: &Clues<'_>,
        pool: &mut Vec<Suggestion<'a>>,
    ) {
        if clues.areas.is_empty() || clues.numbers.is_empty() || clues.text_tokens.is_empty() {
            return;
        }
        let typo = self.typo_index();
        let index = self.index();
        let mut jamo_buf = Vec::with_capacity(48);
        let mut cand_chars = Vec::with_capacity(24);

        for &q in &clues.text_tokens {
            if q.chars().count() < 2 {
                continue;
            }
            let q_jamo = to_jamo(q);
            let q_chars: Vec<char> = q.chars().collect();
            let q_has_digits = q.bytes().any(|b| b.is_ascii_digit());

            // A. 지역 안 도로명 전수 스캔 (시군구당 보통 100~600개)
            let mut top_roads: Vec<(f64, Sym, &'static str)> = Vec::new();
            for &area in &clues.areas {
                for rsym in typo.roads_in_area(area) {
                    let cand = self.names.get(rsym);
                    if cand == q {
                        continue;
                    }
                    let (sim, kind) = road_similarity(
                        q,
                        &q_chars,
                        &q_jamo,
                        q_has_digits,
                        &clues.numbers,
                        cand,
                        &mut jamo_buf,
                        &mut cand_chars,
                    );
                    if sim >= 0.58 {
                        if let Some(prev) = top_roads.iter_mut().find(|(_, s, _)| *s == rsym) {
                            if sim > prev.0 {
                                prev.0 = sim;
                                prev.2 = kind;
                            }
                        } else {
                            top_roads.push((sim, rsym, kind));
                        }
                    }
                }
            }
            top_roads.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
            top_roads.truncate(12);

            for (sim, rsym, kind) in top_roads {
                let road_name = self.names.get(rsym);
                let mut matched_exact = false;
                let mut nearby: Vec<(u32, AddressEntry<'a>, u32)> = Vec::new();
                for &addr_i in index.on_road(rsym) {
                    let Some(entry) = self.entry_at(addr_i) else {
                        continue;
                    };
                    if !clues.region.matches(entry.sido(), entry.sigungu())
                        || !clues.region.emd_matches(entry.emd_name(), entry.sigungu())
                    {
                        continue;
                    }
                    for &(main_no, sub_no) in &clues.numbers {
                        if entry.main_no() == main_no && entry.sub_no() == sub_no {
                            matched_exact = true;
                            let (mut score, mut reasons) = self.region_score(clues, &entry);
                            score += 0.36 * sim;
                            reasons.push(format!("{kind}: {q} → {road_name}"));
                            score += 0.30;
                            reasons.push(format!("건물번호 일치: {}", fmt_num(main_no, sub_no)));
                            score += building_bonus(clues, &entry, &mut reasons);
                            pool.push(Suggestion {
                                entry,
                                score: clamp_score(score),
                                reasons,
                            });
                        } else if entry.main_no() == main_no {
                            let (mut score, mut reasons) = self.region_score(clues, &entry);
                            score += 0.36 * sim;
                            reasons.push(format!("{kind}: {q} → {road_name}"));
                            score += 0.20;
                            reasons.push(format!(
                                "본번 일치(부번 차이): {}",
                                fmt_num(entry.main_no(), entry.sub_no())
                            ));
                            score += building_bonus(clues, &entry, &mut reasons);
                            pool.push(Suggestion {
                                entry,
                                score: clamp_score(score),
                                reasons,
                            });
                        } else {
                            let diff = entry.main_no().abs_diff(main_no);
                            if diff <= 15 && nearby.len() < 12 {
                                nearby.push((diff, entry, main_no));
                            }
                        }
                    }
                }
                if !matched_exact && sim >= 0.72 && !nearby.is_empty() {
                    nearby.sort_by_key(|&(d, _, _)| d);
                    for (diff, entry, wanted_main) in nearby.into_iter().take(2) {
                        let (mut score, mut reasons) = self.region_score(clues, &entry);
                        score += 0.34 * sim;
                        reasons.push(format!("{kind}: {q} → {road_name}"));
                        score += 0.12 * (1.0 - f64::from(diff) / 20.0);
                        reasons.push(format!(
                            "인근 건물번호: {} → {}",
                            wanted_main,
                            fmt_num(entry.main_no(), entry.sub_no())
                        ));
                        pool.push(Suggestion {
                            entry,
                            score: clamp_score(score),
                            reasons,
                        });
                    }
                }
            }

            // B. 지역 안 동·리 어간·유사 지번 (`가상시 중앙 10-1` → `중앙동 10-1` 등)
            if !q_has_digits {
                let mut top_places: Vec<(f64, Sym)> = Vec::new();
                for &area in &clues.areas {
                    for psym in typo.places_in_area(area) {
                        let pname = self.names.get(psym);
                        if pname == q {
                            continue;
                        }
                        let sim = place_similarity(q, &q_jamo, pname, &mut jamo_buf);
                        if sim >= 0.65 && !top_places.iter().any(|(_, s)| *s == psym) {
                            top_places.push((sim, psym));
                        }
                    }
                }
                top_places.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
                top_places.truncate(6);
                for (sim, psym) in top_places {
                    let pname = self.names.get(psym);
                    for &(main_no, sub_no) in &clues.numbers {
                        for &(_, addr_i) in index
                            .jibun_hits(self, psym, (clues.has_mountain, main_no, sub_no))
                            .iter()
                            .chain(
                                index
                                    .admin_jibun_hits(
                                        self,
                                        psym,
                                        (clues.has_mountain, main_no, sub_no),
                                    )
                                    .iter(),
                            )
                            .take(6)
                        {
                            let Some(entry) = self.entry_at(addr_i) else {
                                continue;
                            };
                            if !clues.region.matches(entry.sido(), entry.sigungu()) {
                                continue;
                            }
                            let (mut score, mut reasons) = self.region_score(clues, &entry);
                            score += 0.30 * sim;
                            reasons.push(format!("동·리 유사: {q} → {pname}"));
                            score += 0.26;
                            reasons.push(format!("지번 일치: {}", fmt_num(main_no, sub_no)));
                            score += building_bonus(clues, &entry, &mut reasons);
                            pool.push(Suggestion {
                                entry,
                                score: clamp_score(score),
                                reasons,
                            });
                        }
                    }
                }
            }
        }
    }

    /// 전략 4: 지역 한정 유연 건물명 매칭 (번호 누락·부분·오타 건물명).
    fn suggest_by_fuzzy_building<'a>(&'a self, clues: &Clues<'_>, pool: &mut Vec<Suggestion<'a>>) {
        if clues.areas.is_empty() || clues.text_tokens.is_empty() {
            return;
        }
        // 이미 도로명/지번 후보가 충분히 높은 점수로 나왔다면 건물명 전체 스캔은 건너뛴다.
        if pool.iter().any(|s| s.score >= 0.78) {
            return;
        }
        let bldg_tokens: Vec<&str> = clues
            .text_tokens
            .iter()
            .copied()
            .filter(|t| !clues.exact_roads.contains(t))
            .collect();
        if bldg_tokens.is_empty() {
            return;
        }
        let bq = BuildingQuery::new(&bldg_tokens);
        let min_chars = if clues.region.dong.is_some() || clues.region.emd.is_some() {
            2
        } else {
            3
        };
        if bq.chars.len() < min_chars {
            return;
        }

        let index = self.index();
        let typo = self.typo_index();
        let mut top_keys: Vec<(f64, &str)> = Vec::new();
        let mut cand_chars = Vec::with_capacity(32);
        for &area in &clues.areas {
            for bsym in typo.buildings_in_area(self, area) {
                let cand_key = index.building_keys.get(bsym);
                let sim = building_similarity(&bq, cand_key, &mut cand_chars);
                if sim >= 0.55 && !top_keys.iter().any(|(_, k)| *k == cand_key) {
                    top_keys.push((sim, cand_key));
                }
            }
        }
        top_keys.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        top_keys.truncate(10);

        for (sim, key) in top_keys {
            for &addr_i in index.buildings_named(key).iter().take(6) {
                let Some(entry) = self.entry_at(addr_i) else {
                    continue;
                };
                if !clues.region.matches(entry.sido(), entry.sigungu())
                    || !clues.region.emd_matches(entry.emd_name(), entry.sigungu())
                {
                    continue;
                }
                let (mut score, mut reasons) = self.region_score(clues, &entry);
                if !clues.exact_roads.is_empty() && clues.exact_roads.contains(&entry.road_name()) {
                    score += 0.22;
                    reasons.push(format!("도로명 일치: {}", entry.road_name()));
                }
                score += 0.36 * sim;
                let shown = entry.building_names().next().unwrap_or(key);
                reasons.push(format!("건물명 유사: {shown}"));
                pool.push(Suggestion {
                    entry,
                    score: clamp_score(score),
                    reasons,
                });
            }
        }
    }

    fn region_score(&self, clues: &Clues<'_>, entry: &AddressEntry<'_>) -> (f64, Vec<String>) {
        let mut score = 0.0;
        let mut reasons = Vec::new();
        if clues.region.sigungu.is_some() || clues.region.emd.is_some() {
            if clues.region.matches(entry.sido(), entry.sigungu()) {
                score += 0.30;
                let label = if entry.sigungu().is_empty() {
                    entry.sido()
                } else {
                    entry.sigungu()
                };
                reasons.push(format!("지역 일치: {label}"));
            }
        } else if clues.region.areas.is_some()
            && clues.region.matches(entry.sido(), entry.sigungu())
        {
            score += 0.16;
            reasons.push(format!("시도 일치: {}", entry.sido()));
        }
        if let Some(dong) = clues.region.dong {
            if dong_kind(entry, dong).is_some() {
                score += 0.08;
                reasons.push(format!("동 일치: {dong}"));
            }
        } else if let Some(emd) = clues.region.emd {
            if entry.emd_name() == emd {
                score += 0.08;
                reasons.push(format!("읍면 일치: {emd}"));
            }
        }
        (score, reasons)
    }
}

fn clamp_score(s: f64) -> f64 {
    s.clamp(0.0, 0.99)
}

fn fmt_num(main_no: u32, sub_no: u32) -> String {
    if sub_no == 0 {
        main_no.to_string()
    } else {
        format!("{main_no}-{sub_no}")
    }
}

/// 도로명·지번 후보의 건물명이 입력의 텍스트나 괄호 참고항목과 맞으면 가산점을 준다.
fn building_bonus(clues: &Clues<'_>, entry: &AddressEntry<'_>, reasons: &mut Vec<String>) -> f64 {
    let mut best = 0.0f64;
    let mut matched = "";
    for bname in entry.building_names() {
        let bk = name_key(bname);
        if bk.is_empty() {
            continue;
        }
        for &tok in clues.text_tokens.iter().chain(clues.references.iter()) {
            let tk = name_key(tok);
            if tk.chars().count() >= 2 && (bk == tk || bk.contains(&tk) || tk.contains(&bk)) {
                let s = if bk == tk { 0.12 } else { 0.08 };
                if s > best {
                    best = s;
                    matched = bname;
                }
            }
        }
    }
    if best > 0.0 {
        reasons.push(format!("건물명 일치: {matched}"));
    }
    best
}

/// `테헤란152`처럼 어간과 건물번호를 붙여 쓴 토큰을 나눈다.
fn split_stem_and_number(tok: &str) -> Option<(&str, (u32, u32))> {
    let split_at = tok
        .char_indices()
        .find(|&(_, c)| c.is_ascii_digit())
        .map(|(i, _)| i)?;
    if split_at == 0 {
        return None;
    }
    let (stem, rest) = tok.split_at(split_at);
    if !stem.chars().all(|c| ('가'..='힣').contains(&c)) {
        return None;
    }
    let num = parse_building_number(strip_beonji(rest).0)?;
    Some((stem, num))
}

/// 도로명 끝의 접미사(`번길`, `안길`, `가길`, `대로`, `로`, `길`)를 뗀 어간.
fn strip_road_suffix(road: &str) -> Option<&str> {
    for suf in ["번길", "안길", "가길", "대로", "로", "길"] {
        if let Some(stem) = road.strip_suffix(suf) {
            if !stem.is_empty() {
                return Some(stem);
            }
        }
    }
    None
}

/// 질의 토큰 `q`와 지역 내 후보 도로명 `cand`의 유사도 (0.0..=1.0)와 매칭 방식 설명.
#[allow(clippy::too_many_arguments)]
fn road_similarity(
    q: &str,
    q_chars: &[char],
    q_jamo: &[u32],
    q_has_digits: bool,
    numbers: &[(u32, u32)],
    cand: &str,
    jamo_buf: &mut Vec<u32>,
    cand_chars: &mut Vec<char>,
) -> (f64, &'static str) {
    // 1. 도로명 접미사 생략 정확 일치 (`테헤란` → `테헤란로`, `중앙` → `중앙로`)
    if strip_road_suffix(cand) == Some(q) {
        return (0.96, "도로명 어간 일치");
    }

    // 2. 앞부분 일치 (`별빛` → `별빛대로` / `별빛대로12번길`)
    if !q_has_digits && cand.starts_with(q) {
        let ratio = (q.len() as f64) / (cand.len() as f64);
        // 입력에 다른 숫자가 있고 후보 가지도로명에 그 숫자가 들어 있으면 강한 일치 (`별빛 12 18-7`)
        let branch_hit = numbers.len() >= 2
            && numbers
                .iter()
                .any(|&(m, s)| s == 0 && cand.contains(&m.to_string()));
        if branch_hit {
            return (0.94, "가지도로명 어간·번호 일치");
        }
        return (0.72 + 0.20 * ratio, "도로명 앞부분 일치");
    }

    // 숫자가 들어간 입력(`빛밸12번길`)은 숫자 열이 같아야 같은 가지도로로 본다.
    if q_has_digits && !digits_match(q, cand) {
        return (0.0, "");
    }

    // 3. 정준 자모 열 OSA 거리 (최대 5타까지 허용)
    to_jamo_into(cand, jamo_buf);
    let max_len = q_jamo.len().max(jamo_buf.len());
    let jamo_limit = (max_len / 3).clamp(2, 5);
    let jamo_sim = jamo_edit_distance_within(q_jamo, jamo_buf, jamo_limit)
        .map_or(0.0, |d| 1.0 - (d as f64) / (max_len as f64));

    // 4. 한글 음절 단위 가중 OSA 거리 (인접 음절 자리 바꿈 + 모음 오타 결합 `빛밸12번길` → `별빛12번길`)
    cand_chars.clear();
    cand_chars.extend(cand.chars());
    let syl_sim = weighted_syllable_similarity(q_chars, cand_chars);

    let best = jamo_sim.max(syl_sim);
    if best > 0.0 {
        (best, "도로명 유사")
    } else {
        (0.0, "")
    }
}

/// 음절 단위 가중 OSA 유사도 (0.0..=1.0).
/// 인접 음절 자리 바꿈은 비용 0.5, 자모 1~2개 차이 음절 치환은 0.35~0.55로 계산한다.
fn weighted_syllable_similarity(a: &[char], b: &[char]) -> f64 {
    let m = a.len();
    let n = b.len();
    if m == 0 || n == 0 || m > 24 || n > 24 || m.abs_diff(n) > 3 {
        return 0.0;
    }
    let mut prev2 = [0.0f64; 25];
    let mut prev1 = [0.0f64; 25];
    let mut curr = [0.0f64; 25];
    for (j, slot) in prev1.iter_mut().enumerate().take(n + 1) {
        *slot = j as f64;
    }
    for i in 1..=m {
        curr[0] = i as f64;
        for j in 1..=n {
            let sub_cost = syllable_sub_cost(a[i - 1], b[j - 1]);
            let mut best = (prev1[j] + 1.0)
                .min(curr[j - 1] + 1.0)
                .min(prev1[j - 1] + sub_cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 0.5);
            }
            curr[j] = best;
        }
        prev2[..=n].copy_from_slice(&prev1[..=n]);
        prev1[..=n].copy_from_slice(&curr[..=n]);
    }
    let dist = prev1[n];
    let denom = m.max(n) as f64;
    (1.0 - dist / denom).max(0.0)
}

fn syllable_sub_cost(a: char, b: char) -> f64 {
    if a == b {
        return 0.0;
    }
    let (Some(ca), Some(cb)) = (decompose_syllable(a), decompose_syllable(b)) else {
        return 1.0;
    };
    let diffs = usize::from(ca.0 != cb.0) + usize::from(ca.1 != cb.1) + usize::from(ca.2 != cb.2);
    match diffs {
        1 => 0.35,
        2 => 0.65,
        _ => 1.0,
    }
}

fn decompose_syllable(c: char) -> Option<(u32, u32, u32)> {
    let code = u32::from(c);
    if !(0xAC00..=0xD7A3).contains(&code) {
        return None;
    }
    let idx = code - 0xAC00;
    Some((idx / (21 * 28), (idx / 28) % 21, idx % 28))
}

fn place_similarity(q: &str, q_jamo: &[u32], cand: &str, jamo_buf: &mut Vec<u32>) -> f64 {
    let stripped = cand
        .split_once('(')
        .map_or(cand, |(base, _)| base)
        .strip_suffix(['동', '리', '가', '읍', '면']);
    if stripped == Some(q) {
        return 0.92;
    }
    to_jamo_into(cand, jamo_buf);
    let max_len = q_jamo.len().max(jamo_buf.len());
    let limit = (max_len / 3).clamp(1, 3);
    jamo_edit_distance_within(q_jamo, jamo_buf, limit)
        .map_or(0.0, |d| 1.0 - (d as f64) / (max_len as f64))
}

/// 반복 비교 전에 미리 정규화해 둔 건물명 질의 (내부 루프에서 힙 할당을 없앤다).
struct BuildingQuery {
    key: String,
    token_keys: Vec<String>,
    chars: Vec<char>,
}

impl BuildingQuery {
    fn new(tokens: &[&str]) -> Self {
        let key = name_key(&tokens.concat());
        let token_keys = tokens
            .iter()
            .map(|t| name_key(t))
            .filter(|k| k.chars().count() >= 2)
            .collect();
        let chars = key.chars().collect();
        Self {
            key,
            token_keys,
            chars,
        }
    }
}

/// 건물명 유사도 (0.0..=1.0): 정확/포함/다중 토큰 순서 포함/2-gram 겹침.
fn building_similarity(q: &BuildingQuery, cand_key: &str, cand_chars: &mut Vec<char>) -> f64 {
    if q.key.is_empty() || cand_key.is_empty() {
        return 0.0;
    }
    if q.key == cand_key {
        return 1.0;
    }
    if cand_key.contains(q.key.as_str()) {
        let ratio = (q.key.len() as f64) / (cand_key.len() as f64);
        return 0.72 + 0.24 * ratio;
    }
    if q.key.contains(cand_key) && cand_key.chars().count() >= 3 {
        let ratio = (cand_key.len() as f64) / (q.key.len() as f64);
        return 0.65 + 0.25 * ratio;
    }
    if q.token_keys.len() >= 2 {
        let mut matched = 0usize;
        for tk in &q.token_keys {
            if cand_key.contains(tk.as_str()) {
                matched += 1;
            }
        }
        if matched > 0 {
            return 0.50 + 0.35 * (matched as f64 / q.token_keys.len() as f64);
        }
    }
    // 한글 음절 2-gram Dice 유사도 (`새빛세차장옆새빛` ↔ `새빛세차장` 등)
    if q.chars.len() >= 3 {
        cand_chars.clear();
        cand_chars.extend(cand_key.chars());
        let cc = cand_chars.as_slice();
        if cc.len() >= 3 {
            // 길이 차이가 너무 크면 Dice ≥ 0.45가 불가능하므로 일찍 건너뛴다.
            let max_overlap = (q.chars.len() - 1).min(cc.len() - 1);
            let denom = q.chars.len() - 1 + cc.len() - 1;
            if (2 * max_overlap) * 100 < denom * 45 {
                return 0.0;
            }
            let mut hits = 0usize;
            for w in q.chars.windows(2) {
                if cc.windows(2).any(|cw| cw == w) {
                    hits += 1;
                }
            }
            if hits > 0 {
                let dice = (2.0 * hits as f64) / (denom as f64);
                if dice >= 0.45 {
                    return dice;
                }
            }
        }
    }
    0.0
}
