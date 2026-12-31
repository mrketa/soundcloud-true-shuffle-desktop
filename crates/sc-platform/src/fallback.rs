#[cfg(not(windows))]
use std::path::Path;
#[cfg(not(windows))]
use tokio::sync::mpsc::UnboundedReceiver;

#[cfg(not(windows))]
use crate::{MediaNowPlaying, PlatformError, PlatformEvent, SingleInstanceOutcome};

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
pub fn acquire_single_instance() -> SingleInstanceOutcome {
    SingleInstanceOutcome::Primary(SingleInstanceGuard)
}

#[cfg(not(windows))]
#[derive(Clone)]
pub struct PlatformHandle;

#[cfg(not(windows))]
impl PlatformHandle {
    pub fn update_now_playing(&self, _now: MediaNowPlaying) {}
    pub fn update_hotkeys(&self, _enabled: bool, _bindings: sc_model::GlobalHotkeyBindings) {}
    pub fn set_discord_enabled(&self, _enabled: bool) {}
    pub fn set_tray_tooltip(&self, _tooltip: &str) {}
    pub fn set_tray_labels(&self, _labels: crate::TrayMenuLabels) {}
    pub fn shutdown(&self) {}
}

#[cfg(not(windows))]
pub fn detect_system_language_code() -> &'static str {
    let raw = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default();
    let primary = raw
        .trim()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match primary.as_str() {
        "de" => "de",
        "es" => "es",
        "fr" => "fr",
        "pt" => "pt",
        "it" => "it",
        "pl" => "pl",
        "ru" => "ru",
        "tr" => "tr",
        "ja" => "ja",
        _ => "en",
    }
}

#[cfg(not(windows))]
pub fn start_platform(
    _single_instance: &SingleInstanceGuard,
    _hotkeys_enabled: bool,
    _hotkey_bindings: sc_model::GlobalHotkeyBindings,
    _discord_enabled: bool,
) -> Result<(PlatformHandle, UnboundedReceiver<PlatformEvent>), PlatformError> {
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    Ok((PlatformHandle, rx))
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) -> Result<(), PlatformError> {
    Err(PlatformError::Unsupported("autostart not implemented on this OS".to_string()))
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn open_external_url(raw: &str) -> Result<(), PlatformError> {
    let clean = crate::validate_external_https_url(raw)?;
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd)
        .arg(&clean)
        .spawn()
        .map_err(|e| PlatformError::Os(format!("failed to open browser URL: {e}")))?;
    Ok(())
}

#[cfg(not(windows))]
pub fn os_version_string() -> String {
    format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(not(windows))]
pub fn open_local_dir(path: &Path) -> Result<(), PlatformError> {
    if !path.is_dir() {
        return Err(PlatformError::Os(format!(
            "directory does not exist: {}",
            path.display()
        )));
    }
    Err(PlatformError::Unsupported(
        "open_local_dir not implemented on this OS".to_string(),
    ))
}
