pub mod audio;
pub mod playlist;
pub mod settings;
pub mod track;
pub mod user;

pub use audio::{
    AutoLevelStats, CrossfadeCurve, CrossfadePreset, DeckId, DjArchetype, DjTalkFrequency,
    DjVoiceId, DjVoiceModel, EqSettings, MixTransitionStyle, SavedEqPreset, TransitionDspFx,
    builtin_crossfade_presets, builtin_eq_presets,
};
pub use playlist::{
    CollectionPage, Playlist, PlaylistSharing, SourceKind, extract_secret_token,
    extract_system_playlist_urn,
};
pub use settings::{
    AppLanguage, AppSettings, AutoLevelTarget, BlocklistEntry, BlocklistKind, DrmPolicy,
    GlobalHotkeyBindings, HotkeyAction, ListeningSummary, QueueSnapshot, RepeatMode, SavedMix,
    SavedMixSource, SavedMixSourceKind, ThemeMode, TopTrackStat, TrackPlayStats,
};
pub use track::{
    ParsedTrackTitle, ResolvedStream, StreamEncryption, StreamPreference, Track, TrackMedia,
    TrackUser, Transcoding, TranscodingFormat, TranscodingSummary, classify_transcoding,
    codec_priority, parse_clean_track_metadata, parse_signed_stream_expiry_ms,
};
pub use user::{ResolvedResource, UserProfile};

pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    use serde::Deserialize;
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

pub(crate) fn deserialize_u64_or_string_null_default<'de, D>(
    deserializer: D,
) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = u64;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a u64, numeric string, or null")
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<u64, E> {
            Ok(v.max(0) as u64)
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<u64, E> {
            Ok(v.trim().parse::<u64>().unwrap_or(0))
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }

        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<u64, D2::Error> {
            d.deserialize_any(self)
        }

        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<u64, E> {
            Ok(0)
        }

        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<u64, E> {
            Ok(0)
        }
    }
    deserializer.deserialize_any(Visitor)
}

pub(crate) fn deserialize_unit_enum_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::de::DeserializeOwned,
{
    struct Visitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Default + serde::de::DeserializeOwned> serde::de::Visitor<'de> for Visitor<T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an enum variant name or fallback value")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<T, E> {
            let de = serde::de::value::StrDeserializer::<serde::de::value::Error>::new(v);
            Ok(T::deserialize(de).unwrap_or_default())
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<T, D2::Error> {
            d.deserialize_any(self)
        }

        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<T, E> {
            Ok(T::default())
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<T, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(T::default())
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(T::default())
        }
    }
    deserializer.deserialize_any(Visitor(std::marker::PhantomData))
}
