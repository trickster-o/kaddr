//! 내 사전 API와 작업 기록 API.

use super::*;

pub(super) fn api_dict_list(state: &AppState) -> Response {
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

pub(super) fn api_dict_upsert(body: &[u8], state: &AppState) -> Response {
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

pub(super) fn api_dict_delete(query: &str, body: &[u8], state: &AppState) -> Response {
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
pub(super) fn api_audit(body: &[u8], state: &AppState) -> Response {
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

pub(super) fn api_dict_export(state: &AppState) -> Response {
    let tsv = {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        guard.to_tsv()
    };
    Response::tsv("barojuso-dict.tsv", tsv.into_bytes())
}

pub(super) fn write_dict_entry_json(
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
