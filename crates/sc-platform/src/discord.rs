use std::time::{Duration, Instant};

use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};

use crate::MediaNowPlaying;

// Placeholder Discord Application ID — harmlessly fails to connect if Discord is closed or unconfigured.
// Users can override at runtime via env `SC_DISCORD_APP_ID`.
const DEFAULT_DISCORD_APP_ID: &str = "1310000000000000000";
const MAX_FIELD_UTF8_BYTES: usize = 120;
const RECONNECT_BACKOFF: Duration = Duration::from_secs(30);

pub struct DiscordPresenceClient {
    enabled: bool,
    client: Option<DiscordIpcClient>,
    last_connect_attempt: Option<Instant>,
}

impl DiscordPresenceClient {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            client: None,
            last_connect_attempt: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled && !self.enabled {
            self.last_connect_attempt = None;
        }
        self.enabled = enabled;
        if !enabled {
            self.clear_and_close();
        }
    }

    pub fn update(&mut self, now: &MediaNowPlaying) {
        if !self.enabled || !now.playing || now.title.is_empty() {
            self.clear_activity();
            return;
        }
        let app_id = std::env::var("SC_DISCORD_APP_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DISCORD_APP_ID.to_string());

        if self.client.is_none() {
            if self
                .last_connect_attempt
                .is_some_and(|t| t.elapsed() < RECONNECT_BACKOFF)
            {
                return;
            }
            self.last_connect_attempt = Some(Instant::now());
            let mut client = DiscordIpcClient::new(&app_id);
            if client.connect().is_ok() {
                self.client = Some(client);
            } else {
                return;
            }
        }

        if let Some(client) = self.client.as_mut() {
            let details = truncate_utf8_bytes(&now.title, MAX_FIELD_UTF8_BYTES);
            let state = truncate_utf8_bytes(&now.artist, MAX_FIELD_UTF8_BYTES);
            let act = activity::Activity::new()
                .details(&details)
                .state(&state);
            if client.set_activity(act).is_err() {
                self.client = None;
                self.last_connect_attempt = Some(Instant::now());
            }
        }
    }

    pub fn clear_activity(&mut self) {
        if let Some(client) = self.client.as_mut() {
            let _ = client.clear_activity();
        }
    }

    pub fn clear_and_close(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = client.clear_activity();
            let _ = client.close();
        }
    }
}

impl Drop for DiscordPresenceClient {
    fn drop(&mut self) {
        self.clear_and_close();
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_utf8_safely_within_120_bytes() {
        let cjk = "東京ナイトドライブ".repeat(20);
        let out = truncate_utf8_bytes(&cjk, 120);
        assert!(out.len() <= 120);
        assert!(out.is_char_boundary(out.len()));

        let emoji = "🎧".repeat(50);
        let out_emoji = truncate_utf8_bytes(&emoji, 120);
        assert_eq!(out_emoji.len(), 120);
        assert_eq!(out_emoji.chars().count(), 30);
    }
}
