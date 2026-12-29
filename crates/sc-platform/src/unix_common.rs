use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::{PlatformError, SingleInstanceOutcome};

#[cfg(target_os = "macos")]
const MACOS_PLIST_NAME: &str = "com.mrketa.soundcloud-true-shuffle-desktop.plist";
#[cfg(any(target_os = "macos", test))]
const MACOS_BUNDLE_LABEL: &str = "com.mrketa.soundcloud-true-shuffle-desktop";
#[cfg(not(target_os = "macos"))]
const LINUX_DESKTOP_NAME: &str = "soundcloud-true-shuffle-desktop.desktop";

pub struct SingleInstanceGuard {
    socket_path: PathBuf,
    listener: Mutex<Option<UnixListener>>,
}

impl SingleInstanceGuard {
    pub(crate) fn take_listener(&self) -> Option<UnixListener> {
        self.listener.lock().ok().and_then(|mut g| g.take())
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.listener.lock() {
            let _ = g.take();
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

fn default_socket_path() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(runtime).join("sc-desktop-player.sock");
    }
    let id_tag = unix_uid_or_user_tag();
    std::env::temp_dir().join(format!("sc-desktop-player-{id_tag}.sock"))
}

fn unix_uid_or_user_tag() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:")
                && let Some(uid) = rest.split_whitespace().next()
                && uid.bytes().all(|b| b.is_ascii_digit())
            {
                return uid.to_string();
            }
        }
    }
    let raw = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_string());
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if sanitized.is_empty() {
        "user".to_string()
    } else {
        sanitized
    }
}

pub fn acquire_single_instance() -> SingleInstanceOutcome {
    acquire_single_instance_at(default_socket_path())
}

pub(crate) fn acquire_single_instance_at(socket_path: PathBuf) -> SingleInstanceOutcome {
    if let Some(parent) = socket_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    if socket_path.exists() {
        match UnixStream::connect(&socket_path) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = stream.write_all(b"WAKE\n");
                let _ = stream.flush();
                return SingleInstanceOutcome::AlreadyRunning;
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound
                ) =>
            {
                let _ = std::fs::remove_file(&socket_path);
            }
            Err(_) => {
                let _ = std::fs::remove_file(&socket_path);
            }
        }
    }

    match UnixListener::bind(&socket_path) {
        Ok(listener) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &socket_path,
                    std::fs::Permissions::from_mode(0o600),
                );
            }
            let _ = listener.set_nonblocking(true);
            SingleInstanceOutcome::Primary(SingleInstanceGuard {
                socket_path,
                listener: Mutex::new(Some(listener)),
            })
        }
        Err(_) => SingleInstanceOutcome::Primary(SingleInstanceGuard {
            socket_path,
            listener: Mutex::new(None),
        }),
    }
}

pub(crate) fn is_wake_message(stream: &mut UnixStream) -> bool {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buf = [0u8; 32];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => buf[..n].starts_with(b"WAKE"),
        _ => false,
    }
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
    raw.chars().take(127).collect()
}

pub(crate) fn parse_lang_tag(raw: &str) -> &'static str {
    let primary = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == ',')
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

#[cfg(target_os = "macos")]
pub(crate) fn parse_apple_languages_output(raw: &str) -> &'static str {
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches('(').trim_end_matches(')');
        let token = trimmed
            .trim()
            .trim_end_matches(',')
            .trim_matches('"')
            .trim();
        if !token.is_empty() {
            return parse_lang_tag(token);
        }
    }
    "en"
}

pub fn detect_system_language_code() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        if let Some(raw) = std::env::var("LC_ALL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var("LANG").ok().filter(|v| !v.trim().is_empty()))
            && raw != "C"
            && raw != "POSIX"
        {
            return parse_lang_tag(&raw);
        }
        if let Ok(out) = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return parse_apple_languages_output(&text);
        }
        "en"
    }
    #[cfg(not(target_os = "macos"))]
    {
        let raw = std::env::var("LC_ALL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                std::env::var("LC_MESSAGES")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            })
            .or_else(|| std::env::var("LANG").ok().filter(|v| !v.trim().is_empty()))
            .unwrap_or_default();
        parse_lang_tag(&raw)
    }
}

fn autostart_file_path() -> Result<PathBuf, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir()
            .ok_or_else(|| PlatformError::Os("could not determine HOME directory".to_string()))?;
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join(MACOS_PLIST_NAME))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let cfg_dir = if let Some(xdg) =
            std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty())
        {
            PathBuf::from(xdg)
        } else {
            dirs::config_dir()
                .ok_or_else(|| PlatformError::Os("could not determine config directory".to_string()))?
        };
        Ok(cfg_dir.join("autostart").join(LINUX_DESKTOP_NAME))
    }
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn format_macos_launch_agent_plist(exe_path: &str) -> String {
    let escaped = xml_escape(exe_path);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{MACOS_BUNDLE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

#[cfg(any(not(target_os = "macos"), test))]
fn escape_xdg_exec_arg(exe_path: &str) -> String {
    // Pass 1: escape XDG field codes (`%` -> `%%`) and double-quoted Exec reserved characters.
    let mut quoted = String::with_capacity(exe_path.len() + 8);
    quoted.push('"');
    for ch in exe_path.chars() {
        match ch {
            '%' => quoted.push_str("%%"),
            '\\' | '"' | '`' | '$' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    // Pass 2: desktop-entry `string` value escaping (`\` -> `\\`).
    quoted.replace('\\', "\\\\")
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn format_linux_desktop_entry(exe_path: &str) -> String {
    let exec_arg = escape_xdg_exec_arg(exe_path);
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name=SoundCloud True Shuffle Desktop\n\
Comment=Native Low-RAM SoundCloud Desktop Player\n\
Exec={exec_arg}\n\
Icon=soundcloud-true-shuffle-desktop\n\
Terminal=false\n\
Categories=AudioVideo;Audio;Player;\n\
StartupWMClass=soundcloud-true-shuffle-desktop\n\
X-GNOME-Autostart-enabled=true\n"
    )
}

pub fn is_autostart_enabled() -> bool {
    autostart_file_path().is_ok_and(|p| p.exists())
}

pub fn set_autostart(enabled: bool) -> Result<(), PlatformError> {
    let path = autostart_file_path()?;
    if !enabled {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| PlatformError::Os(format!("failed to remove autostart file: {e}")))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe()
        .map_err(|e| PlatformError::Os(format!("failed to resolve current executable: {e}")))?;
    let exe_str = exe.to_string_lossy();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PlatformError::Os(format!("failed to create autostart directory: {e}")))?;
    }
    #[cfg(target_os = "macos")]
    let contents = format_macos_launch_agent_plist(&exe_str);
    #[cfg(not(target_os = "macos"))]
    let contents = format_linux_desktop_entry(&exe_str);

    std::fs::write(&path, contents)
        .map_err(|e| PlatformError::Os(format!("failed to write autostart file: {e}")))?;
    Ok(())
}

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

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_sw_vers_output(raw: &str) -> Option<String> {
    let mut name = None;
    let mut version = None;
    let mut build = None;
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match k.trim() {
                "ProductName" => name = Some(val),
                "ProductVersion" => version = Some(val),
                "BuildVersion" => build = Some(val),
                _ => {}
            }
        }
    }
    let name = name.unwrap_or("macOS");
    match (version, build) {
        (Some(v), Some(b)) => Some(format!("{name} {v} ({b})")),
        (Some(v), None) => Some(format!("{name} {v}")),
        (None, Some(b)) => Some(format!("{name} ({b})")),
        (None, None) => None,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn parse_os_release_pretty_name(raw: &str) -> Option<String> {
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
            let cleaned = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

pub fn os_version_string() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("sw_vers").output()
            && out.status.success()
            && let Some(parsed) = parse_sw_vers_output(&String::from_utf8_lossy(&out.stdout))
        {
            return parsed;
        }
        "macOS (unknown version)".to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let base = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| parse_os_release_pretty_name(&s))
            .unwrap_or_else(|| "Linux (unknown distro)".to_string());
        let session_type = std::env::var("XDG_SESSION_TYPE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("WAYLAND_DISPLAY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|_| "wayland".to_string())
            });
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        match (session_type, desktop) {
            (Some(st), Some(de)) => format!("{base} ({st}, {de})"),
            (Some(st), None) => format!("{base} ({st})"),
            (None, Some(de)) => format!("{base} ({de})"),
            (None, None) => base,
        }
    }
}

pub fn open_local_dir(path: &Path) -> Result<(), PlatformError> {
    if !path.is_dir() {
        return Err(PlatformError::Os(format!(
            "directory does not exist: {}",
            path.display()
        )));
    }
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd)
        .arg(path)
        .spawn()
        .map_err(|e| PlatformError::Os(format!("failed to open directory: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_os_version_strings() {
        let sw = "ProductName:\tmacOS\nProductVersion:\t15.3.1\nBuildVersion:\t24D70\n";
        assert_eq!(parse_sw_vers_output(sw).as_deref(), Some("macOS 15.3.1 (24D70)"));
        let rel = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\n";
        assert_eq!(parse_os_release_pretty_name(rel).as_deref(), Some("Arch Linux"));
    }

    #[test]
    fn parses_lang_tags_and_autostart_formats() {
        assert_eq!(parse_lang_tag("de_DE.UTF-8"), "de");
        assert_eq!(parse_lang_tag("ja_JP.UTF-8"), "ja");
        assert_eq!(parse_lang_tag("pt_BR"), "pt");
        assert_eq!(parse_lang_tag("tr-TR"), "tr");
        assert_eq!(parse_lang_tag("C"), "en");

        let plist = format_macos_launch_agent_plist("/Applications/App & Co.app/bin");
        assert!(plist.contains("App &amp; Co.app"));
        assert!(plist.contains("<key>RunAtLoad</key>"));

        let desktop = format_linux_desktop_entry("/usr/lib/sc/sc-desktop-player");
        assert!(desktop.contains("Exec=\"/usr/lib/sc/sc-desktop-player\""));
        assert!(desktop.contains("StartupWMClass=soundcloud-true-shuffle-desktop"));
        assert!(desktop.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn linux_desktop_entry_escapes_xdg_exec_special_chars() {
        let path = r#"/opt/my app/$100/`cmd`/"q"/\b/%U"#;
        let desktop = format_linux_desktop_entry(path);
        let exec_line = desktop
            .lines()
            .find(|l| l.starts_with("Exec="))
            .expect("Exec line missing");
        assert_eq!(
            exec_line,
            r#"Exec="/opt/my app/\\$100/\\`cmd\\`/\\"q\\"/\\\\b/%%U""#
        );
    }

    #[test]
    fn unix_single_instance_socket_delivers_wake() {
        let sock = std::env::temp_dir().join(format!(
            "sc-platform-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);

        let guard = match acquire_single_instance_at(sock.clone()) {
            SingleInstanceOutcome::Primary(g) => g,
            SingleInstanceOutcome::AlreadyRunning => panic!("expected primary"),
        };
        let listener = guard.take_listener().expect("listener must be present");

        assert!(matches!(
            acquire_single_instance_at(sock.clone()),
            SingleInstanceOutcome::AlreadyRunning
        ));

        let mut woke = false;
        for _ in 0..20 {
            if let Ok((mut stream, _)) = listener.accept() {
                woke = is_wake_message(&mut stream);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(woke);
        drop(guard);
        assert!(!sock.exists());
    }
}
