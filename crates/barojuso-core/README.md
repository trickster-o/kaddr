# barojuso-core

인터넷 연결 없이 동작하는 한국 도로명주소 엔진 [바로주소](https://github.com/trickster-o/kaddr)의 핵심 라이브러리입니다.

*Offline Korean road-name address lookup and normalization library.*

행정안전부가 공개하는 주소DB 전체분(도로명코드·도로명주소·지번·부가정보)을 로컬 메모리에 올리고, 주소 문자열을 찾아 표준 도로명주소·지번주소·영문 도로명주소와 건물관리번호·우편번호 등을 돌려줍니다. 외부 API나 네트워크를 쓰지 않습니다.

이 crate에는 주소 데이터가 들어 있지 않습니다. 주소DB는 사용자가 직접 내려받아야 합니다.

## 사용 예

```rust,no_run
use barojuso_core::{AddressDb, Status};

// `baro build`로 만든 캐시가 폴더(`AddressDb::load_dir`)보다 훨씬 빨리 열린다.
let db = AddressDb::load_cache("data/barojuso.idx")?;
let result = db.search("서울특별시 종로구 세종대로 209, 3층");

if let Some(address) = result.confirmed_normalized() {
    // 확정된 결과만 저장하거나 자동 처리에 쓴다.
    println!("확정: {address}");
} else if result.status == Status::Ambiguous {
    // 하나로 특정하지 못했으면 후보를 보여 주고 사람이 고르게 한다.
    for candidate in &result.candidates {
        println!("후보: {}", candidate.road_address());
    }
} else {
    println!("없음: {:?}", result.reason);
}
# Ok::<(), barojuso_core::Error>(())
```

예제 실행:

```console
cargo run -p barojuso-core --example normalize -- data/barojuso.idx "서울 종로구 세종대로 209, 3층"
```

## 결과를 쓸 때 지킬 점

- 판정은 `확정`(`Confirmed`)·`모호`(`Ambiguous`)·`없음`(`NotFound`) 세 가지입니다. 후보가 여럿이라 하나로 특정할 수 없으면 임의로 고르지 않고 `모호`를 돌려줍니다.
- 확정 주소가 필요하면 `MatchResult::confirmed`·`confirmed_normalized`를 씁니다. 확정이 아니면 `None`입니다.
- `MatchResult::best`·`preview_normalized`는 모호한 결과에서도 첫 후보를 돌려주는 화면 미리 보기용입니다. 저장이나 자동 처리에 쓰지 않습니다.
- `AddressDb::add_text`는 파일 하나를 통째로 검사한 뒤 더합니다. 잘못된 행이 하나라도 있으면 아무 행도 더하지 않고 오류를 돌려줍니다.

## 라이선스

MIT 또는 Apache-2.0 중 하나를 골라 쓸 수 있습니다.
