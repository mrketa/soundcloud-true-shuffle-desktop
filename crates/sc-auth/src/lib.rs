pub mod helper;
pub mod refresh;

#[cfg(any(target_os = "linux", test))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const KEYRING_SERVICE: &str = "sc-desktop-player";
pub const KEY_OAUTH_TOKEN: &str = "oauth_token";
pub const KEY_DATADOME_COOKIE: &str = "datadome_cookie";
pub const KEY_SESSION_META: &str = "session_meta";
pub const KEY_REFRESH_COOKIES: &str = "refresh_cookies";
pub const MAX_SECRET_BLOB_BYTES: usize = 2000;
/// Safe UTF-16 byte ceiling below Windows `CRED_MAX_CREDENTIAL_BLOB_SIZE` (2560 bytes).
pub const MAX_SECRET_BLOB_UTF16_BYTES: usize = 2400;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("keyring error for '{key}': {message}")]
    Keyring { key: String, message: String },
    #[error("secret '{key}' exceeds safe Credential Manager limit ({len} > {max} bytes)")]
    SecretTooLarge {
        key: String,
        len: usize,
        max: usize,
    },
    #[error("invalid SoundCloud action URL: {0}")]
    InvalidActionUrl(String),
    #[error("login/action helper error: {0}")]
    Helper(String),
    #[error("DataDome challenge required during token refresh (HTTP {status})")]
    ChallengeRequired {
        status: u16,
        x_dd_b: Option<String>,
        challenge_url: Option<String>,
    },
    #[error("HTTP error during auth request: {0}")]
    Http(String),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

impl Default for SessionMeta {
    fn default() -> Self {
        Self {
            client_id: None,
            app_version: None,
            app_locale: default_locale(),
            user_agent: None,
            x_datadome_clientid: None,
            captured_at_unix: 0,
        }
    }
}

fn default_locale() -> String {
    "en".to_string()
}

#[derive(Debug, Default, Clone)]
pub struct AuthSession {
    pub oauth_token: Option<String>,
    pub datadome_cookie: Option<String>,
    pub refresh_cookies: Option<String>,
    pub meta: SessionMeta,
}

impl AuthSession {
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

    pub fn assembled_cookie_header(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(tok) = self.oauth_token.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(format!("oauth_token={}", tok.trim()));
        }
        if let Some(dd) = self
            .datadome_cookie
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            parts.push(format!("datadome={}", dd.trim()));
        }
        if let Some(extra) = self
            .refresh_cookies
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            for pair in extra.split(';') {
                let trimmed = pair.trim();
                if !trimmed.is_empty()
                    && !trimmed.starts_with("oauth_token=")
                    && !trimmed.starts_with("datadome=")
                {
                    parts.push(trimmed.to_string());
                }
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("; "))
        }
    }
}

pub trait CredentialStore: Send + Sync {
    fn load(&self) -> Result<AuthSession, AuthError>;
    fn save(&self, session: &AuthSession) -> Result<(), AuthError>;
    fn clear(&self) -> Result<(), AuthError>;
}

#[derive(Debug, Clone)]
pub struct KeyringCredentialStore {
    service: String,
}

impl Default for KeyringCredentialStore {
    fn default() -> Self {
        Self::new(KEYRING_SERVICE)
    }
}

impl KeyringCredentialStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn read_optional(&self, key: &str) -> Result<Option<String>, AuthError> {
        match keyring::Entry::new(&self.service, key) {
            Ok(entry) => match entry.get_password() {
                Ok(val) if !val.trim().is_empty() => Ok(Some(val)),
                Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
                #[cfg(target_os = "linux")]
                Err(ref err) if is_keyring_unavailable(err) => Ok(read_linux_fallback_key(&self.service, key)),
                Err(err) => Err(AuthError::Keyring {
                    key: key.to_string(),
                    message: err.to_string(),
                }),
            },
            #[cfg(target_os = "linux")]
            Err(ref err) if is_keyring_unavailable(err) => Ok(read_linux_fallback_key(&self.service, key)),
            Err(e) => Err(AuthError::Keyring {
                key: key.to_string(),
                message: e.to_string(),
            }),
        }
    }

    fn write_optional(&self, key: &str, value: Option<&str>) -> Result<(), AuthError> {
        let _ = self.write_optional_inner(key, value, true)?;
        Ok(())
    }

    /// Writes a single key to keyring. Returns `Ok(true)` if written/deleted in keyring,
    /// or `Ok(false)` on Linux when the keyring is unavailable and fallback was requested instead
    /// of being handled inline (`handle_fallback_inline = false`).
    fn write_optional_inner(
        &self,
        key: &str,
        value: Option<&str>,
        handle_fallback_inline: bool,
    ) -> Result<bool, AuthError> {
        let cleaned = value.filter(|v| !v.trim().is_empty());
        if let Some(val) = cleaned {
            validate_blob_size(key, val)?;
        }
        let kr_err = match keyring::Entry::new(&self.service, key) {
            Ok(entry) => match cleaned {
                Some(val) => match entry.set_password(val) {
                    Ok(()) => return Ok(true),
                    Err(err) => err,
                },
                None => match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {
                        #[cfg(target_os = "linux")]
                        if linux_session_fallback_path(&self.service)
                            .is_some_and(|p| p.exists())
                        {
                            let _ = write_linux_fallback_key(&self.service, key, None);
                        }
                        return Ok(true);
                    }
                    Err(err) => err,
                },
            },
            Err(err) => err,
        };

        #[cfg(target_os = "linux")]
        if is_keyring_unavailable(&kr_err) {
            if handle_fallback_inline {
                write_linux_fallback_key(&self.service, key, cleaned)?;
                return Ok(true);
            }
            return Ok(false);
        }

        #[cfg(not(target_os = "linux"))]
        let _ = handle_fallback_inline;

        Err(AuthError::Keyring {
            key: key.to_string(),
            message: kr_err.to_string(),
        })
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn load(&self) -> Result<AuthSession, AuthError> {
        let oauth_token = self.read_optional(KEY_OAUTH_TOKEN)?;
        let datadome_cookie = self.read_optional(KEY_DATADOME_COOKIE)?;
        let refresh_cookies = self.read_optional(KEY_REFRESH_COOKIES)?;
        let meta = match self.read_optional(KEY_SESSION_META)? {
            Some(json) => serde_json::from_str::<SessionMeta>(&json).unwrap_or_default(),
            None => SessionMeta::default(),
        };
        Ok(AuthSession {
            oauth_token,
            datadome_cookie,
            refresh_cookies,
            meta,
        })
    }

    fn save(&self, session: &AuthSession) -> Result<(), AuthError> {
        let meta_json = serde_json::to_string(&session.meta)?;
        // Pre-validate all 4 blobs before writing any key so Credential Manager writes cannot tear.
        if let Some(val) = session.oauth_token.as_deref().filter(|v| !v.trim().is_empty()) {
            validate_blob_size(KEY_OAUTH_TOKEN, val)?;
        }
        if let Some(val) = session
            .datadome_cookie
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            validate_blob_size(KEY_DATADOME_COOKIE, val)?;
        }
        validate_blob_size(KEY_SESSION_META, &meta_json)?;
        if let Some(val) = session
            .refresh_cookies
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            validate_blob_size(KEY_REFRESH_COOKIES, val)?;
        }
        let entries: [(&str, Option<&str>); 4] = [
            (KEY_OAUTH_TOKEN, session.oauth_token.as_deref()),
            (KEY_DATADOME_COOKIE, session.datadome_cookie.as_deref()),
            (KEY_SESSION_META, Some(&meta_json)),
            (KEY_REFRESH_COOKIES, session.refresh_cookies.as_deref()),
        ];
        #[cfg(target_os = "linux")]
        let mut need_fallback = false;
        for (key, value) in entries {
            let handled = self.write_optional_inner(key, value, false)?;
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
            write_linux_fallback_entries(&self.service, &entries)?;
        }
        Ok(())
    }

    fn clear(&self) -> Result<(), AuthError> {
        let mut first_err: Option<AuthError> = None;
        for key in [
            KEY_OAUTH_TOKEN,
            KEY_DATADOME_COOKIE,
            KEY_SESSION_META,
            KEY_REFRESH_COOKIES,
        ] {
            if let Err(err) = self.write_optional(key, None)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemoryCredentialStore {
    inner: Arc<Mutex<AuthSession>>,
}

impl MemoryCredentialStore {
    pub fn with_session(session: AuthSession) -> Self {
        Self {
            inner: Arc::new(Mutex::new(session)),
        }
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self) -> Result<AuthSession, AuthError> {
        let guard = self.inner.lock().map_err(|_| AuthError::Keyring {
            key: "memory".to_string(),
            message: "mutex poisoned".to_string(),
        })?;
        Ok(guard.clone())
    }

    fn save(&self, session: &AuthSession) -> Result<(), AuthError> {
        if let Some(tok) = session.oauth_token.as_deref().filter(|v| !v.trim().is_empty()) {
            validate_blob_size(KEY_OAUTH_TOKEN, tok)?;
        }
        if let Some(dd) = session
            .datadome_cookie
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            validate_blob_size(KEY_DATADOME_COOKIE, dd)?;
        }
        if let Some(rc) = session
            .refresh_cookies
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            validate_blob_size(KEY_REFRESH_COOKIES, rc)?;
        }
        let meta_json = serde_json::to_string(&session.meta)?;
        validate_blob_size(KEY_SESSION_META, &meta_json)?;

        let mut guard = self.inner.lock().map_err(|_| AuthError::Keyring {
            key: "memory".to_string(),
            message: "mutex poisoned".to_string(),
        })?;
        *guard = session.clone();
        Ok(())
    }

    fn clear(&self) -> Result<(), AuthError> {
        let mut guard = self.inner.lock().map_err(|_| AuthError::Keyring {
            key: "memory".to_string(),
            message: "mutex poisoned".to_string(),
        })?;
        *guard = AuthSession::default();
        Ok(())
    }
}

pub fn validate_blob_size(key: &str, value: &str) -> Result<(), AuthError> {
    let utf16_bytes = value.encode_utf16().count() * 2;
    if utf16_bytes > MAX_SECRET_BLOB_UTF16_BYTES {
        return Err(AuthError::SecretTooLarge {
            key: key.to_string(),
            len: utf16_bytes,
            max: MAX_SECRET_BLOB_UTF16_BYTES,
        });
    }
    Ok(())
}

pub fn is_valid_client_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_refresh_cookie_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "oauth_refresh_token"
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

pub fn parse_set_cookie_pairs(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for value in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
            continue;
        }
        let mut segments = raw.split(';');
        let first = segments.next().unwrap_or("").trim();
        let Some((name, val)) = first.split_once('=') else {
            continue;
        };
        let clean_name = name.trim();
        if clean_name.is_empty()
            || clean_name
                .bytes()
                .any(|b| b <= 0x20 || b == 0x7f || b == b';')
        {
            continue;
        }
        let mut clean_val = val.trim();
        if clean_val.len() >= 2 && clean_val.starts_with('"') && clean_val.ends_with('"') {
            clean_val = clean_val[1..clean_val.len() - 1].trim();
        }
        let mut deleted = clean_val.is_empty();
        for attr in segments {
            if let Some((k, v)) = attr.trim().split_once('=')
                && k.trim().eq_ignore_ascii_case("max-age")
                && let Ok(secs) = v.trim().parse::<i64>()
                && secs <= 0
            {
                deleted = true;
            }
        }
        if deleted {
            out.push((clean_name.to_string(), String::new()));
        } else {
            out.push((clean_name.to_string(), clean_val.to_string()));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn is_keyring_unavailable(err: &keyring::Error) -> bool {
    matches!(
        err,
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)
    )
}

#[cfg(any(target_os = "linux", test))]
fn linux_session_fallback_path(service: &str) -> Option<std::path::PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(
            std::path::PathBuf::from(xdg)
                .join(service)
                .join("session.json"),
        );
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| {
            std::path::PathBuf::from(h)
                .join(".local")
                .join("share")
                .join(service)
                .join("session.json")
        })
}

#[cfg(any(target_os = "linux", test))]
fn read_fallback_map_from_path(
    path: &std::path::Path,
) -> std::collections::BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

#[cfg(any(target_os = "linux", test))]
static FALLBACK_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(any(target_os = "linux", test))]
static FALLBACK_FILE_MUTEX: Mutex<()> = Mutex::new(());

#[cfg(any(target_os = "linux", test))]
fn unique_fallback_temp_path(path: &std::path::Path) -> std::path::PathBuf {
    let seq = FALLBACK_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("session.json.{}.{seq}.tmp", std::process::id()))
}

#[cfg(target_os = "linux")]
struct FallbackFileLock(std::fs::File);

#[cfg(target_os = "linux")]
impl FallbackFileLock {
    fn lock_exclusive(path: &std::path::Path, key_for_err: &str) -> Result<Self, AuthError> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::os::unix::io::AsRawFd;

        const LOCK_EX: std::ffi::c_int = 2;
        unsafe extern "C" {
            fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
        }

        let parent = path.parent().ok_or_else(|| AuthError::Keyring {
            key: key_for_err.to_string(),
            message: "session fallback path has no parent directory".to_string(),
        })?;
        std::fs::create_dir_all(parent).map_err(|e| AuthError::Keyring {
            key: key_for_err.to_string(),
            message: format!("failed to create session fallback dir: {e}"),
        })?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        let lock_path = path.with_file_name("session.json.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| AuthError::Keyring {
                key: key_for_err.to_string(),
                message: format!("failed to open session fallback lock file: {e}"),
            })?;
        loop {
            if unsafe { flock(file.as_raw_fd(), LOCK_EX) } == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(AuthError::Keyring {
                key: key_for_err.to_string(),
                message: format!("failed to lock session fallback file: {err}"),
            });
        }
        Ok(Self(file))
    }
}

#[cfg(target_os = "linux")]
impl Drop for FallbackFileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        const LOCK_UN: std::ffi::c_int = 8;
        unsafe extern "C" {
            fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
        }
        unsafe {
            let _ = flock(self.0.as_raw_fd(), LOCK_UN);
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn write_fallback_map_to_path(
    path: &std::path::Path,
    map: &std::collections::BTreeMap<String, String>,
    key_for_err: &str,
) -> Result<(), AuthError> {
    use std::io::Write;

    let parent = path.parent().ok_or_else(|| AuthError::Keyring {
        key: key_for_err.to_string(),
        message: "session fallback path has no parent directory".to_string(),
    })?;
    std::fs::create_dir_all(parent).map_err(|e| AuthError::Keyring {
        key: key_for_err.to_string(),
        message: format!("failed to create session fallback dir: {e}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let json = serde_json::to_vec_pretty(map)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let (tmp, mut file) = {
        let mut created = None;
        let mut last_err = None;
        for _ in 0..16 {
            let candidate = unique_fallback_temp_path(path);
            match opts.open(&candidate) {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_err = Some(e);
                    continue;
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        created.ok_or_else(|| AuthError::Keyring {
            key: key_for_err.to_string(),
            message: format!(
                "failed to open temp session fallback file: {}",
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "exhausted unique temp names".to_string())
            ),
        })?
    };
    if let Err(e) = file.write_all(&json) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(AuthError::Keyring {
            key: key_for_err.to_string(),
            message: format!("failed to write temp session fallback file: {e}"),
        });
    }
    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(AuthError::Keyring {
            key: key_for_err.to_string(),
            message: format!("failed to sync temp session fallback file: {e}"),
        });
    }
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AuthError::Keyring {
            key: key_for_err.to_string(),
            message: format!("failed to commit session fallback file: {e}"),
        });
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn apply_fallback_entries_to_path(
    path: &std::path::Path,
    entries: &[(&str, Option<&str>)],
    key_for_err: &str,
) -> Result<(), AuthError> {
    let _guard = FALLBACK_FILE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(target_os = "linux")]
    let _file_lock = FallbackFileLock::lock_exclusive(path, key_for_err)?;
    let mut map = read_fallback_map_from_path(path);
    for &(key, value) in entries {
        match value.filter(|v| !v.trim().is_empty()) {
            Some(v) => {
                map.insert(key.to_string(), v.to_string());
            }
            None => {
                map.remove(key);
            }
        }
    }
    write_fallback_map_to_path(path, &map, key_for_err)
}

#[cfg(target_os = "linux")]
fn read_linux_fallback_key(service: &str, key: &str) -> Option<String> {
    let _guard = FALLBACK_FILE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let path = linux_session_fallback_path(service)?;
    read_fallback_map_from_path(&path)
        .get(key)
        .filter(|v| !v.trim().is_empty())
        .cloned()
}

#[cfg(target_os = "linux")]
fn write_linux_fallback_key(service: &str, key: &str, value: Option<&str>) -> Result<(), AuthError> {
    write_linux_fallback_entries(service, &[(key, value)])
}

#[cfg(target_os = "linux")]
fn write_linux_fallback_entries(
    service: &str,
    entries: &[(&str, Option<&str>)],
) -> Result<(), AuthError> {
    let key_for_err = entries.first().map(|(k, _)| *k).unwrap_or("session");
    let path = linux_session_fallback_path(service).ok_or_else(|| AuthError::Keyring {
        key: key_for_err.to_string(),
        message: "neither XDG_DATA_HOME nor HOME is set for session fallback".to_string(),
    })?;
    apply_fallback_entries_to_path(&path, entries, key_for_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};

    fn fake_jwt(payload: &str) -> String {
        let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
        let p = URL_SAFE_NO_PAD.encode(payload);
        format!("{h}.{p}.sig")
    }

    #[test]
    fn memory_store_roundtrip_and_size_cap() {
        let store = MemoryCredentialStore::default();
        let session = AuthSession {
            oauth_token: Some("tok_123456".to_string()),
            datadome_cookie: Some("dd_abc".to_string()),
            refresh_cookies: Some("oauth_refresh_token=r1; sc_session=s1".to_string()),
            meta: SessionMeta {
                client_id: Some("testClientId_0123456789abcdef".to_string()),
                app_version: Some("1797597402".to_string()),
                app_locale: "en".to_string(),
                user_agent: None,
                x_datadome_clientid: Some("ddcid".to_string()),
                captured_at_unix: 100,
            },
        };
        store.save(&session).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.oauth_token.as_deref(), Some("tok_123456"));
        assert_eq!(loaded.effective_client_id().as_deref(), Some("testClientId_0123456789abcdef"));

        let huge = AuthSession {
            refresh_cookies: Some("a".repeat(MAX_SECRET_BLOB_BYTES + 1)),
            ..session
        };
        assert!(matches!(
            store.save(&huge),
            Err(AuthError::SecretTooLarge { .. })
        ));

        store.clear().unwrap();
        assert!(!store.load().unwrap().is_logged_in());
    }

    #[test]
    fn extracts_jwt_client_id_and_rejects_malformed() {
        let t1 = fake_jwt(r#"{"client_id":"testClientId_0123456789abcdef"}"#);
        assert_eq!(
            extract_jwt_client_id(&t1).as_deref(),
            Some("testClientId_0123456789abcdef")
        );
        let t2 = fake_jwt(r#"{"clientId":"camelCaseClient999"}"#);
        assert_eq!(extract_jwt_client_id(&t2).as_deref(), Some("camelCaseClient999"));
        assert_eq!(extract_jwt_client_id("bad.token"), None);
    }

    #[test]
    fn parses_set_cookie_headers() {
        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("oauth_token=\"new_tok_1\"; Path=/; Secure; HttpOnly"),
        );
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("oauth_refresh_token=ref_2; Domain=.soundcloud.com; Secure"),
        );
        let pairs = parse_set_cookie_pairs(&headers);
        assert_eq!(
            pairs,
            vec![
                ("oauth_token".to_string(), "new_tok_1".to_string()),
                ("oauth_refresh_token".to_string(), "ref_2".to_string()),
            ]
        );

        let mut del_headers = HeaderMap::new();
        del_headers.append(
            SET_COOKIE,
            HeaderValue::from_static("oauth_refresh_token=old; Max-Age=0; Path=/"),
        );
        del_headers.append(
            SET_COOKIE,
            HeaderValue::from_static("sc_session=; Path=/"),
        );
        del_headers.append(
            SET_COOKIE,
            HeaderValue::from_bytes(b"bad_cookie=abc\tdef; Path=/").unwrap(),
        );
        assert!(HeaderValue::from_bytes(b"bad_cookie=abc\r\nInjected: 1").is_err());
        assert_eq!(
            parse_set_cookie_pairs(&del_headers),
            vec![
                ("oauth_refresh_token".to_string(), String::new()),
                ("sc_session".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn blob_size_checks_utf16_bytes() {
        assert!(validate_blob_size("k", &"a".repeat(1200)).is_ok());
        assert!(matches!(
            validate_blob_size("k", &"a".repeat(1201)),
            Err(AuthError::SecretTooLarge { max: MAX_SECRET_BLOB_UTF16_BYTES, .. })
        ));
        assert!(matches!(
            validate_blob_size("k", &"😀".repeat(601)),
            Err(AuthError::SecretTooLarge { .. })
        ));
    }

    #[test]
    fn linux_session_fallback_json_roundtrip_and_removal() {
        let dir = std::env::temp_dir().join(format!(
            "sc-auth-fallback-test-{}",
            std::process::id()
        ));
        let path = dir.join("session.json");
        let mut map = std::collections::BTreeMap::new();
        map.insert(KEY_OAUTH_TOKEN.to_string(), "tok_abc".to_string());
        map.insert(KEY_DATADOME_COOKIE.to_string(), "dd_xyz".to_string());
        write_fallback_map_to_path(&path, &map, KEY_OAUTH_TOKEN).unwrap();

        let loaded = read_fallback_map_from_path(&path);
        assert_eq!(loaded.get(KEY_OAUTH_TOKEN).map(String::as_str), Some("tok_abc"));
        assert_eq!(loaded.get(KEY_DATADOME_COOKIE).map(String::as_str), Some("dd_xyz"));

        let mut cleared = loaded;
        cleared.remove(KEY_OAUTH_TOKEN);
        write_fallback_map_to_path(&path, &cleared, KEY_OAUTH_TOKEN).unwrap();
        let reloaded = read_fallback_map_from_path(&path);
        assert!(reloaded.get(KEY_OAUTH_TOKEN).is_none());
        assert_eq!(reloaded.get(KEY_DATADOME_COOKIE).map(String::as_str), Some("dd_xyz"));
        assert!(linux_session_fallback_path(KEYRING_SERVICE).is_some() || (std::env::var_os("XDG_DATA_HOME").is_none() && std::env::var_os("HOME").is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_temp_paths_are_unique_and_concurrent_atomic_saves_preserve_all_keys() {
        let dir = std::env::temp_dir().join(format!(
            "sc-auth-fallback-concurrent-{}",
            std::process::id()
        ));
        let path = dir.join("session.json");
        let t1 = unique_fallback_temp_path(&path);
        let t2 = unique_fallback_temp_path(&path);
        assert_ne!(t1, t2);
        assert!(
            t1.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with(&format!("session.json.{}.", std::process::id())) && s.ends_with(".tmp"))
        );

        let handles: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let k = format!("key_{i}");
                    let v = format!("val_{i}");
                    apply_fallback_entries_to_path(&path, &[(k.as_str(), Some(v.as_str()))], &k)
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let loaded = read_fallback_map_from_path(&path);
        assert_eq!(loaded.len(), 8);
        for i in 0..8 {
            assert_eq!(
                loaded.get(&format!("key_{i}")).map(String::as_str),
                Some(format!("val_{i}").as_str())
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_atomic_commit_applies_multiple_entries_including_deletes() {
        let dir = std::env::temp_dir().join(format!(
            "sc-auth-fallback-atomic-{}",
            std::process::id()
        ));
        let path = dir.join("session.json");
        apply_fallback_entries_to_path(
            &path,
            &[
                (KEY_OAUTH_TOKEN, Some("tok1")),
                (KEY_DATADOME_COOKIE, Some("dd1")),
                (KEY_REFRESH_COOKIES, Some("rc1")),
                (KEY_SESSION_META, Some("{}")),
            ],
            KEY_OAUTH_TOKEN,
        )
        .unwrap();
        apply_fallback_entries_to_path(
            &path,
            &[
                (KEY_OAUTH_TOKEN, Some("tok2")),
                (KEY_DATADOME_COOKIE, None),
                (KEY_REFRESH_COOKIES, None),
                (KEY_SESSION_META, Some(r#"{"app_locale":"en"}"#)),
            ],
            KEY_OAUTH_TOKEN,
        )
        .unwrap();
        let loaded = read_fallback_map_from_path(&path);
        assert_eq!(loaded.get(KEY_OAUTH_TOKEN).map(String::as_str), Some("tok2"));
        assert!(loaded.get(KEY_DATADOME_COOKIE).is_none());
        assert!(loaded.get(KEY_REFRESH_COOKIES).is_none());
        assert_eq!(
            loaded.get(KEY_SESSION_META).map(String::as_str),
            Some(r#"{"app_locale":"en"}"#)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
