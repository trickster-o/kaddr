//! 파일 해석·일괄 정제·엑셀 내보내기 API.

use super::*;

pub(super) fn parse_encoding_param(s: Option<&str>) -> TextEncoding {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        Some("utf8" | "utf-8") => TextEncoding::Utf8,
        Some("cp949" | "euc-kr" | "euckr") => TextEncoding::Cp949,
        _ => TextEncoding::Auto,
    }
}

pub(super) fn parse_bool_param(s: Option<&str>) -> bool {
    matches!(s, Some("1" | "true" | "yes"))
}

pub(super) fn write_encoding_errors_json(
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

/// 업로드된 바이트를 엑셀(`.xlsx`) 또는 UTF-8/CP949 텍스트로 자동 디코딩하고, 미리보기(최대 8행)와 열 목록을 돌려준다.
pub(super) fn api_decode(body: &[u8], query: &str) -> Response {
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

pub(super) fn api_batch(body: &[u8], query: &str, state: &AppState) -> Response {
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
pub(super) fn api_export_xlsx(body: &[u8], query: &str) -> Response {
    let first_non_ws = body.iter().find(|b| !b.is_ascii_whitespace()).copied();
    let mut marks = Vec::new();
    let (headers, rows) = if first_non_ws == Some(b'{') {
        let Ok(text) = std::str::from_utf8(body) else {
            return Response::error(
                400,
                "Bad Request",
                "내보내기 JSON이 올바른 UTF-8이 아닙니다",
            );
        };
        match parse_export_table_json(text) {
            Ok(table) if !table.headers.is_empty() => {
                marks = table
                    .marks
                    .iter()
                    .map(|k| excel::RowMark::from_key(k))
                    .collect();
                (table.headers, table.rows)
            }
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
    match excel::write_xlsx_bytes_marked(&sheet, &headers, &rows, &marks) {
        Ok(bytes) => Response::xlsx("barojuso-result.xlsx", bytes),
        Err(msg) => Response::error(500, "Internal Server Error", &msg),
    }
}

pub(super) fn api_sample_xlsx() -> Response {
    match excel::sample_xlsx_bytes() {
        Ok(bytes) => Response::xlsx("barojuso-sample.xlsx", bytes),
        Err(msg) => Response::error(500, "Internal Server Error", &msg),
    }
}
