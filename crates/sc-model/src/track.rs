use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

fn cf_policy_epoch_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""AWS:EpochTime"\s*:\s*(\d{10,13})"#).expect("valid regex"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamEncryption {
    Progressive,
    HlsPlain,
    HlsAes128,
    WidevineDrm,
    UnsupportedDrm,
}

impl StreamEncryption {
    pub fn is_native_playable(self) -> bool {
        matches!(
            self,
            StreamEncryption::Progressive
                | StreamEncryption::HlsPlain
                | StreamEncryption::HlsAes128
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamPreference {
    Auto,
    Progressive,
    HlsAac,
    HlsMp3,
    EncryptedHls,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TranscodingFormat {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub protocol: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub mime_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcoding {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub preset: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub quality: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub snipped: bool,
    #[serde(default)]
    pub format: Option<TranscodingFormat>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackMedia {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub transcodings: Vec<Transcoding>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackUser {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub id: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub username: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub permalink_url: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Track {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub id: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub duration: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub permalink_url: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub waveform_url: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub tag_list: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub bpm: Option<f32>,
    #[serde(default)]
    pub playback_count: Option<u64>,
    #[serde(default)]
    pub likes_count: Option<u64>,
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
    pub display_date: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub policy: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub track_authorization: String,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default)]
    pub media: Option<TrackMedia>,
    #[serde(default)]
    pub hls_aac_160_url: Option<String>,
    #[serde(default)]
    pub hls_aac_96_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodingSummary {
    pub progressive: usize,
    pub hls_plain: usize,
    pub hls_aes128: usize,
    pub widevine_drm: usize,
    pub unsupported_drm: usize,
    pub has_native_playable: bool,
}

impl Track {
    pub fn artist_name(&self) -> &str {
        self.user
            .as_ref()
            .map(|u| u.username.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
    }

    /// Effective track cover URL: custom track artwork if present, falling back to the uploader's avatar URL
    /// (matching SoundCloud's own web player behavior for tracks with `artwork_url: null`).
    pub fn effective_artwork_url(&self) -> Option<&str> {
        self.artwork_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.user
                    .as_ref()
                    .and_then(|u| u.avatar_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    /// True only when SoundCloud explicitly flags the track as a 30s preview (`SNIP` / all transcodings `snipped`).
    /// Short legitimate uploads (3–35s without `snipped`) return `false`.
    pub fn is_preview(&self) -> bool {
        self.policy.eq_ignore_ascii_case("SNIP")
            || self
                .media
                .as_ref()
                .is_some_and(|m| !m.transcodings.is_empty() && m.transcodings.iter().all(|t| t.snipped))
    }

    /// True for unhydrated playlist stub objects returned by SoundCloud (`{ id: 123 }` without title/media).
    pub fn is_stub(&self) -> bool {
        self.title.is_empty() && self.media.is_none()
    }

    /// Parses SoundCloud's `tag_list` string into individual tags.
    /// Supports both whitespace-separated tokens and `"quoted multi word"` tags,
    /// trims whitespace, skips empty tags, and caps output at 32 tags.
    pub fn parsed_tags(&self) -> Vec<String> {
        const MAX_TAGS: usize = 32;
        let Some(raw) = self.tag_list.as_deref() else {
            return Vec::new();
        };
        let mut tags = Vec::new();
        let mut current = String::new();
        let mut in_quotes = false;

        let flush = |buf: &mut String, out: &mut Vec<String>| -> bool {
            let trimmed = buf.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            buf.clear();
            out.len() >= MAX_TAGS
        };

        for ch in raw.chars() {
            if in_quotes {
                if ch == '"' {
                    in_quotes = false;
                    if flush(&mut current, &mut tags) {
                        return tags;
                    }
                } else {
                    current.push(ch);
                }
            } else if ch == '"' {
                if !current.is_empty() && flush(&mut current, &mut tags) {
                    return tags;
                }
                in_quotes = true;
            } else if ch.is_whitespace() {
                if !current.is_empty() && flush(&mut current, &mut tags) {
                    return tags;
                }
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            let _ = flush(&mut current, &mut tags);
        }
        tags
    }

    pub fn transcoding_summary(&self) -> TranscodingSummary {
        let mut summary = TranscodingSummary::default();
        let has_160 = self
            .hls_aac_160_url
            .as_deref()
            .is_some_and(is_valid_http_url);
        let has_96 = self
            .hls_aac_96_url
            .as_deref()
            .is_some_and(is_valid_http_url);
        if has_160 || has_96 {
            summary.hls_plain += usize::from(has_160) + usize::from(has_96);
            summary.has_native_playable = true;
        }
        if let Some(media) = &self.media {
            for tr in &media.transcodings {
                if !is_valid_http_url(&tr.url) {
                    continue;
                }
                let proto = tr.format.as_ref().map(|f| f.protocol.as_str()).unwrap_or("");
                let mime = tr.format.as_ref().map(|f| f.mime_type.as_str()).unwrap_or("");
                match classify_transcoding_format(proto, mime, &tr.preset, &tr.url) {
                    StreamEncryption::Progressive => {
                        summary.progressive += 1;
                        summary.has_native_playable = true;
                    }
                    StreamEncryption::HlsPlain => {
                        summary.hls_plain += 1;
                        summary.has_native_playable = true;
                    }
                    StreamEncryption::HlsAes128 => {
                        summary.hls_aes128 += 1;
                        summary.has_native_playable = true;
                    }
                    StreamEncryption::WidevineDrm => summary.widevine_drm += 1,
                    StreamEncryption::UnsupportedDrm => summary.unsupported_drm += 1,
                }
            }
        }
        summary
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedStream {
    pub url: String,
    pub encryption: StreamEncryption,
    pub protocol: String,
    pub mime_type: String,
    pub preset: String,
    pub expires_at_ms: Option<i64>,
    pub priority: u8,
}

fn is_valid_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && Url::parse(trimmed).is_ok_and(|u| u.scheme() == "https" || u.scheme() == "http")
}

/// Returns true when a transcoding's MIME type or preset indicates Opus, which Symphonia 0.5
/// cannot decode natively.
pub fn is_opus_transcoding(mime_type: &str, preset: &str) -> bool {
    mime_type.to_ascii_lowercase().contains("opus")
        || preset.to_ascii_lowercase().contains("opus")
}

/// Classifies a transcoding including format metadata (`mime_type`, `preset`) so Opus streams
/// are excluded from native-playable selection.
pub fn classify_transcoding_format(
    protocol: &str,
    mime_type: &str,
    preset: &str,
    url: &str,
) -> StreamEncryption {
    if is_opus_transcoding(mime_type, preset) {
        return StreamEncryption::UnsupportedDrm;
    }
    classify_transcoding(protocol, url)
}

pub fn classify_transcoding(protocol: &str, url: &str) -> StreamEncryption {
    let proto = protocol.trim().to_ascii_lowercase();
    let url_lower = url.trim().to_ascii_lowercase();
    let desc = format!("{proto} {url_lower}");
    if desc.contains("cbc-encrypted") || desc.contains("fairplay") {
        return StreamEncryption::UnsupportedDrm;
    }
    if proto == "ctr-encrypted-hls" || (proto.is_empty() && desc.contains("ctr-encrypted-hls")) {
        return StreamEncryption::WidevineDrm;
    }
    // SoundCloud's legacy encrypted-hls uses standard HLS AES-128-CBC (not EME/DRM).
    if proto == "encrypted-hls" || (proto.is_empty() && desc.contains("encrypted-hls")) {
        return StreamEncryption::HlsAes128;
    }
    if desc.contains("encrypted")
        || desc.contains("widevine")
        || desc.contains("playready")
        || desc.contains("cenc")
        || desc.contains("cbcs")
    {
        return StreamEncryption::UnsupportedDrm;
    }
    if proto == "progressive" {
        return StreamEncryption::Progressive;
    }
    if proto == "hls" || (proto.is_empty() && !url_lower.is_empty()) {
        return StreamEncryption::HlsPlain;
    }
    StreamEncryption::UnsupportedDrm
}

/// Priority ranking ported from SC Trueshuffle.js:
/// aac_160 (0) > aac_96 (1) > other aac/mp4 (2) > mp3 (3) > other / abr_sq (4) > ogg/opus/vorbis (5).
pub fn codec_priority(mime_type: &str, preset: &str, quality: &str, url: &str) -> u8 {
    let hint = format!("{mime_type} {preset} {quality} {url}").to_ascii_lowercase();
    if hint.contains("aac_160") || hint.contains("aac-160") || hint.contains("160k") {
        0
    } else if hint.contains("aac_96") || hint.contains("aac-96") || hint.contains("96k") {
        1
    } else if hint.contains("audio/mp4") || hint.contains("mp4a") || hint.contains("aac") {
        2
    } else if hint.contains("audio/mpegurl") || hint.contains("abr_sq") {
        4
    } else if hint.contains("audio/mpeg") || hint.contains("mp3") {
        3
    } else if hint.contains("ogg") || hint.contains("opus") || hint.contains("vorbis") {
        5
    } else {
        4
    }
}

/// Port of `parseSignedStreamExpiryMs` from SC Trueshuffle.js.
pub fn parse_signed_stream_expiry_ms(stream_url: &str) -> Option<i64> {
    let parsed = Url::parse(stream_url).ok()?;
    let to_valid_ms = |raw: &str| -> Option<i64> {
        let num = raw.parse::<f64>().ok()?;
        if !num.is_finite() || num <= 0.0 {
            return None;
        }
        if (1_500_000_000.0..=9_999_999_999.0).contains(&num) {
            Some((num * 1000.0).round() as i64)
        } else if (1_500_000_000_000.0..=9_999_999_999_999.0).contains(&num) {
            Some(num.round() as i64)
        } else {
            None
        }
    };

    let mut amz_date: Option<String> = None;
    let mut amz_expires: Option<String> = None;
    let mut cf_policy: Option<String> = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "Expires" | "expires" | "exp" | "e" => {
                if let Some(ms) = to_valid_ms(&v) {
                    return Some(ms);
                }
            }
            "X-Amz-Date" | "x-amz-date" => amz_date = Some(v.into_owned()),
            "X-Amz-Expires" | "x-amz-expires" => amz_expires = Some(v.into_owned()),
            "Policy" | "policy" => cf_policy = Some(v.into_owned()),
            _ => {}
        }
    }

    if let (Some(date), Some(exp)) = (amz_date, amz_expires)
        && let Ok(ttl_sec) = exp.parse::<i64>()
        && (1..=604_800).contains(&ttl_sec)
        && let Some(base_ms) = parse_iso8601_compact_utc_ms(&date)
    {
        return Some(base_ms + ttl_sec * 1000);
    }

    if let Some(policy) = cf_policy
        && policy.len() <= 4096
    {
        let std_b64 = policy
            .replace('-', "+")
            .replace('_', "=")
            .replace('~', "/");
        let decoded = STANDARD
            .decode(&std_b64)
            .or_else(|_| STANDARD_NO_PAD.decode(&std_b64))
            .or_else(|_| URL_SAFE.decode(&policy))
            .or_else(|_| URL_SAFE_NO_PAD.decode(&policy))
            .ok()?;
        let text = String::from_utf8(decoded).ok()?;
        if let Some(cap) = cf_policy_epoch_regex().captures(&text)
            && let Some(m) = cap.get(1)
        {
            return to_valid_ms(m.as_str());
        }
    }

    None
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_iso8601_compact_utc_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    if !b[0..8].iter().all(u8::is_ascii_digit) || !b[9..15].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[4..6].parse().ok()?;
    let day: u32 = s[6..8].parse().ok()?;
    let hour: i64 = s[9..11].parse().ok()?;
    let min: i64 = s[11..13].parse().ok()?;
    let sec: i64 = s[13..15].parse().ok()?;
    let max_day = days_in_month(year, month);
    if max_day == 0 || day < 1 || day > max_day || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let total_sec = days * 86_400 + hour * 3600 + min * 60 + sec;
    Some(total_sec * 1000)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedTrackTitle {
    pub clean_title: String,
    pub clean_artist: String,
    pub raw_title: String,
}

fn is_noise_segment(raw: &str) -> bool {
    let lower = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_ascii_whitespace() || *c == '.')
        .collect::<String>();
    let compact = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return true;
    }
    const EXACT_NOISE: &[&str] = &[
        "hq",
        "hd",
        "4k",
        "clip",
        "snippet",
        "preview",
        "premiere",
        "visualizer",
        "lyrics",
        "lyric video",
        "official audio",
        "official video",
        "official music video",
        "official visualizer",
        "music video",
        "audio",
        "full version",
        "free download",
        "free dl",
        "out now",
        "out on spotify",
        "available now",
        "buy",
        "dl",
        "stream now",
        "new",
        "exclusive",
    ];
    if EXACT_NOISE.contains(&compact.as_str()) {
        return true;
    }
    const PREFIX_NOISE: &[&str] = &[
        "prod.",
        "prod by",
        "produced by",
        "out on ",
        "free download",
        "free dl",
        "official ",
        "lyric video",
        "premiere ",
        "stream on ",
        "available on ",
        "download ",
    ];
    PREFIX_NOISE.iter().any(|p| compact.starts_with(p))
}

fn strip_noise_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let close = match ch {
            '(' => Some(')'),
            '[' => Some(']'),
            _ => None,
        };
        if let Some(close_ch) = close {
            let mut j = i + 1;
            let mut depth = 1usize;
            while j < chars.len() && depth > 0 {
                if chars[j] == ch {
                    depth += 1;
                } else if chars[j] == close_ch {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 {
                let inner: String = chars[i + 1..j - 1].iter().collect();
                if is_noise_segment(&inner) {
                    i = j;
                    if !out.ends_with(' ') {
                        out.push(' ');
                    }
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split_artist_title(cleaned: &str) -> Option<(&str, &str)> {
    const SEPS: &[&str] = &[" — ", " – ", " - ", " | "];
    for sep in SEPS {
        if let Some(pos) = cleaned.find(sep) {
            let left = cleaned[..pos].trim();
            let right = cleaned[pos + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, right));
            }
        }
    }
    None
}

/// Parses noisy SoundCloud track titles (e.g. `"Artist - Song (OUT ON SPOTIFY) [FREE DL]"`)
/// into a clean `(artist, title)` pair while preserving remixes and featured artists.
pub fn parse_clean_track_metadata(raw_title: &str, uploader: &str) -> ParsedTrackTitle {
    let trimmed_raw = raw_title.trim().to_string();
    let trimmed_uploader = uploader.trim();
    let fallback_artist = if trimmed_uploader.is_empty() {
        "Unknown Artist".to_string()
    } else {
        trimmed_uploader.to_string()
    };

    let cleaned = strip_noise_brackets(&trimmed_raw);
    let (mut clean_artist, mut clean_title) = if let Some((left, right)) = split_artist_title(&cleaned)
    {
        // Avoid splitting trailing pipe credits like `"Song | Official"` (already stripped)
        // or keeping noise-only right-hand side.
        if is_noise_segment(right) {
            (fallback_artist, left.to_string())
        } else {
            (left.to_string(), right.to_string())
        }
    } else {
        (fallback_artist, cleaned)
    };

    // Strip any dangling trailing separator fragments like `"Song -"` or `"Song |"`
    clean_title = clean_title
        .trim_end_matches(['-', '–', '—', '|'])
        .trim()
        .to_string();
    clean_artist = clean_artist
        .trim_end_matches(['-', '–', '—', '|'])
        .trim()
        .to_string();

    if clean_title.is_empty() {
        clean_title = trimmed_raw.clone();
    }
    if clean_artist.is_empty() {
        clean_artist = if trimmed_uploader.is_empty() {
            "Unknown Artist".to_string()
        } else {
            trimmed_uploader.to_string()
        };
    }

    ParsedTrackTitle {
        clean_title,
        clean_artist,
        raw_title: trimmed_raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_transcodings_and_codec_priority_including_mpegurl() {
        assert_eq!(classify_transcoding("progressive", "https://api-v2.soundcloud.com/x"), StreamEncryption::Progressive);
        assert_eq!(classify_transcoding("hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::HlsPlain);
        assert_eq!(classify_transcoding("encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::HlsAes128);
        assert_eq!(classify_transcoding("ctr-encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::WidevineDrm);
        assert_eq!(classify_transcoding("cbc-encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::UnsupportedDrm);

        assert_eq!(codec_priority("audio/mp4", "aac_160k", "sq", ""), 0);
        assert_eq!(codec_priority("audio/mp4", "aac_96k", "sq", ""), 1);
        assert_eq!(codec_priority("audio/mp4", "", "sq", ""), 2);
        assert_eq!(codec_priority("audio/mpeg", "mp3_1_0", "sq", ""), 3);
        assert_eq!(codec_priority("audio/mpegurl", "abr_sq", "sq", ""), 4);
        assert_eq!(codec_priority("audio/ogg; codecs=\"opus\"", "opus_0_0", "sq", ""), 5);
    }

    #[test]
    fn distinguishes_preview_from_short_upload_and_detects_stub() {
        let short_real = Track {
            id: 1,
            title: "Bumper".to_string(),
            duration: 6_000,
            policy: "ALLOW".to_string(),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/t".to_string(),
                    snipped: false,
                    format: Some(TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        assert!(!short_real.is_preview());
        assert!(!short_real.is_stub());

        let preview = Track {
            policy: "SNIP".to_string(),
            ..short_real.clone()
        };
        assert!(preview.is_preview());

        let stub = Track {
            id: 99,
            ..Default::default()
        };
        assert!(stub.is_stub());
    }

    #[test]
    fn parses_signed_stream_expiry_formats() {
        assert_eq!(
            parse_signed_stream_expiry_ms("https://cf.sndcdn.com/a.m3u8?Expires=1767225600"),
            Some(1_767_225_600_000)
        );
        let amz_ms = parse_signed_stream_expiry_ms(
            "https://s3.amazonaws.com/x.m3u8?X-Amz-Date=20261228T090000Z&X-Amz-Expires=3600",
        )
        .unwrap();
        assert_eq!(amz_ms, days_from_civil(2026, 12, 28) * 86_400_000 + 10 * 3_600_000);

        let policy = r#"{"Statement":[{"Condition":{"DateLessThan":{"AWS:EpochTime":1770000000}}}]}"#;
        let encoded = STANDARD
            .encode(policy)
            .replace('+', "-")
            .replace('=', "_")
            .replace('/', "~");
        let cf_url = format!("https://cf-hls-media.sndcdn.com/playlist.m3u8?Policy={encoded}");
        assert_eq!(parse_signed_stream_expiry_ms(&cf_url), Some(1_770_000_000_000));

        assert!(parse_iso8601_compact_utc_ms("20240229T120000Z").is_some());
        assert!(parse_iso8601_compact_utc_ms("20000229T120000Z").is_some());
        assert!(parse_iso8601_compact_utc_ms("20260229T120000Z").is_none());
        assert!(parse_iso8601_compact_utc_ms("19000229T120000Z").is_none());
        assert!(parse_iso8601_compact_utc_ms("20260431T120000Z").is_none());
        assert!(parse_iso8601_compact_utc_ms("20260131T120000Z").is_some());
    }

    #[test]
    fn effective_artwork_url_falls_back_to_user_avatar() {
        let mut t = Track {
            id: 1,
            artwork_url: Some("https://i1.sndcdn.com/artworks-a-large.jpg".to_string()),
            user: Some(TrackUser {
                avatar_url: Some("https://i1.sndcdn.com/avatars-b-large.jpg".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            t.effective_artwork_url(),
            Some("https://i1.sndcdn.com/artworks-a-large.jpg")
        );
        t.artwork_url = Some("   ".to_string());
        assert_eq!(
            t.effective_artwork_url(),
            Some("https://i1.sndcdn.com/avatars-b-large.jpg")
        );
        t.artwork_url = None;
        assert_eq!(
            t.effective_artwork_url(),
            Some("https://i1.sndcdn.com/avatars-b-large.jpg")
        );
        t.user = None;
        assert_eq!(t.effective_artwork_url(), None);
    }

    #[test]
    fn deserializes_optional_metadata_fields_with_defaults() {
        let minimal: Track = serde_json::from_str(r#"{"id": 10, "title": "Minimal"}"#).unwrap();
        assert_eq!(minimal.id, 10);
        assert_eq!(minimal.tag_list, None);
        assert_eq!(minimal.created_at, None);
        assert_eq!(minimal.bpm, None);
        assert_eq!(minimal.playback_count, None);
        assert_eq!(minimal.likes_count, None);

        let rich: Track = serde_json::from_str(
            r#"{
                "id": 20,
                "title": "Rich",
                "tag_list": "electronic \"deep house\" chill",
                "created_at": "2026-01-15T12:34:56Z",
                "bpm": 124.5,
                "playback_count": 987654,
                "likes_count": 4321
            }"#,
        )
        .unwrap();
        assert_eq!(rich.tag_list.as_deref(), Some("electronic \"deep house\" chill"));
        assert_eq!(rich.created_at.as_deref(), Some("2026-01-15T12:34:56Z"));
        assert_eq!(rich.bpm, Some(124.5));
        assert_eq!(rich.playback_count, Some(987_654));
        assert_eq!(rich.likes_count, Some(4_321));
    }

    #[test]
    fn parsed_tags_handles_quotes_whitespace_empties_and_cap() {
        let mut t = Track {
            id: 1,
            ..Default::default()
        };
        assert!(t.parsed_tags().is_empty());

        t.tag_list = Some("   \t\n \"\" \"   \"  ".to_string());
        assert!(t.parsed_tags().is_empty());

        t.tag_list = Some(
            r#"  ambient "deep house"   techno "lo-fi beats" "  spaced tag  " dnb  "#.to_string(),
        );
        assert_eq!(
            t.parsed_tags(),
            vec!["ambient", "deep house", "techno", "lo-fi beats", "spaced tag", "dnb"]
        );

        // Handles adjacent quotes and unclosed trailing quote gracefully.
        t.tag_list = Some(r#""first tag""second tag" plain"unclosed multi word"#.to_string());
        assert_eq!(
            t.parsed_tags(),
            vec!["first tag", "second tag", "plain", "unclosed multi word"]
        );

        // Caps at 32 tags.
        let many = (1..=45)
            .map(|i| format!("tag{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        t.tag_list = Some(many);
        let parsed = t.parsed_tags();
        assert_eq!(parsed.len(), 32);
        assert_eq!(parsed.first().map(String::as_str), Some("tag1"));
        assert_eq!(parsed.last().map(String::as_str), Some("tag32"));
    }

    #[test]
    fn excludes_opus_from_native_playable() {
        assert_eq!(
            classify_transcoding_format(
                "hls",
                "audio/ogg; codecs=\"opus\"",
                "aac_160k",
                "https://api-v2.soundcloud.com/media/1/stream/hls",
            ),
            StreamEncryption::UnsupportedDrm
        );
        assert_eq!(
            classify_transcoding_format(
                "hls",
                "audio/ogg",
                "opus_0_0",
                "https://api-v2.soundcloud.com/media/1/stream/hls",
            ),
            StreamEncryption::UnsupportedDrm
        );

        let opus_only = Track {
            id: 42,
            title: "Opus Only".to_string(),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/media/42/stream/hls".to_string(),
                    preset: "opus_0_0".to_string(),
                    format: Some(TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/ogg; codecs=\"OPUS\"".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let summary = opus_only.transcoding_summary();
        assert!(!summary.has_native_playable);
        assert_eq!(summary.hls_plain, 0);
        assert_eq!(summary.unsupported_drm, 1);
    }

    #[test]
    fn classifies_empty_protocol_encrypted_hls_and_rejects_blank_url() {
        assert_eq!(
            classify_transcoding("", "https://api-v2.soundcloud.com/media/1/stream/encrypted-hls"),
            StreamEncryption::HlsAes128
        );
        assert_eq!(classify_transcoding("", ""), StreamEncryption::UnsupportedDrm);
        assert_eq!(classify_transcoding("", "   "), StreamEncryption::UnsupportedDrm);
    }

    #[test]
    fn drm_only_track_with_empty_direct_url_is_not_native_playable() {
        let track = Track {
            id: 77,
            title: "DRM With Blank Direct".to_string(),
            hls_aac_160_url: Some(String::new()),
            hls_aac_96_url: Some("   ".to_string()),
            media: Some(TrackMedia {
                transcodings: vec![
                    Transcoding {
                        url: "https://api-v2.soundcloud.com/media/77/stream/ctr-encrypted-hls"
                            .to_string(),
                        format: Some(TranscodingFormat {
                            protocol: "ctr-encrypted-hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                    Transcoding {
                        url: "   ".to_string(),
                        format: Some(TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        let summary = track.transcoding_summary();
        assert!(!summary.has_native_playable);
        assert_eq!(summary.hls_plain, 0);
        assert_eq!(summary.widevine_drm, 1);

        let non_http = Track {
            hls_aac_160_url: Some("ftp://example.com/a.m3u8".to_string()),
            hls_aac_96_url: None,
            ..track
        };
        assert!(!non_http.transcoding_summary().has_native_playable);
    }

    #[test]
    fn parses_clean_track_metadata_from_noisy_soundcloud_titles() {
        let p1 = parse_clean_track_metadata("VIOLENT VIRA - I Don't Care (OUT ON SPOTIFY)", "Envy");
        assert_eq!(p1.clean_artist, "VIOLENT VIRA");
        assert_eq!(p1.clean_title, "I Don't Care");
        assert_eq!(p1.raw_title, "VIOLENT VIRA - I Don't Care (OUT ON SPOTIFY)");

        let p2 = parse_clean_track_metadata("Artist — Song [FREE DL] (Official Audio)", "Uploader");
        assert_eq!(p2.clean_artist, "Artist");
        assert_eq!(p2.clean_title, "Song");

        let p3 = parse_clean_track_metadata("Night Drive (Prod. XYZ) [OUT NOW]", "DJ Nova");
        assert_eq!(p3.clean_artist, "DJ Nova");
        assert_eq!(p3.clean_title, "Night Drive");

        let p4 = parse_clean_track_metadata("Snapez – Rabenvater (DistrictRed RMX) [HQ]", "Snapez");
        assert_eq!(p4.clean_artist, "Snapez");
        assert_eq!(p4.clean_title, "Rabenvater (DistrictRed RMX)");

        let p5 = parse_clean_track_metadata("My Track (feat. Alice) (Official Music Video)", "Bob");
        assert_eq!(p5.clean_artist, "Bob");
        assert_eq!(p5.clean_title, "My Track (feat. Alice)");

        let p6 = parse_clean_track_metadata("Künstlerin | Sommernacht (Lyric Video)", "Künstlerin");
        assert_eq!(p6.clean_artist, "Künstlerin");
        assert_eq!(p6.clean_title, "Sommernacht");

        let p7 = parse_clean_track_metadata("(Official Audio)", "Solo");
        assert_eq!(p7.clean_artist, "Solo");
        assert_eq!(p7.clean_title, "(Official Audio)");

        let p8 = parse_clean_track_metadata("No Dash Track", "");
        assert_eq!(p8.clean_artist, "Unknown Artist");
        assert_eq!(p8.clean_title, "No Dash Track");

        let p9 = parse_clean_track_metadata("   ", "   ");
        assert_eq!(p9.clean_artist, "Unknown Artist");
        assert_eq!(p9.clean_title, "");

        let p10 = parse_clean_track_metadata("米津玄師 - Lemon [4K] (Lyrics)", "Reissue");
        assert_eq!(p10.clean_artist, "米津玄師");
        assert_eq!(p10.clean_title, "Lemon");
    }

    #[test]
    fn track_deserializes_explicit_null_fields_and_validates_transcoding_urls() {
        let json = r#"{
            "id": null,
            "title": null,
            "duration": null,
            "permalink_url": null,
            "policy": null,
            "track_authorization": null,
            "user": { "id": null, "username": null, "permalink_url": null, "avatar_url": null },
            "media": {
                "transcodings": [
                    {
                        "url": null,
                        "preset": null,
                        "quality": null,
                        "snipped": null,
                        "format": { "protocol": null, "mime_type": null }
                    }
                ]
            }
        }"#;
        let t: Track = serde_json::from_str(json).unwrap();
        assert_eq!(t.id, 0);
        assert_eq!(t.title, "");
        assert_eq!(t.duration, 0);
        assert_eq!(t.policy, "");
        assert_eq!(t.user.as_ref().unwrap().username, "");
        assert_eq!(t.media.as_ref().unwrap().transcodings.len(), 1);
        assert!(!t.transcoding_summary().has_native_playable);

        let null_transcodings: TrackMedia =
            serde_json::from_str(r#"{"transcodings": null}"#).unwrap();
        assert!(null_transcodings.transcodings.is_empty());

        let non_http_tr = Track {
            id: 5,
            media: Some(TrackMedia {
                transcodings: vec![
                    Transcoding {
                        url: "javascript:alert(1)".to_string(),
                        format: Some(TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                    Transcoding {
                        url: "ftp://example.com/a.mp3".to_string(),
                        format: Some(TranscodingFormat {
                            protocol: "progressive".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        let s = non_http_tr.transcoding_summary();
        assert!(!s.has_native_playable);
        assert_eq!(s.hls_plain, 0);
        assert_eq!(s.progressive, 0);
    }
}
