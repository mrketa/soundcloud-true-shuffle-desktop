use std::ffi::c_void;
use std::path::Path;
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
use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ALREADY_EXISTS,
    ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WAIT_FAILED,
    WAIT_OBJECT_0, WIN32_ERROR, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_EXPAND_SZ,
    REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
    MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT,
    RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        lp_event_attributes: *const c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn CreateMutexW(
        lp_mutex_attributes: *const c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn GetUserDefaultUILanguage() -> u16;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        hkey: *mut c_void,
        lp_sub_key: *const u16,
        reserved: u32,
        lp_class: *const u16,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *const c_void,
        phk_result: *mut *mut c_void,
        lpdw_disposition: *mut u32,
    ) -> u32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

const SW_SHOWNORMAL: i32 = 1;
const MAX_TRAY_TOOLTIP_UTF16_UNITS: usize = 127;
const MAX_AUTOSTART_REG_BYTES: u32 = 64 * 1024;

struct OwnedHandle(isize);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.0 as *mut c_void));
            }
        }
    }
}

fn truncate_utf16_units(s: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let need = ch.len_utf16();
        if units + need > max_units {
            break;
        }
        units += need;
        end = idx + ch.len_utf8();
    }
    s[..end].to_string()
}

pub(crate) fn format_tray_tooltip(artist: &str, title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "SoundCloud True Shuffle Desktop".to_string();
    }
    let artist = artist.trim();
    let raw = if artist.is_empty() {
        title.to_string()
    } else {
        format!("{artist} — {title}")
    };
    truncate_utf16_units(&raw, MAX_TRAY_TOOLTIP_UTF16_UNITS)
}

use crate::discord::DiscordWorker;
use crate::icon::generate_tray_rgba_icon;
use crate::{
    MediaNowPlaying, PlatformError, PlatformEvent, SingleInstanceOutcome, TrayMenuLabels,
};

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

pub fn detect_system_language_code() -> &'static str {
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    match lang_id & 0x03FF {
        0x07 => "de",
        0x0A => "es",
        0x0C => "fr",
        0x16 => "pt",
        0x10 => "it",
        0x15 => "pl",
        0x19 => "ru",
        0x1F => "tr",
        0x11 => "ja",
        _ => "en",
    }
}

const DEFAULT_MUTEX_NAME: &str = "Local\\SoundCloudTrueShuffleDesktop_SingleInstance";
const DEFAULT_WAKE_EVENT_NAME: &str = "Local\\SoundCloudTrueShuffleDesktop_WakeEvent";
const RUN_REG_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_REG_VALUE: &str = "SoundCloudTrueShuffleDesktop";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct SingleInstanceGuard {
    mutex_handle: isize,
    wake_event_handle: isize,
}

impl SingleInstanceGuard {
    fn wake_event_raw(&self) -> isize {
        self.wake_event_handle
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if self.wake_event_handle != 0 {
                let _ = CloseHandle(HANDLE(self.wake_event_handle as *mut c_void));
            }
            if self.mutex_handle != 0 {
                let _ = CloseHandle(HANDLE(self.mutex_handle as *mut c_void));
            }
        }
    }
}

pub fn acquire_single_instance() -> SingleInstanceOutcome {
    acquire_single_instance_named(DEFAULT_MUTEX_NAME, DEFAULT_WAKE_EVENT_NAME)
}

pub(crate) fn acquire_single_instance_named(
    mutex_name: &str,
    wake_event_name: &str,
) -> SingleInstanceOutcome {
    let mutex_w = to_wide_null(mutex_name);
    let event_w = to_wide_null(wake_event_name);
    unsafe {
        // Create or open the wake event before acquiring the mutex to eliminate the startup race.
        let wake_ptr = CreateEventW(std::ptr::null(), 0, 0, event_w.as_ptr());
        let wake_h = (!wake_ptr.is_null()).then_some(HANDLE(wake_ptr));
        let mutex_ptr = CreateMutexW(std::ptr::null(), 0, mutex_w.as_ptr());
        if mutex_ptr.is_null() {
            return SingleInstanceOutcome::Primary(SingleInstanceGuard {
                mutex_handle: 0,
                wake_event_handle: wake_h.map(|h| h.0 as isize).unwrap_or(0),
            });
        }
        let mutex_h = HANDLE(mutex_ptr);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex_h);
            if let Some(wh) = wake_h {
                let _ = SetEvent(wh);
                let _ = CloseHandle(wh);
            }
            return SingleInstanceOutcome::AlreadyRunning;
        }
        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            mutex_handle: mutex_h.0 as isize,
            wake_event_handle: wake_h.map(|h| h.0 as isize).unwrap_or(0),
        })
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
    cmd_event: isize,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl PlatformHandle {
    fn send(&self, cmd: PlatformCommand) {
        let _ = self.cmd_tx.send(cmd);
        if self.cmd_event != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.cmd_event as *mut c_void));
            }
        }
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
            if self.cmd_event != 0 {
                unsafe {
                    let _ = CloseHandle(HANDLE(self.cmd_event as *mut c_void));
                }
                self.cmd_event = 0;
            }
        }
    }
}

unsafe extern "system" fn hidden_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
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

    let cmd_event_ptr = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if cmd_event_ptr.is_null() {
        return Err(PlatformError::Os(format!(
            "CreateEventW failed: {:?}",
            unsafe { GetLastError() }
        )));
    }
    let cmd_event = cmd_event_ptr as isize;
    let wake_event = {
        let src = single_instance.wake_event_raw();
        if src != 0 {
            unsafe {
                let cur_proc = GetCurrentProcess();
                let mut dup = HANDLE::default();
                if DuplicateHandle(
                    cur_proc,
                    HANDLE(src as *mut c_void),
                    cur_proc,
                    &mut dup,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
                .is_ok()
                {
                    dup.0 as isize
                } else {
                    0
                }
            }
        } else {
            0
        }
    };

    let wake_owned = OwnedHandle(wake_event);
    let join_res = std::thread::Builder::new()
        .name("sc-platform-win32".to_string())
        .spawn(move || {
            let wake_owned = wake_owned;
            let wake_event = wake_owned.0;
            let class_name = to_wide_null("ScTrueShuffleHiddenPlatformWindow");
            let hwnd = unsafe {
                let hmod = GetModuleHandleW(None).unwrap_or_default();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(hidden_wnd_proc),
                    hInstance: HINSTANCE(hmod.0),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(to_wide_null("SoundCloud True Shuffle Desktop").as_ptr()),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(HINSTANCE(hmod.0)),
                    None,
                )
                .ok()
            };

            // Initialize Windows SMTC (System Media Transport Controls) on hidden top-level HWND.
            let mut smtc = hwnd.and_then(|h| {
                let config = PlatformConfig {
                    dbus_name: "soundcloud_true_shuffle_desktop",
                    display_name: "SoundCloud True Shuffle Desktop",
                    hwnd: Some(h.0),
                };
                let mut controls = MediaControls::new(config).ok()?;
                let ev_tx_smtc = ev_tx.clone();
                let _ = controls.attach(move |event| {
                    let mapped = match event {
                        MediaControlEvent::Play => Some(PlatformEvent::Play),
                        MediaControlEvent::Pause | MediaControlEvent::Stop => {
                            Some(PlatformEvent::Pause)
                        }
                        MediaControlEvent::Toggle => Some(PlatformEvent::PlayPause),
                        MediaControlEvent::Next => Some(PlatformEvent::NextTrack),
                        MediaControlEvent::Previous => Some(PlatformEvent::PrevTrack),
                        _ => None,
                    };
                    if let Some(ev) = mapped {
                        let _ = ev_tx_smtc.send(ev);
                    }
                });
                Some(controls)
            });

            // Initialize system tray icon & menu.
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
                    .with_menu_on_left_click(false)
                    .with_tooltip("SoundCloud True Shuffle Desktop")
                    .with_icon(ic)
                    .build()
                    .ok()
            });

            let mut hotkeys = RegisteredHotkeys::new(hotkeys_enabled);
            let mut discord = DiscordWorker::new(discord_enabled);
            let mut last_meta: Option<CachedMediaMetadata> = None;

            let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(2);
            if wake_event != 0 {
                wait_handles.push(HANDLE(wake_event as *mut c_void));
            }
            if cmd_event != 0 {
                wait_handles.push(HANDLE(cmd_event as *mut c_void));
            }

            let mut running = true;
            let mut wait_failures = 0u32;
            while running {
                let (wake_signaled, failed) = unsafe {
                    let wait_res = if wait_handles.is_empty() {
                        MsgWaitForMultipleObjects(None, false, 500, QS_ALLINPUT)
                    } else {
                        MsgWaitForMultipleObjects(Some(&wait_handles), false, 500, QS_ALLINPUT)
                    };

                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    (
                        wake_event != 0 && wait_res == WAIT_OBJECT_0,
                        wait_res == WAIT_FAILED,
                    )
                };

                if failed {
                    wait_failures = wait_failures.saturating_add(1);
                    std::thread::sleep(Duration::from_millis(100));
                    if wait_failures >= 5 {
                        break;
                    }
                } else {
                    wait_failures = 0;
                }

                if wake_signaled {
                    let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                }

                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        PlatformCommand::UpdateNowPlaying(now) => {
                            let meta = CachedMediaMetadata::from_now_playing(&now);
                            let meta_changed = last_meta.as_ref() != Some(&meta);
                            if let Some(controls) = smtc.as_mut() {
                                if meta_changed {
                                    if now.title.is_empty() {
                                        let _ = controls.set_metadata(MediaMetadata {
                                            title: Some(""),
                                            artist: Some(""),
                                            album: Some(""),
                                            cover_url: None,
                                            duration: None,
                                        });
                                    } else {
                                        let cover = meta.cover_url.as_deref();
                                        let duration = if now.duration_ms > 0 {
                                            Some(Duration::from_millis(now.duration_ms))
                                        } else {
                                            None
                                        };
                                        let _ = controls.set_metadata(MediaMetadata {
                                            title: Some(now.title.as_str()),
                                            artist: Some(now.artist.as_str()),
                                            album: Some(now.album.as_str()),
                                            cover_url: cover,
                                            duration,
                                        });
                                    }
                                }
                                let progress = Some(MediaPosition(Duration::from_millis(
                                    now.position_ms,
                                )));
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
                                    let tip = format_tray_tooltip(&now.artist, &now.title);
                                    let _ = ti.set_tooltip(Some(tip));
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
                                let _ = ti.set_tooltip(Some(truncate_utf16_units(
                                    &tip,
                                    MAX_TRAY_TOOLTIP_UTF16_UNITS,
                                )));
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
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = ev
                    {
                        let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                    }
                }

                while let Ok(ev) = MenuEvent::receiver().try_recv() {
                    if ev.id == item_show.id() {
                        let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                    } else if ev.id == item_mini.id() {
                        let _ = ev_tx.send(PlatformEvent::ToggleMiniPlayer);
                    } else if ev.id == item_play.id() {
                        let _ = ev_tx.send(PlatformEvent::PlayPause);
                    } else if ev.id == item_next.id() {
                        let _ = ev_tx.send(PlatformEvent::NextTrack);
                    } else if ev.id == item_prev.id() {
                        let _ = ev_tx.send(PlatformEvent::PrevTrack);
                    } else if ev.id == item_quit.id() {
                        let _ = ev_tx.send(PlatformEvent::Quit);
                    }
                }

                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state == HotKeyState::Pressed
                        && let Some(hk) = hotkeys.as_ref()
                        && let Some(mapped) = hk.lookup(ev.id)
                    {
                        let _ = ev_tx.send(mapped);
                    }
                }
            }

            if let Some(hk) = hotkeys.as_mut() {
                hk.unregister_all();
            }
            discord.shutdown();
            drop(tray_icon);
            if let Some(mut controls) = smtc.take() {
                let _ = controls.detach();
            }
            if let Some(h) = hwnd {
                unsafe {
                    let _ = DestroyWindow(h);
                    PostQuitMessage(0);
                }
            }
            drop(wake_owned);
        });

    let join = match join_res {
        Ok(j) => j,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(HANDLE(cmd_event as *mut c_void));
            }
            return Err(PlatformError::Os(format!(
                "failed to spawn platform thread: {e}"
            )));
        }
    };

    Ok((
        PlatformHandle {
            cmd_tx,
            cmd_event,
            thread: Arc::new(Mutex::new(Some(join))),
        },
        ev_rx,
    ))
}

pub fn set_autostart(enabled: bool) -> Result<(), PlatformError> {
    let key_w = to_wide_null(RUN_REG_KEY);
    let val_w = to_wide_null(RUN_REG_VALUE);
    unsafe {
        let mut hkey_raw: *mut c_void = std::ptr::null_mut();
        let status = WIN32_ERROR(RegCreateKeyExW(
            HKEY_CURRENT_USER.0,
            key_w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE.0,
            std::ptr::null(),
            &mut hkey_raw,
            std::ptr::null_mut(),
        ));
        if status.is_err() {
            return Err(PlatformError::Os(format!("RegCreateKeyExW failed: {status:?}")));
        }
        let hkey = HKEY(hkey_raw);

        let res = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| PlatformError::Os(e.to_string()))?;
            let cmd = format!("\"{}\"", exe.display());
            let data_w = to_wide_null(&cmd);
            let bytes = std::slice::from_raw_parts(
                data_w.as_ptr() as *const u8,
                data_w.len() * std::mem::size_of::<u16>(),
            );
            let st = RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), None, REG_SZ, Some(bytes));
            if st.is_err() {
                Err(PlatformError::Os(format!("RegSetValueExW failed: {st:?}")))
            } else {
                Ok(())
            }
        } else {
            let st = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            if st.is_err() && st != ERROR_FILE_NOT_FOUND {
                Err(PlatformError::Os(format!("RegDeleteValueW failed: {st:?}")))
            } else {
                Ok(())
            }
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

pub fn is_autostart_enabled() -> bool {
    let key_w = to_wide_null(RUN_REG_KEY);
    let val_w = to_wide_null(RUN_REG_VALUE);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), None, KEY_READ, &mut hkey)
            .is_err()
        {
            return false;
        }
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let query_size = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        );
        let enabled = if query_size.is_ok()
            && (value_type == REG_SZ || value_type == REG_EXPAND_SZ)
            && size >= 2
            && size <= MAX_AUTOSTART_REG_BYTES
        {
            let mut buf = vec![0u8; size as usize];
            let mut read_size = size;
            if RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buf.as_mut_ptr()),
                Some(&mut read_size),
            )
            .is_ok()
                && (value_type == REG_SZ || value_type == REG_EXPAND_SZ)
                && read_size >= 2
            {
                let u16_len = (read_size as usize).min(buf.len()) / 2;
                let units: Vec<u16> = buf[..u16_len * 2]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let trimmed_len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let val = String::from_utf16_lossy(&units[..trimmed_len]);
                !val.trim().is_empty()
            } else {
                false
            }
        } else {
            false
        };
        let _ = RegCloseKey(hkey);
        enabled
    }
}

pub fn open_external_url(raw: &str) -> Result<(), PlatformError> {
    let clean = crate::validate_external_https_url(raw)?;
    let op_w = to_wide_null("open");
    let url_w = to_wide_null(&clean);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op_w.as_ptr(),
            url_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if rc <= 32 {
        return Err(PlatformError::Os(format!(
            "ShellExecuteW failed with code {rc}"
        )));
    }
    Ok(())
}

const NT_VERSION_REG_KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
const MAX_REG_STR_BYTES: u32 = 4096;

fn reg_query_string(hkey: HKEY, name: &str) -> Option<String> {
    let val_w = to_wide_null(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    let st = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        )
    };
    if st.is_err()
        || (value_type != REG_SZ && value_type != REG_EXPAND_SZ)
        || size < 2
        || size > MAX_REG_STR_BYTES
    {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let mut read_size = size;
    let st = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buf.as_mut_ptr()),
            Some(&mut read_size),
        )
    };
    if st.is_err() || read_size < 2 {
        return None;
    }
    let u16_len = (read_size as usize).min(buf.len()) / 2;
    let units: Vec<u16> = buf[..u16_len * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let trimmed_len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    let val = String::from_utf16_lossy(&units[..trimmed_len]).trim().to_string();
    (!val.is_empty()).then_some(val)
}

fn reg_query_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let val_w = to_wide_null(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut buf = [0u8; 4];
    let mut size = 4u32;
    let st = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    if st.is_ok() && value_type == REG_DWORD && size == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

pub(crate) fn format_windows_version_string(
    product_name: Option<&str>,
    display_version: Option<&str>,
    build_number: Option<&str>,
    ubr: Option<u32>,
) -> String {
    let build_num_parsed = build_number.and_then(|s| s.trim().parse::<u32>().ok());
    let mut product = product_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Windows")
        .to_string();
    if build_num_parsed.is_some_and(|b| b >= 22000) && product.starts_with("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }

    let mut out = product;
    if let Some(dv) = display_version.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(' ');
        out.push_str(dv);
    }
    if let Some(bn) = build_number.map(str::trim).filter(|s| !s.is_empty()) {
        match ubr {
            Some(u) => out.push_str(&format!(" (Build {bn}.{u})")),
            None => out.push_str(&format!(" (Build {bn})")),
        }
    } else {
        out.push_str(" (unknown build)");
    }
    out
}

pub fn os_version_string() -> String {
    let key_w = to_wide_null(NT_VERSION_REG_KEY);
    let mut hkey = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key_w.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if opened.is_err() {
        return "Windows (unknown build)".to_string();
    }
    let product = reg_query_string(hkey, "ProductName");
    let display_version = reg_query_string(hkey, "DisplayVersion");
    let build_number = reg_query_string(hkey, "CurrentBuildNumber");
    let ubr = reg_query_dword(hkey, "UBR");
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    format_windows_version_string(
        product.as_deref(),
        display_version.as_deref(),
        build_number.as_deref(),
        ubr,
    )
}

pub fn open_local_dir(path: &Path) -> Result<(), PlatformError> {
    if !path.is_dir() {
        return Err(PlatformError::Os(format!(
            "directory does not exist: {}",
            path.display()
        )));
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = canonical.to_string_lossy();
    let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    std::process::Command::new("explorer.exe")
        .arg(cleaned)
        .spawn()
        .map_err(|e| PlatformError::Os(format!("failed to open directory in Explorer: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_windows_11_version_from_registry_fields() {
        assert_eq!(
            format_windows_version_string(
                Some("Windows 10 Pro"),
                Some("24H2"),
                Some("26100"),
                Some(2894),
            ),
            "Windows 11 Pro 24H2 (Build 26100.2894)"
        );
        assert_eq!(
            format_windows_version_string(Some("Windows 10 Home"), Some("22H2"), Some("19045"), None),
            "Windows 10 Home 22H2 (Build 19045)"
        );
        assert_eq!(
            format_windows_version_string(None, None, None, None),
            "Windows (unknown build)"
        );
    }

    #[test]
    fn single_instance_second_acquire_detects_existing_and_releases_on_drop() {
        let pid = std::process::id();
        let mutex_name = format!("Local\\ScDesktopTest_SingleInstance_{pid}");
        let event_name = format!("Local\\ScDesktopTest_WakeEvent_{pid}");

        let first = acquire_single_instance_named(&mutex_name, &event_name);
        let guard = match first {
            SingleInstanceOutcome::Primary(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("first acquire should succeed"),
        };

        let second = acquire_single_instance_named(&mutex_name, &event_name);
        assert!(matches!(second, SingleInstanceOutcome::AlreadyRunning));

        drop(guard);
        let third = acquire_single_instance_named(&mutex_name, &event_name);
        assert!(matches!(third, SingleInstanceOutcome::Primary(_)));
    }

    #[test]
    fn tray_tooltip_omits_empty_artist_and_truncates_utf16_units() {
        assert_eq!(format_tray_tooltip("", "Solo Track"), "Solo Track");
        assert_eq!(format_tray_tooltip("   ", "Solo Track"), "Solo Track");
        assert_eq!(
            format_tray_tooltip("Artist", "Song"),
            "Artist — Song"
        );
        let emoji_title = "🎵".repeat(100);
        let tip = format_tray_tooltip("", &emoji_title);
        assert!(tip.encode_utf16().count() <= MAX_TRAY_TOOLTIP_UTF16_UNITS);
    }
}
