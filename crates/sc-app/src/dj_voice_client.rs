use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sc_model::{DjVoiceId, DjVoiceModel};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DjVoiceStatus {
    Off,
    Starting,
    Downloading { progress: u8, detail: String },
    Loading { detail: String },
    Ready { detail: String },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct DjVoiceAudioClip {
    pub id: u64,
    pub sample_rate: u32,
    pub mono_f32: Vec<f32>,
}

#[derive(Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum VoiceCmd<'a> {
    Synthesize {
        id: u64,
        text: &'a str,
        voice: &'a str,
        speed: f32,
    },
    Quit,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum VoiceEvent {
    Status {
        status: String,
        #[serde(default)]
        progress: u8,
        #[serde(default)]
        detail: String,
    },
    Audio {
        id: u64,
        sample_rate: u32,
        pcm_i16_b64: String,
    },
    Error {
        #[serde(default)]
        id: u64,
        message: String,
    },
}

#[derive(Default)]
struct SharedVoiceState {
    status: Option<DjVoiceStatus>,
    last_error: Option<String>,
    latest_audio: Option<DjVoiceAudioClip>,
    exited: bool,
}

pub struct DjVoiceClient {
    child: Option<Child>,
    stdin_tx: Option<SyncSender<String>>,
    stdin_handle: Option<JoinHandle<()>>,
    reader_handle: Option<JoinHandle<()>>,
    state: Arc<Mutex<SharedVoiceState>>,
    exited: Arc<AtomicBool>,
    active_model: Option<DjVoiceModel>,
    next_id: u64,
    latest_wanted_id: Arc<AtomicU64>,
}

impl Default for DjVoiceClient {
    fn default() -> Self {
        Self::new()
    }
}

impl DjVoiceClient {
    pub fn new() -> Self {
        Self {
            child: None,
            stdin_tx: None,
            stdin_handle: None,
            reader_handle: None,
            state: Arc::new(Mutex::new(SharedVoiceState::default())),
            exited: Arc::new(AtomicBool::new(true)),
            active_model: None,
            next_id: 1,
            latest_wanted_id: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.child.is_some() && !self.exited.load(Ordering::Acquire)
    }

    pub fn ensure_started(&mut self, cache_dir: &Path, model: DjVoiceModel) -> Result<(), String> {
        if self.is_running() && self.active_model == Some(model) {
            return Ok(());
        }
        if self.child.is_some() {
            self.shutdown();
        }
        let exe_path = resolve_voice_helper_exe()?;
        let _ = std::fs::create_dir_all(cache_dir);

        let mut cmd = Command::new(&exe_path);
        cmd.arg("--cache-dir")
            .arg(cache_dir)
            .arg("--model")
            .arg(model.cli_arg())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(dir) = exe_path.parent() {
            let var_name = if cfg!(target_os = "macos") {
                "DYLD_LIBRARY_PATH"
            } else {
                "LD_LIBRARY_PATH"
            };
            let has_dylib = std::fs::read_dir(dir)
                .ok()
                .is_some_and(|entries| {
                    entries.flatten().any(|entry| {
                        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        name.ends_with(".so")
                            || name.contains(".so.")
                            || name.ends_with(".dylib")
                    })
                });
            if has_dylib {
                let mut paths = vec![dir.to_path_buf()];
                if let Some(existing) = std::env::var_os(var_name) {
                    paths.extend(std::env::split_paths(&existing));
                }
                if let Ok(joined) = std::env::join_paths(paths) {
                    cmd.env(var_name, joined);
                }
            }
        }

        crate::drm_deck::configure_child_deathsig(&mut cmd);
        let mut child = cmd.spawn().map_err(|err| {
            let msg = format!("Failed to start AI DJ Voice sidecar: {err}");
            crate::diagnostics::error("dj-voice", msg.as_str());
            msg
        })?;
        crate::drm_deck::attach_child_to_kill_job(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        if let Some(stderr) = child.stderr.take() {
            let _ = std::thread::Builder::new()
                .name("sc-dj-voice-stderr".to_string())
                .spawn(move || {
                    let reader = std::io::BufReader::new(stderr);
                    let mut logged = 0usize;
                    for line in reader.lines() {
                        let Ok(line) = line else {
                            break;
                        };
                        if logged < 200 {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                logged += 1;
                                let clipped: String = trimmed.chars().take(1024).collect();
                                crate::diagnostics::warn("dj-voice-stderr", clipped);
                            }
                        }
                    }
                });
        }

        let (stdin_tx, stdin_handle) = if let Some(mut stdin_pipe) = stdin {
            let (tx, rx) = mpsc::sync_channel::<String>(4);
            match std::thread::Builder::new()
                .name("sc-dj-voice-stdin".to_string())
                .spawn(move || {
                    for line in rx {
                        if writeln!(stdin_pipe, "{line}").is_err() || stdin_pipe.flush().is_err() {
                            break;
                        }
                    }
                }) {
                Ok(h) => (Some(tx), Some(h)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.exited.store(true, Ordering::Release);
                    self.child = None;
                    self.stdin_tx = None;
                    self.stdin_handle = None;
                    self.reader_handle = None;
                    self.active_model = None;
                    return Err(format!("Failed to spawn AI DJ Voice stdin thread: {err}"));
                }
            }
        } else {
            (None, None)
        };

        let shared = Arc::new(Mutex::new(SharedVoiceState {
            status: Some(DjVoiceStatus::Starting),
            last_error: None,
            latest_audio: None,
            exited: false,
        }));
        let exited = Arc::new(AtomicBool::new(false));
        let wanted_id_t = Arc::clone(&self.latest_wanted_id);
        let shared_t = Arc::clone(&shared);
        let exited_t = Arc::clone(&exited);

        let reader_handle = if let Some(out) = stdout {
            match std::thread::Builder::new()
                .name("sc-dj-voice-stdout".to_string())
                .spawn(move || {
                    let reader = std::io::BufReader::new(out);
                    for line in reader.lines() {
                        let Ok(line) = line else {
                            break;
                        };
                        let trimmed = line.trim().trim_start_matches('\u{feff}');
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(ev) = serde_json::from_str::<VoiceEvent>(trimmed) else {
                            continue;
                        };
                        match ev {
                            VoiceEvent::Status {
                                status,
                                progress,
                                detail,
                            } => {
                                let mapped = match status.as_str() {
                                    "downloading" => DjVoiceStatus::Downloading {
                                        progress: progress.min(100),
                                        detail,
                                    },
                                    "loading" => DjVoiceStatus::Loading { detail },
                                    "ready" => DjVoiceStatus::Ready { detail },
                                    "starting" => DjVoiceStatus::Starting,
                                    _ => continue,
                                };
                                if let Ok(mut g) = shared_t.lock() {
                                    if matches!(mapped, DjVoiceStatus::Ready { .. }) {
                                        g.last_error = None;
                                    }
                                    g.status = Some(mapped);
                                }
                            }
                            VoiceEvent::Audio {
                                id,
                                sample_rate,
                                pcm_i16_b64,
                            } => {
                                // Skip expensive base64 decoding for stale or cancelled utterances.
                                if id != wanted_id_t.load(Ordering::Acquire) {
                                    continue;
                                }
                                let mono_f32 = decode_i16_b64(&pcm_i16_b64);
                                if !mono_f32.is_empty()
                                    && id == wanted_id_t.load(Ordering::Acquire)
                                    && let Ok(mut g) = shared_t.lock()
                                {
                                    g.latest_audio = Some(DjVoiceAudioClip {
                                        id,
                                        sample_rate,
                                        mono_f32,
                                    });
                                }
                            }
                            VoiceEvent::Error { id, message } => {
                                crate::diagnostics::error(
                                    "dj-voice",
                                    format!("id={id}: {message}"),
                                );
                                // Per-utterance errors (id != 0) leave the engine Ready.
                                if id == 0
                                    && let Ok(mut g) = shared_t.lock()
                                {
                                    g.last_error = Some(message.clone());
                                    g.status = Some(DjVoiceStatus::Error(message));
                                }
                            }
                        }
                    }
                    exited_t.store(true, Ordering::Release);
                    if let Ok(mut g) = shared_t.lock() {
                        g.exited = true;
                    }
                }) {
                Ok(h) => Some(h),
                Err(err) => {
                    drop(stdin_tx);
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdin_handle {
                        let _ = h.join();
                    }
                    exited.store(true, Ordering::Release);
                    self.exited = exited;
                    self.child = None;
                    self.stdin_tx = None;
                    self.stdin_handle = None;
                    self.reader_handle = None;
                    self.active_model = None;
                    return Err(format!("Failed to spawn AI DJ Voice stdout thread: {err}"));
                }
            }
        } else {
            None
        };

        self.state = shared;
        self.exited = exited;
        self.child = Some(child);
        self.stdin_tx = stdin_tx;
        self.stdin_handle = stdin_handle;
        self.reader_handle = reader_handle;
        self.active_model = Some(model);
        Ok(())
    }

    pub fn request_synthesis(&mut self, text: &str, voice: DjVoiceId) -> Option<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let cmd = VoiceCmd::Synthesize {
            id,
            text,
            voice: voice.id(),
            speed: 1.0,
        };
        let json = serde_json::to_string(&cmd).ok()?;
        let prev_wanted = self.latest_wanted_id.swap(id, Ordering::AcqRel);
        let Some(tx) = self.stdin_tx.as_ref() else {
            self.latest_wanted_id.store(prev_wanted, Ordering::Release);
            return None;
        };
        match tx.try_send(json) {
            Ok(()) => Some(id),
            Err(TrySendError::Full(_)) => {
                self.latest_wanted_id.store(prev_wanted, Ordering::Release);
                None
            }
            Err(TrySendError::Disconnected(_)) => {
                self.stdin_tx = None;
                self.exited.store(true, Ordering::Release);
                self.latest_wanted_id.store(prev_wanted, Ordering::Release);
                None
            }
        }
    }

    pub fn cancel_pending(&mut self) {
        let cancel_id = self.next_id;
        self.next_id += 1;
        self.latest_wanted_id.store(cancel_id, Ordering::Release);
    }

    pub fn poll(&mut self) -> (Option<DjVoiceStatus>, Option<DjVoiceAudioClip>) {
        let observed_exit = if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(exit_status)) => Some(Some(exit_status)),
                Ok(None) if self.exited.load(Ordering::Acquire) => Some(None),
                _ => None,
            }
        } else {
            None
        };

        if let Some(mut exit_status_opt) = observed_exit {
            let (pending_status, last_error) = if let Ok(mut g) = self.state.lock() {
                (g.status.take(), g.last_error.clone())
            } else {
                (None, None)
            };
            self.wait_briefly_for_reader();
            if exit_status_opt.is_none()
                && let Some(child) = self.child.as_mut()
                && let Ok(Some(exit_status)) = child.try_wait()
            {
                exit_status_opt = Some(exit_status);
            }
            let (post_status, post_last_error) = if let Ok(mut g) = self.state.lock() {
                (g.status.take(), g.last_error.clone())
            } else {
                (None, None)
            };
            let final_err = match (post_status, pending_status, post_last_error.or(last_error)) {
                (Some(DjVoiceStatus::Error(e)), _, _) => Some(e),
                (_, Some(DjVoiceStatus::Error(e)), _) => Some(e),
                (_, _, Some(e)) => Some(e),
                _ => None,
            };
            self.shutdown();
            let status = if let Some(err) = final_err {
                DjVoiceStatus::Error(err)
            } else if let Some(exit_status) = exit_status_opt
                && !exit_status.success()
            {
                DjVoiceStatus::Error(format!(
                    "AI DJ Voice sidecar exited unexpectedly ({exit_status})"
                ))
            } else {
                DjVoiceStatus::Off
            };
            return (Some(status), None);
        }

        let wanted = self.latest_wanted_id.load(Ordering::Acquire);
        let Ok(mut g) = self.state.lock() else {
            return (None, None);
        };
        let status = g.status.take();
        let clip = g.latest_audio.take().filter(|c| c.id == wanted);
        (status, clip)
    }

    fn wait_briefly_for_reader(&mut self) {
        if let Some(handle) = self.reader_handle.take() {
            let deadline = Instant::now() + Duration::from_millis(50);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                let _ = std::thread::Builder::new()
                    .name("sc-dj-voice-reader-reap".to_string())
                    .spawn(move || {
                        let _ = handle.join();
                    });
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.stdin_tx.take() {
            if let Ok(json) = serde_json::to_string(&VoiceCmd::Quit) {
                let _ = tx.try_send(json);
            }
            drop(tx);
        }
        let child = self.child.take();
        let reader = self.reader_handle.take();
        let stdin_handle = self.stdin_handle.take();
        if child.is_some() || reader.is_some() || stdin_handle.is_some() {
            let _ = std::thread::Builder::new()
                .name("sc-dj-voice-reaper".to_string())
                .spawn(move || {
                    if let Some(mut child) = child {
                        let deadline = Instant::now() + Duration::from_millis(400);
                        loop {
                            match child.try_wait() {
                                Ok(Some(_)) => break,
                                Ok(None) if Instant::now() < deadline => {
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                                _ => {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(handle) = stdin_handle {
                        let _ = handle.join();
                    }
                    if let Some(handle) = reader {
                        let _ = handle.join();
                    }
                });
        }
        self.active_model = None;
        self.exited.store(true, Ordering::Release);
        let cancel_id = self.next_id;
        self.next_id += 1;
        self.latest_wanted_id.store(cancel_id, Ordering::Release);
        if let Ok(mut g) = self.state.lock() {
            g.status = None;
            g.last_error = None;
            g.latest_audio = None;
            g.exited = true;
        }
    }
}

impl Drop for DjVoiceClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn decode_i16_b64(b64: &str) -> Vec<f32> {
    let Ok(bytes) = STANDARD.decode(b64) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let v = i16::from_le_bytes([chunk[0], chunk[1]]);
        out.push(v as f32 / i16::MAX as f32);
    }
    out
}

fn resolve_voice_helper_exe() -> Result<std::path::PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "sc-dj-voice.exe"
    } else {
        "sc-dj-voice"
    };
    if let Ok(cur) = std::env::current_exe()
        && let Some(dir) = cur.parent()
    {
        let sibling = dir.join(exe_name);
        if sibling.exists() {
            return Ok(sibling);
        }
    }
    Err(format!(
        "AI DJ Voice helper '{exe_name}' was not found next to the player binary."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_hung_child() -> Child {
        #[cfg(windows)]
        {
            Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn hung child")
        }
        #[cfg(not(windows))]
        {
            Command::new("sh")
                .args(["-c", "sleep 30"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn hung child")
        }
    }

    fn spawn_exit_child(code: i32) -> Child {
        #[cfg(windows)]
        {
            Command::new("cmd")
                .args(["/C", &format!("exit {code}")])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn exit child")
        }
        #[cfg(not(windows))]
        {
            Command::new("sh")
                .args(["-c", &format!("exit {code}")])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn exit child")
        }
    }

    #[test]
    fn request_synthesis_and_shutdown_are_non_blocking_on_hung_child() {
        let mut child = spawn_hung_child();
        let mut stdin_pipe = child.stdin.take().expect("stdin pipe");
        let (tx, rx) = mpsc::sync_channel::<String>(4);
        let stdin_handle = std::thread::Builder::new()
            .name("sc-dj-voice-stdin-test".to_string())
            .spawn(move || {
                for line in rx {
                    if writeln!(stdin_pipe, "{line}").is_err() || stdin_pipe.flush().is_err() {
                        break;
                    }
                }
            })
            .expect("spawn stdin worker");

        let mut client = DjVoiceClient::new();
        client.child = Some(child);
        client.stdin_tx = Some(tx);
        client.stdin_handle = Some(stdin_handle);
        client.exited.store(false, Ordering::Release);

        let text = "x".repeat(2048);
        let started = Instant::now();
        let mut dropped = 0usize;
        for _ in 0..500 {
            if client.request_synthesis(&text, DjVoiceId::default()).is_none() {
                dropped += 1;
            }
        }
        client.shutdown();
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(2),
            "expected non-blocking synthesis+shutdown < 2s, got {elapsed:?}"
        );
        assert!(
            dropped > 0,
            "expected bounded channel to drop overflowing requests on hung child"
        );
        assert!(!client.is_running());
    }

    #[test]
    fn poll_preserves_error_when_child_exits() {
        let mut child = spawn_exit_child(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(child.try_wait(), Ok(Some(_))));

        let mut client = DjVoiceClient::new();
        client.child = Some(child);
        client.exited.store(false, Ordering::Release);
        if let Ok(mut g) = client.state.lock() {
            // Simulate Error already drained by an earlier poll, leaving only last_error.
            g.status = None;
            g.last_error = Some("model load failed".to_string());
        }

        let (status, clip) = client.poll();
        assert!(clip.is_none());
        assert_eq!(status, Some(DjVoiceStatus::Error("model load failed".to_string())));
        assert!(!client.is_running());
    }

    #[test]
    fn poll_observes_exited_flag_before_try_wait_reports_exit() {
        let child = spawn_hung_child();
        let mut client = DjVoiceClient::new();
        client.child = Some(child);
        client.exited.store(true, Ordering::Release);
        if let Ok(mut g) = client.state.lock() {
            g.status = None;
            g.last_error = None;
        }

        let (status, clip) = client.poll();
        assert!(clip.is_none());
        assert_eq!(status, Some(DjVoiceStatus::Off));
        assert!(!client.is_running());
        assert!(client.child.is_none());
    }

    #[test]
    fn poll_repoll_try_wait_surfaces_fast_nonzero_exit_after_exited_flag() {
        let mut child = spawn_exit_child(2);
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(child.try_wait(), Ok(Some(_))));

        let mut client = DjVoiceClient::new();
        client.child = Some(child);
        client.exited.store(true, Ordering::Release);
        let (status, clip) = client.poll();
        assert!(clip.is_none());
        assert!(matches!(status, Some(DjVoiceStatus::Error(ref msg)) if msg.contains("exited unexpectedly")));
        assert!(!client.is_running());
    }

    #[test]
    fn disconnected_stdin_marks_client_not_running() {
        let child = spawn_hung_child();
        let (tx, rx) = mpsc::sync_channel::<String>(4);
        drop(rx);
        let mut client = DjVoiceClient::new();
        client.child = Some(child);
        client.stdin_tx = Some(tx);
        client.exited.store(false, Ordering::Release);

        assert!(client.is_running());
        assert!(client.request_synthesis("hello", DjVoiceId::default()).is_none());
        assert!(!client.is_running());
        client.shutdown();
    }
}
