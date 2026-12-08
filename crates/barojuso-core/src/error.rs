use std::path::PathBuf;

/// barojuso-core에서 발생하는 오류.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// 파일을 읽지 못함.
    #[error("파일을 읽을 수 없습니다: {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// 한 줄의 필드 개수가 예상과 다름.
    #[error("{file}:{line}: 필드가 {expected}개여야 하는데 {found}개입니다")]
    FieldCount {
        file: String,
        line: usize,
        expected: usize,
        found: usize,
    },

    /// 필드 값이 형식에 맞지 않음.
    #[error("{file}:{line}: '{field}' 값이 올바르지 않습니다: {value:?}")]
    InvalidField {
        file: String,
        line: usize,
        field: &'static str,
        value: String,
    },

    /// 파일 내용만으로 어떤 테이블인지 알 수 없음.
    #[error("{file}: 어떤 주소DB 파일인지 알 수 없습니다 (첫 줄 필드 {fields}개)")]
    UnknownFileKind { file: String, fields: usize },

    /// 바이너리 캐시 파일이 손상되었거나 버전이 맞지 않음.
    #[error("캐시 파일을 읽을 수 없습니다: {path}: {reason}")]
    InvalidCache { path: PathBuf, reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;
