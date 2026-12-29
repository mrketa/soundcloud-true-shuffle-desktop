use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use iced::widget::image::Handle;

const MAX_IN_MEMORY_ARTWORK: usize = 400;
const HARD_MAX_IN_MEMORY_ARTWORK: usize = 600;
const MAX_FAILED_CACHE_ENTRIES: usize = 512;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(10);

/// Upgrade SoundCloud `-large.jpg` artwork URLs to crisp `-t200x200.jpg` thumbnails.
pub fn thumbnail_url(raw: &str) -> String {
    if raw.contains("-large.") {
        raw.replace("-large.", "-t200x200.")
    } else {
        raw.to_string()
    }
}

/// Upgrade SoundCloud `-large.` or `-t200x200.` artwork URLs to high-res `-t500x500.` covers
/// for the Hero Strip and Right Now Playing Island.
pub fn large_artwork_url(raw: &str) -> String {
    if raw.contains("-large.") {
        raw.replace("-large.", "-t500x500.")
    } else if raw.contains("-t200x200.") {
        raw.replace("-t200x200.", "-t500x500.")
    } else {
        raw.to_string()
    }
}

/// Ordered candidate URLs to try when fetching artwork, deduplicated while preserving order.
pub fn artwork_fallback_urls(raw: &str, large: bool) -> Vec<String> {
    let candidates = if large {
        vec![large_artwork_url(raw), thumbnail_url(raw), raw.to_string()]
    } else {
        vec![thumbnail_url(raw), raw.to_string()]
    };
    let mut out = Vec::with_capacity(candidates.len());
    for c in candidates {
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// Lightweight magic-byte sniff so HTML error pages or truncated responses never poison the cache.
pub fn is_valid_image_bytes(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    // JPEG
    if data[0] == 0xFF && data[1] == 0xD8 {
        return true;
    }
    // PNG
    if data[0..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return true;
    }
    // GIF
    if data[0..4] == *b"GIF8" {
        return true;
    }
    // WebP (RIFF....WEBP)
    if data[0..4] == *b"RIFF" && data[8..12] == *b"WEBP" {
        return true;
    }
    // BMP
    if data[0] == b'B' && data[1] == b'M' {
        return true;
    }
    false
}

#[derive(Default)]
pub struct ArtworkMemoryCache {
    handles: HashMap<String, Handle>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
    pinned: HashSet<String>,
    current_track_pinned: HashSet<String>,
    failed_at: HashMap<String, Instant>,
    max_entries: usize,
}

impl ArtworkMemoryCache {
    #[cfg(test)]
    fn with_capacity(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            ..Default::default()
        }
    }

    fn cap(&self) -> usize {
        if self.max_entries == 0 {
            MAX_IN_MEMORY_ARTWORK
        } else {
            self.max_entries
        }
    }

    pub fn get(&self, url: &str) -> Option<&Handle> {
        self.handles.get(url)
    }

    pub fn pin(&mut self, url: &str) {
        if !url.is_empty() {
            self.pinned.insert(url.to_string());
        }
    }

    pub fn set_pinned(&mut self, urls: HashSet<String>) {
        self.pinned = urls;
    }

    pub fn set_current_track_pinned(&mut self, urls: HashSet<String>) {
        self.current_track_pinned = urls;
    }

    fn is_pinned(&self, url: &str) -> bool {
        self.pinned.contains(url) || self.current_track_pinned.contains(url)
    }

    #[cfg(test)]
    pub fn pinned_len(&self) -> usize {
        self.pinned.len() + self.current_track_pinned.len()
    }

    pub fn should_fetch(&mut self, url: &str) -> bool {
        if url.is_empty() || self.handles.contains_key(url) || self.in_flight.contains(url) {
            return false;
        }
        if let Some(ts) = self.failed_at.get(url) {
            if ts.elapsed() < FAILED_RETRY_COOLDOWN {
                return false;
            }
            self.failed_at.remove(url);
        }
        self.in_flight.insert(url.to_string());
        true
    }

    pub fn mark_finished(&mut self, url: &str, bytes: Option<Vec<u8>>) {
        self.in_flight.remove(url);
        let Some(data) = bytes.filter(|b| is_valid_image_bytes(b)) else {
            if self.failed_at.len() >= MAX_FAILED_CACHE_ENTRIES {
                self.failed_at
                    .retain(|_, ts| ts.elapsed() < FAILED_RETRY_COOLDOWN);
                if self.failed_at.len() >= MAX_FAILED_CACHE_ENTRIES {
                    self.failed_at.clear();
                }
            }
            self.failed_at.insert(url.to_string(), Instant::now());
            return;
        };
        self.failed_at.remove(url);

        if self.handles.contains_key(url) {
            self.touch_order(url);
            return;
        }

        self.evict_if_needed();
        self.order.push_back(url.to_string());
        self.handles.insert(url.to_string(), Handle::from_bytes(data));
    }

    fn touch_order(&mut self, url: &str) {
        if let Some(pos) = self.order.iter().position(|u| u == url) {
            self.order.remove(pos);
        }
        self.order.push_back(url.to_string());
    }

    fn evict_if_needed(&mut self) {
        let cap = self.cap();
        let hard_cap = if self.max_entries == 0 {
            HARD_MAX_IN_MEMORY_ARTWORK
        } else {
            cap.saturating_mul(2)
        };
        if self.handles.len() < cap {
            return;
        }
        let mut skipped = VecDeque::new();
        while self.handles.len() >= cap {
            let Some(candidate) = self.order.pop_front() else {
                break;
            };
            if self.is_pinned(&candidate) && self.handles.len() < hard_cap {
                skipped.push_back(candidate);
            } else {
                self.pinned.remove(&candidate);
                self.current_track_pinned.remove(&candidate);
                self.handles.remove(&candidate);
            }
        }
        // Promote surviving pinned entries to the back so UI covers do not sit at the front forever.
        while let Some(item) = skipped.pop_front() {
            self.order.push_back(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jpeg() -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
        v.extend_from_slice(&[0u8; 16]);
        v
    }

    #[test]
    fn upgrades_soundcloud_artwork_urls_for_thumb_and_hero() {
        let raw = "https://i1.sndcdn.com/artworks-abc123-large.jpg";
        assert_eq!(
            thumbnail_url(raw),
            "https://i1.sndcdn.com/artworks-abc123-t200x200.jpg"
        );
        assert_eq!(
            large_artwork_url(raw),
            "https://i1.sndcdn.com/artworks-abc123-t500x500.jpg"
        );
        assert_eq!(
            large_artwork_url("https://i1.sndcdn.com/artworks-abc123-t200x200.jpg"),
            "https://i1.sndcdn.com/artworks-abc123-t500x500.jpg"
        );
        assert_eq!(
            large_artwork_url("https://i1.sndcdn.com/artworks-abc123-original.png"),
            "https://i1.sndcdn.com/artworks-abc123-original.png"
        );
    }

    #[test]
    fn builds_deduplicated_artwork_fallback_chains() {
        let raw = "https://i1.sndcdn.com/artworks-abc-large.jpg";
        assert_eq!(
            artwork_fallback_urls(raw, true),
            vec![
                "https://i1.sndcdn.com/artworks-abc-t500x500.jpg",
                "https://i1.sndcdn.com/artworks-abc-t200x200.jpg",
                "https://i1.sndcdn.com/artworks-abc-large.jpg",
            ]
        );
        assert_eq!(
            artwork_fallback_urls(raw, false),
            vec![
                "https://i1.sndcdn.com/artworks-abc-t200x200.jpg",
                "https://i1.sndcdn.com/artworks-abc-large.jpg",
            ]
        );
        let orig = "https://i1.sndcdn.com/artworks-abc-original.png";
        assert_eq!(artwork_fallback_urls(orig, true), vec![orig]);
    }

    #[test]
    fn validates_common_image_magic_bytes() {
        assert!(is_valid_image_bytes(&fake_jpeg()));
        assert!(is_valid_image_bytes(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0]));
        assert!(is_valid_image_bytes(b"GIF89a\0\0\0\0\0\0"));
        assert!(is_valid_image_bytes(b"RIFF\0\0\0\0WEBP\0\0"));
        assert!(!is_valid_image_bytes(b"<html>404 Not Found</html>"));
        assert!(!is_valid_image_bytes(&[]));
        assert!(!is_valid_image_bytes(&[0xFF, 0xD8, 0xFF]));
    }

    #[test]
    fn pinned_entries_survive_eviction_and_failed_urls_cooldown() {
        let mut cache = ArtworkMemoryCache::with_capacity(3);
        let pfp = "https://i1.sndcdn.com/avatars-pfp-t200x200.jpg";
        cache.pin(pfp);
        assert!(cache.should_fetch(pfp));
        cache.mark_finished(pfp, Some(fake_jpeg()));

        for i in 0..6 {
            let url = format!("https://i1.sndcdn.com/artworks-{i}-t200x200.jpg");
            assert!(cache.should_fetch(&url));
            cache.mark_finished(&url, Some(fake_jpeg()));
        }

        // Pinned user PFP must never be evicted.
        assert!(cache.get(pfp).is_some());
        assert!(cache.get("https://i1.sndcdn.com/artworks-0-t200x200.jpg").is_none());
        assert!(cache.get("https://i1.sndcdn.com/artworks-5-t200x200.jpg").is_some());

        // Failed fetch respects cooldown.
        let bad = "https://i1.sndcdn.com/bad.jpg";
        assert!(cache.should_fetch(bad));
        cache.mark_finished(bad, None);
        assert!(!cache.should_fetch(bad));
    }

    #[test]
    fn current_track_pinned_replaces_previous_without_leaking() {
        let mut cache = ArtworkMemoryCache::with_capacity(4);
        let pfp = "https://i1.sndcdn.com/avatars-pfp-t200x200.jpg";
        cache.pin(pfp);
        assert!(cache.should_fetch(pfp));
        cache.mark_finished(pfp, Some(fake_jpeg()));

        for i in 0..500u32 {
            let url = format!("https://i1.sndcdn.com/track-{i}-t200x200.jpg");
            let mut cur_pins = HashSet::new();
            cur_pins.insert(url.clone());
            cache.set_current_track_pinned(cur_pins);
            assert!(cache.should_fetch(&url));
            cache.mark_finished(&url, Some(fake_jpeg()));
        }

        assert!(cache.pinned_len() <= 2, "pinned leaked: {}", cache.pinned_len());
        assert!(cache.get(pfp).is_some(), "UI avatar pin must survive 500 tracks");
    }
}
