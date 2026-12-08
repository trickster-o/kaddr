//! 실제 DB 주소를 변형해서 합성 테스트 입력을 만든다.
//!
//! 변형 하나는 사람들이 실제로 주소를 다르게 쓰는 방식 하나에 대응한다.
//! 변형별로 정확도를 따로 재서, 어떤 규칙이 무엇을 고쳤는지 보이게 한다.
//! 약칭·옛 이름 표는 **입력을 만드는 데만** 쓴다. 검색 엔진은 이 표를 보지 않는다.

use barojuso_core::format::building_number;
use barojuso_core::{AddressDb, AddressEntry, Code, EmdKind, RoadQuery};

use crate::rng::Rng;

/// 변형 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// 참고항목까지 붙인 공식 표기
    Standard,
    /// 참고항목 생략
    NoReference,
    /// 시도 생략
    NoSido,
    /// 시도 약칭 (서울특별시 → 서울)
    SidoShort,
    /// 옛 시도명 (강원특별자치도 → 강원도, 전남광주통합특별시 → 광주광역시·전라남도)
    OldSido,
    /// 시군구(와 읍면) 생략: 시도 + 도로명 + 건물번호
    NoSigungu,
    /// 시도 약칭 + 도로명 + 건물번호 (서울 세종대로 209)
    ShortNoSigungu,
    /// 옛 시도명 + 도로명 + 건물번호 (강원도 중앙로 1)
    OldNoSigungu,
    /// 이름이 바뀌거나 나뉜 시군구의 옛 이름 (인천광역시 제물포구 → 중구)
    OldSigungu,
    /// 옛 시군구명 + 도로명 + 건물번호, 시도 없이 (중구 신포로 27)
    OldSigunguNoSido,
    /// 시도 약칭 + 시군구 약칭 (서울 종로 세종대로 209, 수원 팔달구 …)
    SigunguShort,
    /// 시군구 약칭, 시도 없이 (종로 세종대로 209)
    SigunguShortNoSido,
    /// 행정동 + 도로명 + 건물번호, 시군구 없이 (서울특별시 역삼1동 테헤란로 …). 동 지역만
    AdminNoSigungu,
    /// 도로명과 건물번호를 붙여 씀 (세종대로209)
    NoSpace,
    /// 시도부터 건물번호까지 모두 붙여 씀 (서울특별시종로구세종대로209)
    GluedAll,
    /// `○○로N길`·`○○로N번길`을 띄어 씀 (세종대로 23길, 중성로32 번길, 중성로 32 번길). 그런 도로명만
    SpacedRoad,
    /// 건물번호 뒤에 상세주소를 공백으로 이어 씀
    Detail,
    /// 공식 상세주소 표기: 건물번호 뒤에 쉼표, 참고항목은 맨 뒤
    DetailOfficial,
    /// 동·층·호를 붙여 씀 (101동1203호, 3층301호)
    DetailGlued,
    /// 공식 줄임 표기: 동번호-호수 (101-1203). 공동주택만
    DetailDash,
    /// 건물번호 뒤 지하층 (지하 1층). 공동주택이 아닌 건물만
    DetailBasement,
    /// 도로명의 한 글자에서 모음 하나가 틀림
    Typo,
    /// 도로명의 한 글자에서 모음 하나가 틀리고 건물번호와 붙여 씀 (세종대러209)
    TypoGlued,
    /// 도로명의 한 글자에서 모음 하나가 틀리고 시도부터 모두 붙여 씀 (서울특별시종로구세종대러209)
    TypoGluedAll,
    /// 도로명에서 끝 글자가 아닌 한글 한 글자가 빠짐 (세대로 209)
    TypoMissing,
    /// 도로명에서 끝 글자가 아닌 한글 한 글자가 겹침 (세종대대로 209)
    TypoExtra,
    /// 도로명의 한 글자에서 자모 둘이 틀림 (세전대로 209)
    TypoTwoJamo,
    /// 대표지번 주소로 입력
    Jibun,
    /// 대표지번의 법정동 자리에 행정동을 씀 (역삼1동 …-…). 행정동과 법정동이 다르고 법정리가 없는 지번만
    AdminJibun,
    /// 시군구 생략 + 건물명 (서울특별시 세종대로 209 정부서울청사). 시군구 건물명이 있는 주소만
    NoSigunguName,
    /// 대표지번 주소 + 건물명 (서울특별시 종로구 세종로 77-6 정부서울청사). 시군구 건물명이 있는 주소만
    JibunName,
    /// 도로명·지번 없이 시도·시군구·읍면 + 건물명 (서울특별시 종로구 정부서울청사)
    NameOnly,
    /// 대표지번 주소 뒤에 `번지` (서울특별시 종로구 세종로 77-6번지)
    JibunBeonji,
    /// 대표지번의 부번을 `호`로 (서울특별시 종로구 세종로 77번지 6호). 부번이 있는 지번만
    JibunBeonjiHo,
    /// 도로명주소 건물번호 뒤에 `번지` (서울특별시 종로구 세종대로 209번지). 공식 표기는 아니다
    RoadBeonji,
    // 아래는 결과가 없어야 하는 입력이다. 정답 관리번호 대신 `-`를 적는다.
    /// 건물번호 없이 도로명까지만 (서울특별시 종로구 세종대로)
    MissingNumber,
    /// 시도·시군구·읍면만 (서울특별시 종로구)
    RegionOnly,
    /// 그 도로명에 없는 건물번호 (본번 + 10000). 같은 도로명이 전국 어디에도 그 번호를 쓰지 않을 때만
    NoSuchNumber,
    /// 다른 시도 + 도로명·건물번호. 그 시도에 같은 도로명·건물번호가 없을 때만
    NotInRegion,
}

impl Kind {
    pub const ALL: [Kind; 39] = [
        Kind::Standard,
        Kind::NoReference,
        Kind::NoSido,
        Kind::SidoShort,
        Kind::OldSido,
        Kind::NoSigungu,
        Kind::ShortNoSigungu,
        Kind::OldNoSigungu,
        Kind::OldSigungu,
        Kind::OldSigunguNoSido,
        Kind::SigunguShort,
        Kind::SigunguShortNoSido,
        Kind::AdminNoSigungu,
        Kind::NoSpace,
        Kind::GluedAll,
        Kind::SpacedRoad,
        Kind::Detail,
        Kind::DetailOfficial,
        Kind::DetailGlued,
        Kind::DetailDash,
        Kind::DetailBasement,
        Kind::Typo,
        Kind::TypoGlued,
        Kind::TypoGluedAll,
        Kind::TypoMissing,
        Kind::TypoExtra,
        Kind::TypoTwoJamo,
        Kind::Jibun,
        Kind::AdminJibun,
        Kind::NoSigunguName,
        Kind::JibunName,
        Kind::NameOnly,
        Kind::JibunBeonji,
        Kind::JibunBeonjiHo,
        Kind::RoadBeonji,
        Kind::MissingNumber,
        Kind::RegionOnly,
        Kind::NoSuchNumber,
        Kind::NotInRegion,
    ];

    /// 도로명에 오타를 낸 변형인지.
    pub fn is_road_typo(self) -> bool {
        matches!(
            self,
            Kind::Typo
                | Kind::TypoGlued
                | Kind::TypoGluedAll
                | Kind::TypoMissing
                | Kind::TypoExtra
                | Kind::TypoTwoJamo
        )
    }

    /// 테스트셋 파일에 적는 이름.
    pub fn code(self) -> &'static str {
        match self {
            Kind::Standard => "standard",
            Kind::NoReference => "no_reference",
            Kind::NoSido => "no_sido",
            Kind::SidoShort => "sido_short",
            Kind::OldSido => "old_sido",
            Kind::NoSigungu => "no_sigungu",
            Kind::ShortNoSigungu => "short_no_sigungu",
            Kind::OldNoSigungu => "old_no_sigungu",
            Kind::OldSigungu => "old_sigungu",
            Kind::OldSigunguNoSido => "old_sigungu_no_sido",
            Kind::SigunguShort => "sigungu_short",
            Kind::SigunguShortNoSido => "sigungu_short_no_sido",
            Kind::AdminNoSigungu => "admin_no_sigungu",
            Kind::NoSpace => "no_space",
            Kind::GluedAll => "glued_all",
            Kind::SpacedRoad => "spaced_road",
            Kind::Detail => "detail",
            Kind::DetailOfficial => "detail_official",
            Kind::DetailGlued => "detail_glued",
            Kind::DetailDash => "detail_dash",
            Kind::DetailBasement => "detail_basement",
            Kind::Typo => "typo",
            Kind::TypoGlued => "typo_glued",
            Kind::TypoGluedAll => "typo_glued_all",
            Kind::TypoMissing => "typo_missing",
            Kind::TypoExtra => "typo_extra",
            Kind::TypoTwoJamo => "typo_two_jamo",
            Kind::Jibun => "jibun",
            Kind::AdminJibun => "admin_jibun",
            Kind::NoSigunguName => "no_sigungu_name",
            Kind::JibunName => "jibun_name",
            Kind::NameOnly => "name_only",
            Kind::JibunBeonji => "jibun_beonji",
            Kind::JibunBeonjiHo => "jibun_beonji_ho",
            Kind::RoadBeonji => "road_beonji",
            Kind::MissingNumber => "missing_number",
            Kind::RegionOnly => "region_only",
            Kind::NoSuchNumber => "no_such_number",
            Kind::NotInRegion => "not_in_region",
        }
    }

    pub fn from_code(code: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.code() == code)
    }

    /// 보고서에 쓰는 이름.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Standard => "공식 표기",
            Kind::NoReference => "참고항목 생략",
            Kind::NoSido => "시도 생략",
            Kind::SidoShort => "시도 약칭",
            Kind::OldSido => "옛 시도명",
            Kind::NoSigungu => "시군구 생략",
            Kind::ShortNoSigungu => "시도 약칭·시군구 생략",
            Kind::OldNoSigungu => "옛 시도명·시군구 생략",
            Kind::OldSigungu => "옛 시군구명",
            Kind::OldSigunguNoSido => "옛 시군구명·시도 생략",
            Kind::SigunguShort => "시도·시군구 약칭",
            Kind::SigunguShortNoSido => "시군구 약칭·시도 생략",
            Kind::AdminNoSigungu => "행정동·시군구 생략",
            Kind::NoSpace => "도로명·번호 붙여 쓰기",
            Kind::GluedAll => "시도부터 모두 붙여 쓰기",
            Kind::SpacedRoad => "도로명 띄어 쓰기",
            Kind::Detail => "상세주소 (공백)",
            Kind::DetailOfficial => "상세주소 (공식: 쉼표)",
            Kind::DetailGlued => "상세주소 (붙여 씀)",
            Kind::DetailDash => "상세주소 (공식 줄임: 동-호)",
            Kind::DetailBasement => "상세주소 (지하층)",
            Kind::Typo => "도로명 오타 1자",
            Kind::TypoGlued => "도로명 오타 + 번호 붙여 쓰기",
            Kind::TypoGluedAll => "도로명 오타 + 시도부터 모두 붙여 쓰기",
            Kind::TypoMissing => "도로명 한 글자 빠짐",
            Kind::TypoExtra => "도로명 한 글자 겹침",
            Kind::TypoTwoJamo => "도로명 한 글자 자모 둘 오타",
            Kind::Jibun => "지번주소 입력",
            Kind::AdminJibun => "행정동 + 지번",
            Kind::NoSigunguName => "시군구 생략 + 건물명",
            Kind::JibunName => "지번주소 + 건물명",
            Kind::NameOnly => "건물명 (도로명·지번 없이)",
            Kind::JibunBeonji => "지번 + 번지",
            Kind::JibunBeonjiHo => "지번 + 번지·호 (부번을 호로)",
            Kind::RoadBeonji => "도로명 + 번지 (비공식)",
            Kind::MissingNumber => "도로명까지만 (건물번호 없음)",
            Kind::RegionOnly => "지역만",
            Kind::NoSuchNumber => "없는 건물번호",
            Kind::NotInRegion => "다른 시도 + 도로명·건물번호",
        }
    }

    /// 보고서에 쓰는 예시 (공공기관 건물 주소).
    pub fn example(self) -> &'static str {
        match self {
            Kind::Standard => "서울특별시 종로구 세종대로 209 (세종로)",
            Kind::NoReference => "서울특별시 종로구 세종대로 209",
            Kind::NoSido => "종로구 세종대로 209",
            Kind::SidoShort => "서울 종로구 세종대로 209",
            Kind::OldSido => "강원도 …, 광주광역시 … (바뀌기 전 이름)",
            Kind::NoSigungu => "서울특별시 세종대로 209",
            Kind::ShortNoSigungu => "서울 세종대로 209",
            Kind::OldNoSigungu => "강원도 … (시군구 없이)",
            Kind::OldSigungu => "인천광역시 중구 … (지금은 제물포구)",
            Kind::OldSigunguNoSido => "중구 … (시도 없이)",
            Kind::SigunguShort => "서울 종로 세종대로 209",
            Kind::SigunguShortNoSido => "종로 세종대로 209",
            Kind::AdminNoSigungu => "서울특별시 역삼1동 테헤란로 …",
            Kind::NoSpace => "서울특별시 종로구 세종대로209",
            Kind::GluedAll => "서울특별시종로구세종대로209",
            Kind::SpacedRoad => "서울특별시 종로구 세종대로 23길 …",
            Kind::Detail => "서울특별시 종로구 세종대로 209 3층",
            Kind::DetailOfficial => "서울특별시 종로구 세종대로 209, 3층 (세종로)",
            Kind::DetailGlued => "… 세종대로 209 3층301호, … 101동1203호",
            Kind::DetailDash => "… 올림픽로 99, 101-1203 (잠실동, 잠실엘스)",
            Kind::DetailBasement => "서울특별시 종로구 세종대로 209 지하 1층",
            Kind::Typo => "서울특별시 종로구 세종대러 209",
            Kind::TypoGlued => "서울특별시 종로구 세종대러209",
            Kind::TypoGluedAll => "서울특별시종로구세종대러209",
            Kind::TypoMissing => "서울특별시 종로구 세대로 209",
            Kind::TypoExtra => "서울특별시 종로구 세종대대로 209",
            Kind::TypoTwoJamo => "서울특별시 종로구 세전대로 209",
            Kind::Jibun => "서울특별시 종로구 세종로 77-6",
            Kind::AdminJibun => "서울특별시 강남구 역삼1동 …-… (법정동 자리에 행정동)",
            Kind::NoSigunguName => "서울특별시 세종대로 209 정부서울청사",
            Kind::JibunName => "서울특별시 종로구 세종로 77-6 정부서울청사",
            Kind::NameOnly => "서울특별시 종로구 정부서울청사",
            Kind::JibunBeonji => "서울특별시 종로구 세종로 77-6번지",
            Kind::JibunBeonjiHo => "서울특별시 종로구 세종로 77번지 6호",
            Kind::RoadBeonji => "서울특별시 종로구 세종대로 209번지",
            Kind::MissingNumber => "서울특별시 종로구 세종대로",
            Kind::RegionOnly => "서울특별시 종로구",
            Kind::NoSuchNumber => "서울특별시 종로구 세종대로 10209",
            Kind::NotInRegion => "부산광역시 세종대로 209",
        }
    }

    /// 결과가 없어야 하는 변형이 받아야 할 처리 코드. 다른 변형은 `None`.
    pub fn expected_code(self) -> Option<Code> {
        match self {
            Kind::MissingNumber => Some(Code::MissingNumber),
            Kind::RegionOnly => Some(Code::RegionOnly),
            Kind::NoSuchNumber => Some(Code::NoSuchNumber),
            Kind::NotInRegion => Some(Code::NotInRegion),
            _ => None,
        }
    }
}

/// 전남광주통합특별시(2026-07-01 출범)의 시군구 중 옛 광주광역시였던 곳.
/// 2026-11 주소DB에서 이 다섯 구만 이름 끝이 `구`이고, 나머지 22곳은 옛 전라남도의 시·군이다.
const FORMER_GWANGJU: [&str; 5] = ["동구", "서구", "남구", "북구", "광산구"];

/// 널리 쓰는 시도 약칭. 테스트 입력을 만들 때만 쓴다.
///
/// 통합된 시도는 그 주소가 원래 속했던 시도의 약칭을 쓴다. 사람들은 통합 뒤에도 옛 약칭을 쓰기 때문이다.
/// 옛 광주광역시 지역의 `광주`는 경기도 광주시와 겹쳐서 검색 엔진이 별칭으로 받지 않는 이름이다.
/// 그래도 실제로 많이 쓰므로 측정에는 넣는다.
fn sido_short(sido: &str, sigungu: &str) -> Option<&'static str> {
    Some(match sido {
        "서울특별시" => "서울",
        "부산광역시" => "부산",
        "대구광역시" => "대구",
        "인천광역시" => "인천",
        "광주광역시" => "광주",
        "대전광역시" => "대전",
        "울산광역시" => "울산",
        "세종특별자치시" => "세종",
        "경기도" => "경기",
        "강원특별자치도" => "강원",
        "충청북도" => "충북",
        "충청남도" => "충남",
        "전북특별자치도" => "전북",
        "전라남도" => "전남",
        "경상북도" => "경북",
        "경상남도" => "경남",
        "제주특별자치도" => "제주",
        "전남광주통합특별시" if FORMER_GWANGJU.contains(&sigungu) => "광주",
        "전남광주통합특별시" => "전남",
        _ => return None,
    })
}

/// 이름이 바뀌거나 통합된 시도의 바뀌기 전 이름.
/// 강원(2023-06-11), 전북(2024-01-18), 전남광주(2026-07-01 전라남도·광주광역시 통합).
fn old_sido(sido: &str, sigungu: &str) -> Option<&'static str> {
    match sido {
        "강원특별자치도" => Some("강원도"),
        "전북특별자치도" => Some("전라북도"),
        "전남광주통합특별시" if FORMER_GWANGJU.contains(&sigungu) => Some("광주광역시"),
        "전남광주통합특별시" => Some("전라남도"),
        _ => None,
    }
}

/// 인천의 옛 구. (관리번호 앞 5자리인 옛 시군구코드, 옛 이름, 그 구역을 이어받은 지금 구)
///
/// 관리번호는 건물에 처음 붙인 번호라서, 구가 바뀌기 전에 등록된 건물은 옛 시군구코드로 시작한다
/// (2026-11 주소DB에서 확인, `docs/data-format.md`). 옛 이름을 이 코드로 정하므로 검색 엔진의 별칭 표와
/// 따로 정해진다. 경계 조정으로 옮겨 온 건물처럼 지금 구가 이어받은 구가 아니면 변형을 만들지 않는다.
/// - 2026-07-01: 중구 내륙·동구 → 제물포구, 중구 섬 → 영종구, 서구 → 서해구·검단구
///   (인천광역시 제물포구·영종구 및 검단구 설치 등에 관한 법률)
/// - 2018-07-01: 남구 → 미추홀구 (인천광역시 남구 명칭 변경에 관한 법률)
const INCHEON_OLD_GU: [(&str, &str, &[&str]); 4] = [
    ("28110", "중구", &["제물포구", "영종구"]),
    ("28140", "동구", &["제물포구"]),
    ("28170", "남구", &["미추홀구"]),
    ("28260", "서구", &["서해구", "검단구"]),
];

/// 시군구의 옛 이름. 해당하지 않으면 `None`.
fn old_sigungu(sido: &str, sigungu: &str, mgmt_no: &str) -> Option<&'static str> {
    if sido != "인천광역시" {
        return None;
    }
    let code = mgmt_no.get(..5)?;
    INCHEON_OLD_GU
        .iter()
        .find(|(old_code, _, successors)| *old_code == code && successors.contains(&sigungu))
        .map(|(_, old_name, _)| *old_name)
}

/// 시군구 약칭: 끝의 `시`·`군`·`구`를 뗀다. 일반구가 있는 시는 시 이름만 줄인다
/// (`수원시 팔달구` → `수원 팔달구`). 줄인 이름이 한 글자이면 (`중구` → `중`) 만들지 않는다.
fn sigungu_short(sigungu: &str) -> Option<String> {
    fn stem(word: &str) -> Option<&str> {
        word.strip_suffix(['시', '군', '구'])
            .filter(|s| s.chars().count() >= 2)
    }
    match sigungu.split_once(' ') {
        Some((city, gu)) => Some(format!("{} {gu}", stem(city)?)),
        None => stem(sigungu).map(str::to_owned),
    }
}

/// 공식 표기 본문의 구성 요소. `sido`를 바꾸거나 빼서 변형을 만든다.
pub(crate) struct Parts<'a> {
    sido: &'a str,
    sigungu: &'a str,
    /// 시군구, 읍면 (있는 것만)
    region: Vec<&'a str>,
    road_name: &'a str,
    level: &'static str,
    number: String,
    reference: Option<String>,
}

impl<'a> Parts<'a> {
    pub(crate) fn new(e: &AddressEntry<'a>) -> Self {
        let mut region = Vec::new();
        if !e.sigungu().is_empty() {
            region.push(e.sigungu());
        }
        if e.emd_kind() == EmdKind::EupMyeon && !e.emd_name().is_empty() {
            region.push(e.emd_name());
        }
        Parts {
            sido: e.sido(),
            sigungu: e.sigungu(),
            region,
            road_name: e.road_name(),
            level: e.level().label(),
            number: building_number(e.main_no(), e.sub_no()),
            reference: e.reference_item(),
        }
    }

    /// `sido`가 `None`이면 시도를 뺀다. `road`로 도로명을 바꿀 수 있다.
    pub(crate) fn body(&self, sido: Option<&str>, road: Option<&str>, glue: bool) -> String {
        let mut out: Vec<&str> = Vec::new();
        out.extend(sido);
        out.extend(self.region.iter().copied());
        let road = road.unwrap_or(self.road_name);
        let tail = if glue {
            format!("{road}{}{}", self.level, self.number)
        } else if self.level.is_empty() {
            format!("{road} {}", self.number)
        } else {
            format!("{road} {} {}", self.level, self.number)
        };
        let mut s = out.join(" ");
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&tail);
        s
    }

    /// 시군구·읍면을 뺀 `시도 도로명 [지하] 번호`.
    fn without_region(&self, sido: &str) -> String {
        if self.level.is_empty() {
            format!("{sido} {} {}", self.road_name, self.number)
        } else {
            format!("{sido} {} {} {}", self.road_name, self.level, self.number)
        }
    }

    /// 시군구를 `sigungu`로 바꾼 본문. `sido`가 `None`이면 시도를 뺀다.
    fn with_sigungu(&self, sido: Option<&str>, sigungu: &str) -> String {
        let mut out: Vec<&str> = Vec::new();
        out.extend(sido);
        out.push(sigungu);
        out.extend(self.region.iter().skip(1).copied());
        out.push(self.road_name);
        if !self.level.is_empty() {
            out.push(self.level);
        }
        format!("{} {}", out.join(" "), self.number)
    }

    /// 도로명·건물번호 대신 건물명을 쓴 `시도 시군구 [읍면] 건물명`.
    fn with_name(&self, name: &str) -> String {
        let mut out = vec![self.sido];
        out.extend(self.region.iter().copied());
        out.push(name);
        out.join(" ")
    }

    /// `시도 시군구 [읍면]`.
    fn region_text(&self) -> String {
        let mut out = vec![self.sido];
        out.extend(self.region.iter().copied());
        out.join(" ")
    }

    /// 시군구·읍면 자리에 `dong`을 넣은 `시도 동 도로명 [지하] 번호`.
    fn with_dong(&self, dong: &str) -> String {
        let mut out = vec![self.sido, dong, self.road_name];
        if !self.level.is_empty() {
            out.push(self.level);
        }
        format!("{} {}", out.join(" "), self.number)
    }

    fn reference_suffix(&self) -> String {
        self.reference
            .as_ref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default()
    }
}

/// 지어낸 상세주소. 공동주택이면 동·호, 아니면 층.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailDraw {
    /// 동번호, 호수 (호수는 층수로 시작한다: 12층 3호 → 1203)
    Apartment {
        dong: u32,
        ho: u32,
    },
    Floor(u32),
}

impl DetailDraw {
    /// 난수 쓰는 순서를 바꾸지 않는다. 바꾸면 이전 테스트셋과 입력이 달라진다.
    fn draw(e: &AddressEntry<'_>, rng: &mut Rng) -> Self {
        if e.is_apartment() {
            let dong = rng.range(101, 115);
            let floor = rng.range(1, 25);
            let unit = rng.range(1, 4);
            DetailDraw::Apartment {
                dong,
                ho: floor * 100 + unit,
            }
        } else {
            DetailDraw::Floor(rng.range(1, 5))
        }
    }

    /// 띄어 쓴 표기. 정답 상세주소로도 쓴다 (`101동 1203호`, `3층`).
    fn text(self) -> String {
        match self {
            DetailDraw::Apartment { dong, ho } => format!("{dong}동 {ho}호"),
            DetailDraw::Floor(n) => format!("{n}층"),
        }
    }

    /// 붙여 쓴 표기와 그 정답. 층만 있으면 호를 지어 붙인다 (`3층301호` → `3층 301호`).
    fn glued(self) -> (String, String) {
        match self {
            DetailDraw::Apartment { dong, ho } => (format!("{dong}동{ho}호"), self.text()),
            DetailDraw::Floor(n) => (format!("{n}층{n}01호"), format!("{n}층 {n}01호")),
        }
    }
}

/// 도로명의 한글 한 글자에서 모음을 다른 모음으로 바꾼다. 바꿀 글자가 없으면 `None`.
pub fn typo(word: &str, rng: &mut Rng) -> Option<String> {
    const BASE: u32 = 0xAC00;
    const JUNG: u32 = 21;
    const JONG: u32 = 28;
    let chars: Vec<char> = word.chars().collect();
    let hangul: Vec<usize> = (0..chars.len())
        .filter(|&i| ('가'..='힣').contains(&chars[i]))
        .collect();
    if hangul.is_empty() {
        return None;
    }
    let at = hangul[rng.below(hangul.len())];
    let code = chars[at] as u32 - BASE;
    let (cho, jung, jong) = (code / (JUNG * JONG), (code / JONG) % JUNG, code % JONG);
    let new_jung = (jung + 1 + rng.below(JUNG as usize - 1) as u32) % JUNG;
    let replaced = char::from_u32(BASE + (cho * JUNG + new_jung) * JONG + jong)?;
    let mut out = chars;
    out[at] = replaced;
    Some(out.into_iter().collect())
}

/// 테스트 입력 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub kind: Kind,
    pub input: String,
    /// 정답 상세주소 (동·층·호를 공식 순서로 띄어 쓴 것). 상세주소 변형에만 있다.
    pub detail: Option<String>,
}

/// 주소 하나로 만들 수 있는, 결과가 없어야 하는 입력. 난수를 쓰지 않는다.
/// `sidos`는 주소DB에 있는 시도명 (이름순)이다.
pub fn negatives(e: &AddressEntry<'_>, db: &AddressDb, sidos: &[&str]) -> Vec<Variant> {
    let p = Parts::new(e);
    let region = p.region_text();
    let mut out = vec![
        (Kind::MissingNumber, format!("{region} {}", p.road_name)),
        (Kind::RegionOnly, region.clone()),
    ];
    let exists = |sido: Option<&str>, main_no: u32, sub_no: u32| {
        let query = RoadQuery {
            sido,
            sigungu: None,
            road_name: p.road_name,
            main_no,
            sub_no,
        };
        !db.find_by_road(&query).is_empty()
    };
    let number = e.main_no() + 10_000;
    if !exists(None, number, 0) {
        out.push((
            Kind::NoSuchNumber,
            format!("{region} {} {number}", p.road_name),
        ));
    }
    let other = sidos
        .iter()
        .find(|&&s| s != p.sido && !exists(Some(s), e.main_no(), e.sub_no()));
    if let Some(other) = other {
        out.push((Kind::NotInRegion, p.without_region(other)));
    }
    out.into_iter()
        .map(|(kind, input)| Variant {
            kind,
            input,
            detail: None,
        })
        .collect()
}

/// 주소 하나로 만들 수 있는 모든 변형.
pub fn variants(e: &AddressEntry<'_>, rng: &mut Rng) -> Vec<Variant> {
    variant_list(e, rng)
        .into_iter()
        .map(|(kind, input, detail)| Variant {
            kind,
            input,
            detail,
        })
        .collect()
}

fn variant_list(e: &AddressEntry<'_>, rng: &mut Rng) -> Vec<(Kind, String, Option<String>)> {
    let p = Parts::new(e);
    let body = p.body(Some(p.sido), None, false);
    let reference = p.reference_suffix();
    let mut out = vec![
        (Kind::Standard, e.road_address(), None),
        (Kind::NoReference, body.clone(), None),
        (Kind::NoSido, p.body(None, None, false), None),
    ];
    let short = sido_short(p.sido, p.sigungu);
    let old = old_sido(p.sido, p.sigungu);
    if let Some(short) = short {
        out.push((Kind::SidoShort, p.body(Some(short), None, false), None));
    }
    if let Some(old) = old {
        out.push((Kind::OldSido, p.body(Some(old), None, false), None));
    }
    // 상세주소 앞까지의 변형은 난수를 쓰지 않는다. 그래서 더해도 다른 변형의 입력이 바뀌지 않는다.
    out.push((Kind::NoSigungu, p.without_region(p.sido), None));
    if let Some(short) = short {
        out.push((Kind::ShortNoSigungu, p.without_region(short), None));
    }
    if let Some(old) = old {
        out.push((Kind::OldNoSigungu, p.without_region(old), None));
    }
    if let Some(old) = old_sigungu(p.sido, p.sigungu, &e.mgmt_no()) {
        out.push((Kind::OldSigungu, p.with_sigungu(Some(p.sido), old), None));
        out.push((Kind::OldSigunguNoSido, p.with_sigungu(None, old), None));
    }
    if let Some(sigungu) = sigungu_short(p.sigungu) {
        let sido = short.unwrap_or(p.sido);
        out.push((
            Kind::SigunguShort,
            p.with_sigungu(Some(sido), &sigungu),
            None,
        ));
        out.push((
            Kind::SigunguShortNoSido,
            p.with_sigungu(None, &sigungu),
            None,
        ));
    }
    let admin = e.admin_dong_name();
    if e.emd_kind() == EmdKind::Dong && !admin.is_empty() {
        out.push((Kind::AdminNoSigungu, p.with_dong(admin), None));
    }
    let glued = p.body(Some(p.sido), None, true);
    out.push((Kind::GluedAll, glued.replace(' ', ""), None));
    out.push((Kind::NoSpace, glued, None));
    let d = DetailDraw::draw(e, rng);
    let text = d.text();
    out.push((Kind::Detail, format!("{body} {text}"), Some(text.clone())));
    out.push((
        Kind::DetailOfficial,
        format!("{body}, {text}{reference}"),
        Some(text.clone()),
    ));
    // 아래 세 변형은 같은 상세주소를 다르게 쓴 것이라 난수를 더 쓰지 않는다.
    let (glued, glued_answer) = d.glued();
    out.push((
        Kind::DetailGlued,
        format!("{body} {glued}"),
        Some(glued_answer),
    ));
    match d {
        DetailDraw::Apartment { dong, ho } => out.push((
            Kind::DetailDash,
            format!("{body}, {dong}-{ho}{reference}"),
            Some(text),
        )),
        DetailDraw::Floor(n) => out.push((
            Kind::DetailBasement,
            format!("{body} 지하 {n}층"),
            Some(format!("지하{n}층")),
        )),
    }
    let wrong = typo(p.road_name, rng);
    if let Some(wrong) = &wrong {
        out.push((Kind::Typo, p.body(Some(p.sido), Some(wrong), false), None));
    }
    if let Some(jibun) = e.jibun_address() {
        out.push((Kind::Jibun, jibun, None));
    }
    if let Some(input) = admin_jibun(e) {
        out.push((Kind::AdminJibun, input, None));
    }
    // 건물명 변형도 난수를 쓰지 않는다.
    let name = e.building_name();
    if name.chars().any(char::is_alphabetic) {
        out.push((
            Kind::NoSigunguName,
            format!("{} {name}", p.without_region(p.sido)),
            None,
        ));
        if let Some(jibun) = e.jibun_address() {
            out.push((Kind::JibunName, format!("{jibun} {name}"), None));
        }
        out.push((Kind::NameOnly, p.with_name(name), None));
    }
    // `번지` 변형은 나중에 더해서 맨 뒤에 둔다. 난수를 쓰지 않아 앞의 변형은 그대로다.
    if let Some(jibun) = e.jibun_address() {
        let sub = e.representative_jibun().map_or(0, |j| j.sub_no);
        let as_ho = jibun
            .strip_suffix(&format!("-{sub}"))
            .filter(|_| sub > 0)
            .map(|main| format!("{main}번지 {sub}호"));
        out.push((Kind::JibunBeonji, format!("{jibun}번지"), None));
        if let Some(as_ho) = as_ho {
            out.push((Kind::JibunBeonjiHo, as_ho, None));
        }
    }
    out.push((Kind::RoadBeonji, format!("{body}번지"), None));
    // 띄어 쓴 도로명도 난수를 쓰지 않고 맨 뒤에 둔다. 띄우는 자리는 건물번호로 정한다.
    if let Some(spaced) = spaced_road(p.road_name, e.main_no()) {
        let input = p.body(Some(p.sido), Some(&spaced), false);
        out.push((Kind::SpacedRoad, input, None));
    }
    // 붙여 쓴 도로명 오타도 난수를 더 쓰지 않고 맨 뒤에 둔다.
    if let Some(wrong) = &wrong {
        let input = p.body(Some(p.sido), Some(wrong), true);
        out.push((Kind::TypoGlued, input, None));
    }
    // 한 글자 빠짐·겹침 오타도 난수를 쓰지 않고 맨 뒤에 둔다.
    if let Some(missing) = missing_syllable(p.road_name, e.main_no()) {
        let input = p.body(Some(p.sido), Some(&missing), false);
        out.push((Kind::TypoMissing, input, None));
    }
    if let Some(extra) = extra_syllable(p.road_name, e.main_no()) {
        let input = p.body(Some(p.sido), Some(&extra), false);
        out.push((Kind::TypoExtra, input, None));
    }
    // 한 글자 자모 둘 오타도 난수를 쓰지 않고 맨 뒤에 둔다.
    if let Some(two) = two_jamo_typo(p.road_name, e.main_no(), e.sub_no()) {
        let input = p.body(Some(p.sido), Some(&two), false);
        out.push((Kind::TypoTwoJamo, input, None));
    }
    // 시도부터 모두 붙여 쓴 도로명 오타도 난수를 더 쓰지 않고 맨 뒤에 둔다.
    if let Some(wrong) = wrong {
        let input = p.body(Some(p.sido), Some(&wrong), true).replace(' ', "");
        out.push((Kind::TypoGluedAll, input, None));
    }
    out
}

/// 세 글자 이상 도로명의 한글 한 글자에서 초성·중성·종성 가운데 둘을 바꾼 이름.
/// 바꿀 위치와 자모는 건물번호로 결정적으로 고른다.
pub fn two_jamo_typo(road: &str, main_no: u32, sub_no: u32) -> Option<String> {
    const BASE: u32 = 0xAC00;
    const CHO: u32 = 19;
    const JUNG: u32 = 21;
    const JONG: u32 = 28;
    let chars: Vec<char> = road.chars().collect();
    if chars.len() <= 2 {
        return None;
    }
    let hangul: Vec<usize> = (0..chars.len())
        .filter(|&i| ('가'..='힣').contains(&chars[i]))
        .collect();
    if hangul.is_empty() {
        return None;
    }
    let h = (main_no as usize)
        .wrapping_mul(31)
        .wrapping_add(sub_no as usize);
    let at = hangul[h % hangul.len()];
    let code = chars[at] as u32 - BASE;
    let (cho, jung, jong) = (code / (JUNG * JONG), (code / JONG) % JUNG, code % JONG);
    let step_cho = 1 + (main_no.wrapping_add(3) % (CHO - 1));
    let step_jung = 1 + (main_no.wrapping_add(sub_no).wrapping_add(5) % (JUNG - 1));
    let step_jong = 1 + (main_no.wrapping_add(sub_no).wrapping_add(7) % (JONG - 1));
    let (ncho, njung, njong) = match (h / hangul.len()) % 3 {
        0 => (cho, (jung + step_jung) % JUNG, (jong + step_jong) % JONG),
        1 => ((cho + step_cho) % CHO, (jung + step_jung) % JUNG, jong),
        _ => ((cho + step_cho) % CHO, jung, (jong + step_jong) % JONG),
    };
    let replaced = char::from_u32(BASE + (ncho * JUNG + njung) * JONG + njong)?;
    let mut out = chars;
    out[at] = replaced;
    Some(out.into_iter().collect())
}

/// 도로명에서 끝 글자가 아닌 한글 음절 하나를 뺀 이름. 뺀 뒤에도 한글이 2음절 이상 남을 때만 만든다.
/// 위치는 `which`로 결정적으로 고른다.
pub fn missing_syllable(road: &str, which: u32) -> Option<String> {
    let hangul_total = road.chars().filter(|c| ('가'..='힣').contains(c)).count();
    if hangul_total < 3 {
        return None;
    }
    let candidates: Vec<(usize, char)> = road
        .char_indices()
        .filter(|&(at, c)| ('가'..='힣').contains(&c) && at + c.len_utf8() < road.len())
        .collect();
    let &(at, c) = candidates.get(which as usize % candidates.len().max(1))?;
    Some(format!("{}{}", &road[..at], &road[at + c.len_utf8()..]))
}

/// 도로명에서 끝 글자가 아닌 한글 음절 하나를 한 번 더 쓴 이름 (`세종대대로`). 한글이 2음절 이상일 때만 만든다.
/// 위치는 `which`로 결정적으로 고른다.
pub fn extra_syllable(road: &str, which: u32) -> Option<String> {
    let hangul_total = road.chars().filter(|c| ('가'..='힣').contains(c)).count();
    if hangul_total < 2 {
        return None;
    }
    let candidates: Vec<(usize, char)> = road
        .char_indices()
        .filter(|&(at, c)| ('가'..='힣').contains(&c) && at + c.len_utf8() < road.len())
        .collect();
    let &(at, c) = candidates.get(which as usize % candidates.len().max(1))?;
    Some(format!("{}{c}{}", &road[..at], &road[at..]))
}

/// `○○로N길`·`○○로N번길`·`○○로N가길`을 띄어 쓴 이름. `which`(0~2)를 3으로 나눈 나머지로 띄우는 자리를
/// 고른다: `세종대로 23길`, `세종대로23 길`, `세종대로 23 길`. 그런 도로명이 아니면 `None`.
pub fn spaced_road(road: &str, which: u32) -> Option<String> {
    let suffix_at = road.rfind(|c: char| c.is_ascii_digit())? + 1;
    let (head, suffix) = road.split_at(suffix_at);
    let stem = head.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &head[stem.len()..];
    let short_suffix = suffix.chars().count() <= 2 && suffix.ends_with('길');
    if stem.is_empty() || stem.ends_with(char::is_whitespace) || !short_suffix {
        return None;
    }
    Some(match which % 3 {
        0 => format!("{stem} {digits}{suffix}"),
        1 => format!("{stem}{digits} {suffix}"),
        _ => format!("{stem} {digits} {suffix}"),
    })
}

/// 대표지번의 법정동 자리에 행정동을 쓴 지번주소. 행정동과 법정동이 같거나 법정리가 있으면 `None`.
fn admin_jibun(e: &AddressEntry<'_>) -> Option<String> {
    let admin = e.admin_dong_name();
    let j = e.representative_jibun()?;
    if admin.is_empty() || admin == j.legal_emd || !j.legal_ri.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = [j.sido, j.sigungu, admin]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    if j.is_mountain {
        parts.push("산");
    }
    Some(format!(
        "{} {}",
        parts.join(" "),
        building_number(j.main_no, j.sub_no)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jamo_diff(a: &str, b: &str) -> usize {
        a.chars().zip(b.chars()).filter(|(x, y)| x != y).count()
    }

    #[test]
    fn spaced_road_splits_before_or_after_the_number() {
        assert_eq!(
            spaced_road("세종대로23길", 0).as_deref(),
            Some("세종대로 23길")
        );
        assert_eq!(
            spaced_road("중성로32번길", 1).as_deref(),
            Some("중성로32 번길")
        );
        assert_eq!(
            spaced_road("중성로32번길", 2).as_deref(),
            Some("중성로 32 번길")
        );
        assert_eq!(
            spaced_road("솔매로31가길", 3).as_deref(),
            Some("솔매로 31가길")
        );
        assert_eq!(spaced_road("세종대로", 0), None);
        assert_eq!(spaced_road("가로수길", 0), None);
        assert_eq!(spaced_road("3·15대로", 0), None);
    }

    #[test]
    fn typo_changes_one_vowel_of_one_syllable() {
        let mut rng = Rng::new(3);
        for _ in 0..200 {
            let wrong = typo("세종대로23길", &mut rng).unwrap();
            assert_eq!(wrong.chars().count(), "세종대로23길".chars().count());
            assert_eq!(jamo_diff("세종대로23길", &wrong), 1, "{wrong}");
            assert!(wrong.contains("23"), "숫자는 바꾸지 않는다: {wrong}");
            // 바뀐 글자도 초성·종성은 그대로다.
            for (x, y) in "세종대로23길".chars().zip(wrong.chars()) {
                if x != y {
                    let (x, y) = (x as u32 - 0xAC00, y as u32 - 0xAC00);
                    assert_eq!(x / 588, y / 588);
                    assert_eq!(x % 28, y % 28);
                    assert_ne!((x / 28) % 21, (y / 28) % 21);
                }
            }
        }
        assert_eq!(typo("123", &mut rng), None);
    }

    #[test]
    fn missing_and_extra_syllable_pick_non_last_hangul() {
        assert_eq!(missing_syllable("세종대로", 0).as_deref(), Some("종대로"));
        assert_eq!(missing_syllable("세종대로", 1).as_deref(), Some("세대로"));
        assert_eq!(missing_syllable("세종대로", 2).as_deref(), Some("세종로"));
        assert_eq!(missing_syllable("별빛로8길", 2).as_deref(), Some("별빛8길"));
        // 2음절 도로명은 빠짐 변형을 만들지 않고, 겹침은 만든다.
        assert_eq!(missing_syllable("중로", 0), None);
        assert_eq!(extra_syllable("중로", 0).as_deref(), Some("중중로"));
        assert_eq!(extra_syllable("세종대로", 2).as_deref(), Some("세종대대로"));
        assert_eq!(extra_syllable("1길", 0), None);
    }

    #[test]
    fn two_jamo_typo_changes_exactly_two_jamo_of_one_syllable() {
        for main_no in 1..=30 {
            let wrong = two_jamo_typo("세종대로23길", main_no, main_no % 5).unwrap();
            assert_eq!(wrong.chars().count(), "세종대로23길".chars().count());
            assert_eq!(jamo_diff("세종대로23길", &wrong), 1, "{wrong}");
            assert!(wrong.contains("23"), "{wrong}");
            for (x, y) in "세종대로23길".chars().zip(wrong.chars()) {
                if x != y {
                    let (x, y) = (x as u32 - 0xAC00, y as u32 - 0xAC00);
                    let diff = usize::from(x / 588 != y / 588)
                        + usize::from((x / 28) % 21 != (y / 28) % 21)
                        + usize::from(x % 28 != y % 28);
                    assert_eq!(diff, 2, "{x} vs {y} ({wrong})");
                }
            }
        }
        assert_eq!(two_jamo_typo("중로", 1, 0), None);
        assert_eq!(two_jamo_typo("123", 1, 0), None);
    }

    #[test]
    fn merged_sido_uses_the_name_each_area_had() {
        let merged = "전남광주통합특별시";
        assert_eq!(sido_short(merged, "서구"), Some("광주"));
        assert_eq!(old_sido(merged, "광산구"), Some("광주광역시"));
        assert_eq!(sido_short(merged, "목포시"), Some("전남"));
        assert_eq!(old_sido(merged, "해남군"), Some("전라남도"));
        // 다른 시도의 같은 구 이름은 영향을 받지 않는다.
        assert_eq!(sido_short("부산광역시", "서구"), Some("부산"));
        assert_eq!(old_sido("부산광역시", "서구"), None);
        assert_eq!(old_sido("강원특별자치도", "춘천시"), Some("강원도"));
    }

    #[test]
    fn incheon_old_gu_comes_from_the_management_number() {
        let jemulpo = "2811010100100010000000001";
        assert_eq!(old_sigungu("인천광역시", "제물포구", jemulpo), Some("중구"));
        assert_eq!(
            old_sigungu("인천광역시", "제물포구", "2814010100100010000000001"),
            Some("동구")
        );
        assert_eq!(
            old_sigungu("인천광역시", "검단구", "2826010100100010000000001"),
            Some("서구")
        );
        assert_eq!(
            old_sigungu("인천광역시", "미추홀구", "2817010100100010000000001"),
            Some("남구")
        );
        // 개편 뒤 새 코드로 등록된 건물, 경계 조정으로 옮겨 온 건물, 다른 시도는 만들지 않는다.
        assert_eq!(
            old_sigungu("인천광역시", "제물포구", "2812510100100010000000001"),
            None
        );
        assert_eq!(old_sigungu("인천광역시", "미추홀구", jemulpo), None);
        assert_eq!(old_sigungu("서울특별시", "중구", jemulpo), None);
    }

    #[test]
    fn detail_forms_share_one_draw() {
        let apt = DetailDraw::Apartment {
            dong: 101,
            ho: 1203,
        };
        assert_eq!(apt.text(), "101동 1203호");
        assert_eq!(
            apt.glued(),
            ("101동1203호".to_owned(), "101동 1203호".to_owned())
        );
        let floor = DetailDraw::Floor(3);
        assert_eq!(floor.text(), "3층");
        assert_eq!(
            floor.glued(),
            ("3층301호".to_owned(), "3층 301호".to_owned())
        );
    }

    #[test]
    fn sigungu_short_drops_the_last_syllable() {
        assert_eq!(sigungu_short("종로구").as_deref(), Some("종로"));
        assert_eq!(sigungu_short("양평군").as_deref(), Some("양평"));
        assert_eq!(
            sigungu_short("수원시 팔달구").as_deref(),
            Some("수원 팔달구")
        );
        assert_eq!(sigungu_short("포항시 남구").as_deref(), Some("포항 남구"));
        // 한 글자가 남는 이름과 시군구가 없는 주소는 만들지 않는다.
        assert_eq!(sigungu_short("중구"), None);
        assert_eq!(sigungu_short(""), None);
    }

    #[test]
    fn typo_glued_glues_road_level_and_number() {
        let ground = Parts {
            sido: "서울특별시",
            sigungu: "종로구",
            region: vec!["종로구"],
            road_name: "세종대로",
            level: "",
            number: "209".into(),
            reference: None,
        };
        assert_eq!(
            ground.body(Some(ground.sido), Some("세종대러"), true),
            "서울특별시 종로구 세종대러209"
        );
        assert_eq!(
            ground
                .body(Some(ground.sido), Some("세종대러"), true)
                .replace(' ', ""),
            "서울특별시종로구세종대러209"
        );
        let under = Parts {
            level: "지하",
            number: "7".into(),
            ..ground
        };
        assert_eq!(
            under.body(Some(under.sido), Some("세종대러"), true),
            "서울특별시 종로구 세종대러지하7"
        );
    }

    #[test]
    fn codes_round_trip() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_code(kind.code()), Some(kind));
        }
        assert_eq!(Kind::from_code("nope"), None);
    }
}
