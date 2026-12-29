use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use tokio::sync::mpsc::UnboundedReceiver;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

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

enum WorkerCommand {
    Shutdown,
}

struct RegisteredHotkeys {
    manager: GlobalHotKeyManager,
    bindings: Vec<(HotKey, PlatformEvent)>,
}

impl RegisteredHotkeys {
    fn new(enabled: bool) -> Option<Self> {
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

    fn hotkey_map(&self) -> HashMap<u32, PlatformEvent> {
        self.bindings
            .iter()
            .map(|(hk, ev)| (hk.id(), ev.clone()))
            .collect()
    }
}

struct MacMainState {
    tray_icon: Option<TrayIcon>,
    item_show: MenuItem,
    item_mini: MenuItem,
    item_play: MenuItem,
    item_next: MenuItem,
    item_prev: MenuItem,
    item_quit: MenuItem,
    hotkeys: Option<RegisteredHotkeys>,
    hotkey_map: Arc<Mutex<HashMap<u32, PlatformEvent>>>,
    media_controls: Option<MediaControls>,
    last_meta: Option<CachedMediaMetadata>,
    discord: DiscordWorker,
    worker_tx: mpsc::Sender<WorkerCommand>,
    worker_thread: Option<JoinHandle<()>>,
    shut_down: bool,
}

/// macOS `PlatformHandle` keeps AppKit (`NSStatusBar`) and Carbon (`InstallEventHandler`)
/// strictly on the main thread, while a lightweight background thread handles Discord IPC,
/// Unix single-instance wake events, and crossbeam event forwarding.
#[derive(Clone)]
pub struct PlatformHandle {
    state: Rc<RefCell<MacMainState>>,
}

impl PlatformHandle {
    pub fn update_now_playing(&self, now: MediaNowPlaying) {
        let mut st = self.state.borrow_mut();
        let meta = CachedMediaMetadata::from_now_playing(&now);
        let meta_changed = st.last_meta.as_ref() != Some(&meta);
        if let Some(controls) = st.media_controls.as_mut() {
            if meta_changed {
                let duration = (now.duration_ms > 0).then(|| Duration::from_millis(now.duration_ms));
                let _ = controls.set_metadata(MediaMetadata {
                    title: (!now.title.is_empty()).then_some(now.title.as_str()),
                    artist: (!now.artist.is_empty()).then_some(now.artist.as_str()),
                    album: (!now.album.is_empty()).then_some(now.album.as_str()),
                    cover_url: meta.cover_url.as_deref(),
                    duration,
                });
            }
            let progress = Some(MediaPosition(Duration::from_millis(now.position_ms)));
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
            if let Some(ti) = st.tray_icon.as_ref() {
                let _ = ti.set_tooltip(Some(format_tray_tooltip(&now.artist, &now.title)));
            }
            st.last_meta = Some(meta);
        }
        st.discord.update(now);
    }

    pub fn set_hotkeys_enabled(&self, enabled: bool) {
        let mut st = self.state.borrow_mut();
        let new_map = if let Some(hk) = st.hotkeys.as_mut() {
            hk.set_enabled(enabled);
            Some(hk.hotkey_map())
        } else {
            None
        };
        if let Some(map) = new_map
            && let Ok(mut guard) = st.hotkey_map.lock()
        {
            *guard = map;
        }
    }

    pub fn set_discord_enabled(&self, enabled: bool) {
        let st = self.state.borrow();
        st.discord.set_enabled(enabled);
    }

    pub fn set_tray_tooltip(&self, tooltip: &str) {
        let st = self.state.borrow();
        if let Some(ti) = st.tray_icon.as_ref() {
            let _ = ti.set_tooltip(Some(tooltip.chars().take(127).collect::<String>()));
        }
    }

    pub fn set_tray_labels(&self, labels: TrayMenuLabels) {
        let st = self.state.borrow();
        st.item_show.set_text(&labels.show_player);
        st.item_mini.set_text(&labels.mini_player);
        st.item_play.set_text(&labels.play_pause);
        st.item_next.set_text(&labels.next_track);
        st.item_prev.set_text(&labels.prev_track);
        st.item_quit.set_text(&labels.quit);
    }

    pub fn shutdown(&self) {
        let mut st = self.state.borrow_mut();
        if st.shut_down {
            return;
        }
        st.shut_down = true;
        let _ = st.worker_tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = st.worker_thread.take() {
            let _ = handle.join();
        }
        st.discord.shutdown();
        st.hotkeys.take();
        st.tray_icon.take();
        st.media_controls.take();
    }
}

impl Drop for PlatformHandle {
    fn drop(&mut self) {
        if Rc::strong_count(&self.state) == 1 {
            self.shutdown();
        }
    }
}

/// Must be called on the macOS main thread after `NSApplication` initialization (e.g. inside `App::boot`).
pub fn start_platform(
    single_instance: &SingleInstanceGuard,
    hotkeys_enabled: bool,
    discord_enabled: bool,
) -> Result<(PlatformHandle, UnboundedReceiver<PlatformEvent>), PlatformError> {
    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let (worker_tx, worker_rx) = mpsc::channel();
    let wake_listener = single_instance.take_listener();

    let media_controls = {
        let config = PlatformConfig {
            dbus_name: "soundcloud_true_shuffle",
            display_name: "SoundCloud True Shuffle Desktop",
            hwnd: None,
        };
        MediaControls::new(config).ok().and_then(|mut controls| {
            let ev_tx_mc = ev_tx.clone();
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
                        let _ = ev_tx_mc.send(ev);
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

    let mut menu_ids: HashMap<MenuId, PlatformEvent> = HashMap::new();
    menu_ids.insert(item_show.id().clone(), PlatformEvent::ShowOrFocusMain);
    menu_ids.insert(item_mini.id().clone(), PlatformEvent::ToggleMiniPlayer);
    menu_ids.insert(item_play.id().clone(), PlatformEvent::PlayPause);
    menu_ids.insert(item_next.id().clone(), PlatformEvent::NextTrack);
    menu_ids.insert(item_prev.id().clone(), PlatformEvent::PrevTrack);
    menu_ids.insert(item_quit.id().clone(), PlatformEvent::Quit);

    let icon_rgba = generate_tray_rgba_icon(32);
    let tray_icon = Icon::from_rgba(icon_rgba, 32, 32).ok().and_then(|ic| {
        TrayIconBuilder::new()
            .with_menu(Box::new(tray_menu))
            .with_tooltip("SoundCloud True Shuffle Desktop")
            .with_icon(ic)
            .build()
            .ok()
    });

    let hotkeys = RegisteredHotkeys::new(hotkeys_enabled);
    let hotkey_map = Arc::new(Mutex::new(
        hotkeys.as_ref().map(RegisteredHotkeys::hotkey_map).unwrap_or_default(),
    ));
    let hotkey_map_worker = Arc::clone(&hotkey_map);

    let discord = DiscordWorker::new(discord_enabled);
    let worker_thread = std::thread::Builder::new()
        .name("sc-platform-macos-worker".to_string())
        .spawn(move || {
            let mut running = true;
            while running {
                if let Some(listener) = wake_listener.as_ref() {
                    while let Ok((mut stream, _)) = listener.accept() {
                        if is_wake_message(&mut stream) {
                            let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                        }
                    }
                }

                while let Ok(cmd) = worker_rx.try_recv() {
                    match cmd {
                        WorkerCommand::Shutdown => {
                            running = false;
                            break;
                        }
                    }
                }

                while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                    if matches!(
                        ev,
                        TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        }
                    ) {
                        let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                    }
                }

                while let Ok(ev) = MenuEvent::receiver().try_recv() {
                    if let Some(mapped) = menu_ids.get(&ev.id) {
                        let _ = ev_tx.send(mapped.clone());
                    }
                }

                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state == HotKeyState::Pressed
                        && let Ok(guard) = hotkey_map_worker.lock()
                        && let Some(mapped) = guard.get(&ev.id)
                    {
                        let _ = ev_tx.send(mapped.clone());
                    }
                }

                if running {
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        })
        .ok();

    Ok((
        PlatformHandle {
            state: Rc::new(RefCell::new(MacMainState {
                tray_icon,
                item_show,
                item_mini,
                item_play,
                item_next,
                item_prev,
                item_quit,
                hotkeys,
                hotkey_map,
                media_controls,
                last_meta: None,
                discord,
                worker_tx,
                worker_thread,
                shut_down: false,
            })),
        },
        ev_rx,
    ))
}
