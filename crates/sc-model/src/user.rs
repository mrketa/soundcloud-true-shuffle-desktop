use serde::{Deserialize, Serialize};

use crate::playlist::Playlist;
use crate::track::Track;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserProfile {
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub id: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub username: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub permalink: String,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub permalink_url: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub followers_count: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub likes_count: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub track_count: u64,
    #[serde(default, deserialize_with = "crate::deserialize_null_default")]
    pub playlist_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ResolvedResource {
    Track(Track),
    Playlist(Playlist),
    SystemPlaylist(Playlist),
    User(UserProfile),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_profile_deserializes_explicit_null_fields() {
        let u: UserProfile = serde_json::from_str(
            r#"{
                "id": null,
                "username": null,
                "permalink": null,
                "permalink_url": null,
                "avatar_url": null,
                "followers_count": null,
                "likes_count": null,
                "track_count": null,
                "playlist_count": null
            }"#,
        )
        .unwrap();
        assert_eq!(u.id, 0);
        assert_eq!(u.username, "");
        assert_eq!(u.permalink, "");
        assert_eq!(u.permalink_url, "");
        assert_eq!(u.followers_count, 0);
        assert_eq!(u.likes_count, 0);
        assert_eq!(u.track_count, 0);
        assert_eq!(u.playlist_count, 0);
    }
}
