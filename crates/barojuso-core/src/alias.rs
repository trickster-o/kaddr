//! 지역 별칭: 옛 명칭과 통용 약칭을 주소DB의 지역으로 매핑한다.
//!
//! 근거는 `docs/data-format.md`의 "지역 별칭과 행정구역 개편"에 정리되어 있다.
//!
//! - **시도 별칭** ([`sido_alias_readings`]): `강원도` → 강원특별자치도처럼 시도 전체를 가리키거나,
//!   `광주광역시` → 전남광주통합특별시의 구 5곳처럼 통합된 시도의 일부를 가리킨다.
//! - **시군구 별칭** ([`sigungu_alias_areas`]): 명칭 변경·분할된 시군구의 옛 이름
//!   (`인천 중구` → 제물포구·영종구). 타 시도에 동명 시군구가 존재하므로
//!   검색 시 현재 이름과 이 지역을 함께 조회한다.
//!
//! 시도 별칭은 **최신 주소DB 기준 해석**을 먼저 둔다. 적재된 주소DB에 시도가 모두 존재하는
//! 첫 해석을 선택하므로, 개편 전 주소DB(시도명이 `강원도`)에서도 `강원` → `강원도`로 동작한다.

use std::fmt;

/// 주소DB의 지역: 시도 하나 전체, 또는 그 시도의 시군구 몇 곳.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area<'a> {
    /// 시도명
    pub sido: &'a str,
    /// 시군구명. 비어 있으면 시도 전체다.
    pub sigungus: &'a [&'a str],
}

impl<'a> Area<'a> {
    /// 시도 전체.
    pub const fn whole(sido: &'a str) -> Self {
        Area {
            sido,
            sigungus: &[],
        }
    }

    /// 시도의 시군구 몇 곳.
    pub const fn part(sido: &'a str, sigungus: &'a [&'a str]) -> Self {
        Area { sido, sigungus }
    }

    /// (시도, 시군구)가 이 지역 안인지.
    pub fn contains(&self, sido: &str, sigungu: &str) -> bool {
        self.sido == sido && (self.sigungus.is_empty() || self.sigungus.contains(&sigungu))
    }
}

/// `강원특별자치도`, `인천광역시 제물포구·영종구`, 시군구가 5곳을 넘으면 `전남광주통합특별시 시군구 22곳`.
impl fmt::Display for Area<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.sigungus.len() {
            0 => write!(f, "{}", self.sido),
            1..=5 => write!(f, "{} {}", self.sido, self.sigungus.join("·")),
            n => write!(f, "{} 시군구 {n}곳", self.sido),
        }
    }
}

const JEONNAM_GWANGJU: &str = "전남광주통합특별시";

/// 옛 광주광역시의 구. 전남광주통합특별시의 시군구코드 12210~12330 (2026-11 주소DB에서 확인).
const FORMER_GWANGJU_GU: &[&str] = &["동구", "서구", "남구", "북구", "광산구"];

/// 옛 전라남도의 시군. 전남광주통합특별시의 나머지 시군구 22곳 (2026-11 주소DB에서 확인).
const FORMER_JEONNAM_SIGUNGU: &[&str] = &[
    "목포시",
    "여수시",
    "순천시",
    "나주시",
    "광양시",
    "담양군",
    "곡성군",
    "구례군",
    "고흥군",
    "보성군",
    "화순군",
    "장흥군",
    "강진군",
    "해남군",
    "영암군",
    "무안군",
    "함평군",
    "영광군",
    "장성군",
    "완도군",
    "진도군",
    "신안군",
];

const FORMER_GWANGJU: Area<'static> = Area::part(JEONNAM_GWANGJU, FORMER_GWANGJU_GU);
const FORMER_JEONNAM: Area<'static> = Area::part(JEONNAM_GWANGJU, FORMER_JEONNAM_SIGUNGU);
/// 경기도 광주시. `광주`만 적으면 이쪽일 수도 있다.
const GYEONGGI_GWANGJU: Area<'static> = Area::part("경기도", &["광주시"]);

/// 시도 별칭 → 해석 목록 (최신 주소DB 기준 우선). 별칭이 아니면 빈 슬라이스.
///
/// 각 해석은 하나 이상의 지역 묶음이며, 적재된 주소DB에 시도가 모두 존재하는 첫 해석을 사용한다.
pub fn sido_alias_readings(name: &str) -> &'static [&'static [Area<'static>]] {
    match name {
        // 법률로 이름이 바뀌거나 통합된 시도
        // 강원특별자치도 설치 등에 관한 특별법, 2023-06-11 시행
        "강원도" => const { &[&[Area::whole("강원특별자치도")]] },
        // 전북특별자치도 설치 등에 관한 특별법, 2024-01-18 시행
        "전라북도" => const { &[&[Area::whole("전북특별자치도")]] },
        // 전라남도·광주광역시 통합(2026-07-01). 옛 이름은 기존 구역만 가리킨다.
        "전라남도" => const { &[&[FORMER_JEONNAM]] },
        "광주광역시" => const { &[&[FORMER_GWANGJU]] },
        // 통합특별시의 공식 약칭
        "광주특별시" => const { &[&[Area::whole(JEONNAM_GWANGJU)]] },
        // 2006-07-01 제주특별자치도 출범 전 이름. 지금도 흔히 쓴다.
        "제주도" => const { &[&[Area::whole("제주특별자치도")]] },

        // 널리 쓰는 약칭
        "서울" | "서울시" => const { &[&[Area::whole("서울특별시")]] },
        "부산" | "부산시" => const { &[&[Area::whole("부산광역시")]] },
        "대구" | "대구시" => const { &[&[Area::whole("대구광역시")]] },
        "인천" | "인천시" => const { &[&[Area::whole("인천광역시")]] },
        "대전" | "대전시" => const { &[&[Area::whole("대전광역시")]] },
        "울산" | "울산시" => const { &[&[Area::whole("울산광역시")]] },
        "세종" | "세종시" => const { &[&[Area::whole("세종특별자치시")]] },
        "경기" => const { &[&[Area::whole("경기도")]] },
        "강원" => const { &[&[Area::whole("강원특별자치도")], &[Area::whole("강원도")]] },
        "충북" => const { &[&[Area::whole("충청북도")]] },
        "충남" => const { &[&[Area::whole("충청남도")]] },
        "전북" => const { &[&[Area::whole("전북특별자치도")], &[Area::whole("전라북도")]] },
        "전남" => const { &[&[FORMER_JEONNAM], &[Area::whole("전라남도")]] },
        // 옛 광주광역시와 경기도 광주시를 함께 본다. 둘 다에 있으면 모호로 돌려준다.
        "광주" => {
            const {
                &[
                    &[FORMER_GWANGJU, GYEONGGI_GWANGJU],
                    &[Area::whole("광주광역시"), GYEONGGI_GWANGJU],
                ]
            }
        }
        "경북" => const { &[&[Area::whole("경상북도")]] },
        "경남" => const { &[&[Area::whole("경상남도")]] },
        "제주" => const { &[&[Area::whole("제주특별자치도")]] },

        // 넣지 않은 것: `광주시`는 경기도 광주시의 시군구명이라 시군구로 읽는다.
        _ => &[],
    }
}

/// 시군구 별칭 → 그 구역을 이어받은 지금 시군구. 별칭이 아니면 빈 목록.
///
/// 옛 이름과 같은 시군구가 다른 시도에 지금도 있으므로, 검색은 그 이름의 시군구와 이 지역을 함께 본다.
pub fn sigungu_alias_areas(name: &str) -> &'static [Area<'static>] {
    const INCHEON: &str = "인천광역시";
    const GYEONGGI: &str = "경기도";
    const GYEONGNAM: &str = "경상남도";
    const CHUNGBUK: &str = "충청북도";
    const CHUNGNAM: &str = "충청남도";
    match name {
        // 인천광역시 제물포구·영종구 및 검단구 설치 등에 관한 법률, 2026-07-01 시행.
        // 중구 내륙과 동구 → 제물포구, 중구 섬 지역 → 영종구, 서구 → 서해구·검단구.
        "중구" => const { &[Area::part(INCHEON, &["제물포구", "영종구"])] },
        "동구" => const { &[Area::part(INCHEON, &["제물포구"])] },
        "서구" => const { &[Area::part(INCHEON, &["서해구", "검단구"])] },
        // 인천광역시 남구 명칭 변경에 관한 법률 (법률 제15499호), 2018-07-01 시행.
        "남구" => const { &[Area::part(INCHEON, &["미추홀구"])] },

        // 옛 시군구 통합·승격 명칭
        "마산" | "마산시" => {
            const {
                &[Area::part(
                    GYEONGNAM,
                    &["창원시 마산합포구", "창원시 마산회원구"],
                )]
            }
        }
        "진해시" => const { &[Area::part(GYEONGNAM, &["창원시 진해구"])] },
        "청원군" => {
            const {
                &[Area::part(
                    CHUNGBUK,
                    &[
                        "청주시 상당구",
                        "청주시 서원구",
                        "청주시 흥덕구",
                        "청주시 청원구",
                    ],
                )]
            }
        }
        "여주군" => const { &[Area::part(GYEONGGI, &["여주시"])] },
        "당진군" => const { &[Area::part(CHUNGNAM, &["당진시"])] },

        // 널리 쓰는 구 접두 약칭·관용 지명 (공식 시도·시군구·법정동명과 그대로 겹치지 않는 이름만.
        // 이미 다른 시도·시군구가 적혀 있으면 동·면 줄임(`울산 동구 일산` 등)과 충돌하므로 무시한다.)
        "일산" => {
            const {
                &[Area::part(
                    GYEONGGI,
                    &["고양시 일산동구", "고양시 일산서구"],
                )]
            }
        }
        "판교" => const { &[Area::part(GYEONGGI, &["성남시 분당구"])] },
        "광교" => const { &[Area::part(GYEONGGI, &["수원시 영통구", "용인시 수지구"])] },
        "송도" => const { &[Area::part(INCHEON, &["연수구"])] },
        "청라" => const { &[Area::part(INCHEON, &["서해구", "서구"])] },
        "위례" => {
            const {
                &[
                    Area::part("서울특별시", &["송파구"]),
                    Area::part(GYEONGGI, &["성남시 수정구", "하남시"]),
                ]
            }
        }
        _ => &[],
    }
}

/// 시군구 별칭 가운데 옛 시군구명이 아닌 관용 지명·구 접두 약칭인지.
pub fn is_common_place_alias(name: &str) -> bool {
    matches!(name, "일산" | "판교" | "광교" | "송도" | "청라" | "위례")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_reading(name: &str) -> &'static [Area<'static>] {
        sido_alias_readings(name)[0]
    }

    #[test]
    fn known_aliases() {
        assert_eq!(first_reading("강원도"), [Area::whole("강원특별자치도")]);
        assert_eq!(first_reading("서울"), [Area::whole("서울특별시")]);
        assert_eq!(first_reading("광주특별시"), [Area::whole(JEONNAM_GWANGJU)]);
        // 개편 전 주소DB 호환용 fallback 해석
        assert_eq!(sido_alias_readings("강원")[1], [Area::whole("강원도")]);
        assert_eq!(sido_alias_readings("전남")[1], [Area::whole("전라남도")]);
    }

    #[test]
    fn old_names_of_a_merged_sido_cover_only_their_part() {
        let gwangju = first_reading("광주광역시");
        assert!(gwangju[0].contains(JEONNAM_GWANGJU, "광산구"));
        assert!(!gwangju[0].contains(JEONNAM_GWANGJU, "목포시"));
        let jeonnam = first_reading("전라남도");
        assert!(jeonnam[0].contains(JEONNAM_GWANGJU, "목포시"));
        assert!(!jeonnam[0].contains(JEONNAM_GWANGJU, "광산구"));
        assert_eq!(first_reading("전남"), jeonnam);
        // 두 구역은 겹치지 않고, 합치면 통합특별시의 시군구 27곳이다.
        assert!(
            FORMER_GWANGJU_GU
                .iter()
                .all(|g| !FORMER_JEONNAM_SIGUNGU.contains(g))
        );
        assert_eq!(FORMER_GWANGJU_GU.len() + FORMER_JEONNAM_SIGUNGU.len(), 27);
    }

    #[test]
    fn gwangju_alone_also_means_gyeonggi_gwangju_si() {
        let reading = first_reading("광주");
        assert!(reading.iter().any(|a| a.contains("경기도", "광주시")));
        assert!(reading.iter().any(|a| a.contains(JEONNAM_GWANGJU, "북구")));
        assert!(
            !reading
                .iter()
                .any(|a| a.contains(JEONNAM_GWANGJU, "목포시"))
        );
        // `광주시`는 시군구명이다.
        assert!(sido_alias_readings("광주시").is_empty());
    }

    #[test]
    fn sigungu_names_are_not_sido_aliases() {
        assert!(sido_alias_readings("제주시").is_empty());
        assert!(sido_alias_readings("종로구").is_empty());
        assert!(sido_alias_readings("중구").is_empty());
    }

    #[test]
    fn incheon_old_gu() {
        let holds = |old: &str, sigungu: &str| {
            sigungu_alias_areas(old)
                .iter()
                .any(|a| a.contains("인천광역시", sigungu))
        };
        assert!(holds("중구", "제물포구"));
        assert!(holds("중구", "영종구"));
        assert!(holds("동구", "제물포구"));
        assert!(holds("서구", "서해구"));
        assert!(holds("서구", "검단구"));
        assert!(holds("남구", "미추홀구"));
        assert!(!holds("동구", "영종구"));
        // 다른 시도의 같은 이름 구는 별칭 지역이 아니다 (지금 이름으로 따로 찾는다).
        assert!(
            !sigungu_alias_areas("중구")
                .iter()
                .any(|a| a.contains("서울특별시", "중구"))
        );
        assert!(sigungu_alias_areas("종로구").is_empty());
    }

    #[test]
    fn display() {
        assert_eq!(Area::whole("서울특별시").to_string(), "서울특별시");
        assert_eq!(
            sigungu_alias_areas("중구")[0].to_string(),
            "인천광역시 제물포구·영종구"
        );
        assert_eq!(FORMER_JEONNAM.to_string(), "전남광주통합특별시 시군구 22곳");
    }
}
