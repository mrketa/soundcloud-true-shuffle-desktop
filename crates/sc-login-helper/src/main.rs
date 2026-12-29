mod drm_cdp;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use clap::Parser;
use serde::{Deserialize, Serialize};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use url::Url;
use wry::cookie::Cookie;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, http::Request};

const KEYRING_SERVICE: &str = "sc-desktop-player";
const KEY_OAUTH_TOKEN: &str = "oauth_token";
const KEY_DATADOME_COOKIE: &str = "datadome_cookie";
const KEY_SESSION_META: &str = "session_meta";
const KEY_REFRESH_COOKIES: &str = "refresh_cookies";
const MAX_SECRET_BLOB_UTF16_BYTES: usize = 2400;

const INIT_SCRIPT: &str = r#"(function() {
  if (window.__scDesktopObserverInstalled) return;
  window.__scDesktopObserverInstalled = true;

  const state = {
    client_id: "",
    app_version: "",
    app_locale: "",
    x_datadome_clientid: "",
    user_agent: navigator.userAgent || "",
    href: location.href || ""
  };
  let lastSentKey = "";
  let lastSentAt = 0;

  function cleanId(val) {
    if (typeof val !== "string") return "";
    const trimmed = val.trim();
    return /^[A-Za-z0-9_-]{8,64}$/.test(trimmed) ? trimmed : "";
  }

  function cleanVersion(val) {
    if (typeof val !== "string" && typeof val !== "number") return "";
    const trimmed = String(val).trim();
    return /^[A-Za-z0-9._-]{1,32}$/.test(trimmed) ? trimmed : "";
  }

  function cleanLocale(val) {
    if (typeof val !== "string") return "";
    const trimmed = val.trim().toLowerCase();
    return /^[a-z]{2}(?:-[a-z0-9]{2,8})?$/.test(trimmed) ? trimmed : "";
  }

  function observeUrl(rawUrl) {
    try {
      const u = new URL(rawUrl, location.href);
      if (!/^(?:api-v2|api)\.soundcloud\.com$/i.test(u.hostname)) return;
      const cid = cleanId(u.searchParams.get("client_id") || "");
      if (cid) state.client_id = cid;
      const av = cleanVersion(u.searchParams.get("app_version") || "");
      if (av) state.app_version = av;
      const al = cleanLocale(u.searchParams.get("app_locale") || "");
      if (al) state.app_locale = al;
    } catch (_) {}
  }

  function observeHeaders(headers) {
    if (!headers) return;
    try {
      let dd = "";
      if (typeof headers.get === "function") {
        dd = headers.get("x-datadome-clientid") || headers.get("X-DataDome-ClientId") || "";
      } else if (Array.isArray(headers)) {
        for (const pair of headers) {
          if (pair && String(pair[0]).toLowerCase() === "x-datadome-clientid") {
            dd = String(pair[1] || "");
            break;
          }
        }
      } else if (typeof headers === "object") {
        for (const k of Object.keys(headers)) {
          if (k.toLowerCase() === "x-datadome-clientid") {
            dd = String(headers[k] || "");
            break;
          }
        }
      }
      if (dd && dd.length <= 256) state.x_datadome_clientid = dd.trim();
    } catch (_) {}
  }

  function snapshotGlobals() {
    try {
      const av = cleanVersion(window.__sc_version);
      if (av) state.app_version = av;
    } catch (_) {}
    try {
      const al = cleanLocale(document.documentElement && document.documentElement.lang);
      if (al) state.app_locale = al;
    } catch (_) {}
    state.user_agent = navigator.userAgent || state.user_agent;
    state.href = location.href || state.href;
  }

  function emit(force) {
    snapshotGlobals();
    const now = Date.now();
    const key = [
      state.client_id,
      state.app_version,
      state.app_locale,
      state.x_datadome_clientid,
      state.href
    ].join("|");
    if (!force && (key === lastSentKey || now - lastSentAt < 750)) return;
    lastSentKey = key;
    lastSentAt = now;
    try {
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(JSON.stringify(state));
      }
    } catch (_) {}
  }

  const origFetch = window.fetch;
  if (typeof origFetch === "function") {
    window.fetch = function(input, init) {
      try {
        if (typeof input === "string" || input instanceof URL) {
          observeUrl(String(input));
        } else if (input && typeof input.url === "string") {
          observeUrl(input.url);
          if (input.headers) observeHeaders(input.headers);
        }
        if (init && init.headers) observeHeaders(init.headers);
        emit(false);
      } catch (_) {}
      return origFetch.apply(this, arguments);
    };
  }

  const origOpen = XMLHttpRequest.prototype.open;
  if (typeof origOpen === "function") {
    XMLHttpRequest.prototype.open = function(method, url) {
      try {
        if (url) observeUrl(String(url));
        emit(false);
      } catch (_) {}
      return origOpen.apply(this, arguments);
    };
  }

  const origSetHeader = XMLHttpRequest.prototype.setRequestHeader;
  if (typeof origSetHeader === "function") {
    XMLHttpRequest.prototype.setRequestHeader = function(name, value) {
      try {
        if (typeof name === "string" && name.toLowerCase() === "x-datadome-clientid" && value) {
          const dd = String(value).trim();
          if (dd.length <= 256) state.x_datadome_clientid = dd;
          emit(false);
        }
      } catch (_) {}
      return origSetHeader.apply(this, arguments);
    };
  }

  window.addEventListener("DOMContentLoaded", () => emit(true));
  window.addEventListener("load", () => emit(true));
  setInterval(() => emit(false), 1200);
})();"#;

#[derive(Parser, Debug)]
#[command(
    name = "sc-login-helper",
    about = "Ephemeral WebView2 sign-in and user-action helper for SoundCloud True Shuffle Desktop"
)]
struct Args {
    /// Temporary WebView2 user data directory (defaults to %TEMP%\sc-desktop-login-wv2-<pid>)
    #[arg(long)]
    user_data_dir: Option<PathBuf>,

    /// Timeout in seconds before closing automatically
    #[arg(long, default_value_t = 300)]
    timeout_secs: u64,

    /// Optional SoundCloud HTTPS URL to open in visible user-action mode (Option B)
    #[arg(long)]
    action_url: Option<String>,

    /// Optional custom window title
    #[arg(long)]
    window_title: Option<String>,

    /// Run as a headless, ultra-stripped low-RAM WebView2 DRM audio deck controlled via stdin/stdout JSON lines
    #[arg(long, default_value_t = false)]
    drm_player: bool,
}

#[derive(Debug, Clone)]
enum UserEvent {
    PollCookies,
    Timeout,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
struct ObservedMeta {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    app_version: String,
    #[serde(default)]
    app_locale: String,
    #[serde(default)]
    x_datadome_clientid: String,
    #[serde(default)]
    user_agent: String,
    #[serde(default)]
    href: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct StoredSessionMeta {
    client_id: Option<String>,
    app_version: Option<String>,
    #[serde(default = "default_locale")]
    app_locale: String,
    user_agent: Option<String>,
    x_datadome_clientid: Option<String>,
    #[serde(default)]
    captured_at_unix: u64,
}

fn default_locale() -> String {
    "en".to_string()
}

#[derive(Debug, Serialize)]
struct HelperSummary {
    status: &'static str,
    oauth_token_masked: String,
    oauth_token_len: usize,
    datadome_present: bool,
    datadome_len: usize,
    client_id: Option<String>,
    client_id_source: &'static str,
    app_version: Option<String>,
    app_locale: String,
    x_datadome_clientid_present: bool,
    refresh_cookies_bytes: usize,
    refresh_cookie_names: Vec<String>,
    user_data_dir: String,
}

fn mask_secret(secret: &str) -> String {
    if secret.is_empty() {
        return String::new();
    }
    let visible = secret.chars().take(6).collect::<String>();
    format!("{visible}...({})", secret.len())
}

fn clean_cookie_value(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() {
        return String::new();
    }
    percent_decode_lossy(s).trim().to_string()
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1]);
            let lo = hex_val(bytes[i + 2]);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_jwt_client_id(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| URL_SAFE.decode(payload_b64))
        .or_else(|_| STANDARD_NO_PAD.decode(payload_b64))
        .or_else(|_| STANDARD.decode(payload_b64))
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let cid = value
        .get("client_id")
        .or_else(|| value.get("clientId"))
        .and_then(|v| v.as_str())?
        .trim();
    if is_valid_client_id(cid) {
        Some(cid.to_string())
    } else {
        None
    }
}

fn is_valid_client_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn validate_blob_size(key: &str, value: &str) -> Result<()> {
    let utf16_bytes = value.encode_utf16().count() * 2;
    if utf16_bytes > MAX_SECRET_BLOB_UTF16_BYTES {
        bail!(
            "secret '{key}' exceeds safe Credential Manager limit ({utf16_bytes} > {MAX_SECRET_BLOB_UTF16_BYTES} UTF-16 bytes)"
        );
    }
    Ok(())
}

fn is_host_prefix_cookie(name: &str) -> bool {
    name.as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"__host-"))
}

fn validate_action_url(raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw.trim()).with_context(|| format!("invalid action URL: {raw}"))?;
    if parsed.scheme() != "https" {
        bail!("Action URL must use https:// scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Action URL must not contain embedded credentials");
    }
    if parsed.port().is_some() {
        bail!("Action URL must not specify a non-default port");
    }
    let host = parsed.host_str().unwrap_or("");
    if !host.eq_ignore_ascii_case("soundcloud.com")
        && !host.eq_ignore_ascii_case("www.soundcloud.com")
    {
        bail!("Action URL host must be soundcloud.com or www.soundcloud.com (got '{host}')");
    }
    Ok(parsed)
}

pub(crate) fn validate_drm_url(raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw.trim()).with_context(|| format!("invalid DRM URL: {raw}"))?;
    if parsed.scheme() != "https" {
        bail!("DRM URL must use https:// scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("DRM URL must not contain embedded credentials");
    }
    if parsed.port().is_some() {
        bail!("DRM URL must not specify a non-default port");
    }
    let host = parsed.host_str().unwrap_or("");
    if host.eq_ignore_ascii_case("soundcloud.com")
        || host.eq_ignore_ascii_case("www.soundcloud.com")
    {
        return Ok(parsed);
    }
    if host.eq_ignore_ascii_case("w.soundcloud.com") && parsed.path().starts_with("/player") {
        return Ok(parsed);
    }
    bail!("DRM URL host/path not allowed (got '{host}{}')", parsed.path())
}

fn is_essential_cookie_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "oauth_token"
            | "datadome"
            | "oauth_refresh_token"
            | "sc_refresh_token"
            | "refresh_token"
            | "sc_session"
            | "sc_session_id"
            | "session"
            | "__host-session"
            | "csrf_token"
            | "xsrf-token"
            | "sc_anonymous_id"
            | "sc_tracking_anonymous_id"
    ) || lower.starts_with("sc_auth")
}

fn is_low_priority_refresh_cookie(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "sc_anonymous_id" | "sc_tracking_anonymous_id")
}

fn build_compact_refresh_cookies(all_cookies: &BTreeMap<String, String>) -> (String, Vec<String>) {
    let mut candidates: Vec<(&String, &String)> = all_cookies
        .iter()
        .filter(|(name, val)| {
            is_essential_cookie_name(name)
                && !val.is_empty()
                && !name.eq_ignore_ascii_case("oauth_token")
                && !name.eq_ignore_ascii_case("datadome")
        })
        .collect();
    // Prioritize auth/refresh/session cookies over anonymous tracking IDs while keeping stable order.
    candidates.sort_by_key(|(name, _)| is_low_priority_refresh_cookie(name));

    let mut header = String::new();
    let mut header_utf16_bytes = 0usize;
    let mut names = Vec::new();
    for (name, val) in candidates {
        let pair = format!("{name}={val}");
        let sep_utf16_bytes = if header.is_empty() { 0 } else { 4 }; // "; " in UTF-16
        let pair_utf16_bytes = pair.encode_utf16().count() * 2;
        if header_utf16_bytes + sep_utf16_bytes + pair_utf16_bytes > MAX_SECRET_BLOB_UTF16_BYTES {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(&pair);
        header_utf16_bytes += sep_utf16_bytes + pair_utf16_bytes;
        names.push(name.clone());
    }
    (header, names)
}

#[cfg(target_os = "linux")]
static FALLBACK_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "linux")]
static FALLBACK_FILE_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "linux")]
struct FallbackFileLock(std::fs::File);

#[cfg(target_os = "linux")]
impl FallbackFileLock {
    fn lock_exclusive(path: &std::path::Path) -> Result<Self> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::os::unix::io::AsRawFd;

        let parent = path
            .parent()
            .context("session fallback path has no parent directory")?;
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create dir {}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        let lock_path = path.with_file_name("session.json.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .with_context(|| format!("failed to open lock file {}", lock_path.display()))?;
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            bail!("failed to lock session fallback file: {err}");
        }
        Ok(Self(file))
    }
}

#[cfg(target_os = "linux")]
impl Drop for FallbackFileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe {
            let _ = libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_session_fallback_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join(KEYRING_SERVICE).join("session.json"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| {
            PathBuf::from(h)
                .join(".local")
                .join("share")
                .join(KEYRING_SERVICE)
                .join("session.json")
        })
}

#[cfg(target_os = "linux")]
fn read_linux_fallback_map_at(path: &std::path::Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn read_linux_fallback_map() -> BTreeMap<String, String> {
    let _guard = FALLBACK_FILE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = linux_session_fallback_path() else {
        return BTreeMap::new();
    };
    read_linux_fallback_map_at(&path)
}

#[cfg(target_os = "linux")]
fn write_linux_fallback_map_at(path: &std::path::Path, map: &BTreeMap<String, String>) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let parent = path
        .parent()
        .context("session fallback path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create dir {}", parent.display()))?;
    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    let json = serde_json::to_vec_pretty(map)?;
    let (tmp, mut file) = {
        let mut created = None;
        let mut last_err = None;
        for _ in 0..16 {
            let seq = FALLBACK_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate =
                path.with_file_name(format!("session.json.{}.{seq}.tmp", std::process::id()));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&candidate)
            {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_err = Some(err);
                    continue;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("failed to open temp session file {}", candidate.display())
                    });
                }
            }
        }
        match created {
            Some(pair) => pair,
            None => bail!(
                "failed to create unique temp session file: {}",
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "exhausted retries".to_string())
            ),
        }
    };
    if let Err(err) = file.write_all(&json) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = file.sync_all() {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    drop(file);
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("failed to rename session file into {}", path.display()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_linux_fallback_entries(entries: &[(&str, &str)]) -> Result<()> {
    let _guard = FALLBACK_FILE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let path = linux_session_fallback_path()
        .context("could not determine XDG_DATA_HOME or HOME for session fallback")?;
    let _file_lock = FallbackFileLock::lock_exclusive(&path)?;
    let mut map = read_linux_fallback_map_at(&path);
    for &(key, value) in entries {
        if value.is_empty() {
            map.remove(key);
        } else {
            map.insert(key.to_string(), value.to_string());
        }
    }
    write_linux_fallback_map_at(&path, &map)
}

#[cfg(target_os = "linux")]
fn is_keyring_unavailable(err: &keyring::Error) -> bool {
    matches!(
        err,
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)
    )
}

fn read_keyring_optional(key: &str) -> Option<String> {
    match keyring::Entry::new(KEYRING_SERVICE, key) {
        Ok(entry) => match entry.get_password() {
            Ok(val) if !val.trim().is_empty() => return Some(val),
            Ok(_) => {}
            #[cfg(target_os = "linux")]
            Err(ref err) if is_keyring_unavailable(err) => {
                return read_linux_fallback_map()
                    .get(key)
                    .filter(|v| !v.trim().is_empty())
                    .cloned();
            }
            Err(_) => {}
        },
        #[cfg(target_os = "linux")]
        Err(ref err) if is_keyring_unavailable(err) => {
            return read_linux_fallback_map()
                .get(key)
                .filter(|v| !v.trim().is_empty())
                .cloned();
        }
        Err(_) => {}
    }
    None
}

fn store_keyring_secret_inner(
    key: &str,
    value: &str,
    handle_fallback_inline: bool,
) -> Result<bool> {
    if !value.is_empty() {
        validate_blob_size(key, value)?;
    }
    let entry_res = keyring::Entry::new(KEYRING_SERVICE, key);
    let kr_err = match entry_res {
        Ok(entry) => {
            if value.is_empty() {
                match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {
                        #[cfg(target_os = "linux")]
                        if linux_session_fallback_path().is_some_and(|p| p.exists()) {
                            let _ = apply_linux_fallback_entries(&[(key, "")]);
                        }
                        return Ok(true);
                    }
                    Err(err) => err,
                }
            } else {
                match entry.set_password(value) {
                    Ok(()) => return Ok(true),
                    Err(err) => err,
                }
            }
        }
        Err(err) => err,
    };

    #[cfg(target_os = "linux")]
    if is_keyring_unavailable(&kr_err) {
        if handle_fallback_inline {
            apply_linux_fallback_entries(&[(key, value)])?;
            return Ok(true);
        }
        return Ok(false);
    }

    #[cfg(not(target_os = "linux"))]
    let _ = handle_fallback_inline;

    Err(kr_err).with_context(|| {
        format!(
            "failed to store keyring entry '{key}' ({} bytes)",
            value.len()
        )
    })
}

fn persist_keyring_entries(entries: &[(&str, &str)]) -> Result<()> {
    #[cfg(target_os = "linux")]
    let mut need_fallback = false;
    for &(key, value) in entries {
        let handled = store_keyring_secret_inner(key, value, false)?;
        #[cfg(target_os = "linux")]
        if !handled {
            need_fallback = true;
            break;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = handled;
    }
    #[cfg(target_os = "linux")]
    if need_fallback {
        apply_linux_fallback_entries(entries)?;
    }
    Ok(())
}

fn is_soundcloud_cookie_domain(domain: &str) -> bool {
    let norm = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    norm == "soundcloud.com" || norm.ends_with(".soundcloud.com")
}

fn collect_soundcloud_cookies(wv: &WebView) -> (BTreeMap<String, String>, String, String) {
    let mut cookie_map = BTreeMap::new();
    let mut latest_oauth = String::new();
    let mut datadome_cookie = String::new();

    let mut ingest = |c: Cookie<'static>| {
        let name = c.name().to_string();
        let value = c.value().to_string();
        if name == "oauth_token" {
            let cleaned = clean_cookie_value(&value);
            if !cleaned.is_empty() {
                latest_oauth = cleaned;
            }
        } else if name == "datadome" && !value.trim().is_empty() {
            datadome_cookie = value.trim().to_string();
        }
        if !value.is_empty() {
            cookie_map.insert(name, value);
        }
    };

    for target in ["https://soundcloud.com", "https://api-v2.soundcloud.com"] {
        if Url::parse(target).is_err() {
            continue;
        }
        if let Ok(cookies) = wv.cookies_for_url(target) {
            for c in cookies {
                ingest(c);
            }
        }
    }

    // wry's macOS WKWebView `cookies_for_url` uses strict domain equality, missing `.soundcloud.com`.
    if let Ok(all_cookies) = wv.cookies() {
        for c in all_cookies {
            if c.domain().is_some_and(is_soundcloud_cookie_domain) {
                ingest(c);
            }
        }
    }

    (cookie_map, latest_oauth, datadome_cookie)
}

pub(crate) fn load_session_cookie_pairs() -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(tok) = read_keyring_optional(KEY_OAUTH_TOKEN) {
        pairs.push(("oauth_token".to_string(), tok));
    }
    if let Some(dd) = read_keyring_optional(KEY_DATADOME_COOKIE) {
        pairs.push(("datadome".to_string(), dd));
    }
    if let Some(refresh) = read_keyring_optional(KEY_REFRESH_COOKIES) {
        for part in refresh.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let name = k.trim();
                let val = v.trim();
                if !name.is_empty() && !val.is_empty() {
                    pairs.push((name.to_string(), val.to_string()));
                }
            }
        }
    }
    pairs
}

fn build_cookie_for_webview(name: String, val: String) -> Cookie<'static> {
    let domain = if is_host_prefix_cookie(&name) {
        // `wry::cookie::Cookie` has no `url` field and strips leading dots per RFC 6265 §5.2.3;
        // passing `"soundcloud.com"` without a leading dot keeps `__Host-` cookies compatible with wry.
        "soundcloud.com"
    } else {
        ".soundcloud.com"
    };
    Cookie::build((name, val))
        .domain(domain)
        .path("/")
        .secure(true)
        .build()
}

fn seed_session_cookies(wv: &WebView) {
    for (name, val) in load_session_cookie_pairs() {
        let cookie_name = name.clone();
        let cookie = build_cookie_for_webview(name, val);
        if let Err(err) = wv.set_cookie(&cookie) {
            eprintln!("Warning: failed to seed cookie '{cookie_name}' in WebView: {err}");
        }
    }
}

fn persist_snapshot(
    status: &'static str,
    user_data_dir: &PathBuf,
    cookie_map: &BTreeMap<String, String>,
    latest_oauth: &str,
    datadome_cookie: &str,
    meta: &ObservedMeta,
    preserve_existing_on_empty: bool,
) -> Result<HelperSummary> {
    let existing_meta: StoredSessionMeta = read_keyring_optional(KEY_SESSION_META)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let final_oauth = if !latest_oauth.is_empty() {
        latest_oauth.to_string()
    } else if preserve_existing_on_empty {
        read_keyring_optional(KEY_OAUTH_TOKEN).unwrap_or_default()
    } else {
        String::new()
    };

    let final_datadome = if !datadome_cookie.is_empty() {
        datadome_cookie.to_string()
    } else if preserve_existing_on_empty {
        read_keyring_optional(KEY_DATADOME_COOKIE).unwrap_or_default()
    } else {
        String::new()
    };

    let (client_id, client_id_source) = if is_valid_client_id(&meta.client_id) {
        (Some(meta.client_id.clone()), "webview-request")
    } else if !final_oauth.is_empty()
        && let Some(jwt_cid) = extract_jwt_client_id(&final_oauth)
    {
        (Some(jwt_cid), "oauth-jwt")
    } else if preserve_existing_on_empty && existing_meta.client_id.is_some() {
        (existing_meta.client_id.clone(), "existing-meta")
    } else {
        (None, "none")
    };

    let app_version = if !meta.app_version.is_empty() {
        Some(meta.app_version.clone())
    } else if preserve_existing_on_empty {
        existing_meta.app_version.clone()
    } else {
        None
    };

    let app_locale = if !meta.app_locale.is_empty() {
        meta.app_locale.clone()
    } else if preserve_existing_on_empty && !existing_meta.app_locale.is_empty() {
        existing_meta.app_locale.clone()
    } else {
        "en".to_string()
    };

    let user_agent = if !meta.user_agent.is_empty() {
        Some(meta.user_agent.clone())
    } else if preserve_existing_on_empty {
        existing_meta.user_agent.clone()
    } else {
        None
    };

    let x_datadome_clientid = if !meta.x_datadome_clientid.is_empty() {
        Some(meta.x_datadome_clientid.clone())
    } else if preserve_existing_on_empty {
        existing_meta.x_datadome_clientid.clone()
    } else {
        None
    };

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let stored_meta = StoredSessionMeta {
        client_id: client_id.clone(),
        app_version: app_version.clone(),
        app_locale: app_locale.clone(),
        user_agent,
        x_datadome_clientid: x_datadome_clientid.clone(),
        captured_at_unix: now_unix,
    };

    let (mut refresh_cookies, mut refresh_cookie_names) =
        build_compact_refresh_cookies(cookie_map);
    if refresh_cookies.is_empty()
        && preserve_existing_on_empty
        && let Some(prev) = read_keyring_optional(KEY_REFRESH_COOKIES)
    {
        refresh_cookie_names = prev
            .split(';')
            .filter_map(|p| p.trim().split_once('=').map(|(k, _)| k.trim().to_string()))
            .collect();
        refresh_cookies = prev;
    }

    let meta_json = serde_json::to_string(&stored_meta)?;
    // Pre-validate all 4 blobs before writing any keyring entry so saves cannot tear.
    if !final_oauth.is_empty() {
        validate_blob_size(KEY_OAUTH_TOKEN, &final_oauth)?;
    }
    if !final_datadome.is_empty() {
        validate_blob_size(KEY_DATADOME_COOKIE, &final_datadome)?;
    }
    validate_blob_size(KEY_SESSION_META, &meta_json)?;
    if !refresh_cookies.is_empty() {
        validate_blob_size(KEY_REFRESH_COOKIES, &refresh_cookies)?;
    }

    let mut entries: Vec<(&str, &str)> = Vec::with_capacity(4);
    if !final_oauth.is_empty() || !preserve_existing_on_empty {
        entries.push((KEY_OAUTH_TOKEN, &final_oauth));
    }
    if !final_datadome.is_empty() || !preserve_existing_on_empty {
        entries.push((KEY_DATADOME_COOKIE, &final_datadome));
    }
    entries.push((KEY_SESSION_META, &meta_json));
    if !refresh_cookies.is_empty() || !preserve_existing_on_empty {
        entries.push((KEY_REFRESH_COOKIES, &refresh_cookies));
    }
    persist_keyring_entries(&entries)?;

    Ok(HelperSummary {
        status,
        oauth_token_masked: mask_secret(&final_oauth),
        oauth_token_len: final_oauth.len(),
        datadome_present: !final_datadome.is_empty(),
        datadome_len: final_datadome.len(),
        client_id,
        client_id_source,
        app_version,
        app_locale,
        x_datadome_clientid_present: x_datadome_clientid.is_some(),
        refresh_cookies_bytes: refresh_cookies.len(),
        refresh_cookie_names,
        user_data_dir: user_data_dir.display().to_string(),
    })
}

fn default_user_data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sc-desktop-login-wv2-{}", std::process::id()))
}

pub(crate) const DRM_BRIDGE_SCRIPT: &str = r##"(function() {
  if (window !== window.top) return;
  if (window.__scDrmBridgeInstalled) return;
  window.__scDrmBridgeInstalled = true;

  // Prevent Chromium from spawning VideoCaptureService utility (~11 MB Private / ~35 MB WS)
  try {
    Object.defineProperty(navigator, "mediaDevices", {
      get: () => undefined,
      configurable: true
    });
  } catch (_) {}

  let currentGen = 0;
  let configuredGen = 0;
  let desiredVolume = 0.0;
  let desiredMuted = true;
  let activeVolumeMultiplier = 0.0;
  let cueMode = false;
  let cueReady = false;
  let pendingFadeIn = null;
  let suppressAutoplay = true;
  let manualPause = false;
  let lastObservedPos = 0;
  let lastObservedDur = 0;
  let expectedDurationSecs = 0;
  let applyingVolume = false;
  let activeAudio = null;
  let watchdogTimer = null;
  let stateTimer = null;
  let rampTimer = null;
  let lastClickAt = 0;
  let lastEndedGen = 0;
  let trimmedForGen = 0;
  let lastPageReadyHref = "";
  const audioElements = new Set();
  const hookedElements = new WeakSet();

  function evalCubicBezierY(t, p1, p2) {
    const x1 = Math.max(0, Math.min(1, Number(p1 && p1[0]) || 0));
    const y1 = Math.max(0, Math.min(1, Number(p1 && p1[1]) || 0));
    const x2 = Math.max(0, Math.min(1, Number(p2 && p2[0]) || 1));
    const y2 = Math.max(0, Math.min(1, Number(p2 && p2[1]) || 1));
    const bez = (u, c1, c2) => {
      const inv = 1 - u;
      return 3 * inv * inv * u * c1 + 3 * inv * u * u * c2 + u * u * u;
    };
    const dbez = (u, c1, c2) => {
      const inv = 1 - u;
      return 3 * inv * inv * c1 + 6 * inv * u * (c2 - c1) + 3 * u * u * (1 - c2);
    };
    let u = t, lo = 0, hi = 1;
    for (let i = 0; i < 8; i++) {
      const err = bez(u, x1, x2) - t;
      if (Math.abs(err) < 1e-5) break;
      if (err < 0) lo = u; else hi = u;
      const dx = dbez(u, x1, x2);
      if (Math.abs(dx) > 1e-5) {
        const next = u - err / dx;
        if (next > lo && next < hi) { u = next; continue; }
      }
      u = 0.5 * (lo + hi);
    }
    return Math.max(0, Math.min(1, bez(u, y1, y2)));
  }

  function evalCrossfadeGains(curveObj, t) {
    if (!Number.isFinite(t) || t <= 0) return { outGain: 1, inGain: 0 };
    if (t >= 1) return { outGain: 0, inGain: 1 };
    const kind = (curveObj && curveObj.kind) || "smooth";
    if (kind === "clean") {
      const s = t * t * (3 - 2 * t);
      return { outGain: 1 - s, inGain: s };
    }
    if (kind === "dj") {
      const outA = Math.pow(t, 1.5) * (Math.PI / 2);
      const inA = Math.pow(t, 0.75) * (Math.PI / 2);
      return { outGain: Math.cos(outA), inGain: Math.sin(inA) };
    }
    if (kind === "custom_bezier") {
      const yIn = evalCubicBezierY(t, curveObj.in_p1, curveObj.in_p2);
      const yOut = curveObj.linked
        ? 1 - yIn
        : 1 - evalCubicBezierY(t, curveObj.out_p1, curveObj.out_p2);
      return {
        outGain: Math.max(0, Math.min(1, yOut)),
        inGain: Math.max(0, Math.min(1, yIn))
      };
    }
    const angle = t * (Math.PI / 2);
    return { outGain: Math.cos(angle), inGain: Math.sin(angle) };
  }

  function clearRamp() {
    if (rampTimer) {
      clearInterval(rampTimer);
      rampTimer = null;
    }
  }

  function startFadeInRamp(gen, fadeInSecs, curveObj) {
    clearRamp();
    const durMs = Math.max(50, (Number(fadeInSecs) || 0) * 1000);
    const startedAt = Date.now();
    activeVolumeMultiplier = 0.0;
    const cur = pickBestAudio();
    if (cur) applyAudioSettings(cur);
    rampTimer = setInterval(() => {
      if (currentGen !== gen || cueMode || suppressAutoplay) {
        clearRamp();
        return;
      }
      const t = Math.min(1, (Date.now() - startedAt) / durMs);
      const g = evalCrossfadeGains(curveObj, t);
      activeVolumeMultiplier = g.inGain;
      for (const a of audioElements) applyAudioSettings(a);
      if (t >= 1) {
        activeVolumeMultiplier = 1.0;
        for (const a of audioElements) applyAudioSettings(a);
        clearRamp();
      }
    }, 25);
  }

  function startFadeOutRamp(gen, durationSecs, curveObj) {
    clearRamp();
    const durMs = Math.max(50, (Number(durationSecs) || 0) * 1000);
    const startedAt = Date.now();
    const startMul = Math.max(0, Math.min(1, Number(activeVolumeMultiplier)));
    rampTimer = setInterval(() => {
      if (currentGen !== gen) {
        clearRamp();
        return;
      }
      const t = Math.min(1, (Date.now() - startedAt) / durMs);
      const g = evalCrossfadeGains(curveObj, t);
      activeVolumeMultiplier = startMul * g.outGain;
      for (const a of audioElements) applyAudioSettings(a);
      if (t >= 1) {
        clearRamp();
        suppressAutoplay = true;
        manualPause = true;
        activeVolumeMultiplier = 0.0;
        for (const a of audioElements) {
          try { a.pause(); } catch (_) {}
        }
        postIpc({ type: "fade_out_done", gen: gen });
      }
    }, 25);
  }

  function emitEndedIfNeeded(reason) {
    if (currentGen <= 0 || suppressAutoplay || lastEndedGen === currentGen) return;
    lastEndedGen = currentGen;
    suppressAutoplay = true;
    for (const a of audioElements) {
      try { a.pause(); } catch (_) {}
    }
    postIpc({ type: "debug", msg: "ended_triggered: " + reason + " pos=" + lastObservedPos + " dur=" + lastObservedDur });
    postIpc({ type: "ended", gen: currentGen });
  }

  function getEffectiveDuration(el) {
    if (el && Number.isFinite(el.duration) && el.duration > 0) return el.duration;
    if (lastObservedDur > 0) return lastObservedDur;
    if (expectedDurationSecs > 0) return expectedDurationSecs;
    return 0;
  }

  function updateProgressSnapshot(el) {
    if (!el || el !== activeAudio) return;
    if (Number.isFinite(el.duration) && el.duration > 0) {
      lastObservedDur = el.duration;
    }
    if (!el.paused && !el.ended && Number.isFinite(el.currentTime) && el.currentTime > 0) {
      lastObservedPos = el.currentTime;
    }
  }

  function checkWidgetEndOfTrack(el) {
    if (cueMode) return;
    if (!el || el !== activeAudio) return;
    if (!el.paused || manualPause || suppressAutoplay || currentGen <= 0) return;
    const effectiveDur = getEffectiveDuration(el);
    if (effectiveDur <= 3.0) return;
    const cur = Number.isFinite(el.currentTime) ? el.currentTime : 0;
    const nearEndTol = Math.max(2.0, 0.03 * effectiveDur);
    const nearEnd = effectiveDur - lastObservedPos <= nearEndTol;
    const resetToStart = lastObservedPos >= 2.0 && cur <= 0.5 && (nearEnd || lastObservedPos >= 0.85 * effectiveDur);
    const pausedNearEnd = nearEnd && cur >= effectiveDur - nearEndTol;
    if (resetToStart || pausedNearEnd) {
      emitEndedIfNeeded("widget_pause_reset");
    }
  }

  function postIpc(obj) {
    try {
      const payload = JSON.stringify(obj);
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(payload);
      } else if (typeof window.__scDrmPostIpc === "function") {
        window.__scDrmPostIpc(payload);
      }
    } catch (_) {}
  }

  function applyAudioSettings(el) {
    if (!el || applyingVolume) return;
    applyingVolume = true;
    try {
      const base = Math.max(0, Math.min(1, Number(desiredVolume) || 0));
      const v = Math.max(0, Math.min(1, base * activeVolumeMultiplier));
      const m = cueMode ? true : Boolean(desiredMuted);
      const curVol = Number(el.volume) || 0;
      const crossesZero = (curVol === 0) !== (v === 0);
      if (crossesZero || Math.abs(curVol - v) > 1e-5) el.volume = v;
      if (Boolean(el.muted) !== m) el.muted = m;
    } catch (_) {}
    applyingVolume = false;
  }

  function finishCueIfReady(el) {
    if (!cueMode || cueReady || !el || currentGen <= 0) return false;
    if (el.paused || el.ended) return false;
    const pos = Number.isFinite(el.currentTime) ? el.currentTime : 0;
    if (pos < 0.04) return false;
    cueReady = true;
    manualPause = true;
    clearWatchdog();
    try { el.pause(); } catch (_) {}
    try { el.currentTime = 0; } catch (_) {}
    lastObservedPos = 0;
    const dur = getEffectiveDuration(el);
    if (dur > 0) lastObservedDur = dur;
    postIpc({ type: "cued", gen: currentGen, duration_secs: dur || 0 });
    return true;
  }

  function emitState(forceBuffering) {
    if (currentGen <= 0) return;
    const el = activeAudio;
    let playing = false;
    let pos = 0;
    let dur = expectedDurationSecs > 0 ? expectedDurationSecs : 0;
    let buffering = Boolean(forceBuffering);
    if (el) {
      playing = !el.paused && !el.ended;
      pos = Number.isFinite(el.currentTime) ? Math.max(0, el.currentTime) : 0;
      const effDur = getEffectiveDuration(el);
      dur = effDur > 0 ? effDur : dur;
      if (forceBuffering === undefined) {
        buffering = !el.paused && el.readyState < 3 && !el.ended;
      }
    }
    postIpc({
      type: "state",
      gen: currentGen,
      playing: playing,
      position_secs: pos,
      duration_secs: dur,
      buffering: buffering
    });
  }

  function pruneDetachedAudio() {
    for (const el of audioElements) {
      if (el === activeAudio) continue;
      if (el.ended && !el.isConnected) {
        audioElements.delete(el);
      } else if (el.paused && !el.isConnected && !el.src && !el.currentSrc) {
        audioElements.delete(el);
      }
    }
    if (audioElements.size > 16) {
      for (const el of audioElements) {
        if (audioElements.size <= 16) break;
        if (el !== activeAudio && el.paused && !el.isConnected) {
          audioElements.delete(el);
        }
      }
    }
  }

  function pickBestAudio() {
    pruneDetachedAudio();
    if (activeAudio && !activeAudio.ended && (!activeAudio.paused || activeAudio.currentTime > 0)) {
      return activeAudio;
    }
    for (const el of audioElements) {
      if (!el.paused && !el.ended) {
        activeAudio = el;
        return el;
      }
    }
    for (const el of audioElements) {
      if (el.src || el.currentSrc) {
        activeAudio = el;
        return el;
      }
    }
    return activeAudio;
  }

  function blockUnexpectedAudioSwitch(el) {
    if (
      !el ||
      !activeAudio ||
      el === activeAudio ||
      currentGen <= 0 ||
      cueMode ||
      manualPause ||
      suppressAutoplay ||
      lastObservedPos <= 1.0
    ) {
      return false;
    }
    emitEndedIfNeeded("unexpected_new_audio_element");
    suppressAutoplay = true;
    try { el.pause(); } catch (_) {}
    return true;
  }

  function registerAudio(el, preferActive) {
    if (!el || typeof el.addEventListener !== "function") return;
    const tag = (el.tagName || "").toLowerCase();
    if (tag !== "audio") return;
    audioElements.add(el);
    const keepCurrent =
      activeAudio &&
      el !== activeAudio &&
      currentGen > 0 &&
      !cueMode &&
      !manualPause &&
      lastObservedPos > 1.0;
    if ((preferActive && !keepCurrent) || !activeAudio) activeAudio = el;
    if (hookedElements.has(el)) {
      applyAudioSettings(el);
      return;
    }
    hookedElements.add(el);
    applyAudioSettings(el);

    el.addEventListener("volumechange", () => {
      if (currentGen > 0) applyAudioSettings(el);
    });
    el.addEventListener("playing", () => {
      if (suppressAutoplay) {
        try { el.pause(); } catch (_) {}
        return;
      }
      if (blockUnexpectedAudioSwitch(el)) {
        return;
      }
      activeAudio = el;
      if (cueMode) {
        applyAudioSettings(el);
        updateProgressSnapshot(el);
        finishCueIfReady(el);
        return;
      }
      manualPause = false;
      if (pendingFadeIn) {
        const pf = pendingFadeIn;
        pendingFadeIn = null;
        if (pf.fadeInSecs > 0.05 && !desiredMuted) {
          startFadeInRamp(currentGen, pf.fadeInSecs, pf.curve);
        } else {
          activeVolumeMultiplier = 1.0;
        }
      }
      applyAudioSettings(el);
      updateProgressSnapshot(el);
      if (Number.isFinite(el.currentTime) && el.currentTime > 0.04) {
        clearWatchdog();
      }
      emitState(false);
    });
    el.addEventListener("play", () => {
      if (suppressAutoplay) {
        try { el.pause(); } catch (_) {}
        return;
      }
      if (blockUnexpectedAudioSwitch(el)) {
        return;
      }
      activeAudio = el;
      if (!cueMode) manualPause = false;
      applyAudioSettings(el);
      if (!cueMode) emitState();
    });
    el.addEventListener("timeupdate", () => {
      if (cueMode) {
        updateProgressSnapshot(el);
        finishCueIfReady(el);
        return;
      }
      updateProgressSnapshot(el);
      if (
        !el.paused &&
        currentGen > 0 &&
        trimmedForGen !== currentGen &&
        Number.isFinite(el.currentTime) &&
        el.currentTime >= 1.2
      ) {
        trimmedForGen = currentGen;
        postIpc({ type: "trim_ram" });
      }
    });
    el.addEventListener("pause", () => {
      if (el === activeAudio) {
        checkWidgetEndOfTrack(el);
        emitState(false);
      }
    });
    el.addEventListener("seeked", () => {
      if (el === activeAudio) {
        updateProgressSnapshot(el);
        checkWidgetEndOfTrack(el);
        emitState(false);
      }
    });
    el.addEventListener("durationchange", () => {
      if (el === activeAudio) {
        updateProgressSnapshot(el);
        emitState();
      }
    });
    el.addEventListener("waiting", () => {
      if (el === activeAudio) emitState(true);
    });
    el.addEventListener("canplay", () => {
      if (el === activeAudio) emitState(false);
    });
    el.addEventListener("ended", () => {
      if (el === activeAudio) {
        emitEndedIfNeeded("native_ended");
      }
    });
    function handleSourceSwap() {
      if (el !== activeAudio || currentGen <= 0 || cueMode) return;
      if (lastObservedPos <= 1.0 || manualPause) return;
      const effDur = getEffectiveDuration(el);
      if (effDur <= 3.0 || lastObservedPos < 0.85 * effDur) return;
      emitEndedIfNeeded("source_swapped_at_eof");
      suppressAutoplay = true;
    }
    el.addEventListener("emptied", handleSourceSwap);
    el.addEventListener("loadstart", handleSourceSwap);
    el.addEventListener("error", () => {
      if (el === activeAudio && currentGen > 0 && !suppressAutoplay) {
        postIpc({ type: "error", gen: currentGen, message: "Audio element reported playback error" });
      }
    });
  }

  function clearWatchdog() {
    if (watchdogTimer) {
      clearInterval(watchdogTimer);
      watchdogTimer = null;
    }
  }

  function clearStateTimer() {
    if (stateTimer) {
      clearInterval(stateTimer);
      stateTimer = null;
    }
  }

  function ensureStateTimer() {
    if (stateTimer) return;
    stateTimer = setInterval(() => {
      if (currentGen <= 0) return;
      pickBestAudio();
      if (activeAudio) {
        applyAudioSettings(activeAudio);
        updateProgressSnapshot(activeAudio);
        if (cueMode) {
          finishCueIfReady(activeAudio);
          return;
        }
        checkWidgetEndOfTrack(activeAudio);
      }
      if (!cueMode) emitState();
    }, 250);
  }

  function findTrackPlayButton() {
    const selectors = [
      ".listenEngagement__playButton",
      ".fullHero__play",
      ".soundTitle__playButton button",
      ".sc-button-play.playButton__play",
      "button.playButton",
      ".playButton",
      "main button[aria-label=\"Play\"]",
      "main button[title=\"Play\"]",
      "main .sc-button-play",
      "button.sc-button-play"
    ];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (!el) continue;
      if (el.closest && el.closest(".playControls")) continue;
      return el;
    }
    return null;
  }

  function isPlayButtonInPauseState(btn) {
    if (!btn) return false;
    return (
      btn.classList.contains("sc-button-pause") ||
      /pause/i.test(btn.getAttribute("title") || "") ||
      /pause/i.test(btn.getAttribute("aria-label") || "")
    );
  }

  function sanitizePlayError(err) {
    const name = err && typeof err.name === "string" && err.name.trim() ? err.name.trim() : "";
    const raw = err && err.message ? String(err.message) : String(err || "play rejected");
    const redacted = raw
      .replace(/https?:\/\/\S+/gi, "[redacted-url]")
      .replace(/\?\S+/g, "?[redacted]")
      .trim()
      .slice(0, 160);
    if (name && redacted && !redacted.toLowerCase().startsWith(name.toLowerCase())) {
      return name + ": " + redacted;
    }
    return name || redacted || "play rejected";
  }

  function startAutoPlayWatchdog(gen) {
    clearWatchdog();
    const startedAt = Date.now();
    watchdogTimer = setInterval(() => {
      if (currentGen !== gen || suppressAutoplay) {
        clearWatchdog();
        return;
      }
      const el = pickBestAudio();
      if (el && !el.paused && el.currentTime > 0.04) {
        if (cueMode) {
          finishCueIfReady(el);
          return;
        }
        clearWatchdog();
        emitState(false);
        return;
      }
      if (Date.now() - startedAt > 15000) {
        clearWatchdog();
        postIpc({
          type: "error",
          gen: gen,
          message: "DRM playback timed out waiting for SoundCloud player"
        });
        return;
      }
      const rejectBtn = document.querySelector("#onetrust-reject-all-handler");
      if (rejectBtn && typeof rejectBtn.click === "function") {
        try { rejectBtn.click(); } catch (_) {}
      }
      if (Date.now() - lastClickAt >= 1500) {
        const playBtn = findTrackPlayButton();
        if (playBtn) {
          if (!isPlayButtonInPauseState(playBtn)) {
            lastClickAt = Date.now();
            postIpc({ type: "debug", msg: "clicking_play: " + (playBtn.className || playBtn.tagName) });
            try { playBtn.click(); } catch (_) {}
          }
        } else {
          postIpc({ type: "debug", msg: "no_play_btn audios=" + audioElements.size + " bodyLen=" + ((document.body && document.body.innerText) ? document.body.innerText.length : 0) });
        }
      }
    }, 250);
  }

  const origPlay = HTMLMediaElement.prototype.play;
  if (typeof origPlay === "function") {
    HTMLMediaElement.prototype.play = function() {
      if (blockUnexpectedAudioSwitch(this)) {
        return Promise.resolve();
      }
      registerAudio(this, true);
      if (suppressAutoplay) {
        try { this.pause(); } catch (_) {}
        return Promise.resolve();
      }
      applyAudioSettings(this);
      return origPlay.apply(this, arguments);
    };
  }

  if (typeof HTMLMediaElement.prototype.setMediaKeys === "function") {
    const origSetMediaKeys = HTMLMediaElement.prototype.setMediaKeys;
    HTMLMediaElement.prototype.setMediaKeys = function() {
      registerAudio(this, true);
      return origSetMediaKeys.apply(this, arguments);
    };
  }

  const origCreateElement = document.createElement.bind(document);
  document.createElement = function(tagName, options) {
    const el = origCreateElement(tagName, options);
    try {
      if (typeof tagName === "string" && tagName.toLowerCase() === "audio") {
        registerAudio(el, false);
      }
    } catch (_) {}
    return el;
  };

  if (typeof window.Audio === "function") {
    const OrigAudio = window.Audio;
    window.Audio = function(src) {
      const el = arguments.length ? new OrigAudio(src) : new OrigAudio();
      registerAudio(el, false);
      return el;
    };
    window.Audio.prototype = OrigAudio.prototype;
  }

  function attemptPlay(el, gen) {
    const res = origPlay ? origPlay.call(el) : el.play();
    if (res && typeof res.catch === "function") {
      res.catch((err) => {
        if (currentGen !== gen || suppressAutoplay || manualPause) return;
        const errMsg = sanitizePlayError(err);
        postIpc({ type: "debug", msg: "play_rejected: " + errMsg });
        const playBtn = findTrackPlayButton();
        if (playBtn && !isPlayButtonInPauseState(playBtn) && Date.now() - lastClickAt >= 1000) {
          lastClickAt = Date.now();
          try { playBtn.click(); } catch (_) {}
        } else if (!watchdogTimer) {
          postIpc({ type: "error", gen: gen, message: "DRM playback failed to start: " + errMsg });
        }
      });
    }
  }

  window.__scDrmBridge = {
    configure(gen, volume, muted, autoPlay, isCue, expectedDurationMs) {
      const nextGen = Number(gen) || 0;
      const expMs = Number(expectedDurationMs);
      const nextExpSecs = Number.isFinite(expMs) && expMs > 0 ? expMs / 1000 : 0;
      if (nextGen > 0 && nextGen === configuredGen && nextGen === currentGen) {
        desiredVolume = Math.max(0, Math.min(1, Number(volume)));
        desiredMuted = Boolean(muted);
        if (nextExpSecs > 0) expectedDurationSecs = nextExpSecs;
        for (const a of audioElements) applyAudioSettings(a);
        return;
      }
      clearRamp();
      currentGen = nextGen;
      configuredGen = nextGen;
      desiredVolume = Math.max(0, Math.min(1, Number(volume)));
      desiredMuted = Boolean(muted);
      cueMode = Boolean(isCue);
      cueReady = false;
      pendingFadeIn = null;
      activeVolumeMultiplier = cueMode ? 0.0 : 1.0;
      suppressAutoplay = false;
      manualPause = false;
      lastObservedPos = 0;
      lastObservedDur = 0;
      expectedDurationSecs = nextExpSecs;
      lastEndedGen = 0;
      lastClickAt = 0;
      trimmedForGen = 0;
      const el = pickBestAudio();
      if (el) applyAudioSettings(el);
      ensureStateTimer();
      if (!cueMode) emitState(true);
      if (autoPlay && currentGen > 0) {
        startAutoPlayWatchdog(currentGen);
      }
    },
    playFromCue(gen, volume, muted, fadeInSecs, curveObj, expectedDurationMs) {
      if (Number(gen) && currentGen !== Number(gen)) {
        currentGen = Number(gen);
        configuredGen = currentGen;
      }
      const expMs = Number(expectedDurationMs);
      if (Number.isFinite(expMs) && expMs > 0) {
        expectedDurationSecs = expMs / 1000;
      }
      clearRamp();
      cueMode = false;
      suppressAutoplay = false;
      manualPause = false;
      lastEndedGen = 0;
      desiredVolume = Math.max(0, Math.min(1, Number(volume)));
      desiredMuted = Boolean(muted);
      trimmedForGen = 0;
      const useFade = (Number(fadeInSecs) || 0) > 0.05 && !desiredMuted;
      const el = pickBestAudio();
      if (el && (cueReady || !el.paused || el.readyState >= 2)) {
        if (cueReady && el.currentTime > 0.15) {
          try { el.currentTime = 0; } catch (_) {}
          lastObservedPos = 0;
        }
        cueReady = false;
        ensureStateTimer();
        startAutoPlayWatchdog(currentGen);
        if (useFade) {
          activeVolumeMultiplier = 0.0;
          applyAudioSettings(el);
          attemptPlay(el, currentGen);
          startFadeInRamp(currentGen, fadeInSecs, curveObj);
        } else {
          activeVolumeMultiplier = 1.0;
          applyAudioSettings(el);
          attemptPlay(el, currentGen);
        }
        emitState(false);
      } else {
        cueReady = false;
        pendingFadeIn = useFade ? { fadeInSecs: fadeInSecs, curve: curveObj } : null;
        activeVolumeMultiplier = useFade ? 0.0 : 1.0;
        if (el) applyAudioSettings(el);
        ensureStateTimer();
        startAutoPlayWatchdog(currentGen);
        emitState(true);
      }
    },
    fadeOut(gen, durationSecs, curveObj) {
      if (currentGen !== Number(gen)) return;
      cueMode = false;
      clearWatchdog();
      startFadeOutRamp(currentGen, durationSecs, curveObj);
    },
    play() {
      suppressAutoplay = false;
      manualPause = false;
      cueMode = false;
      lastEndedGen = 0;
      clearRamp();
      activeVolumeMultiplier = 1.0;
      const el = pickBestAudio();
      if (el) {
        applyAudioSettings(el);
        ensureStateTimer();
        if (currentGen > 0) startAutoPlayWatchdog(currentGen);
        attemptPlay(el, currentGen);
        emitState();
      } else {
        ensureStateTimer();
        if (currentGen > 0) startAutoPlayWatchdog(currentGen);
        const playBtn = findTrackPlayButton();
        if (playBtn && !isPlayButtonInPauseState(playBtn)) {
          try { playBtn.click(); } catch (_) {}
        }
      }
    },
    pause() {
      manualPause = true;
      clearWatchdog();
      clearRamp();
      clearStateTimer();
      for (const a of audioElements) {
        try { a.pause(); } catch (_) {}
      }
      emitState(false);
    },
    seek(secs) {
      const el = pickBestAudio();
      if (el && Number.isFinite(secs)) {
        const target = Math.max(0, secs);
        const effectiveDur = getEffectiveDuration(el);
        if (effectiveDur <= 0 || target < effectiveDur - 1.0) {
          lastEndedGen = 0;
        }
        lastObservedPos = target;
        try {
          el.currentTime = target;
        } catch (_) {}
        emitState();
      }
    },
    setVolume(volume) {
      desiredVolume = Math.max(0, Math.min(1, Number(volume)));
      const el = pickBestAudio();
      if (el) applyAudioSettings(el);
      for (const a of audioElements) applyAudioSettings(a);
    },
    setMuted(muted) {
      desiredMuted = Boolean(muted);
      const el = pickBestAudio();
      if (el) applyAudioSettings(el);
      for (const a of audioElements) applyAudioSettings(a);
    },
    stop() {
      suppressAutoplay = true;
      manualPause = true;
      cueMode = false;
      cueReady = false;
      pendingFadeIn = null;
      currentGen = 0;
      configuredGen = 0;
      lastEndedGen = 0;
      expectedDurationSecs = 0;
      activeVolumeMultiplier = 0.0;
      clearWatchdog();
      clearRamp();
      clearStateTimer();
      for (const a of audioElements) {
        try { a.pause(); } catch (_) {}
      }
      activeAudio = null;
      audioElements.clear();
    }
  };

  function notifyPageReady() {
    const href = location.href || "";
    if (!href || href === "about:blank") {
      if (lastPageReadyHref === "about:blank") return;
      lastPageReadyHref = "about:blank";
      postIpc({ type: "blank_ready" });
    } else {
      if (lastPageReadyHref === href) return;
      lastPageReadyHref = href;
      postIpc({ type: "page_ready", href: href });
    }
  }

  window.addEventListener("error", (ev) => {
    postIpc({ type: "debug", msg: "window_error: " + (ev && ev.message ? ev.message : "unknown") });
  });
  window.addEventListener("unhandledrejection", (ev) => {
    postIpc({ type: "debug", msg: "unhandled_rejection: " + (ev && ev.reason ? String(ev.reason) : "unknown") });
  });

  window.addEventListener("DOMContentLoaded", notifyPageReady);
  window.addEventListener("load", notifyPageReady);
})();"##;

#[cfg(windows)]
const DRM_BROWSER_ARGS: &str = "--autoplay-policy=no-user-gesture-required --disable-gpu --disable-gpu-compositing --in-process-gpu --disable-breakpad --disable-crash-reporter --disable-site-isolation-trials --renderer-process-limit=1 --js-flags=--max-old-space-size=48 --disable-extensions --disable-sync --disable-translate --disable-background-networking --disable-default-apps --disable-component-extensions-with-background-pages --disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints,InterestFeedContentSuggestions,AutofillServerCommunication,CalculateNativeWinOcclusion,AudioServiceOutOfProcess";

pub(crate) const DRM_BLOCKED_TRACKER_PATTERNS: &[&str] = &[
    "*google-analytics.com*",
    "*googletagmanager.com*",
    "*doubleclick.net*",
    "*googlesyndication.com*",
    "*adnxs.com*",
    "*amazon-adsystem.com*",
    "*facebook.net*",
    "*sentry.io*",
    "*eventlogger.soundcloud.com*",
    "*promoted.soundcloud.com*",
    "*ads.soundcloud.com*",
    "*scorecardresearch.com*",
    "*quantserve.com*",
    "*wave.sndcdn.com*",
    "*i1.sndcdn.com*",
    "*a1.sndcdn.com*",
    "*style.sndcdn.com*",
    "*api-v2.soundcloud.com/tracks/*/comments*",
    "*api-v2.soundcloud.com/tracks/*/related*",
    "*api-v2.soundcloud.com/tracks/*/recommendations*",
    "*api-v2.soundcloud.com/tracks/*/reposters*",
    "*api-v2.soundcloud.com/tracks/*/likers*",
    "*api-widget.soundcloud.com/tracks/*/related*",
    "*api-widget.soundcloud.com/tracks/*/recommendations*",
];

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum DrmCmd {
    Load {
        url: String,
        #[serde(rename = "gen")]
        playback_gen: u64,
        volume: f32,
        muted: bool,
        #[serde(default)]
        expected_duration_ms: Option<u64>,
    },
    Cue {
        url: String,
        #[serde(rename = "gen")]
        playback_gen: u64,
        #[serde(default)]
        expected_duration_ms: Option<u64>,
    },
    PlayFromCue {
        #[serde(rename = "gen")]
        playback_gen: u64,
        volume: f32,
        muted: bool,
        fade_in_secs: f32,
        curve: serde_json::Value,
    },
    FadeOut {
        #[serde(rename = "gen")]
        playback_gen: u64,
        duration_secs: f32,
        curve: serde_json::Value,
    },
    Play,
    Pause,
    Seek {
        secs: f64,
    },
    Volume {
        volume: f32,
    },
    Mute {
        muted: bool,
    },
    Stop,
    RefreshCookies,
    Quit,
}

#[derive(Debug)]
enum DrmUserEvent {
    Cmd(DrmCmd),
    PageReady(String),
    BlankReady,
    IdleSuspend(u64),
    TrimRam,
}

fn normalize_soundcloud_host(host: &str) -> String {
    let lower = host.trim().to_ascii_lowercase();
    if lower == "www.soundcloud.com" {
        "soundcloud.com".to_string()
    } else {
        lower
    }
}

fn normalize_widget_target_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(u) = Url::parse(trimmed) {
        let scheme = u.scheme().to_ascii_lowercase();
        let host = u.host_str().map(normalize_soundcloud_host).unwrap_or_default();
        let path = u.path().trim_end_matches('/');
        let norm_path = if path.is_empty() { "/" } else { path };
        return format!("{scheme}://{host}{norm_path}");
    }
    trimmed.trim_end_matches('/').to_string()
}

pub(crate) fn page_ready_matches_active_url(ready_href: &str, active_url: &str) -> bool {
    if ready_href.trim().is_empty() || active_url.trim().is_empty() {
        return false;
    }
    let Ok(ready) = Url::parse(ready_href.trim()) else {
        return false;
    };
    let Ok(active) = Url::parse(active_url.trim()) else {
        return false;
    };
    if ready.scheme() != "https" || active.scheme() != "https" {
        return false;
    }
    let Some(ready_host) = ready.host_str().map(normalize_soundcloud_host) else {
        return false;
    };
    let Some(active_host) = active.host_str().map(normalize_soundcloud_host) else {
        return false;
    };
    if ready_host != active_host {
        return false;
    }
    let ready_path = {
        let p = ready.path().trim_end_matches('/');
        if p.is_empty() { "/" } else { p }
    };
    let active_path = {
        let p = active.path().trim_end_matches('/');
        if p.is_empty() { "/" } else { p }
    };
    if ready_path != active_path {
        return false;
    }
    if ready_host == "w.soundcloud.com" && ready_path == "/player" {
        let ready_target = ready
            .query_pairs()
            .find(|(k, _)| k == "url")
            .map(|(_, v)| normalize_widget_target_url(&v));
        let active_target = active
            .query_pairs()
            .find(|(k, _)| k == "url")
            .map(|(_, v)| normalize_widget_target_url(&v));
        return ready_target.is_some() && ready_target == active_target;
    }
    true
}

#[cfg(windows)]
pub(crate) fn trim_own_process_tree_working_set() {
    use std::collections::{HashMap, VecDeque};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
    };

    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                children
                    .entry(entry.th32ParentProcessID)
                    .or_default()
                    .push(entry.th32ProcessID);
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);

        let root_pid = std::process::id();
        let mut queue = VecDeque::new();
        let mut targets = Vec::new();
        queue.push_back(root_pid);
        while let Some(pid) = queue.pop_front() {
            if targets.contains(&pid) {
                continue;
            }
            targets.push(pid);
            if let Some(kids) = children.get(&pid) {
                for &kid in kids {
                    queue.push_back(kid);
                }
            }
        }

        for pid in targets {
            if let Ok(handle) =
                OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, false, pid)
            {
                let _ = EmptyWorkingSet(handle);
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn trim_own_process_tree_working_set() {}

#[cfg(windows)]
fn suspend_drm_webview(wv: &WebView, suspend_wanted: &Arc<AtomicBool>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
    use webview2_com::TrySuspendCompletedHandler;
    use windows_core::Interface;
    use wry::{MemoryUsageLevel, WebViewExtWindows};

    if !suspend_wanted.load(Ordering::Acquire) {
        return;
    }
    let _ = wv.set_memory_usage_level(MemoryUsageLevel::Low);
    if let Ok(wv3) = wv.webview().cast::<ICoreWebView2_3>() {
        let wv3_cb = wv3.clone();
        let wanted_cb = Arc::clone(suspend_wanted);
        unsafe {
            let _ = wv3.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(
                move |hr, is_successful| {
                    if hr.is_ok() && is_successful && !wanted_cb.load(Ordering::Acquire) {
                        let _ = wv3_cb.Resume();
                    }
                    Ok(())
                },
            )));
        }
    }
}

#[cfg(not(windows))]
fn suspend_drm_webview(_wv: &WebView, _suspend_wanted: &Arc<AtomicBool>) {}

#[cfg(windows)]
fn resume_drm_webview(wv: &WebView, suspend_wanted: &AtomicBool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
    use windows_core::Interface;
    use wry::{MemoryUsageLevel, WebViewExtWindows};

    suspend_wanted.store(false, Ordering::Release);
    let _ = wv.set_memory_usage_level(MemoryUsageLevel::Normal);
    if let Ok(wv3) = wv.webview().cast::<ICoreWebView2_3>() {
        unsafe {
            let _ = wv3.Resume();
        }
    }
}

#[cfg(not(windows))]
fn resume_drm_webview(_wv: &WebView, suspend_wanted: &AtomicBool) {
    suspend_wanted.store(false, Ordering::Release);
}

pub(crate) fn emit_drm_stdout(value: &serde_json::Value) {
    use std::io::Write;
    if let Ok(line) = serde_json::to_string(value) {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        let _ = writeln!(handle, "{line}");
        let _ = handle.flush();
    }
}

#[cfg(windows)]
fn install_drm_resource_filter(wv: &WebView) -> Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
    };
    use webview2_com::WebResourceRequestedEventHandler;
    use windows_core::HSTRING;
    use wry::WebViewExtWindows;

    let webview = wv.webview();
    let env = wv.environment();
    let all = HSTRING::from("*");

    unsafe {
        for ctx in [
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING,
        ] {
            let _ = webview.AddWebResourceRequestedFilter(&all, ctx);
        }
        for pat in DRM_BLOCKED_TRACKER_PATTERNS {
            let filter = HSTRING::from(*pat);
            let _ = webview.AddWebResourceRequestedFilter(
                &filter,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            );
        }

        let mut token: i64 = 0;
        let reason = HSTRING::from("No Content");
        let headers = HSTRING::from("");
        webview
            .add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args
                        && let Ok(resp) = env.CreateWebResourceResponse(None, 204, &reason, &headers)
                    {
                        let _ = args.SetResponse(&resp);
                    }
                    Ok(())
                })),
                &mut token,
            )
            .context("failed to register WebResourceRequested filter")?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn install_drm_resource_filter(_wv: &WebView) -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn configure_linux_drm_webview(wv: &WebView) {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    use wry::WebViewExtUnix;

    let gtk_wv = wv.webview();
    if let Some(settings) = WebViewExt::settings(&gtk_wv) {
        settings.set_auto_load_images(false);
        settings.set_enable_page_cache(false);
        settings.set_enable_webgl(false);
        settings.set_media_playback_requires_user_gesture(false);
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_linux_drm_webview(_wv: &WebView) {}

fn run_drm_player(args: Args) -> Result<()> {
    let owns_user_data_dir = args.user_data_dir.is_none();
    let user_data_dir = args.user_data_dir.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("sc-desktop-drm-wv2-{}", std::process::id()))
    });
    std::fs::create_dir_all(&user_data_dir)
        .with_context(|| format!("failed to create DRM user data dir {}", user_data_dir.display()))?;

    if let drm_cdp::DrmBackendSelection::Cdp {
        chrome_path,
        browser_label,
        forced,
    } = drm_cdp::resolve_drm_backend()
    {
        let cdp_dir = user_data_dir.join("cdp");
        if let Err(err) = std::fs::create_dir_all(&cdp_dir) {
            if forced {
                return Err(err).with_context(|| {
                    format!("failed to create CDP user data dir {}", cdp_dir.display())
                });
            }
            eprintln!(
                "Warning: failed to create CDP profile dir ({}), falling back to system WebView: {err}",
                cdp_dir.display()
            );
        } else {
            match drm_cdp::try_run_drm_player_cdp(
                &cdp_dir,
                owns_user_data_dir,
                &chrome_path,
                browser_label,
                forced,
            ) {
                Ok(()) => {
                    if owns_user_data_dir {
                        let _ = std::fs::remove_dir(&user_data_dir);
                    }
                    return Ok(());
                }
                Err(err) if !forced && err.to_string().starts_with("CDP_STARTUP_FAILED:") => {
                    eprintln!(
                        "Warning: CDP DRM backend ({browser_label}) failed to start, falling back to system WebView: {err}"
                    );
                }
                Err(err) => {
                    if owns_user_data_dir {
                        let _ = std::fs::remove_dir(&user_data_dir);
                    }
                    return Err(err);
                }
            }
        }
    }

    let webview_dir = user_data_dir.join("webview");
    std::fs::create_dir_all(&webview_dir).with_context(|| {
        format!(
            "failed to create DRM WebView user data dir {}",
            webview_dir.display()
        )
    })?;
    run_drm_player_webview(webview_dir, owns_user_data_dir)
}

fn run_drm_player_webview(user_data_dir: PathBuf, owns_user_data_dir: bool) -> Result<()> {
    use std::io::BufRead;

    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut event_loop = EventLoopBuilder::<DrmUserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_dock_visibility(false);
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let proxy_ipc = event_loop.create_proxy();
    let proxy_stdin = event_loop.create_proxy();
    let proxy_suspend = event_loop.create_proxy();
    let cued_gen = Arc::new(AtomicU64::new(0));
    let cued_gen_ipc = Arc::clone(&cued_gen);

    #[cfg(windows)]
    let window = {
        use tao::platform::windows::WindowBuilderExtWindows;
        WindowBuilder::new()
            .with_title("sc-drm-deck")
            .with_inner_size(LogicalSize::new(1.0, 1.0))
            .with_visible(false)
            .with_skip_taskbar(true)
            .build(&event_loop)
            .context("failed to build hidden DRM window")?
    };
    #[cfg(not(windows))]
    let window = WindowBuilder::new()
        .with_title("sc-drm-deck")
        .with_inner_size(LogicalSize::new(1.0, 1.0))
        .with_visible(false)
        .build(&event_loop)
        .context("failed to build hidden DRM window")?;

    let mut web_context = WebContext::new(Some(user_data_dir.clone()));
    let builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url("about:blank")
        .with_autoplay(true)
        .with_clipboard(false)
        .with_devtools(false)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_initialization_script(DRM_BRIDGE_SCRIPT)
        .with_ipc_handler(move |req: Request<String>| {
            let Ok(val) = serde_json::from_str::<serde_json::Value>(req.body()) else {
                return;
            };
            match val.get("type").and_then(|v| v.as_str()) {
                Some("page_ready") => {
                    let href = val
                        .get("href")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    #[cfg(debug_assertions)]
                    eprintln!("[drm-debug] page_ready href={href}");
                    let _ = proxy_ipc.send_event(DrmUserEvent::PageReady(href));
                }
                Some("blank_ready") => {
                    let _ = proxy_ipc.send_event(DrmUserEvent::BlankReady);
                }
                Some("trim_ram") => {
                    let _ = proxy_ipc.send_event(DrmUserEvent::TrimRam);
                }
                Some("cued") => {
                    if let Some(gen_val) = val.get("gen").and_then(|v| v.as_u64()) {
                        cued_gen_ipc.store(gen_val, Ordering::Release);
                    }
                    emit_drm_stdout(&val);
                    let _ = proxy_ipc.send_event(DrmUserEvent::TrimRam);
                }
                Some("debug") => {
                    #[cfg(debug_assertions)]
                    eprintln!("[drm-debug] {}", val.get("msg").and_then(|v| v.as_str()).unwrap_or(""));
                }
                Some("state") | Some("ended") | Some("fade_out_done") | Some("error") => {
                    emit_drm_stdout(&val);
                }
                _ => {}
            }
        });

    #[cfg(target_os = "macos")]
    let builder = builder.with_incognito(true);

    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder.with_additional_browser_args(DRM_BROWSER_ARGS)
    };

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = builder
        .build(&window)
        .context("failed to build stripped DRM WebView instance")?;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .context("GTK window missing default vbox container")?;
        builder
            .build_gtk(vbox)
            .context("failed to build stripped DRM WebKitGTK instance")?
    };

    #[cfg(windows)]
    {
        use wry::{MemoryUsageLevel, WebViewExtWindows};
        let _ = webview.set_memory_usage_level(MemoryUsageLevel::Low);
    }

    configure_linux_drm_webview(&webview);
    if let Err(err) = install_drm_resource_filter(&webview) {
        eprintln!("Warning: DRM resource filter setup failed: {err:#}");
    }

    seed_session_cookies(&webview);

    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else {
                break;
            };
            let trimmed = line.trim().trim_start_matches('\u{feff}');
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<DrmCmd>(trimmed) {
                Ok(cmd) => {
                    let is_quit = matches!(cmd, DrmCmd::Quit);
                    if proxy_stdin.send_event(DrmUserEvent::Cmd(cmd)).is_err() {
                        break;
                    }
                    if is_quit {
                        return;
                    }
                }
                Err(err) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[drm-debug] invalid cmd json: {err}");
                    #[cfg(not(debug_assertions))]
                    let _ = err;
                }
            }
        }
        let _ = proxy_stdin.send_event(DrmUserEvent::Cmd(DrmCmd::Quit));
    });

    emit_drm_stdout(&serde_json::json!({ "type": "ready", "backend": "webview" }));

    let mut webview_opt = Some(webview);
    let mut active_gen: u64 = 0;
    let mut active_url = String::new();
    let mut active_expected_duration_ms: Option<u64> = None;
    let mut desired_volume: f32 = 0.0;
    let mut desired_muted = true;
    let mut active_is_cue = false;
    let suspend_wanted = Arc::new(AtomicBool::new(false));
    let idle_suspend_seq = Arc::new(AtomicU64::new(0));
    let idle_timer_state = Arc::new((std::sync::Mutex::new(None::<(u64, std::time::Instant)>), std::sync::Condvar::new()));
    {
        let timer_state_t = Arc::clone(&idle_timer_state);
        let wanted_t = Arc::clone(&suspend_wanted);
        let seq_t = Arc::clone(&idle_suspend_seq);
        let proxy_t = proxy_suspend.clone();
        std::thread::spawn(move || {
            let (lock, cv) = &*timer_state_t;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let Some((seq, deadline)) = *guard else {
                    guard = match cv.wait(guard) {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                    continue;
                };
                let now = std::time::Instant::now();
                if now >= deadline {
                    *guard = None;
                    drop(guard);
                    if wanted_t.load(Ordering::Acquire) && seq_t.load(Ordering::Acquire) == seq {
                        let _ = proxy_t.send_event(DrmUserEvent::IdleSuspend(seq));
                    }
                    guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                } else {
                    let wait_for = deadline.saturating_duration_since(now);
                    guard = cv
                        .wait_timeout(guard, wait_for)
                        .map(|(g, _)| g)
                        .unwrap_or_else(|e| e.into_inner().0);
                }
            }
        });
    }

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(DrmUserEvent::TrimRam) => {
                trim_own_process_tree_working_set();
            }
            Event::UserEvent(DrmUserEvent::BlankReady) => {
                // Do not eagerly TrySuspend on cold-boot or Stop before idle debounce completes.
            }
            Event::UserEvent(DrmUserEvent::IdleSuspend(seq)) => {
                if active_gen == 0
                    && suspend_wanted.load(Ordering::Acquire)
                    && idle_suspend_seq.load(Ordering::Acquire) == seq
                    && let Some(wv) = webview_opt.as_ref()
                {
                    suspend_drm_webview(wv, &suspend_wanted);
                    trim_own_process_tree_working_set();
                }
            }
            Event::UserEvent(DrmUserEvent::PageReady(href)) => {
                if active_gen > 0
                    && page_ready_matches_active_url(&href, &active_url)
                    && let Some(wv) = webview_opt.as_ref()
                {
                    let exp_ms = active_expected_duration_ms.unwrap_or(0);
                    let js = format!(
                        "window.__scDrmBridge && window.__scDrmBridge.configure({active_gen}, {desired_volume:.4}, {desired_muted}, true, {active_is_cue}, {exp_ms});"
                    );
                    let _ = wv.evaluate_script(&js);
                }
            }
            Event::UserEvent(DrmUserEvent::Cmd(cmd)) => {
                let Some(wv) = webview_opt.as_ref() else {
                    *control_flow = ControlFlow::Exit;
                    return;
                };
                match cmd {
                    DrmCmd::Load {
                        url,
                        playback_gen,
                        volume,
                        muted,
                        expected_duration_ms,
                    } => {
                        let validated = match validate_drm_url(&url) {
                            Ok(u) => u,
                            Err(err) => {
                                emit_drm_stdout(&serde_json::json!({
                                    "type": "error",
                                    "gen": playback_gen,
                                    "message": err.to_string(),
                                }));
                                return;
                            }
                        };
                        idle_suspend_seq.fetch_add(1, Ordering::AcqRel);
                        resume_drm_webview(wv, &suspend_wanted);
                        cued_gen.store(0, Ordering::Release);
                        active_gen = playback_gen;
                        active_is_cue = false;
                        active_expected_duration_ms = expected_duration_ms;
                        desired_volume = volume.clamp(0.0, 1.0);
                        desired_muted = muted;
                        let target = validated.as_str().to_string();
                        active_url = target.clone();
                        let _ = wv.evaluate_script(
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        );
                        #[cfg(debug_assertions)]
                        eprintln!("[drm-debug] load_url={target}");
                        let _ = wv.load_url(&target);
                    }
                    DrmCmd::Cue {
                        url,
                        playback_gen,
                        expected_duration_ms,
                    } => {
                        let validated = match validate_drm_url(&url) {
                            Ok(u) => u,
                            Err(err) => {
                                emit_drm_stdout(&serde_json::json!({
                                    "type": "error",
                                    "gen": playback_gen,
                                    "message": err.to_string(),
                                }));
                                return;
                            }
                        };
                        idle_suspend_seq.fetch_add(1, Ordering::AcqRel);
                        resume_drm_webview(wv, &suspend_wanted);
                        let target = validated.as_str().to_string();
                        let already_cued = active_is_cue
                            && active_url == target
                            && active_gen > 0
                            && cued_gen.load(Ordering::Acquire) == active_gen;
                        active_gen = playback_gen;
                        active_is_cue = true;
                        active_expected_duration_ms = expected_duration_ms;
                        if already_cued {
                            cued_gen.store(playback_gen, Ordering::Release);
                            let exp_ms = active_expected_duration_ms.unwrap_or(0);
                            let js = format!(
                                "window.__scDrmBridge && window.__scDrmBridge.configure({active_gen}, 0.0, true, true, true, {exp_ms});"
                            );
                            let _ = wv.evaluate_script(&js);
                        } else {
                            cued_gen.store(0, Ordering::Release);
                            active_url = target.clone();
                            let _ = wv.evaluate_script(
                                "window.__scDrmBridge && window.__scDrmBridge.stop();",
                            );
                            let _ = wv.load_url(&target);
                        }
                    }
                    DrmCmd::PlayFromCue {
                        playback_gen,
                        volume,
                        muted,
                        fade_in_secs,
                        curve,
                    } => {
                        idle_suspend_seq.fetch_add(1, Ordering::AcqRel);
                        resume_drm_webview(wv, &suspend_wanted);
                        cued_gen.store(0, Ordering::Release);
                        active_gen = playback_gen;
                        active_is_cue = false;
                        desired_volume = volume.clamp(0.0, 1.0);
                        desired_muted = muted;
                        let curve_json = serde_json::to_string(&curve)
                            .unwrap_or_else(|_| r#"{"kind":"smooth"}"#.to_string());
                        let fade = fade_in_secs.max(0.0);
                        let exp_ms = active_expected_duration_ms.unwrap_or(0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.playFromCue({playback_gen}, {desired_volume:.4}, {desired_muted}, {fade:.4}, {curve_json}, {exp_ms});"
                        );
                        let _ = wv.evaluate_script(&js);
                    }
                    DrmCmd::FadeOut {
                        playback_gen,
                        duration_secs,
                        curve,
                    } => {
                        let curve_json = serde_json::to_string(&curve)
                            .unwrap_or_else(|_| r#"{"kind":"smooth"}"#.to_string());
                        let dur = duration_secs.max(0.05);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.fadeOut({playback_gen}, {dur:.4}, {curve_json});"
                        );
                        let _ = wv.evaluate_script(&js);
                    }
                    DrmCmd::Play => {
                        let _ = wv.evaluate_script(
                            "window.__scDrmBridge && window.__scDrmBridge.play();",
                        );
                    }
                    DrmCmd::Pause => {
                        let _ = wv.evaluate_script(
                            "window.__scDrmBridge && window.__scDrmBridge.pause();",
                        );
                    }
                    DrmCmd::Seek { secs } => {
                        let clamped = secs.max(0.0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.seek({clamped:.3});"
                        );
                        let _ = wv.evaluate_script(&js);
                    }
                    DrmCmd::Volume { volume } => {
                        desired_volume = volume.clamp(0.0, 1.0);
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.setVolume({desired_volume:.4});"
                        );
                        let _ = wv.evaluate_script(&js);
                    }
                    DrmCmd::Mute { muted } => {
                        desired_muted = muted;
                        let js = format!(
                            "window.__scDrmBridge && window.__scDrmBridge.setMuted({desired_muted});"
                        );
                        let _ = wv.evaluate_script(&js);
                    }
                    DrmCmd::Stop => {
                        active_gen = 0;
                        active_url.clear();
                        active_is_cue = false;
                        active_expected_duration_ms = None;
                        cued_gen.store(0, Ordering::Release);
                        let _ = wv.evaluate_script(
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        );
                        let _ = wv.load_url("about:blank");
                        suspend_wanted.store(true, Ordering::Release);
                        let seq = idle_suspend_seq.fetch_add(1, Ordering::AcqRel) + 1;
                        let (lock, cv) = &*idle_timer_state;
                        if let Ok(mut guard) = lock.lock() {
                            *guard = Some((seq, std::time::Instant::now() + Duration::from_secs(4)));
                            cv.notify_one();
                        }
                    }
                    DrmCmd::RefreshCookies => {
                        seed_session_cookies(wv);
                    }
                    DrmCmd::Quit => {
                        suspend_wanted.store(false, Ordering::Release);
                        idle_suspend_seq.fetch_add(1, Ordering::AcqRel);
                        let _ = wv.evaluate_script(
                            "window.__scDrmBridge && window.__scDrmBridge.stop();",
                        );
                        let _ = webview_opt.take();
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            Event::LoopDestroyed => {
                let _ = webview_opt.take();
                if owns_user_data_dir {
                    let _ = std::fs::remove_dir_all(&user_data_dir);
                    if user_data_dir.file_name().and_then(|n| n.to_str()) == Some("webview")
                        && let Some(parent) = user_data_dir.parent()
                    {
                        let _ = std::fs::remove_dir(parent);
                    }
                }
            }
            _ => {}
        }
    });
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.drm_player {
        return run_drm_player(args);
    }
    let action_url = args
        .action_url
        .as_deref()
        .map(validate_action_url)
        .transpose()?;
    let is_action_mode = action_url.is_some();

    let user_data_dir = args.user_data_dir.unwrap_or_else(default_user_data_dir);
    std::fs::create_dir_all(&user_data_dir)
        .with_context(|| format!("failed to create user data dir {}", user_data_dir.display()))?;

    let default_title = if is_action_mode {
        "SoundCloud True Shuffle — SoundCloud Action"
    } else {
        "SoundCloud True Shuffle — Sign In"
    };
    let window_title = args
        .window_title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_title);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title(window_title)
        .with_inner_size(LogicalSize::new(1040.0, 820.0))
        .build(&event_loop)
        .context("failed to build helper window")?;

    let observed = Arc::new(std::sync::Mutex::new(ObservedMeta::default()));
    let observed_ipc = Arc::clone(&observed);

    let initial_url = if is_action_mode {
        "about:blank"
    } else {
        "https://soundcloud.com/signin"
    };

    let mut web_context = WebContext::new(Some(user_data_dir.clone()));
    let webview_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(initial_url)
        .with_clipboard(true)
        .with_new_window_req_handler(|url, _features| {
            if url.is_empty() || url == "about:blank" || url.starts_with("https://") {
                NewWindowResponse::Allow
            } else {
                NewWindowResponse::Deny
            }
        })
        .with_initialization_script(INIT_SCRIPT)
        .with_ipc_handler(move |req: Request<String>| {
            if let Ok(update) = serde_json::from_str::<ObservedMeta>(req.body())
                && let Ok(mut guard) = observed_ipc.lock()
            {
                if is_valid_client_id(&update.client_id) {
                    guard.client_id = update.client_id;
                }
                if !update.app_version.is_empty() {
                    guard.app_version = update.app_version;
                }
                if !update.app_locale.is_empty() {
                    guard.app_locale = update.app_locale;
                }
                if !update.x_datadome_clientid.is_empty() {
                    guard.x_datadome_clientid = update.x_datadome_clientid;
                }
                if !update.user_agent.is_empty() {
                    guard.user_agent = update.user_agent;
                }
                if !update.href.is_empty() {
                    guard.href = update.href;
                }
            }
        });
    #[cfg(target_os = "macos")]
    let webview_builder = webview_builder.with_incognito(true);

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = webview_builder
        .build(&window)
        .context("failed to build WebView instance")?;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .context("GTK window missing default vbox container")?;
        webview_builder
            .build_gtk(vbox)
            .context("failed to build WebKitGTK instance")?
    };

    if let Some(target_url) = action_url {
        seed_session_cookies(&webview);
        webview
            .load_url(target_url.as_str())
            .with_context(|| format!("failed to navigate action window to {target_url}"))?;
    }

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_poller = Arc::clone(&stop_flag);
    let timeout_secs = args.timeout_secs.max(10);
    std::thread::spawn(move || {
        let mut elapsed = 0u64;
        while !stop_poller.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
            if stop_poller.load(Ordering::Relaxed) {
                break;
            }
            elapsed += 1;
            if elapsed >= timeout_secs {
                let _ = proxy.send_event(UserEvent::Timeout);
                break;
            }
            if !is_action_mode && proxy.send_event(UserEvent::PollCookies).is_err() {
                break;
            }
        }
    });

    let mut webview_opt = Some(webview);
    let mut oauth_settle_ticks: u8 = 0;
    let mut last_seen_oauth = String::new();
    let mut exit_code: Option<i32> = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                stop_flag.store(true, Ordering::Relaxed);
                if is_action_mode
                    && let Some(wv) = webview_opt.as_ref()
                {
                    let (cookie_map, latest_oauth, datadome_cookie) = collect_soundcloud_cookies(wv);
                    let meta = observed.lock().map(|g| g.clone()).unwrap_or_default();
                    let _ = webview_opt.take();
                    match persist_snapshot(
                        "action_closed",
                        &user_data_dir,
                        &cookie_map,
                        &latest_oauth,
                        &datadome_cookie,
                        &meta,
                        true,
                    ) {
                        Ok(summary) => {
                            if let Ok(json) = serde_json::to_string_pretty(&summary) {
                                println!("{json}");
                            }
                            exit_code = Some(0);
                        }
                        Err(err) => {
                            eprintln!("Failed to persist refreshed session after action: {err:#}");
                            exit_code = Some(1);
                        }
                    }
                } else {
                    let _ = webview_opt.take();
                    exit_code = Some(2);
                }
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Timeout) => {
                stop_flag.store(true, Ordering::Relaxed);
                eprintln!("Helper timed out after {timeout_secs}s.");
                let _ = webview_opt.take();
                exit_code = Some(3);
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::PollCookies) => {
                if is_action_mode {
                    return;
                }
                let Some(wv) = webview_opt.as_ref() else {
                    return;
                };

                let (cookie_map, latest_oauth, datadome_cookie) = collect_soundcloud_cookies(wv);
                if latest_oauth.is_empty() {
                    oauth_settle_ticks = 0;
                    last_seen_oauth.clear();
                    return;
                }

                if latest_oauth != last_seen_oauth {
                    last_seen_oauth = latest_oauth.clone();
                    oauth_settle_ticks = 0;
                } else {
                    oauth_settle_ticks = oauth_settle_ticks.saturating_add(1);
                }

                let meta = observed.lock().map(|g| g.clone()).unwrap_or_default();
                let meta_ready = !meta.client_id.is_empty() && !meta.app_version.is_empty();
                let still_on_signin = meta.href.contains("/signin");
                if (!meta_ready || still_on_signin) && oauth_settle_ticks < 5 {
                    return;
                }

                stop_flag.store(true, Ordering::Relaxed);
                let _ = webview_opt.take();

                match persist_snapshot(
                    "ok",
                    &user_data_dir,
                    &cookie_map,
                    &latest_oauth,
                    &datadome_cookie,
                    &meta,
                    false,
                ) {
                    Ok(summary) => {
                        if let Ok(json) = serde_json::to_string_pretty(&summary) {
                            println!("{json}");
                        }
                        exit_code = Some(0);
                    }
                    Err(err) => {
                        eprintln!("Failed to store credentials: {err:#}");
                        exit_code = Some(1);
                    }
                }
                *control_flow = ControlFlow::Exit;
            }
            Event::LoopDestroyed => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = webview_opt.take();
                if let Some(code) = exit_code
                    && code != 0
                {
                    std::process::exit(code);
                }
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        DRM_BLOCKED_TRACKER_PATTERNS, DRM_BRIDGE_SCRIPT, DrmCmd, is_essential_cookie_name,
        is_soundcloud_cookie_domain, page_ready_matches_active_url,
    };

    #[test]
    fn matches_soundcloud_cookie_domains() {
        assert!(is_soundcloud_cookie_domain(".soundcloud.com"));
        assert!(is_soundcloud_cookie_domain("soundcloud.com"));
        assert!(is_soundcloud_cookie_domain("api-v2.soundcloud.com"));
        assert!(is_soundcloud_cookie_domain(".api-v2.soundcloud.com"));
        assert!(is_soundcloud_cookie_domain("  .SoundCloud.COM "));

        assert!(!is_soundcloud_cookie_domain("evilsoundcloud.com"));
        assert!(!is_soundcloud_cookie_domain("soundcloud.com.evil.test"));
        assert!(!is_soundcloud_cookie_domain(""));
    }

    #[test]
    fn essential_cookie_filter_matches_refresh_set_case_insensitively() {
        for name in [
            "oauth_token",
            "datadome",
            "oauth_refresh_token",
            "sc_refresh_token",
            "refresh_token",
            "sc_session",
            "sc_session_id",
            "session",
            "__Host-session",
            "__host-session",
            "csrf_token",
            "XSRF-TOKEN",
            "xsrf-token",
            "sc_anonymous_id",
            "sc_tracking_anonymous_id",
            "sc_auth_state",
            "SC_AUTH_TOKEN",
        ] {
            assert!(is_essential_cookie_name(name), "expected match for {name}");
        }
        assert!(!is_essential_cookie_name("unrelated_cookie"));
        assert!(!is_essential_cookie_name("analytics_id"));
    }

    #[test]
    fn page_ready_url_matching_validates_target_and_ignores_stale_urls() {
        assert!(page_ready_matches_active_url(
            "https://soundcloud.com/artist/track",
            "https://soundcloud.com/artist/track"
        ));
        assert!(page_ready_matches_active_url(
            "https://www.soundcloud.com/artist/track/",
            "https://soundcloud.com/artist/track?in=set"
        ));
        assert!(page_ready_matches_active_url(
            "https://w.soundcloud.com/player/?auto_play=true&url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F123",
            "https://w.soundcloud.com/player/?url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F123&auto_play=false"
        ));

        assert!(!page_ready_matches_active_url(
            "https://w.soundcloud.com/player/?url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F999",
            "https://w.soundcloud.com/player/?url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F123"
        ));
        assert!(!page_ready_matches_active_url(
            "https://soundcloud.com/other/track",
            "https://soundcloud.com/artist/track"
        ));
        assert!(!page_ready_matches_active_url(
            "https://soundcloud.com/signin",
            "https://soundcloud.com/artist/track"
        ));
        assert!(!page_ready_matches_active_url(
            "about:blank",
            "https://soundcloud.com/artist/track"
        ));
        assert!(!page_ready_matches_active_url(
            "http://soundcloud.com/artist/track",
            "https://soundcloud.com/artist/track"
        ));
        assert!(!page_ready_matches_active_url(
            "https://evil.example/artist/track",
            "https://soundcloud.com/artist/track"
        ));
    }

    #[test]
    fn compact_refresh_cookies_skips_oauth_and_datadome_case_insensitively() {
        let mut cookies = std::collections::BTreeMap::new();
        cookies.insert("OAUTH_TOKEN".to_string(), "secret-oauth".to_string());
        cookies.insert("DataDome".to_string(), "secret-dd".to_string());
        cookies.insert("SC_Session".to_string(), "sess-123".to_string());
        cookies.insert("XSRF-TOKEN".to_string(), "csrf-456".to_string());
        let (header, names) = super::build_compact_refresh_cookies(&cookies);
        assert!(!header.contains("secret-oauth"));
        assert!(!header.contains("secret-dd"));
        assert!(header.contains("SC_Session=sess-123"));
        assert!(header.contains("XSRF-TOKEN=csrf-456"));
        assert_eq!(names, vec!["SC_Session", "XSRF-TOKEN"]);
    }

    #[test]
    fn drm_bridge_script_enforces_safety_invariants() {
        assert!(DRM_BRIDGE_SCRIPT.contains("if (window !== window.top) return;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("let desiredVolume = 0.0;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("let desiredMuted = true;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("let activeVolumeMultiplier = 0.0;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("let suppressAutoplay = true;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("if (cueMode) return;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("blockUnexpectedAudioSwitch("));
        assert!(DRM_BRIDGE_SCRIPT.contains("sanitizePlayError("));
        assert!(DRM_BRIDGE_SCRIPT.contains("isPlayButtonInPauseState("));
        assert!(DRM_BRIDGE_SCRIPT.contains("el.addEventListener(\"emptied\", handleSourceSwap);"));
        assert!(DRM_BRIDGE_SCRIPT.contains("el.addEventListener(\"loadstart\", handleSourceSwap);"));
        assert!(DRM_BRIDGE_SCRIPT.contains("if (effDur <= 3.0 || lastObservedPos < 0.85 * effDur) return;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("lastEndedGen = 0;"));
        assert!(DRM_BRIDGE_SCRIPT.contains("el.currentTime > 0.04"));
        assert!(DRM_BRIDGE_SCRIPT.contains("lastObservedPos >= 0.85 * effectiveDur"));
        assert!(!DRM_BRIDGE_SCRIPT.contains(".catch(() => {})"));
        assert!(
            DRM_BLOCKED_TRACKER_PATTERNS.contains(&"*api-widget.soundcloud.com/tracks/*/related*")
        );
        assert!(
            DRM_BLOCKED_TRACKER_PATTERNS
                .contains(&"*api-widget.soundcloud.com/tracks/*/recommendations*")
        );
    }

    #[test]
    fn deserializes_drm_cmds_with_duration_defaults_and_refresh_cookies() {
        let load_default: DrmCmd = serde_json::from_str(
            r#"{"cmd":"load","url":"https://soundcloud.com/a/b","gen":1,"volume":0.5,"muted":false}"#,
        )
        .unwrap();
        assert!(matches!(
            load_default,
            DrmCmd::Load {
                playback_gen: 1,
                expected_duration_ms: None,
                ..
            }
        ));

        let load_dur: DrmCmd = serde_json::from_str(
            r#"{"cmd":"load","url":"https://soundcloud.com/a/b","gen":2,"volume":0.5,"muted":false,"expected_duration_ms":180000}"#,
        )
        .unwrap();
        assert!(matches!(
            load_dur,
            DrmCmd::Load {
                playback_gen: 2,
                expected_duration_ms: Some(180_000),
                ..
            }
        ));

        let cue_default: DrmCmd = serde_json::from_str(
            r#"{"cmd":"cue","url":"https://w.soundcloud.com/player/?url=x","gen":3}"#,
        )
        .unwrap();
        assert!(matches!(
            cue_default,
            DrmCmd::Cue {
                playback_gen: 3,
                expected_duration_ms: None,
                ..
            }
        ));

        let cue_dur: DrmCmd = serde_json::from_str(
            r#"{"cmd":"cue","url":"https://w.soundcloud.com/player/?url=x","gen":4,"expected_duration_ms":95000}"#,
        )
        .unwrap();
        assert!(matches!(
            cue_dur,
            DrmCmd::Cue {
                playback_gen: 4,
                expected_duration_ms: Some(95_000),
                ..
            }
        ));

        let refresh: DrmCmd = serde_json::from_str(r#"{"cmd":"refresh_cookies"}"#).unwrap();
        assert!(matches!(refresh, DrmCmd::RefreshCookies));
    }

    #[test]
    fn compact_refresh_cookies_enforces_utf16_limit_and_prioritizes_auth_cookies() {
        let mut cookies = std::collections::BTreeMap::new();
        // Anonymous cookies are alphabetically first (`sc_a...` < `sc_r...`), and each exceeds the
        // remaining budget after auth cookies (while fitting if evaluated first and starving `sc_auth_emoji`).
        cookies.insert("sc_anonymous_id".to_string(), "a".repeat(1000));
        cookies.insert("sc_tracking_anonymous_id".to_string(), "b".repeat(1000));
        cookies.insert("sc_refresh_token".to_string(), "auth_ref_123".to_string());
        cookies.insert("__Host-session".to_string(), "host_sess_456".to_string());
        cookies.insert("sc_auth_emoji".to_string(), "😀".repeat(100)); // 400 UTF-16 bytes for value

        let (header, names) = super::build_compact_refresh_cookies(&cookies);
        assert!(header.encode_utf16().count() * 2 <= super::MAX_SECRET_BLOB_UTF16_BYTES);
        assert!(names.contains(&"sc_refresh_token".to_string()));
        assert!(names.contains(&"__Host-session".to_string()));
        assert!(names.contains(&"sc_auth_emoji".to_string()));
        assert!(!names.contains(&"sc_anonymous_id".to_string()));
        assert!(!names.contains(&"sc_tracking_anonymous_id".to_string()));
    }

    #[test]
    fn validates_action_and_drm_urls_reject_non_default_ports() {
        assert!(super::validate_action_url("https://soundcloud.com/artist/track").is_ok());
        assert!(super::validate_action_url("https://soundcloud.com:8443/artist/track").is_err());
        assert!(super::validate_drm_url("https://w.soundcloud.com/player/?url=x").is_ok());
        assert!(super::validate_drm_url("https://w.soundcloud.com:8443/player/?url=x").is_err());
        assert!(super::validate_drm_url("https://soundcloud.com:9443/artist/track").is_err());
    }

    #[test]
    fn webview_cookie_builder_handles_host_prefix_without_leading_dot() {
        let host_cookie = super::build_cookie_for_webview("__Host-session".to_string(), "v1".to_string());
        assert_eq!(host_cookie.domain(), Some("soundcloud.com"));
        assert_eq!(host_cookie.path(), Some("/"));
        assert_eq!(host_cookie.secure(), Some(true));

        // `cookie::Cookie::domain()` strips leading dots per RFC 6265 §5.2.3, so verify the domain
        // has no leading dot and retains path/secure attributes for both cookie forms.
        let regular_cookie = super::build_cookie_for_webview("oauth_token".to_string(), "v2".to_string());
        assert_eq!(regular_cookie.domain(), Some("soundcloud.com"));
        assert_eq!(regular_cookie.path(), Some("/"));
        assert_eq!(regular_cookie.secure(), Some(true));
    }
}
