use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static DRM_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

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
    #[allow(dead_code)] // Wired from app.rs in Task 4.
    RefreshCookies,
    Quit,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DrmEvent {
    Ready,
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

#[derive(Debug, Default)]
struct SharedDrmState {
    ready: bool,
    telemetry: DrmTelemetry,
    active_cue_gen: u64,
    active_fade_out_gen: u64,
    cued: Option<(u64, f64)>,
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
    stdin: Option<ChildStdin>,
    reader_handle: Option<JoinHandle<()>>,
    user_data_dir: Option<PathBuf>,
    state: Arc<Mutex<SharedDrmState>>,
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
            stdin: None,
            reader_handle: None,
            user_data_dir: None,
            state: Arc::new(Mutex::new(SharedDrmState::default())),
            last_gen: 0,
            unexpected_exit: false,
        }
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
                if self.stdin.is_none() {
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
                self.stdin = None;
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

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = remove_dir_with_retries(&temp_dir);
                let msg = format!("failed to spawn DRM helper: {err}");
                crate::diagnostics::error("drm", msg.as_str());
                return Err(msg);
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        if let Some(stderr) = child.stderr.take() {
            let _ = thread::Builder::new()
                .name("sc-drm-stderr".to_string())
                .spawn(move || {
                    let reader = BufReader::new(stderr);
                    for line in reader.lines().take(200) {
                        let Ok(line) = line else {
                            break;
                        };
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let clipped: String = trimmed.chars().take(1024).collect();
                            crate::diagnostics::warn("drm-stderr", clipped);
                        }
                    }
                });
        }

        let shared = Arc::new(Mutex::new(SharedDrmState::default()));
        let shared_t = Arc::clone(&shared);

        let reader_handle = if let Some(out) = stdout {
            match thread::Builder::new()
                .name("sc-drm-stdout".to_string())
                .spawn(move || {
                    let reader = BufReader::new(out);
                    for line in reader.lines() {
                        let Ok(line) = line else {
                            break;
                        };
                        let Some(ev) = parse_drm_event(&line) else {
                            continue;
                        };
                        if let Ok(mut guard) = shared_t.lock() {
                            match ev {
                                DrmEvent::Ready => {
                                    guard.ready = true;
                                }
                                DrmEvent::Cued {
                                    playback_gen,
                                    duration_secs,
                                } => {
                                    if playback_gen > 0 && playback_gen == guard.active_cue_gen {
                                        guard.cued = Some((playback_gen, duration_secs.max(0.0)));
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
                    drop(stdin);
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
        self.stdin = stdin;
        self.reader_handle = reader_handle;
        self.user_data_dir = Some(temp_dir);
        self.unexpected_exit = false;
        Ok(())
    }

    pub fn load_track(
        &mut self,
        url: &str,
        playback_gen: u64,
        volume: f32,
        muted: bool,
    ) -> Result<(), String> {
        self.load_track_with_duration(url, playback_gen, volume, muted, None)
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

    pub fn cue_track(&mut self, url: &str, playback_gen: u64) -> Result<(), String> {
        self.cue_track_with_duration(url, playback_gen, None)
    }

    pub fn cue_track_with_duration(
        &mut self,
        url: &str,
        playback_gen: u64,
        expected_duration_ms: Option<u64>,
    ) -> Result<(), String> {
        self.ensure_warm()?;
        self.last_gen = playback_gen;
        self.unexpected_exit = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.active_cue_gen = playback_gen;
            guard.cued = None;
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

    #[allow(dead_code)] // Wired from app.rs in Task 4.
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
            guard.telemetry = DrmTelemetry {
                playback_gen,
                playing: true,
                position_secs: 0.0,
                duration_secs: guard.telemetry.duration_secs,
                buffering: false,
            };
            guard.active_cue_gen = 0;
            guard.active_fade_out_gen = 0;
            guard.cued = None;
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
            guard.ended_gen = None;
            guard.fade_out_done_gen = None;
            guard.error = None;
        }
        if self.is_running() {
            let _ = self.send_cmd(&DrmCmd::Stop);
        }
    }

    pub fn shutdown(&mut self) {
        self.last_gen = 0;
        self.unexpected_exit = false;
        if let Some(mut stdin) = self.stdin.take() {
            if let Ok(json) = serialize_drm_cmd(&DrmCmd::Quit) {
                let _ = writeln!(stdin, "{json}");
                let _ = stdin.flush();
            }
            drop(stdin);
        }
        self.reap_resources_async();
        // Swap state so a dying helper's reader EOF never taints a subsequent idle poll.
        self.state = Arc::new(Mutex::new(SharedDrmState::default()));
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
            if stdout_closed && (self.child.is_some() || self.stdin.is_some()) {
                drop(self.stdin.take());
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
        let Some(stdin) = self.stdin.as_mut() else {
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
        if let Err(err) = writeln!(stdin, "{json}").and_then(|_| stdin.flush()) {
            let err_gen = self.last_gen;
            self.shutdown();
            if !is_teardown && err_gen > 0 {
                self.last_gen = err_gen;
                self.unexpected_exit = true;
            }
            return Err(format!("failed to send DRM command: {err}"));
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
        assert_eq!(parse_drm_event(r#"{"type":"ready"}"#), Some(DrmEvent::Ready));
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
        let stdin = child.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(child.try_wait(), Ok(Some(_))));

        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin = stdin;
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
        deck.stdin = None;
        deck.last_gen = 0;

        assert!(!deck.is_running());
        assert!(!deck.has_child());
    }

    #[test]
    fn send_cmd_error_shuts_down_broken_child_and_preserves_crash_gen() {
        let mut child = spawn_sleeping_child();
        let stdin = child.stdin.take();
        let mut deck = DrmDeck::new();
        deck.child = Some(child);
        deck.stdin = stdin;
        deck.last_gen = 9;
        // Drop stdin without using shutdown to simulate a broken stdin handle.
        deck.stdin = None;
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
        deck.stdin = None;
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
        deck.stdin = None;
        deck.last_gen = 9;

        let _ = deck.send_cmd(&DrmCmd::Stop);
        assert!(!deck.has_child());
        assert_eq!(deck.poll().error, None);
    }
}
