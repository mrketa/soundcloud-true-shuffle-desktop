use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
const MAX_REFRESH_COOKIE_BYTES: usize = 2000;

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

fn validate_action_url(raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw.trim()).with_context(|| format!("invalid action URL: {raw}"))?;
    if parsed.scheme() != "https" {
        bail!("Action URL must use https:// scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Action URL must not contain embedded credentials");
    }
    let host = parsed.host_str().unwrap_or("");
    if !host.eq_ignore_ascii_case("soundcloud.com")
        && !host.eq_ignore_ascii_case("www.soundcloud.com")
    {
        bail!("Action URL host must be soundcloud.com or www.soundcloud.com (got '{host}')");
    }
    Ok(parsed)
}

fn is_essential_cookie_name(name: &str) -> bool {
    matches!(
        name,
        "oauth_token"
            | "oauth_refresh_token"
            | "datadome"
            | "sc_anonymous_id"
            | "sc_tracking_anonymous_id"
            | "sc_session"
            | "sc_session_id"
            | "sc_refresh_token"
            | "refresh_token"
            | "session"
            | "__Host-session"
            | "csrf_token"
            | "XSRF-TOKEN"
    ) || name.to_ascii_lowercase().starts_with("sc_auth")
}

fn build_compact_refresh_cookies(all_cookies: &BTreeMap<String, String>) -> (String, Vec<String>) {
    let mut header = String::new();
    let mut names = Vec::new();
    for (name, val) in all_cookies {
        if !is_essential_cookie_name(name) || val.is_empty() {
            continue;
        }
        if name == "oauth_token" || name == "datadome" {
            continue;
        }
        let pair = format!("{name}={val}");
        let sep_len = if header.is_empty() { 0 } else { 2 };
        if header.len() + sep_len + pair.len() > MAX_REFRESH_COOKIE_BYTES {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(&pair);
        names.push(name.clone());
    }
    (header, names)
}

fn read_keyring_optional(key: &str) -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, key).ok()?;
    match entry.get_password() {
        Ok(val) if !val.trim().is_empty() => Some(val),
        _ => None,
    }
}

fn store_keyring_secret(key: &str, value: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, key)
        .with_context(|| format!("failed to open keyring entry '{key}'"))?;
    if value.is_empty() {
        let _ = entry.delete_credential();
    } else {
        entry.set_password(value).with_context(|| {
            format!(
                "failed to store keyring entry '{key}' ({} bytes)",
                value.len()
            )
        })?;
    }
    Ok(())
}

fn collect_soundcloud_cookies(wv: &WebView) -> (BTreeMap<String, String>, String, String) {
    let mut cookie_map = BTreeMap::new();
    let mut latest_oauth = String::new();
    let mut datadome_cookie = String::new();

    for target in ["https://soundcloud.com", "https://api-v2.soundcloud.com"] {
        if Url::parse(target).is_err() {
            continue;
        }
        if let Ok(cookies) = wv.cookies_for_url(target) {
            for c in cookies {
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
            }
        }
    }

    (cookie_map, latest_oauth, datadome_cookie)
}

fn seed_session_cookies(wv: &WebView) {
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

    for (name, val) in pairs {
        let cookie = Cookie::build((name, val))
            .domain(".soundcloud.com")
            .path("/")
            .secure(true)
            .build();
        let _ = wv.set_cookie(&cookie);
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

    if !final_oauth.is_empty() {
        store_keyring_secret(KEY_OAUTH_TOKEN, &final_oauth)?;
    }
    if !final_datadome.is_empty() {
        store_keyring_secret(KEY_DATADOME_COOKIE, &final_datadome)?;
    }
    store_keyring_secret(KEY_SESSION_META, &serde_json::to_string(&stored_meta)?)?;
    if !refresh_cookies.is_empty() {
        store_keyring_secret(KEY_REFRESH_COOKIES, &refresh_cookies)?;
    }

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

fn main() -> Result<()> {
    let args = Args::parse();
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
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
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
        })
        .build(&window)
        .context("failed to build WebView2 instance")?;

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
