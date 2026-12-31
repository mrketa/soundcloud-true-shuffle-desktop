use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::audio::{
    CrossfadeCurve, CrossfadePreset, DjArchetype, DjTalkFrequency, DjVoiceId, DjVoiceModel,
    EqSettings, MixTransitionStyle, SavedEqPreset,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppLanguage {
    En,
    De,
    Es,
    Fr,
    Pt,
    It,
    Pl,
    Ru,
    Tr,
    Ja,
    #[serde(other)]
    Auto,
}

impl AppLanguage {
    pub const fn all() -> &'static [AppLanguage] {
        &[
            AppLanguage::Auto,
            AppLanguage::En,
            AppLanguage::De,
            AppLanguage::Es,
            AppLanguage::Fr,
            AppLanguage::Pt,
            AppLanguage::It,
            AppLanguage::Pl,
            AppLanguage::Ru,
            AppLanguage::Tr,
            AppLanguage::Ja,
        ]
    }

    pub const fn display_name(&self) -> &'static str {
        match self {
            AppLanguage::Auto => "Auto (System)",
            AppLanguage::En => "English",
            AppLanguage::De => "Deutsch",
            AppLanguage::Es => "Español",
            AppLanguage::Fr => "Français",
            AppLanguage::Pt => "Português",
            AppLanguage::It => "Italiano",
            AppLanguage::Pl => "Polski",
            AppLanguage::Ru => "Русский",
            AppLanguage::Tr => "Türkçe",
            AppLanguage::Ja => "日本語",
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            AppLanguage::Auto => "auto",
            AppLanguage::En => "en",
            AppLanguage::De => "de",
            AppLanguage::Es => "es",
            AppLanguage::Fr => "fr",
            AppLanguage::Pt => "pt",
            AppLanguage::It => "it",
            AppLanguage::Pl => "pl",
            AppLanguage::Ru => "ru",
            AppLanguage::Tr => "tr",
            AppLanguage::Ja => "ja",
        }
    }

    pub fn from_lang_tag(tag: &str) -> Self {
        let primary = tag
            .trim()
            .split(['-', '_', '.', '@', ':'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "de" => AppLanguage::De,
            "es" => AppLanguage::Es,
            "fr" => AppLanguage::Fr,
            "pt" => AppLanguage::Pt,
            "it" => AppLanguage::It,
            "pl" => AppLanguage::Pl,
            "ru" => AppLanguage::Ru,
            "tr" => AppLanguage::Tr,
            "ja" => AppLanguage::Ja,
            _ => AppLanguage::En,
        }
    }
}

impl std::fmt::Display for AppLanguage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.display_name())
    }
}

impl Default for AppLanguage {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    TrueShuffleDark,
    LiquidGlass,
    AppleMusic,
    SpotifyDark,
    SoundCloudOrange,
    CatppuccinMocha,
    CatppuccinMacchiato,
    CatppuccinLatte,
    TokyoNight,
    Dracula,
    Nord,
    GruvboxDark,
    RosePine,
}

impl ThemeMode {
    pub const fn all() -> &'static [ThemeMode] {
        &[
            ThemeMode::TrueShuffleDark,
            ThemeMode::LiquidGlass,
            ThemeMode::AppleMusic,
            ThemeMode::SpotifyDark,
            ThemeMode::SoundCloudOrange,
            ThemeMode::CatppuccinMocha,
            ThemeMode::CatppuccinMacchiato,
            ThemeMode::CatppuccinLatte,
            ThemeMode::TokyoNight,
            ThemeMode::Dracula,
            ThemeMode::Nord,
            ThemeMode::GruvboxDark,
            ThemeMode::RosePine,
        ]
    }

    pub const fn display_name(&self) -> &'static str {
        match self {
            ThemeMode::TrueShuffleDark => "Obsidian",
            ThemeMode::LiquidGlass => "Liquid Glass",
            ThemeMode::AppleMusic => "Apple Music",
            ThemeMode::SpotifyDark => "Spotify",
            ThemeMode::SoundCloudOrange => "SoundCloud",
            ThemeMode::CatppuccinMocha => "Catppuccin Mocha",
            ThemeMode::CatppuccinMacchiato => "Catppuccin Macchiato",
            ThemeMode::CatppuccinLatte => "Catppuccin Latte",
            ThemeMode::TokyoNight => "Tokyo Night",
            ThemeMode::Dracula => "Dracula",
            ThemeMode::Nord => "Nord",
            ThemeMode::GruvboxDark => "Gruvbox Dark",
            ThemeMode::RosePine => "Rosé Pine",
        }
    }

    pub const fn is_light(&self) -> bool {
        matches!(self, ThemeMode::CatppuccinLatte)
    }
}

impl std::fmt::Display for ThemeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if matches!(self, ThemeMode::CatppuccinLatte) {
            write!(f, "Catppuccin Latte (Light)")
        } else {
            write!(f, "{}", self.display_name())
        }
    }
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::TrueShuffleDark
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DrmPolicy {
    SkipInShuffle,
    PlayPreview,
}

impl Default for DrmPolicy {
    fn default() -> Self {
        Self::SkipInShuffle
    }
}

fn default_true() -> bool {
    true
}

fn default_volume() -> f32 {
    0.55
}

fn default_crossfade_duration_secs() -> f32 {
    4.0
}

fn default_artwork_cache_max_mb() -> u64 {
    150
}

fn default_dj_voice_volume() -> f32 {
    0.95
}

fn default_script_api_port() -> u16 {
    38471
}

fn default_playback_speed() -> f32 {
    1.0
}

fn default_reverb_room() -> f32 {
    0.55
}

fn sanitize_bezier_point(p: &mut (f32, f32)) {
    p.0 = if p.0.is_finite() {
        p.0.clamp(0.0, 1.0)
    } else {
        0.5
    };
    p.1 = if p.1.is_finite() {
        p.1.clamp(0.0, 1.0)
    } else {
        0.5
    };
}

fn sanitize_crossfade_curve(curve: &mut CrossfadeCurve) {
    if let CrossfadeCurve::CustomBezier {
        out_p1,
        out_p2,
        in_p1,
        in_p2,
        ..
    } = curve
    {
        sanitize_bezier_point(out_p1);
        sanitize_bezier_point(out_p2);
        sanitize_bezier_point(in_p1);
        sanitize_bezier_point(in_p2);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AutoLevelTarget {
    /// -16 LUFS (Apple Sound Check style, maximum dynamic headroom)
    Quiet,
    /// -14 LUFS (Spotify Normal / YouTube standard)
    #[default]
    Normal,
    /// -11 LUFS (Spotify Loud / closer to raw SoundCloud loudness)
    Loud,
}

impl AutoLevelTarget {
    pub const ALL: [Self; 3] = [Self::Quiet, Self::Normal, Self::Loud];

    pub fn target_lufs(self) -> f32 {
        match self {
            Self::Quiet => -16.0,
            Self::Normal => -14.0,
            Self::Loud => -11.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "-16 LUFS",
            Self::Normal => "-14 LUFS",
            Self::Loud => "-11 LUFS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RepeatMode {
    Off,
    #[default]
    All,
    One,
}

impl RepeatMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::All => Self::One,
            Self::One => Self::Off,
            Self::Off => Self::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotkeyAction {
    PlayPause,
    NextTrack,
    PrevTrack,
    VolumeUp,
    VolumeDown,
    ToggleMute,
    OpenLikeAction,
}

impl HotkeyAction {
    pub const fn all() -> &'static [HotkeyAction] {
        &[
            Self::PlayPause,
            Self::NextTrack,
            Self::PrevTrack,
            Self::VolumeUp,
            Self::VolumeDown,
            Self::ToggleMute,
            Self::OpenLikeAction,
        ]
    }
}

fn default_hk_play_pause() -> Option<String> {
    Some("Ctrl+Alt+P".to_string())
}
fn default_hk_next_track() -> Option<String> {
    Some("Ctrl+Alt+Right".to_string())
}
fn default_hk_prev_track() -> Option<String> {
    Some("Ctrl+Alt+Left".to_string())
}
fn default_hk_volume_up() -> Option<String> {
    Some("Ctrl+Alt+Up".to_string())
}
fn default_hk_volume_down() -> Option<String> {
    Some("Ctrl+Alt+Down".to_string())
}
fn default_hk_toggle_mute() -> Option<String> {
    Some("Ctrl+Alt+M".to_string())
}
fn default_hk_open_like() -> Option<String> {
    Some("Ctrl+Alt+L".to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalHotkeyBindings {
    #[serde(default = "default_hk_play_pause")]
    pub play_pause: Option<String>,
    #[serde(default = "default_hk_next_track")]
    pub next_track: Option<String>,
    #[serde(default = "default_hk_prev_track")]
    pub prev_track: Option<String>,
    #[serde(default = "default_hk_volume_up")]
    pub volume_up: Option<String>,
    #[serde(default = "default_hk_volume_down")]
    pub volume_down: Option<String>,
    #[serde(default = "default_hk_toggle_mute")]
    pub toggle_mute: Option<String>,
    #[serde(default = "default_hk_open_like")]
    pub open_like_action: Option<String>,
}

impl Default for GlobalHotkeyBindings {
    fn default() -> Self {
        Self {
            play_pause: default_hk_play_pause(),
            next_track: default_hk_next_track(),
            prev_track: default_hk_prev_track(),
            volume_up: default_hk_volume_up(),
            volume_down: default_hk_volume_down(),
            toggle_mute: default_hk_toggle_mute(),
            open_like_action: default_hk_open_like(),
        }
    }
}

impl GlobalHotkeyBindings {
    pub fn get(&self, action: HotkeyAction) -> Option<&str> {
        match action {
            HotkeyAction::PlayPause => self.play_pause.as_deref(),
            HotkeyAction::NextTrack => self.next_track.as_deref(),
            HotkeyAction::PrevTrack => self.prev_track.as_deref(),
            HotkeyAction::VolumeUp => self.volume_up.as_deref(),
            HotkeyAction::VolumeDown => self.volume_down.as_deref(),
            HotkeyAction::ToggleMute => self.toggle_mute.as_deref(),
            HotkeyAction::OpenLikeAction => self.open_like_action.as_deref(),
        }
    }

    pub fn set(&mut self, action: HotkeyAction, binding: Option<String>) {
        let clean = binding
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        match action {
            HotkeyAction::PlayPause => self.play_pause = clean,
            HotkeyAction::NextTrack => self.next_track = clean,
            HotkeyAction::PrevTrack => self.prev_track = clean,
            HotkeyAction::VolumeUp => self.volume_up = clean,
            HotkeyAction::VolumeDown => self.volume_down = clean,
            HotkeyAction::ToggleMute => self.toggle_mute = clean,
            HotkeyAction::OpenLikeAction => self.open_like_action = clean,
        }
    }

    pub fn sanitize(&mut self) {
        for &action in HotkeyAction::all() {
            let cur = self.get(action).map(str::to_string);
            self.set(action, cur);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub theme: ThemeMode,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub language: AppLanguage,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub drm_policy: DrmPolicy,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default = "default_true")]
    pub crossfade_enabled: bool,
    #[serde(default = "default_crossfade_duration_secs")]
    pub crossfade_duration_secs: f32,
    #[serde(
        default,
        deserialize_with = "crate::audio::deserialize_crossfade_curve_or_default"
    )]
    pub crossfade_curve: CrossfadeCurve,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub mix_transition: MixTransitionStyle,
    #[serde(default)]
    pub custom_crossfade_presets: Vec<CrossfadePreset>,
    #[serde(default = "default_true")]
    pub auto_level_enabled: bool,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub auto_level_target: AutoLevelTarget,
    #[serde(default)]
    pub eq: EqSettings,
    #[serde(default)]
    pub custom_eq_presets: Vec<SavedEqPreset>,
    #[serde(default = "default_true")]
    pub tray_on_close: bool,
    #[serde(default)]
    pub low_ram_software_renderer: bool,
    #[serde(default = "default_true")]
    pub global_hotkeys_enabled: bool,
    #[serde(default)]
    pub global_hotkey_bindings: GlobalHotkeyBindings,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub repeat_mode: RepeatMode,
    #[serde(default)]
    pub autostart_enabled: bool,
    #[serde(default)]
    pub discord_rpc_enabled: bool,
    #[serde(default = "default_true")]
    pub live_sync_enabled: bool,
    #[serde(default)]
    pub true_dj_enabled: bool,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub dj_archetype: DjArchetype,
    #[serde(default)]
    pub dj_voice_enabled: bool,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub dj_voice_model: DjVoiceModel,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub dj_voice_id: DjVoiceId,
    #[serde(default = "default_dj_voice_volume")]
    pub dj_voice_volume: f32,
    #[serde(default, deserialize_with = "crate::deserialize_unit_enum_or_default")]
    pub dj_talk_frequency: DjTalkFrequency,
    #[serde(default = "default_true")]
    pub dj_radio_include_discovery: bool,
    #[serde(default)]
    pub dj_auto_skip_voice: bool,
    #[serde(default = "default_true")]
    pub update_check_enabled: bool,
    #[serde(default)]
    pub last_update_check_unix: u64,
    #[serde(default)]
    pub preferred_output_device: Option<String>,
    #[serde(default = "default_artwork_cache_max_mb")]
    pub artwork_cache_max_mb: u64,
    #[serde(default = "default_true")]
    pub drm_webview_playback_enabled: bool,
    #[serde(default)]
    pub keep_drm_engine_warm: bool,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub scripts_enabled: bool,
    #[serde(default)]
    pub enabled_scripts: HashMap<String, String>,
    #[serde(default)]
    pub script_api_server_enabled: bool,
    #[serde(default = "default_script_api_port")]
    pub script_api_port: u16,
    #[serde(default)]
    pub script_api_token: String,
    #[serde(default = "default_playback_speed")]
    pub playback_speed: f32,
    #[serde(default)]
    pub reverb_mix: f32,
    #[serde(default = "default_reverb_room")]
    pub reverb_room: f32,
    #[serde(default = "default_true")]
    pub onboarding_completed: bool,
}

impl AppSettings {
    /// Clamps numeric fields and replaces non-finite floats with safe defaults.
    pub fn sanitize(&mut self) {
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            default_volume()
        };
        self.dj_voice_volume = if self.dj_voice_volume.is_finite() {
            self.dj_voice_volume.clamp(0.20, 1.40)
        } else {
            default_dj_voice_volume()
        };
        self.crossfade_duration_secs = if self.crossfade_duration_secs.is_finite() {
            self.crossfade_duration_secs.clamp(1.0, 15.0)
        } else {
            default_crossfade_duration_secs()
        };
        for band in &mut self.eq.bands_db {
            *band = if band.is_finite() {
                band.clamp(-12.0, 12.0)
            } else {
                0.0
            };
        }
        for preset in &mut self.custom_eq_presets {
            for band in &mut preset.bands_db {
                *band = if band.is_finite() {
                    band.clamp(-12.0, 12.0)
                } else {
                    0.0
                };
            }
        }
        sanitize_crossfade_curve(&mut self.crossfade_curve);
        for preset in &mut self.custom_crossfade_presets {
            sanitize_crossfade_curve(&mut preset.curve);
        }
        self.artwork_cache_max_mb = if self.artwork_cache_max_mb == 0 {
            default_artwork_cache_max_mb()
        } else {
            self.artwork_cache_max_mb.clamp(10, 2048)
        };
        if self.script_api_port < 1024 {
            self.script_api_port = default_script_api_port();
        }
        self.playback_speed = if self.playback_speed.is_finite() {
            self.playback_speed.clamp(0.5, 1.75)
        } else {
            default_playback_speed()
        };
        self.reverb_mix = if self.reverb_mix.is_finite() {
            self.reverb_mix.clamp(0.0, 0.85)
        } else {
            0.0
        };
        self.reverb_room = if self.reverb_room.is_finite() {
            self.reverb_room.clamp(0.15, 0.95)
        } else {
            default_reverb_room()
        };
        self.preferred_output_device = self
            .preferred_output_device
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.global_hotkey_bindings.sanitize();
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::TrueShuffleDark,
            language: AppLanguage::Auto,
            drm_policy: DrmPolicy::SkipInShuffle,
            volume: 0.55,
            crossfade_enabled: true,
            crossfade_duration_secs: 4.0,
            crossfade_curve: CrossfadeCurve::Smooth,
            mix_transition: MixTransitionStyle::Auto,
            custom_crossfade_presets: Vec::new(),
            auto_level_enabled: true,
            auto_level_target: AutoLevelTarget::Normal,
            eq: EqSettings::default(),
            custom_eq_presets: Vec::new(),
            tray_on_close: true,
            low_ram_software_renderer: false,
            global_hotkeys_enabled: true,
            global_hotkey_bindings: GlobalHotkeyBindings::default(),
            repeat_mode: RepeatMode::All,
            autostart_enabled: false,
            discord_rpc_enabled: false,
            live_sync_enabled: true,
            true_dj_enabled: false,
            dj_archetype: DjArchetype::DeepFlow,
            dj_voice_enabled: false,
            dj_voice_model: DjVoiceModel::StudioHd,
            dj_voice_id: DjVoiceId::Xavier,
            dj_voice_volume: 0.95,
            dj_talk_frequency: DjTalkFrequency::EverySet,
            dj_radio_include_discovery: true,
            dj_auto_skip_voice: false,
            update_check_enabled: true,
            last_update_check_unix: 0,
            preferred_output_device: None,
            artwork_cache_max_mb: 150,
            drm_webview_playback_enabled: true,
            keep_drm_engine_warm: false,
            sidebar_collapsed: false,
            scripts_enabled: false,
            enabled_scripts: HashMap::new(),
            script_api_server_enabled: false,
            script_api_port: default_script_api_port(),
            script_api_token: String::new(),
            playback_speed: default_playback_speed(),
            reverb_mix: 0.0,
            reverb_room: default_reverb_room(),
            onboarding_completed: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlocklistKind {
    Track,
    Artist,
}

impl BlocklistKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Artist => "artist",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "track" => Some(Self::Track),
            "artist" => Some(Self::Artist),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlocklistEntry {
    pub kind: BlocklistKind,
    pub target_id: u64,
    pub label: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SavedMixSourceKind {
    Likes,
    Feed,
    Playlist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMixSource {
    pub kind: SavedMixSourceKind,
    #[serde(default)]
    pub playlist_id: Option<u64>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMix {
    pub id: i64,
    pub name: String,
    pub sources: Vec<SavedMixSource>,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueueSnapshot {
    pub track_ids: Vec<u64>,
    pub current_index: usize,
    pub shuffle_enabled: bool,
    pub history_ids: Vec<u64>,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackPlayStats {
    pub track_id: u64,
    pub play_count: u64,
    pub total_played_ms: u64,
    pub last_played_at: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningSummary {
    pub total_plays: u64,
    pub total_played_ms: u64,
    pub unique_tracks: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopTrackStat {
    pub stats: TrackPlayStats,
    pub title: Option<String>,
    pub artist: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{builtin_crossfade_presets, builtin_eq_presets};

    #[test]
    fn app_settings_serde_roundtrip() {
        let mut settings = AppSettings::default();
        assert_eq!(settings.theme, ThemeMode::TrueShuffleDark);
        assert_eq!(settings.artwork_cache_max_mb, 150);
        assert!(settings.live_sync_enabled);
        assert!(!settings.true_dj_enabled);
        assert_eq!(settings.dj_archetype, DjArchetype::DeepFlow);
        assert!(!settings.dj_voice_enabled);
        assert_eq!(settings.dj_voice_model, DjVoiceModel::StudioHd);
        assert_eq!(settings.dj_voice_id, DjVoiceId::Xavier);
        assert!((settings.dj_voice_volume - 0.95).abs() < 1e-6);
        assert_eq!(settings.dj_talk_frequency, DjTalkFrequency::EverySet);
        assert!(settings.drm_webview_playback_enabled);
        assert!(!settings.keep_drm_engine_warm);
        assert!(!settings.sidebar_collapsed);
        assert!(!settings.scripts_enabled);
        assert!(settings.enabled_scripts.is_empty());
        assert!(!settings.script_api_server_enabled);
        assert_eq!(settings.script_api_port, 38471);
        assert!(settings.script_api_token.is_empty());
        assert_eq!(builtin_crossfade_presets().len(), 9);
        assert_eq!(builtin_eq_presets().len(), 6);

        settings.theme = ThemeMode::SoundCloudOrange;
        settings.true_dj_enabled = true;
        settings.dj_archetype = DjArchetype::PeakEnergy;
        settings.drm_webview_playback_enabled = false;
        settings.keep_drm_engine_warm = true;
        settings.sidebar_collapsed = true;
        settings.scripts_enabled = true;
        settings
            .enabled_scripts
            .insert("night-mode-eq".to_string(), "abc123".to_string());
        settings.script_api_server_enabled = true;
        settings.script_api_port = 40123;
        settings.script_api_token = "tok_test_value".to_string();
        settings.custom_crossfade_presets.push(CrossfadePreset {
            name: "My Curve".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.25, 0.8),
                out_p2: (0.65, 0.1),
                in_p1: (0.2, 0.1),
                in_p2: (0.7, 0.95),
            },
        });
        settings.custom_eq_presets.push(SavedEqPreset {
            name: "Club".to_string(),
            bands_db: [5.0, 2.0, -1.0, 1.5, 3.0],
        });
        settings.crossfade_curve = CrossfadeCurve::CustomBezier {
            linked: false,
            out_p1: (0.25, 0.8),
            out_p2: (0.65, 0.1),
            in_p1: (0.2, 0.1),
            in_p2: (0.7, 0.95),
        };
        let json = serde_json::to_string(&settings).unwrap();
        let decoded: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, settings);
    }

    #[test]
    fn all_theme_modes_serde_roundtrip() {
        assert_eq!(ThemeMode::all().len(), 13);
        let mut names = std::collections::HashSet::new();
        for &mode in ThemeMode::all() {
            let json = serde_json::to_string(&mode).unwrap();
            let decoded: ThemeMode = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, mode);
            assert!(!mode.display_name().is_empty());
            assert!(!mode.to_string().is_empty());
            assert!(
                names.insert(mode.display_name()),
                "duplicate theme display_name: {}",
                mode.display_name()
            );
        }
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"LiquidGlass\"").unwrap(),
            ThemeMode::LiquidGlass
        );
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"AppleMusic\"").unwrap(),
            ThemeMode::AppleMusic
        );
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"SpotifyDark\"").unwrap(),
            ThemeMode::SpotifyDark
        );
        assert!(ThemeMode::CatppuccinLatte.is_light());
        assert!(ThemeMode::CatppuccinLatte.to_string().contains("Light"));
        assert!(!ThemeMode::TrueShuffleDark.is_light());
        assert!(!ThemeMode::LiquidGlass.is_light());
        assert!(!ThemeMode::AppleMusic.is_light());
        assert!(!ThemeMode::SpotifyDark.is_light());
    }

    #[test]
    fn onboarding_completed_defaults_true_for_upgrades_and_roundtrips_false() {
        let upgraded: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(upgraded.onboarding_completed);

        let mut fresh = AppSettings::default();
        assert!(fresh.onboarding_completed);
        fresh.onboarding_completed = false;
        let json = serde_json::to_string(&fresh).unwrap();
        let decoded: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(!decoded.onboarding_completed);
    }

    #[test]
    fn all_app_languages_serde_roundtrip_and_parse_tags() {
        assert_eq!(AppLanguage::all().len(), 11);
        for &lang in AppLanguage::all() {
            let json = serde_json::to_string(&lang).unwrap();
            let decoded: AppLanguage = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, lang);
            assert!(!lang.display_name().is_empty());
            assert!(!lang.code().is_empty());
            assert!(!lang.to_string().is_empty());
        }
        assert_eq!(serde_json::from_str::<AppLanguage>("\"xx\"").unwrap(), AppLanguage::Auto);
        assert_eq!(AppLanguage::from_lang_tag("de-DE"), AppLanguage::De);
        assert_eq!(AppLanguage::from_lang_tag("pt_BR.UTF-8"), AppLanguage::Pt);
        assert_eq!(AppLanguage::from_lang_tag("ja-JP"), AppLanguage::Ja);
        assert_eq!(AppLanguage::from_lang_tag("ru_RU"), AppLanguage::Ru);
        assert_eq!(AppLanguage::from_lang_tag("tr"), AppLanguage::Tr);
        assert_eq!(AppLanguage::from_lang_tag("ko-KR"), AppLanguage::En);
        assert_eq!(AppLanguage::from_lang_tag(""), AppLanguage::En);
    }

    #[test]
    fn old_settings_json_deserializes_with_phase5_defaults() {
        let legacy = r#"{
            "theme": "TrueShuffleDark",
            "drm_policy": "SkipInShuffle",
            "volume": 0.7,
            "crossfade_enabled": true,
            "crossfade_duration_secs": 4.0,
            "crossfade_curve": "Smooth",
            "auto_level_enabled": true,
            "eq": { "enabled": false, "bands_db": [0.0,0.0,0.0,0.0,0.0], "preset_name": "Flat" },
            "tray_on_close": true,
            "preferred_output_device": null,
            "artwork_cache_max_mb": 150
        }"#;
        let decoded: AppSettings = serde_json::from_str(legacy).unwrap();
        assert!(decoded.live_sync_enabled);
        assert!(decoded.global_hotkeys_enabled);
        assert!(!decoded.true_dj_enabled);
        assert_eq!(decoded.dj_archetype, DjArchetype::DeepFlow);
        assert!(!decoded.dj_voice_enabled);
        assert_eq!(decoded.dj_voice_model, DjVoiceModel::StudioHd);
        assert_eq!(decoded.dj_voice_id, DjVoiceId::Xavier);
        assert!((decoded.dj_voice_volume - 0.95).abs() < 1e-6);
        assert_eq!(decoded.dj_talk_frequency, DjTalkFrequency::EverySet);
        assert!(decoded.custom_crossfade_presets.is_empty());
        assert!(decoded.custom_eq_presets.is_empty());
        assert!(decoded.update_check_enabled);
        assert_eq!(decoded.last_update_check_unix, 0);
        assert!(decoded.drm_webview_playback_enabled);
        assert!(!decoded.keep_drm_engine_warm);
        assert!(!decoded.sidebar_collapsed);
        assert!(!decoded.scripts_enabled);
        assert!(decoded.enabled_scripts.is_empty());
        assert!(!decoded.script_api_server_enabled);
        assert_eq!(decoded.script_api_port, 38471);
        assert!(decoded.script_api_token.is_empty());
    }

    #[test]
    fn sanitize_clamps_out_of_range_and_non_finite_values() {
        let mut s = AppSettings {
            volume: f32::NAN,
            dj_voice_volume: f32::INFINITY,
            crossfade_duration_secs: -5.0,
            crossfade_curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (-1.0, f32::NAN),
                out_p2: (2.0, 0.4),
                in_p1: (f32::NEG_INFINITY, 1.5),
                in_p2: (0.2, 0.8),
            },
            eq: EqSettings {
                enabled: true,
                bands_db: [-20.0, f32::NAN, 18.0, f32::INFINITY, 3.0],
                preset_name: "Custom".to_string(),
            },
            artwork_cache_max_mb: 0,
            ..Default::default()
        };
        s.sanitize();
        assert!((s.volume - 0.55).abs() < 1e-6);
        assert!((s.dj_voice_volume - 0.95).abs() < 1e-6);
        assert!((s.crossfade_duration_secs - 1.0).abs() < 1e-6);
        assert_eq!(s.eq.bands_db, [-12.0, 0.0, 12.0, 0.0, 3.0]);
        assert_eq!(s.artwork_cache_max_mb, 150);
        assert_eq!(
            s.crossfade_curve,
            CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.0, 0.5),
                out_p2: (1.0, 0.4),
                in_p1: (0.5, 1.0),
                in_p2: (0.2, 0.8),
            }
        );

        s.volume = 2.0;
        s.dj_voice_volume = 0.05;
        s.crossfade_duration_secs = f32::NAN;
        s.artwork_cache_max_mb = 5;
        s.sanitize();
        assert!((s.volume - 1.0).abs() < 1e-6);
        assert!((s.dj_voice_volume - 0.20).abs() < 1e-6);
        assert!((s.crossfade_duration_secs - 4.0).abs() < 1e-6);
        assert_eq!(s.artwork_cache_max_mb, 10);

        s.artwork_cache_max_mb = 9999;
        s.script_api_port = 80;
        s.sanitize();
        assert_eq!(s.artwork_cache_max_mb, 2048);
        assert_eq!(s.script_api_port, 38471);

        s.script_api_port = 0;
        s.sanitize();
        assert_eq!(s.script_api_port, 38471);

        s.script_api_port = 1024;
        s.sanitize();
        assert_eq!(s.script_api_port, 1024);

        let partial: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(partial, AppSettings::default());
        assert!((partial.playback_speed - 1.0).abs() < 1e-6);
        assert!((partial.reverb_mix - 0.0).abs() < 1e-6);
        assert!((partial.reverb_room - 0.55).abs() < 1e-6);

        let mut fx = AppSettings {
            playback_speed: f32::NAN,
            reverb_mix: 5.0,
            reverb_room: f32::NEG_INFINITY,
            ..Default::default()
        };
        fx.sanitize();
        assert!((fx.playback_speed - 1.0).abs() < 1e-6);
        assert!((fx.reverb_mix - 0.85).abs() < 1e-6);
        assert!((fx.reverb_room - 0.55).abs() < 1e-6);

        fx.playback_speed = 0.1;
        fx.reverb_mix = -1.0;
        fx.reverb_room = 2.0;
        fx.sanitize();
        assert!((fx.playback_speed - 0.5).abs() < 1e-6);
        assert!((fx.reverb_mix - 0.0).abs() < 1e-6);
        assert!((fx.reverb_room - 0.95).abs() < 1e-6);

        fx.playback_speed = 9.0;
        fx.reverb_mix = f32::INFINITY;
        fx.reverb_room = 0.01;
        fx.preferred_output_device = Some("   \t ".to_string());
        fx.sanitize();
        assert!((fx.playback_speed - 1.75).abs() < 1e-6);
        assert!((fx.reverb_mix - 0.0).abs() < 1e-6);
        assert!((fx.reverb_room - 0.15).abs() < 1e-6);
        assert_eq!(fx.preferred_output_device, None);

        fx.preferred_output_device = Some("  Headphones  ".to_string());
        fx.sanitize();
        assert_eq!(fx.preferred_output_device.as_deref(), Some("Headphones"));
    }

    #[test]
    fn resilient_enum_and_partial_eq_and_queue_snapshot_deserialization() {
        let json = r#"{
            "theme": "FutureUnknownTheme",
            "language": "klingon",
            "drm_policy": "QuantumDrm",
            "crossfade_curve": "FutureCurve",
            "dj_archetype": "HyperDrive",
            "dj_voice_model": "UltraV9",
            "dj_voice_id": "RobotX",
            "dj_talk_frequency": "NonStop",
            "volume": 0.8,
            "eq": { "enabled": true }
        }"#;
        let decoded: AppSettings = serde_json::from_str(json).unwrap();
        assert_eq!(decoded.theme, ThemeMode::default());
        assert_eq!(decoded.language, AppLanguage::Auto);
        assert_eq!(decoded.drm_policy, DrmPolicy::default());
        assert_eq!(decoded.crossfade_curve, CrossfadeCurve::default());
        assert_eq!(decoded.dj_archetype, DjArchetype::default());
        assert_eq!(decoded.dj_voice_model, DjVoiceModel::default());
        assert_eq!(decoded.dj_voice_id, DjVoiceId::default());
        assert_eq!(decoded.dj_talk_frequency, DjTalkFrequency::default());
        assert!((decoded.volume - 0.8).abs() < 1e-6);
        assert!(decoded.eq.enabled);
        assert_eq!(decoded.eq.bands_db, [0.0; 5]);
        assert_eq!(decoded.eq.preset_name, "Flat");

        let unknown_curve_obj: AppSettings =
            serde_json::from_str(r#"{"crossfade_curve": {"FutureCurveObj": {"x": 1}}}"#).unwrap();
        assert_eq!(unknown_curve_obj.crossfade_curve, CrossfadeCurve::Smooth);

        let partial_q: QueueSnapshot = serde_json::from_str(r#"{"shuffle_enabled": true}"#).unwrap();
        assert!(partial_q.shuffle_enabled);
        assert!(partial_q.track_ids.is_empty());
        assert_eq!(partial_q.current_index, 0);
    }

    #[test]
    fn repeat_mode_cycles_and_hotkey_bindings_preserve_null_and_defaults() {
        assert_eq!(RepeatMode::All.cycle(), RepeatMode::One);
        assert_eq!(RepeatMode::One.cycle(), RepeatMode::Off);
        assert_eq!(RepeatMode::Off.cycle(), RepeatMode::All);

        let partial: AppSettings = serde_json::from_str(
            r#"{
                "repeat_mode": "One",
                "global_hotkey_bindings": {
                    "play_pause": "Ctrl+Shift+P",
                    "next_track": null,
                    "prev_track": "   "
                }
            }"#,
        )
        .unwrap();
        assert_eq!(partial.repeat_mode, RepeatMode::One);
        assert_eq!(
            partial.global_hotkey_bindings.get(HotkeyAction::PlayPause),
            Some("Ctrl+Shift+P")
        );
        assert_eq!(
            partial.global_hotkey_bindings.get(HotkeyAction::NextTrack),
            None
        );
        assert_eq!(
            partial.global_hotkey_bindings.get(HotkeyAction::VolumeUp),
            Some("Ctrl+Alt+Up")
        );
        let mut cleaned = partial.clone();
        cleaned.sanitize();
        assert_eq!(
            cleaned.global_hotkey_bindings.get(HotkeyAction::PrevTrack),
            None
        );

        let roundtrip: AppSettings =
            serde_json::from_str(&serde_json::to_string(&cleaned).unwrap()).unwrap();
        assert_eq!(roundtrip.repeat_mode, RepeatMode::One);
        assert_eq!(
            roundtrip.global_hotkey_bindings,
            cleaned.global_hotkey_bindings
        );
    }

    #[test]
    fn low_ram_software_renderer_defaults_false_and_roundtrips_true() {
        let decoded_missing: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!decoded_missing.low_ram_software_renderer);

        let mut settings = AppSettings::default();
        assert!(!settings.low_ram_software_renderer);
        settings.low_ram_software_renderer = true;
        let json = serde_json::to_string(&settings).unwrap();
        let roundtrip: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(roundtrip.low_ram_software_renderer);
    }

    #[test]
    fn mix_transition_defaults_on_missing_or_unknown_and_roundtrips_all_variants() {
        let missing: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.mix_transition, MixTransitionStyle::Auto);

        let unknown: AppSettings =
            serde_json::from_str(r#"{"mix_transition": "QuantumWarp"}"#).unwrap();
        assert_eq!(unknown.mix_transition, MixTransitionStyle::Auto);

        let null_val: AppSettings = serde_json::from_str(r#"{"mix_transition": null}"#).unwrap();
        assert_eq!(null_val.mix_transition, MixTransitionStyle::Auto);

        assert_eq!(MixTransitionStyle::all().len(), 11);
        for &style in MixTransitionStyle::all() {
            let mut s = AppSettings::default();
            s.mix_transition = style;
            let json = serde_json::to_string(&s).unwrap();
            let decoded: AppSettings = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.mix_transition, style);
        }
    }
}
