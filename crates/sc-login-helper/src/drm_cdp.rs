use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::{
    DRM_BLOCKED_TRACKER_PATTERNS, DRM_BRIDGE_SCRIPT, DrmCmd, emit_drm_stdout,
    load_session_cookie_pairs, page_ready_matches_active_url, trim_own_process_tree_working_set,
    validate_drm_url,
};

const CDP_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const CDP_CMD_QUEUE_CAPACITY: usize = 32;
const CDP_HEALTH_INTERVAL: Duration = Duration::from_secs(2);
const CDP_GRACEFUL_EXIT_WAIT: Duration = Duration::from_millis(400);
const MAX_CDP_STDERR_LINE_BYTES: u64 = 16 * 1024;
const MAX_PENDING_SET_COOKIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DrmBackendSelection {
    WebView,
    Cdp {
        chrome_path: PathBuf,
        browser_label: &'static str,
        forced: bool,
    },
}

pub(crate) fn select_backend_for(
    os: &str,
    env_override: Option<&str>,
    found_browser: Option<(PathBuf, &'static str)>,
) -> DrmBackendSelection {
    let mode = env_override
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if mode == "webview" {
        return DrmBackendSelection::WebView;
    }

    match os {
        "windows" => {
            if mode == "cdp"
                && let Some((chrome_path, browser_label)) = found_browser
            {
                return DrmBackendSelection::Cdp {
                    chrome_path,
                    browser_label,
                    forced: true,
                };
            }
            DrmBackendSelection::WebView
        }
        "macos" | "linux" => {
            if let Some((chrome_path, browser_label)) = found_browser {
                return DrmBackendSelection::Cdp {
                    chrome_path,
                    browser_label,
                    forced: mode == "cdp",
                };
            }
            DrmBackendSelection::WebView
        }
        _ => DrmBackendSelection::WebView,
    }
}

pub(crate) fn resolve_drm_backend() -> DrmBackendSelection {
    let env_override = std::env::var("SC_DRM_BACKEND").ok();
    let found = find_chromium_binary();
    select_backend_for(std::env::consts::OS, env_override.as_deref(), found)
}

pub(crate) fn find_chromium_binary() -> Option<(PathBuf, &'static str)> {
    if let Some(custom) = std::env::var_os("SC_DRM_CHROME_PATH").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return Some((path, "custom"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut bases = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            bases.push(PathBuf::from(home).join("Applications"));
        }
        let candidates: &[(&str, &str)] = &[
            ("Google Chrome.app/Contents/MacOS/Google Chrome", "chrome"),
            ("Brave Browser.app/Contents/MacOS/Brave Browser", "brave"),
            ("Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "edge"),
            ("Vivaldi.app/Contents/MacOS/Vivaldi", "vivaldi"),
            (
                "Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
                "chrome-canary",
            ),
            ("Chromium.app/Contents/MacOS/Chromium", "chromium"),
        ];
        for base in bases {
            for &(rel, label) in candidates {
                let path = base.join(rel);
                if path.is_file() {
                    return Some((path, label));
                }
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    {
        let specs: &[(&[&str], &[&str], &str)] = &[
            (
                &["google-chrome-stable", "google-chrome"],
                &["/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome"],
                "chrome",
            ),
            (
                &["brave-browser-stable", "brave-browser"],
                &["/opt/brave.com/brave/brave", "/usr/bin/brave-browser-stable", "/usr/bin/brave-browser"],
                "brave",
            ),
            (
                &["microsoft-edge-stable", "microsoft-edge"],
                &["/opt/microsoft/msedge/msedge", "/usr/bin/microsoft-edge-stable", "/usr/bin/microsoft-edge"],
                "edge",
            ),
            (
                &["vivaldi-stable", "vivaldi"],
                &["/opt/vivaldi/vivaldi", "/usr/bin/vivaldi-stable", "/usr/bin/vivaldi"],
                "vivaldi",
            ),
            (
                &["chromium", "chromium-browser"],
                &["/usr/bin/chromium", "/usr/bin/chromium-browser", "/snap/bin/chromium"],
                "chromium",
            ),
        ];
        let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        for &(names, fallbacks, label) in specs {
            for dir in &path_dirs {
                for &name in names {
                    let candidate = dir.join(name);
                    if candidate.is_file() {
                        return Some((candidate, label));
                    }
                }
            }
            for &fb in fallbacks {
                let candidate = PathBuf::from(fb);
                if candidate.is_file() {
                    return Some((candidate, label));
                }
            }
        }
        None
    }

    #[cfg(windows)]
    {
        let mut roots = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Some(val) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                roots.push(PathBuf::from(val));
            }
        }
        let candidates: &[(&str, &str)] = &[
            (r"Google\Chrome\Application\chrome.exe", "chrome"),
            (r"BraveSoftware\Brave-Browser\Application\brave.exe", "brave"),
            (r"Microsoft\Edge\Application\msedge.exe", "edge"),
            (r"Vivaldi\Application\vivaldi.exe", "vivaldi"),
        ];
        for root in roots {
            for &(rel, label) in candidates {
                let path = root.join(rel);
                if path.is_file() {
                    return Some((path, label));
                }
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

pub(crate) fn build_chromium_args(user_data_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_string(),
        format!("--user-data-dir={}", user_data_dir.display()),
        "--remote-debugging-port=0".to_string(),
        "--remote-debugging-address=127.0.0.1".to_string(),
        "--autoplay-policy=no-user-gesture-required".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-default-apps".to_string(),
        "--disable-extensions".to_string(),
        "--disable-sync".to_string(),
        "--disable-translate".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-breakpad".to_string(),
        "--disable-crash-reporter".to_string(),
        "--disable-site-isolation-trials".to_string(),
        "--renderer-process-limit=1".to_string(),
        "--js-flags=--max-old-space-size=64".to_string(),
        "--blink-settings=imagesEnabled=false".to_string(),
        "--disable-gpu".to_string(),
        "--disable-gpu-compositing".to_string(),
        "--disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints,InterestFeedContentSuggestions,AutofillServerCommunication,CalculateNativeWinOcclusion,AudioServiceOutOfProcess".to_string(),
    ];
    #[cfg(target_os = "macos")]
    args.push("--use-mock-keychain".to_string());
    #[cfg(target_os = "linux")]
    args.push("--password-store=basic".to_string());
    args.push("about:blank".to_string());
    args
}

pub(crate) fn parse_devtools_ws_url(line: &str) -> Option<(Url, u16)> {
    let marker = "DevTools listening on ";
    let idx = line.find(marker)?;
    let token = line[idx + marker.len()..].split_whitespace().next()?;
    let url = Url::parse(token).ok()?;
    if url.scheme() != "ws" {
        return None;
    }
    if url.host_str() != Some("127.0.0.1") {
        return None;
    }
    let port = url.port().filter(|&p| p > 0)?;
    Some((url, port))
}

fn is_host_prefix_cookie(name: &str) -> bool {
    name.as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"__host-"))
}

pub(crate) fn build_cdp_cookie_param(name: &str, value: &str) -> Value {
    if is_host_prefix_cookie(name) {
        json!({
            "name": name,
            "value": value,
            "url": "https://soundcloud.com/",
            "path": "/",
            "secure": true,
        })
    } else {
        json!({
            "name": name,
            "value": value,
            "domain": ".soundcloud.com",
            "path": "/",
            "secure": true,
        })
    }
}

#[cfg(test)]
pub(crate) fn build_cdp_cookies_payload(pairs: &[(String, String)]) -> Value {
    let cookies: Vec<Value> = pairs
        .iter()
        .map(|(name, value)| build_cdp_cookie_param(name, value))
        .collect();
    json!({ "cookies": cookies })
}

#[cfg(windows)]
fn attach_child_to_kill_job(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    static KILL_JOB: OnceLock<Option<usize>> = OnceLock::new();
    let Some(job_raw) = *KILL_JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else {
            return None;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .is_err()
        {
            let _ = windows::Win32::Foundation::CloseHandle(job);
            return None;
        }
        Some(job.0 as usize)
    }) else {
        return;
    };
    unsafe {
        let job = HANDLE(job_raw as *mut _);
        let proc_handle = HANDLE(child.as_raw_handle());
        let _ = AssignProcessToJobObject(job, proc_handle);
    }
}

#[cfg(not(windows))]
fn attach_child_to_kill_job(_child: &Child) {}

#[cfg(target_os = "linux")]
fn configure_child_deathsig(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent_pid = unsafe { libc::getpid() };
    // Safety: pre_exec only invokes async-signal-safe syscalls (prctl, getppid, raise).
    // Invoked on the main thread before Tokio current-thread runtime runs.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as std::ffi::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                libc::raise(libc::SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_child_deathsig(_cmd: &mut Command) {}

#[cfg(unix)]
fn signal_process_group(pid: u32, sig: std::ffi::c_int) {
    unsafe extern "C" {
        fn killpg(pgrp: i32, sig: std::ffi::c_int) -> std::ffi::c_int;
    }
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            let _ = killpg(pid as i32, sig);
        }
    }
}

#[cfg(target_os = "macos")]
fn spawn_parent_exit_watcher(cmd_tx: mpsc::Sender<DrmCmd>, stop: Arc<AtomicBool>) {
    unsafe extern "C" {
        fn getppid() -> i32;
    }
    let initial_ppid = unsafe { getppid() };
    let _ = std::thread::Builder::new()
        .name("sc-drm-parent-watch".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(500));
                if stop.load(Ordering::Acquire) || cmd_tx.is_closed() {
                    break;
                }
                let ppid = unsafe { getppid() };
                if ppid != initial_ppid || ppid <= 1 {
                    match cmd_tx.try_send(DrmCmd::Quit) {
                        Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => break,
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            eprintln!("Warning: DRM CDP command queue full while forwarding parent-exit Quit; retrying");
                        }
                    }
                }
            }
        });
}

fn read_stderr_line_capped<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> Option<String> {
    buf.clear();
    loop {
        match reader.by_ref().take(MAX_CDP_STDERR_LINE_BYTES).read_until(b'\n', buf) {
            Ok(0) => return None,
            Ok(_) => return Some(String::from_utf8_lossy(buf).into_owned()),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

fn is_fatal_cdp_error(code: i64, message: &str) -> bool {
    if code == -32001 {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("session with given id not found")
        || lower.contains("target closed")
        || lower.contains("target crashed")
        || lower.contains("session closed")
        || lower.contains("inspected target navigated or closed")
        || lower.contains("detached")
        || lower.contains("browser has been closed")
}

fn remove_dir_with_retries(path: &Path) {
    for attempt in 0..10 {
        if !path.exists() || std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

struct ChromiumChildGuard {
    child: Option<Child>,
    user_data_dir: PathBuf,
    owns_user_data_dir: bool,
}

impl ChromiumChildGuard {
    fn wait_graceful_or_kill(&mut self, wait_dur: Duration) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            let deadline = Instant::now() + wait_dur;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    _ => {
                        #[cfg(unix)]
                        {
                            const SIGTERM: std::ffi::c_int = 15;
                            const SIGKILL: std::ffi::c_int = 9;
                            signal_process_group(pid, SIGTERM);
                            let term_deadline = Instant::now() + Duration::from_millis(150);
                            while Instant::now() < term_deadline {
                                if matches!(child.try_wait(), Ok(Some(_))) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(15));
                            }
                            signal_process_group(pid, SIGKILL);
                        }
                        #[cfg(not(unix))]
                        let _ = pid;
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                }
            }
        }
    }
}

impl Drop for ChromiumChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                #[cfg(unix)]
                {
                    const SIGKILL: std::ffi::c_int = 9;
                    signal_process_group(child.id(), SIGKILL);
                }
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        if self.owns_user_data_dir {
            remove_dir_with_retries(&self.user_data_dir);
        }
    }
}

#[derive(Default)]
struct CdpPlaybackState {
    active_gen: u64,
    active_url: String,
    active_is_cue: bool,
    active_expected_duration_ms: Option<u64>,
    cued_gen: u64,
    desired_volume: f32,
    desired_muted: bool,
}

struct CdpClient {
    ws: WebSocketStream<TcpStream>,
    next_id: u64,
}

impl CdpClient {
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    async fn send_call(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let id = self.alloc_id();
        let mut msg = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            msg["sessionId"] = json!(sid);
        }
        let text = serde_json::to_string(&msg)?;
        timeout(CDP_STARTUP_TIMEOUT, self.ws.send(Message::text(text)))
            .await
            .context("CDP send timed out")?
            .context("CDP send failed")?;

        let deadline = tokio::time::Instant::now() + CDP_STARTUP_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                bail!("CDP response timeout for {method}");
            }
            let incoming = timeout(remaining, self.ws.next())
                .await
                .with_context(|| format!("CDP response timeout for {method}"))?;
            match incoming {
                Some(Ok(Message::Text(raw))) => {
                    let Ok(val) = serde_json::from_str::<Value>(raw.as_str()) else {
                        continue;
                    };
                    if val.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = val.get("error") {
                            bail!("CDP error in {method}: {err}");
                        }
                        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Some(Ok(Message::Ping(data))) => {
                    let _ = timeout(
                        Duration::from_secs(2),
                        self.ws.send(Message::Pong(data)),
                    )
                    .await;
                }
                Some(Ok(Message::Close(_))) => {
                    bail!("CDP WebSocket closed while waiting for {method}");
                }
                Some(Err(err)) => {
                    return Err(err).context("CDP WebSocket read error");
                }
                None => bail!("CDP WebSocket stream ended during {method}"),
                _ => {}
            }
        }
    }

    async fn send_notify(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<u64> {
        let id = self.alloc_id();
        let mut msg = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            msg["sessionId"] = json!(sid);
        }
        let text = serde_json::to_string(&msg)?;
        timeout(Duration::from_secs(5), self.ws.send(Message::text(text)))
            .await
            .context("CDP notify send timed out")?
            .context("CDP notify send failed")?;
        Ok(id)
    }

    async fn eval_js(&mut self, session_id: &str, expression: &str) -> Result<()> {
        let _ = self
            .send_notify(
                Some(session_id),
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "awaitPromise": false,
                    "returnByValue": false,
                }),
            )
            .await?;
        Ok(())
    }

    async fn navigate(&mut self, session_id: &str, url: &str) -> Result<()> {
        let _ = self
            .send_notify(Some(session_id), "Page.navigate", json!({ "url": url }))
            .await?;
        Ok(())
    }
}

enum StartupOutcome {
    Quit,
    Ready {
        client: CdpClient,
        session_id: String,
        target_id: String,
    },
}

fn spawn_stdin_watcher(cmd_tx: mpsc::Sender<DrmCmd>) {
    let _ = std::thread::Builder::new()
        .name("sc-drm-cdp-stdin".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else {
                    break;
                };
                let trimmed = line.trim().trim_start_matches('\u{feff}');
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<DrmCmd>(trimmed) {
                    Ok(cmd) => {
                        let is_quit = matches!(cmd, DrmCmd::Quit);
                        if cmd_tx.blocking_send(cmd).is_err() {
                            break;
                        }
                        if is_quit {
                            return;
                        }
                    }
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[drm-cdp] invalid cmd json: {err}");
                        #[cfg(not(debug_assertions))]
                        let _ = err;
                    }
                }
            }
            let _ = cmd_tx.blocking_send(DrmCmd::Quit);
        });
}

async fn wait_for_startup_quit(
    cmd_rx: &mut mpsc::Receiver<DrmCmd>,
    pending_cmds: &mut VecDeque<DrmCmd>,
) {
    loop {
        match cmd_rx.recv().await {
            None | Some(DrmCmd::Quit) => return,
            Some(cmd) => {
                if pending_cmds.len() < CDP_CMD_QUEUE_CAPACITY {
                    pending_cmds.push_back(cmd);
                }
            }
        }
    }
}

pub(crate) fn try_run_drm_player_cdp(
    user_data_dir: &Path,
    owns_user_data_dir: bool,
    chrome_path: &Path,
    browser_label: &'static str,
    forced_cdp: bool,
) -> Result<()> {
    // Spawn stdin EOF/Quit watcher BEFORE CDP startup so shutdown aborts startup cleanly.
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<DrmCmd>(CDP_CMD_QUEUE_CAPACITY);
    #[cfg(target_os = "macos")]
    let parent_watch_stop = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "macos")]
    spawn_parent_exit_watcher(cmd_tx.clone(), Arc::clone(&parent_watch_stop));
    spawn_stdin_watcher(cmd_tx);

    let mut pending_cmds = VecDeque::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, DrmCmd::Quit) {
            #[cfg(target_os = "macos")]
            parent_watch_stop.store(true, Ordering::Release);
            if owns_user_data_dir {
                remove_dir_with_retries(user_data_dir);
            }
            return Ok(());
        }
        if pending_cmds.len() < CDP_CMD_QUEUE_CAPACITY {
            pending_cmds.push_back(cmd);
        }
    }

    let mut cmd = Command::new(chrome_path);
    cmd.args(build_chromium_args(user_data_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    configure_child_deathsig(&mut cmd);

    let mut child = match cmd
        .spawn()
        .with_context(|| format!("failed to launch Chromium binary {}", chrome_path.display()))
    {
        Ok(c) => c,
        Err(err) => {
            #[cfg(target_os = "macos")]
            parent_watch_stop.store(true, Ordering::Release);
            if owns_user_data_dir {
                remove_dir_with_retries(user_data_dir);
            }
            return Err(err);
        }
    };
    attach_child_to_kill_job(&child);

    let stderr = child.stderr.take();
    let mut guard = ChromiumChildGuard {
        child: Some(child),
        user_data_dir: user_data_dir.to_path_buf(),
        owns_user_data_dir,
    };

    let (ws_tx, ws_rx) = oneshot::channel::<Result<(Url, u16)>>();
    if let Some(err_pipe) = stderr {
        let _ = std::thread::Builder::new()
            .name("sc-drm-cdp-stderr".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(err_pipe);
                let mut buf = Vec::with_capacity(512);
                let mut sender = Some(ws_tx);
                while let Some(line) = read_stderr_line_capped(&mut reader, &mut buf) {
                    if let Some(parsed) = parse_devtools_ws_url(&line)
                        && let Some(tx) = sender.take()
                    {
                        let _ = tx.send(Ok(parsed));
                    }
                    #[cfg(debug_assertions)]
                    {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            eprintln!("[drm-cdp-stderr] {trimmed}");
                        }
                    }
                }
                if let Some(tx) = sender.take() {
                    let _ = tx.send(Err(anyhow::anyhow!(
                        "Chromium exited before reporting DevTools WebSocket URL"
                    )));
                }
            });
    } else {
        let _ = ws_tx.send(Err(anyhow::anyhow!("Chromium stderr pipe unavailable")));
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to build Tokio runtime for CDP DRM controller")?;

    let outcome: Result<Result<()>> = rt.block_on(async {
        let startup_res: Result<StartupOutcome> = async {
            let startup_fut = async {
                let (ws_url, port) = timeout(CDP_STARTUP_TIMEOUT, ws_rx)
                    .await
                    .context("timed out waiting for Chromium DevTools endpoint")?
                    .context("Chromium DevTools channel dropped")??;

                let tcp = timeout(
                    CDP_STARTUP_TIMEOUT,
                    TcpStream::connect((Ipv4Addr::LOCALHOST, port)),
                )
                .await
                .context("timed out connecting to Chromium CDP port")?
                .context("failed to connect to Chromium CDP port")?;
                let _ = tcp.set_nodelay(true);

                let (ws_stream, _) = timeout(
                    CDP_STARTUP_TIMEOUT,
                    tokio_tungstenite::client_async(ws_url.as_str(), tcp),
                )
                .await
                .context("CDP WebSocket handshake timed out")?
                .context("CDP WebSocket handshake failed")?;

                let mut client = CdpClient {
                    ws: ws_stream,
                    next_id: 1,
                };

                client
                    .send_call(
                        None,
                        "Target.setDiscoverTargets",
                        json!({ "discover": true }),
                    )
                    .await?;

                let targets = client
                    .send_call(None, "Target.getTargets", json!({}))
                    .await?;
                let existing_page = targets
                    .get("targetInfos")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|t| {
                            t.get("type").and_then(Value::as_str) == Some("page")
                                && t.get("targetId").and_then(Value::as_str).is_some()
                        })
                    })
                    .and_then(|t| t.get("targetId").and_then(Value::as_str))
                    .map(ToOwned::to_owned);

                let target_id = if let Some(id) = existing_page {
                    id
                } else {
                    let created = client
                        .send_call(
                            None,
                            "Target.createTarget",
                            json!({ "url": "about:blank" }),
                        )
                        .await?;
                    created
                        .get("targetId")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .context("Target.createTarget did not return targetId")?
                };

                let attached = client
                    .send_call(
                        None,
                        "Target.attachToTarget",
                        json!({ "targetId": target_id, "flatten": true }),
                    )
                    .await?;
                let session_id = attached
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .context("Target.attachToTarget did not return sessionId")?;

                client
                    .send_call(Some(&session_id), "Inspector.enable", json!({}))
                    .await?;
                client
                    .send_call(Some(&session_id), "Page.enable", json!({}))
                    .await?;
                client
                    .send_call(Some(&session_id), "Runtime.enable", json!({}))
                    .await?;
                client
                    .send_call(Some(&session_id), "Network.enable", json!({}))
                    .await?;
                client
                    .send_call(
                        Some(&session_id),
                        "Network.setBlockedURLs",
                        json!({ "urls": DRM_BLOCKED_TRACKER_PATTERNS }),
                    )
                    .await?;
                client
                    .send_call(
                        Some(&session_id),
                        "Runtime.addBinding",
                        json!({ "name": "__scDrmPostIpc" }),
                    )
                    .await?;
                client
                    .send_call(
                        Some(&session_id),
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": DRM_BRIDGE_SCRIPT }),
                    )
                    .await?;

                let cookie_pairs = load_session_cookie_pairs();
                for (name, value) in &cookie_pairs {
                    let param = build_cdp_cookie_param(name, value);
                    match client
                        .send_call(Some(&session_id), "Network.setCookie", param)
                        .await
                    {
                        Ok(val) => {
                            if val.get("success").and_then(Value::as_bool) == Some(false) {
                                eprintln!(
                                    "Warning: CDP Network.setCookie rejected cookie '{name}'"
                                );
                            }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            if msg.contains("CDP error in Network.setCookie") {
                                eprintln!(
                                    "Warning: CDP Network.setCookie failed for cookie '{name}': {msg}"
                                );
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }

                client
                    .send_call(
                        Some(&session_id),
                        "Page.navigate",
                        json!({ "url": "about:blank" }),
                    )
                    .await?;

                Ok(StartupOutcome::Ready {
                    client,
                    session_id,
                    target_id,
                })
            };

            tokio::select! {
                _ = wait_for_startup_quit(&mut cmd_rx, &mut pending_cmds) => {
                    Ok(StartupOutcome::Quit)
                }
                res = startup_fut => res,
            }
        }
        .await;

        let StartupOutcome::Ready {
            mut client,
            session_id,
            target_id,
        } = startup_res?
        else {
            return Ok(Ok(()));
        };

        // Emit ready only after CDP initialization completely succeeded.
        emit_drm_stdout(&json!({
            "type": "ready",
            "backend": "cdp",
            "browser": browser_label,
        }));

        let run_res = run_cdp_event_loop(
            &mut client,
            &session_id,
            &target_id,
            &mut guard,
            &mut cmd_rx,
            pending_cmds,
        )
        .await;
        Ok::<Result<()>, anyhow::Error>(run_res)
    });

    #[cfg(target_os = "macos")]
    parent_watch_stop.store(true, Ordering::Release);

    match outcome {
        Ok(post_ready_res) => post_ready_res,
        Err(startup_err) => {
            drop(guard);
            if forced_cdp {
                Err(startup_err)
            } else {
                Err(anyhow::anyhow!("CDP_STARTUP_FAILED: {startup_err:#}"))
            }
        }
    }
}

async fn run_cdp_event_loop(
    client: &mut CdpClient,
    session_id: &str,
    target_id: &str,
    guard: &mut ChromiumChildGuard,
    cmd_rx: &mut mpsc::Receiver<DrmCmd>,
    mut pending_cmds: VecDeque<DrmCmd>,
) -> Result<()> {
    let mut state = CdpPlaybackState::default();
    let mut pending_set_cookies: HashMap<u64, String> = HashMap::new();
    let mut health_tick = tokio::time::interval(CDP_HEALTH_INTERVAL);
    health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let next_cmd = if let Some(cmd) = pending_cmds.pop_front() {
            Some(cmd)
        } else {
            tokio::select! {
                maybe_cmd = cmd_rx.recv() => Some(maybe_cmd.unwrap_or(DrmCmd::Quit)),
                incoming = client.ws.next() => {
                    match incoming {
                        Some(Ok(Message::Text(raw))) => {
                            let Ok(msg) = serde_json::from_str::<Value>(raw.as_str()) else {
                                continue;
                            };
                            if let Some(err_obj) = msg.get("error") {
                                let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(0);
                                let message = err_obj.get("message").and_then(Value::as_str).unwrap_or("");
                                let resp_id = msg.get("id").and_then(Value::as_u64);
                                if is_fatal_cdp_error(code, message) {
                                    emit_drm_stdout(&json!({
                                        "type": "error",
                                        "gen": state.active_gen,
                                        "message": format!("CDP session error ({code}): {message}"),
                                    }));
                                    bail!("Fatal CDP session error ({code}): {message}");
                                }
                                if let Some(cookie_name) = resp_id.and_then(|id| pending_set_cookies.remove(&id)) {
                                    eprintln!("Warning: CDP Network.setCookie failed for cookie '{cookie_name}': {err_obj}");
                                    continue;
                                }
                                eprintln!("Warning: CDP error response ({code}): {message}");
                                continue;
                            }
                            if let Some(resp_id) = msg.get("id").and_then(Value::as_u64) {
                                if let Some(cookie_name) = pending_set_cookies.remove(&resp_id)
                                    && msg
                                        .get("result")
                                        .and_then(|r| r.get("success"))
                                        .and_then(Value::as_bool)
                                        == Some(false)
                                {
                                    eprintln!("Warning: CDP Network.setCookie rejected cookie '{cookie_name}'");
                                }
                                continue;
                            }
                            let Some(method) = msg.get("method").and_then(Value::as_str) else {
                                continue;
                            };
                            let params = msg.get("params").unwrap_or(&Value::Null);
                            match method {
                                "Runtime.bindingCalled" => {
                                    if params.get("name").and_then(Value::as_str) != Some("__scDrmPostIpc") {
                                        continue;
                                    }
                                    let Some(payload) = params.get("payload").and_then(Value::as_str) else {
                                        continue;
                                    };
                                    let Ok(val) = serde_json::from_str::<Value>(payload) else {
                                        continue;
                                    };
                                    match val.get("type").and_then(Value::as_str) {
                                        Some("page_ready") => {
                                            let href = val.get("href").and_then(Value::as_str).unwrap_or("");
                                            #[cfg(debug_assertions)]
                                            eprintln!("[drm-cdp] page_ready href={href}");
                                            if state.active_gen > 0
                                                && page_ready_matches_active_url(href, &state.active_url)
                                            {
                                                let exp_ms = state.active_expected_duration_ms.unwrap_or(0);
                                                let js = format!(
                                                    "window.__scDrmBridge && window.__scDrmBridge.configure({}, {:.4}, {}, true, {}, {exp_ms});",
                                                    state.active_gen,
                                                    state.desired_volume,
                                                    state.desired_muted,
                                                    state.active_is_cue
                                                );
                                                let _ = client.eval_js(session_id, &js).await;
                                            }
                                        }
                                        Some("blank_ready") => {}
                                        Some("trim_ram") => {
                                            trim_own_process_tree_working_set();
                                        }
                                        Some("cued") => {
                                            if let Some(gen_val) = val.get("gen").and_then(Value::as_u64) {
                                                state.cued_gen = gen_val;
                                            }
                                            emit_drm_stdout(&val);
                                            trim_own_process_tree_working_set();
                                        }
                                        Some("debug") => {
                                            #[cfg(debug_assertions)]
                                            eprintln!(
                                                "[drm-cdp] {}",
                                                val.get("msg").and_then(Value::as_str).unwrap_or("")
                                            );
                                        }
                                        Some("state") | Some("ended") | Some("fade_out_done") | Some("error") => {
                                            emit_drm_stdout(&val);
                                        }
                                        _ => {}
                                    }
                                }
                                "Inspector.targetCrashed" => {
                                    emit_drm_stdout(&json!({
                                        "type": "error",
                                        "gen": state.active_gen,
                                        "message": "DRM browser tab crashed",
                                    }));
                                    bail!("DRM browser tab crashed");
                                }
                                "Target.targetCrashed" => {
                                    if params
                                        .get("targetId")
                                        .and_then(Value::as_str)
                                        .is_none_or(|id| id == target_id)
                                    {
                                        emit_drm_stdout(&json!({
                                            "type": "error",
                                            "gen": state.active_gen,
                                            "message": "DRM browser tab crashed",
                                        }));
                                        bail!("DRM browser tab crashed");
                                    }
                                }
                                "Target.detachedFromTarget" => {
                                    if params.get("sessionId").and_then(Value::as_str) == Some(session_id)
                                        || params.get("targetId").and_then(Value::as_str) == Some(target_id)
                                    {
                                        emit_drm_stdout(&json!({
                                            "type": "error",
                                            "gen": state.active_gen,
                                            "message": "DRM browser target detached",
                                        }));
                                        bail!("DRM browser target detached");
                                    }
                                }
                                "Target.targetDestroyed" => {
                                    if params.get("targetId").and_then(Value::as_str) == Some(target_id) {
                                        emit_drm_stdout(&json!({
                                            "type": "error",
                                            "gen": state.active_gen,
                                            "message": "DRM browser target destroyed",
                                        }));
                                        bail!("DRM browser target destroyed");
                                    }
                                }
                                _ => {}
                            }
                        }
                        Some(Ok(Message::Ping(data))) => {
                            let _ = timeout(
                                Duration::from_secs(2),
                                client.ws.send(Message::Pong(data)),
                            )
                            .await;
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            bail!("Chromium CDP connection closed unexpectedly");
                        }
                        Some(Err(err)) => {
                            return Err(err).context("Chromium CDP WebSocket read error");
                        }
                        _ => {}
                    }
                    None
                }
                _ = health_tick.tick() => {
                    if let Some(child) = guard.child.as_mut() {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                emit_drm_stdout(&json!({
                                    "type": "error",
                                    "gen": state.active_gen,
                                    "message": format!("DRM browser exited unexpectedly ({status})"),
                                }));
                                bail!("Chromium exited unexpectedly ({status})");
                            }
                            Ok(None) => {}
                            Err(err) => {
                                bail!("failed checking Chromium process status: {err}");
                            }
                        }
                    }
                    None
                }
            }
        };

        let Some(cmd) = next_cmd else {
            continue;
        };
        match cmd {
                    DrmCmd::Load {
                        url,
                        playback_gen,
                        volume,
                        muted,
                        expected_duration_ms,
                    } => {
                        let validated = match validate_drm_url(&url) {
                            Ok(u) => u,
                            Err(err) => {
                                emit_drm_stdout(&json!({
                                    "type": "error",
                                    "gen": playback_gen,
                                    "message": err.to_string(),
                                }));
                                continue;
                            }
                        };
                        state.cued_gen = 0;
                        state.active_gen = playback_gen;
                        state.active_is_cue = false;
                        state.active_expected_duration_ms = expected_duration_ms;
                        state.desired_volume = volume.clamp(0.0, 1.0);
                        state.desired_muted = muted;
                        let target = validated.as_str().to_string();
                        state.active_url = target.clone();
                        let _ = client.eval_js(
                            session_id,
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        ).await;
                        #[cfg(debug_assertions)]
                        eprintln!("[drm-cdp] load_url={target}");
                        if let Err(err) = client.navigate(session_id, &target).await {
                            emit_drm_stdout(&json!({
                                "type": "error",
                                "gen": playback_gen,
                                "message": format!("CDP navigate failed: {err}"),
                            }));
                        }
                    }
                    DrmCmd::Cue {
                        url,
                        playback_gen,
                        expected_duration_ms,
                    } => {
                        let validated = match validate_drm_url(&url) {
                            Ok(u) => u,
                            Err(err) => {
                                emit_drm_stdout(&json!({
                                    "type": "error",
                                    "gen": playback_gen,
                                    "message": err.to_string(),
                                }));
                                continue;
                            }
                        };
                        let target = validated.as_str().to_string();
                        let already_cued = state.active_is_cue
                            && state.active_url == target
                            && state.active_gen > 0
                            && state.cued_gen == state.active_gen;
                        state.active_gen = playback_gen;
                        state.active_is_cue = true;
                        state.active_expected_duration_ms = expected_duration_ms;
                        if already_cued {
                            state.cued_gen = playback_gen;
                            let exp_ms = state.active_expected_duration_ms.unwrap_or(0);
                            let js = format!(
                                "window.__scDrmBridge && window.__scDrmBridge.configure({playback_gen}, 0.0, true, true, true, {exp_ms});"
                            );
                            let _ = client.eval_js(session_id, &js).await;
                        } else {
                            state.cued_gen = 0;
                            state.active_url = target.clone();
                            let _ = client.eval_js(
                                session_id,
                                "window.__scDrmBridge && window.__scDrmBridge.stop();",
                            ).await;
                            if let Err(err) = client.navigate(session_id, &target).await {
                                emit_drm_stdout(&json!({
                                    "type": "error",
                                    "gen": playback_gen,
                                    "message": format!("CDP cue navigate failed: {err}"),
                                }));
                            }
                        }
                    }
                    DrmCmd::PlayFromCue {
                        playback_gen,
                        volume,
                        muted,
                        fade_in_secs,
                        curve,
                    } => {
                        state.cued_gen = 0;
                        state.active_gen = playback_gen;
                        state.active_is_cue = false;
                        state.desired_volume = volume.clamp(0.0, 1.0);
                        state.desired_muted = muted;
                        let curve_json = serde_json::to_string(&curve)
                            .unwrap_or_else(|_| r#"{"kind":"smooth"}"#.to_string());
                        let fade = fade_in_secs.max(0.0);
                        let exp_ms = state.active_expected_duration_ms.unwrap_or(0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.playFromCue({playback_gen}, {:.4}, {}, {fade:.4}, {curve_json}, {exp_ms});",
                            state.desired_volume, state.desired_muted
                        );
                        let _ = client.eval_js(session_id, &js).await;
                    }
                    DrmCmd::FadeOut {
                        playback_gen,
                        duration_secs,
                        curve,
                    } => {
                        let curve_json = serde_json::to_string(&curve)
                            .unwrap_or_else(|_| r#"{"kind":"smooth"}"#.to_string());
                        let dur = duration_secs.max(0.05);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.fadeOut({playback_gen}, {dur:.4}, {curve_json});"
                        );
                        let _ = client.eval_js(session_id, &js).await;
                    }
                    DrmCmd::Play => {
                        let _ = client.eval_js(
                            session_id,
                            "window.__scDrmBridge && window.__scDrmBridge.play();",
                        ).await;
                    }
                    DrmCmd::Pause => {
                        let _ = client.eval_js(
                            session_id,
                            "window.__scDrmBridge && window.__scDrmBridge.pause();",
                        ).await;
                    }
                    DrmCmd::Seek { secs } => {
                        let clamped = secs.max(0.0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.seek({clamped:.3});"
                        );
                        let _ = client.eval_js(session_id, &js).await;
                    }
                    DrmCmd::Volume { volume } => {
                        state.desired_volume = volume.clamp(0.0, 1.0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.setVolume({:.4});",
                            state.desired_volume
                        );
                        let _ = client.eval_js(session_id, &js).await;
                    }
                    DrmCmd::Mute { muted } => {
                        state.desired_muted = muted;
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.setMuted({});",
                            state.desired_muted
                        );
                        let _ = client.eval_js(session_id, &js).await;
                    }
                    DrmCmd::Stop => {
                        state.active_gen = 0;
                        state.active_url.clear();
                        state.active_is_cue = false;
                        state.active_expected_duration_ms = None;
                        state.cued_gen = 0;
                        let _ = client.eval_js(
                            session_id,
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        ).await;
                        let _ = client.navigate(session_id, "about:blank").await;
                    }
                    DrmCmd::RefreshCookies => {
                        let pairs = load_session_cookie_pairs();
                        if pending_set_cookies.len() > MAX_PENDING_SET_COOKIES {
                            pending_set_cookies.clear();
                        }
                        for (name, value) in pairs {
                            let param = build_cdp_cookie_param(&name, &value);
                            match client
                                .send_notify(Some(session_id), "Network.setCookie", param)
                                .await
                            {
                                Ok(id) => {
                                    pending_set_cookies.insert(id, name);
                                }
                                Err(err) => {
                                    return Err(err).context("CDP Network.setCookie notify failed");
                                }
                            }
                        }
                    }
                    DrmCmd::Quit => {
                        let _ = client.eval_js(
                            session_id,
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        ).await;
                        let _ = client.send_notify(None, "Browser.close", json!({})).await;
                        let _ = timeout(Duration::from_millis(200), client.ws.flush()).await;
                        let _ = timeout(Duration::from_millis(200), client.ws.close(None)).await;
                        guard.wait_graceful_or_kill(CDP_GRACEFUL_EXIT_WAIT);
                        return Ok(());
                    }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devtools_ws_url_and_rejects_non_loopback() {
        let ok = "DevTools listening on ws://127.0.0.1:45123/devtools/browser/abc-123\r\n";
        let (url, port) = parse_devtools_ws_url(ok).expect("expected valid ws url");
        assert_eq!(port, 45123);
        assert_eq!(url.scheme(), "ws");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert!(url.path().ends_with("/abc-123"));

        assert!(parse_devtools_ws_url("DevTools listening on ws://0.0.0.0:9222/devtools/browser/x").is_none());
        assert!(parse_devtools_ws_url("DevTools listening on wss://127.0.0.1:9222/devtools/browser/x").is_none());
        assert!(parse_devtools_ws_url("DevTools listening on ws://127.0.0.1/devtools/browser/x").is_none());
        assert!(parse_devtools_ws_url("random stderr output").is_none());
    }

    #[test]
    fn select_backend_for_handles_all_os_and_overrides() {
        let browser = Some((PathBuf::from("/usr/bin/chrome"), "chrome"));

        // Windows defaults to WebView2, switches to CDP only when explicitly requested.
        assert_eq!(
            select_backend_for("windows", None, browser.clone()),
            DrmBackendSelection::WebView
        );
        assert_eq!(
            select_backend_for("windows", Some("auto"), browser.clone()),
            DrmBackendSelection::WebView
        );
        assert_eq!(
            select_backend_for("windows", Some("cdp"), browser.clone()),
            DrmBackendSelection::Cdp {
                chrome_path: PathBuf::from("/usr/bin/chrome"),
                browser_label: "chrome",
                forced: true,
            }
        );
        assert_eq!(
            select_backend_for("windows", Some("cdp"), None),
            DrmBackendSelection::WebView
        );

        // macOS & Linux prefer CDP when a browser exists, fall back cleanly otherwise.
        for os in ["macos", "linux"] {
            assert_eq!(
                select_backend_for(os, None, browser.clone()),
                DrmBackendSelection::Cdp {
                    chrome_path: PathBuf::from("/usr/bin/chrome"),
                    browser_label: "chrome",
                    forced: false,
                }
            );
            assert_eq!(
                select_backend_for(os, Some("webview"), browser.clone()),
                DrmBackendSelection::WebView
            );
            assert_eq!(
                select_backend_for(os, None, None),
                DrmBackendSelection::WebView
            );
            assert_eq!(
                select_backend_for(os, Some("cdp"), browser.clone()),
                DrmBackendSelection::Cdp {
                    chrome_path: PathBuf::from("/usr/bin/chrome"),
                    browser_label: "chrome",
                    forced: true,
                }
            );
        }
    }

    #[test]
    fn builds_expected_chromium_args_with_widevine_and_silent_keychain() {
        let dir = PathBuf::from("/tmp/sc-drm-test");
        let args = build_chromium_args(&dir);
        assert!(args.contains(&"--headless=new".to_string()));
        assert!(args.contains(&"--remote-debugging-port=0".to_string()));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_string()));
        assert!(args.contains(&"--autoplay-policy=no-user-gesture-required".to_string()));
        assert!(args.contains(&"--blink-settings=imagesEnabled=false".to_string()));
        assert!(args.contains(&"--disable-gpu".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
        #[cfg(target_os = "macos")]
        assert!(args.contains(&"--use-mock-keychain".to_string()));
        #[cfg(target_os = "linux")]
        assert!(args.contains(&"--password-store=basic".to_string()));
    }

    #[test]
    fn builds_cdp_cookie_payload_for_soundcloud_domain() {
        let pairs = vec![
            ("oauth_token".to_string(), "tok-123".to_string()),
            ("datadome".to_string(), "dd-456".to_string()),
            ("__Host-session".to_string(), "hs-789".to_string()),
            ("__host-lower".to_string(), "hl-000".to_string()),
        ];
        let payload = build_cdp_cookies_payload(&pairs);
        let cookies = payload["cookies"].as_array().expect("cookies array");
        assert_eq!(cookies.len(), 4);
        assert_eq!(cookies[0]["name"], "oauth_token");
        assert_eq!(cookies[0]["value"], "tok-123");
        assert_eq!(cookies[0]["domain"], ".soundcloud.com");
        assert!(cookies[0].get("url").is_none());
        assert_eq!(cookies[0]["path"], "/");
        assert_eq!(cookies[0]["secure"], true);
        assert_eq!(cookies[1]["name"], "datadome");
        assert_eq!(cookies[1]["value"], "dd-456");

        for idx in [2usize, 3usize] {
            assert!(cookies[idx].get("domain").is_none());
            assert_eq!(cookies[idx]["url"], "https://soundcloud.com/");
            assert_eq!(cookies[idx]["path"], "/");
            assert_eq!(cookies[idx]["secure"], true);
        }
    }

    #[test]
    fn stderr_reader_handles_invalid_utf8_and_fatal_error_detection() {
        let raw: &[u8] = b"prefix \xff\xfe bad\nDevTools listening on ws://127.0.0.1:45123/devtools/browser/x\n";
        let mut reader = BufReader::new(raw);
        let mut buf = Vec::new();
        let line1 = read_stderr_line_capped(&mut reader, &mut buf).expect("first line");
        assert!(line1.contains("prefix"));
        let line2 = read_stderr_line_capped(&mut reader, &mut buf).expect("second line");
        assert_eq!(parse_devtools_ws_url(&line2).map(|(_, p)| p), Some(45123));
        assert!(read_stderr_line_capped(&mut reader, &mut buf).is_none());

        struct BrokenReader;
        impl Read for BrokenReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(ErrorKind::BrokenPipe, "pipe broken"))
            }
        }
        let mut broken = BufReader::new(BrokenReader);
        assert!(read_stderr_line_capped(&mut broken, &mut buf).is_none());

        assert!(is_fatal_cdp_error(-32001, "Session with given id not found."));
        assert!(is_fatal_cdp_error(-32000, "Target closed"));
        assert!(!is_fatal_cdp_error(-32602, "Invalid cookie fields"));
    }
}
