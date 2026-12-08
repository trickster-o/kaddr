//! `barojuso-eval` 명령줄 도구.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use barojuso_core::AddressDb;
use barojuso_eval::adversarial::{AdvKind, generate_adversarial};
use barojuso_eval::calibrate::{collect_samples, cross_validate, fit_table, render_table_rs};
use barojuso_eval::consumer::{ConsKind, generate_consumer};
use barojuso_eval::realset::{Quota, build_cases, read_license_rows};
use barojuso_eval::report::{read_cases_with_lines, write_cases};
use barojuso_eval::variants::Kind;
use barojuso_eval::{
    LabelAgreement, WRONG_HEADER, evaluate_full, generate, label_agreement, write_wrong_confirmed,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "barojuso-eval", version, about = "바로주소 정확도 측정 도구")]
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
    /// 주소DB에서 위험 입력 테스트셋을 만듭니다 (전각 숫자, 지역 충돌, 한 칸에 주소 둘,
    /// 다른 건물 지번 나열, 오타 교정 경합 등).
    GenAdv {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 뽑을 주소 수. 오타 교정 경합도 최대 이만큼 만듭니다.
        #[arg(long, default_value_t = 1000)]
        count: usize,
        /// 난수 시드. 같은 시드면 같은 테스트셋이 나옵니다.
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// 저장할 파일 (예: data/eval/adversarial_dev.tsv). 저장소에 올리지 마세요.
        #[arg(long, short)]
        out: PathBuf,
    },
    /// 주소DB에서 손님 주소 모양 테스트셋을 만듭니다 (단지 이름 + 동·호, 배송 메모,
    /// 호·동 순서, `서울시` 표기 등 주문서에 흔한 모양).
    GenConsumer {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 뽑을 주소 수. 일반 건물과 이름 있는 공동주택을 각각 이만큼 뽑습니다.
        #[arg(long, default_value_t = 1000)]
        count: usize,
        /// 난수 시드. 같은 시드면 같은 테스트셋이 나옵니다.
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// 저장할 파일 (예: data/eval/consumer_dev.tsv). 저장소에 올리지 마세요.
        #[arg(long, short)]
        out: PathBuf,
    },
    /// 공공 인허가 데이터 CSV(도로명주소·지번주소 병기)에서 실제 입력 테스트셋을 만듭니다.
    /// 한쪽 주소가 확정되면 그 관리번호를 정답으로, 다른 쪽 주소를 입력으로 씁니다.
    BuildReal {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 인허가 CSV 파일 (여러 개 가능)
        #[arg(required = true)]
        csv: Vec<PathBuf>,
        /// 변형 이름 앞에 붙일 말 (예: license → license_road, license_closed_jibun)
        #[arg(long, default_value = "license")]
        prefix: String,
        /// 영업 중 사업장의 도로명주소 입력 건수
        #[arg(long, default_value_t = 8000)]
        road: usize,
        /// 영업 중 사업장의 지번주소 입력 건수
        #[arg(long, default_value_t = 8000)]
        jibun: usize,
        /// 폐업 등 사업장의 도로명주소 입력 건수
        #[arg(long, default_value_t = 2000)]
        closed_road: usize,
        /// 폐업 등 사업장의 지번주소 입력 건수
        #[arg(long, default_value_t = 2000)]
        closed_jibun: usize,
        /// 정답을 정할 때 다른 쪽 주소 검색 결과에 요구하는 최소 신뢰도
        #[arg(long, default_value_t = 0.99)]
        min_confidence: f64,
        /// 난수 시드
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// 저장할 파일. 저장소에 올리지 마세요.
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
        /// 확정 오답을 기계적으로 분류해 유형별 집계 숫자만 출력합니다 (행 내용·주소는 출력하지 않음)
        #[arg(long)]
        classify_wrong: bool,
    },
    /// 테스트셋으로 신뢰도 보정 표를 생성하거나 교차 검증합니다.
    Calibrate {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 기본 보정 테스트셋 (예: Dev 실데이터)
        #[arg(required = true)]
        sets: Vec<PathBuf>,
        /// 주 테스트셋에 없는 버킷(오타 교정 등)을 채울 보조 테스트셋 (상한 0.99)
        #[arg(long)]
        fallback: Vec<PathBuf>,
        /// 생성된 보정 표 Rust 소스를 쓸 파일 경로
        #[arg(long, short)]
        out: Option<PathBuf>,
        /// 교차 검증 분할 수 (예: 5). 지정하면 행 번호 mod folds로 out-of-fold ECE를 출력합니다.
        #[arg(long)]
        folds: Option<usize>,
    },
    /// 2층 유연 추천 엔진(`AddressDb::suggest`)의 Hit@1·Hit@3·Hit@5와 구제율을 잽니다.
    Suggest {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 테스트셋 파일
        set: PathBuf,
        /// 추천 후보 최대 수
        #[arg(long, default_value_t = 5)]
        limit: usize,
        /// 변형마다 보여 줄 실패 예의 수
        #[arg(long, default_value_t = 0)]
        examples: usize,
    },
    /// Dev 테스트셋에서 확정했는데 틀린 사례를 입력·선택 주소·정답 주소와 함께 TSV로 씁니다.
    /// 입력 문자열이 담기므로 저장소에 올리지 말고, 최종 검증셋에는 쓰지 마세요.
    Wrong {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 테스트셋 파일 (여러 개 가능)
        #[arg(required = true)]
        sets: Vec<PathBuf>,
        /// 저장할 TSV 파일
        #[arg(long, short)]
        out: PathBuf,
    },
    /// 실데이터 Dev 테스트셋의 정답 표기를 점검합니다. 입력에 정답 건물의 도로명·건물번호나
    /// 지번이 보이지 않는 행을 세고 TSV로 씁니다. 최종 검증셋에는 쓰지 마세요.
    Labels {
        /// 주소DB 폴더 또는 캐시 파일
        db: PathBuf,
        /// 테스트셋 파일 (여러 개 가능)
        #[arg(required = true)]
        sets: Vec<PathBuf>,
        /// 맞지 않는 행을 저장할 TSV 파일
        #[arg(long, short)]
        out: PathBuf,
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
        Command::GenAdv {
            db,
            count,
            seed,
            out,
        } => gen_adv_cmd(db, count, seed, out),
        Command::GenConsumer {
            db,
            count,
            seed,
            out,
        } => gen_consumer_cmd(db, count, seed, out),
        Command::BuildReal {
            db,
            csv,
            prefix,
            road,
            jibun,
            closed_road,
            closed_jibun,
            min_confidence,
            seed,
            out,
        } => build_real_cmd(
            db,
            csv,
            &prefix,
            Quota {
                road,
                jibun,
                closed_road,
                closed_jibun,
            },
            min_confidence,
            seed,
            out,
        ),
        Command::Run {
            db,
            set,
            examples,
            rows,
            classify_wrong,
        } => run_cmd(db, set, examples, rows, classify_wrong),
        Command::Calibrate {
            db,
            sets,
            fallback,
            out,
            folds,
        } => calibrate_cmd(db, sets, fallback, out, folds),
        Command::Suggest {
            db,
            set,
            limit,
            examples,
        } => suggest_cmd(db, set, limit, examples),
        Command::Wrong { db, sets, out } => wrong_cmd(db, sets, out),
        Command::Labels { db, sets, out } => labels_cmd(db, sets, out),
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

fn gen_adv_cmd(dir: PathBuf, count: usize, seed: u64, out: PathBuf) -> Result<()> {
    let (db, _) = load(&dir)?;
    db.build_index();
    let cases = generate_adversarial(&db, count, seed);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    let mut writer = BufWriter::new(file);
    write_cases(&mut writer, &cases)?;
    writer.flush()?;

    println!(
        "위험 입력 {}건을 만들었습니다: {}",
        cases.len(),
        out.display()
    );
    for kind in AdvKind::ALL {
        let n = cases.iter().filter(|c| c.kind == kind.code()).count();
        if n > 0 {
            let answer = if kind.has_answer() {
                "정답 있음"
            } else {
                "확정하면 안 됨"
            };
            println!("  {:<20} {n:>7}  ({answer})", kind.label());
        }
    }
    println!("실제 주소DB에서 만든 파일이므로 저장소에 올리지 마세요.");
    Ok(())
}

fn gen_consumer_cmd(dir: PathBuf, count: usize, seed: u64, out: PathBuf) -> Result<()> {
    let (db, _) = load(&dir)?;
    db.build_index();
    let cases = generate_consumer(&db, count, seed);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    let mut writer = BufWriter::new(file);
    write_cases(&mut writer, &cases)?;
    writer.flush()?;

    println!(
        "손님 주소 모양 {}건을 만들었습니다: {}",
        cases.len(),
        out.display()
    );
    for kind in ConsKind::ALL {
        let n = cases.iter().filter(|c| c.kind == kind.code()).count();
        if n > 0 {
            println!("  {:<28} {n:>7}", kind.label());
        }
    }
    println!("실제 주소DB에서 만든 파일이므로 저장소에 올리지 마세요.");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_real_cmd(
    dir: PathBuf,
    csv: Vec<PathBuf>,
    prefix: &str,
    quota: Quota,
    min_confidence: f64,
    seed: u64,
    out: PathBuf,
) -> Result<()> {
    let mut rows = Vec::new();
    for path in &csv {
        let file = File::open(path)
            .with_context(|| format!("CSV를 열지 못했습니다: {}", path.display()))?;
        let read = read_license_rows(BufReader::new(file))
            .with_context(|| format!("CSV를 읽지 못했습니다: {}", path.display()))?;
        println!("{}: 도로명·지번 병기 행 {}건", path.display(), read.len());
        rows.extend(read);
    }
    let (db, _) = load(&dir)?;
    db.build_index();
    let cases = build_cases(&db, &rows, prefix, quota, min_confidence, seed);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
    }
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    let mut writer = BufWriter::new(file);
    write_cases(&mut writer, &cases)?;
    writer.flush()?;
    println!("테스트 {}건을 만들었습니다: {}", cases.len(), out.display());
    let mut kinds: Vec<&str> = cases.iter().map(|c| c.kind.as_str()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    for kind in kinds {
        let n = cases.iter().filter(|c| c.kind == kind).count();
        println!("  {kind:<24} {n:>7}");
    }
    println!("실제 주소가 담긴 파일이므로 저장소에 올리지 마세요.");
    Ok(())
}

fn run_cmd(
    dir: PathBuf,
    set: PathBuf,
    examples: usize,
    rows: Option<PathBuf>,
    classify_wrong: bool,
) -> Result<()> {
    let file = File::open(&set)
        .with_context(|| format!("테스트셋을 열지 못했습니다: {}", set.display()))?;
    let numbered = read_cases_with_lines(BufReader::new(file))?;
    let (db, load_secs) = load(&dir)?;
    let stats = db.stats();

    let started = Instant::now();
    db.build_index();
    let index_secs = started.elapsed().as_secs_f64();

    let started = Instant::now();
    let (report, wrong_tally) = match rows {
        Some(path) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
            }
            let file = File::create(&path)
                .with_context(|| format!("결과 파일을 만들지 못했습니다: {}", path.display()))?;
            let mut writer = BufWriter::new(file);
            let out = evaluate_full(&db, &numbered, examples, Some(&mut writer), classify_wrong)?;
            writer.flush()?;
            out
        }
        None => evaluate_full(&db, &numbered, examples, None, classify_wrong)?,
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
    if let Some(tally) = wrong_tally {
        println!();
        println!("확정 오답 자동 분류 (집계 전용)");
        println!();
        print!("{}", tally.format_markdown());
    }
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
    let calibration = report.calibration_section();
    if !calibration.is_empty() {
        println!();
        println!("신뢰도 보정");
        println!();
        print!("{calibration}");
    }
    if examples > 0 {
        println!();
        println!("실패 예");
        print!("{}", report.misses());
    }
    Ok(())
}

fn calibrate_cmd(
    dir: PathBuf,
    sets: Vec<PathBuf>,
    fallback_paths: Vec<PathBuf>,
    out: Option<PathBuf>,
    folds: Option<usize>,
) -> Result<()> {
    let mut primary_cases = Vec::new();
    for path in &sets {
        let file = File::open(path)
            .with_context(|| format!("테스트셋을 열지 못했습니다: {}", path.display()))?;
        primary_cases.extend(read_cases_with_lines(BufReader::new(file))?);
    }
    let mut fallback_cases = Vec::new();
    for path in &fallback_paths {
        let file = File::open(path)
            .with_context(|| format!("보조 테스트셋을 열지 못했습니다: {}", path.display()))?;
        fallback_cases.extend(read_cases_with_lines(BufReader::new(file))?);
    }
    let (db, load_secs) = load(&dir)?;
    let started = Instant::now();
    db.build_index();
    let index_secs = started.elapsed().as_secs_f64();

    let started = Instant::now();
    let primary = collect_samples(&db, &primary_cases);
    let fallback = collect_samples(&db, &fallback_cases);
    let collect_secs = started.elapsed().as_secs_f64();

    println!(
        "적재 {load_secs:.2}초, 색인 {index_secs:.2}초, 신호 수집 {collect_secs:.2}초 (주 {}건+없음 {}건, 보조 {}건)",
        primary.samples.len(),
        primary.unscored,
        fallback.samples.len()
    );

    if let Some(k) = folds {
        if k < 2 {
            bail!("--folds는 2 이상이어야 합니다: {k}");
        }
        let cv = cross_validate(&primary, &fallback.samples, k);
        println!();
        println!("신뢰도 보정 ({k}-겹 교차 검증)");
        println!();
        print!("{}", cv.format_markdown());
    }

    let entries = fit_table(&primary.samples, &fallback.samples);
    println!("생성된 버킷: {}개", entries.len());
    if let Some(path) = out {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("폴더를 만들지 못했습니다: {}", parent.display()))?;
        }
        let mut file = BufWriter::new(
            File::create(&path)
                .with_context(|| format!("출력 파일을 만들지 못했습니다: {}", path.display()))?,
        );
        file.write_all(render_table_rs(&entries).as_bytes())?;
        file.flush()?;
        println!("보정 표 저장: {}", path.display());
    }
    Ok(())
}

fn wrong_cmd(dir: PathBuf, sets: Vec<PathBuf>, out: PathBuf) -> Result<()> {
    let mut loaded = Vec::new();
    for path in &sets {
        let file = File::open(path)
            .with_context(|| format!("테스트셋을 열지 못했습니다: {}", path.display()))?;
        let name = path.file_stem().map_or_else(
            || path.display().to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        loaded.push((name, read_cases_with_lines(BufReader::new(file))?));
    }
    let (db, _) = load(&dir)?;
    db.build_index();
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    let mut writer = BufWriter::new(file);
    writeln!(writer, "{WRONG_HEADER}")?;
    for (name, cases) in &loaded {
        let n = write_wrong_confirmed(&db, name, cases, &mut writer)?;
        println!("{name}: 확정 오답 {n}건 (테스트 {}건)", cases.len());
    }
    writer.flush()?;
    println!(
        "저장: {} (입력이 담긴 파일이므로 저장소에 올리지 마세요)",
        out.display()
    );
    Ok(())
}

fn labels_cmd(dir: PathBuf, sets: Vec<PathBuf>, out: PathBuf) -> Result<()> {
    let mut loaded = Vec::new();
    for path in &sets {
        let file = File::open(path)
            .with_context(|| format!("테스트셋을 열지 못했습니다: {}", path.display()))?;
        let name = path.file_stem().map_or_else(
            || path.display().to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        loaded.push((name, read_cases_with_lines(BufReader::new(file))?));
    }
    let (db, _) = load(&dir)?;
    let file = File::create(&out)
        .with_context(|| format!("파일을 만들지 못했습니다: {}", out.display()))?;
    let mut writer = BufWriter::new(file);
    writeln!(
        writer,
        "set\tline\tkind\tstate\tinput\texpected\texpected_jibun"
    )?;
    println!("| 셋 | 변형 | 건수 | 도로명 일치 | 지번 일치 | 불일치 | 폐지 | DB에 없음 |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|");
    for (name, cases) in &loaded {
        let mut by_kind: std::collections::BTreeMap<&str, [usize; 6]> =
            std::collections::BTreeMap::new();
        for (line, case) in cases {
            if case.expected == barojuso_eval::report::NO_ANSWER {
                continue;
            }
            let t = by_kind.entry(case.kind.as_str()).or_default();
            t[0] += 1;
            let Some(entry) = db.get(&case.expected) else {
                t[5] += 1;
                writeln!(
                    writer,
                    "{name}\t{line}\t{}\tmissing\t{}\t\t",
                    case.kind, case.input
                )?;
                continue;
            };
            if entry.is_abolished() {
                t[4] += 1;
            }
            let agreement = label_agreement(&entry, &case.input);
            match agreement {
                LabelAgreement::Road => t[1] += 1,
                LabelAgreement::Jibun => t[2] += 1,
                LabelAgreement::Neither => t[3] += 1,
            }
            if agreement == LabelAgreement::Neither {
                let state = if entry.is_abolished() {
                    "abolished"
                } else {
                    "active"
                };
                writeln!(
                    writer,
                    "{name}\t{line}\t{}\t{state}\t{}\t{}\t{}",
                    case.kind,
                    case.input,
                    entry.road_address(),
                    entry.jibun_address().unwrap_or_default()
                )?;
            }
        }
        for (kind, t) in by_kind {
            println!(
                "| {name} | {kind} | {} | {} | {} | {} | {} | {} |",
                t[0], t[1], t[2], t[3], t[4], t[5]
            );
        }
    }
    writer.flush()?;
    println!();
    println!(
        "저장: {} (입력이 담긴 파일이므로 저장소에 올리지 마세요)",
        out.display()
    );
    Ok(())
}

fn suggest_cmd(dir: PathBuf, set: PathBuf, limit: usize, examples: usize) -> Result<()> {
    let file = File::open(&set)
        .with_context(|| format!("테스트셋을 열지 못했습니다: {}", set.display()))?;
    let numbered = read_cases_with_lines(BufReader::new(file))?;
    let (db, load_secs) = load(&dir)?;
    db.build_index();

    #[derive(Default)]
    struct Bucket {
        total: usize,
        hit1: usize,
        hit3: usize,
        hit_k: usize,
        empty: usize,
        t1_not_found: usize,
        t1_rescued_k: usize,
        misses: Vec<String>,
    }

    let mut by_kind: std::collections::BTreeMap<String, Bucket> = std::collections::BTreeMap::new();
    let mut neg_total = 0usize;
    let mut neg_empty = 0usize;
    let started = Instant::now();

    for (_, case) in &numbered {
        let sugs = db.suggest(&case.input, limit);
        if case.expected.is_empty() || case.expected == "-" {
            neg_total += 1;
            if sugs.is_empty() {
                neg_empty += 1;
            }
            continue;
        }
        let expected = case.expected.as_str();
        let b = by_kind.entry(case.kind.clone()).or_default();
        b.total += 1;
        if sugs.is_empty() {
            b.empty += 1;
        }
        let pos = sugs.iter().position(|s| s.entry.mgmt_no() == expected);
        if pos == Some(0) {
            b.hit1 += 1;
        }
        if pos.is_some_and(|p| p < 3) {
            b.hit3 += 1;
        }
        if pos.is_some() {
            b.hit_k += 1;
        } else if b.misses.len() < examples {
            let top = sugs.first().map_or_else(
                || "없음".to_owned(),
                |s| {
                    format!(
                        "{} ({:.2}, {})",
                        s.entry.road_address(),
                        s.score,
                        s.reasons.join(", ")
                    )
                },
            );
            b.misses.push(format!("  {}  →  {}", case.input, top));
        }

        let t1 = db.search(&case.input);
        if t1.status == barojuso_core::Status::NotFound {
            b.t1_not_found += 1;
            if pos.is_some() {
                b.t1_rescued_k += 1;
            }
        }
    }

    let elapsed = started.elapsed().as_secs_f64();
    let pct = |a: usize, b: usize| {
        if b == 0 {
            "-".to_owned()
        } else {
            format!("{:.1}%", a as f64 * 100.0 / b as f64)
        }
    };
    println!(
        "DB: 도로명주소 {}건 (적재 {load_secs:.2}초)",
        db.stats().road_addresses
    );
    println!(
        "추천: {}건, {elapsed:.2}초 ({:.2}ms/건)",
        numbered.len(),
        elapsed * 1000.0 / numbered.len().max(1) as f64
    );
    println!();
    println!("| 변형 | 건수 | Hit@1 | Hit@3 | Hit@{limit} | 추천없음 | 1층 없음→구제 |");
    println!("|---|---:|---:|---:|---:|---:|---:|");
    let mut sum = Bucket::default();
    for (kind, b) in &by_kind {
        println!(
            "| {kind} | {} | {} | {} | {} | {} | {}/{} ({}) |",
            b.total,
            pct(b.hit1, b.total),
            pct(b.hit3, b.total),
            pct(b.hit_k, b.total),
            pct(b.empty, b.total),
            b.t1_rescued_k,
            b.t1_not_found,
            pct(b.t1_rescued_k, b.t1_not_found)
        );
        sum.total += b.total;
        sum.hit1 += b.hit1;
        sum.hit3 += b.hit3;
        sum.hit_k += b.hit_k;
        sum.empty += b.empty;
        sum.t1_not_found += b.t1_not_found;
        sum.t1_rescued_k += b.t1_rescued_k;
    }
    if sum.total > 0 {
        println!(
            "| **전체** | {} | {} | {} | {} | {} | {}/{} ({}) |",
            sum.total,
            pct(sum.hit1, sum.total),
            pct(sum.hit3, sum.total),
            pct(sum.hit_k, sum.total),
            pct(sum.empty, sum.total),
            sum.t1_rescued_k,
            sum.t1_not_found,
            pct(sum.t1_rescued_k, sum.t1_not_found)
        );
    }
    if neg_total > 0 {
        println!();
        println!(
            "부정 입력 빈 추천율: {neg_empty}/{neg_total} ({})",
            pct(neg_empty, neg_total)
        );
    }
    if examples > 0 {
        println!();
        println!("추천 실패 예");
        for (kind, b) in &by_kind {
            if !b.misses.is_empty() {
                println!("[{kind}]");
                for m in &b.misses {
                    println!("{m}");
                }
            }
        }
    }
    Ok(())
}
