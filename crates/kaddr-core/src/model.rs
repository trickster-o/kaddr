//! 주소DB 레코드 타입.
//!
//! 행정안전부 주소DB는 네 개의 테이블(도로명코드, 도로명주소, 지번, 부가정보)로 나뉘어 있다.
//! 컬럼 순서와 의미는 `docs/data-format.md`에 정리되어 있다.

/// 읍면동 구분 (도로명코드 테이블의 `읍면동구분`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmdKind {
    /// `0`: 읍·면. 도로명주소 본문에 읍면 이름이 들어간다.
    EupMyeon,
    /// `1`: 동. 동 이름은 참고항목(괄호)에 들어간다.
    Dong,
    /// `2`: 미부여.
    Unassigned,
}

/// 건물 위치 구분 (도로명주소 테이블의 `지하여부`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildingLevel {
    /// `0`: 지상
    Ground,
    /// `1`: 지하
    Underground,
    /// `2`: 공중
    Aerial,
    /// `3`: 수상
    Water,
}

impl BuildingLevel {
    /// 도로명과 건물번호 사이에 들어가는 표기. 지상이면 빈 문자열.
    pub fn label(self) -> &'static str {
        match self {
            BuildingLevel::Ground => "",
            BuildingLevel::Underground => "지하",
            BuildingLevel::Aerial => "공중",
            BuildingLevel::Water => "수상",
        }
    }
}

/// 도로명주소 변경사유코드.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangeCode {
    /// `31`: 신규
    New,
    /// `34`: 변경
    Changed,
    /// `63`: 폐지
    Abolished,
    /// 그 밖의 코드. 원문 그대로 보존한다.
    Other(String),
}

impl ChangeCode {
    pub(crate) fn from_code(code: &str) -> Option<Self> {
        match code {
            "" => None,
            "31" => Some(ChangeCode::New),
            "34" => Some(ChangeCode::Changed),
            "63" => Some(ChangeCode::Abolished),
            other => Some(ChangeCode::Other(other.to_owned())),
        }
    }
}

/// 도로명코드 테이블의 한 행. 키는 (`road_code`, `emd_seq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadCode {
    /// 도로명코드 (12자리)
    pub road_code: String,
    /// 도로명
    pub road_name: String,
    /// 도로명 로마자
    pub road_name_roman: String,
    /// 읍면동일련번호 (2자리)
    pub emd_seq: String,
    /// 시도명
    pub sido: String,
    /// 시도명 로마자
    pub sido_roman: String,
    /// 시군구명. 세종특별자치시처럼 없으면 빈 문자열.
    pub sigungu: String,
    /// 시군구명 로마자
    pub sigungu_roman: String,
    /// 읍면동명 (법정동 기준)
    pub emd_name: String,
    /// 읍면동명 로마자
    pub emd_name_roman: String,
    /// 읍면동구분
    pub emd_kind: EmdKind,
    /// 읍면동코드 (법정동 기준)
    pub emd_code: String,
    /// 사용여부. `0`이면 사용 중.
    pub in_use: bool,
    /// 변경사유 (원문)
    pub change_reason: String,
    /// 변경이력정보 (원문)
    pub change_history: String,
    /// 고시일자 (YYYYMMDD)
    pub notice_date: String,
    /// 말소일자 (YYYYMMDD)
    pub cancel_date: String,
}

/// 도로명주소 테이블의 한 행. 키는 `mgmt_no`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadAddress {
    /// 관리번호 (25자리)
    pub mgmt_no: String,
    /// 도로명코드 (도로명코드 테이블 참조)
    pub road_code: String,
    /// 읍면동일련번호 (도로명코드 테이블 참조)
    pub emd_seq: String,
    /// 지하여부
    pub level: BuildingLevel,
    /// 건물본번
    pub main_no: u32,
    /// 건물부번. 없으면 0.
    pub sub_no: u32,
    /// 기초구역번호. 2015년부터 쓰는 5자리 우편번호와 같다.
    pub zone_no: String,
    /// 변경사유코드
    pub change_code: Option<ChangeCode>,
    /// 고시일자 (YYYYMMDD)
    pub notice_date: String,
    /// 변경전 도로명주소
    pub previous_address: String,
    /// 상세주소(동·층·호) 부여 여부
    pub has_detail_address: bool,
}

impl RoadAddress {
    /// 폐지된 주소인지 여부.
    pub fn is_abolished(&self) -> bool {
        self.change_code == Some(ChangeCode::Abolished)
    }
}

/// 지번 테이블의 한 행. 키는 (`mgmt_no`, `seq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jibun {
    /// 관리번호 (도로명주소 테이블 참조)
    pub mgmt_no: String,
    /// 일련번호
    pub seq: String,
    /// 법정동코드 (10자리)
    pub legal_dong_code: String,
    /// 시도명
    pub sido: String,
    /// 시군구명
    pub sigungu: String,
    /// 법정읍면동명
    pub legal_emd: String,
    /// 법정리명
    pub legal_ri: String,
    /// 산 여부
    pub is_mountain: bool,
    /// 지번본번 (번지)
    pub main_no: u32,
    /// 지번부번 (호). 없으면 0.
    pub sub_no: u32,
    /// 대표지번 여부. 아니면 관련지번.
    pub is_representative: bool,
}

/// 부가정보 테이블의 한 행. 키는 `mgmt_no`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraInfo {
    /// 관리번호 (도로명주소 테이블 참조)
    pub mgmt_no: String,
    /// 행정동코드 (참고용)
    pub admin_dong_code: String,
    /// 행정동명 (참고용)
    pub admin_dong_name: String,
    /// 우편번호
    pub postal_code: String,
    /// 우편번호 일련번호
    pub postal_seq: String,
    /// 다량배달처명
    pub bulk_delivery_name: String,
    /// 건축물대장 건물명
    pub building_name_registry: String,
    /// 시군구 건물명. 참고항목 표기에 쓰인다.
    pub building_name: String,
    /// 공동주택 여부
    pub is_apartment: bool,
}
