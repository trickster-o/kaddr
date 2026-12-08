//! 주소DB 갱신·교체·되돌리기 API.

use super::*;

pub(super) fn api_db_status(state: &AppState) -> Response {
    let backup = state.cache_path.as_deref().and_then(update::inspect_backup);
    let mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(1024);
    let _ = out.write_all(b"{\"phase\":");
    let _ = write_json_str(&mut out, mgr.phase.key());
    let _ = write!(
        out,
        ",\"can_update\":{},\"job_id\":{},\"percent\":{},\"force\":{},\"has_backup\":{},\"cancellable\":{}",
        state.cache_path.is_some(),
        mgr.job_id,
        mgr.percent,
        mgr.force,
        backup.is_some(),
        mgr.phase == UpdatePhase::Running && mgr.cancellable
    );
    let _ = out.write_all(b",\"source_dir\":");
    let _ = write_json_str(&mut out, &mgr.source_dir);
    let _ = out.write_all(b",\"step\":");
    let _ = write_json_str(&mut out, &mgr.step);
    let _ = out.write_all(b",\"error\":");
    let _ = write_json_opt_str(&mut out, mgr.error.as_deref());
    let _ = out.write_all(b",\"last_message\":");
    let _ = write_json_opt_str(&mut out, mgr.last_message.as_deref());
    let _ = out.write_all(b",\"backup_base_date_label\":");
    let _ = write_json_opt_str(&mut out, backup.as_ref().map(|b| b.meta.base_date_label()));
    let _ = out.write_all(b",\"preview\":");
    match &mgr.staged {
        Some(staged) => {
            let _ = write_staged_preview_json(&mut out, staged);
        }
        None => {
            let _ = out.write_all(b"null");
        }
    }
    let _ = out.write_all(b"}");
    Response::json(200, "OK", out)
}

pub(super) fn api_db_preview(body: &[u8], state: &Arc<AppState>) -> Response {
    let Some(cache_path) = state.cache_path.clone() else {
        return Response::error(
            400,
            "Bad Request",
            "캐시 파일로 실행한 경우에만 GUI에서 DB를 교체할 수 있습니다 (예: baro ui data/barojuso.idx)",
        );
    };

    let text = decode(body);
    let trimmed = text.trim();
    let fields = parse_json_object_strings(trimmed);
    let dir = fields
        .get("dir")
        .or_else(|| fields.get("path"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let force = parse_json_bool_field(trimmed, "force");

    // 존재하는 폴더인지 즉시 검증한다(읽기 전용 경로). 쓰기는 서버가 가진 cache_path 위치에만 한다.
    if let Err(err) = update::validate_source_dir(Path::new(&dir)) {
        return Response::error(400, "Bad Request", &err.to_string());
    }

    let (job_id, cancel) = {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "이미 다른 DB 검증·빌드가 진행 중입니다. 완료된 뒤 다시 시도해 주세요",
            );
        }
        mgr.job_id += 1;
        mgr.phase = UpdatePhase::Running;
        mgr.source_dir = dir.clone();
        mgr.force = force;
        mgr.step = "폴더와 자료건수 파일 확인 중".to_owned();
        mgr.percent = 5;
        mgr.error = None;
        mgr.staged = None;
        mgr.last_message = None;
        mgr.cancel = Arc::new(AtomicBool::new(false));
        mgr.cancellable = true;
        (mgr.job_id, Arc::clone(&mgr.cancel))
    };

    let bg_state = Arc::clone(state);
    thread::spawn(move || {
        let state_for_run = Arc::clone(&bg_state);
        let dir_path = PathBuf::from(&dir);
        let ok = run_guarded(std::panic::AssertUnwindSafe(move || {
            let cur_db = state_for_run.current_db();
            // 첫 설정(빈 DB)이면 비교할 이전 DB가 없다.
            let has_current = state_for_run
                .live
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .stats
                .road_addresses
                > 0;
            let dict_snap = state_for_run
                .dict
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            let result = update::prepare_update_cancellable(
                &dir_path,
                &cache_path,
                has_current.then_some(&*cur_db),
                Some(&dict_snap),
                force,
                &cancel,
                |step, pct| {
                    let mut mgr = state_for_run
                        .updater
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if mgr.job_id == job_id {
                        mgr.step = step.to_owned();
                        mgr.percent = pct;
                    }
                },
            );

            // 사용자가 교체를 결정할 때까지 새 DB를 메모리에 두지 않는다(교체할 때 임시 캐시에서 다시 읽는다).
            drop(cur_db);
            let result = result.map(|mut staged| {
                staged.release_memory();
                staged
            });
            let mut mgr = state_for_run
                .updater
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if mgr.job_id != job_id {
                return;
            }
            mgr.cancellable = false;
            match result {
                Err(err) if err.is::<update::Cancelled>() => {
                    mgr.phase = UpdatePhase::Idle;
                    mgr.step = "취소됨".to_owned();
                    mgr.percent = 0;
                    mgr.error = None;
                    mgr.staged = None;
                    mgr.last_message = Some(err.to_string());
                }
                Ok(staged) => {
                    mgr.phase = UpdatePhase::Ready;
                    mgr.step = "검증 완료 — 교체 준비됨".to_owned();
                    mgr.percent = 100;
                    mgr.error = None;
                    mgr.staged = Some(staged);
                }
                Err(err) => {
                    mgr.phase = UpdatePhase::Error;
                    mgr.step = "검증 실패".to_owned();
                    mgr.error = Some(err.to_string());
                    mgr.staged = None;
                }
            }
        }));
        if !ok {
            let mut mgr = bg_state.updater.lock().unwrap_or_else(|e| e.into_inner());
            if mgr.job_id == job_id && mgr.phase == UpdatePhase::Running {
                mgr.cancellable = false;
                mgr.phase = UpdatePhase::Error;
                mgr.step = "예기치 않은 오류".to_owned();
                mgr.error = Some("DB 빌드 중 예기치 않은 오류가 발생했습니다".to_owned());
                mgr.staged = None;
            }
        }
    });

    let mut out = Vec::with_capacity(128);
    let _ = write!(
        out,
        "{{\"ok\":true,\"phase\":\"running\",\"job_id\":{job_id}}}"
    );
    Response::json(202, "Accepted", out)
}

pub(super) fn api_db_apply(state: &AppState) -> Response {
    let staged = {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "DB 빌드가 진행 중입니다. 검증이 끝난 뒤 교체해 주세요",
            );
        }
        let Some(staged) = mgr.staged.take() else {
            return Response::error(
                400,
                "Bad Request",
                "교체할 검증 완료 DB가 없습니다. 먼저 검증 및 미리 보기를 실행해 주세요",
            );
        };
        mgr.phase = UpdatePhase::Running;
        mgr.cancellable = false;
        mgr.step = "검증한 새 DB 다시 읽고 캐시 교체 중".to_owned();
        mgr.percent = 98;
        staged
    };

    let verify_ms = (staged.verify_secs * 1000.0).round() as u64;
    match staged.commit() {
        Ok((new_db, backup_path)) => {
            let stats = new_db.stats();
            let base_label = new_db.meta().base_date_label().to_owned();
            let cache_version = new_db.meta().cache_version;
            {
                let mut live = state.live.write().unwrap_or_else(|e| e.into_inner());
                live.db = Arc::new(new_db);
                live.stats = stats;
                live.load_ms = verify_ms;
                live.is_sample = stats.road_addresses <= 50;
            }
            let msg =
                format!("새 주소DB(기준일 {base_label}, 캐시 v{cache_version})로 교체했습니다");
            {
                let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
                mgr.phase = UpdatePhase::Idle;
                mgr.step = "교체 완료".to_owned();
                mgr.percent = 100;
                mgr.error = None;
                mgr.last_message = Some(msg.clone());
            }
            let mut out = Vec::with_capacity(256);
            let _ = out.write_all(b"{\"ok\":true,\"message\":");
            let _ = write_json_str(&mut out, &msg);
            let _ = out.write_all(b",\"base_date_label\":");
            let _ = write_json_str(&mut out, &base_label);
            let _ = write!(
                out,
                ",\"cache_version\":{cache_version},\"has_backup\":{}}}",
                backup_path.is_some()
            );
            Response::json(200, "OK", out)
        }
        Err(err) => {
            let msg = err.to_string();
            let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
            mgr.phase = UpdatePhase::Error;
            mgr.step = "교체 실패".to_owned();
            mgr.error = Some(msg.clone());
            Response::error(500, "Internal Server Error", &msg)
        }
    }
}

pub(super) fn api_db_cancel(state: &AppState) -> Response {
    let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
    if mgr.phase == UpdatePhase::Running {
        if !mgr.cancellable {
            return Response::error(
                409,
                "Conflict",
                "DB 교체·되돌리기 중에는 취소할 수 없습니다. 끝난 뒤 다시 확인해 주세요",
            );
        }
        // 지금 단계(원본 적재·색인 등)를 마치는 대로 멈추고 임시 파일을 지운다.
        mgr.cancel.store(true, Ordering::Relaxed);
        mgr.step = "취소하는 중 — 지금 단계를 마치면 멈춥니다".to_owned();
        return Response::json(
            202,
            "Accepted",
            b"{\"ok\":true,\"cancelling\":true}".to_vec(),
        );
    }
    mgr.staged = None;
    mgr.phase = UpdatePhase::Idle;
    mgr.step.clear();
    mgr.percent = 0;
    mgr.error = None;
    Response::json(200, "OK", b"{\"ok\":true}".to_vec())
}

pub(super) fn api_db_rollback(state: &AppState) -> Response {
    let Some(cache_path) = state.cache_path.clone() else {
        return Response::error(
            400,
            "Bad Request",
            "캐시 파일로 실행한 경우에만 되돌리기를 사용할 수 있습니다",
        );
    };

    {
        let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
        if mgr.phase == UpdatePhase::Running {
            return Response::error(
                409,
                "Conflict",
                "DB 작업이 진행 중입니다. 완료된 뒤 되돌리기를 실행해 주세요",
            );
        }
        mgr.staged = None;
        mgr.phase = UpdatePhase::Running;
        mgr.cancellable = false;
        mgr.step = "이전 백업 캐시 검증 및 되돌리기 중".to_owned();
        mgr.percent = 50;
        mgr.error = None;
    }

    let started = Instant::now();
    match update::rollback_cache(&cache_path) {
        Ok((restored_db, _backup_path)) => {
            let load_ms = started.elapsed().as_millis() as u64;
            let stats = restored_db.stats();
            let base_label = restored_db.meta().base_date_label().to_owned();
            let cache_version = restored_db.meta().cache_version;
            {
                let mut live = state.live.write().unwrap_or_else(|e| e.into_inner());
                live.db = Arc::new(restored_db);
                live.stats = stats;
                live.load_ms = load_ms;
                live.is_sample = stats.road_addresses <= 50;
            }
            let msg =
                format!("이전 주소DB(기준일 {base_label}, 캐시 v{cache_version})로 되돌렸습니다");
            {
                let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
                mgr.phase = UpdatePhase::Idle;
                mgr.step = "되돌리기 완료".to_owned();
                mgr.percent = 100;
                mgr.error = None;
                mgr.last_message = Some(msg.clone());
            }
            let mut out = Vec::with_capacity(256);
            let _ = out.write_all(b"{\"ok\":true,\"message\":");
            let _ = write_json_str(&mut out, &msg);
            let _ = out.write_all(b",\"base_date_label\":");
            let _ = write_json_str(&mut out, &base_label);
            let _ = write!(out, ",\"cache_version\":{cache_version}}}");
            Response::json(200, "OK", out)
        }
        Err(err) => {
            let msg = err.to_string();
            let mut mgr = state.updater.lock().unwrap_or_else(|e| e.into_inner());
            mgr.phase = UpdatePhase::Error;
            mgr.step = "되돌리기 실패".to_owned();
            mgr.error = Some(msg.clone());
            Response::error(400, "Bad Request", &msg)
        }
    }
}

pub(super) fn write_staged_preview_json(
    out: &mut impl Write,
    staged: &StagedUpdate,
) -> io::Result<()> {
    let checksum_str = staged.meta.body_checksum.map(|c| format!("{c:016x}"));
    let built_at_str = staged.meta.built_at.map(update::format_unix_utc);
    let stats = staged.stats;

    out.write_all(b"{\"new_base_date\":")?;
    write_json_opt_str(out, staged.meta.base_date.as_deref())?;
    out.write_all(b",\"new_base_date_label\":")?;
    write_json_str(out, staged.meta.base_date_label())?;
    out.write_all(b",\"built_at\":")?;
    write_json_opt_str(out, built_at_str.as_deref())?;
    out.write_all(b",\"body_checksum\":")?;
    write_json_opt_str(out, checksum_str.as_deref())?;
    write!(
        out,
        ",\"cache_version\":{},\"file_size\":{},\"timings\":{{\"load_secs\":{:.2},\"index_secs\":{:.2},\"save_secs\":{:.2},\"verify_secs\":{:.2}}},\"stats\":{{\"road_codes\":{},\"road_addresses\":{},\"jibuns\":{},\"extra_infos\":{}}},\"warnings\":[",
        staged.meta.cache_version,
        staged.file_size,
        staged.load_secs,
        staged.index_secs,
        staged.save_secs,
        staged.verify_secs,
        stats.road_codes,
        stats.road_addresses,
        stats.jibuns,
        stats.extra_infos
    )?;
    for (i, w) in staged.warnings.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_json_str(out, w)?;
    }
    out.write_all(b"],\"verification\":")?;
    match &staged.verification {
        Some(ver) => {
            write!(
                out,
                "{{\"ok\":{},\"checked_items\":{},\"mismatches\":{}}}",
                ver.is_ok(),
                ver.items.len(),
                ver.mismatches.len()
            )?;
        }
        None => out.write_all(b"null")?,
    }
    out.write_all(b",\"diff\":")?;
    match &staged.diff {
        Some(diff) => {
            out.write_all(b"{\"old_base_date\":")?;
            write_json_opt_str(out, diff.old_base_date.as_deref())?;
            out.write_all(b",\"new_base_date\":")?;
            write_json_opt_str(out, diff.new_base_date.as_deref())?;
            write!(
                out,
                ",\"old_total\":{},\"new_total\":{},\"added\":{},\"abolished\":{},\"changed\":{},\"unchanged\":{},\"by_sido\":[",
                diff.old_total,
                diff.new_total,
                diff.added,
                diff.abolished,
                diff.changed,
                diff.unchanged
            )?;
            for (i, s) in diff.by_sido.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                out.write_all(b"{\"sido\":")?;
                write_json_str(out, &s.sido)?;
                write!(
                    out,
                    ",\"old_total\":{},\"new_total\":{},\"added\":{},\"abolished\":{},\"changed\":{}}}",
                    s.old_total, s.new_total, s.added, s.abolished, s.changed
                )?;
            }
            out.write_all(b"]}")?;
        }
        None => out.write_all(b"null")?,
    }
    write!(out, ",\"old_addresses\":{}", staged.address_changes.len())?;
    out.write_all(b",\"dict_impact\":")?;
    match &staged.dict_impact {
        Some(imp) => {
            write!(
                out,
                "{{\"total_entries\":{},\"active_in_new\":{},\"abolished_in_new\":{},\"missing_in_new\":{},\"newly_broken\":{},\"broken\":[",
                imp.total_entries,
                imp.active_in_new,
                imp.abolished_in_new,
                imp.missing_in_new,
                imp.newly_broken
            )?;
            for (i, e) in imp.broken.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                out.write_all(b"{\"pattern\":")?;
                write_json_str(out, &e.pattern)?;
                out.write_all(b",\"mgmt_no\":")?;
                write_json_str(out, &e.mgmt_no)?;
                out.write_all(b",\"road_address\":")?;
                write_json_str(out, &e.road_address)?;
                out.write_all(b",\"note\":")?;
                write_json_str(out, &e.note)?;
                out.write_all(b",\"old_state\":")?;
                write_json_str(out, e.old_state)?;
                out.write_all(b",\"new_state\":")?;
                write_json_str(out, e.new_state)?;
                out.write_all(b"}")?;
            }
            out.write_all(b"]}")?;
        }
        None => out.write_all(b"null")?,
    }
    out.write_all(b"}")
}

/// 첫 설정 화면용: 이 PC의 다운로드·바탕 화면·문서 폴더에서 주소DB 폴더와 풀지 않은 압축 파일을 찾는다.
pub(super) fn api_db_candidates() -> Response {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let found = update::find_address_db_sources(&update::default_source_roots(exe_dir.as_deref()));
    let mut out = Vec::with_capacity(512);
    let write_list = |out: &mut Vec<u8>, list: &[PathBuf]| {
        let _ = out.write_all(b"[");
        for (i, p) in list.iter().enumerate() {
            if i > 0 {
                let _ = out.write_all(b",");
            }
            let _ = write_json_str(out, &p.display().to_string());
        }
        let _ = out.write_all(b"]");
    };
    let _ = out.write_all(b"{\"dirs\":");
    write_list(&mut out, &found.dirs);
    let _ = out.write_all(b",\"zips\":");
    write_list(&mut out, &found.zips);
    let _ = out.write_all(b"}");
    Response::json(200, "OK", out)
}
