use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::protocol::{
    CompanionArtwork, CompanionDiagnosticsSnapshot, CompanionLookupKind, CompanionLookupRequest,
    CompanionLookupResult, CompanionSearchRequest, ScriptCommand, ScriptEvent,
    ScriptStateSnapshot, is_valid_soundcloud_resolve_url,
};
use crate::spec::{COMPANION_API_DOC, SCRIPT_API_DTS};

pub const MAX_CONNECTIONS: usize = 32;
pub const MAX_BODY_BYTES: usize = 256 * 1024;
pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_CMDS_PER_SEC: usize = 60;
pub const MAX_BATCH_COMMANDS: usize = 16;
pub const MAX_CMD_QUEUE_CAPACITY: usize = 256;
pub const MAX_SEARCH_QUEUE_CAPACITY: usize = 32;
pub const MAX_LOOKUP_QUEUE_CAPACITY: usize = 32;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(5);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(6);
const METADATA_TIMEOUT: Duration = Duration::from_secs(8);
const WS_PING_INTERVAL: Duration = Duration::from_secs(30);
const WS_PONG_TIMEOUT: Duration = Duration::from_secs(90);
const MIN_TOKEN_LEN: usize = 16;
const MAX_NOW_PLAYING_FMT_CHARS: usize = 160;
const MAX_SEARCH_QUERY_CHARS: usize = 200;
const DEFAULT_SEARCH_LIMIT: usize = 10;
const MAX_SEARCH_LIMIT: usize = 25;
const MAX_WS_REQUEST_ID_CHARS: usize = 64;
const MAX_WS_SUBSCRIBE_EVENTS: usize = 64;
const MAX_AUTH_FAILURES_PER_WINDOW: usize = 20;
const AUTH_FAIL_WINDOW: Duration = Duration::from_secs(10);
const AUTH_LOCKOUT_BASE: Duration = Duration::from_secs(1);
const AUTH_LOCKOUT_MAX: Duration = Duration::from_secs(30);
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
/// Allows omitted `Origin`, `"file://"`, and `"http://127.0.0.1"` /
/// `"http://localhost"` with an optional valid port and no path, query, fragment, or user-info.
/// Rejects `"null"` by default to prevent sandboxed-iframe CORS / CSWSH bypasses.
pub fn is_valid_origin(origin: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if origin == "file://" {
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
        self.allow_n(1)
    }

    fn allow_n(&self, count: usize) -> bool {
        if count == 0 {
            return true;
        }
        if count > MAX_CMDS_PER_SEC {
            return false;
        }
        let now = Instant::now();
        let window = Duration::from_secs(1);
        let mut queue = self.timestamps.lock().unwrap_or_else(|e| e.into_inner());
        while queue
            .front()
            .is_some_and(|ts| now.duration_since(*ts) >= window)
        {
            queue.pop_front();
        }
        if queue.len().saturating_add(count) > MAX_CMDS_PER_SEC {
            return false;
        }
        for _ in 0..count {
            queue.push_back(now);
        }
        true
    }
}

struct AuthFailureState {
    failures: VecDeque<Instant>,
    lockout_level: u32,
    blocked_until: Option<Instant>,
}

struct AuthFailureLimiter {
    state: Mutex<AuthFailureState>,
}

impl AuthFailureLimiter {
    fn new() -> Self {
        Self {
            state: Mutex::new(AuthFailureState {
                failures: VecDeque::new(),
                lockout_level: 0,
                blocked_until: None,
            }),
        }
    }

    fn is_blocked(&self) -> bool {
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = guard.blocked_until {
            if now < until {
                return true;
            }
            guard.blocked_until = None;
        }
        false
    }

    /// Records a failed auth attempt. Returns `true` when rate-limiting / backoff is triggered.
    fn record_failure(&self) -> bool {
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while guard
            .failures
            .front()
            .is_some_and(|ts| now.duration_since(*ts) >= AUTH_FAIL_WINDOW)
        {
            guard.failures.pop_front();
        }
        guard.failures.push_back(now);
        if guard.failures.len() > MAX_AUTH_FAILURES_PER_WINDOW {
            let mult = 1u32
                .checked_shl(guard.lockout_level.min(5))
                .unwrap_or(u32::MAX);
            let backoff = AUTH_LOCKOUT_BASE.saturating_mul(mult).min(AUTH_LOCKOUT_MAX);
            guard.blocked_until = Some(now + backoff);
            guard.lockout_level = guard.lockout_level.saturating_add(1);
            return true;
        }
        false
    }

    fn record_success(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.failures.clear();
        guard.lockout_level = 0;
        guard.blocked_until = None;
    }
}

/// Optional extra shared handles wired by the desktop host for Companion API v2 routes.
#[derive(Clone, Default)]
pub struct CompanionServerExtras {
    pub artwork: Arc<RwLock<Option<CompanionArtwork>>>,
    pub diagnostics: Arc<RwLock<CompanionDiagnosticsSnapshot>>,
    pub search_tx: Option<mpsc::Sender<CompanionSearchRequest>>,
    pub lookup_tx: Option<mpsc::Sender<CompanionLookupRequest>>,
}

struct ServerContext {
    bound_port: u16,
    token: String,
    shared_state: Arc<RwLock<ScriptStateSnapshot>>,
    cmd_tx: mpsc::Sender<(String, ScriptCommand)>,
    event_tx: broadcast::Sender<ScriptEvent>,
    artwork: Arc<RwLock<Option<CompanionArtwork>>>,
    diagnostics: Arc<RwLock<CompanionDiagnosticsSnapshot>>,
    search_tx: Option<mpsc::Sender<CompanionSearchRequest>>,
    lookup_tx: Option<mpsc::Sender<CompanionLookupRequest>>,
    search_timeout: Duration,
    ws_ping_interval: Duration,
    ws_pong_timeout: Duration,
    rate_limiter: RateLimiter,
    auth_failure_limiter: AuthFailureLimiter,
}

/// Handle controlling a running localhost HTTP + WebSocket Companion API server.
///
/// The listener is only bound when [`CompanionServerHandle::start`] or
/// [`CompanionServerHandle::start_with_extras`] is called.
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
        cmd_tx: mpsc::Sender<(String, ScriptCommand)>,
        event_tx: broadcast::Sender<ScriptEvent>,
    ) -> Result<Self, String> {
        Self::start_with_extras(
            rt,
            port,
            token,
            shared_state,
            cmd_tx,
            event_tx,
            CompanionServerExtras::default(),
        )
    }

    pub fn start_with_extras(
        rt: &tokio::runtime::Handle,
        port: u16,
        token: String,
        shared_state: Arc<RwLock<ScriptStateSnapshot>>,
        cmd_tx: mpsc::Sender<(String, ScriptCommand)>,
        event_tx: broadcast::Sender<ScriptEvent>,
        extras: CompanionServerExtras,
    ) -> Result<Self, String> {
        Self::start_internal(
            rt,
            port,
            token,
            shared_state,
            cmd_tx,
            event_tx,
            extras,
            SEARCH_TIMEOUT,
            WS_PING_INTERVAL,
            WS_PONG_TIMEOUT,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_internal(
        rt: &tokio::runtime::Handle,
        port: u16,
        token: String,
        shared_state: Arc<RwLock<ScriptStateSnapshot>>,
        cmd_tx: mpsc::Sender<(String, ScriptCommand)>,
        event_tx: broadcast::Sender<ScriptEvent>,
        extras: CompanionServerExtras,
        search_timeout: Duration,
        ws_ping_interval: Duration,
        ws_pong_timeout: Duration,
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
            artwork: extras.artwork,
            diagnostics: extras.diagnostics,
            search_tx: extras.search_tx,
            lookup_tx: extras.lookup_tx,
            search_timeout,
            ws_ping_interval,
            ws_pong_timeout,
            rate_limiter: RateLimiter::new(),
            auth_failure_limiter: AuthFailureLimiter::new(),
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

async fn write_http_response_with_content_type(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    cors_origin: Option<&str>,
    include_www_authenticate: bool,
    content_type: Option<&str>,
    body: &[u8],
) {
    let mut resp = Vec::with_capacity(256 + body.len());
    let mut header = format!(
        "HTTP/1.1 {status_code} {reason}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n"
    );
    if status_code != 401
        && let Some(origin) = cors_origin
    {
        header.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nVary: Origin\r\n"
        ));
    } else {
        header.push_str("Vary: Origin\r\n");
    }
    if include_www_authenticate {
        header.push_str("WWW-Authenticate: Bearer\r\n");
    }
    if let Some(ct) = content_type {
        header.push_str(&format!("Content-Type: {ct}\r\n"));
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

async fn write_http_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    cors_origin: Option<&str>,
    include_www_authenticate: bool,
    json_body: Option<&[u8]>,
) {
    let content_type = json_body.map(|_| "application/json; charset=utf-8");
    write_http_response_with_content_type(
        stream,
        status_code,
        reason,
        cors_origin,
        include_www_authenticate,
        content_type,
        json_body.unwrap_or(&[]),
    )
    .await;
}

fn validate_artwork_content_type(raw: &str) -> Option<&'static str> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        _ => None,
    }
}

fn strip_crlf_chars(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

fn parse_now_playing_fmt(query: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut fmt_val: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "fmt" {
            if fmt_val.is_some() {
                return Err("duplicate query parameter 'fmt'");
            }
            fmt_val = Some(v.into_owned());
        }
    }
    if let Some(ref fmt) = fmt_val
        && fmt.chars().count() > MAX_NOW_PLAYING_FMT_CHARS
    {
        return Err("query parameter 'fmt' exceeds 160 character limit");
    }
    Ok(fmt_val)
}

fn render_now_playing(state: &ScriptStateSnapshot, fmt: Option<&str>) -> String {
    if state.current_track.is_none() && fmt.is_none() {
        return String::new();
    }
    let template = fmt.unwrap_or("{artist} \u{2014} {title}");
    let status = match state.current_track.as_ref() {
        None => "idle",
        Some(_) if state.playing => "playing",
        Some(_) => "paused",
    };
    let (artist, title, genre) = match state.current_track.as_ref() {
        Some(track) => (
            strip_crlf_chars(&track.artist),
            strip_crlf_chars(&track.title),
            track
                .genre
                .as_deref()
                .map(strip_crlf_chars)
                .unwrap_or_default(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let clean_template = strip_crlf_chars(template);
    let mut out = String::with_capacity(clean_template.len() + artist.len() + title.len());
    let mut rest = clean_template.as_str();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("{artist}") {
            out.push_str(&artist);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{title}") {
            out.push_str(&title);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{genre}") {
            out.push_str(&genre);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{status}") {
            out.push_str(status);
            rest = after;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn parse_search_query(query: Option<&str>) -> Result<(String, usize), &'static str> {
    let Some(query) = query else {
        return Err("missing required query parameter 'q'");
    };
    let mut q_val: Option<String> = None;
    let mut limit_val: Option<usize> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "q" {
            if q_val.is_some() {
                return Err("duplicate query parameter 'q'");
            }
            q_val = Some(v.into_owned());
        } else if k == "limit" {
            if limit_val.is_some() {
                return Err("duplicate query parameter 'limit'");
            }
            let parsed = v
                .trim()
                .parse::<usize>()
                .map_err(|_| "invalid query parameter 'limit'")?;
            limit_val = Some(parsed);
        }
    }
    let raw_q = q_val.ok_or("missing required query parameter 'q'")?;
    if raw_q.chars().count() > MAX_SEARCH_QUERY_CHARS {
        return Err("query parameter 'q' must be 1..=200 characters");
    }
    let trimmed = raw_q.trim();
    if trimmed.is_empty() {
        return Err("query parameter 'q' must be 1..=200 characters");
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("query parameter 'q' contains invalid control characters");
    }
    let limit = limit_val
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    Ok((trimmed.to_string(), limit))
}

fn parse_resolve_query(query: Option<&str>) -> Result<String, &'static str> {
    let Some(query) = query else {
        return Err("missing required query parameter 'url'");
    };
    let mut url_val: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "url" {
            if url_val.is_some() {
                return Err("duplicate query parameter 'url'");
            }
            url_val = Some(v.into_owned());
        }
    }
    let raw = url_val.ok_or("missing required query parameter 'url'")?;
    if !is_valid_soundcloud_resolve_url(&raw) {
        return Err("query parameter 'url' must be a valid https://soundcloud.com URL");
    }
    Ok(raw.trim().to_string())
}

fn parse_lyrics_flag(query: Option<&str>) -> Result<bool, &'static str> {
    let Some(query) = query else {
        return Ok(true);
    };
    let mut val: Option<bool> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if k == "lyrics" {
            if val.is_some() {
                return Err("duplicate query parameter 'lyrics'");
            }
            val = match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" => Some(true),
                "0" | "false" | "no" => Some(false),
                _ => return Err("invalid query parameter 'lyrics'"),
            };
        }
    }
    Ok(val.unwrap_or(true))
}

fn parse_metadata_query(
    query: Option<&str>,
) -> Result<(String, String, Option<f64>, bool), &'static str> {
    let Some(query) = query else {
        return Err("missing required query parameter 'title'");
    };
    let mut artist: Option<String> = None;
    let mut title: Option<String> = None;
    let mut duration: Option<f64> = None;
    let mut lyrics: Option<bool> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "artist" => {
                if artist.is_some() {
                    return Err("duplicate query parameter 'artist'");
                }
                let s = v.into_owned();
                if s.chars().count() > 160 || s.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err("query parameter 'artist' must be 0..=160 printable chars");
                }
                artist = Some(s.trim().to_string());
            }
            "title" => {
                if title.is_some() {
                    return Err("duplicate query parameter 'title'");
                }
                let s = v.into_owned();
                if s.chars().count() > 200 || s.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err("query parameter 'title' must be 1..=200 printable chars");
                }
                title = Some(s.trim().to_string());
            }
            "duration" => {
                if duration.is_some() {
                    return Err("duplicate query parameter 'duration'");
                }
                let parsed: f64 = v
                    .trim()
                    .parse()
                    .map_err(|_| "invalid query parameter 'duration'")?;
                if !parsed.is_finite() || parsed <= 0.0 || parsed > 86_400.0 {
                    return Err("query parameter 'duration' out of range");
                }
                duration = Some(parsed);
            }
            "lyrics" => {
                if lyrics.is_some() {
                    return Err("duplicate query parameter 'lyrics'");
                }
                lyrics = match v.trim().to_ascii_lowercase().as_str() {
                    "1" | "true" | "yes" => Some(true),
                    "0" | "false" | "no" => Some(false),
                    _ => return Err("invalid query parameter 'lyrics'"),
                };
            }
            _ => {}
        }
    }
    let clean_title = title
        .filter(|s| !s.is_empty())
        .ok_or("missing required query parameter 'title'")?;
    Ok((
        artist.unwrap_or_default(),
        clean_title,
        duration,
        lyrics.unwrap_or(true),
    ))
}

fn parse_track_id_path(path: &str) -> Option<u64> {
    let rest = path.strip_prefix("/api/v1/tracks/")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id: u64 = rest.parse().ok()?;
    (id > 0).then_some(id)
}

fn extract_optional_id(
    map: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<Option<String>, &'static str> {
    match map.remove("id") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            if s.is_empty() || s.chars().count() > MAX_WS_REQUEST_ID_CHARS {
                return Err("id must be 1..=64 characters");
            }
            if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Err("id contains invalid control characters");
            }
            Ok(Some(s))
        }
        Some(_) => Err("id must be a string"),
    }
}

fn batch_item_ok(id: Option<&str>) -> serde_json::Value {
    match id {
        Some(id) => json!({ "id": id, "ok": true }),
        None => json!({ "ok": true }),
    }
}

fn batch_item_error(id: Option<&str>, error: &str) -> serde_json::Value {
    match id {
        Some(id) => json!({ "id": id, "ok": false, "error": error }),
        None => json!({ "ok": false, "error": error }),
    }
}

async fn read_request_body_or_reply(
    reader: &mut BufReader<TcpStream>,
    headers: &HashMap<String, String>,
    origin: Option<&str>,
) -> Option<Vec<u8>> {
    let content_length = match parse_content_length(headers) {
        Ok(len) => len,
        Err(()) => {
            send_json_error(
                reader.get_mut(),
                400,
                "Bad Request",
                origin,
                false,
                "invalid Content-Length",
            )
            .await;
            return None;
        }
    };
    if content_length > MAX_BODY_BYTES {
        send_json_error(
            reader.get_mut(),
            413,
            "Payload Too Large",
            origin,
            false,
            "request body exceeds 256 KiB limit",
        )
        .await;
        return None;
    }
    match read_body_bounded(reader, content_length).await {
        Ok(b) => Some(b),
        Err("too_large") => {
            send_json_error(
                reader.get_mut(),
                413,
                "Payload Too Large",
                origin,
                false,
                "request body exceeds 256 KiB limit",
            )
            .await;
            None
        }
        Err("timeout") => {
            send_json_error(
                reader.get_mut(),
                408,
                "Request Timeout",
                origin,
                false,
                "request body timed out",
            )
            .await;
            None
        }
        Err(_) => None,
    }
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
    mut shutdown_rx: watch::Receiver<bool>,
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
        if ctx.auth_failure_limiter.is_blocked() {
            let mut s = reader.into_inner();
            send_json_error(
                &mut s,
                429,
                "Too Many Requests",
                None,
                false,
                "too many failed authentication attempts",
            )
            .await;
            return;
        }
        if !check_ws_auth(&head, &ctx.token) {
            let throttled = ctx.auth_failure_limiter.record_failure();
            let mut s = reader.into_inner();
            if throttled {
                send_json_error(
                    &mut s,
                    429,
                    "Too Many Requests",
                    None,
                    false,
                    "too many failed authentication attempts",
                )
                .await;
            } else {
                send_json_error(&mut s, 401, "Unauthorized", None, true, "unauthorized").await;
            }
            return;
        }
        ctx.auth_failure_limiter.record_success();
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
    if ctx.auth_failure_limiter.is_blocked() {
        let mut s = reader.into_inner();
        send_json_error(
            &mut s,
            429,
            "Too Many Requests",
            None,
            false,
            "too many failed authentication attempts",
        )
        .await;
        return;
    }
    if !check_http_auth(&head, &ctx.token) {
        let throttled = ctx.auth_failure_limiter.record_failure();
        let mut s = reader.into_inner();
        if throttled {
            send_json_error(
                &mut s,
                429,
                "Too Many Requests",
                None,
                false,
                "too many failed authentication attempts",
            )
            .await;
        } else {
            send_json_error(&mut s, 401, "Unauthorized", None, true, "unauthorized").await;
        }
        return;
    }
    ctx.auth_failure_limiter.record_success();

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
        ("GET", "/api/v1/now-playing") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&json!({
                    "playing": state.playing,
                    "position_secs": state.position_secs,
                    "duration_secs": state.duration_secs,
                    "muted": state.muted,
                    "volume": state.volume,
                    "track": state.current_track,
                }))
                .unwrap_or_default()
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
        ("GET", "/api/v1/waveform") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                let track_id = state.current_track.as_ref().map(|t| t.id);
                serde_json::to_vec(&json!({
                    "track_id": track_id,
                    "samples": &state.waveform,
                }))
                .unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/levels") => {
            let body = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&state.audio_levels).unwrap_or_default()
            };
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
        }
        ("GET", "/api/v1/artwork/current") => {
            let cached = {
                let guard = ctx.artwork.read().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            let mut s = reader.into_inner();
            let Some(art) = cached.filter(|a| !a.bytes.is_empty()) else {
                send_json_error(&mut s, 404, "Not Found", origin, false, "no artwork cached").await;
                return;
            };
            let Some(content_type) = validate_artwork_content_type(&art.content_type) else {
                send_json_error(
                    &mut s,
                    404,
                    "Not Found",
                    origin,
                    false,
                    "unsupported artwork content type",
                )
                .await;
                return;
            };
            write_http_response_with_content_type(
                &mut s,
                200,
                "OK",
                origin,
                false,
                Some(content_type),
                &art.bytes,
            )
            .await;
        }
        ("GET", "/api/v1/now-playing.txt") => {
            let fmt = match parse_now_playing_fmt(head.query.as_deref()) {
                Ok(fmt) => fmt,
                Err(msg) => {
                    let mut s = reader.into_inner();
                    send_json_error(&mut s, 400, "Bad Request", origin, false, msg).await;
                    return;
                }
            };
            let text = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                render_now_playing(&state, fmt.as_deref())
            };
            let mut s = reader.into_inner();
            write_http_response_with_content_type(
                &mut s,
                200,
                "OK",
                origin,
                false,
                Some("text/plain; charset=utf-8"),
                text.as_bytes(),
            )
            .await;
        }
        ("GET", "/api/v1/search") => {
            let (query, limit) = match parse_search_query(head.query.as_deref()) {
                Ok(parsed) => parsed,
                Err(msg) => {
                    let mut s = reader.into_inner();
                    send_json_error(&mut s, 400, "Bad Request", origin, false, msg).await;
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
            let Some(search_tx) = ctx.search_tx.as_ref() else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "search bridge unavailable",
                )
                .await;
                return;
            };
            let (reply_tx, reply_rx) = oneshot::channel();
            if search_tx
                .try_send(CompanionSearchRequest {
                    query: query.clone(),
                    limit,
                    reply_tx,
                })
                .is_err()
            {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "search bridge unavailable",
                )
                .await;
                return;
            }

            let search_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    return;
                }
                res = timeout(ctx.search_timeout, reply_rx) => res,
            };

            let mut s = reader.into_inner();
            match search_res {
                Ok(Ok(Ok(tracks))) => {
                    let body = serde_json::to_vec(&json!({
                        "query": query,
                        "tracks": tracks,
                    }))
                    .unwrap_or_default();
                    write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
                }
                Ok(Ok(Err(_))) => {
                    send_json_error(&mut s, 502, "Bad Gateway", origin, false, "search failed")
                        .await;
                }
                Ok(Err(_)) => {
                    send_json_error(
                        &mut s,
                        503,
                        "Service Unavailable",
                        origin,
                        false,
                        "search bridge unavailable",
                    )
                    .await;
                }
                Err(_) => {
                    send_json_error(
                        &mut s,
                        504,
                        "Gateway Timeout",
                        origin,
                        false,
                        "search timed out",
                    )
                    .await;
                }
            }
        }
        ("GET", path) if path.starts_with("/api/v1/tracks/") => {
            let Some(track_id) = parse_track_id_path(path) else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    400,
                    "Bad Request",
                    origin,
                    false,
                    "invalid track id",
                )
                .await;
                return;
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
            let Some(lookup_tx) = ctx.lookup_tx.as_ref() else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "lookup bridge unavailable",
                )
                .await;
                return;
            };
            let (reply_tx, reply_rx) = oneshot::channel();
            if lookup_tx
                .try_send(CompanionLookupRequest {
                    kind: CompanionLookupKind::TrackById { track_id },
                    reply_tx,
                })
                .is_err()
            {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "lookup bridge unavailable",
                )
                .await;
                return;
            }
            let res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    return;
                }
                res = timeout(LOOKUP_TIMEOUT, reply_rx) => res,
            };
            let mut s = reader.into_inner();
            match res {
                Ok(Ok(Ok(CompanionLookupResult::Track { track }))) => {
                    let body = serde_json::to_vec(&track).unwrap_or_default();
                    write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
                }
                Ok(Ok(Err(msg))) if msg.to_ascii_lowercase().contains("not found") => {
                    send_json_error(&mut s, 404, "Not Found", origin, false, "track not found")
                        .await;
                }
                Ok(Ok(Err(_))) => {
                    send_json_error(
                        &mut s,
                        502,
                        "Bad Gateway",
                        origin,
                        false,
                        "track lookup failed",
                    )
                    .await;
                }
                Ok(Ok(Ok(_))) => {
                    send_json_error(
                        &mut s,
                        502,
                        "Bad Gateway",
                        origin,
                        false,
                        "unexpected lookup response",
                    )
                    .await;
                }
                Ok(Err(_)) => {
                    send_json_error(
                        &mut s,
                        503,
                        "Service Unavailable",
                        origin,
                        false,
                        "lookup bridge unavailable",
                    )
                    .await;
                }
                Err(_) => {
                    send_json_error(
                        &mut s,
                        504,
                        "Gateway Timeout",
                        origin,
                        false,
                        "track lookup timed out",
                    )
                    .await;
                }
            }
        }
        ("GET", "/api/v1/resolve") => {
            let url = match parse_resolve_query(head.query.as_deref()) {
                Ok(u) => u,
                Err(msg) => {
                    let mut s = reader.into_inner();
                    send_json_error(&mut s, 400, "Bad Request", origin, false, msg).await;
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
            let Some(lookup_tx) = ctx.lookup_tx.as_ref() else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "lookup bridge unavailable",
                )
                .await;
                return;
            };
            let (reply_tx, reply_rx) = oneshot::channel();
            if lookup_tx
                .try_send(CompanionLookupRequest {
                    kind: CompanionLookupKind::ResolveUrl { url: url.clone() },
                    reply_tx,
                })
                .is_err()
            {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "lookup bridge unavailable",
                )
                .await;
                return;
            }
            let res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    return;
                }
                res = timeout(LOOKUP_TIMEOUT, reply_rx) => res,
            };
            let mut s = reader.into_inner();
            match res {
                Ok(Ok(Ok(CompanionLookupResult::Resolved {
                    resource_type,
                    title,
                    tracks,
                }))) => {
                    let body = serde_json::to_vec(&json!({
                        "url": url,
                        "resource_type": resource_type,
                        "title": title,
                        "tracks": tracks,
                    }))
                    .unwrap_or_default();
                    write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
                }
                Ok(Ok(Err(msg))) if msg.to_ascii_lowercase().contains("not found") => {
                    send_json_error(
                        &mut s,
                        404,
                        "Not Found",
                        origin,
                        false,
                        "resource not found",
                    )
                    .await;
                }
                Ok(Ok(Err(_))) | Ok(Ok(Ok(_))) => {
                    send_json_error(&mut s, 502, "Bad Gateway", origin, false, "resolve failed")
                        .await;
                }
                Ok(Err(_)) => {
                    send_json_error(
                        &mut s,
                        503,
                        "Service Unavailable",
                        origin,
                        false,
                        "lookup bridge unavailable",
                    )
                    .await;
                }
                Err(_) => {
                    send_json_error(
                        &mut s,
                        504,
                        "Gateway Timeout",
                        origin,
                        false,
                        "resolve timed out",
                    )
                    .await;
                }
            }
        }
        ("GET", "/api/v1/metadata/current") => {
            let include_lyrics = match parse_lyrics_flag(head.query.as_deref()) {
                Ok(v) => v,
                Err(msg) => {
                    let mut s = reader.into_inner();
                    send_json_error(&mut s, 400, "Bad Request", origin, false, msg).await;
                    return;
                }
            };
            let cur = {
                let state = ctx.shared_state.read().unwrap_or_else(|e| e.into_inner());
                state.current_track.clone()
            };
            let Some(track) = cur else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    404,
                    "Not Found",
                    origin,
                    false,
                    "no track is currently loaded",
                )
                .await;
                return;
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
            let Some(lookup_tx) = ctx.lookup_tx.as_ref() else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "metadata bridge unavailable",
                )
                .await;
                return;
            };
            let artist = if !track.clean_artist.trim().is_empty() {
                track.clean_artist
            } else {
                track.artist
            };
            let title = if !track.clean_title.trim().is_empty() {
                track.clean_title
            } else {
                track.title
            };
            let duration_secs = (track.duration_ms > 0).then_some(track.duration_ms as f64 / 1000.0);
            let (reply_tx, reply_rx) = oneshot::channel();
            if lookup_tx
                .try_send(CompanionLookupRequest {
                    kind: CompanionLookupKind::EnrichTrack {
                        track_id: Some(track.id),
                        artist,
                        title,
                        duration_secs,
                        include_lyrics,
                    },
                    reply_tx,
                })
                .is_err()
            {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "metadata bridge unavailable",
                )
                .await;
                return;
            }
            let res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    return;
                }
                res = timeout(METADATA_TIMEOUT, reply_rx) => res,
            };
            let mut s = reader.into_inner();
            match res {
                Ok(Ok(Ok(CompanionLookupResult::Enrichment { enrichment }))) => {
                    let body = serde_json::to_vec(&enrichment).unwrap_or_default();
                    write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
                }
                Ok(Ok(Err(_))) | Ok(Ok(Ok(_))) => {
                    send_json_error(
                        &mut s,
                        502,
                        "Bad Gateway",
                        origin,
                        false,
                        "metadata lookup failed",
                    )
                    .await;
                }
                Ok(Err(_)) => {
                    send_json_error(
                        &mut s,
                        503,
                        "Service Unavailable",
                        origin,
                        false,
                        "metadata bridge unavailable",
                    )
                    .await;
                }
                Err(_) => {
                    send_json_error(
                        &mut s,
                        504,
                        "Gateway Timeout",
                        origin,
                        false,
                        "metadata lookup timed out",
                    )
                    .await;
                }
            }
        }
        ("GET", "/api/v1/metadata") => {
            let (artist, title, duration_secs, include_lyrics) =
                match parse_metadata_query(head.query.as_deref()) {
                    Ok(parsed) => parsed,
                    Err(msg) => {
                        let mut s = reader.into_inner();
                        send_json_error(&mut s, 400, "Bad Request", origin, false, msg).await;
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
            let Some(lookup_tx) = ctx.lookup_tx.as_ref() else {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "metadata bridge unavailable",
                )
                .await;
                return;
            };
            let (reply_tx, reply_rx) = oneshot::channel();
            if lookup_tx
                .try_send(CompanionLookupRequest {
                    kind: CompanionLookupKind::EnrichTrack {
                        track_id: None,
                        artist,
                        title,
                        duration_secs,
                        include_lyrics,
                    },
                    reply_tx,
                })
                .is_err()
            {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    503,
                    "Service Unavailable",
                    origin,
                    false,
                    "metadata bridge unavailable",
                )
                .await;
                return;
            }
            let res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    return;
                }
                res = timeout(METADATA_TIMEOUT, reply_rx) => res,
            };
            let mut s = reader.into_inner();
            match res {
                Ok(Ok(Ok(CompanionLookupResult::Enrichment { enrichment }))) => {
                    let body = serde_json::to_vec(&enrichment).unwrap_or_default();
                    write_http_response(&mut s, 200, "OK", origin, false, Some(&body)).await;
                }
                Ok(Ok(Err(_))) | Ok(Ok(Ok(_))) => {
                    send_json_error(
                        &mut s,
                        502,
                        "Bad Gateway",
                        origin,
                        false,
                        "metadata lookup failed",
                    )
                    .await;
                }
                Ok(Err(_)) => {
                    send_json_error(
                        &mut s,
                        503,
                        "Service Unavailable",
                        origin,
                        false,
                        "metadata bridge unavailable",
                    )
                    .await;
                }
                Err(_) => {
                    send_json_error(
                        &mut s,
                        504,
                        "Gateway Timeout",
                        origin,
                        false,
                        "metadata lookup timed out",
                    )
                    .await;
                }
            }
        }
        ("GET", "/api/v1/diagnostics") => {
            let body = {
                let diag = ctx.diagnostics.read().unwrap_or_else(|e| e.into_inner());
                serde_json::to_vec(&*diag).unwrap_or_default()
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
            let Some(body) = read_request_body_or_reply(&mut reader, &head.headers, origin).await
            else {
                return;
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
            if ctx.cmd_tx.try_send((COMMAND_SOURCE.to_string(), cmd)).is_err() {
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
        ("POST", "/api/v1/commands") => {
            let Some(body) = read_request_body_or_reply(&mut reader, &head.headers, origin).await
            else {
                return;
            };
            let items = match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(serde_json::Value::Array(items)) => items,
                _ => {
                    let mut s = reader.into_inner();
                    send_json_error(
                        &mut s,
                        400,
                        "Bad Request",
                        origin,
                        false,
                        "expected JSON array of commands",
                    )
                    .await;
                    return;
                }
            };
            if items.len() > MAX_BATCH_COMMANDS {
                let mut s = reader.into_inner();
                send_json_error(
                    &mut s,
                    400,
                    "Bad Request",
                    origin,
                    false,
                    "batch exceeds maximum of 16 commands",
                )
                .await;
                return;
            }
            if !ctx.rate_limiter.allow_n(items.len()) {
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
            let mut results = Vec::with_capacity(items.len());
            for item in items {
                let mut map = match item {
                    serde_json::Value::Object(map) => map,
                    _ => {
                        results.push(batch_item_error(None, "command entry must be a JSON object"));
                        continue;
                    }
                };
                let req_id = match extract_optional_id(&mut map) {
                    Ok(id) => id,
                    Err(msg) => {
                        results.push(batch_item_error(None, msg));
                        continue;
                    }
                };
                let cmd: ScriptCommand =
                    match serde_json::from_value(serde_json::Value::Object(map)) {
                        Ok(cmd) => cmd,
                        Err(_) => {
                            results.push(batch_item_error(
                                req_id.as_deref(),
                                "invalid command payload",
                            ));
                            continue;
                        }
                    };
                if ctx.cmd_tx.try_send((COMMAND_SOURCE.to_string(), cmd)).is_err() {
                    results.push(batch_item_error(
                        req_id.as_deref(),
                        "command receiver unavailable",
                    ));
                    continue;
                }
                results.push(batch_item_ok(req_id.as_deref()));
            }
            let ok_body = serde_json::to_vec(&json!({
                "ok": true,
                "results": results,
            }))
            .unwrap_or_default();
            let mut s = reader.into_inner();
            write_http_response(&mut s, 200, "OK", origin, false, Some(&ok_body)).await;
        }
        (_, path)
            if matches!(
                path,
                "/api/v1/health"
                    | "/api/v1/state"
                    | "/api/v1/now-playing"
                    | "/api/v1/queue"
                    | "/api/v1/library"
                    | "/api/v1/stats"
                    | "/api/v1/waveform"
                    | "/api/v1/levels"
                    | "/api/v1/artwork/current"
                    | "/api/v1/now-playing.txt"
                    | "/api/v1/search"
                    | "/api/v1/resolve"
                    | "/api/v1/metadata/current"
                    | "/api/v1/metadata"
                    | "/api/v1/diagnostics"
                    | "/api/v1/spec"
                    | "/api/v1/command"
                    | "/api/v1/commands"
                    | "/api/v1/ws"
            )
            || path.starts_with("/api/v1/tracks/") =>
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

enum WsEventFilter {
    /// Default on connect: forward all events except `"audio_levels"` (prevents 5Hz flood).
    DefaultNoLevels,
    /// Explicit `"*"` subscription: forward all events including `"audio_levels"`.
    All,
    /// Explicit event name allowlist.
    Selected(HashSet<String>),
}

impl WsEventFilter {
    fn matches(&self, event: &ScriptEvent) -> bool {
        let name = event.event_name();
        match self {
            Self::DefaultNoLevels => name != "audio_levels",
            Self::All => true,
            Self::Selected(set) => set.contains(name),
        }
    }
}

fn is_valid_event_filter_name(name: &str) -> bool {
    name == "*"
        || (!name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
}

fn ws_ack_frame(id: Option<&str>) -> serde_json::Value {
    match id {
        Some(id) => json!({ "type": "ack", "id": id, "ok": true }),
        None => json!({ "type": "ack", "ok": true }),
    }
}

fn ws_error_frame(id: Option<&str>, error: &str) -> serde_json::Value {
    match id {
        Some(id) => json!({ "type": "error", "id": id, "error": error, "message": error }),
        None => json!({ "type": "error", "error": error, "message": error }),
    }
}

fn ws_subscribed_frame(id: Option<&str>, events: &[String]) -> serde_json::Value {
    match id {
        Some(id) => json!({ "type": "subscribed", "id": id, "events": events }),
        None => json!({ "type": "subscribed", "events": events }),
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
    let mut event_filter = WsEventFilter::DefaultNoLevels;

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

    let mut last_seen = Instant::now();
    let mut ping_ticker = tokio::time::interval(ctx.ws_ping_interval);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = timeout(HTTP_WRITE_TIMEOUT, ws.close(None)).await;
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() >= ctx.ws_pong_timeout {
                    let _ = timeout(HTTP_WRITE_TIMEOUT, ws.close(None)).await;
                    break;
                }
                if !matches!(
                    timeout(HTTP_WRITE_TIMEOUT, ws.send(Message::Ping(Vec::new().into()))).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            ev = event_rx.recv() => {
                match ev {
                    Ok(event) => {
                        if !event_filter.matches(&event) {
                            continue;
                        }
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
                        last_seen = Instant::now();
                        if text.len() > MAX_WS_FRAME_BYTES {
                            let err = ws_error_frame(None, "frame exceeds size limit");
                            let _ = ws_send_json(&mut ws, &err).await;
                            let _ = timeout(HTTP_WRITE_TIMEOUT, ws.close(None)).await;
                            break;
                        }
                        let mut map = match serde_json::from_str::<serde_json::Value>(text.as_str()) {
                            Ok(serde_json::Value::Object(map)) => map,
                            _ => {
                                let err = ws_error_frame(None, "invalid command payload");
                                if !ws_send_json(&mut ws, &err).await {
                                    break;
                                }
                                continue;
                            }
                        };
                        let req_id = match extract_optional_id(&mut map) {
                            Ok(id) => id,
                            Err(msg) => {
                                let err = ws_error_frame(None, msg);
                                if !ws_send_json(&mut ws, &err).await {
                                    break;
                                }
                                continue;
                            }
                        };

                        if let Some(frame_type) = map.get("type").and_then(|v| v.as_str()) {
                            if frame_type == "subscribe" {
                                let Some(events_val) = map.get("events").and_then(|v| v.as_array()) else {
                                    let err = ws_error_frame(
                                        req_id.as_deref(),
                                        "subscribe requires an 'events' array",
                                    );
                                    if !ws_send_json(&mut ws, &err).await {
                                        break;
                                    }
                                    continue;
                                };
                                if events_val.len() > MAX_WS_SUBSCRIBE_EVENTS {
                                    let err = ws_error_frame(
                                        req_id.as_deref(),
                                        "too many events in subscribe request",
                                    );
                                    if !ws_send_json(&mut ws, &err).await {
                                        break;
                                    }
                                    continue;
                                }
                                let mut seen = HashSet::new();
                                let mut ordered = Vec::with_capacity(events_val.len());
                                let mut has_wildcard = false;
                                let mut invalid = false;
                                for entry in events_val {
                                    let Some(name) = entry.as_str() else {
                                        invalid = true;
                                        break;
                                    };
                                    if !is_valid_event_filter_name(name) {
                                        invalid = true;
                                        break;
                                    }
                                    if name == "*" {
                                        has_wildcard = true;
                                    }
                                    if seen.insert(name.to_string()) {
                                        ordered.push(name.to_string());
                                    }
                                }
                                if invalid {
                                    let err = ws_error_frame(
                                        req_id.as_deref(),
                                        "invalid event name in subscribe request",
                                    );
                                    if !ws_send_json(&mut ws, &err).await {
                                        break;
                                    }
                                    continue;
                                }
                                let reply_events = if has_wildcard {
                                    event_filter = WsEventFilter::All;
                                    vec!["*".to_string()]
                                } else {
                                    event_filter = WsEventFilter::Selected(seen);
                                    ordered
                                };
                                let ack = ws_subscribed_frame(req_id.as_deref(), &reply_events);
                                if !ws_send_json(&mut ws, &ack).await {
                                    break;
                                }
                                continue;
                            }
                            let err = ws_error_frame(
                                req_id.as_deref(),
                                "unsupported control frame type",
                            );
                            if !ws_send_json(&mut ws, &err).await {
                                break;
                            }
                            continue;
                        }

                        let cmd: ScriptCommand =
                            match serde_json::from_value(serde_json::Value::Object(map)) {
                                Ok(cmd) => cmd,
                                Err(_) => {
                                    let err = ws_error_frame(
                                        req_id.as_deref(),
                                        "invalid command payload",
                                    );
                                    if !ws_send_json(&mut ws, &err).await {
                                        break;
                                    }
                                    continue;
                                }
                            };
                        if !ctx.rate_limiter.allow() {
                            let err = ws_error_frame(req_id.as_deref(), "rate limit exceeded");
                            if !ws_send_json(&mut ws, &err).await {
                                break;
                            }
                            continue;
                        }
                        if ctx.cmd_tx.try_send((COMMAND_SOURCE.to_string(), cmd)).is_err() {
                            let err = ws_error_frame(
                                req_id.as_deref(),
                                "command receiver unavailable",
                            );
                            let _ = ws_send_json(&mut ws, &err).await;
                            continue;
                        }
                        let ack = ws_ack_frame(req_id.as_deref());
                        if !ws_send_json(&mut ws, &ack).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        last_seen = Instant::now();
                        let err = ws_error_frame(None, "expected JSON text frame");
                        if !ws_send_json(&mut ws, &err).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        last_seen = Instant::now();
                        if !matches!(timeout(HTTP_WRITE_TIMEOUT, ws.flush()).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {
                        last_seen = Instant::now();
                        continue;
                    }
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
    use crate::protocol::{
        ScriptAudioLevels, ScriptPlaylistInfo, ScriptStatsInfo, ScriptTrackInfo,
    };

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
            ..Default::default()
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
            waveform: vec![0.1, 0.5, 0.9, 0.4],
            audio_levels: ScriptAudioLevels {
                peak_left: 0.72,
                peak_right: 0.68,
                rms_left: 0.31,
                rms_right: 0.29,
                integrated_lufs: Some(-14.2),
                auto_level_gain_db: Some(-1.5),
            },
            ..Default::default()
        }
    }

    async fn send_raw_http_bytes(addr: SocketAddr, request: &str) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        stream.flush().await.expect("flush request");

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read response");
        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("http separator");
        let head = String::from_utf8_lossy(&raw[..sep]).into_owned();
        let body = raw[sep + 4..].to_vec();
        let status_line = head.lines().next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("status integer");
        (status, head, body)
    }

    async fn send_raw_http(addr: SocketAddr, request: &str) -> (u16, String, String) {
        let (status, head, body) = send_raw_http_bytes(addr, request).await;
        (status, head, String::from_utf8_lossy(&body).into_owned())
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
            "null",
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
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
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
        let (cmd_tx, mut cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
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
        let (cmd_tx, mut cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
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

    #[tokio::test]
    async fn v2_http_endpoints_enforce_bearer_auth_host_origin_and_methods() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);

        let mut server = CompanionServerHandle::start_with_extras(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx,
            CompanionServerExtras::default(),
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();

        let routes = [
            ("GET", "/api/v1/waveform"),
            ("GET", "/api/v1/levels"),
            ("GET", "/api/v1/artwork/current"),
            ("GET", "/api/v1/now-playing.txt"),
            ("GET", "/api/v1/search?q=lofi"),
            ("GET", "/api/v1/diagnostics"),
            ("POST", "/api/v1/commands"),
        ];

        for (method, path) in routes {
            // Missing Bearer -> 401
            let (status, _, _) = send_raw_http(
                addr,
                &format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            )
            .await;
            assert_eq!(status, 401, "expected 401 without auth on {method} {path}");

            // Query ?token= MUST be rejected on HTTP routes -> 401
            let sep = if path.contains('?') { '&' } else { '?' };
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "{method} {path}{sep}token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 401, "expected 401 with ?token= on {method} {path}");

            // Evil Host -> 403
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "{method} {path} HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 403, "expected 403 for bad Host on {method} {path}");

            // Evil Origin -> 403
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 403, "expected 403 for bad Origin on {method} {path}");

            // Wrong method -> 405
            let wrong_method = if method == "GET" { "POST" } else { "GET" };
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "{wrong_method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(
                status, 405,
                "expected 405 for {wrong_method} on {path}"
            );
        }

        server.shutdown();
    }

    #[tokio::test]
    async fn waveform_levels_and_diagnostics_endpoints_return_expected_json() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);
        let diagnostics = Arc::new(RwLock::new(CompanionDiagnosticsSnapshot {
            app_version: "2.0.0".to_string(),
            active_backend: "wasapi".to_string(),
            sample_rate: 48_000,
            underruns: 2,
            stream_errors: 1,
            crossfades_completed: 7,
            warn_count: 3,
            error_count: 0,
        }));

        let mut server = CompanionServerHandle::start_with_extras(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state.clone(),
            cmd_tx,
            event_tx,
            CompanionServerExtras {
                artwork: Arc::new(RwLock::new(None)),
                diagnostics,
                search_tx: None,
                lookup_tx: None,
            },
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();

        // GET /api/v1/waveform
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/waveform HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let wf: serde_json::Value = serde_json::from_str(&body).expect("waveform json");
        assert_eq!(wf["track_id"], 101);
        assert_eq!(wf["samples"].as_array().unwrap().len(), 4);

        // GET /api/v1/levels
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/levels HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let levels: ScriptAudioLevels = serde_json::from_str(&body).expect("levels json");
        assert!((levels.peak_left - 0.72).abs() < 1e-6);
        assert!((levels.rms_right - 0.29).abs() < 1e-6);
        assert_eq!(levels.integrated_lufs, Some(-14.2));
        assert_eq!(levels.auto_level_gain_db, Some(-1.5));

        // GET /api/v1/diagnostics
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/diagnostics HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert!(!body.contains(&token));
        let diag: CompanionDiagnosticsSnapshot =
            serde_json::from_str(&body).expect("diagnostics json");
        assert_eq!(diag.app_version, "2.0.0");
        assert_eq!(diag.active_backend, "wasapi");
        assert_eq!(diag.sample_rate, 48_000);
        assert_eq!(diag.underruns, 2);
        assert_eq!(diag.crossfades_completed, 7);

        // Idle waveform returns track_id: null
        {
            let mut guard = state.write().unwrap();
            guard.current_track = None;
            guard.waveform.clear();
        }
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/waveform HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let wf: serde_json::Value = serde_json::from_str(&body).expect("idle waveform json");
        assert!(wf["track_id"].is_null());
        assert_eq!(wf["samples"], json!([]));

        server.shutdown();
    }

    #[tokio::test]
    async fn artwork_current_serves_allowed_images_and_rejects_unsafe_types() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);
        let artwork = Arc::new(RwLock::new(None));

        let mut server = CompanionServerHandle::start_with_extras(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx,
            CompanionServerExtras {
                artwork: artwork.clone(),
                diagnostics: Arc::new(RwLock::new(CompanionDiagnosticsSnapshot::default())),
                search_tx: None,
                lookup_tx: None,
            },
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();
        let req = format!(
            "GET /api/v1/artwork/current HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
        );

        // None -> 404 JSON
        let (status, head, body) = send_raw_http_bytes(addr, &req).await;
        assert_eq!(status, 404);
        assert!(head.contains("Content-Type: application/json; charset=utf-8\r\n"));
        let err: serde_json::Value = serde_json::from_slice(&body).expect("404 json");
        assert_eq!(err["ok"], false);

        // Empty bytes -> 404 JSON
        *artwork.write().unwrap() = Some(CompanionArtwork {
            track_id: Some(101),
            content_type: "image/png".to_string(),
            bytes: vec![],
        });
        let (status, _, _) = send_raw_http_bytes(addr, &req).await;
        assert_eq!(status, 404);

        // Allowed types: image/jpeg, image/png, image/webp
        for (raw_ct, expected_ct, payload) in [
            ("image/jpeg", "image/jpeg", vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00]),
            ("IMAGE/PNG", "image/png", vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A]),
            (" image/webp ", "image/webp", b"RIFF\x00\x00\x00\x00WEBP".to_vec()),
        ] {
            *artwork.write().unwrap() = Some(CompanionArtwork {
                track_id: Some(101),
                content_type: raw_ct.to_string(),
                bytes: payload.clone(),
            });
            let (status, head, body) = send_raw_http_bytes(addr, &req).await;
            assert_eq!(status, 200, "failed for {raw_ct}");
            assert!(head.contains(&format!("Content-Type: {expected_ct}\r\n")));
            assert!(head.contains("Cache-Control: no-store\r\n"));
            assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
            assert_eq!(body, payload);
        }

        // Unsafe / disallowed types MUST be rejected with 404 JSON
        for bad_ct in [
            "image/svg+xml",
            "text/html",
            "application/javascript",
            "image/gif",
            "image/jpeg\r\nX-Injected: yes",
            "image/png; charset=utf-8",
        ] {
            *artwork.write().unwrap() = Some(CompanionArtwork {
                track_id: Some(101),
                content_type: bad_ct.to_string(),
                bytes: b"<script>alert(1)</script>".to_vec(),
            });
            let (status, head, body) = send_raw_http_bytes(addr, &req).await;
            assert_eq!(status, 404, "expected reject for unsafe content-type {bad_ct:?}");
            assert!(!head.contains("X-Injected"));
            assert!(head.contains("Content-Type: application/json; charset=utf-8\r\n"));
            let body_str = String::from_utf8_lossy(&body);
            assert!(!body_str.contains("<script>"));
        }

        server.shutdown();
    }

    #[tokio::test]
    async fn now_playing_txt_formats_placeholders_handles_idle_and_strips_crlf() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);

        let mut server = CompanionServerHandle::start(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state.clone(),
            cmd_tx,
            event_tx,
        )
        .expect("start server");
        let addr = server.bound_addr();
        let port = addr.port();

        // Default format when playing
        let (status, head, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert!(head.contains("Content-Type: text/plain; charset=utf-8\r\n"));
        assert!(head.contains("Cache-Control: no-store\r\n"));
        assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
        assert_eq!(body, "Loop Artist \u{2014} Midnight Loop");

        // Custom ?fmt= with all placeholders + CRLF stripped
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt?fmt=%5B%7Bstatus%7D%5D%20%7Bartist%7D%0D%0A%20-%20%7Btitle%7D%20(%7Bgenre%7D) HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert!(!body.contains('\r') && !body.contains('\n'));
        assert_eq!(body, "[playing] Loop Artist - Midnight Loop (Electronic)");

        // Paused state + CRLF inside track metadata + placeholder-looking artist (no double-expand)
        {
            let mut guard = state.write().unwrap();
            guard.playing = false;
            if let Some(track) = guard.current_track.as_mut() {
                track.artist = "{title}\r\nArtist".to_string();
                track.title = "Song\nName".to_string();
            }
        }
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt?fmt=%7Bstatus%7D:%7Bartist%7D/%7Btitle%7D HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert!(!body.contains('\r') && !body.contains('\n'));
        assert_eq!(body, "paused:{title}Artist/SongName");

        // Idle state: default returns empty body "", custom fmt gets status=idle
        {
            let mut guard = state.write().unwrap();
            guard.current_track = None;
            guard.playing = false;
        }
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body, "");

        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt?fmt=state=%7Bstatus%7D HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body, "state=idle");

        // Exact 160-char fmt allowed; 161-char fmt rejected with 400
        let fmt_160 = "a".repeat(160);
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt?fmt={fmt_160} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body.len(), 160);

        let fmt_161 = "a".repeat(161);
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/now-playing.txt?fmt={fmt_161} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 400);

        server.shutdown();
    }

    #[tokio::test]
    async fn search_endpoint_validates_clamps_handles_503_504_and_rate_limits() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);

        // 1. Without search_tx -> 503
        let mut server_no_search = CompanionServerHandle::start(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state.clone(),
            cmd_tx.clone(),
            event_tx.clone(),
        )
        .expect("start server without search");
        let addr_no_search = server_no_search.bound_addr();
        let port_no_search = addr_no_search.port();
        let (status, _, _) = send_raw_http(
            addr_no_search,
            &format!(
                "GET /api/v1/search?q=lofi HTTP/1.1\r\nHost: 127.0.0.1:{port_no_search}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 503);
        server_no_search.shutdown();

        // 2. With live search bridge and short test timeout (120ms)
        let (search_tx, mut search_rx) = mpsc::channel::<CompanionSearchRequest>(MAX_SEARCH_QUEUE_CAPACITY);
        let mut server = CompanionServerHandle::start_internal(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx,
            CompanionServerExtras {
                artwork: Arc::new(RwLock::new(None)),
                diagnostics: Arc::new(RwLock::new(CompanionDiagnosticsSnapshot::default())),
                search_tx: Some(search_tx),
                lookup_tx: None,
            },
            Duration::from_millis(120),
            WS_PING_INTERVAL,
            WS_PONG_TIMEOUT,
        )
        .expect("start search server");
        let addr = server.bound_addr();
        let port = addr.port();

        let bridge = tokio::spawn(async move {
            while let Some(req) = search_rx.recv().await {
                if req.query == "hang" {
                    // Spawn so subsequent requests are not blocked behind the simulated hang.
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let _ = req.reply_tx.send(Ok(vec![]));
                    });
                } else if req.query == "fail" {
                    let _ = req
                        .reply_tx
                        .send(Err("secret internal upstream detail".to_string()));
                } else {
                    let track = ScriptTrackInfo {
                        id: req.limit as u64,
                        title: format!("Result for {}", req.query),
                        artist: "Search Artist".to_string(),
                        duration_ms: 120_000,
                        permalink_url: "https://soundcloud.com/a/b".to_string(),
                        ..Default::default()
                    };
                    let _ = req.reply_tx.send(Ok(vec![track]));
                }
            }
        });

        // Validation edge cases -> 400
        let long_q = "x".repeat(201);
        for bad_path in [
            "/api/v1/search",
            "/api/v1/search?q=",
            "/api/v1/search?q=%20%20",
            &format!("/api/v1/search?q={long_q}"),
            "/api/v1/search?q=lofi&limit=abc",
        ] {
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "GET {bad_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 400, "expected 400 for {bad_path}");
        }

        // Default limit = 10
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/search?q=synth%20wave HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["query"], "synth wave");
        assert_eq!(parsed["tracks"][0]["id"], 10);

        // limit clamped: 0 -> 1, 999 -> 25
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/search?q=low&limit=0 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["tracks"][0]["id"], 1);

        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/search?q=high&limit=999 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 200);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["tracks"][0]["id"], 25);

        // Upstream Err -> 502 with redacted error (no secret detail leaked)
        let (status, _, body) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/search?q=fail HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 502);
        assert!(!body.contains("secret internal"));

        // Timeout -> 504
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/search?q=hang HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 504);

        // Rate limit enforced on search (5 searches already executed above; burn the rest)
        let mut saw_429 = false;
        for _ in 0..(MAX_CMDS_PER_SEC + 5) {
            let (status, _, _) = send_raw_http(
                addr,
                &format!(
                    "GET /api/v1/search?q=burst HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
            .await;
            if status == 429 {
                saw_429 = true;
                break;
            }
            assert_eq!(status, 200);
        }
        assert!(saw_429, "expected 429 rate limit on /api/v1/search");

        server.shutdown();
        bridge.abort();
    }

    #[tokio::test]
    async fn batch_commands_validates_limit_per_item_results_and_rate_limit() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, mut cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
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

        let post_batch = |body: &str| {
            format!(
                "POST /api/v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };

        // Non-array rejected -> 400
        let (status, _, _) = send_raw_http(addr, &post_batch(r#"{"cmd":"next"}"#)).await;
        assert_eq!(status, 400);

        // >16 commands rejected -> 400
        let too_many = serde_json::to_string(&vec![json!({"cmd": "next"}); 17]).unwrap();
        let (status, _, _) = send_raw_http(addr, &post_batch(&too_many)).await;
        assert_eq!(status, 400);
        assert!(cmd_rx.try_recv().is_err());

        // Empty batch -> 200 with empty results
        let (status, _, body) = send_raw_http(addr, &post_batch("[]")).await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({ "ok": true, "results": [] })
        );

        // Mixed valid + invalid + id handling (4 commands -> consumes 4 rate-limit tokens)
        let long_id = "z".repeat(65);
        let mixed = serde_json::to_string(&json!([
            { "id": "c1", "cmd": "play" },
            { "id": "c2", "cmd": "does_not_exist" },
            { "cmd": "next" },
            { "id": long_id, "cmd": "pause" }
        ]))
        .unwrap();
        let (status, _, body) = send_raw_http(addr, &post_batch(&mixed)).await;
        assert_eq!(status, 200);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["ok"], true);
        let results = parsed["results"].as_array().unwrap();
        assert_eq!(results.len(), 4);
        assert_eq!(results[0], json!({ "id": "c1", "ok": true }));
        assert_eq!(results[1]["id"], "c2");
        assert_eq!(results[1]["ok"], false);
        assert!(results[1]["error"].is_string());
        assert_eq!(results[2], json!({ "ok": true }));
        assert_eq!(results[3]["ok"], false);
        assert!(results[3].get("id").is_none());

        assert_eq!(
            cmd_rx.try_recv().unwrap(),
            ("companion-api".to_string(), ScriptCommand::Play)
        );
        assert_eq!(
            cmd_rx.try_recv().unwrap(),
            ("companion-api".to_string(), ScriptCommand::Next)
        );
        assert!(cmd_rx.try_recv().is_err());

        // Rate limiting per command in batch: 4 tokens used above; 3 batches of 16 = 48 (total 52)
        let batch_16 = serde_json::to_string(&vec![json!({"cmd": "next"}); 16]).unwrap();
        for batch_idx in 0..3 {
            let (status, _, _) = send_raw_http(addr, &post_batch(&batch_16)).await;
            assert_eq!(status, 200, "batch #{batch_idx} should succeed");
        }
        // Only 8 tokens left -> batch of 16 MUST fail with 429
        let (status, _, _) = send_raw_http(addr, &post_batch(&batch_16)).await;
        assert_eq!(status, 429);

        // Batch of 8 fits remaining budget (52 + 8 = 60) -> 200
        let batch_8 = serde_json::to_string(&vec![json!({"cmd": "next"}); 8]).unwrap();
        let (status, _, _) = send_raw_http(addr, &post_batch(&batch_8)).await;
        assert_eq!(status, 200);

        // 1 more command exceeds 60/sec -> 429
        let batch_1 = r#"[{"cmd":"next"}]"#;
        let (status, _, _) = send_raw_http(addr, &post_batch(batch_1)).await;
        assert_eq!(status, 429);

        server.shutdown();
    }

    #[tokio::test]
    async fn websocket_subscribe_filter_audio_levels_opt_in_and_request_ids() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, mut cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(32);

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

        // Consume initial hello frame
        let hello = timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let hello_val: serde_json::Value = serde_json::from_str(hello.to_text().unwrap()).unwrap();
        assert_eq!(hello_val["type"], "hello");

        // 1. Default filter MUST drop `audio_levels` while forwarding other events
        event_tx
            .send(ScriptEvent::AudioLevels {
                levels: ScriptAudioLevels {
                    peak_left: 0.9,
                    ..Default::default()
                },
            })
            .unwrap();
        event_tx
            .send(ScriptEvent::DjSpoke {
                text: "Up next!".to_string(),
                voice: "af_heart".to_string(),
                track_id: Some(101),
            })
            .unwrap();

        let next_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let next_val: serde_json::Value =
            serde_json::from_str(next_msg.to_text().unwrap()).unwrap();
        assert_eq!(next_val["type"], "event");
        assert_eq!(next_val["payload"]["event"], "dj_spoke");

        // 2. Opt in to `audio_levels` only via subscribe frame
        ws.send(Message::text(
            r#"{"type":"subscribe","events":["audio_levels","audio_levels"]}"#,
        ))
        .await
        .unwrap();
        let sub_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let sub_val: serde_json::Value = serde_json::from_str(sub_msg.to_text().unwrap()).unwrap();
        assert_eq!(
            sub_val,
            json!({ "type": "subscribed", "events": ["audio_levels"] })
        );

        // Now `theme_changed` is filtered out, while `audio_levels` arrives!
        event_tx
            .send(ScriptEvent::ThemeChanged {
                theme: "light".to_string(),
            })
            .unwrap();
        event_tx
            .send(ScriptEvent::AudioLevels {
                levels: ScriptAudioLevels {
                    peak_left: 0.55,
                    peak_right: 0.45,
                    ..Default::default()
                },
            })
            .unwrap();

        let ev_msg = timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ev_val: serde_json::Value = serde_json::from_str(ev_msg.to_text().unwrap()).unwrap();
        assert_eq!(ev_val["type"], "event");
        assert_eq!(ev_val["payload"]["event"], "audio_levels");

        // 3. Wildcard `["*"]` forwards everything including `audio_levels`
        ws.send(Message::text(r#"{"type":"subscribe","events":["*"]}"#))
            .await
            .unwrap();
        let sub_all = timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(sub_all.to_text().unwrap()).unwrap(),
            json!({ "type": "subscribed", "events": ["*"] })
        );

        event_tx
            .send(ScriptEvent::ThemeChanged {
                theme: "mocha".to_string(),
            })
            .unwrap();
        event_tx
            .send(ScriptEvent::AudioLevels {
                levels: ScriptAudioLevels::default(),
            })
            .unwrap();

        let e1: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        let e2: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(e1["payload"]["event"], "theme_changed");
        assert_eq!(e2["payload"]["event"], "audio_levels");

        // 4. Command with `id` echoes `id` in ack
        ws.send(Message::text(r#"{"id":"req-1","cmd":"next"}"#))
            .await
            .unwrap();
        let ack_val: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(ack_val, json!({ "type": "ack", "id": "req-1", "ok": true }));
        let (src, cmd) = timeout(Duration::from_secs(2), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(src, "companion-api");
        assert_eq!(cmd, ScriptCommand::Next);

        // 5. Invalid command with `id` echoes `id` in error frame
        ws.send(Message::text(r#"{"id":"req-err","cmd":"bogus"}"#))
            .await
            .unwrap();
        let err_val: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(err_val["type"], "error");
        assert_eq!(err_val["id"], "req-err");
        assert!(err_val["error"].is_string());

        // 6. Oversized `id` (>64 chars) rejected cleanly without echoing id
        let too_long_id = "x".repeat(65);
        ws.send(Message::text(
            serde_json::to_string(&json!({ "id": too_long_id, "cmd": "play" })).unwrap(),
        ))
        .await
        .unwrap();
        let long_err: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(long_err["type"], "error");
        assert!(long_err.get("id").is_none());
        assert!(cmd_rx.try_recv().is_err());

        // 7. Invalid subscribe frame returns error with echoed id; empty subscribe mutes events
        ws.send(Message::text(
            r#"{"id":"sub-bad","type":"subscribe","events":["BAD EVENT!"]}"#,
        ))
        .await
        .unwrap();
        let sub_err: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(sub_err["type"], "error");
        assert_eq!(sub_err["id"], "sub-bad");

        ws.send(Message::text(r#"{"type":"subscribe","events":[]}"#))
            .await
            .unwrap();
        let sub_empty: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(sub_empty, json!({ "type": "subscribed", "events": [] }));

        // Events should now be suppressed; a command ack arrives next without any event ahead of it
        event_tx
            .send(ScriptEvent::ThemeChanged {
                theme: "nord".to_string(),
            })
            .unwrap();
        ws.send(Message::text(r#"{"cmd":"pause"}"#)).await.unwrap();
        let pause_ack: serde_json::Value = serde_json::from_str(
            timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pause_ack, json!({ "type": "ack", "ok": true }));
        let (_, cmd) = timeout(Duration::from_secs(2), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cmd, ScriptCommand::Pause);

        server.shutdown();
    }

    #[tokio::test]
    async fn v21_lookup_now_playing_resolve_and_metadata_endpoints() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);
        let (lookup_tx, mut lookup_rx) = mpsc::channel::<CompanionLookupRequest>(MAX_LOOKUP_QUEUE_CAPACITY);

        tokio::spawn(async move {
            while let Some(req) = lookup_rx.recv().await {
                let res = match req.kind {
                    CompanionLookupKind::TrackById { track_id: 404 } => {
                        Err("track not found".to_string())
                    }
                    CompanionLookupKind::TrackById { track_id } => {
                        Ok(CompanionLookupResult::Track {
                            track: ScriptTrackInfo {
                                id: track_id,
                                title: "Fetched Track".to_string(),
                                artist: "Artist".to_string(),
                                clean_title: "Fetched Track".to_string(),
                                clean_artist: "Artist".to_string(),
                                ..Default::default()
                            },
                        })
                    }
                    CompanionLookupKind::ResolveUrl { .. } => {
                        Ok(CompanionLookupResult::Resolved {
                            resource_type: "track".to_string(),
                            title: "Resolved".to_string(),
                            tracks: vec![],
                        })
                    }
                    CompanionLookupKind::EnrichTrack {
                        track_id,
                        artist,
                        title,
                        ..
                    } => Ok(CompanionLookupResult::Enrichment {
                        enrichment: crate::protocol::ScriptTrackEnrichment {
                            track_id,
                            query_artist: artist,
                            query_title: title,
                            album: Some("Test LP".to_string()),
                            sources: vec!["itunes".to_string()],
                            ..Default::default()
                        },
                    }),
                };
                let _ = req.reply_tx.send(res);
            }
        });

        let extras = CompanionServerExtras {
            lookup_tx: Some(lookup_tx),
            ..Default::default()
        };
        let mut server = CompanionServerHandle::start_with_extras(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            Arc::clone(&state),
            cmd_tx,
            event_tx,
            extras,
        )
        .unwrap();
        let addr = server.bound_addr();
        let auth = format!("Authorization: Bearer {token}\r\n");

        // 1. /api/v1/now-playing
        let req = format!("GET /api/v1/now-playing HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, body) = send_raw_http(addr, &req).await;
        assert_eq!(status, 200);
        assert!(body.contains("\"position_secs\":42.5"));
        assert!(body.contains("Midnight Loop"));

        // 2. /api/v1/tracks/<id> 200, 404, 400
        let req = format!("GET /api/v1/tracks/77 HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, body) = send_raw_http(addr, &req).await;
        assert_eq!(status, 200);
        assert!(body.contains("\"Fetched Track\""));

        let req = format!("GET /api/v1/tracks/404 HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, _) = send_raw_http(addr, &req).await;
        assert_eq!(status, 404);

        let req = format!("GET /api/v1/tracks/abc HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, _) = send_raw_http(addr, &req).await;
        assert_eq!(status, 400);

        // 3. /api/v1/resolve 200 + SSRF rejection 400
        let req = format!(
            "GET /api/v1/resolve?url=https%3A%2F%2Fsoundcloud.com%2Fa%2Fb HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n"
        );
        let (status, _, body) = send_raw_http(addr, &req).await;
        assert_eq!(status, 200);
        assert!(body.contains("\"resource_type\":\"track\""));

        let req = format!(
            "GET /api/v1/resolve?url=http%3A%2F%2F127.0.0.1%3A8080%2Fsecret HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n"
        );
        let (status, _, _) = send_raw_http(addr, &req).await;
        assert_eq!(status, 400);

        // 4. /api/v1/metadata 200 + 400 missing title
        let req = format!(
            "GET /api/v1/metadata?artist=Nova&title=Drive&lyrics=0 HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n"
        );
        let (status, _, body) = send_raw_http(addr, &req).await;
        assert_eq!(status, 200);
        assert!(body.contains("\"Test LP\""));

        let req = format!("GET /api/v1/metadata?artist=Nova HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, _) = send_raw_http(addr, &req).await;
        assert_eq!(status, 400);

        // 5. /api/v1/metadata/current 200 + 404 when idle
        let req = format!("GET /api/v1/metadata/current HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, body) = send_raw_http(addr, &req).await;
        assert_eq!(status, 200);
        assert!(body.contains("\"Test LP\""));

        state.write().unwrap().current_track = None;
        let req = format!("GET /api/v1/metadata/current HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n");
        let (status, _, _) = send_raw_http(addr, &req).await;
        assert_eq!(status, 404);

        server.shutdown();
    }

    #[tokio::test]
    async fn ws_heartbeat_reaps_dead_half_open_clients_and_reclaims_permits() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
        let (event_tx, _event_rx) = broadcast::channel(16);

        let mut server = CompanionServerHandle::start_internal(
            &tokio::runtime::Handle::current(),
            0,
            token.clone(),
            state,
            cmd_tx,
            event_tx,
            CompanionServerExtras::default(),
            SEARCH_TIMEOUT,
            Duration::from_millis(60),
            Duration::from_millis(180),
        )
        .expect("start server with fast heartbeat");
        let addr = server.bound_addr();
        let port = addr.port();

        // Fill all MAX_CONNECTIONS (32) slots with silent WebSocket clients that never send Pong.
        let mut dead_sockets = Vec::with_capacity(MAX_CONNECTIONS);
        for _ in 0..MAX_CONNECTIONS {
            let mut stream = TcpStream::connect(addr).await.expect("connect dead ws");
            let req = format!(
                "GET /api/v1/ws?token={token} HTTP/1.1\r\n\
                 Host: 127.0.0.1:{port}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).await.expect("write upgrade");
            dead_sockets.push(stream);
        }

        // Wait past ping_interval (60ms) + pong_timeout (180ms) + scheduling slack.
        tokio::time::sleep(Duration::from_millis(450)).await;

        let health_req = format!(
            "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        let (status, _, body) = send_raw_http(addr, &health_req).await;
        assert_eq!(status, 200, "expected dead WS permits to be reclaimed, body={body}");
        assert!(body.contains("\"ok\":true"));

        drop(dead_sockets);
        server.shutdown();
    }

    #[tokio::test]
    async fn origin_null_rejected_401_omits_acao_and_auth_failures_rate_limit() {
        let token = generate_api_token();
        let state = Arc::new(RwLock::new(sample_state()));
        let (cmd_tx, _cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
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

        // Origin: null must be rejected with 403 on HTTP and WS routes.
        let (status, head, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);
        assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"));

        let (ws_status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/ws?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(ws_status, 403);

        // 401 with valid local Origin must omit Access-Control-Allow-Origin.
        let (status, head, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://localhost:3000\r\nAuthorization: Bearer wrong-token\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 401);
        assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"));

        // First 20 failed auth attempts return 401 (1 already sent above); 21st triggers 429.
        for i in 1..MAX_AUTH_FAILURES_PER_WINDOW {
            let (status, head, _) = send_raw_http(
                addr,
                &format!(
                    "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://localhost:3000\r\nAuthorization: Bearer wrong-token-{i}\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 401, "attempt {i} should be 401");
            assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"));
        }

        let (status, head, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://localhost:3000\r\nAuthorization: Bearer wrong-token-final\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 429, "repeated failed auth must be rate-limited");
        assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"));

        // During lockout backoff, even a valid token must be rejected with 429.
        let (status, _, _) = send_raw_http(
            addr,
            &format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 429, "auth lockout should block probes during backoff");

        server.shutdown();
    }
}
