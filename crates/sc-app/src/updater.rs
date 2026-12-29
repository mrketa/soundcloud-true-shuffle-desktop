use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/mrketa/soundcloud-true-shuffle-desktop/releases/latest";
pub const RELEASES_PAGE_URL: &str =
    "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases";
const ALLOWED_REPO_PATH_PREFIX: &str = "/mrketa/soundcloud-true-shuffle-desktop/";
const ALLOWED_DOWNLOAD_PATH_PREFIX: &str =
    "/mrketa/soundcloud-true-shuffle-desktop/releases/download/";
const ALLOWED_REDIRECT_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];
const MAX_REDIRECT_HOPS: usize = 5;
pub const UPDATE_CHECK_INTERVAL_SECS: u64 = 86_400;

pub const UPDATE_PROGRESS_UNKNOWN: u8 = 254;
pub const UPDATE_PROGRESS_VERIFYING: u8 = 255;

const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;
static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInstaller,
    WindowsPortable,
    MacosDmg,
    LinuxAppImage,
    LinuxDeb,
    LinuxTarGz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub body_preview: String,
    pub published_at: Option<String>,
    pub install_kind: Option<InstallKind>,
    pub install_asset: Option<ReleaseAsset>,
    pub checksums_asset: Option<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub tag_name: String,
    pub install_kind: InstallKind,
    pub file_path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    ExitNow,
    #[allow(dead_code)]
    OpenedExternal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current: String },
    UpdateAvailable(ReleaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_string())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => {
            let mut ia = pa.split('.');
            let mut ib = pb.split('.');
            loop {
                match (ia.next(), ib.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(xa), Some(xb)) => {
                        if xa == xb {
                            continue;
                        }
                        let ord = match (xa.parse::<u64>(), xb.parse::<u64>()) {
                            (Ok(na), Ok(nb)) => na.cmp(&nb),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => xa.cmp(xb),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(c), Some(l)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    match (l.major, l.minor, l.patch).cmp(&(c.major, c.minor, c.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            compare_prerelease(l.prerelease.as_deref(), c.prerelease.as_deref())
                == std::cmp::Ordering::Greater
        }
    }
}

fn is_allowed_updater_redirect_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (url.port().is_none() || url.port() == Some(443))
        && url.host_str().is_some_and(|h| {
            ALLOWED_REDIRECT_HOSTS
                .iter()
                .any(|allowed| h.eq_ignore_ascii_case(allowed))
        })
}

fn build_updater_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .https_only(true)
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECT_HOPS {
                return attempt.error("too many redirects while contacting update server");
            }
            if !is_allowed_updater_redirect_url(attempt.url()) {
                let host = attempt.url().host_str().unwrap_or("<none>").to_string();
                return attempt.error(format!(
                    "blocked update redirect to untrusted URL host: {host}"
                ));
            }
            attempt.follow()
        }))
        .build()
        .map_err(|e| format!("failed to build updater HTTP client: {e}"))
}

fn has_traversal_encoding(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("..") || lower.contains("%2e%2e") || lower.contains("%5c")
}

fn is_valid_repo_url(raw: &str) -> bool {
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        || has_traversal_encoding(raw)
    {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (url.port().is_none() || url.port() == Some(443))
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
        && url.path().starts_with(ALLOWED_REPO_PATH_PREFIX)
}

fn is_valid_download_url(raw: &str) -> bool {
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        || has_traversal_encoding(raw)
    {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && (url.port().is_none() || url.port() == Some(443))
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
        && url.path().starts_with(ALLOWED_DOWNLOAD_PATH_PREFIX)
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_safe_asset_filename(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.starts_with('-')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains(':')
    {
        return false;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return false;
    }
    if is_windows_reserved_device_name(name) {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None))
}

fn updates_root_dir() -> PathBuf {
    sc_storage::default_data_dir().join("updates")
}

#[cfg(target_os = "linux")]
fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

fn verify_private_dir(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("failed to inspect update directory: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("refusing symlink or non-directory update staging path".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != current_euid() {
            return Err("refusing update staging directory owned by another user".to_string());
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("failed to harden update staging directory mode: {e}"))?;
        }
    }
    Ok(())
}

fn create_private_stage_dir(root: &Path) -> Result<PathBuf, String> {
    if !root.exists() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(root)
            .map_err(|e| format!("failed to create updates root directory: {e}"))?;
    }
    verify_private_dir(root)?;

    let pid = std::process::id();
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage_dir = root.join(format!("stage-{pid}-{seq}-{nanos}"));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&stage_dir)
        .map_err(|e| format!("failed to create unique update staging directory: {e}"))?;
    verify_private_dir(&stage_dir)?;
    Ok(stage_dir)
}

pub fn select_platform_asset(
    assets: &[ReleaseAsset],
    os: &str,
    arch: &str,
    portable: bool,
    in_appimage: bool,
    prefer_deb: bool,
) -> Option<(InstallKind, ReleaseAsset)> {
    let find_suffix = |suffix: &str| {
        assets
            .iter()
            .find(|a| a.name.ends_with(suffix))
            .cloned()
    };

    match os {
        "windows" => {
            if portable {
                if let Some(a) = find_suffix("-win64-portable.zip")
                    .or_else(|| find_suffix("-win64.zip"))
                {
                    return Some((InstallKind::WindowsPortable, a));
                }
                None
            } else {
                find_suffix("-win64-setup.exe").map(|a| (InstallKind::WindowsInstaller, a))
            }
        }
        "macos" => {
            let suffix = if arch == "aarch64" { "arm64" } else { "x86_64" };
            find_suffix(&format!("-macos-{suffix}.dmg")).map(|a| (InstallKind::MacosDmg, a))
        }
        "linux" => {
            let suffix = if arch == "aarch64" { "arm64" } else { "x86_64" };
            let appimage = || {
                find_suffix(&format!("-linux-{suffix}.AppImage"))
                    .map(|a| (InstallKind::LinuxAppImage, a))
            };
            let deb = || {
                find_suffix(&format!("-linux-{suffix}.deb")).map(|a| (InstallKind::LinuxDeb, a))
            };
            let tar = || {
                find_suffix(&format!("-linux-{suffix}.tar.gz"))
                    .map(|a| (InstallKind::LinuxTarGz, a))
            };
            if in_appimage {
                appimage().or_else(tar).or_else(deb)
            } else if prefer_deb {
                deb().or_else(appimage).or_else(tar)
            } else {
                tar().or_else(appimage).or_else(deb)
            }
        }
        _ => None,
    }
}

pub fn parse_sha256sums(contents: &str, target_filename: &str) -> Option<String> {
    let contents = contents.strip_prefix('\u{FEFF}').unwrap_or(contents);
    let target = target_filename
        .trim()
        .strip_prefix("./")
        .unwrap_or(target_filename.trim());
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(hash) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(rest) = parts.next().map(str::trim) else {
            continue;
        };
        let raw_name = rest.strip_prefix('*').unwrap_or(rest).trim();
        let name = raw_name.strip_prefix("./").unwrap_or(raw_name);
        if name == target
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn parse_release_assets(val: &Value) -> Vec<ReleaseAsset> {
    let Some(arr) = val.get("assets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(name) = item.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(url) = item
            .get("browser_download_url")
            .and_then(Value::as_str)
            .map(str::trim)
        else {
            continue;
        };
        if !is_safe_asset_filename(name) || !is_valid_download_url(url) {
            continue;
        }
        let size = item.get("size").and_then(Value::as_u64).unwrap_or(0);
        out.push(ReleaseAsset {
            name: name.to_string(),
            download_url: url.to_string(),
            size,
        });
    }
    out
}

fn is_deb_install_path(exe: &Path) -> bool {
    exe.starts_with("/usr/lib/soundcloud-true-shuffle-desktop") || exe.starts_with("/usr/bin")
}

pub fn parse_github_release_json(
    body: &str,
    current_version: &str,
) -> Result<UpdateCheckOutcome, String> {
    let portable = sc_storage::is_portable_mode();
    let in_appimage = std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty());
    let prefer_deb = cfg!(target_os = "linux")
        && std::env::current_exe()
            .ok()
            .is_some_and(|exe| is_deb_install_path(&exe));
    parse_github_release_json_for(
        body,
        current_version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        portable,
        in_appimage,
        prefer_deb,
    )
}

pub(crate) fn parse_github_release_json_for(
    body: &str,
    current_version: &str,
    os: &str,
    arch: &str,
    portable: bool,
    in_appimage: bool,
    prefer_deb: bool,
) -> Result<UpdateCheckOutcome, String> {
    let val: Value = serde_json::from_str(body).map_err(|e| format!("invalid release JSON: {e}"))?;
    let tag_name = val
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing tag_name in release payload".to_string())?
        .to_string();

    if !is_newer_version(current_version, &tag_name) {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
        });
    }

    let html_url = val
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|u| is_valid_repo_url(u))
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();

    let raw_notes = val
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let body_preview = if raw_notes.chars().count() > 280 {
        let mut s: String = raw_notes.chars().take(277).collect();
        s.push_str("...");
        s
    } else {
        raw_notes.to_string()
    };

    let published_at = val
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::to_string);

    let assets = parse_release_assets(&val);
    let checksums_asset = assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .cloned();
    let (install_kind, install_asset) = match select_platform_asset(
        &assets,
        os,
        arch,
        portable,
        in_appimage,
        prefer_deb,
    ) {
        Some((k, a)) => (Some(k), Some(a)),
        None => (None, None),
    };

    Ok(UpdateCheckOutcome::UpdateAvailable(ReleaseInfo {
        tag_name,
        html_url,
        body_preview,
        published_at,
        install_kind,
        install_asset,
        checksums_asset,
    }))
}

pub async fn check_latest_release(_http: &reqwest::Client) -> Result<UpdateCheckOutcome, String> {
    let api_url = reqwest::Url::parse(RELEASES_API_URL)
        .map_err(|e| format!("invalid release API URL: {e}"))?;
    if !is_allowed_updater_redirect_url(&api_url) {
        return Err("untrusted release API URL".to_string());
    }
    let http = build_updater_http_client(Duration::from_secs(30))?;
    let resp = http
        .get(api_url)
        .header(
            reqwest::header::USER_AGENT,
            format!("SoundCloudTrueShuffleDesktop/{APP_VERSION}"),
        )
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: APP_VERSION.to_string(),
        });
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("failed to read response: {e}"))?;
    parse_github_release_json(&body, APP_VERSION)
}

pub async fn download_and_verify_update(
    _http: reqwest::Client,
    info: ReleaseInfo,
    progress: Arc<AtomicU8>,
) -> Result<StagedUpdate, String> {
    let install_kind = info
        .install_kind
        .ok_or_else(|| "no supported release asset for this platform".to_string())?;
    let asset = info
        .install_asset
        .ok_or_else(|| "no install asset found in release".to_string())?;
    let checksums = info
        .checksums_asset
        .ok_or_else(|| "SHA256SUMS.txt missing from release".to_string())?;

    if !is_safe_asset_filename(&asset.name) {
        return Err("invalid release asset filename".to_string());
    }
    if !is_valid_download_url(&asset.download_url) || !is_valid_download_url(&checksums.download_url)
    {
        return Err("untrusted release download URL".to_string());
    }

    let http = build_updater_http_client(Duration::from_secs(120))?;
    progress.store(0, Ordering::Relaxed);

    // 1) Fetch SHA256SUMS.txt first so missing checksums fail fast before downloading ~35 MB.
    let mut sum_resp = http
        .get(&checksums.download_url)
        .header(
            reqwest::header::USER_AGENT,
            format!("SoundCloudTrueShuffleDesktop/{APP_VERSION}"),
        )
        .send()
        .await
        .map_err(|e| format!("failed to fetch SHA256SUMS.txt: {e}"))?;
    if !sum_resp.status().is_success() {
        return Err(format!(
            "SHA256SUMS.txt returned HTTP {}",
            sum_resp.status()
        ));
    }
    let mut sum_bytes = Vec::new();
    while let Some(chunk) = sum_resp
        .chunk()
        .await
        .map_err(|e| format!("failed reading SHA256SUMS.txt: {e}"))?
    {
        if sum_bytes.len().saturating_add(chunk.len()) > MAX_CHECKSUMS_BYTES {
            return Err("SHA256SUMS.txt exceeded 64 KB limit".to_string());
        }
        sum_bytes.extend_from_slice(&chunk);
    }
    let sum_text = String::from_utf8_lossy(&sum_bytes);
    let expected_sha256 = parse_sha256sums(&sum_text, &asset.name)
        .ok_or_else(|| format!("checksum entry for '{}' not found in SHA256SUMS.txt", asset.name))?;

    // 2) Create a unique private staging directory under the app data directory.
    let stage_dir = create_private_stage_dir(&updates_root_dir())?;
    let dest_path = stage_dir.join(&asset.name);

    // 3) Stream asset download while computing SHA-256 incrementally.
    let mut resp = match http
        .get(&asset.download_url)
        .header(
            reqwest::header::USER_AGENT,
            format!("SoundCloudTrueShuffleDesktop/{APP_VERSION}"),
        )
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("failed to download update: {e}"));
        }
    };
    if !resp.status().is_success() {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(format!("update download returned HTTP {}", resp.status()));
    }

    let total_size = resp
        .content_length()
        .filter(|&n| n > 0)
        .or((asset.size > 0).then_some(asset.size));

    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let std_file = match open_opts.open(&dest_path) {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("failed to create staged update file: {e}"));
        }
    };
    let mut file = tokio::fs::File::from_std(std_file);
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;

    let stream_res: Result<(), String> = async {
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("download interrupted: {e}"))?
        {
            written = written.saturating_add(chunk.len() as u64);
            if written > MAX_UPDATE_BYTES {
                return Err("update package exceeded 256 MB safety limit".to_string());
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("failed writing update file: {e}"))?;
            hasher.update(&chunk);
            if let Some(total) = total_size {
                let pct = ((written.saturating_mul(100)) / total).min(100) as u8;
                progress.store(pct, Ordering::Relaxed);
            } else {
                progress.store(UPDATE_PROGRESS_UNKNOWN, Ordering::Relaxed);
            }
        }
        file.flush()
            .await
            .map_err(|e| format!("failed flushing update file: {e}"))?;
        Ok(())
    }
    .await;

    drop(file);
    if let Err(err) = stream_res {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(err);
    }

    // 4) Verify SHA-256 digest before accepting the staged file.
    progress.store(UPDATE_PROGRESS_VERIFYING, Ordering::Relaxed);
    let actual_sha256 = hex::encode(hasher.finalize());
    if actual_sha256 != expected_sha256 {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(format!(
            "SHA-256 mismatch (expected {}..., got {}...)",
            &expected_sha256[..12],
            &actual_sha256[..12]
        ));
    }

    Ok(StagedUpdate {
        tag_name: info.tag_name,
        install_kind,
        file_path: dest_path,
        sha256: actual_sha256,
    })
}

fn verify_staged_sha256(staged: &StagedUpdate) -> Result<(), String> {
    if staged.sha256.len() != 64 || !staged.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid expected SHA-256 digest on staged update".to_string());
    }
    let meta = std::fs::symlink_metadata(&staged.file_path)
        .map_err(|_| "staged update file no longer exists".to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("refusing symlink or non-file staged update".to_string());
    }
    if meta.len() > MAX_UPDATE_BYTES {
        return Err("staged update exceeds 256 MB safety limit".to_string());
    }
    if let Some(parent) = staged.file_path.parent() {
        verify_private_dir(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != current_euid() {
            return Err("refusing staged update owned by another user".to_string());
        }
    }

    let mut file = std::fs::File::open(&staged.file_path)
        .map_err(|e| format!("failed to open staged update for verification: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("failed reading staged update for verification: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_UPDATE_BYTES {
            let _ = std::fs::remove_file(&staged.file_path);
            return Err("staged update exceeded 256 MB safety limit".to_string());
        }
        hasher.update(&buf[..n]);
    }
    let actual_sha256 = hex::encode(hasher.finalize());
    if actual_sha256 != staged.sha256 {
        let _ = std::fs::remove_file(&staged.file_path);
        return Err(format!(
            "pre-apply SHA-256 mismatch (expected {}..., got {}...)",
            &staged.sha256[..12],
            &actual_sha256[..12]
        ));
    }
    Ok(())
}

pub fn apply_staged_update(staged: &StagedUpdate) -> Result<ApplyOutcome, String> {
    verify_staged_sha256(staged)?;
    apply_staged_update_platform(staged)
}

#[cfg(target_os = "windows")]
fn resolve_powershell_exe() -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let exe = root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!("PowerShell executable not found at {}", exe.display()))
    }
}

#[cfg(target_os = "windows")]
fn apply_staged_update_platform(staged: &StagedUpdate) -> Result<ApplyOutcome, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let stage_dir = staged
        .file_path
        .parent()
        .ok_or_else(|| "staged update has no parent directory".to_string())?;
    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to resolve current exe: {e}"))?;
    let install_dir = current_exe
        .parent()
        .ok_or_else(|| "current exe has no parent directory".to_string())?;
    let pid = std::process::id().to_string();

    let (script_name, script_body) = match staged.install_kind {
        InstallKind::WindowsInstaller => (
            "apply-installer.ps1",
            r#"
$ErrorActionPreference = 'Stop'
$pidToWait = [int]$env:SC_UPDATER_PID
$exited = $false
for ($i = 0; $i -lt 180; $i++) {
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {
        $exited = $true
        break
    }
    Start-Sleep -Milliseconds 250
}
if (-not $exited) {
    throw "Timed out waiting for process $pidToWait to exit; aborting installer update."
}
Start-Sleep -Milliseconds 500
try {
    $proc = Start-Process -FilePath $env:SC_UPDATER_FILE -ArgumentList '/SILENT','/NORESTART','/CLOSEAPPLICATIONS' -Wait -PassThru
    if ($proc.ExitCode -eq 0) {
        $target = $null
        $regKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8D6B5E3F-2D7E-4D6A-9E3B-45F6C2B8D104}_is1'
        if (Test-Path -LiteralPath $regKey) {
            $loc = (Get-ItemProperty -LiteralPath $regKey -ErrorAction SilentlyContinue).InstallLocation
            if ($loc) {
                $cand = Join-Path $loc 'sc-desktop-player.exe'
                if (Test-Path -LiteralPath $cand) { $target = $cand }
            }
        }
        if (-not $target) {
            $cand = Join-Path $env:LOCALAPPDATA 'Programs\SoundCloud True Shuffle Desktop\sc-desktop-player.exe'
            if (Test-Path -LiteralPath $cand) { $target = $cand }
        }
        if (-not $target -and $env:SC_UPDATER_ORIG_EXE -and (Test-Path -LiteralPath $env:SC_UPDATER_ORIG_EXE)) {
            $target = $env:SC_UPDATER_ORIG_EXE
        }
        if ($target) {
            Start-Process -FilePath $target | Out-Null
        }
    }
} finally {
    Start-Sleep -Milliseconds 1000
    if ($env:SC_UPDATER_STAGE_DIR -and (Test-Path -LiteralPath $env:SC_UPDATER_STAGE_DIR)) {
        Remove-Item -LiteralPath $env:SC_UPDATER_STAGE_DIR -Recurse -Force -ErrorAction SilentlyContinue
    }
}
"#,
        ),
        InstallKind::WindowsPortable => (
            "apply-portable.ps1",
            r#"
$ErrorActionPreference = 'Stop'
$pidToWait = [int]$env:SC_UPDATER_PID
$exited = $false
for ($i = 0; $i -lt 180; $i++) {
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {
        $exited = $true
        break
    }
    Start-Sleep -Milliseconds 250
}
if (-not $exited) {
    throw "Timed out waiting for process $pidToWait to exit; aborting portable update."
}
Start-Sleep -Milliseconds 500
$stageDir = $env:SC_UPDATER_STAGE_DIR
$installDir = $env:SC_UPDATER_INSTALL_DIR
$extractDir = Join-Path $stageDir 'extracted'
$backupDir = Join-Path $stageDir 'backup'
try {
    if (Test-Path -LiteralPath $extractDir) {
        Remove-Item -LiteralPath $extractDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $extractDir -Force | Out-Null
    $extractRoot = [System.IO.Path]::GetFullPath($extractDir).TrimEnd('\') + '\'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($env:SC_UPDATER_FILE)
    try {
        foreach ($entry in $zip.Entries) {
            if ([string]::IsNullOrEmpty($entry.FullName)) { continue }
            $normalized = $entry.FullName -replace '/', '\'
            if ([System.IO.Path]::IsPathRooted($normalized)) {
                throw "Refusing rooted ZIP entry: $($entry.FullName)"
            }
            $segments = $normalized.Split('\')
            if ($segments -contains '..') {
                throw "Refusing traversal ZIP entry: $($entry.FullName)"
            }
            $destPath = [System.IO.Path]::GetFullPath((Join-Path $extractDir $normalized))
            if (-not $destPath.StartsWith($extractRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "Refusing ZIP slip entry: $($entry.FullName)"
            }
            if ($entry.FullName.EndsWith('/') -or $entry.FullName.EndsWith('\')) {
                New-Item -ItemType Directory -Path $destPath -Force | Out-Null
            } else {
                $parent = Split-Path -Parent $destPath
                if ($parent -and -not (Test-Path -LiteralPath $parent)) {
                    New-Item -ItemType Directory -Path $parent -Force | Out-Null
                }
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destPath, $true)
            }
        }
    } finally {
        $zip.Dispose()
    }
    $srcRoot = $null
    if (Test-Path -LiteralPath (Join-Path $extractDir 'sc-desktop-player.exe')) {
        $srcRoot = $extractDir
    } else {
        $dirs = @(Get-ChildItem -LiteralPath $extractDir -Directory)
        if ($dirs.Count -eq 1 -and (Test-Path -LiteralPath (Join-Path $dirs[0].FullName 'sc-desktop-player.exe'))) {
            $srcRoot = $dirs[0].FullName
        }
    }
    if (-not $srcRoot) {
        throw 'Extracted archive does not contain sc-desktop-player.exe'
    }
    $srcRootFull = [System.IO.Path]::GetFullPath($srcRoot).TrimEnd('\') + '\'
    $preserve = @('data', 'portable.mode', 'portable.txt')
    $applied = New-Object System.Collections.Generic.List[object]
    if (Test-Path -LiteralPath $backupDir) {
        Remove-Item -LiteralPath $backupDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $backupDir -Force | Out-Null
    try {
        foreach ($item in Get-ChildItem -LiteralPath $srcRoot -Recurse -Force) {
            if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { continue }
            $full = [System.IO.Path]::GetFullPath($item.FullName)
            if (-not $full.StartsWith($srcRootFull, [System.StringComparison]::OrdinalIgnoreCase)) { continue }
            $rel = $full.Substring($srcRootFull.Length)
            if ([string]::IsNullOrEmpty($rel)) { continue }
            $top = $rel.Split('\')[0].ToLowerInvariant()
            if ($preserve -contains $top) { continue }
            $dest = Join-Path $installDir $rel
            if ($item.PSIsContainer) {
                if (-not (Test-Path -LiteralPath $dest)) {
                    New-Item -ItemType Directory -Path $dest -Force | Out-Null
                }
                continue
            }
            $destParent = Split-Path -Parent $dest
            if ($destParent -and -not (Test-Path -LiteralPath $destParent)) {
                New-Item -ItemType Directory -Path $destParent -Force | Out-Null
            }
            $backupPath = Join-Path $backupDir $rel
            $hadOriginal = Test-Path -LiteralPath $dest
            if ($hadOriginal) {
                $backupParent = Split-Path -Parent $backupPath
                if ($backupParent -and -not (Test-Path -LiteralPath $backupParent)) {
                    New-Item -ItemType Directory -Path $backupParent -Force | Out-Null
                }
                Copy-Item -LiteralPath $dest -Destination $backupPath -Force
            }
            $applied.Add([pscustomobject]@{
                Dest = $dest
                Backup = $backupPath
                HadOriginal = $hadOriginal
            })
            Copy-Item -LiteralPath $item.FullName -Destination $dest -Force
        }
    } catch {
        for ($j = $applied.Count - 1; $j -ge 0; $j--) {
            $entry = $applied[$j]
            try {
                if ($entry.HadOriginal -and (Test-Path -LiteralPath $entry.Backup)) {
                    Copy-Item -LiteralPath $entry.Backup -Destination $entry.Dest -Force
                } elseif (-not $entry.HadOriginal -and (Test-Path -LiteralPath $entry.Dest)) {
                    Remove-Item -LiteralPath $entry.Dest -Force
                }
            } catch { }
        }
        throw
    }
    $exe = Join-Path $installDir 'sc-desktop-player.exe'
    if (Test-Path -LiteralPath $exe) {
        Start-Process -FilePath $exe -WorkingDirectory $installDir | Out-Null
    }
} finally {
    Start-Sleep -Milliseconds 1000
    if ($stageDir -and (Test-Path -LiteralPath $stageDir)) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
"#,
        ),
        _ => {
            return Err("unsupported update package kind on Windows".to_string());
        }
    };

    let script_path = stage_dir.join(script_name);
    std::fs::write(&script_path, script_body)
        .map_err(|e| format!("failed to write update helper script: {e}"))?;

    let powershell_exe = resolve_powershell_exe()?;
    std::process::Command::new(powershell_exe)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .env("SC_UPDATER_PID", pid)
        .env("SC_UPDATER_FILE", &staged.file_path)
        .env("SC_UPDATER_ORIG_EXE", &current_exe)
        .env("SC_UPDATER_INSTALL_DIR", install_dir)
        .env("SC_UPDATER_STAGE_DIR", stage_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("failed to launch update helper: {e}"))?;

    Ok(ApplyOutcome::ExitNow)
}

#[cfg(target_os = "linux")]
fn apply_staged_update_platform(staged: &StagedUpdate) -> Result<ApplyOutcome, String> {
    use std::os::unix::fs::PermissionsExt;

    if staged.install_kind == InstallKind::LinuxAppImage
        && let Some(appimage_target) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty())
    {
        let target_path = PathBuf::from(&appimage_target);
        if let Some(target_dir) = target_path.parent()
            && is_dir_writable(target_dir)
        {
            let stage_dir = staged
                .file_path
                .parent()
                .ok_or_else(|| "staged update has no parent directory".to_string())?;
            let mut perms = std::fs::metadata(&staged.file_path)
                .map_err(|e| format!("failed to stat staged AppImage: {e}"))?
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&staged.file_path, perms)
                .map_err(|e| format!("failed to chmod staged AppImage: {e}"))?;

            let script_path = stage_dir.join("apply-appimage.sh");
            let script = r#"#!/bin/sh
set -eu
cleanup() {
    if [ -n "${SC_UPDATER_TARGET:-}" ]; then
        rm -f "$SC_UPDATER_TARGET.new"
    fi
    if [ -n "${SC_UPDATER_STAGE_DIR:-}" ]; then
        rm -rf "$SC_UPDATER_STAGE_DIR"
    fi
}
trap cleanup EXIT INT TERM
i=0
while [ "$i" -lt 120 ]; do
    if ! kill -0 "$SC_UPDATER_PID" 2>/dev/null; then
        break
    fi
    sleep 0.25
    i=$((i + 1))
done
if kill -0 "$SC_UPDATER_PID" 2>/dev/null; then
    exit 1
fi
cp -f "$SC_UPDATER_NEW" "$SC_UPDATER_TARGET.new"
chmod 0755 "$SC_UPDATER_TARGET.new"
mv -f "$SC_UPDATER_TARGET.new" "$SC_UPDATER_TARGET"
nohup "$SC_UPDATER_TARGET" >/dev/null 2>&1 &
sleep 1
"#;
            std::fs::write(&script_path, script)
                .map_err(|e| format!("failed to write AppImage update script: {e}"))?;
            let mut sp = std::fs::metadata(&script_path)
                .map_err(|e| format!("failed to stat AppImage update script: {e}"))?
                .permissions();
            sp.set_mode(0o755);
            let _ = std::fs::set_permissions(&script_path, sp);

            std::process::Command::new("/bin/sh")
                .arg(&script_path)
                .env("SC_UPDATER_PID", std::process::id().to_string())
                .env("SC_UPDATER_NEW", &staged.file_path)
                .env("SC_UPDATER_TARGET", &target_path)
                .env("SC_UPDATER_STAGE_DIR", stage_dir)
                .spawn()
                .map_err(|e| format!("failed to spawn AppImage updater: {e}"))?;
            return Ok(ApplyOutcome::ExitNow);
        }
    }

    let open_target = if staged.install_kind == InstallKind::LinuxDeb {
        staged.file_path.as_path()
    } else {
        staged.file_path.parent().unwrap_or(staged.file_path.as_path())
    };
    std::process::Command::new("xdg-open")
        .arg(open_target)
        .spawn()
        .map_err(|e| format!("failed to open verified update package: {e}"))?;
    Ok(ApplyOutcome::OpenedExternal(format!(
        "Verified {} — opened package",
        staged.tag_name
    )))
}

#[cfg(target_os = "linux")]
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".sc-update-write-test-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
fn apply_staged_update_platform(staged: &StagedUpdate) -> Result<ApplyOutcome, String> {
    std::process::Command::new("open")
        .arg(&staged.file_path)
        .spawn()
        .map_err(|e| format!("failed to open verified DMG: {e}"))?;
    Ok(ApplyOutcome::OpenedExternal(format!(
        "Verified {} — opened DMG",
        staged.tag_name
    )))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn apply_staged_update_platform(_staged: &StagedUpdate) -> Result<ApplyOutcome, String> {
    Err("automatic update handoff not supported on this OS".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_assets() -> Vec<ReleaseAsset> {
        let base = "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/download/v0.2.0";
        vec![
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-setup.exe".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-setup.exe"),
                size: 30_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-portable.zip".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-portable.zip"),
                size: 40_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-macos-arm64.dmg".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-macos-arm64.dmg"),
                size: 33_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-macos-x86_64.dmg".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-macos-x86_64.dmg"),
                size: 14_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.AppImage".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.AppImage"),
                size: 35_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.deb".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.deb"),
                size: 29_000_000,
            },
            ReleaseAsset {
                name: "SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.tar.gz".to_string(),
                download_url: format!("{base}/SoundCloud-True-Shuffle-Desktop-v0.2.0-linux-x86_64.tar.gz"),
                size: 37_000_000,
            },
            ReleaseAsset {
                name: "SHA256SUMS.txt".to_string(),
                download_url: format!("{base}/SHA256SUMS.txt"),
                size: 900,
            },
        ]
    }

    #[test]
    fn semver_parsing_and_comparison_handles_v_prefix_and_prerelease() {
        assert_eq!(
            parse_semver("0.1.0"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 0,
                prerelease: None,
            })
        );
        assert_eq!(
            parse_semver("v1.2.3"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3,
                prerelease: None,
            })
        );
        assert_eq!(
            parse_semver("V2.0.0-beta.1"),
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 0,
                prerelease: Some("beta.1".to_string()),
            })
        );
        assert_eq!(parse_semver("bad"), None);
        assert_eq!(parse_semver("1.2"), None);

        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0-alpha.1", "0.1.0"));
        assert!(is_newer_version("0.2.0-alpha.1", "0.2.0-beta.1"));
        assert!(is_newer_version("0.2.0-beta.2", "0.2.0-beta.10"));
        assert!(!is_newer_version("0.2.0-beta.1", "0.2.0-alpha.1"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.1.0", "0.1.0-rc.1"));
    }

    #[test]
    fn parses_sha256sums_formats_and_rejects_bad_hex() {
        let hex_a = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let hex_b = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
        let content = format!(
            "{hex_a}  app-win64-setup.exe\n\
             {hex_b} *./app-linux-x86_64.AppImage\n\
             nothex  bad-file.bin\n\
             1234  short.bin\n"
        );
        assert_eq!(
            parse_sha256sums(&content, "app-win64-setup.exe").as_deref(),
            Some(hex_a)
        );
        assert_eq!(
            parse_sha256sums(&content, "app-linux-x86_64.AppImage"),
            Some(hex_b.to_ascii_lowercase())
        );
        assert_eq!(parse_sha256sums(&content, "bad-file.bin"), None);
        assert_eq!(parse_sha256sums(&content, "short.bin"), None);
        assert_eq!(parse_sha256sums(&content, "missing.bin"), None);
    }

    #[test]
    fn selects_expected_asset_per_platform_and_mode() {
        let assets = sample_assets();
        let (k, a) = select_platform_asset(&assets, "windows", "x86_64", false, false, false).unwrap();
        assert_eq!(k, InstallKind::WindowsInstaller);
        assert!(a.name.ends_with("-win64-setup.exe"));

        let (k, a) = select_platform_asset(&assets, "windows", "x86_64", true, false, false).unwrap();
        assert_eq!(k, InstallKind::WindowsPortable);
        assert!(a.name.ends_with("-win64-portable.zip"));

        let (k, a) = select_platform_asset(&assets, "macos", "aarch64", false, false, false).unwrap();
        assert_eq!(k, InstallKind::MacosDmg);
        assert!(a.name.ends_with("-macos-arm64.dmg"));

        let (k, a) = select_platform_asset(&assets, "macos", "x86_64", false, false, false).unwrap();
        assert_eq!(k, InstallKind::MacosDmg);
        assert!(a.name.ends_with("-macos-x86_64.dmg"));

        let (k, a) = select_platform_asset(&assets, "linux", "x86_64", false, true, true).unwrap();
        assert_eq!(k, InstallKind::LinuxAppImage);
        assert!(a.name.ends_with(".AppImage"));

        let (k, a) = select_platform_asset(&assets, "linux", "x86_64", false, false, true).unwrap();
        assert_eq!(k, InstallKind::LinuxDeb);
        assert!(a.name.ends_with(".deb"));

        let (k, a) = select_platform_asset(&assets, "linux", "x86_64", false, false, false).unwrap();
        assert_eq!(k, InstallKind::LinuxTarGz);
        assert!(a.name.ends_with(".tar.gz"));
    }

    #[test]
    fn parses_github_release_json_and_validates_asset_urls() {
        let newer = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/tag/v0.2.0",
            "body": "Added installer and UI polish.",
            "published_at": "2026-12-28T10:00:00Z",
            "assets": [
                {
                    "name": "SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-setup.exe",
                    "browser_download_url": "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/download/v0.2.0/SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-setup.exe",
                    "size": 31820101
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/download/v0.2.0/SHA256SUMS.txt",
                    "size": 977
                },
                {
                    "name": "evil-win64-portable.zip",
                    "browser_download_url": "https://evil.example/evil-win64-portable.zip",
                    "size": 100
                }
            ]
        }"#;
        match parse_github_release_json_for(newer, "0.1.0", "windows", "x86_64", false, false, false).unwrap() {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.tag_name, "v0.2.0");
                assert!(info.html_url.ends_with("/tag/v0.2.0"));
                assert_eq!(info.body_preview, "Added installer and UI polish.");
                assert_eq!(info.install_kind, Some(InstallKind::WindowsInstaller));
                assert!(info.install_asset.is_some());
                assert!(info.checksums_asset.is_some());
            }
            UpdateCheckOutcome::UpToDate { .. } => panic!("expected update available"),
        }

        // Untrusted portable asset must be dropped.
        match parse_github_release_json_for(newer, "0.1.0", "windows", "x86_64", true, false, false).unwrap() {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.install_kind, None);
                assert_eq!(info.install_asset, None);
            }
            _ => panic!("expected update available"),
        }

        let untrusted = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://evil.example/download.exe",
            "body": "notes"
        }"#;
        match parse_github_release_json_for(untrusted, "0.1.0", "windows", "x86_64", false, false, false).unwrap() {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.html_url, RELEASES_PAGE_URL);
            }
            _ => panic!("expected update available"),
        }

        let same = r#"{"tag_name": "v0.1.0", "body": ""}"#;
        assert_eq!(
            parse_github_release_json_for(same, "0.1.0", "windows", "x86_64", false, false, false).unwrap(),
            UpdateCheckOutcome::UpToDate {
                current: "0.1.0".to_string()
            }
        );
    }

    #[test]
    fn private_stage_dir_creates_unique_dirs_and_pre_apply_rejects_sha256_mismatch() {
        let root = std::env::temp_dir().join(format!(
            "sc-updater-stage-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let d1 = create_private_stage_dir(&root).unwrap();
        let d2 = create_private_stage_dir(&root).unwrap();
        assert_ne!(d1, d2);
        assert!(d1.starts_with(&root));
        assert!(d2.starts_with(&root));

        let payload = d1.join("app-win64-setup.exe");
        std::fs::write(&payload, b"good payload").unwrap();
        let good_sha = hex::encode(Sha256::digest(b"good payload"));
        let staged_ok = StagedUpdate {
            tag_name: "v0.2.0".to_string(),
            install_kind: InstallKind::WindowsInstaller,
            file_path: payload.clone(),
            sha256: good_sha,
        };
        assert!(verify_staged_sha256(&staged_ok).is_ok());

        // Tamper with staged file before apply.
        std::fs::write(&payload, b"tampered payload").unwrap();
        let err = apply_staged_update(&staged_ok).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"));
        assert!(!payload.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn redirect_allowlist_and_filename_safety_and_sha256sums_bom_and_single_token() {
        for ok in [
            "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/latest",
            "https://api.github.com/repos/mrketa/soundcloud-true-shuffle-desktop/releases/latest",
            "https://objects.githubusercontent.com/some/blob",
            "https://release-assets.githubusercontent.com/some/blob",
            "https://github-releases.githubusercontent.com/some/blob",
        ] {
            let u = reqwest::Url::parse(ok).unwrap();
            assert!(is_allowed_updater_redirect_url(&u), "should allow {ok}");
        }
        for bad in [
            "http://github.com/mrketa/x",
            "https://evil.example/file.exe",
            "https://user:pass@github.com/x",
            "https://github.com:8443/x",
        ] {
            let u = reqwest::Url::parse(bad).unwrap();
            assert!(!is_allowed_updater_redirect_url(&u), "should reject {bad}");
        }

        assert!(is_safe_asset_filename("SoundCloud-True-Shuffle-Desktop-v0.2.0-win64-setup.exe"));
        assert!(is_safe_asset_filename("SHA256SUMS.txt"));
        for bad_name in [
            "",
            ".",
            "..",
            ".hidden",
            "-flag.exe",
            "trailing.",
            "C:evil.exe",
            ":ads",
            "foo:bar",
            "sub/file.exe",
            r"sub\file.exe",
            "CON",
            "PRN.txt",
            "AUX.exe",
            "nul.zip",
            "COM1.tar.gz",
            "lpt9",
            "space name.exe",
            "a..b.exe",
        ] {
            assert!(!is_safe_asset_filename(bad_name), "should reject {bad_name:?}");
        }

        // UTF-8 BOM + single-token line must not abort parsing subsequent valid lines.
        let hex_ok = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sums = format!("\u{FEFF}single_token_line\n{hex_ok}  app-v0.2.0-win64-setup.exe\n");
        assert_eq!(
            parse_sha256sums(&sums, "app-v0.2.0-win64-setup.exe").as_deref(),
            Some(hex_ok)
        );
        assert!(is_deb_install_path(Path::new("/usr/lib/soundcloud-true-shuffle-desktop/sc-desktop-player")));
        assert!(is_deb_install_path(Path::new("/usr/bin/sc-desktop-player")));
        assert!(!is_deb_install_path(Path::new("/usr/bin2/sc-desktop-player")));
        assert!(!is_deb_install_path(Path::new("/opt/sc-desktop-player/sc-desktop-player")));
    }
}
