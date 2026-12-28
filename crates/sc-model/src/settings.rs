use serde::{Deserialize, Serialize};

use crate::audio::{CrossfadeCurve, CrossfadePreset, DjArchetype, EqSettings, SavedEqPreset};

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
    #[serde(default)]
    pub custom_crossfade_presets: Vec<CrossfadePreset>,
    pub auto_level_enabled: bool,
    pub eq: EqSettings,
    #[serde(default)]
    pub custom_eq_presets: Vec<SavedEqPreset>,
    pub tray_on_close: bool,
    #[serde(default = "default_true")]
    pub global_hotkeys_enabled: bool,
    #[serde(default)]
    pub autostart_enabled: bool,
    #[serde(default)]
    pub discord_rpc_enabled: bool,
    #[serde(default = "default_true")]
    pub live_sync_enabled: bool,
    #[serde(default)]
    pub true_dj_enabled: bool,
    #[serde(default)]
    pub dj_archetype: DjArchetype,
    #[serde(default = "default_true")]
    pub update_check_enabled: bool,
    #[serde(default)]
    pub last_update_check_unix: u64,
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
            custom_crossfade_presets: Vec::new(),
            auto_level_enabled: true,
            eq: EqSettings::default(),
            custom_eq_presets: Vec::new(),
            tray_on_close: true,
            global_hotkeys_enabled: true,
            autostart_enabled: false,
            discord_rpc_enabled: false,
            live_sync_enabled: true,
            true_dj_enabled: false,
            dj_archetype: DjArchetype::DeepFlow,
            update_check_enabled: true,
            last_update_check_unix: 0,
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
        assert_eq!(builtin_crossfade_presets().len(), 9);
        assert_eq!(builtin_eq_presets().len(), 6);

        settings.theme = ThemeMode::SoundCloudOrange;
        settings.true_dj_enabled = true;
        settings.dj_archetype = DjArchetype::PeakEnergy;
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
        assert!(decoded.custom_crossfade_presets.is_empty());
        assert!(decoded.custom_eq_presets.is_empty());
        assert!(decoded.update_check_enabled);
        assert_eq!(decoded.last_update_check_unix, 0);
    }
}
