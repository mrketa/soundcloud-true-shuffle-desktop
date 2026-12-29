use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static DRM_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;
const DRM_STDIN_QUEUE_CAPACITY: usize = 16;
const DRM_RECYCLE_AFTER_TRACKS: u32 = 40;
const DRM_RECYCLE_AFTER_UPTIME: Duration = Duration::from_secs(3 * 3600);
const STALE_DRM_DIR_MAX_AGE: Duration = Duration::from_secs(300);

#[cfg(windows)]
pub(crate) fn attach_child_to_kill_job(child: &Child) {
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
pub(crate) fn attach_child_to_kill_job(_child: &Child) {}

#[cfg(target_os = "linux")]
pub(crate) fn configure_child_deathsig(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent_pid = unsafe { libc::getpid() };
    // Safety: pre_exec only invokes async-signal-safe syscalls (prctl, getppid, raise).
    // Callers (DrmDeck::ensure_warm, DjVoiceClient::ensure_started) run on the main UI thread.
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
pub(crate) fn configure_child_deathsig(_cmd: &mut Command) {}

fn parse_temp_dir_owner_pid(name: &str) -> Option<u32> {
    if let Some(rest) = name.strip_prefix("sc-desktop-drm-wv2-") {
        return rest
            .split('-')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&p| p > 0);
    }
    if let Some(rest) = name.strip_prefix("sc-desktop-wv2-") {
        let mut parts = rest.split('-');
        let _stamp = parts.next()?;
        return parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&p| p > 0);
    }
    None
}

#[cfg(windows)]
fn is_process_dead(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 || pid == std::process::id() {
        return false;
    }
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let mut code = 0u32;
                let ok = GetExitCodeProcess(handle, &mut code).is_ok();
                let _ = CloseHandle(handle);
                ok && code != STILL_ACTIVE.0 as u32
            }
            Err(err) => err.code() == ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

#[cfg(unix)]
fn is_process_dead(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() || pid > i32::MAX as u32 {
        return false;
    }
    unsafe extern "C" {
        fn kill(pid: i32, sig: std::ffi::c_int) -> std::ffi::c_int;
    }
    if unsafe { kill(pid as i32, 0) } == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    let esrch = libc::ESRCH;
    #[cfg(not(target_os = "linux"))]
    let esrch = 3;
    std::io::Error::last_os_error().raw_os_error() == Some(esrch)
}

#[cfg(not(any(windows, unix)))]
fn is_process_dead(_pid: u32) -> bool {
    false
}

/// Best-effort cleanup of stale `sc-desktop-drm-wv2-*` and `sc-desktop-wv2-*` profile directories
/// left behind by crashed processes whose owner PID is confirmed dead.
pub fn sweep_stale_drm_temp_dirs() {
    sweep_stale_drm_temp_dirs_in(&std::env::temp_dir(), STALE_DRM_DIR_MAX_AGE);
}

fn sweep_stale_drm_temp_dirs_in(base_dir: &Path, max_age: Duration) {
    let my_pid = std::process::id();
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(owner_pid) = parse_temp_dir_owner_pid(name_str) else {
            continue;
        };
        if owner_pid == my_pid {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let is_old = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age >= max_age);
        if is_old && is_process_dead(owner_pid) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn read_line_capped<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max_bytes: usize) -> Option<String> {
    buf.clear();
    let mut overflowed = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(data) => data,
            Err(_) => return None,
        };
        if available.is_empty() {
            if buf.is_empty() {
                return None;
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !overflowed {
                let take = (pos + 1).min(max_bytes.saturating_sub(buf.len()));
                buf.extend_from_slice(&available[..take]);
            }
            reader.consume(pos + 1);
            break;
        } else {
            let len = available.len();
            if !overflowed {
                let space = max_bytes.saturating_sub(buf.len());
                if space == 0 {
                    overflowed = true;
                } else {
                    let take = len.min(space);
                    buf.extend_from_slice(&available[..take]);
                    if take < len {
                        overflowed = true;
                    }
                }
            }
            reader.consume(len);
        }
    }
    if overflowed {
        return Some(String::new());
    }
    Some(String::from_utf8_lossy(buf).into_owned())
}

use sc_model::CrossfadeCurve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DrmTelemetry {
    pub playback_gen: u64,
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub buffering: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrmPollResult {
    pub telemetry: DrmTelemetry,
    pub cued: Option<(u64, f64)>,
    pub ended_gen: Option<u64>,
    pub fade_out_done_gen: Option<u64>,
    pub error: Option<(u64, String)>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CurveWire {
    pub kind: &'static str,
    pub linked: bool,
    pub out_p1: (f32, f32),
    pub out_p2: (f32, f32),
    pub in_p1: (f32, f32),
    pub in_p2: (f32, f32),
}

impl CurveWire {
    pub fn from_curve(curve: &CrossfadeCurve) -> Self {
        match *curve {
            CrossfadeCurve::Smooth => Self {
                kind: "smooth",
                linked: true,
                out_p1: (0.0, 0.0),
                out_p2: (1.0, 1.0),
                in_p1: (0.0, 0.0),
                in_p2: (1.0, 1.0),
            },
            CrossfadeCurve::Clean => Self {
                kind: "clean",
                linked: true,
                out_p1: (0.0, 0.0),
                out_p2: (1.0, 1.0),
                in_p1: (0.0, 0.0),
                in_p2: (1.0, 1.0),
            },
            CrossfadeCurve::Dj => Self {
                kind: "dj",
                linked: false,
                out_p1: (0.0, 0.0),
                out_p2: (1.0, 1.0),
                in_p1: (0.0, 0.0),
                in_p2: (1.0, 1.0),
            },
            CrossfadeCurve::CustomBezier {
                linked,
                out_p1,
                out_p2,
                in_p1,
                in_p2,
            } => Self {
                kind: "custom_bezier",
                linked,
                out_p1,
                out_p2,
                in_p1,
                in_p2,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DrmCmd<'a> {
    Load {
        url: &'a str,
        #[serde(rename = "gen")]
        playback_gen: u64,
        volume: f32,
        muted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_duration_ms: Option<u64>,
    },
    Cue {
        url: &'a str,
        #[serde(rename = "gen")]
        playback_gen: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_duration_ms: Option<u64>,
    },
    PlayFromCue {
        #[serde(rename = "gen")]
        playback_gen: u64,
        volume: f32,
        muted: bool,
        fade_in_secs: f32,
        curve: CurveWire,
    },
    FadeOut {
        #[serde(rename = "gen")]
        playback_gen: u64,
        duration_secs: f32,
        curve: CurveWire,
    },
    Play,
    Pause,
    Seek {
        secs: f64,
    },
    Volume {
        volume: f32,
    },
    Mute {
        muted: bool,
    },
    Stop,
    RefreshCookies,
    Quit,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DrmEvent {
    Ready {
        #[serde(default)]
        backend: Option<String>,
        #[serde(default)]
        browser: Option<String>,
    },
    Cued {
        #[serde(rename = "gen")]
        playback_gen: u64,
        duration_secs: f64,
    },
    State {
        #[serde(rename = "gen")]
        playback_gen: u64,
        playing: bool,
        position_secs: f64,
        duration_secs: f64,
        buffering: bool,
    },
    Ended {
        #[serde(rename = "gen")]
        playback_gen: u64,
    },
    FadeOutDone {
        #[serde(rename = "gen")]
        playback_gen: u64,
    },
    Error {
        #[serde(rename = "gen")]
        playback_gen: u64,
        message: String,
    },
}

#[derive(Default)]
struct DrmStdinQueue {
    control: VecDeque<String>,
    latest_volume: Option<String>,
    latest_mute: Option<String>,
    latest_seek: Option<String>,
    closed: bool,
}

#[derive(Clone)]
struct DrmStdinMailbox {
    inner: Arc<(Mutex<DrmStdinQueue>, Condvar)>,
}

#[derive(Debug)]
enum StdinSendError {
    Full,
    Disconnected,
}

impl DrmStdinMailbox {
    fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(DrmStdinQueue::default()), Condvar::new())),
        }
    }

    fn send(&self, cmd: &DrmCmd<'_>, json: String) -> Result<(), StdinSendError> {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(StdinSendError::Disconnected);
        }
        match cmd {
            DrmCmd::Volume { .. } => {
                guard.latest_volume = Some(json);
            }
            DrmCmd::Mute { .. } => {
                guard.latest_mute = Some(json);
            }
            DrmCmd::Seek { .. } => {
                guard.latest_seek = Some(json);
            }
            DrmCmd::Quit => {
                guard.control.clear();
                guard.latest_volume = None;
                guard.latest_mute = None;
                guard.latest_seek = None;
                guard.control.push_back(json);
            }
            DrmCmd::Load { .. } | DrmCmd::Stop => {
                if guard.control.len() >= DRM_STDIN_QUEUE_CAPACITY {
                    return Err(StdinSendError::Full);
                }
                guard.latest_volume = None;
                guard.latest_mute = None;
                guard.latest_seek = None;
                guard.control.push_back(json);
            }
            DrmCmd::Cue { .. } | DrmCmd::PlayFromCue { .. } => {
                if guard.control.len() >= DRM_STDIN_QUEUE_CAPACITY {
                    return Err(StdinSendError::Full);
                }
                guard.latest_seek = None;
                guard.control.push_back(json);
            }
            _ => {
                if guard.control.len() >= DRM_STDIN_QUEUE_CAPACITY {
                    return Err(StdinSendError::Full);
                }
                guard.control.push_back(json);
            }
        }
        cv.notify_one();
        Ok(())
    }

    fn recv(&self) -> Option<String> {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(cmd) = guard.control.pop_front() {
                return Some(cmd);
            }
            if let Some(vol) = guard.latest_volume.take() {
                return Some(vol);
            }
            if let Some(mute) = guard.latest_mute.take() {
                return Some(mute);
            }
            if let Some(seek) = guard.latest_seek.take() {
                return Some(seek);
            }
            if guard.closed {
                return None;
            }
            guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close(&self) {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        cv.notify_all();
    }
}

#[derive(Debug, Default)]
struct SharedDrmState {
    ready: bool,
    telemetry: DrmTelemetry,
    active_cue_gen: u64,
    active_fade_out_gen: u64,
    cued: Option<(u64, f64)>,
    cued_duration_secs: Option<(u64, f64)>,
    pending_cue_expected_duration_secs: Option<(u64, f64)>,
    ended_gen: Option<u64>,
    fade_out_done_gen: Option<u64>,
    error: Option<(u64, String)>,
    stdout_closed: bool,
}

pub fn parse_drm_event(line: &str) -> Option<DrmEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<DrmEvent>(trimmed).ok()
}

pub fn serialize_drm_cmd(cmd: &DrmCmd<'_>) -> Result<String, String> {
    serde_json::to_string(cmd).map_err(|e| format!("failed to serialize DRM command: {e}"))
}

pub struct DrmDeck {
    child: Option<Child>,
    stdin_tx: Option<DrmStdinMailbox>,
    stdin_broken: Arc<AtomicBool>,
    stdin_handle: Option<JoinHandle<()>>,
    reader_handle: Option<JoinHandle<()>>,
    user_data_dir: Option<PathBuf>,
    state: Arc<Mutex<SharedDrmState>>,
    started_at: Option<Instant>,
    tracks_played: u32,
    last_gen: u64,
    unexpected_exit: bool,
}

impl Default for DrmDeck {
    fn default() -> Self {
        Self::new()
    }
}

impl DrmDeck {
    pub fn new() -> Self {
        Self {
            child: None,
            stdin_tx: None,
            stdin_broken: Arc::new(AtomicBool::new(false)),
            stdin_handle: None,
            reader_handle: None,
            user_data_dir: None,
            state: Arc::new(Mutex::new(SharedDrmState::default())),
            started_at: None,
            tracks_played: 0,
            last_gen: 0,
            unexpected_exit: false,
        }
    }

    pub fn should_recycle_on_idle(&self) -> bool {
        self.tracks_played >= DRM_RECYCLE_AFTER_TRACKS
            || self
                .started_at
                .is_some_and(|t| t.elapsed() >= DRM_RECYCLE_AFTER_UPTIME)
    }

    pub fn has_child(&self) -> bool {
        self.child.is_some()
    }

    pub fn is_running(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => {
                if self.stdin_tx.is_none() || self.stdin_broken.load(Ordering::Acquire) {
                    let err_gen = self.last_gen;
                    self.shutdown();
                    if err_gen > 0 {
                        self.last_gen = err_gen;
                        self.unexpected_exit = true;
                    }
                    return false;
                }
                true
            }
            _ => {
                if self.last_gen > 0 {
                    self.unexpected_exit = true;
                }
                self.child = None;
                self.stdin_tx = None;
                self.started_at = None;
                self.tracks_played = 0;
                self.wait_briefly_for_reader();
                self.cleanup_user_data_dir_async();
                false
            }
        }
    }

    pub fn ensure_warm(&mut self) -> Result<(), String> {
        if self.is_running() {
            return Ok(());
        }

        let helper_exe = resolve_helper_exe()?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = DRM_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_dir = std::env::temp_dir().join(format!(
            "sc-desktop-drm-wv2-{}-{stamp}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&temp_dir)
            .map_err(|e| format!("failed to create DRM WebView2 profile dir: {e}"))?;

        let mut cmd = Command::new(&helper_exe);
        cmd.arg("--drm-player")
            .arg("--user-data-dir")
            .arg(&temp_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        configure_child_deathsig(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = remove_dir_with_retries(&temp_dir);
                let msg = format!("failed to spawn DRM helper: {err}");
                crate::diagnostics::error("drm", msg.as_str());
                return Err(msg);
            }
        };

        attach_child_to_kill_job(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        if let Some(stderr) = child.stderr.take() {
            let _ = thread::Builder::new()
                .name("sc-drm-stderr".to_string())
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut buf = Vec::with_capacity(512);
                    let mut logged = 0usize;
                    while let Some(line) = read_line_capped(&mut reader, &mut buf, MAX_IPC_LINE_BYTES)
                    {
                        if logged < 200 {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                logged += 1;
                                let clipped: String = trimmed.chars().take(1024).collect();
                                crate::diagnostics::warn("drm-stderr", clipped);
                            }
                        }
                    }
                });
        }

        let stdin_broken = Arc::new(AtomicBool::new(false));
        let (stdin_tx, stdin_handle) = if let Some(mut stdin_pipe) = stdin {
            let mailbox = DrmStdinMailbox::new();
            let mailbox_t = mailbox.clone();
            let broken_t = Arc::clone(&stdin_broken);
            match thread::Builder::new()
                .name("sc-drm-stdin".to_string())
                .spawn(move || {
                    while let Some(line) = mailbox_t.recv() {
                        if writeln!(stdin_pipe, "{line}").is_err() || stdin_pipe.flush().is_err() {
                            broken_t.store(true, Ordering::Release);
                            break;
                        }
                    }
                    drop(stdin_pipe);
                }) {
                Ok(h) => (Some(mailbox), Some(h)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = remove_dir_with_retries(&temp_dir);
                    let msg = format!("failed to spawn DRM stdin thread: {e}");
                    crate::diagnostics::error("drm", msg.as_str());
                    return Err(msg);
                }
            }
        } else {
            stdin_broken.store(true, Ordering::Release);
            (None, None)
        };

        let shared = Arc::new(Mutex::new(SharedDrmState::default()));
        let shared_t = Arc::clone(&shared);

        let reader_handle = if let Some(out) = stdout {
            match thread::Builder::new()
                .name("sc-drm-stdout".to_string())
                .spawn(move || {
                    let mut reader = BufReader::new(out);
                    let mut buf = Vec::with_capacity(512);
                    while let Some(line) = read_line_capped(&mut reader, &mut buf, MAX_IPC_LINE_BYTES)
                    {
                        let Some(ev) = parse_drm_event(&line) else {
                            continue;
                        };
                        if let Ok(mut guard) = shared_t.lock() {
                            match ev {
                                DrmEvent::Ready { backend, browser } => {
                                    guard.ready = true;
                                    crate::diagnostics::info(
                                        "drm",
                                        format!(
                                            "DRM helper ready (backend={} browser={})",
                                            backend.as_deref().unwrap_or("webview"),
                                            browser.as_deref().unwrap_or("system")
                                        ),
                                    );
                                }
                                DrmEvent::Cued {
                                    playback_gen,
                                    duration_secs,
                                } => {
                                    if playback_gen > 0 && playback_gen == guard.active_cue_gen {
                                        let resolved_dur =
                                            if duration_secs.is_finite() && duration_secs > 0.0 {
                                                duration_secs
                                            } else {
                                                guard
                                                    .pending_cue_expected_duration_secs
                                                    .filter(|(g, _)| *g == playback_gen)
                                                    .map(|(_, d)| d)
                                                    .unwrap_or(0.0)
                                            };
                                        guard.cued = Some((playback_gen, resolved_dur));
                                        guard.cued_duration_secs =
                                            Some((playback_gen, resolved_dur));
                                    }
                                }
                                DrmEvent::State {
                                    playback_gen,
                                    playing,
                                    position_secs,
                                    duration_secs,
                                    buffering,
                                } => {
                                    if playback_gen >= guard.telemetry.playback_gen {
                                        guard.telemetry = DrmTelemetry {
                                            playback_gen,
                                            playing,
                                            position_secs: position_secs.max(0.0),
                                            duration_secs: duration_secs.max(0.0),
                                            buffering,
                                        };
                                    }
                                }
                                DrmEvent::Ended { playback_gen } => {
                                    if playback_gen >= guard.telemetry.playback_gen {
                                        guard.telemetry.playing = false;
                                        guard.telemetry.buffering = false;
                                        guard.ended_gen = Some(playback_gen);
                                    }
                                }
                                DrmEvent::FadeOutDone { playback_gen } => {
                                    if playback_gen > 0
                                        && playback_gen == guard.active_fade_out_gen
                                    {
                                        guard.fade_out_done_gen = Some(playback_gen);
                                    }
                                }
                                DrmEvent::Error {
                                    playback_gen,
                                    message,
                                } => {
                                    crate::diagnostics::error(
                                        "drm",
                                        format!("gen={playback_gen}: {message}"),
                                    );
                                    if playback_gen == 0 || playback_gen >= guard.telemetry.playback_gen
                                    {
                                        guard.telemetry.playing = false;
                                        guard.telemetry.buffering = false;
                                        guard.error = Some((playback_gen, message));
                                    }
                                }
                            }
                        }
                    }
                    if let Ok(mut guard) = shared_t.lock() {
                        guard.stdout_closed = true;
                    }
                }) {
                Ok(h) => Some(h),
                Err(e) => {
                    if let Some(tx) = stdin_tx {
                        tx.close();
                    }
                    if let Some(h) = stdin_handle {
                        let _ = h.join();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = remove_dir_with_retries(&temp_dir);
                    let msg = format!("failed to spawn DRM reader thread: {e}");
                    crate::diagnostics::error("drm", msg.as_str());
                    return Err(msg);
                }
            }
        } else {
            None
        };

        self.state = shared;
        self.child = Some(child);
        self.stdin_tx = stdin_tx;
        self.stdin_broken = stdin_broken;
        self.stdin_handle = stdin_handle;
        self.reader_handle = reader_handle;
        self.user_data_dir = Some(temp_dir);
        self.started_at = Some(Instant::now());
        self.tracks_played = 0;
        self.unexpected_exit = false;
        Ok(())
    }

    pub fn load_track_with_duration(
        &mut self,
        url: &str,
        playback_gen: u64,
        volume: f32,
        muted: bool,
        expected_duration_ms: Option<u64>,
    ) -> Result<(), String> {
        self.ensure_warm()?;
        self.tracks_played = self.tracks_played.saturating_add(1);
        self.last_gen = playback_gen;
        self.unexpected_exit = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.telemetry = DrmTelemetry {
                playback_gen,
                playing: false,
                position_secs: 0.0,
                duration_secs: expected_duration_ms
                    .map(|ms| (ms as f64) / 1000.0)
                    .unwrap_or(0.0),
                buffering: true,
            };
            guard.active_cue_gen = 0;
            guard.active_fade_out_gen = 0;
            guard.cued = None;
            guard.cued_duration_secs = None;
            guard.pending_cue_expected_duration_secs = None;
            guard.ended_gen = None;
            guard.fade_out_done_gen = None;
            guard.error = None;
        }
        self.send_cmd(&DrmCmd::Load {
            url,
            playback_gen,
            volume: volume.clamp(0.0, 1.0),
            muted,
            expected_duration_ms,
        })
    }

    pub fn cue_track_with_duration(
        &mut self,
        url: &str,
        playback_gen: u64,
        expected_duration_ms: Option<u64>,
    ) -> Result<(), String> {
        self.ensure_warm()?;
        self.tracks_played = self.tracks_played.saturating_add(1);
        self.last_gen = playback_gen;
        self.unexpected_exit = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.active_cue_gen = playback_gen;
            guard.cued = None;
            guard.cued_duration_secs = None;
            guard.pending_cue_expected_duration_secs = expected_duration_ms
                .filter(|&ms| ms > 0)
                .map(|ms| (playback_gen, (ms as f64) / 1000.0));
            guard.ended_gen = None;
            guard.fade_out_done_gen = None;
            guard.error = None;
        }
        self.send_cmd(&DrmCmd::Cue {
            url,
            playback_gen,
            expected_duration_ms,
        })
    }

    pub fn refresh_cookies(&mut self) -> Result<(), String> {
        if !self.is_running() {
            return Ok(());
        }
        self.send_cmd(&DrmCmd::RefreshCookies)
    }

    pub fn play_from_cue(
        &mut self,
        playback_gen: u64,
        volume: f32,
        muted: bool,
        fade_in_secs: f32,
        curve: &CrossfadeCurve,
    ) -> Result<(), String> {
        self.last_gen = playback_gen;
        if let Ok(mut guard) = self.state.lock() {
            let duration_secs = guard
                .cued_duration_secs
                .filter(|(g, d)| *g == playback_gen && *d > 0.0)
                .map(|(_, d)| d)
                .or_else(|| {
                    guard
                        .pending_cue_expected_duration_secs
                        .filter(|(g, d)| *g == playback_gen && *d > 0.0)
                        .map(|(_, d)| d)
                })
                .unwrap_or_else(|| {
                    if guard.telemetry.playback_gen == playback_gen {
                        guard.telemetry.duration_secs
                    } else {
                        0.0
                    }
                });
            guard.telemetry = DrmTelemetry {
                playback_gen,
                playing: true,
                position_secs: 0.0,
                duration_secs,
                buffering: false,
            };
            guard.active_cue_gen = 0;
            guard.active_fade_out_gen = 0;
            guard.cued = None;
            guard.cued_duration_secs = None;
            guard.pending_cue_expected_duration_secs = None;
            guard.ended_gen = None;
            guard.fade_out_done_gen = None;
            guard.error = None;
        }
        self.send_cmd(&DrmCmd::PlayFromCue {
            playback_gen,
            volume: volume.clamp(0.0, 1.0),
            muted,
            fade_in_secs: fade_in_secs.max(0.0),
            curve: CurveWire::from_curve(curve),
        })
    }

    pub fn fade_out(
        &mut self,
        playback_gen: u64,
        duration_secs: f32,
        curve: &CrossfadeCurve,
    ) -> Result<(), String> {
        if let Ok(mut guard) = self.state.lock() {
            guard.active_fade_out_gen = playback_gen;
            guard.fade_out_done_gen = None;
        }
        self.send_cmd(&DrmCmd::FadeOut {
            playback_gen,
            duration_secs: duration_secs.max(0.05),
            curve: CurveWire::from_curve(curve),
        })
    }

    pub fn play(&mut self) {
        let _ = self.send_cmd(&DrmCmd::Play);
    }

    pub fn pause(&mut self) {
        let _ = self.send_cmd(&DrmCmd::Pause);
    }

    pub fn seek(&mut self, secs: f64) {
        let _ = self.send_cmd(&DrmCmd::Seek {
            secs: secs.max(0.0),
        });
    }

    pub fn set_volume(&mut self, volume: f32) {
        let _ = self.send_cmd(&DrmCmd::Volume {
            volume: volume.clamp(0.0, 1.0),
        });
    }

    pub fn set_muted(&mut self, muted: bool) {
        let _ = self.send_cmd(&DrmCmd::Mute { muted });
    }

    pub fn stop_idle(&mut self) {
        self.last_gen = 0;
        self.unexpected_exit = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.telemetry = DrmTelemetry::default();
            guard.active_cue_gen = 0;
            guard.active_fade_out_gen = 0;
            guard.cued = None;
            guard.cued_duration_secs = None;
            guard.pending_cue_expected_duration_secs = None;
            guard.ended_gen = None;
            guard.fade_out_done_gen = None;
            guard.error = None;
        }
        if self.is_running() && self.send_cmd(&DrmCmd::Stop).is_err() {
            self.shutdown();
        }
    }

    pub fn shutdown(&mut self) {
        self.last_gen = 0;
        self.unexpected_exit = false;
        self.started_at = None;
        self.tracks_played = 0;
        if let Some(tx) = self.stdin_tx.take() {
            if let Ok(json) = serialize_drm_cmd(&DrmCmd::Quit) {
                let _ = tx.send(&DrmCmd::Quit, json);
            }
            tx.close();
        }
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(600);
            let mut exited = false;
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        exited = true;
                        break;
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(15)),
                    Err(_) => break,
                }
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(h) = self.stdin_handle.take() {
            let deadline = Instant::now() + Duration::from_millis(50);
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            if h.is_finished() {
                let _ = h.join();
            } else {
                let _ = thread::Builder::new()
                    .name("sc-drm-stdin-reap".to_string())
                    .spawn(move || {
                        let _ = h.join();
                    });
            }
        }
        self.reap_resources_async();
        // Swap state so a dying helper's reader EOF never taints a subsequent idle poll.
        self.state = Arc::new(Mutex::new(SharedDrmState::default()));
        self.stdin_broken = Arc::new(AtomicBool::new(false));
    }

    pub fn poll(&mut self) -> DrmPollResult {
        let was_running = self.child.is_some();
        let still_running = self.is_running();

        if was_running && !still_running {
            self.wait_briefly_for_reader();
        }

        let (mut out, stdout_closed) = if let Ok(mut guard) = self.state.lock() {
            let cued = guard.cued.take();
            let ended_gen = guard.ended_gen.take();
            let fade_out_done_gen = guard.fade_out_done_gen.take();
            let error = guard.error.take();
            let stdout_closed = guard.stdout_closed;
            (
                DrmPollResult {
                    telemetry: guard.telemetry,
                    cued,
                    ended_gen,
                    fade_out_done_gen,
                    error,
                },
                stdout_closed,
            )
        } else {
            (DrmPollResult::default(), false)
        };

        let detected_exit = self.unexpected_exit
            || (stdout_closed && (self.child.is_some() || self.last_gen > 0))
            || (self.last_gen > 0 && !still_running);

        if detected_exit {
            self.unexpected_exit = false;
            if let Ok(mut guard) = self.state.lock() {
                guard.telemetry.playing = false;
                guard.telemetry.buffering = false;
            }
            out.telemetry.playing = false;
            out.telemetry.buffering = false;
            let err_gen = self.last_gen;
            self.last_gen = 0;
            if stdout_closed && (self.child.is_some() || self.stdin_tx.is_some()) {
                if let Some(tx) = self.stdin_tx.take() {
                    tx.close();
                }
                self.reap_resources_async();
            }
            if out.error.is_none() {
                let msg = "DRM helper exited unexpectedly".to_string();
                crate::diagnostics::error("drm", format!("gen={err_gen}: {msg}"));
                out.error = Some((err_gen, msg));
            }
        }

        out
    }

    fn reap_resources_async(&mut self) {
        let child = self.child.take();
        let reader = self.reader_handle.take();
        let dir = self.user_data_dir.take();
        if child.is_some() || reader.is_some() || dir.is_some() {
            let _ = thread::Builder::new()
                .name("sc-drm-reaper".to_string())
                .spawn(move || {
                    if let Some(mut child) = child {
                        let deadline = Instant::now() + Duration::from_millis(1500);
                        let mut exited = false;
                        while Instant::now() < deadline {
                            match child.try_wait() {
                                Ok(Some(_)) => {
                                    exited = true;
                                    break;
                                }
                                Ok(None) => thread::sleep(Duration::from_millis(50)),
                                Err(_) => break,
                            }
                        }
                        if !exited {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                    }
                    if let Some(handle) = reader {
                        let _ = handle.join();
                    }
                    if let Some(path) = dir {
                        let _ = remove_dir_with_retries(&path);
                    }
                });
        }
    }

    fn send_cmd(&mut self, cmd: &DrmCmd<'_>) -> Result<(), String> {
        let json = serialize_drm_cmd(cmd)?;
        let is_teardown = matches!(cmd, DrmCmd::Stop | DrmCmd::Quit);
        if self.stdin_broken.load(Ordering::Acquire) {
            let err_gen = self.last_gen;
            self.shutdown();
            if !is_teardown && err_gen > 0 {
                self.last_gen = err_gen;
                self.unexpected_exit = true;
            }
            return Err("DRM helper stdin is broken".to_string());
        }
        let Some(tx) = self.stdin_tx.as_ref() else {
            if self.child.is_some() {
                let err_gen = self.last_gen;
                self.shutdown();
                if !is_teardown && err_gen > 0 {
                    self.last_gen = err_gen;
                    self.unexpected_exit = true;
                }
            }
            return Err("DRM helper stdin is not open".to_string());
        };
        if let Err(err) = tx.send(cmd, json) {
            let err_gen = self.last_gen;
            match err {
                StdinSendError::Full => {
                    return Err("DRM helper command queue full".to_string());
                }
                StdinSendError::Disconnected => {
                    self.shutdown();
                    if !is_teardown && err_gen > 0 {
                        self.last_gen = err_gen;
                        self.unexpected_exit = true;
                    }
                    return Err("failed to send DRM command: channel disconnected".to_string());
                }
            }
        }
        Ok(())
    }

    fn wait_briefly_for_reader(&mut self) {
        if let Some(handle) = self.reader_handle.take() {
            let deadline = Instant::now() + Duration::from_millis(50);
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                let _ = thread::Builder::new()
                    .name("sc-drm-reader-reap".to_string())
                    .spawn(move || {
                        let _ = handle.join();
                    });
            }
        }
    }

    fn cleanup_user_data_dir_async(&mut self) {
        if let Some(dir) = self.user_data_dir.take() {
            let _ = thread::Builder::new()
                .name("sc-drm-dir-cleanup".to_string())
                .spawn(move || {
                    let _ = remove_dir_with_retries(&dir);
                });
        }
    }
}

impl Drop for DrmDeck {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn resolve_helper_exe() -> Result<PathBuf, String> {
    let helper_name = if cfg!(windows) {
        "sc-login-helper.exe"
    } else {
        "sc-login-helper"
    };
    let current =
        std::env::current_exe().map_err(|e| format!("failed to get current exe: {e}"))?;
    let sibling = current
        .parent()
        .ok_or_else(|| "current exe has no parent directory".to_string())?
        .join(helper_name);
    if sibling.exists() {
        Ok(sibling)
    } else {
        Err(format!(
            "sibling {helper_name} not found at {}",
            sibling.display()
        ))
    }
}

fn remove_dir_with_retries(path: &Path) -> bool {
    for attempt in 0..10 {
        if !path.exists() {
            return true;
        }
        if std::fs::remove_dir_all(path).is_ok() {
            return true;
        }
        if attempt < 9 {
            thread::sleep(Duration::from_millis(200));
        }
    }
    !path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_drm_events() {
        assert_eq!(
            parse_drm_event(r#"{"type":"ready"}"#),
            Some(DrmEvent::Ready {
                backend: None,
                browser: None,
            })
        );
        assert_eq!(
            parse_drm_event(r#"{"type":"ready","backend":"cdp","browser":"chrome"}"#),
            Some(DrmEvent::Ready {
                backend: Some("cdp".to_string()),
                browser: Some("chrome".to_string()),
            })
        );
        assert_eq!(
            parse_drm_event(r#"{"type":"cued","gen":5,"duration_secs":112.71}"#),
            Some(DrmEvent::Cued {
                playback_gen: 5,
                duration_secs: 112.71,
            })
        );
        assert_eq!(
            parse_drm_event(
                r#"{"type":"state","gen":7,"playing":true,"position_secs":12.5,"duration_secs":112.7,"buffering":false}"#
            ),
            Some(DrmEvent::State {
                playback_gen: 7,
                playing: true,
                position_secs: 12.5,
                duration_secs: 112.7,
                buffering: false,
            })
        );
        assert_eq!(
            parse_drm_event(r#"{"type":"ended","gen":7}"#),
            Some(DrmEvent::Ended { playback_gen: 7 })
        );
        assert_eq!(
            parse_drm_event(r#"{"type":"fade_out_done","gen":7}"#),
            Some(DrmEvent::FadeOutDone { playback_gen: 7 })
        );
        assert_eq!(
            parse_drm_event(r#"{"type":"error","gen":7,"message":"timeout"}"#),
            Some(DrmEvent::Error {
                playback_gen: 7,
                message: "timeout".to_string(),
            })
        );
        assert_eq!(parse_drm_event("not json"), None);
        assert_eq!(parse_drm_event(""), None);
    }

    #[test]
    fn serializes_drm_commands() {
        let load = serialize_drm_cmd(&DrmCmd::Load {
            url: "https://soundcloud.com/djtorke/weck-die-nachbarn-auf",
            playback_gen: 3,
            volume: 0.4,
            muted: false,
            expected_duration_ms: None,
        })
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&load).unwrap();
        assert_eq!(v["cmd"], "load");
        assert_eq!(v["gen"], 3);
        assert_eq!(v["muted"], false);
        assert_eq!(v["url"], "https://soundcloud.com/djtorke/weck-die-nachbarn-auf");
        assert!(v.get("expected_duration_ms").is_none());

        let load_dur = serialize_drm_cmd(&DrmCmd::Load {
            url: "https://soundcloud.com/djtorke/weck-die-nachbarn-auf",
            playback_gen: 3,
            volume: 0.4,
            muted: false,
            expected_duration_ms: Some(185_000),
        })
        .unwrap();
        let ld: serde_json::Value = serde_json::from_str(&load_dur).unwrap();
        assert_eq!(ld["expected_duration_ms"], 185_000);

        let cue = serialize_drm_cmd(&DrmCmd::Cue {
            url: "https://w.soundcloud.com/player/?url=x",
            playback_gen: 4,
            expected_duration_ms: None,
        })
        .unwrap();
        let cv: serde_json::Value = serde_json::from_str(&cue).unwrap();
        assert_eq!(cv["cmd"], "cue");
        assert_eq!(cv["gen"], 4);
        assert!(cv.get("expected_duration_ms").is_none());

        let cue_dur = serialize_drm_cmd(&DrmCmd::Cue {
            url: "https://w.soundcloud.com/player/?url=x",
            playback_gen: 4,
            expected_duration_ms: Some(92_500),
        })
        .unwrap();
        let cd: serde_json::Value = serde_json::from_str(&cue_dur).unwrap();
        assert_eq!(cd["expected_duration_ms"], 92_500);

        assert_eq!(
            serialize_drm_cmd(&DrmCmd::RefreshCookies).unwrap(),
            r#"{"cmd":"refresh_cookies"}"#
        );

        let pfc = serialize_drm_cmd(&DrmCmd::PlayFromCue {
            playback_gen: 4,
            volume: 0.75,
            muted: false,
            fade_in_secs: 3.5,
            curve: CurveWire::from_curve(&CrossfadeCurve::Smooth),
        })
        .unwrap();
        let pv: serde_json::Value = serde_json::from_str(&pfc).unwrap();
        assert_eq!(pv["cmd"], "play_from_cue");
        assert_eq!(pv["curve"]["kind"], "smooth");

        let fo = serialize_drm_cmd(&DrmCmd::FadeOut {
            playback_gen: 4,
            duration_secs: 2.0,
            curve: CurveWire::from_curve(&CrossfadeCurve::Dj),
        })
        .unwrap();
        let fv: serde_json::Value = serde_json::from_str(&fo).unwrap();
        assert_eq!(fv["cmd"], "fade_out");
        assert_eq!(fv["curve"]["kind"], "dj");

        assert_eq!(serialize_drm_cmd(&DrmCmd::Play).unwrap(), r#"{"cmd":"play"}"#);
        assert_eq!(serialize_drm_cmd(&DrmCmd::Stop).unwrap(), r#"{"cmd":"stop"}"#);
        assert_eq!(serialize_drm_cmd(&DrmCmd::Quit).unwrap(), r#"{"cmd":"quit"}"#);
        assert_eq!(
            serialize_drm_cmd(&DrmCmd::Seek { secs: 15.0 }).unwrap(),
            r#"{"cmd":"seek","secs":15.0}"#
        );
        assert_eq!(
            serialize_drm_cmd(&DrmCmd::Mute { muted: true }).unwrap(),
            r#"{"cmd":"mute","muted":true}"#
        );
    }

    fn spawn_fast_exit_child() -> Child {
        #[cfg(windows)]
        {
            Command::new("cmd")
                .args(["/C", "exit 1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn fast-exit child")
        }
        #[cfg(not(windows))]
        {
            Command::new("sh")
                .args(["-c", "exit 1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn fast-exit child")
        }
    }

    fn spawn_sleeping_child() -> Child {
        #[cfg(windows)]
        {
            Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn sleeping child")
        }
        #[cfg(not(windows))]
        {
            Command::new("sh")
                .args(["-c", "sleep 30"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn sleeping child")
        }
    }

    #[test]
    fn is_running_preserves_crash_for_poll_after_exit() {
        let mut child = spawn_fast_exit_child();
        let _stdin = child.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(child.try_wait(), Ok(Some(_))));

        let mut deck = DrmDeck::new();
        let tx = DrmStdinMailbox::new();
        deck.child = Some(child);
        deck.stdin_tx = Some(tx);
        deck.last_gen = 7;
        if let Ok(mut g) = deck.state.lock() {
            g.telemetry.playback_gen = 7;
            g.telemetry.playing = true;
            g.telemetry.buffering = true;
        }

        assert!(!deck.is_running());
        let res = deck.poll();
        assert!(!res.telemetry.playing);
        assert!(!res.telemetry.buffering);
        assert!(matches!(res.error, Some((7, _))));
        assert_eq!(deck.last_gen, 0);
        // Subsequent polls must not repeat the error.
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn poll_reports_crash_when_stdout_closed_with_active_gen() {
        let mut deck = DrmDeck::new();
        deck.last_gen = 7;
        if let Ok(mut g) = deck.state.lock() {
            g.telemetry.playback_gen = 7;
            g.telemetry.playing = true;
            g.stdout_closed = true;
        }

        assert!(!deck.is_running());
        let res = deck.poll();
        assert!(!res.telemetry.playing);
        assert!(matches!(res.error, Some((7, _))));
        assert_eq!(deck.last_gen, 0);
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn wedged_child_without_stdin_is_reaped_on_is_running() {
        let child = spawn_sleeping_child();
        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin_tx = None;
        deck.last_gen = 0;

        assert!(!deck.is_running());
        assert!(!deck.has_child());
    }

    #[test]
    fn send_cmd_error_shuts_down_broken_child_and_preserves_crash_gen() {
        let child = spawn_sleeping_child();
        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin_tx = None;
        deck.last_gen = 9;
        let err = deck.send_cmd(&DrmCmd::Play).unwrap_err();
        assert!(err.contains("stdin is not open"));
        assert!(!deck.has_child());
        let res = deck.poll();
        assert!(!res.telemetry.playing);
        assert!(matches!(res.error, Some((9, _))));
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn is_running_without_stdin_preserves_active_gen_for_poll() {
        let child = spawn_sleeping_child();
        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin_tx = None;
        deck.last_gen = 9;

        assert!(!deck.is_running());
        assert!(!deck.has_child());
        let res = deck.poll();
        assert!(!res.telemetry.playing);
        assert!(matches!(res.error, Some((9, _))));
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn send_cmd_stop_failure_does_not_report_unexpected_exit() {
        let child = spawn_sleeping_child();
        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin_tx = None;
        deck.last_gen = 9;

        let _ = deck.send_cmd(&DrmCmd::Stop);
        assert!(!deck.has_child());
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn command_mailbox_coalesces_volume_mute_seek_without_starving_control_cmds() {
        let mailbox = DrmStdinMailbox::new();
        for i in 0..50 {
            mailbox
                .send(
                    &DrmCmd::Volume {
                        volume: (i as f32) / 50.0,
                    },
                    format!(r#"{{"cmd":"volume","volume":{i}}}"#),
                )
                .unwrap();
            mailbox
                .send(
                    &DrmCmd::Mute { muted: i % 2 == 0 },
                    format!(r#"{{"cmd":"mute","muted":{}}}"#, i % 2 == 0),
                )
                .unwrap();
            mailbox
                .send(
                    &DrmCmd::Seek { secs: i as f64 },
                    format!(r#"{{"cmd":"seek","secs":{i}}}"#),
                )
                .unwrap();
        }
        // Control command must still succeed despite 150 rapid drags and drain first.
        mailbox
            .send(&DrmCmd::Pause, r#"{"cmd":"pause"}"#.to_string())
            .unwrap();
        assert_eq!(mailbox.recv().as_deref(), Some(r#"{"cmd":"pause"}"#));
        assert_eq!(
            mailbox.recv().as_deref(),
            Some(r#"{"cmd":"volume","volume":49}"#)
        );
        assert_eq!(
            mailbox.recv().as_deref(),
            Some(r#"{"cmd":"mute","muted":false}"#)
        );
        assert_eq!(
            mailbox.recv().as_deref(),
            Some(r#"{"cmd":"seek","secs":49}"#)
        );

        // Stale seek/volume/mute are cleared when Load or Stop arrives.
        mailbox
            .send(&DrmCmd::Seek { secs: 77.0 }, r#"{"cmd":"seek","secs":77}"#.to_string())
            .unwrap();
        mailbox
            .send(
                &DrmCmd::Volume { volume: 0.2 },
                r#"{"cmd":"volume","volume":0.2}"#.to_string(),
            )
            .unwrap();
        mailbox
            .send(&DrmCmd::Stop, r#"{"cmd":"stop"}"#.to_string())
            .unwrap();
        mailbox.close();
        assert_eq!(mailbox.recv().as_deref(), Some(r#"{"cmd":"stop"}"#));
        assert_eq!(mailbox.recv(), None);

        // Quit bypasses a completely full control queue.
        let full = DrmStdinMailbox::new();
        for _ in 0..DRM_STDIN_QUEUE_CAPACITY {
            full.send(&DrmCmd::Play, r#"{"cmd":"play"}"#.to_string())
                .unwrap();
        }
        assert!(matches!(
            full.send(&DrmCmd::Stop, r#"{"cmd":"stop"}"#.to_string()),
            Err(StdinSendError::Full)
        ));
        full.send(&DrmCmd::Quit, r#"{"cmd":"quit"}"#.to_string())
            .unwrap();
        full.close();
        assert_eq!(full.recv().as_deref(), Some(r#"{"cmd":"quit"}"#));
        assert_eq!(full.recv(), None);
    }

    #[test]
    fn play_from_cue_preserves_cued_duration_and_expected_fallback() {
        let mut deck = DrmDeck::new();
        let tx = DrmStdinMailbox::new();
        let child = spawn_sleeping_child();
        deck.child = Some(child);
        deck.stdin_tx = Some(tx);

        // Case 1: explicit cued duration wins over previous track telemetry and expected fallback.
        if let Ok(mut g) = deck.state.lock() {
            g.telemetry = DrmTelemetry {
                playback_gen: 4,
                playing: true,
                position_secs: 42.0,
                duration_secs: 300.0,
                buffering: false,
            };
            g.active_cue_gen = 5;
            g.pending_cue_expected_duration_secs = Some((5, 180.0));
            // Simulate DrmEvent::Cued with duration 112.71.
            let resolved_dur = 112.71;
            g.cued = Some((5, resolved_dur));
            g.cued_duration_secs = Some((5, resolved_dur));
        }
        deck.play_from_cue(5, 0.8, false, 0.0, &CrossfadeCurve::Smooth)
            .unwrap();
        assert_eq!(deck.poll().telemetry.duration_secs, 112.71);

        // Case 2: cued before Cued event arrives falls back to expected_duration_ms.
        if let Ok(mut g) = deck.state.lock() {
            g.active_cue_gen = 6;
            g.cued = None;
            g.cued_duration_secs = None;
            g.pending_cue_expected_duration_secs = Some((6, 95.5));
        }
        deck.play_from_cue(6, 0.8, false, 0.0, &CrossfadeCurve::Smooth)
            .unwrap();
        assert_eq!(deck.poll().telemetry.duration_secs, 95.5);

        // Case 3: play_from_cue with no cued or expected duration for gen 7 does not inherit gen 6.
        deck.play_from_cue(7, 0.8, false, 0.0, &CrossfadeCurve::Smooth)
            .unwrap();
        assert_eq!(deck.poll().telemetry.duration_secs, 0.0);

        deck.shutdown();
    }

    #[test]
    fn stop_idle_falls_back_to_shutdown_when_stop_cannot_be_delivered() {
        let mut deck = DrmDeck::new();
        let tx = DrmStdinMailbox::new();
        for _ in 0..DRM_STDIN_QUEUE_CAPACITY {
            tx.send(&DrmCmd::Play, r#"{"cmd":"play"}"#.to_string())
                .unwrap();
        }
        deck.child = Some(spawn_sleeping_child());
        deck.stdin_tx = Some(tx);
        deck.last_gen = 11;

        deck.stop_idle();
        assert!(!deck.has_child());
        assert_eq!(deck.poll().error, None);
    }

    #[test]
    fn parses_temp_dir_owner_pids_and_skips_active_instance() {
        assert_eq!(
            parse_temp_dir_owner_pid("sc-desktop-drm-wv2-12345-999999-1"),
            Some(12345)
        );
        assert_eq!(
            parse_temp_dir_owner_pid("sc-desktop-wv2-999999-67890-2"),
            Some(67890)
        );
        assert_eq!(parse_temp_dir_owner_pid("sc-desktop-wv2-onlyone"), None);
        assert_eq!(parse_temp_dir_owner_pid("unrelated-123"), None);

        let root = std::env::temp_dir().join(format!(
            "sc-drm-sweep-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let own_drm = root.join(format!("sc-desktop-drm-wv2-{}-100-1", std::process::id()));
        let own_wv2 = root.join(format!("sc-desktop-wv2-100-{}-2", std::process::id()));
        let dead_drm = root.join("sc-desktop-drm-wv2-99999999-100-1");
        let dead_wv2 = root.join("sc-desktop-wv2-100-99999999-2");
        let bad_name = root.join("sc-desktop-wv2-notapid");
        for d in [&own_drm, &own_wv2, &dead_drm, &dead_wv2, &bad_name] {
            std::fs::create_dir_all(d).unwrap();
        }
        assert!(is_process_dead(99_999_999));
        assert!(!is_process_dead(std::process::id()));
        sweep_stale_drm_temp_dirs_in(&root, Duration::from_secs(0));
        assert!(own_drm.exists());
        assert!(own_wv2.exists());
        assert!(bad_name.exists());
        assert!(!dead_drm.exists());
        assert!(!dead_wv2.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
