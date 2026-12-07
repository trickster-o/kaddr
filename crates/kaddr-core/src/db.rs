//! 메모리에 올린 주소DB와 조회 기능.
//!
//! 전국 데이터(도로명주소 약 640만 건, 지번 약 820만 건)를 2GB 안에 올리려고 줄여서 저장한다.
//!
//! - 문자열은 문자열 풀에 한 번만 두고 번호로 가리킨다 (`pool` 모듈).
//! - 관리번호와 도로명코드는 숫자로 바꿔 저장한다.
//! - 검색과 표기에 쓰지 않는 필드(로마자, 변경 이력, 고시일자 등)는 올리지 않는다.
//!   원본 레코드 전체가 필요하면 [`crate::parse::visit_text`]로 읽는다.
//! - 테이블 사이의 연결과 검색 색인은 처음 찾을 때 한 번 만든다 (`index` 모듈).
//!
//! 저장 구조 설명: `docs/design.md`

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::cache::CacheMeta;
use crate::error::{Error, Result};
use crate::format::{self, EnglishRoadParts, RoadParts};
use crate::index::{Index, NONE, TypoIndex};
use crate::model::{BuildingLevel, EmdKind, Jibun};
use crate::parse::{self, Ctx, FileKind, Row};
use crate::pool::{EMPTY, StrPool, Sym};

/// 테이블별 건수.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// 도로명코드 행 수. (도로명코드, 읍면동일련번호)가 같은 행은 나중 것 하나로 센다.
    pub road_codes: usize,
    pub road_addresses: usize,
    pub jibuns: usize,
    pub extra_infos: usize,
    /// 도로명코드 테이블에서 짝을 찾지 못한 도로명주소 수. 0이 정상이다.
    pub orphan_addresses: usize,
}

/// 폴더를 읽은 결과.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// 읽은 파일, 판별한 종류, 행 수
    pub loaded: Vec<(PathBuf, FileKind, usize)>,
    /// 주소DB 형식이 아니라서 건너뛴 파일
    pub skipped: Vec<PathBuf>,
}

/// 도로명코드 한 행 (쓰는 필드만).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoadRec {
    pub road_name: Sym,
    pub sido: Sym,
    pub sigungu: Sym,
    pub emd_name: Sym,
    pub road_name_roman: Sym,
    pub sido_roman: Sym,
    pub sigungu_roman: Sym,
    pub emd_name_roman: Sym,
    pub emd_kind: EmdKind,
}

/// 도로명주소 한 행 (쓰는 필드만). 관리번호는 `AddressDb::addr_mgmt`에 따로 둔다.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AddrRec {
    /// 짝이 되는 도로명코드 행의 키 ([`road_key`])
    pub road_key: u64,
    pub main_no: u32,
    pub sub_no: u32,
    /// 기초구역번호
    pub zone: Sym,
    pub level: BuildingLevel,
    pub abolished: bool,
}

/// 지번의 지역 이름 묶음. 같은 묶음이 수십만 번 되풀이되어 번호 하나로 가리킨다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct JibunPlace {
    pub sido: Sym,
    pub sigungu: Sym,
    pub legal_emd: Sym,
    pub legal_ri: Sym,
}

impl JibunPlace {
    /// 지번이 놓인 장소 이름: 법정리가 있으면 법정리, 없으면 법정읍면동.
    pub fn name(&self) -> Sym {
        if self.legal_ri == EMPTY {
            self.legal_emd
        } else {
            self.legal_ri
        }
    }
}

/// 지번 한 행 (쓰는 필드만). 관리번호는 `AddressDb::jibun_mgmt`에 따로 둔다.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JibunRec {
    /// `AddressDb::jibun_places`의 번호
    pub place: u32,
    pub main_no: u32,
    pub sub_no: u32,
    pub is_mountain: bool,
    pub is_representative: bool,
}

/// 부가정보 한 행 (쓰는 필드만). 관리번호는 `AddressDb::extra_mgmt`에 따로 둔다.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExtraRec {
    /// 시군구 건물명
    pub building_name: Sym,
    /// 행정동명
    pub admin_dong: Sym,
    pub is_apartment: bool,
    /// 건축물대장 건물명
    pub registry: Registry,
}

/// 부가정보의 건축물대장 건물명이 어디 있는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Registry {
    /// 비어 있다.
    Empty,
    /// 시군구 건물명과 같다.
    Same,
    /// 시군구 건물명과 달라서 `AddressDb::registry_names`에 있다.
    Other,
}

/// 주소DB 전체.
#[derive(Debug, Default, Clone)]
pub struct AddressDb {
    pub(crate) names: StrPool,
    pub(crate) roads: Vec<RoadRec>,
    /// [`road_key`] → `roads`의 번호
    pub(crate) road_by_key: HashMap<u64, u32>,
    /// 도로명주소 관리번호 ([`mgmt_key`]). `addrs`와 같은 순서다.
    pub(crate) addr_mgmt: Vec<u128>,
    pub(crate) addrs: Vec<AddrRec>,
    pub(crate) jibun_mgmt: Vec<u128>,
    pub(crate) jibuns: Vec<JibunRec>,
    pub(crate) jibun_places: Vec<JibunPlace>,
    pub(crate) jibun_place_ids: HashMap<JibunPlace, u32>,
    /// 지번 장소별 법정동코드(10자리 숫자). `jibun_places`와 같은 순서다.
    /// 0이면 알 수 없다(코드가 비었거나, 같은 장소에 서로 다른 코드가 들어왔거나, 코드가 없는 옛 캐시).
    pub(crate) jibun_place_codes: Vec<u64>,
    pub(crate) extra_mgmt: Vec<u128>,
    pub(crate) extras: Vec<ExtraRec>,
    /// 건축물대장 건물명이 비어 있지 않고 시군구 건물명과 다른 부가정보의 (행 번호, 건축물대장 건물명).
    /// 전국 2.5만 건(부가정보의 0.4%)뿐이라 행마다 두지 않는다. 행 번호 순이다.
    pub(crate) registry_names: Vec<(u32, Sym)>,
    /// 처음 찾을 때 만든다. 데이터를 더하면 지운다.
    pub(crate) index: OnceLock<Index>,
    /// 도로명 오타를 처음 고쳐 읽을 때 만든다. 데이터를 더하면 지운다.
    pub(crate) typo_index: OnceLock<TypoIndex>,
    /// 관리번호 순으로 정렬한 `addrs` 행 번호. 관리번호로 처음 찾을 때 만든다. 데이터를 더하면 지운다.
    pub(crate) mgmt_order: OnceLock<Vec<u32>>,
    /// 이전 판에서 바뀌거나 없어진 도로명주소 기록. 캐시에는 넣지 않고 따로 붙인다.
    pub(crate) history: crate::history::AddressHistory,
    /// 캐시 버전, 기준일, 빌드 시각, 원본 건수 요약 등 메타데이터.
    pub(crate) meta: CacheMeta,
}

/// 도로명주소 한 건. 주소DB 안의 값을 가리키기만 하므로 복사해도 싸다.
#[derive(Clone, Copy)]
pub struct AddressEntry<'a> {
    db: &'a AddressDb,
    /// 도로명주소 행 번호
    i: u32,
    /// 도로명코드 행 번호
    road: u32,
}

/// 지번 한 건.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JibunRef<'a> {
    /// 시도명
    pub sido: &'a str,
    /// 시군구명
    pub sigungu: &'a str,
    /// 법정읍면동명
    pub legal_emd: &'a str,
    /// 법정리명. 없으면 빈 문자열.
    pub legal_ri: &'a str,
    /// 산 여부
    pub is_mountain: bool,
    /// 지번본번 (번지)
    pub main_no: u32,
    /// 지번부번 (호). 없으면 0.
    pub sub_no: u32,
    /// 대표지번 여부. 아니면 관련지번.
    pub is_representative: bool,
}

impl JibunRef<'_> {
    /// 지번이 놓인 장소 이름: 법정리가 있으면 법정리, 없으면 법정읍면동.
    pub fn place(&self) -> &str {
        if self.legal_ri.is_empty() {
            self.legal_emd
        } else {
            self.legal_ri
        }
    }

    /// 지번주소. `시도 [시군구] 읍면동 [리] [산] 본번[-부번]`
    pub fn address(&self) -> String {
        format::jibun_text(self)
    }
}

impl<'a> From<&'a Jibun> for JibunRef<'a> {
    fn from(j: &'a Jibun) -> Self {
        JibunRef {
            sido: &j.sido,
            sigungu: &j.sigungu,
            legal_emd: &j.legal_emd,
            legal_ri: &j.legal_ri,
            is_mountain: j.is_mountain,
            main_no: j.main_no,
            sub_no: j.sub_no,
            is_representative: j.is_representative,
        }
    }
}

impl fmt::Debug for AddressEntry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddressEntry")
            .field("mgmt_no", &self.mgmt_no())
            .field("road_address", &self.road_address())
            .finish()
    }
}

impl<'a> AddressEntry<'a> {
    fn addr(&self) -> &'a AddrRec {
        &self.db.addrs[self.i as usize]
    }

    fn road_rec(&self) -> &'a RoadRec {
        &self.db.roads[self.road as usize]
    }

    fn name(&self, sym: Sym) -> &'a str {
        self.db.names.get(sym)
    }

    fn extra(&self) -> Option<&'a ExtraRec> {
        self.extra_row().map(|e| &self.db.extras[e as usize])
    }

    fn extra_row(&self) -> Option<u32> {
        let e = self.db.index().extra_of[self.i as usize];
        (e != NONE).then_some(e)
    }

    /// 시군구 건물명과 다른 건축물대장 건물명. 같거나 없으면 빈 문자열.
    fn other_registry_name(&self) -> &'a str {
        match self.extra_row() {
            Some(e) => self.name(self.db.other_registry_name(e)),
            None => "",
        }
    }

    /// 관리번호 (25자리)
    pub fn mgmt_no(&self) -> String {
        mgmt_string(self.db.addr_mgmt[self.i as usize])
    }

    pub(crate) fn mgmt_key(&self) -> u128 {
        self.db.addr_mgmt[self.i as usize]
    }

    /// 폐지된 주소인지 (`이동사유코드` 63). 일반 검색 결과에는 나오지 않고 [`AddressDb::get`]으로만 얻는다.
    pub fn is_abolished(&self) -> bool {
        self.addr().abolished
    }

    /// 12자리 도로명코드.
    pub fn road_code(&self) -> String {
        format!("{:012}", self.addr().road_key / 100)
    }

    /// 2자리 읍면동일련번호.
    pub fn emd_seq(&self) -> String {
        format!("{:02}", self.addr().road_key % 100)
    }

    /// 10자리 법정동코드 (대표지번의 법정동코드). 알 수 없으면 빈 문자열.
    ///
    /// 관리번호 앞 10자리는 건물을 처음 등록할 때의 코드라서 행정구역 개편 뒤에는 현재 코드와 다를 수 있다.
    pub fn legal_dong_code(&self) -> String {
        self.parcel()
            .map(|(code, _)| format!("{code:010}"))
            .unwrap_or_default()
    }

    /// 19자리 필지고유번호 PNU: 대표지번의 법정동코드 10 + 필지구분 1(`1` 일반, `2` 산) + 본번 4 + 부번 4.
    /// 법정동코드를 알 수 없거나 번지가 네 자리를 넘으면 빈 문자열.
    ///
    /// 관리번호 앞 19자리는 건물을 처음 등록할 때의 코드·지번이라서 분할·합병이나 행정구역 개편 뒤에는
    /// 현재 대표지번과 다를 수 있다.
    pub fn pnu(&self) -> String {
        let Some((code, rec)) = self.parcel() else {
            return String::new();
        };
        if rec.main_no > 9999 || rec.sub_no > 9999 {
            return String::new();
        }
        let kind = if rec.is_mountain { 2 } else { 1 };
        format!("{code:010}{kind}{:04}{:04}", rec.main_no, rec.sub_no)
    }

    /// 대표지번(없으면 첫 번째 지번)과 그 법정동코드. 코드를 알 수 없으면 `None`.
    fn parcel(&self) -> Option<(u64, &'a JibunRec)> {
        let db = self.db;
        let rows = db.index().jibuns_of(self.i);
        let j = rows
            .iter()
            .copied()
            .find(|&j| db.jibuns[j as usize].is_representative)
            .or_else(|| rows.first().copied())?;
        let rec = &db.jibuns[j as usize];
        let code = db
            .jibun_place_codes
            .get(rec.place as usize)
            .copied()
            .filter(|&c| c != 0)?;
        Some((code, rec))
    }

    /// 로마자 도로명. 비어 있으면 빈 문자열.
    pub fn road_name_roman(&self) -> &'a str {
        self.name(self.road_rec().road_name_roman)
    }

    /// 로마자 시도명.
    pub fn sido_roman(&self) -> &'a str {
        self.name(self.road_rec().sido_roman)
    }

    /// 로마자 시군구명.
    pub fn sigungu_roman(&self) -> &'a str {
        self.name(self.road_rec().sigungu_roman)
    }

    /// 로마자 읍면동명.
    pub fn emd_name_roman(&self) -> &'a str {
        self.name(self.road_rec().emd_name_roman)
    }

    /// 공식 영문 도로명주소 (`209, Sejong-daero, Jongno-gu, Seoul`). 로마자 정보가 없으면 빈 문자열.
    pub fn english_road_address(&self) -> String {
        let r = self.road_rec();
        let a = self.addr();
        format::english_road_text(&EnglishRoadParts {
            sido: self.name(r.sido_roman),
            sigungu: self.name(r.sigungu_roman),
            emd_kind: r.emd_kind,
            emd_name: self.name(r.emd_name_roman),
            road_name: self.name(r.road_name_roman),
            level: a.level,
            main_no: a.main_no,
            sub_no: a.sub_no,
        })
    }

    /// 관리번호를 문자열 순서로 비교한다. 후보 정렬에 쓴다.
    pub(crate) fn cmp_mgmt_no(&self, other: &AddressEntry<'_>) -> Ordering {
        let (a, b) = (
            self.db.addr_mgmt[self.i as usize],
            other.db.addr_mgmt[other.i as usize],
        );
        // 길이가 같으면 숫자 순서가 곧 문자열 순서다.
        if a & 63 == b & 63 {
            (a >> 6).cmp(&(b >> 6))
        } else {
            mgmt_string(a).cmp(&mgmt_string(b))
        }
    }

    /// 시도명
    pub fn sido(&self) -> &'a str {
        self.name(self.road_rec().sido)
    }

    /// 시군구명. 세종특별자치시처럼 없으면 빈 문자열.
    pub fn sigungu(&self) -> &'a str {
        self.name(self.road_rec().sigungu)
    }

    /// 읍면동명 (법정동 기준)
    pub fn emd_name(&self) -> &'a str {
        self.name(self.road_rec().emd_name)
    }

    /// 읍면동구분
    pub fn emd_kind(&self) -> EmdKind {
        self.road_rec().emd_kind
    }

    /// 도로명
    pub fn road_name(&self) -> &'a str {
        self.name(self.road_rec().road_name)
    }

    /// 지하여부
    pub fn level(&self) -> BuildingLevel {
        self.addr().level
    }

    /// 건물본번
    pub fn main_no(&self) -> u32 {
        self.addr().main_no
    }

    /// 건물부번. 없으면 0.
    pub fn sub_no(&self) -> u32 {
        self.addr().sub_no
    }

    /// 5자리 우편번호 (기초구역번호).
    pub fn postal_code(&self) -> &'a str {
        self.name(self.addr().zone)
    }

    /// 시군구 건물명. 없으면 빈 문자열.
    pub fn building_name(&self) -> &'a str {
        self.extra().map_or("", |x| self.name(x.building_name))
    }

    /// 건축물대장 건물명. 없으면 빈 문자열.
    pub fn building_name_registry(&self) -> &'a str {
        match self.extra().map(|x| x.registry) {
            Some(Registry::Same) => self.building_name(),
            Some(Registry::Other) => self.other_registry_name(),
            _ => "",
        }
    }

    /// 이 건물의 건물명: 시군구 건물명, 그와 다른 건축물대장 건물명 순. 빈 이름은 뺀다.
    pub(crate) fn building_names(&self) -> impl Iterator<Item = &'a str> {
        [self.building_name(), self.other_registry_name()]
            .into_iter()
            .filter(|name| !name.is_empty())
    }

    /// 공동주택 여부. 부가정보가 없으면 `false`.
    pub fn is_apartment(&self) -> bool {
        self.extra().is_some_and(|x| x.is_apartment)
    }

    /// 행정동명 (참고용). 없으면 빈 문자열.
    pub fn admin_dong_name(&self) -> &'a str {
        self.extra().map_or("", |x| self.name(x.admin_dong))
    }

    /// 이 주소의 지번. 파일에 적힌 순서대로.
    pub fn jibuns(&self) -> impl Iterator<Item = JibunRef<'a>> + 'a {
        let db = self.db;
        db.index()
            .jibuns_of(self.i)
            .iter()
            .map(move |&j| db.jibun_ref(j))
    }

    /// 대표지번. 대표지번이 없으면 첫 번째 지번.
    pub fn representative_jibun(&self) -> Option<JibunRef<'a>> {
        let mut first = None;
        for j in self.jibuns() {
            if j.is_representative {
                return Some(j);
            }
            first.get_or_insert(j);
        }
        first
    }

    fn parts(&self) -> RoadParts<'a> {
        RoadParts {
            sido: self.sido(),
            sigungu: self.sigungu(),
            emd_kind: self.emd_kind(),
            emd_name: self.emd_name(),
            road_name: self.road_name(),
            level: self.level(),
            main_no: self.main_no(),
            sub_no: self.sub_no(),
        }
    }

    /// 참고항목에 들어가는 공동주택 이름.
    fn apartment_name(&self) -> Option<&'a str> {
        self.extra()
            .filter(|x| x.is_apartment && x.building_name != EMPTY)
            .map(|x| self.name(x.building_name))
    }

    /// 참고항목. 괄호 안에 들어갈 내용이며, 없으면 `None`.
    pub fn reference_item(&self) -> Option<String> {
        format::reference_text(self.emd_kind(), self.emd_name(), self.apartment_name())
    }

    /// 참고항목까지 붙인 표준 도로명주소.
    pub fn road_address(&self) -> String {
        format::road_text(&self.parts(), self.apartment_name())
    }

    /// 상세주소를 넣은 표준 도로명주소: `본문, 상세주소 (참고항목)`.
    /// 상세주소가 비어 있으면 [`road_address`](Self::road_address)와 같다.
    pub fn road_address_with_detail(&self, detail: &str) -> String {
        format::road_text_with_detail(&self.parts(), self.apartment_name(), detail)
    }

    /// 대표지번 주소. 대표지번이 없으면 첫 번째 지번을 쓴다.
    pub fn jibun_address(&self) -> Option<String> {
        self.representative_jibun().map(|j| j.address())
    }
}

/// 행을 DB에 넣기 전에 [`AddressDb::push`]가 거절할 값이 있는지 미리 검사한다.
fn check_row(row: Row<'_>, ctx: &Ctx<'_>) -> Result<()> {
    let road = |code: &str, seq: &str| {
        road_key(code, seq)
            .map(|_| ())
            .ok_or_else(|| ctx.invalid("도로명코드·읍면동일련번호", &format!("{code}|{seq}")))
    };
    let mgmt = |no: &str| {
        mgmt_key(no)
            .map(|_| ())
            .ok_or_else(|| ctx.invalid("관리번호", no))
    };
    match row {
        Row::RoadCode(r) => road(r.road_code, r.emd_seq),
        Row::RoadAddress(r) => {
            mgmt(r.mgmt_no)?;
            road(r.road_code, r.emd_seq)
        }
        Row::Jibun(r) => mgmt(r.mgmt_no),
        Row::ExtraInfo(r) => mgmt(r.mgmt_no),
    }
}

/// 도로명과 건물번호로 찾는 조건.
#[derive(Debug, Clone, Default)]
pub struct RoadQuery<'q> {
    pub sido: Option<&'q str>,
    pub sigungu: Option<&'q str>,
    pub road_name: &'q str,
    pub main_no: u32,
    pub sub_no: u32,
}

impl AddressDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// 폴더 안의 `.txt` 파일을 하위 폴더까지 읽는다.
    ///
    /// 배포 파일에는 `[자료건수]...txt` 같은 안내 파일이 섞여 있어서, 주소DB 형식이 아닌 파일은 건너뛴다.
    /// 건너뛴 파일을 알고 싶으면 [`AddressDb::load_dir_with_report`]를 쓴다.
    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::load_dir_with_report(dir)?.0)
    }

    /// [`AddressDb::load_dir`]와 같지만, 읽은 파일과 건너뛴 파일 목록을 함께 돌려준다.
    pub fn load_dir_with_report(dir: impl AsRef<Path>) -> Result<(Self, LoadReport)> {
        let mut db = Self::new();
        let mut report = LoadReport::default();
        for path in txt_files(dir.as_ref())? {
            // 원본 바이트는 디코딩하자마자 버린다. 큰 파일은 100MB가 넘는다.
            let text = parse::decode_owned(read_file(&path)?);
            let label = path.display().to_string();
            match db.add_rows(&text, &label) {
                Ok((kind, rows)) => report.loaded.push((path, kind, rows)),
                Err(Error::UnknownFileKind { .. }) => report.skipped.push(path),
                Err(other) => return Err(other),
            }
        }
        db.shrink_to_fit();
        if let Ok(crate::manifest::ManifestLoad::Loaded(manifest)) =
            crate::manifest::load_manifest_from_dir(dir.as_ref())
        {
            db.meta.base_date = manifest.base_date;
        }
        Ok((db, report))
    }

    /// 파일 하나의 내용을 더한다. 어떤 테이블이었는지 돌려준다.
    ///
    /// 관리번호와 도로명코드는 숫자여야 한다 (저장할 때 숫자로 바꾼다).
    /// 먼저 파일 전체를 검사하고, 한 행이라도 잘못되었으면 아무 행도 더하지 않고 오류를 돌려준다.
    /// 그래서 오류를 고친 파일을 다시 더해도 앞부분이 두 번 들어가지 않는다.
    pub fn add_text(&mut self, text: &str, label: &str) -> Result<FileKind> {
        parse::visit_rows(text, label, check_row)?;
        Ok(self.add_rows(text, label)?.0)
    }

    /// 파일 하나의 행을 더한다. 테이블 종류와 행 수를 돌려준다. 빈 파일은 도로명주소 0건으로 본다.
    fn add_rows(&mut self, text: &str, label: &str) -> Result<(FileKind, usize)> {
        self.index = OnceLock::new();
        self.typo_index = OnceLock::new();
        self.mgmt_order = OnceLock::new();
        let lines = text.bytes().filter(|&b| b == b'\n').count() + 1;
        let mut rows = 0;
        let kind = parse::visit_rows(text, label, |row, ctx| {
            if rows == 0 {
                self.reserve(&row, lines);
            }
            rows += 1;
            self.push(row, ctx)
        })?;
        Ok((kind.unwrap_or(FileKind::RoadAddress), rows))
    }

    /// 파일 하나만큼 자리를 미리 잡는다. 두 배씩 늘리면 큰 열에서 수백MB가 남기 때문이다.
    fn reserve(&mut self, first: &Row<'_>, lines: usize) {
        match first {
            Row::RoadCode(_) => self.roads.reserve_exact(lines),
            Row::RoadAddress(_) => {
                self.addr_mgmt.reserve_exact(lines);
                self.addrs.reserve_exact(lines);
            }
            Row::Jibun(_) => {
                self.jibun_mgmt.reserve_exact(lines);
                self.jibuns.reserve_exact(lines);
            }
            Row::ExtraInfo(_) => {
                self.extra_mgmt.reserve_exact(lines);
                self.extras.reserve_exact(lines);
            }
        }
    }

    fn push(&mut self, row: Row<'_>, ctx: &Ctx<'_>) -> Result<()> {
        let bad_road = |code: &str, seq: &str| {
            ctx.invalid("도로명코드·읍면동일련번호", &format!("{code}|{seq}"))
        };
        match row {
            Row::RoadCode(r) => {
                let key = road_key(r.road_code, r.emd_seq)
                    .ok_or_else(|| bad_road(r.road_code, r.emd_seq))?;
                let rec = RoadRec {
                    road_name: self.names.intern(r.road_name),
                    sido: self.names.intern(r.sido),
                    sigungu: self.names.intern(r.sigungu),
                    emd_name: self.names.intern(r.emd_name),
                    road_name_roman: self.names.intern(r.road_name_roman),
                    sido_roman: self.names.intern(r.sido_roman),
                    sigungu_roman: self.names.intern(r.sigungu_roman),
                    emd_name_roman: self.names.intern(r.emd_name_roman),
                    emd_kind: r.emd_kind,
                };
                // 같은 키가 다시 나오면 나중 행으로 바꾼다.
                match self.road_by_key.entry(key) {
                    Entry::Occupied(e) => self.roads[*e.get() as usize] = rec,
                    Entry::Vacant(e) => {
                        e.insert(to_u32(self.roads.len()));
                        self.roads.push(rec);
                    }
                }
            }
            Row::RoadAddress(r) => {
                let mgmt = mgmt_key(r.mgmt_no).ok_or_else(|| ctx.invalid("관리번호", r.mgmt_no))?;
                let road_key = road_key(r.road_code, r.emd_seq)
                    .ok_or_else(|| bad_road(r.road_code, r.emd_seq))?;
                self.addr_mgmt.push(mgmt);
                self.addrs.push(AddrRec {
                    road_key,
                    main_no: r.main_no,
                    sub_no: r.sub_no,
                    zone: self.names.intern(r.zone_no),
                    level: r.level,
                    abolished: r.is_abolished(),
                });
            }
            Row::Jibun(r) => {
                let mgmt = mgmt_key(r.mgmt_no).ok_or_else(|| ctx.invalid("관리번호", r.mgmt_no))?;
                let place = JibunPlace {
                    sido: self.names.intern(r.sido),
                    sigungu: self.names.intern(r.sigungu),
                    legal_emd: self.names.intern(r.legal_emd),
                    legal_ri: self.names.intern(r.legal_ri),
                };
                let code = legal_code_key(r.legal_dong_code);
                let place = match self.jibun_place_ids.get(&place) {
                    Some(&id) => {
                        // 같은 장소에 다른 코드가 들어오면 어느 쪽도 고르지 않고 알 수 없음으로 둔다.
                        let known = &mut self.jibun_place_codes[id as usize];
                        if *known != code {
                            *known = 0;
                        }
                        id
                    }
                    None => {
                        let id = to_u32(self.jibun_places.len());
                        self.jibun_places.push(place);
                        self.jibun_place_codes.push(code);
                        self.jibun_place_ids.insert(place, id);
                        id
                    }
                };
                self.jibun_mgmt.push(mgmt);
                self.jibuns.push(JibunRec {
                    place,
                    main_no: r.main_no,
                    sub_no: r.sub_no,
                    is_mountain: r.is_mountain,
                    is_representative: r.is_representative,
                });
            }
            Row::ExtraInfo(r) => {
                let mgmt = mgmt_key(r.mgmt_no).ok_or_else(|| ctx.invalid("관리번호", r.mgmt_no))?;
                let registry = match r.building_name_registry {
                    "" => Registry::Empty,
                    name if name == r.building_name => Registry::Same,
                    name => {
                        let row = to_u32(self.extras.len());
                        let name = self.names.intern(name);
                        self.registry_names.push((row, name));
                        Registry::Other
                    }
                };
                self.extra_mgmt.push(mgmt);
                self.extras.push(ExtraRec {
                    building_name: self.names.intern(r.building_name),
                    admin_dong: self.names.intern(r.admin_dong_name),
                    is_apartment: r.is_apartment,
                    registry,
                });
            }
        }
        Ok(())
    }

    fn shrink_to_fit(&mut self) {
        self.names.shrink_to_fit();
        self.roads.shrink_to_fit();
        self.addr_mgmt.shrink_to_fit();
        self.addrs.shrink_to_fit();
        self.jibun_mgmt.shrink_to_fit();
        self.jibuns.shrink_to_fit();
        self.jibun_places.shrink_to_fit();
        self.jibun_place_codes.shrink_to_fit();
        self.extra_mgmt.shrink_to_fit();
        self.extras.shrink_to_fit();
        self.registry_names.shrink_to_fit();
    }

    pub fn stats(&self) -> Stats {
        Stats {
            road_codes: self.roads.len(),
            road_addresses: self.addrs.len(),
            jibuns: self.jibuns.len(),
            extra_infos: self.extras.len(),
            orphan_addresses: self
                .addrs
                .iter()
                .filter(|a| !self.road_by_key.contains_key(&a.road_key))
                .count(),
        }
    }

    /// 캐시 버전, 기준일, 빌드 시각, 체크섬 등 DB 메타데이터.
    pub fn meta(&self) -> &CacheMeta {
        &self.meta
    }

    /// 주소DB 기준일 (`YYYY-MM-DD`). 알 수 없으면 `None`.
    pub fn base_date(&self) -> Option<&str> {
        self.meta.base_date.as_deref()
    }

    /// 주소DB 기준일을 설정한다 (`kaddr build` 등에서 `[자료건수]` 기준일을 반영할 때 사용).
    pub fn set_base_date(&mut self, base_date: Option<String>) {
        self.meta.base_date = base_date;
    }

    /// 부가정보 `e`행의, 시군구 건물명과 다른 건축물대장 건물명. 없으면 [`EMPTY`].
    pub(crate) fn other_registry_name(&self, e: u32) -> Sym {
        if self.extras[e as usize].registry != Registry::Other {
            return EMPTY;
        }
        let names = &self.registry_names;
        names
            .binary_search_by_key(&e, |&(row, _)| row)
            .map_or(EMPTY, |k| names[k].1)
    }

    pub(crate) fn road_index(&self, key: u64) -> Option<u32> {
        self.road_by_key.get(&key).copied()
    }

    /// 폐지되지 않은 모든 도로명주소. 파일에서 읽은 순서대로.
    pub fn entries(&self) -> impl Iterator<Item = AddressEntry<'_>> {
        (0..to_u32(self.addrs.len()))
            .filter(|&i| !self.addrs[i as usize].abolished)
            .filter_map(|i| self.entry_at(i))
    }

    /// 관리번호 순으로 정렬한 `addrs` 행 번호. 처음 부를 때 만들고 재사용한다.
    pub(crate) fn mgmt_order(&self) -> &[u32] {
        self.mgmt_order.get_or_init(|| {
            let mut order: Vec<u32> = (0..to_u32(self.addr_mgmt.len())).collect();
            // 안정 정렬이라 같은 관리번호끼리는 파일 순서가 유지된다.
            order.sort_by_key(|&i| self.addr_mgmt[i as usize]);
            order
        })
    }

    /// 관리번호로 찾는다. 폐지된 주소도 돌려주므로 현재 주소만 원하면 [`AddressEntry::is_abolished`]를 확인한다.
    /// 같은 관리번호가 여러 행이면 파일에서 먼저 읽은 행이다.
    ///
    /// 처음 부를 때 관리번호 정렬 순서(행당 4바이트)를 만들고, 이후에는 이진 탐색한다.
    pub fn get(&self, mgmt_no: &str) -> Option<AddressEntry<'_>> {
        self.entry_by_key(mgmt_key(mgmt_no)?)
    }

    /// [`mgmt_key`]로 바꾼 관리번호로 찾는다. [`AddressDb::get`]과 같다.
    pub(crate) fn entry_by_key(&self, key: u128) -> Option<AddressEntry<'_>> {
        let order = self.mgmt_order();
        let first = order.partition_point(|&i| self.addr_mgmt[i as usize] < key);
        let &i = order.get(first)?;
        (self.addr_mgmt[i as usize] == key).then_some(())?;
        self.entry_at(i)
    }

    /// 도로명과 건물번호가 정확히 일치하는 주소를 찾는다. 지하·공중·수상 여부는 보지 않는다.
    pub fn find_by_road(&self, query: &RoadQuery<'_>) -> Vec<AddressEntry<'_>> {
        self.on_road(query.road_name)
            .filter(|e| {
                e.main_no() == query.main_no
                    && e.sub_no() == query.sub_no
                    && query.sido.is_none_or(|s| e.sido() == s)
                    && query.sigungu.is_none_or(|s| e.sigungu() == s)
            })
            .collect()
    }

    /// 도로명이 정확히 같은, 폐지되지 않은 도로명주소.
    pub(crate) fn on_road<'a>(
        &'a self,
        road_name: &str,
    ) -> impl Iterator<Item = AddressEntry<'a>> + 'a {
        let positions = match self.names.lookup(road_name) {
            Some(sym) => self.index().on_road(sym),
            None => &[],
        };
        positions.iter().filter_map(|&i| self.entry_at(i))
    }

    /// `i`번째 도로명주소. 도로명코드 짝이 없으면 `None`.
    pub(crate) fn entry_at(&self, i: u32) -> Option<AddressEntry<'_>> {
        let road = *self.index().road_of.get(i as usize)?;
        (road != NONE).then_some(AddressEntry { db: self, i, road })
    }

    /// `j`번째 지번.
    pub(crate) fn jibun_ref(&self, j: u32) -> JibunRef<'_> {
        let rec = &self.jibuns[j as usize];
        let place = &self.jibun_places[rec.place as usize];
        JibunRef {
            sido: self.names.get(place.sido),
            sigungu: self.names.get(place.sigungu),
            legal_emd: self.names.get(place.legal_emd),
            legal_ri: self.names.get(place.legal_ri),
            is_mountain: rec.is_mountain,
            main_no: rec.main_no,
            sub_no: rec.sub_no,
            is_representative: rec.is_representative,
        }
    }

    /// `name`이 주소DB에 `kind` 종류(`index::SIDO` 등)의 이름으로 있는지.
    pub(crate) fn has_name(&self, name: &str, kind: u8) -> bool {
        self.name_kinds(name) & kind != 0
    }

    /// 이름의 종류 비트 (`index`의 `SIDO` 등). 검색에 쓰는 이름이 아니면 0.
    pub(crate) fn name_kinds(&self, name: &str) -> u8 {
        self.names
            .lookup(name)
            .map_or(0, |sym| self.index().kinds_of(sym))
    }

    /// 테이블 연결과 검색 색인을 미리 만든다. 부르지 않으면 처음 찾을 때 만든다.
    ///
    /// 적재와 색인 시간을 따로 재거나, 첫 검색이 느려지지 않게 할 때 쓴다.
    pub fn build_index(&self) {
        self.index();
    }

    pub(crate) fn index(&self) -> &Index {
        self.index.get_or_init(|| Index::build(self))
    }

    pub(crate) fn typo_index(&self) -> &TypoIndex {
        self.typo_index.get_or_init(|| TypoIndex::build(self))
    }
}

pub(crate) fn to_u32(n: usize) -> u32 {
    u32::try_from(n).expect("행 수는 40억을 넘지 않는다")
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 도로명코드(12자리)와 읍면동일련번호(2자리)를 숫자 하나로 합친다.
pub(crate) fn road_key(road_code: &str, emd_seq: &str) -> Option<u64> {
    if !all_digits(road_code) || !all_digits(emd_seq) || road_code.len() > 16 || emd_seq.len() > 2 {
        return None;
    }
    Some(road_code.parse::<u64>().ok()? * 100 + emd_seq.parse::<u64>().ok()?)
}

/// 관리번호(25~26자리 숫자)를 숫자로 바꾼다. 앞자리 0을 보존하려고 길이를 아래 6비트에 넣는다.
pub(crate) fn mgmt_key(mgmt_no: &str) -> Option<u128> {
    if !all_digits(mgmt_no) || mgmt_no.len() > 36 {
        return None;
    }
    let value: u128 = mgmt_no.parse().ok()?;
    Some((value << 6) | mgmt_no.len() as u128)
}

/// 10자리 법정동코드를 숫자로 바꾼다. 형식이 맞지 않으면 0(알 수 없음).
pub(crate) fn legal_code_key(code: &str) -> u64 {
    if code.len() != 10 || !all_digits(code) {
        return 0;
    }
    code.parse().unwrap_or(0)
}

/// [`mgmt_key`]의 반대.
pub(crate) fn mgmt_string(key: u128) -> String {
    let len = (key & 63) as usize;
    format!("{:0len$}", key >> 6)
}

/// 폴더 안의 `.txt` 파일 목록 (하위 폴더 포함, 이름순).
pub(crate) fn txt_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_txt_files(dir, &mut files)?;
    files.sort();
    Ok(files)
}

pub(crate) fn read_file(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn collect_txt_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let io_err = |source| Error::Io {
        path: dir.to_path_buf(),
        source,
    };
    for entry in std::fs::read_dir(dir).map_err(io_err)? {
        let path = entry.map_err(io_err)?.path();
        if path.is_dir() {
            collect_txt_files(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_keep_leading_zeros_distinct() {
        assert_ne!(mgmt_key("0123"), mgmt_key("123"));
        assert_eq!(mgmt_key("12a"), None);
        assert_eq!(road_key("111102005001", "01"), Some(11110200500101));
        assert_eq!(road_key("111102005001", "x"), None);
    }

    #[test]
    fn mgmt_key_round_trips() {
        for s in [
            "1199010100100010000000001",
            "0123",
            "7",
            "00000000000000000000000000",
        ] {
            assert_eq!(mgmt_string(mgmt_key(s).unwrap()), s);
        }
    }

    #[test]
    fn compact_records_stay_small() {
        // 전국 수백만 행에 곱해지는 크기라서 늘어나면 알 수 있게 고정한다.
        assert_eq!(std::mem::size_of::<RoadRec>(), 36);
        assert_eq!(std::mem::size_of::<AddrRec>(), 24);
        assert_eq!(std::mem::size_of::<JibunRec>(), 16);
        assert_eq!(std::mem::size_of::<ExtraRec>(), 12);
    }
}
