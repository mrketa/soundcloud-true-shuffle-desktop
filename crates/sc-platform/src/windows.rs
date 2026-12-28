use std::ffi::c_void;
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
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
    MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT,
    RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

use crate::discord::DiscordPresenceClient;
use crate::icon::generate_tray_rgba_icon;
use crate::{MediaNowPlaying, PlatformError, PlatformEvent, SingleInstanceOutcome};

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
        let Ok(mutex_h) = CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr())) else {
            return SingleInstanceOutcome::Primary(SingleInstanceGuard {
                mutex_handle: 0,
                wake_event_handle: 0,
            });
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex_h);
            if let Ok(wake_h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_w.as_ptr())) {
                let _ = SetEvent(wake_h);
                let _ = CloseHandle(wake_h);
            }
            return SingleInstanceOutcome::AlreadyRunning;
        }
        let wake_h = CreateEventW(None, false, false, PCWSTR(event_w.as_ptr()))
            .map(|h| h.0 as isize)
            .unwrap_or(0);
        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            mutex_handle: mutex_h.0 as isize,
            wake_event_handle: wake_h,
        })
    }
}

enum PlatformCommand {
    UpdateNowPlaying(MediaNowPlaying),
    SetHotkeysEnabled(bool),
    SetDiscordEnabled(bool),
    SetTrayTooltip(String),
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
        if self.cmd_event != 0 && Arc::strong_count(&self.thread) == 1 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.cmd_event as *mut c_void));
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

    let cmd_event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
        .map_err(|e| PlatformError::Os(format!("CreateEventW failed: {e}")))?
        .0 as isize;
    let wake_event = single_instance.wake_event_raw();

    let join = std::thread::Builder::new()
        .name("sc-platform-win32".to_string())
        .spawn(move || {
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
                    .with_tooltip("SoundCloud True Shuffle Desktop")
                    .with_icon(ic)
                    .build()
                    .ok()
            });

            let mut hotkeys = RegisteredHotkeys::new(hotkeys_enabled);
            let mut discord = DiscordPresenceClient::new(discord_enabled);

            let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(2);
            if wake_event != 0 {
                wait_handles.push(HANDLE(wake_event as *mut c_void));
            }
            if cmd_event != 0 {
                wait_handles.push(HANDLE(cmd_event as *mut c_void));
            }

            let mut running = true;
            while running {
                let wake_signaled = unsafe {
                    let wait_res = MsgWaitForMultipleObjects(
                        Some(&wait_handles),
                        false,
                        500,
                        QS_ALLINPUT,
                    );

                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    wake_event != 0 && wait_res == WAIT_OBJECT_0
                };

                if wake_signaled {
                    let _ = ev_tx.send(PlatformEvent::ShowOrFocusMain);
                }

                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        PlatformCommand::UpdateNowPlaying(now) => {
                            if let Some(controls) = smtc.as_mut() {
                                let cover = now.cover_url.as_deref();
                                let duration = if now.duration_ms > 0 {
                                    Some(Duration::from_millis(now.duration_ms))
                                } else {
                                    None
                                };
                                let _ = controls.set_metadata(MediaMetadata {
                                    title: if now.title.is_empty() {
                                        None
                                    } else {
                                        Some(now.title.as_str())
                                    },
                                    artist: if now.artist.is_empty() {
                                        None
                                    } else {
                                        Some(now.artist.as_str())
                                    },
                                    album: Some(now.album.as_str()),
                                    cover_url: cover,
                                    duration,
                                });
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
                            if let Some(ti) = tray_icon.as_ref() {
                                let tip = if now.title.is_empty() {
                                    "SoundCloud True Shuffle Desktop".to_string()
                                } else {
                                    format!("{} — {}", now.artist, now.title)
                                };
                                let _ = ti.set_tooltip(Some(tip));
                            }
                            discord.update(&now);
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
                                let _ = ti.set_tooltip(Some(tip));
                            }
                        }
                        PlatformCommand::Shutdown => {
                            running = false;
                            break;
                        }
                    }
                }

                // Check wake event explicitly using zero-timeout poll on auto-reset?
                // Handled directly below via tray/hotkey/menu draining.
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
            discord.clear_and_close();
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
        })
        .map_err(|e| PlatformError::Os(format!("failed to spawn platform thread: {e}")))?;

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
        let mut hkey = HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            None,
            None,
            Default::default(),
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if status.is_err() {
            return Err(PlatformError::Os(format!("RegCreateKeyExW failed: {status:?}")));
        }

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
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            Ok(())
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
        let mut size = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
        .is_ok()
            && size > 0;
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn open_external_url(raw: &str) -> Result<(), PlatformError> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let clean = crate::validate_external_https_url(raw)?;
    Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", &clean])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| PlatformError::Os(format!("failed to open browser URL: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
