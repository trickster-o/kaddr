# kaddr

[![CI](https://github.com/trickster-o/kaddr/actions/workflows/ci.yml/badge.svg)](https://github.com/trickster-o/kaddr/actions/workflows/ci.yml)

오프라인 한국 도로명주소 검색·정규화 엔진 (Rust)

*An offline Korean road-name address lookup and normalization engine written in Rust.*

행정안전부 주소DB 파일을 로컬에 두고, 외부 API 호출이나 네트워크 연결 없이 주소를 조회하고 표준 도로명주소로 정규화합니다. 현재 v0.1 개발 중이며 오타 허용 검색과 신뢰도 점수는 아직 구현되지 않았습니다.

## 배경

기존 한국 주소 라이브러리 대부분은 정부 API 래퍼 형태라 API 키와 네트워크가 필요하고, 고객 주소 데이터가 외부로 전송됩니다. `kaddr`는 공개된 주소DB 전체분을 로컬 메모리에 적재해 외부 전송 없이 대량 주소를 빠르게 정제하는 것을 목표로 합니다.

후보가 여러 개로 갈리면 임의로 하나를 고르지 않고 `모호` 상태와 후보 목록·매칭 근거를 함께 반환합니다. 일괄 정제 시 `모호`와 `없음` 건만 추려 검토할 수 있습니다.

## 빠른 실행

저장소에 포함된 가상 fixture 데이터로 바로 실행해 볼 수 있습니다.

```console
$ cargo run -p kaddr -- lookup crates/kaddr-core/tests/fixtures/sample --road 가나다로 --number 15-3
도로명주소  서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)
지번주소    서울특별시 가상구 가상동 130
우편번호    09902
```

실제 주소DB를 `data/`에 넣어 둔 경우:

```console
$ kaddr check data/
...
건수
  도로명코드      372458
  도로명주소     6428081
  지번           8201080  (대표지번 6428081)
  부가정보       6428081
...
문제 없음

$ kaddr search data/ "서울특별시 종로구 세종대로 209, 3층 (세종로)"
상태        확정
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

$ kaddr search data/ "부산광역시 세종대로 209"
상태        없음
처리 코드   not_in_region (적은 지역에 없음)
이유        도로명과 건물번호는 있지만 적은 지역에 없습니다
읽은 내용   도로명: 세종대로
읽은 내용   건물번호: 209
읽은 내용   시도: 부산광역시
```

주소를 적지 않으면 주소DB를 한 번만 읽은 뒤 주소를 한 줄씩 입력받습니다. `q`를 입력하면 끝납니다.

```console
$ kaddr search data/
불러오기: 9.60초
색인: 2.20초
찾을 주소를 입력하세요. 끝내려면 q를 입력하거나 Ctrl+C를 누르세요.

주소> 종로 세종대로209, 3층
상태        확정
처리 코드   road (도로명주소로 찾음)
...

주소> q
```

반복 조회나 일괄 처리를 할 때는 바이너리 캐시를 한 번 만들어 두면 0.5초 안에 바로 시작합니다. `stats`, `search`, `lookup` 모두 폴더와 캐시 파일을 동일하게 받습니다.

```console
$ kaddr build data/ data/kaddr.idx
$ kaddr search data/kaddr.idx "서울 종로구 세종대로209, 3층"
$ kaddr search data/kaddr.idx --input 주소목록.txt --output 결과.tsv --format tsv --quiet
```

`--input`은 UTF-8(BOM 포함)과 CP949 파일을 모두 읽으며, `--format`으로 `text`·`tsv`·`jsonl` 출력을 고를 수 있습니다(`tsv`·`jsonl`의 대표 주소 필드는 `확정`일 때만 채워집니다). 표준 입력 파이프(`kaddr search data/ < 주소목록.txt`)로 넘길 수도 있으며, PowerShell 5.1에서 파이프를 쓸 때는 한글이 `?`로 바뀌지 않도록 `$OutputEncoding = [Text.Encoding]::UTF8`을 먼저 설정하거나 `--input`을 사용합니다.

## 현재 지원 기능

- **주소DB 파싱 및 무결성 검사 (`kaddr check`)**
  - UTF-8(BOM 포함)·CP949 인코딩 자동 판별, 파일명이 아닌 첫 줄 형식으로 테이블 종류 판별
  - 전체를 메모리에 올리지 않고 전국 데이터(약 1.4GB)의 형식·테이블 참조 무결성을 ~6초, 메모리 ~320MB로 검증
- **압축 적재·바이너리 캐시 및 고속 조회 (`kaddr build`, `stats`, `lookup`, `search`)**
  - 문자열 인터닝 풀(`StrPool`)과 정수 키 배열 조인으로 전국 643만 주소·820만 지번을 약 1GB 메모리에 적재
  - 원본 텍스트 적재 ~9.6초 + 색인 ~2.2초, 캐시 파일(`kaddr build`) 로드 **~0.45초**, 초당 약 27만 건 조회
  - CLI 일괄 입력(`--input`, `--output`, `--format tsv|jsonl`, `--quiet`) 및 대화형 검색 지원
- **주소 문자열 검색·정규화 (`kaddr search`, `AddressDb::search`)**
  - 공식 표기, 쉼표 구분 상세주소(`세종대로 209, 3층`), 도로명·건물번호 붙여 쓰기(`세종대로209`, `마바사길지하7`)
  - 시도·시군구까지 모두 붙여 쓴 입력(`서울특별시종로구세종대로209`)
  - 시군구 약칭과 일반구가 있는 시(`종로 세종대로 209`, `수원 팔달구`) — 동 이름과 겹치는 약칭(`하동`)은 두 가지로 읽어 둘 다 맞으면 `모호`
  - 지번주소 입력(`세종로 77-6`, 산 지번, 법정리, 관련지번 포함) → 도로명주소 매핑
  - `번지` 표기(`77-6번지`, `세종대로 209번지`) — `77번지 6호`는 지번 77-6과 77번지의 6호를 모두 찾아 둘 다 있으면 `모호`
  - 시도 약칭(`서울`, `경기`) 및 행정구역 개편 옛 명칭(`강원도`, `전라북도`, `광주광역시`·`전라남도`, 인천 `중구`·`동구`·`서구`·`남구`)
  - 행정동 입력(`역삼1동 123-4`) 처리 — 법정동·행정동 이름이 겹쳐 서로 다른 건물을 가리키면 `모호`로 반환
  - 건물명으로 후보 좁히기(`세종로 77-6 정부서울청사`)와 도로명·지번 없이 지역 + 건물명 조회(`종로구 정부서울청사`) — 시군구 건물명과 건축물대장 건물명을 함께 사용하고, 같은 이름이 여럿이면 `모호`
  - 건물번호 뒤 상세주소(`101동1203호`, `101-1203`, `지하 1층`, 건물명·참고항목) 분리 후 표준 표기로 재조합
  - 처리 코드 12종 — 어떻게 찾았는지(`road`, `jibun`, `building_name`), 모호하면 지역이 겹치는지 한 지역 안에 여럿인지(`multiple_regions`, `multiple_buildings`), 없으면 무엇이 빠졌는지(`not_in_region`, `no_such_number`, `missing_number`, `region_only`, `not_address` 등) → [코드 목록](docs/design.md#9-처리-코드)

## 성능 및 정확도

2026년 11월 주소DB 전체분 기준 측정 결과입니다(Windows 10, release 빌드).

- **메모리·속도**: 전국 원본 적재 9.6초 + 색인 2.2초(캐시 로드 **0.45초**), 최대 메모리 ~1GB, 검색 약 27만 건/초 → [설계 및 성능](docs/design.md#성능)
- **정확도**: 전국 합성 테스트셋 40,506건(29개 변형, 시드 42)에서 1순위 정답 94.1%(미구현인 오타 변형 2,000건 포함), **`확정` 판정 37,439건 중 오답 0건** → [정확도 측정](docs/evaluation.md)
- **결과가 없어야 하는 입력**: 건물번호 없음·지역만·없는 건물번호·다른 시도 8,000건 모두 `없음`, 처리 코드 100% 일치

## 주소 데이터 준비

이 저장소는 실제 주소 데이터를 포함하지 않습니다. 행정안전부 주소DB를 직접 내려받아 사용해야 합니다.

1. [주소기반산업지원서비스](https://business.juso.go.kr) → 주소정보 자료제공 → 주소정보 다운로드
2. **주소DB** 전체분 내려받기
3. 압축을 풀어 `.txt` 파일을 `data/` 폴더에 배치 (자세한 내용은 [data/README.md](data/README.md))

**출처 및 고지**

- 원천 데이터 출처: 행정안전부 주소DB (주소기반산업지원서비스)
- 이 프로젝트는 정부 공식 서비스가 아니며 행정안전부와 무관합니다.
- 저장소의 라이선스는 코드에만 적용됩니다. 주소 데이터의 이용·재배포 조건은 제공 기관의 약관을 따릅니다.

## 향후 계획

- 실제 입력 데이터(공공 인허가 사업장 주소) 평가
- 자모 단위 오타 허용 검색(`fst`), 신뢰도 점수 보정
- CSV/엑셀 일괄 정제·사용자 사전, 변동분 반영, HTTP 서버 및 언어 바인딩(Python/WASM)

## 개발 및 검증

```console
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check
```

정확도 벤치마크(`data/`에 주소DB 필요):

```console
cargo run --release -p kaddr-eval -- gen data/ --count 2000 --seed 42 --out data/eval/synthetic.tsv
cargo run --release -p kaddr-eval -- run data/ data/eval/synthetic.tsv
```

## 문서

- [docs/design.md](docs/design.md): 아키텍처, 설계 결정, 성능 측정, 향후 과제
- [docs/data-format.md](docs/data-format.md): 주소DB 스키마, 표기 규칙, 실데이터 관찰 메모
- [docs/evaluation.md](docs/evaluation.md): 합성 테스트셋 구성과 정확도 측정 결과

## 라이선스

[MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 듀얼 라이선스로 배포됩니다.
