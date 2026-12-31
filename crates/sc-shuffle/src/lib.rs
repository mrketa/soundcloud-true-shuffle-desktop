pub mod dj;
pub mod dj_radio;
pub mod dj_voice;

use std::collections::{HashMap, HashSet};

pub use dj::{
    AutoTransitionContext, CamelotKey, TrackMusicalProfile, harmonic_distance, parse_bpm,
    parse_camelot_key, pick_auto_mix_transition, sort_tracks_for_dj,
};
pub use dj_radio::{DjChapterKind, DjChapterPlan, DjPromptIntent, DjRadioLibrary, DjRadioSession};
pub use dj_voice::{
    DjAnnounceReason, DjDaypart, DjScriptGenerator, DjScriptLine, clean_artist_for_dj_speech,
    clean_genre_for_dj_speech, clean_title_for_dj_speech, normalize_for_speech,
};

use rand::seq::SliceRandom;
use sc_model::{DrmPolicy, QueueSnapshot, RepeatMode, Track};
use serde::{Deserialize, Serialize};

const MAX_HISTORY: usize = 500;
pub const MAX_QUEUE_TRACKS: usize = 10_000;
const SINGLE_TRACK_RETAIN_BEHIND: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceId {
    Likes,
    Playlist(u64),
    SystemPlaylist(String),
    Feed,
    UserTracks(u64),
    Reposts(u64),
    Search(String),
    SingleTrack(u64),
    TrackRadio(u64),
}

impl SourceId {
    pub fn label(&self) -> String {
        match self {
            SourceId::Likes => "Likes".to_string(),
            SourceId::Playlist(id) => format!("Playlist #{id}"),
            SourceId::SystemPlaylist(urn) => format!("System: {urn}"),
            SourceId::Feed => "Feed".to_string(),
            SourceId::UserTracks(id) => format!("User #{id}"),
            SourceId::Reposts(id) => format!("Reposts #{id}"),
            SourceId::Search(q) => format!("Search: {q}"),
            SourceId::SingleTrack(id) => format!("Track #{id}"),
            SourceId::TrackRadio(id) => format!("Radio #{id}"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncDiff {
    pub added: usize,
    pub removed: usize,
    pub updated: usize,
}

#[derive(Debug, Clone)]
pub struct TrueShuffleQueue {
    tracks: HashMap<u64, Track>,
    source_membership: HashMap<u64, HashSet<SourceId>>,
    active_sources: Vec<(SourceId, String)>,
    order: Vec<u64>,
    current_index: Option<usize>,
    play_next_count: usize,
    history: Vec<u64>,
    shuffle_enabled: bool,
    round: u64,
    next_round_order: Option<Vec<u64>>,
    current_removed: bool,
    current_removed_is_play_next: bool,
    current_removed_at_tail: bool,
    revision: u64,
    blocked_tracks: HashSet<u64>,
    blocked_artists: HashSet<u64>,
}

impl Default for TrueShuffleQueue {
    fn default() -> Self {
        Self::new(true)
    }
}

impl TrueShuffleQueue {
    pub fn new(shuffle_enabled: bool) -> Self {
        Self {
            tracks: HashMap::new(),
            source_membership: HashMap::new(),
            active_sources: Vec::new(),
            order: Vec::new(),
            current_index: None,
            play_next_count: 0,
            history: Vec::new(),
            shuffle_enabled,
            round: 1,
            next_round_order: None,
            current_removed: false,
            current_removed_is_play_next: false,
            current_removed_at_tail: false,
            revision: 0,
            blocked_tracks: HashSet::new(),
            blocked_artists: HashSet::new(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_current_removed(&self) -> bool {
        self.current_removed
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn is_blocked(&self, track: &Track) -> bool {
        self.blocked_tracks.contains(&track.id)
            || track
                .user
                .as_ref()
                .is_some_and(|u| u.id > 0 && self.blocked_artists.contains(&u.id))
    }

    pub fn set_blocklist(&mut self, tracks: HashSet<u64>, artists: HashSet<u64>) -> usize {
        let blocklist_changed = self.blocked_tracks != tracks || self.blocked_artists != artists;
        self.blocked_tracks = tracks;
        self.blocked_artists = artists;
        let to_remove: HashSet<u64> = self
            .tracks
            .iter()
            .filter(|(_, tr)| self.is_blocked(tr))
            .map(|(&id, _)| id)
            .collect();
        if to_remove.is_empty() {
            if blocklist_changed {
                self.bump_revision();
            }
            return 0;
        }
        for id in &to_remove {
            self.source_membership.remove(id);
            self.tracks.remove(id);
        }
        self.prune_removed_ids(&to_remove);
        self.shrink_oversized_collections();
        self.bump_revision();
        to_remove.len()
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn round(&self) -> u64 {
        self.round
    }

    pub fn shuffle_enabled(&self) -> bool {
        self.shuffle_enabled
    }

    pub fn set_shuffle_enabled(&mut self, enabled: bool) {
        if self.shuffle_enabled != enabled {
            self.shuffle_enabled = enabled;
            self.invalidate_and_prepare_next_round();
            self.bump_revision();
        }
    }

    pub fn update_track(&mut self, track: Track) {
        if track.id == 0 {
            return;
        }
        if let Some(slot) = self.tracks.get_mut(&track.id) {
            *slot = track;
            self.bump_revision();
        }
    }

    fn invalidate_and_prepare_next_round(&mut self) {
        self.next_round_order = None;
        self.ensure_next_round_prepared();
    }

    fn ensure_next_round_prepared(&mut self) {
        if !self.shuffle_enabled || self.order.len() <= 1 {
            self.next_round_order = None;
            return;
        }
        if self
            .next_round_order
            .as_ref()
            .is_some_and(|v| v.len() == self.order.len())
        {
            return;
        }
        let mut next = self.order.clone();
        let mut rng = rand::rng();
        next.shuffle(&mut rng);
        if let Some(cur_id) = if self.current_removed {
            None
        } else {
            self.current_index.and_then(|i| self.order.get(i).copied())
        } && next[0] == cur_id
        {
            let last = next.len() - 1;
            next.swap(0, last);
        }
        self.next_round_order = Some(next);
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    pub fn current_track(&self) -> Option<&Track> {
        let idx = self.current_index?;
        let id = self.order.get(idx)?;
        self.tracks.get(id)
    }

    pub fn track_at(&self, index: usize) -> Option<&Track> {
        let id = self.order.get(index)?;
        self.tracks.get(id)
    }

    pub fn order(&self) -> &[u64] {
        &self.order
    }

    pub fn active_sources(&self) -> &[(SourceId, String)] {
        &self.active_sources
    }

    pub fn blocked_tracks(&self) -> &HashSet<u64> {
        &self.blocked_tracks
    }

    pub fn blocked_artists(&self) -> &HashSet<u64> {
        &self.blocked_artists
    }

    pub fn history(&self) -> &[u64] {
        &self.history
    }

    pub fn track_by_id(&self, id: u64) -> Option<&Track> {
        self.tracks.get(&id)
    }

    pub fn replace_source(
        &mut self,
        source_id: SourceId,
        label: impl Into<String>,
        incoming: Vec<Track>,
        start_track_id: Option<u64>,
    ) {
        self.tracks.clear();
        self.source_membership.clear();
        self.active_sources.clear();
        self.order.clear();
        self.current_index = None;
        self.play_next_count = 0;
        self.history.clear();
        self.round = 1;

        let mut seen = HashSet::new();
        let mut ids = Vec::with_capacity(incoming.len());
        for track in incoming {
            if track.id == 0 || !seen.insert(track.id) || self.is_blocked(&track) {
                continue;
            }
            let id = track.id;
            self.tracks.insert(id, track);
            self.source_membership
                .entry(id)
                .or_default()
                .insert(source_id.clone());
            ids.push(id);
        }

        if self.shuffle_enabled && ids.len() > 1 {
            let mut rng = rand::rng();
            ids.shuffle(&mut rng);
        }

        if let Some(start_id) = start_track_id
            && let Some(pos) = ids.iter().position(|&id| id == start_id)
        {
            ids.remove(pos);
            ids.insert(0, start_id);
        }

        self.active_sources.push((source_id, label.into()));
        self.order = ids;
        self.current_index = if self.order.is_empty() { None } else { Some(0) };
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;
        self.shrink_oversized_collections();
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
    }

    pub fn merge_source(
        &mut self,
        source_id: SourceId,
        label: impl Into<String>,
        incoming: Vec<Track>,
    ) -> usize {
        let label_str = label.into();
        if let Some(existing) = self.active_sources.iter_mut().find(|(s, _)| s == &source_id) {
            existing.1 = label_str;
        } else {
            self.active_sources.push((source_id.clone(), label_str));
        }

        let mut existing_ids: HashSet<u64> = self.order.iter().copied().collect();
        let mut new_ids = Vec::new();
        let mut updated_any = false;
        for track in incoming {
            if track.id == 0 || self.is_blocked(&track) {
                continue;
            }
            let id = track.id;
            let keep_existing = self
                .tracks
                .get(&id)
                .is_some_and(|existing| !existing.is_stub() && track.is_stub());
            if !keep_existing {
                self.tracks.insert(id, track);
                updated_any = true;
            }
            let set = self.source_membership.entry(id).or_default();
            set.insert(source_id.clone());
            if existing_ids.insert(id) {
                new_ids.push(id);
            }
        }

        let added = new_ids.len();
        if !new_ids.is_empty() {
            if self.shuffle_enabled && new_ids.len() > 1 {
                let mut rng = rand::rng();
                new_ids.shuffle(&mut rng);
            }
            let insert_at = self
                .current_index
                .map(|idx| (idx + 1 + self.play_next_count).min(self.order.len()))
                .unwrap_or(self.order.len());
            self.order.splice(insert_at..insert_at, new_ids);
            if self.current_index.is_none() && !self.order.is_empty() {
                self.current_index = Some(0);
                self.current_removed = false;
                self.current_removed_at_tail = false;
            }
            self.prune_played_ephemeral_and_enforce_cap();
            self.invalidate_and_prepare_next_round();
        }
        if added > 0 || updated_any {
            self.bump_revision();
        }
        added
    }

    /// Appends tracks to the end of the play order, deduplicating by track ID against
    /// existing queue items (and duplicates within `tracks`) and registering them in the
    /// queue's track map, without disturbing the currently playing index. Returns count added.
    pub fn append_tracks(&mut self, tracks: Vec<Track>) -> usize {
        let mut existing_ids: HashSet<u64> = self.order.iter().copied().collect();
        let mut added = 0usize;
        let mut updated_any = false;

        for track in tracks {
            if track.id == 0 || self.is_blocked(&track) {
                continue;
            }
            let id = track.id;
            if existing_ids.insert(id) {
                self.tracks.insert(id, track);
                let set = self.source_membership.entry(id).or_default();
                if set.is_empty() {
                    set.insert(SourceId::SingleTrack(id));
                }
                self.order.push(id);
                added += 1;
            } else if self.tracks.get(&id).is_some_and(Track::is_stub) && !track.is_stub() {
                self.tracks.insert(id, track);
                updated_any = true;
            }
        }

        if self.current_index.is_none() && !self.order.is_empty() {
            self.current_index = Some(0);
            self.current_removed = false;
            self.current_removed_at_tail = false;
        }
        if added > 0 {
            self.prune_played_ephemeral_and_enforce_cap();
            self.invalidate_and_prepare_next_round();
        }
        if added > 0 || updated_any {
            self.bump_revision();
        }
        added
    }

    pub fn remove_source(&mut self, source_id: &SourceId) -> usize {
        self.active_sources.retain(|(s, _)| s != source_id);
        let mut to_remove = HashSet::new();
        for (&id, set) in &mut self.source_membership {
            set.remove(source_id);
            if set.is_empty() {
                to_remove.insert(id);
            }
        }
        let removed_count = to_remove.len();
        if removed_count == 0 {
            return 0;
        }
        for id in &to_remove {
            self.source_membership.remove(id);
            self.tracks.remove(id);
        }
        self.prune_removed_ids(&to_remove);
        self.shrink_oversized_collections();
        self.bump_revision();
        removed_count
    }

    pub fn sync_source(&mut self, source_id: &SourceId, latest: Vec<Track>) -> SyncDiff {
        let mut diff = SyncDiff::default();
        let mut latest_ids = HashSet::new();
        let mut newly_added = Vec::new();

        for track in latest {
            if track.id == 0 || self.is_blocked(&track) || !latest_ids.insert(track.id) {
                continue;
            }
            let id = track.id;
            if let Some(existing) = self.tracks.get(&id) {
                if !(!existing.is_stub() && track.is_stub()) {
                    self.tracks.insert(id, track);
                    diff.updated += 1;
                }
            } else {
                self.tracks.insert(id, track);
                newly_added.push(id);
                diff.added += 1;
            }
            self.source_membership
                .entry(id)
                .or_default()
                .insert(source_id.clone());
        }

        let had_added = !newly_added.is_empty();
        if had_added {
            if self.shuffle_enabled && newly_added.len() > 1 {
                let mut rng = rand::rng();
                newly_added.shuffle(&mut rng);
            }
            let insert_at = self
                .current_index
                .map(|idx| (idx + 1 + self.play_next_count).min(self.order.len()))
                .unwrap_or(self.order.len());
            self.order.splice(insert_at..insert_at, newly_added);
            if self.current_index.is_none() && !self.order.is_empty() {
                self.current_index = Some(0);
                self.current_removed = false;
                self.current_removed_at_tail = false;
            }
        }

        let mut to_remove = HashSet::new();
        for (&id, set) in &mut self.source_membership {
            if set.contains(source_id) && !latest_ids.contains(&id) {
                set.remove(source_id);
                if set.is_empty() {
                    to_remove.insert(id);
                }
            }
        }
        diff.removed = to_remove.len();
        for id in &to_remove {
            self.source_membership.remove(id);
            self.tracks.remove(id);
        }
        if !to_remove.is_empty() {
            self.prune_removed_ids(&to_remove);
        } else if had_added {
            self.invalidate_and_prepare_next_round();
        }
        if diff.added > 0 || diff.removed > 0 || diff.updated > 0 {
            self.bump_revision();
        }
        diff
    }

    fn prune_removed_ids(&mut self, removed: &HashSet<u64>) {
        let prev_cur_id = self.current_index.and_then(|i| self.order.get(i).copied());
        let prev_cur_idx = self.current_index.unwrap_or(0);
        let mut removed_before_cur = 0usize;
        let mut play_next_removed = 0usize;
        let play_next_start = prev_cur_idx.saturating_add(1);
        let play_next_end = play_next_start.saturating_add(self.play_next_count);

        for (i, &id) in self.order.iter().enumerate() {
            if removed.contains(&id) {
                if i < prev_cur_idx {
                    removed_before_cur += 1;
                } else if i >= play_next_start && i < play_next_end {
                    play_next_removed += 1;
                }
            }
        }

        self.order.retain(|id| !removed.contains(id));
        self.history.retain(|id| !removed.contains(id));
        self.play_next_count = self.play_next_count.saturating_sub(play_next_removed);

        let cur_removed = prev_cur_id.is_some_and(|cid| removed.contains(&cid));
        self.current_index = if self.order.is_empty() {
            self.play_next_count = 0;
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
            None
        } else if let Some(cid) = prev_cur_id
            && let Some(new_pos) = self.order.iter().position(|&id| id == cid)
        {
            Some(new_pos)
        } else {
            let shifted_idx = prev_cur_idx.saturating_sub(removed_before_cur);
            if shifted_idx >= self.order.len() {
                // Removed the active last track (and any items after it): keep pointer at the
                // new tail without setting current_removed so the next advance wraps cleanly
                // without pushing the unplayed predecessor into history.
                self.play_next_count = 0;
                self.current_removed = false;
                self.current_removed_is_play_next = false;
                self.current_removed_at_tail = cur_removed;
                Some(self.order.len() - 1)
            } else {
                if cur_removed {
                    let landed_on_pn = self.play_next_count > 0;
                    if landed_on_pn {
                        self.play_next_count -= 1;
                    }
                    self.current_removed = true;
                    self.current_removed_is_play_next = landed_on_pn;
                    self.current_removed_at_tail = false;
                }
                Some(shifted_idx)
            }
        };
        if let Some(cur) = self.current_index {
            self.play_next_count = self
                .play_next_count
                .min(self.order.len().saturating_sub(cur + 1));
        }
        self.invalidate_and_prepare_next_round();
    }

    pub fn reshuffle(&mut self) {
        if self.order.len() <= 1 {
            return;
        }
        let mut rng = rand::rng();
        if let Some(cur_idx) = self.current_index
            && cur_idx < self.order.len()
        {
            let cur_id = self.order[cur_idx];
            let mut rest: Vec<u64> = self
                .order
                .iter()
                .copied()
                .filter(|&id| id != cur_id)
                .collect();
            rest.shuffle(&mut rng);
            let mut rebuilt = Vec::with_capacity(self.order.len());
            rebuilt.push(cur_id);
            rebuilt.extend(rest);
            self.order = rebuilt;
            self.current_index = Some(0);
            self.play_next_count = 0;
        } else {
            self.order.shuffle(&mut rng);
        }
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
    }

    fn is_playable(&self, track_id: u64, drm_policy: DrmPolicy) -> bool {
        let Some(track) = self.tracks.get(&track_id) else {
            return false;
        };
        if self.is_blocked(track) {
            return false;
        }
        if drm_policy == DrmPolicy::SkipInShuffle && self.shuffle_enabled {
            let summary = track.transcoding_summary();
            if !summary.has_native_playable && (summary.widevine_drm > 0 || summary.unsupported_drm > 0) {
                return false;
            }
        }
        true
    }

    fn first_playable_in_order(
        &self,
        order: &[u64],
        start: usize,
        drm_policy: DrmPolicy,
    ) -> Option<(usize, u64)> {
        for (idx, &id) in order.iter().enumerate().skip(start) {
            if self.is_playable(id, drm_policy) {
                return Some((idx, id));
            }
        }
        None
    }

    fn first_playable_in_next_round(
        &self,
        next_order: &[u64],
        prev_id: Option<u64>,
        drm_policy: DrmPolicy,
    ) -> Option<(usize, u64)> {
        let (first_idx, first_id) = self.first_playable_in_order(next_order, 0, drm_policy)?;
        if let Some(pid) = prev_id
            && first_id == pid
        {
            for (alt_idx, &alt_id) in next_order.iter().enumerate().skip(first_idx + 1) {
                if alt_id != pid && self.is_playable(alt_id, drm_policy) {
                    return Some((alt_idx, alt_id));
                }
            }
        }
        Some((first_idx, first_id))
    }

    pub fn peek_next_playable(&self, drm_policy: DrmPolicy) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let start = if self.current_removed {
            self.current_index.unwrap_or(0)
        } else {
            self.current_index.map_or(0, |i| i + 1)
        };
        if let Some((_, id)) = self.first_playable_in_order(&self.order, start, drm_policy) {
            return self.tracks.get(&id);
        }
        let prev_id = if self.current_removed || self.current_removed_at_tail {
            None
        } else {
            self.current_index.and_then(|i| self.order.get(i).copied())
        };
        if self.shuffle_enabled && self.order.len() > 1 {
            let next_order = self
                .next_round_order
                .as_deref()
                .filter(|v| v.len() == self.order.len())
                .unwrap_or(&self.order);
            let (_, id) = self.first_playable_in_next_round(next_order, prev_id, drm_policy)?;
            return self.tracks.get(&id);
        }
        let (_, id) = self.first_playable_in_order(&self.order, 0, drm_policy)?;
        self.tracks.get(&id)
    }

    pub fn peek_next_playable_with_repeat(
        &self,
        drm_policy: DrmPolicy,
        repeat: RepeatMode,
    ) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        match repeat {
            RepeatMode::One => {
                if !self.current_removed
                    && let Some(cur) = self.current_track()
                    && self.is_playable(cur.id, drm_policy)
                {
                    return Some(cur);
                }
                self.peek_next_playable(drm_policy)
            }
            RepeatMode::All => self.peek_next_playable(drm_policy),
            RepeatMode::Off => {
                let start = if self.current_removed {
                    self.current_index.unwrap_or(0)
                } else {
                    self.current_index.map_or(0, |i| i + 1)
                };
                let (_, id) = self.first_playable_in_order(&self.order, start, drm_policy)?;
                self.tracks.get(&id)
            }
        }
    }

    pub fn advance_next_with_repeat(
        &mut self,
        drm_policy: DrmPolicy,
        repeat: RepeatMode,
        user_initiated: bool,
    ) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        if !user_initiated
            && repeat == RepeatMode::One
            && !self.current_removed
            && let Some(cur_id) = self.current_index.and_then(|i| self.order.get(i).copied())
            && self.is_playable(cur_id, drm_policy)
        {
            return self.tracks.get(&cur_id);
        }
        if repeat == RepeatMode::All || (user_initiated && repeat == RepeatMode::One) {
            return self.advance_next(drm_policy);
        }

        // RepeatMode::Off — advance strictly within current round without wrapping.
        let cur_idx = self.current_index;
        let prev_id = if self.current_removed || self.current_removed_at_tail {
            None
        } else {
            cur_idx.and_then(|i| self.order.get(i).copied())
        };
        let start_idx = if self.current_removed {
            cur_idx.unwrap_or(0)
        } else {
            cur_idx.map_or(0, |i| i + 1)
        };
        let mut play_next_left = if cur_idx.is_some() {
            self.play_next_count
        } else {
            0
        };
        for idx in start_idx..self.order.len() {
            let consumes_pn = if self.current_removed {
                Some(idx) != cur_idx
            } else {
                true
            };
            if consumes_pn && play_next_left > 0 {
                play_next_left -= 1;
            }
            let cand_id = self.order[idx];
            if self.is_playable(cand_id, drm_policy) {
                if let Some(pid) = prev_id {
                    self.push_history(pid);
                }
                self.play_next_count = play_next_left;
                self.current_index = Some(idx);
                self.current_removed = false;
                self.current_removed_is_play_next = false;
                self.current_removed_at_tail = false;
                self.prune_played_ephemeral_and_enforce_cap();
                self.ensure_next_round_prepared();
                self.bump_revision();
                return self.tracks.get(&cand_id);
            }
        }
        None
    }

    pub fn advance_next(&mut self, drm_policy: DrmPolicy) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let cur_idx = self.current_index;
        let prev_id = if self.current_removed || self.current_removed_at_tail {
            None
        } else {
            cur_idx.and_then(|i| self.order.get(i).copied())
        };
        let start_idx = if self.current_removed {
            cur_idx.unwrap_or(0)
        } else {
            cur_idx.map_or(0, |i| i + 1)
        };
        let mut play_next_left = if cur_idx.is_some() {
            self.play_next_count
        } else {
            0
        };

        for idx in start_idx..self.order.len() {
            let consumes_pn = if self.current_removed {
                Some(idx) != cur_idx
            } else {
                true
            };
            if consumes_pn && play_next_left > 0 {
                play_next_left -= 1;
            }
            let cand_id = self.order[idx];
            if self.is_playable(cand_id, drm_policy) {
                if let Some(pid) = prev_id {
                    self.push_history(pid);
                }
                self.play_next_count = play_next_left;
                self.current_index = Some(idx);
                self.current_removed = false;
                self.current_removed_is_play_next = false;
                self.current_removed_at_tail = false;
                self.prune_played_ephemeral_and_enforce_cap();
                self.ensure_next_round_prepared();
                self.bump_revision();
                return self.tracks.get(&cand_id);
            }
        }

        // Current round exhausted: inspect next round BEFORE mutating queue state.
        if self.shuffle_enabled && self.order.len() > 1 {
            if self
                .next_round_order
                .as_ref()
                .is_none_or(|v| v.len() != self.order.len())
            {
                self.ensure_next_round_prepared();
            }
            let (first_any_idx, chosen_idx, chosen_id) = {
                let next_order = self.next_round_order.as_deref()?;
                let (first_any_idx, _) =
                    self.first_playable_in_order(next_order, 0, drm_policy)?;
                let (chosen_idx, chosen_id) =
                    self.first_playable_in_next_round(next_order, prev_id, drm_policy)?;
                (first_any_idx, chosen_idx, chosen_id)
            };
            let mut new_order = self.next_round_order.take()?;
            if first_any_idx != chosen_idx {
                new_order.swap(first_any_idx, chosen_idx);
            }
            if let Some(pid) = prev_id {
                self.push_history(pid);
            }
            self.order = new_order;
            self.round += 1;
            self.play_next_count = 0;
            self.current_index = Some(first_any_idx);
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
            self.ensure_next_round_prepared();
            self.bump_revision();
            return self.tracks.get(&chosen_id);
        }

        let (idx, cand_id) = self.first_playable_in_order(&self.order, 0, drm_policy)?;
        if let Some(pid) = prev_id {
            self.push_history(pid);
        }
        self.round += 1;
        self.play_next_count = 0;
        self.current_index = Some(idx);
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;
        self.next_round_order = None;
        self.bump_revision();
        self.tracks.get(&cand_id)
    }

    pub fn go_prev(&mut self) -> Option<&Track> {
        while let Some(prev_id) = self.history.pop() {
            if let Some(pos) = self.order.iter().position(|&id| id == prev_id)
                && let Some(track) = self.tracks.get(&prev_id)
                && !self.is_blocked(track)
            {
                self.current_index = Some(pos);
                self.play_next_count = 0;
                self.current_removed = false;
                self.current_removed_is_play_next = false;
                self.current_removed_at_tail = false;
                self.invalidate_and_prepare_next_round();
                self.bump_revision();
                return self.tracks.get(&prev_id);
            }
        }
        None
    }

    pub fn jump_to(&mut self, index: usize) -> Option<&Track> {
        let id = *self.order.get(index)?;
        let track = self.tracks.get(&id)?;
        if self.is_blocked(track) {
            return None;
        }
        if !self.current_removed
            && !self.current_removed_at_tail
            && let Some(cur_id) = self.current_index.and_then(|i| self.order.get(i).copied())
        {
            self.push_history(cur_id);
        }
        self.current_index = Some(index);
        self.play_next_count = 0;
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
        self.tracks.get(&id)
    }

    /// Plays `track` immediately as current without disturbing existing FIFO Play-Next items.
    pub fn play_now(&mut self, track: Track) -> Option<&Track> {
        if track.id == 0 || self.is_blocked(&track) {
            return None;
        }
        let id = track.id;
        let keep_existing = self
            .tracks
            .get(&id)
            .is_some_and(|existing| !existing.is_stub() && track.is_stub());
        if !keep_existing {
            self.tracks.insert(id, track);
        }
        let set = self.source_membership.entry(id).or_default();
        if set.is_empty() {
            set.insert(SourceId::SingleTrack(id));
        }

        if self.current_index.is_none() || self.order.is_empty() {
            self.order.clear();
            self.order.push(id);
            self.current_index = Some(0);
            self.play_next_count = 0;
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
            self.invalidate_and_prepare_next_round();
            self.bump_revision();
            return self.tracks.get(&id);
        }

        let cur = self.current_index.unwrap_or(0).min(self.order.len() - 1);
        if !self.current_removed && self.order[cur] == id {
            self.current_removed_at_tail = false;
            self.invalidate_and_prepare_next_round();
            self.bump_revision();
            return self.tracks.get(&id);
        }
        if !self.current_removed && !self.current_removed_at_tail {
            let prev_id = self.order[cur];
            self.push_history(prev_id);
        }

        let existing_pos = self.order.iter().position(|&x| x == id);
        if self.current_removed {
            let preserve_cur_pn = self.current_removed_is_play_next;
            if let Some(pos) = existing_pos {
                if pos == cur {
                    self.current_index = Some(cur);
                } else {
                    let pn_start = cur + 1;
                    let pn_end = (pn_start + self.play_next_count).min(self.order.len());
                    if pos >= pn_start && pos < pn_end {
                        self.play_next_count = self.play_next_count.saturating_sub(1);
                    }
                    self.order.remove(pos);
                    let insert_idx = if pos < cur { cur - 1 } else { cur };
                    if preserve_cur_pn {
                        self.play_next_count += 1;
                    }
                    self.order.insert(insert_idx, id);
                    self.current_index = Some(insert_idx);
                }
            } else {
                if preserve_cur_pn {
                    self.play_next_count += 1;
                }
                self.order.insert(cur, id);
                self.current_index = Some(cur);
            }
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
        } else {
            let pn_start = cur + 1;
            let pn_end = (pn_start + self.play_next_count).min(self.order.len());
            let mut insert_idx = cur + 1;
            if let Some(pos) = existing_pos {
                if pos >= pn_start && pos < pn_end {
                    self.play_next_count = self.play_next_count.saturating_sub(1);
                }
                self.order.remove(pos);
                if pos < cur {
                    insert_idx = cur;
                }
            }
            let target = insert_idx.min(self.order.len());
            self.order.insert(target, id);
            self.current_index = Some(target);
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
        }

        if let Some(new_cur) = self.current_index {
            self.play_next_count = self
                .play_next_count
                .min(self.order.len().saturating_sub(new_cur + 1));
        }
        self.prune_played_ephemeral_and_enforce_cap();
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
        self.tracks.get(&id)
    }

    /// Queue a track to play immediately next, preserving FIFO order among multiple Play-Next items.
    pub fn play_next(&mut self, track: Track) -> bool {
        if track.id == 0 || self.is_blocked(&track) {
            return false;
        }
        let id = track.id;
        let cur_id = self.current_index.and_then(|i| self.order.get(i).copied());
        if cur_id == Some(id) {
            if self.current_removed {
                self.current_removed_is_play_next = true;
                self.bump_revision();
                return true;
            }
            return false;
        }

        let keep_existing = self
            .tracks
            .get(&id)
            .is_some_and(|existing| !existing.is_stub() && track.is_stub());
        if !keep_existing {
            self.tracks.insert(id, track);
        }
        let set = self.source_membership.entry(id).or_default();
        if set.is_empty() {
            set.insert(SourceId::SingleTrack(id));
        }

        if self.current_index.is_none() || self.order.is_empty() {
            self.order.clear();
            self.order.push(id);
            self.current_index = Some(0);
            self.play_next_count = 0;
            self.current_removed = false;
            self.current_removed_is_play_next = false;
            self.current_removed_at_tail = false;
            self.invalidate_and_prepare_next_round();
            self.bump_revision();
            return true;
        }

        if self.current_removed && !self.current_removed_is_play_next {
            let cur = self.current_index.unwrap_or(0).min(self.order.len() - 1);
            if let Some(existing_pos) = self.order.iter().position(|&x| x == id) {
                let pn_start = cur + 1;
                let pn_end = (pn_start + self.play_next_count).min(self.order.len());
                if existing_pos >= pn_start && existing_pos < pn_end {
                    self.play_next_count = self.play_next_count.saturating_sub(1);
                }
                self.order.remove(existing_pos);
                let target = if existing_pos < cur { cur - 1 } else { cur };
                self.order.insert(target, id);
                self.current_index = Some(target);
            } else {
                self.order.insert(cur, id);
                self.current_index = Some(cur);
            }
            self.current_removed_is_play_next = true;
            if let Some(new_cur) = self.current_index {
                self.play_next_count = self
                    .play_next_count
                    .min(self.order.len().saturating_sub(new_cur + 1));
            }
            self.prune_played_ephemeral_and_enforce_cap();
            if let Some(new_cur) = self.current_index {
                self.play_next_count = self
                    .play_next_count
                    .min(self.order.len().saturating_sub(new_cur + 1));
            }
            self.invalidate_and_prepare_next_round();
            self.bump_revision();
            return true;
        }

        if let Some(existing_pos) = self.order.iter().position(|&x| x == id) {
            let cur = self.current_index.unwrap_or(0);
            let pn_start = cur + 1;
            let pn_end = (pn_start + self.play_next_count).min(self.order.len());
            if existing_pos >= pn_start && existing_pos < pn_end {
                // Already queued in Play-Next window; keep FIFO order and count intact.
                return true;
            }
            self.order.remove(existing_pos);
            if existing_pos < cur {
                self.current_index = Some(cur - 1);
            }
            let updated_base = self.current_index.map_or(0, |i| i + 1);
            let target = (updated_base + self.play_next_count).min(self.order.len());
            self.order.insert(target, id);
        } else {
            let insert_base = self.current_index.map_or(0, |i| i + 1);
            let target = (insert_base + self.play_next_count).min(self.order.len());
            self.order.insert(target, id);
        }
        self.play_next_count += 1;
        if let Some(cur) = self.current_index {
            self.play_next_count = self
                .play_next_count
                .min(self.order.len().saturating_sub(cur + 1));
        }
        self.prune_played_ephemeral_and_enforce_cap();
        if let Some(cur) = self.current_index {
            self.play_next_count = self
                .play_next_count
                .min(self.order.len().saturating_sub(cur + 1));
        }
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
        true
    }

    /// Direct-Slot-Move: move item at `from` to `to` (both 0-indexed), keeping currently playing track pinned.
    pub fn move_slot(&mut self, from: usize, to: usize) -> bool {
        if from >= self.order.len() || to >= self.order.len() || from == to {
            return false;
        }
        let prev_cur = self.current_index;
        let cur_id = prev_cur.and_then(|i| self.order.get(i).copied());
        let includes_cur_pn = self.current_removed && self.current_removed_is_play_next;
        let prev_pn_start = prev_cur
            .map(|i| if includes_cur_pn { i } else { i + 1 })
            .unwrap_or(0);
        let prev_pn_len = if includes_cur_pn {
            self.play_next_count.saturating_add(1)
        } else {
            self.play_next_count
        };
        let prev_pn_end = prev_pn_start
            .saturating_add(prev_pn_len)
            .min(self.order.len());
        let prev_pn_len = prev_pn_end.saturating_sub(prev_pn_start);
        let moved_was_pn = prev_cur.is_some() && from >= prev_pn_start && from < prev_pn_end;

        let item = self.order.remove(from);
        self.order.insert(to, item);
        if !self.current_removed
            && let Some(cid) = cur_id
        {
            self.current_index = self.order.iter().position(|&id| id == cid);
        } else if self.current_removed
            && let Some(old_cur) = prev_cur
        {
            if from < old_cur && to >= old_cur {
                self.current_index = Some(old_cur - 1);
            } else if from > old_cur && to < old_cur {
                self.current_index = Some(old_cur + 1);
            }
        }
        if let (Some(old_cur), Some(new_cur)) = (prev_cur, self.current_index) {
            if !self.current_removed && from == old_cur {
                self.play_next_count = 0;
            } else {
                let new_pn_start = if includes_cur_pn {
                    new_cur
                } else {
                    new_cur + 1
                };
                let mut new_pn_len = prev_pn_len;
                if moved_was_pn {
                    let stayed_in_pn = to >= new_pn_start && to < new_pn_start + prev_pn_len;
                    if !stayed_in_pn {
                        new_pn_len = new_pn_len.saturating_sub(1);
                    }
                } else {
                    let entered_pn = to >= new_pn_start && to < new_pn_start + prev_pn_len;
                    if entered_pn {
                        new_pn_len = new_pn_len.saturating_add(1);
                    }
                }
                new_pn_len = new_pn_len.min(self.order.len().saturating_sub(new_pn_start));
                if includes_cur_pn {
                    if new_pn_len == 0 {
                        self.current_removed_is_play_next = false;
                        self.play_next_count = 0;
                    } else {
                        self.current_removed_is_play_next = true;
                        self.play_next_count = new_pn_len - 1;
                    }
                } else {
                    self.play_next_count = new_pn_len;
                }
            }
        }
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
        true
    }

    pub fn remove_at(&mut self, index: usize) -> Option<Track> {
        if index >= self.order.len() {
            return None;
        }
        let id = self.order.remove(index);
        self.history.retain(|&h| h != id);
        if let Some(cur) = self.current_index {
            let pn_start = cur + 1;
            let pn_end = pn_start.saturating_add(self.play_next_count);
            if self.order.is_empty() {
                self.current_index = None;
                self.play_next_count = 0;
                self.current_removed = false;
                self.current_removed_is_play_next = false;
                self.current_removed_at_tail = false;
            } else if index < cur {
                self.current_index = Some(cur - 1);
            } else if index == cur {
                if cur >= self.order.len() {
                    // Removed the active last track: stay at the new tail with current_removed=false
                    // so the next peek/advance wraps cleanly without pushing the unplayed predecessor
                    // into history.
                    self.play_next_count = 0;
                    self.current_index = Some(self.order.len() - 1);
                    self.current_removed = false;
                    self.current_removed_is_play_next = false;
                    self.current_removed_at_tail = true;
                } else {
                    let landed_on_pn = self.play_next_count > 0;
                    if landed_on_pn {
                        self.play_next_count -= 1;
                    }
                    self.current_index = Some(cur);
                    self.current_removed = true;
                    self.current_removed_is_play_next = landed_on_pn;
                    self.current_removed_at_tail = false;
                }
            } else if index >= pn_start && index < pn_end {
                self.play_next_count = self.play_next_count.saturating_sub(1);
            }
            if let Some(new_cur) = self.current_index {
                self.play_next_count = self
                    .play_next_count
                    .min(self.order.len().saturating_sub(new_cur + 1));
            }
        }
        self.source_membership.remove(&id);
        let removed = self.tracks.remove(&id);
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
        removed
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.source_membership.clear();
        self.active_sources.clear();
        self.order.clear();
        self.history.clear();
        self.current_index = None;
        self.play_next_count = 0;
        self.round = 1;
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;
        self.next_round_order = None;
        self.shrink_oversized_collections();
        self.bump_revision();
    }

    fn shrink_oversized_collections(&mut self) {
        if self.tracks.capacity() > 1024 && self.tracks.capacity() > self.tracks.len() * 4 {
            self.tracks.shrink_to_fit();
        }
        if self.source_membership.capacity() > 1024
            && self.source_membership.capacity() > self.source_membership.len() * 4
        {
            self.source_membership.shrink_to_fit();
        }
        if self.order.capacity() > 1024 && self.order.capacity() > self.order.len() * 4 {
            self.order.shrink_to_fit();
        }
        if let Some(next) = self.next_round_order.as_mut()
            && next.capacity() > 1024
            && next.capacity() > next.len() * 4
        {
            next.shrink_to_fit();
        }
        if self.history.capacity() > 1024 && self.history.capacity() > self.history.len() * 4 {
            self.history.shrink_to_fit();
        }
    }

    fn prune_played_ephemeral_and_enforce_cap(&mut self) {
        let Some(mut cur) = self.current_index else {
            return;
        };
        let mut removed_ids = HashSet::new();
        let prune_before = cur.saturating_sub(SINGLE_TRACK_RETAIN_BEHIND);
        if prune_before > 0 {
            let mut new_order = Vec::with_capacity(self.order.len());
            let mut removed_before_cur = 0usize;
            for (idx, &id) in self.order.iter().enumerate() {
                let is_single_only = self
                    .source_membership
                    .get(&id)
                    .is_some_and(|s| s.len() == 1 && s.contains(&SourceId::SingleTrack(id)));
                if idx < prune_before && is_single_only {
                    removed_ids.insert(id);
                    removed_before_cur += 1;
                } else {
                    new_order.push(id);
                }
            }
            if !removed_ids.is_empty() {
                self.order = new_order;
                cur = cur.saturating_sub(removed_before_cur);
                self.current_index = Some(cur);
            }
        }

        if self.order.len() > MAX_QUEUE_TRACKS {
            let mut excess = self.order.len() - MAX_QUEUE_TRACKS;
            let mut drop_indices = HashSet::new();
            // Pass 1: oldest played ephemeral (SingleTrack / Search-only) behind `cur`.
            for idx in 0..cur {
                if excess == 0 {
                    break;
                }
                let id = self.order[idx];
                let ephemeral = self.source_membership.get(&id).is_some_and(|s| {
                    !s.is_empty()
                        && s.iter()
                            .all(|src| matches!(src, SourceId::SingleTrack(_) | SourceId::Search(_)))
                });
                if ephemeral && drop_indices.insert(idx) {
                    excess -= 1;
                }
            }
            // Pass 2: oldest played tracks behind `cur`.
            for idx in 0..cur {
                if excess == 0 {
                    break;
                }
                if drop_indices.insert(idx) {
                    excess -= 1;
                }
            }
            // Pass 3: furthest upcoming tracks beyond play_next window if queue grew purely ahead.
            let protect_end = (cur + 1 + self.play_next_count).min(self.order.len());
            if excess > 0 {
                for idx in (protect_end..self.order.len()).rev() {
                    if excess == 0 {
                        break;
                    }
                    if drop_indices.insert(idx) {
                        excess -= 1;
                    }
                }
            }
            if !drop_indices.is_empty() {
                let mut new_order = Vec::with_capacity(self.order.len() - drop_indices.len());
                let mut removed_before_cur = 0usize;
                for (idx, &id) in self.order.iter().enumerate() {
                    if drop_indices.contains(&idx) {
                        removed_ids.insert(id);
                        if idx < cur {
                            removed_before_cur += 1;
                        }
                    } else {
                        new_order.push(id);
                    }
                }
                self.order = new_order;
                cur = cur.saturating_sub(removed_before_cur);
                self.current_index = if self.order.is_empty() {
                    None
                } else {
                    Some(cur.min(self.order.len() - 1))
                };
            }
        }

        if !removed_ids.is_empty() {
            for id in &removed_ids {
                self.tracks.remove(id);
                self.source_membership.remove(id);
            }
            self.history.retain(|id| !removed_ids.contains(id));
            self.next_round_order = None;
        }
    }

    pub fn reorder_by_ids(&mut self, ids: &[u64]) {
        let prev_cur_id = self.current_index.and_then(|i| self.order.get(i).copied());
        let mut seen = HashSet::with_capacity(self.order.len());
        let mut new_order = Vec::with_capacity(self.order.len());

        for &id in ids {
            if self.tracks.contains_key(&id) && seen.insert(id) {
                new_order.push(id);
            }
        }
        for &id in &self.order {
            if self.tracks.contains_key(&id) && seen.insert(id) {
                new_order.push(id);
            }
        }

        self.order = new_order;
        self.play_next_count = 0;
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;
        self.current_index = if self.order.is_empty() {
            None
        } else if let Some(cid) = prev_cur_id
            && let Some(pos) = self.order.iter().position(|&id| id == cid)
        {
            Some(pos)
        } else {
            Some(0)
        };
        self.invalidate_and_prepare_next_round();
        self.bump_revision();
    }

    pub fn filtered_indices(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return (0..self.order.len()).collect();
        }
        self.order
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let t = self.tracks.get(id)?;
                if t.title.to_lowercase().contains(&q)
                    || t.artist_name().to_lowercase().contains(&q)
                {
                    Some(i)
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn to_snapshot(&self, now_unix: u64) -> QueueSnapshot {
        QueueSnapshot {
            track_ids: self.order.clone(),
            current_index: self.current_index.unwrap_or(0),
            shuffle_enabled: self.shuffle_enabled,
            history_ids: self.history.clone(),
            updated_at_unix: now_unix,
        }
    }

    /// Loads an exact ordered DJ Radio chapter (+ optional lookahead chapter) into the queue.
    pub fn load_dj_radio_tracks(&mut self, label: impl Into<String>, incoming: Vec<Track>) {
        let lbl = label.into();
        let src = SourceId::Search(lbl.clone());
        self.tracks.clear();
        self.source_membership.clear();
        self.active_sources.clear();
        self.order.clear();
        self.current_index = None;
        self.play_next_count = 0;
        self.history.clear();
        self.round = 1;
        self.shuffle_enabled = false;
        self.next_round_order = None;
        self.current_removed = false;
        self.current_removed_is_play_next = false;
        self.current_removed_at_tail = false;

        let mut seen = HashSet::new();
        for tr in incoming {
            if tr.id == 0 || self.is_blocked(&tr) || !seen.insert(tr.id) {
                continue;
            }
            if self.order.len() >= MAX_QUEUE_TRACKS {
                break;
            }
            let id = tr.id;
            self.order.push(id);
            self.tracks.insert(id, tr);
            self.source_membership
                .entry(id)
                .or_default()
                .insert(src.clone());
        }
        if !self.order.is_empty() {
            self.active_sources.push((src, lbl));
            self.current_index = Some(0);
        }
        self.bump_revision();
    }

    /// Appends a lookahead DJ Radio chapter behind the active queue, pruning entries older than `max_behind`.
    pub fn append_dj_radio_tracks(
        &mut self,
        label: impl Into<String>,
        incoming: Vec<Track>,
        max_behind: usize,
    ) -> usize {
        let lbl = label.into();
        let src = SourceId::Search(lbl.clone());
        let cur = self.current_index.unwrap_or(0);
        let upcoming: HashSet<u64> = self
            .order
            .iter()
            .skip(cur)
            .copied()
            .collect();

        let mut added = 0usize;
        for tr in incoming {
            if tr.id == 0 || self.is_blocked(&tr) || upcoming.contains(&tr.id) {
                continue;
            }
            if self.order.len() >= MAX_QUEUE_TRACKS {
                break;
            }
            let id = tr.id;
            self.order.push(id);
            self.tracks.insert(id, tr);
            self.source_membership
                .entry(id)
                .or_default()
                .insert(src.clone());
            added += 1;
        }

        if let Some(cur_idx) = self.current_index
            && cur_idx > max_behind
        {
            let drop_n = cur_idx - max_behind;
            let dropped: Vec<u64> = self.order.drain(..drop_n).collect();
            self.current_index = Some(max_behind);
            let live_set: HashSet<u64> = self.order.iter().copied().collect();
            for id in dropped {
                if !live_set.contains(&id) {
                    self.tracks.remove(&id);
                    self.source_membership.remove(&id);
                }
            }
        }

        self.active_sources = vec![(src, lbl)];
        if added > 0 {
            self.bump_revision();
        }
        added
    }

    pub fn export_permalink_list(&self) -> String {
        self.order
            .iter()
            .filter_map(|id| self.tracks.get(id))
            .filter(|t| !t.permalink_url.is_empty())
            .map(|t| t.permalink_url.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn push_history(&mut self, id: u64) {
        if self.history.last() == Some(&id) {
            return;
        }
        self.history.push(id);
        if self.history.len() > MAX_HISTORY {
            let drain = self.history.len() - MAX_HISTORY;
            self.history.drain(..drain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_model::{TrackMedia, TrackUser, Transcoding, TranscodingFormat};

    fn make_track(id: u64, title: &str, artist: &str) -> Track {
        Track {
            id,
            title: title.to_string(),
            duration: 180_000,
            permalink_url: format!("https://soundcloud.com/{artist}/{id}"),
            user: Some(TrackUser {
                username: artist.to_string(),
                ..Default::default()
            }),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/t".to_string(),
                    format: Some(TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        }
    }

    fn make_drm_track(id: u64) -> Track {
        Track {
            id,
            title: format!("DRM {id}"),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/drm".to_string(),
                    format: Some(TranscodingFormat {
                        protocol: "ctr-encrypted-hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn round_wrap_increments_round_and_avoids_immediate_repeat() {
        let mut q = TrueShuffleQueue::new(true);
        let list: Vec<_> = (1..=5).map(|i| make_track(i, &format!("T{i}"), "A")).collect();
        q.replace_source(SourceId::Likes, "Likes", list, None);
        assert_eq!(q.round(), 1);

        let mut last_id = q.current_track().unwrap().id;
        for _ in 0..4 {
            last_id = q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id;
        }
        let next_round_first = q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id;
        assert_eq!(q.round(), 2);
        assert_ne!(next_round_first, last_id);
    }

    #[test]
    fn multi_source_merge_deduplicates_and_keeps_shared_tracks() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Playlist(1),
            "P1",
            vec![make_track(1, "Shared", "A"), make_track(2, "Only1", "A")],
            None,
        );
        let added = q.merge_source(
            SourceId::Playlist(2),
            "P2",
            vec![make_track(1, "Shared", "A"), make_track(3, "Only2", "B")],
        );
        assert_eq!(added, 1);
        assert_eq!(q.len(), 3);

        // Removing P1 removes Only1, keeps Shared because P2 still holds it.
        let removed = q.remove_source(&SourceId::Playlist(1));
        assert_eq!(removed, 1);
        assert!(q.track_by_id(1).is_some());
        assert!(q.track_by_id(2).is_none());
        assert!(q.track_by_id(3).is_some());

        // Removing P2 removes both Shared and Only2.
        assert_eq!(q.remove_source(&SourceId::Playlist(2)), 2);
        assert!(q.is_empty());
    }

    #[test]
    fn sync_source_adds_updates_and_removes_tracks() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "Old Title", "A"), make_track(2, "Gone", "B")],
            None,
        );
        let diff = q.sync_source(
            &SourceId::Likes,
            vec![make_track(1, "New Title", "A"), make_track(3, "Fresh", "C")],
        );
        assert_eq!(diff, SyncDiff { added: 1, removed: 1, updated: 1 });
        assert_eq!(q.track_by_id(1).unwrap().title, "New Title");
        assert!(q.track_by_id(2).is_none());
        assert!(q.track_by_id(3).is_some());
    }

    #[test]
    fn play_next_fifo_and_move_slot_preserve_current_track() {
        let mut q = TrueShuffleQueue::new(false);
        let tracks: Vec<_> = (1..=5).map(|i| make_track(i, &format!("T{i}"), "A")).collect();
        q.replace_source(SourceId::Likes, "Likes", tracks, Some(1));
        assert!(q.play_next(make_track(10, "N1", "A")));
        assert!(q.play_next(make_track(11, "N2", "A")));
        assert_eq!(q.order()[0..3], [1, 10, 11]);

        assert!(q.move_slot(0, 4));
        assert_eq!(q.current_track().unwrap().id, 1);
        assert_eq!(q.current_index(), Some(4));
    }

    #[test]
    fn skips_drm_only_tracks_when_skip_policy_active() {
        let mut q = TrueShuffleQueue::new(true);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "OK1", "A"), make_drm_track(2), make_track(3, "OK3", "B")],
            Some(1),
        );
        for _ in 0..4 {
            let t = q.advance_next(DrmPolicy::SkipInShuffle).unwrap();
            assert_ne!(t.id, 2);
        }
    }

    #[test]
    fn history_prev_and_search_filter() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "Ambient Rain", "ArtistA"),
                make_track(2, "Night Drive", "ArtistB"),
            ],
            Some(1),
        );
        assert_eq!(q.filtered_indices("drive"), vec![1]);
        assert_eq!(q.filtered_indices("artista"), vec![0]);

        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(q.go_prev().unwrap().id, 1);
    }

    #[test]
    fn merge_deduplicates_incoming_and_preserves_non_stub_tracks() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Playlist(1),
            "P1",
            vec![make_track(1, "Full Title", "Artist")],
            Some(1),
        );
        let stub = Track {
            id: 1,
            ..Default::default()
        };
        let added = q.merge_source(
            SourceId::Playlist(2),
            "P2",
            vec![stub.clone(), make_track(2, "New", "B"), make_track(2, "New Dup", "B")],
        );
        assert_eq!(added, 1);
        assert_eq!(q.order(), &[1, 2]);
        assert_eq!(q.track_by_id(1).unwrap().title, "Full Title");

        let diff = q.sync_source(&SourceId::Playlist(1), vec![stub]);
        assert_eq!(diff.updated, 0);
        assert_eq!(q.track_by_id(1).unwrap().title, "Full Title");
    }

    #[test]
    fn all_drm_queue_does_not_mutate_on_advance_and_play_next_invariants_hold() {
        let mut drm_q = TrueShuffleQueue::new(true);
        drm_q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_drm_track(1), make_drm_track(2)],
            Some(1),
        );
        let order_before = drm_q.order().to_vec();
        assert!(drm_q.advance_next(DrmPolicy::SkipInShuffle).is_none());
        assert_eq!(drm_q.round(), 1);
        assert!(drm_q.history().is_empty());
        assert_eq!(drm_q.order(), order_before.as_slice());

        // Empty queue play_next must leave play_next_count = 0.
        let mut q = TrueShuffleQueue::new(false);
        assert!(q.play_next(make_track(1, "First", "A")));
        assert_eq!(q.play_next_count, 0);
        assert!(q.play_next(make_track(2, "PN1", "A")));
        assert!(q.play_next(make_track(3, "PN2", "A")));
        // Re-adding already-in-Play-Next item must not double-increment count.
        assert!(q.play_next(make_track(2, "PN1", "A")));
        assert_eq!(q.play_next_count, 2);

        // Moving a non-PN item out/in and removing a PN item keeps count exact.
        q.merge_source(SourceId::Likes, "Likes", vec![make_track(4, "Tail", "A")]);
        assert_eq!(q.order(), &[1, 2, 3, 4]);
        assert!(q.move_slot(1, 3)); // move PN item 2 out to tail
        assert_eq!(q.play_next_count, 1);
        assert_eq!(q.remove_at(1).unwrap().id, 3); // remove remaining PN item
        assert_eq!(q.play_next_count, 0);

        // Skip DRM in Play-Next decrements play_next_count properly.
        let mut q2 = TrueShuffleQueue::new(true);
        q2.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "Cur", "A"), make_track(4, "Rest", "A")],
            Some(1),
        );
        q2.play_next(make_drm_track(2));
        q2.play_next(make_track(3, "OKNext", "A"));
        assert_eq!(q2.play_next_count, 2);
        assert_eq!(q2.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(q2.play_next_count, 0);

        // Deleted track purged from history so go_prev skips it.
        q2.advance_next(DrmPolicy::SkipInShuffle);
        let cur_idx = q2.current_index().unwrap();
        let prev_pos = q2.order().iter().position(|&id| id == 3).unwrap();
        q2.remove_at(prev_pos);
        assert!(cur_idx < 10);
        assert_eq!(q2.go_prev().unwrap().id, 1);
        assert_eq!(q2.play_next_count, 0);

        // Unicode case-insensitive search.
        let mut qu = TrueShuffleQueue::new(false);
        qu.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "Südwind", "Björk")],
            Some(1),
        );
        assert_eq!(qu.filtered_indices("süd"), vec![0]);
        assert_eq!(qu.filtered_indices("björk"), vec![0]);
    }

    #[test]
    fn clear_resets_queue_state() {
        let mut q = TrueShuffleQueue::new(false);
        let tracks: Vec<_> = (1..=3).map(|i| make_track(i, &format!("T{i}"), "A")).collect();
        q.replace_source(SourceId::Likes, "Likes", tracks, Some(1));
        assert!(q.play_next(make_track(99, "Next", "A")));
        assert!(q.advance_next(DrmPolicy::SkipInShuffle).is_some());
        q.round = 4;

        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.len(), 0);
        assert_eq!(q.current_index(), None);
        assert!(q.current_track().is_none());
        assert!(q.active_sources().is_empty());
        assert!(q.history().is_empty());
        assert_eq!(q.round(), 1);
        assert_eq!(q.play_next_count, 0);
        assert!(q.track_by_id(1).is_none());
    }

    #[test]
    fn reorder_by_ids_handles_full_partial_unknown_and_duplicate_ids() {
        let mut q = TrueShuffleQueue::new(false);
        let tracks: Vec<_> = (1..=4).map(|i| make_track(i, &format!("T{i}"), "A")).collect();
        q.replace_source(SourceId::Likes, "Likes", tracks, Some(2));
        assert!(q.play_next(make_track(5, "PN", "A")));
        assert_eq!(q.order(), &[2, 5, 1, 3, 4]);
        assert_eq!(q.current_track().unwrap().id, 2);
        assert_eq!(q.play_next_count, 1);

        // Full reorder with duplicate and unknown IDs ignored.
        q.reorder_by_ids(&[4, 999, 2, 4, 1, 5, 3, 0]);
        assert_eq!(q.order(), &[4, 2, 1, 5, 3]);
        assert_eq!(q.current_track().unwrap().id, 2);
        assert_eq!(q.current_index(), Some(1));
        assert_eq!(q.play_next_count, 0);

        // Partial reorder preserves remaining existing tracks in prior relative order.
        q.reorder_by_ids(&[3, 999, 3, 5]);
        assert_eq!(q.order(), &[3, 5, 4, 2, 1]);
        assert_eq!(q.current_track().unwrap().id, 2);
        assert_eq!(q.current_index(), Some(3));

        // Empty order leaves existing order untouched and keeps current track pointer valid.
        q.reorder_by_ids(&[]);
        assert_eq!(q.order(), &[3, 5, 4, 2, 1]);
        assert_eq!(q.current_index(), Some(3));

        // Empty queue stays None.
        let mut empty = TrueShuffleQueue::new(false);
        empty.reorder_by_ids(&[1, 2]);
        assert!(empty.is_empty());
        assert_eq!(empty.current_index(), None);

        // Clearing stale current_removed / current_removed_is_play_next on non-empty reorder.
        let mut removed = TrueShuffleQueue::new(false);
        removed.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "T1", "A"), make_track(2, "T2", "A")],
            Some(1),
        );
        assert!(removed.play_next(make_track(3, "PN", "A")));
        assert_eq!(removed.remove_at(0).unwrap().id, 1);
        assert!(removed.current_removed);
        assert!(removed.current_removed_is_play_next);
        removed.reorder_by_ids(&[2, 3]);
        assert!(!removed.current_removed);
        assert!(!removed.current_removed_is_play_next);
    }

    #[test]
    fn append_tracks_deduplicates_preserves_current_index_and_handles_empty_queue() {
        let mut q = TrueShuffleQueue::new(true);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "T1", "A"),
                make_track(2, "T2", "A"),
                make_track(3, "T3", "A"),
            ],
            Some(1),
        );
        let _ = q.advance_next(DrmPolicy::SkipInShuffle);
        let cur_idx_before = q.current_index();
        let cur_id_before = q.current_track().unwrap().id;
        let order_before = q.order().to_vec();

        // Appends new unique tracks to end, ignores id == 0, existing IDs, and intra-batch duplicates.
        let added = q.append_tracks(vec![
            Track { id: 0, ..Default::default() },
            make_track(2, "Dup Existing", "A"),
            make_track(4, "T4", "B"),
            make_track(5, "T5", "C"),
            make_track(4, "Dup In Batch", "B"),
        ]);
        assert_eq!(added, 2);
        assert_eq!(q.current_index(), cur_idx_before);
        assert_eq!(q.current_track().unwrap().id, cur_id_before);
        let mut expected_order = order_before;
        expected_order.extend([4, 5]);
        assert_eq!(q.order(), expected_order.as_slice());
        assert_eq!(q.track_by_id(4).unwrap().title, "T4");
        assert_eq!(q.track_by_id(5).unwrap().title, "T5");
        // Existing non-stub track metadata is preserved.
        assert_eq!(q.track_by_id(2).unwrap().title, "T2");

        // Appending into an empty queue initializes current_index to Some(0).
        let mut empty_q = TrueShuffleQueue::new(false);
        assert_eq!(empty_q.append_tracks(vec![Track { id: 0, ..Default::default() }]), 0);
        assert_eq!(empty_q.current_index(), None);
        assert_eq!(
            empty_q.append_tracks(vec![make_track(10, "First", "X"), make_track(11, "Second", "Y")]),
            2
        );
        assert_eq!(empty_q.order(), &[10, 11]);
        assert_eq!(empty_q.current_index(), Some(0));
        assert_eq!(empty_q.current_track().unwrap().id, 10);
    }

    #[test]
    fn jump_to_selects_valid_index_pushes_history_and_rejects_oob() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "T1", "A"),
                make_track(2, "T2", "A"),
                make_track(3, "T3", "A"),
            ],
            Some(1),
        );
        assert!(q.play_next(make_track(9, "PN", "A")));
        assert_eq!(q.play_next_count, 1);

        assert!(q.jump_to(99).is_none());
        assert_eq!(q.current_index(), Some(0));
        assert!(q.history().is_empty());

        let jumped = q.jump_to(3).unwrap();
        assert_eq!(jumped.id, 3);
        assert_eq!(q.current_index(), Some(3));
        assert_eq!(q.play_next_count, 0);
        assert_eq!(q.history(), &[1]);
    }

    #[test]
    fn high_drm_ratio_shuffle_never_returns_none_or_drm_over_200_advances() {
        let mut q1 = TrueShuffleQueue::new(true);
        q1.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "OK1", "A"), make_drm_track(2), make_drm_track(3)],
            Some(1),
        );
        for step in 0..200 {
            let t = q1
                .advance_next(DrmPolicy::SkipInShuffle)
                .unwrap_or_else(|| panic!("q1 returned None at step {step}"));
            assert_eq!(t.id, 1);
        }

        let mut q2 = TrueShuffleQueue::new(true);
        q2.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "OK1", "A"),
                make_track(2, "OK2", "A"),
                make_drm_track(3),
                make_drm_track(4),
                make_drm_track(5),
            ],
            Some(1),
        );
        let mut prev_id = 1;
        for step in 0..200 {
            let t = q2
                .advance_next(DrmPolicy::SkipInShuffle)
                .unwrap_or_else(|| panic!("q2 returned None at step {step}"));
            assert!(t.id == 1 || t.id == 2, "unexpected DRM track {} at step {step}", t.id);
            assert_ne!(t.id, prev_id, "unexpected repeat of {} at step {step}", t.id);
            prev_id = t.id;
        }
    }

    #[test]
    fn peek_next_playable_matches_advance_next_across_100_round_wraparounds() {
        for mixed_drm in [false, true] {
            let mut q = TrueShuffleQueue::new(true);
            let tracks: Vec<Track> = (1..=10)
                .map(|i| {
                    if mixed_drm && i % 2 == 0 {
                        make_drm_track(i)
                    } else {
                        make_track(i, &format!("T{i}"), "A")
                    }
                })
                .collect();
            q.replace_source(SourceId::Likes, "Likes", tracks, Some(1));

            let policy = DrmPolicy::SkipInShuffle;
            let mut wraps = 0u64;
            while wraps < 100 {
                let prev_round = q.round();
                let peeked = q.peek_next_playable(policy).unwrap().id;
                let advanced = q.advance_next(policy).unwrap().id;
                assert_eq!(
                    peeked, advanced,
                    "mismatch (mixed_drm={mixed_drm}, round={prev_round})"
                );
                if q.round() > prev_round {
                    wraps += 1;
                }
            }
            assert!(q.round() >= 101);
        }
    }

    #[test]
    fn removing_current_track_preserves_play_next_and_yields_pn1_first() {
        // Via remove_at(1)
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(5, "Tail", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert!(q.play_next(make_track(3, "PN1", "Artist")));
        assert!(q.play_next(make_track(4, "PN2", "Artist")));
        assert_eq!(q.order(), &[1, 2, 3, 4, 5]);
        assert_eq!(q.play_next_count, 2);

        let cur_idx = q.current_index().unwrap();
        assert_eq!(cur_idx, 1);
        assert_eq!(q.remove_at(cur_idx).unwrap().id, 2);
        assert_eq!(q.play_next_count, 1);
        assert!(q.current_removed);
        assert_eq!(q.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        let next1 = q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id;
        assert_eq!(next1, 3);
        assert!(!q.current_removed);
        assert_eq!(q.play_next_count, 1);
        // Unplayed PN1 must not be pushed into history (only previously played 1 is present).
        assert_eq!(q.history(), &[1]);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);
        assert_eq!(q.play_next_count, 0);

        // Via sync_source removing Cur (SingleTrack retains PN1/PN2)
        let mut qs = TrueShuffleQueue::new(false);
        qs.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(5, "Tail", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert!(qs.play_next(make_track(3, "PN1", "Artist")));
        assert!(qs.play_next(make_track(4, "PN2", "Artist")));
        let diff = qs.sync_source(
            &SourceId::Likes,
            vec![make_track(1, "A", "Artist"), make_track(5, "Tail", "Artist")],
        );
        assert_eq!(diff.removed, 1);
        assert_eq!(qs.play_next_count, 1);
        assert!(qs.current_removed);
        assert_eq!(qs.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);

        // Via remove_source removing source holding Cur
        let mut qr = TrueShuffleQueue::new(false);
        qr.replace_source(SourceId::Playlist(1), "P1", vec![make_track(2, "Cur", "Artist")], Some(2));
        qr.merge_source(
            SourceId::Playlist(2),
            "P2",
            vec![make_track(1, "A", "Artist"), make_track(5, "Tail", "Artist")],
        );
        assert!(qr.play_next(make_track(3, "PN1", "Artist")));
        assert!(qr.play_next(make_track(4, "PN2", "Artist")));
        assert_eq!(qr.remove_source(&SourceId::Playlist(1)), 1);
        assert_eq!(qr.play_next_count, 1);
        assert!(qr.current_removed);
        assert_eq!(qr.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(qr.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(qr.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);
    }

    #[test]
    fn play_now_preserves_play_next_window_and_update_track_keeps_order() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![make_track(1, "A", "Artist"), make_track(2, "B", "Artist")],
            Some(1),
        );
        assert!(q.play_next(make_track(10, "PN1", "Artist")));
        assert!(q.play_next(make_track(11, "PN2", "Artist")));

        assert_eq!(q.play_now(make_track(99, "Hero", "DJ")).unwrap().id, 99);
        assert_eq!(q.current_track().unwrap().id, 99);
        assert_eq!(q.play_next_count, 2);
        assert_eq!(q.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 10);
        assert_eq!(q.history(), &[1]);

        let order_before = q.order().to_vec();
        let idx_before = q.current_index();
        let mut updated = make_track(99, "Hero Hydrated", "DJ");
        updated.track_authorization = "fresh_auth_token".to_string();
        q.update_track(updated);
        assert_eq!(q.order(), order_before.as_slice());
        assert_eq!(q.current_index(), idx_before);
        assert_eq!(q.track_by_id(99).unwrap().title, "Hero Hydrated");
        assert_eq!(
            q.track_by_id(99).unwrap().track_authorization,
            "fresh_auth_token"
        );

        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 10);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 11);
    }

    #[test]
    fn play_now_and_play_next_after_removing_current_preserve_single_play_next() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(5, "Tail", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert!(q.play_next(make_track(3, "PN1", "Artist")));
        assert_eq!(q.play_next_count, 1);

        // Remove Cur -> PN1 shifts into cur with current_removed=true & current_removed_is_play_next=true.
        assert_eq!(q.remove_at(1).unwrap().id, 2);
        assert!(q.current_removed);
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 0);

        // play_next(PN1) must report true (already queued next).
        assert!(q.play_next(make_track(3, "PN1", "Artist")));
        assert_eq!(q.order(), &[1, 3, 5]);

        // play_now(Hero) inserts ahead of PN1 and restores PN1's Play-Next protection!
        assert_eq!(q.play_now(make_track(99, "Hero", "DJ")).unwrap().id, 99);
        assert!(!q.current_removed);
        assert!(!q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 1);
        assert_eq!(q.order(), &[1, 99, 3, 5]);

        // Adding another Play-Next item queues behind PN1 (FIFO preserved).
        assert!(q.play_next(make_track(4, "PN2", "Artist")));
        assert_eq!(q.play_next_count, 2);
        assert_eq!(q.order(), &[1, 99, 3, 4, 5]);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);
    }

    #[test]
    fn removing_active_last_track_wraps_without_replaying_predecessor() {
        // Via remove_at
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "B", "Artist"),
                make_track(3, "C", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(q.current_index(), Some(2));

        assert_eq!(q.remove_at(2).unwrap().id, 3);
        assert!(!q.current_removed);
        assert_eq!(q.current_index(), Some(1));
        assert_eq!(q.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        assert_eq!(q.round(), 2);

        // Via sync_source / prune_removed_ids
        let mut qs = TrueShuffleQueue::new(false);
        qs.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "B", "Artist"),
                make_track(3, "C", "Artist"),
                make_track(4, "D", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        let diff = qs.sync_source(
            &SourceId::Likes,
            vec![make_track(1, "A", "Artist"), make_track(2, "B", "Artist")],
        );
        assert_eq!(diff.removed, 2);
        assert!(!qs.current_removed);
        assert_eq!(qs.current_index(), Some(1));
        assert_eq!(qs.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        assert_eq!(qs.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        assert_eq!(qs.round(), 2);
    }

    #[test]
    fn blocklist_filters_ingest_purges_live_queue_and_restores_on_unblock() {
        let mut t1 = make_track(1, "Keep A", "Good Artist");
        t1.user.as_mut().unwrap().id = 10;
        let mut t2 = make_track(2, "Block Track", "Good Artist");
        t2.user.as_mut().unwrap().id = 10;
        let mut t3 = make_track(3, "Block Artist", "Bad Artist");
        t3.user.as_mut().unwrap().id = 20;
        let mut t4 = make_track(4, "Keep B", "Other Artist");
        t4.user.as_mut().unwrap().id = 30;

        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![t1.clone(), t2.clone(), t3.clone(), t4.clone()],
            Some(1),
        );
        assert_eq!(q.len(), 4);
        assert_eq!(q.current_track().unwrap().id, 1);

        let removed = q.set_blocklist(HashSet::from([2]), HashSet::from([20]));
        assert_eq!(removed, 2);
        assert_eq!(q.len(), 2);
        assert_eq!(q.current_track().unwrap().id, 1);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);

        // Re-merging blocked items must skip them.
        assert_eq!(q.merge_source(SourceId::Feed, "Feed", vec![t2.clone(), t3.clone()]), 0);
        assert_eq!(q.append_tracks(vec![t2.clone(), t3.clone()]), 0);

        // Unblocking allows re-ingestion.
        assert_eq!(q.set_blocklist(HashSet::new(), HashSet::new()), 0);
        assert_eq!(q.merge_source(SourceId::Feed, "Feed", vec![t2, t3]), 2);
        assert_eq!(q.len(), 4);
    }

    #[test]
    fn revision_increments_and_blocklist_enforced_in_play_now_play_next_jump_and_sync() {
        let mut t1 = make_track(1, "Keep A", "Good");
        t1.user.as_mut().unwrap().id = 10;
        let mut blocked_artist_full = make_track(2, "Hydrated Blocked", "Bad");
        blocked_artist_full.user.as_mut().unwrap().id = 99;
        let blocked_stub = Track {
            id: 2,
            ..Default::default()
        };
        let mut blocked_track = make_track(3, "Blocked Track", "Good");
        blocked_track.user.as_mut().unwrap().id = 10;

        let mut q = TrueShuffleQueue::new(false);
        assert_eq!(q.revision(), 0);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![t1.clone(), blocked_stub.clone()],
            Some(1),
        );
        let r1 = q.revision();
        assert!(r1 > 0);

        assert_eq!(q.set_blocklist(HashSet::from([3]), HashSet::from([99])), 0);
        let r2 = q.revision();
        assert!(r2 > r1);

        // play_now and play_next reject blocked tracks.
        assert!(q.play_now(blocked_track.clone()).is_none());
        assert!(q.play_now(blocked_artist_full.clone()).is_none());
        assert!(!q.play_next(blocked_track));
        assert!(!q.play_next(blocked_artist_full.clone()));

        // sync_source hydrating stub to a blocked artist must prune it instead of keeping it.
        let diff = q.sync_source(&SourceId::Likes, vec![t1, blocked_artist_full]);
        assert_eq!(diff.removed, 1);
        assert!(q.track_by_id(2).is_none());
        assert_eq!(q.order(), &[1]);
        assert!(q.revision() > r2);

        // jump_to rejects a blocked track if somehow still present in tracks map.
        q.tracks.insert(77, make_track(77, "Direct", "Bad"));
        q.tracks.get_mut(&77).unwrap().user.as_mut().unwrap().id = 99;
        q.order.push(77);
        assert!(q.jump_to(1).is_none());
        assert_eq!(q.current_index(), Some(0));
    }

    #[test]
    fn current_removed_tail_history_and_play_next_and_move_slot() {
        // Tail removal does not push unplayed predecessor into history.
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "B", "Artist"),
                make_track(3, "C", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);
        assert_eq!(q.history(), &[1, 2]);
        assert_eq!(q.remove_at(2).unwrap().id, 3);
        assert!(!q.is_current_removed());
        assert!(q.current_removed_at_tail);
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        // Track 2 was already in history once from earlier play; must NOT be pushed again.
        assert_eq!(q.history(), &[1, 2]);

        // Via prune_removed_ids with an unplayed predecessor (never played track 2).
        let mut qp = TrueShuffleQueue::new(false);
        qp.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "UnplayedPrev", "Artist"),
                make_track(3, "Tail", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(qp.jump_to(2).unwrap().id, 3);
        assert_eq!(qp.history(), &[1]);
        qp.sync_source(
            &SourceId::Likes,
            vec![make_track(1, "A", "Artist"), make_track(2, "UnplayedPrev", "Artist")],
        );
        assert!(!qp.is_current_removed());
        assert!(qp.current_removed_at_tail);
        assert_eq!(qp.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 1);
        assert_eq!(qp.history(), &[1]);

        // play_next when current_removed == true && !current_removed_is_play_next inserts at cur.
        let mut qn = TrueShuffleQueue::new(false);
        qn.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(3, "Next", "Artist"),
                make_track(4, "Tail", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(qn.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(qn.remove_at(1).unwrap().id, 2);
        assert!(qn.is_current_removed());
        assert!(!qn.current_removed_is_play_next);
        assert!(qn.play_next(make_track(99, "Urgent", "DJ")));
        assert!(qn.current_removed_is_play_next);
        assert_eq!(qn.order(), &[1, 99, 3, 4]);
        assert!(qn.play_next(make_track(100, "Urgent2", "DJ")));
        assert_eq!(qn.order(), &[1, 99, 100, 3, 4]);
        assert_eq!(qn.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 99);
        assert_eq!(qn.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 100);
        assert_eq!(qn.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 3);

        // move_slot does NOT drag current_index when current_removed == true.
        let mut qm = TrueShuffleQueue::new(false);
        qm.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(3, "Slot1", "Artist"),
                make_track(4, "Slot2", "Artist"),
                make_track(5, "Slot3", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(qm.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert_eq!(qm.remove_at(1).unwrap().id, 2);
        assert!(qm.is_current_removed());
        assert_eq!(qm.current_index(), Some(1));
        assert!(qm.move_slot(1, 3));
        assert_eq!(qm.order(), &[1, 4, 5, 3]);
        assert_eq!(qm.current_index(), Some(1));
        assert_eq!(qm.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 4);
    }

    #[test]
    fn move_slot_with_current_removed_play_next_and_crossing_cur() {
        let mut q = TrueShuffleQueue::new(false);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "H", "Artist"),
                make_track(2, "Cur", "Artist"),
                make_track(3, "R0", "Artist"),
                make_track(4, "R1", "Artist"),
            ],
            Some(1),
        );
        assert_eq!(q.advance_next(DrmPolicy::SkipInShuffle).unwrap().id, 2);
        assert!(q.play_next(make_track(10, "PN0", "DJ")));
        assert!(q.play_next(make_track(11, "PN1", "DJ")));
        // Remove current -> lands on PN0 with current_removed_is_play_next=true, play_next_count=1.
        assert_eq!(q.remove_at(1).unwrap().id, 2);
        assert!(q.is_current_removed());
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 1);
        assert_eq!(q.order(), &[1, 10, 11, 3, 4]);
        assert_eq!(q.current_index(), Some(1));

        // Move PN0 (old_cur) out past the window -> only PN1 remains in Play-Next.
        assert!(q.move_slot(1, 4));
        assert_eq!(q.order(), &[1, 11, 3, 4, 10]);
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 0);

        // Move R1 into old_cur -> enters the Play-Next window alongside PN1.
        assert!(q.move_slot(3, 1));
        assert_eq!(q.order(), &[1, 4, 11, 3, 10]);
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 1);

        // Move R0 from after old_cur to before old_cur -> keeps order[current_index] on 4.
        assert!(q.move_slot(3, 0));
        assert_eq!(q.order(), &[3, 1, 4, 11, 10]);
        assert_eq!(q.current_index(), Some(2));
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 1);

        // Move R0 from before old_cur across old_cur -> keeps order[current_index] on 4.
        assert!(q.move_slot(0, 4));
        assert_eq!(q.order(), &[1, 4, 11, 10, 3]);
        assert_eq!(q.current_index(), Some(1));
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 1);

        // Drain the Play-Next window out past the end clears current_removed_is_play_next.
        assert!(q.move_slot(1, 4));
        assert_eq!(q.order(), &[1, 11, 10, 3, 4]);
        assert!(q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 0);
        assert!(q.move_slot(1, 4));
        assert_eq!(q.order(), &[1, 10, 3, 4, 11]);
        assert!(!q.current_removed_is_play_next);
        assert_eq!(q.play_next_count, 0);
    }

    #[test]
    fn peek_next_playable_and_play_now_respect_current_removed_at_tail() {
        let mut q = TrueShuffleQueue::new(true);
        q.replace_source(
            SourceId::Likes,
            "Likes",
            vec![
                make_track(1, "A", "Artist"),
                make_track(2, "B", "Artist"),
                make_track(3, "C", "Artist"),
            ],
            Some(1),
        );
        let other_id = q.order()[0];
        let pred_id = q.order()[1];
        let tail_id = q.order()[2];
        assert_eq!(q.jump_to(2).unwrap().id, tail_id);
        assert_eq!(q.remove_at(2).unwrap().id, tail_id);
        assert!(!q.is_current_removed());
        assert!(q.current_removed_at_tail);
        q.next_round_order = Some(vec![pred_id, other_id]);

        // peek_next_playable must match advance_next (prev_id = None, so pred_id is allowed).
        assert_eq!(
            q.peek_next_playable(DrmPolicy::SkipInShuffle).unwrap().id,
            pred_id
        );

        // play_now on the current track clears current_removed_at_tail on early return.
        let cur_track = q.current_track().unwrap().clone();
        assert_eq!(cur_track.id, pred_id);
        assert_eq!(q.play_now(cur_track).unwrap().id, pred_id);
        assert!(!q.current_removed_at_tail);
    }

    #[test]
    fn dj_radio_load_and_append_preserves_order_and_prunes_old_tail() {
        let mut q = TrueShuffleQueue::new(true);
        let initial: Vec<Track> = (1..=6)
            .map(|id| make_track(id, &format!("T{id}"), "Artist"))
            .collect();
        q.load_dj_radio_tracks("DJ · House", initial);
        assert!(!q.shuffle_enabled());
        assert_eq!(q.order(), &[1, 2, 3, 4, 5, 6]);
        assert_eq!(q.current_index(), Some(0));

        assert_eq!(q.jump_to(4).unwrap().id, 5);
        let next_ch: Vec<Track> = (5..=9)
            .map(|id| make_track(id, &format!("T{id}"), "Artist"))
            .collect();
        // 5 and 6 are already in the upcoming tail so only 7, 8, 9 are appended.
        let added = q.append_dj_radio_tracks("DJ · Techno", next_ch, 2);
        assert_eq!(added, 3);
        assert_eq!(q.current_index(), Some(2));
        assert_eq!(q.order(), &[3, 4, 5, 6, 7, 8, 9]);
        assert!(q.track_by_id(1).is_none());
        assert!(q.track_by_id(2).is_none());
    }

    #[test]
    fn repeat_modes_off_all_and_one() {
        let mut q = TrueShuffleQueue::new(false);
        let tracks: Vec<Track> = (1..=3)
            .map(|id| make_track(id, &format!("T{id}"), "Artist"))
            .collect();
        q.replace_source(SourceId::TrackRadio(1), "Radio".to_string(), tracks, Some(1));
        assert_eq!(q.current_index(), Some(0));

        // RepeatMode::One repeats on natural EOF (user_initiated = false)
        assert_eq!(
            q.peek_next_playable_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::One)
                .map(|t| t.id),
            Some(1)
        );
        assert_eq!(
            q.advance_next_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::One, false)
                .map(|t| t.id),
            Some(1)
        );
        assert_eq!(q.current_index(), Some(0));
        assert_eq!(q.round(), 1);

        // User-initiated skip under RepeatMode::One advances normally
        assert_eq!(
            q.advance_next_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::One, true)
                .map(|t| t.id),
            Some(2)
        );
        assert_eq!(q.current_index(), Some(1));

        // RepeatMode::Off reaches track 3 then stops at end (None)
        assert_eq!(
            q.advance_next_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::Off, false)
                .map(|t| t.id),
            Some(3)
        );
        assert_eq!(
            q.peek_next_playable_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::Off)
                .map(|t| t.id),
            None
        );
        assert_eq!(
            q.advance_next_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::Off, false)
                .map(|t| t.id),
            None
        );
        assert_eq!(q.round(), 1);

        // RepeatMode::All wraps back to track 1 and increments round
        assert_eq!(
            q.peek_next_playable_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::All)
                .map(|t| t.id),
            Some(1)
        );
        assert_eq!(
            q.advance_next_with_repeat(DrmPolicy::SkipInShuffle, RepeatMode::All, false)
                .map(|t| t.id),
            Some(1)
        );
        assert_eq!(q.round(), 2);
    }
}
