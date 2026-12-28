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
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub sharing: PlaylistSharing,
    #[serde(default)]
    pub permalink_url: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub secret_token: Option<String>,
    #[serde(default)]
    pub track_count: usize,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default)]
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
    for segment in parsed.path_segments()?.rev() {
        if is_secret_token(segment) {
            return Some(segment.to_string());
        }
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

/// Extract `soundcloud:system-playlists:{slug}` URN from `/discover/sets/<slug>` URLs or direct URNs.
pub fn extract_system_playlist_urn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("soundcloud:system-playlists:") {
        let slug = trimmed.trim_start_matches("soundcloud:system-playlists:");
        if !slug.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let parsed = Url::parse(trimmed).ok()?;
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() >= 3
        && segments[0].eq_ignore_ascii_case("discover")
        && segments[1].eq_ignore_ascii_case("sets")
    {
        let slug = segments[2..].join(":");
        if !slug.is_empty() {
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
            extract_secret_token("https://soundcloud.com/user/sets/public-mix"),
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
    }
}
