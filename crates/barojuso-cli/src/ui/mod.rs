//! 로컬 웹 GUI와 경량 HTTP JSON API 서버 (`baro ui`).
//!
//! 추가 외부 크레이트 없이 표준 라이브러리 `TcpListener`와 고정 스레드 풀로 동작한다.
//! 주소 파싱·매칭은 모두 `barojuso-core`에 위임하고, 이 모듈은 정적 HTML 서빙과
//! JSON 직렬화, UTF-8/CP949 일괄 파일 디코딩·열 추출만 담당한다.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use barojuso_core::format::building_number;
use barojuso_core::parse::{DecodeReport, TextEncoding, decode, decode_checked};
use barojuso_core::{AddressDb, AddressEntry, Detail, MatchResult, Stats, Status, Suggestion};

use crate::audit::{AuditLog, AuditValue};
use crate::dict::{self, DictEntry, UserDict};
use crate::excel;
use crate::update::{self, StagedUpdate};
use crate::{write_json_opt_str, write_json_str};

mod api_db;
mod api_dict;
mod api_search;
mod batch;
mod http;
mod json;
mod result_json;
mod table;
#[cfg(test)]
mod tests;

use api_db::*;
use api_dict::*;
use api_search::*;
use batch::*;
use http::*;
use json::*;
use result_json::*;
use table::*;

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_CSS: &str = include_str!("assets/app.css");
const APP_JS: &str = include_str!("assets/app.js");
const LOGIC_JS: &str = include_str!("assets/logic.js");
const CSS_TYPE: &str = "text/css; charset=utf-8";
const JS_TYPE: &str = "text/javascript; charset=utf-8";
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// 일괄 정제용 파일 업로드(`/api/decode`, `/api/batch`) 본문 상한.
const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
/// `.xlsx` 내보내기 본문 상한. 정제 결과 열이 붙어 업로드한 파일보다 커지므로 따로 둔다.
const MAX_EXPORT_BODY_BYTES: usize = 192 * 1024 * 1024;
const MAX_BATCH_ROWS: usize = 100_000;
const WORKER_COUNT: usize = 8;
/// 워커가 모두 바쁠 때 기다릴 수 있는 연결 수. 넘으면 바로 503으로 돌려보낸다.
const QUEUE_CAPACITY: usize = 64;
/// 파일 해석·일괄 정제·내보내기처럼 무거운 요청을 동시에 처리하는 수.
/// 나머지 워커는 단건 조회·자동완성에 남겨 둔다.
const HEAVY_SLOTS: usize = 2;
/// 소켓 읽기·쓰기 한 번의 대기 한도.
const IO_TIMEOUT: Duration = Duration::from_secs(15);
/// 요청 하나를 끝까지 받는 데 쓸 수 있는 총시간(헤더와 본문 포함).
const REQUEST_READ_DEADLINE: Duration = Duration::from_secs(120);
/// 일괄 정제 한 번의 처리 시간 한도.
const BATCH_DEADLINE: Duration = Duration::from_secs(600);

/// 서버 실행 설정.
pub struct UiConfig {
    pub host: String,
    pub port: u16,
    pub open_browser: bool,
    pub source_label: String,
    pub cache_path: Option<PathBuf>,
    pub from_cache: bool,
    pub load_ms: u64,
    /// 감사 기록 파일. `None`이면 기록하지 않는다.
    pub audit_log: Option<AuditLog>,
}

struct LiveDb {
    db: Arc<AddressDb>,
    stats: Stats,
    load_ms: u64,
    is_sample: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdatePhase {
    Idle,
    Running,
    Ready,
    Error,
}

impl UpdatePhase {
    fn key(self) -> &'static str {
        match self {
            UpdatePhase::Idle => "idle",
            UpdatePhase::Running => "running",
            UpdatePhase::Ready => "ready",
            UpdatePhase::Error => "error",
        }
    }
}

struct UpdateManager {
    phase: UpdatePhase,
    job_id: u64,
    source_dir: String,
    force: bool,
    step: String,
    percent: u8,
    error: Option<String>,
    staged: Option<StagedUpdate>,
    last_message: Option<String>,
    /// 진행 중인 검증·빌드를 멈추라는 신호
    cancel: Arc<AtomicBool>,
    /// 지금 진행 중인 작업이 취소할 수 있는 검증·빌드인지 (교체·되돌리기는 취소하지 않는다)
    cancellable: bool,
}

impl Default for UpdateManager {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            job_id: 0,
            source_dir: String::new(),
            force: false,
            step: String::new(),
            percent: 0,
            error: None,
            staged: None,
            last_message: None,
            cancel: Arc::new(AtomicBool::new(false)),
            cancellable: false,
        }
    }
}

struct AppState {
    live: RwLock<LiveDb>,
    dict: RwLock<UserDict>,
    source_label: String,
    cache_path: Option<PathBuf>,
    from_cache: bool,
    allowed_host: String,
    updater: Mutex<UpdateManager>,
    /// 사용 중인 무거운 요청 슬롯 수 ([`HEAVY_SLOTS`]까지)
    heavy_in_use: Mutex<usize>,
    audit: Option<AuditLog>,
}

impl AppState {
    fn current_db(&self) -> Arc<AddressDb> {
        Arc::clone(&self.live.read().unwrap_or_else(|e| e.into_inner()).db)
    }

    /// 감사 기록을 켰으면 사건 하나를 남긴다.
    fn audit(&self, event: &str, fields: &[(&str, AuditValue)]) {
        if let Some(log) = &self.audit {
            log.record_or_warn(event, fields);
        }
    }

    /// 무거운 요청 슬롯을 하나 잡는다. 모두 쓰는 중이면 `None`.
    fn try_heavy_slot(&self) -> Option<HeavySlot<'_>> {
        let mut in_use = self.heavy_in_use.lock().unwrap_or_else(|e| e.into_inner());
        if *in_use >= HEAVY_SLOTS {
            return None;
        }
        *in_use += 1;
        Some(HeavySlot { state: self })
    }
}

/// 무거운 요청 슬롯. 놓으면(drop) 반납된다.
struct HeavySlot<'a> {
    state: &'a AppState,
}

impl Drop for HeavySlot<'_> {
    fn drop(&mut self) {
        let mut in_use = self
            .state
            .heavy_in_use
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *in_use = in_use.saturating_sub(1);
    }
}

/// 로컬 HTTP 서버를 띄우고 요청을 처리한다.
pub fn serve(db: AddressDb, dict: UserDict, config: UiConfig) -> Result<()> {
    let stats = db.stats();
    let is_sample = stats.road_addresses <= 50;
    let base_date_label = db.meta().base_date_label().to_owned();
    let dict_count = dict.entries().len();
    let dict_path_str = dict
        .path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(메모리)".to_owned());
    let bind_addr = format!("{}:{}", config.host, config.port);
    let listener = TcpListener::bind(&bind_addr)
        .with_context(|| format!("로컬 서버를 열지 못했습니다: {bind_addr}"))?;
    let local_addr = listener.local_addr()?;
    let url = display_url(local_addr);
    let state = Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(db),
            stats,
            load_ms: config.load_ms,
            is_sample,
        }),
        dict: RwLock::new(dict),
        source_label: config.source_label,
        cache_path: config.cache_path,
        from_cache: config.from_cache,
        allowed_host: config.host,
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit: config.audit_log,
    });

    eprintln!("바로주소 GUI 실행 중: {url}");
    eprintln!(
        "DB: 도로명주소 {}건 (기준일 {base_date_label}, {}, {:.2}초) · 내 사전 {}건 ({dict_path_str}) — 끝내려면 Ctrl+C를 누르세요.",
        stats.road_addresses,
        if state.from_cache { "캐시" } else { "폴더" },
        config.load_ms as f64 / 1000.0,
        dict_count
    );
    match &state.audit {
        Some(log) => eprintln!("감사 기록: {}", log.path().display()),
        None => eprintln!("감사 기록: 끔"),
    }

    if config.open_browser {
        open_in_browser(&url);
    }

    serve_listener(listener, state)
}

fn serve_listener(listener: TcpListener, state: Arc<AppState>) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel::<TcpStream>(QUEUE_CAPACITY);
    let rx = Arc::new(Mutex::new(rx));

    for _ in 0..WORKER_COUNT {
        let rx = Arc::clone(&rx);
        let state = Arc::clone(&state);
        thread::spawn(move || {
            loop {
                let stream = {
                    let guard = match rx.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    match guard.recv() {
                        Ok(s) => s,
                        Err(_) => break,
                    }
                };
                run_guarded(|| {
                    let _ = handle_connection(stream, &state);
                });
            }
        });
    }

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => match tx.try_send(stream) {
                Ok(()) => {}
                Err(TrySendError::Full(stream)) => reject_busy(stream),
                Err(TrySendError::Disconnected(_)) => break,
            },
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// 대기열이 가득 찼을 때 요청을 읽지 않고 바로 503으로 돌려보낸다.
fn reject_busy(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let resp = Response::error(
        503,
        "Service Unavailable",
        "요청이 많아 지금은 처리할 수 없습니다. 잠시 후 다시 시도해 주세요",
    );
    let _ = write_response(&mut stream, &resp);
}

fn display_url(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
            format!("http://127.0.0.1:{}", v4.port())
        }
        SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
    }
}

pub(crate) fn open_in_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();

    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();

    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

/// 워커 스레드가 요청 처리 중 패닉으로 죽지 않도록 경계에서 막는다.
fn run_guarded(f: impl FnOnce() + std::panic::UnwindSafe) -> bool {
    std::panic::catch_unwind(f).is_ok()
}

/// 요청을 메서드·경로에 맞는 처리기로 보낸다.
fn dispatch(req: &Request, state: &Arc<AppState>) -> Response {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => Response::html(INDEX_HTML.as_bytes()),
        ("GET", "/assets/app.css") => Response::asset(CSS_TYPE, APP_CSS),
        ("GET", "/assets/app.js") => Response::asset(JS_TYPE, APP_JS),
        ("GET", "/assets/logic.js") => Response::asset(JS_TYPE, LOGIC_JS),
        ("GET", "/api/info") => api_info(state),
        ("GET", "/api/search") => {
            let q = query_param(&req.query, "q").unwrap_or_default();
            api_search(&q, state)
        }
        ("POST", "/api/search") => {
            let text = decode(&req.body);
            let q = extract_search_query(text.trim());
            api_search(&q, state)
        }
        ("GET", "/api/autocomplete") => {
            let q = query_param(&req.query, "q").unwrap_or_default();
            let limit = query_param(&req.query, "limit")
                .and_then(|v| v.parse::<usize>().ok())
                .map(|n| n.clamp(1, 20))
                .unwrap_or(8);
            api_autocomplete(&q, limit, state)
        }
        ("GET", "/api/suggest") => {
            let q = query_param(&req.query, "q").unwrap_or_default();
            let limit = query_param(&req.query, "limit")
                .and_then(|v| v.parse::<usize>().ok())
                .map(|n| n.clamp(1, 10))
                .unwrap_or(5);
            api_suggest(&q, limit, state)
        }
        ("POST", "/api/suggest") => {
            let text = decode(&req.body);
            let q = extract_search_query(text.trim());
            let limit = query_param(&req.query, "limit")
                .and_then(|v| v.parse::<usize>().ok())
                .map(|n| n.clamp(1, 10))
                .unwrap_or(5);
            api_suggest(&q, limit, state)
        }
        ("POST", "/api/decode" | "/api/batch" | "/api/export/xlsx") => {
            let Some(_slot) = state.try_heavy_slot() else {
                return Response::error(
                    503,
                    "Service Unavailable",
                    "다른 파일 작업이 처리 중입니다. 잠시 후 다시 시도해 주세요",
                );
            };
            match req.path.as_str() {
                "/api/decode" => api_decode(&req.body, &req.query),
                "/api/batch" => api_batch(&req.body, &req.query, state),
                _ => api_export_xlsx(&req.body, &req.query),
            }
        }
        ("GET", "/api/sample/xlsx") => api_sample_xlsx(),
        ("GET", "/api/dict") => api_dict_list(state),
        ("POST", "/api/dict") => api_dict_upsert(&req.body, state),
        ("DELETE", "/api/dict") | ("POST", "/api/dict/delete") => {
            api_dict_delete(&req.query, &req.body, state)
        }
        ("GET", "/api/dict/export") => api_dict_export(state),
        ("POST", "/api/audit") => api_audit(&req.body, state),
        ("GET", "/api/db/status") => api_db_status(state),
        ("POST", "/api/db/preview") => api_db_preview(&req.body, state),
        ("POST", "/api/db/apply") => api_db_apply(state),
        ("POST", "/api/db/cancel") => api_db_cancel(state),
        ("POST", "/api/db/rollback") => api_db_rollback(state),
        ("GET", "/api/db/candidates") => api_db_candidates(),
        (
            _,
            "/api/info" | "/api/search" | "/api/autocomplete" | "/api/suggest" | "/api/decode"
            | "/api/batch" | "/api/export/xlsx" | "/api/sample/xlsx" | "/api/dict"
            | "/api/dict/delete" | "/api/dict/export" | "/api/db/status" | "/api/db/preview"
            | "/api/db/apply" | "/api/db/cancel" | "/api/db/rollback" | "/api/db/candidates"
            | "/api/audit" | "/" | "/index.html" | "/assets/app.css" | "/assets/app.js"
            | "/assets/logic.js",
        ) => Response::error(405, "Method Not Allowed", "지원하지 않는 HTTP 메서드입니다"),
        _ => Response::error(404, "Not Found", "경로를 찾을 수 없습니다"),
    }
}
