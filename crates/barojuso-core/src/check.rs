//! 주소DB 무결성 검사.
//!
//! 파일을 하나씩 읽고 바로 버리므로, 전체를 메모리에 올리지 않고도 수백만 건을 검사할 수 있다.
//! 테이블 사이의 연결(관리번호, 도로명코드)은 숫자로 바꾼 키만 모아서 확인한다.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::db::{mgmt_key, read_file, road_key, txt_files};
use crate::error::{Error, Result};
use crate::parse::{self, FileKind, Row};

/// 종류 판별에 읽는 파일 앞부분 크기.
const HEAD_BYTES: u64 = 64 * 1024;

/// 검사 결과.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// 읽은 파일, 종류, 행 수
    pub files: Vec<(PathBuf, FileKind, usize)>,
    /// 주소DB 형식이 아니라서 건너뛴 파일
    pub skipped: Vec<PathBuf>,

    pub road_codes: usize,
    /// (도로명코드, 읍면동일련번호)가 겹치는 행
    pub duplicate_road_codes: usize,

    pub road_addresses: usize,
    /// 관리번호가 겹치는 도로명주소
    pub duplicate_addresses: usize,
    /// 폐지(변경사유코드 63)로 표시된 도로명주소. 전체분에서는 0이 정상이다.
    pub abolished_addresses: usize,
    /// 도로명코드 테이블에서 짝을 찾지 못한 도로명주소
    pub orphan_addresses: usize,
    /// 숫자가 아닌 관리번호·도로명코드 (연결 검사에서 빠짐)
    pub non_numeric_keys: usize,
    /// 관리번호 길이별 건수
    pub mgmt_no_lengths: BTreeMap<usize, usize>,
    /// 시도별 도로명주소 수 (도로명코드 테이블의 시도명 기준)
    pub addresses_by_sido: BTreeMap<String, usize>,

    pub jibuns: usize,
    pub representative_jibuns: usize,
    /// 도로명주소에 없는 관리번호를 가리키는 지번
    pub jibuns_without_address: usize,
    /// 대표지번이 없는 도로명주소
    pub addresses_without_representative_jibun: usize,

    pub extra_infos: usize,
    /// 도로명주소에 없는 관리번호를 가리키는 부가정보
    pub extras_without_address: usize,
    /// 부가정보가 없는 도로명주소
    pub addresses_without_extra: usize,
}

impl CheckReport {
    /// 발견한 문제를 사람이 읽는 문장으로 돌려준다. 비어 있으면 문제가 없다.
    pub fn problems(&self) -> Vec<String> {
        let checks = [
            (self.duplicate_road_codes, "도로명코드 키 중복"),
            (self.duplicate_addresses, "도로명주소 관리번호 중복"),
            (self.abolished_addresses, "폐지로 표시된 도로명주소"),
            (self.orphan_addresses, "도로명코드 짝이 없는 도로명주소"),
            (self.non_numeric_keys, "숫자가 아닌 관리번호·도로명코드"),
            (self.jibuns_without_address, "도로명주소 짝이 없는 지번"),
            (
                self.addresses_without_representative_jibun,
                "대표지번이 없는 도로명주소",
            ),
            (self.extras_without_address, "도로명주소 짝이 없는 부가정보"),
            (self.addresses_without_extra, "부가정보가 없는 도로명주소"),
        ];
        checks
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{what}: {count}건"))
            .collect()
    }
}

/// 폴더 안의 주소DB 파일을 검사한다.
pub fn check_dir(dir: impl AsRef<Path>) -> Result<CheckReport> {
    let mut report = CheckReport::default();

    // 1. 종류별로 나눈다. 연결 검사를 하려면 도로명코드 → 도로명주소 → 지번·부가정보 순서로 읽어야 한다.
    let mut by_kind: [Vec<PathBuf>; 4] = Default::default();
    for path in txt_files(dir.as_ref())? {
        match parse::detect_kind_from_head(&read_head(&path)?) {
            Some(kind) => by_kind[order(kind)].push(path),
            None => report.skipped.push(path),
        }
    }

    // 2. 도로명코드: (도로명코드, 읍면동일련번호) → 시도
    let mut sido_names: Vec<String> = Vec::new();
    let mut sido_index: HashMap<String, usize> = HashMap::new();
    let mut road_keys: HashMap<u64, usize> = HashMap::new();
    for path in &by_kind[0] {
        visit_file(path, &mut report, |record, report| {
            let Row::RoadCode(road) = record else {
                return;
            };
            report.road_codes += 1;
            let Some(key) = road_key(road.road_code, road.emd_seq) else {
                report.non_numeric_keys += 1;
                return;
            };
            let sido = match sido_index.get(road.sido) {
                Some(&sido) => sido,
                None => {
                    sido_names.push(road.sido.to_owned());
                    sido_index.insert(road.sido.to_owned(), sido_names.len() - 1);
                    sido_names.len() - 1
                }
            };
            if road_keys.insert(key, sido).is_some() {
                report.duplicate_road_codes += 1;
            }
        })?;
    }

    // 3. 도로명주소: 관리번호를 모으고 도로명코드와 연결을 확인한다.
    let mut address_keys: Vec<u128> = Vec::new();
    let mut sido_counts = vec![0usize; sido_names.len()];
    for path in &by_kind[1] {
        visit_file(path, &mut report, |record, report| {
            let Row::RoadAddress(addr) = record else {
                return;
            };
            report.road_addresses += 1;
            *report
                .mgmt_no_lengths
                .entry(addr.mgmt_no.len())
                .or_default() += 1;
            if addr.is_abolished() {
                report.abolished_addresses += 1;
            }
            match road_key(addr.road_code, addr.emd_seq).and_then(|k| road_keys.get(&k)) {
                Some(&sido) => sido_counts[sido] += 1,
                None => report.orphan_addresses += 1,
            }
            match mgmt_key(addr.mgmt_no) {
                Some(key) => address_keys.push(key),
                None => report.non_numeric_keys += 1,
            }
        })?;
    }
    report.addresses_by_sido = sido_names.into_iter().zip(sido_counts).collect();
    address_keys.sort_unstable();
    let before = address_keys.len();
    address_keys.dedup();
    report.duplicate_addresses = before - address_keys.len();

    // 4. 지번·부가정보: 관리번호로 도로명주소와 연결한다.
    const HAS_REPRESENTATIVE: u8 = 1;
    const HAS_EXTRA: u8 = 2;
    let mut flags = vec![0u8; address_keys.len()];
    let mut mark = |mgmt_no: &str, flag: u8, report: &mut CheckReport| -> bool {
        let Some(key) = mgmt_key(mgmt_no) else {
            report.non_numeric_keys += 1;
            return true;
        };
        match address_keys.binary_search(&key) {
            Ok(i) => {
                flags[i] |= flag;
                true
            }
            Err(_) => false,
        }
    };
    for path in by_kind[2].iter().chain(&by_kind[3]) {
        visit_file(path, &mut report, |record, report| match record {
            Row::Jibun(jibun) => {
                report.jibuns += 1;
                let flag = if jibun.is_representative {
                    report.representative_jibuns += 1;
                    HAS_REPRESENTATIVE
                } else {
                    0
                };
                if !mark(jibun.mgmt_no, flag, report) {
                    report.jibuns_without_address += 1;
                }
            }
            Row::ExtraInfo(extra) => {
                report.extra_infos += 1;
                if !mark(extra.mgmt_no, HAS_EXTRA, report) {
                    report.extras_without_address += 1;
                }
            }
            _ => {}
        })?;
    }
    report.addresses_without_representative_jibun = flags
        .iter()
        .filter(|f| *f & HAS_REPRESENTATIVE == 0)
        .count();
    report.addresses_without_extra = flags.iter().filter(|f| *f & HAS_EXTRA == 0).count();

    Ok(report)
}

/// 파일 종류별 처리 순서.
fn order(kind: FileKind) -> usize {
    match kind {
        FileKind::RoadCode => 0,
        FileKind::RoadAddress => 1,
        FileKind::Jibun => 2,
        FileKind::ExtraInfo => 3,
    }
}

fn read_head(path: &Path) -> Result<Vec<u8>> {
    let io_err = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut head = Vec::new();
    std::fs::File::open(path)
        .map_err(io_err)?
        .take(HEAD_BYTES)
        .read_to_end(&mut head)
        .map_err(io_err)?;
    Ok(head)
}

/// 파일 하나를 읽어 레코드마다 `visit`을 부르고, 파일 목록에 기록한다.
fn visit_file(
    path: &Path,
    report: &mut CheckReport,
    mut visit: impl FnMut(Row<'_>, &mut CheckReport),
) -> Result<()> {
    let text = parse::decode_owned(read_file(path)?);
    let mut rows = 0;
    let kind = parse::visit_rows(&text, &path.display().to_string(), |row, _| {
        rows += 1;
        visit(row, report);
        Ok(())
    })?;
    if let Some(kind) = kind {
        report.files.push((path.to_path_buf(), kind, rows));
    }
    Ok(())
}
