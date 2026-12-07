//! 검색 결과·후보·추천을 JSON으로 쓰기와 같은 건물·배송 지점 키 계산.

use super::*;

/// 한 행 또는 후보가 가리키는 "같은 건물" 키와 "같은 배송 지점" 키.
///
/// - `building_key`: 건물 식별자(보통 25자리 건물관리번호). 같은 건물에 속하는 주문을 묶는다.
/// - `delivery_key`: 건물 + 구조화된 상세주소(동·층·호, `A동`↔`가동` 동일 처리).
///   동·층·호로 해석되지 못한 원문 꼬리(`Detail::other`, 예: `별관 접수처`)가 남아 있으면
///   그 꼬리를 공백만 빼고 글자 그대로 키에 넣는다. 그래서 글자가 같은 꼬리(`1층 일부호` 두 건)는
///   같은 배송 지점으로 묶이고, 한 글자라도 다른 꼬리(`별관 접수처`와 `본관 접수처`)는 묶이지 않는다.
/// - `delivery_state`: `"exact"`(동·층·호로 비교) · `"needs_check"`(미해석 상세가 있어 글자가 같을 때만 묶음.
///   같은 건물에 묶이지 않은 다른 주문이 있으면 확인 필요로 표시) · `"none"`(건물 미확정).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GroupKeys {
    pub(super) building_key: Option<String>,
    pub(super) delivery_key: Option<String>,
    pub(super) delivery_state: &'static str,
}

/// 한 행의 키를 건물·배송 지점 집계에 더한다.
pub(super) fn tally_group_keys(
    keys: GroupKeys,
    building_counts: &mut HashMap<String, usize>,
    delivery_counts: &mut HashMap<String, usize>,
    text_keyed_rows: &mut Vec<(String, String)>,
) {
    let Some(bk) = keys.building_key else {
        return;
    };
    if let Some(dk) = keys.delivery_key {
        *delivery_counts.entry(dk.clone()).or_insert(0) += 1;
        if keys.delivery_state == "needs_check" {
            text_keyed_rows.push((bk.clone(), dk));
        }
    }
    *building_counts.entry(bk).or_insert(0) += 1;
}

/// 미해석 상세 비교용 글자 키: 공백을 빼고 영문은 소문자로 맞춘다(`별관 접수처` = `별관접수처`).
pub(super) fn compact_text_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn compute_group_keys(
    building_id: Option<&str>,
    parsed_detail: Option<&Detail>,
    raw_detail: &str,
) -> GroupKeys {
    let Some(id) = building_id.filter(|s| !s.is_empty()) else {
        return GroupKeys {
            building_key: None,
            delivery_key: None,
            delivery_state: "none",
        };
    };
    let building_key = Some(id.to_owned());
    match parsed_detail {
        Some(detail) => {
            if detail.has_unparsed() {
                let tail = compact_text_key(&detail.other_text());
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{}|t:{tail}", make_dup_key_detail(id, detail))),
                    delivery_state: "needs_check",
                }
            } else {
                GroupKeys {
                    building_key,
                    delivery_key: Some(make_dup_key_detail(id, detail)),
                    delivery_state: "exact",
                }
            }
        }
        None => {
            if raw_detail.trim().is_empty() {
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{id}|")),
                    delivery_state: "exact",
                }
            } else {
                // 구조화 파싱 결과가 없는 임의 상세 문자열은 글자가 같을 때만 같은 배송 지점으로 본다.
                GroupKeys {
                    building_key,
                    delivery_key: Some(format!("{id}|r:{}", compact_text_key(raw_detail))),
                    delivery_state: "needs_check",
                }
            }
        }
    }
}

/// 같은 건물·같은 구조화 상세(동/층/호)를 가리키는 배송 지점 비교 키 (`A동`↔`가동` 동일 처리).
pub(super) fn make_dup_key_detail(mgmt_no: &str, detail: &Detail) -> String {
    if detail.dong.is_none() && detail.floor.is_none() && detail.ho.is_none() {
        return format!("{mgmt_no}|");
    }
    let mut out = String::with_capacity(mgmt_no.len() + 24);
    out.push_str(mgmt_no);
    out.push('|');
    if let Some(dong) = detail.canonical_dong_key() {
        out.push_str("d:");
        out.push_str(&dong);
        out.push('|');
    }
    if let Some(floor) = detail.floor {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("f:{floor}|"));
    }
    if let Some(ho) = &detail.ho {
        out.push_str("h:");
        for c in ho.chars() {
            if !c.is_whitespace() {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// 2층 추천 후보(`entry`)에 대해 원본 입력(`query`)의 건물번호 뒤에 붙은 상세주소를 추출·해석한다.
///
/// 자동 승인·후보 선택·2층 추천 채택 모두 서버의 같은 [`compute_group_keys`]를 타게 하기 위함이다.
pub(super) fn extract_suggestion_detail(
    db: &AddressDb,
    entry: AddressEntry<'_>,
    query: &str,
) -> (Option<Detail>, String) {
    let bno = building_number(entry.main_no(), entry.sub_no());
    if bno.is_empty() || query.trim().is_empty() {
        return (Some(Detail::default()), String::new());
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let matched_idx = tokens.iter().position(|tok| {
        let cleaned = tok
            .trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'))
            .trim_end_matches("번지")
            .trim_end_matches('번');
        if cleaned == bno {
            return true;
        }
        if let Some(prefix) = cleaned.strip_suffix(&bno) {
            if let Some(last) = prefix.chars().last() {
                return !last.is_ascii_digit() && last != '-';
            }
        }
        false
    });
    let Some(idx) = matched_idx else {
        return (Some(Detail::default()), String::new());
    };
    let tail = tokens[idx + 1..].join(" ");
    let tail = tail.trim_matches(|c: char| c.is_whitespace() || c == ',');
    if tail.is_empty() {
        return (Some(Detail::default()), String::new());
    }
    let probe = db.search(&format!("{} {tail}", entry.road_address()));
    if probe.status == Status::Confirmed
        && probe.best().is_some_and(|e| e.mgmt_no() == entry.mgmt_no())
    {
        let full = probe.detail.full_text();
        return (Some(probe.detail), full);
    }
    (None, tail.to_owned())
}

pub(super) fn status_key(status: Status) -> &'static str {
    match status {
        Status::Confirmed => "confirmed",
        Status::Ambiguous => "ambiguous",
        Status::NotFound => "not_found",
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_dict_hit_json(
    out: &mut impl Write,
    input: &str,
    dict_entry: &DictEntry,
    resolved: Option<AddressEntry<'_>>,
    detail: &str,
    detail_parsed: Option<&Detail>,
    prefix_match: bool,
    elapsed_us: Option<u128>,
    orig_cells: Option<&[&str]>,
) -> io::Result<()> {
    let normalized = match resolved {
        Some(e) => e.road_address_with_detail(detail),
        None => {
            if detail.is_empty() {
                dict_entry.road_address.clone()
            } else {
                format!("{}, {detail}", dict_entry.road_address)
            }
        }
    };
    let english = resolved.map(|e| e.english_road_address());
    let jibun = resolved.and_then(|e| e.jibun_address());
    let postal = resolved.map(|e| e.postal_code());
    let mgmt = resolved
        .map(|e| e.mgmt_no())
        .or_else(|| (!dict_entry.mgmt_no.is_empty()).then(|| dict_entry.mgmt_no.clone()));
    let road_code = resolved.map(|e| e.road_code());
    let emd_seq = resolved.map(|e| e.emd_seq());
    let legal_dong_code = resolved.map(|e| e.legal_dong_code());
    let pnu = resolved.map(|e| e.pnu());
    let bldg_confirmed = resolved.map(|e| {
        if !e.building_name().is_empty() {
            e.building_name()
        } else {
            e.building_name_registry()
        }
    });
    let admin_dong = resolved.map(|e| e.admin_dong_name());
    let key_id = mgmt.as_deref().or_else(|| {
        (!dict_entry.road_address.is_empty()).then_some(dict_entry.road_address.as_str())
    });
    let keys = compute_group_keys(key_id, detail_parsed, detail);
    let detail_other = detail_parsed.map(Detail::other_text).unwrap_or_default();

    out.write_all(b"{\"input\":")?;
    write_json_str(out, input)?;
    out.write_all(
        ",\"status\":\"확정\",\"status_key\":\"confirmed\",\"code\":\"user_dict\",\"code_label\":\"내 사전으로 찾음\",\"from_dict\":true,\"encoding_error\":false,\"dict_pattern\":"
            .as_bytes(),
    )?;
    write_json_str(out, &dict_entry.pattern)?;
    out.write_all(b",\"dict_note\":")?;
    write_json_str(out, &dict_entry.note)?;
    out.write_all(b",\"confidence\":1.0000,\"normalized\":")?;
    write_json_str(out, &normalized)?;
    out.write_all(b",\"english_address\":")?;
    write_json_opt_str(out, english.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"jibun\":")?;
    write_json_opt_str(out, jibun.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_opt_str(out, mgmt.as_deref())?;
    out.write_all(b",\"road_code\":")?;
    write_json_opt_str(out, road_code.as_deref())?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_opt_str(out, emd_seq.as_deref())?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_opt_str(out, legal_dong_code.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"pnu\":")?;
    write_json_opt_str(out, pnu.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_name\":")?;
    write_json_opt_str(out, bldg_confirmed.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_opt_str(out, admin_dong.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, detail)?;
    out.write_all(b",\"detail_other\":")?;
    write_json_str(out, &detail_other)?;
    out.write_all(b",\"total\":1,\"reason\":null")?;
    if let Some(us) = elapsed_us {
        write!(out, ",\"elapsed_us\":{us}")?;
    }
    if let Some(cells) = orig_cells {
        out.write_all(b",\"orig\":[")?;
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            // 원본 열 값은 앞뒤 공백·셀 내부 줄바꿈을 그대로 보존한다.
            write_json_str(out, cell)?;
        }
        out.write_all(b"]")?;
    }
    let mut explanation = Vec::with_capacity(3);
    if prefix_match {
        explanation.push(format!(
            "내 사전 앞부분 일치: \"{}\" (+ 상세주소 \"{}\")",
            dict_entry.pattern, detail
        ));
    } else {
        explanation.push(format!("내 사전 정확 일치: \"{}\"", dict_entry.pattern));
    }
    if !dict_entry.note.is_empty() {
        explanation.push(format!("사전 메모: {}", dict_entry.note));
    }
    if resolved.is_none() {
        explanation.push("DB 미수록 사용자 직접 등록 주소".to_owned());
    }
    out.write_all(b",\"explanation\":[")?;
    for (i, line) in explanation.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, line)?;
    }
    out.write_all(b"],\"candidates\":[")?;
    if let Some(entry) = resolved {
        write_candidate_json(out, entry, detail_parsed, detail)?;
    }
    out.write_all(b"],\"suggestions\":[]}")
}

/// `start`에서 시작하는 행 JSON 객체 맨 앞에 원본 행 번호를 끼워 넣는다.
pub(super) fn tag_src_row(out: &mut Vec<u8>, start: usize, src_row: usize) {
    if out.get(start) == Some(&b'{') {
        let tag = format!("\"src_row\":{src_row},");
        out.splice(start + 1..start + 1, tag.into_bytes());
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_rich_result_json(
    out: &mut impl Write,
    db: &AddressDb,
    input: &str,
    result: &MatchResult<'_>,
    suggestions: &[Suggestion<'_>],
    elapsed_us: Option<u128>,
    orig_cells: Option<&[&str]>,
    encoding_error: bool,
) -> io::Result<()> {
    let confirmed = result.confirmed();
    // 동·층·호로 해석되지 못한 원문 꼬리(`Detail::other`, 예: `별관 접수처`)도 정제 상세주소에 보존한다.
    let detail_full = result.detail.full_text();
    let detail_other = result.detail.other_text();
    let normalized = confirmed.map(|e| e.road_address_with_detail(&detail_full));
    let english = confirmed.map(|e| e.english_road_address());
    let jibun = confirmed.and_then(|e| e.jibun_address());
    let postal = confirmed.map(|e| e.postal_code());
    let mgmt = confirmed.map(|e| e.mgmt_no());
    let road_code = confirmed.map(|e| e.road_code());
    let emd_seq = confirmed.map(|e| e.emd_seq());
    let legal_dong_code = confirmed.map(|e| e.legal_dong_code());
    let pnu = confirmed.map(|e| e.pnu());
    let bldg_confirmed = confirmed.map(|e| {
        if !e.building_name().is_empty() {
            e.building_name()
        } else {
            e.building_name_registry()
        }
    });
    let admin_dong = confirmed.map(|e| e.admin_dong_name());
    let keys = compute_group_keys(mgmt.as_deref(), Some(&result.detail), &detail_full);

    out.write_all(b"{\"input\":")?;
    write_json_str(out, input)?;
    out.write_all(b",\"status\":")?;
    write_json_str(out, result.status.label())?;
    out.write_all(b",\"status_key\":")?;
    write_json_str(out, status_key(result.status))?;
    out.write_all(b",\"code\":")?;
    write_json_str(out, result.code.code())?;
    out.write_all(b",\"code_label\":")?;
    write_json_str(out, result.code.label())?;
    write!(
        out,
        ",\"from_dict\":false,\"encoding_error\":{encoding_error},\"confidence\":"
    )?;
    match result.confidence {
        Some(p) => write!(out, "{p:.4}")?,
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"normalized\":")?;
    write_json_opt_str(out, normalized.as_deref())?;
    out.write_all(b",\"english_address\":")?;
    write_json_opt_str(out, english.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"jibun\":")?;
    write_json_opt_str(out, jibun.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_opt_str(out, postal)?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_opt_str(out, mgmt.as_deref())?;
    out.write_all(b",\"road_code\":")?;
    write_json_opt_str(out, road_code.as_deref())?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_opt_str(out, emd_seq.as_deref())?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_opt_str(out, legal_dong_code.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"pnu\":")?;
    write_json_opt_str(out, pnu.as_deref().filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_name\":")?;
    write_json_opt_str(out, bldg_confirmed.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_opt_str(out, admin_dong.filter(|s| !s.is_empty()))?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    out.write_all(b",\"detail\":")?;
    write_json_str(out, &detail_full)?;
    out.write_all(b",\"detail_other\":")?;
    write_json_str(out, &detail_other)?;
    write!(out, ",\"total\":{}", result.total)?;
    out.write_all(b",\"reason\":")?;
    write_json_opt_str(out, result.reason.as_deref())?;
    if let Some(us) = elapsed_us {
        write!(out, ",\"elapsed_us\":{us}")?;
    }
    if let Some(cells) = orig_cells {
        out.write_all(b",\"orig\":[")?;
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            // 원본 열 값은 앞뒤 공백·셀 내부 줄바꿈을 그대로 보존한다.
            write_json_str(out, cell)?;
        }
        out.write_all(b"]")?;
    }
    out.write_all(b",\"explanation\":[")?;
    for (i, line) in result.explanation.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, line)?;
    }
    out.write_all(b"],\"candidates\":[")?;
    // 일괄 정제(`orig_cells`가 있음)의 확정 행은 후보가 1순위 하나뿐이고 행 필드와 같은 내용이므로
    // 응답 크기를 줄이려고 생략한다. 화면은 필요할 때 행 필드로 후보를 만든다.
    let omit_candidates = orig_cells.is_some() && confirmed.is_some();
    for (i, entry) in result.candidates.iter().enumerate() {
        if omit_candidates {
            break;
        }
        if i > 0 {
            out.write_all(b",")?;
        }
        write_candidate_json(out, *entry, Some(&result.detail), &detail_full)?;
    }
    out.write_all(b"],\"suggestions\":[")?;
    write_suggestions_json(out, db, input, suggestions)?;
    out.write_all(b"]}")
}

pub(super) fn write_candidate_json(
    out: &mut impl Write,
    entry: AddressEntry<'_>,
    detail_parsed: Option<&Detail>,
    detail_full: &str,
) -> io::Result<()> {
    let road = entry.road_address_with_detail(detail_full);
    let eng = entry.english_road_address();
    let j = entry.jibun_address();
    let mgmt = entry.mgmt_no();
    let rc = entry.road_code();
    let seq = entry.emd_seq();
    let ldc = entry.legal_dong_code();
    let pnu_str = entry.pnu();
    let bno = building_number(entry.main_no(), entry.sub_no());
    let bldg = if !entry.building_name().is_empty() {
        entry.building_name()
    } else {
        entry.building_name_registry()
    };
    let keys = compute_group_keys(Some(&mgmt), detail_parsed, detail_full);
    out.write_all(b"{\"road_address\":")?;
    write_json_str(out, &road)?;
    out.write_all(b",\"english_address\":")?;
    write_json_str(out, &eng)?;
    out.write_all(b",\"jibun_address\":")?;
    write_json_opt_str(out, j.as_deref())?;
    out.write_all(b",\"postal_code\":")?;
    write_json_str(out, entry.postal_code())?;
    out.write_all(b",\"mgmt_no\":")?;
    write_json_str(out, &mgmt)?;
    out.write_all(b",\"road_code\":")?;
    write_json_str(out, &rc)?;
    out.write_all(b",\"emd_seq\":")?;
    write_json_str(out, &seq)?;
    out.write_all(b",\"legal_dong_code\":")?;
    write_json_str(out, &ldc)?;
    out.write_all(b",\"pnu\":")?;
    write_json_str(out, &pnu_str)?;
    out.write_all(b",\"sido\":")?;
    write_json_str(out, entry.sido())?;
    out.write_all(b",\"sigungu\":")?;
    write_json_str(out, entry.sigungu())?;
    out.write_all(b",\"emd_name\":")?;
    write_json_str(out, entry.emd_name())?;
    out.write_all(b",\"road_name\":")?;
    write_json_str(out, entry.road_name())?;
    out.write_all(b",\"building_no\":")?;
    write_json_str(out, &bno)?;
    out.write_all(b",\"level\":")?;
    write_json_str(out, entry.level().label())?;
    out.write_all(b",\"admin_dong\":")?;
    write_json_str(out, entry.admin_dong_name())?;
    out.write_all(b",\"building_name\":")?;
    write_json_str(out, bldg)?;
    out.write_all(b",\"building_name_registry\":")?;
    write_json_str(out, entry.building_name_registry())?;
    out.write_all(b",\"building_key\":")?;
    write_json_opt_str(out, keys.building_key.as_deref())?;
    out.write_all(b",\"delivery_key\":")?;
    write_json_opt_str(out, keys.delivery_key.as_deref())?;
    out.write_all(b",\"delivery_state\":")?;
    write_json_str(out, keys.delivery_state)?;
    write!(
        out,
        ",\"is_apartment\":{},\"jibuns\":[",
        entry.is_apartment()
    )?;
    for (ji, jb) in entry.jibuns().take(8).enumerate() {
        if ji > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, &jb.address())?;
    }
    out.write_all(b"]}")
}

pub(super) fn write_suggestions_json(
    out: &mut impl Write,
    db: &AddressDb,
    query: &str,
    suggestions: &[Suggestion<'_>],
) -> io::Result<()> {
    for (i, sug) in suggestions.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        let (detail_parsed, detail_full) = extract_suggestion_detail(db, sug.entry, query);
        let detail_other = detail_parsed
            .as_ref()
            .map(Detail::other_text)
            .unwrap_or_else(|| detail_full.clone());
        let road = sug.entry.road_address_with_detail(&detail_full);
        let eng = sug.entry.english_road_address();
        let j = sug.entry.jibun_address();
        let mgmt = sug.entry.mgmt_no();
        let rc = sug.entry.road_code();
        let ldc = sug.entry.legal_dong_code();
        let pnu_str = sug.entry.pnu();
        let bldg = if !sug.entry.building_name().is_empty() {
            sug.entry.building_name()
        } else {
            sug.entry.building_name_registry()
        };
        let keys = compute_group_keys(Some(&mgmt), detail_parsed.as_ref(), &detail_full);
        out.write_all(b"{\"road_address\":")?;
        write_json_str(out, &road)?;
        out.write_all(b",\"english_address\":")?;
        write_json_str(out, &eng)?;
        out.write_all(b",\"jibun_address\":")?;
        write_json_opt_str(out, j.as_deref())?;
        out.write_all(b",\"postal_code\":")?;
        write_json_str(out, sug.entry.postal_code())?;
        out.write_all(b",\"mgmt_no\":")?;
        write_json_str(out, &mgmt)?;
        out.write_all(b",\"road_code\":")?;
        write_json_str(out, &rc)?;
        out.write_all(b",\"legal_dong_code\":")?;
        write_json_str(out, &ldc)?;
        out.write_all(b",\"pnu\":")?;
        write_json_str(out, &pnu_str)?;
        out.write_all(b",\"admin_dong\":")?;
        write_json_str(out, sug.entry.admin_dong_name())?;
        out.write_all(b",\"building_name\":")?;
        write_json_str(out, bldg)?;
        out.write_all(b",\"detail\":")?;
        write_json_str(out, &detail_full)?;
        out.write_all(b",\"detail_other\":")?;
        write_json_str(out, &detail_other)?;
        out.write_all(b",\"building_key\":")?;
        write_json_opt_str(out, keys.building_key.as_deref())?;
        out.write_all(b",\"delivery_key\":")?;
        write_json_opt_str(out, keys.delivery_key.as_deref())?;
        out.write_all(b",\"delivery_state\":")?;
        write_json_str(out, keys.delivery_state)?;
        write!(out, ",\"score\":{:.4},\"reasons\":[", sug.score)?;
        for (ri, r) in sug.reasons.iter().enumerate() {
            if ri > 0 {
                out.write_all(b",")?;
            }
            write_json_str(out, r)?;
        }
        out.write_all(b"]}")?;
    }
    Ok(())
}
