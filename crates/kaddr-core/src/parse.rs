//! 주소DB 텍스트 파일 파서.
//!
//! - 필드 구분자는 `|`이다.
//! - 인코딩은 UTF-8(BOM 포함)과 CP949(EUC-KR 확장)를 모두 받는다. UTF-8로 읽히지 않으면 CP949로 본다.
//! - 파일 이름은 배포 시기마다 바뀔 수 있어서, 어떤 테이블인지는 첫 줄의 모양으로 판단한다.

use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::model::{BuildingLevel, ChangeCode, EmdKind, ExtraInfo, Jibun, RoadAddress, RoadCode};

/// 주소DB를 구성하는 파일 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// 도로명코드 (17개 필드)
    RoadCode,
    /// 도로명주소 (11개 필드)
    RoadAddress,
    /// 지번 (11개 필드)
    Jibun,
    /// 부가정보 (9개 필드)
    ExtraInfo,
}

impl FileKind {
    /// 이 파일 종류의 한 줄에 들어 있는 필드 개수.
    pub fn field_count(self) -> usize {
        match self {
            FileKind::RoadCode => 17,
            FileKind::RoadAddress => 11,
            FileKind::Jibun => 11,
            FileKind::ExtraInfo => 9,
        }
    }

    /// 사람이 읽는 이름.
    pub fn name(self) -> &'static str {
        match self {
            FileKind::RoadCode => "도로명코드",
            FileKind::RoadAddress => "도로명주소",
            FileKind::Jibun => "지번",
            FileKind::ExtraInfo => "부가정보",
        }
    }
}

/// 파싱된 파일 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedFile {
    RoadCodes(Vec<RoadCode>),
    RoadAddresses(Vec<RoadAddress>),
    Jibuns(Vec<Jibun>),
    ExtraInfos(Vec<ExtraInfo>),
}

impl ParsedFile {
    pub fn kind(&self) -> FileKind {
        match self {
            ParsedFile::RoadCodes(_) => FileKind::RoadCode,
            ParsedFile::RoadAddresses(_) => FileKind::RoadAddress,
            ParsedFile::Jibuns(_) => FileKind::Jibun,
            ParsedFile::ExtraInfos(_) => FileKind::ExtraInfo,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            ParsedFile::RoadCodes(v) => v.len(),
            ParsedFile::RoadAddresses(v) => v.len(),
            ParsedFile::Jibuns(v) => v.len(),
            ParsedFile::ExtraInfos(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 텍스트 파일 인코딩 해석 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextEncoding {
    /// UTF-8(BOM 포함)을 먼저 시도하고, 아니면 CP949로 읽는다.
    #[default]
    Auto,
    /// UTF-8로 고정해 읽는다.
    Utf8,
    /// CP949(EUC-KR 확장)로 고정해 읽는다.
    Cp949,
}

/// 텍스트 디코딩 결과 요약(사용한 인코딩과 손상 행 위치).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeReport {
    /// 실제 사용한 인코딩 표시 이름 (`UTF-8`, `UTF-8 (BOM)`, `CP949`)
    pub encoding: &'static str,
    /// 대체 문자(U+FFFD)가 발생한 손상 행 수 (0이면 손상 없음)
    pub bad_line_count: usize,
    /// 손상이 처음 발생한 1-기반 행 번호
    pub first_bad_line: Option<usize>,
    /// 손상이 발생한 모든 1-기반 행 번호 (오름차순)
    pub bad_lines: Vec<usize>,
}

impl DecodeReport {
    /// 디코딩 손상이 하나라도 있었는지.
    pub fn has_errors(&self) -> bool {
        self.bad_line_count > 0
    }

    /// 손상이 있으면 위치와 사유를 담은 한국어 오류 문장을 돌려준다.
    pub fn error_message(&self) -> Option<String> {
        let first = self.first_bad_line?;
        Some(format!(
            "인코딩 오류({}): {}개 행에서 깨진 바이트가 발견되었습니다 (첫 위치: {first}행). 인코딩을 직접 선택(UTF-8/CP949)하거나 원본 파일을 확인해 주세요",
            self.encoding, self.bad_line_count
        ))
    }
}

/// 파일 바이트를 문자열로 바꾼다. UTF-8 BOM은 떼어 내고, UTF-8이 아니면 CP949로 해석한다.
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => {
            // encoding_rs의 EUC_KR은 WHATWG 표준에 따라 CP949(windows-949) 전체를 다룬다.
            let (text, _had_errors) = encoding_rs::EUC_KR.decode_without_bom_handling(bytes);
            text
        }
    }
}

/// 지정한 인코딩 정책으로 바이트를 디코딩하고, 대체 문자가 발생한 손상 행 수와 위치를 함께 돌려준다.
pub fn decode_checked(bytes: &[u8], mode: TextEncoding) -> (String, DecodeReport) {
    let (has_bom, body) = match bytes.strip_prefix(b"\xEF\xBB\xBF") {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };

    match mode {
        TextEncoding::Utf8 => decode_utf8_checked(body, has_bom),
        TextEncoding::Cp949 => decode_cp949_checked(bytes),
        TextEncoding::Auto => {
            if has_bom {
                // UTF-8 BOM이 명시된 파일은 UTF-8로 해석하고 깨진 바이트가 있으면 오류로 보고한다.
                decode_utf8_checked(body, true)
            } else if let Ok(text) = std::str::from_utf8(bytes) {
                (
                    text.to_owned(),
                    DecodeReport {
                        encoding: "UTF-8",
                        ..DecodeReport::default()
                    },
                )
            } else {
                decode_cp949_checked(bytes)
            }
        }
    }
}

fn decode_utf8_checked(body: &[u8], has_bom: bool) -> (String, DecodeReport) {
    let label = if has_bom { "UTF-8 (BOM)" } else { "UTF-8" };
    if let Ok(text) = std::str::from_utf8(body) {
        return (
            text.to_owned(),
            DecodeReport {
                encoding: label,
                ..DecodeReport::default()
            },
        );
    }
    let (decoded, _had_errors) = encoding_rs::UTF_8.decode_without_bom_handling(body);
    let bad_lines = collect_bad_lines(body, |line| std::str::from_utf8(line).is_err());
    let report = DecodeReport {
        encoding: label,
        bad_line_count: bad_lines.len(),
        first_bad_line: bad_lines.first().copied(),
        bad_lines,
    };
    (decoded.into_owned(), report)
}

fn decode_cp949_checked(bytes: &[u8]) -> (String, DecodeReport) {
    let (decoded, had_errors) = encoding_rs::EUC_KR.decode_without_bom_handling(bytes);
    if !had_errors {
        return (
            decoded.into_owned(),
            DecodeReport {
                encoding: "CP949",
                ..DecodeReport::default()
            },
        );
    }
    let bad_lines = collect_bad_lines(bytes, |line| {
        encoding_rs::EUC_KR.decode_without_bom_handling(line).1
    });
    let report = DecodeReport {
        encoding: "CP949",
        bad_line_count: bad_lines.len(),
        first_bad_line: bad_lines.first().copied(),
        bad_lines,
    };
    (decoded.into_owned(), report)
}

fn collect_bad_lines(bytes: &[u8], mut is_bad: impl FnMut(&[u8]) -> bool) -> Vec<usize> {
    let mut bad = Vec::new();
    let mut line_no = 1usize;
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let mut slice = &bytes[start..i];
            if slice.ends_with(b"\r") {
                slice = &slice[..slice.len() - 1];
            }
            if is_bad(slice) {
                bad.push(line_no);
            }
            line_no += 1;
            start = i + 1;
        }
    }
    if start < bytes.len() {
        let mut slice = &bytes[start..];
        if slice.ends_with(b"\r") {
            slice = &slice[..slice.len() - 1];
        }
        if is_bad(slice) {
            bad.push(line_no);
        }
    }
    bad
}

/// [`decode`]와 같지만 바이트를 넘겨받는다. 큰 파일을 읽을 때 원본 바이트와 디코딩한 문자열을
/// 오래 함께 들고 있지 않으려고 쓴다. UTF-8이면 원본 버퍼를 그대로 문자열로 쓴다.
pub(crate) fn decode_owned(mut bytes: Vec<u8>) -> String {
    if let Cow::Owned(text) = decode(&bytes) {
        return text;
    }
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        bytes.drain(..3);
    }
    String::from_utf8(bytes).expect("decode가 UTF-8임을 확인했다")
}

/// 한 줄을 `|`로 나눈다. 줄 끝의 `\r`은 무시한다.
fn split_fields(line: &str) -> Vec<&str> {
    line.trim_end_matches(['\r', '\n']).split('|').collect()
}

fn is_digits(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit())
}

/// 첫 줄의 모양으로 파일 종류를 판단한다.
///
/// 도로명주소와 지번은 둘 다 필드가 11개라서 두 번째 필드로 구분한다.
/// 도로명주소의 두 번째 필드는 12자리 도로명코드이고, 지번의 두 번째 필드는 짧은 일련번호다.
pub fn detect_kind(line: &str) -> Option<FileKind> {
    let fields = split_fields(line);
    detect_from_fields(&fields).or_else(|| {
        // 줄 끝에 구분자가 하나 더 붙은 경우를 허용한다.
        if fields.last() == Some(&"") {
            detect_from_fields(&fields[..fields.len() - 1])
        } else {
            None
        }
    })
}

fn detect_from_fields(fields: &[&str]) -> Option<FileKind> {
    match fields.len() {
        17 => Some(FileKind::RoadCode),
        9 => Some(FileKind::ExtraInfo),
        11 if is_digits(fields[1], 12) => Some(FileKind::RoadAddress),
        11 if is_digits(fields[2], 10) => Some(FileKind::Jibun),
        _ => None,
    }
}

/// 레코드 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    RoadCode(RoadCode),
    RoadAddress(RoadAddress),
    Jibun(Jibun),
    ExtraInfo(ExtraInfo),
}

/// 파일 내용을 한 줄씩 파싱해서 `visit`에 넘긴다. 전체를 모아 두지 않아 메모리를 적게 쓴다.
///
/// 어떤 테이블이었는지 돌려준다. 빈 파일이면 `None`.
/// 첫 줄로 종류를 알 수 없으면 [`Error::UnknownFileKind`]를 돌려준다.
pub fn visit_text(
    text: &str,
    label: &str,
    mut visit: impl FnMut(Record),
) -> Result<Option<FileKind>> {
    visit_rows(text, label, |row, _| {
        visit(row.into_record());
        Ok(())
    })
}

/// [`visit_text`]와 같지만, 필드를 복사하지 않고 원문을 빌린 행([`Row`])을 넘긴다.
///
/// `visit`이 오류를 돌려주면 거기서 멈춘다. 오류에 줄 번호를 붙이도록 [`Ctx`]를 함께 넘긴다.
pub(crate) fn visit_rows(
    text: &str,
    label: &str,
    mut visit: impl FnMut(Row<'_>, &Ctx<'_>) -> Result<()>,
) -> Result<Option<FileKind>> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line))
        .filter(|(_, line)| !line.trim().is_empty())
        .peekable();

    let Some(&(_, first)) = lines.peek() else {
        return Ok(None);
    };
    let kind = detect_kind(first).ok_or_else(|| Error::UnknownFileKind {
        file: label.to_owned(),
        fields: split_fields(first).len(),
    })?;

    let mut fields = Vec::with_capacity(kind.field_count() + 1);
    for (line_no, line) in lines {
        let ctx = Ctx {
            file: label,
            line: line_no,
        };
        ctx.fields(line, kind.field_count(), &mut fields)?;
        let row = match kind {
            FileKind::RoadCode => Row::RoadCode(road_code_row(&fields, &ctx)?),
            FileKind::RoadAddress => Row::RoadAddress(road_address_row(&fields, &ctx)?),
            FileKind::Jibun => Row::Jibun(jibun_row(&fields, &ctx)?),
            FileKind::ExtraInfo => Row::ExtraInfo(extra_info_row(&fields, &ctx)?),
        };
        visit(row, &ctx)?;
    }
    Ok(Some(kind))
}

/// 파일 내용을 파싱한다. `label`은 오류 메시지에 쓰는 파일 이름이다.
pub fn parse_text(text: &str, label: &str) -> Result<ParsedFile> {
    let mut road_codes = Vec::new();
    let mut addresses = Vec::new();
    let mut jibuns = Vec::new();
    let mut extras = Vec::new();
    let kind = visit_text(text, label, |record| match record {
        Record::RoadCode(r) => road_codes.push(r),
        Record::RoadAddress(r) => addresses.push(r),
        Record::Jibun(r) => jibuns.push(r),
        Record::ExtraInfo(r) => extras.push(r),
    })?;
    Ok(match kind {
        Some(FileKind::RoadCode) => ParsedFile::RoadCodes(road_codes),
        Some(FileKind::Jibun) => ParsedFile::Jibuns(jibuns),
        Some(FileKind::ExtraInfo) => ParsedFile::ExtraInfos(extras),
        // 빈 파일은 도로명주소 0건으로 취급한다.
        Some(FileKind::RoadAddress) | None => ParsedFile::RoadAddresses(addresses),
    })
}

/// 파일 바이트를 디코딩한 뒤 파싱한다.
pub fn parse_bytes(bytes: &[u8], label: &str) -> Result<ParsedFile> {
    parse_text(&decode(bytes), label)
}

/// 파일 앞부분만 보고 종류를 판별한다. 큰 파일을 전부 읽지 않으려고 쓴다.
///
/// `head`는 파일의 앞부분 바이트다. 첫 줄이 다 들어 있어야 한다.
pub fn detect_kind_from_head(head: &[u8]) -> Option<FileKind> {
    // 잘린 글자가 섞이지 않도록 마지막 줄바꿈까지만 디코딩한다.
    let complete = head
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(head.len(), |p| p + 1);
    let text = decode(&head[..complete]);
    text.lines()
        .find(|l| !l.trim().is_empty())
        .and_then(detect_kind)
}

/// 오류 메시지에 위치를 붙이기 위한 문맥.
pub(crate) struct Ctx<'a> {
    file: &'a str,
    line: usize,
}

impl Ctx<'_> {
    /// 한 줄을 `|`로 나눠 `out`에 담는다 (줄마다 새로 할당하지 않으려고 버퍼를 받는다).
    fn fields<'l>(&self, line: &'l str, expected: usize, out: &mut Vec<&'l str>) -> Result<()> {
        out.clear();
        out.extend(line.trim_end_matches(['\r', '\n']).split('|'));
        if out.len() == expected + 1 && out.last() == Some(&"") {
            out.pop();
        }
        if out.len() != expected {
            return Err(Error::FieldCount {
                file: self.file.to_owned(),
                line: self.line,
                expected,
                found: out.len(),
            });
        }
        Ok(())
    }

    pub(crate) fn invalid(&self, field: &'static str, value: &str) -> Error {
        Error::InvalidField {
            file: self.file.to_owned(),
            line: self.line,
            field,
            value: value.to_owned(),
        }
    }

    /// 숫자 필드. `allow_empty`이면 빈 값을 0으로 본다.
    fn number(&self, field: &'static str, value: &str, allow_empty: bool) -> Result<u32> {
        let value = value.trim();
        if value.is_empty() && allow_empty {
            return Ok(0);
        }
        value.parse().map_err(|_| self.invalid(field, value))
    }

    /// `0`/`1` 플래그. `one_means`가 `true`이면 `1`일 때 `true`를 돌려준다.
    fn flag(&self, field: &'static str, value: &str, one_means: bool) -> Result<bool> {
        match value.trim() {
            "0" => Ok(!one_means),
            "1" => Ok(one_means),
            other => Err(self.invalid(field, other)),
        }
    }
}

/// 원문을 빌려 읽은 행. 필드 뜻은 [`Record`]의 같은 이름 필드와 같고, 문자열은 앞뒤 공백을 뗐다.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Row<'a> {
    RoadCode(RoadCodeRow<'a>),
    RoadAddress(RoadAddressRow<'a>),
    Jibun(JibunRow<'a>),
    ExtraInfo(ExtraInfoRow<'a>),
}

impl Row<'_> {
    pub(crate) fn into_record(self) -> Record {
        match self {
            Row::RoadCode(r) => Record::RoadCode(r.into_record()),
            Row::RoadAddress(r) => Record::RoadAddress(r.into_record()),
            Row::Jibun(r) => Record::Jibun(r.into_record()),
            Row::ExtraInfo(r) => Record::ExtraInfo(r.into_record()),
        }
    }
}

/// [`RoadCode`]를 빌려 읽은 행.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoadCodeRow<'a> {
    pub road_code: &'a str,
    pub road_name: &'a str,
    pub road_name_roman: &'a str,
    pub emd_seq: &'a str,
    pub sido: &'a str,
    pub sido_roman: &'a str,
    pub sigungu: &'a str,
    pub sigungu_roman: &'a str,
    pub emd_name: &'a str,
    pub emd_name_roman: &'a str,
    pub emd_kind: EmdKind,
    pub emd_code: &'a str,
    pub in_use: bool,
    pub change_reason: &'a str,
    pub change_history: &'a str,
    pub notice_date: &'a str,
    pub cancel_date: &'a str,
}

impl RoadCodeRow<'_> {
    fn into_record(self) -> RoadCode {
        RoadCode {
            road_code: self.road_code.to_owned(),
            road_name: self.road_name.to_owned(),
            road_name_roman: self.road_name_roman.to_owned(),
            emd_seq: self.emd_seq.to_owned(),
            sido: self.sido.to_owned(),
            sido_roman: self.sido_roman.to_owned(),
            sigungu: self.sigungu.to_owned(),
            sigungu_roman: self.sigungu_roman.to_owned(),
            emd_name: self.emd_name.to_owned(),
            emd_name_roman: self.emd_name_roman.to_owned(),
            emd_kind: self.emd_kind,
            emd_code: self.emd_code.to_owned(),
            in_use: self.in_use,
            change_reason: self.change_reason.to_owned(),
            change_history: self.change_history.to_owned(),
            notice_date: self.notice_date.to_owned(),
            cancel_date: self.cancel_date.to_owned(),
        }
    }
}

/// [`RoadAddress`]를 빌려 읽은 행.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoadAddressRow<'a> {
    pub mgmt_no: &'a str,
    pub road_code: &'a str,
    pub emd_seq: &'a str,
    pub level: BuildingLevel,
    pub main_no: u32,
    pub sub_no: u32,
    pub zone_no: &'a str,
    /// 변경사유코드 원문
    pub change_code: &'a str,
    pub notice_date: &'a str,
    pub previous_address: &'a str,
    pub has_detail_address: bool,
}

impl RoadAddressRow<'_> {
    /// 폐지(변경사유코드 63)된 주소인지 여부. [`RoadAddress::is_abolished`]와 같다.
    pub(crate) fn is_abolished(&self) -> bool {
        self.change_code == "63"
    }

    fn into_record(self) -> RoadAddress {
        RoadAddress {
            mgmt_no: self.mgmt_no.to_owned(),
            road_code: self.road_code.to_owned(),
            emd_seq: self.emd_seq.to_owned(),
            level: self.level,
            main_no: self.main_no,
            sub_no: self.sub_no,
            zone_no: self.zone_no.to_owned(),
            change_code: ChangeCode::from_code(self.change_code),
            notice_date: self.notice_date.to_owned(),
            previous_address: self.previous_address.to_owned(),
            has_detail_address: self.has_detail_address,
        }
    }
}

/// [`Jibun`]을 빌려 읽은 행.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JibunRow<'a> {
    pub mgmt_no: &'a str,
    pub seq: &'a str,
    pub legal_dong_code: &'a str,
    pub sido: &'a str,
    pub sigungu: &'a str,
    pub legal_emd: &'a str,
    pub legal_ri: &'a str,
    pub is_mountain: bool,
    pub main_no: u32,
    pub sub_no: u32,
    pub is_representative: bool,
}

impl JibunRow<'_> {
    fn into_record(self) -> Jibun {
        Jibun {
            mgmt_no: self.mgmt_no.to_owned(),
            seq: self.seq.to_owned(),
            legal_dong_code: self.legal_dong_code.to_owned(),
            sido: self.sido.to_owned(),
            sigungu: self.sigungu.to_owned(),
            legal_emd: self.legal_emd.to_owned(),
            legal_ri: self.legal_ri.to_owned(),
            is_mountain: self.is_mountain,
            main_no: self.main_no,
            sub_no: self.sub_no,
            is_representative: self.is_representative,
        }
    }
}

/// [`ExtraInfo`]를 빌려 읽은 행.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExtraInfoRow<'a> {
    pub mgmt_no: &'a str,
    pub admin_dong_code: &'a str,
    pub admin_dong_name: &'a str,
    pub postal_code: &'a str,
    pub postal_seq: &'a str,
    pub bulk_delivery_name: &'a str,
    pub building_name_registry: &'a str,
    pub building_name: &'a str,
    pub is_apartment: bool,
}

impl ExtraInfoRow<'_> {
    fn into_record(self) -> ExtraInfo {
        ExtraInfo {
            mgmt_no: self.mgmt_no.to_owned(),
            admin_dong_code: self.admin_dong_code.to_owned(),
            admin_dong_name: self.admin_dong_name.to_owned(),
            postal_code: self.postal_code.to_owned(),
            postal_seq: self.postal_seq.to_owned(),
            bulk_delivery_name: self.bulk_delivery_name.to_owned(),
            building_name_registry: self.building_name_registry.to_owned(),
            building_name: self.building_name.to_owned(),
            is_apartment: self.is_apartment,
        }
    }
}

fn road_code_row<'a>(f: &[&'a str], ctx: &Ctx<'_>) -> Result<RoadCodeRow<'a>> {
    let emd_kind = match f[10].trim() {
        "0" => EmdKind::EupMyeon,
        "1" => EmdKind::Dong,
        "2" | "" => EmdKind::Unassigned,
        other => return Err(ctx.invalid("읍면동구분", other)),
    };
    Ok(RoadCodeRow {
        road_code: f[0].trim(),
        road_name: f[1].trim(),
        road_name_roman: f[2].trim(),
        emd_seq: f[3].trim(),
        sido: f[4].trim(),
        sido_roman: f[5].trim(),
        sigungu: f[6].trim(),
        sigungu_roman: f[7].trim(),
        emd_name: f[8].trim(),
        emd_name_roman: f[9].trim(),
        emd_kind,
        emd_code: f[11].trim(),
        // 사용여부: 0 사용, 1 미사용
        in_use: ctx.flag("사용여부", f[12], false)?,
        change_reason: f[13].trim(),
        change_history: f[14].trim(),
        notice_date: f[15].trim(),
        cancel_date: f[16].trim(),
    })
}

fn road_address_row<'a>(f: &[&'a str], ctx: &Ctx<'_>) -> Result<RoadAddressRow<'a>> {
    let level = match f[3].trim() {
        "0" => BuildingLevel::Ground,
        "1" => BuildingLevel::Underground,
        "2" => BuildingLevel::Aerial,
        "3" => BuildingLevel::Water,
        other => return Err(ctx.invalid("지하여부", other)),
    };
    Ok(RoadAddressRow {
        mgmt_no: f[0].trim(),
        road_code: f[1].trim(),
        emd_seq: f[2].trim(),
        level,
        main_no: ctx.number("건물본번", f[4], false)?,
        sub_no: ctx.number("건물부번", f[5], true)?,
        zone_no: f[6].trim(),
        change_code: f[7].trim(),
        notice_date: f[8].trim(),
        previous_address: f[9].trim(),
        has_detail_address: ctx.flag("상세주소 부여여부", f[10], true)?,
    })
}

fn jibun_row<'a>(f: &[&'a str], ctx: &Ctx<'_>) -> Result<JibunRow<'a>> {
    Ok(JibunRow {
        mgmt_no: f[0].trim(),
        seq: f[1].trim(),
        legal_dong_code: f[2].trim(),
        sido: f[3].trim(),
        sigungu: f[4].trim(),
        legal_emd: f[5].trim(),
        legal_ri: f[6].trim(),
        is_mountain: ctx.flag("산여부", f[7], true)?,
        main_no: ctx.number("지번본번", f[8], false)?,
        sub_no: ctx.number("지번부번", f[9], true)?,
        is_representative: ctx.flag("대표여부", f[10], true)?,
    })
}

fn extra_info_row<'a>(f: &[&'a str], ctx: &Ctx<'_>) -> Result<ExtraInfoRow<'a>> {
    Ok(ExtraInfoRow {
        mgmt_no: f[0].trim(),
        admin_dong_code: f[1].trim(),
        admin_dong_name: f[2].trim(),
        postal_code: f[3].trim(),
        postal_seq: f[4].trim(),
        bulk_delivery_name: f[5].trim(),
        building_name_registry: f[6].trim(),
        building_name: f[7].trim(),
        // 실제 주소DB(2026-11 서울)에 우편번호만 있고 나머지가 모두 빈 행이 있다.
        // 이런 행은 건물명도 비어 있어서 0으로 읽어도 표기가 달라지지 않는다.
        is_apartment: match f[8].trim() {
            "" => false,
            value => ctx.flag("공동주택여부", value, true)?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_each_kind_from_first_line() {
        let road = "119901000001|가나다로|Ganada-ro|01|서울특별시|Seoul|가상구|Gasang-gu|가상동|Gasang-dong|1|101|0||||";
        let addr = "1199010100100010000000001|119901000001|01|0|12|0|09901||||0";
        let jibun = "1199010100100010000000001|1|1199010100|서울특별시|가상구|가상동||0|123|4|1";
        let extra = "1199010100100010000000001|1199051000|가상1동|09901|||가상빌딩|가상빌딩|0";
        assert_eq!(detect_kind(road), Some(FileKind::RoadCode));
        assert_eq!(detect_kind(addr), Some(FileKind::RoadAddress));
        assert_eq!(detect_kind(jibun), Some(FileKind::Jibun));
        assert_eq!(detect_kind(extra), Some(FileKind::ExtraInfo));
        assert_eq!(detect_kind("a|b|c"), None);
    }

    #[test]
    fn tolerates_trailing_delimiter_and_crlf() {
        let line = "1199010100100010000000001|119901000001|01|0|12|0|09901||||0|\r";
        assert_eq!(detect_kind(line), Some(FileKind::RoadAddress));
        let parsed = parse_text(line, "t.txt").unwrap();
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn decodes_utf8_with_bom() {
        let bytes = "\u{FEFF}가나다".as_bytes();
        assert_eq!(decode(bytes), "가나다");
    }

    #[test]
    fn decodes_cp949() {
        let (encoded, _, _) = encoding_rs::EUC_KR.encode("서울특별시 가나다로");
        assert!(std::str::from_utf8(&encoded).is_err());
        assert_eq!(decode(&encoded), "서울특별시 가나다로");
    }

    #[test]
    fn reports_line_number_on_bad_field_count() {
        let text = "1199010100100010000000001|119901000001|01|0|12|0|09901||||0\n1|2|3\n";
        let err = parse_text(text, "addr.txt").unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldCount {
                    line: 2,
                    expected: 11,
                    found: 3,
                    ..
                }
            ),
            "{err}"
        );
    }

    #[test]
    fn reports_invalid_number() {
        let text = "1199010100100010000000001|119901000001|01|0|열둘|0|09901||||0";
        let err = parse_text(text, "addr.txt").unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidField {
                    field: "건물본번",
                    line: 1,
                    ..
                }
            ),
            "{err}"
        );
    }

    #[test]
    fn reads_blank_apartment_flag_as_not_apartment() {
        let text = "1199010100100010000000001|||09901|||||";
        let ParsedFile::ExtraInfos(rows) = parse_text(text, "extra.txt").unwrap() else {
            panic!("부가정보로 판별해야 한다");
        };
        assert!(!rows[0].is_apartment);
        assert_eq!(rows[0].postal_code, "09901");
    }

    #[test]
    fn decode_checked_reports_corrupted_cp949_and_utf8_lines() {
        // 정상 CP949는 오류 0건
        let (ok_cp949, _, _) =
            encoding_rs::EUC_KR.encode("가상구 가나다로 12\n가상구 가나다로 15-3\n");
        let (text, report) = decode_checked(&ok_cp949, TextEncoding::Auto);
        assert_eq!(report.encoding, "CP949");
        assert!(!report.has_errors());
        assert_eq!(report.bad_line_count, 0);
        assert_eq!(report.first_bad_line, None);
        assert!(text.contains("가나다로 15-3"));

        // 2행과 4행에 CP949·UTF-8 모두 깨지는 바이트(\xFF\xFE) 포함 → 정확한 행 수와 첫 위치 보고
        let mut broken = Vec::new();
        broken.extend_from_slice(&encoding_rs::EUC_KR.encode("가상구 가나다로 12\n").0);
        broken.extend_from_slice(b"\xff\xfe bad_line_2\n");
        broken.extend_from_slice(&encoding_rs::EUC_KR.encode("가상구 가나다로 15-3\n").0);
        broken.extend_from_slice(b"\x80 bad_line_4\n");
        let (_text, rep) = decode_checked(&broken, TextEncoding::Auto);
        assert_eq!(rep.encoding, "CP949");
        assert!(rep.has_errors());
        assert_eq!(rep.bad_line_count, 2);
        assert_eq!(rep.first_bad_line, Some(2));
        assert_eq!(rep.bad_lines, vec![2, 4]);
        let msg = rep.error_message().expect("error message");
        assert!(msg.contains("2개 행") && msg.contains("2행"), "{msg}");

        // UTF-8 BOM이 있는데 깨진 바이트가 섞이면 UTF-8 오류로 보고한다.
        let mut bad_bom = b"\xEF\xBB\xBFline1\n".to_vec();
        bad_bom.extend_from_slice(b"\xffline2\n");
        let (_t, bom_rep) = decode_checked(&bad_bom, TextEncoding::Auto);
        assert_eq!(bom_rep.encoding, "UTF-8 (BOM)");
        assert_eq!(bom_rep.bad_line_count, 1);
        assert_eq!(bom_rep.first_bad_line, Some(2));

        // 명시적 UTF-8 지정 시 CP949 바이트는 오류로 잡힌다.
        let (_t, forced_utf8) = decode_checked(&ok_cp949, TextEncoding::Utf8);
        assert_eq!(forced_utf8.encoding, "UTF-8");
        assert_eq!(forced_utf8.bad_line_count, 2);
        assert_eq!(forced_utf8.first_bad_line, Some(1));
    }
}
