use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::protocol::{ScriptCommand, ScriptEvent, ScriptStateSnapshot};
use crate::spec::{COMPANION_API_DOC, SCRIPT_API_DTS};

pub const MAX_CONNECTIONS: usize = 32;
pub const MAX_BODY_BYTES: usize = 256 * 1024;
pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_CMDS_PER_SEC: usize = 60;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_TOKEN_LEN: usize = 16;
const COMMAND_SOURCE: &str = "companion-api";

/// Generates a 256-bit cryptographically random API token encoded as 64 lowercase hex chars.
pub fn generate_api_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Compares two byte slices in constant time without short-circuiting on content bytes.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

/// Strictly validates the HTTP `Host` header against the loopback listener port.
pub fn is_valid_host(host: &str, bound_port: u16) -> bool {
    let ipv4 = format!("127.0.0.1:{bound_port}");
    let localhost = format!("localhost:{bound_port}");
    host.eq_ignore_ascii_case(&ipv4) || host.eq_ignore_ascii_case(&localhost)
}

/// Strictly validates an optional HTTP `Origin` header for localhost companion access.
///
/// Allows omitted `Origin`, `"null"`, `"file://"`, and `"http://127.0.0.1"` /
/// `"http://localhost"` with an optional valid port and no path, query, fragment, or user-info.
pub fn is_valid_origin(origin: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if origin == "null" || origin == "file://" {
        return true;
    }
    let lower = origin.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://127.0.0.1")
        .or_else(|| lower.strip_prefix("http://localhost"));
    let Some(rest) = rest else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(port_str) = rest.strip_prefix(':') else {
        return false;
    };
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(port_str.parse::<u16>(), Ok(p) if p > 0)
}

struct RateLimiter {
    timestamps: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            timestamps: Mutex::new(VecDeque::new()),
        }
    }

    fn allow(&self) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(1);
        let mut queue = self.timestamps.lock().unwrap_or_else(|e| e.into_inner());
        while queue
            .front()
            .is_some_and(|ts| now.duration_since(*ts) >= window)
        {
            queue.pop_front();
        }
        if queue.len() >= MAX_CMDS_PER_SEC {
            return false;
        }
        queue.push_back(now);
        true
    }
}

struct ServerContext {
    bound_port: u16,
    token: String,
    shared_state: Arc<RwLock<ScriptStateSnapshot>>,
    cmd_tx: mpsc::UnboundedSender<(String, ScriptCommand)>,
    event_tx: broadcast::Sender<ScriptEvent>,
    rate_limiter: RateLimiter,
}

/// Handle controlling a running localhost HTTP + WebSocket Companion API server.
///
/// The listener is only bound when [`CompanionServerHandle::start`] is called.
/// Dropping the handle signals shutdown and aborts the accept loop.
pub struct CompanionServerHandle {
    bound_addr: SocketAddr,
    shutdown_tx: Option<watch::Sender<bool>>,
    accept_task: Option<JoinHandle<()>>,
}

impl CompanionServerHandle {
    pub fn start(
        rt: &tokio::runtime::Handle,
        port: u16,
        token: String,
        shared_state: Arc<RwLock<ScriptStateSnapshot>>,
        cmd_tx: mpsc::UnboundedSender<(String, ScriptCommand)>,
        event_tx: broadcast::Sender<ScriptEvent>,
    ) -> Result<Self, String> {
        if token.len() < MIN_TOKEN_LEN {
            return Err(format!(
                "companion API token must be at least {MIN_TOKEN_LEN} characters"
            ));
        }
        if token.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(
                "companion API token must not contain whitespace or control characters".to_string(),
            );
        }

        let std_listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("failed to bind 127.0.0.1:{port}: {e}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set listener non-blocking: {e}"))?;
        let bound_addr = std_listener
            .local_addr()
            .map_err(|e| format!("failed to read bound address: {e}"))?;

        let _enter = rt.enter();
        let listener = TcpListener::from_std(std_listener)
            .map_err(|e| format!("failed to register listener with runtime: {e}"))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let ctx = Arc::new(ServerContext {
            bound_port: bound_addr.port(),
            token,
            shared_state,
            cmd_tx,
            event_tx,
            rate_limiter: RateLimiter::new(),
        });
        let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let accept_task = rt.spawn(accept_loop(listener, ctx, semaphore, shutdown_rx));

        Ok(Self {
            bound_addr,
            shutdown_tx: Some(shutdown_tx),
            accept_task: Some(accept_task),
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(task) = self.accept_task.take() {
            task.abort();
        }
    }
}

impl Drop for CompanionServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn accept_loop(
    listener: TcpListener,
    ctx: Arc<ServerContext>,
    semaphore: Arc<Semaphore>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let stream = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => stream,
                    Err(err) => {
                        match err.kind() {
                            std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::Interrupted => continue,
                            _ => {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                continue;
                            }
                        }
                    }
                }
            }
        };

        let Ok(permit) = semaphore.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };

        let conn_ctx = Arc::clone(&ctx);
        let conn_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = stream.set_nodelay(true);
            handle_connection(stream, conn_ctx, conn_shutdown).await;
        });
    }
}

struct ParsedRequestHead {
    method: String,
    path: String,
    query: Option<String>,
    version: String,
    headers: HashMap<String, String>,
}

enum HeadReadError {
    TooLarge,
    BadRequest(&'static str),
    Timeout,
    Io,
}

async fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    total_read: &mut usize,
) -> Result<Option<Vec<u8>>, HeadReadError> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().await.map_err(|_| HeadReadError::Io)?;
        if buf.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(HeadReadError::BadRequest("incomplete request head"));
        }
        let (consume_len, found_nl) = match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (buf.len(), false),
        };
        *total_read = total_read.saturating_add(consume_len);
        if *total_read > MAX_HEADER_BYTES {
            return Err(HeadReadError::TooLarge);
        }
        line.extend_from_slice(&buf[..consume_len]);
        reader.consume(consume_len);
        if found_nl {
            return Ok(Some(line));
        }
    }
}

async fn read_request_head(
    reader: &mut BufReader<TcpStream>,
) -> Result<Option<ParsedRequestHead>, HeadReadError> {
    let fut = async {
        let mut total_read = 0usize;
        let Some(raw_req_line) = read_bounded_line(reader, &mut total_read).await? else {
            return Ok(None);
        };
        let req_line_bytes = strip_crlf(&raw_req_line)
            .ok_or(HeadReadError::BadRequest("malformed request line"))?;
        let req_line = std::str::from_utf8(req_line_bytes)
            .map_err(|_| HeadReadError::BadRequest("invalid UTF-8 in request line"))?;
        if req_line
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(HeadReadError::BadRequest("control character in request line"));
        }
        let mut parts = req_line.split(' ');
        let method = parts
            .next()
            .filter(|s| !s.is_empty() && is_http_token(s))
            .ok_or(HeadReadError::BadRequest("invalid HTTP method"))?
            .to_string();
        let target = parts
            .next()
            .filter(|s| s.starts_with('/') && !s.contains('#'))
            .ok_or(HeadReadError::BadRequest("invalid request target"))?;
        let version = parts
            .next()
            .filter(|s| *s == "HTTP/1.1" || *s == "HTTP/1.0")
            .ok_or(HeadReadError::BadRequest("unsupported HTTP version"))?
            .to_string();
        if parts.next().is_some() {
            return Err(HeadReadError::BadRequest("extra tokens in request line"));
        }

        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), Some(q.to_string())),
            None => (target.to_string(), None),
        };

        let mut headers = HashMap::new();
        let mut header_count = 0usize;
        loop {
            let Some(raw_line) = read_bounded_line(reader, &mut total_read).await? else {
                return Err(HeadReadError::BadRequest("unexpected EOF in headers"));
            };
            let line_bytes = strip_crlf(&raw_line)
                .ok_or(HeadReadError::BadRequest("malformed header line"))?;
            if line_bytes.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > MAX_HEADER_COUNT {
                return Err(HeadReadError::TooLarge);
            }
            let line = std::str::from_utf8(line_bytes)
                .map_err(|_| HeadReadError::BadRequest("invalid UTF-8 in header"))?;
            let (name, value) = line
                .split_once(':')
                .ok_or(HeadReadError::BadRequest("missing colon in header"))?;
            if name.is_empty() || !is_http_token(name) {
                return Err(HeadReadError::BadRequest("invalid header name"));
            }
            let trimmed_val = value.trim_matches(|c| c == ' ' || c == '\t');
            if trimmed_val
                .bytes()
                .any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
            {
                return Err(HeadReadError::BadRequest("control character in header value"));
            }
            let lower_name = name.to_ascii_lowercase();
            if headers.contains_key(&lower_name)
                && matches!(
                    lower_name.as_str(),
                    "host"
                        | "origin"
                        | "authorization"
                        | "content-length"
                        | "transfer-encoding"
                        | "upgrade"
                        | "sec-websocket-key"
                        | "sec-websocket-version"
                )
            {
                return Err(HeadReadError::BadRequest("duplicate security-sensitive header"));
            }
            headers
                .entry(lower_name)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(trimmed_val);
                })
                .or_insert_with(|| trimmed_val.to_string());
        }

        Ok(Some(ParsedRequestHead {
            method,
            path,
            query,
            version,
            headers,
        }))
    };

    timeout(HTTP_READ_TIMEOUT, fut)
        .await
        .map_err(|_| HeadReadError::Timeout)?
}

fn strip_crlf(line: &[u8]) -> Option<&[u8]> {
    let without_lf = line.strip_suffix(b"\n")?;
    Some(without_lf.strip_suffix(b"\r").unwrap_or(without_lf))
}

fn is_http_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn extract_bearer_token(auth_header: &str) -> Option<&str> {
    let (scheme, token) = auth_header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return None;
    }
    if token.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    Some(token)
}

fn extract_query_token(query: Option<&str>) -> Result<Option<String>, ()> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut found = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "token" {
            if found.is_some() {
                return Err(());
            }
            if v.is_empty() {
                return Err(());
            }
            found = Some(v.into_owned());
        }
    }
    Ok(found)
}

fn check_ws_auth(head: &ParsedRequestHead, expected_token: &str) -> bool {
    if let Some(auth_header) = head.headers.get("authorization") {
        let Some(provided) = extract_bearer_token(auth_header) else {
            return false;
        };
        return constant_time_eq(provided.as_bytes(), expected_token.as_bytes());
    }
    match extract_query_token(head.query.as_deref()) {
        Ok(Some(provided)) => constant_time_eq(provided.as_bytes(), expected_token.as_bytes()),
        _ => false,
    }
}

fn check_http_auth(head: &ParsedRequestHead, expected_token: &str) -> bool {
    let Some(auth_header) = head.headers.get("authorization") else {
        return false;
    };
    let Some(provided) = extract_bearer_token(auth_header) else {
        return false;
    };
    constant_time_eq(provided.as_bytes(), expected_token.as_bytes())
}

fn header_has_token(value: Option<&String>, needle: &str) -> bool {
    value.is_some_and(|v| {
        v.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(needle))
    })
}

fn parse_content_length(headers: &HashMap<String, String>) -> Result<usize, ()> {
    let Some(raw) = headers.get("content-length") else {
        return Ok(0);
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    raw.parse::<usize>().map_err(|_| ())
}

async fn read_body_bounded(
    reader: &mut BufReader<TcpStream>,
    content_length: usize,
) -> Result<Vec<u8>, &'static str> {
    if content_length > MAX_BODY_BYTES {
        return Err("too_large");
    }
    let mut body = vec![0u8; content_length];
    if content_length == 0 {
        return Ok(body);
    }
    let read_res = timeout(HTTP_READ_TIMEOUT, reader.read_exact(&mut body)).await;
    match read_res {
        Ok(Ok(_)) => Ok(body),
        Ok(Err(_)) => Err("io"),
        Err(_) => Err("timeout"),
    }
}

async fn write_http_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    cors_origin: Option<&str>,
    include_www_authenticate: bool,
    json_body: Option<&[u8]>,
) {
    let body = json_body.unwrap_or(&[]);
    let mut resp = Vec::with_capacity(256 + body.len());
    let mut header = format!(
        "HTTP/1.1 {status_code} {reason}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n"
    );
    if let Some(origin) = cors_origin {
        header.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nVary: Origin\r\n"
        ));
    } else {
        header.push_str("Vary: Origin\r\n");
    }
    if include_www_authenticate {
        header.push_str("WWW-Authenticate: Bearer\r\n");
    }
    if json_body.is_some() {
        header.push_str("Content-Type: application/json; charset=utf-8\r\n");
    }
    header.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    resp.extend_from_slice(header.as_bytes());
    resp.extend_from_slice(body);

    let _ = timeout(HTTP_WRITE_TIMEOUT, async {
        let _ = stream.write_all(&resp).await;
        let _ = stream.flush().await;
    })
    .await;
}

async fn send_json_error(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    cors_origin: Option<&str>,
    include_www_authenticate: bool,
    message: &str,
) {
    let payload = serde_json::to_vec(&json!({ "ok": false, "error": message })).unwrap_or_default();
    write_http_response(
        stream,
        status_code,
        reason,
        cors_origin,
        include_www_authenticate,
        Some(&payload),
    )
    .await;
}

async fn handle_connection(
    stream: TcpStream,
    ctx: Arc<ServerContext>,
    shutdown_rx: watch::Receiver<bool>,
) {
    let mut reader = BufReader::new(stream);
    let head = match read_request_head(&mut reader).await {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(HeadReadError::TooLarge) => {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                431,
                "Request Header Fields Too Large",
                None,
                false,
                "request headers too large",
            )
            .await;
            return;
        }
        Err(HeadReadError::Timeout) => {
            let mut s = reader.into_inner();
            send_json_error(&mut s, 408, "Request Timeout", None, false, "request timed out").await;
            return;
        }
        Err(HeadReadError::BadRequest(msg)) => {
            let mut s = reader.into_inner();
            send_json_error(&mut s, 400, "Bad Request", None, false, msg).await;
            return;
        }
        Err(HeadReadError::Io) => return,
    };

    // 1. Strict Host validation (prevents DNS rebinding).
    let Some(host) = head.headers.get("host") else {
        let mut s = reader.into_inner();
        send_json_error(&mut s, 403, "Forbidden", None, false, "missing Host header").await;
        return;
    };
    if !is_valid_host(host, ctx.bound_port) {
        let mut s = reader.into_inner();
        send_json_error(&mut s, 403, "Forbidden", None, false, "invalid Host header").await;
        return;
    }

    // 2. Strict Origin validation (prevents cross-site browser/CSRF attacks).
    let origin = head.headers.get("origin").map(String::as_str);
    if !is_valid_origin(origin) {
        let mut s = reader.into_inner();
        send_json_error(&mut s, 403, "Forbidden", None, false, "forbidden Origin").await;
        return;
    }

    // 3. Reject Transfer-Encoding to eliminate CL/TE request smuggling ambiguity.
    if head.headers.contains_key("transfer-encoding") {
        let mut s = reader.into_inner();
        send_json_error(
            &mut s,
            400,
            "Bad Request",
            origin,
            false,
            "Transfer-Encoding is not supported",
        )
        .await;
        return;
    }

    // 4. CORS preflight for valid origins only (no auth required).
    if head.method == "OPTIONS" {
        let mut s = reader.into_inner();
        write_http_response(&mut s, 204, "No Content", origin, false, None).await;
        return;
    }

    // 5. WebSocket upgrade endpoint (`/api/v1/ws`): accepts Bearer header or `?token=`.
    if head.method == "GET" && head.path == "/api/v1/ws" {
        if !check_ws_auth(&head, &ctx.token) {
            let mut s = reader.into_inner();
            send_json_error(&mut s, 401, "Unauthorized", origin, true, "unauthorized").await;
            return;
        }
        let is_upgrade = header_has_token(head.headers.get("upgrade"), "websocket")
            && header_has_token(head.headers.get("connection"), "upgrade");
        if !is_upgrade {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                426,
                "Upgrade Required",
                origin,
                false,
                "WebSocket upgrade required",
            )
            .await;
            return;
        }
        if head.version != "HTTP/1.1" {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                400,
                "Bad Request",
                origin,
                false,
                "WebSocket upgrade requires HTTP/1.1",
            )
            .await;
            return;
        }
        if head.headers.get("sec-websocket-version").map(String::as_str) != Some("13") {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                400,
                "Bad Request",
                origin,
                false,
                "Sec-WebSocket-Version must be 13",
            )
            .await;
            return;
        }
        let Some(ws_key) = head
            .headers
            .get("sec-websocket-key")
            .filter(|k| !k.is_empty() && k.len() <= 64 && !k.bytes().any(|b| b <= b' ' || b == 0x7f))
        else {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                400,
                "Bad Request",
                origin,
                false,
                "missing or invalid Sec-WebSocket-Key",
            )
            .await;
            return;
        };
        let content_length = match parse_content_length(&head.headers) {
            Ok(len) => len,
            Err(()) => {
                let mut s = reader.into_inner();
                send_json_error(&mut s, 400, "Bad Request", origin, false, "invalid Content-Length")
                    .await;
                return;
            }
        };
        if content_length > 0 || !reader.buffer().is_empty() {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                400,
                "Bad Request",
                origin,
                false,
                "unexpected payload before WebSocket upgrade",
            )
            .await;
            return;
        }

        let accept_key = derive_accept_key(ws_key.as_bytes());
        let mut s = reader.into_inner();
        let upgrade_resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_key}\r\n\r\n"
        );
        let write_res = timeout(HTTP_WRITE_TIMEOUT, async {
            s.write_all(upgrade_resp.as_bytes()).await?;
            s.flush().await
        })
        .await;
        if !matches!(write_res, Ok(Ok(()))) {
            return;
        }

        handle_ws(s, ctx, shutdown_rx).await;
        return;
    }

    // 6. All normal HTTP routes strictly require `Authorization: Bearer <token>` (never `?token=`).
    if !check_http_auth(&head, &ctx.token) {
        let mut s = reader.into_inner();
        send_json_error(&mut s, 401, "Unauthorized", origin, true, "unauthorized").await;
        return;
    }

    match (head.method.as_str(), head.path.as_str()) {
        ("GET", "/api/v1/health") => {
            let body = serde_json::to_vec(&json!({ "ok": true, "version": "1" })).unwrap_or_default();
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/state") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&*state).unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/queue") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&json!({
                    "queue": state.queue,
                    "current_index": state.current_index,
                    "history": state.history,
                    "shuffle_enabled": state.shuffle_enabled,
                }))
                .unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/library") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&json!({
                    "likes": state.likes,
                    "playlists": state.playlists,
                    "feed": state.feed,
                }))
                .unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/stats") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&state.stats).unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/spec") => {
            let body = serde_json::to_vec(&json!({
                "dts": SCRIPT_API_DTS,
                "companion_api_doc": COMPANION_API_DOC,
            }))
            .unwrap_or_default();
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("POST", "/api/v1/command") => {
            let content_length = match parse_content_length(&head.headers) {
                Ok(len) => len,
                Err(()) => {
                    let mut s = reader.into_inner();
                    send_json_error(
                        &mut s,
                        400,
                        "Bad Request",
                        origin,
                        false,
                        "invalid Content-Length",
                    )
                    .await;
                    return;
                }
            };
            if content_length > MAX_BODY_BYTES {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    413,
                    "Payload Too Large",
                    origin,
                    false,
                    "request body exceeds 256 KiB limit",
                )
                .await;
                return;
            }
            let body = match read_body_bounded(&mut reader, content_length).await {
                Ok(b) => b,
                Err("too_large") => {
                    let mut s = reader.into_inner();
                    send_json_error(
                        &mut s,
                        413,
                        "Payload Too Large",
                        origin,
                        false,
                        "request body exceeds 256 KiB limit",
                    )
                    .await;
                    return;
                }
                Err("timeout") => {
                    let mut s = reader.into_inner();
                    send_json_error(
                        &mut s,
                        408,
                        "Request Timeout",
                        origin,
                        false,
                        "request body timed out",
                    )
                    .await;
                    return;
                }
                Err(_) => return,
            };
            let cmd: ScriptCommand = match serde_json::from_slice(&body) {
                Ok(cmd) => cmd,
                Err(_) => {
                    let mut s = reader.into_inner();
                    send_json_error(
                        &mut s,
                        400,
                        "Bad Request",
                        origin,
                        false,
                        "invalid command payload",
                    )
                    .await;
                    return;
                }
            };
            if !ctx.rate_limiter.allow() {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    429,
                    "Too Many Requests",
                    origin,
                    false,
                    "rate limit exceeded",
                )
                .await;
                return;
            }
            let mut s = reader.into_inner();
            if ctx.cmd_tx.send((COMMAND_SOURCE.to_string(), cmd)).is_err() {
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "command receiver unavailable",
                )
                .await;
                return;
            }
            let ok_body = serde_json::to_vec(&json!({ "ok": true })).unwrap_or_default();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&ok_body)).await;
        }
        (_, path)
            if matches!(
                path,
                "/api/v1/health"
                    | "/api/v1/state"
                    | "/api/v1/queue"
                    | "/api/v1/library"
                    | "/api/v1/stats"
                    | "/api/v1/spec"
                    | "/api/v1/command"
                    | "/api/v1/ws"
            ) =>
        {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                405,
                "Method Not Allowed",
                origin,
                false,
                "method not allowed",
            )
            .await;
        }
        _ => {
            let mut s = reader.into_inner();
            send_json_error(&mut s, 404, "Not Found", origin, false, "not found").await;
        }
    }
}

async fn ws_send_json(ws: &mut WebSocketStream<TcpStream>, value: &serde_json::Value) -> bool {
    let Ok(text) = serde_json::to_string(value) else {
        return true;
    };
    matches!(
        timeout(HTTP_WRITE_TIMEOUT, ws.send(Message::text(text))).await,
        Ok(Ok(()))
    )
}

async fn handle_ws(
    stream: TcpStream,
    ctx: Arc<ServerContext>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ws_config = WebSocketConfig::default();
    ws_config.max_message_size = Some(MAX_WS_FRAME_BYTES);
    ws_config.max_frame_size = Some(MAX_WS_FRAME_BYTES);

    let mut ws = WebSocketStream::from_raw_socket(stream, Role::Server, Some(ws_config)).await;

    // Subscribe before snapshotting state so no event between snapshot and subscribe is missed.
    let mut event_rx = ctx.event_tx.subscribe();
    let hello_payload = {
        let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
        json!({
            "type": "hello",
            "state": &*state,
        })
    };
    if !ws_send_json(&mut ws, &hello_payload).await {
        return;
    }

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = timeout(HTTP_WRITE_TIMEOUT, ws.close(None)).await;
                    break;
                }
            }
            ev = event_rx.recv() => {
                match ev {
                    Ok(event) => {
                        let msg = json!({
                            "type": "event",
                            "payload": event,
                        });
                        if !ws_send_json(&mut ws, &msg).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = ws.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > MAX_WS_FRAME_BYTES {
                            let err = json!({
                                "type": "error",
                                "message": "frame exceeds size limit",
                            });
                            let _ = ws_send_json(&mut ws, &err).await;
                            let _ = timeout(HTTP_WRITE_TIMEOUT, ws.close(None)).await;
                            break;
                        }
                        let cmd: ScriptCommand = match serde_json::from_str(text.as_str()) {
                            Ok(cmd) => cmd,
                            Err(_) => {
                                let err = json!({
                                    "type": "error",
                                    "message": "invalid command payload",
                                });
                                if !ws_send_json(&mut ws, &err).await {
                                    break;
                                }
                                continue;
                            }
                        };
                        if !ctx.rate_limiter.allow() {
                            let err = json!({
                                "type": "error",
                                "message": "rate limit exceeded",
                            });
                            if !ws_send_json(&mut ws, &err).await {
                                break;
                            }
                            continue;
                        }
                        if ctx.cmd_tx.send((COMMAND_SOURCE.to_string(), cmd)).is_err() {
                            let err = json!({
                                "type": "error",
                                "message": "command receiver unavailable",
                            });
                            let _ = ws_send_json(&mut ws, &err).await;
                            continue;
                        }
                        let ack = json!({
                            "type": "ack",
                            "ok": true,
                        });
                        if !ws_send_json(&mut ws, &ack).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        let err = json!({
                            "type": "error",
                            "message": "expected JSON text frame",
                        });
                        if !ws_send_json(&mut ws, &err).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        if !matches!(timeout(HTTP_WRITE_TIMEOUT, ws.flush()).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => continue,
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tokio_tungstenite::tungstenite::http;

    use super::*;
    use crate::protocol::{ScriptPlaylistInfo, ScriptStatsInfo, ScriptTrackInfo};

    fn sample_state() -> ScriptStateSnapshot {
        let track = ScriptTrackInfo {
            id: 101,
            title: "Midnight Loop".to_string(),
            artist: "Loop Artist".to_string(),
            duration_ms: 185_000,
            permalink_url: "https://soundcloud.com/example/midnight-loop".to_string(),
            artwork_url: None,
            genre: Some("Electronic".to_string()),
            bpm: Some(124.0),
            playback_count: Some(1234),
            likes_count: Some(56),
            is_drm_only: false,
        };
        ScriptStateSnapshot {
            playing: true,
            position_secs: 42.5,
            duration_secs: 185.0,
            volume: 0.75,
            muted: false,
            shuffle_enabled: true,
            theme: "dark".to_string(),
            current_track: Some(track.clone()),
            queue: vec![track.clone()],
            current_index: Some(0),
            history: vec![],
            likes: vec![track.clone()],
            playlists: vec![ScriptPlaylistInfo {
                id: 7,
                title: "Favorites".to_string(),
                creator: "Me".to_string(),
                track_count: 1,
                permalink_url: "https://soundcloud.com/example/sets/favorites".to_string(),
            }],
            feed: vec![track],
            stats: ScriptStatsInfo {
                total_plays: 99,
                total_played_ms: 12_345_000,
                unique_tracks: 44,
            },
            ..Default::default()
        }
    }

    async fn send_raw_http(addr: SocketAddr, request: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        stream.flush().await.expect("flush request");

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read response");
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").expect("http separator");
        let status_line = head.lines().next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("status integer");
        (status, head.to_string(), body.to_string())
    }

    #[test]
    fn constant_time_eq_handles_equal_mismatch_and_length_diff() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"xecret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"short", b"longer-value"));
        assert!(!constant_time_eq(b"longer-value", b"short"));
    }

    #[test]
    fn is_valid_host_enforces_exact_loopback_and_port() {
        assert!(is_valid_host("127.0.0.1:38471", 38471));
        assert!(is_valid_host("localhost:38471", 38471));
        assert!(is_valid_host("LOCALHOST:38471", 38471));

        for bad in [
            "",
            "127.0.0.1",
            "localhost",
            "127.0.0.1:38472",
            "localhost:80",
            "0.0.0.0:38471",
            "[::1]:38471",
            "evil.example:38471",
            "localhost.evil.com:38471",
            "127.0.0.1:38471 ",
            " 127.0.0.1:38471",
        ] {
            assert!(!is_valid_host(bad, 38471), "expected reject for host: {bad:?}");
        }
    }

    #[test]
    fn is_valid_origin_allows_only_safe_local_origins() {
        for ok in [
            None,
            Some("null"),
            Some("file://"),
            Some("http://127.0.0.1"),
            Some("http://127.0.0.1:8080"),
            Some("http://localhost"),
            Some("http://localhost:3000"),
            Some("HTTP://LOCALHOST:5173"),
        ] {
            assert!(is_valid_origin(ok), "expected allow for origin: {ok:?}");
        }

        for bad in [
            "",
            "https://evil.example",
            "http://evil.example",
            "http://localhost.evil.com",
            "http://localhost.evil.com:3000",
            "http://127.0.0.1.evil.com",
            "http://127.0.0.1@evil.com",
            "http://localhost@evil.com",
            "http://127.0.0.1:8080@evil.com",
            "http://127.0.0.1:8080/path",
            "http://127.0.0.1:8080/",
            "http://localhost/path",
            "http://localhost:0",
            "http://localhost:",
            "http://localhost:99999",
            "https://localhost:3000",
            "https://127.0.0.1:8080",
            "file:///etc/passwd",
            "NULL",
            "http://127.0.0.1?a=1",
        ] {
            assert!(
                !is_valid_origin(Some(bad)),
                "expected reject for origin: {bad:?}"
            );
        }
    }

    #[test]
    fn generate_api_token_produces_unique_lowercase_hex_64_chars() {
        let mut seen = HashSet::new();
        for _ in 0..16 {
            let token = generate_api_token();
            assert_eq!(token.len(), 64);
            assert!(
                token
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "token must be lowercase hex: {token}"
            );
            assert!(seen.insert(token), "token collision detected");
        }
    }

    #[tokio::test]
    async fn start_rejects_short_or_control_char_token() {
        let state = Arc::new(RwLock::new(ScriptStateSnapshot::default()));
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, _event_rx) = broadcast::channel(8);
        let rt = tokio::runtime::Handle::current();

        assert!(
            CompanionServerHandle::start(&rt, 0, "short".to_string(), state.clone(), cmd_tx.clone(), event_tx.clone())
                .is_err()
        );
        assert!(
            CompanionServerHandle::start(
                &rt,
                0,
                "token-with-space 123456".to_string(),
                state,
                cmd_tx,
                event_tx,
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn http_auth_security_routes_cors_and_command_delivery() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, _event_rx) = broadcast::channel(16);

        let mut server = CompanionServerHandle::start(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx,
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();
        assert_eq!(addr.ip().to_string(), "127.0.0.1");

        // Missing token -> 401
        let (status, _, _) = send_raw_http(
            addr,
            &format!("GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 401);

        // Wrong token -> 401
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 401);

        // Query token is NOT accepted on normal HTTP routes -> 401
        let (status, _, _) = send_raw_http(
            addr,
            &format!("GET /api/v1/state?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 401);

        // Evil Host -> 403
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/state HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);

        // Evil Origin -> 403 (and no Access-Control-Allow-Origin)
        let (status, head, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);
        assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"));

        // OPTIONS preflight with allowed local Origin -> 204 echoing exact Origin
        let (status, head, _) = send_raw_http(
            addr,
            &format!(
                "OPTIONS /api/v1/command HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: http://localhost:3000\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 204);
        assert!(head.contains("Access-Control-Allow-Origin: http://localhost:3000\r\n"));
        assert!(!head.contains("Access-Control-Allow-Origin: *"));
        assert!(head.contains("Vary: Origin\r\n"));

        // Authenticated GET routes -> 200 and never leak token or secret fields
        for path in [
            "/api/v1/health",
            "/api/v1/state",
            "/api/v1/queue",
            "/api/v1/library",
            "/api/v1/stats",
            "/api/v1/spec",
        ] {
            let (status, _, body) = send_raw_http(
                addr,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 200, "route {path} failed with body: {body}");
            assert!(!body.contains(&token), "token leaked on {path}");
            let lower_body = body.to_ascii_lowercase();
            assert!(!lower_body.contains("script_api_token"), "secret key name leaked on {path}");
            assert!(!lower_body.contains("cookie"), "cookie field leaked on {path}");
            assert!(!lower_body.contains("keyring"), "keyring field leaked on {path}");
            let _parsed: serde_json::Value =
                serde_json::from_str(&body).expect("valid JSON response");
        }

        // Verify POST /api/v1/command delivers ("companion-api", ScriptCommand::Next)
        let payload = r#"{"cmd":"next"}"#;
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "POST /api/v1/command HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({ "ok": true })
        );
        let (source, cmd) = cmd_rx.try_recv().expect("delivered command");
        assert_eq!(source, "companion-api");
        assert_eq!(cmd, ScriptCommand::Next);

        // Oversized Content-Length -> 413
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "POST /api/v1/command HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n",
                MAX_BODY_BYTES + 1
            ),
        )
        .await;
        assert_eq!(status, 413);

        // Rate limit -> 429 once MAX_CMDS_PER_SEC commands have been accepted in the last second
        // (1 command was already delivered above).
        for i in 1..MAX_CMDS_PER_SEC {
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "POST /api/v1/command HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                    payload.len()
                ),
            )
            .await;
            assert_eq!(status, 200, "command #{i} should succeed");
        }
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "POST /api/v1/command HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert_eq!(status, 429);

        server.shutdown();
    }

    #[tokio::test]
    async fn websocket_auth_hello_events_commands_and_clean_shutdown() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, _event_rx) = broadcast::channel(16);

        let mut server = CompanionServerHandle::start(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx.clone(),
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();
        let ws_key = "dGhlIHNhbXBsZSBub25jZQ==";

        // Bad token -> 401 before upgrade
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/ws?token=bad HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 401);

        // Evil Origin -> 403 before upgrade
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/ws?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);

        // Valid ?token= connection
        let tcp = TcpStream::connect(addr).await.expect("connect ws");
        let req = http::Request::builder()
            .uri(format!("ws://127.0.0.1:{port}/api/v1/ws?token={token}"))
            .header("Host", format!("127.0.0.1:{port}"))
            .header("Upgrade", "websocket")
            .header("Connection", "Upgrade")
            .header("Sec-WebSocket-Key", ws_key)
            .header("Sec-WebSocket-Version", "13")
            .body(())
            .expect("build ws request");
        let (mut ws, resp) = tokio_tungstenite::client_async(req, tcp)
            .await
            .expect("ws handshake");
        assert_eq!(resp.status(), 101);

        // First frame must be hello with state
        let hello_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("hello timeout")
            .expect("hello stream")
            .expect("hello frame");
        let hello_val: serde_json::Value =
            serde_json::from_str(hello_msg.to_text().expect("text hello")).expect("hello json");
        assert_eq!(hello_val["type"], "hello");
        assert_eq!(hello_val["state"]["playing"], true);
        assert_eq!(hello_val["state"]["current_track"]["title"], "Midnight Loop");

        // Broadcast event forwarded
        event_tx
            .send(ScriptEvent::PlaybackStateChanged { playing: false })
            .expect("send event");
        let ev_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("event timeout")
            .expect("event stream")
            .expect("event frame");
        let ev_val: serde_json::Value =
            serde_json::from_str(ev_msg.to_text().expect("text event")).expect("event json");
        assert_eq!(ev_val["type"], "event");
        assert_eq!(ev_val["payload"]["event"], "playback_state_changed");
        assert_eq!(ev_val["payload"]["data"]["playing"], false);

        // Send command -> ack + delivered on cmd_rx
        ws.send(Message::text(r#"{"cmd":"toggle_play_pause"}"#))
            .await
            .expect("send cmd");
        let ack_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("ack timeout")
            .expect("ack stream")
            .expect("ack frame");
        let ack_val: serde_json::Value =
            serde_json::from_str(ack_msg.to_text().expect("text ack")).expect("ack json");
        assert_eq!(ack_val, json!({ "type": "ack", "ok": true }));

        let (source, cmd) = timeout(Duration::from_secs(2), cmd_rx.recv())
            .await
            .expect("cmd timeout")
            .expect("cmd delivered");
        assert_eq!(source, "companion-api");
        assert_eq!(cmd, ScriptCommand::TogglePlayPause);

        // Shutdown closes socket cleanly without hanging
        server.shutdown();
        let closed = timeout(Duration::from_secs(2), async {
            while let Some(Ok(msg)) = ws.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "WebSocket did not close cleanly on shutdown");

        // Listener port is released promptly after shutdown
        let mut released = false;
        for _ in 0..20 {
            if std::net::TcpListener::bind(addr).is_ok() {
                released = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(released, "listener port was not released after shutdown");
    }
}
