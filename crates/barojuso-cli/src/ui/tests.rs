//! 로컬 서버 테스트.

use std::path::Path;

use super::*;

fn sample_state() -> Arc<AppState> {
    sample_state_with_audit(None)
}

fn sample_state_with_audit(audit: Option<AuditLog>) -> Arc<AppState> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../barojuso-core/tests/fixtures/sample");
    let db = AddressDb::load_dir(dir).expect("sample loads");
    db.build_index();
    let stats = db.stats();
    Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(db),
            stats,
            load_ms: 1,
            is_sample: true,
        }),
        dict: RwLock::new(UserDict::in_memory()),
        source_label: "sample".to_string(),
        cache_path: None,
        from_cache: false,
        allowed_host: "127.0.0.1".to_string(),
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit,
    })
}

#[test]
fn db_cancel_stops_only_cancellable_builds() {
    let state = sample_state();
    let request = |method: &str, path: &str| Request {
        method: method.into(),
        path: path.into(),
        query: String::new(),
        body: Vec::new(),
    };
    // 교체·되돌리기처럼 취소할 수 없는 작업 중에는 거절한다.
    let flag = {
        let mut mgr = state.updater.lock().unwrap();
        mgr.phase = UpdatePhase::Running;
        mgr.cancellable = false;
        Arc::clone(&mgr.cancel)
    };
    assert_eq!(
        dispatch(&request("POST", "/api/db/cancel"), &state).status,
        409
    );
    assert!(!flag.load(Ordering::Relaxed));

    // 검증·빌드 중에는 취소 신호를 보내고, 상태에 취소 가능 여부를 알린다.
    state.updater.lock().unwrap().cancellable = true;
    let status = dispatch(&request("GET", "/api/db/status"), &state);
    assert!(String::from_utf8_lossy(&status.body).contains("\"cancellable\":true"));
    assert_eq!(
        dispatch(&request("POST", "/api/db/cancel"), &state).status,
        202
    );
    assert!(flag.load(Ordering::Relaxed));
}

#[test]
fn audit_log_records_ids_only_for_batch_review_dict_and_export() {
    let dir = std::env::temp_dir().join(format!(
        "barojuso-ui-audit-{}-{}",
        std::process::id(),
        crate::audit::new_job_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let log_path = dir.join(crate::audit::AUDIT_FILE);
    let state = sample_state_with_audit(Some(AuditLog::new(log_path.clone())));
    let post = |path: &str, query: &str, body: &str| {
        dispatch(
            &Request {
                method: "POST".into(),
                path: path.into(),
                query: query.into(),
                body: body.as_bytes().to_vec(),
            },
            &state,
        )
    };

    let batch = post(
        "/api/batch",
        "mode=lines",
        "가나다로 12
가상구 없는길 999
",
    );
    assert_eq!(batch.status, 200);
    let body = String::from_utf8(batch.body).unwrap();
    let job = body
        .split("\"job_id\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_owned();
    assert_eq!(job.len(), 16);

    let review = format!(
        r#"{{"event":"review","job":"{job}","src_row":"2","method":"candidate","before":"","after":"1199010100100020000000001","remembered":"0"}}"#
    );
    assert_eq!(post("/api/audit", "", &review).status, 200);
    let export = format!(
        r#"{{"event":"export","job":"{job}","format":"csv","rows":"2","manual_rows":"1"}}"#
    );
    assert_eq!(post("/api/audit", "", &export).status, 200);
    // 정해지지 않은 사건·방법·형식은 받지 않는다.
    assert_eq!(post("/api/audit", "", r#"{"event":"wipe"}"#).status, 400);
    assert_eq!(
        post(
            "/api/audit",
            "",
            r#"{"event":"review","src_row":"1","method":"rewrite"}"#
        )
        .status,
        400
    );
    assert_eq!(
        post("/api/audit", "", r#"{"event":"export","format":"pdf"}"#).status,
        400
    );
    assert_eq!(
        post(
            "/api/dict",
            "",
            r#"{"pattern":"가상구 본사","road_address":"가나다로 12"}"#
        )
        .status,
        200
    );

    let text = std::fs::read_to_string(&log_path).unwrap();
    let events: Vec<&str> = text
        .lines()
        .map(|l| {
            l.split("\"event\":\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
        })
        .collect();
    assert_eq!(events, ["batch", "review", "export", "dict_upsert"]);
    assert!(text.lines().next().unwrap().contains("\"rows\":2"));
    assert!(text.contains(&format!("\"job\":\"{job}\"")));
    assert!(text.contains("\"after_mgmt_no\":\"1199010100100020000000001\""));
    // 입력 주소·사전 패턴 같은 원문은 남기지 않는다.
    assert!(!text.contains("가나다로"));
    assert!(!text.contains("본사"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_keeps_every_customer_row_with_source_row_numbers() {
    let state = sample_state();
    let batch = |query: &str, body: &str| {
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: query.into(),
                body: body.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(resp.status, 200);
        String::from_utf8(resp.body).unwrap()
    };

    // 주소 칸이 빈 고객 행도 `없음`으로 결과에 남고, 원본 행 번호가 붙는다.
    let csv = batch(
        "mode=csv&col=1&header=1",
        "고객,주소
C001,가나다로 15-3

C002,
C003,가나다로 15-3
",
    );
    assert!(csv.contains("\"total\":3"), "{csv}");
    assert!(csv.contains("\"empty_inputs\":1"), "{csv}");
    assert!(csv.contains("\"not_found\":1"), "{csv}");
    assert!(csv.contains("주소 칸이 비어 있습니다"), "{csv}");
    assert!(csv.contains("{\"src_row\":2,\"input\""), "{csv}");
    assert!(csv.contains("{\"src_row\":4,\"input\":\"\""), "{csv}");
    assert!(csv.contains("{\"src_row\":5,\"input\""), "{csv}");

    // 한 줄 한 주소 모드에서는 이전 파일의 열 번호가 넘어와도 첫 열을 읽는다.
    let lines = batch(
        "mode=lines&col=1",
        "가나다로 15-3
가나다로 15-3
",
    );
    assert!(lines.contains("\"total\":2"), "{lines}");
    assert!(lines.contains("\"confirmed\":2"), "{lines}");
    assert!(lines.contains("\"empty_inputs\":0"), "{lines}");
}

#[test]
fn percent_decodes_korean_and_spaces() {
    assert_eq!(
        percent_decode("%EC%84%9C%EC%9A%B8+%EC%A2%85%EB%A1%9C%EA%B5%AC%20209"),
        "서울 종로구 209"
    );
    assert_eq!(
        query_param("foo=1&q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012", "q").as_deref(),
        Some("가나다로 12")
    );
}

#[test]
fn csv_parser_keeps_commas_inside_quotes() {
    let csv = "id,address,memo\n1,\"서울특별시 가상구 가나다로 15-3, 101동\",메모\n2,\"가나다로 12\",ok\n";
    let rows = parse_csv_rows(csv).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1][1], "서울특별시 가상구 가나다로 15-3, 101동");
    assert_eq!(rows[1][2], "메모");
    assert_eq!(guess_delim_mode(csv), DelimMode::Csv);
}

#[test]
fn extracts_json_or_plain_search_query() {
    assert_eq!(
        extract_search_query(r#"{"query":"가나다로 15-3, 3층"}"#),
        "가나다로 15-3, 3층"
    );
    assert_eq!(extract_search_query("가나다로 12"), "가나다로 12");
}

#[test]
fn api_endpoints_return_expected_json() {
    let state = sample_state();

    let root = dispatch(
        &Request {
            method: "GET".into(),
            path: "/".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(root.status, 200);
    assert!(String::from_utf8_lossy(&root.body).contains("바로주소"));

    let info = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/info".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(info.status, 200);
    let info_str = String::from_utf8(info.body).unwrap();
    assert!(info_str.contains("\"source\":\"sample\""), "{info_str}");
    assert!(info_str.contains("\"is_sample\":true"), "{info_str}");

    let search = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/search".into(),
            query: String::new(),
            body: r#"{"query":"가나다로 15-3, 101동 1203호"}"#.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(search.status, 200);
    let s_str = String::from_utf8(search.body).unwrap();
    assert!(s_str.contains("\"status_key\":\"confirmed\""), "{s_str}");
    assert!(s_str.contains("\"code\":\"road\""), "{s_str}");
    assert!(s_str.contains("\"detail\":\"101동 1203호\""), "{s_str}");
    assert!(s_str.contains("\"postal_code\":\"09902\""), "{s_str}");

    // CP949 업로드 바이트 ("가나다로 12\n") 자동 디코딩 및 일괄 처리
    let cp949 = b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n".to_vec();
    let batch = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines&threshold=0.95".into(),
            body: cp949,
        },
        &state,
    );
    assert_eq!(batch.status, 200);
    let b_str = String::from_utf8(batch.body).unwrap();
    assert!(b_str.contains("\"encoding\":\"CP949\""), "{b_str}");
    assert!(b_str.contains("\"total\":1"), "{b_str}");
    assert!(b_str.contains("\"confirmed\":1"), "{b_str}");

    // CSV 특정 열 선택 + 헤더 건너뛰기
    let csv_body = "상호,주소\n가상상점,\"서울특별시 가상구 가나다로 15-3, 3층\"\n"
        .as_bytes()
        .to_vec();
    let csv_batch = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=csv&col=1&header=1&threshold=0.99".into(),
            body: csv_body,
        },
        &state,
    );
    assert_eq!(csv_batch.status, 200);
    let c_str = String::from_utf8(csv_batch.body).unwrap();
    assert!(c_str.contains("\"total\":1"), "{c_str}");
    assert!(c_str.contains("\"confirmed\":1"), "{c_str}");
    assert!(c_str.contains("\"detail\":\"3층\""), "{c_str}");

    // 1층 미매칭 입력(`/api/search` 및 `/api/suggest`)에 2층 유연 추천 반환 확인
    // (`나가다러`는 음절 자리바꿈 + 모음 오타가 겹쳐 1층 엄격 조회는 `없음`을 반환한다)
    let nf_search = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/search".into(),
            query: String::new(),
            body: r#"{"query":"가상구 나가다러 12"}"#.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(nf_search.status, 200);
    let nf_str = String::from_utf8(nf_search.body).unwrap();
    assert!(nf_str.contains("\"status_key\":\"not_found\""), "{nf_str}");
    assert!(nf_str.contains("\"suggestions\":[{"), "{nf_str}");
    assert!(nf_str.contains("가나다로 12"), "{nf_str}");

    let sug_res = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/suggest".into(),
            query: "q=%EA%B0%80%EC%83%81%EA%B5%AC%20%EA%B0%80%EB%82%98%EB%8B%A4%2015-3".into(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(sug_res.status, 200);
    let sug_str = String::from_utf8(sug_res.body).unwrap();
    assert!(sug_str.contains("가나다로 15-3"), "{sug_str}");
}

#[test]
fn live_tcp_http_round_trip() {
    let state = sample_state();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        handle_connection(stream, &state).unwrap();
    });

    let mut client = TcpStream::connect(addr).unwrap();
    client
        .write_all(b"GET /api/search?q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut raw = String::new();
    client.read_to_string(&mut raw).unwrap();
    handle.join().unwrap();

    assert!(raw.starts_with("HTTP/1.1 200 OK\r\n"), "{raw}");
    assert!(raw.contains("\"status_key\":\"confirmed\""), "{raw}");
    assert!(raw.contains("서울특별시 가상구 가나다로 12"), "{raw}");
}

#[test]
fn http_limits_host_validation_and_worker_panic_guard() {
    let send_raw = |payload: &[u8]| -> String {
        let state = sample_state();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_connection(stream, &state);
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let _ = client.write_all(payload);
        let _ = client.shutdown(std::net::Shutdown::Write);
        let mut resp = String::new();
        let _ = client.read_to_string(&mut resp);
        handle.join().unwrap();
        resp
    };

    // 1. 줄바꿈 없이 32KB를 넘는 요청 줄 → 400 Bad Request
    let giant = vec![b'A'; MAX_HEADER_BYTES + 1024];
    let r_header = send_raw(&giant);
    assert!(
        r_header.starts_with("HTTP/1.1 400 Bad Request"),
        "{r_header}"
    );

    // 2. Content-Length가 업로드 상한을 넘으면 → 413 Payload Too Large
    let r_body = send_raw(
        b"POST /api/batch HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nContent-Length: 99999999\r\n\r\n",
    );
    assert!(
        r_body.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{r_body}"
    );

    // 3. 외부 도메인 Host 헤더 (DNS 리바인딩) → 403 Forbidden
    let r_host = send_raw(b"GET /api/info HTTP/1.1\r\nHost: evil.example:7878\r\n\r\n");
    assert!(r_host.starts_with("HTTP/1.1 403 Forbidden"), "{r_host}");

    // 4. 허용된 로컬 Host 헤더 → 200 OK
    let r_ok = send_raw(b"GET /api/info HTTP/1.1\r\nHost: [::1]:7878\r\n\r\n");
    assert!(r_ok.starts_with("HTTP/1.1 200 OK"), "{r_ok}");

    // 5. 워커 패닉 가드가 패닉을 흡수하고 스레드를 살린다.
    assert!(!run_guarded(|| panic!("simulated worker panic")));
    assert!(run_guarded(|| {}));
}

/// 메모리 안에서 요청을 읽히는 가짜 소켓.
struct FakeStream {
    input: io::Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Read for FakeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for FakeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn server_budgets_reject_busy_slow_oversized_and_overlong_requests() {
    // 1. 무거운 요청 슬롯이 다 차면 파일 작업은 503, 단건 조회는 그대로 된다.
    let state = sample_state();
    let batch_req = Request {
        method: "POST".into(),
        path: "/api/batch".into(),
        query: "mode=lines".into(),
        body: "가나다로 12\n".as_bytes().to_vec(),
    };
    let a = state.try_heavy_slot().expect("slot 1");
    let b = state.try_heavy_slot().expect("slot 2");
    assert!(state.try_heavy_slot().is_none());
    let busy = dispatch(&batch_req, &state);
    assert_eq!(busy.status, 503);
    assert!(String::from_utf8_lossy(&busy.body).contains("다른 파일 작업"));
    let search = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/search".into(),
            query: "q=%EA%B0%80%EB%82%98%EB%8B%A4%EB%A1%9C%2012".into(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(search.status, 200);
    drop(a);
    assert_eq!(dispatch(&batch_req, &state).status, 200);
    drop(b);
    assert_eq!(*state.heavy_in_use.lock().unwrap(), 0);

    // 2. 본문 상한은 경로별로 다르다: 파일 업로드는 32MB, 내보내기는 그보다 큰 본문을 받는다.
    let head = |path: &str, len: usize| {
        FakeStream {
        input: io::Cursor::new(
            format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nOrigin: http://127.0.0.1:7878\r\nContent-Length: {len}\r\n\r\n"
            )
            .into_bytes(),
        ),
        output: Vec::new(),
    }
    };
    let twenty_mb = 20 * 1024 * 1024;
    assert!(matches!(
        read_request(&mut head("/api/search", twenty_mb), "127.0.0.1"),
        Err(ReadError::TooLarge(MAX_BODY_BYTES))
    ));
    assert!(matches!(
        read_request(&mut head("/api/batch", MAX_UPLOAD_BYTES + 1), "127.0.0.1"),
        Err(ReadError::TooLarge(MAX_UPLOAD_BYTES))
    ));
    // 헤더는 통과하고 본문을 기다리다 끝난다(가짜 소켓에 본문이 없다).
    assert!(matches!(
        read_request(&mut head("/api/export/xlsx", twenty_mb), "127.0.0.1"),
        Err(ReadError::Io(_))
    ));
    assert!(matches!(
        read_request(
            &mut head("/api/export/xlsx", MAX_EXPORT_BODY_BYTES + 1),
            "127.0.0.1"
        ),
        Err(ReadError::TooLarge(MAX_EXPORT_BODY_BYTES))
    ));

    // 3. 요청 수신 총시간이 지나면 더 읽지 않고 시간 초과로 끝낸다.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let _client = TcpStream::connect(addr).unwrap();
    let (mut server_side, _) = listener.accept().unwrap();
    let mut late = DeadlineStream {
        stream: &mut server_side,
        deadline: Instant::now(),
    };
    let err = late.read(&mut [0u8; 8]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);

    // 4. 대기열이 가득 차면 요청을 읽지 않고 503으로 돌려보낸다.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).unwrap();
    let (server_side, _) = listener.accept().unwrap();
    reject_busy(server_side);
    let mut resp = String::new();
    let _ = client.read_to_string(&mut resp);
    assert!(resp.starts_with("HTTP/1.1 503"), "{resp}");

    // 5. 셀 하나가 엑셀 셀 한도를 넘으면 위치와 함께 거절한다.
    let long_cell = format!(
        "id,address\n1,\"{}\"\n",
        "가".repeat(excel::MAX_CELL_CHARS + 1)
    );
    let resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=csv&col=1&header=1".into(),
            body: long_cell.into_bytes(),
        },
        &state,
    );
    assert_eq!(resp.status, 400);
    let body = String::from_utf8(resp.body).unwrap();
    assert!(
        body.contains("CSV 2행") && body.contains("셀 길이"),
        "{body}"
    );

    // 6. 주소 칸이 검색 한도보다 길면 해석하지 않고 행을 `없음`으로 남긴다.
    let long_query = format!(
        "가나다로 12 {}\n",
        "가상구".repeat(barojuso_core::MAX_INPUT_CHARS)
    );
    let resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: long_query.into_bytes(),
        },
        &state,
    );
    assert_eq!(resp.status, 200);
    let body = String::from_utf8(resp.body).unwrap();
    assert!(
        body.contains("\"not_found\":1") && body.contains("너무 깁니다"),
        "{body}"
    );
}

#[test]
fn cross_site_write_requests_are_rejected() {
    // 같은 출처 판단: Origin이 Host와 같은 http 출처여야 하고, 다른 사이트 표시가 없어야 한다.
    let host = Some("127.0.0.1:7878");
    assert!(is_same_origin_request(host, None, None));
    assert!(is_same_origin_request(
        host,
        Some("http://127.0.0.1:7878"),
        None
    ));
    assert!(is_same_origin_request(
        Some("localhost:7878"),
        Some("http://LOCALHOST:7878"),
        Some("same-origin")
    ));
    assert!(!is_same_origin_request(
        host,
        Some("http://evil.example"),
        None
    ));
    assert!(!is_same_origin_request(
        host,
        Some("http://127.0.0.1:3000"),
        None
    ));
    assert!(!is_same_origin_request(
        host,
        Some("https://127.0.0.1:7878"),
        None
    ));
    assert!(!is_same_origin_request(host, Some("null"), None));
    assert!(!is_same_origin_request(
        None,
        Some("http://127.0.0.1:7878"),
        None
    ));
    assert!(!is_same_origin_request(host, None, Some("cross-site")));
    assert!(!is_same_origin_request(host, None, Some("same-site")));

    // 실제 TCP 요청: 다른 사이트에서 보낸 사전 등록은 403이고 사전이 바뀌지 않는다.
    let state = sample_state();
    let send = |payload: String| -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::clone(&state);
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_connection(stream, &state);
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let _ = client.write_all(payload.as_bytes());
        let _ = client.shutdown(std::net::Shutdown::Write);
        let mut resp = String::new();
        let _ = client.read_to_string(&mut resp);
        handle.join().unwrap();
        resp
    };
    let body = r#"{"pattern":"가상 거래처","road_address":"서울특별시 가상구 가나다로 15-3"}"#;
    let post = |extra: &str| {
        format!(
            "POST /api/dict HTTP/1.1
Host: 127.0.0.1:7878
Content-Type: text/plain
{extra}Content-Length: {}

{body}",
            body.len()
        )
    };

    let cross = send(post(
        "Origin: http://evil.example
",
    ));
    assert!(cross.starts_with("HTTP/1.1 403 Forbidden"), "{cross}");
    let fetch_meta = send(post(
        "Sec-Fetch-Site: cross-site
",
    ));
    assert!(
        fetch_meta.starts_with("HTTP/1.1 403 Forbidden"),
        "{fetch_meta}"
    );
    let cross_delete = send(
        "POST /api/dict/delete HTTP/1.1
Host: 127.0.0.1:7878
Origin: http://evil.example
Content-Length: 0

"
        .to_owned(),
    );
    assert!(
        cross_delete.starts_with("HTTP/1.1 403 Forbidden"),
        "{cross_delete}"
    );
    assert!(state.dict.read().unwrap().is_empty());

    // 읽기 전용 요청은 Origin과 관계없이 처리한다(응답은 브라우저가 다른 사이트에 넘기지 않는다).
    let read = send(
        "GET /api/info HTTP/1.1
Host: 127.0.0.1:7878
Origin: http://evil.example

"
        .to_owned(),
    );
    assert!(read.starts_with("HTTP/1.1 200 OK"), "{read}");

    // 화면(같은 출처)과 비브라우저 클라이언트의 등록은 그대로 된다.
    let same = send(post(
        "Origin: http://127.0.0.1:7878
Sec-Fetch-Site: same-origin
",
    ));
    assert!(same.starts_with("HTTP/1.1 200 OK"), "{same}");
    let cli = send(post(""));
    assert!(cli.starts_with("HTTP/1.1 200 OK"), "{cli}");
    assert_eq!(state.dict.read().unwrap().entries().len(), 1);
}

#[test]
fn host_check_allows_ip_literals_but_not_domains_on_wildcard_bind() {
    // 루프백 바인딩: 로컬 이름·루프백 IP만 허용한다.
    assert!(is_allowed_host("localhost:7878", "127.0.0.1"));
    assert!(is_allowed_host("127.0.0.1:7878", "127.0.0.1"));
    assert!(is_allowed_host("[::1]:7878", "127.0.0.1"));
    assert!(!is_allowed_host("192.168.0.10:7878", "127.0.0.1"));
    assert!(!is_allowed_host("evil.example:7878", "127.0.0.1"));

    // 모든 인터페이스 바인딩: 다른 기기의 IP 리터럴은 허용하되 도메인 이름은 거부한다.
    for wildcard in ["0.0.0.0", "::", "[::]"] {
        assert!(is_allowed_host("192.168.0.10:7878", wildcard), "{wildcard}");
        assert!(is_allowed_host("[fe80::1]:7878", wildcard), "{wildcard}");
        assert!(is_allowed_host("localhost", wildcard), "{wildcard}");
        assert!(
            !is_allowed_host("evil.example:7878", wildcard),
            "{wildcard}"
        );
        assert!(
            !is_allowed_host("127.0.0.1.evil.example", wildcard),
            "{wildcard}"
        );
    }

    // 특정 주소 바인딩: 그 주소와 루프백만 허용한다.
    assert!(is_allowed_host("192.168.0.10:7878", "192.168.0.10"));
    assert!(!is_allowed_host("192.168.0.11:7878", "192.168.0.10"));
}

#[test]
fn autocomplete_excel_decode_batch_duplicates_and_xlsx_export_work() {
    let state = sample_state();

    // 1. 실시간 자동완성 API
    let ac = dispatch(
        &Request {
            method: "GET".to_owned(),
            path: "/api/autocomplete".to_owned(),
            query: "q=%EA%B0%80%EB%82%98&limit=5".to_owned(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(ac.status, 200);
    let ac_str = String::from_utf8(ac.body).unwrap();
    assert!(ac_str.contains("가나다로"), "{ac_str}");

    // 2. 엑셀(.xlsx) 업로드 디코딩 + 일괄 정제(원본 열 보존 + 중복 주소 묶기)
    let headers = vec!["주문번호".to_owned(), "주소".to_owned()];
    let rows = vec![
        vec![
            "ORD-1".to_owned(),
            "서울특별시 가상구 가나다로 15-3, 3층".to_owned(),
        ],
        vec!["ORD-2".to_owned(), "서울 가상구 가상동 130 3층".to_owned()],
        vec!["ORD-3".to_owned(), "세종특별자치시 하늘대로 50".to_owned()],
    ];
    let xlsx_bytes = excel::write_xlsx_bytes("주문목록", &headers, &rows).unwrap();

    let dec = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/decode".to_owned(),
            query: String::new(),
            body: xlsx_bytes.clone(),
        },
        &state,
    );
    assert_eq!(dec.status, 200);
    let dec_str = String::from_utf8(dec.body).unwrap();
    assert!(dec_str.contains("\"mode\":\"xlsx\""), "{dec_str}");
    assert!(
        dec_str.contains("\"active_sheet\":\"주문목록\""),
        "{dec_str}"
    );

    let batch = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/batch".to_owned(),
            query: "col=1&header=1&threshold=0.95".to_owned(),
            body: xlsx_bytes,
        },
        &state,
    );
    assert_eq!(batch.status, 200);
    let b_str = String::from_utf8(batch.body).unwrap();
    assert!(b_str.contains("\"total\":3"), "{b_str}");
    assert!(b_str.contains("\"confirmed\":3"), "{b_str}");
    assert!(b_str.contains("\"duplicate_groups\":1"), "{b_str}");
    assert!(b_str.contains("\"duplicate_rows\":2"), "{b_str}");
    assert!(
        b_str.contains("\"orig_headers\":[\"주문번호\",\"주소\"]"),
        "{b_str}"
    );
    assert!(b_str.contains("\"orig\":[\"ORD-1\""), "{b_str}");

    // 3. 엑셀(.xlsx) 내보내기 왕복
    let tsv =
        "주문번호\t도로명주소\nORD-1\t서울특별시 가상구 가나다로 15-3, 3층 (가상동, 가상파크)\n";
    let exp = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/export/xlsx".to_owned(),
            query: "sheet=결과".to_owned(),
            body: tsv.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(exp.status, 200);
    assert!(excel::is_xlsx_bytes(&exp.body));
    let parsed = excel::read_xlsx_rows(&exp.body, None, 10).unwrap();
    assert_eq!(parsed.active_sheet, "결과");
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.rows[1][0], "ORD-1");

    // 4. 예제 엑셀(.xlsx) 다운로드
    let sample = dispatch(
        &Request {
            method: "GET".to_owned(),
            path: "/api/sample/xlsx".to_owned(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(sample.status, 200);
    assert!(excel::is_xlsx_bytes(&sample.body));
}

#[test]
fn user_dict_api_and_equivalent_dong_duplicates_work() {
    let state = sample_state();

    // 1. 표준 도로명주소만 넣어도 DB에서 25자리 건물관리번호를 자동 연결해 기억한다.
    let add = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/dict".to_owned(),
            query: String::new(),
            body: r#"{"pattern":"우리회사 본사","road_address":"서울특별시 가상구 가나다로 15-3","note":"사내 약칭"}"#
                .as_bytes()
                .to_vec(),
        },
        &state,
    );
    assert_eq!(add.status, 200);
    let add_str = String::from_utf8(add.body).unwrap();
    assert!(add_str.contains("\"ok\":true"), "{add_str}");
    assert!(add_str.contains("\"count\":1"), "{add_str}");
    assert!(add_str.contains("\"in_db\":true"), "{add_str}");

    // 2. 단건 조회: 패턴 + 뒤쪽 3F 상세주소까지 내 사전 확정 + 3층으로 정규화
    let hit = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/search".to_owned(),
            query: String::new(),
            body: r#"{"query":"우리회사 본사 3F"}"#.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(hit.status, 200);
    let hit_str = String::from_utf8(hit.body).unwrap();
    assert!(hit_str.contains("\"code\":\"user_dict\""), "{hit_str}");
    assert!(hit_str.contains("\"from_dict\":true"), "{hit_str}");
    assert!(hit_str.contains("\"detail\":\"3층\""), "{hit_str}");
    assert!(hit_str.contains("\"postal_code\":\"09902\""), "{hit_str}");

    // 3. 일괄 정제: 내 사전 적중 + A동/가동 동일 세대 중복 묶기 확인
    let batch_body = "우리회사 본사 A동 1203호\n서울특별시 가상구 가나다로 15-3 가동 1203호\n"
        .as_bytes()
        .to_vec();
    let batch = dispatch(
        &Request {
            method: "POST".to_owned(),
            path: "/api/batch".to_owned(),
            query: "mode=lines&threshold=0.95".to_owned(),
            body: batch_body,
        },
        &state,
    );
    assert_eq!(batch.status, 200);
    let b_str = String::from_utf8(batch.body).unwrap();
    assert!(b_str.contains("\"dict_hits\":1"), "{b_str}");
    assert!(b_str.contains("\"duplicate_groups\":1"), "{b_str}");
    assert!(b_str.contains("\"duplicate_rows\":2"), "{b_str}");

    // 4. 목록 / TSV 내보내기 / 삭제
    let list = dispatch(
        &Request {
            method: "GET".to_owned(),
            path: "/api/dict".to_owned(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(list.status, 200);
    assert!(
        String::from_utf8(list.body)
            .unwrap()
            .contains("우리회사 본사")
    );

    let export = dispatch(
        &Request {
            method: "GET".to_owned(),
            path: "/api/dict/export".to_owned(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(export.status, 200);
    let tsv = String::from_utf8(export.body).unwrap();
    assert!(tsv.starts_with("pattern\tmgmt_no\troad_address"), "{tsv}");
    assert!(tsv.contains("우리회사 본사"), "{tsv}");

    let del = dispatch(
        &Request {
            method: "DELETE".to_owned(),
            path: "/api/dict".to_owned(),
            query: "pattern=%EC%9A%B0%EB%A6%AC%ED%9A%8C%EC%82%AC%20%EB%B3%B8%EC%82%AC".to_owned(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(del.status, 200);
    let del_str = String::from_utf8(del.body).unwrap();
    assert!(del_str.contains("\"removed\":true"), "{del_str}");
    assert!(del_str.contains("\"count\":0"), "{del_str}");
}

fn make_gui_month_fixtures(root: &Path) -> (PathBuf, PathBuf) {
    let prev = root.join("gui_prev");
    std::fs::create_dir_all(&prev).unwrap();
    let roads = "910001000001|은하로|Eunha-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n";
    std::fs::write(prev.join("road_code.txt"), roads).unwrap();
    std::fs::write(
        prev.join("address.txt"),
        "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
         9100010100100020000000001|910001000001|01|0|20|0|91002||||0\n",
    )
    .unwrap();
    std::fs::write(
        prev.join("jibun.txt"),
        "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
         9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n",
    )
    .unwrap();
    std::fs::write(
        prev.join("extra.txt"),
        "9100010100100010000000001|9100051000|별빛1동|91001||||구빌딩|0\n\
         9100010100100020000000001|9100051000|별빛1동|91002||||옛상가|0\n",
    )
    .unwrap();
    std::fs::write(
        prev.join("[자료건수]주소DB(2026년 10월 31일 기준).txt"),
        "2026년 10월 31일 기준 주소DB\n1.도로명코드\n전체분 : 1\n2. 주소\n전체분 : 2\n가상 : 2\n3. 지번\n전체분 : 2\n가상 : 2\n4. 부가정보\n전체분 : 2\n가상 : 2\n",
    )
    .unwrap();

    let next = root.join("gui_next");
    std::fs::create_dir_all(&next).unwrap();
    std::fs::write(next.join("road_code.txt"), roads).unwrap();
    std::fs::write(
        next.join("address.txt"),
        "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
         9100010100100030000000001|910001000001|01|0|30|0|91003||||0\n",
    )
    .unwrap();
    std::fs::write(
        next.join("jibun.txt"),
        "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
         9100010100100030000000001|1|9100010100|가상특별시|가상구|별빛동||0|30|0|1\n",
    )
    .unwrap();
    std::fs::write(
        next.join("extra.txt"),
        "9100010100100010000000001|9100051000|별빛1동|91001||||신빌딩|0\n\
         9100010100100030000000001|9100051000|별빛1동|91003||||별빛센터|0\n",
    )
    .unwrap();
    std::fs::write(
        next.join("[자료건수]주소DB(2026년 11월 30일 기준).txt"),
        "2026년 11월 30일 기준 주소DB\n1.도로명코드\n전체분 : 1\n2. 주소\n전체분 : 2\n가상 : 2\n3. 지번\n전체분 : 2\n가상 : 2\n4. 부가정보\n전체분 : 2\n가상 : 2\n",
    )
    .unwrap();
    (prev, next)
}

#[test]
fn db_update_api_preview_apply_rollback_and_security_guards() {
    let root = std::env::temp_dir().join(format!(
        "barojuso-ui-update-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let (prev_dir, next_dir) = make_gui_month_fixtures(&root);
    let cache_path = root.join("barojuso.idx");

    // 이전 달 캐시 v4 구축
    let staged =
        update::prepare_update(&prev_dir, &cache_path, None, None, false, |_, _| {}).unwrap();
    let (init_db, _) = staged.commit().unwrap();
    let stats = init_db.stats();

    let mut dict = UserDict::in_memory();
    dict.upsert(DictEntry {
        pattern: "가상구 옛상가".to_owned(),
        mgmt_no: "9100010100100020000000001".to_owned(),
        road_address: String::new(),
        detail: String::new(),
        note: "없어질 건물".to_owned(),
    })
    .unwrap();

    let state = Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(init_db),
            stats,
            load_ms: 1,
            is_sample: true,
        }),
        dict: RwLock::new(dict),
        source_label: "barojuso.idx".to_owned(),
        cache_path: Some(cache_path.clone()),
        from_cache: true,
        allowed_host: "127.0.0.1".to_owned(),
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit: None,
    });

    // 1. 존재하지 않는 폴더 및 파일 경로 거절 (400)
    let bad_dir = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/preview".into(),
            query: String::new(),
            body: r#"{"dir":"no_such_dir_xyz_999"}"#.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(bad_dir.status, 400);

    let mut body_file = Vec::new();
    let _ = body_file.write_all(b"{\"dir\":");
    let _ = write_json_str(&mut body_file, &cache_path.to_string_lossy());
    let _ = body_file.write_all(b"}");
    let not_a_dir = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/preview".into(),
            query: String::new(),
            body: body_file,
        },
        &state,
    );
    assert_eq!(not_a_dir.status, 400);

    // 2. CSRF 차단 확인: 외부 출처의 /api/db/preview·/api/db/apply·/api/db/rollback 모두 403
    for ep in ["/api/db/preview", "/api/db/apply", "/api/db/rollback"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let s_clone = Arc::clone(&state);
        let h = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_connection(stream, &s_clone);
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let req = format!(
            "POST {ep} HTTP/1.1\r\nHost: 127.0.0.1:7878\r\nOrigin: http://evil.example\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        client.write_all(req.as_bytes()).unwrap();
        let _ = client.shutdown(std::net::Shutdown::Write);
        let mut raw = String::new();
        client.read_to_string(&mut raw).unwrap();
        h.join().unwrap();
        assert!(
            raw.starts_with("HTTP/1.1 403 Forbidden"),
            "{ep} must reject CSRF: {raw}"
        );
    }

    // 3. 동시 빌드 잠금 확인: Running 상태에서는 두 번째 요청을 409로 거절
    {
        let mut mgr = state.updater.lock().unwrap();
        mgr.phase = UpdatePhase::Running;
    }
    let mut next_body = Vec::new();
    let _ = next_body.write_all(b"{\"dir\":");
    let _ = write_json_str(&mut next_body, &next_dir.to_string_lossy());
    let _ = next_body.write_all(b",\"force\":false}");
    let busy = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/preview".into(),
            query: String::new(),
            body: next_body.clone(),
        },
        &state,
    );
    assert_eq!(busy.status, 409);
    {
        let mut mgr = state.updater.lock().unwrap();
        mgr.phase = UpdatePhase::Idle;
    }

    // 4. 미리 보기 시작 → 기존 DB 검색은 그대로 유지 → 완료 후 diff·사전 영향 확인
    let started = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/preview".into(),
            query: String::new(),
            body: next_body,
        },
        &state,
    );
    assert_eq!(started.status, 202);

    // 미리 보기 중에도 기존 DB 검색이 정상 동작해야 한다.
    let live_search = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/search".into(),
            query: "q=%EC%9D%80%ED%95%98%EB%A1%9C%2020".into(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(live_search.status, 200);
    assert!(
        String::from_utf8(live_search.body)
            .unwrap()
            .contains("\"status_key\":\"confirmed\"")
    );

    let mut status_json = String::new();
    for _ in 0..100 {
        let st = dispatch(
            &Request {
                method: "GET".into(),
                path: "/api/db/status".into(),
                query: String::new(),
                body: Vec::new(),
            },
            &state,
        );
        status_json = String::from_utf8(st.body).unwrap();
        if status_json.contains("\"phase\":\"ready\"") {
            break;
        }
        assert!(
            !status_json.contains("\"phase\":\"error\""),
            "unexpected error: {status_json}"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(status_json.contains("\"phase\":\"ready\""), "{status_json}");
    assert!(
        status_json.contains("\"new_base_date\":\"2026-11-30\""),
        "{status_json}"
    );
    assert!(status_json.contains("\"added\":1"), "{status_json}");
    assert!(status_json.contains("\"abolished\":1"), "{status_json}");
    assert!(status_json.contains("\"changed\":1"), "{status_json}");
    assert!(
        status_json.contains("\"missing_in_new\":1"),
        "{status_json}"
    );
    assert!(status_json.contains("가상구 옛상가"), "{status_json}");

    // 5. 교체 적용 → /api/info 기준일 갱신, 새 주소 검색 가능, 이전 백업 생성 확인
    let applied = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/apply".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(applied.status, 200);
    let info = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/info".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    let info_str = String::from_utf8(info.body).unwrap();
    assert!(
        info_str.contains("\"base_date\":\"2026-11-30\""),
        "{info_str}"
    );
    assert!(info_str.contains("\"has_backup\":true"), "{info_str}");
    assert!(
        info_str.contains("\"backup_base_date\":\"2026-10-31\""),
        "{info_str}"
    );

    let new_search = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/search".into(),
            query: "q=%EC%9D%80%ED%95%98%EB%A1%9C%2030".into(),
            body: Vec::new(),
        },
        &state,
    );
    assert!(
        String::from_utf8(new_search.body)
            .unwrap()
            .contains("\"status_key\":\"confirmed\"")
    );

    // 6. 한 번의 API 호출로 이전 DB(2026-10-31)로 되돌리기
    let rolled = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/db/rollback".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(rolled.status, 200);
    let info_after = dispatch(
        &Request {
            method: "GET".into(),
            path: "/api/info".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert!(
        String::from_utf8(info_after.body)
            .unwrap()
            .contains("\"base_date\":\"2026-10-31\"")
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 일괄 정제 결과의 행 하나에서 검사에 쓰는 값.
#[derive(Debug)]
struct BatchRow {
    src_row: usize,
    status: String,
    code: String,
    mgmt_no: String,
    from_dict: bool,
}

fn json_str_after(chunk: &str, key: &str) -> String {
    let pat = format!("\"{key}\":\"");
    chunk
        .find(&pat)
        .map(|at| {
            let rest = &chunk[at + pat.len()..];
            rest[..rest.find('"').unwrap_or(rest.len())].to_owned()
        })
        .unwrap_or_default()
}

fn parse_batch_rows(body: &str) -> Vec<BatchRow> {
    body.split("{\"src_row\":")
        .skip(1)
        .map(|chunk| {
            let digits: String = chunk.chars().take_while(char::is_ascii_digit).collect();
            BatchRow {
                src_row: digits.parse().expect("src_row"),
                status: json_str_after(chunk, "status"),
                code: json_str_after(chunk, "code"),
                mgmt_no: json_str_after(chunk, "mgmt_no"),
                from_dict: chunk.contains("\"from_dict\":true"),
            }
        })
        .collect()
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

/// 실제 주소DB와 평가셋으로 파일 → 일괄 정제 → 사전 적용을 끝까지 돌려 본다.
///
/// `BAROJUSO_E2E_DB`(캐시 파일)와 `BAROJUSO_E2E_SET`(barojuso-eval 테스트셋)을 주고
/// `cargo test -p barojuso --release e2e_ -- --ignored --nocapture`로 실행한다.
/// 행 수 보존, 원본 행 번호, 검색 결과 일치, 사전 적용·비적용을 확인하고 집계만 출력한다.
#[test]
#[ignore = "실제 주소DB와 평가셋이 필요하다"]
fn e2e_batch_preserves_rows_and_matches_engine_on_real_data() {
    use crate::dict::DictEntry;
    let (Ok(db_path), Ok(set_path)) = (
        std::env::var("BAROJUSO_E2E_DB"),
        std::env::var("BAROJUSO_E2E_SET"),
    ) else {
        panic!("BAROJUSO_E2E_DB와 BAROJUSO_E2E_SET을 지정하세요");
    };
    let limit: usize = std::env::var("BAROJUSO_E2E_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let db = AddressDb::load_cache(&db_path).expect("cache loads");
    let stats = db.stats();
    let state = Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(db),
            stats,
            load_ms: 0,
            is_sample: false,
        }),
        dict: RwLock::new(UserDict::in_memory()),
        source_label: "e2e".to_string(),
        cache_path: None,
        from_cache: true,
        allowed_host: "127.0.0.1".to_string(),
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit: None,
    });
    let text = std::fs::read_to_string(&set_path).expect("set");
    let inputs: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("kind\t"))
        .filter_map(|l| l.split('\t').nth(2))
        .take(limit)
        .collect();

    // 고객 파일 모양: 헤더, CRLF, 따옴표 안 쉼표, 주소 칸이 빈 행, 완전히 빈 줄.
    let mut csv = String::from("고객번호,주소,메모\r\n");
    let mut expected: Vec<(usize, Option<&str>)> = Vec::new();
    let mut line = 1usize;
    for (i, input) in inputs.iter().enumerate() {
        if i % 101 == 50 {
            csv.push_str("\r\n");
            line += 1;
        }
        line += 1;
        if i % 97 == 13 {
            csv.push_str(&format!("C{i},,주소 없음\r\n"));
            expected.push((line, None));
            line += 1;
        }
        csv.push_str(&format!("C{i},{},메모, \"쉼표\"\r\n", csv_field(input)));
        expected.push((line, Some(input)));
    }
    let run = |state: &Arc<AppState>, body: &[u8], query: &str| {
        let started = Instant::now();
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: "/api/batch".into(),
                query: query.into(),
                body: body.to_vec(),
            },
            state,
        );
        assert_eq!(resp.status, 200);
        let body = String::from_utf8(resp.body).expect("utf-8");
        (body, started.elapsed().as_secs_f64())
    };
    let check = |label: &str, body: &str, dict_hits_expected: &[usize]| {
        let db = state.current_db();
        let rows = parse_batch_rows(body);
        assert!(body.contains("\"truncated\":false"), "{label}: 잘림");
        assert_eq!(rows.len(), expected.len(), "{label}: 행 수");
        let mut mismatched = 0usize;
        let mut dict_rows = Vec::new();
        for (row, (src_row, input)) in rows.iter().zip(&expected) {
            assert_eq!(row.src_row, *src_row, "{label}: 원본 행 번호");
            match input {
                None => assert_eq!(row.status, "없음", "{label}: 빈 주소 행"),
                Some(input) if row.from_dict => {
                    assert_eq!(row.code, "user_dict");
                    dict_rows.push(row.src_row);
                    let _ = input;
                }
                Some(input) => {
                    let direct = db.search(input);
                    let mgmt = direct.best().map(|e| e.mgmt_no()).unwrap_or_default();
                    if row.status != direct.status.label() || row.mgmt_no != mgmt {
                        mismatched += 1;
                    }
                }
            }
        }
        assert_eq!(mismatched, 0, "{label}: 직접 검색과 다른 행");
        assert_eq!(dict_rows, dict_hits_expected, "{label}: 사전 적용 행");
        rows
    };

    let (body, secs) = run(&state, csv.as_bytes(), "mode=csv&col=1&header=1");
    let rows = check("CSV", &body, &[]);
    let empty = expected.iter().filter(|(_, i)| i.is_none()).count();
    assert!(
        body.contains(&format!("\"empty_inputs\":{empty}")),
        "빈 주소 수"
    );
    let count = |s: &str| rows.iter().filter(|r| r.status == s).count();
    eprintln!(
        "CSV {}행 ({secs:.2}초): 확정 {} / 모호 {} / 없음 {} (빈 주소 {empty})",
        rows.len(),
        count("확정"),
        count("모호"),
        count("없음")
    );

    // 같은 내용을 xlsx로 올려도 행 번호와 결과가 같아야 한다.
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut xlsx_line = 1usize;
    for (src_row, input) in &expected {
        while xlsx_line + 1 < *src_row {
            table.push(vec![String::new(); 3]);
            xlsx_line += 1;
        }
        table.push(vec![
            format!("C{src_row}"),
            input.unwrap_or("").to_owned(),
            "메모".to_owned(),
        ]);
        xlsx_line += 1;
    }
    let headers = vec!["고객번호".to_owned(), "주소".to_owned(), "메모".to_owned()];
    let xlsx = excel::write_xlsx_bytes("고객", &headers, &table).expect("xlsx");
    let (xbody, xsecs) = run(&state, &xlsx, "col=1&header=1");
    check("XLSX", &xbody, &[]);
    eprintln!("XLSX {}행 ({xsecs:.2}초): CSV와 같음", expected.len());

    // 사전: DB와 이어진 항목은 그 행에만 적용되고, DB에 없는 주소를 가리키는 항목은 적용되지 않는다.
    let confirmed: Vec<(usize, &str, String)> = rows
        .iter()
        .zip(&expected)
        .filter(|(r, _)| r.status == "확정")
        .map(|(r, (_, i))| (r.src_row, i.unwrap_or(""), r.mgmt_no.clone()))
        .collect();
    let (hit_row, hit_input, hit_mgmt) = confirmed.first().cloned().expect("확정 행");
    let (_, miss_input, _) = confirmed.get(1).cloned().expect("확정 행 둘");
    {
        let mut dict = state.dict.write().unwrap();
        dict.upsert(DictEntry {
            pattern: hit_input.to_owned(),
            mgmt_no: hit_mgmt.clone(),
            road_address: String::new(),
            detail: String::new(),
            note: String::new(),
        })
        .unwrap();
        dict.upsert(DictEntry {
            pattern: miss_input.to_owned(),
            mgmt_no: "9999999999999999999999999".to_owned(),
            road_address: String::new(),
            detail: String::new(),
            note: String::new(),
        })
        .unwrap();
    }
    let same_input_rows: Vec<usize> = expected
        .iter()
        .filter(|(_, i)| *i == Some(hit_input))
        .map(|(r, _)| *r)
        .collect();
    assert!(same_input_rows.contains(&hit_row));
    let (dbody, _) = run(&state, csv.as_bytes(), "mode=csv&col=1&header=1");
    let drows = check("CSV+사전", &dbody, &same_input_rows);
    assert!(
        drows
            .iter()
            .filter(|r| r.from_dict)
            .all(|r| r.mgmt_no == hit_mgmt),
        "사전 적용 행의 관리번호"
    );
    eprintln!(
        "사전: 이어진 항목 1개 → {}행 적용, DB에 없는 항목 1개 → 적용 0행",
        same_input_rows.len()
    );
}

#[test]
fn rejects_unclosed_csv_quote_and_column_limit_while_preserving_multiline_originals() {
    let state = sample_state();

    // 1. 닫히지 않은 CSV 따옴표는 시작 행 번호와 함께 400 오류를 낸다.
    let unclosed_csv = "고객번호,주소,메모\nC001,가나다로 12,정상\nC002,\"가나다로 15-3\nC003,가나다로 12,다음행\n";
    let err_parse = parse_csv_rows(unclosed_csv).unwrap_err();
    assert!(err_parse.contains("3행"), "{err_parse}");
    assert_eq!(guess_delim_mode(unclosed_csv), DelimMode::Csv);

    for ep in ["/api/decode", "/api/batch"] {
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: ep.into(),
                query: if ep == "/api/batch" {
                    "mode=csv&col=1&header=1".into()
                } else {
                    String::new()
                },
                body: unclosed_csv.as_bytes().to_vec(),
            },
            &state,
        );
        assert_eq!(resp.status, 400, "{ep}");
        let body = String::from_utf8(resp.body).unwrap();
        assert!(body.contains("3행") && body.contains("따옴표"), "{body}");
    }

    // 2. CSV·TSV 열 한도(512열) 밖 칸이 모두 비어 있으면 값을 잃지 않으므로 그대로 읽는다.
    let trailing_csv = format!("가나다로 12{}\n", ",".repeat(excel::MAX_COLS + 20));
    let trailing_rows = parse_csv_rows(&trailing_csv).unwrap();
    assert_eq!(trailing_rows[0].len(), excel::MAX_COLS);
    assert_eq!(trailing_rows[0][0], "가나다로 12");
    let mut trailing_tsv: Vec<&str> = vec!["가나다로 12"];
    trailing_tsv.extend(std::iter::repeat_n("", excel::MAX_COLS + 20));
    assert!(fit_column_limit(&mut trailing_tsv));
    assert_eq!(trailing_tsv.len(), excel::MAX_COLS);

    // 한도 밖 칸에 값이 있으면 행 번호와 함께 400 오류를 낸다.
    let over_csv = format!("{}\n", vec!["x"; excel::MAX_COLS + 1].join(","));
    let over_csv_resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=csv&col=0".into(),
            body: over_csv.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(over_csv_resp.status, 400);
    let over_csv_body = String::from_utf8(over_csv_resp.body).unwrap();
    assert!(
        over_csv_body.contains("1행") && over_csv_body.contains("512"),
        "{over_csv_body}"
    );

    let over_tsv = format!("a\tb\n{}\n", vec!["x"; excel::MAX_COLS + 1].join("\t"));
    let over_tsv_resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/decode".into(),
            query: "mode=tsv".into(),
            body: over_tsv.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(over_tsv_resp.status, 400);
    let over_tsv_body = String::from_utf8(over_tsv_resp.body).unwrap();
    assert!(
        over_tsv_body.contains("2행") && over_tsv_body.contains("512"),
        "{over_tsv_body}"
    );

    // 3. 정상 셀 내부 줄바꿈(\n), 이스케이프 따옴표(""), 앞뒤 공백은 원본 그대로 보존된다.
    let valid_csv = " 고객번호 ,주소,메모\n\
        \" C001 \",\"  서울특별시 가상구\n가나다로 15-3, 3층  \",\"문 앞 \"\"안전\"\"\n배송\"\n\
        C002,가나다로 12,단일행\n";
    assert_eq!(guess_delim_mode(valid_csv), DelimMode::Csv);

    let batch = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=csv&col=1&header=1".into(),
            body: valid_csv.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(batch.status, 200);
    let b_str = String::from_utf8(batch.body).unwrap();
    assert!(b_str.contains("\"total\":2"), "{b_str}");
    assert!(b_str.contains("\"confirmed\":2"), "{b_str}");
    // 원본 헤더·원본 셀 앞뒤 공백·줄바꿈·따옴표 보존 및 물리 행 번호(2행·4행) 확인
    assert!(
        b_str.contains("\"orig_headers\":[\" 고객번호 \",\"주소\",\"메모\"]"),
        "{b_str}"
    );
    assert!(
        b_str.contains("\"orig\":[\" C001 \",\"  서울특별시 가상구\\n가나다로 15-3, 3층  \",\"문 앞 \\\"안전\\\"\\n배송\"]"),
        "{b_str}"
    );
    assert!(b_str.contains("{\"src_row\":2,"), "{b_str}");
    assert!(b_str.contains("{\"src_row\":5,"), "{b_str}");

    // 4. JSON 형식 /api/export/xlsx 왕복에서도 앞뒤 공백과 셀 내부 줄바꿈이 그대로 살아 남는다.
    let export_json = r#"{"headers":[" 고객번호 ","메모"],"rows":[[" C001 ","첫째줄\n둘째줄  "]]}"#;
    let exp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/export/xlsx".into(),
            query: "sheet=보존확인".into(),
            body: export_json.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(exp.status, 200);
    let round = excel::read_xlsx_rows(&exp.body, Some("보존확인"), 10).unwrap();
    assert_eq!(round.rows[0], vec![" 고객번호 ", "메모"]);
    assert_eq!(round.rows[1], vec![" C001 ", "첫째줄\n둘째줄  "]);
}

#[test]
fn rejects_missing_xlsx_sheet_and_reports_corrupted_cp949_in_api() {
    let state = sample_state();

    // 1. 없는 시트 이름 요청 시 첫 시트로 대체하지 않고 있는 시트 목록과 함께 400 오류를 낸다.
    let headers = vec!["주문번호".to_owned(), "주소".to_owned()];
    let rows = vec![vec!["ORD-1".to_owned(), "가나다로 12".to_owned()]];
    let xlsx = excel::write_xlsx_bytes("고객_12월", &headers, &rows).unwrap();
    for ep in ["/api/decode", "/api/batch"] {
        let resp = dispatch(
            &Request {
                method: "POST".into(),
                path: ep.into(),
                query: "sheet=%EC%97%86%EB%8A%94%EC%8B%9C%ED%8A%B8&col=1&header=1".into(),
                body: xlsx.clone(),
            },
            &state,
        );
        assert_eq!(resp.status, 400, "{ep}");
        let body = String::from_utf8(resp.body).unwrap();
        assert!(
            body.contains("없는시트") && body.contains("고객_12월"),
            "{body}"
        );
    }

    // 2. 손상된 CP949 바이트:
    //    1행: 정상 CP949 "가나다로 12"
    //    2행: 0xFF 0xFE (UTF-8·CP949 모두 무효)
    let mut broken = Vec::new();
    broken.extend_from_slice(b"\xb0\xa1\xb3\xaa\xb4\xd9\xb7\xce 12\n");
    broken.extend_from_slice(b"\xff\xfe bad\n");

    // /api/decode는 미리보기와 함께 손상 행 수·첫 위치를 알린다.
    let dec = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/decode".into(),
            query: "mode=lines".into(),
            body: broken.clone(),
        },
        &state,
    );
    assert_eq!(dec.status, 200);
    let dec_str = String::from_utf8(dec.body).unwrap();
    assert!(dec_str.contains("\"encoding\":\"CP949\""), "{dec_str}");
    assert!(
        dec_str.contains("\"encoding_errors\":{\"count\":1,\"first_line\":2"),
        "{dec_str}"
    );

    // /api/batch는 기본으로 400 오류를 내고 손상 행 수·첫 위치를 알린다.
    let batch_strict = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: broken.clone(),
        },
        &state,
    );
    assert_eq!(batch_strict.status, 400);
    let strict_str = String::from_utf8(batch_strict.body).unwrap();
    assert!(
        strict_str.contains("1개 행") && strict_str.contains("2행"),
        "{strict_str}"
    );

    // allow_lossy=1이면 손상 행만 인코딩 오류 표시로 분리하고 정상 행은 계속 처리한다.
    let batch_lossy = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines&allow_lossy=1".into(),
            body: broken,
        },
        &state,
    );
    assert_eq!(batch_lossy.status, 200);
    let lossy_str = String::from_utf8(batch_lossy.body).unwrap();
    assert!(lossy_str.contains("\"confirmed\":1"), "{lossy_str}");
    assert!(
        lossy_str.contains("\"encoding_error_rows\":1"),
        "{lossy_str}"
    );
    assert!(lossy_str.contains("\"encoding_error\":true"), "{lossy_str}");
    assert!(lossy_str.contains("인코딩 손상 행 (2행"), "{lossy_str}");
}

#[test]
fn separates_unparsed_delivery_points_and_matches_auto_and_manual_keys() {
    // 1. 미해석 상세(`별관 접수처` vs `본관 접수처`):
    //    정제 상세주소에 원문 꼬리를 보존하고, 같은 건물 그룹으로는 묶이되 같은 배송 지점으로는 묶지 않는다.
    let state = sample_state();
    let body = "서울특별시 가상구 가나다로 15-3 별관 접수처\n\
                서울특별시 가상구 가나다로 15-3 본관 접수처\n\
                서울특별시 가상구 가나다로 15-3 1층 별관 접수처\n\
                서울특별시 가상구 가나다로 15-3 1층 본관 접수처\n";
    let resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: body.as_bytes().to_vec(),
        },
        &state,
    );
    assert_eq!(resp.status, 200);
    let json = String::from_utf8(resp.body).unwrap();
    assert!(json.contains("\"detail\":\"별관 접수처\""), "{json}");
    assert!(json.contains("\"detail\":\"본관 접수처\""), "{json}");
    assert!(json.contains("\"detail\":\"1층 별관 접수처\""), "{json}");
    assert!(json.contains("\"detail\":\"1층 본관 접수처\""), "{json}");
    assert!(json.contains("\"building_groups\":1"), "{json}");
    assert!(json.contains("\"building_rows\":4"), "{json}");
    assert!(json.contains("\"duplicate_groups\":0"), "{json}");
    assert!(json.contains("\"duplicate_rows\":0"), "{json}");
    assert!(json.contains("\"delivery_needs_check\":4"), "{json}");

    // 같은 건물에 다른 주문이 없으면 미해석 상세가 있어도 확인 대상으로 세지 않는다.
    let single = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: "서울특별시 가상구 가나다로 15-3 별관 접수처\n서울특별시 가상구 가나다로 12\n"
                .as_bytes()
                .to_vec(),
        },
        &state,
    );
    let single_json = String::from_utf8(single.body).unwrap();
    assert!(
        single_json.contains("\"delivery_state\":\"needs_check\""),
        "{single_json}"
    );
    assert!(
        single_json.contains("\"delivery_needs_check\":0"),
        "{single_json}"
    );
    assert!(
        json.contains("\"delivery_state\":\"needs_check\""),
        "{json}"
    );

    // 미해석 꼬리의 글자가 같으면(공백 차이만 있으면) 같은 배송 지점으로 묶고 확인 대상에서 뺀다.
    let same_text = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/batch".into(),
            query: "mode=lines".into(),
            body: "서울특별시 가상구 가나다로 15-3 1층 일부호
                   서울특별시 가상구 가나다로 15-3 1층 일부 호
                   서울특별시 가상구 가나다로 15-3 별관 접수처
                   서울특별시 가상구 가나다로 15-3 별관접수처
                   서울특별시 가상구 가나다로 15-3 본관 접수처
"
            .as_bytes()
            .to_vec(),
        },
        &state,
    );
    let same_json = String::from_utf8(same_text.body).unwrap();
    assert!(same_json.contains("\"building_rows\":5"), "{same_json}");
    assert!(same_json.contains("\"duplicate_groups\":2"), "{same_json}");
    assert!(same_json.contains("\"duplicate_rows\":4"), "{same_json}");
    // `본관 접수처`만 같은 글자가 없어 확인 대상으로 남는다.
    assert!(
        same_json.contains("\"delivery_needs_check\":1"),
        "{same_json}"
    );

    // 2. 자동 승인 행, 모호 수동 후보 선택 행, 2층 추천 채택 행이 모두 서버의 같은 키를 공유한다.
    let mut db = AddressDb::new();
    db.add_text(
        "119902000001|중앙로|Jungang-ro|01|서울특별시|Seoul|가상구|Gasang-gu|가상동|Gasang-dong|1|101|0||||\n\
         119903000001|중앙로|Jungang-ro|01|서울특별시|Seoul|누리구|Nuri-gu|누리동|Nuri-dong|1|101|0||||\n",
        "road_code.txt",
    )
    .unwrap();
    db.add_text(
        "1199020100100010000000001|119902000001|01|0|10|0|09801||||0\n\
         1199030100100010000000001|119903000001|01|0|10|0|09802||||0\n",
        "address.txt",
    )
    .unwrap();
    db.build_index();
    let stats = db.stats();
    let multi_state = Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(db),
            stats,
            load_ms: 1,
            is_sample: true,
        }),
        dict: RwLock::new(UserDict::in_memory()),
        source_label: "multi".to_owned(),
        cache_path: None,
        from_cache: false,
        allowed_host: "127.0.0.1".to_owned(),
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit: None,
    });

    let expected_bkey = "1199020100100010000000001";
    let expected_dkey = "1199020100100010000000001|h:101";

    // (a) 자동 승인(확정) 행
    let auto_resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/search".into(),
            query: String::new(),
            body: r#"{"query":"서울특별시 가상구 중앙로 10 101호"}"#.as_bytes().to_vec(),
        },
        &multi_state,
    );
    let auto_json = String::from_utf8(auto_resp.body).unwrap();
    assert!(
        auto_json.contains("\"status_key\":\"confirmed\""),
        "{auto_json}"
    );
    assert!(
        auto_json.contains(&format!("\"building_key\":\"{expected_bkey}\"")),
        "{auto_json}"
    );
    assert!(
        auto_json.contains(&format!("\"delivery_key\":\"{expected_dkey}\"")),
        "{auto_json}"
    );

    // (b) 모호 행의 후보 객체(수동 선택용)
    let amb_resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/search".into(),
            query: String::new(),
            body: r#"{"query":"중앙로 10 101호"}"#.as_bytes().to_vec(),
        },
        &multi_state,
    );
    let amb_json = String::from_utf8(amb_resp.body).unwrap();
    assert!(
        amb_json.contains("\"status_key\":\"ambiguous\""),
        "{amb_json}"
    );
    assert!(
        amb_json.contains(&format!(
            "\"building_key\":\"{expected_bkey}\",\"delivery_key\":\"{expected_dkey}\",\"delivery_state\":\"exact\""
        )),
        "{amb_json}"
    );

    // (c) 2층 유연 추천 객체(`/api/suggest`)
    let sug_resp = dispatch(
        &Request {
            method: "POST".into(),
            path: "/api/suggest".into(),
            query: "limit=5".into(),
            body: r#"{"query":"서울특별시 가상구 증앙로 10 101호"}"#.as_bytes().to_vec(),
        },
        &multi_state,
    );
    let sug_json = String::from_utf8(sug_resp.body).unwrap();
    assert!(
        sug_json.contains(&format!(
            "\"detail\":\"101호\",\"detail_other\":\"\",\"building_key\":\"{expected_bkey}\",\"delivery_key\":\"{expected_dkey}\",\"delivery_state\":\"exact\""
        )),
        "{sug_json}"
    );
}

fn get(state: &Arc<AppState>, path: &str) -> Response {
    dispatch(
        &Request {
            method: "GET".into(),
            path: path.into(),
            query: String::new(),
            body: Vec::new(),
        },
        state,
    )
}

/// `prefix"이름"` 꼴로 쓰인 이름을 모두 모은다.
fn quoted_after<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(prefix) {
        rest = &rest[pos + prefix.len()..];
        if let Some(end) = rest.find('"') {
            out.push(&rest[..end]);
        }
    }
    out
}

#[test]
fn page_assets_are_served_with_their_types() {
    let state = sample_state();
    let page = get(&state, "/");
    let html = String::from_utf8(page.body).unwrap();
    for (path, content_type, body) in [
        ("/assets/app.css", CSS_TYPE, APP_CSS),
        ("/assets/logic.js", JS_TYPE, LOGIC_JS),
        ("/assets/app.js", JS_TYPE, APP_JS),
    ] {
        assert!(
            html.contains(path),
            "index.html이 {path}를 불러오지 않습니다"
        );
        let res = get(&state, path);
        assert_eq!(res.status, 200, "{path}");
        assert_eq!(res.content_type, content_type, "{path}");
        assert_eq!(res.body, body.as_bytes(), "{path}");
    }
    // 계산 함수가 화면 코드보다 먼저 실린다.
    assert!(html.find("/assets/logic.js") < html.find("/assets/app.js"));
    assert_eq!(get(&state, "/assets/none.js").status, 404);
    let post = dispatch(
        &Request {
            method: "POST".into(),
            path: "/assets/app.js".into(),
            query: String::new(),
            body: Vec::new(),
        },
        &state,
    );
    assert_eq!(post.status, 405);
}

#[test]
fn every_element_the_script_looks_up_exists_in_the_page() {
    // 페이지에 있는 id와, 스크립트가 템플릿으로 그리는 id를 함께 본다.
    let ids: std::collections::HashSet<&str> = quoted_after(INDEX_HTML, " id=\"")
        .into_iter()
        .chain(quoted_after(APP_JS, " id=\""))
        .collect();
    let mut wanted = quoted_after(APP_JS, "$(\"");
    wanted.extend(quoted_after(APP_JS, "getElementById(\""));
    assert!(
        wanted.len() > 50,
        "찾은 id가 너무 적습니다: {}",
        wanted.len()
    );
    let missing: Vec<&str> = wanted.into_iter().filter(|id| !ids.contains(id)).collect();
    assert!(missing.is_empty(), "index.html에 없는 id: {missing:?}");
}

#[test]
fn logic_script_exposes_what_the_page_uses() {
    for name in [
        "escapeHtml",
        "fmtConf",
        "confClass",
        "approvalLabel",
        "rowCandidates",
        "effectiveRow",
        "groupDuplicates",
        "sanitizeCell",
        "neutralizeFormula",
        "csvQuote",
    ] {
        assert!(
            LOGIC_JS.contains(&format!("    {name},\n")),
            "logic.js가 {name}을 내보내지 않습니다"
        );
    }
    assert!(LOGIC_JS.contains("root.BarojusoLogic = api"));
    assert!(APP_JS.contains("window.BarojusoLogic"));
}

#[test]
fn empty_db_with_cache_path_opens_first_run_setup() {
    let get = |path: &str| Request {
        method: "GET".into(),
        path: path.into(),
        query: String::new(),
        body: Vec::new(),
    };
    // 주소DB가 있는 평소 화면
    let normal = String::from_utf8(dispatch(&get("/api/info"), &sample_state()).body).unwrap();
    assert!(normal.contains("\"app\":\"barojuso\""), "{normal}");
    assert!(normal.contains("\"needs_setup\":false"), "{normal}");

    // 인자 없이 실행했는데 아직 주소DB가 없는 첫 설정 화면
    let db = AddressDb::new();
    db.build_index();
    let stats = db.stats();
    let state = Arc::new(AppState {
        live: RwLock::new(LiveDb {
            db: Arc::new(db),
            stats,
            load_ms: 0,
            is_sample: true,
        }),
        dict: RwLock::new(UserDict::in_memory()),
        source_label: "barojuso.idx".to_owned(),
        cache_path: Some(std::env::temp_dir().join("barojuso-first-run-never-written.idx")),
        from_cache: false,
        allowed_host: "127.0.0.1".to_owned(),
        updater: Mutex::new(UpdateManager::default()),
        heavy_in_use: Mutex::new(0),
        audit: None,
    });
    let info = String::from_utf8(dispatch(&get("/api/info"), &state).body).unwrap();
    assert!(info.contains("\"needs_setup\":true"), "{info}");
    assert!(info.contains("\"can_update\":true"), "{info}");
    assert!(info.contains("\"from_cache\":false"), "{info}");

    let found = dispatch(&get("/api/db/candidates"), &state);
    assert_eq!(found.status, 200);
    let body = String::from_utf8(found.body).unwrap();
    assert!(
        body.starts_with("{\"dirs\":[") && body.contains("\"zips\":["),
        "{body}"
    );
}
