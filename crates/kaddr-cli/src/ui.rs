//! 로컬 리퀴드 글래스 웹 GUI와 경량 HTTP JSON API 서버 (`kaddr ui`).
//!
//! 추가 외부 크레이트 없이 표준 라이브러리 `TcpListener`와 고정 스레드 풀로 동작한다.
//! 주소 파싱·매칭은 모두 `kaddr-core`에 위임하고, 이 모듈은 정적 HTML 서빙과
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
use kaddr_core::format::building_number;
use kaddr_core::parse::{DecodeReport, TextEncoding, decode, decode_checked};
use kaddr_core::{AddressDb, AddressEntry, Detail, MatchResult, Stats, Status, Suggestion};

use crate::audit::{AuditLog, AuditValue};
use crate::dict::{self, DictEntry, UserDict};
use crate::excel;
use crate::update::{self, StagedUpdate};
use crate::{write_json_opt_str, write_json_str};

const INDEX_HTML: &str = include_str!("ui_assets/index.html");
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

    eprintln!("kaddr GUI 실행 중: {url}");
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

fn open_in_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();

    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();

    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

struct Request {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    filename: Option<&'static str>,
    body: Vec<u8>,
}

impl Response {
    fn html(body: &[u8]) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            filename: None,
            body: body.to_vec(),
        }
    }

    fn json(status: u16, reason: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            filename: None,
            body,
        }
    }

    fn xlsx(filename: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            filename: Some(filename),
            body,
        }
    }

    fn tsv(filename: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/tab-separated-values; charset=utf-8",
            filename: Some(filename),
            body,
        }
    }

    fn error(status: u16, reason: &'static str, message: &str) -> Self {
        let mut out = Vec::with_capacity(message.len() + 32);
        let _ = out.write_all(b"{\"error\":");
        let _ = write_json_str(&mut out, message);
        let _ = out.write_all(b"}");
        Self::json(status, reason, out)
    }
}

/// 워커 스레드가 요청 처리 중 패닉으로 죽지 않도록 경계에서 막는다.
fn run_guarded(f: impl FnOnce() + std::panic::UnwindSafe) -> bool {
    std::panic::catch_unwind(f).is_ok()
}

fn handle_connection(mut stream: TcpStream, state: &Arc<AppState>) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let deadline = Instant::now() + REQUEST_READ_DEADLINE;
    let read = read_request(
        &mut DeadlineStream {
            stream: &mut stream,
            deadline,
        },
        &state.allowed_host,
    );
    let response = match read {
        Ok(Some(req)) => dispatch(&req, state),
        Ok(None) => return Ok(()),
        Err(ReadError::TooLarge(limit)) => Response::error(
            413,
            "Payload Too Large",
            &format!("요청 크기가 {}MB를 넘습니다", limit / (1024 * 1024)),
        ),
        Err(ReadError::Forbidden(msg)) => Response::error(403, "Forbidden", msg),
        Err(ReadError::BadRequest(msg)) => Response::error(400, "Bad Request", msg),
        Err(ReadError::Io(err))
            if matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            Response::error(
                408,
                "Request Timeout",
                "요청을 받는 시간이 한도를 넘었습니다",
            )
        }
        Err(ReadError::Io(err)) => return Err(err),
    };

    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    write_response(&mut stream, &response)
}

/// 요청 전체를 받는 총시간을 [`REQUEST_READ_DEADLINE`]으로 묶는 소켓 래퍼.
///
/// 소켓 타임아웃은 읽기 한 번의 대기만 막으므로, 바이트를 조금씩 흘려 보내는 연결이 워커를
/// 계속 붙잡지 못하게 남은 시간을 매번 다시 계산한다.
struct DeadlineStream<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for DeadlineStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "요청을 받는 시간이 한도를 넘었습니다",
            ));
        }
        self.stream
            .set_read_timeout(Some(remaining.min(IO_TIMEOUT)))?;
        self.stream.read(buf)
    }
}

impl Write for DeadlineStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// 경로별 요청 본문 상한.
fn body_limit_for(path: &str) -> usize {
    match path {
        "/api/export/xlsx" => MAX_EXPORT_BODY_BYTES,
        "/api/decode" | "/api/batch" => MAX_UPLOAD_BYTES,
        _ => MAX_BODY_BYTES,
    }
}

enum ReadError {
    TooLarge(usize),
    Forbidden(&'static str),
    BadRequest(&'static str),
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// 줄바꿈 없이 무한 바이트를 보내는 요청으로 메모리가 커지지 않도록 `max_bytes` 안에서만 한 줄을 읽는다.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut String,
    max_bytes: usize,
) -> std::result::Result<usize, ReadError> {
    buf.clear();
    let limit = (max_bytes + 1) as u64;
    let n = reader.by_ref().take(limit).read_line(buf)?;
    if n > max_bytes {
        return Err(ReadError::BadRequest("HTTP 헤더가 너무 큽니다"));
    }
    Ok(n)
}

/// DNS 리바인딩 방지: `localhost`, 루프백 IP, 바인딩된 호스트만 허용한다.
///
/// 모든 인터페이스(`0.0.0.0`, `::`)에 바인딩하면 다른 기기의 IP 리터럴 접속도 허용하지만,
/// 도메인 이름 Host는 여전히 거부해 외부 도메인을 로컬 서버로 돌리는 공격을 막는다.
fn is_allowed_host(host_header: &str, allowed_host: &str) -> bool {
    let host_only = if let Some(rest) = host_header.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_header.split(':').next().unwrap_or("")
    };
    if host_only.eq_ignore_ascii_case("localhost") || host_only.eq_ignore_ascii_case(allowed_host) {
        return true;
    }
    let Ok(ip) = host_only.parse::<IpAddr>() else {
        return false;
    };
    ip.is_loopback() || is_unspecified_host(allowed_host)
}

/// 읽기 전용 메서드인지. 그 밖의 메서드는 같은 출처에서 보낸 요청만 받는다.
fn is_safe_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD")
}

/// CSRF 방지: 브라우저가 보낸 변경 요청은 이 서버가 내려준 페이지(같은 출처)에서 온 것만 허용한다.
///
/// 다른 웹사이트도 `text/plain` 본문의 POST는 사전 확인 없이 보낼 수 있으므로, 브라우저가 붙이는
/// `Origin`이 요청의 `Host`와 같은 `http://` 출처인지, `Sec-Fetch-Site`가 다른 사이트를 가리키지 않는지
/// 확인한다. 두 헤더가 모두 없는 요청(`curl` 같은 비브라우저 클라이언트)은 허용한다.
fn is_same_origin_request(
    host: Option<&str>,
    origin: Option<&str>,
    fetch_site: Option<&str>,
) -> bool {
    if let Some(site) = fetch_site {
        if site.eq_ignore_ascii_case("cross-site") || site.eq_ignore_ascii_case("same-site") {
            return false;
        }
    }
    let Some(origin) = origin else {
        return true;
    };
    let (Some(host), Some(authority)) = (host, origin.strip_prefix("http://")) else {
        return false;
    };
    authority.eq_ignore_ascii_case(host)
}

/// 바인딩 주소가 모든 인터페이스(`0.0.0.0`, `::`, `[::]`)인지 확인한다.
fn is_unspecified_host(host: &str) -> bool {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified())
}

fn read_request<S: Read + Write>(
    stream: &mut S,
    allowed_host: &str,
) -> std::result::Result<Option<Request>, ReadError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = read_bounded_line(&mut reader, &mut request_line, MAX_HEADER_BYTES)?;
    if n == 0 {
        return Ok(None);
    }

    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(ReadError::BadRequest("HTTP 메서드가 없습니다"))?
        .to_string();
    let target = parts
        .next()
        .ok_or(ReadError::BadRequest("요청 경로가 없습니다"))?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };
    let body_limit = body_limit_for(&path);

    let mut content_length: usize = 0;
    let mut total_header_bytes = n;
    let mut expect_continue = false;
    let mut host_header: Option<String> = None;
    let mut origin_header: Option<String> = None;
    let mut fetch_site: Option<String> = None;
    let mut line = String::new();
    loop {
        let remaining = MAX_HEADER_BYTES.saturating_sub(total_header_bytes);
        if remaining == 0 {
            return Err(ReadError::BadRequest("HTTP 헤더가 너무 큽니다"));
        }
        let read = read_bounded_line(&mut reader, &mut line, remaining)?;
        if read == 0 {
            break;
        }
        total_header_bytes += read;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("host") {
                host_header = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("origin") {
                origin_header = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("sec-fetch-site") {
                fetch_site = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = value
                    .parse::<usize>()
                    .map_err(|_| ReadError::BadRequest("Content-Length 값이 잘못되었습니다"))?;
                if content_length > body_limit {
                    return Err(ReadError::TooLarge(body_limit));
                }
            } else if name.eq_ignore_ascii_case("expect")
                && value.eq_ignore_ascii_case("100-continue")
            {
                expect_continue = true;
            }
        }
    }

    if let Some(host) = host_header.as_deref() {
        if !is_allowed_host(host, allowed_host) {
            return Err(ReadError::Forbidden("허용되지 않은 Host 헤더입니다"));
        }
    }
    if !is_safe_method(&method)
        && !is_same_origin_request(
            host_header.as_deref(),
            origin_header.as_deref(),
            fetch_site.as_deref(),
        )
    {
        return Err(ReadError::Forbidden(
            "다른 사이트에서 보낸 변경 요청은 받지 않습니다",
        ));
    }

    if expect_continue {
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        reader.get_mut().flush()?;
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    Ok(Some(Request {
        method,
        path,
        query,
        body,
    }))
}

fn write_response(stream: &mut TcpStream, resp: &Response) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    )?;
    if let Some(filename) = resp.filename {
        write!(
            stream,
            "Content-Disposition: attachment; filename=\"{filename}\"\r\n"
        )?;
    }
    stream.write_all(b"Connection: close\r\n\r\n")?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn dispatch(req: &Request, state: &Arc<AppState>) -> Response {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => Response::html(INDEX_HTML.as_bytes()),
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
        (
            _,
            "/api/info" | "/api/search" | "/api/autocomplete" | "/api/suggest" | "/api/decode"
            | "/api/batch" | "/api/export/xlsx" | "/api/sample/xlsx" | "/api/dict"
            | "/api/dict/delete" | "/api/dict/export" | "/api/db/status" | "/api/db/preview"
            | "/api/db/apply" | "/api/db/cancel" | "/api/db/rollback" | "/api/audit" | "/",
        ) => Response::error(405, "Method Not Allowed", "지원하지 않는 HTTP 메서드입니다"),
        _ => Response::error(404, "Not Found", "경로를 찾을 수 없습니다"),
    }
}

fn api_info(state: &AppState) -> Response {
    let (db, stats, load_ms, is_sample) = {
        let g = state.live.read().unwrap_or_else(|e| e.into_inner());
        (Arc::clone(&g.db), g.stats, g.load_ms, g.is_sample)
    };
    let meta = db.meta();
    let (dict_count, dict_path) = {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        (
            guard.entries().len(),
            guard
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )
    };
    let backup = state.cache_path.as_deref().and_then(update::inspect_backup);
    let built_at_str = meta.built_at.map(update::format_unix_utc);
    let checksum_str = meta.body_checksum.map(|c| format!("{c:016x}"));
    let cache_path_str = state
        .cache_path
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let mut out = Vec::with_capacity(512);
    let _ = out.write_all(b"{\"version\":");
    let _ = write_json_str(&mut out, env!("CARGO_PKG_VERSION"));
    let _ = out.write_all(b",\"source\":");
    let _ = write_json_str(&mut out, &state.source_label);
    let _ = out.write_all(b",\"cache_path\":");
    let _ = write_json_str(&mut out, &cache_path_str);
    let _ = out.write_all(b",\"dict_path\":");
    let _ = write_json_str(&mut out, &dict_path);
    let _ = out.write_all(b",\"audit_path\":");
    let audit_path = state
        .audit
        .as_ref()
        .map(|log| log.path().display().to_string());
    let _ = write_json_opt_str(&mut out, audit_path.as_deref());
    let _ = out.write_all(b",\"base_date\":");
    let _ = write_json_opt_str(&mut out, meta.base_date.as_deref());
    let _ = out.write_all(b",\"base_date_label\":");
    let _ = write_json_str(&mut out, meta.base_date_label());
    let _ = out.write_all(b",\"built_at\":");
    let _ = write_json_opt_str(&mut out, built_at_str.as_deref());
    let _ = out.write_all(b",\"body_checksum\":");
    let _ = write_json_opt_str(&mut out, checksum_str.as_deref());
    let _ = out.write_all(b",\"backup_base_date\":");
    let _ = write_json_opt_str(
        &mut out,
        backup.as_ref().and_then(|b| b.meta.base_date.as_deref()),
    );
    let _ = out.write_all(b",\"backup_base_date_label\":");
    let _ = write_json_opt_str(&mut out, backup.as_ref().map(|b| b.meta.base_date_label()));
    let _ = write!(
        out,
        ",\"cache_version\":{},\"can_update\":{},\"has_backup\":{},\"dict_count\":{dict_count},\"from_cache\":{},\"load_ms\":{load_ms},\"is_sample\":{is_sample},\"stats\":{{\"road_codes\":{},\"road_addresses\":{},\"jibuns\":{},\"extra_infos\":{},\"orphan_addresses\":{}}}}}",
        meta.cache_version,
        state.cache_path.is_some(),
        backup.is_some(),
        state.from_cache,
        stats.road_codes,
        stats.road_addresses,
        stats.jibuns,
        stats.extra_infos,
        stats.orphan_addresses
    );
    Response::json(200, "OK", out)
}

fn api_search(raw: &str, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();

    if !query.is_empty() {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.find(&db, query) {
            let elapsed_us = started.elapsed().as_micros();
            let mut out = Vec::with_capacity(1024);
            let _ = write_dict_hit_json(
                &mut out,
                query,
                hit.entry,
                Some(hit.address),
                &hit.detail_text,
                hit.detail.as_ref(),
                hit.prefix_match,
                Some(elapsed_us),
                None,
            );
            return Response::json(200, "OK", out);
        }
    }

    let result = db.search(query);
    let suggestions = if result.status == Status::NotFound && !query.is_empty() {
        db.suggest(query, 5)
    } else {
        Vec::new()
    };
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = write_rich_result_json(
        &mut out,
        &db,
        query,
        &result,
        &suggestions,
        Some(elapsed_us),
        None,
        false,
    );
    Response::json(200, "OK", out)
}

fn api_autocomplete(raw: &str, limit: usize, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();
    let items = db.autocomplete(query, limit);
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"query\":");
    let _ = write_json_str(&mut out, query);
    let _ = write!(out, ",\"elapsed_us\":{elapsed_us},\"items\":[");
    for (i, entry) in items.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let road = entry.road_address();
        let jibun = entry.jibun_address();
        let eng = entry.english_road_address();
        let mgmt = entry.mgmt_no();
        let bldg = if !entry.building_name().is_empty() {
            entry.building_name()
        } else {
            entry.building_name_registry()
        };
        let _ = out.write_all(b"{\"road_address\":");
        let _ = write_json_str(&mut out, &road);
        let _ = out.write_all(b",\"jibun_address\":");
        let _ = write_json_opt_str(&mut out, jibun.as_deref());
        let _ = out.write_all(b",\"english_address\":");
        let _ = write_json_str(&mut out, &eng);
        let _ = out.write_all(b",\"postal_code\":");
        let _ = write_json_str(&mut out, entry.postal_code());
        let _ = out.write_all(b",\"building_name\":");
        let _ = write_json_str(&mut out, bldg);
        let _ = out.write_all(b",\"mgmt_no\":");
        let _ = write_json_str(&mut out, &mgmt);
        let _ = out.write_all(b",\"sido\":");
        let _ = write_json_str(&mut out, entry.sido());
        let _ = out.write_all(b",\"sigungu\":");
        let _ = write_json_str(&mut out, entry.sigungu());
        let _ = out.write_all(b",\"road_name\":");
        let _ = write_json_str(&mut out, entry.road_name());
        let _ = out.write_all(b"}");
    }
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

fn api_suggest(raw: &str, limit: usize, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();
    let suggestions = db.suggest(query, limit);
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"query\":");
    let _ = write_json_str(&mut out, query);
    let _ = write!(out, ",\"elapsed_us\":{elapsed_us},\"suggestions\":[");
    let _ = write_suggestions_json(&mut out, &db, query, &suggestions);
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

fn api_dict_list(state: &AppState) -> Response {
    let db = state.current_db();
    let (path_str, entries) = {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        (
            guard
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            guard.entries().to_vec(),
        )
    };
    let mut out = Vec::with_capacity(256 + entries.len() * 192);
    let _ = out.write_all(b"{\"path\":");
    let _ = write_json_str(&mut out, &path_str);
    let _ = write!(out, ",\"count\":{},\"entries\":[", entries.len());
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let _ = write_dict_entry_json(&mut out, e, dict::link_entry(&db, e));
    }
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

fn api_dict_upsert(body: &[u8], state: &AppState) -> Response {
    let db = state.current_db();
    let text = decode(body);
    let fields = parse_json_object_strings(text.trim());
    let pattern = fields
        .get("pattern")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let mut mgmt_no = fields
        .get("mgmt_no")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let mut road_address = fields
        .get("road_address")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let mut detail = fields
        .get("detail")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let note = fields
        .get("note")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    if pattern.is_empty() {
        return Response::error(400, "Bad Request", "기억할 입력 주소나 별칭을 적어 주세요");
    }
    if mgmt_no.is_empty() && road_address.is_empty() {
        return Response::error(
            400,
            "Bad Request",
            "연결할 표준 도로명주소 또는 건물관리번호를 적어 주세요",
        );
    }

    // DB에 연결 가능한 주소면 영구 불변 25자리 건물관리번호와 공식 기본 도로명주소를 자동으로 채운다.
    if !mgmt_no.is_empty() {
        if let Some(found) = db.get(&mgmt_no) {
            road_address = found.road_address();
        }
    } else if !road_address.is_empty() {
        let res = db.search(&road_address);
        if res.status == Status::Confirmed {
            if let Some(best) = res.best() {
                mgmt_no = best.mgmt_no();
                road_address = best.road_address();
                if detail.is_empty() {
                    let parsed_detail = res.detail.text();
                    if !parsed_detail.is_empty() {
                        detail = parsed_detail;
                    }
                }
            }
        }
    }

    let entry = DictEntry {
        pattern,
        mgmt_no,
        road_address,
        detail,
        note,
    };

    let (count, previous, revision) = {
        let mut guard = state.dict.write().unwrap_or_else(|e| e.into_inner());
        let previous = match guard.upsert(entry.clone()) {
            Ok(previous) => previous,
            Err(err) => return Response::error(500, "Internal Server Error", &err.to_string()),
        };
        (guard.entries().len(), previous, guard.revision())
    };
    state.audit(
        "dict_upsert",
        &[
            ("mgmt_no", AuditValue::id(&entry.mgmt_no)),
            (
                "previous_mgmt_no",
                AuditValue::id(previous.as_ref().map_or("", |p| p.mgmt_no.as_str())),
            ),
            ("dict_entries", AuditValue::Num(count as u64)),
            ("dict_rev", AuditValue::id(&revision)),
        ],
    );

    let link = dict::link_entry(&db, &entry);
    let mut out = Vec::with_capacity(256);
    let _ = write!(out, "{{\"ok\":true,\"count\":{count},\"entry\":");
    let _ = write_dict_entry_json(&mut out, &entry, link);
    // 같은 패턴을 덮어썼으면 이전 항목을 함께 돌려준다. GUI가 되돌리기에 쓴다.
    let _ = out.write_all(b",\"previous\":");
    match &previous {
        Some(prev) => {
            let _ = write_dict_entry_json(&mut out, prev, dict::link_entry(&db, prev));
        }
        None => {
            let _ = out.write_all(b"null");
        }
    }
    let _ = out.write_all(b"}");
    Response::json(200, "OK", out)
}

fn api_dict_delete(query: &str, body: &[u8], state: &AppState) -> Response {
    let pattern = query_param(query, "pattern").unwrap_or_else(|| {
        let text = decode(body);
        let fields = parse_json_object_strings(text.trim());
        fields.get("pattern").cloned().unwrap_or_default()
    });
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Response::error(400, "Bad Request", "삭제할 패턴을 지정해 주세요");
    }
    let (removed, count, revision) = {
        let mut guard = state.dict.write().unwrap_or_else(|e| e.into_inner());
        match guard.remove(pattern) {
            Ok(removed) => (removed, guard.entries().len(), guard.revision()),
            Err(err) => return Response::error(500, "Internal Server Error", &err.to_string()),
        }
    };
    if removed {
        state.audit(
            "dict_remove",
            &[
                ("dict_entries", AuditValue::Num(count as u64)),
                ("dict_rev", AuditValue::id(&revision)),
            ],
        );
    }
    let mut out = Vec::with_capacity(64);
    let _ = write!(
        out,
        "{{\"ok\":true,\"removed\":{removed},\"count\":{count}}}"
    );
    Response::json(200, "OK", out)
}

/// GUI에서 일어난 검토·내보내기를 감사 기록에 남긴다.
///
/// 본문은 문자열 값만 담은 JSON 객체다. 정해진 사건·방법·형식만 받고, 값은 ID 문자만 남겨
/// 주소 원문이 기록에 들어가지 않게 한다.
fn api_audit(body: &[u8], state: &AppState) -> Response {
    let text = decode(body);
    let fields = parse_json_object_strings(text.trim());
    let get = |key: &str| fields.get(key).map(|s| s.trim()).unwrap_or("");
    let num = |key: &str| get(key).parse::<u64>().ok();
    let job = AuditValue::id(get("job"));
    match get("event") {
        "review" => {
            let method = get("method");
            if !matches!(method, "candidate" | "suggestion" | "undo") {
                return Response::error(400, "Bad Request", "알 수 없는 검토 방법입니다");
            }
            let Some(src_row) = num("src_row") else {
                return Response::error(400, "Bad Request", "원본 행 번호가 필요합니다");
            };
            state.audit(
                "review",
                &[
                    ("job", job),
                    ("src_row", AuditValue::Num(src_row)),
                    ("method", AuditValue::id(method)),
                    ("before_mgmt_no", AuditValue::id(get("before"))),
                    ("after_mgmt_no", AuditValue::id(get("after"))),
                    (
                        "remembered",
                        AuditValue::Num(u64::from(get("remembered") == "1")),
                    ),
                ],
            );
        }
        "export" => {
            let format = get("format");
            if !matches!(format, "xlsx" | "csv" | "tsv" | "jsonl") {
                return Response::error(400, "Bad Request", "알 수 없는 내보내기 형식입니다");
            }
            state.audit(
                "export",
                &[
                    ("job", job),
                    ("format", AuditValue::id(format)),
                    ("rows", AuditValue::Num(num("rows").unwrap_or(0))),
                    (
                        "manual_rows",
                        AuditValue::Num(num("manual_rows").unwrap_or(0)),
                    ),
                ],
            );
        }
        _ => return Response::error(400, "Bad Request", "알 수 없는 감사 기록 종류입니다"),
    }
    Response::json(200, "OK", b"{\"ok\":true}".to_vec())
}

fn api_dict_export(state: &AppState) -> Response {
    let tsv = {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        guard.to_tsv()
    };
    Response::tsv("kaddr-dict.tsv", tsv.into_bytes())
}

fn api_db_status(state: &AppState) -> Response {
    let backup = state.cache_path.as_deref().and_then(update::inspect_backup);
    let mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"phase\":");
    let _ = write_json_str(&mut out, mgr.phase.key());
    let _ = write!(
        out,
        ",\"can_update\":{},\"job_id\":{},\"percent\":{},\"force\":{},\"has_backup\":{},\"cancellable\":{}",
        state.cache_path.is_some(),
        mgr.job_id,
        mgr.percent,
        mgr.force,
        backup.is_some(),
        mgr.phase == UpdatePhase::Running && mgr.cancellable
    );
    let _ = out.write_all(b",\"source_dir\":");
    let _ = write_json_str(&mut out, &mgr.source_dir);
    let _ = out.write_all(b",\"step\":");
    let _ = write_json_str(&mut out, &mgr.step);
    let _ = out.write_all(b",\"error\":");
    let _ = write_json_opt_str(&mut out, mgr.error.as_deref());
    let _ = out.write_all(b",\"last_message\":");
    let _ = write_json_opt_str(&mut out, mgr.last_message.as_deref());
    let _ = out.write_all(b",\"backup_base_date_label\":");
    let _ = write_json_opt_str(&mut out, backup.as_ref().map(|b| b.meta.base_date_label()));
    let _ = out.write_all(b",\"preview\":");
    match &mgr.staged {
        Some(staged) => {
            let _ = write_staged_preview_json(&mut out, staged);
        }
        None => {
            let _ = out.write_all(b"null");
        }
    }
    let _ = out.write_all(b"}");
    Response::json(200, "OK", out)
}

fn api_db_preview(body: &[u8], state: &Arc<AppState>) -> Response {
    let Some(cache_path) = state.cache_path.clone() else {
        return Response::error(
            400,
            "Bad Request",
            "캐시 파일로 실행한 경우에만 GUI에서 DB를 교체할 수 있습니다 (예: kaddr ui data/kaddr.idx)",
        );
    };

    let text = decode(body);
    let trimmed = text.trim();
    let fields = parse_json_object_strings(trimmed);
    let dir = fields
        .get("dir")
        .or_else(|| fields.get("path"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let force = parse_json_bool_field(trimmed, "force");

    // 존재하는 폴더인지 즉시 검증한다(읽기 전용 경로). 쓰기는 서버가 가진 cache_path 위치에만 한다.
    if let Err(err) = update::validate_source_dir(Path::new(&dir)) {
        return Response::error(400, "Bad Request", &err.to_string());
    }

    let (job_id, cancel) = {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "이미 다른 DB 검증·빌드가 진행 중입니다. 완료된 뒤 다시 시도해 주세요",
            );
        }
        mgr.job_id += 1;
        mgr.phase = UpdatePhase::Running;
        mgr.source_dir = dir.clone();
        mgr.force = force;
        mgr.step = "폴더와 자료건수 파일 확인 중".to_owned();
        mgr.percent = 5;
        mgr.error = None;
        mgr.staged = None;
        mgr.last_message = None;
        mgr.cancel = Arc::new(AtomicBool::new(false));
        mgr.cancellable = true;
        (mgr.job_id, Arc::clone(&mgr.cancel))
    };

    let bg_state = Arc::clone(state);
    thread::spawn(move || {
        let state_for_run = Arc::clone(&bg_state);
        let dir_path = PathBuf::from(&dir);
        let ok = run_guarded(std::panic::AssertUnwindSafe(move || {
            let cur_db = state_for_run.current_db();
            let dict_snap = state_for_run
                .dict
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            let result = update::prepare_update_cancellable(
                &dir_path,
                &cache_path,
                Some(&cur_db),
                Some(&dict_snap),
                force,
                &cancel,
                |step, pct| {
                    let mut mgr = state_for_run
                        .updater
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if mgr.job_id == job_id {
                        mgr.step = step.to_owned();
                        mgr.percent = pct;
                    }
                },
            );

            // 사용자가 교체를 결정할 때까지 새 DB를 메모리에 두지 않는다(교체할 때 임시 캐시에서 다시 읽는다).
            drop(cur_db);
            let result = result.map(|mut staged| {
                staged.release_memory();
                staged
            });
            let mut mgr = state_for_run
                .updater
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if mgr.job_id != job_id {
                return;
            }
            mgr.cancellable = false;
            match result {
                Err(err) if err.is::<update::Cancelled>() => {
                    mgr.phase = UpdatePhase::Idle;
                    mgr.step = "취소됨".to_owned();
                    mgr.percent = 0;
                    mgr.error = None;
                    mgr.staged = None;
                    mgr.last_message = Some(err.to_string());
                }
                Ok(staged) => {
                    mgr.phase = UpdatePhase::Ready;
                    mgr.step = "검증 완료 — 교체 준비됨".to_owned();
                    mgr.percent = 100;
                    mgr.error = None;
                    mgr.staged = Some(staged);
                }
                Err(err) => {
                    mgr.phase = UpdatePhase::Error;
                    mgr.step = "검증 실패".to_owned();
                    mgr.error = Some(err.to_string());
                    mgr.staged = None;
                }
            }
        }));
        if !ok {
            let mut mgr = bg_state.updater.lock().unwrap_or_else(|e| e.into_inner());
            if mgr.job_id == job_id && mgr.phase == UpdatePhase::Running {
                mgr.cancellable = false;
                mgr.phase = UpdatePhase::Error;
                mgr.step = "예기치 않은 오류".to_owned();
                mgr.error = Some("DB 빌드 중 예기치 않은 오류가 발생했습니다".to_owned());
                mgr.staged = None;
            }
        }
    });

    let mut out = Vec::with_capacity(128);
    let _ = write!(
        out,
        "{{\"ok\":true,\"phase\":\"running\",\"job_id\":{job_id}}}"
    );
    Response::json(202, "Accepted", out)
}

fn api_db_apply(state: &AppState) -> Response {
    let staged = {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "DB 빌드가 진행 중입니다. 검증이 끝난 뒤 교체해 주세요",
            );
        }
        let Some(staged) = mgr.staged.take() else {
            return Response::error(
                400,
                "Bad Request",
                "교체할 검증 완료 DB가 없습니다. 먼저 검증 및 미리 보기를 실행해 주세요",
            );
        };
        mgr.phase = UpdatePhase::Running;
        mgr.cancellable = false;
        mgr.step = "검증한 새 DB 다시 읽고 캐시 교체 중".to_owned();
        mgr.percent = 98;
        staged
    };

    let verify_ms = (staged.verify_secs * 1000.0).round() as u64;
    match staged.commit() {
        Ok((new_db, backup_path)) => {
            let stats = new_db.stats();
            let base_label = new_db.meta().base_date_label().to_owned();
            let cache_version = new_db.meta().cache_version;
            {
                let mut live = state.live.write().unwrap_or_else(|e| e.into_inner());
                live.db = Arc::new(new_db);
                live.stats = stats;
                live.load_ms = verify_ms;
                live.is_sample = stats.road_addresses <= 50;
            }
            let msg =
                format!("새 주소DB(기준일 {base_label}, 캐시 v{cache_version})로 교체했습니다");
            {
                let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
                mgr.phase = UpdatePhase::Idle;
                mgr.step = "교체 완료".to_owned();
                mgr.percent = 100;
                mgr.error = None;
                mgr.last_message = Some(msg.clone());
            }
            let mut out = Vec::with_capacity(256);
            let _ = out.write_all(b"{\"ok\":true,\"message\":");
            let _ = write_json_str(&mut out, &msg);
            let _ = out.write_all(b",\"base_date_label\":");
            let _ = write_json_str(&mut out, &base_label);
            let _ = write!(
                out,
                ",\"cache_version\":{cache_version},\"has_backup\":{}}}",
                backup_path.is_some()
            );
            Response::json(200, "OK", out)
        }
        Err(err) => {
            let msg = err.to_string();
            let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
            mgr.phase = UpdatePhase::Error;
            mgr.step = "교체 실패".to_owned();
            mgr.error = Some(msg.clone());
            Response::error(500, "Internal Server Error", &msg)
        }
    }
}

fn api_db_cancel(state: &AppState) -> Response {
    let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
    if mgr.phase == UpdatePhase::Running {
        if !mgr.cancellable {
            return Response::error(
                409,
                "Conflict",
                "DB 교체·되돌리기 중에는 취소할 수 없습니다. 끝난 뒤 다시 확인해 주세요",
            );
        }
        // 지금 단계(원본 적재·색인 등)를 마치는 대로 멈추고 임시 파일을 지운다.
        mgr.cancel.store(true, Ordering::Relaxed);
        mgr.step = "취소하는 중 — 지금 단계를 마치면 멈춥니다".to_owned();
        return Response::json(
            202,
            "Accepted",
            b"{\"ok\":true,\"cancelling\":true}".to_vec(),
        );
    }
    mgr.staged = None;
    mgr.phase = UpdatePhase::Idle;
    mgr.step.clear();
    mgr.percent = 0;
    mgr.error = None;
    Response::json(200, "OK", b"{\"ok\":true}".to_vec())
}

fn api_db_rollback(state: &AppState) -> Response {
    let Some(cache_path) = state.cache_path.clone() else {
        return Response::error(
            400,
            "Bad Request",
            "캐시 파일로 실행한 경우에만 되돌리기를 사용할 수 있습니다",
        );
    };

    {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "DB 작업이 진행 중입니다. 완료된 뒤 되돌리기를 실행해 주세요",
            );
        }
        mgr.staged = None;
        mgr.phase = UpdatePhase::Running;
        mgr.cancellable = false;
        mgr.step = "이전 백업 캐시 검증 및 되돌리기 중".to_owned();
        mgr.percent = 50;
        mgr.error = None;
    }

    let started = Instant::now();
    match update::rollback_cache(&cache_path) {
        Ok((restored_db, _backup_path)) => {
            let load_ms = started.elapsed().as_millis() as u64;
            let stats = restored_db.stats();
            let base_label = restored_db.meta().base_date_label().to_owned();
            let cache_version = restored_db.meta().cache_version;
            {
                let mut live = state.live.write().unwrap_or_else(|e| e.into_inner());
                live.db = Arc::new(restored_db);
                live.stats = stats;
                live.load_ms = load_ms;
                live.is_sample = stats.road_addresses <= 50;
            }
            let msg =
                format!("이전 주소DB(기준일 {base_label}, 캐시 v{cache_version})로 되돌렸습니다");
            {
                let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
                mgr.phase = UpdatePhase::Idle;
                mgr.step = "되돌리기 완료".to_owned();
                mgr.percent = 100;
                mgr.error = None;
                mgr.last_message = Some(msg.clone());
            }
            let mut out = Vec::with_capacity(256);
            let _ = out.write_all(b"{\"ok\":true,\"message\":");
            let _ = write_json_str(&mut out, &msg);
            let _ = out.write_all(b",\"base_date_label\":");
            let _ = write_json_str(&mut out, &base_label);
            let _ = write!(out, ",\"cache_version\":{cache_version}}}");
            Response::json(200, "OK", out)
        }
        Err(err) => {
            let msg = err.to_string();
            let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
            mgr.phase = UpdatePhase::Error;
            mgr.step = "되돌리기 실패".to_owned();
            mgr.error = Some(msg.clone());
            Response::error(400, "Bad Request", &msg)
        }
    }
}

fn write_staged_preview_json(out: &mut impl Write, staged: &StagedUpdate) -> io::Result<()> {
    let checksum_str = staged.meta.body_checksum.map(|c| format!("{c:016x}"));
    let built_at_str = staged.meta.built_at.map(update::format_unix_utc);
    let stats = staged.stats;

    out.write_all(b"{\"new_base_date\":")?;
    write_json_opt_str(out, staged.meta.base_date.as_deref())?;
    out.write_all(b",\"new_base_date_label\":")?;
    write_json_str(out, staged.meta.base_date_label())?;
    out.write_all(b",\"built_at\":")?;
    write_json_opt_str(out, built_at_str.as_deref())?;
    out.write_all(b",\"body_checksum\":")?;
    write_json_opt_str(out, checksum_str.as_deref())?;
    write!(
        out,
        ",\"cache_version\":{},\"file_size\":{},\"timings\":{{\"load_secs\":{:.2},\"index_secs\":{:.2},\"save_secs\":{:.2},\"verify_secs\":{:.2}}},\"stats\":{{\"road_codes\":{},\"road_addresses\":{},\"jibuns\":{},\"extra_infos\":{}}},\"warnings\":[",
        staged.meta.cache_version,
        staged.file_size,
        staged.load_secs,
        staged.index_secs,
        staged.save_secs,
        staged.verify_secs,
        stats.road_codes,
        stats.road_addresses,
        stats.jibuns,
        stats.extra_infos
    )?;
    for (i, w) in staged.warnings.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, w)?;
    }
    out.write_all(b"],\"verification\":")?;
    match &staged.verification {
        Some(ver) => {
            write!(
                out,
                "{{\"ok\":{},\"checked_items\":{},\"mismatches\":{}}}",
                ver.is_ok(),
                ver.items.len(),
                ver.mismatches.len()
            )?;
        }
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"diff\":")?;
    match &staged.diff {
        Some(diff) => {
            out.write_all(b"{\"old_base_date\":")?;
            write_json_opt_str(out, diff.old_base_date.as_deref())?;
            out.write_all(b",\"new_base_date\":")?;
            write_json_opt_str(out, diff.new_base_date.as_deref())?;
            write!(
                out,
                ",\"old_total\":{},\"new_total\":{},\"added\":{},\"abolished\":{},\"changed\":{},\"unchanged\":{},\"by_sido\":[",
                diff.old_total,
                diff.new_total,
                diff.added,
                diff.abolished,
                diff.changed,
                diff.unchanged
            )?;
            for (i, s) in diff.by_sido.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                out.write_all(b"{\"sido\":")?;
                write_json_str(out, &s.sido)?;
                write!(
                    out,
                    ",\"old_total\":{},\"new_total\":{},\"added\":{},\"abolished\":{},\"changed\":{}}}",
                    s.old_total, s.new_total, s.added, s.abolished, s.changed
                )?;
            }
            out.write_all(b"]}")?;
        }
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"dict_impact\":")?;
    match &staged.dict_impact {
        Some(imp) => {
            write!(
                out,
                "{{\"total_entries\":{},\"active_in_new\":{},\"abolished_in_new\":{},\"missing_in_new\":{},\"newly_broken\":{},\"broken\":[",
                imp.total_entries,
                imp.active_in_new,
                imp.abolished_in_new,
                imp.missing_in_new,
                imp.newly_broken
            )?;
            for (i, e) in imp.broken.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                out.write_all(b"{\"pattern\":")?;
                write_json_str(out, &e.pattern)?;
                out.write_all(b",\"mgmt_no\":")?;
                write_json_str(out, &e.mgmt_no)?;
                out.write_all(b",\"road_address\":")?;
                write_json_str(out, &e.road_address)?;
                out.write_all(b",\"note\":")?;
                write_json_str(out, &e.note)?;
                out.write_all(b",\"old_state\":")?;
                write_json_str(out, e.old_state)?;
                out.write_all(b",\"new_state\":")?;
                write_json_str(out, e.new_state)?;
                out.write_all(b"}")?;
            }
            out.write_all(b"]}")?;
        }
        None => out.write_all(b"null")?,
    }
    out.write_all(b"}")
}

fn write_dict_entry_json(
    out: &mut impl Write,
    entry: &DictEntry,
    link: dict::DbLink<'_>,
) -> io::Result<()> {
    let resolved = match link {
        dict::DbLink::Active(e) => Some(e),
        dict::DbLink::Abolished | dict::DbLink::Missing => None,
    };
    let resolved_road = resolved
        .map(|e| e.road_address())
        .unwrap_or_else(|| entry.road_address.clone());
    let postal = resolved.map(|e| e.postal_code());
    out.write_all(b"{\"pattern\":")?;
    write_json_str(out, &entry.pattern)?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_str(out, &entry.mgmt_no)?;
    out.write_all(b",\"road_address\":")?;
    write_json_str(out, &entry.road_address)?;
    out.write_all(b",\"resolved_road\":")?;
    write_json_str(out, &resolved_road)?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, &entry.detail)?;
    out.write_all(b",\"note\":")?;
    write_json_str(out, &entry.note)?;
    // `db_state`: active(적용됨) · abolished(연결된 주소가 폐지되어 적용 안 됨) · missing(DB에 없어 적용 안 됨)
    out.write_all(b",\"db_state\":")?;
    write_json_str(out, link.key())?;
    write!(out, ",\"in_db\":{}}}", resolved.is_some())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelimMode {
    Lines,
    Tsv,
    Csv,
}

impl DelimMode {
    fn from_param(s: Option<&str>) -> Self {
        match s {
            Some("tsv") => Self::Tsv,
            Some("csv") => Self::Csv,
            _ => Self::Lines,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Lines => "lines",
            Self::Tsv => "tsv",
            Self::Csv => "csv",
        }
    }
}

fn parse_encoding_param(s: Option<&str>) -> TextEncoding {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        Some("utf8" | "utf-8") => TextEncoding::Utf8,
        Some("cp949" | "euc-kr" | "euckr") => TextEncoding::Cp949,
        _ => TextEncoding::Auto,
    }
}

fn parse_bool_param(s: Option<&str>) -> bool {
    matches!(s, Some("1" | "true" | "yes"))
}

fn write_encoding_errors_json(
    out: &mut impl Write,
    report: Option<&DecodeReport>,
) -> io::Result<()> {
    match report {
        Some(r) if r.has_errors() => {
            write!(out, "{{\"count\":{},\"first_line\":", r.bad_line_count)?;
            match r.first_bad_line {
                Some(n) => write!(out, "{n}")?,
                None => out.write_all(b"null")?,
            }
            out.write_all(b",\"lines\":[")?;
            for (i, line_no) in r.bad_lines.iter().take(20).enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                write!(out, "{line_no}")?;
            }
            out.write_all(b"],\"message\":")?;
            let msg = r.error_message().unwrap_or_default();
            write_json_str(out, &msg)?;
            out.write_all(b"}")
        }
        _ => out.write_all(b"null"),
    }
}

/// 검색 질의만 정리한다. 원본 열 값(앞뒤 공백·셀 내부 줄바꿈)은 건드리지 않는다.
fn normalize_search_query(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if !trimmed.contains(['\r', '\n']) {
        return trimmed.to_owned();
    }
    trimmed
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect()
}

/// 업로드된 바이트를 엑셀(`.xlsx`) 또는 UTF-8/CP949 텍스트로 자동 디코딩하고, 미리보기(최대 8행)와 열 목록을 돌려준다.
fn api_decode(body: &[u8], query: &str) -> Response {
    if excel::is_legacy_xls_bytes(body) {
        return Response::error(
            400,
            "Bad Request",
            "구버전 엑셀(.xls) 파일입니다. 엑셀에서 .xlsx 형식으로 다시 저장한 뒤 올려 주세요",
        );
    }

    let mut sheets: Vec<String> = Vec::new();
    let mut active_sheet = String::new();
    let encoding: &'static str;
    let mode_str: &'static str;
    let total_rows: usize;
    let max_cols: usize;
    let preview: Vec<Vec<String>>;
    let mut decode_report: Option<DecodeReport> = None;

    if excel::is_xlsx_bytes(body) {
        let req_sheet = query_param(query, "sheet");
        let table = match excel::read_xlsx_rows(body, req_sheet.as_deref(), 8) {
            Ok(t) => t,
            Err(msg) => return Response::error(400, "Bad Request", &msg),
        };
        encoding = "Excel (.xlsx)";
        mode_str = "xlsx";
        sheets = table.sheet_names;
        active_sheet = table.active_sheet;
        total_rows = table.total_non_empty_rows;
        max_cols = table.max_cols;
        preview = table.rows;
    } else {
        let enc_mode = parse_encoding_param(query_param(query, "encoding").as_deref());
        let (text, report) = decode_checked(body, enc_mode);
        encoding = report.encoding;
        decode_report = Some(report);
        let requested_mode = query_param(query, "mode");
        let mode = match requested_mode.as_deref() {
            Some("lines" | "tsv" | "csv") => DelimMode::from_param(requested_mode.as_deref()),
            _ => guess_delim_mode(&text),
        };
        mode_str = mode.as_str();

        let mut tr = 0usize;
        let mut mc = 0usize;
        let mut pv: Vec<Vec<String>> = Vec::new();
        if let Err(msg) = visit_table_rows(&text, mode, |_, _, row_cells| {
            if row_cells.iter().all(|c| c.trim().is_empty()) {
                return true;
            }
            tr += 1;
            if row_cells.len() > mc {
                mc = row_cells.len();
            }
            if pv.len() < 8 {
                pv.push(row_cells.iter().map(|s| (*s).to_owned()).collect());
            }
            true
        }) {
            return Response::error(400, "Bad Request", &msg);
        }
        total_rows = tr;
        max_cols = mc;
        preview = pv;
    }

    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"encoding\":");
    let _ = write_json_str(&mut out, encoding);
    let _ = out.write_all(b",\"encoding_errors\":");
    let _ = write_encoding_errors_json(&mut out, decode_report.as_ref());
    let _ = out.write_all(b",\"mode\":");
    let _ = write_json_str(&mut out, mode_str);
    let _ = out.write_all(b",\"active_sheet\":");
    let _ = write_json_str(&mut out, &active_sheet);
    let _ = out.write_all(b",\"sheets\":[");
    for (si, s) in sheets.iter().enumerate() {
        if si > 0 {
            let _ = out.write_all(b",");
        }
        let _ = write_json_str(&mut out, s);
    }
    let _ = write!(
        out,
        "],\"total_rows\":{total_rows},\"columns\":{max_cols},\"preview\":["
    );
    for (ri, row) in preview.iter().enumerate() {
        if ri > 0 {
            let _ = out.write_all(b",");
        }
        let _ = out.write_all(b"[");
        for (ci, cell) in row.iter().enumerate() {
            if ci > 0 {
                let _ = out.write_all(b",");
            }
            let _ = write_json_str(&mut out, cell);
        }
        let _ = out.write_all(b"]");
    }
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

fn api_batch(body: &[u8], query: &str, state: &AppState) -> Response {
    if excel::is_legacy_xls_bytes(body) {
        return Response::error(
            400,
            "Bad Request",
            "구버전 엑셀(.xls) 파일입니다. 엑셀에서 .xlsx 형식으로 다시 저장한 뒤 올려 주세요",
        );
    }

    let col = query_param(query, "col")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let has_header = parse_bool_param(query_param(query, "header").as_deref());
    let allow_lossy = parse_bool_param(query_param(query, "allow_lossy").as_deref());
    let threshold = query_param(query, "threshold")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(0.99);

    let is_xlsx = excel::is_xlsx_bytes(body);
    let text_mode = DelimMode::from_param(query_param(query, "mode").as_deref());
    // 한 줄에 주소 하나인 모드에는 열이 하나뿐이다. 이전 파일의 열 번호가 넘어와도 무시한다.
    let col = if !is_xlsx && text_mode == DelimMode::Lines {
        0
    } else {
        col
    };
    let excel_table = if is_xlsx {
        let req_sheet = query_param(query, "sheet");
        match excel::read_xlsx_rows(body, req_sheet.as_deref(), MAX_BATCH_ROWS + 2) {
            Ok(t) => Some(t),
            Err(msg) => return Response::error(400, "Bad Request", &msg),
        }
    } else {
        None
    };

    let (decoded_text, decode_report) = if is_xlsx {
        (None, None)
    } else {
        let enc_mode = parse_encoding_param(query_param(query, "encoding").as_deref());
        let (text, report) = decode_checked(body, enc_mode);
        if report.has_errors() && !allow_lossy {
            let msg = report
                .error_message()
                .unwrap_or_else(|| "입력 파일에 인코딩 손상이 있습니다".to_owned());
            return Response::error(400, "Bad Request", &msg);
        }
        (Some(text), Some(report))
    };

    let bad_lines: HashSet<usize> = decode_report
        .as_ref()
        .map(|r| r.bad_lines.iter().copied().collect())
        .unwrap_or_default();

    let encoding = if is_xlsx {
        "Excel (.xlsx)"
    } else {
        decode_report
            .as_ref()
            .map(|r| r.encoding)
            .unwrap_or("UTF-8")
    };

    let started = Instant::now();
    let mut out = Vec::with_capacity(body.len().min(512 * 1024) + 512);
    let _ = out.write_all(b"{\"encoding\":");
    let _ = write_json_str(&mut out, encoding);
    let _ = out.write_all(b",\"rows\":[");

    let mut total = 0usize;
    let mut confirmed = 0usize;
    let mut auto_approved = 0usize;
    let mut dict_hits = 0usize;
    let mut ambiguous = 0usize;
    let mut not_found = 0usize;
    let mut empty_inputs = 0usize;
    let mut encoding_error_rows = 0usize;
    let mut truncated = excel_table.as_ref().is_some_and(|t| t.truncated);
    let mut timed_out = false;
    let mut skipped_header = false;
    let mut orig_headers: Vec<String> = Vec::new();
    let mut building_counts: HashMap<String, usize> = HashMap::new();
    let mut delivery_counts: HashMap<String, usize> = HashMap::new();
    // 미해석 상세가 있는 행의 (건물 키, 배송 지점 키). 같은 건물에 2건 이상 있고
    // 글자가 같은 행이 없으면 확인 대상으로 센다.
    let mut text_keyed_rows: Vec<(String, String)> = Vec::new();
    let db = state.current_db();
    let dict_snapshot = state.dict.read().unwrap_or_else(|e| e.into_inner()).clone();

    // `src_row`..=`end_row`: 원본 표의 물리 행 번호(1부터, 헤더·빈 행·멀티라인 셀 포함).
    let mut process_row = |src_row: usize, end_row: usize, cells: &[&str]| -> bool {
        if cells.iter().all(|c| c.trim().is_empty()) {
            return true;
        }
        if has_header && !skipped_header {
            skipped_header = true;
            // 원본 헤더의 앞뒤 공백·줄바꿈도 내보내기에서 그대로 보존한다.
            orig_headers = cells.iter().map(|s| (*s).to_owned()).collect();
            return true;
        }
        if total >= MAX_BATCH_ROWS {
            truncated = true;
            return false;
        }
        if total % 512 == 0 && started.elapsed() > BATCH_DEADLINE {
            timed_out = true;
            return false;
        }
        let raw_input = cells.get(col).copied().unwrap_or("");
        let search_input = normalize_search_query(raw_input);
        if total > 0 {
            let _ = out.write_all(b",");
        }
        let row_start = out.len();

        let bad_line_hit = (!bad_lines.is_empty())
            .then(|| (src_row..=end_row).find(|ln| bad_lines.contains(ln)))
            .flatten();
        if let Some(bad_line) = bad_line_hit {
            // 손상된 바이트가 섞인 행은 잘못된 주소로 자동 승인하지 않고 오류 사유와 함께 `없음`으로 분리한다.
            let mut result = db.search("");
            result.reason = Some(format!(
                "인코딩 손상 행 ({bad_line}행, 깨진 바이트 포함 — 인코딩 확인 필요)"
            ));
            not_found += 1;
            encoding_error_rows += 1;
            let _ = write_rich_result_json(
                &mut out,
                &db,
                raw_input,
                &result,
                &[],
                None,
                Some(cells),
                true,
            );
            tag_src_row(&mut out, row_start, src_row);
            total += 1;
            return true;
        }

        if search_input.is_empty() {
            // 다른 열에 고객 데이터가 있는 행이므로 결과에서 빼지 않고 `없음`으로 남긴다.
            let mut result = db.search("");
            result.reason = Some("주소 칸이 비어 있습니다".to_owned());
            not_found += 1;
            empty_inputs += 1;
            let _ = write_rich_result_json(
                &mut out,
                &db,
                raw_input,
                &result,
                &[],
                None,
                Some(cells),
                false,
            );
            tag_src_row(&mut out, row_start, src_row);
            total += 1;
            return true;
        }

        if !dict_snapshot.is_empty() {
            if let Some(hit) = dict_snapshot.find(&db, &search_input) {
                let resolved = Some(hit.address);
                let detail_text = hit.detail_text.clone();
                let detail_parsed = hit.detail.clone();
                confirmed += 1;
                dict_hits += 1;
                if 1.0 >= threshold {
                    auto_approved += 1;
                }
                let key_id = resolved
                    .map(|e| e.mgmt_no())
                    .or_else(|| (!hit.entry.mgmt_no.is_empty()).then(|| hit.entry.mgmt_no.clone()))
                    .unwrap_or_else(|| hit.entry.road_address.clone());
                let keys = compute_group_keys(
                    (!key_id.is_empty()).then_some(key_id.as_str()),
                    detail_parsed.as_ref(),
                    &detail_text,
                );
                tally_group_keys(
                    keys,
                    &mut building_counts,
                    &mut delivery_counts,
                    &mut text_keyed_rows,
                );
                let _ = write_dict_hit_json(
                    &mut out,
                    raw_input,
                    hit.entry,
                    resolved,
                    &detail_text,
                    detail_parsed.as_ref(),
                    hit.prefix_match,
                    None,
                    Some(cells),
                );
                tag_src_row(&mut out, row_start, src_row);
                total += 1;
                return true;
            }
        }

        let result = db.search(&search_input);
        match result.status {
            Status::Confirmed => {
                confirmed += 1;
                if result.confidence.is_some_and(|p| p >= threshold) {
                    auto_approved += 1;
                }
                if let Some(best) = result.best() {
                    let mgmt = best.mgmt_no();
                    let detail_full = result.detail.full_text();
                    let keys = compute_group_keys(Some(&mgmt), Some(&result.detail), &detail_full);
                    tally_group_keys(
                        keys,
                        &mut building_counts,
                        &mut delivery_counts,
                        &mut text_keyed_rows,
                    );
                }
            }
            Status::Ambiguous => ambiguous += 1,
            Status::NotFound => not_found += 1,
        }

        let _ = write_rich_result_json(
            &mut out,
            &db,
            raw_input,
            &result,
            &[],
            None,
            Some(cells),
            false,
        );
        tag_src_row(&mut out, row_start, src_row);
        total += 1;
        true
    };

    if let Some(table) = excel_table {
        for (row, &row_no) in table.rows.iter().zip(&table.row_numbers) {
            let refs: Vec<&str> = row.iter().map(String::as_str).collect();
            if !process_row(row_no, row_no, &refs) {
                break;
            }
        }
    } else if let Some(text) = decoded_text.as_deref() {
        if let Err(msg) = visit_table_rows(text, text_mode, |start_line, end_line, cells| {
            process_row(start_line, end_line, cells)
        }) {
            return Response::error(400, "Bad Request", &msg);
        }
    }

    if timed_out {
        return Response::error(
            503,
            "Service Unavailable",
            &format!(
                "일괄 정제가 처리 시간 한도({}분)를 넘어 중단했습니다 ({total}행 처리). 파일을 나눠 다시 처리해 주세요",
                BATCH_DEADLINE.as_secs() / 60
            ),
        );
    }

    let mut bldg_groups = 0usize;
    let mut bldg_rows = 0usize;
    let mut bldg_pairs: Vec<(&str, usize)> = building_counts
        .iter()
        .filter(|&(_, &c)| c >= 2)
        .map(|(k, &c)| {
            bldg_groups += 1;
            bldg_rows += c;
            (k.as_str(), c)
        })
        .collect();
    bldg_pairs.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let delivery_needs_check = text_keyed_rows
        .iter()
        .filter(|(bk, dk)| {
            building_counts.get(bk).is_some_and(|&c| c >= 2)
                && delivery_counts.get(dk).is_none_or(|&c| c < 2)
        })
        .count();

    let mut dup_groups = 0usize;
    let mut dup_rows = 0usize;
    let mut dup_pairs: Vec<(&str, usize)> = delivery_counts
        .iter()
        .filter(|&(_, &c)| c >= 2)
        .map(|(k, &c)| {
            dup_groups += 1;
            dup_rows += c;
            (k.as_str(), c)
        })
        .collect();
    dup_pairs.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let job_id = crate::audit::new_job_id();
    state.audit(
        "batch",
        &[
            ("job", AuditValue::id(&job_id)),
            ("rows", AuditValue::Num(total as u64)),
            ("confirmed", AuditValue::Num(confirmed as u64)),
            ("auto_approved", AuditValue::Num(auto_approved as u64)),
            ("dict_hits", AuditValue::Num(dict_hits as u64)),
            ("ambiguous", AuditValue::Num(ambiguous as u64)),
            ("not_found", AuditValue::Num(not_found as u64)),
            ("db_base_date", AuditValue::id(db.meta().base_date_label())),
            (
                "dict_entries",
                AuditValue::Num(dict_snapshot.entries().len() as u64),
            ),
            ("dict_rev", AuditValue::id(&dict_snapshot.revision())),
        ],
    );
    let _ = write!(out, "],\"job_id\":\"{job_id}\"");
    let _ = write!(
        out,
        ",\"elapsed_ms\":{elapsed_ms:.2},\"threshold\":{threshold:.4},\"total\":{total},\"confirmed\":{confirmed},\"auto_approved\":{auto_approved},\"dict_hits\":{dict_hits},\"ambiguous\":{ambiguous},\"not_found\":{not_found},\"empty_inputs\":{empty_inputs},\"encoding_error_rows\":{encoding_error_rows},\"building_groups\":{bldg_groups},\"building_rows\":{bldg_rows},\"duplicate_groups\":{dup_groups},\"duplicate_rows\":{dup_rows},\"delivery_needs_check\":{delivery_needs_check},\"truncated\":{truncated},\"encoding_errors\":"
    );
    let _ = write_encoding_errors_json(&mut out, decode_report.as_ref());
    let _ = out.write_all(b",\"orig_headers\":[");
    for (i, h) in orig_headers.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let _ = write_json_str(&mut out, h);
    }
    let _ = out.write_all(b"],\"building_keys\":{");
    for (i, &(k, c)) in bldg_pairs.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let _ = write_json_str(&mut out, k);
        let _ = write!(out, ":{c}");
    }
    let _ = out.write_all(b"},\"duplicate_keys\":{");
    for (i, &(k, c)) in dup_pairs.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let _ = write_json_str(&mut out, k);
        let _ = write!(out, ":{c}");
    }
    let _ = out.write_all(b"}}");
    Response::json(200, "OK", out)
}

/// JSON(`{"headers":[...],"rows":[[...]]}`) 또는 레거시 TSV 본문을 받아 서식이 적용된 `.xlsx` 파일로 내려준다.
///
/// JSON 형식은 원본 열의 앞뒤 공백·탭·셀 내부 줄바꿈을 그대로 보존한다.
fn api_export_xlsx(body: &[u8], query: &str) -> Response {
    let first_non_ws = body.iter().find(|b| !b.is_ascii_whitespace()).copied();
    let (headers, rows) = if first_non_ws == Some(b'{') {
        let Ok(text) = std::str::from_utf8(body) else {
            return Response::error(
                400,
                "Bad Request",
                "내보내기 JSON이 올바른 UTF-8이 아닙니다",
            );
        };
        match parse_export_table_json(text) {
            Ok((h, r)) if !h.is_empty() => (h, r),
            Ok(_) => return Response::error(400, "Bad Request", "내보낼 열 정보가 비어 있습니다"),
            Err(msg) => return Response::error(400, "Bad Request", &msg),
        }
    } else {
        let text = decode(body);
        let mut lines = text.lines();
        let Some(header_line) = lines.next() else {
            return Response::error(400, "Bad Request", "내보낼 데이터가 비어 있습니다");
        };
        let headers: Vec<String> = header_line
            .trim_end_matches('\r')
            .trim_start_matches('\u{feff}')
            .split('\t')
            .map(str::to_owned)
            .collect();
        let mut rows: Vec<Vec<String>> = Vec::new();
        for line in lines {
            let trimmed = line.trim_end_matches('\r');
            if trimmed.is_empty() {
                continue;
            }
            rows.push(trimmed.split('\t').map(str::to_owned).collect());
        }
        (headers, rows)
    };
    let sheet = query_param(query, "sheet").unwrap_or_else(|| "정제결과".to_owned());
    match excel::write_xlsx_bytes(&sheet, &headers, &rows) {
        Ok(bytes) => Response::xlsx("kaddr-result.xlsx", bytes),
        Err(msg) => Response::error(500, "Internal Server Error", &msg),
    }
}

fn api_sample_xlsx() -> Response {
    match excel::sample_xlsx_bytes() {
        Ok(bytes) => Response::xlsx("kaddr-sample.xlsx", bytes),
        Err(msg) => Response::error(500, "Internal Server Error", &msg),
    }
}

/// 한 행 또는 후보가 가리키는 "같은 건물" 키와 "같은 배송 지점" 키.
///
/// - `building_key`: 건물 식별자(보통 25자리 건물관리번호). 같은 건물에 속하는 주문을 묶는다.
/// - `delivery_key`: 건물 + 구조화된 상세주소(동·층·호, `A동`↔`가동` 동일 처리).
///   동·층·호로 해석되지 못한 원문 꼬리(`Detail::other`, 예: `별관 접수처`)가 남아 있으면
///   그 꼬리를 공백만 빼고 글자 그대로 키에 넣는다. 그래서 글자가 같은 꼬리(`1층 일부호` 두 건)는
///   같은 배송 지점으로 묶이고, 한 글자라도 다른 꼬리(`별관 접수처`와 `본관 접수처`)는 묶이지 않는다.
/// - `delivery_state`: `"exact"`(동·층·호로 비교) · `"needs_check"`(미해석 상세가 있어 글자가 같을 때만 묶음.
///   같은 건물에 묶이지 않은 다른 주문이 있으면 확인 필요로 표시) · `"none"`(건물 미확정).
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupKeys {
    building_key: Option<String>,
    delivery_key: Option<String>,
    delivery_state: &'static str,
}

/// 한 행의 키를 건물·배송 지점 집계에 더한다.
fn tally_group_keys(
    keys: GroupKeys,
    building_counts: &mut HashMap<String, usize>,
    delivery_counts: &mut HashMap<String, usize>,
    text_keyed_rows: &mut Vec<(String, String)>,
) {
    let Some(bk) = keys.building_key else {
        return;
    };
    if let Some(dk) = keys.delivery_key {
        *delivery_counts.entry(dk.clone()).or_insert(0) += 1;
        if keys.delivery_state == "needs_check" {
            text_keyed_rows.push((bk.clone(), dk));
        }
    }
    *building_counts.entry(bk).or_insert(0) += 1;
}

/// 미해석 상세 비교용 글자 키: 공백을 빼고 영문은 소문자로 맞춘다(`별관 접수처` = `별관접수처`).
fn compact_text_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn compute_group_keys(
    building_id: Option<&str>,
    parsed_detail: Option<&Detail>,
    raw_detail: &str,
) -> GroupKeys {
    let Some(id) = building_id.filter(|s| !s.is_empty()) else {
        return GroupKeys {
            building_key: None,
            delivery_key: None,
            delivery_state: "none",
        };
    };
    let building_key = Some(id.to_owned());
    match parsed_detail {
        Some(detail) => {
            if detail.has_unparsed() {
                let tail = compact_text_key(&detail.other_text());
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{}|t:{tail}", make_dup_key_detail(id, detail))),
                    delivery_state: "needs_check",
                }
            } else {
                GroupKeys {
                    building_key,
                    delivery_key: Some(make_dup_key_detail(id, detail)),
                    delivery_state: "exact",
                }
            }
        }
        None => {
            if raw_detail.trim().is_empty() {
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{id}|")),
                    delivery_state: "exact",
                }
            } else {
                // 구조화 파싱 결과가 없는 임의 상세 문자열은 글자가 같을 때만 같은 배송 지점으로 본다.
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{id}|r:{}", compact_text_key(raw_detail))),
                    delivery_state: "needs_check",
                }
            }
        }
    }
}

/// 같은 건물·같은 구조화 상세(동/층/호)를 가리키는 배송 지점 비교 키 (`A동`↔`가동` 동일 처리).
fn make_dup_key_detail(mgmt_no: &str, detail: &Detail) -> String {
    if detail.dong.is_none() && detail.floor.is_none() && detail.ho.is_none() {
        return format!("{mgmt_no}|");
    }
    let mut out = String::with_capacity(mgmt_no.len() + 24);
    out.push_str(mgmt_no);
    out.push('|');
    if let Some(dong) = detail.canonical_dong_key() {
        out.push_str("d:");
        out.push_str(&dong);
        out.push('|');
    }
    if let Some(floor) = detail.floor {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("f:{floor}|"));
    }
    if let Some(ho) = &detail.ho {
        out.push_str("h:");
        for c in ho.chars() {
            if !c.is_whitespace() {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// 2층 추천 후보(`entry`)에 대해 원본 입력(`query`)의 건물번호 뒤에 붙은 상세주소를 추출·해석한다.
///
/// 자동 승인·후보 선택·2층 추천 채택 모두 서버의 같은 [`compute_group_keys`]를 타게 하기 위함이다.
fn extract_suggestion_detail(
    db: &AddressDb,
    entry: AddressEntry<'_>,
    query: &str,
) -> (Option<Detail>, String) {
    let bno = building_number(entry.main_no(), entry.sub_no());
    if bno.is_empty() || query.trim().is_empty() {
        return (Some(Detail::default()), String::new());
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let matched_idx = tokens.iter().position(|tok| {
        let cleaned = tok
            .trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'))
            .trim_end_matches("번지")
            .trim_end_matches('번');
        if cleaned == bno {
            return true;
        }
        if let Some(prefix) = cleaned.strip_suffix(&bno) {
            if let Some(last) = prefix.chars().last() {
                return !last.is_ascii_digit() && last != '-';
            }
        }
        false
    });
    let Some(idx) = matched_idx else {
        return (Some(Detail::default()), String::new());
    };
    let tail = tokens[idx + 1..].join(" ");
    let tail = tail.trim_matches(|c: char| c.is_whitespace() || c == ',');
    if tail.is_empty() {
        return (Some(Detail::default()), String::new());
    }
    let probe = db.search(&format!("{} {tail}", entry.road_address()));
    if probe.status == Status::Confirmed
        && probe.best().is_some_and(|e| e.mgmt_no() == entry.mgmt_no())
    {
        let full = probe.detail.full_text();
        return (Some(probe.detail), full);
    }
    (None, tail.to_owned())
}

fn status_key(status: Status) -> &'static str {
    match status {
        Status::Confirmed => "confirmed",
        Status::Ambiguous => "ambiguous",
        Status::NotFound => "not_found",
    }
}

#[allow(clippy::too_many_arguments)]
fn write_dict_hit_json(
    out: &mut impl Write,
    input: &str,
    dict_entry: &DictEntry,
    resolved: Option<AddressEntry<'_>>,
    detail: &str,
    detail_parsed: Option<&Detail>,
    prefix_match: bool,
    elapsed_us: Option<u128>,
    orig_cells: Option<&[&str]>,
) -> io::Result<()> {
    let normalized = match resolved {
        Some(e) => e.road_address_with_detail(detail),
        None => {
            if detail.is_empty() {
                dict_entry.road_address.clone()
            } else {
                format!("{}, {detail}", dict_entry.road_address)
            }
        }
    };
    let english = resolved.map(|e| e.english_road_address());
    let jibun = resolved.and_then(|e| e.jibun_address());
    let postal = resolved.map(|e| e.postal_code());
    let mgmt = resolved
        .map(|e| e.mgmt_no())
        .or_else(|| (!dict_entry.mgmt_no.is_empty()).then(|| dict_entry.mgmt_no.clone()));
    let road_code = resolved.map(|e| e.road_code());
    let emd_seq = resolved.map(|e| e.emd_seq());
    let legal_dong_code = resolved.map(|e| e.legal_dong_code());
    let pnu = resolved.map(|e| e.pnu());
    let bldg_confirmed = resolved.map(|e| {
        if !e.building_name().is_empty() {
            e.building_name()
        } else {
            e.building_name_registry()
        }
    });
    let admin_dong = resolved.map(|e| e.admin_dong_name());
    let key_id = mgmt.as_deref().or_else(|| {
        (!dict_entry.road_address.is_empty()).then_some(dict_entry.road_address.as_str())
    });
    let keys = compute_group_keys(key_id, detail_parsed, detail);
    let detail_other = detail_parsed.map(Detail::other_text).unwrap_or_default();

    out.write_all(b"{\"input\":")?;
    write_json_str(out, input)?;
    out.write_all(
        ",\"status\":\"확정\",\"status_key\":\"confirmed\",\"code\":\"user_dict\",\"code_label\":\"내 사전으로 찾음\",\"from_dict\":true,\"encoding_error\":false,\"dict_pattern\":"
            .as_bytes(),
    )?;
    write_json_str(out, &dict_entry.pattern)?;
    out.write_all(b",\"dict_note\":")?;
    write_json_str(out, &dict_entry.note)?;
    out.write_all(b",\"confidence\":1.0000,\"normalized\":")?;
    write_json_str(out, &normalized)?;
    out.write_all(b",\"english_address\":")?;
    write_json_opt_str(out, english.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"jibun\":")?;
    write_json_opt_str(out, jibun.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_opt_str(out, mgmt.as_deref())?;
    out.write_all(b",\"road_code\":")?;
    write_json_opt_str(out, road_code.as_deref())?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_opt_str(out, emd_seq.as_deref())?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_opt_str(out, legal_dong_code.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"pnu\":")?;
    write_json_opt_str(out, pnu.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_name\":")?;
    write_json_opt_str(out, bldg_confirmed.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_opt_str(out, admin_dong.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, detail)?;
    out.write_all(b",\"detail_other\":")?;
    write_json_str(out, &detail_other)?;
    out.write_all(b",\"total\":1,\"reason\":null")?;
    if let Some(us) = elapsed_us {
        write!(out, ",\"elapsed_us\":{us}")?;
    }
    if let Some(cells) = orig_cells {
        out.write_all(b",\"orig\":[")?;
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            // 원본 열 값은 앞뒤 공백·셀 내부 줄바꿈을 그대로 보존한다.
            write_json_str(out, cell)?;
        }
        out.write_all(b"]")?;
    }
    let mut explanation = Vec::with_capacity(3);
    if prefix_match {
        explanation.push(format!(
            "내 사전 앞부분 일치: \"{}\" (+ 상세주소 \"{}\")",
            dict_entry.pattern, detail
        ));
    } else {
        explanation.push(format!("내 사전 정확 일치: \"{}\"", dict_entry.pattern));
    }
    if !dict_entry.note.is_empty() {
        explanation.push(format!("사전 메모: {}", dict_entry.note));
    }
    if resolved.is_none() {
        explanation.push("DB 미수록 사용자 직접 등록 주소".to_owned());
    }
    out.write_all(b",\"explanation\":[")?;
    for (i, line) in explanation.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, line)?;
    }
    out.write_all(b"],\"candidates\":[")?;
    if let Some(entry) = resolved {
        write_candidate_json(out, entry, detail_parsed, detail)?;
    }
    out.write_all(b"],\"suggestions\":[]}")
}

/// `start`에서 시작하는 행 JSON 객체 맨 앞에 원본 행 번호를 끼워 넣는다.
fn tag_src_row(out: &mut Vec<u8>, start: usize, src_row: usize) {
    if out.get(start) == Some(&b'{') {
        let tag = format!("\"src_row\":{src_row},");
        out.splice(start + 1..start + 1, tag.into_bytes());
    }
}

#[allow(clippy::too_many_arguments)]
fn write_rich_result_json(
    out: &mut impl Write,
    db: &AddressDb,
    input: &str,
    result: &MatchResult<'_>,
    suggestions: &[Suggestion<'_>],
    elapsed_us: Option<u128>,
    orig_cells: Option<&[&str]>,
    encoding_error: bool,
) -> io::Result<()> {
    let confirmed = (result.status == Status::Confirmed)
        .then(|| result.best())
        .flatten();
    // 동·층·호로 해석되지 못한 원문 꼬리(`Detail::other`, 예: `별관 접수처`)도 정제 상세주소에 보존한다.
    let detail_full = result.detail.full_text();
    let detail_other = result.detail.other_text();
    let normalized = confirmed.map(|e| e.road_address_with_detail(&detail_full));
    let english = confirmed.map(|e| e.english_road_address());
    let jibun = confirmed.and_then(|e| e.jibun_address());
    let postal = confirmed.map(|e| e.postal_code());
    let mgmt = confirmed.map(|e| e.mgmt_no());
    let road_code = confirmed.map(|e| e.road_code());
    let emd_seq = confirmed.map(|e| e.emd_seq());
    let legal_dong_code = confirmed.map(|e| e.legal_dong_code());
    let pnu = confirmed.map(|e| e.pnu());
    let bldg_confirmed = confirmed.map(|e| {
        if !e.building_name().is_empty() {
            e.building_name()
        } else {
            e.building_name_registry()
        }
    });
    let admin_dong = confirmed.map(|e| e.admin_dong_name());
    let keys = compute_group_keys(mgmt.as_deref(), Some(&result.detail), &detail_full);

    out.write_all(b"{\"input\":")?;
    write_json_str(out, input)?;
    out.write_all(b",\"status\":")?;
    write_json_str(out, result.status.label())?;
    out.write_all(b",\"status_key\":")?;
    write_json_str(out, status_key(result.status))?;
    out.write_all(b",\"code\":")?;
    write_json_str(out, result.code.code())?;
    out.write_all(b",\"code_label\":")?;
    write_json_str(out, result.code.label())?;
    write!(
        out,
        ",\"from_dict\":false,\"encoding_error\":{encoding_error},\"confidence\":"
    )?;
    match result.confidence {
        Some(p) => write!(out, "{p:.4}")?,
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"normalized\":")?;
    write_json_opt_str(out, normalized.as_deref())?;
    out.write_all(b",\"english_address\":")?;
    write_json_opt_str(out, english.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"jibun\":")?;
    write_json_opt_str(out, jibun.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_opt_str(out, mgmt.as_deref())?;
    out.write_all(b",\"road_code\":")?;
    write_json_opt_str(out, road_code.as_deref())?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_opt_str(out, emd_seq.as_deref())?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_opt_str(out, legal_dong_code.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"pnu\":")?;
    write_json_opt_str(out, pnu.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_name\":")?;
    write_json_opt_str(out, bldg_confirmed.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_opt_str(out, admin_dong.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, &detail_full)?;
    out.write_all(b",\"detail_other\":")?;
    write_json_str(out, &detail_other)?;
    write!(out, ",\"total\":{}", result.total)?;
    out.write_all(b",\"reason\":")?;
    write_json_opt_str(out, result.reason.as_deref())?;
    if let Some(us) = elapsed_us {
        write!(out, ",\"elapsed_us\":{us}")?;
    }
    if let Some(cells) = orig_cells {
        out.write_all(b",\"orig\":[")?;
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            // 원본 열 값은 앞뒤 공백·셀 내부 줄바꿈을 그대로 보존한다.
            write_json_str(out, cell)?;
        }
        out.write_all(b"]")?;
    }
    out.write_all(b",\"explanation\":[")?;
    for (i, line) in result.explanation.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, line)?;
    }
    out.write_all(b"],\"candidates\":[")?;
    // 일괄 정제(`orig_cells`가 있음)의 확정 행은 후보가 1순위 하나뿐이고 행 필드와 같은 내용이므로
    // 응답 크기를 줄이려고 생략한다. 화면은 필요할 때 행 필드로 후보를 만든다.
    let omit_candidates = orig_cells.is_some() && confirmed.is_some();
    for (i, entry) in result.candidates.iter().enumerate() {
        if omit_candidates {
            break;
        }
        if i > 0 {
            out.write_all(b",")?;
        }
        write_candidate_json(out, *entry, Some(&result.detail), &detail_full)?;
    }
    out.write_all(b"],\"suggestions\":[")?;
    write_suggestions_json(out, db, input, suggestions)?;
    out.write_all(b"]}")
}

fn write_candidate_json(
    out: &mut impl Write,
    entry: AddressEntry<'_>,
    detail_parsed: Option<&Detail>,
    detail_full: &str,
) -> io::Result<()> {
    let road = entry.road_address_with_detail(detail_full);
    let eng = entry.english_road_address();
    let j = entry.jibun_address();
    let mgmt = entry.mgmt_no();
    let rc = entry.road_code();
    let seq = entry.emd_seq();
    let ldc = entry.legal_dong_code();
    let pnu_str = entry.pnu();
    let bno = building_number(entry.main_no(), entry.sub_no());
    let bldg = if !entry.building_name().is_empty() {
        entry.building_name()
    } else {
        entry.building_name_registry()
    };
    let keys = compute_group_keys(Some(&mgmt), detail_parsed, detail_full);
    out.write_all(b"{\"road_address\":")?;
    write_json_str(out, &road)?;
    out.write_all(b",\"english_address\":")?;
    write_json_str(out, &eng)?;
    out.write_all(b",\"jibun_address\":")?;
    write_json_opt_str(out, j.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_str(out, entry.postal_code())?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_str(out, &mgmt)?;
    out.write_all(b",\"road_code\":")?;
    write_json_str(out, &rc)?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_str(out, &seq)?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_str(out, &ldc)?;
    out.write_all(b",\"pnu\":")?;
    write_json_str(out, &pnu_str)?;
    out.write_all(b",\"sido\":")?;
    write_json_str(out, entry.sido())?;
    out.write_all(b",\"sigungu\":")?;
    write_json_str(out, entry.sigungu())?;
    out.write_all(b",\"emd_name\":")?;
    write_json_str(out, entry.emd_name())?;
    out.write_all(b",\"road_name\":")?;
    write_json_str(out, entry.road_name())?;
    out.write_all(b",\"building_no\":")?;
    write_json_str(out, &bno)?;
    out.write_all(b",\"level\":")?;
    write_json_str(out, entry.level().label())?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_str(out, entry.admin_dong_name())?;
    out.write_all(b",\"building_name\":")?;
    write_json_str(out, bldg)?;
    out.write_all(b",\"building_name_registry\":")?;
    write_json_str(out, entry.building_name_registry())?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    write!(
        out,
        ",\"is_apartment\":{},\"jibuns\":[",
        entry.is_apartment()
    )?;
    for (ji, jb) in entry.jibuns().take(8).enumerate() {
        if ji > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, &jb.address())?;
    }
    out.write_all(b"]}")
}

fn write_suggestions_json(
    out: &mut impl Write,
    db: &AddressDb,
    query: &str,
    suggestions: &[Suggestion<'_>],
) -> io::Result<()> {
    for (i, sug) in suggestions.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        let (detail_parsed, detail_full) = extract_suggestion_detail(db, sug.entry, query);
        let detail_other = detail_parsed
            .as_ref()
            .map(Detail::other_text)
            .unwrap_or_else(|| detail_full.clone());
        let road = sug.entry.road_address_with_detail(&detail_full);
        let eng = sug.entry.english_road_address();
        let j = sug.entry.jibun_address();
        let mgmt = sug.entry.mgmt_no();
        let rc = sug.entry.road_code();
        let ldc = sug.entry.legal_dong_code();
        let pnu_str = sug.entry.pnu();
        let bldg = if !sug.entry.building_name().is_empty() {
            sug.entry.building_name()
        } else {
            sug.entry.building_name_registry()
        };
        let keys = compute_group_keys(Some(&mgmt), detail_parsed.as_ref(), &detail_full);
        out.write_all(b"{\"road_address\":")?;
        write_json_str(out, &road)?;
        out.write_all(b",\"english_address\":")?;
        write_json_str(out, &eng)?;
        out.write_all(b",\"jibun_address\":")?;
        write_json_opt_str(out, j.as_deref())?;
        out.write_all(b",\"postal_code\":")?;
        write_json_str(out, sug.entry.postal_code())?;
        out.write_all(b",\"mgmt_no\":")?;
        write_json_str(out, &mgmt)?;
        out.write_all(b",\"road_code\":")?;
        write_json_str(out, &rc)?;
        out.write_all(b",\"legal_dong_code\":")?;
        write_json_str(out, &ldc)?;
        out.write_all(b",\"pnu\":")?;
        write_json_str(out, &pnu_str)?;
        out.write_all(b",\"admin_dong\":")?;
        write_json_str(out, sug.entry.admin_dong_name())?;
        out.write_all(b",\"building_name\":")?;
        write_json_str(out, bldg)?;
        out.write_all(b",\"detail\":")?;
        write_json_str(out, &detail_full)?;
        out.write_all(b",\"detail_other\":")?;
        write_json_str(out, &detail_other)?;
        out.write_all(b",\"building_key\":")?;
        write_json_opt_str(out, keys.building_key.as_deref())?;
        out.write_all(b",\"delivery_key\":")?;
        write_json_opt_str(out, keys.delivery_key.as_deref())?;
        out.write_all(b",\"delivery_state\":")?;
        write_json_str(out, keys.delivery_state)?;
        write!(out, ",\"score\":{:.4},\"reasons\":[", sug.score)?;
        for (ri, r) in sug.reasons.iter().enumerate() {
            if ri > 0 {
                out.write_all(b",")?;
            }
            write_json_str(out, r)?;
        }
        out.write_all(b"]}")?;
    }
    Ok(())
}

fn guess_delim_mode(text: &str) -> DelimMode {
    let mut non_empty = 0usize;
    let mut tab_lines = 0usize;
    let mut first_line_has_comma = false;
    for line in text.lines() {
        let trimmed = line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        if non_empty == 0 && trimmed.contains(',') {
            first_line_has_comma = true;
        }
        non_empty += 1;
        if trimmed.contains('\t') {
            tab_lines += 1;
        }
        if non_empty >= 10 {
            break;
        }
    }
    if non_empty == 0 {
        return DelimMode::Lines;
    }
    if tab_lines * 2 >= non_empty {
        return DelimMode::Tsv;
    }
    // 셀 내부 줄바꿈이 있는 정상 CSV도 정확히 판별하도록 CSV 레코드 단위로 앞 10행을 시험한다.
    let mut comma_cols = Vec::new();
    let probe = visit_table_rows(text, DelimMode::Csv, |_, _, cells| {
        if cells.iter().all(|c| c.trim().is_empty()) {
            return true;
        }
        comma_cols.push(cells.len());
        comma_cols.len() < 10
    });
    match probe {
        Ok(()) => {
            if let Some(&first) = comma_cols.first() {
                if first >= 2 && comma_cols.iter().all(|&c| c == first) {
                    return DelimMode::Csv;
                }
            }
        }
        Err(_) => {
            // 쉼표 구분 표로 보이지만 따옴표가 닫히지 않았거나 열 한도를 넘은 경우:
            // 호출부가 CSV 오류를 바로 알릴 수 있게 Csv로 돌려준다.
            if comma_cols.first().is_some_and(|&c| c >= 2) || first_line_has_comma {
                return DelimMode::Csv;
            }
        }
    }
    DelimMode::Lines
}

/// 전체 행 벡터를 메모리에 복제하지 않고 행 단위로 스트리밍 방문한다.
///
/// 콜백은 `(시작_물리_행, 끝_물리_행, 열_슬라이스)`를 받으며 `false`를 돌려주면 즉시 순회를 멈춘다.
/// CSV에서 따옴표가 닫히지 않은 채 끝나거나, TSV·CSV의 열 수가 [`excel::MAX_COLS`]를 넘으면
/// 시작 행 번호와 함께 `Err`를 돌려준다.
fn visit_table_rows(
    text: &str,
    mode: DelimMode,
    mut on_row: impl FnMut(usize, usize, &[&str]) -> bool,
) -> std::result::Result<(), String> {
    match mode {
        DelimMode::Lines => {
            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                let mut cell = line.trim_end_matches('\r');
                if idx == 0 {
                    cell = cell.strip_prefix('\u{feff}').unwrap_or(cell);
                }
                if let Some(n) = excel::overlong_cell_chars(cell) {
                    return Err(cell_length_error("텍스트", line_no, n));
                }
                if !on_row(line_no, line_no, &[cell]) {
                    break;
                }
            }
            Ok(())
        }
        DelimMode::Tsv => {
            let mut cells: Vec<&str> = Vec::new();
            for (idx, line) in text.lines().enumerate() {
                let line_no = idx + 1;
                let mut clean = line.trim_end_matches('\r');
                if idx == 0 {
                    clean = clean.strip_prefix('\u{feff}').unwrap_or(clean);
                }
                cells.clear();
                cells.extend(clean.split('\t'));
                if let Some(n) = cells.iter().find_map(|c| excel::overlong_cell_chars(c)) {
                    return Err(cell_length_error("TSV", line_no, n));
                }
                if !fit_column_limit(&mut cells) {
                    return Err(format!(
                        "TSV {line_no}행의 열 수({}열)가 지원 한도({}열)를 넘었습니다",
                        cells.len(),
                        excel::MAX_COLS
                    ));
                }
                if !on_row(line_no, line_no, &cells) {
                    break;
                }
            }
            Ok(())
        }
        DelimMode::Csv => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(text);
            let mut row: Vec<String> = Vec::new();
            let mut field = String::new();
            let mut in_quotes = false;
            let mut phys_line = 1usize;
            let mut record_start_line = 1usize;
            let mut quote_start_line = 1usize;
            let mut at_record_start = true;
            let mut chars = text.chars().peekable();

            let flush_row = |start_line: usize,
                             end_line: usize,
                             row: &mut Vec<String>,
                             on_row: &mut dyn FnMut(usize, usize, &[&str]) -> bool|
             -> bool {
                let refs: Vec<&str> = row.iter().map(String::as_str).collect();
                let cont = on_row(start_line, end_line, &refs);
                row.clear();
                cont
            };

            while let Some(c) = chars.next() {
                if at_record_start {
                    record_start_line = phys_line;
                    at_record_start = false;
                }
                if in_quotes {
                    match c {
                        '"' => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                field.push('"');
                            } else {
                                in_quotes = false;
                            }
                        }
                        '\r' => {
                            field.push('\r');
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                                field.push('\n');
                            }
                            phys_line += 1;
                        }
                        '\n' => {
                            field.push('\n');
                            phys_line += 1;
                        }
                        _ => field.push(c),
                    }
                } else {
                    match c {
                        '"' if field.is_empty() => {
                            in_quotes = true;
                            quote_start_line = phys_line;
                        }
                        ',' => {
                            row.push(std::mem::take(&mut field));
                        }
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                            row.push(std::mem::take(&mut field));
                            let end_line = phys_line;
                            phys_line += 1;
                            at_record_start = true;
                            if !fit_column_limit(&mut row) {
                                return Err(csv_column_limit_error(record_start_line));
                            }
                            if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c))
                            {
                                return Err(cell_length_error("CSV", record_start_line, n));
                            }
                            if !flush_row(record_start_line, end_line, &mut row, &mut on_row) {
                                return Ok(());
                            }
                        }
                        '\n' => {
                            row.push(std::mem::take(&mut field));
                            let end_line = phys_line;
                            phys_line += 1;
                            at_record_start = true;
                            if !fit_column_limit(&mut row) {
                                return Err(csv_column_limit_error(record_start_line));
                            }
                            if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c))
                            {
                                return Err(cell_length_error("CSV", record_start_line, n));
                            }
                            if !flush_row(record_start_line, end_line, &mut row, &mut on_row) {
                                return Ok(());
                            }
                        }
                        _ => field.push(c),
                    }
                }
            }
            if in_quotes {
                return Err(format!(
                    "CSV {quote_start_line}행에서 열린 따옴표(\")가 파일 끝까지 닫히지 않았습니다"
                ));
            }
            if !field.is_empty() || !row.is_empty() {
                row.push(field);
                if !fit_column_limit(&mut row) {
                    return Err(csv_column_limit_error(record_start_line));
                }
                if let Some(n) = row.iter().find_map(|c| excel::overlong_cell_chars(c)) {
                    return Err(cell_length_error("CSV", record_start_line, n));
                }
                let _ = flush_row(record_start_line, phys_line, &mut row, &mut on_row);
            }
            Ok(())
        }
    }
}

/// 열 수를 [`excel::MAX_COLS`] 안으로 맞춘다. 한도 밖 칸이 모두 비어 있으면 잘라 내고
/// `true`를, 값이 있는 칸이 남아 있으면(잘라 내면 값을 잃으므로) `false`를 돌려준다.
fn fit_column_limit<T: AsRef<str>>(cells: &mut Vec<T>) -> bool {
    if cells.len() <= excel::MAX_COLS {
        return true;
    }
    if cells[excel::MAX_COLS..]
        .iter()
        .any(|c| !c.as_ref().is_empty())
    {
        return false;
    }
    cells.truncate(excel::MAX_COLS);
    true
}

fn cell_length_error(kind: &str, line: usize, chars: usize) -> String {
    format!(
        "{kind} {line}행의 셀 길이({chars}자)가 지원 한도({}자)를 넘었습니다",
        excel::MAX_CELL_CHARS
    )
}

fn csv_column_limit_error(record_start_line: usize) -> String {
    format!(
        "CSV {record_start_line}행의 열 수가 지원 한도({}열)를 넘었습니다",
        excel::MAX_COLS
    )
}

/// RFC 4180 스타일 CSV 파서 (테스트용).
#[cfg(test)]
fn parse_csv_rows(text: &str) -> std::result::Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    visit_table_rows(text, DelimMode::Csv, |_, _, cells| {
        rows.push(cells.iter().map(|s| (*s).to_owned()).collect());
        true
    })?;
    Ok(rows)
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some(kv) => kv,
            None => (pair, ""),
        };
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `POST /api/search` 본문이 JSON `{"query":"..."}`이면 값을 꺼내고, 아니면 원문 그대로 쓴다.
fn extract_search_query(body: &str) -> String {
    if !body.starts_with('{') {
        return body.to_string();
    }
    for key in ["\"query\"", "\"q\"", "\"address\""] {
        if let Some(pos) = body.find(key) {
            let after_key = &body[pos + key.len()..];
            if let Some(colon) = after_key.find(':') {
                let after_colon = after_key[colon + 1..].trim_start();
                if let Some(decoded) = parse_json_string(after_colon) {
                    return decoded;
                }
            }
        }
    }
    body.to_string()
}

/// 평탄한 JSON 객체(`{"key":"value", ...}`)에서 문자열 필드를 안전하게 추출한다.
fn parse_json_object_strings(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return map;
    }
    loop {
        skip_json_ws(&mut chars);
        if matches!(chars.peek(), None | Some('}')) {
            break;
        }
        let Some(key) = parse_json_string_iter(&mut chars) else {
            break;
        };
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            break;
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('"') => {
                let Some(val) = parse_json_string_iter(&mut chars) else {
                    break;
                };
                map.insert(key, val);
            }
            Some(_) => {
                // null / 숫자 / 불리언 등 단순 리터럴은 쉼표나 닫는 중괄호까지 건너뛴다.
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '}' {
                        break;
                    }
                    chars.next();
                }
            }
            None => break,
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') | None => break,
            Some(_) => break,
        }
    }
    map
}

fn skip_json_ws(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else {
            break;
        }
    }
}

fn parse_json_string_iter(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let code = parse_json_hex4(chars)?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if chars.next() == Some('\\') && chars.next() == Some('u') {
                            let low = parse_json_hex4(chars)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        }
                    } else if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn parse_json_hex4(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<u32> {
    let mut hex = String::with_capacity(4);
    for _ in 0..4 {
        hex.push(chars.next()?);
    }
    u32::from_str_radix(&hex, 16).ok()
}

/// `/api/export/xlsx` JSON 본문(`{"headers":[...],"rows":[[...]]}`)을 파싱한다.
fn parse_export_table_json(
    s: &str,
) -> std::result::Result<(Vec<String>, Vec<Vec<String>>), String> {
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return Err("내보내기 JSON 형식이 올바르지 않습니다".to_owned());
    }
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    loop {
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('}') => {
                chars.next();
                break;
            }
            None => return Err("내보내기 JSON이 닫히지 않았습니다".to_owned()),
            _ => {}
        }
        let key = parse_json_string_iter(&mut chars)
            .ok_or_else(|| "내보내기 JSON 키를 읽지 못했습니다".to_owned())?;
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            return Err("내보내기 JSON 콜론(:)이 빠졌습니다".to_owned());
        }
        skip_json_ws(&mut chars);
        match key.as_str() {
            "headers" => {
                headers = parse_json_string_array(&mut chars)?;
            }
            "rows" => {
                if chars.next() != Some('[') {
                    return Err("내보내기 rows가 배열이 아닙니다".to_owned());
                }
                loop {
                    skip_json_ws(&mut chars);
                    match chars.peek().copied() {
                        Some(']') => {
                            chars.next();
                            break;
                        }
                        None => return Err("내보내기 rows 배열이 닫히지 않았습니다".to_owned()),
                        _ => {}
                    }
                    rows.push(parse_json_string_array(&mut chars)?);
                    skip_json_ws(&mut chars);
                    match chars.peek().copied() {
                        Some(',') => {
                            chars.next();
                        }
                        Some(']') => {
                            chars.next();
                            break;
                        }
                        _ => return Err("내보내기 rows 배열 구분자가 잘못되었습니다".to_owned()),
                    }
                }
            }
            _ => {
                return Err(format!("내보내기 JSON에 알 수 없는 필드가 있습니다: {key}"));
            }
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') => {
                chars.next();
                break;
            }
            _ => return Err("내보내기 JSON 객체 구분자가 잘못되었습니다".to_owned()),
        }
    }
    Ok((headers, rows))
}

fn parse_json_string_array(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> std::result::Result<Vec<String>, String> {
    if chars.next() != Some('[') {
        return Err("내보내기 JSON 문자열 배열이 아닙니다".to_owned());
    }
    let mut out = Vec::new();
    loop {
        skip_json_ws(chars);
        match chars.peek().copied() {
            Some(']') => {
                chars.next();
                break;
            }
            None => return Err("내보내기 JSON 배열이 닫히지 않았습니다".to_owned()),
            Some('"') => {
                let val = parse_json_string_iter(chars)
                    .ok_or_else(|| "내보내기 JSON 문자열을 읽지 못했습니다".to_owned())?;
                out.push(val);
            }
            Some('n') => {
                // null 셀은 빈 문자열로 받는다.
                for expected in ['n', 'u', 'l', 'l'] {
                    if chars.next() != Some(expected) {
                        return Err("내보내기 JSON 값이 올바르지 않습니다".to_owned());
                    }
                }
                out.push(String::new());
            }
            _ => return Err("내보내기 JSON 셀 값이 문자열이 아닙니다".to_owned()),
        }
        skip_json_ws(chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some(']') => {
                chars.next();
                break;
            }
            _ => return Err("내보내기 JSON 배열 구분자가 잘못되었습니다".to_owned()),
        }
    }
    Ok(out)
}

/// 평탄한 JSON 객체에서 지정한 불리언 필드(`true` 또는 `"true"`)를 읽는다.
fn parse_json_bool_field(s: &str, target_key: &str) -> bool {
    let mut chars = s.chars().peekable();
    skip_json_ws(&mut chars);
    if chars.next() != Some('{') {
        return false;
    }
    loop {
        skip_json_ws(&mut chars);
        if matches!(chars.peek(), None | Some('}')) {
            break;
        }
        let Some(key) = parse_json_string_iter(&mut chars) else {
            break;
        };
        skip_json_ws(&mut chars);
        if chars.next() != Some(':') {
            break;
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some('"') => {
                let Some(val) = parse_json_string_iter(&mut chars) else {
                    break;
                };
                if key == target_key {
                    return val.eq_ignore_ascii_case("true") || val == "1";
                }
            }
            Some(_) => {
                let mut lit = String::new();
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '}' {
                        break;
                    }
                    lit.push(c);
                    chars.next();
                }
                if key == target_key {
                    return lit.trim().eq_ignore_ascii_case("true");
                }
            }
            None => break,
        }
        skip_json_ws(&mut chars);
        match chars.peek().copied() {
            Some(',') => {
                chars.next();
            }
            Some('}') | None => break,
            Some(_) => break,
        }
    }
    false
}

fn parse_json_string(s: &str) -> Option<String> {
    let mut chars = s.chars().peekable();
    parse_json_string_iter(&mut chars)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn sample_state() -> Arc<AppState> {
        sample_state_with_audit(None)
    }

    fn sample_state_with_audit(audit: Option<AuditLog>) -> Arc<AppState> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kaddr-core/tests/fixtures/sample");
        let db = AddressDb::load_dir(dir).expect("sample loads");
        db.build_index();
        let stats = db.stats();
        Arc::new(AppState {
            live: RwLock::new(LiveDb {
                db: Arc::new(db),
                stats,
                load_ms: 1,
                is_sample: true,
            }),
            dict: RwLock::new(UserDict::in_memory()),
            source_label: "sample".to_string(),
            cache_path: None,
            from_cache: false,
            allowed_host: "127.0.0.1".to_string(),
            updater: Mutex::new(UpdateManager::default()),
            heavy_in_use: Mutex::new(0),
            audit,
        })
    }

    #[test]
    fn db_cancel_stops_only_cancellable_builds() {
        let state = sample_state();
        let request = |method: &str, path: &str| Request {
            method: method.into(),
            path: path.into(),
            query: String::new(),
            body: Vec::new(),
        };
        // 교체·되돌리기처럼 취소할 수 없는 작업 중에는 거절한다.
        let flag = {
            let mut mgr = state.updater.lock().unwrap();
            mgr.phase = UpdatePhase::Running;
            mgr.cancellable = false;
            Arc::clone(&mgr.cancel)
        };
        assert_eq!(
            dispatch(&request("POST", "/api/db/cancel"), &state).status,
            409
        );
        assert!(!flag.load(Ordering::Relaxed));

        // 검증·빌드 중에는 취소 신호를 보내고, 상태에 취소 가능 여부를 알린다.
        state.updater.lock().unwrap().cancellable = true;
        let status = dispatch(&request("GET", "/api/db/status"), &state);
        assert!(String::from_utf8_lossy(&status.body).contains("\"cancellable\":true"));
        assert_eq!(
            dispatch(&request("POST", "/api/db/cancel"), &state).status,
            202
        );
        assert!(flag.load(Ordering::Relaxed));
    }

    #[test]
    fn audit_log_records_ids_only_for_batch_review_dict_and_export() {
        let dir = std::env::temp_dir().join(format!(
            "kaddr-ui-audit-{}-{}",
            std::process::id(),
            crate::audit::new_job_id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let log_path = dir.join(crate::audit::AUDIT_FILE);
        let state = sample_state_with_audit(Some(AuditLog::new(log_path.clone())));
        let post = |path: &str, query: &str, body: &str| {
            dispatch(
                &Request {
                    method: "POST".into(),
                    path: path.into(),
                    query: query.into(),
                    body: body.as_bytes().to_vec(),
                },
                &state,
            )
        };

        let batch = post(
            "/api/batch",
            "mode=lines",
            "가나다로 12
가상구 없는길 999
",
        );
        assert_eq!(batch.status, 200);
        let body = String::from_utf8(batch.body).unwrap();
        let job = body
            .split("\"job_id\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap()
            .to_owned();
        assert_eq!(job.len(), 16);

        let review = format!(
            r#"{{"event":"review","job":"{job}","src_row":"2","method":"candidate","before":"","after":"1199010100100020000000001","remembered":"0"}}"#
        );
        assert_eq!(post("/api/audit", "", &review).status, 200);
        let export = format!(
            r#"{{"event":"export","job":"{job}","format":"csv","rows":"2","manual_rows":"1"}}"#
        );
        assert_eq!(post("/api/audit", "", &export).status, 200);
        // 정해지지 않은 사건·방법·형식은 받지 않는다.
        assert_eq!(post("/api/audit", "", r#"{"event":"wipe"}"#).status, 400);
        assert_eq!(
            post(
                "/api/audit",
                "",
                r#"{"event":"review","src_row":"1","method":"rewrite"}"#
            )
            .status,
            400
        );
        assert_eq!(
            post("/api/audit", "", r#"{"event":"export","format":"pdf"}"#).status,
            400
        );
        assert_eq!(
            post(
                "/api/dict",
                "",
                r#"{"pattern":"가상구 본사","road_address":"가나다로 12"}"#
            )
            .status,
            200
        );

        let text = std::fs::read_to_string(&log_path).unwrap();
        let events: Vec<&str> = text
            .lines()
            .map(|l| {
                l.split("\"event\":\"")
                    .nth(1)
                    .unwrap()
                    .split('"')
                    .next()
                    .unwrap()
            })
            .collect();
        assert_eq!(events, ["batch", "review", "export", "dict_upsert"]);
        assert!(text.lines().next().unwrap().contains("\"rows\":2"));
        assert!(text.contains(&format!("\"job\":\"{job}\"")));
        assert!(text.contains("\"after_mgmt_no\":\"1199010100100020000000001\""));
        // 입력 주소·사전 패턴 같은 원문은 남기지 않는다.
        assert!(!text.contains("가나다로"));
        assert!(!text.contains("본사"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_keeps_every_customer_row_with_source_row_numbers() {
        let state = sample_state();
        let batch = |query: &str, body: &str| {
            let resp = dispatch(
                &Request {
                    method: "POST".into(),
                    path: "/api/batch".into(),
                    query: query.into(),
                    body: body.as_bytes().to_vec(),
                },
                &state,
            );
            assert_eq!(resp.status, 200);
            String::from_utf8(resp.body).unwrap()
        };

        // 주소 칸이 빈 고객 행도 `없음`으로 결과에 남고, 원본 행 번호가 붙는다.
        let csv = batch(
            "mode=csv&col=1&header=1",
            "고객,주소
C001,가나다로 15-3

C002,
C003,가나다로 15-3
",
        );
        assert!(csv.contains("\"total\":3"), "{csv}");
        assert!(csv.contains("\"empty_inputs\":1"), "{csv}");
        assert!(csv.contains("\"not_found\":1"), "{csv}");
        assert!(csv.contains("주소 칸이 비어 있습니다"), "{csv}");
        assert!(csv.contains("{\"src_row\":2,\"input\""), "{csv}");
        assert!(csv.contains("{\"src_row\":4,\"input\":\"\""), "{csv}");
        assert!(csv.contains("{\"src_row\":5,\"input\""), "{csv}");

        // 한 줄 한 주소 모드에서는 이전 파일의 열 번호가 넘어와도 첫 열을 읽는다.
        let lines = batch(
            "mode=lines&col=1",
            "가나다로 15-3
가나다로 15-3
",
        );
        assert!(lines.contains("\"total\":2"), "{lines}");
        assert!(lines.contains("\"confirmed\":2"), "{lines}");
        assert!(lines.contains("\"empty_inputs\":0"), "{lines}");
    }

    #[test]
    fn percent_decodes_korean_and_spaces() {
        assert_eq!(
            percent_decode("%EC%84%9C%EC%9A%B8+%EC%A2%85%EB%A1%9C%EA%B5%AC%20209"),
            "서울 종로구 209"
        );
        assert_eq!(
            query_param("foo=1&q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012", "q").as_deref(),
            Some("가나다로 12")
        );
    }

    #[test]
    fn csv_parser_keeps_commas_inside_quotes() {
        let csv = "id,address,memo\n1,\"서울특별시 가상구 가나다로 15-3, 101동\",메모\n2,\"가나다로 12\",ok\n";
        let rows = parse_csv_rows(csv).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][1], "서울특별시 가상구 가나다로 15-3, 101동");
        assert_eq!(rows[1][2], "메모");
        assert_eq!(guess_delim_mode(csv), DelimMode::Csv);
    }

    #[test]
    fn extracts_json_or_plain_search_query() {
        assert_eq!(
            extract_search_query(r#"{"query":"가나다로 15-3, 3층"}"#),
            "가나다로 15-3, 3층"
        );
        assert_eq!(extract_search_query("가나다로 12"), "가나다로 12");
    }

    #[test]
    fn api_endpoints_return_expected_json() {
        let state = sample_state();

        let root = dispatch(
            &Request {
                method: "GET".into(),
                path: "/".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(root.status, 200);
        assert!(String::from_utf8_lossy(&root.body).contains("kaddr"));

        let info = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/info".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(info.status, 200);
        let info_str = String::from_utf8(info.body).unwrap();
        assert!(info_str.contains("\"source\":\"sample\""), "{info_str}");
        assert!(info_str.contains("\"is_sample\":true"), "{info_str}");

        let search = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/search".into(),
                query: String::new(),
                body: r#"{"query":"가나다로 15-3, 101동 1203호"}"#.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(search.status, 200);
        let s_str = String::from_utf8(search.body).unwrap();
        assert!(s_str.contains("\"status_key\":\"confirmed\""), "{s_str}");
        assert!(s_str.contains("\"code\":\"road\""), "{s_str}");
        assert!(s_str.contains("\"detail\":\"101동 1203호\""), "{s_str}");
        assert!(s_str.contains("\"postal_code\":\"09902\""), "{s_str}");

        // CP949 업로드 바이트 ("가나다로 12\n") 자동 디코딩 및 일괄 처리
        let cp949 = b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n".to_vec();
        let batch = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines&threshold=0.95".into(),
                body: cp949,
            },
            &state,
        );
        assert_eq!(batch.status, 200);
        let b_str = String::from_utf8(batch.body).unwrap();
        assert!(b_str.contains("\"encoding\":\"CP949\""), "{b_str}");
        assert!(b_str.contains("\"total\":1"), "{b_str}");
        assert!(b_str.contains("\"confirmed\":1"), "{b_str}");

        // CSV 특정 열 선택 + 헤더 건너뛰기
        let csv_body = "상호,주소\n가상상점,\"서울특별시 가상구 가나다로 15-3, 3층\"\n"
            .as_bytes()
            .to_vec();
        let csv_batch = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=csv&col=1&header=1&threshold=0.99".into(),
                body: csv_body,
            },
            &state,
        );
        assert_eq!(csv_batch.status, 200);
        let c_str = String::from_utf8(csv_batch.body).unwrap();
        assert!(c_str.contains("\"total\":1"), "{c_str}");
        assert!(c_str.contains("\"confirmed\":1"), "{c_str}");
        assert!(c_str.contains("\"detail\":\"3층\""), "{c_str}");

        // 1층 미매칭 입력(`/api/search` 및 `/api/suggest`)에 2층 유연 추천 반환 확인
        // (`나가다러`는 음절 자리바꿈 + 모음 오타가 겹쳐 1층 엄격 조회는 `없음`을 반환한다)
        let nf_search = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/search".into(),
                query: String::new(),
                body: r#"{"query":"가상구 나가다러 12"}"#.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(nf_search.status, 200);
        let nf_str = String::from_utf8(nf_search.body).unwrap();
        assert!(nf_str.contains("\"status_key\":\"not_found\""), "{nf_str}");
        assert!(nf_str.contains("\"suggestions\":[{"), "{nf_str}");
        assert!(nf_str.contains("가나다로 12"), "{nf_str}");

        let sug_res = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/suggest".into(),
                query: "q=%EA%B0%80%EC%83%81%EA%B5%AC%20%EA%B0%80%EB%82%98%EB%8B%A4%2015-3".into(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(sug_res.status, 200);
        let sug_str = String::from_utf8(sug_res.body).unwrap();
        assert!(sug_str.contains("가나다로 15-3"), "{sug_str}");
    }

    #[test]
    fn live_tcp_http_round_trip() {
        let state = sample_state();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handle_connection(stream, &state).unwrap();
        });

        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(b"GET /api/search?q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut raw = String::new();
        client.read_to_string(&mut raw).unwrap();
        handle.join().unwrap();

        assert!(raw.starts_with("HTTP/1.1 200 OK\r\n"), "{raw}");
        assert!(raw.contains("\"status_key\":\"confirmed\""), "{raw}");
        assert!(raw.contains("서울특별시 가상구 가나다로 12"), "{raw}");
    }

    #[test]
    fn http_limits_host_validation_and_worker_panic_guard() {
        let send_raw = |payload: &[u8]| -> String {
            let state = sample_state();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_connection(stream, &state);
            });
            let mut client = TcpStream::connect(addr).unwrap();
            let _ = client.write_all(payload);
            let _ = client.shutdown(std::net::Shutdown::Write);
            let mut resp = String::new();
            let _ = client.read_to_string(&mut resp);
            handle.join().unwrap();
            resp
        };

        // 1. 줄바꿈 없이 32KB를 넘는 요청 줄 → 400 Bad Request
        let giant = vec![b'A'; MAX_HEADER_BYTES + 1024];
        let r_header = send_raw(&giant);
        assert!(
            r_header.starts_with("HTTP/1.1 400 Bad Request"),
            "{r_header}"
        );

        // 2. Content-Length가 업로드 상한을 넘으면 → 413 Payload Too Large
        let r_body = send_raw(
            b"POST /api/batch HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nContent-Length: 99999999\r\n\r\n",
        );
        assert!(
            r_body.starts_with("HTTP/1.1 413 Payload Too Large"),
            "{r_body}"
        );

        // 3. 외부 도메인 Host 헤더 (DNS 리바인딩) → 403 Forbidden
        let r_host = send_raw(b"GET /api/info HTTP/1.1\r\nHost: evil.example:7878\r\n\r\n");
        assert!(r_host.starts_with("HTTP/1.1 403 Forbidden"), "{r_host}");

        // 4. 허용된 로컬 Host 헤더 → 200 OK
        let r_ok = send_raw(b"GET /api/info HTTP/1.1\r\nHost: [::1]:7878\r\n\r\n");
        assert!(r_ok.starts_with("HTTP/1.1 200 OK"), "{r_ok}");

        // 5. 워커 패닉 가드가 패닉을 흡수하고 스레드를 살린다.
        assert!(!run_guarded(|| panic!("simulated worker panic")));
        assert!(run_guarded(|| {}));
    }

    /// 메모리 안에서 요청을 읽히는 가짜 소켓.
    struct FakeStream {
        input: io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for FakeStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn server_budgets_reject_busy_slow_oversized_and_overlong_requests() {
        // 1. 무거운 요청 슬롯이 다 차면 파일 작업은 503, 단건 조회는 그대로 된다.
        let state = sample_state();
        let batch_req = Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: "가나다로 12\n".as_bytes().to_vec(),
        };
        let a = state.try_heavy_slot().expect("slot 1");
        let b = state.try_heavy_slot().expect("slot 2");
        assert!(state.try_heavy_slot().is_none());
        let busy = dispatch(&batch_req, &state);
        assert_eq!(busy.status, 503);
        assert!(String::from_utf8_lossy(&busy.body).contains("다른 파일 작업"));
        let search = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/search".into(),
                query: "q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012".into(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(search.status, 200);
        drop(a);
        assert_eq!(dispatch(&batch_req, &state).status, 200);
        drop(b);
        assert_eq!(*state.heavy_in_use.lock().unwrap(), 0);

        // 2. 본문 상한은 경로별로 다르다: 파일 업로드는 32MB, 내보내기는 그보다 큰 본문을 받는다.
        let head = |path: &str, len: usize| {
            FakeStream {
            input: io::Cursor::new(
                format!(
                    "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nOrigin: http://127.0.0.1:7878\r\nContent-Length: {len}\r\n\r\n"
                )
                .into_bytes(),
            ),
            output: Vec::new(),
        }
        };
        let twenty_mb = 20 * 1024 * 1024;
        assert!(matches!(
            read_request(&mut head("/api/search", twenty_mb), "127.0.0.1"),
            Err(ReadError::TooLarge(MAX_BODY_BYTES))
        ));
        assert!(matches!(
            read_request(&mut head("/api/batch", MAX_UPLOAD_BYTES + 1), "127.0.0.1"),
            Err(ReadError::TooLarge(MAX_UPLOAD_BYTES))
        ));
        // 헤더는 통과하고 본문을 기다리다 끝난다(가짜 소켓에 본문이 없다).
        assert!(matches!(
            read_request(&mut head("/api/export/xlsx", twenty_mb), "127.0.0.1"),
            Err(ReadError::Io(_))
        ));
        assert!(matches!(
            read_request(
                &mut head("/api/export/xlsx", MAX_EXPORT_BODY_BYTES + 1),
                "127.0.0.1"
            ),
            Err(ReadError::TooLarge(MAX_EXPORT_BODY_BYTES))
        ));

        // 3. 요청 수신 총시간이 지나면 더 읽지 않고 시간 초과로 끝낸다.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = TcpStream::connect(addr).unwrap();
        let (mut server_side, _) = listener.accept().unwrap();
        let mut late = DeadlineStream {
            stream: &mut server_side,
            deadline: Instant::now(),
        };
        let err = late.read(&mut [0u8; 8]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        // 4. 대기열이 가득 차면 요청을 읽지 않고 503으로 돌려보낸다.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        let (server_side, _) = listener.accept().unwrap();
        reject_busy(server_side);
        let mut resp = String::new();
        let _ = client.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.1 503"), "{resp}");

        // 5. 셀 하나가 엑셀 셀 한도를 넘으면 위치와 함께 거절한다.
        let long_cell = format!(
            "id,address\n1,\"{}\"\n",
            "가".repeat(excel::MAX_CELL_CHARS + 1)
        );
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=csv&col=1&header=1".into(),
                body: long_cell.into_bytes(),
            },
            &state,
        );
        assert_eq!(resp.status, 400);
        let body = String::from_utf8(resp.body).unwrap();
        assert!(
            body.contains("CSV 2행") && body.contains("셀 길이"),
            "{body}"
        );

        // 6. 주소 칸이 검색 한도보다 길면 해석하지 않고 행을 `없음`으로 남긴다.
        let long_query = format!(
            "가나다로 12 {}\n",
            "가상구".repeat(kaddr_core::MAX_INPUT_CHARS)
        );
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines".into(),
                body: long_query.into_bytes(),
            },
            &state,
        );
        assert_eq!(resp.status, 200);
        let body = String::from_utf8(resp.body).unwrap();
        assert!(
            body.contains("\"not_found\":1") && body.contains("너무 깁니다"),
            "{body}"
        );
    }

    #[test]
    fn cross_site_write_requests_are_rejected() {
        // 같은 출처 판단: Origin이 Host와 같은 http 출처여야 하고, 다른 사이트 표시가 없어야 한다.
        let host = Some("127.0.0.1:7878");
        assert!(is_same_origin_request(host, None, None));
        assert!(is_same_origin_request(
            host,
            Some("http://127.0.0.1:7878"),
            None
        ));
        assert!(is_same_origin_request(
            Some("localhost:7878"),
            Some("http://LOCALHOST:7878"),
            Some("same-origin")
        ));
        assert!(!is_same_origin_request(
            host,
            Some("http://evil.example"),
            None
        ));
        assert!(!is_same_origin_request(
            host,
            Some("http://127.0.0.1:3000"),
            None
        ));
        assert!(!is_same_origin_request(
            host,
            Some("https://127.0.0.1:7878"),
            None
        ));
        assert!(!is_same_origin_request(host, Some("null"), None));
        assert!(!is_same_origin_request(
            None,
            Some("http://127.0.0.1:7878"),
            None
        ));
        assert!(!is_same_origin_request(host, None, Some("cross-site")));
        assert!(!is_same_origin_request(host, None, Some("same-site")));

        // 실제 TCP 요청: 다른 사이트에서 보낸 사전 등록은 403이고 사전이 바뀌지 않는다.
        let state = sample_state();
        let send = |payload: String| -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let state = Arc::clone(&state);
            let handle = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_connection(stream, &state);
            });
            let mut client = TcpStream::connect(addr).unwrap();
            let _ = client.write_all(payload.as_bytes());
            let _ = client.shutdown(std::net::Shutdown::Write);
            let mut resp = String::new();
            let _ = client.read_to_string(&mut resp);
            handle.join().unwrap();
            resp
        };
        let body = r#"{"pattern":"가상 거래처","road_address":"서울특별시 가상구 가나다로 15-3"}"#;
        let post = |extra: &str| {
            format!(
                "POST /api/dict HTTP/1.1
Host: 127.0.0.1:7878
Content-Type: text/plain
{extra}Content-Length: {}

{body}",
                body.len()
            )
        };

        let cross = send(post(
            "Origin: http://evil.example
",
        ));
        assert!(cross.starts_with("HTTP/1.1 403 Forbidden"), "{cross}");
        let fetch_meta = send(post(
            "Sec-Fetch-Site: cross-site
",
        ));
        assert!(
            fetch_meta.starts_with("HTTP/1.1 403 Forbidden"),
            "{fetch_meta}"
        );
        let cross_delete = send(
            "POST /api/dict/delete HTTP/1.1
Host: 127.0.0.1:7878
Origin: http://evil.example
Content-Length: 0

"
            .to_owned(),
        );
        assert!(
            cross_delete.starts_with("HTTP/1.1 403 Forbidden"),
            "{cross_delete}"
        );
        assert!(state.dict.read().unwrap().is_empty());

        // 읽기 전용 요청은 Origin과 관계없이 처리한다(응답은 브라우저가 다른 사이트에 넘기지 않는다).
        let read = send(
            "GET /api/info HTTP/1.1
Host: 127.0.0.1:7878
Origin: http://evil.example

"
            .to_owned(),
        );
        assert!(read.starts_with("HTTP/1.1 200 OK"), "{read}");

        // 화면(같은 출처)과 비브라우저 클라이언트의 등록은 그대로 된다.
        let same = send(post(
            "Origin: http://127.0.0.1:7878
Sec-Fetch-Site: same-origin
",
        ));
        assert!(same.starts_with("HTTP/1.1 200 OK"), "{same}");
        let cli = send(post(""));
        assert!(cli.starts_with("HTTP/1.1 200 OK"), "{cli}");
        assert_eq!(state.dict.read().unwrap().entries().len(), 1);
    }

    #[test]
    fn host_check_allows_ip_literals_but_not_domains_on_wildcard_bind() {
        // 루프백 바인딩: 로컬 이름·루프백 IP만 허용한다.
        assert!(is_allowed_host("localhost:7878", "127.0.0.1"));
        assert!(is_allowed_host("127.0.0.1:7878", "127.0.0.1"));
        assert!(is_allowed_host("[::1]:7878", "127.0.0.1"));
        assert!(!is_allowed_host("192.168.0.10:7878", "127.0.0.1"));
        assert!(!is_allowed_host("evil.example:7878", "127.0.0.1"));

        // 모든 인터페이스 바인딩: 다른 기기의 IP 리터럴은 허용하되 도메인 이름은 거부한다.
        for wildcard in ["0.0.0.0", "::", "[::]"] {
            assert!(is_allowed_host("192.168.0.10:7878", wildcard), "{wildcard}");
            assert!(is_allowed_host("[fe80::1]:7878", wildcard), "{wildcard}");
            assert!(is_allowed_host("localhost", wildcard), "{wildcard}");
            assert!(
                !is_allowed_host("evil.example:7878", wildcard),
                "{wildcard}"
            );
            assert!(
                !is_allowed_host("127.0.0.1.evil.example", wildcard),
                "{wildcard}"
            );
        }

        // 특정 주소 바인딩: 그 주소와 루프백만 허용한다.
        assert!(is_allowed_host("192.168.0.10:7878", "192.168.0.10"));
        assert!(!is_allowed_host("192.168.0.11:7878", "192.168.0.10"));
    }

    #[test]
    fn autocomplete_excel_decode_batch_duplicates_and_xlsx_export_work() {
        let state = sample_state();

        // 1. 실시간 자동완성 API
        let ac = dispatch(
            &Request {
                method: "GET".to_owned(),
                path: "/api/autocomplete".to_owned(),
                query: "q=%EA%B0%80%EB%82%98&limit=5".to_owned(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(ac.status, 200);
        let ac_str = String::from_utf8(ac.body).unwrap();
        assert!(ac_str.contains("가나다로"), "{ac_str}");

        // 2. 엑셀(.xlsx) 업로드 디코딩 + 일괄 정제(원본 열 보존 + 중복 주소 묶기)
        let headers = vec!["주문번호".to_owned(), "주소".to_owned()];
        let rows = vec![
            vec![
                "ORD-1".to_owned(),
                "서울특별시 가상구 가나다로 15-3, 3층".to_owned(),
            ],
            vec!["ORD-2".to_owned(), "서울 가상구 가상동 130 3층".to_owned()],
            vec!["ORD-3".to_owned(), "세종특별자치시 하늘대로 50".to_owned()],
        ];
        let xlsx_bytes = excel::write_xlsx_bytes("주문목록", &headers, &rows).unwrap();

        let dec = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/decode".to_owned(),
                query: String::new(),
                body: xlsx_bytes.clone(),
            },
            &state,
        );
        assert_eq!(dec.status, 200);
        let dec_str = String::from_utf8(dec.body).unwrap();
        assert!(dec_str.contains("\"mode\":\"xlsx\""), "{dec_str}");
        assert!(
            dec_str.contains("\"active_sheet\":\"주문목록\""),
            "{dec_str}"
        );

        let batch = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/batch".to_owned(),
                query: "col=1&header=1&threshold=0.95".to_owned(),
                body: xlsx_bytes,
            },
            &state,
        );
        assert_eq!(batch.status, 200);
        let b_str = String::from_utf8(batch.body).unwrap();
        assert!(b_str.contains("\"total\":3"), "{b_str}");
        assert!(b_str.contains("\"confirmed\":3"), "{b_str}");
        assert!(b_str.contains("\"duplicate_groups\":1"), "{b_str}");
        assert!(b_str.contains("\"duplicate_rows\":2"), "{b_str}");
        assert!(
            b_str.contains("\"orig_headers\":[\"주문번호\",\"주소\"]"),
            "{b_str}"
        );
        assert!(b_str.contains("\"orig\":[\"ORD-1\""), "{b_str}");

        // 3. 엑셀(.xlsx) 내보내기 왕복
        let tsv = "주문번호\t도로명주소\nORD-1\t서울특별시 가상구 가나다로 15-3, 3층 (가상동, 가상파크)\n";
        let exp = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/export/xlsx".to_owned(),
                query: "sheet=결과".to_owned(),
                body: tsv.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(exp.status, 200);
        assert!(excel::is_xlsx_bytes(&exp.body));
        let parsed = excel::read_xlsx_rows(&exp.body, None, 10).unwrap();
        assert_eq!(parsed.active_sheet, "결과");
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.rows[1][0], "ORD-1");

        // 4. 예제 엑셀(.xlsx) 다운로드
        let sample = dispatch(
            &Request {
                method: "GET".to_owned(),
                path: "/api/sample/xlsx".to_owned(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(sample.status, 200);
        assert!(excel::is_xlsx_bytes(&sample.body));
    }

    #[test]
    fn user_dict_api_and_equivalent_dong_duplicates_work() {
        let state = sample_state();

        // 1. 표준 도로명주소만 넣어도 DB에서 25자리 건물관리번호를 자동 연결해 기억한다.
        let add = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/dict".to_owned(),
                query: String::new(),
                body: r#"{"pattern":"우리회사 본사","road_address":"서울특별시 가상구 가나다로 15-3","note":"사내 약칭"}"#
                    .as_bytes()
                    .to_vec(),
            },
            &state,
        );
        assert_eq!(add.status, 200);
        let add_str = String::from_utf8(add.body).unwrap();
        assert!(add_str.contains("\"ok\":true"), "{add_str}");
        assert!(add_str.contains("\"count\":1"), "{add_str}");
        assert!(add_str.contains("\"in_db\":true"), "{add_str}");

        // 2. 단건 조회: 패턴 + 뒤쪽 3F 상세주소까지 내 사전 확정 + 3층으로 정규화
        let hit = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/search".to_owned(),
                query: String::new(),
                body: r#"{"query":"우리회사 본사 3F"}"#.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(hit.status, 200);
        let hit_str = String::from_utf8(hit.body).unwrap();
        assert!(hit_str.contains("\"code\":\"user_dict\""), "{hit_str}");
        assert!(hit_str.contains("\"from_dict\":true"), "{hit_str}");
        assert!(hit_str.contains("\"detail\":\"3층\""), "{hit_str}");
        assert!(hit_str.contains("\"postal_code\":\"09902\""), "{hit_str}");

        // 3. 일괄 정제: 내 사전 적중 + A동/가동 동일 세대 중복 묶기 확인
        let batch_body = "우리회사 본사 A동 1203호\n서울특별시 가상구 가나다로 15-3 가동 1203호\n"
            .as_bytes()
            .to_vec();
        let batch = dispatch(
            &Request {
                method: "POST".to_owned(),
                path: "/api/batch".to_owned(),
                query: "mode=lines&threshold=0.95".to_owned(),
                body: batch_body,
            },
            &state,
        );
        assert_eq!(batch.status, 200);
        let b_str = String::from_utf8(batch.body).unwrap();
        assert!(b_str.contains("\"dict_hits\":1"), "{b_str}");
        assert!(b_str.contains("\"duplicate_groups\":1"), "{b_str}");
        assert!(b_str.contains("\"duplicate_rows\":2"), "{b_str}");

        // 4. 목록 / TSV 내보내기 / 삭제
        let list = dispatch(
            &Request {
                method: "GET".to_owned(),
                path: "/api/dict".to_owned(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(list.status, 200);
        assert!(
            String::from_utf8(list.body)
                .unwrap()
                .contains("우리회사 본사")
        );

        let export = dispatch(
            &Request {
                method: "GET".to_owned(),
                path: "/api/dict/export".to_owned(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(export.status, 200);
        let tsv = String::from_utf8(export.body).unwrap();
        assert!(tsv.starts_with("pattern\tmgmt_no\troad_address"), "{tsv}");
        assert!(tsv.contains("우리회사 본사"), "{tsv}");

        let del = dispatch(
            &Request {
                method: "DELETE".to_owned(),
                path: "/api/dict".to_owned(),
                query: "pattern=%EC%9A%B0%EB%A6%AC%ED%9A%8C%EC%82%AC%20%EB%B3%B8%EC%82%AC"
                    .to_owned(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(del.status, 200);
        let del_str = String::from_utf8(del.body).unwrap();
        assert!(del_str.contains("\"removed\":true"), "{del_str}");
        assert!(del_str.contains("\"count\":0"), "{del_str}");
    }

    fn make_gui_month_fixtures(root: &Path) -> (PathBuf, PathBuf) {
        let prev = root.join("gui_prev");
        std::fs::create_dir_all(&prev).unwrap();
        let roads = "910001000001|은하로|Eunha-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n";
        std::fs::write(prev.join("road_code.txt"), roads).unwrap();
        std::fs::write(
            prev.join("address.txt"),
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100020000000001|910001000001|01|0|20|0|91002||||0\n",
        )
        .unwrap();
        std::fs::write(
            prev.join("jibun.txt"),
            "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
             9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n",
        )
        .unwrap();
        std::fs::write(
            prev.join("extra.txt"),
            "9100010100100010000000001|9100051000|별빛1동|91001||||구빌딩|0\n\
             9100010100100020000000001|9100051000|별빛1동|91002||||옛상가|0\n",
        )
        .unwrap();
        std::fs::write(
            prev.join("[자료건수]주소DB(2026년 10월 31일 기준).txt"),
            "2026년 10월 31일 기준 주소DB\n1.도로명코드\n전체분 : 1\n2. 주소\n전체분 : 2\n가상 : 2\n3. 지번\n전체분 : 2\n가상 : 2\n4. 부가정보\n전체분 : 2\n가상 : 2\n",
        )
        .unwrap();

        let next = root.join("gui_next");
        std::fs::create_dir_all(&next).unwrap();
        std::fs::write(next.join("road_code.txt"), roads).unwrap();
        std::fs::write(
            next.join("address.txt"),
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100030000000001|910001000001|01|0|30|0|91003||||0\n",
        )
        .unwrap();
        std::fs::write(
            next.join("jibun.txt"),
            "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
             9100010100100030000000001|1|9100010100|가상특별시|가상구|별빛동||0|30|0|1\n",
        )
        .unwrap();
        std::fs::write(
            next.join("extra.txt"),
            "9100010100100010000000001|9100051000|별빛1동|91001||||신빌딩|0\n\
             9100010100100030000000001|9100051000|별빛1동|91003||||별빛센터|0\n",
        )
        .unwrap();
        std::fs::write(
            next.join("[자료건수]주소DB(2026년 11월 30일 기준).txt"),
            "2026년 11월 30일 기준 주소DB\n1.도로명코드\n전체분 : 1\n2. 주소\n전체분 : 2\n가상 : 2\n3. 지번\n전체분 : 2\n가상 : 2\n4. 부가정보\n전체분 : 2\n가상 : 2\n",
        )
        .unwrap();
        (prev, next)
    }

    #[test]
    fn db_update_api_preview_apply_rollback_and_security_guards() {
        let root = std::env::temp_dir().join(format!(
            "kaddr-ui-update-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (prev_dir, next_dir) = make_gui_month_fixtures(&root);
        let cache_path = root.join("kaddr.idx");

        // 이전 달 캐시 v4 구축
        let staged =
            update::prepare_update(&prev_dir, &cache_path, None, None, false, |_, _| {}).unwrap();
        let (init_db, _) = staged.commit().unwrap();
        let stats = init_db.stats();

        let mut dict = UserDict::in_memory();
        dict.upsert(DictEntry {
            pattern: "가상구 옛상가".to_owned(),
            mgmt_no: "9100010100100020000000001".to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: "없어질 건물".to_owned(),
        })
        .unwrap();

        let state = Arc::new(AppState {
            live: RwLock::new(LiveDb {
                db: Arc::new(init_db),
                stats,
                load_ms: 1,
                is_sample: true,
            }),
            dict: RwLock::new(dict),
            source_label: "kaddr.idx".to_owned(),
            cache_path: Some(cache_path.clone()),
            from_cache: true,
            allowed_host: "127.0.0.1".to_owned(),
            updater: Mutex::new(UpdateManager::default()),
            heavy_in_use: Mutex::new(0),
            audit: None,
        });

        // 1. 존재하지 않는 폴더 및 파일 경로 거절 (400)
        let bad_dir = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/preview".into(),
                query: String::new(),
                body: r#"{"dir":"no_such_dir_xyz_999"}"#.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(bad_dir.status, 400);

        let mut body_file = Vec::new();
        let _ = body_file.write_all(b"{\"dir\":");
        let _ = write_json_str(&mut body_file, &cache_path.to_string_lossy());
        let _ = body_file.write_all(b"}");
        let not_a_dir = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/preview".into(),
                query: String::new(),
                body: body_file,
            },
            &state,
        );
        assert_eq!(not_a_dir.status, 400);

        // 2. CSRF 차단 확인: 외부 출처의 /api/db/preview·/api/db/apply·/api/db/rollback 모두 403
        for ep in ["/api/db/preview", "/api/db/apply", "/api/db/rollback"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let s_clone = Arc::clone(&state);
            let h = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_connection(stream, &s_clone);
            });
            let mut client = TcpStream::connect(addr).unwrap();
            let req = format!(
                "POST {ep} HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nOrigin: http://evil.example\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 2\r\n\r\n{{}}"
            );
            client.write_all(req.as_bytes()).unwrap();
            let _ = client.shutdown(std::net::Shutdown::Write);
            let mut raw = String::new();
            client.read_to_string(&mut raw).unwrap();
            h.join().unwrap();
            assert!(
                raw.starts_with("HTTP/1.1 403 Forbidden"),
                "{ep} must reject CSRF: {raw}"
            );
        }

        // 3. 동시 빌드 잠금 확인: Running 상태에서는 두 번째 요청을 409로 거절
        {
            let mut mgr = state.updater.lock().unwrap();
            mgr.phase = UpdatePhase::Running;
        }
        let mut next_body = Vec::new();
        let _ = next_body.write_all(b"{\"dir\":");
        let _ = write_json_str(&mut next_body, &next_dir.to_string_lossy());
        let _ = next_body.write_all(b",\"force\":false}");
        let busy = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/preview".into(),
                query: String::new(),
                body: next_body.clone(),
            },
            &state,
        );
        assert_eq!(busy.status, 409);
        {
            let mut mgr = state.updater.lock().unwrap();
            mgr.phase = UpdatePhase::Idle;
        }

        // 4. 미리 보기 시작 → 기존 DB 검색은 그대로 유지 → 완료 후 diff·사전 영향 확인
        let started = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/preview".into(),
                query: String::new(),
                body: next_body,
            },
            &state,
        );
        assert_eq!(started.status, 202);

        // 미리 보기 중에도 기존 DB 검색이 정상 동작해야 한다.
        let live_search = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/search".into(),
                query: "q=%EC%9D%80%ED%95%98%EB%A1%9C%2020".into(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(live_search.status, 200);
        assert!(
            String::from_utf8(live_search.body)
                .unwrap()
                .contains("\"status_key\":\"confirmed\"")
        );

        let mut status_json = String::new();
        for _ in 0..100 {
            let st = dispatch(
                &Request {
                    method: "GET".into(),
                    path: "/api/db/status".into(),
                    query: String::new(),
                    body: Vec::new(),
                },
                &state,
            );
            status_json = String::from_utf8(st.body).unwrap();
            if status_json.contains("\"phase\":\"ready\"") {
                break;
            }
            assert!(
                !status_json.contains("\"phase\":\"error\""),
                "unexpected error: {status_json}"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert!(status_json.contains("\"phase\":\"ready\""), "{status_json}");
        assert!(
            status_json.contains("\"new_base_date\":\"2026-11-30\""),
            "{status_json}"
        );
        assert!(status_json.contains("\"added\":1"), "{status_json}");
        assert!(status_json.contains("\"abolished\":1"), "{status_json}");
        assert!(status_json.contains("\"changed\":1"), "{status_json}");
        assert!(
            status_json.contains("\"missing_in_new\":1"),
            "{status_json}"
        );
        assert!(status_json.contains("가상구 옛상가"), "{status_json}");

        // 5. 교체 적용 → /api/info 기준일 갱신, 새 주소 검색 가능, 이전 백업 생성 확인
        let applied = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/apply".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(applied.status, 200);
        let info = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/info".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        let info_str = String::from_utf8(info.body).unwrap();
        assert!(
            info_str.contains("\"base_date\":\"2026-11-30\""),
            "{info_str}"
        );
        assert!(info_str.contains("\"has_backup\":true"), "{info_str}");
        assert!(
            info_str.contains("\"backup_base_date\":\"2026-10-31\""),
            "{info_str}"
        );

        let new_search = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/search".into(),
                query: "q=%EC%9D%80%ED%95%98%EB%A1%9C%2030".into(),
                body: Vec::new(),
            },
            &state,
        );
        assert!(
            String::from_utf8(new_search.body)
                .unwrap()
                .contains("\"status_key\":\"confirmed\"")
        );

        // 6. 한 번의 API 호출로 이전 DB(2026-10-31)로 되돌리기
        let rolled = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/db/rollback".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert_eq!(rolled.status, 200);
        let info_after = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/info".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        assert!(
            String::from_utf8(info_after.body)
                .unwrap()
                .contains("\"base_date\":\"2026-10-31\"")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 일괄 정제 결과의 행 하나에서 검사에 쓰는 값.
    #[derive(Debug)]
    struct BatchRow {
        src_row: usize,
        status: String,
        code: String,
        mgmt_no: String,
        from_dict: bool,
    }

    fn json_str_after(chunk: &str, key: &str) -> String {
        let pat = format!("\"{key}\":\"");
        chunk
            .find(&pat)
            .map(|at| {
                let rest = &chunk[at + pat.len()..];
                rest[..rest.find('"').unwrap_or(rest.len())].to_owned()
            })
            .unwrap_or_default()
    }

    fn parse_batch_rows(body: &str) -> Vec<BatchRow> {
        body.split("{\"src_row\":")
            .skip(1)
            .map(|chunk| {
                let digits: String = chunk.chars().take_while(char::is_ascii_digit).collect();
                BatchRow {
                    src_row: digits.parse().expect("src_row"),
                    status: json_str_after(chunk, "status"),
                    code: json_str_after(chunk, "code"),
                    mgmt_no: json_str_after(chunk, "mgmt_no"),
                    from_dict: chunk.contains("\"from_dict\":true"),
                }
            })
            .collect()
    }

    fn csv_field(text: &str) -> String {
        if text.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_owned()
        }
    }

    /// 실제 주소DB와 평가셋으로 파일 → 일괄 정제 → 사전 적용을 끝까지 돌려 본다.
    ///
    /// `KADDR_E2E_DB`(캐시 파일)와 `KADDR_E2E_SET`(kaddr-eval 테스트셋)을 주고
    /// `cargo test -p kaddr --release e2e_ -- --ignored --nocapture`로 실행한다.
    /// 행 수 보존, 원본 행 번호, 검색 결과 일치, 사전 적용·비적용을 확인하고 집계만 출력한다.
    #[test]
    #[ignore = "실제 주소DB와 평가셋이 필요하다"]
    fn e2e_batch_preserves_rows_and_matches_engine_on_real_data() {
        use crate::dict::DictEntry;
        let (Ok(db_path), Ok(set_path)) = (
            std::env::var("KADDR_E2E_DB"),
            std::env::var("KADDR_E2E_SET"),
        ) else {
            panic!("KADDR_E2E_DB와 KADDR_E2E_SET을 지정하세요");
        };
        let limit: usize = std::env::var("KADDR_E2E_LIMIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20_000);
        let db = AddressDb::load_cache(&db_path).expect("cache loads");
        let stats = db.stats();
        let state = Arc::new(AppState {
            live: RwLock::new(LiveDb {
                db: Arc::new(db),
                stats,
                load_ms: 0,
                is_sample: false,
            }),
            dict: RwLock::new(UserDict::in_memory()),
            source_label: "e2e".to_string(),
            cache_path: None,
            from_cache: true,
            allowed_host: "127.0.0.1".to_string(),
            updater: Mutex::new(UpdateManager::default()),
            heavy_in_use: Mutex::new(0),
            audit: None,
        });
        let text = std::fs::read_to_string(&set_path).expect("set");
        let inputs: Vec<&str> = text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with("kind\t"))
            .filter_map(|l| l.split('\t').nth(2))
            .take(limit)
            .collect();

        // 고객 파일 모양: 헤더, CRLF, 따옴표 안 쉼표, 주소 칸이 빈 행, 완전히 빈 줄.
        let mut csv = String::from("고객번호,주소,메모\r\n");
        let mut expected: Vec<(usize, Option<&str>)> = Vec::new();
        let mut line = 1usize;
        for (i, input) in inputs.iter().enumerate() {
            if i % 101 == 50 {
                csv.push_str("\r\n");
                line += 1;
            }
            line += 1;
            if i % 97 == 13 {
                csv.push_str(&format!("C{i},,주소 없음\r\n"));
                expected.push((line, None));
                line += 1;
            }
            csv.push_str(&format!("C{i},{},메모, \"쉼표\"\r\n", csv_field(input)));
            expected.push((line, Some(input)));
        }
        let run = |state: &Arc<AppState>, body: &[u8], query: &str| {
            let started = Instant::now();
            let resp = dispatch(
                &Request {
                    method: "POST".into(),
                    path: "/api/batch".into(),
                    query: query.into(),
                    body: body.to_vec(),
                },
                state,
            );
            assert_eq!(resp.status, 200);
            let body = String::from_utf8(resp.body).expect("utf-8");
            (body, started.elapsed().as_secs_f64())
        };
        let check = |label: &str, body: &str, dict_hits_expected: &[usize]| {
            let db = state.current_db();
            let rows = parse_batch_rows(body);
            assert!(body.contains("\"truncated\":false"), "{label}: 잘림");
            assert_eq!(rows.len(), expected.len(), "{label}: 행 수");
            let mut mismatched = 0usize;
            let mut dict_rows = Vec::new();
            for (row, (src_row, input)) in rows.iter().zip(&expected) {
                assert_eq!(row.src_row, *src_row, "{label}: 원본 행 번호");
                match input {
                    None => assert_eq!(row.status, "없음", "{label}: 빈 주소 행"),
                    Some(input) if row.from_dict => {
                        assert_eq!(row.code, "user_dict");
                        dict_rows.push(row.src_row);
                        let _ = input;
                    }
                    Some(input) => {
                        let direct = db.search(input);
                        let mgmt = direct.best().map(|e| e.mgmt_no()).unwrap_or_default();
                        if row.status != direct.status.label() || row.mgmt_no != mgmt {
                            mismatched += 1;
                        }
                    }
                }
            }
            assert_eq!(mismatched, 0, "{label}: 직접 검색과 다른 행");
            assert_eq!(dict_rows, dict_hits_expected, "{label}: 사전 적용 행");
            rows
        };

        let (body, secs) = run(&state, csv.as_bytes(), "mode=csv&col=1&header=1");
        let rows = check("CSV", &body, &[]);
        let empty = expected.iter().filter(|(_, i)| i.is_none()).count();
        assert!(
            body.contains(&format!("\"empty_inputs\":{empty}")),
            "빈 주소 수"
        );
        let count = |s: &str| rows.iter().filter(|r| r.status == s).count();
        eprintln!(
            "CSV {}행 ({secs:.2}초): 확정 {} / 모호 {} / 없음 {} (빈 주소 {empty})",
            rows.len(),
            count("확정"),
            count("모호"),
            count("없음")
        );

        // 같은 내용을 xlsx로 올려도 행 번호와 결과가 같아야 한다.
        let mut table: Vec<Vec<String>> = Vec::new();
        let mut xlsx_line = 1usize;
        for (src_row, input) in &expected {
            while xlsx_line + 1 < *src_row {
                table.push(vec![String::new(); 3]);
                xlsx_line += 1;
            }
            table.push(vec![
                format!("C{src_row}"),
                input.unwrap_or("").to_owned(),
                "메모".to_owned(),
            ]);
            xlsx_line += 1;
        }
        let headers = vec!["고객번호".to_owned(), "주소".to_owned(), "메모".to_owned()];
        let xlsx = excel::write_xlsx_bytes("고객", &headers, &table).expect("xlsx");
        let (xbody, xsecs) = run(&state, &xlsx, "col=1&header=1");
        check("XLSX", &xbody, &[]);
        eprintln!("XLSX {}행 ({xsecs:.2}초): CSV와 같음", expected.len());

        // 사전: DB와 이어진 항목은 그 행에만 적용되고, DB에 없는 주소를 가리키는 항목은 적용되지 않는다.
        let confirmed: Vec<(usize, &str, String)> = rows
            .iter()
            .zip(&expected)
            .filter(|(r, _)| r.status == "확정")
            .map(|(r, (_, i))| (r.src_row, i.unwrap_or(""), r.mgmt_no.clone()))
            .collect();
        let (hit_row, hit_input, hit_mgmt) = confirmed.first().cloned().expect("확정 행");
        let (_, miss_input, _) = confirmed.get(1).cloned().expect("확정 행 둘");
        {
            let mut dict = state.dict.write().unwrap();
            dict.upsert(DictEntry {
                pattern: hit_input.to_owned(),
                mgmt_no: hit_mgmt.clone(),
                road_address: String::new(),
                detail: String::new(),
                note: String::new(),
            })
            .unwrap();
            dict.upsert(DictEntry {
                pattern: miss_input.to_owned(),
                mgmt_no: "9999999999999999999999999".to_owned(),
                road_address: String::new(),
                detail: String::new(),
                note: String::new(),
            })
            .unwrap();
        }
        let same_input_rows: Vec<usize> = expected
            .iter()
            .filter(|(_, i)| *i == Some(hit_input))
            .map(|(r, _)| *r)
            .collect();
        assert!(same_input_rows.contains(&hit_row));
        let (dbody, _) = run(&state, csv.as_bytes(), "mode=csv&col=1&header=1");
        let drows = check("CSV+사전", &dbody, &same_input_rows);
        assert!(
            drows
                .iter()
                .filter(|r| r.from_dict)
                .all(|r| r.mgmt_no == hit_mgmt),
            "사전 적용 행의 관리번호"
        );
        eprintln!(
            "사전: 이어진 항목 1개 → {}행 적용, DB에 없는 항목 1개 → 적용 0행",
            same_input_rows.len()
        );
    }

    #[test]
    fn rejects_unclosed_csv_quote_and_column_limit_while_preserving_multiline_originals() {
        let state = sample_state();

        // 1. 닫히지 않은 CSV 따옴표는 시작 행 번호와 함께 400 오류를 낸다.
        let unclosed_csv = "고객번호,주소,메모\nC001,가나다로 12,정상\nC002,\"가나다로 15-3\nC003,가나다로 12,다음행\n";
        let err_parse = parse_csv_rows(unclosed_csv).unwrap_err();
        assert!(err_parse.contains("3행"), "{err_parse}");
        assert_eq!(guess_delim_mode(unclosed_csv), DelimMode::Csv);

        for ep in ["/api/decode", "/api/batch"] {
            let resp = dispatch(
                &Request {
                    method: "POST".into(),
                    path: ep.into(),
                    query: if ep == "/api/batch" {
                        "mode=csv&col=1&header=1".into()
                    } else {
                        String::new()
                    },
                    body: unclosed_csv.as_bytes().to_vec(),
                },
                &state,
            );
            assert_eq!(resp.status, 400, "{ep}");
            let body = String::from_utf8(resp.body).unwrap();
            assert!(body.contains("3행") && body.contains("따옴표"), "{body}");
        }

        // 2. CSV·TSV 열 한도(512열) 밖 칸이 모두 비어 있으면 값을 잃지 않으므로 그대로 읽는다.
        let trailing_csv = format!("가나다로 12{}\n", ",".repeat(excel::MAX_COLS + 20));
        let trailing_rows = parse_csv_rows(&trailing_csv).unwrap();
        assert_eq!(trailing_rows[0].len(), excel::MAX_COLS);
        assert_eq!(trailing_rows[0][0], "가나다로 12");
        let mut trailing_tsv: Vec<&str> = vec!["가나다로 12"];
        trailing_tsv.extend(std::iter::repeat_n("", excel::MAX_COLS + 20));
        assert!(fit_column_limit(&mut trailing_tsv));
        assert_eq!(trailing_tsv.len(), excel::MAX_COLS);

        // 한도 밖 칸에 값이 있으면 행 번호와 함께 400 오류를 낸다.
        let over_csv = format!("{}\n", vec!["x"; excel::MAX_COLS + 1].join(","));
        let over_csv_resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=csv&col=0".into(),
                body: over_csv.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(over_csv_resp.status, 400);
        let over_csv_body = String::from_utf8(over_csv_resp.body).unwrap();
        assert!(
            over_csv_body.contains("1행") && over_csv_body.contains("512"),
            "{over_csv_body}"
        );

        let over_tsv = format!("a\tb\n{}\n", vec!["x"; excel::MAX_COLS + 1].join("\t"));
        let over_tsv_resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/decode".into(),
                query: "mode=tsv".into(),
                body: over_tsv.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(over_tsv_resp.status, 400);
        let over_tsv_body = String::from_utf8(over_tsv_resp.body).unwrap();
        assert!(
            over_tsv_body.contains("2행") && over_tsv_body.contains("512"),
            "{over_tsv_body}"
        );

        // 3. 정상 셀 내부 줄바꿈(\n), 이스케이프 따옴표(""), 앞뒤 공백은 원본 그대로 보존된다.
        let valid_csv = " 고객번호 ,주소,메모\n\
            \" C001 \",\"  서울특별시 가상구\n가나다로 15-3, 3층  \",\"문 앞 \"\"안전\"\"\n배송\"\n\
            C002,가나다로 12,단일행\n";
        assert_eq!(guess_delim_mode(valid_csv), DelimMode::Csv);

        let batch = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=csv&col=1&header=1".into(),
                body: valid_csv.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(batch.status, 200);
        let b_str = String::from_utf8(batch.body).unwrap();
        assert!(b_str.contains("\"total\":2"), "{b_str}");
        assert!(b_str.contains("\"confirmed\":2"), "{b_str}");
        // 원본 헤더·원본 셀 앞뒤 공백·줄바꿈·따옴표 보존 및 물리 행 번호(2행·4행) 확인
        assert!(
            b_str.contains("\"orig_headers\":[\" 고객번호 \",\"주소\",\"메모\"]"),
            "{b_str}"
        );
        assert!(
            b_str.contains("\"orig\":[\" C001 \",\"  서울특별시 가상구\\n가나다로 15-3, 3층  \",\"문 앞 \\\"안전\\\"\\n배송\"]"),
            "{b_str}"
        );
        assert!(b_str.contains("{\"src_row\":2,"), "{b_str}");
        assert!(b_str.contains("{\"src_row\":5,"), "{b_str}");

        // 4. JSON 형식 /api/export/xlsx 왕복에서도 앞뒤 공백과 셀 내부 줄바꿈이 그대로 살아 남는다.
        let export_json =
            r#"{"headers":[" 고객번호 ","메모"],"rows":[[" C001 ","첫째줄\n둘째줄  "]]}"#;
        let exp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/export/xlsx".into(),
                query: "sheet=보존확인".into(),
                body: export_json.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(exp.status, 200);
        let round = excel::read_xlsx_rows(&exp.body, Some("보존확인"), 10).unwrap();
        assert_eq!(round.rows[0], vec![" 고객번호 ", "메모"]);
        assert_eq!(round.rows[1], vec![" C001 ", "첫째줄\n둘째줄  "]);
    }

    #[test]
    fn rejects_missing_xlsx_sheet_and_reports_corrupted_cp949_in_api() {
        let state = sample_state();

        // 1. 없는 시트 이름 요청 시 첫 시트로 대체하지 않고 있는 시트 목록과 함께 400 오류를 낸다.
        let headers = vec!["주문번호".to_owned(), "주소".to_owned()];
        let rows = vec![vec!["ORD-1".to_owned(), "가나다로 12".to_owned()]];
        let xlsx = excel::write_xlsx_bytes("고객_12월", &headers, &rows).unwrap();
        for ep in ["/api/decode", "/api/batch"] {
            let resp = dispatch(
                &Request {
                    method: "POST".into(),
                    path: ep.into(),
                    query: "sheet=%EC%97%86%EB%8A%94%EC%8B%9C%ED%8A%B8&col=1&header=1".into(),
                    body: xlsx.clone(),
                },
                &state,
            );
            assert_eq!(resp.status, 400, "{ep}");
            let body = String::from_utf8(resp.body).unwrap();
            assert!(
                body.contains("없는시트") && body.contains("고객_12월"),
                "{body}"
            );
        }

        // 2. 손상된 CP949 바이트:
        //    1행: 정상 CP949 "가나다로 12"
        //    2행: 0xFF 0xFE (UTF-8·CP949 모두 무효)
        let mut broken = Vec::new();
        broken.extend_from_slice(b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n");
        broken.extend_from_slice(b"\xff\xfe bad\n");

        // /api/decode는 미리보기와 함께 손상 행 수·첫 위치를 알린다.
        let dec = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/decode".into(),
                query: "mode=lines".into(),
                body: broken.clone(),
            },
            &state,
        );
        assert_eq!(dec.status, 200);
        let dec_str = String::from_utf8(dec.body).unwrap();
        assert!(dec_str.contains("\"encoding\":\"CP949\""), "{dec_str}");
        assert!(
            dec_str.contains("\"encoding_errors\":{\"count\":1,\"first_line\":2"),
            "{dec_str}"
        );

        // /api/batch는 기본으로 400 오류를 내고 손상 행 수·첫 위치를 알린다.
        let batch_strict = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines".into(),
                body: broken.clone(),
            },
            &state,
        );
        assert_eq!(batch_strict.status, 400);
        let strict_str = String::from_utf8(batch_strict.body).unwrap();
        assert!(
            strict_str.contains("1개 행") && strict_str.contains("2행"),
            "{strict_str}"
        );

        // allow_lossy=1이면 손상 행만 인코딩 오류 표시로 분리하고 정상 행은 계속 처리한다.
        let batch_lossy = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines&allow_lossy=1".into(),
                body: broken,
            },
            &state,
        );
        assert_eq!(batch_lossy.status, 200);
        let lossy_str = String::from_utf8(batch_lossy.body).unwrap();
        assert!(lossy_str.contains("\"confirmed\":1"), "{lossy_str}");
        assert!(
            lossy_str.contains("\"encoding_error_rows\":1"),
            "{lossy_str}"
        );
        assert!(lossy_str.contains("\"encoding_error\":true"), "{lossy_str}");
        assert!(lossy_str.contains("인코딩 손상 행 (2행"), "{lossy_str}");
    }

    #[test]
    fn separates_unparsed_delivery_points_and_matches_auto_and_manual_keys() {
        // 1. 미해석 상세(`별관 접수처` vs `본관 접수처`):
        //    정제 상세주소에 원문 꼬리를 보존하고, 같은 건물 그룹으로는 묶이되 같은 배송 지점으로는 묶지 않는다.
        let state = sample_state();
        let body = "서울특별시 가상구 가나다로 15-3 별관 접수처\n\
                    서울특별시 가상구 가나다로 15-3 본관 접수처\n\
                    서울특별시 가상구 가나다로 15-3 1층 별관 접수처\n\
                    서울특별시 가상구 가나다로 15-3 1층 본관 접수처\n";
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines".into(),
                body: body.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(resp.status, 200);
        let json = String::from_utf8(resp.body).unwrap();
        assert!(json.contains("\"detail\":\"별관 접수처\""), "{json}");
        assert!(json.contains("\"detail\":\"본관 접수처\""), "{json}");
        assert!(json.contains("\"detail\":\"1층 별관 접수처\""), "{json}");
        assert!(json.contains("\"detail\":\"1층 본관 접수처\""), "{json}");
        assert!(json.contains("\"building_groups\":1"), "{json}");
        assert!(json.contains("\"building_rows\":4"), "{json}");
        assert!(json.contains("\"duplicate_groups\":0"), "{json}");
        assert!(json.contains("\"duplicate_rows\":0"), "{json}");
        assert!(json.contains("\"delivery_needs_check\":4"), "{json}");

        // 같은 건물에 다른 주문이 없으면 미해석 상세가 있어도 확인 대상으로 세지 않는다.
        let single = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines".into(),
                body:
                    "서울특별시 가상구 가나다로 15-3 별관 접수처\n서울특별시 가상구 가나다로 12\n"
                        .as_bytes()
                        .to_vec(),
            },
            &state,
        );
        let single_json = String::from_utf8(single.body).unwrap();
        assert!(
            single_json.contains("\"delivery_state\":\"needs_check\""),
            "{single_json}"
        );
        assert!(
            single_json.contains("\"delivery_needs_check\":0"),
            "{single_json}"
        );
        assert!(
            json.contains("\"delivery_state\":\"needs_check\""),
            "{json}"
        );

        // 미해석 꼬리의 글자가 같으면(공백 차이만 있으면) 같은 배송 지점으로 묶고 확인 대상에서 뺀다.
        let same_text = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: "mode=lines".into(),
                body: "서울특별시 가상구 가나다로 15-3 1층 일부호
                       서울특별시 가상구 가나다로 15-3 1층 일부 호
                       서울특별시 가상구 가나다로 15-3 별관 접수처
                       서울특별시 가상구 가나다로 15-3 별관접수처
                       서울특별시 가상구 가나다로 15-3 본관 접수처
"
                .as_bytes()
                .to_vec(),
            },
            &state,
        );
        let same_json = String::from_utf8(same_text.body).unwrap();
        assert!(same_json.contains("\"building_rows\":5"), "{same_json}");
        assert!(same_json.contains("\"duplicate_groups\":2"), "{same_json}");
        assert!(same_json.contains("\"duplicate_rows\":4"), "{same_json}");
        // `본관 접수처`만 같은 글자가 없어 확인 대상으로 남는다.
        assert!(
            same_json.contains("\"delivery_needs_check\":1"),
            "{same_json}"
        );

        // 2. 자동 승인 행, 모호 수동 후보 선택 행, 2층 추천 채택 행이 모두 서버의 같은 키를 공유한다.
        let mut db = AddressDb::new();
        db.add_text(
            "119902000001|중앙로|Jungang-ro|01|서울특별시|Seoul|가상구|Gasang-gu|가상동|Gasang-dong|1|101|0||||\n\
             119903000001|중앙로|Jungang-ro|01|서울특별시|Seoul|누리구|Nuri-gu|누리동|Nuri-dong|1|101|0||||\n",
            "road_code.txt",
        )
        .unwrap();
        db.add_text(
            "1199020100100010000000001|119902000001|01|0|10|0|09801||||0\n\
             1199030100100010000000001|119903000001|01|0|10|0|09802||||0\n",
            "address.txt",
        )
        .unwrap();
        db.build_index();
        let stats = db.stats();
        let multi_state = Arc::new(AppState {
            live: RwLock::new(LiveDb {
                db: Arc::new(db),
                stats,
                load_ms: 1,
                is_sample: true,
            }),
            dict: RwLock::new(UserDict::in_memory()),
            source_label: "multi".to_owned(),
            cache_path: None,
            from_cache: false,
            allowed_host: "127.0.0.1".to_owned(),
            updater: Mutex::new(UpdateManager::default()),
            heavy_in_use: Mutex::new(0),
            audit: None,
        });

        let expected_bkey = "1199020100100010000000001";
        let expected_dkey = "1199020100100010000000001|h:101";

        // (a) 자동 승인(확정) 행
        let auto_resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/search".into(),
                query: String::new(),
                body: r#"{"query":"서울특별시 가상구 중앙로 10 101호"}"#.as_bytes().to_vec(),
            },
            &multi_state,
        );
        let auto_json = String::from_utf8(auto_resp.body).unwrap();
        assert!(
            auto_json.contains("\"status_key\":\"confirmed\""),
            "{auto_json}"
        );
        assert!(
            auto_json.contains(&format!("\"building_key\":\"{expected_bkey}\"")),
            "{auto_json}"
        );
        assert!(
            auto_json.contains(&format!("\"delivery_key\":\"{expected_dkey}\"")),
            "{auto_json}"
        );

        // (b) 모호 행의 후보 객체(수동 선택용)
        let amb_resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/search".into(),
                query: String::new(),
                body: r#"{"query":"중앙로 10 101호"}"#.as_bytes().to_vec(),
            },
            &multi_state,
        );
        let amb_json = String::from_utf8(amb_resp.body).unwrap();
        assert!(
            amb_json.contains("\"status_key\":\"ambiguous\""),
            "{amb_json}"
        );
        assert!(
            amb_json.contains(&format!(
                "\"building_key\":\"{expected_bkey}\",\"delivery_key\":\"{expected_dkey}\",\"delivery_state\":\"exact\""
            )),
            "{amb_json}"
        );

        // (c) 2층 유연 추천 객체(`/api/suggest`)
        let sug_resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/suggest".into(),
                query: "limit=5".into(),
                body: r#"{"query":"서울특별시 가상구 증앙로 10 101호"}"#.as_bytes().to_vec(),
            },
            &multi_state,
        );
        let sug_json = String::from_utf8(sug_resp.body).unwrap();
        assert!(
            sug_json.contains(&format!(
                "\"detail\":\"101호\",\"detail_other\":\"\",\"building_key\":\"{expected_bkey}\",\"delivery_key\":\"{expected_dkey}\",\"delivery_state\":\"exact\""
            )),
            "{sug_json}"
        );
    }
}
