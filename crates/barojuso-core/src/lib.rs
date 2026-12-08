//! # barojuso-core
//!
//! 인터넷 연결 없이 동작하는 한국 도로명주소 엔진의 핵심 라이브러리.
//!
//! 행정안전부가 공개하는 주소DB(도로명코드·도로명주소·지번·부가정보) 파일을 읽어
//! 메모리에 올리고, 주소 문자열을 찾아 표준 주소 문자열을 만든다.
//!
//! ```no_run
//! use barojuso_core::{AddressDb, Status};
//!
//! // 폴더(`AddressDb::load_dir`)보다 `baro build`로 만든 캐시가 훨씬 빨리 열린다.
//! let db = AddressDb::load_cache("data/barojuso.idx")?;
//! let result = db.search("서울특별시 종로구 세종대로 209, 3층");
//!
//! // 저장하거나 자동으로 처리할 때는 확정된 결과만 쓴다.
//! if let Some(address) = result.confirmed_normalized() {
//!     println!("확정: {address} (신뢰도 {:?})", result.confidence);
//! } else if result.status == Status::Ambiguous {
//!     // 하나로 특정하지 못했으면 후보를 보여 주고 사람이 고르게 한다.
//!     for candidate in &result.candidates {
//!         println!("후보: {}", candidate.road_address());
//!     }
//! } else {
//!     println!("없음: {:?}", result.reason);
//! }
//! // 처리 코드: `road`, `multiple_regions`, `missing_number` 등
//! println!("{}", result.code.code());
//! # Ok::<(), barojuso_core::Error>(())
//! ```
//!
//! [`MatchResult::best`]와 [`MatchResult::preview_normalized`]는 모호한 결과에서도 첫 후보를 돌려주는
//! 미리 보기용이다. 확정 여부는 [`MatchResult::confirmed`]로 확인한다.
//!
//! 이 라이브러리는 주소 데이터를 포함하지 않는다. 데이터는 사용자가 직접 내려받는다.

pub mod alias;
pub mod cache;
pub mod check;
mod checksum;
pub mod db;
pub mod detail;
pub mod diff;
pub mod error;
pub mod format;
pub mod history;
mod index;
pub mod manifest;
pub mod model;
pub mod parse;
mod pool;
pub mod search;

pub use cache::{CACHE_VERSION, CacheMeta, SourceCounts};
pub use check::{CheckReport, check_dir};
pub use db::{AddressDb, AddressEntry, JibunRef, LoadReport, RoadQuery, Stats};
pub use detail::Detail;
pub use diff::{DbDiff, SidoDiff};
pub use error::{Error, Result};
pub use history::{AddressChange, AddressHistory};
pub use manifest::{
    CountItem, CountManifest, CountVerification, ManifestLoad, compare_base_dates,
    is_older_base_date, load_manifest_from_dir, parse_manifest_text, verify_counts,
};
pub use model::{BuildingLevel, ChangeCode, EmdKind, ExtraInfo, Jibun, RoadAddress, RoadCode};
pub use parse::{DecodeReport, FileKind, TextEncoding, decode_checked};
pub use search::{
    Code, MAX_CANDIDATES, MAX_INPUT_CHARS, MatchResult, Status, Suggestion, parse_building_number,
};
