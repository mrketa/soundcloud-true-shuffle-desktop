use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TransitionDspFx {
    #[default]
    GainOnly,
    BassSwap,
    HighPassRise,
    HighPassSurge,
    LowPassMelt,
    ReverbAfterglow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MixTransitionStyle {
    #[default]
    Auto,
    Fade,
    Rise,
    Blend,
    Wave,
    Melt,
    Slam,
    Dissolve,
    Surge,
    Afterglow,
    None,
}

impl MixTransitionStyle {
    pub const fn all() -> &'static [MixTransitionStyle] {
        &[
            Self::Auto,
            Self::Fade,
            Self::Rise,
            Self::Blend,
            Self::Wave,
            Self::Melt,
            Self::Slam,
            Self::Dissolve,
            Self::Surge,
            Self::Afterglow,
            Self::None,
        ]
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Fade => "Fade",
            Self::Rise => "Rise",
            Self::Blend => "Blend",
            Self::Wave => "Wave",
            Self::Melt => "Melt",
            Self::Slam => "Slam",
            Self::Dissolve => "Dissolve",
            Self::Surge => "Surge",
            Self::Afterglow => "Afterglow",
            Self::None => "No transition",
        }
    }

    pub const fn is_enabled_style(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const fn dsp_fx(self) -> TransitionDspFx {
        match self {
            Self::Blend => TransitionDspFx::BassSwap,
            Self::Rise => TransitionDspFx::HighPassRise,
            Self::Surge => TransitionDspFx::HighPassSurge,
            Self::Melt => TransitionDspFx::LowPassMelt,
            Self::Afterglow => TransitionDspFx::ReverbAfterglow,
            Self::Auto | Self::Fade | Self::Wave | Self::Slam | Self::Dissolve | Self::None => {
                TransitionDspFx::GainOnly
            }
        }
    }

    pub fn default_curve(self) -> CrossfadeCurve {
        match self {
            Self::Auto | Self::Fade | Self::None => CrossfadeCurve::Smooth,
            Self::Blend => CrossfadeCurve::Dj,
            Self::Rise => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.35, 0.05),
                out_p2: (0.75, 0.85),
                in_p1: (0.20, 0.02),
                in_p2: (0.55, 0.92),
            },
            Self::Wave => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.25, 0.35),
                out_p2: (0.65, 0.95),
                in_p1: (0.35, 0.05),
                in_p2: (0.75, 0.65),
            },
            Self::Melt => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.45, 0.05),
                out_p2: (0.65, 0.95),
                in_p1: (0.35, 0.05),
                in_p2: (0.55, 0.95),
            },
            Self::Slam => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.78, 0.02),
                out_p2: (0.94, 0.35),
                in_p1: (0.04, 0.65),
                in_p2: (0.16, 0.98),
            },
            Self::Dissolve => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.15, 0.35),
                out_p2: (0.55, 0.98),
                in_p1: (0.45, 0.02),
                in_p2: (0.85, 0.70),
            },
            Self::Surge => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.55, 0.05),
                out_p2: (0.88, 0.30),
                in_p1: (0.15, 0.10),
                in_p2: (0.45, 0.98),
            },
            Self::Afterglow => CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.18, 0.45),
                out_p2: (0.50, 0.98),
                in_p1: (0.25, 0.08),
                in_p2: (0.65, 0.95),
            },
        }
    }

    pub fn effective_duration_secs(self, base_secs: f32) -> f32 {
        let base = if base_secs.is_finite() {
            base_secs.clamp(0.5, 15.0)
        } else {
            4.0
        };
        match self {
            Self::None => 0.0,
            Self::Slam => base.min(1.1).clamp(0.35, 1.1),
            Self::Fade | Self::Auto => base,
            Self::Rise => (base * 1.15).clamp(2.0, 12.0),
            Self::Wave => (base * 1.2).clamp(2.5, 12.0),
            Self::Surge => (base * 1.3).clamp(3.0, 12.0),
            Self::Dissolve => (base * 1.35).clamp(3.0, 14.0),
            Self::Melt => (base * 1.4).clamp(3.5, 14.0),
            Self::Afterglow => (base * 1.45).clamp(3.5, 14.0),
            Self::Blend => (base * 1.5).clamp(4.0, 14.0),
        }
    }
}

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

pub(crate) fn deserialize_crossfade_curve_or_default<'de, D>(
    deserializer: D,
) -> Result<CrossfadeCurve, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct CustomBezierFields {
        linked: bool,
        out_p1: (f32, f32),
        out_p2: (f32, f32),
        in_p1: (f32, f32),
        in_p2: (f32, f32),
    }

    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = CrossfadeCurve;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a crossfade curve variant or fallback value")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<CrossfadeCurve, E> {
            Ok(match v {
                "Smooth" => CrossfadeCurve::Smooth,
                "Clean" => CrossfadeCurve::Clean,
                "Dj" => CrossfadeCurve::Dj,
                _ => CrossfadeCurve::default(),
            })
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<CrossfadeCurve, A::Error> {
            let mut result = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "CustomBezier" && result.is_none() {
                    let fields = map.next_value::<CustomBezierFields>().unwrap_or_default();
                    result = Some(CrossfadeCurve::CustomBezier {
                        linked: fields.linked,
                        out_p1: fields.out_p1,
                        out_p2: fields.out_p2,
                        in_p1: fields.in_p1,
                        in_p2: fields.in_p2,
                    });
                } else {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(result.unwrap_or_default())
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            d: D2,
        ) -> Result<CrossfadeCurve, D2::Error> {
            d.deserialize_any(self)
        }

        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<CrossfadeCurve, E> {
            Ok(CrossfadeCurve::default())
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<CrossfadeCurve, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(CrossfadeCurve::default())
        }
    }

    deserializer.deserialize_any(Visitor)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    #[serde(default, deserialize_with = "deserialize_crossfade_curve_or_default")]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DjVoiceId {
    Ben,
    #[default]
    Xavier,
    Maya,
    Bella,
    Cole,
    Puck,
    Emma,
    George,
}

impl DjVoiceId {
    pub const fn all() -> &'static [DjVoiceId] {
        &[
            DjVoiceId::Ben,
            DjVoiceId::Xavier,
            DjVoiceId::Maya,
            DjVoiceId::Bella,
            DjVoiceId::Cole,
            DjVoiceId::Puck,
            DjVoiceId::Emma,
            DjVoiceId::George,
        ]
    }

    pub const fn id(self) -> &'static str {
        match self {
            DjVoiceId::Ben => "am_ben",
            DjVoiceId::Xavier => "am_michael",
            DjVoiceId::Maya => "af_heart",
            DjVoiceId::Bella => "af_bella",
            DjVoiceId::Cole => "am_fenrir",
            DjVoiceId::Puck => "am_puck",
            DjVoiceId::Emma => "bf_emma",
            DjVoiceId::George => "bm_george",
        }
    }

    pub const fn host_name(self) -> &'static str {
        match self {
            DjVoiceId::Ben => "Ben",
            DjVoiceId::Xavier => "Xavier",
            DjVoiceId::Maya => "Maya",
            DjVoiceId::Bella => "Bella",
            DjVoiceId::Cole => "Cole",
            DjVoiceId::Puck => "Puck",
            DjVoiceId::Emma => "Emma",
            DjVoiceId::George => "George",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            DjVoiceId::Ben => "Ben · US Studio Radio",
            DjVoiceId::Xavier => "Xavier · US Laid-back Host",
            DjVoiceId::Maya => "Maya · US Warm & Smooth",
            DjVoiceId::Bella => "Bella · US Expressive",
            DjVoiceId::Cole => "Cole · US Deep Studio",
            DjVoiceId::Puck => "Puck · US Upbeat",
            DjVoiceId::Emma => "Emma · UK Radio Host",
            DjVoiceId::George => "George · UK Classic",
        }
    }

    pub const fn is_british(self) -> bool {
        matches!(self, DjVoiceId::Emma | DjVoiceId::George)
    }

    pub const fn uses_warm_radio_dsp(self) -> bool {
        matches!(self, DjVoiceId::Ben)
    }

    pub const fn kokoro_speed_prior(self) -> f32 {
        match self {
            DjVoiceId::Ben => 1.09,
            DjVoiceId::Xavier | DjVoiceId::Cole | DjVoiceId::George => 1.08,
            DjVoiceId::Maya => 1.06,
            DjVoiceId::Bella | DjVoiceId::Puck | DjVoiceId::Emma => 1.05,
        }
    }

    pub const fn kokoro_voice_blend(self) -> &'static [(&'static str, f32)] {
        match self {
            DjVoiceId::Ben => &[("am_puck", 0.55), ("am_michael", 0.38), ("am_fenrir", 0.07)],
            DjVoiceId::Xavier => &[("am_michael", 1.0)],
            DjVoiceId::Maya => &[("af_heart", 1.0)],
            DjVoiceId::Bella => &[("af_bella", 1.0)],
            DjVoiceId::Cole => &[("am_fenrir", 1.0)],
            DjVoiceId::Puck => &[("am_puck", 1.0)],
            DjVoiceId::Emma => &[("bf_emma", 1.0)],
            DjVoiceId::George => &[("bm_george", 1.0)],
        }
    }

    pub const fn lite_voice_key(self) -> &'static str {
        match self {
            DjVoiceId::Ben => "expr-voice-4-m",
            DjVoiceId::Xavier => "expr-voice-2-m",
            DjVoiceId::Maya => "expr-voice-3-f",
            DjVoiceId::Bella => "expr-voice-2-f",
            DjVoiceId::Cole => "expr-voice-3-m",
            DjVoiceId::Puck => "expr-voice-4-m",
            DjVoiceId::Emma => "expr-voice-4-f",
            DjVoiceId::George => "expr-voice-5-m",
        }
    }

    pub const fn lite_voice_blend(self) -> &'static [(&'static str, f32)] {
        match self {
            DjVoiceId::Ben => &[("expr-voice-4-m", 0.65), ("expr-voice-2-m", 0.35)],
            DjVoiceId::Xavier => &[("expr-voice-2-m", 1.0)],
            DjVoiceId::Maya => &[("expr-voice-3-f", 1.0)],
            DjVoiceId::Bella => &[("expr-voice-2-f", 1.0)],
            DjVoiceId::Cole => &[("expr-voice-3-m", 1.0)],
            DjVoiceId::Puck => &[("expr-voice-4-m", 1.0)],
            DjVoiceId::Emma => &[("expr-voice-4-f", 1.0)],
            DjVoiceId::George => &[("expr-voice-5-m", 1.0)],
        }
    }

    pub const fn lite_speed_prior(self) -> f32 {
        match self {
            DjVoiceId::Ben => 1.16,
            DjVoiceId::Xavier | DjVoiceId::George => 1.14,
            DjVoiceId::Cole => 1.13,
            DjVoiceId::Maya | DjVoiceId::Bella | DjVoiceId::Puck | DjVoiceId::Emma => 1.12,
        }
    }

    pub const fn supertonic_voice_key(self) -> &'static str {
        match self {
            DjVoiceId::Ben => "M1",
            DjVoiceId::Xavier => "M1",
            DjVoiceId::Maya => "F1",
            DjVoiceId::Bella => "F2",
            DjVoiceId::Cole => "M2",
            DjVoiceId::Puck => "M3",
            DjVoiceId::Emma => "F3",
            DjVoiceId::George => "M4",
        }
    }

    pub const fn supertonic_voice_blend(self) -> &'static [(&'static str, f32)] {
        match self {
            DjVoiceId::Ben => &[("M1", 0.58), ("M3", 0.24), ("M5", 0.18)],
            DjVoiceId::Xavier => &[("M1", 1.0)],
            DjVoiceId::Maya => &[("F1", 1.0)],
            DjVoiceId::Bella => &[("F2", 1.0)],
            DjVoiceId::Cole => &[("M2", 1.0)],
            DjVoiceId::Puck => &[("M3", 1.0)],
            DjVoiceId::Emma => &[("F3", 1.0)],
            DjVoiceId::George => &[("M4", 1.0)],
        }
    }

    pub const fn supertonic_speed_prior(self) -> f32 {
        match self {
            DjVoiceId::Ben => 1.08,
            DjVoiceId::Xavier | DjVoiceId::Maya | DjVoiceId::Cole => 1.05,
            DjVoiceId::Bella | DjVoiceId::Emma | DjVoiceId::George => 1.04,
            DjVoiceId::Puck => 1.07,
        }
    }

    pub fn from_id(raw: &str) -> Self {
        match raw.trim() {
            "am_ben" | "ben" => DjVoiceId::Ben,
            "af_heart" => DjVoiceId::Maya,
            "af_bella" => DjVoiceId::Bella,
            "am_fenrir" => DjVoiceId::Cole,
            "am_puck" => DjVoiceId::Puck,
            "bf_emma" => DjVoiceId::Emma,
            "bm_george" => DjVoiceId::George,
            _ => DjVoiceId::Xavier,
        }
    }
}

impl std::fmt::Display for DjVoiceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DjVoiceModel {
    /// High-spec PCs: Supertonic 3 (44.1 kHz studio flow-matching, ~380 MB)
    UltraStudio,
    /// Mid-spec PCs (default): Kokoro 82M INT8 (24 kHz, ~88 MB)
    #[default]
    StudioHd,
    /// Low-spec PCs: KittenTTS Nano INT8 (24 kHz, ~26 MB)
    FastLite,
}

impl DjVoiceModel {
    pub const fn all() -> &'static [DjVoiceModel] {
        &[
            DjVoiceModel::UltraStudio,
            DjVoiceModel::StudioHd,
            DjVoiceModel::FastLite,
        ]
    }

    pub const fn cli_arg(self) -> &'static str {
        match self {
            DjVoiceModel::UltraStudio => "ultra-studio",
            DjVoiceModel::StudioHd => "studio-hd",
            DjVoiceModel::FastLite => "fast-lite",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            DjVoiceModel::UltraStudio => "Ultra · 44kHz (~380 MB)",
            DjVoiceModel::StudioHd => "Balanced · HD (~88 MB)",
            DjVoiceModel::FastLite => "Lite · Fast (~26 MB)",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            DjVoiceModel::UltraStudio => "Supertonic 3 · High-Spec PC (44.1 kHz)",
            DjVoiceModel::StudioHd => "Kokoro 82M · Mid-Spec PC",
            DjVoiceModel::FastLite => "KittenTTS Nano · Low-Spec PC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DjTalkFrequency {
    #[default]
    EverySet,
    Relaxed,
    Minimal,
}

impl DjTalkFrequency {
    pub const fn all() -> &'static [DjTalkFrequency] {
        &[
            DjTalkFrequency::EverySet,
            DjTalkFrequency::Relaxed,
            DjTalkFrequency::Minimal,
        ]
    }

    pub const fn label(self) -> &'static str {
        match self {
            DjTalkFrequency::EverySet => "Every set",
            DjTalkFrequency::Relaxed => "Relaxed",
            DjTalkFrequency::Minimal => "Minimal",
        }
    }

    pub const fn tracks_per_announcement(&self) -> Option<usize> {
        match self {
            DjTalkFrequency::EverySet => Some(3),
            DjTalkFrequency::Relaxed => Some(6),
            DjTalkFrequency::Minimal => None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dj_voice_ben_and_blend_weights_are_valid() {
        assert_eq!(DjVoiceId::from_id("am_ben"), DjVoiceId::Ben);
        assert_eq!(DjVoiceId::from_id("ben"), DjVoiceId::Ben);
        assert_eq!(DjVoiceId::default(), DjVoiceId::Xavier);
        assert!(DjVoiceId::Ben.uses_warm_radio_dsp());
        assert!(!DjVoiceId::Xavier.uses_warm_radio_dsp());

        for &v in DjVoiceId::all() {
            for (name, blend) in [
                ("supertonic", v.supertonic_voice_blend()),
                ("kokoro", v.kokoro_voice_blend()),
                ("lite", v.lite_voice_blend()),
            ] {
                assert!(!blend.is_empty(), "{v:?} {name} blend must not be empty");
                let mut sum = 0.0_f32;
                for &(_key, w) in blend {
                    assert!(w > 0.0 && w.is_finite(), "{v:?} {name} weight invalid: {w}");
                    sum += w;
                }
                assert!(
                    (sum - 1.0).abs() < 1e-4,
                    "{v:?} {name} blend weights sum to {sum}, expected 1.0"
                );
            }
        }
    }

    #[test]
    fn mix_transition_style_metadata_curves_and_durations() {
        let all = MixTransitionStyle::all();
        assert_eq!(all.len(), 11);
        assert_eq!(MixTransitionStyle::default(), MixTransitionStyle::Auto);

        let mut labels = std::collections::HashSet::new();
        for &style in all {
            assert!(labels.insert(style.label()), "duplicate label for {style:?}");
            assert_eq!(style.is_enabled_style(), style != MixTransitionStyle::None);
            let dur = style.effective_duration_secs(4.0);
            assert!(dur.is_finite());
            if style == MixTransitionStyle::None {
                assert_eq!(dur, 0.0);
            } else {
                assert!(dur > 0.0);
            }
            let _ = style.default_curve();
        }

        assert_eq!(MixTransitionStyle::None.label(), "No transition");
        assert_eq!(MixTransitionStyle::Blend.dsp_fx(), TransitionDspFx::BassSwap);
        assert_eq!(MixTransitionStyle::Rise.dsp_fx(), TransitionDspFx::HighPassRise);
        assert_eq!(MixTransitionStyle::Surge.dsp_fx(), TransitionDspFx::HighPassSurge);
        assert_eq!(MixTransitionStyle::Melt.dsp_fx(), TransitionDspFx::LowPassMelt);
        assert_eq!(MixTransitionStyle::Afterglow.dsp_fx(), TransitionDspFx::ReverbAfterglow);
        assert_eq!(MixTransitionStyle::Fade.dsp_fx(), TransitionDspFx::GainOnly);

        assert_eq!(MixTransitionStyle::Blend.default_curve(), CrossfadeCurve::Dj);
        assert_eq!(MixTransitionStyle::Fade.default_curve(), CrossfadeCurve::Smooth);
        assert!((MixTransitionStyle::Slam.effective_duration_secs(6.0) - 1.1).abs() < 1e-6);
        assert!((MixTransitionStyle::Slam.effective_duration_secs(0.1) - 0.5).abs() < 1e-6);
        assert!((MixTransitionStyle::Fade.effective_duration_secs(f32::NAN) - 4.0).abs() < 1e-6);
    }
}
