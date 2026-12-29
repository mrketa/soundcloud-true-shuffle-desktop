use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    latest_audio: Option<DjVoiceAudioClip>,
    exited: bool,
}

pub struct DjVoiceClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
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
            stdin: None,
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

        let mut child = cmd.spawn().map_err(|err| {
            let msg = format!("Failed to start AI DJ Voice sidecar: {err}");
            crate::diagnostics::error("dj-voice", msg.as_str());
            msg
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        if let Some(stderr) = child.stderr.take() {
            let _ = std::thread::Builder::new()
                .name("sc-dj-voice-stderr".to_string())
                .spawn(move || {
                    let reader = std::io::BufReader::new(stderr);
                    for line in reader.lines().take(200) {
                        let Ok(line) = line else {
                            break;
                        };
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let clipped: String = trimmed.chars().take(1024).collect();
                            crate::diagnostics::warn("dj-voice-stderr", clipped);
                        }
                    }
                });
        }

        let shared = Arc::new(Mutex::new(SharedVoiceState {
            status: Some(DjVoiceStatus::Starting),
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
                    drop(stdin);
                    let _ = child.kill();
                    let _ = child.wait();
                    exited.store(true, Ordering::Release);
                    self.exited = exited;
                    self.child = None;
                    self.stdin = None;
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
        self.stdin = stdin;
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
        let Some(stdin) = self.stdin.as_mut() else {
            self.latest_wanted_id.store(prev_wanted, Ordering::Release);
            return None;
        };
        if writeln!(stdin, "{json}").is_err() || stdin.flush().is_err() {
            self.stdin = None;
            self.latest_wanted_id.store(prev_wanted, Ordering::Release);
            return None;
        }
        Some(id)
    }

    pub fn cancel_pending(&mut self) {
        let cancel_id = self.next_id;
        self.next_id += 1;
        self.latest_wanted_id.store(cancel_id, Ordering::Release);
    }

    pub fn poll(&mut self) -> (Option<DjVoiceStatus>, Option<DjVoiceAudioClip>) {
        if let Some(child) = self.child.as_mut()
            && let Ok(Some(_)) = child.try_wait()
        {
            self.child = None;
            self.stdin = None;
            self.active_model = None;
            self.wait_briefly_for_reader();
            self.exited.store(true, Ordering::Release);
            let status = if let Ok(mut g) = self.state.lock() {
                g.exited = true;
                g.latest_audio = None;
                match g.status.take() {
                    Some(DjVoiceStatus::Error(e)) => Some(DjVoiceStatus::Error(e)),
                    _ => Some(DjVoiceStatus::Off),
                }
            } else {
                Some(DjVoiceStatus::Off)
            };
            return (status, None);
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
        if let Some(mut stdin) = self.stdin.take() {
            if let Ok(json) = serde_json::to_string(&VoiceCmd::Quit) {
                let _ = writeln!(stdin, "{json}");
                let _ = stdin.flush();
            }
            drop(stdin);
        }
        let child = self.child.take();
        let reader = self.reader_handle.take();
        if child.is_some() || reader.is_some() {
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
