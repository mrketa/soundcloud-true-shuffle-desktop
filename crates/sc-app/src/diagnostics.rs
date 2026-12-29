use std::backtrace::Backtrace;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOG_FILE_NAME: &str = "sc-desktop-player.log";
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LOG_FILES: usize = 5;
const MAX_RETAINED_REPORTS: usize = 10;
const MAX_RETAINED_CRASHES: usize = 10;
const MAX_LOG_RING_LINES: usize = 400;
const MAX_ERROR_RING_ENTRIES: usize = 25;
const MAX_BREADCRUMBS: usize = 40;
const MAX_CRASH_EXCERPT_CHARS: usize = 6000;
const MAX_MARKDOWN_LOG_LINES: usize = 80;

const SENSITIVE_KEYS: &[&str] = &[
    "oauth_refresh_token",
    "track_authorization",
    "x-datadome-clientid",
    "sc_session_id",
    "script_api_token",
    "refresh_token",
    "secret_token",
    "access_token",
    "oauth_token",
    "key-pair-id",
    "sc_session",
    "signature",
    "datadome",
    "policy",
];

const SENSITIVE_HEADER_PREFIXES: &[&str] = &[
    "authorization:",
    "proxy-authorization:",
    "cookie:",
    "set-cookie:",
    "x-datadome-clientid:",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Fatal => "FATAL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorEntry {
    pub seq: u64,
    pub elapsed: String,
    pub category: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct AppDiagnosticSnapshot {
    pub app_version: String,
    pub portable_mode: bool,
    pub language: String,
    pub theme: String,
    pub signed_in: bool,
    pub playback_backend: String,
    pub playing: bool,
    pub track_id: Option<u64>,
    pub track_is_drm: bool,
    pub audio_device_name: Option<String>,
    pub sample_rate: u32,
    pub active_deck: u8,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub crossfade_active: bool,
    pub swap_pending: bool,
    pub underruns: u64,
    pub stream_errors: u64,
    pub crossfades_completed: u64,
    pub drm_running: bool,
    pub dj_voice_enabled: bool,
    pub dj_voice_status: String,
    pub eq_enabled: bool,
    pub normalize_enabled: bool,
    pub crossfade_enabled: bool,
    pub crossfade_secs: f32,
    pub queue_len: usize,
    pub playlists_count: usize,
    pub likes_count: usize,
    pub last_error: Option<String>,
    pub autostart_enabled: bool,
}

struct RollingLogFile {
    dir: PathBuf,
    writer: Option<BufWriter<File>>,
    bytes_written: u64,
}

const MAX_DIAG_MSG_CHARS: usize = 4_096;

fn clip_diag_msg(s: String) -> String {
    if s.chars().count() <= MAX_DIAG_MSG_CHARS {
        return s;
    }
    s.chars().take(MAX_DIAG_MSG_CHARS).collect()
}

impl RollingLogFile {
    fn open(dir: &Path) -> Option<Self> {
        fs::create_dir_all(dir).ok()?;
        let path = dir.join(LOG_FILE_NAME);
        let existing_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if existing_len >= MAX_LOG_FILE_BYTES {
            rotate_log_files(dir);
        }
        let path_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some(Self {
            dir: dir.to_path_buf(),
            writer: Some(BufWriter::new(file)),
            bytes_written: path_len,
        })
    }

    fn write_line(&mut self, line: &str, flush_now: bool) {
        let needed = line.len() as u64 + 1;
        if self.bytes_written.saturating_add(needed) > MAX_LOG_FILE_BYTES {
            if let Some(mut w) = self.writer.take() {
                let _ = w.flush();
            }
            rotate_log_files(&self.dir);
            let path = self.dir.join(LOG_FILE_NAME);
            self.bytes_written = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            self.writer = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok()
                .map(BufWriter::new);
        } else if self.writer.is_none() {
            let path = self.dir.join(LOG_FILE_NAME);
            self.bytes_written = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            self.writer = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok()
                .map(BufWriter::new);
        }
        if let Some(w) = self.writer.as_mut() {
            if w.write_all(line.as_bytes()).is_ok() && w.write_all(b"\n").is_ok() {
                self.bytes_written = self.bytes_written.saturating_add(needed);
            }
            if flush_now {
                let _ = w.flush();
            }
        }
    }

    fn flush(&mut self) {
        if let Some(w) = self.writer.as_mut() {
            let _ = w.flush();
        }
    }
}

struct DiagnosticsInner {
    started_at: Instant,
    logs_dir: Option<PathBuf>,
    file: Option<RollingLogFile>,
    log_ring: VecDeque<String>,
    error_ring: VecDeque<ErrorEntry>,
    breadcrumbs: VecDeque<String>,
    last_crash_path: Option<PathBuf>,
}

impl Default for DiagnosticsInner {
    fn default() -> Self {
        Self {
            started_at: Instant::now(),
            logs_dir: None,
            file: None,
            log_ring: VecDeque::with_capacity(MAX_LOG_RING_LINES),
            error_ring: VecDeque::with_capacity(MAX_ERROR_RING_ENTRIES),
            breadcrumbs: VecDeque::with_capacity(MAX_BREADCRUMBS),
            last_crash_path: None,
        }
    }
}

static STATE: OnceLock<Mutex<DiagnosticsInner>> = OnceLock::new();
static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();
static WARN_COUNT: AtomicU64 = AtomicU64::new(0);
static ERROR_COUNT: AtomicU64 = AtomicU64::new(0);

fn state() -> &'static Mutex<DiagnosticsInner> {
    STATE.get_or_init(|| Mutex::new(DiagnosticsInner::default()))
}

pub fn init(data_dir: &Path) {
    let dir = data_dir.join("logs");
    let _ = fs::create_dir_all(&dir);
    prune_prefixed_files(&dir, "bug-report-", ".txt", MAX_RETAINED_REPORTS);
    prune_prefixed_files(&dir, "crash-", ".log", MAX_RETAINED_CRASHES);
    let last_crash = newest_prefixed_file(&dir, "crash-", ".log");
    let rolling = RollingLogFile::open(&dir);

    if let Ok(mut g) = state().lock() {
        g.logs_dir = Some(dir);
        g.file = rolling;
        g.last_crash_path = last_crash.clone();
    }

    if let Some(path) = last_crash {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "crash.log".to_string());
        warn("startup", format!("previous crash report detected: {name}"));
    }
}

pub fn logs_dir() -> Option<PathBuf> {
    state().lock().ok().and_then(|g| g.logs_dir.clone())
}

pub fn warn_count() -> u64 {
    WARN_COUNT.load(Ordering::Relaxed)
}

pub fn error_count() -> u64 {
    ERROR_COUNT.load(Ordering::Relaxed)
}

pub fn recent_errors_since(after_seq: u64, limit: usize) -> Vec<ErrorEntry> {
    if limit == 0 {
        return Vec::new();
    }
    state()
        .lock()
        .map(|g| {
            g.error_ring
                .iter()
                .rev()
                .filter(|e| e.seq > after_seq)
                .take(limit)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub fn last_error_summary_since(after_seq: u64) -> Option<String> {
    state().lock().ok().and_then(|g| {
        g.error_ring
            .back()
            .filter(|e| e.seq > after_seq)
            .map(|e| format!("[{}] {}", e.category, e.message))
    })
}

pub fn flush() {
    if let Ok(mut g) = state().lock()
        && let Some(f) = g.file.as_mut()
    {
        f.flush();
    }
}

pub fn record_breadcrumb(event: impl Into<String>) {
    let cleaned = clip_diag_msg(sanitize_single_line(&redact_secrets(&event.into())));
    if cleaned.is_empty() {
        return;
    }
    if let Ok(mut g) = state().lock() {
        let elapsed = format_elapsed(g.started_at.elapsed());
        push_capped(
            &mut g.breadcrumbs,
            format!("[+{elapsed}] {cleaned}"),
            MAX_BREADCRUMBS,
        );
    }
}

pub fn log(level: Level, category: &str, message: impl Into<String>) {
    let error_seq = match level {
        Level::Warn => {
            WARN_COUNT.fetch_add(1, Ordering::Relaxed);
            None
        }
        Level::Error | Level::Fatal => Some(ERROR_COUNT.fetch_add(1, Ordering::Relaxed) + 1),
        Level::Info => None,
    };

    let now_utc = format_utc_iso_millis(SystemTime::now());
    let thread_name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    let msg = clip_diag_msg(sanitize_single_line(&redact_secrets(&message.into())));
    let flush_now = matches!(level, Level::Warn | Level::Error | Level::Fatal);

    if let Ok(mut g) = state().lock() {
        let elapsed = format_elapsed(g.started_at.elapsed());
        if let Some(seq) = error_seq {
            push_capped(
                &mut g.error_ring,
                ErrorEntry {
                    seq,
                    elapsed: elapsed.clone(),
                    category: category.to_string(),
                    message: msg.clone(),
                },
                MAX_ERROR_RING_ENTRIES,
            );
        }
        let line = format!(
            "{now_utc} [+{elapsed}] [{}] [{category}] [{thread_name}] {msg}",
            level.as_str()
        );
        push_capped(&mut g.log_ring, line.clone(), MAX_LOG_RING_LINES);
        if let Some(f) = g.file.as_mut() {
            f.write_line(&line, flush_now);
        }
    }
}

pub fn info(category: &str, message: impl Into<String>) {
    log(Level::Info, category, message);
}

pub fn warn(category: &str, message: impl Into<String>) {
    log(Level::Warn, category, message);
}

pub fn error(category: &str, message: impl Into<String>) {
    log(Level::Error, category, message);
}

pub fn fatal(category: &str, message: impl Into<String>) {
    log(Level::Fatal, category, message);
}

pub fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".to_string()
            };
            let location = panic_info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("unnamed").to_string();
            let thread_id = format!("{:?}", thread.id());
            let backtrace = Backtrace::force_capture();
            let now_utc = format_utc_iso_millis(SystemTime::now());
            let stamp = format_utc_compact_stamp(SystemTime::now());

            let report = redact_secrets(&format!(
                "=== SoundCloud True Shuffle Desktop Crash Report ===\n\
                 Timestamp: {now_utc}\n\
                 Version: {}\n\
                 OS: {}\n\
                 Arch: {}\n\
                 Thread: {thread_name} ({thread_id})\n\
                 Location: {location}\n\
                 Message: {payload}\n\n\
                 Backtrace:\n{backtrace}\n",
                env!("CARGO_PKG_VERSION"),
                sc_platform::os_version_string(),
                std::env::consts::ARCH,
            ));

            if let Some(dir) = logs_dir() {
                let _ = fs::create_dir_all(&dir);
                let crash_path = dir.join(format!("crash-{stamp}.log"));
                if let Ok(mut f) = File::create(&crash_path) {
                    let _ = f.write_all(report.as_bytes());
                    let _ = f.flush();
                }
                prune_prefixed_files(&dir, "crash-", ".log", MAX_RETAINED_CRASHES);
                if let Ok(mut g) = state().lock() {
                    g.last_crash_path = Some(crash_path);
                }
            }

            fatal(
                "panic",
                format!("{payload} @ {location} (thread={thread_name})"),
            );
            flush();
            prev(panic_info);
        }));
    });
}

pub fn build_markdown_report(snap: &AppDiagnosticSnapshot) -> String {
    let (uptime, logs, breadcrumbs, crash_excerpt, logs_path_str) =
        collect_report_context(MAX_MARKDOWN_LOG_LINES, true);
    render_report(
        snap,
        &uptime,
        &logs,
        &breadcrumbs,
        crash_excerpt.as_deref(),
        logs_path_str.as_deref(),
        true,
    )
}

pub fn export_report_file(snap: &AppDiagnosticSnapshot) -> Result<PathBuf, String> {
    let dir = logs_dir().ok_or_else(|| "logs directory is not initialized".to_string())?;
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create logs directory: {e}"))?;
    let stamp = format_utc_compact_stamp(SystemTime::now());
    let path = dir.join(format!("bug-report-{stamp}.txt"));
    let (uptime, logs, breadcrumbs, crash_excerpt, logs_path_str) =
        collect_report_context(MAX_LOG_RING_LINES, false);
    let body = render_report(
        snap,
        &uptime,
        &logs,
        &breadcrumbs,
        crash_excerpt.as_deref(),
        logs_path_str.as_deref(),
        false,
    );
    fs::write(&path, body.as_bytes()).map_err(|e| format!("failed to write bug report: {e}"))?;
    prune_prefixed_files(&dir, "bug-report-", ".txt", MAX_RETAINED_REPORTS);
    Ok(path)
}

fn collect_report_context(
    max_logs: usize,
    truncate_crash: bool,
) -> (String, Vec<String>, Vec<String>, Option<String>, Option<String>) {
    let (uptime, logs, breadcrumbs, crash_path, dir_opt) = if let Ok(g) = state().lock() {
        let up = format_elapsed(g.started_at.elapsed());
        let skip = g.log_ring.len().saturating_sub(max_logs);
        let logs: Vec<String> = g.log_ring.iter().skip(skip).cloned().collect();
        let bc: Vec<String> = g.breadcrumbs.iter().cloned().collect();
        (up, logs, bc, g.last_crash_path.clone(), g.logs_dir.clone())
    } else {
        ("00:00.00".to_string(), Vec::new(), Vec::new(), None, None)
    };

    let crash_excerpt = crash_path.and_then(|p| {
        let raw = fs::read_to_string(&p).ok()?;
        let redacted = redact_secrets(&raw);
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "crash.log".to_string());
        if truncate_crash && redacted.chars().count() > MAX_CRASH_EXCERPT_CHARS {
            let suffix: String = redacted
                .chars()
                .rev()
                .take(MAX_CRASH_EXCERPT_CHARS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            Some(format!("File: {name} (truncated)\n...{suffix}"))
        } else {
            Some(format!("File: {name}\n{redacted}"))
        }
    });

    let logs_path_str = dir_opt.map(|d| redact_secrets(&d.to_string_lossy()));
    (uptime, logs, breadcrumbs, crash_excerpt, logs_path_str)
}

fn render_report(
    snap: &AppDiagnosticSnapshot,
    uptime: &str,
    logs: &[String],
    breadcrumbs: &[String],
    crash_excerpt: Option<&str>,
    logs_path: Option<&str>,
    markdown: bool,
) -> String {
    let os_ver = sc_platform::os_version_string();
    let arch = std::env::consts::ARCH;
    let warns = warn_count();
    let errors = error_count();
    let version = if snap.app_version.is_empty() {
        env!("CARGO_PKG_VERSION")
    } else {
        snap.app_version.as_str()
    };
    let track_id = snap
        .track_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "none".to_string());
    let device = snap
        .audio_device_name
        .as_deref()
        .map(redact_secrets)
        .unwrap_or_else(|| "system default".to_string());
    let last_err = snap
        .last_error
        .as_deref()
        .map(redact_secrets)
        .unwrap_or_else(|| "none".to_string());
    let logs_dir_label = logs_path.unwrap_or("uninitialized");

    let mut out = String::with_capacity(4096);
    if markdown {
        out.push_str("### SoundCloud True Shuffle Desktop — Diagnostic Report\n\n");
        out.push_str(&format!(
            "- **Version:** `{version}` (portable: `{}`)\n\
             - **OS / Arch:** `{os_ver}` (`{arch}`)\n\
             - **Uptime:** `{uptime}` | **Warnings:** `{warns}` | **Errors:** `{errors}`\n\
             - **Locale / Theme:** `{}` / `{}` | **Autostart:** `{}`\n\
             - **Signed in:** `{}` | **Logs dir:** `{logs_dir_label}`\n\
             - **Playback:** backend=`{}` playing=`{}` track_id=`{track_id}` drm=`{}` drm_helper_running=`{}`\n\
             - **Audio Engine:** device=`{device}` rate=`{} Hz` deck=`{}` pos=`{:.1}s/{:.1}s` xfade_active=`{}` swap_pending=`{}` underruns=`{}` stream_errors=`{}` crossfades=`{}`\n\
             - **Audio Settings:** eq=`{}` normalize=`{}` crossfade=`{}` ({:.1}s)\n\
             - **AI DJ Voice:** enabled=`{}` status=`{}`\n\
             - **Library:** queue=`{}` playlists=`{}` likes=`{}`\n\
             - **Last Error:** `{last_err}`\n\n",
            snap.portable_mode,
            snap.language,
            snap.theme,
            snap.autostart_enabled,
            snap.signed_in,
            snap.playback_backend,
            snap.playing,
            snap.track_is_drm,
            snap.drm_running,
            snap.sample_rate,
            snap.active_deck,
            snap.position_secs,
            snap.duration_secs,
            snap.crossfade_active,
            snap.swap_pending,
            snap.underruns,
            snap.stream_errors,
            snap.crossfades_completed,
            snap.eq_enabled,
            snap.normalize_enabled,
            snap.crossfade_enabled,
            snap.crossfade_secs,
            snap.dj_voice_enabled,
            redact_secrets(&snap.dj_voice_status),
            snap.queue_len,
            snap.playlists_count,
            snap.likes_count,
        ));
    } else {
        out.push_str("=== SoundCloud True Shuffle Desktop — Full Diagnostic Report ===\n");
        out.push_str(&format!(
            "Version: {version} (portable: {})\n\
             OS / Arch: {os_ver} ({arch})\n\
             Uptime: {uptime} | Warnings: {warns} | Errors: {errors}\n\
             Locale / Theme: {} / {} | Autostart: {}\n\
             Signed in: {} | Logs dir: {logs_dir_label}\n\
             Playback: backend={} playing={} track_id={track_id} drm={} drm_helper_running={}\n\
             Audio Engine: device={device} rate={} Hz deck={} pos={:.1}s/{:.1}s xfade_active={} swap_pending={} underruns={} stream_errors={} crossfades={}\n\
             Audio Settings: eq={} normalize={} crossfade={} ({:.1}s)\n\
             AI DJ Voice: enabled={} status={}\n\
             Library: queue={} playlists={} likes={}\n\
             Last Error: {last_err}\n\n",
            snap.portable_mode,
            snap.language,
            snap.theme,
            snap.autostart_enabled,
            snap.signed_in,
            snap.playback_backend,
            snap.playing,
            snap.track_is_drm,
            snap.drm_running,
            snap.sample_rate,
            snap.active_deck,
            snap.position_secs,
            snap.duration_secs,
            snap.crossfade_active,
            snap.swap_pending,
            snap.underruns,
            snap.stream_errors,
            snap.crossfades_completed,
            snap.eq_enabled,
            snap.normalize_enabled,
            snap.crossfade_enabled,
            snap.crossfade_secs,
            snap.dj_voice_enabled,
            redact_secrets(&snap.dj_voice_status),
            snap.queue_len,
            snap.playlists_count,
            snap.likes_count,
        ));
    }

    if let Some(crash) = crash_excerpt {
        if markdown {
            out.push_str("<details>\n<summary>Latest Crash Report</summary>\n\n```text\n");
            out.push_str(crash);
            out.push_str("\n```\n</details>\n\n");
        } else {
            out.push_str("--- Latest Crash Report ---\n");
            out.push_str(crash);
            out.push_str("\n\n");
        }
    }

    if !breadcrumbs.is_empty() {
        if markdown {
            out.push_str("<details>\n<summary>Breadcrumbs (");
            out.push_str(&breadcrumbs.len().to_string());
            out.push_str(")</summary>\n\n```text\n");
            for b in breadcrumbs {
                out.push_str(b);
                out.push('\n');
            }
            out.push_str("```\n</details>\n\n");
        } else {
            out.push_str("--- Breadcrumbs ---\n");
            for b in breadcrumbs {
                out.push_str(b);
                out.push('\n');
            }
            out.push('\n');
        }
    }

    if markdown {
        out.push_str("<details>\n<summary>Recent Logs (");
        out.push_str(&logs.len().to_string());
        out.push_str(")</summary>\n\n```text\n");
        for l in logs {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str("```\n</details>\n");
    } else {
        out.push_str("--- Logs ---\n");
        for l in logs {
            out.push_str(l);
            out.push('\n');
        }
    }

    out
}

pub fn redact_secrets(input: &str) -> String {
    let s = redact_header_lines(input);
    let s = redact_auth_schemes(&s);
    let s = redact_sensitive_kv(&s);
    let s = redact_jwts(&s);
    redact_home_paths(&s)
}

fn redact_header_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.split_inclusive('\n') {
        let line_no_nl = line.strip_suffix('\n').unwrap_or(line);
        let nl = if line.ends_with('\n') { "\n" } else { "" };
        let cr_stripped = line_no_nl.strip_suffix('\r').unwrap_or(line_no_nl);
        let cr = if line_no_nl.ends_with('\r') { "\r" } else { "" };

        let lower = cr_stripped.to_ascii_lowercase();
        let mut matched_prefix = None;
        for prefix in SENSITIVE_HEADER_PREFIXES {
            if let Some(pos) = lower.find(prefix) {
                let valid_boundary = pos == 0
                    || !cr_stripped.as_bytes()[pos - 1].is_ascii_alphanumeric()
                        && cr_stripped.as_bytes()[pos - 1] != b'-';
                if valid_boundary {
                    matched_prefix = Some(pos + prefix.len());
                    break;
                }
            }
        }
        if let Some(colon_end) = matched_prefix {
            out.push_str(&cr_stripped[..colon_end]);
            out.push_str(" [REDACTED]");
        } else {
            out.push_str(cr_stripped);
        }
        out.push_str(cr);
        out.push_str(nl);
    }
    out
}

fn redact_auth_schemes(input: &str) -> String {
    let mut cur = input.to_string();
    for scheme in ["Bearer ", "bearer ", "OAuth ", "oauth "] {
        let mut out = String::with_capacity(cur.len());
        let mut rest = cur.as_str();
        while let Some(pos) = rest.find(scheme) {
            let valid_start = pos == 0
                || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric();
            out.push_str(&rest[..pos]);
            out.push_str(scheme);
            let after = &rest[pos + scheme.len()..];
            if valid_start {
                let tok_end = after
                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | ',' | ')' | ']'))
                    .unwrap_or(after.len());
                if tok_end > 0 {
                    out.push_str("[REDACTED]");
                    rest = &after[tok_end..];
                    continue;
                }
            }
            rest = after;
        }
        out.push_str(rest);
        cur = out;
    }
    cur
}

fn redact_sensitive_kv(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let mut matched_len = None;
        let prev_ok = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if prev_ok {
            for key in SENSITIVE_KEYS {
                let kb = key.as_bytes();
                if i + kb.len() <= lower_bytes.len()
                    && &lower_bytes[i..i + kb.len()] == kb
                {
                    let mut j = i + kb.len();
                    let quoted_key = j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'');
                    if quoted_key {
                        j += 1;
                    }
                    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                        matched_len = Some(j + 1);
                        break;
                    }
                }
            }
        }

        if let Some(after_sep) = matched_len {
            out.push_str(&input[i..after_sep]);
            let mut j = after_sep;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                out.push(bytes[j] as char);
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let q = bytes[j];
                out.push(q as char);
                j += 1;
                let mut end = j;
                while end < bytes.len() && bytes[end] != q && bytes[end] != b'\n' && bytes[end] != b'\r' {
                    end += 1;
                }
                if end > j {
                    out.push_str("[REDACTED]");
                }
                i = end;
            } else {
                let mut end = j;
                while end < bytes.len()
                    && !matches!(
                        bytes[end],
                        b'&' | b';' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b')' | b']' | b'}'
                    )
                {
                    end += 1;
                }
                if end > j {
                    out.push_str("[REDACTED]");
                }
                i = end;
            }
        } else {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    out
}

fn redact_jwts(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let prev_ok = i == 0 || !is_jwt_char(bytes[i - 1]);
        if prev_ok && bytes[i..].starts_with(b"eyJ") {
            let mut end = i;
            let mut dots = 0;
            let mut seg_lens = [0usize; 3];
            while end < bytes.len() {
                let b = bytes[end];
                if b == b'.' {
                    if dots >= 2 {
                        break;
                    }
                    dots += 1;
                    end += 1;
                } else if is_jwt_char(b) {
                    seg_lens[dots] += 1;
                    end += 1;
                } else {
                    break;
                }
            }
            if dots == 2 && seg_lens[0] >= 8 && seg_lens[1] >= 8 && seg_lens[2] >= 4 {
                out.push_str("[REDACTED_JWT]");
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn is_jwt_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn redact_home_paths(input: &str) -> String {
    let mut cur = redact_win_users(input);
    cur = redact_unix_home_prefix(&cur, "/Users/", &["Shared"]);
    cur = redact_unix_home_prefix(&cur, "/home/", &[]);
    cur
}

fn redact_win_users(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 9 <= bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
            && bytes[i + 3..i + 8].eq_ignore_ascii_case(b"users")
            && (bytes[i + 8] == b'\\' || bytes[i + 8] == b'/')
        {
            let prefix_end = i + 9;
            let mut end = prefix_end;
            while end < bytes.len()
                && !matches!(bytes[end], b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'')
            {
                end += 1;
            }
            if end > prefix_end {
                let user = &input[prefix_end..end];
                let skip = ["public", "default", "default user", "all users"]
                    .iter()
                    .any(|s| user.eq_ignore_ascii_case(s));
                out.push_str(&input[i..prefix_end]);
                if skip {
                    out.push_str(user);
                } else {
                    out.push_str("<USER>");
                }
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_unix_home_prefix(input: &str, prefix: &str, skip_names: &[&str]) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let valid_start = pos == 0
            || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric();
        out.push_str(&rest[..pos + prefix.len()]);
        let after = &rest[pos + prefix.len()..];
        if valid_start {
            let end = after
                .find(|c: char| matches!(c, '/' | '\\' | ' ' | '\t' | '\r' | '\n' | '"' | '\'' | ':' | ','))
                .unwrap_or(after.len());
            if end > 0 {
                let user = &after[..end];
                if skip_names.iter().any(|s| user.eq_ignore_ascii_case(s)) {
                    out.push_str(user);
                } else {
                    out.push_str("<USER>");
                }
                rest = &after[end..];
                continue;
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn sanitize_single_line(s: &str) -> String {
    s.replace('\r', " ").replace('\n', " | ").trim().to_string()
}

fn push_capped<T>(deque: &mut VecDeque<T>, item: T, max: usize) {
    if deque.len() >= max {
        deque.pop_front();
    }
    deque.push_back(item);
}

fn rotate_log_files(dir: &Path) {
    let oldest = dir.join(format!("{LOG_FILE_NAME}.{}", MAX_LOG_FILES - 1));
    let _ = fs::remove_file(&oldest);
    for idx in (1..MAX_LOG_FILES - 1).rev() {
        let src = dir.join(format!("{LOG_FILE_NAME}.{idx}"));
        let dst = dir.join(format!("{LOG_FILE_NAME}.{}", idx + 1));
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    let current = dir.join(LOG_FILE_NAME);
    if current.exists() {
        let _ = fs::rename(&current, dir.join(format!("{LOG_FILE_NAME}.1")));
    }
}

fn prune_prefixed_files(dir: &Path, prefix: &str, suffix: &str, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut matches: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
        })
        .collect();
    // Timestamps in filenames sort chronologically in lexicographic order.
    matches.sort();
    while matches.len() > keep {
        if let Some(oldest) = matches.first().cloned() {
            let _ = fs::remove_file(oldest);
            matches.remove(0);
        }
    }
}

fn newest_prefixed_file(dir: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
        })
        .max()
}

fn format_elapsed(d: Duration) -> String {
    let total_cs = d.as_millis() / 10;
    let cs = total_cs % 100;
    let total_secs = total_cs / 100;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{cs:02}")
}

fn format_utc_iso_millis(time: SystemTime) -> String {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (y, m, d, hh, mm, ss) = unix_secs_to_utc(dur.as_secs() as i64);
    let ms = dur.subsec_millis();
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

fn format_utc_compact_stamp(time: SystemTime) -> String {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (y, m, d, hh, mm, ss) = unix_secs_to_utc(dur.as_secs() as i64);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

// Howard Hinnant's civil_from_days algorithm (zero external time crate).
fn unix_secs_to_utc(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    (year, m as u32, d as u32, hh, mm, ss)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_headers_cookies_and_home_paths() {
        let sample = concat!(
            "Authorization: Bearer eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.sig9876\n",
            "Cookie: oauth_token=secret123; datadome=dd_abc; sc_session=sess_xyz\n",
            "https://cf-hls-media.sndcdn.com/playlist.m3u8?Policy=abc&Signature=def&Key-Pair-Id=K123&track_authorization=ta_999\n",
            "{\"oauth_refresh_token\":\"rt_secret\",\"access_token\":\"at_secret\"}\n",
            "script_api_token=abc123def\n",
            r"opened C:\Users\MaxMustermann\AppData\Local\sc-desktop-player\logs and /home/alice/.config and /Users/Bob/Library",
        );
        let red = redact_secrets(sample);
        assert!(!red.contains("eyJhbGciOiJSUzI1NiJ9"));
        assert!(!red.contains("secret123"));
        assert!(!red.contains("dd_abc"));
        assert!(!red.contains("sess_xyz"));
        assert!(!red.contains("Policy=abc"));
        assert!(!red.contains("Signature=def"));
        assert!(!red.contains("Key-Pair-Id=K123"));
        assert!(!red.contains("ta_999"));
        assert!(!red.contains("rt_secret"));
        assert!(!red.contains("at_secret"));
        assert!(!red.contains("abc123def"));
        assert!(red.contains("script_api_token=[REDACTED]"));
        assert!(!red.contains("MaxMustermann"));
        assert!(!red.contains("alice"));
        assert!(!red.contains("Bob"));
        assert!(red.contains("<USER>"));
        assert!(red.contains("[REDACTED]"));

        // Standalone JWT outside headers
        let jwt = "bad token eyJhbGciOiJIUzI1NiJ9.eyJ1c2VyX2lkIjo0Mn0.abcd1234";
        assert!(redact_secrets(jwt).contains("[REDACTED_JWT]"));
    }

    #[test]
    fn formats_utc_timestamps_accurately() {
        assert_eq!(unix_secs_to_utc(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(unix_secs_to_utc(1_709_164_800), (2024, 2, 29, 0, 0, 0));
        let ts = UNIX_EPOCH + Duration::from_millis(1_709_164_800_123);
        assert_eq!(format_utc_iso_millis(ts), "2024-02-29T00:00:00.123Z");
    }

    #[test]
    fn rotates_and_prunes_log_files() {
        let dir = std::env::temp_dir().join(format!(
            "sc-diag-rotate-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        fs::write(dir.join(LOG_FILE_NAME), b"gen0").unwrap();
        rotate_log_files(&dir);
        assert!(dir.join(format!("{LOG_FILE_NAME}.1")).exists());
        assert!(!dir.join(LOG_FILE_NAME).exists());

        for i in 0..14 {
            fs::write(dir.join(format!("bug-report-20260101-0000{i:02}.txt")), b"x").unwrap();
        }
        prune_prefixed_files(&dir, "bug-report-", ".txt", 10);
        let kept = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("bug-report-"))
            .count();
        assert_eq!(kept, 10);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_ring_buffer_and_renders_markdown_report() {
        let mut dq = VecDeque::new();
        for i in 0..60 {
            push_capped(&mut dq, format!("bc-{i}"), MAX_BREADCRUMBS);
        }
        assert_eq!(dq.len(), MAX_BREADCRUMBS);
        assert_eq!(dq.front().map(String::as_str), Some("bc-20"));

        let snap = AppDiagnosticSnapshot {
            app_version: "0.1.0".to_string(),
            language: "de".to_string(),
            theme: "Studio Matte".to_string(),
            signed_in: true,
            playback_backend: "native".to_string(),
            sample_rate: 48000,
            last_error: Some("https://x?oauth_token=topsecret".to_string()),
            ..Default::default()
        };
        let md = render_report(
            &snap,
            "01:02.34",
            &["line1".to_string()],
            &["bc1".to_string()],
            None,
            Some("C:\\Users\\<USER>\\logs"),
            true,
        );
        assert!(md.contains("SoundCloud True Shuffle Desktop — Diagnostic Report"));
        assert!(!md.contains("topsecret"));
        assert!(md.contains("<details>"));
        assert!(md.contains("48000 Hz"));
    }

    #[test]
    fn tracks_recent_errors_newest_first_with_redaction_and_seq_filter() {
        let mut inner = DiagnosticsInner::default();
        let mut next_seq = 0u64;
        let push_err = |inner: &mut DiagnosticsInner,
                        seq: &mut u64,
                        category: &str,
                        message: &str| {
            *seq += 1;
            let msg = sanitize_single_line(&redact_secrets(message));
            push_capped(
                &mut inner.error_ring,
                ErrorEntry {
                    seq: *seq,
                    elapsed: format_elapsed(inner.started_at.elapsed()),
                    category: category.to_string(),
                    message: msg,
                },
                MAX_ERROR_RING_ENTRIES,
            );
        };
        let recent_since = |inner: &DiagnosticsInner, after_seq: u64, limit: usize| {
            if limit == 0 {
                return Vec::new();
            }
            inner
                .error_ring
                .iter()
                .rev()
                .filter(|e| e.seq > after_seq)
                .take(limit)
                .cloned()
                .collect::<Vec<_>>()
        };
        let last_summary_since = |inner: &DiagnosticsInner, after_seq: u64| {
            inner
                .error_ring
                .back()
                .filter(|e| e.seq > after_seq)
                .map(|e| format!("[{}] {}", e.category, e.message))
        };

        let base = next_seq;
        push_err(
            &mut inner,
            &mut next_seq,
            "test-cat-a",
            "first failure oauth_token=secret_err_test",
        );
        push_err(&mut inner, &mut next_seq, "test-cat-b", "second failure");

        let entries = recent_since(&inner, base, 10);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].category, "test-cat-b");
        assert_eq!(entries[0].message, "second failure");
        assert_eq!(entries[1].category, "test-cat-a");
        assert!(entries[1].message.contains("[REDACTED]"));
        assert!(!entries[1].message.contains("secret_err_test"));
        assert!(entries[0].seq > entries[1].seq);

        let summary = last_summary_since(&inner, base).unwrap();
        assert_eq!(summary, "[test-cat-b] second failure");

        let latest = next_seq;
        assert!(recent_since(&inner, latest, 10).is_empty());
        assert!(last_summary_since(&inner, latest).is_none());
    }
}
