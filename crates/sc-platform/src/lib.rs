pub mod discord;
pub mod icon;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{
    PlatformHandle, SingleInstanceGuard, acquire_single_instance, is_autostart_enabled,
    set_autostart, start_platform,
};

#[cfg(not(windows))]
mod fallback;
#[cfg(not(windows))]
pub use fallback::{
    PlatformHandle, SingleInstanceGuard, acquire_single_instance, is_autostart_enabled,
    set_autostart, start_platform,
};

pub use icon::generate_tray_rgba_icon;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("platform error: {0}")]
    Os(String),
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    ShowOrFocusMain,
    ToggleMiniPlayer,
    PlayPause,
    Play,
    Pause,
    NextTrack,
    PrevTrack,
    VolumeUp,
    VolumeDown,
    ToggleMute,
    OpenLikeAction,
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaNowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_url: Option<String>,
    pub duration_ms: u64,
    pub playing: bool,
    pub position_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyBindingSpec {
    pub label: &'static str,
    pub shortcut_display: &'static str,
}

pub fn default_hotkey_specs() -> Vec<HotkeyBindingSpec> {
    vec![
        HotkeyBindingSpec {
            label: "Play / Pause",
            shortcut_display: "Ctrl+Alt+P",
        },
        HotkeyBindingSpec {
            label: "Next Track",
            shortcut_display: "Ctrl+Alt+Right",
        },
        HotkeyBindingSpec {
            label: "Previous Track",
            shortcut_display: "Ctrl+Alt+Left",
        },
        HotkeyBindingSpec {
            label: "Volume Up",
            shortcut_display: "Ctrl+Alt+Up",
        },
        HotkeyBindingSpec {
            label: "Volume Down",
            shortcut_display: "Ctrl+Alt+Down",
        },
        HotkeyBindingSpec {
            label: "Toggle Mute",
            shortcut_display: "Ctrl+Alt+M",
        },
        HotkeyBindingSpec {
            label: "Like / Open on SC",
            shortcut_display: "Ctrl+Alt+L",
        },
    ]
}

pub enum SingleInstanceOutcome {
    Primary(SingleInstanceGuard),
    AlreadyRunning,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn default_hotkey_specs_non_empty_and_unique() {
        let specs = default_hotkey_specs();
        assert!(!specs.is_empty());
        let mut seen = HashSet::new();
        for spec in specs {
            assert!(
                seen.insert(spec.shortcut_display),
                "duplicate shortcut: {}",
                spec.shortcut_display
            );
        }
    }
}
