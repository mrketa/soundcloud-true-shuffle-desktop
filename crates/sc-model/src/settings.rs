use serde::{Deserialize, Serialize};

use crate::audio::{CrossfadeCurve, EqSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    TrueShuffleDark,
    SoundCloudOrange,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub drm_policy: DrmPolicy,
    pub volume: f32,
    pub crossfade_enabled: bool,
    pub crossfade_duration_secs: f32,
    pub crossfade_curve: CrossfadeCurve,
    pub auto_level_enabled: bool,
    pub eq: EqSettings,
    pub tray_on_close: bool,
    #[serde(default = "default_true")]
    pub global_hotkeys_enabled: bool,
    #[serde(default)]
    pub autostart_enabled: bool,
    #[serde(default)]
    pub discord_rpc_enabled: bool,
    pub preferred_output_device: Option<String>,
    pub artwork_cache_max_mb: u64,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::TrueShuffleDark,
            drm_policy: DrmPolicy::SkipInShuffle,
            volume: 0.75,
            crossfade_enabled: true,
            crossfade_duration_secs: 4.0,
            crossfade_curve: CrossfadeCurve::Smooth,
            auto_level_enabled: true,
            eq: EqSettings::default(),
            tray_on_close: true,
            global_hotkeys_enabled: true,
            autostart_enabled: false,
            discord_rpc_enabled: false,
            preferred_output_device: None,
            artwork_cache_max_mb: 150,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_settings_serde_roundtrip() {
        let mut settings = AppSettings::default();
        assert_eq!(settings.theme, ThemeMode::TrueShuffleDark);
        assert_eq!(settings.artwork_cache_max_mb, 150);
        settings.theme = ThemeMode::SoundCloudOrange;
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
}
