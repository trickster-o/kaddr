//! 옛 도로명주소 기록 파일 (`<캐시 이름>-history.tsv`).
//!
//! 주소DB를 새 판으로 바꿀 때마다 바뀌거나 없어진 건물의 옛 도로명주소를 캐시 옆 이 파일에 쌓는다.
//! 캐시를 열 때 이 파일이 있으면 함께 읽어, 옛 도로명주소로 적은 입력도 지금 건물로 찾는다.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use barojuso_core::{AddressChange, AddressDb, AddressHistory};

/// 캐시 파일 옆의 기록 파일 경로 (`data/barojuso.idx` → `data/barojuso-history.tsv`).
pub fn path_for(cache: &Path) -> PathBuf {
    let stem = cache
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "barojuso".to_owned());
    cache.with_file_name(format!("{stem}-history.tsv"))
}

/// 기록 파일을 읽는다. 파일이 없으면 빈 기록이다.
pub fn load(cache: &Path) -> Result<AddressHistory> {
    let path = path_for(cache);
    if !path.is_file() {
        return Ok(AddressHistory::new());
    }
    let text = fs::read_to_string(&path)
        .with_context(|| format!("옛 주소 기록 파일을 읽지 못했습니다: {}", path.display()))?;
    AddressHistory::parse(&text).map_err(|e| {
        anyhow::anyhow!(
            "옛 주소 기록 파일 형식이 올바르지 않습니다: {} ({e})",
            path.display()
        )
    })
}

/// 기록 파일이 있으면 읽어 `db`에 붙인다. 읽지 못하면 표준 오류에 알리고 기록 없이 계속한다.
pub fn attach(db: &mut AddressDb, cache: &Path) {
    match load(cache) {
        Ok(history) => {
            if !history.is_empty() {
                db.set_history(history);
            }
        }
        Err(err) => eprintln!("참고: 옛 주소 기록 없이 계속합니다: {err:#}"),
    }
}

/// 새로 생긴 기록을 기록 파일에 더하고, 합친 기록 전체를 돌려준다. 더할 것이 없으면 파일을 건드리지 않는다.
pub fn append(cache: &Path, changes: &[AddressChange]) -> Result<AddressHistory> {
    let mut history = load(cache)?;
    if history.extend(changes.iter().cloned()) == 0 {
        return Ok(history);
    }
    let path = path_for(cache);
    let mut tmp = path.clone().into_os_string();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, history.to_tsv())
        .with_context(|| format!("옛 주소 기록을 저장하지 못했습니다: {}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("옛 주소 기록을 저장하지 못했습니다: {}", path.display()));
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use barojuso_core::BuildingLevel;

    fn change(main_no: u32) -> AddressChange {
        AddressChange {
            changed_on: "2026-11-30".to_owned(),
            mgmt_no: "9100010100100010000000001".to_owned(),
            sido: "가상특별시".to_owned(),
            sigungu: "가상구".to_owned(),
            road_name: "은하로".to_owned(),
            level: BuildingLevel::Ground,
            main_no,
            sub_no: 0,
        }
    }

    #[test]
    fn append_accumulates_without_duplicates() {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-history-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("barojuso.idx");
        assert_eq!(path_for(&cache), dir.join("barojuso-history.tsv"));
        assert!(load(&cache).unwrap().is_empty());

        assert_eq!(append(&cache, &[change(10)]).unwrap().len(), 1);
        assert_eq!(append(&cache, &[change(10), change(20)]).unwrap().len(), 2);
        assert_eq!(load(&cache).unwrap().len(), 2);

        // 깨진 파일은 붙이지 않고 계속한다.
        fs::write(path_for(&cache), "엉뚱한 내용").unwrap();
        assert!(load(&cache).is_err());
        let mut db = AddressDb::new();
        attach(&mut db, &cache);
        assert!(db.history().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
