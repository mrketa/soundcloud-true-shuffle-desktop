use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use sc_model::{ResolvedStream, StreamPreference};

pub const DEFAULT_EXPIRY_MARGIN_MS: i64 = 120_000;
pub const DEFAULT_MAX_AGE_MS: i64 = 20 * 60 * 1000;
pub const DEFAULT_FALLBACK_MAX_AGE_MS: i64 = 5 * 60 * 1000;
pub const DEFAULT_MAX_ENTRIES: usize = 1024;

#[derive(Debug, Clone)]
struct CacheEntry {
    streams: Vec<ResolvedStream>,
    fetched_at_ms: i64,
    earliest_expires_at_ms: Option<i64>,
    has_unknown_expiry: bool,
}

#[derive(Debug, Clone)]
pub struct SignedStreamCache {
    entries: HashMap<(u64, StreamPreference), CacheEntry>,
    expiry_margin_ms: i64,
    max_age_ms: i64,
    max_entries: usize,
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
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }

    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    fn entry_is_expired(
        entry: &CacheEntry,
        now_ms: i64,
        expiry_margin_ms: i64,
        max_age_ms: i64,
    ) -> bool {
        if now_ms < entry.fetched_at_ms {
            return true;
        }
        let effective_max_age = if entry.earliest_expires_at_ms.is_some() && !entry.has_unknown_expiry
        {
            max_age_ms
        } else {
            max_age_ms.min(DEFAULT_FALLBACK_MAX_AGE_MS)
        };
        if now_ms.saturating_sub(entry.fetched_at_ms) >= effective_max_age {
            return true;
        }
        if let Some(exp) = entry.earliest_expires_at_ms
            && now_ms.saturating_add(expiry_margin_ms) >= exp
        {
            return true;
        }
        false
    }

    fn is_expired(&self, entry: &CacheEntry, now_ms: i64) -> bool {
        Self::entry_is_expired(entry, now_ms, self.expiry_margin_ms, self.max_age_ms)
    }

    pub fn invalidate_track(&mut self, track_id: u64) {
        self.entries.retain(|(id, _), _| *id != track_id);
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
        let expired = self
            .entries
            .get(&key)
            .is_some_and(|entry| self.is_expired(entry, now_ms));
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
        if self.max_entries == 0 {
            return;
        }
        let key = (track_id, pref);
        let expiry_margin_ms = self.expiry_margin_ms;
        let max_age_ms = self.max_age_ms;
        self.entries
            .retain(|_, entry| !Self::entry_is_expired(entry, now_ms, expiry_margin_ms, max_age_ms));

        let has_unknown_expiry = streams.iter().any(|s| s.expires_at_ms.is_none());
        let earliest_expires_at_ms = streams.iter().filter_map(|s| s.expires_at_ms).min();
        let candidate = CacheEntry {
            streams,
            fetched_at_ms: now_ms,
            earliest_expires_at_ms,
            has_unknown_expiry,
        };
        if self.is_expired(&candidate, now_ms) {
            return;
        }

        while self.entries.len() >= self.max_entries && !self.entries.contains_key(&key) {
            let oldest_key = self
                .entries
                .iter()
                .min_by_key(|((id, p), entry)| (entry.fetched_at_ms, *id, *p as u8))
                .map(|(k, _)| *k);
            let Some(victim) = oldest_key else {
                break;
            };
            self.entries.remove(&victim);
        }
        self.entries.insert(key, candidate);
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
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 1_299_999).is_some());
        // At 5min fallback max-age -> invalidated when no explicit expiry timestamp exists.
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 1_300_000).is_none());
    }

    #[test]
    fn invalidates_track_across_preferences() {
        let mut cache = SignedStreamCache::default();
        cache.insert_at(10, StreamPreference::Auto, vec![sample_stream(Some(2_000_000))], 1_000_000);
        cache.insert_at(10, StreamPreference::HlsAac, vec![sample_stream(Some(2_000_000))], 1_000_000);
        cache.insert_at(20, StreamPreference::Auto, vec![sample_stream(Some(2_000_000))], 1_000_000);

        cache.invalidate_track(10);
        assert!(cache.get_fresh_at(10, StreamPreference::Auto, 1_000_100).is_none());
        assert!(cache.get_fresh_at(10, StreamPreference::HlsAac, 1_000_100).is_none());
        assert!(cache.get_fresh_at(20, StreamPreference::Auto, 1_000_100).is_some());
    }

    #[test]
    fn evicts_on_clock_rollback_and_rejects_already_expired_inserts() {
        let mut cache = SignedStreamCache::new(120_000, 1_200_000);
        cache.insert_at(1, StreamPreference::Auto, vec![sample_stream(Some(2_000_000))], 1_000_000);
        // Clock jumps backward below fetched_at_ms -> treated as expired and removed.
        assert!(cache.get_fresh_at(1, StreamPreference::Auto, 999_999).is_none());
        assert!(cache.is_empty());

        // Already expired or within expiry margin -> refused on insert.
        cache.insert_at(2, StreamPreference::Auto, vec![sample_stream(Some(1_000_000))], 1_000_000);
        cache.insert_at(3, StreamPreference::Auto, vec![sample_stream(Some(1_119_999))], 1_000_000);
        assert!(cache.is_empty());
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 1_000_000).is_none());
        assert!(cache.get_fresh_at(3, StreamPreference::Auto, 1_000_000).is_none());
    }

    #[test]
    fn evicts_expired_then_oldest_when_max_entries_reached() {
        let mut cache = SignedStreamCache::new(100, 1_000).with_max_entries(2);
        cache.insert_at(1, StreamPreference::Auto, vec![sample_stream(None)], 100);
        cache.insert_at(2, StreamPreference::Auto, vec![sample_stream(None)], 200);
        cache.insert_at(3, StreamPreference::Auto, vec![sample_stream(None)], 300);

        assert_eq!(cache.len(), 2);
        assert!(cache.get_fresh_at(1, StreamPreference::Auto, 300).is_none());
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 300).is_some());
        assert!(cache.get_fresh_at(3, StreamPreference::Auto, 300).is_some());

        // Entry 2 expires at 1200, so inserting 4 at 1200 drops expired 2 while keeping 3.
        cache.insert_at(4, StreamPreference::Auto, vec![sample_stream(None)], 1_200);
        assert_eq!(cache.len(), 2);
        assert!(cache.get_fresh_at(2, StreamPreference::Auto, 1_200).is_none());
        assert!(cache.get_fresh_at(3, StreamPreference::Auto, 1_200).is_some());
        assert!(cache.get_fresh_at(4, StreamPreference::Auto, 1_200).is_some());
    }

    #[test]
    fn mixed_none_and_some_expiry_caps_ttl_at_five_minutes() {
        let mut cache = SignedStreamCache::new(120_000, 1_200_000);
        cache.insert_at(
            99,
            StreamPreference::Auto,
            vec![
                sample_stream(Some(5_000_000)),
                sample_stream(None),
            ],
            1_000_000,
        );
        assert!(cache.get_fresh_at(99, StreamPreference::Auto, 1_299_999).is_some());
        assert!(cache.get_fresh_at(99, StreamPreference::Auto, 1_300_000).is_none());

        // All streams having explicit expiry still get the full max_age_ms.
        cache.insert_at(
            100,
            StreamPreference::Auto,
            vec![
                sample_stream(Some(5_000_000)),
                sample_stream(Some(6_000_000)),
            ],
            1_000_000,
        );
        assert!(cache.get_fresh_at(100, StreamPreference::Auto, 1_500_000).is_some());
    }
}
