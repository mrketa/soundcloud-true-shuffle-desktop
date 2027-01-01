#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod app;
mod artwork;
mod backdrop;
mod bezier_editor;
mod diagnostics;
mod dj_voice_client;
mod drm_deck;
mod eq_editor;
mod i18n;
mod icons;
mod memory;
mod metadata;
mod theme;
mod updater;
mod waveform;

use std::sync::{Mutex, OnceLock};

use sc_platform::{PlatformEvent, PlatformHandle, SingleInstanceOutcome};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::App;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

static INITIAL_STORAGE_CELL: OnceLock<Mutex<Option<sc_storage::AppStorage>>> = OnceLock::new();
#[cfg(not(target_os = "macos"))]
static PLATFORM_HANDLE_CELL: OnceLock<Mutex<Option<PlatformHandle>>> = OnceLock::new();
static PLATFORM_EVENTS_CELL: OnceLock<Mutex<Option<UnboundedReceiver<PlatformEvent>>>> =
    OnceLock::new();
#[cfg(target_os = "macos")]
static SINGLE_INSTANCE_GUARD_CELL: OnceLock<Mutex<Option<sc_platform::SingleInstanceGuard>>> =
    OnceLock::new();

#[cfg(not(target_os = "macos"))]
pub fn take_platform_handle() -> Option<PlatformHandle> {
    PLATFORM_HANDLE_CELL
        .get()
        .and_then(|m| m.lock().ok()?.take())
}

#[cfg(target_os = "macos")]
pub fn init_macos_platform(
    hotkeys_enabled: bool,
    hotkey_bindings: sc_model::GlobalHotkeyBindings,
    discord_enabled: bool,
) -> Option<PlatformHandle> {
    let guard_mutex = SINGLE_INSTANCE_GUARD_CELL.get()?;
    let guard = guard_mutex.lock().ok()?;
    let si = guard.as_ref()?;
    let (handle, rx) =
        sc_platform::start_platform(si, hotkeys_enabled, hotkey_bindings, discord_enabled).ok()?;
    if let Some(cell) = PLATFORM_EVENTS_CELL.get() {
        if let Ok(mut slot) = cell.lock() {
            *slot = Some(rx);
        }
    } else {
        let _ = PLATFORM_EVENTS_CELL.set(Mutex::new(Some(rx)));
    }
    Some(handle)
}

pub fn take_initial_storage() -> Option<sc_storage::AppStorage> {
    INITIAL_STORAGE_CELL
        .get()
        .and_then(|m| m.lock().ok()?.take())
}

pub fn take_platform_events() -> Option<UnboundedReceiver<PlatformEvent>> {
    PLATFORM_EVENTS_CELL
        .get()
        .and_then(|m| m.lock().ok()?.take())
}

fn main() -> iced::Result {
    let instance_guard = match sc_platform::acquire_single_instance() {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::AlreadyRunning => {
            // Existing instance was signaled via WakeEvent / Unix socket to restore/focus its window.
            // Do not initialize or rotate diagnostics logs from a secondary launching process.
            return Ok(());
        }
    };

    diagnostics::init(&sc_storage::default_data_dir());
    diagnostics::install_panic_hook();

    diagnostics::info(
        "startup",
        format!(
            "starting SoundCloud True Shuffle Desktop v{} on {} ({}) portable={}",
            env!("CARGO_PKG_VERSION"),
            sc_platform::os_version_string(),
            std::env::consts::ARCH,
            sc_storage::is_portable_mode(),
        ),
    );

    let initial_storage = sc_storage::AppStorage::open_default().ok();
    let settings = initial_storage
        .as_ref()
        .and_then(|st| st.db.load_settings().ok())
        .unwrap_or_default();
    if let Some(st) = initial_storage {
        let _ = INITIAL_STORAGE_CELL.set(Mutex::new(Some(st)));
    }
    memory::configure_renderer_env(&settings);

    #[cfg(not(target_os = "macos"))]
    {
        match sc_platform::start_platform(
            &instance_guard,
            settings.global_hotkeys_enabled,
            settings.global_hotkey_bindings.clone(),
            settings.discord_rpc_enabled,
        ) {
            Ok((handle, rx)) => {
                let _ = PLATFORM_HANDLE_CELL.set(Mutex::new(Some(handle)));
                let _ = PLATFORM_EVENTS_CELL.set(Mutex::new(Some(rx)));
            }
            Err(err) => {
                diagnostics::error("platform", format!("start_platform failed: {err}"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = SINGLE_INSTANCE_GUARD_CELL.set(Mutex::new(Some(instance_guard)));
        let _ = PLATFORM_EVENTS_CELL.set(Mutex::new(None));
    }

    let result = iced::daemon(App::boot, App::update, App::view)
        .executor::<memory::LowRamTokioExecutor>()
        .font(include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-Medium.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-SemiBold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-Bold.ttf").as_slice())
        .default_font(theme::FONT_REGULAR)
        .antialiasing(true)
        .title(App::title)
        .theme(App::theme)
        .style(App::style)
        .subscription(App::subscription)
        .run();

    // Ensure platform thread exits cleanly if still alive after daemon teardown.
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(handle) = take_platform_handle() {
            handle.shutdown();
        }
        drop(instance_guard);
    }
    #[cfg(target_os = "macos")]
    if let Some(guard_mutex) = SINGLE_INSTANCE_GUARD_CELL.get()
        && let Ok(mut slot) = guard_mutex.lock()
    {
        let _ = slot.take();
    }
    if let Err(ref err) = result {
        diagnostics::error("app", format!("iced daemon exited with error: {err}"));
    } else {
        diagnostics::info("shutdown", "clean exit");
    }
    diagnostics::flush();
    result
}
