//! 단건 조회·자동완성·추천과 서버 정보 API.

use super::*;

pub(super) fn api_info(state: &AppState) -> Response {
    let (db, stats, load_ms, is_sample) = {
        let g = state.live.read().unwrap_or_else(|e| e.into_inner());
        (Arc::clone(&g.db), g.stats, g.load_ms, g.is_sample)
    };
    let meta = db.meta();
    let (dict_count, dict_path) = {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        (
            guard.entries().len(),
            guard
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )
    };
    let backup = state.cache_path.as_deref().and_then(update::inspect_backup);
    let built_at_str = meta.built_at.map(update::format_unix_utc);
    let checksum_str = meta.body_checksum.map(|c| format!("{c:016x}"));
    let cache_path_str = state
        .cache_path
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    // 첫 설정 화면: 캐시를 둘 위치는 정했지만 아직 주소DB를 넣지 않은 상태
    let needs_setup = state.cache_path.is_some() && stats.road_addresses == 0;
    let from_cache = state.from_cache || (state.cache_path.is_some() && !needs_setup);

    let mut out = Vec::with_capacity(512);
    let _ = out.write_all(b"{\"app\":\"barojuso\",\"version\":");
    let _ = write_json_str(&mut out, env!("CARGO_PKG_VERSION"));
    let _ = out.write_all(b",\"source\":");
    let _ = write_json_str(&mut out, &state.source_label);
    let _ = out.write_all(b",\"cache_path\":");
    let _ = write_json_str(&mut out, &cache_path_str);
    let _ = out.write_all(b",\"dict_path\":");
    let _ = write_json_str(&mut out, &dict_path);
    let _ = out.write_all(b",\"audit_path\":");
    let audit_path = state
        .audit
        .as_ref()
        .map(|log| log.path().display().to_string());
    let _ = write_json_opt_str(&mut out, audit_path.as_deref());
    let _ = out.write_all(b",\"base_date\":");
    let _ = write_json_opt_str(&mut out, meta.base_date.as_deref());
    let _ = out.write_all(b",\"base_date_label\":");
    let _ = write_json_str(&mut out, meta.base_date_label());
    let _ = out.write_all(b",\"built_at\":");
    let _ = write_json_opt_str(&mut out, built_at_str.as_deref());
    let _ = out.write_all(b",\"body_checksum\":");
    let _ = write_json_opt_str(&mut out, checksum_str.as_deref());
    let _ = out.write_all(b",\"backup_base_date\":");
    let _ = write_json_opt_str(
        &mut out,
        backup.as_ref().and_then(|b| b.meta.base_date.as_deref()),
    );
    let _ = out.write_all(b",\"backup_base_date_label\":");
    let _ = write_json_opt_str(&mut out, backup.as_ref().map(|b| b.meta.base_date_label()));
    let _ = write!(
        out,
        ",\"cache_version\":{},\"can_update\":{},\"has_backup\":{},\"dict_count\":{dict_count},\"from_cache\":{from_cache},\"needs_setup\":{needs_setup},\"load_ms\":{load_ms},\"is_sample\":{is_sample},\"stats\":{{\"road_codes\":{},\"road_addresses\":{},\"jibuns\":{},\"extra_infos\":{},\"orphan_addresses\":{}}}}}",
        meta.cache_version,
        state.cache_path.is_some(),
        backup.is_some(),
        stats.road_codes,
        stats.road_addresses,
        stats.jibuns,
        stats.extra_infos,
        stats.orphan_addresses
    );
    Response::json(200, "OK", out)
}

pub(super) fn api_search(raw: &str, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();

    if !query.is_empty() {
        let guard = state.dict.read().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.find(&db, query) {
            let elapsed_us = started.elapsed().as_micros();
            let mut out = Vec::with_capacity(1024);
            let _ = write_dict_hit_json(
                &mut out,
                query,
                hit.entry,
                Some(hit.address),
                &hit.detail_text,
                hit.detail.as_ref(),
                hit.prefix_match,
                Some(elapsed_us),
                None,
            );
            return Response::json(200, "OK", out);
        }
    }

    let result = db.search(query);
    let suggestions = if result.status == Status::NotFound && !query.is_empty() {
        db.suggest(query, 5)
    } else {
        Vec::new()
    };
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = write_rich_result_json(
        &mut out,
        &db,
        query,
        &result,
        &suggestions,
        Some(elapsed_us),
        None,
        false,
    );
    Response::json(200, "OK", out)
}

pub(super) fn api_autocomplete(raw: &str, limit: usize, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();
    let items = db.autocomplete(query, limit);
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"query\":");
    let _ = write_json_str(&mut out, query);
    let _ = write!(out, ",\"elapsed_us\":{elapsed_us},\"items\":[");
    for (i, entry) in items.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b",");
        }
        let road = entry.road_address();
        let jibun = entry.jibun_address();
        let eng = entry.english_road_address();
        let mgmt = entry.mgmt_no();
        let bldg = if !entry.building_name().is_empty() {
            entry.building_name()
        } else {
            entry.building_name_registry()
        };
        let _ = out.write_all(b"{\"road_address\":");
        let _ = write_json_str(&mut out, &road);
        let _ = out.write_all(b",\"jibun_address\":");
        let _ = write_json_opt_str(&mut out, jibun.as_deref());
        let _ = out.write_all(b",\"english_address\":");
        let _ = write_json_str(&mut out, &eng);
        let _ = out.write_all(b",\"postal_code\":");
        let _ = write_json_str(&mut out, entry.postal_code());
        let _ = out.write_all(b",\"building_name\":");
        let _ = write_json_str(&mut out, bldg);
        let _ = out.write_all(b",\"mgmt_no\":");
        let _ = write_json_str(&mut out, &mgmt);
        let _ = out.write_all(b",\"sido\":");
        let _ = write_json_str(&mut out, entry.sido());
        let _ = out.write_all(b",\"sigungu\":");
        let _ = write_json_str(&mut out, entry.sigungu());
        let _ = out.write_all(b",\"road_name\":");
        let _ = write_json_str(&mut out, entry.road_name());
        let _ = out.write_all(b"}");
    }
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

pub(super) fn api_suggest(raw: &str, limit: usize, state: &AppState) -> Response {
    let query = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let started = Instant::now();
    let db = state.current_db();
    let suggestions = db.suggest(query, limit);
    let elapsed_us = started.elapsed().as_micros();

    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"query\":");
    let _ = write_json_str(&mut out, query);
    let _ = write!(out, ",\"elapsed_us\":{elapsed_us},\"suggestions\":[");
    let _ = write_suggestions_json(&mut out, &db, query, &suggestions);
    let _ = out.write_all(b"]}");
    Response::json(200, "OK", out)
}

/// 검색 질의만 정리한다. 원본 열 값(앞뒤 공백·셀 내부 줄바꿈)은 건드리지 않는다.
pub(super) fn normalize_search_query(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if !trimmed.contains(['\r', '\n']) {
        return trimmed.to_owned();
    }
    trimmed
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect()
}

/// `POST /api/search` 본문이 JSON `{"query":"..."}`이면 값을 꺼내고, 아니면 원문 그대로 쓴다.
pub(super) fn extract_search_query(body: &str) -> String {
    if !body.starts_with('{') {
        return body.to_string();
    }
    for key in ["\"query\"", "\"q\"", "\"address\""] {
        if let Some(pos) = body.find(key) {
            let after_key = &body[pos + key.len()..];
            if let Some(colon) = after_key.find(':') {
                let after_colon = after_key[colon + 1..].trim_start();
                if let Some(decoded) = parse_json_string(after_colon) {
                    return decoded;
                }
            }
        }
    }
    body.to_string()
}
