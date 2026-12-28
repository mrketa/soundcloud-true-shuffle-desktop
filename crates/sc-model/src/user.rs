use serde::{Deserialize, Serialize};

use crate::playlist::Playlist;
use crate::track::Track;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: u64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub permalink: String,
    #[serde(default)]
    pub permalink_url: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub followers_count: u64,
    #[serde(default)]
    pub likes_count: u64,
    #[serde(default)]
    pub track_count: u64,
    #[serde(default)]
    pub playlist_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ResolvedResource {
    Track(Track),
    Playlist(Playlist),
    SystemPlaylist(Playlist),
    User(UserProfile),
}
