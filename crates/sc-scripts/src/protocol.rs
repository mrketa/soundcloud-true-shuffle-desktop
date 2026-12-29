use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

pub const SCRIPT_API_VERSION: &str = "2.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ScriptPermission {
    PlaybackRead,
    PlaybackControl,
    QueueRead,
    QueueWrite,
    AudioWrite,
    LibraryRead,
    DjSpeak,
    ThemeWrite,
    UiActions,
    UiClipboard,
    Storage,
    NetFetch,
}

impl Serialize for ScriptPermission {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_key())
    }
}

impl<'de> Deserialize<'de> for ScriptPermission {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PermissionVisitor;

        impl Visitor<'_> for PermissionVisitor {
            type Value = ScriptPermission;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a valid script permission key such as \"playback:read\"")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                ScriptPermission::parse_key(value)
                    .ok_or_else(|| E::custom(format!("unknown script permission: {value}")))
            }
        }

        deserializer.deserialize_str(PermissionVisitor)
    }
}

impl ScriptPermission {
    pub fn parse_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "playback:read" => Some(Self::PlaybackRead),
            "playback:control" => Some(Self::PlaybackControl),
            "queue:read" => Some(Self::QueueRead),
            "queue:write" => Some(Self::QueueWrite),
            "audio:write" => Some(Self::AudioWrite),
            "library:read" => Some(Self::LibraryRead),
            "dj:speak" => Some(Self::DjSpeak),
            "theme:write" => Some(Self::ThemeWrite),
            "ui:actions" => Some(Self::UiActions),
            "ui:clipboard" => Some(Self::UiClipboard),
            "storage" => Some(Self::Storage),
            "net:fetch" => Some(Self::NetFetch),
            _ => None,
        }
    }

    pub const fn as_key(&self) -> &'static str {
        match self {
            Self::PlaybackRead => "playback:read",
            Self::PlaybackControl => "playback:control",
            Self::QueueRead => "queue:read",
            Self::QueueWrite => "queue:write",
            Self::AudioWrite => "audio:write",
            Self::LibraryRead => "library:read",
            Self::DjSpeak => "dj:speak",
            Self::ThemeWrite => "theme:write",
            Self::UiActions => "ui:actions",
            Self::UiClipboard => "ui:clipboard",
            Self::Storage => "storage",
            Self::NetFetch => "net:fetch",
        }
    }

    pub const fn display_label(&self) -> &'static str {
        match self {
            Self::PlaybackRead => "Read playback state and current track",
            Self::PlaybackControl => "Control playback (play, pause, seek, volume)",
            Self::QueueRead => "Read queue and play history",
            Self::QueueWrite => "Modify and reorder the queue",
            Self::AudioWrite => "Change EQ, crossfade, auto-level, and output",
            Self::LibraryRead => "Read likes, playlists, feed, and stats",
            Self::DjSpeak => "Control True DJ and trigger DJ voice speech",
            Self::ThemeWrite => "Change theme and custom palette colors",
            Self::UiActions => "Register UI actions, settings, toasts, and badge",
            Self::UiClipboard => "Copy text to the system clipboard (write-only)",
            Self::Storage => "Store persistent per-script key/value data",
            Self::NetFetch => "Make HTTPS requests to approved domains",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptManifest {
    pub id: String,
    pub file_name: String,
    pub file_path: PathBuf,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub permissions: Vec<ScriptPermission>,
    pub connect_domains: Vec<String>,
    pub permissions_fingerprint: String,
}

fn is_windows_reserved_name(id: &str) -> bool {
    let upper = id.to_ascii_uppercase();
    matches!(
        upper.as_str(),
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

/// Sanitizes an arbitrary filename stem into a safe script ID using `[a-zA-Z0-9_-]`.
///
/// Prefixes Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`,
/// `LPT1`-`LPT9`, case-insensitive) with `"script-"` and enforces the 64-character limit
/// expected by `storage::sanitize_script_id`.
pub fn sanitize_script_id(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(['-', '_']);
    let mut id = if trimmed.is_empty() {
        "script".to_string()
    } else {
        trimmed.to_string()
    };
    if is_windows_reserved_name(&id) {
        id = format!("script-{id}");
    }
    if id.len() > crate::storage::MAX_SCRIPT_ID_LEN {
        id.truncate(crate::storage::MAX_SCRIPT_ID_LEN);
        let cleaned = id.trim_end_matches(['-', '_']);
        if cleaned.is_empty() {
            return "script".to_string();
        }
        id = cleaned.to_string();
        if is_windows_reserved_name(&id) {
            id = format!("script-{id}");
        }
    }
    id
}

/// Validates and normalizes a `@connect` domain entry.
///
/// Accepts lowercase ASCII DNS hostnames with at least one dot and rejects wildcards,
/// schemes, paths, ports, whitespace, IP literals, and local/internal hostnames.
pub fn validate_connect_domain(raw: &str) -> Option<String> {
    let domain = raw.trim().to_ascii_lowercase();
    if domain.is_empty() || domain.len() > 253 {
        return None;
    }
    if domain.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    if domain.contains(['*', '/', ':', '?', '#', '@', '\\', '[', ']']) {
        return None;
    }
    if domain.starts_with('.')
        || domain.ends_with('.')
        || domain.starts_with('-')
        || domain.ends_with('-')
    {
        return None;
    }
    if !domain.contains('.') {
        return None;
    }
    if domain == "localhost"
        || domain.ends_with(".localhost")
        || domain.ends_with(".local")
        || domain.ends_with(".internal")
    {
        return None;
    }
    if domain.parse::<IpAddr>().is_ok() {
        return None;
    }

    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return None;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
        // Reject hex-octet IPv4 literals such as "0x7f.0x0.0x0.0x1".
        if let Some(hex_part) = label.strip_prefix("0x")
            && !hex_part.is_empty()
            && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
    }
    // Reject purely numeric TLDs (e.g. abbreviated IPv4 forms such as "127.1").
    if labels
        .last()
        .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }

    Some(domain)
}

/// Computes a deterministic SHA-256 hex fingerprint over sorted permissions and connect domains.
pub fn compute_permissions_fingerprint(
    permissions: &[ScriptPermission],
    connect_domains: &[String],
) -> String {
    let mut perm_keys: BTreeSet<&'static str> = BTreeSet::new();
    for perm in permissions {
        perm_keys.insert(perm.as_key());
    }
    let mut domains: BTreeSet<String> = BTreeSet::new();
    for domain in connect_domains {
        if let Some(normalized) = validate_connect_domain(domain) {
            domains.insert(normalized);
        }
    }

    let mut hasher = Sha256::new();
    for key in perm_keys {
        hasher.update(key.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"\n");
    for domain in domains {
        hasher.update(domain.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

/// Parses a script header metadata block (`// @key value`) from the leading comments.
pub fn parse_manifest(id: &str, source: &str, file_path: PathBuf) -> ScriptManifest {
    let clean_id = sanitize_script_id(id);
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();

    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut author: Option<String> = None;
    let mut description: Option<String> = None;
    let mut permissions_set = BTreeSet::new();
    let mut connect_set = BTreeSet::new();

    for (idx, raw_line) in source.lines().take(80).enumerate() {
        let line = if idx == 0 {
            raw_line.trim_start_matches('\u{feff}').trim()
        } else {
            raw_line.trim()
        };
        if line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix("//") else {
            break;
        };
        let comment = comment.trim_start();
        let Some(tag_rest) = comment.strip_prefix('@') else {
            continue;
        };
        let (tag, value) = match tag_rest.find(|c: char| c.is_ascii_whitespace()) {
            Some(pos) => (&tag_rest[..pos], tag_rest[pos..].trim()),
            None => (tag_rest, ""),
        };
        match tag.to_ascii_lowercase().as_str() {
            "name" if !value.is_empty() => name = Some(value.to_string()),
            "version" if !value.is_empty() => version = Some(value.to_string()),
            "author" if !value.is_empty() => author = Some(value.to_string()),
            "description" if !value.is_empty() => description = Some(value.to_string()),
            "permissions" => {
                for token in value.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
                    if let Some(perm) = ScriptPermission::parse_key(token) {
                        permissions_set.insert(perm);
                    }
                }
            }
            "connect" => {
                for token in value.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
                    if let Some(domain) = validate_connect_domain(token) {
                        connect_set.insert(domain);
                    }
                }
            }
            _ => {}
        }
    }

    let permissions: Vec<ScriptPermission> = permissions_set.into_iter().collect();
    let connect_domains: Vec<String> = connect_set.into_iter().collect();
    let permissions_fingerprint = compute_permissions_fingerprint(&permissions, &connect_domains);

    ScriptManifest {
        name: name.unwrap_or_else(|| clean_id.clone()),
        version: version.unwrap_or_else(|| "1.0.0".to_string()),
        author: author.unwrap_or_else(|| "Local".to_string()),
        description: description.unwrap_or_default(),
        id: clean_id,
        file_name,
        file_path,
        permissions,
        connect_domains,
        permissions_fingerprint,
    }
}

/// Validates and canonicalizes an in-app keyboard shortcut for a script action.
///
/// Requires at least `Ctrl` or `Alt` plus a single `A-Z`, `0-9`, or `F1`-`F12` key
/// (with optional `Shift`), canonicalizes modifier order to `Ctrl+Alt+Shift+<Key>`,
/// and rejects reserved OS/application shortcuts.
pub fn validate_script_shortcut(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }

    let parts: Vec<&str> = trimmed.split('+').collect();
    if parts.len() < 2 || parts.len() > 4 {
        return None;
    }

    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut key: Option<String> = None;

    for part in parts {
        let token = part.trim();
        if token.is_empty() {
            return None;
        }
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => {
                if has_ctrl {
                    return None;
                }
                has_ctrl = true;
            }
            "alt" => {
                if has_alt {
                    return None;
                }
                has_alt = true;
            }
            "shift" => {
                if has_shift {
                    return None;
                }
                has_shift = true;
            }
            _ => {
                if key.is_some() {
                    return None;
                }
                let canonical_key = if token.len() == 1 {
                    let b = token.as_bytes()[0];
                    if b.is_ascii_alphabetic() {
                        (b.to_ascii_uppercase() as char).to_string()
                    } else if b.is_ascii_digit() {
                        (b as char).to_string()
                    } else {
                        return None;
                    }
                } else if let Some(rest) = lower.strip_prefix('f') {
                    if rest.is_empty()
                        || rest.starts_with('0')
                        || !rest.bytes().all(|b| b.is_ascii_digit())
                    {
                        return None;
                    }
                    let num: u8 = rest.parse().ok()?;
                    if !(1..=12).contains(&num) {
                        return None;
                    }
                    format!("F{num}")
                } else {
                    return None;
                };
                key = Some(canonical_key);
            }
        }
    }

    if !has_ctrl && !has_alt {
        return None;
    }
    let key = key?;

    let mut canonical = String::with_capacity(20);
    if has_ctrl {
        canonical.push_str("Ctrl+");
    }
    if has_alt {
        canonical.push_str("Alt+");
    }
    if has_shift {
        canonical.push_str("Shift+");
    }
    canonical.push_str(&key);

    const RESERVED_SHORTCUTS: &[&str] = &[
        "Ctrl+A",
        "Ctrl+B",
        "Ctrl+C",
        "Ctrl+F",
        "Ctrl+K",
        "Ctrl+Q",
        "Ctrl+V",
        "Ctrl+W",
        "Ctrl+X",
        "Ctrl+Y",
        "Ctrl+Z",
        "Alt+F4",
    ];
    if RESERVED_SHORTCUTS.contains(&canonical.as_str()) {
        return None;
    }

    Some(canonical)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptTrackInfo {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub permalink_url: String,
    pub artwork_url: Option<String>,
    pub genre: Option<String>,
    pub bpm: Option<f32>,
    pub playback_count: Option<u64>,
    pub likes_count: Option<u64>,
    pub is_drm_only: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub waveform_url: Option<String>,
    #[serde(default)]
    pub clean_title: String,
    #[serde(default)]
    pub clean_artist: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub reposts_count: Option<u64>,
    #[serde(default)]
    pub comment_count: Option<u64>,
    #[serde(default)]
    pub label_name: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub artist_id: Option<u64>,
    #[serde(default)]
    pub artist_url: Option<String>,
    #[serde(default)]
    pub artist_avatar_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptSyncedLyricLine {
    pub time_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptTrackEnrichment {
    #[serde(default)]
    pub track_id: Option<u64>,
    pub query_artist: String,
    pub query_title: String,
    #[serde(default)]
    pub matched_artist: Option<String>,
    #[serde(default)]
    pub matched_title: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub release_year: Option<u32>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub plain_lyrics: Option<String>,
    #[serde(default)]
    pub synced_lyrics: Vec<ScriptSyncedLyricLine>,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default)]
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CompanionLookupKind {
    TrackById {
        track_id: u64,
    },
    ResolveUrl {
        url: String,
    },
    EnrichTrack {
        track_id: Option<u64>,
        artist: String,
        title: String,
        duration_secs: Option<f64>,
        include_lyrics: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompanionLookupResult {
    Track {
        track: ScriptTrackInfo,
    },
    Resolved {
        resource_type: String,
        title: String,
        tracks: Vec<ScriptTrackInfo>,
    },
    Enrichment {
        enrichment: ScriptTrackEnrichment,
    },
}

pub struct CompanionLookupRequest {
    pub kind: CompanionLookupKind,
    pub reply_tx: tokio::sync::oneshot::Sender<Result<CompanionLookupResult, String>>,
}

impl std::fmt::Debug for CompanionLookupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompanionLookupRequest")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Validates that a URL passed to SoundCloud resolve APIs is strictly an HTTPS
/// SoundCloud URL with no userinfo/credentials and bounded length (prevents SSRF).
pub fn is_valid_soundcloud_resolve_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return false;
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com"
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptPlaylistInfo {
    pub id: u64,
    pub title: String,
    pub creator: String,
    pub track_count: usize,
    pub permalink_url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptStatsInfo {
    pub total_plays: u64,
    pub total_played_ms: u64,
    pub unique_tracks: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptTopTrackStat {
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub play_count: u64,
    pub total_played_ms: u64,
    pub permalink_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptAudioLevels {
    pub peak_left: f32,
    pub peak_right: f32,
    pub rms_left: f32,
    pub rms_right: f32,
    pub integrated_lufs: Option<f32>,
    pub auto_level_gain_db: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptEqPresetInfo {
    pub name: String,
    pub bands_db: [f32; 5],
    pub builtin: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CompanionArtwork {
    pub track_id: Option<u64>,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CompanionDiagnosticsSnapshot {
    pub app_version: String,
    pub active_backend: String,
    pub sample_rate: u32,
    pub underruns: u64,
    pub stream_errors: u64,
    pub crossfades_completed: u64,
    pub warn_count: u64,
    pub error_count: u64,
}

pub struct CompanionSearchRequest {
    pub query: String,
    pub limit: usize,
    pub reply_tx: tokio::sync::oneshot::Sender<Result<Vec<ScriptTrackInfo>, String>>,
}

impl std::fmt::Debug for CompanionSearchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompanionSearchRequest")
            .field("query", &self.query)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptEqInfo {
    pub enabled: bool,
    pub bands_db: [f32; 5],
    pub active_preset: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptCrossfadeInfo {
    pub enabled: bool,
    pub duration_secs: f32,
    #[serde(default)]
    pub curve: String,
    #[serde(default)]
    pub fade_in_secs: f32,
    #[serde(default)]
    pub fade_out_secs: f32,
    #[serde(default)]
    pub split_enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptStateSnapshot {
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub muted: bool,
    pub shuffle_enabled: bool,
    pub theme: String,
    pub current_track: Option<ScriptTrackInfo>,
    pub queue: Vec<ScriptTrackInfo>,
    pub current_index: Option<usize>,
    pub history: Vec<ScriptTrackInfo>,
    pub likes: Vec<ScriptTrackInfo>,
    pub playlists: Vec<ScriptPlaylistInfo>,
    pub feed: Vec<ScriptTrackInfo>,
    pub stats: ScriptStatsInfo,
    pub eq: ScriptEqInfo,
    pub crossfade: ScriptCrossfadeInfo,
    pub auto_level_enabled: bool,
    pub output_devices: Vec<String>,
    pub active_output_device: Option<String>,
    pub dj_enabled: bool,
    pub dj_voice_enabled: bool,
    pub dj_archetype: String,
    pub sleep_timer_minutes_left: Option<u32>,
    #[serde(default)]
    pub waveform: Vec<f32>,
    #[serde(default)]
    pub audio_levels: ScriptAudioLevels,
    #[serde(default)]
    pub eq_presets: Vec<ScriptEqPresetInfo>,
    #[serde(default)]
    pub top_tracks: Vec<ScriptTopTrackStat>,
    #[serde(default)]
    pub playlist_tracks: HashMap<u64, Vec<ScriptTrackInfo>>,
    #[serde(default)]
    pub dj_talk_frequency: String,
    #[serde(default)]
    pub dj_voice_volume: f32,
    #[serde(default)]
    pub dj_voices: Vec<String>,
    #[serde(default)]
    pub active_nav: String,
    #[serde(default)]
    pub mini_player_open: bool,
    #[serde(default)]
    pub queue_panel_open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum ScriptEvent {
    TrackChanged {
        track: Option<ScriptTrackInfo>,
    },
    TrackEnded {
        track: ScriptTrackInfo,
        completed: bool,
        skipped: bool,
        listened_secs: f64,
    },
    PlaybackStateChanged {
        playing: bool,
    },
    TrackProgress {
        position_secs: f64,
        duration_secs: f64,
    },
    QueueChanged {
        len: usize,
        current_index: Option<usize>,
    },
    VolumeChanged {
        volume: f32,
        muted: bool,
    },
    AudioSettingsChanged {
        eq: ScriptEqInfo,
        crossfade: ScriptCrossfadeInfo,
        auto_level_enabled: bool,
    },
    AudioLevels {
        levels: ScriptAudioLevels,
    },
    DjSpoke {
        text: String,
        voice: String,
        track_id: Option<u64>,
    },
    SearchResults {
        request_id: String,
        query: String,
        tracks: Vec<ScriptTrackInfo>,
        error: Option<String>,
    },
    TrackInfo {
        request_id: String,
        track: Option<ScriptTrackInfo>,
        error: Option<String>,
    },
    UrlResolved {
        request_id: String,
        url: String,
        resource_type: Option<String>,
        title: Option<String>,
        tracks: Vec<ScriptTrackInfo>,
        error: Option<String>,
    },
    TrackEnrichment {
        request_id: String,
        enrichment: Option<ScriptTrackEnrichment>,
        error: Option<String>,
    },
    ThemeChanged {
        theme: String,
    },
    ActionTriggered {
        script_id: String,
        action_id: String,
        track_id: Option<u64>,
    },
    HotkeyTriggered {
        script_id: String,
        action_id: String,
        shortcut: String,
    },
    SettingChanged {
        script_id: String,
        key: String,
        value: ScriptSettingValue,
    },
}

impl ScriptEvent {
    pub const fn event_name(&self) -> &'static str {
        match self {
            Self::TrackChanged { .. } => "track_changed",
            Self::TrackEnded { .. } => "track_ended",
            Self::PlaybackStateChanged { .. } => "playback_state_changed",
            Self::TrackProgress { .. } => "track_progress",
            Self::QueueChanged { .. } => "queue_changed",
            Self::VolumeChanged { .. } => "volume_changed",
            Self::AudioSettingsChanged { .. } => "audio_settings_changed",
            Self::AudioLevels { .. } => "audio_levels",
            Self::DjSpoke { .. } => "dj_spoke",
            Self::SearchResults { .. } => "search_results",
            Self::TrackInfo { .. } => "track_info",
            Self::UrlResolved { .. } => "url_resolved",
            Self::TrackEnrichment { .. } => "track_enrichment",
            Self::ThemeChanged { .. } => "theme_changed",
            Self::ActionTriggered { .. } => "action_triggered",
            Self::HotkeyTriggered { .. } => "hotkey_triggered",
            Self::SettingChanged { .. } => "setting_changed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ScriptCommand {
    // Transport / playback
    Play,
    Pause,
    TogglePlayPause,
    Next,
    Prev,
    Seek {
        position_secs: f64,
    },
    SetVolume {
        volume: f32,
    },
    SetMuted {
        muted: bool,
    },
    SetShuffle {
        enabled: bool,
    },
    Reshuffle,
    PlayTrack {
        track_id: u64,
    },
    PlayPlaylist {
        playlist_id: u64,
        shuffle: bool,
    },
    PlayLikes {
        shuffle: bool,
    },
    PlayFeed {
        shuffle: bool,
    },
    SearchAndPlay {
        query: String,
    },
    PlayUrl {
        url: String,
    },

    // Queue
    QueuePlayNext {
        track_id: u64,
    },
    QueueAppend {
        track_ids: Vec<u64>,
    },
    QueueMergePlaylist {
        playlist_id: u64,
    },
    QueueJumpTo {
        index: usize,
    },
    QueueMove {
        from: usize,
        to: usize,
    },
    QueueRemove {
        index: usize,
    },
    QueueClear,
    QueueSetOrder {
        track_ids: Vec<u64>,
    },
    QueueOptimizeForDj,

    // Library
    LibrarySearch {
        request_id: String,
        query: String,
        limit: Option<usize>,
    },
    LibraryLoadPlaylist {
        playlist_id: u64,
    },
    LibraryGetTrack {
        request_id: String,
        track_id: u64,
    },
    LibraryResolveUrl {
        request_id: String,
        url: String,
    },
    LibraryFetchMetadata {
        request_id: String,
        track_id: Option<u64>,
        artist: Option<String>,
        title: Option<String>,
        duration_secs: Option<f64>,
        include_lyrics: bool,
    },

    // Audio
    SetEqEnabled {
        enabled: bool,
    },
    SetEqBands {
        bands_db: [f32; 5],
    },
    SetEqPreset {
        name: String,
    },
    SaveEqPreset {
        name: String,
        bands_db: [f32; 5],
    },
    SetCrossfade {
        enabled: bool,
        duration_secs: Option<f32>,
    },
    SetCrossfadeAdvanced {
        enabled: Option<bool>,
        duration_secs: Option<f32>,
        curve: Option<String>,
        split_enabled: Option<bool>,
        fade_in_secs: Option<f32>,
        fade_out_secs: Option<f32>,
    },
    SetAutoLevel {
        enabled: bool,
    },
    SetSleepTimer {
        minutes: Option<u32>,
    },
    SelectOutputDevice {
        name: Option<String>,
    },

    // DJ
    SetDjEnabled {
        enabled: bool,
    },
    SetDjArchetype {
        archetype: String,
    },
    DjSpeak {
        text: String,
        voice: Option<String>,
    },
    DjExpandQueue,
    SetDjVoiceEnabled {
        enabled: bool,
    },
    SetDjTalkFrequency {
        frequency: String,
    },
    SetDjVoiceVolume {
        volume: f32,
    },

    // Theme
    SetTheme {
        theme: String,
    },
    SetCustomPalette {
        bg_base: Option<String>,
        bg_island: Option<String>,
        bg_surface: Option<String>,
        bg_elevated: Option<String>,
        text_primary: Option<String>,
        text_muted: Option<String>,
        accent: Option<String>,
    },
    ResetPalette,

    // UI
    ShowToast {
        message: String,
    },
    SetStatusBadge {
        text: Option<String>,
    },
    CopyToClipboard {
        text: String,
    },
    Navigate {
        target: String,
    },
    ToggleMiniPlayer,
    SetMiniPlayer {
        open: bool,
    },
    ToggleQueuePanel,
    SetQueuePanel {
        open: bool,
    },
}

impl ScriptCommand {
    pub fn required_permission(&self) -> ScriptPermission {
        match self {
            Self::Play
            | Self::Pause
            | Self::TogglePlayPause
            | Self::Next
            | Self::Prev
            | Self::Seek { .. }
            | Self::SetVolume { .. }
            | Self::SetMuted { .. }
            | Self::SetShuffle { .. }
            | Self::Reshuffle
            | Self::PlayTrack { .. }
            | Self::PlayPlaylist { .. }
            | Self::PlayLikes { .. }
            | Self::PlayFeed { .. }
            | Self::SearchAndPlay { .. }
            | Self::PlayUrl { .. } => ScriptPermission::PlaybackControl,

            Self::QueuePlayNext { .. }
            | Self::QueueAppend { .. }
            | Self::QueueMergePlaylist { .. }
            | Self::QueueJumpTo { .. }
            | Self::QueueMove { .. }
            | Self::QueueRemove { .. }
            | Self::QueueClear
            | Self::QueueSetOrder { .. }
            | Self::QueueOptimizeForDj => ScriptPermission::QueueWrite,

            Self::LibrarySearch { .. }
            | Self::LibraryLoadPlaylist { .. }
            | Self::LibraryGetTrack { .. }
            | Self::LibraryResolveUrl { .. } => ScriptPermission::LibraryRead,

            Self::LibraryFetchMetadata { .. } => ScriptPermission::NetFetch,

            Self::SetEqEnabled { .. }
            | Self::SetEqBands { .. }
            | Self::SetEqPreset { .. }
            | Self::SaveEqPreset { .. }
            | Self::SetCrossfade { .. }
            | Self::SetCrossfadeAdvanced { .. }
            | Self::SetAutoLevel { .. }
            | Self::SetSleepTimer { .. }
            | Self::SelectOutputDevice { .. } => ScriptPermission::AudioWrite,

            Self::SetDjEnabled { .. }
            | Self::SetDjArchetype { .. }
            | Self::DjSpeak { .. }
            | Self::DjExpandQueue
            | Self::SetDjVoiceEnabled { .. }
            | Self::SetDjTalkFrequency { .. }
            | Self::SetDjVoiceVolume { .. } => ScriptPermission::DjSpeak,

            Self::SetTheme { .. }
            | Self::SetCustomPalette { .. }
            | Self::ResetPalette => ScriptPermission::ThemeWrite,

            Self::CopyToClipboard { .. } => ScriptPermission::UiClipboard,

            Self::ShowToast { .. }
            | Self::SetStatusBadge { .. }
            | Self::Navigate { .. }
            | Self::ToggleMiniPlayer
            | Self::SetMiniPlayer { .. }
            | Self::ToggleQueuePanel
            | Self::SetQueuePanel { .. } => ScriptPermission::UiActions,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionLocation {
    Sidebar,
    TrackContextMenu,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptActionSpec {
    pub script_id: String,
    pub action_id: String,
    pub label: String,
    pub location: ActionLocation,
    #[serde(default)]
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScriptSettingKind {
    Toggle,
    Slider { min: f32, max: f32, step: f32 },
    Select { options: Vec<String> },
    Text,
    Button,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ScriptSettingValue {
    Bool(bool),
    Number(f64),
    String(String),
    Trigger,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptSettingSpec {
    pub script_id: String,
    pub key: String,
    pub label: String,
    pub kind: ScriptSettingKind,
    pub default_value: ScriptSettingValue,
    pub value: ScriptSettingValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptRuntimeInfo {
    pub manifest: ScriptManifest,
    pub enabled: bool,
    pub needs_reapproval: bool,
    pub running: bool,
    pub error: Option<String>,
    pub logs: Vec<String>,
    pub actions: Vec<ScriptActionSpec>,
    pub settings: Vec<ScriptSettingSpec>,
    pub status_badge: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptManagerUiSnapshot {
    pub scripts: Vec<ScriptRuntimeInfo>,
    pub actions: Vec<ScriptActionSpec>,
    pub status_badge: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_manifest_extracts_metadata_and_normalizes_lists() {
        let source = r#"
// @name Night Mode EQ
// @version 1.2.0
// @author True Shuffle
// @description Applies Late Night EQ after dark.
// @permissions ui:actions, audio:write, playback:read, audio:write, unknown:perm
// @connect API.Example.com, lyrics.ovh, api.example.com, *.bad.com, localhost

sc.log("loaded");
// @name Should Not Override
"#;
        let manifest = parse_manifest(
            "night mode eq!",
            source,
            PathBuf::from("scripts/night-mode-eq.js"),
        );

        assert_eq!(manifest.id, "night-mode-eq");
        assert_eq!(manifest.file_name, "night-mode-eq.js");
        assert_eq!(manifest.name, "Night Mode EQ");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.author, "True Shuffle");
        assert_eq!(manifest.description, "Applies Late Night EQ after dark.");
        assert_eq!(
            manifest.permissions,
            vec![
                ScriptPermission::PlaybackRead,
                ScriptPermission::AudioWrite,
                ScriptPermission::UiActions,
            ]
        );
        assert_eq!(
            manifest.connect_domains,
            vec!["api.example.com".to_string(), "lyrics.ovh".to_string()]
        );
        assert_eq!(manifest.permissions_fingerprint.len(), 64);
    }

    #[test]
    fn validate_connect_domain_rejects_unsafe_values() {
        for bad in [
            "",
            "*",
            "*.example.com",
            "https://foo.com",
            "http://api.example.com/v1",
            "api.example.com:443",
            "api.example.com/path",
            "foo bar.com",
            "localhost",
            "sub.localhost",
            "printer.local",
            "service.internal",
            "127.0.0.1",
            "192.168.1.1",
            "127.1",
            "0x7f.0x0.0x0.0x1",
            "[::1]",
            "::1",
            "-bad.example.com",
            "bad-.example.com",
            ".example.com",
            "example.com.",
            "singlelabel",
        ] {
            assert_eq!(validate_connect_domain(bad), None, "expected reject: {bad}");
        }

        assert_eq!(
            validate_connect_domain("  API.Lyrics.OVH  "),
            Some("api.lyrics.ovh".to_string())
        );
        assert_eq!(
            validate_connect_domain("sub-1.music-api.co.uk"),
            Some("sub-1.music-api.co.uk".to_string())
        );
    }

    #[test]
    fn permissions_fingerprint_is_order_independent_and_sensitive_to_changes() {
        let a = parse_manifest(
            "demo",
            "// @permissions ui:actions, playback:read\n// @connect b.example.com, a.example.com\n",
            PathBuf::from("demo.js"),
        );
        let b = parse_manifest(
            "demo",
            "// @permissions playback:read, ui:actions\n// @connect a.example.com, b.example.com\n",
            PathBuf::from("demo.js"),
        );
        let c = parse_manifest(
            "demo",
            "// @permissions playback:read, ui:actions, net:fetch\n// @connect a.example.com, b.example.com\n",
            PathBuf::from("demo.js"),
        );
        let d = parse_manifest(
            "demo",
            "// @permissions playback:read, ui:actions\n// @connect a.example.com, c.example.com\n",
            PathBuf::from("demo.js"),
        );

        assert_eq!(a.permissions_fingerprint, b.permissions_fingerprint);
        assert_ne!(a.permissions_fingerprint, c.permissions_fingerprint);
        assert_ne!(a.permissions_fingerprint, d.permissions_fingerprint);
    }

    #[test]
    fn command_required_permissions_and_serde_roundtrip() {
        let cases = [
            (ScriptCommand::Play, ScriptPermission::PlaybackControl),
            (
                ScriptCommand::PlayPlaylist {
                    playlist_id: 42,
                    shuffle: true,
                },
                ScriptPermission::PlaybackControl,
            ),
            (
                ScriptCommand::QueuePlayNext { track_id: 99 },
                ScriptPermission::QueueWrite,
            ),
            (
                ScriptCommand::QueueOptimizeForDj,
                ScriptPermission::QueueWrite,
            ),
            (
                ScriptCommand::SetEqPreset {
                    name: "Late Night".to_string(),
                },
                ScriptPermission::AudioWrite,
            ),
            (
                ScriptCommand::SetSleepTimer { minutes: Some(30) },
                ScriptPermission::AudioWrite,
            ),
            (
                ScriptCommand::SetDjEnabled { enabled: true },
                ScriptPermission::DjSpeak,
            ),
            (
                ScriptCommand::DjSpeak {
                    text: "Next up!".to_string(),
                    voice: None,
                },
                ScriptPermission::DjSpeak,
            ),
            (
                ScriptCommand::SetTheme {
                    theme: "TokyoNight".to_string(),
                },
                ScriptPermission::ThemeWrite,
            ),
            (ScriptCommand::ResetPalette, ScriptPermission::ThemeWrite),
            (
                ScriptCommand::ShowToast {
                    message: "Hello".to_string(),
                },
                ScriptPermission::UiActions,
            ),
            (
                ScriptCommand::SetStatusBadge {
                    text: Some("EQ".to_string()),
                },
                ScriptPermission::UiActions,
            ),
        ];

        for (cmd, expected_perm) in cases {
            assert_eq!(cmd.required_permission(), expected_perm);
            let json = serde_json::to_string(&cmd).unwrap();
            let decoded: ScriptCommand = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, cmd);
        }

        let evt = ScriptEvent::SettingChanged {
            script_id: "night-mode-eq".to_string(),
            key: "start_hour".to_string(),
            value: ScriptSettingValue::Number(22.0),
        };
        let json = serde_json::to_string(&evt).unwrap();
        let decoded: ScriptEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, evt);
    }

    #[test]
    fn all_permission_keys_roundtrip() {
        let all = [
            ScriptPermission::PlaybackRead,
            ScriptPermission::PlaybackControl,
            ScriptPermission::QueueRead,
            ScriptPermission::QueueWrite,
            ScriptPermission::AudioWrite,
            ScriptPermission::LibraryRead,
            ScriptPermission::DjSpeak,
            ScriptPermission::ThemeWrite,
            ScriptPermission::UiActions,
            ScriptPermission::UiClipboard,
            ScriptPermission::Storage,
            ScriptPermission::NetFetch,
        ];
        for perm in all {
            assert_eq!(ScriptPermission::parse_key(perm.as_key()), Some(perm));
            assert!(!perm.display_label().is_empty());
            let json = serde_json::to_string(&perm).unwrap();
            assert_eq!(json, format!("\"{}\"", perm.as_key()));
            let decoded: ScriptPermission = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, perm);
        }
        assert_eq!(ScriptPermission::parse_key("invalid"), None);
        assert!(serde_json::from_str::<ScriptPermission>("\"invalid\"").is_err());
    }

    #[test]
    fn validate_script_shortcut_canonicalizes_and_rejects_reserved_or_invalid() {
        assert_eq!(
            validate_script_shortcut("ctrl+shift+d"),
            Some("Ctrl+Shift+D".to_string())
        );
        assert_eq!(
            validate_script_shortcut("  shift + ALT + f9 "),
            Some("Alt+Shift+F9".to_string())
        );
        assert_eq!(
            validate_script_shortcut("control+0"),
            Some("Ctrl+0".to_string())
        );
        assert_eq!(
            validate_script_shortcut("ctrl+shift+c"),
            Some("Ctrl+Shift+C".to_string())
        );
        assert_eq!(
            validate_script_shortcut("ctrl+alt+shift+f12"),
            Some("Ctrl+Alt+Shift+F12".to_string())
        );

        for bad in [
            "",
            "d",
            "F5",
            "shift+d",
            "shift+f1",
            "ctrl+",
            "+d",
            "ctrl+ctrl+d",
            "alt+alt+a",
            "ctrl+d+e",
            "meta+d",
            "super+d",
            "ctrl+space",
            "ctrl+f0",
            "ctrl+f01",
            "ctrl+f13",
            "ctrl+c",
            "CTRL+V",
            "ctrl+x",
            "ctrl+a",
            "ctrl+k",
            "ctrl+f",
            "ctrl+b",
            "ctrl+z",
            "ctrl+y",
            "ctrl+w",
            "ctrl+q",
            "alt+f4",
        ] {
            assert_eq!(
                validate_script_shortcut(bad),
                None,
                "expected reject for shortcut: {bad}"
            );
        }
    }

    #[test]
    fn v2_commands_events_and_snapshot_roundtrip() {
        let cmds = [
            (
                ScriptCommand::QueueAppend {
                    track_ids: vec![1, 2, 3],
                },
                ScriptPermission::QueueWrite,
            ),
            (
                ScriptCommand::QueueMergePlaylist { playlist_id: 9 },
                ScriptPermission::QueueWrite,
            ),
            (
                ScriptCommand::QueueJumpTo { index: 4 },
                ScriptPermission::QueueWrite,
            ),
            (
                ScriptCommand::LibrarySearch {
                    request_id: "req-1".to_string(),
                    query: "synthwave".to_string(),
                    limit: Some(10),
                },
                ScriptPermission::LibraryRead,
            ),
            (
                ScriptCommand::LibraryLoadPlaylist { playlist_id: 77 },
                ScriptPermission::LibraryRead,
            ),
            (
                ScriptCommand::SaveEqPreset {
                    name: "Club".to_string(),
                    bands_db: [3.0, 1.5, 0.0, 1.0, 2.5],
                },
                ScriptPermission::AudioWrite,
            ),
            (
                ScriptCommand::SetCrossfadeAdvanced {
                    enabled: Some(true),
                    duration_secs: Some(6.0),
                    curve: Some("equal_power".to_string()),
                    split_enabled: Some(true),
                    fade_in_secs: Some(4.0),
                    fade_out_secs: Some(6.0),
                },
                ScriptPermission::AudioWrite,
            ),
            (ScriptCommand::DjExpandQueue, ScriptPermission::DjSpeak),
            (
                ScriptCommand::SetDjVoiceEnabled { enabled: true },
                ScriptPermission::DjSpeak,
            ),
            (
                ScriptCommand::SetDjTalkFrequency {
                    frequency: "often".to_string(),
                },
                ScriptPermission::DjSpeak,
            ),
            (
                ScriptCommand::SetDjVoiceVolume { volume: 0.85 },
                ScriptPermission::DjSpeak,
            ),
            (
                ScriptCommand::CopyToClipboard {
                    text: "Artist - Title".to_string(),
                },
                ScriptPermission::UiClipboard,
            ),
            (
                ScriptCommand::Navigate {
                    target: "studio".to_string(),
                },
                ScriptPermission::UiActions,
            ),
            (ScriptCommand::ToggleMiniPlayer, ScriptPermission::UiActions),
            (
                ScriptCommand::SetMiniPlayer { open: true },
                ScriptPermission::UiActions,
            ),
            (ScriptCommand::ToggleQueuePanel, ScriptPermission::UiActions),
            (
                ScriptCommand::SetQueuePanel { open: false },
                ScriptPermission::UiActions,
            ),
        ];

        for (cmd, perm) in cmds {
            assert_eq!(cmd.required_permission(), perm);
            let json = serde_json::to_string(&cmd).unwrap();
            let decoded: ScriptCommand = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, cmd);
        }

        let sample_track = ScriptTrackInfo {
            id: 55,
            title: "Wave".to_string(),
            artist: "DJ".to_string(),
            tags: vec!["ambient".to_string(), "deep house".to_string()],
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
            waveform_url: Some("https://wave.sndcdn.com/abc.json".to_string()),
            ..Default::default()
        };
        let events = [
            ScriptEvent::TrackChanged {
                track: Some(sample_track.clone()),
            },
            ScriptEvent::TrackEnded {
                track: sample_track.clone(),
                completed: true,
                skipped: false,
                listened_secs: 182.4,
            },
            ScriptEvent::PlaybackStateChanged { playing: true },
            ScriptEvent::TrackProgress {
                position_secs: 10.0,
                duration_secs: 100.0,
            },
            ScriptEvent::QueueChanged {
                len: 3,
                current_index: Some(1),
            },
            ScriptEvent::VolumeChanged {
                volume: 0.8,
                muted: false,
            },
            ScriptEvent::AudioSettingsChanged {
                eq: ScriptEqInfo::default(),
                crossfade: ScriptCrossfadeInfo {
                    enabled: true,
                    duration_secs: 5.0,
                    curve: "equal_power".to_string(),
                    fade_in_secs: 4.0,
                    fade_out_secs: 5.0,
                    split_enabled: true,
                },
                auto_level_enabled: true,
            },
            ScriptEvent::AudioLevels {
                levels: ScriptAudioLevels {
                    peak_left: 0.7,
                    peak_right: 0.65,
                    rms_left: 0.3,
                    rms_right: 0.28,
                    integrated_lufs: Some(-14.2),
                    auto_level_gain_db: Some(0.2),
                },
            },
            ScriptEvent::DjSpoke {
                text: "Next track!".to_string(),
                voice: "alloy".to_string(),
                track_id: Some(55),
            },
            ScriptEvent::SearchResults {
                request_id: "req-42".to_string(),
                query: "wave".to_string(),
                tracks: vec![sample_track.clone()],
                error: None,
            },
            ScriptEvent::ThemeChanged {
                theme: "midnight".to_string(),
            },
            ScriptEvent::ActionTriggered {
                script_id: "s".to_string(),
                action_id: "a".to_string(),
                track_id: None,
            },
            ScriptEvent::HotkeyTriggered {
                script_id: "s".to_string(),
                action_id: "a".to_string(),
                shortcut: "Ctrl+Shift+C".to_string(),
            },
            ScriptEvent::SettingChanged {
                script_id: "s".to_string(),
                key: "k".to_string(),
                value: ScriptSettingValue::Bool(true),
            },
        ];

        for evt in events {
            let val = serde_json::to_value(&evt).unwrap();
            assert_eq!(val.get("event").and_then(|v| v.as_str()), Some(evt.event_name()));
            let decoded: ScriptEvent = serde_json::from_value(val).unwrap();
            assert_eq!(decoded, evt);
        }

        let mut snap = ScriptStateSnapshot::default();
        snap.waveform = vec![0.1, 0.5, 0.9];
        snap.playlist_tracks.insert(7, vec![sample_track]);
        snap.top_tracks.push(ScriptTopTrackStat {
            track_id: 55,
            title: "Wave".to_string(),
            artist: "DJ".to_string(),
            play_count: 10,
            total_played_ms: 600_000,
            permalink_url: Some("https://soundcloud.com/dj/wave".to_string()),
        });
        let snap_json = serde_json::to_string(&snap).unwrap();
        let snap_decoded: ScriptStateSnapshot = serde_json::from_str(&snap_json).unwrap();
        assert_eq!(snap_decoded, snap);
        assert_eq!(SCRIPT_API_VERSION, "2.1");
    }

    #[test]
    fn sanitize_script_id_prefixes_windows_reserved_names_and_caps_length() {
        for (raw, expected) in [
            ("con", "script-con"),
            ("CON", "script-CON"),
            ("_aux_", "script-aux"),
            ("nul", "script-nul"),
            ("prn", "script-prn"),
            ("com1", "script-com1"),
            ("COM9", "script-COM9"),
            ("lpt1", "script-lpt1"),
            ("LPT9", "script-LPT9"),
            ("---", "script"),
        ] {
            let id = sanitize_script_id(raw);
            assert_eq!(id, expected, "unexpected id for raw={raw:?}");
            assert_eq!(
                crate::storage::sanitize_script_id(&id).as_deref(),
                Some(id.as_str()),
                "storage must accept protocol-sanitized id {id:?}"
            );
        }

        let long_id = sanitize_script_id(&"a".repeat(80));
        assert_eq!(long_id.len(), crate::storage::MAX_SCRIPT_ID_LEN);
        assert_eq!(
            crate::storage::sanitize_script_id(&long_id).as_deref(),
            Some(long_id.as_str())
        );

        let trailing_sep = format!("{}----", "b".repeat(62));
        let truncated = sanitize_script_id(&trailing_sep);
        assert_eq!(truncated.len(), 62);
        assert_eq!(
            crate::storage::sanitize_script_id(&truncated).as_deref(),
            Some(truncated.as_str())
        );
    }
}
