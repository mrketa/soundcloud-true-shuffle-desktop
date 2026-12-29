use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};

use crate::MediaNowPlaying;

// Placeholder Discord Application ID — harmlessly fails to connect if Discord is closed or unconfigured.
// Users can override at runtime via env `SC_DISCORD_APP_ID`.
const DEFAULT_DISCORD_APP_ID: &str = "1310000000000000000";
const MAX_FIELD_UTF8_BYTES: usize = 120;
const MIN_FIELD_CHARS: usize = 2;
const RECONNECT_BACKOFF: Duration = Duration::from_secs(30);

type ActivityKey = (Option<String>, Option<String>, bool);

pub struct DiscordPresenceClient {
    enabled: bool,
    client: Option<DiscordIpcClient>,
    last_connect_attempt: Option<Instant>,
    last_sent: Option<ActivityKey>,
}

impl DiscordPresenceClient {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            client: None,
            last_connect_attempt: None,
            last_sent: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled && !self.enabled {
            self.last_connect_attempt = None;
            self.last_sent = None;
        }
        self.enabled = enabled;
        if !enabled {
            self.clear_and_close();
        }
    }

    pub fn update(&mut self, now: &MediaNowPlaying) {
        if !self.enabled || !now.playing || now.title.trim().is_empty() {
            if self.last_sent.is_some() {
                self.clear_activity();
            }
            return;
        }

        let (details, state) = build_activity_fields(&now.title, &now.artist);
        if details.is_none() && state.is_none() {
            if self.last_sent.is_some() {
                self.clear_activity();
            }
            return;
        }

        let key = (details.clone(), state.clone(), true);
        if self.client.is_some() && self.last_sent.as_ref() == Some(&key) {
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
                self.last_sent = None;
            } else {
                return;
            }
        }

        if let Some(client) = self.client.as_mut() {
            let mut act = activity::Activity::new();
            if let Some(d) = details.as_deref() {
                act = act.details(d);
            }
            if let Some(s) = state.as_deref() {
                act = act.state(s);
            }
            if client.set_activity(act).is_ok() {
                self.last_sent = Some(key);
            } else {
                self.client = None;
                self.last_sent = None;
                self.last_connect_attempt = Some(Instant::now());
            }
        }
    }

    pub fn clear_activity(&mut self) {
        self.last_sent = None;
        if let Some(client) = self.client.as_mut()
            && client.clear_activity().is_err()
        {
            self.client = None;
            self.last_connect_attempt = Some(Instant::now());
        }
    }

    pub fn clear_and_close(&mut self) {
        self.last_sent = None;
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

enum DiscordWorkerMsg {
    Update(MediaNowPlaying),
    SetEnabled(bool),
    Shutdown,
}

pub(crate) struct DiscordWorker {
    tx: mpsc::Sender<DiscordWorkerMsg>,
    thread: Option<JoinHandle<()>>,
}

impl DiscordWorker {
    pub(crate) fn new(enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("sc-discord-rpc".to_string())
            .spawn(move || {
                let mut client = DiscordPresenceClient::new(enabled);
                while let Ok(first) = rx.recv() {
                    let mut latest_enabled: Option<bool> = None;
                    let mut latest_update: Option<MediaNowPlaying> = None;
                    let mut shutdown = false;

                    for msg in std::iter::once(first).chain(rx.try_iter()) {
                        match msg {
                            DiscordWorkerMsg::Update(now) => latest_update = Some(now),
                            DiscordWorkerMsg::SetEnabled(en) => latest_enabled = Some(en),
                            DiscordWorkerMsg::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }

                    if shutdown {
                        break;
                    }
                    if let Some(en) = latest_enabled {
                        client.set_enabled(en);
                    }
                    if let Some(now) = latest_update {
                        client.update(&now);
                    }
                }
                client.clear_and_close();
            })
            .ok();
        Self { tx, thread }
    }

    pub(crate) fn update(&self, now: MediaNowPlaying) {
        let _ = self.tx.send(DiscordWorkerMsg::Update(now));
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        let _ = self.tx.send(DiscordWorkerMsg::SetEnabled(enabled));
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.tx.send(DiscordWorkerMsg::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DiscordWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn sanitize_presence_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated = truncate_utf8_bytes(trimmed, MAX_FIELD_UTF8_BYTES);
    let cleaned = truncated.trim_end();
    if cleaned.chars().count() < MIN_FIELD_CHARS {
        return None;
    }
    Some(cleaned.to_string())
}

pub(crate) fn build_activity_fields(title: &str, artist: &str) -> (Option<String>, Option<String>) {
    (
        sanitize_presence_field(title),
        sanitize_presence_field(artist),
    )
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

    #[test]
    fn omits_empty_or_single_char_presence_fields() {
        assert_eq!(sanitize_presence_field(""), None);
        assert_eq!(sanitize_presence_field("   "), None);
        assert_eq!(sanitize_presence_field("A"), None);
        assert_eq!(sanitize_presence_field(" X "), None);
        assert_eq!(sanitize_presence_field("愛"), None);
        assert_eq!(sanitize_presence_field("🎧"), None);

        assert_eq!(sanitize_presence_field("OK").as_deref(), Some("OK"));
        assert_eq!(sanitize_presence_field(" 東京 ").as_deref(), Some("東京"));

        assert_eq!(build_activity_fields("A", "B"), (None, None));
        assert_eq!(
            build_activity_fields("Track Name", "X"),
            (Some("Track Name".to_string()), None)
        );
        assert_eq!(
            build_activity_fields("Q", "Artist Name"),
            (None, Some("Artist Name".to_string()))
        );
    }
}
