# 바로주소 (barojuso)

[![CI](https://github.com/trickster-o/kaddr/actions/workflows/ci.yml/badge.svg)](https://github.com/trickster-o/kaddr/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/trickster-o/kaddr?label=%EB%82%B4%EB%A0%A4%EB%B0%9B%EA%B8%B0)](https://github.com/trickster-o/kaddr/releases/latest)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue)](#라이선스)

**엑셀 속 주소를 인터넷 없이 표준 도로명주소로 한 번에 정리하는 무료 프로그램입니다.**

주문서·거래처 목록의 제각각인 주소(오타, 지번, 옛 주소, 배송 메모가 섞인 주소)를 넣으면 표준 도로명주소·지번주소·우편번호·영문 주소로 바꿔 줍니다. 손님 주소를 외부 서버로 보내지 않고 이 PC 안에서만 처리합니다.

![여러 주소 정리 화면: 8건 중 6건은 바로 쓰고, 확인할 주소와 못 찾은 주소에는 고치는 방법을 보여 줍니다](docs/ui-preview.png)

- **인터넷 없이, 손님 주소는 밖으로 나가지 않습니다.** 행정안전부 주소DB를 내려받아 이 PC에서만 찾습니다. API 키도 필요 없습니다.
- **엉망으로 적은 주소도 찾습니다.** `서울 종로구 세종대러209, 3F`처럼 오타가 있거나, 지번·옛 도로명·건물 이름만 적었거나, 우편번호·연락처·현관 비밀번호가 섞여 있어도 주소만 골라 읽습니다.
- **확실하지 않으면 고르지 않습니다.** 후보가 여럿이면 임의로 하나를 고르지 않고 **확인할 주소**로 따로 모읍니다. 내려받은 엑셀에서는 확인할 줄을 노란색, 못 찾은 줄을 빨간색으로 칠해 둡니다.
- **빠르고 가볍습니다.** 전국 643만 건을 1GB 메모리에 올려 1초에 약 20만 건을 찾습니다. 설치 없이 실행 파일 하나로 돌아갑니다.

## 내려받아 쓰기 (개발 도구 필요 없음)

1. [Releases](https://github.com/trickster-o/kaddr/releases/latest)에서 내 운영체제에 맞는 압축 파일을 받습니다. Windows는 `barojuso-…-x86_64-pc-windows-msvc.zip`입니다.
2. [주소기반산업지원서비스](https://business.juso.go.kr)에서 **주소DB 전체분**(무료)을 받아 압축을 풉니다.
3. `baro.exe`를 더블클릭하고, 처음 한 번만 주소DB 폴더를 고릅니다. 다음부터는 실행하자마자 씁니다.

자세한 순서와 화면 설명은 [처음 사용하기](docs/getting-started.md)에 있습니다. 처음 실행할 때 "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**을 누릅니다(코드 서명을 하지 않은 오픈소스 프로그램이라 뜨는 경고입니다).

주소 하나만 찾을 때는 **주소 찾기** 화면에 적으면 됩니다. 오타를 고쳐 찾은 경우에는 그렇다고 알려 줍니다.

![주소 찾기 화면: 오타가 있는 주소를 표준 도로명주소·지번주소·우편번호·영문 주소로 보여 줍니다](docs/ui-search.png)

## 이런 분께 맞습니다

- 주문서·배송 목록의 주소를 택배 송장에 맞게 정리해야 하는 **온라인 판매자·쇼핑몰 운영자**
- 거래처·회원 주소록을 표준 주소로 맞춰야 하는 **사무·고객 관리 담당자**
- 고객 주소를 외부 API로 보낼 수 없는 환경에서 주소 정제가 필요한 **개발자** (Rust 라이브러리·CLI·로컬 HTTP API 제공)

## English

Barojuso is a free, offline Korean address normalizer. Load the official road-name address database from the Ministry of the Interior and Safety once, then clean up thousands of messy addresses (typos, old lot-number addresses, delivery notes) into standard road-name, lot-number, postal code and English addresses — without sending customer data anywhere. It ships as a single executable with a local web GUI, a CLI (`baro`) and a Rust library (`barojuso-core`). When a match is not certain, it returns `Ambiguous` with candidates instead of guessing.

## 배경

기존 한국 주소 라이브러리 대부분은 정부 API 래퍼 형태라 API 키와 네트워크가 필요하고, 고객 주소 데이터가 외부로 전송됩니다. 바로주소는 공개된 주소DB 전체분을 로컬 메모리에 적재해 외부 전송 없이 대량 주소를 빠르게 정제하는 것을 목표로 합니다. 현재 버전은 **1.1.0**이며, 예전 이름은 `kaddr`입니다.

도로명·지역·지번 오타(자모 열 Damerau-Levenshtein·음절 자리 바꿈·끝 글자 생략 포함)와 비주소 잡음·마스킹 입력을 처리하며, 1순위 후보의 다중 도메인 보정 신뢰도 점수(`confidence`), 2층 유연 추천(`suggest`), 로컬 웹 GUI(`baro ui`)를 함께 제공합니다. 후보가 여러 개로 갈리면 `모호` 상태와 후보 목록·매칭 근거를 함께 반환하며, 일괄 정제 시 `모호`와 `없음` 건만 추려 검토할 수 있습니다.

## 빠른 실행

저장소에 포함된 가상 fixture 데이터로 바로 실행해 볼 수 있습니다.

```console
$ cargo run -p barojuso -- lookup crates/barojuso-core/tests/fixtures/sample --road 가나다로 --number 15-3
도로명주소  서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)
지번주소    서울특별시 가상구 가상동 130
우편번호    09902
```

실제 주소DB를 `data/`에 넣어 둔 경우:

```console
$ baro check data/
...
건수
  도로명코드      372458
  도로명주소     6428081
  지번           8201080  (대표지번 6428081)
  부가정보       6428081
...
문제 없음

$ baro search data/ "서울특별시 종로구 세종대로 209, 3층 (세종로)"
상태        확정
신뢰도      0.9999
처리 코드   road (도로명주소로 찾음)
읽은 내용   괄호 안 무시: (세종로)
읽은 내용   도로명: 세종대로
읽은 내용   건물번호: 209
읽은 내용   시도: 서울특별시
읽은 내용   시군구: 종로구
읽은 내용   상세주소: 3층

1. 서울특별시 종로구 세종대로 209, 3층 (세종로)
   지번 서울특별시 종로구 세종로 77-6
   우편번호 03171

$ baro search data/ "부산광역시 세종대로 209"
상태        없음
처리 코드   not_in_region (적은 지역에 없음)
이유        도로명과 건물번호는 있지만 적은 지역에 없습니다
읽은 내용   도로명: 세종대로
읽은 내용   건물번호: 209
읽은 내용   시도: 부산광역시
```

주소를 적지 않으면 주소DB를 한 번만 읽은 뒤 주소를 한 줄씩 입력받습니다. `q`를 입력하면 끝납니다.

```console
$ baro search data/
불러오기: 9.60초
색인: 2.20초
찾을 주소를 입력하세요. 끝내려면 q를 입력하거나 Ctrl+C를 누르세요.

주소> 종로 세종대로209, 3층
상태        확정
신뢰도      0.9999
처리 코드   road (도로명주소로 찾음)
...

주소> q
```

반복 조회나 일괄 처리를 할 때는 바이너리 캐시를 한 번 만들어 두면 0.5초 안에 바로 시작합니다. `stats`, `search`, `lookup` 모두 폴더와 캐시 파일을 동일하게 받습니다.

```console
$ baro build data/ data/barojuso.idx
$ baro search data/barojuso.idx "서울 종로구 세종대로209, 3층"
$ baro search data/barojuso.idx --input 주소목록.txt --output 결과.tsv --format tsv --quiet
$ baro ui data/barojuso.idx
```

`baro ui`는 로컬 브라우저에서 쉬운 보기(기본: 쉬운 말 판정·말로 쓴 신뢰도·용어 도움말)와 자세히 보기(처리코드·신뢰도 숫자·정부 코드) 전환, 단건 조회(실시간 자동완성·하이라이트·영문 도로명주소·정부 코드 상세표)·2층 유연 추천·엑셀(`.xlsx`)/CSV/TSV 일괄 정제(원본 열 공백·줄바꿈 보존·출력 열 선택·같은 건물/같은 배송 지점 구분 묶기·UTF-8/CP949 판별 및 인코딩 직접 선택)·`모호` 후보 수동 확정 및 미매칭 추천 채택·로컬 사용자 사전(`내 사전` 탭 및 "다음에도 기억하기")·`.xlsx`/CSV/TSV/JSONL 내보내기를 제공하는 웹 GUI와 로컬 HTTP JSON API(`/api/info`, `/api/search`, `/api/autocomplete`, `/api/suggest`, `/api/decode`, `/api/batch`, `/api/export/xlsx`, `/api/sample/xlsx`, `/api/dict`)를 외부 네트워크 연결 없이 띄웁니다. `baro search --dict barojuso-dict.tsv`로 CLI에서도 같은 사전을 재사용할 수 있습니다.

명령 없이 `baro`만 실행하면 사용자 데이터 폴더의 `barojuso.idx`(실행 파일 옆에 있으면 그 파일)로 같은 화면을 엽니다. 캐시가 아직 없으면 주소DB 폴더를 고르는 첫 설정 화면을 열고, 이미 실행 중이면 새로 띄우지 않고 열린 화면을 다시 엽니다. 일괄 정제 결과와 검토 내용은 브라우저(IndexedDB)에 자동 저장되어, 창을 닫았다 다시 열어도 7일 동안 이어서 할 수 있습니다.

내 사전(`barojuso-dict.tsv`)과 작업 기록(`barojuso-audit.jsonl`)은 사용자 데이터 폴더(Windows `%LOCALAPPDATA%\barojuso`, macOS `~/Library/Application Support/barojuso`, Linux `~/.local/share/barojuso`)에 저장되며, 예전처럼 주소DB 옆에 사전이 있으면 처음 실행할 때 새 위치로 복사합니다. 작업 기록에는 일괄 정제·수동 확정·사전 변경·내보내기를 작업 ID·행 번호·건물관리번호로만 남기고 입력 주소 원문은 남기지 않습니다(`--audit-log`로 위치 변경, `--no-audit-log`로 끄기). 일괄 정제는 한 번에 100,000행, 업로드 파일 32MB까지 처리합니다.

`--input`은 UTF-8(BOM 포함)과 CP949 파일을 모두 읽으며, 깨진 바이트(디코딩 오류)가 있으면 손상 행 수와 첫 위치를 알리고 중단합니다(`--encoding utf8|cp949`로 인코딩을 지정하거나 `--allow-lossy`로 손상 행만 오류 표시 후 계속 진행할 수 있습니다). `--format`으로 `text`·`tsv`·`jsonl` 출력을 고를 수 있습니다(`tsv`·`jsonl`의 대표 주소 필드는 `확정`일 때만 채워지며, `tsv` 맨 끝 열과 `jsonl`의 `"confidence"`에 신뢰도 점수가 소수 넷째 자리까지 기록됩니다). 일괄 정제에서는 예를 들어 `status == "확정"`이면서 `confidence >= 0.99`인 행만 자동 승인하고 나머지를 검토 대상으로 분리할 수 있습니다. 표준 입력 파이프(`baro search data/ < 주소목록.txt`)로 넘길 수도 있으며, PowerShell 5.1에서 파이프를 쓸 때는 한글이 `?`로 바뀌지 않도록 `$OutputEncoding = [Text.Encoding]::UTF8`을 먼저 설정하거나 `--input`을 사용합니다.

## 라이브러리로 쓰기

핵심 엔진은 `barojuso-core` crate로 따로 쓸 수 있습니다.

```rust
use barojuso_core::{AddressDb, Status};

let db = AddressDb::load_cache("data/barojuso.idx")?;
let result = db.search("서울특별시 종로구 세종대로 209, 3층");
match result.confirmed_normalized() {
    Some(address) => println!("확정: {address}"),
    None if result.status == Status::Ambiguous => {
        for c in &result.candidates {
            println!("후보: {}", c.road_address());
        }
    }
    None => println!("없음: {:?}", result.reason),
}
```

확정 주소는 `confirmed`·`confirmed_normalized`로만 꺼냅니다. `best`·`preview_normalized`는 `모호` 결과에서도 첫 후보를 돌려주는 미리 보기용입니다. 자세한 내용은 [crates/barojuso-core/README.md](crates/barojuso-core/README.md)를 참고하세요.

## 현재 지원 기능

- **주소DB 파싱 및 무결성 검사 (`baro check`)**
  - UTF-8(BOM 포함)·CP949 인코딩 자동 판별, 파일명이 아닌 첫 줄 형식으로 테이블 종류 판별
  - 전체를 메모리에 올리지 않고 전국 데이터(약 1.4GB)의 형식·테이블 참조 무결성을 ~6초, 메모리 ~320MB로 검증
- **압축 적재·바이너리 캐시 v4 및 월별 갱신 (`baro build`, `update`, `rollback`, `stats`, `lookup`, `search`)**
  - 문자열 인터닝 풀(`StrPool`)과 정수 키 배열 조인으로 전국 643만 주소·820만 지번을 약 1GB 메모리에 적재
  - 캐시 v4 헤더(기준일·빌드 시각·원본 건수 요약·XXH64 본문 체크섬), `[자료건수]…txt` 자동 검증, 교체 전 건물 추가·폐지·변경 및 사용자 사전 영향 미리 보기, `.prev` 백업과 한 번에 되돌리기 지원
  - 원본 텍스트 적재 ~10.8초 + 색인 ~2.5초, 캐시 v4 로드 **~0.6초**(체크섬 검증 포함), 초당 약 20만 건 조회
  - CLI 일괄 입력(`--input`, `--output`, `--format tsv|jsonl`, `--quiet`), 대화형 검색, 로컬 웹 GUI·HTTP JSON API(`baro ui`) 지원
- **주소 문자열 검색·정규화 (`baro search`, `AddressDb::search`)**
  - 공식 표기, 쉼표 구분 상세주소(`세종대로 209, 3층`), 도로명·건물번호 붙여 쓰기(`세종대로209`, `마바사길지하7`), 띄어 쓴 도로명(`세종대로 23길`, `중성로 32 번길`)
  - 시도·시군구까지 모두 붙여 쓴 입력(`서울특별시종로구세종대로209`)
  - 시군구 약칭과 일반구가 있는 시(`종로 세종대로 209`, `수원 팔달구`) — 동 이름과 겹치는 약칭(`하동`)은 두 가지로 읽어 둘 다 맞으면 `모호`
  - 지번주소 입력(`세종로 77-6`, 산 지번, 법정리, 관련지번 포함) → 도로명주소 매핑
  - `번지` 표기(`77-6번지`, `세종대로 209번지`) — `77번지 6호`는 지번 77-6과 77번지의 6호를 모두 찾아 둘 다 있으면 `모호`
  - 여러 지번(`217-2.3`, `71~73`)과 지번 뒤에 붙여 쓴 꼬리말(`1562외3필지`), 행정리(`광령1리 12` → 광령리), 한자로 구별한 법정리(`평사리(坪沙)`, `평사(坪)리` 및 한자 없는 `평사리 30-2`)
  - 지하 건물이 없는 `지하` 건물번호(`세종대로 지하 209` → 지상 건물), 동이 된 지역의 옛 읍면 이름(`평택시 고덕면` → 고덕동), 본번만 적고 부번이 빠진 도로명주소의 `모호` 후보 제시
  - 시도 약칭(`서울`, `경기`), 행정구역 개편 옛 명칭(`강원도`, `전라북도`, `광주광역시`·`전라남도`, `경상북도 군위군` → 대구광역시 군위군, 인천 `중구`·`동구`·`서구`·`남구`, 옛 `마산시`·`진해시` 등) 및 관용 지명(`일산`, `판교`, `광교`, `송도`, `청라`, `위례` — 다른 지역 동·면 줄임과 충돌 시 무시)
  - 행정동 입력(`역삼1동 123-4`) 처리 — 법정동·행정동 이름이 겹쳐 서로 다른 건물을 가리키면 `모호`로 반환
  - 건물명으로 후보 좁히기(`세종로 77-6 정부서울청사`)와 도로명·지번 없이 지역 + 건물명 조회(`종로구 정부서울청사`) — 시군구 건물명과 건축물대장 건물명을 함께 사용하고, 같은 이름이 여럿이거나 1자모 오타·부분 일치(`종로구 정부청사`)는 자동 확정하지 않고 `모호`로 반환
  - 건물번호 뒤 상세주소(`101동1203호`, `101-1203`, `지하 1층`, `지상2층`, `지층`, `3F`, `B1F`, `301호실`, `1002호 102동`, `2.0.8동 5.1.0.1호`, `2o8-5oo1호`, 전각 숫자·하이픈, `상가동`, `1층 114-2호`, 한글로 읽어 적은 번호 `이백팔동 오천백일호`, `에이동`, 건물명·참고항목) 분리 후 표준 표기로 재조합 — 여러 호·층(`102,103호`, `1~3층`)은 하나를 골라 넣지 않고 그대로 보존하며, `A동`↔`가동` 동일 세대 중복 묶기도 지원
  - **옛 도로명주소 기억**: 월별 갱신 때 도로명이 바뀌거나 번호가 다시 매겨진 건물의 옛 주소를 캐시 옆 `barojuso-history.tsv`에 쌓아 두고, 옛 도로명주소로 적은 입력도 지금 주소로 찾음(`old_address`, 자동 승인 기준 아래로 두어 검토). 철거·폐지된 건물은 없어졌다고 알림
  - **로컬 사용자 사전 (`--dict`, `/api/dict`, 웹 GUI `내 사전`)**: 자주 쓰는 약칭·거래처 주소나 검토 화면에서 수동 확정·추천 채택한 주소를 로컬 UTF-8 TSV 파일(`barojuso-dict.tsv`)에 기억해 두고 다음 단건 조회·일괄 정제에서 자동 적용(뒤에 붙은 상세주소도 자동 이어받기·정규화)
  - 비주소 잡음 정리와 마스킹 가드 — 대괄호 태그(`[03171]`, `[배송지]`), 우편번호 접두, 연락처, 배송 메모(현관 비밀번호 포함)를 정리하고, `*` 마스킹 주소가 임의의 건물명으로 오확정되지 않게 차단
  - 주소DB에 없는 도로명·지역·지번 오타 교정 — 한 자모·`번길`/`길` 혼동·가지도로 `번길`/`길` 생략(`세종대로 23 5`), 한 글자 빠짐·겹침, 한 글자 자모 둘, 시군구 범위 정준 자모 열 거리 1–2(받침 밀림·두 음절 분산·미완성 자모·음절 자리 바꿈·끝 글자 생략)와 지번 동·리 및 시군구·시도 오타를 가까운 차이 우선으로 교정
  - 처리 코드 13종 — 어떻게 찾았는지(`road`, `jibun`, `building_name`, `corrected_road`), 모호하면 지역이 겹치는지 한 지역 안에 여럿인지(`multiple_regions`, `multiple_buildings`), 없으면 무엇이 빠졌는지(`not_in_region`, `no_such_number`, `missing_number`, `region_only`, `not_address` 등) → [코드 목록](docs/design.md#9-처리-코드)
  - 신뢰도 점수(`confidence`, 0~1) — 음식점·통신판매업·상가정보 다중 도메인 Dev로 보정한 1순위 정답 확률 추정치(`확정`·`모호`에 제공, `모호` 상한 `0.85`, 지번 확정 + 미해석 꼬리 상한 `0.985`, `없음`은 `None`) → [신뢰도 설계](docs/design.md#15-신뢰도-점수)
  - **영문 도로명주소 및 정부 코드**: `209, Sejong-daero, Jongno-gu, Seoul` 공식 영문 도로명주소와 건물관리번호(25자리)·도로명코드(12자리)·법정동코드(10자리)·지번 PNU(19자리) 조회 지원
  - **2층 점수 기반 유연 추천 및 실시간 자동완성 (`baro search --suggest`, `AddressDb::suggest`, `AddressDb::autocomplete`)**
    - 1층 엄격 조회 결과를 바꾸지 않고, 어순 뒤바뀜·도로명 접미사 생략·심한 오타·번호 누락 입력에 대해 참고용 상위 후보와 적합도 점수·근거를 제안 → [2층 추천 설계](docs/design.md#17-2층-점수-기반-유연-추천-addressdbsuggest)

## 성능 및 정확도

2026년 11월 주소DB 전체분 기준 측정 결과입니다(Windows 10, release 빌드).

- **메모리·속도**: 전국 원본 적재 9.6초 + 색인 2.2초(캐시 v4 로드 **0.57~0.65초**, XXH64 체크섬 검증 포함), 최대 메모리 ~1GB, 검색 약 20만 건/초 → [설계 및 성능](docs/design.md#성능)
- **정확도 (합성)**: 전국 합성 테스트셋 51,463건(35개 변형, 시드 42)에서 1순위 정답 98.6%(도로명 오타·붙여 쓴 오타 각 98.3%, 시도부터 붙여 쓴 오타 98.2%, 한 글자 빠짐 89.1%, 한 글자 겹침 99.5%, 자모 둘 오타 99.0%, 띄어 쓴 도로명 100%), **`확정` 49,964건 중 오답 0건** → [정확도 측정](docs/evaluation.md)
- **실제 입력**: 공공 인허가 사업장 주소에서 Dev(60,000건) 1순위 97.8%·확정 57,529건 중 오답 4건, Holdout(60,000건) 1순위 97.9%·확정 57,589건 중 오답 5건, 본번이 없는 입력(Dev 91건·Holdout 46건) 모두 `없음`. 통신판매업 Test(1,636건) 1순위 98.7%·확정 1,566건 중 오답 0건, 상가정보 Test(20,712건, 우편번호·상호·배송 메모 잡음 포함) 1순위 98.5%·확정 20,049건 중 오답 11건, `*` 마스킹·잡음뿐인 입력 800건 모두 `없음` → [실제 입력 측정](docs/evaluation.md#실제-입력-공공-인허가-사업장-주소)
- **처음 보는 업종 수용 시험과 한계**: 개발·보정에 쓰지 않은 업종 3개 조합(의원·미용업, 세탁업·식품제조가공업, 숙박업·동물병원 각 20,000건) 결과도 그대로 공개합니다. CSV·`.xlsx` 일괄 정제 행 보존(각 20,207행 일치)을 통과했고 숙박업·동물병원 도로명 9,714건에서 엔진 의심 오답 0건을 기록했으나, 인허가 원본의 도로명·지번 불일치 비율이 업종마다 크게 다르며(음식점 Holdout 1만 건당 0.9건 대비 최대 64.8건) 지번 뒤 상가·건물명 꼬리 경계 사례가 남습니다. 새 업무에 도입하기 전에는 해당 업무 주소 일부로 먼저 확인하는 것을 권장합니다 → [수용 시험 및 한계](docs/evaluation.md#수용-시험)
- **신뢰도 보정**: 음식점·통신판매업·상가정보 Dev 5-겹 교차 검증(81,600건) ECE `0.0016`·Brier `0.00707`(`confidence ≥ 0.95` 자동 승인 96.1%·오답 10건, `≥ 0.99` 자동 승인 90.2%·오답 4건 — 지번 + 미해석 꼬리 상한 `0.985` 적용), 상가정보 Test ECE `0.0014`, Holdout ECE `0.0016`·Brier `0.00663`, 전국 합성 테스트셋 ECE `0.0057`·Brier `0.00415` → [신뢰도 보정](docs/evaluation.md#신뢰도-보정)
- **2층 유연 추천**: 어순 뒤바뀜·접미사 생략·심한 오타·번호 누락 입력 Test 1,668건에서 Hit@1 95.9%·Hit@5 96.8%, 1층이 `없음`으로 남긴 691건 중 93.1%를 상위 5 안에서 구제(건당 0.33ms) → [2층 유연 추천](docs/evaluation.md#2층-유연-추천)
- **결과가 없어야 하는 입력**: 건물번호 없음·지역만·없는 건물번호·다른 시도 8,000건 모두 `없음`, 처리 코드 100% 일치

## 주소 데이터 준비

이 저장소는 실제 주소 데이터를 포함하지 않습니다. 행정안전부 주소DB를 직접 내려받아 사용해야 합니다.

1. [주소기반산업지원서비스](https://business.juso.go.kr) → 주소정보 자료제공 → 주소정보 다운로드
2. **주소DB** 전체분 내려받기
3. 압축을 풀어 `.txt` 파일을 `data/` 폴더에 배치 (자세한 내용은 [data/README.md](data/README.md))

### 매달 주소DB 갱신하기

새 달의 주소DB 전체분 압축을 로컬 폴더(예: `202612_주소DB_전체분`)에 푼 뒤 CLI 또는 GUI에서 안전하게 교체할 수 있습니다. 앱이 정부 사이트에 접속하거나 자동으로 내려받지 않으며, 사용자가 받은 폴더만 읽습니다.

```console
# 1. 교체 전 건수 검증 + 건물 추가·폐지·변경 + 내 사전 영향 미리 보기
$ baro update 202612_주소DB_전체분 data/barojuso.idx --preview

# 2. 검증·임시 캐시 재로드 확인 후 안전하게 교체 (기존 캐시는 data/barojuso.idx.prev, 그 전 백업은 .prev2로 보관)
$ baro update 202612_주소DB_전체분 data/barojuso.idx

# 3. 문제가 있으면 백업 검증 후 한 번에 이전 DB로 되돌리기
$ baro rollback data/barojuso.idx

# (필요하면) 두 번 전 DB로 되돌리기
$ baro rollback data/barojuso.idx --generation 2
```

- 교체할 때 도로명주소가 바뀌거나 없어진 건물의 옛 주소를 캐시 옆 `barojuso-history.tsv`에 더합니다. 그 뒤로는 옛 도로명주소로 적은 주소도 지금 주소로 찾습니다(처음 만든 캐시에는 기록이 없고, 다음 갱신부터 쌓입니다).
- `[자료건수]…txt`의 건수가 한 항목이라도 다르면 교체를 중단하고 항목별 차이를 알려 줍니다. `[자료건수]` 파일이 없거나 읽을 수 없을 때는 경고하며 `--force` 옵션을 준 경우에만 진행합니다.
- `baro ui data/barojuso.idx` 화면의 **주소 자료 업데이트** 탭에서도 폴더 경로 입력 → **새 자료 확인하기** → **새 자료로 바꾸기** / **이전 자료로 되돌리기**를 그대로 실행할 수 있으며, 빌드 중에도 기존 DB로 검색이 중단되지 않습니다. 진행 중인 검증·빌드는 **검증·빌드 취소** 버튼으로 멈출 수 있고, 검증이 끝나 교체를 기다리는 동안에는 새 DB를 메모리에 올려 두지 않습니다.

**출처 및 고지**

- 원천 데이터 출처: 행정안전부 주소DB (주소기반산업지원서비스)
- 이 프로젝트는 정부 공식 서비스가 아니며 행정안전부와 무관합니다.
- 저장소의 라이선스는 코드에만 적용됩니다. 주소 데이터의 이용·재배포 조건은 제공 기관의 약관을 따릅니다.

## 향후 계획

- 선택적 내비게이션용 DB 오버레이(오프라인 위경도 지오코딩·복합건물 동 검증·옆 단지 역추적) 및 월 변동분 증분 반영(`baro update`)
- Python(PyO3)·WASM 언어 바인딩 및 사내 서버용 Docker 이미지

## 개발 및 검증

```console
cargo test --all
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo deny check
node --test crates/barojuso-cli/tests/gui/logic.test.js
```

배포 압축 파일 확인(릴리스 워크플로가 자동 실행):

```console
python scripts/release_smoke.py <barojuso-버전-대상.zip 또는 .tar.gz> crates/barojuso-core/tests/fixtures/sample
```

정확도 벤치마크(`data/`에 주소DB 필요):

```console
cargo run --release -p barojuso-eval -- gen data/ --count 2000 --seed 42 --out data/eval/synthetic.tsv
cargo run --release -p barojuso-eval -- run data/ data/eval/synthetic.tsv
```

## 문서

- [CHANGELOG.md](CHANGELOG.md): 버전별 주요 변경 이력
- [CONTRIBUTING.md](CONTRIBUTING.md): 개발 환경, 필수 검증, 기여 원칙
- [SECURITY.md](SECURITY.md): 오프라인 보안 모델, 로컬 서버 제한, 취약점 제보
- [docs/design.md](docs/design.md): 아키텍처, 설계 결정, 성능 측정, 향후 과제
- [docs/data-format.md](docs/data-format.md): 주소DB 스키마, 표기 규칙, 실데이터 관찰 메모
- [docs/evaluation.md](docs/evaluation.md): 합성·실제 입력·수용 시험 구성과 정확도 측정 결과

## 라이선스

[MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 듀얼 라이선스로 배포됩니다.
