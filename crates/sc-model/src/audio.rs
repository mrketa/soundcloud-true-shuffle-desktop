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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoLevelStats {
    pub track_id: u64,
    pub integrated_lufs: f32,
    pub rms_db: f32,
    pub peak_db: f32,
    pub updated_at_unix: u64,
}
