use serde::{Deserialize, Serialize};
use url::Url;

use crate::track::{Track, TrackUser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistSharing {
    Public,
    Private,
    #[serde(other)]
    Unknown,
}

impl Default for PlaylistSharing {
    fn default() -> Self {
        Self::Public
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    Likes,
    Playlist,
    SystemPlaylist,
    Feed,
    UserTracks,
    Reposts,
    Search,
    SingleTrack,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default, deserialize_with = "crate::deserialize_u64_or_string_null_default")]
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub sharing: PlaylistSharing,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub permalink_url: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub secret_token: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub track_count: usize,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub duration: u64,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub tracks: Vec<Track>,
}

impl Playlist {
    pub fn is_private(&self) -> bool {
        self.sharing == PlaylistSharing::Private
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionPage<T> {
    pub items: Vec<T>,
    pub next_href: Option<String>,
}

impl<T> Default for CollectionPage<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next_href: None,
        }
    }
}

/// Extract SoundCloud secret token (`s-...`) from either `?secret_token=s-...` or `/s-...` path segment.
/// Ported from `extractSoundCloudSecretToken` in SC Trueshuffle.js.
pub fn extract_secret_token(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed)
        .or_else(|_| Url::parse(&format!("https://soundcloud.com/{}", trimmed.trim_start_matches('/'))))
        .ok()?;

    for (k, v) in parsed.query_pairs() {
        if k == "secret_token" && is_secret_token(v.trim()) {
            return Some(v.trim().to_string());
        }
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    let token_candidate = if segments.len() == 4 && segments[1].eq_ignore_ascii_case("sets") {
        Some(segments[3])
    } else if segments.len() == 3
        && !segments[1].eq_ignore_ascii_case("sets")
        && !segments[0].eq_ignore_ascii_case("discover")
    {
        Some(segments[2])
    } else {
        None
    };
    if let Some(seg) = token_candidate
        && is_secret_token(seg)
    {
        return Some(seg.to_string());
    }
    None
}

fn is_secret_token(s: &str) -> bool {
    s.len() > 2
        && s.len() <= 64
        && (s.starts_with("s-") || s.starts_with("S-"))
        && s[2..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_safe_urn_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 256
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.'))
}

fn is_soundcloud_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("soundcloud.com")
        || host.eq_ignore_ascii_case("www.soundcloud.com")
        || host.eq_ignore_ascii_case("m.soundcloud.com")
}

/// Extract `soundcloud:system-playlists:{slug}` URN from `/discover/sets/<slug>` URLs or direct URNs.
pub fn extract_system_playlist_urn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(slug) = trimmed.strip_prefix("soundcloud:system-playlists:") {
        return is_safe_urn_slug(slug).then(|| trimmed.to_string());
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    if !is_soundcloud_host(host) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() >= 3
        && segments[0].eq_ignore_ascii_case("discover")
        && segments[1].eq_ignore_ascii_case("sets")
    {
        let slug = segments[2..].join(":");
        if is_safe_urn_slug(&slug) {
            return Some(format!("soundcloud:system-playlists:{slug}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_secret_tokens_from_query_and_path() {
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/sets/mix/s-AbCd12_34").as_deref(),
            Some("s-AbCd12_34")
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/sets/mix?secret_token=s-xyz987&si=1")
                .as_deref(),
            Some("s-xyz987")
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/track-slug/s-TrackTok1").as_deref(),
            Some("s-TrackTok1")
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/sets/public-mix"),
            None
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/sets/s-tier-mix"),
            None
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/s-tier-track"),
            None
        );
        assert_eq!(
            extract_secret_token("https://soundcloud.com/user/track-slug/s-Tok1/likes"),
            None
        );
    }

    #[test]
    fn extracts_system_playlist_urns() {
        assert_eq!(
            extract_system_playlist_urn("https://soundcloud.com/discover/sets/charts-top:all-music")
                .as_deref(),
            Some("soundcloud:system-playlists:charts-top:all-music")
        );
        assert_eq!(
            extract_system_playlist_urn("https://soundcloud.com/discover/sets/personalized-tracks::example-user:123")
                .as_deref(),
            Some("soundcloud:system-playlists:personalized-tracks::example-user:123")
        );
        assert_eq!(
            extract_system_playlist_urn("soundcloud:system-playlists:track-stations:42").as_deref(),
            Some("soundcloud:system-playlists:track-stations:42")
        );
        assert_eq!(
            extract_system_playlist_urn("https://soundcloud.com/user/sets/normal"),
            None
        );
        assert_eq!(
            extract_system_playlist_urn("https://evil.example/discover/sets/charts-top:all-music"),
            None
        );
        assert_eq!(
            extract_system_playlist_urn("soundcloud:system-playlists:bad/slug?x=1"),
            None
        );
    }

    #[test]
    fn playlist_deserializes_nulls_and_string_or_u64_id() {
        let p_null: Playlist = serde_json::from_str(
            r#"{
                "id": null,
                "title": null,
                "sharing": null,
                "permalink_url": null,
                "track_count": null,
                "duration": null,
                "tracks": null
            }"#,
        )
        .unwrap();
        assert_eq!(p_null.id, 0);
        assert_eq!(p_null.title, "");
        assert_eq!(p_null.sharing, PlaylistSharing::Public);
        assert_eq!(p_null.track_count, 0);
        assert_eq!(p_null.duration, 0);
        assert!(p_null.tracks.is_empty());

        let p_str: Playlist = serde_json::from_str(r#"{"id": "123456789"}"#).unwrap();
        assert_eq!(p_str.id, 123_456_789);

        let p_urn_id: Playlist =
            serde_json::from_str(r#"{"id": "soundcloud:system-playlists:123"}"#).unwrap();
        assert_eq!(p_urn_id.id, 0);

        let p_num: Playlist = serde_json::from_str(r#"{"id": 42}"#).unwrap();
        assert_eq!(p_num.id, 42);
    }
}
