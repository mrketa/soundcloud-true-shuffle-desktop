use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

use crate::metrics::list_webview2_pids;

pub const KEYRING_SERVICE: &str = "sc-desktop-player";
pub const KEY_OAUTH_TOKEN: &str = "oauth_token";
pub const KEY_DATADOME_COOKIE: &str = "datadome_cookie";
pub const KEY_SESSION_META: &str = "session_meta";
pub const KEY_REFRESH_COOKIES: &str = "refresh_cookies";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub client_id: Option<String>,
    pub app_version: Option<String>,
    #[serde(default = "default_locale")]
    pub app_locale: String,
    pub user_agent: Option<String>,
    pub x_datadome_clientid: Option<String>,
    #[serde(default)]
    pub captured_at_unix: u64,
}

fn default_locale() -> String {
    "en".to_string()
}

#[derive(Debug, Clone)]
pub struct StoredSession {
    pub oauth_token: Option<String>,
    pub datadome_cookie: Option<String>,
    pub refresh_cookies: Option<String>,
    pub meta: SessionMeta,
}

impl StoredSession {
    pub fn is_logged_in(&self) -> bool {
        self.oauth_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }

    pub fn effective_client_id(&self) -> Option<String> {
        if let Some(cid) = self.meta.client_id.as_deref()
            && is_valid_client_id(cid)
        {
            return Some(cid.to_string());
        }
        self.oauth_token
            .as_deref()
            .and_then(extract_jwt_client_id)
    }
}

pub fn is_valid_client_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn mask_secret(secret: &str) -> String {
    if secret.is_empty() {
        return "<empty>".to_string();
    }
    let visible = secret.chars().take(6).collect::<String>();
    format!("{visible}...({} bytes)", secret.len())
}

pub fn extract_jwt_client_id(token: &str) -> Option<String> {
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

fn read_keyring_optional(key: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, key)
        .with_context(|| format!("failed to open keyring entry '{key}'"))?;
    match entry.get_password() {
        Ok(val) if !val.trim().is_empty() => Ok(Some(val)),
        Ok(_) => Ok(None),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to read keyring entry '{key}'")),
    }
}

fn delete_keyring_optional(key: &str) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, key) {
        let _ = entry.delete_credential();
    }
}

pub fn load_session() -> Result<StoredSession> {
    let oauth_token = read_keyring_optional(KEY_OAUTH_TOKEN)?;
    let datadome_cookie = read_keyring_optional(KEY_DATADOME_COOKIE)?;
    let refresh_cookies = read_keyring_optional(KEY_REFRESH_COOKIES)?;
    let meta = match read_keyring_optional(KEY_SESSION_META)? {
        Some(json) => serde_json::from_str::<SessionMeta>(&json).unwrap_or_default(),
        None => SessionMeta::default(),
    };
    Ok(StoredSession {
        oauth_token,
        datadome_cookie,
        refresh_cookies,
        meta,
    })
}

pub fn clear_session() {
    for key in [
        KEY_OAUTH_TOKEN,
        KEY_DATADOME_COOKIE,
        KEY_SESSION_META,
        KEY_REFRESH_COOKIES,
    ] {
        delete_keyring_optional(key);
    }
}

fn locate_login_helper() -> Result<PathBuf> {
    let current = std::env::current_exe().context("failed to resolve current executable path")?;
    let sibling = current
        .parent()
        .context("current executable has no parent directory")?
        .join(if cfg!(windows) {
            "sc-login-helper.exe"
        } else {
            "sc-login-helper"
        });
    if sibling.exists() {
        return Ok(sibling);
    }
    bail!(
        "Could not find sibling helper at {}. Run `cargo build --release --workspace` first.",
        sibling.display()
    );
}

fn remove_dir_with_retries(path: &PathBuf) -> bool {
    for attempt in 0..10 {
        if !path.exists() {
            return true;
        }
        if std::fs::remove_dir_all(path).is_ok() {
            return true;
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    !path.exists()
}

pub fn run_login_helper(timeout_secs: u64, keep_profile: bool) -> Result<()> {
    let helper_exe = locate_login_helper()?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let temp_dir = std::env::temp_dir().join(format!("sc-desktop-login-wv2-{stamp}"));
    std::fs::create_dir_all(&temp_dir)
        .with_context(|| format!("failed to create temp profile {}", temp_dir.display()))?;

    let baseline_wv2 = list_webview2_pids();
    println!(
        "Baseline msedgewebview2.exe processes before login: {}",
        baseline_wv2.len()
    );
    println!("Launching ephemeral login helper: {}", helper_exe.display());
    println!("Temporary WebView2 profile: {}", temp_dir.display());

    let mut child = Command::new(&helper_exe)
        .arg("--user-data-dir")
        .arg(&temp_dir)
        .arg("--timeout-secs")
        .arg(timeout_secs.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("failed to spawn {}", helper_exe.display()))?;

    let mut peak_new_wv2 = 0usize;
    let status = loop {
        let current = list_webview2_pids();
        let spawned_now = current.difference(&baseline_wv2).count();
        if spawned_now > peak_new_wv2 {
            peak_new_wv2 = spawned_now;
        }
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        std::thread::sleep(Duration::from_millis(300));
    };

    let output = child.wait_with_output()?;
    if !output.stdout.is_empty() {
        println!("{}", String::from_utf8_lossy(&output.stdout).trim());
    }

    // Confirm all newly spawned msedgewebview2.exe processes terminate after helper exit.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut lingering: Vec<u32>;
    loop {
        let after = list_webview2_pids();
        lingering = after.difference(&baseline_wv2).copied().collect();
        if lingering.is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    if !keep_profile {
        let removed = remove_dir_with_retries(&temp_dir);
        println!(
            "Temporary WebView2 profile cleanup: {}",
            if removed { "removed" } else { "partial (files still locked)" }
        );
    } else {
        println!("Kept WebView2 profile at {}", temp_dir.display());
    }

    println!("Peak newly spawned msedgewebview2.exe count: {peak_new_wv2}");
    println!(
        "Residual newly spawned msedgewebview2.exe count after exit: {}",
        lingering.len()
    );
    if !lingering.is_empty() {
        println!("Warning: lingering WebView2 PIDs: {lingering:?}");
    }

    if !status.success() {
        bail!("sc-login-helper exited with status {status}");
    }

    let session = load_session()?;
    println!("\n=== Credential Manager Read-Back Verification ===");
    println!(
        "oauth_token: {}",
        session
            .oauth_token
            .as_deref()
            .map(mask_secret)
            .unwrap_or_else(|| "<missing>".to_string())
    );
    println!(
        "datadome: {}",
        session
            .datadome_cookie
            .as_deref()
            .map(mask_secret)
            .unwrap_or_else(|| "<missing>".to_string())
    );
    println!(
        "client_id: {}",
        session
            .effective_client_id()
            .unwrap_or_else(|| "<missing>".to_string())
    );
    println!(
        "app_version: {}",
        session
            .meta
            .app_version
            .as_deref()
            .unwrap_or("<missing>")
    );
    println!("app_locale: {}", session.meta.app_locale);
    println!(
        "x-datadome-clientid: {}",
        if session.meta.x_datadome_clientid.is_some() {
            "present"
        } else {
            "<missing>"
        }
    );
    println!(
        "refresh_cookies: {} bytes",
        session
            .refresh_cookies
            .as_deref()
            .map_or(0, str::len)
    );
    if let Some(jwt_cid) = session
        .oauth_token
        .as_deref()
        .and_then(extract_jwt_client_id)
    {
        println!("jwt client_id: {jwt_cid}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jwt(payload_json: &str) -> String {
        let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let p = URL_SAFE_NO_PAD.encode(payload_json);
        format!("{h}.{p}.signature")
    }

    #[test]
    fn extracts_client_id_from_jwt_snake_and_camel_case() {
        let t1 = fake_jwt(r#"{"client_id":"abcDEF123456_789","sub":"42"}"#);
        assert_eq!(extract_jwt_client_id(&t1).as_deref(), Some("abcDEF123456_789"));

        let t2 = fake_jwt(r#"{"clientId":"camelCaseClient999"}"#);
        assert_eq!(extract_jwt_client_id(&t2).as_deref(), Some("camelCaseClient999"));
    }

    #[test]
    fn rejects_malformed_jwt_tokens() {
        assert_eq!(extract_jwt_client_id("not-a-jwt"), None);
        assert_eq!(extract_jwt_client_id("a.b"), None);
        assert_eq!(extract_jwt_client_id("a.!!!.c"), None);
        assert_eq!(extract_jwt_client_id(&fake_jwt(r#"{"client_id":"short"}"#)), None);
        assert_eq!(extract_jwt_client_id(&fake_jwt(r#"{"sub":"1"}"#)), None);
    }
}
