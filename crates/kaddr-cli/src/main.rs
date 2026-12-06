//! kaddr 명령줄 도구.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use kaddr_core::{AddressDb, RoadQuery, check_dir, parse_building_number};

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
    Search {
        /// 주소DB 파일(.txt)이 들어 있는 폴더
        db: PathBuf,
        /// 찾을 주소 (예: "서울특별시 종로구 세종대로 209")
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
    if address.trim().is_empty() {
        bail!("찾을 주소를 입력해 주세요");
    }
    let db = load(&dir)?;
    let result = db.search(address);
    println!("상태        {}", result.status.label());
    println!(
        "처리 코드   {} ({})",
        result.code.code(),
        result.code.label()
    );
    if let Some(reason) = &result.reason {
        println!("이유        {reason}");
    }
    for line in &result.explanation {
        println!("읽은 내용   {line}");
    }
    // 상세주소(동·층·호)를 읽었으면 후보마다 공식 표기에 넣어 보여 준다.
    let detail = result.detail.text();
    for (i, entry) in result.candidates.iter().enumerate() {
        println!();
        println!("{}. {}", i + 1, entry.road_address_with_detail(&detail));
        if let Some(jibun) = entry.jibun_address() {
            println!("   지번 {jibun}");
        }
        println!("   우편번호 {}", entry.postal_code());
    }
    if result.total > result.candidates.len() {
        println!();
        println!(
            "(후보 {}개 중 {}개만 보여 줍니다)",
            result.total,
            result.candidates.len()
        );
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
    use super::parse_number;

    #[test]
    fn parses_building_numbers() {
        assert_eq!(parse_number("209").unwrap(), (209, 0));
        assert_eq!(parse_number("15-3").unwrap(), (15, 3));
        assert!(parse_number("열두").is_err());
        assert!(parse_number("15-").is_err());
    }
}
