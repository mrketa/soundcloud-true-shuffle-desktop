use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::PathBuf;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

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

/// Sanitizes an arbitrary filename stem into a safe script ID using `[a-zA-Z0-9_-]`.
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
    if trimmed.is_empty() {
        "script".to_string()
    } else {
        trimmed.to_string()
    }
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
pub struct ScriptEqInfo {
    pub enabled: bool,
    pub bands_db: [f32; 5],
    pub active_preset: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptCrossfadeInfo {
    pub enabled: bool,
    pub duration_secs: f32,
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum ScriptEvent {
    TrackChanged {
        track: Option<ScriptTrackInfo>,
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
    ThemeChanged {
        theme: String,
    },
    ActionTriggered {
        script_id: String,
        action_id: String,
        track_id: Option<u64>,
    },
    SettingChanged {
        script_id: String,
        key: String,
        value: ScriptSettingValue,
    },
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
    SetCrossfade {
        enabled: bool,
        duration_secs: Option<f32>,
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
            | Self::QueueMove { .. }
            | Self::QueueRemove { .. }
            | Self::QueueClear
            | Self::QueueSetOrder { .. }
            | Self::QueueOptimizeForDj => ScriptPermission::QueueWrite,

            Self::SetEqEnabled { .. }
            | Self::SetEqBands { .. }
            | Self::SetEqPreset { .. }
            | Self::SetCrossfade { .. }
            | Self::SetAutoLevel { .. }
            | Self::SetSleepTimer { .. }
            | Self::SelectOutputDevice { .. } => ScriptPermission::AudioWrite,

            Self::SetDjEnabled { .. }
            | Self::SetDjArchetype { .. }
            | Self::DjSpeak { .. } => ScriptPermission::DjSpeak,

            Self::SetTheme { .. }
            | Self::SetCustomPalette { .. }
            | Self::ResetPalette => ScriptPermission::ThemeWrite,

            Self::ShowToast { .. } | Self::SetStatusBadge { .. } => ScriptPermission::UiActions,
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
}
