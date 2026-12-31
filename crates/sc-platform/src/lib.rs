pub mod discord;
pub mod hotkeys;
pub mod icon;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{
    PlatformHandle, SingleInstanceGuard, acquire_single_instance, detect_system_language_code,
    is_autostart_enabled, open_external_url, open_local_dir, os_version_string, set_autostart,
    start_platform,
};

#[cfg(unix)]
mod unix_common;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{PlatformHandle, start_platform};
#[cfg(target_os = "linux")]
pub use unix_common::{
    SingleInstanceGuard, acquire_single_instance, detect_system_language_code,
    is_autostart_enabled, open_external_url, open_local_dir, os_version_string, set_autostart,
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{PlatformHandle, start_platform};
#[cfg(target_os = "macos")]
pub use unix_common::{
    SingleInstanceGuard, acquire_single_instance, detect_system_language_code,
    is_autostart_enabled, open_external_url, open_local_dir, os_version_string, set_autostart,
};

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod fallback;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub use fallback::{
    PlatformHandle, SingleInstanceGuard, acquire_single_instance, detect_system_language_code,
    is_autostart_enabled, open_external_url, open_local_dir, os_version_string, set_autostart,
    start_platform,
};

pub use hotkeys::{action_to_event, format_hotkey_display, parse_global_hotkey};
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
    HotkeyRegistrationStatus(Vec<(sc_model::HotkeyAction, String)>),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuLabels {
    pub show_player: String,
    pub mini_player: String,
    pub play_pause: String,
    pub next_track: String,
    pub prev_track: String,
    pub quit: String,
}

impl Default for TrayMenuLabels {
    fn default() -> Self {
        Self {
            show_player: "Show Player".to_string(),
            mini_player: "Mini-Player".to_string(),
            play_pause: "Play / Pause".to_string(),
            next_track: "Next Track".to_string(),
            prev_track: "Previous Track".to_string(),
            quit: "Quit".to_string(),
        }
    }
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
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+P"
            } else {
                "Ctrl+Alt+P"
            },
        },
        HotkeyBindingSpec {
            label: "Next Track",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+Right"
            } else {
                "Ctrl+Alt+Right"
            },
        },
        HotkeyBindingSpec {
            label: "Previous Track",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+Left"
            } else {
                "Ctrl+Alt+Left"
            },
        },
        HotkeyBindingSpec {
            label: "Volume Up",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+Up"
            } else {
                "Ctrl+Alt+Up"
            },
        },
        HotkeyBindingSpec {
            label: "Volume Down",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+Down"
            } else {
                "Ctrl+Alt+Down"
            },
        },
        HotkeyBindingSpec {
            label: "Toggle Mute",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+M"
            } else {
                "Ctrl+Alt+M"
            },
        },
        HotkeyBindingSpec {
            label: "Like / Open on SC",
            shortcut_display: if cfg!(target_os = "macos") {
                "Ctrl+Opt+L"
            } else {
                "Ctrl+Alt+L"
            },
        },
    ]
}

pub fn validate_external_https_url(raw: &str) -> Result<String, PlatformError> {
    use std::net::{Ipv4Addr, Ipv6Addr};

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Os("external URL is empty".to_string()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(PlatformError::Os(
            "external URL must not contain whitespace, control characters, or backslashes"
                .to_string(),
        ));
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(PlatformError::Os(
            "external URL must start with https://".to_string(),
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(PlatformError::Os(
            "external URL has invalid host or embedded credentials".to_string(),
        ));
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_str, port_part)) = after_open.split_once(']') else {
            return Err(PlatformError::Os(
                "external URL has malformed IPv6 host".to_string(),
            ));
        };
        if !port_part.is_empty() {
            let Some(port_str) = port_part.strip_prefix(':') else {
                return Err(PlatformError::Os(
                    "external URL has invalid IPv6 port separator".to_string(),
                ));
            };
            validate_url_port(port_str)?;
        }
        let addr: Ipv6Addr = ipv6_str.parse().map_err(|_| {
            PlatformError::Os("external URL has invalid IPv6 address".to_string())
        })?;
        if is_forbidden_ipv6(addr) {
            return Err(PlatformError::Os(
                "external URL must not target local or non-public IPv6 addresses".to_string(),
            ));
        }
        return Ok(trimmed.to_string());
    }

    let (host_raw, port_opt) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.contains(':') {
                return Err(PlatformError::Os(
                    "external URL has invalid host/port syntax".to_string(),
                ));
            }
            (h, Some(p))
        }
        None => (authority, None),
    };
    if let Some(port_str) = port_opt {
        validate_url_port(port_str)?;
    }

    if host_raw.is_empty()
        || !host_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(PlatformError::Os(
            "external URL host contains invalid characters".to_string(),
        ));
    }
    let host_check = host_raw.strip_suffix('.').unwrap_or(host_raw);
    if host_check.is_empty() || host_check.contains("..") {
        return Err(PlatformError::Os(
            "external URL host is malformed".to_string(),
        ));
    }
    let host_lower = host_check.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(PlatformError::Os(
            "external URL must not target localhost or local domains".to_string(),
        ));
    }

    for label in host_lower.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return Err(PlatformError::Os(
                "external URL host contains invalid label".to_string(),
            ));
        }
    }

    if let Ok(ip) = host_lower.parse::<Ipv4Addr>() {
        if is_forbidden_ipv4(ip) {
            return Err(PlatformError::Os(
                "external URL must not target local or non-public IPv4 addresses".to_string(),
            ));
        }
        return Ok(trimmed.to_string());
    }

    // Reject obfuscated numeric IPv4 forms (decimal 2130706433, hex 0x7f000001, octal 0177.0.0.1, shorthand 127.1).
    let last_label = host_lower.rsplit('.').next().unwrap_or("");
    if is_numeric_label(last_label) {
        return Err(PlatformError::Os(
            "external URL must not use numeric or obfuscated IP hosts".to_string(),
        ));
    }

    Ok(trimmed.to_string())
}

fn validate_url_port(port_str: &str) -> Result<u16, PlatformError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PlatformError::Os(
            "external URL port must be numeric".to_string(),
        ));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| PlatformError::Os("external URL port out of range".to_string()))?;
    if port == 0 {
        return Err(PlatformError::Os(
            "external URL port must be in 1..=65535".to_string(),
        ));
    }
    Ok(port)
}

fn is_numeric_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if label.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(hex) = label.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

fn is_forbidden_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let oct = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || oct[0] == 0
        || (oct[0] == 100 && (64..=127).contains(&oct[1])) // CGNAT 100.64.0.0/10
        || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19)) // Benchmarking 198.18.0.0/15
        || oct[0] >= 240 // Reserved 240.0.0.0/4
}

fn is_forbidden_ipv6(ip: std::net::Ipv6Addr) -> bool {
    let seg = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
        // ::, ::1, and deprecated IPv4-compatible addresses
        return true;
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg[0] & 0xffc0) == 0xfe80 // Link-local fe80::/10
        || (seg[0] & 0xfe00) == 0xfc00 // Unique local fc00::/7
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
            assert!(parse_global_hotkey(spec.shortcut_display).is_ok());
        }
    }

    #[test]
    fn parse_global_hotkey_supports_combos_fkeys_and_media_keys() {
        assert!(parse_global_hotkey("Ctrl+Alt+P").is_ok());
        assert!(parse_global_hotkey("Ctrl+Shift+Right").is_ok());
        assert!(parse_global_hotkey("Super+Opt+Space").is_ok());
        assert!(parse_global_hotkey("F9").is_ok());
        assert!(parse_global_hotkey("MediaPlayPause").is_ok());
        assert!(parse_global_hotkey("AudioVolumeUp").is_ok());
        assert!(parse_global_hotkey("P").is_err());
        assert!(parse_global_hotkey("Ctrl+").is_err());
        assert!(parse_global_hotkey("").is_err());
        let disp = format_hotkey_display("Ctrl+Alt+P");
        if cfg!(target_os = "macos") {
            assert_eq!(disp, "Ctrl+Opt+P");
        } else {
            assert_eq!(disp, "Ctrl+Alt+P");
        }
    }

    #[test]
    fn validates_external_https_urls_strictly() {
        assert!(
            validate_external_https_url(
                "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases"
            )
            .is_ok()
        );
        assert!(validate_external_https_url("http://example.com").is_err());
        assert!(validate_external_https_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_external_https_url("javascript:alert(1)").is_err());
        assert!(validate_external_https_url("https://github.com/a b").is_err());
        assert!(validate_external_https_url("https://user:pass@github.com/repo").is_err());
        assert!(validate_external_https_url("https://soundcloud.com:443/user").is_ok());
        assert!(validate_external_https_url("https://1.1.1.1/").is_ok());
        assert!(validate_external_https_url("https://localhost/").is_err());
        assert!(validate_external_https_url("https://sub.localhost/").is_err());
        assert!(validate_external_https_url("https://service.local/").is_err());
        assert!(validate_external_https_url("https://127.0.0.1/").is_err());
        assert!(validate_external_https_url("https://10.0.0.1/").is_err());
        assert!(validate_external_https_url("https://172.16.0.1/").is_err());
        assert!(validate_external_https_url("https://192.168.1.1/").is_err());
        assert!(validate_external_https_url("https://169.254.169.254/").is_err());
        assert!(validate_external_https_url("https://0.0.0.0/").is_err());
        assert!(validate_external_https_url("https://2130706433/").is_err());
        assert!(validate_external_https_url("https://0x7f000001/").is_err());
        assert!(validate_external_https_url("https://0177.0.0.1/").is_err());
        assert!(validate_external_https_url("https://127.1/").is_err());
        assert!(validate_external_https_url("https://[::1]/").is_err());
        assert!(validate_external_https_url("https://[fe80::1]/").is_err());
        assert!(validate_external_https_url("https://[fc00::1]/").is_err());
        assert!(validate_external_https_url("https://[::ffff:127.0.0.1]/").is_err());
        assert!(validate_external_https_url("https://example.com:0/").is_err());
        assert!(validate_external_https_url("https://example.com:99999/").is_err());
        assert!(validate_external_https_url("https://example.com:abc/").is_err());
        assert!(validate_external_https_url("https://evil.com\\@github.com").is_err());
    }
}
