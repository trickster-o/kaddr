//! `kaddr-eval` 명령줄 도구.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use kaddr_core::AddressDb;
use kaddr_eval::report::{read_cases_with_lines, write_cases};
use kaddr_eval::variants::Kind;
use kaddr_eval::{evaluate, evaluate_rows, generate};

#[derive(Parser)]
#[command(name = "kaddr-eval", version, about = "kaddr 정확도 측정 도구")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 주소DB에서 합성 테스트셋을 만듭니다.
    Gen {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 뽑을 주소 수. 주소마다 변형 여러 건이 만들어집니다.
        #[arg(long, default_value_t = 1000)]
        count: usize,
        /// 난수 시드. 같은 시드면 같은 테스트셋이 나옵니다.
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// 저장할 파일 (예: data/eval/synthetic.tsv). 저장소에 올리지 마세요.
        #[arg(long, short)]
        out: PathBuf,
    },
    /// 테스트셋으로 정확도를 잽니다.
    Run {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 테스트셋 파일
        set: PathBuf,
        /// 변형마다 보여 줄 실패 예의 수
        #[arg(long, default_value_t = 0)]
        examples: usize,
        /// 테스트 한 건마다 결과를 TSV로 기록할 파일 (입력 문자열은 기록하지 않음)
        #[arg(long)]
        rows: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Gen {
            db,
            count,
            seed,
            out,
        } => gen_cmd(db, count, seed, out),
        Command::Run {
            db,
            set,
            examples,
            rows,
        } => run_cmd(db, set, examples, rows),
    }
}

fn load(path: &PathBuf) -> Result<(AddressDb, f64)> {
    let started = Instant::now();
    let db = if path.is_file() {
        AddressDb::load_cache(path)
            .with_context(|| format!("캐시 파일을 읽지 못했습니다: {}", path.display()))?
    } else {
        AddressDb::load_dir(path)
            .with_context(|| format!("주소DB를 읽지 못했습니다: {}", path.display()))?
    };
    Ok((db, started.elapsed().as_secs_f64()))
}

fn gen_cmd(dir: PathBuf, count: usize, seed: u64, out: PathBuf) -> Result<()> {
    let (db, _) = load(&dir)?;
    let cases = generate(&db, count, seed);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    write_cases(&mut BufWriter::new(file), &cases)?;

    println!("테스트 {}건을 만들었습니다: {}", cases.len(), out.display());
    for kind in Kind::ALL {
        let n = cases.iter().filter(|c| c.kind == kind.code()).count();
        if n > 0 {
            println!("  {:<24} {n:>7}", kind.label());
        }
    }
    println!("실제 주소DB에서 만든 파일이므로 저장소에 올리지 마세요.");
    Ok(())
}

fn run_cmd(dir: PathBuf, set: PathBuf, examples: usize, rows: Option<PathBuf>) -> Result<()> {
    let file = File::open(&set)
        .with_context(|| format!("테스트셋을 열지 못했습니다: {}", set.display()))?;
    let numbered = read_cases_with_lines(BufReader::new(file))?;
    let (db, load_secs) = load(&dir)?;
    let stats = db.stats();

    let started = Instant::now();
    db.build_index();
    let index_secs = started.elapsed().as_secs_f64();

    let started = Instant::now();
    let report = match rows {
        Some(path) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
            }
            let file = File::create(&path)
                .with_context(|| format!("결과 파일을 만들지 못했습니다: {}", path.display()))?;
            let mut writer = BufWriter::new(file);
            let report = evaluate_rows(&db, &numbered, examples, &mut writer)?;
            writer.flush()?;
            report
        }
        None => {
            let cases: Vec<_> = numbered.iter().map(|(_, c)| c.clone()).collect();
            evaluate(&db, &cases, examples)
        }
    };
    let search_secs = started.elapsed().as_secs_f64();

    println!(
        "DB: 도로명주소 {}건 (적재 {load_secs:.2}초, 색인 {index_secs:.2}초)",
        stats.road_addresses
    );
    println!(
        "검색: {}건, {search_secs:.2}초 ({:.0}건/초)",
        numbered.len(),
        numbered.len() as f64 / search_secs.max(1e-9)
    );
    println!();
    print!("{}", report.table());
    println!();
    println!("{}", report.wrong_confirmed_line());
    println!();
    println!("처리 코드 (정답이 있는 테스트)");
    println!();
    print!("{}", report.code_table());
    let negatives = report.negative_table();
    if !negatives.is_empty() {
        println!();
        println!("결과가 없어야 하는 입력");
        println!();
        print!("{negatives}");
        println!();
        println!("{}", report.negative_confirmed_line());
    }
    let details = report.detail_table();
    if !details.is_empty() {
        println!();
        println!("상세주소 분리 (정답 상세주소가 있는 테스트만)");
        println!();
        print!("{details}");
    }
    if examples > 0 {
        println!();
        println!("실패 예");
        print!("{}", report.misses());
    }
    Ok(())
}
