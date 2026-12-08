# 기여 안내

바로주소에 관심을 가져 주셔서 감사합니다. 버그 제보, 문서 개선, 기능 제안, Pull Request를 모두 환영합니다.

## 개발 환경

- Rust **1.85 이상** (MSRV 1.85, Rust 2024 edition)
- Node.js **22 이상** (웹 GUI 로직 테스트용)
- 선택: [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny) (의존성 라이선스·보안 권고 검사)

## 검증 명령

변경 사항을 올리기 전에 아래 검사를 모두 통과시켜 주세요.

```console
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo deny check
node --test crates/barojuso-cli/tests/gui/logic.test.js
```

Windows PowerShell에서 `cargo doc`을 실행할 때:

```powershell
$env:RUSTDOCFLAGS = "-D warnings"
cargo doc --workspace --no-deps
```

## 데이터와 개인정보 원칙

- **실제 주소DB와 평가 데이터는 커밋하지 않습니다.** `data/` 디렉터리는 `.gitignore` 대상입니다.
- **실제 개인 주소·상호·연락처를 코드, 테스트, 문서, 이슈에 넣지 마세요.** 테스트 fixture(`crates/barojuso-core/tests/fixtures/`)와 문서 예시는 가상 지명(`가상특별시`, `누리구`, `누리동`, `별빛로` 등) 또는 공개된 공공기관 주소(`서울특별시 종로구 세종대로 209` 등)만 사용합니다.
- 정부 공식 서비스로 오해될 표현이나 로고를 넣지 않으며, 정부 사이트 자동 다운로드·스크래핑 기능은 받지 않습니다.

## 구현 가이드

- **안전성**: 워크스페이스 전체에 `unsafe_code = "forbid"`가 적용됩니다.
- **MSRV 1.85 호환**: Rust 1.85에서 지원하지 않는 최신 문법(예: `let`-chains)을 쓰지 않습니다.
- **의존성**: 새 크레이트는 꼭 필요할 때만 추가하며 `deny.toml`의 허용 라이선스 범위 안이어야 합니다.
- **보수적 판정**: 후보가 여럿이라 하나로 특정할 수 없으면 임의로 고르지 않고 `Ambiguous`로 반환합니다.
- **정확도 변경 시**: `barojuso-eval`로 같은 시드 전후 비교를 수행해 `확정` 오답이 늘지 않는지 확인하고, 동작 변경에 맞는 가상 fixture 테스트를 함께 추가해 주세요.
- **표기·문서**: 코드 식별자는 영어, 주석·문서·CLI 출력은 한국어를 기본으로 합니다.
