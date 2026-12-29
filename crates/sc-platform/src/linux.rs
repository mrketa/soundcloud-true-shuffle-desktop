use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use tokio::sync::mpsc::UnboundedReceiver;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use crate::discord::DiscordWorker;
use crate::icon::generate_tray_rgba_icon;
use crate::unix_common::{SingleInstanceGuard, format_tray_tooltip, is_wake_message};
use crate::{MediaNowPlaying, PlatformError, PlatformEvent, TrayMenuLabels};

#[derive(PartialEq, Eq)]
struct CachedMediaMetadata {
    title: String,
    artist: String,
    album: String,
    cover_url: Option<String>,
    duration_ms: u64,
}

impl CachedMediaMetadata {
    fn from_now_playing(now: &MediaNowPlaying) -> Self {
        Self {
            title: now.title.clone(),
            artist: now.artist.clone(),
            album: now.album.clone(),
            cover_url: now.cover_url.clone().filter(|s| !s.is_empty()),
            duration_ms: now.duration_ms,
        }
    }
}

enum PlatformCommand {
    UpdateNowPlaying(MediaNowPlaying),
    SetHotkeysEnabled(bool),
    SetDiscordEnabled(bool),
    SetTrayTooltip(String),
    SetTrayLabels(TrayMenuLabels),
    Shutdown,
}

#[derive(Clone)]
pub struct PlatformHandle {
    cmd_tx: mpsc::Sender<PlatformCommand>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl PlatformHandle {
    fn send(&self, cmd: PlatformCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn update_now_playing(&self, now: MediaNowPlaying) {
        self.send(PlatformCommand::UpdateNowPlaying(now));
    }

    pub fn set_hotkeys_enabled(&self, enabled: bool) {
        self.send(PlatformCommand::SetHotkeysEnabled(enabled));
    }

    pub fn set_discord_enabled(&self, enabled: bool) {
        self.send(PlatformCommand::SetDiscordEnabled(enabled));
    }

    pub fn set_tray_tooltip(&self, tooltip: &str) {
        self.send(PlatformCommand::SetTrayTooltip(tooltip.to_string()));
    }

    pub fn set_tray_labels(&self, labels: TrayMenuLabels) {
        self.send(PlatformCommand::SetTrayLabels(labels));
    }

    pub fn shutdown(&self) {
        self.send(PlatformCommand::Shutdown);
        if let Ok(mut guard) = self.thread.lock()
            && let Some(j) = guard.take()
        {
            let _ = j.join();
        }
    }
}

impl Drop for PlatformHandle {
    fn drop(&mut self) {
        if Arc::strong_count(&self.thread) == 1 {
            self.shutdown();
        }
    }
}

struct RegisteredHotkeys {
    manager: GlobalHotKeyManager,
    bindings: Vec<(HotKey, PlatformEvent)>,
}

impl RegisteredHotkeys {
    fn new(enabled: bool) -> Option<Self> {
        // Pure Wayland sessions do not support X11 global hotkey grabbing; fail silently.
        let manager = GlobalHotKeyManager::new().ok()?;
        let mut reg = Self {
            manager,
            bindings: Vec::new(),
        };
        if enabled {
            reg.register_all();
        }
        Some(reg)
    }

    fn register_all(&mut self) {
        if !self.bindings.is_empty() {
            return;
        }
        let specs = [
            (Modifiers::CONTROL | Modifiers::ALT, Code::KeyP, PlatformEvent::PlayPause),
            (Modifiers::CONTROL | Modifiers::ALT, Code::ArrowRight, PlatformEvent::NextTrack),
            (Modifiers::CONTROL | Modifiers::ALT, Code::ArrowLeft, PlatformEvent::PrevTrack),
            (Modifiers::CONTROL | Modifiers::ALT, Code::ArrowUp, PlatformEvent::VolumeUp),
            (Modifiers::CONTROL | Modifiers::ALT, Code::ArrowDown, PlatformEvent::VolumeDown),
            (Modifiers::CONTROL | Modifiers::ALT, Code::KeyM, PlatformEvent::ToggleMute),
            (Modifiers::CONTROL | Modifiers::ALT, Code::KeyL, PlatformEvent::OpenLikeAction),
        ];
        for (mods, code, ev) in specs {
            let hk = HotKey::new(Some(mods), code);
            if self.manager.register(hk).is_ok() {
                self.bindings.push((hk, ev));
            }
        }
    }

    fn unregister_all(&mut self) {
        for (hk, _) in self.bindings.drain(..) {
            let _ = self.manager.unregister(hk);
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        if enabled {
            self.register_all();
        } else {
            self.unregister_all();
        }
    }

    fn lookup(&self, id: u32) -> Option<PlatformEvent> {
        self.bindings
            .iter()
            .find(|(hk, _)| hk.id() == id)
            .map(|(_, ev)| ev.clone())
    }
}

pub fn start_platform(
    single_instance: &SingleInstanceGuard,
    hotkeys_enabled: bool,
    discord_enabled: bool,
) -> Result<(PlatformHandle, UnboundedReceiver<PlatformEvent>), PlatformError> {
    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let wake_listener = single_instance.take_listener();

    let join = std::thread::Builder::new()
        .name("sc-platform-linux".to_string())
        .spawn(move || {
            let mut mpris = {
                let config = PlatformConfig {
                    dbus_name: "soundcloud_true_shuffle",
                    display_name: "SoundCloud True Shuffle Desktop",
                    hwnd: None,
                };
                MediaControls::new(config).ok().and_then(|mut controls| {
                    let ev_tx_mpris = ev_tx.clone();
                    controls
                        .attach(move |event| {
                            let mapped = match event {
                                MediaControlEvent::Play => Some(PlatformEvent::Play),
                                MediaControlEvent::Pause | MediaControlEvent::Stop => {
                                    Some(PlatformEvent::Pause)
                                }
                                MediaControlEvent::Toggle => Some(PlatformEvent::PlayPause),
                                MediaControlEvent::Next => Some(PlatformEvent::NextTrack),
                                MediaControlEvent::Previous => Some(PlatformEvent::PrevTrack),
                                MediaControlEvent::Raise => Some(PlatformEvent::ShowOrFocusMain),
                                MediaControlEvent::Quit => Some(PlatformEvent::Quit),
                                _ => None,
                            };
                            if let Some(ev) = mapped {
                                let _ = ev_tx_mpris.send(ev);
                            }
                        })
                        .ok()
                        .map(|()| controls)
                })
            };

            let tray_menu = Menu::new();
            let item_show = MenuItem::new("Show Player", true, None);
            let item_mini = MenuItem::new("Mini-Player", true, None);
            let item_play = MenuItem::new("Play / Pause", true, None);
            let item_next = MenuItem::new("Next Track", true, None);
            let item_prev = MenuItem::new("Previous Track", true, None);
            let item_quit = MenuItem::new("Quit", true, None);
            let _ = tray_menu.append(&item_show);
            let _ = tray_menu.append(&item_mini);
            let _ = tray_menu.append(&PredefinedMenuItem::separator());
            let _ = tray_menu.append(&item_play);
            let _ = tray_menu.append(&item_next);
            let _ = tray_menu.append(&item_prev);
            let _ = tray_menu.append(&PredefinedMenuItem::separator());
            let _ = tray_menu.append(&item_quit);

            let icon_rgba = generate_tray_rgba_icon(32);
            let tray_icon = Icon::from_rgba(icon_rgba, 32, 32).ok().and_then(|ic| {
                TrayIconBuilder::new()
                    .with_menu(Box::new(tray_menu))
                    .with_tooltip("SoundCloud True Shuffle Desktop")
                    .with_icon(ic)
                    .build()
                    .ok()
            });

            let mut hotkeys = RegisteredHotkeys::new(hotkeys_enabled);
            let mut discord = DiscordWorker::new(discord_enabled);
            let mut last_meta: Option<CachedMediaMetadata> = None;

            let mut running = true;
            while running {
                if let Some(listener) = wake_listener.as_ref() {
                    while let Ok((mut stream, _)) = listener.accept() {
                        if is_wake_message(&mut stream) {
                            let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                        }
                    }
                }

                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        PlatformCommand::UpdateNowPlaying(now) => {
                            let meta = CachedMediaMetadata::from_now_playing(&now);
                            let meta_changed = last_meta.as_ref() != Some(&meta);
                            if let Some(controls) = mpris.as_mut() {
                                if meta_changed {
                                    let duration = (now.duration_ms > 0)
                                        .then(|| Duration::from_millis(now.duration_ms));
                                    let _ = controls.set_metadata(MediaMetadata {
                                        title: (!now.title.is_empty()).then_some(now.title.as_str()),
                                        artist: (!now.artist.is_empty())
                                            .then_some(now.artist.as_str()),
                                        album: (!now.album.is_empty()).then_some(now.album.as_str()),
                                        cover_url: meta.cover_url.as_deref(),
                                        duration,
                                    });
                                }
                                let progress =
                                    Some(MediaPosition(Duration::from_millis(now.position_ms)));
                                let playback = if now.title.is_empty() {
                                    MediaPlayback::Stopped
                                } else if now.playing {
                                    MediaPlayback::Playing { progress }
                                } else {
                                    MediaPlayback::Paused { progress }
                                };
                                let _ = controls.set_playback(playback);
                            }
                            if meta_changed {
                                if let Some(ti) = tray_icon.as_ref() {
                                    let _ = ti.set_tooltip(Some(format_tray_tooltip(
                                        &now.artist,
                                        &now.title,
                                    )));
                                }
                                last_meta = Some(meta);
                            }
                            discord.update(now);
                        }
                        PlatformCommand::SetHotkeysEnabled(en) => {
                            if let Some(hk) = hotkeys.as_mut() {
                                hk.set_enabled(en);
                            }
                        }
                        PlatformCommand::SetDiscordEnabled(en) => {
                            discord.set_enabled(en);
                        }
                        PlatformCommand::SetTrayTooltip(tip) => {
                            if let Some(ti) = tray_icon.as_ref() {
                                let _ = ti.set_tooltip(Some(tip.chars().take(127).collect::<String>()));
                            }
                        }
                        PlatformCommand::SetTrayLabels(labels) => {
                            item_show.set_text(&labels.show_player);
                            item_mini.set_text(&labels.mini_player);
                            item_play.set_text(&labels.play_pause);
                            item_next.set_text(&labels.next_track);
                            item_prev.set_text(&labels.prev_track);
                            item_quit.set_text(&labels.quit);
                        }
                        PlatformCommand::Shutdown => {
                            running = false;
                            break;
                        }
                    }
                }

                while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                    if matches!(
                        ev,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        }
                    ) {
                        let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                    }
                }

                while let Ok(ev) = MenuEvent::receiver().try_recv() {
                    let mapped = if ev.id == item_show.id() {
                        Some(PlatformEvent::ShowOrFocusMain)
                    } else if ev.id == item_mini.id() {
                        Some(PlatformEvent::ToggleMiniPlayer)
                    } else if ev.id == item_play.id() {
                        Some(PlatformEvent::PlayPause)
                    } else if ev.id == item_next.id() {
                        Some(PlatformEvent::NextTrack)
                    } else if ev.id == item_prev.id() {
                        Some(PlatformEvent::PrevTrack)
                    } else if ev.id == item_quit.id() {
                        Some(PlatformEvent::Quit)
                    } else {
                        None
                    };
                    if let Some(e) = mapped {
                        let _ = ev_tx.send(e);
                    }
                }

                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state == HotKeyState::Pressed
                        && let Some(mapped) = hotkeys.as_ref().and_then(|hk| hk.lookup(ev.id))
                    {
                        let _ = ev_tx.send(mapped);
                    }
                }

                if running {
                    std::thread::sleep(Duration::from_millis(80));
                }
            }

            discord.shutdown();
            drop(hotkeys);
            drop(tray_icon);
            drop(mpris);
        })
        .map_err(|e| PlatformError::Os(format!("failed to spawn Linux platform thread: {e}")))?;

    Ok((
        PlatformHandle {
            cmd_tx,
            thread: Arc::new(Mutex::new(Some(join))),
        },
        ev_rx,
    ))
}
