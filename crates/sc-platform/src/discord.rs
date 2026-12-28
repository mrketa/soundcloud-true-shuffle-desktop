use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};

use crate::MediaNowPlaying;

// Placeholder Discord Application ID — harmlessly fails to connect if Discord is closed or unconfigured.
// Users can override at runtime via env `SC_DISCORD_APP_ID`.
const DEFAULT_DISCORD_APP_ID: &str = "1310000000000000000";

pub struct DiscordPresenceClient {
    enabled: bool,
    client: Option<DiscordIpcClient>,
}

impl DiscordPresenceClient {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            client: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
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
            let mut client = DiscordIpcClient::new(&app_id);
            if client.connect().is_ok() {
                self.client = Some(client);
            } else {
                return;
            }
        }

        if let Some(client) = self.client.as_mut() {
            let details = truncate_ascii(&now.title, 120);
            let state = truncate_ascii(&now.artist, 120);
            let act = activity::Activity::new()
                .details(&details)
                .state(&state);
            if client.set_activity(act).is_err() {
                self.client = None;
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

fn truncate_ascii(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
