//! 주소 몇 개를 정규화해 보는 예제.
//!
//! ```console
//! $ cargo run -p barojuso-core --example normalize -- data/barojuso.idx "서울 종로구 세종대로 209, 3층"
//! ```
//!
//! 첫 인자는 `baro build`로 만든 캐시 파일이나 주소DB 폴더다.

use std::path::Path;
use std::process::ExitCode;

use barojuso_core::{AddressDb, Status};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(db_path) = args.next() else {
        eprintln!("사용법: normalize <캐시 파일 또는 주소DB 폴더> <주소>...");
        return ExitCode::FAILURE;
    };
    let path = Path::new(&db_path);
    let loaded = if path.is_dir() {
        AddressDb::load_dir(path)
    } else {
        AddressDb::load_cache(path)
    };
    let db = match loaded {
        Ok(db) => db,
        Err(err) => {
            eprintln!("주소DB를 열지 못했습니다: {err}");
            return ExitCode::FAILURE;
        }
    };

    for input in args {
        let result = db.search(&input);
        match result.confirmed() {
            Some(entry) => {
                println!("{input}");
                println!(
                    "  확정  {}",
                    result.confirmed_normalized().unwrap_or_default()
                );
                println!(
                    "  우편번호 {} / 건물관리번호 {}",
                    entry.postal_code(),
                    entry.mgmt_no()
                );
            }
            None if result.status == Status::Ambiguous => {
                println!("{input}");
                println!("  모호  {}", result.reason.as_deref().unwrap_or(""));
                for candidate in &result.candidates {
                    println!("    후보 {}", candidate.road_address());
                }
            }
            None => {
                println!("{input}");
                println!("  없음  {}", result.reason.as_deref().unwrap_or(""));
            }
        }
    }
    ExitCode::SUCCESS
}
