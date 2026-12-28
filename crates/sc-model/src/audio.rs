use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeckId {
    A,
    B,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CrossfadeCurve {
    Smooth,
    Clean,
    Dj,
    CustomBezier {
        linked: bool,
        out_p1: (f32, f32),
        out_p2: (f32, f32),
        in_p1: (f32, f32),
        in_p2: (f32, f32),
    },
}

impl Default for CrossfadeCurve {
    fn default() -> Self {
        Self::Smooth
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqSettings {
    pub enabled: bool,
    pub bands_db: [f32; 5],
    pub preset_name: String,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bands_db: [0.0; 5],
            preset_name: "Flat".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrossfadePreset {
    pub name: String,
    pub curve: CrossfadeCurve,
}

/// 9 built-in crossfade curve presets for the Audio Studio editor.
pub fn builtin_crossfade_presets() -> Vec<CrossfadePreset> {
    vec![
        CrossfadePreset {
            name: "Smooth".to_string(),
            curve: CrossfadeCurve::Smooth,
        },
        CrossfadePreset {
            name: "Clean".to_string(),
            curve: CrossfadeCurve::Clean,
        },
        CrossfadePreset {
            name: "DJ".to_string(),
            curve: CrossfadeCurve::Dj,
        },
        CrossfadePreset {
            name: "Fast Cut".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.85, 0.05),
                out_p2: (0.95, 0.40),
                in_p1: (0.05, 0.60),
                in_p2: (0.15, 0.95),
            },
        },
        CrossfadePreset {
            name: "Slow Blend".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: true,
                out_p1: (0.45, 0.05),
                out_p2: (0.55, 0.95),
                in_p1: (0.45, 0.05),
                in_p2: (0.55, 0.95),
            },
        },
        CrossfadePreset {
            name: "Early Drop".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.15, 0.55),
                out_p2: (0.40, 0.98),
                in_p1: (0.20, 0.05),
                in_p2: (0.55, 0.90),
            },
        },
        CrossfadePreset {
            name: "Late Hold".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.60, 0.02),
                out_p2: (0.88, 0.25),
                in_p1: (0.12, 0.70),
                in_p2: (0.45, 0.98),
            },
        },
        CrossfadePreset {
            name: "Punchy".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: true,
                out_p1: (0.18, 0.85),
                out_p2: (0.82, 0.15),
                in_p1: (0.18, 0.85),
                in_p2: (0.82, 0.15),
            },
        },
        CrossfadePreset {
            name: "Vinyl".to_string(),
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.35, 0.10),
                out_p2: (0.90, 0.75),
                in_p1: (0.08, 0.25),
                in_p2: (0.35, 0.92),
            },
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedEqPreset {
    pub name: String,
    pub bands_db: [f32; 5],
}

/// 6 built-in 5-band EQ presets (80 / 250 / 1k / 4k / 12k Hz).
pub fn builtin_eq_presets() -> Vec<SavedEqPreset> {
    vec![
        SavedEqPreset {
            name: "Flat".to_string(),
            bands_db: [0.0, 0.0, 0.0, 0.0, 0.0],
        },
        SavedEqPreset {
            name: "Bass Boost".to_string(),
            bands_db: [5.5, 2.5, 0.0, 0.5, 1.0],
        },
        SavedEqPreset {
            name: "Vocal".to_string(),
            bands_db: [-1.5, 0.5, 3.0, 3.5, 1.5],
        },
        SavedEqPreset {
            name: "Late Night".to_string(),
            bands_db: [2.5, 1.0, -0.5, -1.5, -2.5],
        },
        SavedEqPreset {
            name: "Electronic".to_string(),
            bands_db: [4.5, 1.5, -1.0, 2.0, 3.5],
        },
        SavedEqPreset {
            name: "Acoustic".to_string(),
            bands_db: [1.5, 1.0, 0.5, 2.0, 2.5],
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DjArchetype {
    Warmup,
    PeakEnergy,
    DeepFlow,
    Discovery,
}

impl Default for DjArchetype {
    fn default() -> Self {
        Self::DeepFlow
    }
}

impl DjArchetype {
    pub fn label(self) -> &'static str {
        match self {
            DjArchetype::Warmup => "Warmup",
            DjArchetype::PeakEnergy => "Peak Energy",
            DjArchetype::DeepFlow => "Deep Flow",
            DjArchetype::Discovery => "Discovery",
        }
    }

    pub fn all() -> &'static [DjArchetype] {
        &[
            DjArchetype::Warmup,
            DjArchetype::PeakEnergy,
            DjArchetype::DeepFlow,
            DjArchetype::Discovery,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoLevelStats {
    pub track_id: u64,
    pub integrated_lufs: f32,
    pub rms_db: f32,
    pub peak_db: f32,
    pub updated_at_unix: u64,
}
