//! 테이블 사이의 연결과 검색 색인.
//!
//! 처음 찾을 때 한 번 만들고, 데이터를 더하면 버린다. 해시 맵 대신 정렬한 번호 배열을 써서
//! 전국 데이터에서도 수백MB 안에 들어간다.
//!
//! - 연결: 관리번호 순으로 정렬한 도로명주소·지번·부가정보를 나란히 훑어 짝을 찾는다.
//! - 이름별 목록(도로명 → 주소, 장소 → 지번, 행정동 → 지번): 문자열 풀 번호가 촘촘한 정수라서
//!   계수 정렬로 나누고, 번호마다 시작 위치를 둔다.
//! - 시군구를 가리키는 이름(`수원시`, `팔달구`, `종로` 등) → 시군구명: 시군구명에서 만든다. 약칭은 주소DB
//!   문자열 풀에 없는 문자열이라 작은 풀을 따로 둔다.
//! - 건물명 → 주소: 시군구 건물명과 건축물대장 건물명의 비교 키(`detail::name_key`)로 찾는다. 키도 따로 풀에 둔다.

use std::ops::Range;
use std::sync::OnceLock;

use crate::db::AddressDb;
use crate::model::EmdKind;
use crate::pool::{EMPTY, StrPool, Sym};

/// 짝이 없음.
pub(crate) const NONE: u32 = u32::MAX;

// 이름 종류. `Index::kinds`의 비트다.
/// 시도명
pub(crate) const SIDO: u8 = 1;
/// 시군구명
pub(crate) const SIGUNGU: u8 = 1 << 1;
/// 도로명주소 본문에 들어가는 읍면 이름 (읍면동구분 0)
pub(crate) const EUP_MYEON: u8 = 1 << 2;
/// 지번의 법정읍면동·법정리 이름
pub(crate) const PLACE: u8 = 1 << 3;
/// 폐지되지 않은 도로명주소가 있는 도로명
pub(crate) const ROAD: u8 = 1 << 4;
/// 부가정보의 행정동명
pub(crate) const ADMIN: u8 = 1 << 5;

#[derive(Debug, Default, Clone)]
pub(crate) struct Index {
    /// 도로명주소마다 도로명코드 행 번호. 짝이 없으면 [`NONE`].
    pub road_of: Vec<u32>,
    /// 도로명주소마다 부가정보 행 번호. 없으면 [`NONE`]. 같은 관리번호가 여럿이면 나중 행.
    pub extra_of: Vec<u32>,
    /// 지번 행 번호를 관리번호 순으로 (같은 관리번호 안에서는 파일 순서)
    pub(crate) jibun_order: Vec<u32>,
    /// 도로명주소마다 `jibun_order`에서 그 주소의 지번 범위
    pub(crate) jibun_range: Vec<(u32, u32)>,
    /// 검색 대상 도로명주소(폐지되지 않고 도로명코드 짝이 있는 것)를 도로명별로 (도로명 안에서는 파일 순서)
    pub(crate) by_road: Vec<u32>,
    /// 이름 번호마다 `by_road`의 시작 위치. 길이는 이름 수 + 1.
    pub(crate) road_start: Vec<u32>,
    /// 검색 대상 도로명주소의 (지번 행, 도로명주소 행)을 장소별로, 장소 안에서는 (산, 본번, 부번, 주소) 순으로
    pub(crate) by_jibun: Vec<(u32, u32)>,
    /// 이름 번호마다 `by_jibun`의 시작 위치. 길이는 이름 수 + 1.
    pub(crate) place_start: Vec<u32>,
    /// `by_jibun`과 같은 짝을 행정동별로. 법정리가 없고 법정동이 행정동과 다른 지번만 둔다
    /// (같으면 `by_jibun`에서 찾는다). 정렬은 `by_jibun`과 같다.
    pub(crate) by_admin: Vec<(u32, u32)>,
    /// 이름 번호마다 `by_admin`의 시작 위치. 길이는 이름 수 + 1.
    pub(crate) admin_start: Vec<u32>,
    /// 이름 번호마다 종류 비트 ([`SIDO`] 등)
    pub(crate) kinds: Vec<u8>,
    /// 시군구를 가리키는 이름. [`sigungu_keys`] 참고
    pub(crate) sigungu_keys: StrPool,
    /// `sigungu_keys`의 이름 번호마다 그 이름이 가리키는 시군구명 번호 (시군구명 순)
    pub(crate) sigungu_targets: Vec<Box<[Sym]>>,
    /// 건물명의 비교 키 (`detail::name_key`). 한글이나 영문이 있는 키만 둔다 (`1`, `101-1` 같은 이름은 찾지 않는다).
    pub(crate) building_keys: StrPool,
    /// 검색 대상 도로명주소를 건물명 키별로 (키 안에서는 파일 순서)
    pub(crate) by_building: Vec<u32>,
    /// `building_keys`의 번호마다 `by_building`의 시작 위치. 길이는 키 수 + 1.
    pub(crate) building_start: Vec<u32>,
}

/// 오타를 고쳐 읽을 때 견줄 이름(도로명·법정동·법정리·행정동)의 색인.
///
/// - `by_key`: 이름마다 한글 음절을 하나씩 비운 키(`세종대로` → `_종대로`, `세_대로`, `세종_로`, `세종대_`).
///   한 글자만 다른 두 이름은 그 글자를 비운 키가 같으므로 적은 이름의 키로 찾은 이름만 견주면 된다.
/// - `by_deleted`: 끝 글자가 아닌 한글 음절 하나를 뺀 키(`세종대로` → `종대로`, `세대로`, `세종로`).
///   한 글자가 빠진 입력 자체의 해시로 찾으면 원래 이름 후보가 바로 나온다.
///
/// 캐시에 넣지 않고 처음 쓸 때 만든다.
#[derive(Debug, Default, Clone)]
pub(crate) struct TypoIndex {
    /// 한 글자를 비운 키의 (해시, 이름 번호). 해시 순.
    by_key: Vec<(u32, Sym)>,
    /// 끝 글자가 아닌 한글 음절 하나를 뺀 키의 (해시, 이름 번호). 해시 순.
    by_deleted: Vec<(u32, Sym)>,
    /// 지역(시군구, 단층제 시도는 시도)별 도로명: (지역 번호, 도로명 번호). 정렬·중복 제거됨.
    roads_by_area: Vec<(Sym, Sym)>,
    /// 지역(시군구, 단층제 시도는 시도)별 법정동·법정리·행정동: (지역 번호, 장소 번호). 정렬·중복 제거됨.
    places_by_area: Vec<(Sym, Sym)>,
    /// 지역(시군구, 단층제 시도는 시도)별 건물명 키: (지역 번호, `building_keys` 번호).
    /// 전국 건물명 키가 많아 건물명 유사 검색을 처음 쓸 때 만든다.
    buildings_by_area: OnceLock<Vec<(Sym, Sym)>>,
    /// 한자로 구별된 법정리 이름: (괄호 앞 이름, 전체 이름 번호). 이름 순.
    hanja_places: Vec<(String, Sym)>,
    /// 주소DB에 있는 공식 시도명 번호 목록.
    sidos: Vec<Sym>,
}

impl TypoIndex {
    pub fn build(db: &AddressDb) -> TypoIndex {
        let index = db.index();
        let mut by_key = Vec::new();
        let mut by_deleted = Vec::new();
        let mut sidos = Vec::new();
        for sym in 0..crate::db::to_u32(db.names.len()) {
            let kinds = index.kinds_of(sym);
            if kinds & SIDO != 0 {
                sidos.push(sym);
            }
            if kinds & (ROAD | PLACE | ADMIN) != 0 {
                let name = db.names.get(sym);
                by_key.extend(blank_keys(name).map(|key| (key, sym)));
                by_deleted.extend(deleted_keys(name).map(|key| (key, sym)));
            }
        }
        by_key.sort_unstable();
        by_key.shrink_to_fit();
        by_deleted.sort_unstable();
        by_deleted.dedup();
        by_deleted.shrink_to_fit();

        let area_of = |sido: Sym, sigungu: Sym| if sigungu != EMPTY { sigungu } else { sido };

        let mut roads_by_area = Vec::with_capacity(db.roads.len() / 2);
        for road in &db.roads {
            if index.kinds_of(road.road_name) & ROAD != 0 {
                roads_by_area.push((area_of(road.sido, road.sigungu), road.road_name));
            }
        }
        roads_by_area.sort_unstable();
        roads_by_area.dedup();
        roads_by_area.shrink_to_fit();

        let mut places_by_area = Vec::with_capacity(db.jibun_places.len() * 2);
        let mut hanja_places = Vec::new();
        for jp in &db.jibun_places {
            let area = area_of(jp.sido, jp.sigungu);
            let name = jp.name();
            if index.kinds_of(name) & PLACE != 0 {
                places_by_area.push((area, name));
                if let Some((base, _)) = db.names.get(name).split_once('(') {
                    if !base.is_empty() {
                        hanja_places.push((base.to_owned(), name));
                    }
                }
            }
            if jp.legal_emd != EMPTY
                && jp.legal_emd != name
                && index.kinds_of(jp.legal_emd) & PLACE != 0
            {
                places_by_area.push((area, jp.legal_emd));
            }
        }
        for sym in 0..crate::db::to_u32(db.names.len()) {
            if index.kinds_of(sym) & ADMIN == 0 {
                continue;
            }
            let r = range(&index.admin_start, sym);
            let mut prev_area = NONE;
            for &(_, addr_i) in &index.by_admin[r] {
                let road_i = index.road_of[addr_i as usize];
                if road_i == NONE {
                    continue;
                }
                let road = &db.roads[road_i as usize];
                let area = area_of(road.sido, road.sigungu);
                if area != prev_area {
                    places_by_area.push((area, sym));
                    prev_area = area;
                }
            }
        }
        places_by_area.sort_unstable();
        places_by_area.dedup();
        places_by_area.shrink_to_fit();

        hanja_places.sort_unstable();
        hanja_places.dedup();
        hanja_places.shrink_to_fit();

        TypoIndex {
            by_key,
            by_deleted,
            roads_by_area,
            places_by_area,
            buildings_by_area: OnceLock::new(),
            hanja_places,
            sidos,
        }
    }

    /// `name`과 한글 음절 하나를 빼고 같은 이름의 번호. 해시만 같은 이름이 섞일 수 있다.
    pub fn one_syllable_apart<'a>(&'a self, name: &'a str) -> impl Iterator<Item = Sym> + 'a {
        blank_keys(name).flat_map(|key| lookup_hash(&self.by_key, key))
    }

    /// 끝 글자가 아닌 한글 음절 하나를 뺐을 때 `name`과 같아지는 이름의 번호.
    /// 해시만 같은 이름이 섞일 수 있으므로 부르는 쪽에서 문자열을 다시 확인한다.
    pub fn one_syllable_longer(&self, name: &str) -> impl Iterator<Item = Sym> + '_ {
        lookup_hash(&self.by_deleted, fnv_chars(name.chars()))
    }

    /// 지정한 지역(시군구 또는 단층제 시도)에 속한 활성 도로명 번호 목록.
    pub fn roads_in_area(&self, area: Sym) -> impl Iterator<Item = Sym> + '_ {
        lookup_pair(&self.roads_by_area, area)
    }

    /// 지정한 지역(시군구 또는 단층제 시도)에 속한 법정동·법정리·행정동 번호 목록.
    pub fn places_in_area(&self, area: Sym) -> impl Iterator<Item = Sym> + '_ {
        lookup_pair(&self.places_by_area, area)
    }

    /// 지정한 지역(시군구 또는 단층제 시도)에 속한 건물명 키(`building_keys`) 번호 목록.
    pub fn buildings_in_area(&self, db: &AddressDb, area: Sym) -> impl Iterator<Item = Sym> + '_ {
        let table = self
            .buildings_by_area
            .get_or_init(|| build_buildings_by_area(db));
        lookup_pair(table, area)
    }

    /// 괄호 앞 이름이 `base`인 한자 구별 법정리 이름 번호 목록 (`평사리` → `평사리(坪沙)`, `평사리(平沙)`).
    pub fn hanja_places_for<'a>(&'a self, base: &'a str) -> impl Iterator<Item = Sym> + 'a {
        let start = self
            .hanja_places
            .partition_point(|(k, _)| k.as_str() < base);
        self.hanja_places[start..]
            .iter()
            .take_while(move |(k, _)| k == base)
            .map(|&(_, sym)| sym)
    }

    /// 지정한 동·리 이름이 속한 지역 번호 목록.
    pub fn areas_of_place(&self, place: Sym) -> Vec<Sym> {
        let mut out = Vec::new();
        for &(area, p) in &self.places_by_area {
            if p == place && out.last().copied() != Some(area) {
                out.push(area);
            }
        }
        out
    }

    /// 주소DB의 공식 시도명 번호 목록.
    pub fn sidos(&self) -> &[Sym] {
        &self.sidos
    }
}

fn build_buildings_by_area(db: &AddressDb) -> Vec<(Sym, Sym)> {
    let index = db.index();
    let area_of = |sido: Sym, sigungu: Sym| if sigungu != EMPTY { sigungu } else { sido };
    let mut buildings_by_area = Vec::with_capacity(index.building_keys.len());
    for bsym in 1..crate::db::to_u32(index.building_keys.len()) {
        let r = range(&index.building_start, bsym);
        let mut prev_area = NONE;
        for &addr_i in &index.by_building[r] {
            let road_i = index.road_of[addr_i as usize];
            if road_i == NONE {
                continue;
            }
            let road = &db.roads[road_i as usize];
            let area = area_of(road.sido, road.sigungu);
            if area != prev_area {
                buildings_by_area.push((area, bsym));
                prev_area = area;
            }
        }
    }
    buildings_by_area.sort_unstable();
    buildings_by_area.dedup();
    buildings_by_area.shrink_to_fit();
    buildings_by_area
}

fn lookup_pair(table: &[(Sym, Sym)], key: Sym) -> impl Iterator<Item = Sym> + '_ {
    let start = table.partition_point(|&(k, _)| k < key);
    table[start..]
        .iter()
        .take_while(move |&&(k, _)| k == key)
        .map(|&(_, sym)| sym)
}

fn lookup_hash(table: &[(u32, Sym)], key: u32) -> impl Iterator<Item = Sym> + '_ {
    let start = table.partition_point(|&(k, _)| k < key);
    table[start..]
        .iter()
        .take_while(move |&&(k, _)| k == key)
        .map(|&(_, sym)| sym)
}

fn fnv_chars(chars: impl Iterator<Item = char>) -> u32 {
    let hash = chars.fold(0xcbf2_9ce4_8422_2325_u64, |hash, c| {
        (hash ^ u64::from(u32::from(c))).wrapping_mul(0x0100_0000_01b3)
    });
    (hash ^ (hash >> 32)) as u32
}

/// 한글 음절을 하나씩 비운 키의 해시 (FNV-1a).
fn blank_keys(name: &str) -> impl Iterator<Item = u32> + '_ {
    let syllable = |c: char| ('가'..='힣').contains(&c);
    name.char_indices()
        .filter(move |&(_, c)| syllable(c))
        .map(move |(at, _)| {
            fnv_chars(
                name.char_indices()
                    .map(move |(i, c)| if i == at { '_' } else { c }),
            )
        })
}

/// 끝 글자가 아닌 한글 음절을 하나씩 뺀 키의 해시 (FNV-1a).
/// 빠짐 교정은 적은 이름에 한글 음절이 2개 이상일 때만 찾으므로 원래 이름은 3음절 이상만 넣는다.
fn deleted_keys(name: &str) -> impl Iterator<Item = u32> + '_ {
    let syllable = |c: char| ('가'..='힣').contains(&c);
    let enough = name.chars().filter(|&c| syllable(c)).count() >= 3;
    name.char_indices()
        .filter(move |&(at, c)| enough && syllable(c) && at + c.len_utf8() < name.len())
        .map(move |(at, _)| {
            fnv_chars(
                name.char_indices()
                    .filter(move |&(i, _)| i != at)
                    .map(|(_, c)| c),
            )
        })
}

impl Index {
    pub fn build(db: &AddressDb) -> Index {
        let n_addr = db.addrs.len();
        let road_of: Vec<u32> = db
            .addrs
            .iter()
            .map(|a| db.road_index(a.road_key).unwrap_or(NONE))
            .collect();

        // 1. 관리번호로 연결한다. 파일이 대개 관리번호 순이라 정렬이 빠르다.
        let addr_order = order_by_key(&db.addr_mgmt);
        let mut extra_of = vec![NONE; n_addr];
        join(
            &addr_order,
            &db.addr_mgmt,
            &order_by_key(&db.extra_mgmt),
            &db.extra_mgmt,
            |addrs, extras| {
                for &a in addrs {
                    extra_of[a as usize] = extras[extras.len() - 1];
                }
            },
        );
        let jibun_order = order_by_key(&db.jibun_mgmt);
        let mut jibun_range = vec![(0, 0); n_addr];
        join(
            &addr_order,
            &db.addr_mgmt,
            &jibun_order,
            &db.jibun_mgmt,
            |addrs, jibuns| {
                let start = offset(&jibun_order, jibuns);
                let range = (start, start + crate::db::to_u32(jibuns.len()));
                for &a in addrs {
                    jibun_range[a as usize] = range;
                }
            },
        );
        drop(addr_order);
        let jibuns_of = |i: u32| {
            let (start, end) = jibun_range[i as usize];
            &jibun_order[start as usize..end as usize]
        };

        // 2. 이름 종류
        let names = db.names.len();
        let mut kinds = vec![0u8; names];
        for road in &db.roads {
            kinds[road.sido as usize] |= SIDO;
            if road.sigungu != EMPTY {
                kinds[road.sigungu as usize] |= SIGUNGU;
            }
            if road.emd_kind == EmdKind::EupMyeon && road.emd_name != EMPTY {
                kinds[road.emd_name as usize] |= EUP_MYEON;
            }
        }
        let active: Vec<u32> = (0..crate::db::to_u32(n_addr))
            .filter(|&i| !db.addrs[i as usize].abolished && road_of[i as usize] != NONE)
            .collect();
        let road_name = |i: u32| db.roads[road_of[i as usize] as usize].road_name;
        let place_of = |j: u32| &db.jibun_places[db.jibuns[j as usize].place as usize];
        let admin_of = |i: u32| match extra_of[i as usize] {
            NONE => EMPTY,
            e => db.extras[e as usize].admin_dong,
        };
        for &i in &active {
            kinds[road_name(i) as usize] |= ROAD;
            if admin_of(i) != EMPTY {
                kinds[admin_of(i) as usize] |= ADMIN;
            }
            for &j in jibuns_of(i) {
                let place = place_of(j);
                // 법정읍면동 이름도 알아볼 수 있게 등록한다 (`가상읍 가상리 456`의 `가상읍`).
                kinds[place.legal_emd as usize] |= PLACE;
                kinds[place.name() as usize] |= PLACE;
            }
        }

        // 3. 도로명 → 도로명주소
        let (by_road, road_start) = bucket(names, active.iter().map(|&i| (road_name(i), i)));

        // 4. 장소 → 지번
        let pairs = active.iter().flat_map(|&i| {
            jibuns_of(i)
                .iter()
                .map(move |&j| (place_of(j).name(), (j, i)))
        });
        let (mut by_jibun, place_start) = bucket(names, pairs);
        sort_by_number(db, &mut by_jibun, &place_start);

        // 5. 행정동 → 지번. 동 지역에서 행정동이 법정동과 다른 지번만 (`역삼1동` → 법정동 `역삼동`).
        let pairs = active.iter().flat_map(|&i| {
            let admin = admin_of(i);
            jibuns_of(i)
                .iter()
                .filter(move |&&j| {
                    let place = place_of(j);
                    admin != EMPTY && place.legal_ri == EMPTY && place.legal_emd != admin
                })
                .map(move |&j| (admin, (j, i)))
        });
        let (mut by_admin, admin_start) = bucket(names, pairs);
        sort_by_number(db, &mut by_admin, &admin_start);
        let (sigungu_keys, sigungu_targets) = sigungu_keys(db, &kinds);

        // 6. 건물명 → 도로명주소
        let mut building_keys = StrPool::default();
        let mut pairs: Vec<(Sym, u32)> = Vec::new();
        for &i in &active {
            let e = extra_of[i as usize];
            if e == NONE {
                continue;
            }
            let mut first = None;
            for name in [
                db.extras[e as usize].building_name,
                db.other_registry_name(e),
            ] {
                if name == EMPTY {
                    continue;
                }
                let key = crate::detail::name_key(db.names.get(name));
                if !key.chars().any(char::is_alphabetic) {
                    continue;
                }
                let sym = building_keys.intern(&key);
                // 두 건물명의 키가 같으면 한 번만 넣는다.
                if first != Some(sym) {
                    pairs.push((sym, i));
                    first = Some(sym);
                }
            }
        }
        building_keys.shrink_to_fit();
        let (by_building, building_start) = bucket(building_keys.len(), pairs.iter().copied());
        drop(pairs);

        Index {
            road_of,
            extra_of,
            jibun_order,
            jibun_range,
            by_road,
            road_start,
            by_jibun,
            place_start,
            by_admin,
            admin_start,
            kinds,
            sigungu_keys,
            sigungu_targets,
            building_keys,
            by_building,
            building_start,
        }
    }

    /// 시군구 건물명이나 건축물대장 건물명의 비교 키(`detail::name_key`)가 `key`인 검색 대상 도로명주소.
    pub fn buildings_named(&self, key: &str) -> &[u32] {
        match self.building_keys.lookup(key) {
            Some(sym) => self.buildings_by_sym(sym),
            None => &[],
        }
    }

    /// 건물명 키 번호 `sym`에 해당하는 검색 대상 도로명주소.
    pub fn buildings_by_sym(&self, sym: Sym) -> &[u32] {
        &self.by_building[range(&self.building_start, sym)]
    }

    /// `name`이 가리키는 시군구명 번호 (시군구명 순). 시군구를 가리키는 이름이 아니면 비어 있다.
    pub fn sigungus_named(&self, name: &str) -> &[Sym] {
        self.sigungu_keys
            .lookup(name)
            .and_then(|key| self.sigungu_targets.get(key as usize))
            .map_or(&[], |syms| syms)
    }

    /// 이름 번호의 종류 비트. 검색에 쓰는 이름이 아니면 0.
    pub fn kinds_of(&self, sym: Sym) -> u8 {
        self.kinds.get(sym as usize).copied().unwrap_or(0)
    }

    /// 도로명주소 `i`의 지번 행 번호.
    pub fn jibuns_of(&self, i: u32) -> &[u32] {
        let (start, end) = self.jibun_range[i as usize];
        &self.jibun_order[start as usize..end as usize]
    }

    /// 도로명이 `road`인 검색 대상 도로명주소.
    pub fn on_road(&self, road: Sym) -> &[u32] {
        &self.by_road[range(&self.road_start, road)]
    }

    /// 장소 `place`에서 지번이 (산 여부, 본번, 부번)인 (지번 행, 도로명주소 행). 주소 순으로 정렬되어 있다.
    pub fn jibun_hits(
        &self,
        db: &AddressDb,
        place: Sym,
        number: (bool, u32, u32),
    ) -> &[(u32, u32)] {
        same_number(db, &self.by_jibun[range(&self.place_start, place)], number)
    }

    /// 행정동 `admin` 안에서 지번이 (산 여부, 본번, 부번)인 (지번 행, 도로명주소 행).
    /// 법정동이 `admin`과 다른 지번만 돌려준다. 같은 지번은 [`Self::jibun_hits`]가 돌려준다.
    pub fn admin_jibun_hits(
        &self,
        db: &AddressDb,
        admin: Sym,
        number: (bool, u32, u32),
    ) -> &[(u32, u32)] {
        same_number(db, &self.by_admin[range(&self.admin_start, admin)], number)
    }
}

/// 시군구를 가리키는 이름 → 시군구명 번호 목록을 만든다. 시군구명마다 아래 이름을 둔다.
///
/// - 시군구명 그대로 (`종로구`, `수원시 팔달구`)
/// - 일반구가 있는 시는 시 이름과 구 이름 각각 (`수원시`, `팔달구`)
/// - 위 이름에서 끝의 `시`·`군`·`구`를 뗀 약칭 (`종로`, `수원`, `팔달`). 한 글자만 남으면 (`중구`) 두지 않는다.
fn sigungu_keys(db: &AddressDb, kinds: &[u8]) -> (StrPool, Vec<Box<[Sym]>>) {
    fn short(word: &str) -> Option<&str> {
        word.strip_suffix(['시', '군', '구'])
            .filter(|s| s.chars().count() >= 2)
    }
    let mut keys = StrPool::default();
    let mut targets: Vec<Vec<Sym>> = Vec::new();
    for (sym, _) in kinds.iter().enumerate().filter(|(_, k)| *k & SIGUNGU != 0) {
        let sym = crate::db::to_u32(sym);
        let name = db.names.get(sym);
        let words: Vec<&str> = name.split(' ').collect();
        let mut add = |key: &str| {
            let key = keys.intern(key) as usize;
            if targets.len() <= key {
                targets.resize_with(key + 1, Vec::new);
            }
            targets[key].push(sym);
        };
        add(name);
        if words.len() > 1 {
            words.iter().for_each(|w| add(w));
        }
        words.iter().filter_map(|w| short(w)).for_each(&mut add);
    }
    let targets = targets
        .into_iter()
        .map(|mut syms| {
            syms.sort_unstable_by_key(|&sym| db.names.get(sym));
            syms.dedup();
            syms.into_boxed_slice()
        })
        .collect();
    (keys, targets)
}

fn jibun_number(db: &AddressDb, j: u32) -> (bool, u32, u32) {
    let r = &db.jibuns[j as usize];
    (r.is_mountain, r.main_no, r.sub_no)
}

/// 이름별 (지번 행, 도로명주소 행) 목록을 이름마다 (지번, 주소) 순으로 정렬한다.
fn sort_by_number(db: &AddressDb, items: &mut [(u32, u32)], starts: &[u32]) {
    for w in starts.windows(2) {
        let bucket = &mut items[w[0] as usize..w[1] as usize];
        if bucket.len() > 1 {
            bucket.sort_unstable_by_key(|&(j, i)| (jibun_number(db, j), i));
        }
    }
}

/// [`sort_by_number`]로 정렬한 목록에서 지번이 `number`인 범위.
fn same_number<'b>(
    db: &AddressDb,
    bucket: &'b [(u32, u32)],
    number: (bool, u32, u32),
) -> &'b [(u32, u32)] {
    let lo = bucket.partition_point(|&(j, _)| jibun_number(db, j) < number);
    let hi = bucket.partition_point(|&(j, _)| jibun_number(db, j) <= number);
    &bucket[lo..hi]
}

fn range(starts: &[u32], sym: Sym) -> Range<usize> {
    match (starts.get(sym as usize), starts.get(sym as usize + 1)) {
        (Some(&s), Some(&e)) => s as usize..e as usize,
        _ => 0..0,
    }
}

/// 행 번호를 키 순으로 정렬한다. 키가 같으면 원래 순서를 지킨다.
fn order_by_key(keys: &[u128]) -> Vec<u32> {
    let mut order: Vec<u32> = (0..crate::db::to_u32(keys.len())).collect();
    order.sort_by_key(|&i| keys[i as usize]);
    order
}

/// `inner`가 `outer` 안의 어디서 시작하는지.
fn offset(outer: &[u32], inner: &[u32]) -> u32 {
    let at = (inner.as_ptr() as usize - outer.as_ptr() as usize) / std::mem::size_of::<u32>();
    crate::db::to_u32(at)
}

/// 키 순으로 정렬한 두 목록을 나란히 훑는다. 같은 키마다 `f(왼쪽 행들, 오른쪽 행들)`을 부른다.
fn join(
    left: &[u32],
    left_key: &[u128],
    right: &[u32],
    right_key: &[u128],
    mut f: impl FnMut(&[u32], &[u32]),
) {
    let run = |order: &[u32], keys: &[u128], from: usize| {
        let key = keys[order[from] as usize];
        from + order[from..]
            .iter()
            .take_while(|&&i| keys[i as usize] == key)
            .count()
    };
    let (mut l, mut r) = (0, 0);
    while l < left.len() && r < right.len() {
        let (lk, rk) = (left_key[left[l] as usize], right_key[right[r] as usize]);
        match lk.cmp(&rk) {
            std::cmp::Ordering::Less => l += 1,
            std::cmp::Ordering::Greater => r += 1,
            std::cmp::Ordering::Equal => {
                let (l_end, r_end) = (run(left, left_key, l), run(right, right_key, r));
                f(&left[l..l_end], &right[r..r_end]);
                (l, r) = (l_end, r_end);
            }
        }
    }
}

/// (이름 번호, 값)을 이름 번호별로 모은다 (계수 정렬). 같은 이름 안에서는 들어온 순서를 지킨다.
///
/// 돌려주는 `starts[k]..starts[k + 1]`이 이름 번호 `k`의 범위다.
fn bucket<T: Copy + Default>(
    names: usize,
    items: impl Iterator<Item = (Sym, T)> + Clone,
) -> (Vec<T>, Vec<u32>) {
    let mut starts = vec![0u32; names + 1];
    for (sym, _) in items.clone() {
        starts[sym as usize + 1] += 1;
    }
    for k in 1..starts.len() {
        starts[k] += starts[k - 1];
    }
    let mut out = vec![T::default(); starts[names] as usize];
    let mut next = starts.clone();
    for (sym, value) in items {
        let at = &mut next[sym as usize];
        out[*at as usize] = value;
        *at += 1;
    }
    (out, starts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_matches_equal_keys_in_runs() {
        let left_key = [5u128, 1, 3, 3];
        let right_key = [3u128, 9, 1, 3];
        let left = order_by_key(&left_key);
        let right = order_by_key(&right_key);
        let mut pairs = Vec::new();
        join(&left, &left_key, &right, &right_key, |l, r| {
            pairs.push((l.to_vec(), r.to_vec()));
        });
        assert_eq!(
            pairs,
            [(vec![1], vec![2]), (vec![2, 3], vec![0, 3])],
            "키 1과 3만 짝이 있고, 같은 키 안에서는 원래 순서를 지킨다"
        );
    }

    #[test]
    fn bucket_groups_by_name_keeping_order() {
        let items = [(2u32, 'a'), (0, 'b'), (2, 'c'), (1, 'd')];
        let (out, starts) = bucket(3, items.iter().copied());
        assert_eq!(out, ['b', 'd', 'a', 'c']);
        assert_eq!(starts, [0, 1, 2, 4]);
        assert_eq!(range(&starts, 2), 2..4);
        assert_eq!(range(&starts, 7), 0..0);
    }
}
