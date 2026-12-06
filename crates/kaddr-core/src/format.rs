//! 표준 주소 문자열 만들기.
//!
//! 도로명주소 표기는 주소기반산업지원서비스가 공개한 "도로명주소 표기방법" SQL 예시를 따른다.
//! 다만 괄호 앞 공백과 쉼표 뒤 공백은 주소정보누리집 검색 결과의 실제 표기에 맞췄다
//! (예: `서울특별시 종로구 세종대로 209 (세종로)`, `... 올림픽로 99 (잠실동, 잠실엘스)`).
//! 자세한 근거는 `docs/data-format.md`를 보라.

use crate::db::JibunRef;
use crate::model::{BuildingLevel, EmdKind, ExtraInfo, Jibun, RoadAddress, RoadCode};

/// 도로명주소 본문을 이루는 값.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoadParts<'a> {
    pub sido: &'a str,
    pub sigungu: &'a str,
    pub emd_kind: EmdKind,
    pub emd_name: &'a str,
    pub road_name: &'a str,
    pub level: BuildingLevel,
    pub main_no: u32,
    pub sub_no: u32,
}

impl<'a> RoadParts<'a> {
    fn of(addr: &RoadAddress, road: &'a RoadCode) -> Self {
        RoadParts {
            sido: &road.sido,
            sigungu: &road.sigungu,
            emd_kind: road.emd_kind,
            emd_name: &road.emd_name,
            road_name: &road.road_name,
            level: addr.level,
            main_no: addr.main_no,
            sub_no: addr.sub_no,
        }
    }

    /// `시도 [시군구] [읍면] 도로명 [지하|공중|수상] 본번[-부번]`
    pub(crate) fn body(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(6);
        parts.push(self.sido);
        if !self.sigungu.is_empty() {
            parts.push(self.sigungu);
        }
        if self.emd_kind == EmdKind::EupMyeon && !self.emd_name.is_empty() {
            parts.push(self.emd_name);
        }
        parts.push(self.road_name);
        let level = self.level.label();
        if !level.is_empty() {
            parts.push(level);
        }
        let mut out = parts.join(" ");
        out.push(' ');
        out.push_str(&building_number(self.main_no, self.sub_no));
        out
    }
}

/// 공동주택이면 시군구 건물명. 참고항목에 들어간다.
fn apartment_name(extra: Option<&ExtraInfo>) -> Option<&str> {
    extra
        .filter(|e| e.is_apartment && !e.building_name.is_empty())
        .map(|e| e.building_name.as_str())
}

/// 도로명주소 본문 (참고항목 제외).
///
/// `시도 [시군구] [읍면] 도로명 [지하|공중|수상] 본번[-부번]`
pub fn road_address_body(addr: &RoadAddress, road: &RoadCode) -> String {
    RoadParts::of(addr, road).body()
}

/// 참고항목. 괄호 안에 들어갈 내용이며, 없으면 `None`.
///
/// | 읍면동구분 | 공동주택 | 참고항목 |
/// |---|---|---|
/// | 읍면 | 아님 | 없음 |
/// | 읍면 | 맞음 | `(건물명)` |
/// | 동 | 아님 | `(동명)` |
/// | 동 | 맞음 | `(동명, 건물명)` |
pub fn reference_item(road: &RoadCode, extra: Option<&ExtraInfo>) -> Option<String> {
    reference_text(road.emd_kind, &road.emd_name, apartment_name(extra))
}

/// [`reference_item`]의 본체. `apartment_name`은 공동주택일 때의 건물명.
pub(crate) fn reference_text(
    emd_kind: EmdKind,
    emd_name: &str,
    apartment_name: Option<&str>,
) -> Option<String> {
    match emd_kind {
        EmdKind::EupMyeon => apartment_name.map(str::to_owned),
        EmdKind::Dong if emd_name.is_empty() => apartment_name.map(str::to_owned),
        EmdKind::Dong => Some(match apartment_name {
            Some(name) => format!("{emd_name}, {name}"),
            None => emd_name.to_owned(),
        }),
        EmdKind::Unassigned => None,
    }
}

/// 참고항목까지 붙인 전체 도로명주소.
pub fn road_address(addr: &RoadAddress, road: &RoadCode, extra: Option<&ExtraInfo>) -> String {
    road_text(&RoadParts::of(addr, road), apartment_name(extra))
}

/// [`road_address`]의 본체.
pub(crate) fn road_text(parts: &RoadParts<'_>, apartment_name: Option<&str>) -> String {
    road_text_with_detail(parts, apartment_name, "")
}

/// 상세주소까지 넣은 전체 도로명주소. 건물번호와 상세주소 사이에 쉼표를 쓰고,
/// 참고항목은 맨 뒤에 둔다 (`docs/data-format.md`의 "상세주소 표기").
pub(crate) fn road_text_with_detail(
    parts: &RoadParts<'_>,
    apartment_name: Option<&str>,
    detail: &str,
) -> String {
    let mut out = parts.body();
    if !detail.is_empty() {
        out.push_str(", ");
        out.push_str(detail);
    }
    if let Some(reference) = reference_text(parts.emd_kind, parts.emd_name, apartment_name) {
        out.push_str(" (");
        out.push_str(&reference);
        out.push(')');
    }
    out
}

/// 지번주소. `시도 [시군구] 읍면동 [리] [산] 본번[-부번]`
pub fn jibun_address(jibun: &Jibun) -> String {
    jibun_text(&JibunRef::from(jibun))
}

/// [`jibun_address`]의 본체.
pub(crate) fn jibun_text(jibun: &JibunRef<'_>) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(6);
    for part in [jibun.sido, jibun.sigungu, jibun.legal_emd, jibun.legal_ri] {
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if jibun.is_mountain {
        parts.push("산");
    }
    let mut out = parts.join(" ");
    out.push(' ');
    out.push_str(&building_number(jibun.main_no, jibun.sub_no));
    out
}

/// 영문 도로명주소 본문을 이루는 값.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EnglishRoadParts<'a> {
    pub sido: &'a str,
    pub sigungu: &'a str,
    pub emd_kind: EmdKind,
    pub emd_name: &'a str,
    pub road_name: &'a str,
    pub level: BuildingLevel,
    pub main_no: u32,
    pub sub_no: u32,
}

/// 행정안전부 영문 도로명주소 표기 (`209, Sejong-daero, Jongno-gu, Seoul`).
///
/// 로마자 도로명이 비어 있으면 빈 문자열을 돌려준다.
pub(crate) fn english_road_text(parts: &EnglishRoadParts<'_>) -> String {
    if parts.road_name.is_empty() {
        return String::new();
    }
    let num = building_number(parts.main_no, parts.sub_no);
    let num_part = match parts.level {
        BuildingLevel::Ground => num,
        BuildingLevel::Underground => format!("Jiha {num}"),
        BuildingLevel::Aerial => format!("Gongjung {num}"),
        BuildingLevel::Water => format!("Susang {num}"),
    };
    let mut out = String::with_capacity(64);
    out.push_str(&num_part);
    out.push_str(", ");
    out.push_str(parts.road_name);
    if parts.emd_kind == EmdKind::EupMyeon && !parts.emd_name.is_empty() {
        out.push_str(", ");
        out.push_str(parts.emd_name);
    }
    if !parts.sigungu.is_empty() {
        out.push_str(", ");
        out.push_str(parts.sigungu);
    }
    if !parts.sido.is_empty() {
        out.push_str(", ");
        out.push_str(parts.sido);
    }
    out
}

/// `본번` 또는 `본번-부번`.
pub fn building_number(main: u32, sub: u32) -> String {
    if sub == 0 {
        main.to_string()
    } else {
        format!("{main}-{sub}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn road(kind: EmdKind, sigungu: &str, emd: &str) -> RoadCode {
        RoadCode {
            road_code: "119901000001".into(),
            road_name: "가나다로".into(),
            road_name_roman: String::new(),
            emd_seq: "01".into(),
            sido: "서울특별시".into(),
            sido_roman: String::new(),
            sigungu: sigungu.into(),
            sigungu_roman: String::new(),
            emd_name: emd.into(),
            emd_name_roman: String::new(),
            emd_kind: kind,
            emd_code: String::new(),
            in_use: true,
            change_reason: String::new(),
            change_history: String::new(),
            notice_date: String::new(),
            cancel_date: String::new(),
        }
    }

    fn addr(level: BuildingLevel, main: u32, sub: u32) -> RoadAddress {
        RoadAddress {
            mgmt_no: "1".into(),
            road_code: "119901000001".into(),
            emd_seq: "01".into(),
            level,
            main_no: main,
            sub_no: sub,
            zone_no: "09901".into(),
            change_code: None,
            notice_date: String::new(),
            previous_address: String::new(),
            has_detail_address: false,
        }
    }

    fn extra(apartment: bool, name: &str) -> ExtraInfo {
        ExtraInfo {
            mgmt_no: "1".into(),
            admin_dong_code: String::new(),
            admin_dong_name: String::new(),
            postal_code: String::new(),
            postal_seq: String::new(),
            bulk_delivery_name: String::new(),
            building_name_registry: String::new(),
            building_name: name.into(),
            is_apartment: apartment,
        }
    }

    #[test]
    fn dong_without_apartment_shows_dong_name() {
        let r = road(EmdKind::Dong, "가상구", "가상동");
        let a = addr(BuildingLevel::Ground, 12, 0);
        let e = extra(false, "가상빌딩");
        assert_eq!(
            road_address(&a, &r, Some(&e)),
            "서울특별시 가상구 가나다로 12 (가상동)"
        );
    }

    #[test]
    fn detail_goes_after_a_comma_and_before_the_reference() {
        let r = road(EmdKind::Dong, "가상구", "가상동");
        let a = addr(BuildingLevel::Ground, 15, 3);
        let e = extra(true, "가상파크");
        let parts = RoadParts::of(&a, &r);
        let name = apartment_name(Some(&e));
        assert_eq!(
            road_text_with_detail(&parts, name, "101동 1203호"),
            "서울특별시 가상구 가나다로 15-3, 101동 1203호 (가상동, 가상파크)"
        );
        assert_eq!(
            road_text_with_detail(&parts, name, ""),
            road_text(&parts, name)
        );
    }

    #[test]
    fn dong_with_apartment_shows_dong_and_building() {
        let r = road(EmdKind::Dong, "가상구", "가상동");
        let a = addr(BuildingLevel::Ground, 15, 3);
        let e = extra(true, "가상파크");
        assert_eq!(
            road_address(&a, &r, Some(&e)),
            "서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)"
        );
    }

    #[test]
    fn eupmyeon_goes_into_body_and_apartment_into_reference() {
        let mut r = road(EmdKind::EupMyeon, "가상군", "가상읍");
        r.sido = "경기도".into();
        let a = addr(BuildingLevel::Ground, 103, 2);
        assert_eq!(
            road_address(&a, &r, Some(&extra(false, "읍사무소"))),
            "경기도 가상군 가상읍 가나다로 103-2"
        );
        assert_eq!(
            road_address(&a, &r, Some(&extra(true, "가상마을아파트"))),
            "경기도 가상군 가상읍 가나다로 103-2 (가상마을아파트)"
        );
    }

    #[test]
    fn underground_label_sits_between_road_and_number() {
        let r = road(EmdKind::Dong, "가상구", "가상동");
        let a = addr(BuildingLevel::Underground, 7, 0);
        assert_eq!(
            road_address(&a, &r, None),
            "서울특별시 가상구 가나다로 지하 7 (가상동)"
        );
    }

    #[test]
    fn missing_sigungu_is_skipped() {
        let mut r = road(EmdKind::Dong, "", "새빛동");
        r.sido = "세종특별자치시".into();
        r.road_name = "하늘대로".into();
        let a = addr(BuildingLevel::Ground, 50, 0);
        assert_eq!(
            road_address(&a, &r, None),
            "세종특별자치시 하늘대로 50 (새빛동)"
        );
    }

    #[test]
    fn unassigned_emd_has_no_reference() {
        let r = road(EmdKind::Unassigned, "가상구", "");
        let a = addr(BuildingLevel::Ground, 1, 0);
        assert_eq!(road_address(&a, &r, None), "서울특별시 가상구 가나다로 1");
    }

    #[test]
    fn jibun_with_ri_and_mountain() {
        let j = Jibun {
            mgmt_no: "1".into(),
            seq: "1".into(),
            legal_dong_code: "4199025021".into(),
            sido: "경기도".into(),
            sigungu: "가상군".into(),
            legal_emd: "가상읍".into(),
            legal_ri: "가상리".into(),
            is_mountain: true,
            main_no: 456,
            sub_no: 7,
            is_representative: true,
        };
        assert_eq!(jibun_address(&j), "경기도 가상군 가상읍 가상리 산 456-7");
    }

    #[test]
    fn english_road_address_formats_official_order() {
        let seoul = EnglishRoadParts {
            sido: "Seoul",
            sigungu: "Jongno-gu",
            emd_kind: EmdKind::Dong,
            emd_name: "Sejongno",
            road_name: "Sejong-daero",
            level: BuildingLevel::Ground,
            main_no: 209,
            sub_no: 0,
        };
        assert_eq!(
            english_road_text(&seoul),
            "209, Sejong-daero, Jongno-gu, Seoul"
        );

        let eup = EnglishRoadParts {
            sido: "Gyeonggi-do",
            sigungu: "Yeongtong-gu, Suwon-si",
            emd_kind: EmdKind::EupMyeon,
            emd_name: "Gasang-eup",
            road_name: "Gasang-gil",
            level: BuildingLevel::Underground,
            main_no: 15,
            sub_no: 3,
        };
        assert_eq!(
            english_road_text(&eup),
            "Jiha 15-3, Gasang-gil, Gasang-eup, Yeongtong-gu, Suwon-si, Gyeonggi-do"
        );

        let sejong = EnglishRoadParts {
            sido: "Sejong-si",
            sigungu: "",
            emd_kind: EmdKind::Dong,
            emd_name: "Saebit-dong",
            road_name: "Haneul-daero",
            level: BuildingLevel::Ground,
            main_no: 50,
            sub_no: 0,
        };
        assert_eq!(english_road_text(&sejong), "50, Haneul-daero, Sejong-si");
    }
}
