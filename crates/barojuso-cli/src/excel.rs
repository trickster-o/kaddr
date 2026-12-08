//! 순수 Rust 엑셀(`.xlsx` OOXML) 파일 읽기 및 쓰기.
//!
//! 외부 XML·스프레드시트 파서 의존 없이 `flate2`(Deflate)만으로 안전하게 `.xlsx`를 처리한다.
//! ZIP 폭탄·비정상 오프셋을 막기 위해 항목 수와 해제 크기 상한을 엄격히 검사한다.

use std::collections::HashMap;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

const MAX_ZIP_ENTRIES: usize = 256;
const MAX_ENTRY_UNCOMPRESSED: usize = 32 * 1024 * 1024;
/// 시트 하나에서 허용하는 최대 열 수.
pub const MAX_COLS: usize = 512;
/// `xl/sharedStrings.xml`에서 허용하는 최대 공유 문자열 수.
pub const MAX_SHARED_STRINGS: usize = 500_000;
/// 셀 하나의 최대 글자 수. 엑셀이 셀에 담을 수 있는 한도와 같다.
pub const MAX_CELL_CHARS: usize = 32_767;
/// `.xlsx`를 펼쳐 담는 셀 문자열의 총 바이트 한도. 공유 문자열을 셀마다 복제하므로
/// 파일 크기보다 훨씬 커질 수 있는 시트를 막는다.
pub const MAX_TABLE_BYTES: usize = 256 * 1024 * 1024;

/// 셀이 [`MAX_CELL_CHARS`]를 넘으면 글자 수를 돌려준다. 바이트 길이로 먼저 걸러 짧은 셀은 세지 않는다.
pub fn overlong_cell_chars(cell: &str) -> Option<usize> {
    if cell.len() <= MAX_CELL_CHARS {
        return None;
    }
    let n = cell.chars().count();
    (n > MAX_CELL_CHARS).then_some(n)
}

/// 업로드된 바이트가 `.xlsx`(ZIP) 파일인지 판별한다.
pub fn is_xlsx_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// 구버전 `.xls`(OLE2 바이너리) 파일인지 판별한다.
pub fn is_legacy_xls_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1")
}

/// 엑셀 워크북에서 읽은 시트 하나.
pub struct ExcelTable {
    pub sheet_names: Vec<String>,
    pub active_sheet: String,
    pub rows: Vec<Vec<String>>,
    /// `rows`와 같은 순서의 엑셀 행 번호(1부터). 빈 행을 건너뛰어도 원본 위치를 알 수 있다.
    pub row_numbers: Vec<usize>,
    pub total_non_empty_rows: usize,
    pub max_cols: usize,
    pub truncated: bool,
}

/// `.xlsx` 바이트에서 지정한 시트(지정하지 않으면 첫 번째 시트)의 행을 최대 `max_rows`건 읽는다.
///
/// 시트 이름을 지정했는데 해당 시트가 없으면 사용 가능한 시트 목록과 함께 오류를 반환한다.
/// 열 수([`MAX_COLS`])나 공유 문자열 수([`MAX_SHARED_STRINGS`]) 한도를 넘겨도 빈 값으로 넘기지 않고 오류를 반환한다.
pub fn read_xlsx_rows(
    bytes: &[u8],
    requested_sheet: Option<&str>,
    max_rows: usize,
) -> Result<ExcelTable, String> {
    read_xlsx_rows_with_limits(
        bytes,
        requested_sheet,
        max_rows,
        MAX_COLS,
        MAX_SHARED_STRINGS,
    )
}

fn read_xlsx_rows_with_limits(
    bytes: &[u8],
    requested_sheet: Option<&str>,
    max_rows: usize,
    max_cols_limit: usize,
    max_shared_strings: usize,
) -> Result<ExcelTable, String> {
    let entries = parse_zip_entries(bytes)?;

    let workbook_xml = read_zip_text(&entries, bytes, "xl/workbook.xml")?
        .ok_or_else(|| "올바른 .xlsx 파일이 아닙니다 (xl/workbook.xml 없음)".to_owned())?;
    let rels_xml =
        read_zip_text(&entries, bytes, "xl/_rels/workbook.xml.rels")?.unwrap_or_default();
    let rels = parse_workbook_rels(&rels_xml);
    let sheets = parse_workbook_sheets(&workbook_xml, &rels);
    if sheets.is_empty() {
        return Err("엑셀 파일에 읽을 수 있는 시트가 없습니다".to_owned());
    }

    let sheet_names: Vec<String> = sheets.iter().map(|(name, _)| name.clone()).collect();
    let (active_sheet, sheet_path) = match requested_sheet.filter(|s| !s.is_empty()) {
        Some(req) => sheets
            .iter()
            .find(|(n, _)| n == req)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "요청한 시트 `{req}`를 찾을 수 없습니다 (사용 가능한 시트: {})",
                    sheet_names.join(", ")
                )
            })?,
        None => sheets[0].clone(),
    };

    let shared_strings = match read_zip_text(&entries, bytes, "xl/sharedStrings.xml")? {
        Some(xml) => parse_shared_strings(&xml, max_shared_strings),
        None => SharedStrings::default(),
    };

    let sheet_xml = read_zip_text(&entries, bytes, &sheet_path)?
        .ok_or_else(|| format!("시트 파일 `{sheet_path}`를 찾을 수 없습니다"))?;

    let (rows, row_numbers, total_non_empty_rows, max_cols, truncated) =
        parse_worksheet(&sheet_xml, &shared_strings, max_rows, max_cols_limit)?;

    Ok(ExcelTable {
        sheet_names,
        active_sheet,
        rows,
        row_numbers,
        total_non_empty_rows,
        max_cols,
        truncated,
    })
}

/// 내보낸 엑셀에서 행 전체에 칠할 색.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowMark {
    /// 칠하지 않음
    #[default]
    None,
    /// 노란색: 사람이 확인해야 하는 행
    Check,
    /// 빨간색: 주소를 찾지 못한 행
    Missing,
}

impl RowMark {
    /// 내보내기 JSON의 `marks` 값(`"check"`, `"missing"`, 그 밖은 칠하지 않음).
    pub fn from_key(key: &str) -> Self {
        match key {
            "check" => RowMark::Check,
            "missing" => RowMark::Missing,
            _ => RowMark::None,
        }
    }

    /// `styles.xml`의 셀 서식 번호.
    fn style(self) -> Option<u8> {
        match self {
            RowMark::None => None,
            RowMark::Check => Some(2),
            RowMark::Missing => Some(3),
        }
    }
}

/// 헤더와 행 목록을 서식이 적용된 `.xlsx` 바이트로 만든다.
pub fn write_xlsx_bytes(
    sheet_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
) -> Result<Vec<u8>, String> {
    write_xlsx_bytes_marked(sheet_name, headers, rows, &[])
}

/// [`write_xlsx_bytes`]와 같고, `marks[i]`가 있으면 `rows[i]` 행 전체를 그 색으로 칠한다.
pub fn write_xlsx_bytes_marked(
    sheet_name: &str,
    headers: &[String],
    rows: &[Vec<String>],
    marks: &[RowMark],
) -> Result<Vec<u8>, String> {
    let safe_name = sanitize_sheet_name(sheet_name);

    let mut col_widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (ci, val) in row.iter().enumerate() {
            let w = display_width(val);
            if ci >= col_widths.len() {
                col_widths.resize(ci + 1, 10);
            }
            if w > col_widths[ci] {
                col_widths[ci] = w;
            }
        }
    }

    let mut sheet_xml = String::with_capacity(4096 + rows.len() * 160);
    sheet_xml.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>
"#,
    );
    if !col_widths.is_empty() {
        sheet_xml.push_str("<cols>");
        for (ci, w) in col_widths.iter().enumerate() {
            let col_num = ci + 1;
            let width = (*w as f64 + 3.0).clamp(10.0, 52.0);
            sheet_xml.push_str(&format!(
                r#"<col min="{col_num}" max="{col_num}" width="{width:.1}" customWidth="1"/>"#
            ));
        }
        sheet_xml.push_str("</cols>\n");
    }
    sheet_xml.push_str("<sheetData>\n");

    // 1행: 헤더 (style s="1")
    sheet_xml.push_str(r#"<row r="1">"#);
    for (ci, h) in headers.iter().enumerate() {
        write_inline_cell(&mut sheet_xml, ci, 1, Some(1), h);
    }
    sheet_xml.push_str("</row>\n");

    // 2행~: 데이터
    for (ri, row) in rows.iter().enumerate() {
        let r_num = ri + 2;
        sheet_xml.push_str(&format!(r#"<row r="{r_num}">"#));
        let style = marks.get(ri).copied().unwrap_or_default().style();
        let width = if style.is_some() {
            row.len().max(headers.len())
        } else {
            row.len()
        };
        for ci in 0..width {
            let val = row.get(ci).map_or("", String::as_str);
            if !val.is_empty() {
                write_inline_cell(&mut sheet_xml, ci, r_num, style, val);
            } else if let Some(s) = style {
                // 빈 칸도 칠해 행 전체가 한눈에 보이게 한다.
                sheet_xml.push_str(&format!(
                    r#"<c r="{}{r_num}" s="{s}"/>"#,
                    col_index_to_letters(ci)
                ));
            }
        }
        sheet_xml.push_str("</row>\n");
    }
    sheet_xml.push_str("</sheetData>\n");

    if !headers.is_empty() {
        let last_col = col_index_to_letters(headers.len() - 1);
        let last_row = rows.len() + 1;
        sheet_xml.push_str(&format!(r#"<autoFilter ref="A1:{last_col}{last_row}"/>"#));
        sheet_xml.push('\n');
    }
    sheet_xml.push_str("</worksheet>");

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let workbook_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="{}" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#,
        xml_escape(&safe_name)
    );

    let workbook_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="2">
    <font><sz val="11"/><name val="Malgun Gothic"/></font>
    <font><b/><sz val="11"/><color rgb="FF0F172A"/><name val="Malgun Gothic"/></font>
  </fonts>
  <fills count="5">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFE0F2FE"/><bgColor indexed="64"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFFEF3C7"/><bgColor indexed="64"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFFEE2E2"/><bgColor indexed="64"/></patternFill></fill>
  </fills>
  <borders count="2">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border><left/><right/><top/><bottom style="thin"><color rgb="FF94A3B8"/></bottom><diagonal/></border>
  </borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1"/>
    <xf numFmtId="0" fontId="0" fillId="3" borderId="0" xfId="0" applyFill="1"/>
    <xf numFmtId="0" fontId="0" fillId="4" borderId="0" xfId="0" applyFill="1"/>
  </cellXfs>
</styleSheet>"#;

    build_zip(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("xl/workbook.xml", workbook_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ])
}

/// 화면에서 내려받을 수 있는 가상 예제 `.xlsx` 파일을 생성한다.
pub fn sample_xlsx_bytes() -> Result<Vec<u8>, String> {
    let headers: Vec<String> = ["주문번호", "받는분", "연락처", "주소"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let rows: Vec<Vec<String>> = [
        [
            "ORD-1001",
            "가상상점",
            "02-0000-0001",
            "서울 종로구 세종대러209, 3층",
        ],
        [
            "ORD-1002",
            "새빛물류",
            "02-0000-0002",
            "[03171] 서울특별시 종로구 세종로 77-6 3층 공동현관 비밀번호 #1234*",
        ],
        [
            "ORD-1003",
            "누리상사",
            "02-0000-0003",
            "서울특별시 중구 세종대로 110 (태평로1가)",
        ],
        [
            "ORD-1004",
            "별빛카페",
            "02-0000-0004",
            "세종특별자치시 한누리대로 2130 2층",
        ],
        [
            "ORD-1005",
            "한빛문구",
            "02-0000-0005",
            "서울특별시 종로구 정부청사",
        ],
        [
            "ORD-1006",
            "마루유통",
            "02-0000-0006",
            "세종대로 209 서울 종로구",
        ],
        [
            "ORD-1007",
            "가림상점",
            "02-0000-0007",
            "서울특별시 종로구 세종대로 ***, ***호",
        ],
        [
            "ORD-1008",
            "가상상점",
            "02-0000-0001",
            "서울특별시 종로구 세종대로 209 3층 (세종로)",
        ],
    ]
    .into_iter()
    .map(|r| r.into_iter().map(str::to_owned).collect())
    .collect();

    write_xlsx_bytes("예제주소", &headers, &rows)
}

fn sanitize_sheet_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
        .take(31)
        .collect();
    if cleaned.trim().is_empty() {
        "정제결과".to_owned()
    } else {
        cleaned
    }
}

fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum::<usize>()
}

fn col_index_to_letters(mut col: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn cell_ref_col(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_letter = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw_letter = true;
            col = col
                .checked_mul(26)?
                .checked_add((b.to_ascii_uppercase() - b'A') as usize + 1)?;
        } else {
            break;
        }
    }
    saw_letter.then(|| col - 1)
}

fn write_inline_cell(out: &mut String, col: usize, row: usize, style: Option<u8>, text: &str) {
    let col_letters = col_index_to_letters(col);
    out.push_str(r#"<c r=""#);
    out.push_str(&col_letters);
    out.push_str(&row.to_string());
    out.push('"');
    if let Some(s) = style {
        out.push_str(&format!(r#" s="{s}""#));
    }
    out.push_str(r#" t="inlineStr"><is><t xml:space="preserve">"#);
    out.push_str(&xml_escape(text));
    out.push_str("</t></is></c>");
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 허용 제어문자만 통과시킨다.
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => {}
            _ => out.push(c),
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            out.push_str(rest);
            return out;
        };
        let entity = &rest[..semi];
        rest = &rest[semi + 1..];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            num if num.starts_with("#x") || num.starts_with("#X") => {
                if let Some(ch) = u32::from_str_radix(&num[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    out.push(ch);
                }
            }
            num if num.starts_with('#') => {
                if let Some(ch) = num[1..].parse::<u32>().ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            other => {
                out.push('&');
                out.push_str(other);
                out.push(';');
            }
        }
    }
    out.push_str(rest);
    out
}

// ── 최소 ZIP 읽기/쓰기 ────────────────────────────────────────────────────────

struct ZipEntry {
    method: u16,
    comp_size: usize,
    uncomp_size: usize,
    local_offset: usize,
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let s: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(s))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}

fn parse_zip_entries(bytes: &[u8]) -> Result<HashMap<String, ZipEntry>, String> {
    if bytes.len() < 22 || !is_xlsx_bytes(bytes) {
        return Err("올바른 .xlsx(ZIP) 형식이 아닙니다".to_owned());
    }
    // End of Central Directory (PK\x05\x06)를 끝에서 최대 65KB 범위로 역탐색한다.
    let min_pos = bytes.len().saturating_sub(22 + 65535);
    let mut eocd = None;
    let mut pos = bytes.len() - 22;
    loop {
        if bytes.get(pos..pos + 4) == Some(b"PK\x05\x06") {
            let comment_len = read_u16_le(bytes, pos + 20).unwrap_or(0) as usize;
            if pos + 22 + comment_len == bytes.len() {
                eocd = Some(pos);
                break;
            }
        }
        if pos == min_pos {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd.ok_or_else(|| "ZIP 중앙 디렉터리 끝(EOCD)을 찾을 수 없습니다".to_owned())?;
    let total_entries = read_u16_le(bytes, eocd + 10).unwrap_or(0) as usize;
    let cd_size = read_u32_le(bytes, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16).unwrap_or(0) as usize;

    if total_entries > MAX_ZIP_ENTRIES {
        return Err("ZIP 항목 수가 허용 한도를 넘었습니다".to_owned());
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| "ZIP 중앙 디렉터리 범위가 잘못되었습니다".to_owned())?;

    let mut map = HashMap::with_capacity(total_entries);
    let mut p = cd_offset;
    for _ in 0..total_entries {
        if p + 46 > cd_end || bytes.get(p..p + 4) != Some(b"PK\x01\x02") {
            return Err("ZIP 중앙 디렉터리 항목이 손상되었습니다".to_owned());
        }
        let method = read_u16_le(bytes, p + 10).ok_or("ZIP 헤더 손상")?;
        let comp_size = read_u32_le(bytes, p + 20).ok_or("ZIP 헤더 손상")? as usize;
        let uncomp_size = read_u32_le(bytes, p + 24).ok_or("ZIP 헤더 손상")? as usize;
        let name_len = read_u16_le(bytes, p + 28).ok_or("ZIP 헤더 손상")? as usize;
        let extra_len = read_u16_le(bytes, p + 30).ok_or("ZIP 헤더 손상")? as usize;
        let comment_len = read_u16_le(bytes, p + 32).ok_or("ZIP 헤더 손상")? as usize;
        let local_offset = read_u32_le(bytes, p + 42).ok_or("ZIP 헤더 손상")? as usize;

        let name_start = p + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|&e| e <= cd_end)
            .ok_or("ZIP 파일 이름 범위 오류")?;
        let raw_name = std::str::from_utf8(&bytes[name_start..name_end])
            .map_err(|_| "ZIP 파일 이름이 UTF-8이 아닙니다".to_owned())?;
        let norm_name = raw_name.trim_start_matches('/').replace('\\', "/");

        p = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .filter(|&e| e <= cd_end)
            .ok_or("ZIP 항목 길이 오류")?;

        map.insert(
            norm_name,
            ZipEntry {
                method,
                comp_size,
                uncomp_size,
                local_offset,
            },
        );
    }
    Ok(map)
}

fn read_zip_text(
    entries: &HashMap<String, ZipEntry>,
    bytes: &[u8],
    path: &str,
) -> Result<Option<String>, String> {
    let key = path.trim_start_matches('/');
    let Some(entry) = entries.get(key).or_else(|| {
        entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }) else {
        return Ok(None);
    };

    if entry.uncomp_size > MAX_ENTRY_UNCOMPRESSED {
        return Err(format!(
            "항목 `{key}`의 압축 해제 크기가 한도(32MB)를 넘습니다"
        ));
    }

    let lo = entry.local_offset;
    if lo + 30 > bytes.len() || bytes.get(lo..lo + 4) != Some(b"PK\x03\x04") {
        return Err(format!("ZIP 로컬 헤더가 손상되었습니다 (`{key}`)"));
    }
    let name_len = read_u16_le(bytes, lo + 26).ok_or("로컬 헤더 손상")? as usize;
    let extra_len = read_u16_le(bytes, lo + 28).ok_or("로컬 헤더 손상")? as usize;
    let data_start = lo
        .checked_add(30)
        .and_then(|v| v.checked_add(name_len))
        .and_then(|v| v.checked_add(extra_len))
        .ok_or("로컬 헤더 오프셋 오류")?;
    let data_end = data_start
        .checked_add(entry.comp_size)
        .filter(|&e| e <= bytes.len())
        .ok_or("압축 데이터 범위 오류")?;
    let compressed = &bytes[data_start..data_end];

    let raw = match entry.method {
        0 => compressed.to_vec(),
        8 => {
            let mut decoder = DeflateDecoder::new(compressed);
            let mut out = Vec::with_capacity(entry.uncomp_size.min(1024 * 1024));
            let mut limited = (&mut decoder).take((MAX_ENTRY_UNCOMPRESSED + 1) as u64);
            limited
                .read_to_end(&mut out)
                .map_err(|e| format!("ZIP Deflate 해제 실패 (`{key}`): {e}"))?;
            if out.len() > MAX_ENTRY_UNCOMPRESSED {
                return Err(format!(
                    "항목 `{key}`의 압축 해제 크기가 한도(32MB)를 넘습니다"
                ));
            }
            out
        }
        other => {
            return Err(format!(
                "지원하지 않는 ZIP 압축 방식입니다 (method={other})"
            ));
        }
    };

    let text = String::from_utf8(raw)
        .map_err(|_| format!("XML 항목 `{key}`가 올바른 UTF-8이 아닙니다"))?;
    Ok(Some(text))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_zip(files: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    struct CdRecord {
        name: Vec<u8>,
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        offset: u32,
    }

    let mut out = Vec::with_capacity(8192);
    let mut records = Vec::with_capacity(files.len());

    for &(name, data) in files {
        let offset = u32::try_from(out.len()).map_err(|_| "ZIP 크기 한도 초과")?;
        let crc = crc32(data);
        let uncomp_size = u32::try_from(data.len()).map_err(|_| "ZIP 항목 크기 한도 초과")?;

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(data)
            .map_err(|e| format!("ZIP 압축 실패: {e}"))?;
        let compressed = enc
            .finish()
            .map_err(|e| format!("ZIP 압축 마무리 실패: {e}"))?;
        let comp_size = u32::try_from(compressed.len()).map_err(|_| "ZIP 압축 크기 한도 초과")?;
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "파일 이름 길이 초과")?;

        // Local file header
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // method = deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        records.push(CdRecord {
            name: name_bytes.to_vec(),
            crc,
            comp_size,
            uncomp_size,
            offset,
        });
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| "ZIP 크기 한도 초과")?;
    for rec in &records {
        let name_len = rec.name.len() as u16;
        out.extend_from_slice(b"PK\x01\x02");
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // method = deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&rec.crc.to_le_bytes());
        out.extend_from_slice(&rec.comp_size.to_le_bytes());
        out.extend_from_slice(&rec.uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        out.extend_from_slice(&0u32.to_le_bytes()); // external attr
        out.extend_from_slice(&rec.offset.to_le_bytes());
        out.extend_from_slice(&rec.name);
    }
    let cd_size = u32::try_from(out.len()).map_err(|_| "ZIP 크기 한도 초과")? - cd_offset;
    let count = records.len() as u16;

    // End of Central Directory
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}

// ── 최소 OOXML 파서 (선형 스캔, 외부 XML 크레이트 불필요) ────────────────────

fn extract_attr<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let kbytes = key.as_bytes();
    let mut i = 0;
    while i + kbytes.len() + 2 < bytes.len() {
        if bytes[i..].starts_with(kbytes) {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after = i + kbytes.len();
            if prev_ok && bytes.get(after) == Some(&b'=') {
                let quote = *bytes.get(after + 1)?;
                if quote == b'"' || quote == b'\'' {
                    let val_start = after + 2;
                    let rel_end = bytes[val_start..].iter().position(|&b| b == quote)?;
                    return Some(&tag[val_start..val_start + rel_end]);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_workbook_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<Relationship") {
        rest = &rest[pos + 1..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if let (Some(id), Some(target)) = (extract_attr(tag, "Id"), extract_attr(tag, "Target")) {
            let target = xml_unescape(target);
            let norm = if let Some(stripped) = target.strip_prefix('/') {
                stripped.to_owned()
            } else if target.starts_with("xl/") {
                target
            } else {
                format!("xl/{target}")
            };
            map.insert(xml_unescape(id), norm);
        }
    }
    map
}

fn parse_workbook_sheets(xml: &str, rels: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = xml;
    let mut idx = 1usize;
    while let Some(pos) = rest.find("<sheet") {
        let after = &rest[pos + 6..];
        let is_sheet_tag = after
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_whitespace());
        rest = after;
        if !is_sheet_tag {
            continue;
        }
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if let Some(name) = extract_attr(tag, "name") {
            let path = extract_attr(tag, "r:id")
                .and_then(|rid| rels.get(&xml_unescape(rid)))
                .cloned()
                .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
            out.push((xml_unescape(name), path));
            idx += 1;
        }
    }
    out
}

fn collect_t_runs(fragment: &str) -> String {
    let mut out = String::new();
    let mut rest = fragment;
    while let Some(pos) = rest.find("<t") {
        let after = &rest[pos + 2..];
        let ok = after
            .as_bytes()
            .first()
            .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace() || *b == b'/');
        if !ok {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
            continue;
        }
        let content = &after[gt + 1..];
        let Some(close) = content.find("</t>") else {
            break;
        };
        out.push_str(&xml_unescape(&content[..close]));
        rest = &content[close + 4..];
    }
    out
}

/// `xl/sharedStrings.xml`에서 읽은 공유 문자열. 한도를 넘는 항목은 담지 않고 `overflow`로 표시한다.
#[derive(Debug, Default)]
struct SharedStrings {
    items: Vec<String>,
    /// 한도를 넘어 담지 못한 항목이 있는지
    overflow: bool,
    /// 담을 수 있는 최대 개수
    limit: usize,
}

/// 공유 문자열을 한도(`max_shared_strings`)까지만 담는다. 한도를 넘는 항목은 버리지 않고
/// 표시만 해 두었다가, 셀이 그 항목을 참조하면 [`parse_worksheet`]가 위치와 함께 오류를 낸다.
fn parse_shared_strings(xml: &str, max_shared_strings: usize) -> SharedStrings {
    let mut out = Vec::new();
    let mut overflow = false;
    let mut rest = xml;
    while let Some(pos) = rest.find("<si") {
        let after = &rest[pos + 3..];
        let ok = after
            .as_bytes()
            .first()
            .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace());
        if !ok {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        let body = &after[gt + 1..];
        let Some(close) = body.find("</si>") else {
            break;
        };
        if out.len() >= max_shared_strings {
            overflow = true;
            break;
        }
        out.push(collect_t_runs(&body[..close]));
        rest = &body[close + 5..];
    }
    SharedStrings {
        items: out,
        overflow,
        limit: max_shared_strings,
    }
}

fn extract_tag_text<'a>(fragment: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = fragment.find(&open)?;
    let after = &fragment[start + open.len()..];
    let gt = after.find('>')?;
    if after[..gt].ends_with('/') {
        return Some("");
    }
    let body = &after[gt + 1..];
    let end = body.find(&close)?;
    Some(&body[..end])
}

#[allow(clippy::type_complexity)]
fn parse_worksheet(
    xml: &str,
    shared_strings: &SharedStrings,
    max_rows: usize,
    max_cols_limit: usize,
) -> Result<(Vec<Vec<String>>, Vec<usize>, usize, usize, bool), String> {
    let mut rows = Vec::new();
    let mut row_numbers = Vec::new();
    let mut last_row_no = 0usize;
    let mut total_non_empty = 0usize;
    let mut max_cols = 0usize;
    let mut truncated = false;
    let mut table_bytes = 0usize;

    let mut rest = xml;
    while let Some(pos) = rest.find("<row") {
        let after = &rest[pos + 4..];
        let ok = after
            .as_bytes()
            .first()
            .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace());
        if !ok {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        // `r` 속성이 없으면 바로 앞 행의 다음 번호로 본다.
        let row_no = extract_attr(&after[..gt], "r")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(last_row_no + 1);
        last_row_no = row_no;
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
            continue;
        }
        let body = &after[gt + 1..];
        let Some(close) = body.find("</row>") else {
            break;
        };
        let row_body = &body[..close];
        rest = &body[close + 6..];
        // `max_rows`를 넘은 행은 결과에 담지 않고 개수만 센다(처리 한도 초과 경고용).
        let beyond_max_rows = rows.len() >= max_rows;

        let mut cells: Vec<String> = Vec::new();
        let mut crest = row_body;
        while let Some(cpos) = crest.find("<c") {
            let cafter = &crest[cpos + 2..];
            let cok = cafter
                .as_bytes()
                .first()
                .is_some_and(|b| *b == b'>' || b.is_ascii_whitespace());
            if !cok {
                crest = cafter;
                continue;
            }
            let Some(cgt) = cafter.find('>') else {
                break;
            };
            let ctag = &cafter[..cgt];
            let self_closing = ctag.ends_with('/');
            let (cbody, next) = if self_closing {
                ("", &cafter[cgt + 1..])
            } else {
                let inner = &cafter[cgt + 1..];
                let Some(cclose) = inner.find("</c>") else {
                    break;
                };
                (&inner[..cclose], &inner[cclose + 4..])
            };
            crest = next;

            let cell_ref = extract_attr(ctag, "r");
            let col_idx = cell_ref.and_then(cell_ref_col).unwrap_or(cells.len());

            let cell_type = extract_attr(ctag, "t").unwrap_or("");
            let value = match cell_type {
                "s" => {
                    let raw_v = extract_tag_text(cbody, "v").unwrap_or("").trim();
                    let idx = raw_v.parse::<usize>().map_err(|_| {
                        let loc = cell_ref.unwrap_or("?");
                        format!("엑셀 {row_no}행 {loc} 셀의 공유 문자열 인덱스가 올바르지 않습니다 ({raw_v:?})")
                    })?;
                    match shared_strings.items.get(idx) {
                        Some(v) => v.clone(),
                        // 결과에 담지 않는 행이면 비어 있지 않다는 것만 남긴다.
                        None if shared_strings.overflow && beyond_max_rows => "?".to_owned(),
                        None if shared_strings.overflow => {
                            let loc = cell_ref.unwrap_or("?");
                            return Err(format!(
                                "엑셀 {row_no}행 {loc} 셀이 공유 문자열 지원 한도({}개)를 넘는 항목({}번째)을 참조합니다",
                                shared_strings.limit,
                                idx + 1
                            ));
                        }
                        None => {
                            let loc = cell_ref.unwrap_or("?");
                            return Err(format!(
                                "엑셀 {row_no}행 {loc} 셀의 공유 문자열 인덱스({idx})가 범위를 벗어났습니다 (전체 {}개)",
                                shared_strings.items.len()
                            ));
                        }
                    }
                }
                "inlineStr" => collect_t_runs(cbody),
                "str" | "e" => extract_tag_text(cbody, "v")
                    .map(xml_unescape)
                    .unwrap_or_default(),
                "b" => match extract_tag_text(cbody, "v").map(str::trim) {
                    Some("1") => "TRUE".to_owned(),
                    Some("0") => "FALSE".to_owned(),
                    _ => String::new(),
                },
                _ => {
                    let raw = extract_tag_text(cbody, "v")
                        .map(str::trim)
                        .unwrap_or_default();
                    if let Some(int_part) = raw.strip_suffix(".0") {
                        int_part.to_owned()
                    } else {
                        raw.to_owned()
                    }
                }
            };
            if col_idx >= max_cols_limit {
                // 서식만 있는 빈 셀은 한도 밖이어도 잃는 값이 없으므로 건너뛴다.
                if value.is_empty() {
                    continue;
                }
                let loc = cell_ref
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{}{row_no}", col_index_to_letters(col_idx)));
                return Err(format!(
                    "엑셀 {row_no}행 {loc} 셀이 지원 열 한도({max_cols_limit}열)를 넘었습니다 ({}번째 열)",
                    col_idx + 1
                ));
            }
            if cells.len() <= col_idx {
                cells.resize(col_idx + 1, String::new());
            }
            if !beyond_max_rows {
                if let Some(n) = overlong_cell_chars(&value) {
                    let loc = cell_ref
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{}{row_no}", col_index_to_letters(col_idx)));
                    return Err(format!(
                        "엑셀 {row_no}행 {loc} 셀 길이({n}자)가 지원 한도({MAX_CELL_CHARS}자)를 넘었습니다"
                    ));
                }
                table_bytes += value.len();
                if table_bytes > MAX_TABLE_BYTES {
                    return Err(format!(
                        "엑셀 시트를 펼친 내용이 지원 한도({}MB)를 넘었습니다 ({row_no}행에서 중단). 파일을 나눠 주세요",
                        MAX_TABLE_BYTES / (1024 * 1024)
                    ));
                }
            }
            // 원본 셀 값의 앞뒤 공백과 줄바꿈은 내보내기 보존을 위해 그대로 유지한다.
            cells[col_idx] = value;
        }

        while cells.last().is_some_and(String::is_empty) {
            cells.pop();
        }
        if cells.iter().all(|s| s.trim().is_empty()) {
            continue;
        }
        total_non_empty += 1;
        if cells.len() > max_cols {
            max_cols = cells.len();
        }
        if rows.len() < max_rows {
            rows.push(cells);
            row_numbers.push(row_no);
        } else {
            truncated = true;
        }
    }

    Ok((rows, row_numbers, total_non_empty, max_cols, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xlsx_round_trip_preserves_korean_xml_entities_and_gaps() {
        let headers = vec![
            "주문번호".to_owned(),
            "상호&메모".to_owned(),
            "주소".to_owned(),
        ];
        let rows = vec![
            vec![
                "ORD-1".to_owned(),
                "A&B <테스트>".to_owned(),
                "서울특별시 가상구 가나다로 15-3, 3층".to_owned(),
            ],
            vec![
                "ORD-2".to_owned(),
                String::new(),
                "세종특별자치시 하늘대로 50".to_owned(),
            ],
        ];
        let bytes = write_xlsx_bytes("테스트시트", &headers, &rows).unwrap();
        assert!(is_xlsx_bytes(&bytes));

        let table = read_xlsx_rows(&bytes, None, 100).unwrap();
        assert_eq!(table.sheet_names, vec!["테스트시트"]);
        assert_eq!(table.active_sheet, "테스트시트");
        assert_eq!(table.total_non_empty_rows, 3);
        assert_eq!(table.max_cols, 3);
        assert_eq!(table.rows[0], headers);
        assert_eq!(table.rows[1], rows[0]);
        assert_eq!(table.rows[2], rows[1]);
        assert!(!table.truncated);
    }

    #[test]
    fn marked_rows_are_filled_across_the_whole_row() {
        let headers: Vec<String> = ["주문번호", "받는분", "주소"].map(str::to_owned).to_vec();
        let rows = vec![
            vec![
                "ORD-1".to_owned(),
                "가상상점".to_owned(),
                "은하로 1".to_owned(),
            ],
            vec!["ORD-2".to_owned(), String::new(), "미리내로 2".to_owned()],
            vec!["ORD-3".to_owned()],
        ];
        let marks = [RowMark::None, RowMark::Check, RowMark::Missing];
        let bytes = write_xlsx_bytes_marked("색칠", &headers, &rows, &marks).unwrap();
        let entries = parse_zip_entries(&bytes).unwrap();
        let sheet = read_zip_text(&entries, &bytes, "xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap();
        assert!(sheet.contains(r#"<c r="A2" t="inlineStr">"#), "{sheet}");
        assert!(sheet.contains(r#"<c r="B3" s="2"/>"#), "{sheet}");
        assert!(
            sheet.contains(r#"<c r="C3" s="2" t="inlineStr">"#),
            "{sheet}"
        );
        assert!(sheet.contains(r#"<c r="C4" s="3"/>"#), "{sheet}");
        // 색을 칠해도 값은 그대로 읽힌다.
        let table = read_xlsx_rows(&bytes, None, 100).unwrap();
        assert_eq!(table.rows[2], rows[1]);
        assert_eq!(RowMark::from_key("check"), RowMark::Check);
        assert_eq!(RowMark::from_key("엉뚱한 값"), RowMark::None);
    }

    #[test]
    fn sample_xlsx_generates_and_parses_cleanly() {
        let bytes = sample_xlsx_bytes().unwrap();
        let table = read_xlsx_rows(&bytes, None, 100).unwrap();
        assert_eq!(table.active_sheet, "예제주소");
        assert_eq!(table.rows.len(), 9);
    }

    fn build_custom_xlsx(sheets: &[(&str, &str)], shared_strings_xml: Option<&str>) -> Vec<u8> {
        let mut sheet_entries_xml = String::new();
        let mut rel_entries_xml = String::new();
        let mut ct_overrides = String::new();
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();

        for (idx, (name, xml)) in sheets.iter().enumerate() {
            let n = idx + 1;
            let rid = format!("rId{n}");
            sheet_entries_xml.push_str(&format!(
                r#"<sheet name="{}" sheetId="{n}" r:id="{rid}"/>"#,
                xml_escape(name)
            ));
            rel_entries_xml.push_str(&format!(
                r#"<Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
            ));
            ct_overrides.push_str(&format!(
                r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
            ));
            files.push((
                format!("xl/worksheets/sheet{n}.xml"),
                xml.as_bytes().to_vec(),
            ));
        }

        let wb = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheet_entries_xml}</sheets></workbook>"#
        );
        let rels = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel_entries_xml}</Relationships>"#
        );
        let ct = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{ct_overrides}</Types>"#
        );

        files.push(("[Content_Types].xml".to_owned(), ct.into_bytes()));
        files.push(("xl/workbook.xml".to_owned(), wb.into_bytes()));
        files.push(("xl/_rels/workbook.xml.rels".to_owned(), rels.into_bytes()));
        if let Some(ss) = shared_strings_xml {
            files.push(("xl/sharedStrings.xml".to_owned(), ss.as_bytes().to_vec()));
        }
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        build_zip(&refs).unwrap()
    }

    #[test]
    fn rejects_missing_requested_sheet_and_lists_available_sheets() {
        let s1 = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>안내문</t></is></c></row></sheetData></worksheet>"#;
        let s2 = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>가나다로 12</t></is></c></row></sheetData></worksheet>"#;
        let bytes = build_custom_xlsx(&[("안내", s1), ("고객_12월", s2)], None);

        // 시트를 지정하지 않으면 기존대로 첫 시트를 읽는다.
        let default_sheet = read_xlsx_rows(&bytes, None, 10).unwrap();
        assert_eq!(default_sheet.active_sheet, "안내");

        // 없는 시트 이름을 지정하면 첫 시트로 대체하지 않고 사용 가능한 시트 목록과 함께 오류를 낸다.
        let err = read_xlsx_rows(&bytes, Some("고객"), 10)
            .err()
            .expect("missing sheet must fail");
        assert!(err.contains("고객"), "{err}");
        assert!(err.contains("안내") && err.contains("고객_12월"), "{err}");

        // 정확한 시트 이름을 지정하면 해당 시트를 읽는다.
        let ok = read_xlsx_rows(&bytes, Some("고객_12월"), 10).unwrap();
        assert_eq!(ok.active_sheet, "고객_12월");
        assert_eq!(ok.rows[0][0], "가나다로 12");
    }

    #[test]
    fn rejects_column_limit_and_shared_string_limit_with_location() {
        // 513번째 열 (col_idx = 512, 열 문자 "SR") → 행·셀 위치와 함께 오류
        let col513 = col_index_to_letters(MAX_COLS);
        let wide_sheet = format!(
            r#"<worksheet><sheetData><row r="2"><c r="{col513}2" t="inlineStr"><is><t>초과셀</t></is></c></row></sheetData></worksheet>"#
        );
        let wide_xlsx = build_custom_xlsx(&[("넓은시트", &wide_sheet)], None);
        let err = read_xlsx_rows(&wide_xlsx, None, 10)
            .err()
            .expect("col 513 must fail");
        assert!(err.contains("2행") && err.contains(&col513), "{err}");
        assert!(err.contains("512열"), "{err}");

        // 서식만 있는 빈 셀은 한도 밖에 있어도 잃는 값이 없으므로 읽기를 막지 않는다.
        let styled_sheet = format!(
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>가나다로 12</t></is></c><c r="{col513}1" s="3"/></row></sheetData></worksheet>"#
        );
        let styled_xlsx = build_custom_xlsx(&[("서식", &styled_sheet)], None);
        let styled = read_xlsx_rows(&styled_xlsx, None, 10).unwrap();
        assert_eq!(styled.rows, vec![vec!["가나다로 12".to_owned()]]);

        // 공유 문자열 한도 초과: 한도 안의 항목만 참조하면 그대로 읽는다.
        let ss_xml = r#"<sst><si><t>A</t></si><si><t>B</t></si><si><t>C</t></si></sst>"#;
        let simple_sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#;
        let ss_xlsx = build_custom_xlsx(&[("시트1", simple_sheet)], Some(ss_xml));
        let within = read_xlsx_rows_with_limits(&ss_xlsx, None, 10, MAX_COLS, 2).unwrap();
        assert_eq!(within.rows[0][0], "A");

        // 한도 밖 항목을 참조하는 셀은 빈 값으로 넘기지 않고 위치·한도·순번과 함께 오류를 낸다.
        let over_sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="B2" t="s"><v>2</v></c></row></sheetData></worksheet>"#;
        let over_xlsx = build_custom_xlsx(&[("시트1", over_sheet)], Some(ss_xml));
        let ss_err = read_xlsx_rows_with_limits(&over_xlsx, None, 10, MAX_COLS, 2)
            .err()
            .expect("shared string limit must fail");
        assert!(
            ss_err.contains("지원 한도(2개)") && ss_err.contains("3번째") && ss_err.contains("B2"),
            "{ss_err}"
        );

        // 결과에 담지 않는 행(`max_rows` 초과)은 개수만 세므로 한도 밖 참조로 실패하지 않는다.
        let counted = read_xlsx_rows_with_limits(&over_xlsx, None, 1, MAX_COLS, 2).unwrap();
        assert_eq!(counted.rows.len(), 1);
        assert_eq!(counted.total_non_empty_rows, 2);
        assert!(counted.truncated);

        // 존재하지 않는 공유 문자열 인덱스 참조 → 빈 값으로 넘기지 않고 오류
        let bad_idx_sheet = r#"<worksheet><sheetData><row r="3"><c r="B3" t="s"><v>9</v></c></row></sheetData></worksheet>"#;
        let bad_idx_xlsx = build_custom_xlsx(&[("시트1", bad_idx_sheet)], Some(ss_xml));
        let idx_err = read_xlsx_rows(&bad_idx_xlsx, None, 10)
            .err()
            .expect("out-of-range shared string index must fail");
        assert!(
            idx_err.contains("3행") && idx_err.contains("B3"),
            "{idx_err}"
        );
    }

    #[test]
    fn rejects_overlong_cell_but_only_in_rows_that_are_kept() {
        let long = "가".repeat(MAX_CELL_CHARS + 1);
        let sheet = format!(
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>가나다로 12</t></is></c></row><row r="2"><c r="C2" t="inlineStr"><is><t>{long}</t></is></c></row></sheetData></worksheet>"#
        );
        let bytes = build_custom_xlsx(&[("시트1", &sheet)], None);
        let err = read_xlsx_rows(&bytes, None, 10)
            .err()
            .expect("overlong cell must fail");
        assert!(
            err.contains("2행") && err.contains("C2") && err.contains("셀 길이"),
            "{err}"
        );
        // 결과에 담지 않는 행은 개수만 센다.
        let counted = read_xlsx_rows(&bytes, None, 1).unwrap();
        assert_eq!(counted.total_non_empty_rows, 2);
    }

    #[test]
    fn preserves_leading_trailing_spaces_and_embedded_newlines_in_xlsx() {
        let headers = vec![
            " 고객명 ".to_owned(),
            "메모\n(줄바꿈)".to_owned(),
            "주소".to_owned(),
        ];
        let rows = vec![vec![
            "  가상상점  ".to_owned(),
            "1줄 메모\n2줄 메모".to_owned(),
            "  서울특별시 가상구 가나다로 15-3  ".to_owned(),
        ]];
        let bytes = write_xlsx_bytes("원본보존", &headers, &rows).unwrap();
        let table = read_xlsx_rows(&bytes, None, 100).unwrap();
        assert_eq!(table.rows[0], headers);
        assert_eq!(table.rows[1], rows[0]);
    }
}
