//! 바로주소 명령줄 도구.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufWriter, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use barojuso_core::parse::{TextEncoding, decode_checked};
use barojuso_core::{
    AddressDb, DbDiff, MatchResult, RoadQuery, Status, Suggestion, check_dir, parse_building_number,
};
use clap::{Parser, Subcommand, ValueEnum};

mod audit;
mod dict;
mod excel;
mod history_file;
mod ui;
mod update;

#[derive(Parser)]
#[command(
    name = "baro",
    version,
    about = "인터넷 없이 동작하는 한국 도로명주소 엔진"
)]
struct Cli {
    /// 생략하면(실행 파일을 더블클릭한 경우 등) 저장해 둔 주소DB로 웹 GUI를 열고,
    /// 아직 없으면 브라우저에서 첫 설정 화면을 엽니다.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    /// 사람이 읽기 쉬운 여러 줄 출력
    Text,
    /// 탭 구분 표 출력 (헤더 포함)
    Tsv,
    /// 한 줄에 JSON 객체 하나 (JSON Lines)
    Jsonl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
enum InputEncoding {
    /// UTF-8(BOM 포함)을 먼저 시도하고, 아니면 CP949로 읽음
    #[default]
    Auto,
    /// UTF-8로 고정
    Utf8,
    /// CP949로 고정
    Cp949,
}

impl From<InputEncoding> for TextEncoding {
    fn from(v: InputEncoding) -> Self {
        match v {
            InputEncoding::Auto => TextEncoding::Auto,
            InputEncoding::Utf8 => TextEncoding::Utf8,
            InputEncoding::Cp949 => TextEncoding::Cp949,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// 주소DB 폴더 또는 캐시 파일을 읽고 테이블별 건수를 보여줍니다.
    Stats {
        /// 주소DB 파일(.txt)이 들어 있는 폴더 또는 캐시 파일
        db: PathBuf,
    },
    /// 주소DB 파일을 하나씩 읽으며 형식과 테이블 사이 연결을 검사합니다.
    ///
    /// 전체를 메모리에 올리지 않으므로 전국 데이터도 검사할 수 있습니다.
    Check {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
    },
    /// 주소DB 폴더를 적재·색인해 빠른 재실행용 바이너리 캐시(v4) 파일을 만듭니다.
    Build {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
        /// 생성할 캐시 파일 경로 (예: data/barojuso.idx)
        out: PathBuf,
        /// `[자료건수]` 파일이 없거나 형식을 읽지 못해도 경고만 내고 계속 진행합니다
        #[arg(long)]
        force: bool,
    },
    /// 새 월별 주소DB 폴더를 검증하고 영향 미리 보기를 확인한 뒤 안전하게 캐시를 교체합니다.
    Update {
        /// 새 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
        /// 교체할 대상 캐시 파일 경로 (예: data/barojuso.idx)
        cache: PathBuf,
        /// 교체하지 않고 자료건수 검증과 변경 영향 미리 보기만 출력합니다
        #[arg(long)]
        preview: bool,
        /// `[자료건수]` 파일이 없거나 형식을 읽지 못해도 경고만 내고 계속 진행합니다
        #[arg(long)]
        force: bool,
        /// 영향을 함께 점검할 로컬 사용자 사전 파일 (생략하면 사용자 데이터 폴더의 barojuso-dict.tsv 자동 확인)
        #[arg(long)]
        dict: Option<PathBuf>,
    },
    /// 직전에 보관한 백업 캐시(`<캐시>.prev`)를 검증한 뒤 한 번에 되돌립니다.
    Rollback {
        /// 되돌릴 캐시 파일 경로 (예: data/barojuso.idx)
        cache: PathBuf,
        /// 되돌릴 백업 세대 (1: 직전 백업 .prev, 2: 그 전 백업 .prev2)
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=2))]
        generation: u8,
    },
    /// 주소 문자열로 찾습니다. 약칭·옛 이름, 행정동, 붙여 쓰기, 지번, 건물명, 상세주소(동·층·호)를 읽습니다.
    ///
    /// 주소 인자와 `--input`이 모두 없으면 주소DB를 한 번만 읽고 대화형 또는 표준 입력으로 한 줄씩 처리합니다.
    Search {
        /// 주소DB 파일(.txt)이 들어 있는 폴더 또는 캐시 파일
        db: PathBuf,
        /// 찾을 주소 (예: "서울특별시 종로구 세종대로 209"). 생략하면 대화형/표준 입력으로 받습니다
        address: Vec<String>,
        /// 주소를 한 줄씩 읽을 입력 파일 (UTF-8·CP949 자동 판별)
        #[arg(short, long)]
        input: Option<PathBuf>,
        /// 결과를 저장할 출력 파일 (UTF-8)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// 출력 형식 (text, tsv, jsonl)
        #[arg(short, long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// 불러오기·색인 시간 등 진행 로그(stderr) 숨기기
        #[arg(short, long)]
        quiet: bool,
        /// 1층 엄격 조회가 `없음`일 때 2층 유연 추천 후보를 함께 보여줍니다
        #[arg(long)]
        suggest: bool,
        /// 내가 고친 주소·사내 약칭을 우선 적용할 로컬 사용자 사전 파일(TSV)
        #[arg(long)]
        dict: Option<PathBuf>,
        /// 입력 파일 인코딩 지정 (auto, utf8, cp949)
        #[arg(long, value_enum, default_value_t = InputEncoding::Auto)]
        encoding: InputEncoding,
        /// 인코딩 손상 행이 있어도 중단하지 않고 오류 사유를 표시한 채 계속 처리합니다
        #[arg(long)]
        allow_lossy: bool,
    },
    /// 도로명과 건물번호로 주소를 찾습니다.
    Lookup {
        /// 주소DB 파일(.txt)이 들어 있는 폴더 또는 캐시 파일
        db: PathBuf,
        /// 도로명 (예: 세종대로)
        #[arg(long)]
        road: String,
        /// 건물번호 (예: 209 또는 15-3)
        #[arg(long)]
        number: String,
        /// 시도명으로 좁히기 (예: 서울특별시)
        #[arg(long)]
        sido: Option<String>,
        /// 시군구명으로 좁히기 (예: 종로구)
        #[arg(long)]
        sigungu: Option<String>,
    },
    /// 로컬 웹 GUI와 경량 HTTP JSON API 서버를 실행합니다.
    Ui {
        /// 주소DB 파일(.txt)이 들어 있는 폴더 또는 캐시 파일
        db: PathBuf,
        /// 바인딩할 주소 (기본: 127.0.0.1)
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// 포트 번호 (0이면 빈 포트를 자동 선택)
        #[arg(short, long, default_value_t = 7878)]
        port: u16,
        /// 시작할 때 기본 브라우저를 자동으로 열지 않습니다
        #[arg(long)]
        no_open: bool,
        /// 로컬 사용자 사전 파일 경로 (생략하면 사용자 데이터 폴더의 barojuso-dict.tsv 사용. Windows는 %LOCALAPPDATA%\barojuso)
        #[arg(long)]
        dict: Option<PathBuf>,
        /// 감사 기록(JSONL) 파일 경로 (생략하면 사용자 데이터 폴더의 barojuso-audit.jsonl)
        #[arg(long, conflicts_with = "no_audit_log")]
        audit_log: Option<PathBuf>,
        /// 감사 기록을 남기지 않습니다
        #[arg(long)]
        no_audit_log: bool,
    },
}

fn main() -> Result<()> {
    let Some(command) = Cli::parse().command else {
        start_app();
    };
    match command {
        Command::Stats { db } => stats(db),
        Command::Check { db } => check(db),
        Command::Build { db, out, force } => build_cache(db, out, force),
        Command::Update {
            db,
            cache,
            preview,
            force,
            dict,
        } => update_cache(db, cache, preview, force, dict),
        Command::Rollback { cache, generation } => rollback_cmd(cache, generation),
        Command::Search {
            db,
            address,
            input,
            output,
            format,
            quiet,
            suggest,
            dict,
            encoding,
            allow_lossy,
        } => search(
            db,
            &address.join(" "),
            input,
            output,
            format,
            quiet,
            suggest,
            dict,
            encoding,
            allow_lossy,
        ),
        Command::Lookup {
            db,
            road,
            number,
            sido,
            sigungu,
        } => lookup(db, &road, &number, sido.as_deref(), sigungu.as_deref()),
        Command::Ui {
            db,
            host,
            port,
            no_open,
            dict,
            audit_log,
            no_audit_log,
        } => run_ui(
            db,
            host,
            port,
            !no_open,
            dict,
            (!no_audit_log).then_some(audit_log),
        ),
    }
}

fn run_ui(
    db_path: PathBuf,
    host: String,
    port: u16,
    open_browser: bool,
    dict_path: Option<PathBuf>,
    audit_path: Option<Option<PathBuf>>,
) -> Result<()> {
    let started = Instant::now();
    let (db, from_cache) = load(&db_path, false)?;
    if !from_cache {
        let idx_started = Instant::now();
        db.build_index();
        eprintln!("색인: {:.2}초", idx_started.elapsed().as_secs_f64());
    }
    let cache_path = from_cache.then(|| db_path.clone());
    launch_ui(
        db,
        &db_path,
        cache_path,
        UiLaunch {
            host,
            port,
            open_browser,
            dict_path,
            audit_path,
            started,
        },
    )
}

/// 웹 GUI 실행 옵션 중 주소DB와 상관없는 것.
struct UiLaunch {
    host: String,
    port: u16,
    open_browser: bool,
    dict_path: Option<PathBuf>,
    audit_path: Option<Option<PathBuf>>,
    started: Instant,
}

/// 불러온 주소DB(첫 설정 화면이면 빈 DB)로 사전·작업 기록을 준비하고 웹 GUI 서버를 띄운다.
fn launch_ui(
    db: AddressDb,
    db_path: &Path,
    cache_path: Option<PathBuf>,
    opts: UiLaunch,
) -> Result<()> {
    let resolved_dict = opts.dict_path.unwrap_or_else(|| default_dict_path(db_path));
    // 감사 기록은 따로 정하지 않으면 사용자 데이터 폴더(없으면 사전 파일 옆)에 둔다.
    let audit_log = opts.audit_path.map(|explicit| {
        let path = explicit.unwrap_or_else(|| {
            dict::app_data_dir()
                .or_else(|| resolved_dict.parent().map(Path::to_path_buf))
                .unwrap_or_default()
                .join(audit::AUDIT_FILE)
        });
        audit::AuditLog::new(path)
    });
    let user_dict = dict::UserDict::load(resolved_dict)?;
    let has_data = db.stats().road_addresses > 0;
    if has_data {
        if let Some(warning) = dict::inactive_warning(&db, &user_dict) {
            eprintln!("{warning}");
        }
    }
    let load_ms = opts.started.elapsed().as_millis() as u64;
    let source_label = db_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| db_path.display().to_string());
    let from_cache = has_data && cache_path.is_some();
    ui::serve(
        db,
        user_dict,
        ui::UiConfig {
            host: opts.host,
            port: opts.port,
            open_browser: opts.open_browser,
            source_label,
            cache_path,
            from_cache,
            load_ms,
            audit_log,
        },
    )
}

/// `baro ui`의 기본 포트.
const DEFAULT_UI_PORT: u16 = 7878;

/// 인자 없이 실행했을 때(실행 파일을 더블클릭한 경우 등)의 진입점.
///
/// 저장해 둔 주소DB 캐시가 있으면 바로 웹 GUI를 열고, 없으면 빈 DB로 서버를 띄워 브라우저에서
/// 주소DB 폴더를 고르는 첫 설정 화면을 보여 준다. 실패하면 창이 바로 닫히지 않도록 Enter를 기다린다.
fn start_app() -> ! {
    match start_app_inner() {
        Ok(()) => std::process::exit(0),
        Err(err) => {
            eprintln!("오류: {err:#}");
            if io::stdin().is_terminal() {
                eprintln!("Enter 키를 누르면 창을 닫습니다.");
                let mut line = String::new();
                let _ = io::stdin().read_line(&mut line);
            }
            std::process::exit(1);
        }
    }
}

fn start_app_inner() -> Result<()> {
    let started = Instant::now();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let cache = app_cache_path(exe_dir.as_deref(), dict::app_data_dir().as_deref())
        .context("주소DB 캐시를 둘 사용자 데이터 폴더를 찾지 못했습니다. `baro ui <캐시 파일>`로 직접 실행해 주세요")?;

    let mut port = DEFAULT_UI_PORT;
    match probe_port(port) {
        PortState::Free => {}
        PortState::Ours => {
            let url = format!("http://127.0.0.1:{port}");
            eprintln!("바로주소가 이미 실행 중입니다. 브라우저에서 엽니다: {url}");
            if std::env::var_os("BAROJUSO_NO_OPEN").is_none() {
                ui::open_in_browser(&url);
            }
            return Ok(());
        }
        PortState::Other => port = 0,
    }

    eprintln!("바로주소 {} 시작", env!("CARGO_PKG_VERSION"));
    eprintln!("이 창을 닫으면 바로주소가 종료됩니다.");
    let opts = UiLaunch {
        host: "127.0.0.1".to_owned(),
        port,
        // 자동 시험처럼 브라우저를 띄우지 않을 때는 BAROJUSO_NO_OPEN=1을 준다.
        open_browser: std::env::var_os("BAROJUSO_NO_OPEN").is_none(),
        dict_path: None,
        audit_path: Some(None),
        started,
    };
    if cache.is_file() {
        let mut db = AddressDb::load_cache(&cache)
            .with_context(|| format!("캐시 파일을 읽지 못했습니다: {}", cache.display()))?;
        history_file::attach(&mut db, &cache);
        eprintln!("주소DB: {}", cache.display());
        return launch_ui(db, &cache, Some(cache.clone()), opts);
    }
    if let Some(parent) = cache.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    eprintln!(
        "아직 준비된 주소DB가 없습니다. 브라우저 화면에서 주소DB 폴더를 골라 주세요 (저장 위치: {})",
        cache.display()
    );
    let db = AddressDb::new();
    db.build_index();
    launch_ui(db, &cache, Some(cache.clone()), opts)
}

/// 캐시 파일 이름. 실행 파일 옆이나 사용자 데이터 폴더에 둔다.
const APP_CACHE_FILE: &str = "barojuso.idx";

/// 인자 없이 실행할 때 쓸 캐시 경로.
///
/// 실행 파일 옆에 [`APP_CACHE_FILE`]이 있으면 그것을 쓰고(이동식 사용), 아니면 사용자 데이터 폴더의 것을 쓴다.
fn app_cache_path(exe_dir: Option<&Path>, data_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = exe_dir {
        // 예전 이름(`kaddr.idx`)으로 실행 파일 옆에 둔 캐시도 그대로 쓴다.
        for name in [APP_CACHE_FILE, "kaddr.idx"] {
            let beside = dir.join(name);
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    data_dir.map(|d| d.join(APP_CACHE_FILE))
}

#[derive(Debug, PartialEq, Eq)]
enum PortState {
    /// 비어 있음
    Free,
    /// 다른 바로주소가 이미 쓰는 중
    Ours,
    /// 다른 프로그램이 쓰는 중
    Other,
}

/// 로컬 포트를 누가 쓰고 있는지 확인한다. 이미 바로주소가 떠 있으면 새로 띄우지 않고 그 화면을 연다.
fn probe_port(port: u16) -> PortState {
    if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
        return PortState::Free;
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = std::time::Duration::from_secs(2);
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, timeout) else {
        return PortState::Other;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request =
        format!("GET /api/info HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return PortState::Other;
    }
    let mut body = Vec::new();
    let _ = stream.take(256 * 1024).read_to_end(&mut body);
    if is_app_info_response(&body) {
        PortState::Ours
    } else {
        PortState::Other
    }
}

/// `/api/info` 응답이 바로주소 서버의 것인지.
fn is_app_info_response(body: &[u8]) -> bool {
    body.starts_with(b"HTTP/1.1 200")
        && body
            .windows(APP_MARKER.len())
            .any(|w| w == APP_MARKER.as_bytes())
}

/// `/api/info` 응답에 들어 있는 바로주소 표식.
const APP_MARKER: &str = "\"app\":\"barojuso\"";

/// `--dict`를 주지 않았을 때의 사전 경로(사용자 데이터 폴더). 안내문이 있으면 표준 오류로 알린다.
fn default_dict_path(db_path: &Path) -> PathBuf {
    let (path, note) = dict::resolve_default_path(db_path);
    if let Some(note) = note {
        eprintln!("{note}");
    }
    path
}

fn load(path: &Path, quiet: bool) -> Result<(AddressDb, bool)> {
    let started = Instant::now();
    if path.is_file() {
        let mut db = AddressDb::load_cache(path)
            .with_context(|| format!("캐시 파일을 읽지 못했습니다: {}", path.display()))?;
        history_file::attach(&mut db, path);
        if !quiet {
            eprintln!("캐시 불러오기: {:.2}초", started.elapsed().as_secs_f64());
        }
        return Ok((db, true));
    }
    let (db, report) = AddressDb::load_dir_with_report(path)
        .with_context(|| format!("주소DB를 읽지 못했습니다: {}", path.display()))?;
    if !quiet {
        eprintln!("불러오기: {:.2}초", started.elapsed().as_secs_f64());
        for skipped in &report.skipped {
            eprintln!("건너뜀 (주소DB 형식 아님): {}", skipped.display());
        }
    }
    Ok((db, false))
}

fn build_cache(dir: PathBuf, out: PathBuf, force: bool) -> Result<()> {
    let existing_db = if out.is_file() {
        match AddressDb::load_cache(&out) {
            Ok(db) => Some(db),
            Err(err) => {
                eprintln!("참고: 기존 캐시를 읽지 못해 기준일·영향 비교를 생략합니다: {err}");
                None
            }
        }
    } else {
        None
    };

    let staged = update::prepare_update(
        &dir,
        &out,
        existing_db.as_ref(),
        None,
        force,
        |step, pct| eprintln!("[{pct:>3}%] {step}"),
    )?;

    for w in &staged.warnings {
        eprintln!("{w}");
    }
    if let Some(ver) = &staged.verification {
        eprintln!(
            "자료건수 검증 통과: {}개 항목 모두 일치 (기준일 {})",
            ver.items.len(),
            staged.meta.base_date_label()
        );
    }

    let meta = staged.meta.clone();
    let file_size = staged.file_size;
    let load_secs = staged.load_secs;
    let index_secs = staged.index_secs;
    let save_secs = staged.save_secs;
    let verify_secs = staged.verify_secs;

    let (_db, backup) = staged.commit()?;
    eprintln!(
        "완료: 적재 {load_secs:.2}초 · 색인 {index_secs:.2}초 · 저장 {save_secs:.2}초 · 검증 {verify_secs:.2}초"
    );
    eprintln!(
        "캐시 v{} ({:.1}MB, 기준일 {}) → {}",
        meta.cache_version,
        file_size as f64 / (1024.0 * 1024.0),
        meta.base_date_label(),
        out.display()
    );
    if let Some(bp) = backup {
        eprintln!("이전 캐시 백업: {}", bp.display());
    }
    Ok(())
}

fn update_cache(
    dir: PathBuf,
    cache: PathBuf,
    preview_only: bool,
    force: bool,
    dict_path: Option<PathBuf>,
) -> Result<()> {
    let current_db = if cache.is_file() {
        let (db, _) = load(&cache, false)?;
        Some(db)
    } else {
        eprintln!(
            "참고: 기존 캐시 파일이 없어 새로 생성합니다 ({})",
            cache.display()
        );
        None
    };

    let resolved_dict = match dict_path {
        Some(p) => Some(dict::UserDict::load(p)?),
        None => {
            let default_p = default_dict_path(&cache);
            if default_p.is_file() {
                Some(dict::UserDict::load(default_p)?)
            } else {
                None
            }
        }
    };

    let staged = update::prepare_update(
        &dir,
        &cache,
        current_db.as_ref(),
        resolved_dict.as_ref(),
        force,
        |step, pct| eprintln!("[{pct:>3}%] {step}"),
    )?;

    print_update_preview(&staged);

    if preview_only {
        println!();
        println!("미리 보기 모드(--preview)이므로 캐시 파일을 교체하지 않았습니다.");
        drop(staged);
        return Ok(());
    }

    let meta = staged.meta.clone();
    let file_size = staged.file_size;
    let (_new_db, backup) = staged.commit()?;
    println!();
    println!(
        "교체 완료: {} (캐시 v{}, {:.1}MB, 기준일 {})",
        cache.display(),
        meta.cache_version,
        file_size as f64 / (1024.0 * 1024.0),
        meta.base_date_label()
    );
    if let Some(bp) = backup {
        println!("이전 캐시 백업: {}", bp.display());
        println!("되돌리기 명령: baro rollback {}", cache.display());
    }
    Ok(())
}

fn rollback_cmd(cache: PathBuf, generation: u8) -> Result<()> {
    let (restored, backup_path) = update::rollback_cache_generation(&cache, generation)?;
    let s = restored.stats();
    println!(
        "되돌리기 완료: {} (기준일 {}, 캐시 v{})",
        cache.display(),
        restored.meta().base_date_label(),
        restored.meta().cache_version
    );
    println!(
        "복원 건수: 도로명코드 {} / 도로명주소 {} / 지번 {} / 부가정보 {}",
        s.road_codes, s.road_addresses, s.jibuns, s.extra_infos
    );
    println!("직전 캐시 보관 위치: {}", backup_path.display());
    Ok(())
}

fn print_update_preview(staged: &update::StagedUpdate) {
    println!("=== 갱신 검증 및 영향 미리 보기 ===");
    println!(
        "새 캐시     v{} ({:.1}MB, 기준일 {})",
        staged.meta.cache_version,
        staged.file_size as f64 / (1024.0 * 1024.0),
        staged.meta.base_date_label()
    );
    if let Some(ts) = staged.meta.built_at {
        println!("빌드 시각   {}", update::format_unix_utc(ts));
    }
    if let Some(sum) = staged.meta.body_checksum {
        println!("본문 체크섬 {sum:016x} (XXH64)");
    }
    if let Some(ver) = &staged.verification {
        println!("자료건수    {}개 항목 모두 일치", ver.items.len());
    } else {
        println!("자료건수    검증 생략 (--force)");
    }
    for w in &staged.warnings {
        println!("{w}");
    }

    if let Some(diff) = &staged.diff {
        print_db_diff(diff);
    }
    if !staged.address_changes.is_empty() {
        println!();
        println!(
            "옛 도로명주소 기억  {}곳 (도로명주소가 바뀌거나 없어진 건물. 교체하면 기록 파일에 더합니다)",
            staged.address_changes.len()
        );
    }
    if let Some(impact) = &staged.dict_impact {
        print_dict_impact(impact);
    }
}

fn print_db_diff(diff: &DbDiff) {
    println!();
    println!(
        "건물 변경 요약 ({} → {})",
        diff.old_base_date.as_deref().unwrap_or("알 수 없음"),
        diff.new_base_date.as_deref().unwrap_or("알 수 없음")
    );
    println!("  이전 유효 건물  {:>10}", diff.old_total);
    println!("  새 유효 건물    {:>10}", diff.new_total);
    println!("  추가            {:>10}", diff.added);
    println!("  폐지            {:>10}", diff.abolished);
    println!("  변경            {:>10}", diff.changed);
    println!("  변동 없음       {:>10}", diff.unchanged);

    if !diff.by_sido.is_empty() {
        println!();
        println!("시도별 요약");
        println!(
            "  {:<14} {:>10} {:>10} {:>8} {:>8} {:>8}",
            "시도", "이전", "새 DB", "추가", "폐지", "변경"
        );
        for s in &diff.by_sido {
            println!(
                "  {:<14} {:>10} {:>10} {:>8} {:>8} {:>8}",
                s.sido, s.old_total, s.new_total, s.added, s.abolished, s.changed
            );
        }
    }
}

fn print_dict_impact(impact: &dict::DictImpact) {
    println!();
    println!(
        "사용자 사전 영향 (전체 {}건: 유지 {}, 폐지 {}, DB에 없음 {}, 새로 끊김 {})",
        impact.total_entries,
        impact.active_in_new,
        impact.abolished_in_new,
        impact.missing_in_new,
        impact.newly_broken
    );
    if impact.broken.is_empty() {
        println!("  새 DB에서 폐지·미수록이 되는 사전 항목이 없습니다.");
    } else {
        for item in &impact.broken {
            let state_kr = if item.new_state == "abolished" {
                "폐지"
            } else {
                "미수록"
            };
            let prev_note = if item.old_state == "active" {
                " (이전 유효)"
            } else {
                ""
            };
            let mgmt = if item.mgmt_no.is_empty() {
                "-"
            } else {
                &item.mgmt_no
            };
            if item.road_address.is_empty() {
                println!(
                    "  - [{}]{} \"{}\" (관리번호 {})",
                    state_kr, prev_note, item.pattern, mgmt
                );
            } else {
                println!(
                    "  - [{}]{} \"{}\" (관리번호 {}, 저장주소 {})",
                    state_kr, prev_note, item.pattern, mgmt, item.road_address
                );
            }
        }
    }
}

fn check(dir: PathBuf) -> Result<()> {
    let started = Instant::now();
    let r = check_dir(&dir)
        .with_context(|| format!("주소DB를 검사하지 못했습니다: {}", dir.display()))?;

    println!("파일");
    for (path, kind, rows) in &r.files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        println!("  {:<8} {rows:>10}  {name}", kind.name());
    }
    for path in &r.skipped {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        println!("  {:<8} {:>10}  {name}", "건너뜀", "-");
    }

    println!();
    println!("건수");
    println!("  도로명코드  {:>10}", r.road_codes);
    println!("  도로명주소  {:>10}", r.road_addresses);
    println!(
        "  지번        {:>10}  (대표지번 {})",
        r.jibuns, r.representative_jibuns
    );
    println!("  부가정보    {:>10}", r.extra_infos);

    println!();
    println!("시도별 도로명주소");
    for (sido, count) in &r.addresses_by_sido {
        if *count > 0 {
            println!("  {sido:<12} {count:>10}");
        }
    }

    println!();
    let lengths: Vec<String> = r
        .mgmt_no_lengths
        .iter()
        .map(|(len, count)| format!("{len}자리 {count}건"))
        .collect();
    println!("관리번호 길이: {}", lengths.join(", "));

    let problems = r.problems();
    if problems.is_empty() {
        println!("문제 없음");
    } else {
        println!("확인할 점");
        for problem in problems {
            println!("  {problem}");
        }
    }
    eprintln!("검사: {:.2}초", started.elapsed().as_secs_f64());
    Ok(())
}

fn stats(path: PathBuf) -> Result<()> {
    let (db, from_cache) = load(&path, false)?;
    let s = db.stats();
    let meta = db.meta();
    if from_cache {
        println!("캐시 버전   v{}", meta.cache_version);
    }
    println!("기준일      {}", meta.base_date_label());
    if let Some(ts) = meta.built_at {
        println!("빌드 시각   {}", update::format_unix_utc(ts));
    }
    if let Some(sum) = meta.body_checksum {
        println!("본문 체크섬 {sum:016x} (XXH64)");
    }
    println!("도로명코드  {:>10}", s.road_codes);
    println!("도로명주소  {:>10}", s.road_addresses);
    println!("지번        {:>10}", s.jibuns);
    println!("부가정보    {:>10}", s.extra_infos);
    if s.orphan_addresses > 0 {
        println!("도로명코드 짝이 없는 주소 {:>10}", s.orphan_addresses);
    }
    Ok(())
}

fn parse_number(number: &str) -> Result<(u32, u32)> {
    match parse_building_number(number.trim()) {
        Some(parsed) => Ok(parsed),
        None => bail!("건물번호는 '209'나 '15-3'처럼 입력해 주세요: {number:?}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn search(
    db_path: PathBuf,
    address: &str,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    format: OutputFormat,
    quiet: bool,
    with_suggest: bool,
    dict_path: Option<PathBuf>,
    encoding: InputEncoding,
    allow_lossy: bool,
) -> Result<()> {
    let has_address = !address.trim().is_empty();
    if has_address && input.is_some() {
        bail!("주소 인자와 --input 옵션은 함께 쓸 수 없습니다");
    }

    let user_dict = match dict_path {
        Some(p) => Some(dict::UserDict::load(p)?),
        None => None,
    };

    // 입력을 먼저 열고 디코딩 오류까지 검사한다. 출력은 임시 파일에 쓰고 끝까지 성공했을 때만 교체하므로
    // 입력을 못 열거나 인코딩 오류가 나면 기존 출력 파일과 입력 파일은 그대로 남는다.
    let decoded_input: Option<(String, HashSet<usize>)> = match &input {
        Some(in_path) => {
            let mut file = File::open(in_path)
                .with_context(|| format!("입력 파일을 열지 못했습니다: {}", in_path.display()))?;
            if let Some(out_path) = &output {
                ensure_distinct_files(in_path, out_path)?;
            }
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .with_context(|| format!("입력 파일을 읽지 못했습니다: {}", in_path.display()))?;
            let (text, report) = decode_checked(&bytes, encoding.into());
            if report.has_errors() {
                let msg = report
                    .error_message()
                    .unwrap_or_else(|| "인코딩 오류가 발생했습니다".to_owned());
                if !allow_lossy {
                    bail!(
                        "{msg} (--allow-lossy 옵션으로 손상 행만 표시하고 계속 진행할 수 있습니다)"
                    );
                }
                if !quiet {
                    eprintln!("경고: {msg}");
                }
            }
            let bad_set: HashSet<usize> = report.bad_lines.into_iter().collect();
            Some((text, bad_set))
        }
        None => None,
    };

    let (db, from_cache) = load(&db_path, quiet)?;
    if let Some(warning) = user_dict
        .as_ref()
        .and_then(|d| dict::inactive_warning(&db, d))
    {
        eprintln!("{warning}");
    }
    let (mut out, pending): (Box<dyn Write>, Option<PendingOutput>) = match &output {
        Some(path) => {
            let pending = PendingOutput::create(path)?;
            let file = pending.file()?;
            (Box::new(BufWriter::new(file)), Some(pending))
        }
        None => (Box::new(BufWriter::new(io::stdout().lock())), None),
    };

    if has_address {
        let query = address.trim();
        if format == OutputFormat::Tsv {
            write_tsv_header(&mut out)?;
        }
        if let Some(hit) = user_dict.as_ref().and_then(|d| d.find(&db, query)) {
            write_dict_formatted(&mut out, query, &hit, format, false)?;
            return finish_output(out, pending);
        }
        let result = db.search(query);
        let sugs = if with_suggest && result.status == Status::NotFound {
            db.suggest(query, 5)
        } else {
            Vec::new()
        };
        write_formatted(&mut out, query, &result, &sugs, format, false)?;
        return finish_output(out, pending);
    }

    if !from_cache {
        let started = Instant::now();
        db.build_index();
        if !quiet {
            eprintln!("색인: {:.2}초", started.elapsed().as_secs_f64());
        }
    }

    if let Some((text, bad_lines)) = decoded_input {
        search_decoded_text(
            &db,
            user_dict.as_ref(),
            &text,
            &bad_lines,
            &mut out,
            format,
            with_suggest,
        )?;
    } else {
        let stdin = io::stdin();
        let interactive_in = stdin.is_terminal();
        let prompt = interactive_in
            && output.is_none()
            && io::stdout().is_terminal()
            && format == OutputFormat::Text;
        if interactive_in && !quiet {
            eprintln!("찾을 주소를 입력하세요. 끝내려면 q를 입력하거나 Ctrl+C를 누르세요.");
        }
        search_lines_with_encoding(
            &db,
            user_dict.as_ref(),
            stdin.lock(),
            &mut out,
            interactive_in,
            prompt,
            format,
            with_suggest,
            encoding.into(),
            !interactive_in && !allow_lossy,
        )?;
    }
    finish_output(out, pending)
}

/// 입력 파일과 출력 파일이 같은 파일이면 거절한다. 출력 파일이 아직 없으면 다를 수밖에 없다.
fn ensure_distinct_files(input: &Path, output: &Path) -> Result<()> {
    let Ok(out_real) = std::fs::canonicalize(output) else {
        return Ok(());
    };
    let in_real = std::fs::canonicalize(input)
        .with_context(|| format!("입력 파일 경로를 확인하지 못했습니다: {}", input.display()))?;
    if in_real == out_real {
        bail!(
            "입력 파일과 출력 파일이 같습니다. 다른 출력 파일을 지정해 주세요: {}",
            output.display()
        );
    }
    Ok(())
}

/// 출력 파일 옆의 임시 파일. `commit`하기 전에 버려지면 임시 파일을 지운다.
struct PendingOutput {
    target: PathBuf,
    tmp: PathBuf,
    committed: bool,
}

impl PendingOutput {
    fn create(target: &Path) -> Result<Self> {
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
        }
        let mut tmp = target.as_os_str().to_os_string();
        tmp.push(format!(".tmp.{}", std::process::id()));
        Ok(Self {
            target: target.to_path_buf(),
            tmp: PathBuf::from(tmp),
            committed: false,
        })
    }

    fn file(&self) -> Result<File> {
        File::create(&self.tmp)
            .with_context(|| format!("출력 파일을 만들지 못했습니다: {}", self.target.display()))
    }

    fn commit(mut self) -> Result<()> {
        std::fs::rename(&self.tmp, &self.target).with_context(|| {
            format!("출력 파일을 교체하지 못했습니다: {}", self.target.display())
        })?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for PendingOutput {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// 출력을 모두 내보낸 뒤 파일 출력이면 임시 파일을 최종 파일로 교체한다.
fn finish_output(mut out: Box<dyn Write>, pending: Option<PendingOutput>) -> Result<()> {
    out.flush()?;
    drop(out);
    match pending {
        Some(p) => p.commit(),
        None => Ok(()),
    }
}

/// 이미 디코딩과 인코딩 검사를 마친 텍스트를 한 줄씩 처리한다 (`--input` 파일용).
///
/// `Tsv`·`Jsonl` 출력의 `input` 열에는 앞뒤 공백을 자르지 않은 원본 줄 값을 보존하고,
/// 검색 질의만 공백을 정리해 실행한다. `bad_lines`에 포함된 행은 인코딩 손상 사유를 담아 `없음`으로 남긴다.
fn search_decoded_text(
    db: &AddressDb,
    user_dict: Option<&dict::UserDict>,
    text: &str,
    bad_lines: &HashSet<usize>,
    out: &mut impl Write,
    format: OutputFormat,
    with_suggest: bool,
) -> Result<()> {
    if format == OutputFormat::Tsv {
        write_tsv_header(out)?;
    }
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let orig = raw_line
            .trim_end_matches('\r')
            .trim_start_matches('\u{feff}');
        let query = orig.trim();
        if query.is_empty() {
            continue;
        }
        let display_input = match format {
            OutputFormat::Text => query,
            OutputFormat::Tsv | OutputFormat::Jsonl => orig,
        };
        if bad_lines.contains(&line_no) {
            let mut result = db.search("");
            result.reason = Some(format!(
                "인코딩 손상 행 ({line_no}행, 깨진 바이트 포함 — 인코딩 확인 필요)"
            ));
            write_formatted(out, display_input, &result, &[], format, true)?;
            continue;
        }
        if let Some(hit) = user_dict.and_then(|d| d.find(db, query)) {
            write_dict_formatted(out, display_input, &hit, format, true)?;
            continue;
        }
        let result = db.search(query);
        let sugs = if with_suggest && result.status == Status::NotFound {
            db.suggest(query, 5)
        } else {
            Vec::new()
        };
        write_formatted(out, display_input, &result, &sugs, format, true)?;
    }
    Ok(())
}

/// 주소를 한 줄씩 읽어 찾는다. 빈 줄은 건너뛰며 UTF-8과 CP949를 모두 읽는다.
/// `accept_quit`이면 터미널 입력으로 보고 종료 명령(`q`·`종료`)에서 멈춘다.
/// `prompt`이면 출력도 터미널 텍스트 모드이므로 `주소>` 프롬프트와 검색 시간을 함께 출력한다.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn search_lines(
    db: &AddressDb,
    user_dict: Option<&dict::UserDict>,
    input: impl BufRead,
    out: &mut impl Write,
    accept_quit: bool,
    prompt: bool,
    format: OutputFormat,
    with_suggest: bool,
) -> Result<()> {
    search_lines_with_encoding(
        db,
        user_dict,
        input,
        out,
        accept_quit,
        prompt,
        format,
        with_suggest,
        TextEncoding::Auto,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn search_lines_with_encoding(
    db: &AddressDb,
    user_dict: Option<&dict::UserDict>,
    mut input: impl BufRead,
    out: &mut impl Write,
    accept_quit: bool,
    prompt: bool,
    format: OutputFormat,
    with_suggest: bool,
    encoding: TextEncoding,
    strict_encoding: bool,
) -> Result<()> {
    if format == OutputFormat::Tsv {
        write_tsv_header(out)?;
    }
    let mut line = Vec::new();
    let mut line_no = 0usize;
    let mut bad_count = 0usize;
    let mut first_bad: Option<usize> = None;
    loop {
        if prompt {
            write!(out, "\n주소> ")?;
            out.flush()?;
        }
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        line_no += 1;
        let (text, report) = decode_checked(&line, encoding);
        let orig = text
            .trim_end_matches(['\r', '\n'])
            .trim_start_matches('\u{feff}');
        let address = orig.trim();
        if address.is_empty() {
            continue;
        }
        if report.has_errors() {
            if strict_encoding {
                bail!(
                    "인코딩 오류({}): {line_no}행에서 깨진 바이트가 발견되었습니다 (--allow-lossy 옵션으로 손상 행만 표시하고 계속 진행할 수 있습니다)",
                    report.encoding
                );
            }
            bad_count += 1;
            first_bad.get_or_insert(line_no);
            let mut result = db.search("");
            result.reason = Some(format!(
                "인코딩 손상 행 ({line_no}행, 깨진 바이트 포함 — 인코딩 확인 필요)"
            ));
            let display_input = match format {
                OutputFormat::Text => address,
                OutputFormat::Tsv | OutputFormat::Jsonl => orig,
            };
            write_formatted(out, display_input, &result, &[], format, !prompt)?;
            if accept_quit {
                out.flush()?;
            }
            continue;
        }
        if accept_quit && matches!(address, "q" | "quit" | "exit" | "종료") {
            break;
        }
        let display_input = match format {
            OutputFormat::Text => address,
            OutputFormat::Tsv | OutputFormat::Jsonl => orig,
        };
        let started = Instant::now();
        if let Some(hit) = user_dict.and_then(|d| d.find(db, address)) {
            let elapsed = started.elapsed();
            write_dict_formatted(out, display_input, &hit, format, !prompt)?;
            if prompt {
                writeln!(out, "({:.2}ms)", elapsed.as_secs_f64() * 1000.0)?;
            }
            if accept_quit {
                out.flush()?;
            }
            continue;
        }
        let result = db.search(address);
        let sugs = if with_suggest && result.status == Status::NotFound {
            db.suggest(address, 5)
        } else {
            Vec::new()
        };
        let elapsed = started.elapsed();
        write_formatted(out, display_input, &result, &sugs, format, !prompt)?;
        if prompt {
            writeln!(out, "({:.2}ms)", elapsed.as_secs_f64() * 1000.0)?;
        }
        if accept_quit {
            out.flush()?;
        }
    }
    if bad_count > 0 {
        if let Some(first) = first_bad {
            eprintln!("경고: 인코딩 손상 행 {bad_count}건이 있었습니다 (첫 위치: {first}행)");
        }
    }
    Ok(())
}

fn write_dict_formatted(
    out: &mut impl Write,
    input: &str,
    hit: &dict::DictMatch<'_, '_>,
    format: OutputFormat,
    show_input: bool,
) -> io::Result<()> {
    let detail = &hit.detail_text;
    let road = hit.address.road_address_with_detail(detail);
    let jibun = hit.address.jibun_address();
    let postal = hit.address.postal_code();
    let note_part = if hit.entry.note.is_empty() {
        String::new()
    } else {
        format!(" ({})", hit.entry.note)
    };
    let explain = format!("내 사전 적용: {}{note_part}", hit.entry.pattern);

    match format {
        OutputFormat::Text => {
            if show_input {
                writeln!(out)?;
                writeln!(out, "입력        {input}")?;
            }
            writeln!(out, "상태        확정")?;
            writeln!(out, "신뢰도      1.0000")?;
            writeln!(out, "처리 코드   user_dict (내 사전으로 찾음)")?;
            writeln!(out, "읽은 내용   {explain}")?;
            writeln!(out)?;
            writeln!(out, "1. {road}")?;
            if let Some(j) = &jibun {
                writeln!(out, "   지번 {j}")?;
            }
            if !postal.is_empty() {
                writeln!(out, "   우편번호 {postal}")?;
            }
            Ok(())
        }
        OutputFormat::Tsv => writeln!(
            out,
            "{}\t확정\tuser_dict\t{}\t{}\t{}\t{}\t1\t\t1.0000",
            sanitize_tsv(input),
            sanitize_tsv(&road),
            sanitize_tsv(jibun.as_deref().unwrap_or("")),
            sanitize_tsv(postal),
            sanitize_tsv(detail),
        ),
        OutputFormat::Jsonl => {
            out.write_all(b"{\"input\":")?;
            write_json_str(out, input)?;
            out.write_all(
                ",\"status\":\"확정\",\"code\":\"user_dict\",\"normalized\":".as_bytes(),
            )?;
            write_json_str(out, &road)?;
            out.write_all(b",\"jibun\":")?;
            write_json_opt_str(out, jibun.as_deref())?;
            out.write_all(b",\"postal_code\":")?;
            write_json_opt_str(out, (!postal.is_empty()).then_some(postal))?;
            out.write_all(b",\"detail\":")?;
            write_json_str(out, detail)?;
            out.write_all(b",\"total\":1,\"reason\":null,\"confidence\":1.0000,\"explanation\":[")?;
            write_json_str(out, &explain)?;
            writeln!(out, "]}}")
        }
    }
}

fn write_formatted(
    out: &mut impl Write,
    input: &str,
    result: &MatchResult<'_>,
    suggestions: &[Suggestion<'_>],
    format: OutputFormat,
    show_input: bool,
) -> io::Result<()> {
    match format {
        OutputFormat::Text => {
            if show_input {
                writeln!(out)?;
                writeln!(out, "입력        {input}")?;
            }
            write_result(out, result, suggestions)
        }
        OutputFormat::Tsv => write_tsv_row(out, input, result),
        OutputFormat::Jsonl => write_jsonl_row(out, input, result, suggestions),
    }
}

fn write_result(
    out: &mut impl Write,
    result: &MatchResult<'_>,
    suggestions: &[Suggestion<'_>],
) -> io::Result<()> {
    writeln!(out, "상태        {}", result.status.label())?;
    if let Some(p) = result.confidence {
        writeln!(out, "신뢰도      {p:.4}")?;
    }
    writeln!(
        out,
        "처리 코드   {} ({})",
        result.code.code(),
        result.code.label()
    )?;
    if let Some(reason) = &result.reason {
        writeln!(out, "이유        {reason}")?;
    }
    for line in &result.explanation {
        writeln!(out, "읽은 내용   {line}")?;
    }
    // 상세주소(동·층·호 및 미해석 원문 꼬리)가 있으면 후보마다 공식 표기에 넣어 보여 준다.
    let detail = result.detail.full_text();
    for (i, entry) in result.candidates.iter().enumerate() {
        writeln!(out)?;
        writeln!(
            out,
            "{}. {}",
            i + 1,
            entry.road_address_with_detail(&detail)
        )?;
        if let Some(jibun) = entry.jibun_address() {
            writeln!(out, "   지번 {jibun}")?;
        }
        writeln!(out, "   우편번호 {}", entry.postal_code())?;
    }
    if result.total > result.candidates.len() {
        writeln!(out)?;
        writeln!(
            out,
            "(후보 {}개 중 {}개만 보여 줍니다)",
            result.total,
            result.candidates.len()
        )?;
    }
    if !suggestions.is_empty() {
        writeln!(out)?;
        writeln!(out, "유연 추천 후보 (참고용):")?;
        for (i, sug) in suggestions.iter().enumerate() {
            writeln!(
                out,
                "  {}. {} (적합도 {:.0}% · {})",
                i + 1,
                sug.entry.road_address(),
                sug.score * 100.0,
                sug.reasons.join(", ")
            )?;
        }
    }
    Ok(())
}

fn write_tsv_header(out: &mut impl Write) -> io::Result<()> {
    writeln!(
        out,
        "input\tstatus\tcode\troad_address\tjibun_address\tpostal_code\tdetail\ttotal\treason\tconfidence"
    )
}

fn sanitize_tsv(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\r' | '\n' => ' ',
            _ => c,
        })
        .collect()
}

fn write_tsv_row(out: &mut impl Write, input: &str, result: &MatchResult<'_>) -> io::Result<()> {
    // 모호한 결과에서 1순위 후보를 정답처럼 채우지 않는다.
    let confirmed = result.confirmed();
    // 미해석 상세주소 꼬리(`별관 접수처` 등)도 정제 결과에 함께 보존한다.
    let full_detail = result.detail.full_text();
    let road = confirmed
        .map(|e| e.road_address_with_detail(&full_detail))
        .unwrap_or_default();
    let jibun = confirmed
        .and_then(|e| e.jibun_address())
        .unwrap_or_default();
    let postal = confirmed.map(|e| e.postal_code()).unwrap_or("");
    let reason = result.reason.as_deref().unwrap_or("");
    let conf = result
        .confidence
        .map(|p| format!("{p:.4}"))
        .unwrap_or_default();
    writeln!(
        out,
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        sanitize_tsv(input),
        result.status.label(),
        result.code.code(),
        sanitize_tsv(&road),
        sanitize_tsv(&jibun),
        sanitize_tsv(postal),
        sanitize_tsv(&full_detail),
        result.total,
        sanitize_tsv(reason),
        conf
    )
}

pub(crate) fn write_json_str(out: &mut impl Write, s: &str) -> io::Result<()> {
    out.write_all(b"\"")?;
    for c in s.chars() {
        match c {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(b"\\\\")?,
            '\n' => out.write_all(b"\\n")?,
            '\r' => out.write_all(b"\\r")?,
            '\t' => out.write_all(b"\\t")?,
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32)?,
            c => write!(out, "{c}")?,
        }
    }
    out.write_all(b"\"")
}

pub(crate) fn write_json_opt_str(out: &mut impl Write, v: Option<&str>) -> io::Result<()> {
    match v {
        Some(s) => write_json_str(out, s),
        None => out.write_all(b"null"),
    }
}

fn write_jsonl_row(
    out: &mut impl Write,
    input: &str,
    result: &MatchResult<'_>,
    suggestions: &[Suggestion<'_>],
) -> io::Result<()> {
    // 확정일 때만 대표 주소 필드를 채우고, 모호일 때는 candidates 배열로 후보를 모두 넘긴다.
    let confirmed = result.confirmed();
    let full_detail = result.detail.full_text();
    let normalized = confirmed.map(|e| e.road_address_with_detail(&full_detail));
    let jibun = confirmed.and_then(|e| e.jibun_address());
    let postal = confirmed.map(|e| e.postal_code());

    out.write_all(b"{\"input\":")?;
    write_json_str(out, input)?;
    out.write_all(b",\"status\":")?;
    write_json_str(out, result.status.label())?;
    out.write_all(b",\"code\":")?;
    write_json_str(out, result.code.code())?;
    out.write_all(b",\"normalized\":")?;
    write_json_opt_str(out, normalized.as_deref())?;
    out.write_all(b",\"jibun\":")?;
    write_json_opt_str(out, jibun.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, &full_detail)?;
    write!(out, ",\"total\":{}", result.total)?;
    out.write_all(b",\"reason\":")?;
    write_json_opt_str(out, result.reason.as_deref())?;
    out.write_all(b",\"confidence\":")?;
    match result.confidence {
        Some(p) => write!(out, "{p:.4}")?,
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"candidates\":[")?;
    for (i, entry) in result.candidates.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        let road = entry.road_address_with_detail(&full_detail);
        let j = entry.jibun_address();
        let mgmt = entry.mgmt_no();
        out.write_all(b"{\"road_address\":")?;
        write_json_str(out, &road)?;
        out.write_all(b",\"jibun_address\":")?;
        write_json_opt_str(out, j.as_deref())?;
        out.write_all(b",\"postal_code\":")?;
        write_json_str(out, entry.postal_code())?;
        out.write_all(b",\"mgmt_no\":")?;
        write_json_str(out, &mgmt)?;
        out.write_all(b"}")?;
    }
    if !suggestions.is_empty() {
        out.write_all(b"],\"suggestions\":[")?;
        for (i, sug) in suggestions.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            let road = sug.entry.road_address();
            let j = sug.entry.jibun_address();
            let mgmt = sug.entry.mgmt_no();
            out.write_all(b"{\"road_address\":")?;
            write_json_str(out, &road)?;
            out.write_all(b",\"jibun_address\":")?;
            write_json_opt_str(out, j.as_deref())?;
            out.write_all(b",\"postal_code\":")?;
            write_json_str(out, sug.entry.postal_code())?;
            out.write_all(b",\"mgmt_no\":")?;
            write_json_str(out, &mgmt)?;
            write!(out, ",\"score\":{:.4},\"reasons\":[", sug.score)?;
            for (ri, r) in sug.reasons.iter().enumerate() {
                if ri > 0 {
                    out.write_all(b",")?;
                }
                write_json_str(out, r)?;
            }
            out.write_all(b"]}")?;
        }
    }
    out.write_all(b"]}\n")
}

fn lookup(
    path: PathBuf,
    road: &str,
    number: &str,
    sido: Option<&str>,
    sigungu: Option<&str>,
) -> Result<()> {
    let (main_no, sub_no) = parse_number(number)?;
    let (db, _) = load(&path, false)?;
    let found = db.find_by_road(&RoadQuery {
        sido,
        sigungu,
        road_name: road,
        main_no,
        sub_no,
    });
    if found.is_empty() {
        println!("찾는 주소가 없습니다.");
        return Ok(());
    }
    for (i, entry) in found.iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("도로명주소  {}", entry.road_address());
        if let Some(jibun) = entry.jibun_address() {
            println!("지번주소    {jibun}");
        }
        println!("우편번호    {}", entry.postal_code());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use barojuso_core::AddressDb;

    use super::{InputEncoding, OutputFormat, parse_number, search, search_lines};

    fn sample() -> AddressDb {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../barojuso-core/tests/fixtures/sample");
        AddressDb::load_dir(dir).expect("sample data loads")
    }

    fn run(input: &str, accept_quit: bool, prompt: bool, format: OutputFormat) -> String {
        let mut out = Vec::new();
        search_lines(
            &sample(),
            None,
            input.as_bytes(),
            &mut out,
            accept_quit,
            prompt,
            format,
            false,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn file_mode_does_not_stop_on_quit_words() {
        let out = run(
            "가나다로 12\r\n\n  하늘로 12  \nq\n종료\n가나다로 15-3\n",
            false,
            false,
            OutputFormat::Text,
        );
        assert!(
            out.contains("입력        가나다로 12\n상태        확정\n신뢰도      "),
            "{out}"
        );
        assert!(
            out.contains("입력        하늘로 12\n상태        없음\n처리 코드"),
            "{out}"
        );
        assert!(out.contains("처리 코드   unknown_road"), "{out}");
        // 파일·파이프 입력에서는 q·종료 줄도 일반 입력으로 처리하고 뒤 줄을 계속 읽는다.
        assert_eq!(out.matches("입력  ").count(), 5, "{out}");
        assert!(out.contains("가나다로 15-3"), "{out}");
    }

    #[test]
    fn interactive_mode_stops_on_quit_words() {
        let out = run(
            "가나다로 12\nq\n가나다로 15-3\n",
            true,
            true,
            OutputFormat::Text,
        );
        assert!(out.starts_with("\n주소> 상태        확정\n"), "{out}");
        assert!(out.contains("ms)\n\n주소> "), "{out}");
        assert!(!out.contains("입력  "), "{out}");
        assert!(!out.contains("15-3"), "{out}");
    }

    #[test]
    fn terminal_without_prompt_stops_on_quit_without_printing_prompt() {
        let out = run(
            "가나다로 12\nq\n가나다로 15-3\n",
            true,
            false,
            OutputFormat::Tsv,
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(!out.contains("주소>"), "{out}");
        assert!(!out.contains("15-3"), "{out}");
    }

    #[test]
    fn ignores_byte_order_mark() {
        let out = run("\u{feff}가나다로 12\n", false, false, OutputFormat::Text);
        assert!(
            out.contains("입력        가나다로 12\n상태        확정\n"),
            "{out}"
        );
    }

    #[test]
    fn decodes_cp949_input_lines() {
        // CP949 바이트: "가나다로 12\n"
        let cp949 = b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n";
        let mut out = Vec::new();
        search_lines(
            &sample(),
            None,
            cp949.as_slice(),
            &mut out,
            false,
            false,
            OutputFormat::Text,
            false,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("입력        가나다로 12\n상태        확정\n"),
            "{out}"
        );
    }

    #[test]
    fn keeps_going_on_broken_bytes() {
        let mut input = b"\xff\xfe\n".to_vec();
        input.extend_from_slice("가나다로 12\n".as_bytes());
        let mut out = Vec::new();
        search_lines(
            &sample(),
            None,
            input.as_slice(),
            &mut out,
            false,
            false,
            OutputFormat::Text,
            false,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("처리 코드   not_address"), "{out}");
        assert!(
            out.contains("입력        가나다로 12\n상태        확정"),
            "{out}"
        );
    }

    #[test]
    fn formats_tsv_output() {
        let out = run(
            "가나다로 15-3, 101동 1203호\n없는주소\t테스트\n",
            false,
            false,
            OutputFormat::Tsv,
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        assert_eq!(
            lines[0],
            "input\tstatus\tcode\troad_address\tjibun_address\tpostal_code\tdetail\ttotal\treason\tconfidence"
        );
        let cols: Vec<&str> = lines[1].split('\t').collect();
        assert_eq!(cols.len(), 10);
        assert_eq!(cols[1], "확정");
        assert_eq!(cols[2], "road");
        assert_eq!(
            cols[3],
            "서울특별시 가상구 가나다로 15-3, 101동 1203호 (가상동, 가상파크)"
        );
        assert_eq!(cols[5], "09902");
        assert_eq!(cols[6], "101동 1203호");
        assert_eq!(cols[7], "1");
        let p: f64 = cols[9].parse().expect("valid confidence");
        assert!((0.9..=1.0).contains(&p), "{cols:?}");
        // 입력에 탭이 있어도 열 개수가 깨지지 않고, 없음이면 신뢰도 칸이 비어 있다.
        let bad_cols: Vec<&str> = lines[2].split('\t').collect();
        assert_eq!(bad_cols.len(), 10);
        assert_eq!(bad_cols[9], "");
    }

    #[test]
    fn formats_jsonl_output() {
        let out = run(
            "가나다로 12\n\"인용\"\\테스트\n",
            false,
            false,
            OutputFormat::Jsonl,
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(lines[0].contains("\"status\":\"확정\""));
        assert!(lines[0].contains("\"code\":\"road\""));
        assert!(lines[0].contains("\"normalized\":\"서울특별시 가상구 가나다로 12 (가상동)\""));
        assert!(lines[0].contains("\"confidence\":0.99"));
        assert!(lines[0].contains("\"candidates\":[{\"road_address\":"));
        assert!(lines[1].contains("\"input\":\"\\\"인용\\\"\\\\테스트\""));
        assert!(lines[1].contains("\"normalized\":null"));
        assert!(lines[1].contains("\"confidence\":null"));
    }

    #[test]
    fn ambiguous_results_leave_confirmed_fields_empty_in_tsv_and_jsonl() {
        let mut db = AddressDb::new();
        db.add_text(
            "119901000001|중앙로||01|서울특별시||가상구||가상동||1|1199010100|0||||\n\
             269901000001|중앙로||01|부산광역시||가상구||바다동||1|2699010100|0||||\n",
            "road_code.txt",
        )
        .unwrap();
        db.add_text(
            "1199010100100010000000001|119901000001|01|0|10|0|09901||||0\n\
             2699010100100010000000001|269901000001|01|0|10|0|49901||||0\n",
            "address.txt",
        )
        .unwrap();

        let mut tsv = Vec::new();
        search_lines(
            &db,
            None,
            "중앙로 10\n".as_bytes(),
            &mut tsv,
            false,
            false,
            OutputFormat::Tsv,
            false,
        )
        .unwrap();
        let tsv = String::from_utf8(tsv).unwrap();
        let row: Vec<&str> = tsv.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(row[1], "모호");
        assert_eq!(row[2], "multiple_regions");
        assert_eq!(row[3], "");
        assert_eq!(row[4], "");
        assert_eq!(row[5], "");
        assert_eq!(row.len(), 10);
        assert_eq!(row[7], "2");
        let p: f64 = row[9].parse().expect("ambiguous confidence");
        assert!((0.0..1.0).contains(&p), "{row:?}");

        let mut jsonl = Vec::new();
        search_lines(
            &db,
            None,
            "중앙로 10\n".as_bytes(),
            &mut jsonl,
            false,
            false,
            OutputFormat::Jsonl,
            false,
        )
        .unwrap();
        let jsonl = String::from_utf8(jsonl).unwrap();
        assert!(jsonl.contains("\"status\":\"모호\""), "{jsonl}");
        assert!(
            jsonl.contains("\"normalized\":null,\"jibun\":null,\"postal_code\":null"),
            "{jsonl}"
        );
        assert!(jsonl.contains("\"confidence\":0."), "{jsonl}");
        assert!(jsonl.contains("서울특별시 가상구 중앙로 10"), "{jsonl}");
        assert!(jsonl.contains("부산광역시 가상구 중앙로 10"), "{jsonl}");
    }

    #[test]
    fn parses_building_numbers() {
        assert_eq!(parse_number("209").unwrap(), (209, 0));
        assert_eq!(parse_number("15-3").unwrap(), (15, 3));
        assert!(parse_number("열두").is_err());
        assert!(parse_number("15-").is_err());
    }

    #[test]
    fn search_lines_uses_user_dict_for_exact_and_prefix_queries() {
        let mut dict = crate::dict::UserDict::in_memory();
        dict.upsert(crate::dict::DictEntry {
            pattern: "우리회사 본사".to_owned(),
            mgmt_no: "1199010100100020000000001".to_owned(),
            road_address: "서울특별시 가상구 가나다로 15-3 (가상동, 가상파크)".to_owned(),
            detail: String::new(),
            note: "사내 약칭".to_owned(),
        })
        .unwrap();

        let mut tsv = Vec::new();
        search_lines(
            &sample(),
            Some(&dict),
            "우리회사 본사 3F\n".as_bytes(),
            &mut tsv,
            false,
            false,
            OutputFormat::Tsv,
            false,
        )
        .unwrap();
        let tsv = String::from_utf8(tsv).unwrap();
        let row: Vec<&str> = tsv.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(row[1], "확정");
        assert_eq!(row[2], "user_dict");
        assert!(row[3].contains("가나다로 15-3, 3층"), "{row:?}");
        assert_eq!(row[6], "3층");
        assert_eq!(row[9], "1.0000");

        let mut jsonl = Vec::new();
        search_lines(
            &sample(),
            Some(&dict),
            "우리회사 본사\n".as_bytes(),
            &mut jsonl,
            false,
            false,
            OutputFormat::Jsonl,
            false,
        )
        .unwrap();
        let jsonl = String::from_utf8(jsonl).unwrap();
        assert!(jsonl.contains("\"code\":\"user_dict\""), "{jsonl}");
        assert!(jsonl.contains("\"postal_code\":\"09902\""), "{jsonl}");
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "barojuso-cli-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../barojuso-core/tests/fixtures/sample")
    }

    #[test]
    fn search_file_output_never_destroys_input_or_previous_output() {
        let dir = scratch_dir("out");
        let input = dir.join("customers.txt");
        std::fs::write(&input, "가나다로 15-3\n").unwrap();

        // 입력과 출력이 같은 파일이면 거절하고 원본을 건드리지 않는다.
        let same = search(
            sample_dir(),
            "",
            Some(input.clone()),
            Some(input.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            false,
        );
        assert!(same.is_err());
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "가나다로 15-3\n");

        // 입력을 열지 못하면 기존 출력 파일이 그대로 남는다.
        let output = dir.join("result.tsv");
        std::fs::write(&output, "이전 결과").unwrap();
        let missing = search(
            sample_dir(),
            "",
            Some(dir.join("없는 파일.txt")),
            Some(output.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            false,
        );
        assert!(missing.is_err());
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "이전 결과");

        // 정상 처리하면 출력 파일을 교체하고 임시 파일은 남기지 않는다.
        search(
            sample_dir(),
            "",
            Some(input.clone()),
            Some(output.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            false,
        )
        .unwrap();
        let written = std::fs::read_to_string(&output).unwrap();
        assert!(written.contains("가나다로 15-3"), "{written}");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".tmp.")
            })
            .count();
        assert_eq!(leftovers, 0);

        // 인코딩 손상 파일은 기본으로 거절하며 손상 행 수와 첫 위치를 알리고 기존 출력을 지우지 않는다.
        let broken_in = dir.join("broken_cp949.txt");
        let mut raw = Vec::new();
        // 1행: 정상 CP949 "가나다로 12", 2행: UTF-8·CP949 모두 무효한 바이트
        raw.extend_from_slice(b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n");
        raw.extend_from_slice(b"\xff\xfe bad_line_2\n");
        std::fs::write(&broken_in, &raw).unwrap();
        std::fs::write(&output, "기존 결과 유지").unwrap();
        let enc_err = search(
            sample_dir(),
            "",
            Some(broken_in.clone()),
            Some(output.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            enc_err.contains("1개 행") && enc_err.contains("2행"),
            "{enc_err}"
        );
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "기존 결과 유지");

        // --allow-lossy 지정 시 손상 행은 인코딩 손상 사유와 함께 없음으로 기록하고 나머지 행을 처리한다.
        search(
            sample_dir(),
            "",
            Some(broken_in),
            Some(output.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            true,
        )
        .unwrap();
        let lossy_out = std::fs::read_to_string(&output).unwrap();
        assert!(lossy_out.contains("가나다로 12"), "{lossy_out}");
        assert!(lossy_out.contains("인코딩 손상 행"), "{lossy_out}");

        // 미해석 상세주소 꼬리(`별관 접수처`)와 원본 앞뒤 공백 보존 확인
        let tail_in = dir.join("tail.txt");
        std::fs::write(&tail_in, "  가나다로 15-3 별관 접수처  \n").unwrap();
        search(
            sample_dir(),
            "",
            Some(tail_in),
            Some(output.clone()),
            OutputFormat::Tsv,
            true,
            false,
            None,
            InputEncoding::Auto,
            false,
        )
        .unwrap();
        let tail_out = std::fs::read_to_string(&output).unwrap();
        let cols: Vec<&str> = tail_out.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(cols[0], "  가나다로 15-3 별관 접수처  ");
        assert!(cols[3].contains("가나다로 15-3, 별관 접수처"), "{cols:?}");
        assert_eq!(cols[6], "별관 접수처");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dict_applies_only_when_db_confirms_the_entry_and_trailing_detail() {
        use crate::dict::{DbLink, DictEntry, UserDict, link_entry};
        let db = sample();
        db.build_index();
        let entry = |pattern: &str, mgmt: &str| DictEntry {
            pattern: pattern.to_owned(),
            mgmt_no: mgmt.to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: String::new(),
        };
        let mut dict = UserDict::in_memory();
        // 도로명만 적은 짧은 패턴이 가나다로 12를 가리킨다.
        dict.upsert(entry("가나다로", "1199010100100010000000001"))
            .unwrap();
        dict.upsert(entry("옛 창고", "1199010100100040000000001"))
            .unwrap();
        dict.upsert(entry("없는 건물", "1199010100199990000000001"))
            .unwrap();

        // 같은 도로의 다른 건물번호는 사전이 잡지 않는다.
        assert!(dict.lookup("가나다로 15-3").is_some());
        assert!(dict.find(&db, "가나다로 15-3").is_none());
        // 없는 건물번호도 상세주소로 보지 않는다.
        assert!(dict.find(&db, "가나다로 999").is_none());
        // 상세주소로 읽히는 꼬리만 이어 받는다.
        let hit = dict.find(&db, "가나다로 3층").expect("floor is a detail");
        assert!(hit.prefix_match);
        assert_eq!(hit.address.mgmt_no(), "1199010100100010000000001");
        assert_eq!(hit.detail_text, "3층");
        // 상세주소로 읽히지 않는 꼬리는 적용하지 않는다.
        assert!(dict.find(&db, "가나다로 별관 접수처").is_none());

        // 폐지·미수록 항목은 정확히 일치해도 적용하지 않는다.
        assert!(matches!(
            link_entry(&db, &dict.entries()[1]),
            DbLink::Abolished
        ));
        assert!(dict.find(&db, "옛 창고").is_none());
        assert!(matches!(
            link_entry(&db, &dict.entries()[2]),
            DbLink::Missing
        ));
        // 이어지지 않는 항목은 사전을 읽을 때 경고로 알린다.
        let warning = crate::dict::inactive_warning(&db, &dict).expect("warning");
        assert!(warning.contains("2개"), "{warning}");
        assert!(warning.contains("폐지 1, DB에 없음 1"), "{warning}");
        assert!(warning.contains("\"옛 창고\""), "{warning}");
        assert!(!warning.contains("가나다로"), "{warning}");
        let mut clean = UserDict::in_memory();
        clean
            .upsert(entry("가나다로", "1199010100100010000000001"))
            .unwrap();
        assert!(crate::dict::inactive_warning(&db, &clean).is_none());
        assert!(dict.find(&db, "없는 건물").is_none());

        // 일반 검색으로 넘어가 엔진 결과가 나온다.
        let mut tsv = Vec::new();
        search_lines(
            &db,
            Some(&dict),
            "가나다로 15-3\n".as_bytes(),
            &mut tsv,
            false,
            false,
            OutputFormat::Tsv,
            false,
        )
        .unwrap();
        let tsv = String::from_utf8(tsv).unwrap();
        let row: Vec<&str> = tsv.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(row[2], "road", "{row:?}");
        assert!(row[3].contains("가나다로 15-3"), "{row:?}");
    }

    #[test]
    fn app_cache_prefers_file_beside_executable() {
        let exe = scratch_dir("app-cache-exe");
        let data = scratch_dir("app-cache-data");
        // 실행 파일 옆에 캐시가 없으면 사용자 데이터 폴더를 쓴다.
        assert_eq!(
            super::app_cache_path(Some(&exe), Some(&data)),
            Some(data.join(super::APP_CACHE_FILE))
        );
        // 실행 파일 옆에 있으면(이동식 사용) 그것을 쓴다.
        std::fs::write(exe.join(super::APP_CACHE_FILE), b"").unwrap();
        assert_eq!(
            super::app_cache_path(Some(&exe), Some(&data)),
            Some(exe.join(super::APP_CACHE_FILE))
        );
        assert_eq!(super::app_cache_path(None, None), None);
        let _ = std::fs::remove_dir_all(&exe);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn recognizes_running_app_by_info_response() {
        let ok = b"HTTP/1.1 200 OK
Content-Type: application/json

{\"app\":\"barojuso\",\"version\":\"1.0.0\"}";
        assert!(super::is_app_info_response(ok));
        let other = b"HTTP/1.1 200 OK

{\"version\":\"1.0.0\"}";
        assert!(!super::is_app_info_response(other));
        let error = b"HTTP/1.1 404 Not Found

{\"app\":\"barojuso\"}";
        assert!(!super::is_app_info_response(error));
    }
}
