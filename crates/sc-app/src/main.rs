#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod app;
mod artwork;
mod bezier_editor;
mod dj_voice_client;
mod drm_deck;
mod eq_editor;
mod i18n;
mod icons;
mod theme;
mod updater;
mod waveform;

use std::sync::{Mutex, OnceLock};

use sc_platform::{PlatformEvent, PlatformHandle, SingleInstanceOutcome};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::App;

static PLATFORM_HANDLE_CELL: OnceLock<Mutex<Option<PlatformHandle>>> = OnceLock::new();
static PLATFORM_EVENTS_CELL: OnceLock<Mutex<Option<UnboundedReceiver<PlatformEvent>>>> =
    OnceLock::new();

pub fn take_platform_handle() -> Option<PlatformHandle> {
    PLATFORM_HANDLE_CELL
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
            // Existing instance was signaled via WakeEvent to restore/focus its window.
            return Ok(());
        }
    };

    let settings = sc_storage::AppStorage::open_default()
        .ok()
        .and_then(|st| st.db.load_settings().ok())
        .unwrap_or_default();

    if let Ok((handle, rx)) = sc_platform::start_platform(
        &instance_guard,
        settings.global_hotkeys_enabled,
        settings.discord_rpc_enabled,
    ) {
        let _ = PLATFORM_HANDLE_CELL.set(Mutex::new(Some(handle)));
        let _ = PLATFORM_EVENTS_CELL.set(Mutex::new(Some(rx)));
    }

    let result = iced::daemon(App::boot, App::update, App::view)
        .font(include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-Medium.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-SemiBold.ttf").as_slice())
        .font(include_bytes!("../assets/fonts/Inter-Bold.ttf").as_slice())
        .default_font(theme::FONT_REGULAR)
        .antialiasing(true)
        .title(App::title)
        .theme(App::theme)
        .subscription(App::subscription)
        .run();

    // Ensure platform thread exits cleanly if still alive after daemon teardown.
    if let Some(handle) = take_platform_handle() {
        handle.shutdown();
    }
    drop(instance_guard);
    result
}
