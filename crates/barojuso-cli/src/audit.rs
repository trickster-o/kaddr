//! 작업 감사 기록 (`barojuso-audit.jsonl`).
//!
//! 일괄 정제 실행, 검토 화면의 수동 확정·취소, 내 사전 변경, 결과 내보내기를 한 줄에 하나씩
//! JSON Lines로 남긴다. 나중에 "어떤 작업에서 어느 행을 누가 어떤 주소로 바꿨는지"를 되짚을 수 있게
//! 작업 ID·원본 행 번호·건물관리번호·주소DB 기준일·사전 버전만 적고, 입력 주소·고객 이름 같은
//! 원문은 적지 않는다. 문자열 값은 [`AuditValue::id`]가 ID에 쓰는 문자만 남겨 원문이 섞여 들어갈 수 없다.

use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 감사 기록 파일 이름
pub const AUDIT_FILE: &str = "barojuso-audit.jsonl";
/// 이 크기를 넘으면 지금 파일을 `barojuso-audit.1.jsonl`로 돌리고 새 파일을 시작한다(한 세대만 보관).
const ROTATE_BYTES: u64 = 16 * 1024 * 1024;
/// ID 문자열 값의 최대 길이
const MAX_ID_CHARS: usize = 64;

static JOB_SEQ: AtomicU64 = AtomicU64::new(0);

/// 감사 기록 한 칸의 값.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditValue {
    Num(u64),
    Id(String),
}

impl AuditValue {
    /// ID 값. 영문·숫자와 `-`, `_`, `.`, `:`만 남기고 [`MAX_ID_CHARS`]자로 자른다.
    pub fn id(raw: &str) -> Self {
        AuditValue::Id(
            raw.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
                .take(MAX_ID_CHARS)
                .collect(),
        )
    }
}

/// 감사 기록 파일. 한 프로세스 안에서는 잠금으로 줄이 섞이지 않게 쓴다.
pub struct AuditLog {
    path: PathBuf,
    write_lock: Mutex<()>,
}

impl AuditLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 사건 하나를 한 줄로 덧붙인다. 기록에 실패해도 작업은 막지 않도록 호출한 쪽에서 오류를 알리기만 한다.
    pub fn record(&self, event: &str, fields: &[(&str, AuditValue)]) -> io::Result<()> {
        let line = format_line(unix_now(), event, fields);
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::dict::ensure_dir(parent)?;
        }
        if fs::metadata(&self.path).is_ok_and(|m| m.len() >= ROTATE_BYTES) {
            let _ = fs::rename(&self.path, rotated_path(&self.path));
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        file.write_all(line.as_bytes())
    }

    /// [`AuditLog::record`]를 부르고, 실패하면 표준 오류로만 알린다.
    pub fn record_or_warn(&self, event: &str, fields: &[(&str, AuditValue)]) {
        if let Err(err) = self.record(event, fields) {
            eprintln!(
                "경고: 감사 기록을 남기지 못했습니다 ({}): {err}",
                self.path.display()
            );
        }
    }
}

/// 이전 세대 파일 경로 (`barojuso-audit.1.jsonl`)
fn rotated_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "barojuso-audit".to_owned());
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!("{stem}.1{ext}"))
}

/// 일괄 정제 작업 ID (16자리 16진수). 같은 PC에서 겹치지 않을 만큼 무작위다.
pub fn new_job_id() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.write_u64(JOB_SEQ.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_line(ts: u64, event: &str, fields: &[(&str, AuditValue)]) -> String {
    let mut line = format!(
        "{{\"time\":\"{}\",\"event\":\"{}\"",
        crate::update::format_unix_utc(ts),
        id_text(event)
    );
    for (key, value) in fields {
        line.push_str(&format!(",\"{}\":", id_text(key)));
        match value {
            AuditValue::Num(n) => line.push_str(&n.to_string()),
            AuditValue::Id(s) => line.push_str(&format!("\"{}\"", id_text(s))),
        }
    }
    line.push_str("}\n");
    line
}

/// 키·값을 JSON 문자열 안에 그대로 넣어도 되는 문자만 남긴다.
fn id_text(raw: &str) -> String {
    match AuditValue::id(raw) {
        AuditValue::Id(s) => s,
        AuditValue::Num(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_keep_only_id_characters() {
        assert_eq!(
            AuditValue::id("1199010100100020000000001"),
            AuditValue::Id("1199010100100020000000001".to_owned())
        );
        // 주소·따옴표·줄바꿈 같은 원문은 남지 않는다.
        assert_eq!(
            AuditValue::id("서울 가상구 \"x\"\n12"),
            AuditValue::Id("x12".to_owned())
        );
        assert_eq!(
            AuditValue::id(&"a".repeat(100)),
            AuditValue::Id("a".repeat(MAX_ID_CHARS))
        );
        let line = format_line(0, "review", &[("src_row", AuditValue::Num(7))]);
        assert_eq!(
            line,
            "{\"time\":\"1970-01-01 00:00:00 UTC\",\"event\":\"review\",\"src_row\":7}\n"
        );
    }

    #[test]
    fn record_appends_lines_and_rotates_one_generation() {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-audit-test-{}-{}",
            std::process::id(),
            JOB_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let log = AuditLog::new(dir.join(AUDIT_FILE));
        log.record("batch", &[("job", AuditValue::id(&new_job_id()))])
            .unwrap();
        log.record("export", &[("rows", AuditValue::Num(3))])
            .unwrap();
        let text = fs::read_to_string(log.path()).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().nth(1).unwrap().contains("\"rows\":3"));

        // 한도를 넘은 파일은 한 세대 뒤로 돌린다.
        fs::write(log.path(), vec![b' '; ROTATE_BYTES as usize]).unwrap();
        log.record("export", &[]).unwrap();
        assert_eq!(fs::read_to_string(log.path()).unwrap().lines().count(), 1);
        assert!(dir.join("barojuso-audit.1.jsonl").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn job_ids_are_hex_and_distinct() {
        let a = new_job_id();
        let b = new_job_id();
        assert_eq!(a.len(), 16);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
