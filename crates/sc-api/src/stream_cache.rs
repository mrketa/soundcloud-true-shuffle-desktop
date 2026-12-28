use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use sc_model::{ResolvedStream, StreamPreference};

pub const DEFAULT_EXPIRY_MARGIN_MS: i64 = 120_000;
pub const DEFAULT_MAX_AGE_MS: i64 = 20 * 60 * 1000;

#[derive(Debug, Clone)]
struct CacheEntry {
    streams: Vec<ResolvedStream>,
    fetched_at_ms: i64,
    earliest_expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct SignedStreamCache {
    entries: HashMap<(u64, StreamPreference), CacheEntry>,
    expiry_margin_ms: i64,
    max_age_ms: i64,
}

impl Default for SignedStreamCache {
    fn default() -> Self {
        Self::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS)
    }
}

impl SignedStreamCache {
    pub fn new(expiry_margin_ms: i64, max_age_ms: i64) -> Self {
        Self {
            entries: HashMap::new(),
            expiry_margin_ms,
            max_age_ms,
        }
    }

    pub fn get_fresh(&mut self, track_id: u64, pref: StreamPreference) -> Option<Vec<ResolvedStream>> {
        self.get_fresh_at(track_id, pref, now_ms())
    }

    pub fn get_fresh_at(
        &mut self,
        track_id: u64,
        pref: StreamPreference,
        now_ms: i64,
    ) -> Option<Vec<ResolvedStream>> {
        let key = (track_id, pref);
        let expired = self.entries.get(&key).is_some_and(|entry| {
            if now_ms.saturating_sub(entry.fetched_at_ms) >= self.max_age_ms {
                return true;
            }
            if let Some(exp) = entry.earliest_expires_at_ms
                && now_ms.saturating_add(self.expiry_margin_ms) >= exp
            {
                return true;
            }
            false
        });
        if expired {
            self.entries.remove(&key);
            return None;
        }
        self.entries.get(&key).map(|e| e.streams.clone())
    }

    pub fn insert(&mut self, track_id: u64, pref: StreamPreference, streams: Vec<ResolvedStream>) {
        self.insert_at(track_id, pref, streams, now_ms());
    }

    pub fn insert_at(
        &mut self,
        track_id: u64,
        pref: StreamPreference,
        streams: Vec<ResolvedStream>,
        now_ms: i64,
    ) {
        let earliest_expires_at_ms = streams.iter().filter_map(|s| s.expires_at_ms).min();
        self.entries.insert(
            (track_id, pref),
            CacheEntry {
                streams,
                fetched_at_ms: now_ms,
                earliest_expires_at_ms,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_model::StreamEncryption;

    fn sample_stream(exp: Option<i64>) -> ResolvedStream {
        ResolvedStream {
            url: "https://playback.media-streaming.soundcloud.cloud/x.m3u8".to_string(),
            encryption: StreamEncryption::HlsPlain,
            protocol: "hls".to_string(),
            mime_type: "audio/mp4".to_string(),
            preset: "aac_160k".to_string(),
            expires_at_ms: exp,
            priority: 0,
        }
    }

    #[test]
    fn proactively_evicts_near_expiry_and_max_age() {
        let mut cache = SignedStreamCache::new(120_000, 1_200_000);
        cache.insert_at(1, StreamPreference::Auto, vec![sample_stream(Some(2_000_000))], 1_000_000);

        assert!(cache.get_fresh_at(1, StreamPreference::Auto, 1_500_000).is_some());
        // Within 120s expiry margin -> proactively invalidated.
        assert!(cache.get_fresh_at(1, StreamPreference::Auto, 1_880_000).is_none());

        cache.insert_at(2, StreamPreference::Auto, vec![sample_stream(None)], 1_000_000);
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 2_199_999).is_some());
        // At 20min max-age -> invalidated even without explicit expiry timestamp.
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 2_200_000).is_none());
    }
}
