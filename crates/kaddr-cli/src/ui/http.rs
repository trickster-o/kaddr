//! HTTP 요청 읽기·응답 쓰기와 Host·Origin 검사, 요청 크기·시간 한도.

use super::*;

pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) query: String,
    pub(super) body: Vec<u8>,
}

pub(super) struct Response {
    pub(super) status: u16,
    pub(super) reason: &'static str,
    pub(super) content_type: &'static str,
    pub(super) filename: Option<&'static str>,
    pub(super) body: Vec<u8>,
}

impl Response {
    pub(super) fn html(body: &[u8]) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            filename: None,
            body: body.to_vec(),
        }
    }

    /// 화면용 정적 파일(CSS·JS). 모두 바이너리에 들어 있다.
    pub(super) fn asset(content_type: &'static str, body: &str) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type,
            filename: None,
            body: body.as_bytes().to_vec(),
        }
    }

    pub(super) fn json(status: u16, reason: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            filename: None,
            body,
        }
    }

    pub(super) fn xlsx(filename: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            filename: Some(filename),
            body,
        }
    }

    pub(super) fn tsv(filename: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/tab-separated-values; charset=utf-8",
            filename: Some(filename),
            body,
        }
    }

    pub(super) fn error(status: u16, reason: &'static str, message: &str) -> Self {
        let mut out = Vec::with_capacity(message.len() + 32);
        let _ = out.write_all(b"{\"error\":");
        let _ = write_json_str(&mut out, message);
        let _ = out.write_all(b"}");
        Self::json(status, reason, out)
    }
}

pub(super) fn handle_connection(mut stream: TcpStream, state: &Arc<AppState>) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let deadline = Instant::now() + REQUEST_READ_DEADLINE;
    let read = read_request(
        &mut DeadlineStream {
            stream: &mut stream,
            deadline,
        },
        &state.allowed_host,
    );
    let response = match read {
        Ok(Some(req)) => dispatch(&req, state),
        Ok(None) => return Ok(()),
        Err(ReadError::TooLarge(limit)) => Response::error(
            413,
            "Payload Too Large",
            &format!("요청 크기가 {}MB를 넘습니다", limit / (1024 * 1024)),
        ),
        Err(ReadError::Forbidden(msg)) => Response::error(403, "Forbidden", msg),
        Err(ReadError::BadRequest(msg)) => Response::error(400, "Bad Request", msg),
        Err(ReadError::Io(err))
            if matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            Response::error(
                408,
                "Request Timeout",
                "요청을 받는 시간이 한도를 넘었습니다",
            )
        }
        Err(ReadError::Io(err)) => return Err(err),
    };

    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    write_response(&mut stream, &response)
}

/// 요청 전체를 받는 총시간을 [`REQUEST_READ_DEADLINE`]으로 묶는 소켓 래퍼.
///
/// 소켓 타임아웃은 읽기 한 번의 대기만 막으므로, 바이트를 조금씩 흘려 보내는 연결이 워커를
/// 계속 붙잡지 못하게 남은 시간을 매번 다시 계산한다.
pub(super) struct DeadlineStream<'a> {
    pub(super) stream: &'a mut TcpStream,
    pub(super) deadline: Instant,
}

impl Read for DeadlineStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "요청을 받는 시간이 한도를 넘었습니다",
            ));
        }
        self.stream
            .set_read_timeout(Some(remaining.min(IO_TIMEOUT)))?;
        self.stream.read(buf)
    }
}

impl Write for DeadlineStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// 경로별 요청 본문 상한.
pub(super) fn body_limit_for(path: &str) -> usize {
    match path {
        "/api/export/xlsx" => MAX_EXPORT_BODY_BYTES,
        "/api/decode" | "/api/batch" => MAX_UPLOAD_BYTES,
        _ => MAX_BODY_BYTES,
    }
}

pub(super) enum ReadError {
    TooLarge(usize),
    Forbidden(&'static str),
    BadRequest(&'static str),
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// 줄바꿈 없이 무한 바이트를 보내는 요청으로 메모리가 커지지 않도록 `max_bytes` 안에서만 한 줄을 읽는다.
pub(super) fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut String,
    max_bytes: usize,
) -> std::result::Result<usize, ReadError> {
    buf.clear();
    let limit = (max_bytes + 1) as u64;
    let n = reader.by_ref().take(limit).read_line(buf)?;
    if n > max_bytes {
        return Err(ReadError::BadRequest("HTTP 헤더가 너무 큽니다"));
    }
    Ok(n)
}

/// DNS 리바인딩 방지: `localhost`, 루프백 IP, 바인딩된 호스트만 허용한다.
///
/// 모든 인터페이스(`0.0.0.0`, `::`)에 바인딩하면 다른 기기의 IP 리터럴 접속도 허용하지만,
/// 도메인 이름 Host는 여전히 거부해 외부 도메인을 로컬 서버로 돌리는 공격을 막는다.
pub(super) fn is_allowed_host(host_header: &str, allowed_host: &str) -> bool {
    let host_only = if let Some(rest) = host_header.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_header.split(':').next().unwrap_or("")
    };
    if host_only.eq_ignore_ascii_case("localhost") || host_only.eq_ignore_ascii_case(allowed_host) {
        return true;
    }
    let Ok(ip) = host_only.parse::<IpAddr>() else {
        return false;
    };
    ip.is_loopback() || is_unspecified_host(allowed_host)
}

/// 읽기 전용 메서드인지. 그 밖의 메서드는 같은 출처에서 보낸 요청만 받는다.
pub(super) fn is_safe_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD")
}

/// CSRF 방지: 브라우저가 보낸 변경 요청은 이 서버가 내려준 페이지(같은 출처)에서 온 것만 허용한다.
///
/// 다른 웹사이트도 `text/plain` 본문의 POST는 사전 확인 없이 보낼 수 있으므로, 브라우저가 붙이는
/// `Origin`이 요청의 `Host`와 같은 `http://` 출처인지, `Sec-Fetch-Site`가 다른 사이트를 가리키지 않는지
/// 확인한다. 두 헤더가 모두 없는 요청(`curl` 같은 비브라우저 클라이언트)은 허용한다.
pub(super) fn is_same_origin_request(
    host: Option<&str>,
    origin: Option<&str>,
    fetch_site: Option<&str>,
) -> bool {
    if let Some(site) = fetch_site {
        if site.eq_ignore_ascii_case("cross-site") || site.eq_ignore_ascii_case("same-site") {
            return false;
        }
    }
    let Some(origin) = origin else {
        return true;
    };
    let (Some(host), Some(authority)) = (host, origin.strip_prefix("http://")) else {
        return false;
    };
    authority.eq_ignore_ascii_case(host)
}

/// 바인딩 주소가 모든 인터페이스(`0.0.0.0`, `::`, `[::]`)인지 확인한다.
pub(super) fn is_unspecified_host(host: &str) -> bool {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified())
}

pub(super) fn read_request<S: Read + Write>(
    stream: &mut S,
    allowed_host: &str,
) -> std::result::Result<Option<Request>, ReadError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = read_bounded_line(&mut reader, &mut request_line, MAX_HEADER_BYTES)?;
    if n == 0 {
        return Ok(None);
    }

    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(ReadError::BadRequest("HTTP 메서드가 없습니다"))?
        .to_string();
    let target = parts
        .next()
        .ok_or(ReadError::BadRequest("요청 경로가 없습니다"))?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };
    let body_limit = body_limit_for(&path);

    let mut content_length: usize = 0;
    let mut total_header_bytes = n;
    let mut expect_continue = false;
    let mut host_header: Option<String> = None;
    let mut origin_header: Option<String> = None;
    let mut fetch_site: Option<String> = None;
    let mut line = String::new();
    loop {
        let remaining = MAX_HEADER_BYTES.saturating_sub(total_header_bytes);
        if remaining == 0 {
            return Err(ReadError::BadRequest("HTTP 헤더가 너무 큽니다"));
        }
        let read = read_bounded_line(&mut reader, &mut line, remaining)?;
        if read == 0 {
            break;
        }
        total_header_bytes += read;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("host") {
                host_header = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("origin") {
                origin_header = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("sec-fetch-site") {
                fetch_site = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = value
                    .parse::<usize>()
                    .map_err(|_| ReadError::BadRequest("Content-Length 값이 잘못되었습니다"))?;
                if content_length > body_limit {
                    return Err(ReadError::TooLarge(body_limit));
                }
            } else if name.eq_ignore_ascii_case("expect")
                && value.eq_ignore_ascii_case("100-continue")
            {
                expect_continue = true;
            }
        }
    }

    if let Some(host) = host_header.as_deref() {
        if !is_allowed_host(host, allowed_host) {
            return Err(ReadError::Forbidden("허용되지 않은 Host 헤더입니다"));
        }
    }
    if !is_safe_method(&method)
        && !is_same_origin_request(
            host_header.as_deref(),
            origin_header.as_deref(),
            fetch_site.as_deref(),
        )
    {
        return Err(ReadError::Forbidden(
            "다른 사이트에서 보낸 변경 요청은 받지 않습니다",
        ));
    }

    if expect_continue {
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        reader.get_mut().flush()?;
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    Ok(Some(Request {
        method,
        path,
        query,
        body,
    }))
}

pub(super) fn write_response(stream: &mut TcpStream, resp: &Response) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    )?;
    if let Some(filename) = resp.filename {
        write!(
            stream,
            "Content-Disposition: attachment; filename=\"{filename}\"\r\n"
        )?;
    }
    stream.write_all(b"Connection: close\r\n\r\n")?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

pub(super) fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some(kv) => kv,
            None => (pair, ""),
        };
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

pub(super) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
