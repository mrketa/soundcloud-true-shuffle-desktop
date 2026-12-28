use std::collections::{HashMap, HashSet, VecDeque};

use iced::widget::image::Handle;

const MAX_IN_MEMORY_ARTWORK: usize = 120;

/// Upgrade SoundCloud `-large.jpg` artwork URLs to crisp `-t200x200.jpg` thumbnails.
pub fn thumbnail_url(raw: &str) -> String {
    if raw.contains("-large.") {
        raw.replace("-large.", "-t200x200.")
    } else {
        raw.to_string()
    }
}

#[derive(Default)]
pub struct ArtworkMemoryCache {
    handles: HashMap<String, Handle>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
}

impl ArtworkMemoryCache {
    pub fn get(&self, url: &str) -> Option<&Handle> {
        self.handles.get(url)
    }

    pub fn should_fetch(&mut self, url: &str) -> bool {
        if url.is_empty() || self.handles.contains_key(url) || self.in_flight.contains(url) {
            return false;
        }
        self.in_flight.insert(url.to_string());
        true
    }

    pub fn mark_finished(&mut self, url: &str, bytes: Option<Vec<u8>>) {
        self.in_flight.remove(url);
        let Some(data) = bytes.filter(|b| !b.is_empty()) else {
            return;
        };
        if self.handles.contains_key(url) {
            return;
        }
        while self.handles.len() >= MAX_IN_MEMORY_ARTWORK {
            if let Some(evicted) = self.order.pop_front() {
                self.handles.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(url.to_string());
        self.handles.insert(url.to_string(), Handle::from_bytes(data));
    }
}
