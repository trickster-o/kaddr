//! kaddr 명령줄 도구.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use kaddr_core::{AddressDb, MatchResult, RoadQuery, check_dir, parse_building_number};

#[derive(Parser)]
#[command(
    name = "kaddr",
    version,
    about = "인터넷 없이 동작하는 한국 도로명주소 엔진"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 주소DB 폴더를 읽고 테이블별 건수를 보여줍니다.
    Stats {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
    },
    /// 주소DB 파일을 하나씩 읽으며 형식과 테이블 사이 연결을 검사합니다.
    ///
    /// 전체를 메모리에 올리지 않으므로 전국 데이터도 검사할 수 있습니다.
    Check {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
    },
    /// 주소 문자열로 찾습니다. 약칭·옛 이름, 행정동, 붙여 쓰기, 지번, 상세주소(동·층·호)를 읽습니다. 오타는 아직 찾지 못합니다.
    ///
    /// 주소를 적지 않으면 주소DB를 한 번만 읽고 주소를 한 줄씩 계속 입력받습니다(대화형).
    /// 파일을 넘기면(`kaddr search data/ < 주소목록.txt`) 줄마다 찾습니다.
    Search {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
        /// 찾을 주소 (예: "서울특별시 종로구 세종대로 209"). 없으면 대화형으로 입력받습니다
        address: Vec<String>,
    },
    /// 도로명과 건물번호로 주소를 찾습니다.
    Lookup {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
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
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Stats { db } => stats(db),
        Command::Check { db } => check(db),
        Command::Search { db, address } => search(db, &address.join(" ")),
        Command::Lookup {
            db,
            road,
            number,
            sido,
            sigungu,
        } => lookup(db, &road, &number, sido.as_deref(), sigungu.as_deref()),
    }
}

fn load(dir: &PathBuf) -> Result<AddressDb> {
    let started = Instant::now();
    let (db, report) = AddressDb::load_dir_with_report(dir)
        .with_context(|| format!("주소DB를 읽지 못했습니다: {}", dir.display()))?;
    eprintln!("불러오기: {:.2}초", started.elapsed().as_secs_f64());
    for path in &report.skipped {
        eprintln!("건너뜀 (주소DB 형식 아님): {}", path.display());
    }
    Ok(db)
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

fn stats(dir: PathBuf) -> Result<()> {
    let db = load(&dir)?;
    let s = db.stats();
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

fn search(dir: PathBuf, address: &str) -> Result<()> {
    let db = load(&dir)?;
    let mut out = io::stdout().lock();
    if !address.trim().is_empty() {
        write_result(&mut out, &db.search(address))?;
        return Ok(());
    }
    let started = Instant::now();
    db.build_index();
    eprintln!("색인: {:.2}초", started.elapsed().as_secs_f64());
    let stdin = io::stdin();
    let prompt = stdin.is_terminal();
    if prompt {
        eprintln!("찾을 주소를 입력하세요. 끝내려면 q를 입력하거나 Ctrl+C를 누르세요.");
    }
    search_lines(&db, stdin.lock(), &mut out, prompt)
}

/// 주소를 한 줄씩 읽어 찾는다. 빈 줄은 건너뛰고, `q`·`종료`나 입력 끝에서 멈춘다.
/// `prompt`이면 사람이 입력하는 것으로 보고 `주소>`와 검색 시간을 보여 주고, 아니면 줄마다 입력을 함께 적는다.
fn search_lines(
    db: &AddressDb,
    mut input: impl BufRead,
    out: &mut impl Write,
    prompt: bool,
) -> Result<()> {
    let mut line = Vec::new();
    loop {
        if prompt {
            write!(out, "\n주소> ")?;
            out.flush()?;
        }
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // 콘솔·파일 인코딩이 달라도 멈추지 않도록 UTF-8이 아닌 바이트는 바꿔 읽는다.
        let text = String::from_utf8_lossy(&line);
        // PowerShell 파이프와 BOM이 있는 UTF-8 파일은 앞에 U+FEFF가 붙는다.
        let address = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if address.is_empty() {
            continue;
        }
        if matches!(address, "q" | "quit" | "exit" | "종료") {
            break;
        }
        let started = Instant::now();
        let result = db.search(address);
        let elapsed = started.elapsed();
        if !prompt {
            writeln!(out)?;
            writeln!(out, "입력        {address}")?;
        }
        write_result(out, &result)?;
        if prompt {
            writeln!(out, "({:.2}ms)", elapsed.as_secs_f64() * 1000.0)?;
        }
    }
    Ok(())
}

fn write_result(out: &mut impl Write, result: &MatchResult<'_>) -> io::Result<()> {
    writeln!(out, "상태        {}", result.status.label())?;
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
    // 상세주소(동·층·호)를 읽었으면 후보마다 공식 표기에 넣어 보여 준다.
    let detail = result.detail.text();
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
    Ok(())
}

fn lookup(
    dir: PathBuf,
    road: &str,
    number: &str,
    sido: Option<&str>,
    sigungu: Option<&str>,
) -> Result<()> {
    let (main_no, sub_no) = parse_number(number)?;
    let db = load(&dir)?;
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

    use kaddr_core::AddressDb;

    use super::{parse_number, search_lines};

    fn sample() -> AddressDb {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kaddr-core/tests/fixtures/sample");
        AddressDb::load_dir(dir).expect("sample data loads")
    }

    fn run(input: &str, prompt: bool) -> String {
        let mut out = Vec::new();
        search_lines(&sample(), input.as_bytes(), &mut out, prompt).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn searches_line_by_line_until_quit() {
        let out = run(
            "가나다로 12\r\n\n  가나도로 12  \nq\n가나다로 15-3\n",
            false,
        );
        assert!(
            out.contains("입력        가나다로 12\n상태        확정\n"),
            "{out}"
        );
        assert!(
            out.contains("입력        가나도로 12\n상태        없음\n"),
            "{out}"
        );
        assert!(out.contains("처리 코드   unknown_road"), "{out}");
        // 빈 줄은 건너뛰고, q 뒤는 읽지 않는다.
        assert_eq!(out.matches("입력  ").count(), 2, "{out}");
        assert!(!out.contains("15-3"), "{out}");
    }

    #[test]
    fn prompts_when_typed() {
        let out = run("가나다로 12", true);
        assert!(out.starts_with("\n주소> 상태        확정\n"), "{out}");
        assert!(out.contains("ms)\n\n주소> "), "{out}");
        assert!(!out.contains("입력  "), "{out}");
    }

    #[test]
    fn ignores_byte_order_mark() {
        let out = run("\u{feff}가나다로 12\n", false);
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
        search_lines(&sample(), input.as_slice(), &mut out, false).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("처리 코드   not_address"), "{out}");
        assert!(
            out.contains("입력        가나다로 12\n상태        확정"),
            "{out}"
        );
    }

    #[test]
    fn parses_building_numbers() {
        assert_eq!(parse_number("209").unwrap(), (209, 0));
        assert_eq!(parse_number("15-3").unwrap(), (15, 3));
        assert!(parse_number("열두").is_err());
        assert!(parse_number("15-").is_err());
    }
}
