use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use url::Url;

use crate::{AuthError, AuthSession, CredentialStore};

const MAX_HELPER_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_HELPER_STDERR_BYTES: usize = 64 * 1024;
const MAX_HELPER_STDERR_ERROR_CHARS: usize = 800;
const WEBVIEW2_POLL_INTERVAL: Duration = Duration::from_millis(750);
const HELPER_TIMEOUT_GRACE_SECS: u64 = 15;
static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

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
    const PR_SET_PDEATHSIG: std::ffi::c_int = 1;
    const SIGTERM: std::ffi::c_int = 15;
    unsafe extern "C" {
        fn prctl(option: std::ffi::c_int, ...) -> std::ffi::c_int;
        fn getpid() -> i32;
        fn getppid() -> i32;
        fn raise(sig: std::ffi::c_int) -> std::ffi::c_int;
    }
    let parent_pid = unsafe { getpid() };
    // Safety: pre_exec only invokes async-signal-safe syscalls (prctl, getppid, raise).
    unsafe {
        cmd.pre_exec(move || {
            if prctl(PR_SET_PDEATHSIG, SIGTERM as std::ffi::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if getppid() != parent_pid {
                raise(SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_child_deathsig(_cmd: &mut Command) {}

fn helper_wall_timeout(timeout_secs: u64) -> Duration {
    Duration::from_secs(timeout_secs.max(10).saturating_add(HELPER_TIMEOUT_GRACE_SECS))
}

#[derive(Debug, Clone)]
pub struct HelperRunResult {
    pub session: AuthSession,
    pub peak_webview2_procs: usize,
    pub residual_webview2_procs: usize,
    pub profile_cleaned: bool,
    pub summary_json: String,
    pub stderr_tail: String,
}

pub trait InteractiveAuthLauncher: Send + Sync {
    fn sign_in(&self, timeout_secs: u64) -> Result<HelperRunResult, AuthError>;
    fn open_user_action(
        &self,
        soundcloud_url: &str,
        title: &str,
        timeout_secs: u64,
    ) -> Result<HelperRunResult, AuthError>;
}

pub fn validate_soundcloud_action_url(raw: &str) -> Result<Url, AuthError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| AuthError::InvalidActionUrl(e.to_string()))?;
    if parsed.scheme() != "https" {
        return Err(AuthError::InvalidActionUrl(
            "URL must use https:// scheme".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AuthError::InvalidActionUrl(
            "URL must not contain embedded credentials".to_string(),
        ));
    }
    if parsed.port().is_some() {
        return Err(AuthError::InvalidActionUrl(
            "URL must not specify a non-default port".to_string(),
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    if !host.eq_ignore_ascii_case("soundcloud.com")
        && !host.eq_ignore_ascii_case("www.soundcloud.com")
    {
        return Err(AuthError::InvalidActionUrl(format!(
            "host must be soundcloud.com or www.soundcloud.com (got '{host}')"
        )));
    }
    Ok(parsed)
}

pub struct WindowsWebViewHelperLauncher<S: CredentialStore> {
    store: S,
    helper_exe: Option<PathBuf>,
}

impl<S: CredentialStore> WindowsWebViewHelperLauncher<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            helper_exe: None,
        }
    }

    pub fn with_helper_exe(store: S, helper_exe: PathBuf) -> Self {
        Self {
            store,
            helper_exe: Some(helper_exe),
        }
    }

    fn resolve_helper_exe(&self) -> Result<PathBuf, AuthError> {
        if let Some(path) = &self.helper_exe {
            if path.exists() {
                return Ok(path.clone());
            }
            return Err(AuthError::Helper(format!(
                "configured helper not found: {}",
                path.display()
            )));
        }
        let current = std::env::current_exe()
            .map_err(|e| AuthError::Helper(format!("failed to get current exe: {e}")))?;
        let helper_name = if cfg!(windows) {
            "sc-login-helper.exe"
        } else {
            "sc-login-helper"
        };
        let sibling = current
            .parent()
            .ok_or_else(|| AuthError::Helper("current exe has no parent directory".to_string()))?
            .join(helper_name);
        if sibling.exists() {
            Ok(sibling)
        } else {
            Err(AuthError::Helper(format!(
                "sibling {helper_name} not found at {}",
                sibling.display()
            )))
        }
    }

    fn run_helper(
        &self,
        action_url: Option<&str>,
        title: Option<&str>,
        timeout_secs: u64,
    ) -> Result<HelperRunResult, AuthError> {
        let helper_exe = self.resolve_helper_exe()?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let pid = std::process::id();
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_dir = std::env::temp_dir().join(format!("sc-desktop-wv2-{stamp}-{pid}-{seq}"));
        std::fs::create_dir_all(&temp_dir)
            .map_err(|e| AuthError::Helper(format!("failed to create temp profile: {e}")))?;

        let baseline = list_webview2_pids();
        let mut cmd = Command::new(&helper_exe);
        cmd.arg("--user-data-dir")
            .arg(&temp_dir)
            .arg("--timeout-secs")
            .arg(timeout_secs.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(url) = action_url {
            cmd.arg("--action-url").arg(url);
        }
        if let Some(t) = title {
            cmd.arg(format!("--window-title={t}"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        configure_child_deathsig(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = remove_dir_with_retries(&temp_dir);
                return Err(AuthError::Helper(format!("failed to spawn helper: {e}")));
            }
        };
        attach_child_to_kill_job(&child);

        // Drain stdout and stderr concurrently with bounded buffers to prevent pipe deadlocks.
        let stdout_pipe = child.stdout.take();
        let stdout_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut stdout) = stdout_pipe {
                let mut chunk = [0u8; 8192];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if buf.len() < MAX_HELPER_STDOUT_BYTES {
                                let remaining = MAX_HELPER_STDOUT_BYTES - buf.len();
                                buf.extend_from_slice(&chunk[..n.min(remaining)]);
                            }
                        }
                    }
                }
            }
            buf
        });

        let stderr_pipe = child.stderr.take();
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut stderr) = stderr_pipe {
                let mut chunk = [0u8; 4096];
                loop {
                    match stderr.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.len() > MAX_HELPER_STDERR_BYTES {
                                let drop_n = buf.len() - MAX_HELPER_STDERR_BYTES;
                                buf.drain(..drop_n);
                            }
                        }
                    }
                }
            }
            buf
        });

        let mut peak_new = 0usize;
        let mut last_poll: Option<Instant> = None;
        let wall_timeout = helper_wall_timeout(timeout_secs);
        let wall_deadline = Instant::now() + wall_timeout;
        let status = loop {
            if last_poll.is_none_or(|t| t.elapsed() >= WEBVIEW2_POLL_INTERVAL) {
                last_poll = Some(Instant::now());
                let current = list_webview2_pids();
                let spawned = current.difference(&baseline).count();
                if spawned > peak_new {
                    peak_new = spawned;
                }
            }
            match child.try_wait() {
                Ok(Some(exit)) => break exit,
                Ok(None) => {
                    if Instant::now() >= wall_deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_thread.join();
                        let _ = stderr_thread.join();
                        let _ = remove_dir_with_retries(&temp_dir);
                        return Err(AuthError::Helper(format!(
                            "sc-login-helper exceeded host timeout ({}s)",
                            wall_timeout.as_secs()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    let _ = remove_dir_with_retries(&temp_dir);
                    return Err(AuthError::Helper(format!("wait failed: {e}")));
                }
            }
        };

        let stdout_bytes = stdout_thread
            .join()
            .map_err(|_| AuthError::Helper("helper stdout reader thread panicked".to_string()))?;
        let stderr_bytes = stderr_thread.join().unwrap_or_default();
        let summary_json = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
        let stderr_tail = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut residual;
        loop {
            let after = list_webview2_pids();
            residual = after.difference(&baseline).count();
            if residual == 0 || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(WEBVIEW2_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        }

        let profile_cleaned = remove_dir_with_retries(&temp_dir);
        if !status.success() {
            let tail = tail_chars(&stderr_tail, MAX_HELPER_STDERR_ERROR_CHARS);
            let msg = if tail.is_empty() {
                format!("sc-login-helper exited with status {status}")
            } else {
                format!("sc-login-helper exited with status {status}: {tail}")
            };
            return Err(AuthError::Helper(msg));
        }

        let session = self.store.load()?;
        Ok(HelperRunResult {
            session,
            peak_webview2_procs: peak_new,
            residual_webview2_procs: residual,
            profile_cleaned,
            summary_json,
            stderr_tail,
        })
    }
}

impl<S: CredentialStore> InteractiveAuthLauncher for WindowsWebViewHelperLauncher<S> {
    fn sign_in(&self, timeout_secs: u64) -> Result<HelperRunResult, AuthError> {
        self.run_helper(None, None, timeout_secs)
    }

    fn open_user_action(
        &self,
        soundcloud_url: &str,
        title: &str,
        timeout_secs: u64,
    ) -> Result<HelperRunResult, AuthError> {
        let validated = validate_soundcloud_action_url(soundcloud_url)?;
        self.run_helper(Some(validated.as_str()), Some(title), timeout_secs)
    }
}

fn tail_chars(s: &str, max_chars: usize) -> &str {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed;
    }
    let skip = count - max_chars;
    let byte_idx = trimmed
        .char_indices()
        .nth(skip)
        .map(|(i, _)| i)
        .unwrap_or(0);
    &trimmed[byte_idx..]
}

fn remove_dir_with_retries(path: &PathBuf) -> bool {
    for attempt in 0..10 {
        if !path.exists() {
            return true;
        }
        if std::fs::remove_dir_all(path).is_ok() {
            return true;
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    !path.exists()
}

pub fn list_webview2_pids() -> HashSet<u32> {
    #[allow(unused_mut)]
    let mut pids = HashSet::new();
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };

        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return pids;
            };
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if name.eq_ignore_ascii_case("msedgewebview2.exe") {
                        pids.insert(entry.th32ProcessID);
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
    }
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_soundcloud_action_urls_strictly() {
        assert!(validate_soundcloud_action_url("https://soundcloud.com/example-user/likes").is_ok());
        assert!(validate_soundcloud_action_url("https://www.soundcloud.com/discover").is_ok());

        assert!(validate_soundcloud_action_url("http://soundcloud.com/example-user").is_err());
        assert!(validate_soundcloud_action_url("https://evil.example/soundcloud.com").is_err());
        assert!(validate_soundcloud_action_url("https://user:pass@soundcloud.com/").is_err());
        assert!(validate_soundcloud_action_url("https://soundcloud.com:8443/likes").is_err());
        assert!(validate_soundcloud_action_url("file:///C:/Windows/System32").is_err());
    }

    #[test]
    fn tail_chars_keeps_suffix_without_splitting_utf8() {
        assert_eq!(tail_chars("  hello  ", 10), "hello");
        assert_eq!(tail_chars("abcäöü", 3), "äöü");
    }

    #[test]
    fn helper_wall_timeout_floors_at_10s_plus_15s_grace() {
        assert_eq!(helper_wall_timeout(0), Duration::from_secs(25));
        assert_eq!(helper_wall_timeout(10), Duration::from_secs(25));
        assert_eq!(helper_wall_timeout(60), Duration::from_secs(75));
    }
}
