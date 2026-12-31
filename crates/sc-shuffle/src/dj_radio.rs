use std::collections::{HashMap, HashSet, VecDeque};

use rand::Rng;
use rand::seq::SliceRandom;
use sc_model::{DjArchetype, DrmPolicy, Track, TrackPlayStats};

use crate::dj::sort_tracks_for_dj;
use crate::dj_voice::clean_genre_for_dj_speech;

const CHAPTER_TARGET_TRACKS: usize = 5;
const RECENT_CHAPTERS_CAP: usize = 8;
const RECENT_TRACKS_CAP: usize = 60;
const RECENT_SEEDS_CAP: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DjChapterKind {
    GenreSpotlight { genre: String },
    HeavyRotation,
    Throwbacks,
    ArtistSpotlight { artist: String },
    FreshDiscovery {
        seed_artist: Option<String>,
        seed_title: String,
    },
    FromYourFeed,
    EnergySet { archetype: DjArchetype },
    CustomPrompt { query: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DjPromptIntent {
    AutoPick,
    Chapter(DjChapterKind),
    Custom {
        query: String,
        needs_remote_search: bool,
    },
}

impl DjChapterKind {
    pub fn key(&self) -> String {
        match self {
            DjChapterKind::GenreSpotlight { genre } => {
                format!("genre:{}", genre.trim().to_ascii_lowercase())
            }
            DjChapterKind::HeavyRotation => "heavy".to_string(),
            DjChapterKind::Throwbacks => "throwbacks".to_string(),
            DjChapterKind::ArtistSpotlight { artist } => {
                format!("artist:{}", artist.trim().to_ascii_lowercase())
            }
            DjChapterKind::FreshDiscovery { .. } => "discovery".to_string(),
            DjChapterKind::FromYourFeed => "feed".to_string(),
            DjChapterKind::EnergySet { archetype } => {
                format!("energy:{archetype:?}").to_ascii_lowercase()
            }
            DjChapterKind::CustomPrompt { query } => {
                format!("prompt:{}", query.trim().to_ascii_lowercase())
            }
        }
    }

    pub fn display_title(&self) -> String {
        match self {
            DjChapterKind::GenreSpotlight { genre } => genre.clone(),
            DjChapterKind::HeavyRotation => "Heavy Rotation".to_string(),
            DjChapterKind::Throwbacks => "Throwbacks".to_string(),
            DjChapterKind::ArtistSpotlight { artist } => format!("{artist} Spotlight"),
            DjChapterKind::FreshDiscovery { .. } => "Fresh Discovery".to_string(),
            DjChapterKind::FromYourFeed => "From Your Feed".to_string(),
            DjChapterKind::EnergySet { archetype } => archetype.label().to_string(),
            DjChapterKind::CustomPrompt { query } => query.trim().to_string(),
        }
    }

    pub fn archetype(&self) -> DjArchetype {
        match self {
            DjChapterKind::GenreSpotlight { .. } => DjArchetype::DeepFlow,
            DjChapterKind::HeavyRotation => DjArchetype::PeakEnergy,
            DjChapterKind::Throwbacks => DjArchetype::Warmup,
            DjChapterKind::ArtistSpotlight { .. } => DjArchetype::DeepFlow,
            DjChapterKind::FreshDiscovery { .. } => DjArchetype::Discovery,
            DjChapterKind::FromYourFeed => DjArchetype::Discovery,
            DjChapterKind::EnergySet { archetype } => *archetype,
            DjChapterKind::CustomPrompt { .. } => DjArchetype::Discovery,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DjChapterPlan {
    pub kind: DjChapterKind,
    pub tracks: Vec<Track>,
}

pub struct DjRadioLibrary<'a> {
    pub likes: &'a [Track],
    pub feed: &'a [Track],
    pub playlist_tracks: &'a [Track],
    pub discovery_pool: &'a [Track],
    pub genre_discovery: &'a HashMap<String, Vec<Track>>,
    pub prompt_discovery: &'a HashMap<String, Vec<Track>>,
    pub discovery_seed: Option<(Option<String>, String)>,
    pub play_stats: &'a HashMap<u64, TrackPlayStats>,
    pub blocked_tracks: &'a HashSet<u64>,
    pub blocked_artists: &'a HashSet<u64>,
    pub drm_policy: DrmPolicy,
    pub include_discovery: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DjRadioSession {
    active: bool,
    current_chapter: Option<DjChapterPlan>,
    next_chapter: Option<DjChapterPlan>,
    current_track_pos: usize,
    chapters_played: u64,
    recent_chapter_keys: VecDeque<String>,
    recent_track_ids: VecDeque<u64>,
    recent_seed_ids: VecDeque<u64>,
}

impl DjRadioSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn current_chapter(&self) -> Option<&DjChapterPlan> {
        self.current_chapter.as_ref()
    }

    pub fn next_chapter(&self) -> Option<&DjChapterPlan> {
        self.next_chapter.as_ref()
    }

    pub fn current_track_pos(&self) -> usize {
        self.current_track_pos
    }

    pub fn chapters_played(&self) -> u64 {
        self.chapters_played
    }

    pub fn stop(&mut self) {
        self.active = false;
        self.current_chapter = None;
        self.next_chapter = None;
        self.current_track_pos = 0;
    }

    pub fn detected_genres(lib: &DjRadioLibrary<'_>, max_genres: usize) -> Vec<(String, usize)> {
        let pool = collect_unique_library_tracks(lib);
        let mut counts: HashMap<String, (String, usize)> = HashMap::new();
        for tr in &pool {
            if let Some(genre) = clean_genre_for_dj_speech(tr) {
                let key = genre.to_ascii_lowercase();
                counts
                    .entry(key)
                    .and_modify(|(_, c)| *c += 1)
                    .or_insert((genre, 1));
            }
        }
        let mut strong: Vec<(String, usize)> = counts
            .values()
            .filter(|(_, c)| *c >= 3)
            .cloned()
            .collect();
        if strong.len() < 2 {
            strong = counts
                .values()
                .filter(|(_, c)| *c >= 2)
                .cloned()
                .collect();
        }
        strong.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        strong.truncate(max_genres);
        strong
    }

    pub fn genre_needs_discovery(&self, genre: &str, lib: &DjRadioLibrary<'_>) -> bool {
        if !lib.include_discovery {
            return false;
        }
        let target = genre.trim().to_ascii_lowercase();
        if target.is_empty() {
            return false;
        }
        let mut fresh_ids = HashSet::new();
        for tr in collect_genre_pool(lib, &target) {
            if !self.recent_track_ids.contains(&tr.id) {
                fresh_ids.insert(tr.id);
            }
        }
        fresh_ids.len() < CHAPTER_TARGET_TRACKS
    }

    pub fn interpret_prompt(&self, raw_prompt: &str, lib: &DjRadioLibrary<'_>) -> DjPromptIntent {
        let collapsed = raw_prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let lower = collapsed.to_lowercase();
        if lower.is_empty()
            || matches!(
                lower.as_str(),
                "let dj pick"
                    | "dj pick"
                    | "surprise me"
                    | "anything"
                    | "auto"
                    | "random"
                    | "pick for me"
                    | "egal"
                    | "überrasch mich"
                    | "dj entscheiden"
            )
        {
            return DjPromptIntent::AutoPick;
        }

        let mut core = lower.as_str();
        loop {
            let mut stripped = false;
            for prefix in [
                "play ",
                "give me ",
                "put on ",
                "some ",
                "something ",
                "more like ",
                "vibe like ",
                "more ",
                "gib mir ",
                "spiel ",
                "mach mal ",
            ] {
                if let Some(rest) = core.strip_prefix(prefix) {
                    let trimmed = rest.trim();
                    if !trimmed.is_empty() {
                        core = trimmed;
                        stripped = true;
                        break;
                    }
                }
            }
            if !stripped {
                break;
            }
        }

        let core_norm = if core == "dnb" || core == "d&b" {
            "drum and bass"
        } else {
            core
        };
        let core_words = core_norm.split_whitespace().count();

        // Check detected library genres (skip when query adds 3+ extra mood/context words).
        for (genre, _) in Self::detected_genres(lib, 16) {
            let g_low = genre.to_lowercase();
            let g_words = g_low.split_whitespace().count();
            let matches_genre = core_norm == g_low
                || lower == g_low
                || (core_norm.contains(&g_low) && core_words.saturating_sub(g_words) < 3)
                || ((core_norm.contains("dnb") || core_norm.contains("d&b"))
                    && g_low == "drum and bass"
                    && core_words <= 3);
            if matches_genre {
                return DjPromptIntent::Chapter(DjChapterKind::GenreSpotlight { genre });
            }
        }

        // Check library artists with >= 2 playable tracks.
        let lib_tracks = collect_unique_library_tracks(lib);
        let mut artist_counts: HashMap<String, (String, usize)> = HashMap::new();
        for tr in &lib_tracks {
            let name = tr.artist_name().trim();
            if name.is_empty() || name == "—" || name.eq_ignore_ascii_case("unknown") {
                continue;
            }
            let key = name.to_lowercase();
            artist_counts
                .entry(key)
                .and_modify(|(_, c)| *c += 1)
                .or_insert_with(|| (name.to_string(), 1));
        }
        let mut artists: Vec<(String, String)> = artist_counts
            .into_iter()
            .filter(|(_, (_, c))| *c >= 2)
            .map(|(k, (display, _))| (k, display))
            .collect();
        artists.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        for (artist_low, display) in artists {
            let exact = core == artist_low || lower == artist_low;
            let contains = core.chars().count() >= 3
                && ((artist_low.chars().count() >= 3 && core.contains(&artist_low))
                    || artist_low.contains(core));
            if exact || contains {
                return DjPromptIntent::Chapter(DjChapterKind::ArtistSpotlight {
                    artist: display,
                });
            }
        }

        // Built-in chapter intents.
        let matches_any = |needles: &[&str]| {
            needles
                .iter()
                .any(|n| lower.contains(n) || core.contains(n))
        };
        if matches_any(&[
            "haven't heard",
            "havent heard",
            "never heard",
            "something new",
            "fresh",
            "discover",
            "discovery",
            "unbekannt",
            "entdecken",
        ]) || core == "new"
        {
            let (seed_artist, seed_title) = lib
                .discovery_seed
                .clone()
                .unwrap_or_else(|| (None, "your library".to_string()));
            return DjPromptIntent::Chapter(DjChapterKind::FreshDiscovery {
                seed_artist,
                seed_title,
            });
        }
        if matches_any(&[
            "heavy rotation",
            "favorites",
            "favourites",
            "favorite",
            "most played",
            "top tracks",
            "lieblings",
        ]) || matches!(core, "heavy" | "repeat")
        {
            return DjPromptIntent::Chapter(DjChapterKind::HeavyRotation);
        }
        if matches_any(&[
            "throwbacks",
            "throwback",
            "oldies",
            "archive",
            "haven't played",
            "ältere",
        ]) || core == "older"
        {
            return DjPromptIntent::Chapter(DjChapterKind::Throwbacks);
        }
        if matches_any(&["recent drops"]) || matches!(core, "feed" | "following") {
            return DjPromptIntent::Chapter(DjChapterKind::FromYourFeed);
        }

        let local_pool = collect_prompt_pool(lib, &collapsed);
        if core_words <= 2 && local_pool.len() < 3 {
            if matches!(
                core,
                "chill"
                    | "calm"
                    | "warmup"
                    | "warm up"
                    | "mellow"
                    | "relaxed"
                    | "slow"
                    | "morning"
                    | "ruhig"
                    | "entspannt"
            ) {
                return DjPromptIntent::Chapter(DjChapterKind::EnergySet {
                    archetype: DjArchetype::Warmup,
                });
            }
            if matches!(
                core,
                "hype" | "fast" | "hard" | "workout" | "gym" | "peak" | "banger" | "party" | "energie"
            ) {
                return DjPromptIntent::Chapter(DjChapterKind::EnergySet {
                    archetype: DjArchetype::PeakEnergy,
                });
            }
            if matches!(
                core,
                "focus" | "deep" | "flow" | "late night" | "night" | "drive" | "study" | "nacht"
            ) {
                return DjPromptIntent::Chapter(DjChapterKind::EnergySet {
                    archetype: DjArchetype::DeepFlow,
                });
            }
        }

        let fresh_count = local_pool
            .iter()
            .filter(|t| !self.recent_track_ids.contains(&t.id))
            .count();
        DjPromptIntent::Custom {
            query: collapsed,
            needs_remote_search: fresh_count < CHAPTER_TARGET_TRACKS,
        }
    }

    pub fn pick_genre_seed(&mut self, genre: &str, lib: &DjRadioLibrary<'_>) -> Option<Track> {
        let target = genre.trim().to_ascii_lowercase();
        let candidates = collect_genre_pool(lib, &target);
        if candidates.is_empty() {
            return None;
        }
        let fresh: Vec<&Track> = candidates
            .iter()
            .filter(|t| !self.recent_seed_ids.contains(&t.id))
            .collect();
        let mut rng = rand::rng();
        let chosen = if !fresh.is_empty() {
            fresh[rng.random_range(0..fresh.len())].clone()
        } else {
            candidates[rng.random_range(0..candidates.len())].clone()
        };
        push_capped(&mut self.recent_seed_ids, chosen.id, RECENT_SEEDS_CAP);
        Some(chosen)
    }

    pub fn pick_discovery_seed(&mut self, lib: &DjRadioLibrary<'_>) -> Option<Track> {
        let mut lib_candidates = Vec::new();
        let mut seen = HashSet::new();
        for tr in lib.likes.iter().chain(lib.playlist_tracks.iter()) {
            if is_playable(tr, lib) && seen.insert(tr.id) {
                lib_candidates.push(tr);
            }
        }
        if lib_candidates.is_empty() {
            for tr in lib.feed {
                if is_playable(tr, lib) && seen.insert(tr.id) {
                    lib_candidates.push(tr);
                }
            }
        }
        let disc_candidates: Vec<&Track> = if lib.include_discovery {
            lib.discovery_pool
                .iter()
                .filter(|tr| is_playable(tr, lib) && seen.insert(tr.id))
                .collect()
        } else {
            Vec::new()
        };
        if lib_candidates.is_empty() && disc_candidates.is_empty() {
            return None;
        }

        let fresh_lib: Vec<&Track> = lib_candidates
            .iter()
            .copied()
            .filter(|t| !self.recent_seed_ids.contains(&t.id))
            .collect();
        let fresh_disc: Vec<&Track> = disc_candidates
            .iter()
            .copied()
            .filter(|t| !self.recent_seed_ids.contains(&t.id))
            .collect();

        let mut rng = rand::rng();
        // Hop outward onto newly discovered tracks once library seeds are exhausted (or 30% of the time).
        let use_disc = !fresh_disc.is_empty()
            && (fresh_lib.is_empty() || rng.random_range(0..10u8) < 3);
        let pool = if use_disc {
            fresh_disc
        } else if !fresh_lib.is_empty() {
            let played: Vec<&Track> = fresh_lib
                .iter()
                .copied()
                .filter(|t| lib.play_stats.get(&t.id).is_some_and(|s| s.play_count > 0))
                .collect();
            if !played.is_empty() {
                played
            } else {
                fresh_lib
            }
        } else if !disc_candidates.is_empty() {
            disc_candidates
        } else {
            lib_candidates
        };
        let chosen = (*pool[rng.random_range(0..pool.len())]).clone();
        push_capped(&mut self.recent_seed_ids, chosen.id, RECENT_SEEDS_CAP);
        Some(chosen)
    }

    pub fn start_or_switch(
        &mut self,
        lib: &DjRadioLibrary<'_>,
        requested: Option<DjChapterKind>,
        hour_0_to_23: u8,
    ) -> Option<(DjChapterPlan, Option<DjChapterPlan>)> {
        let prev_key = self.current_chapter.as_ref().map(|c| c.kind.key());
        let primary = match requested {
            Some(kind) => self.build_chapter(lib, kind, &HashSet::new())?,
            None => self.choose_next_chapter(lib, prev_key.as_deref(), &HashSet::new(), hour_0_to_23)?,
        };
        let mut exclude: HashSet<u64> = primary.tracks.iter().map(|t| t.id).collect();
        let primary_key = primary.kind.key();
        self.record_chapter(&primary);

        let lookahead = self.choose_next_chapter(lib, Some(&primary_key), &exclude, hour_0_to_23);
        if let Some(ref lh) = lookahead {
            for t in &lh.tracks {
                exclude.insert(t.id);
            }
        }

        self.active = true;
        self.current_chapter = Some(primary.clone());
        self.next_chapter = lookahead.clone();
        self.current_track_pos = 0;
        self.chapters_played = self.chapters_played.saturating_add(1);
        Some((primary, lookahead))
    }

    pub fn advance_to_track(
        &mut self,
        track_id: u64,
        lib: &DjRadioLibrary<'_>,
        hour_0_to_23: u8,
    ) -> Option<(DjChapterKind, Option<DjChapterPlan>)> {
        if !self.active {
            return None;
        }
        if let Some(ref cur) = self.current_chapter
            && let Some(pos) = cur.tracks.iter().position(|t| t.id == track_id)
        {
            self.current_track_pos = pos;
            return None;
        }
        let promoted_pos = self
            .next_chapter
            .as_ref()
            .and_then(|lh| lh.tracks.iter().position(|t| t.id == track_id))?;
        let promoted = self.next_chapter.take()?;
        let promoted_key = promoted.kind.key();
        let exclude: HashSet<u64> = promoted.tracks.iter().map(|t| t.id).collect();
        self.record_chapter(&promoted);

        let new_lookahead = self.choose_next_chapter(lib, Some(&promoted_key), &exclude, hour_0_to_23);
        let promoted_kind = promoted.kind.clone();
        self.current_chapter = Some(promoted);
        self.next_chapter = new_lookahead.clone();
        self.current_track_pos = promoted_pos;
        self.chapters_played = self.chapters_played.saturating_add(1);
        Some((promoted_kind, new_lookahead))
    }

    fn record_chapter(&mut self, plan: &DjChapterPlan) {
        let key = plan.kind.key();
        if self.recent_chapter_keys.back() != Some(&key) {
            push_capped(&mut self.recent_chapter_keys, key, RECENT_CHAPTERS_CAP);
        }
        for tr in &plan.tracks {
            push_capped(&mut self.recent_track_ids, tr.id, RECENT_TRACKS_CAP);
        }
    }

    fn available_candidates(&self, lib: &DjRadioLibrary<'_>, hour_0_to_23: u8) -> Vec<DjChapterKind> {
        let lib_tracks = collect_unique_library_tracks(lib);
        let mut out = Vec::new();

        for (genre, _) in Self::detected_genres(lib, 8) {
            out.push(DjChapterKind::GenreSpotlight { genre });
        }

        let heavy_count = lib_tracks
            .iter()
            .filter(|t| lib.play_stats.get(&t.id).is_some_and(|s| s.play_count > 0))
            .count();
        if heavy_count >= 2 {
            out.push(DjChapterKind::HeavyRotation);
        }

        let throwback_count = lib_tracks
            .iter()
            .filter(|t| lib.play_stats.get(&t.id).is_none_or(|s| s.play_count == 0))
            .count();
        if throwback_count >= 2 && !lib.play_stats.is_empty() {
            out.push(DjChapterKind::Throwbacks);
        }

        let mut artist_counts: HashMap<String, (String, usize)> = HashMap::new();
        for tr in &lib_tracks {
            let name = tr.artist_name().trim();
            if name.is_empty() || name == "—" || name.eq_ignore_ascii_case("unknown") {
                continue;
            }
            let key = name.to_ascii_lowercase();
            artist_counts
                .entry(key)
                .and_modify(|(_, c)| *c += 1)
                .or_insert_with(|| (name.to_string(), 1));
        }
        let mut spotlight_artists: Vec<(String, usize)> = artist_counts
            .values()
            .filter(|(_, c)| *c >= 3)
            .cloned()
            .collect();
        spotlight_artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (artist, _) in spotlight_artists.into_iter().take(3) {
            out.push(DjChapterKind::ArtistSpotlight { artist });
        }

        let playable_discovery = lib
            .discovery_pool
            .iter()
            .filter(|t| is_playable(t, lib))
            .count();
        if lib.include_discovery && playable_discovery >= 2 {
            let (seed_artist, seed_title) = lib
                .discovery_seed
                .clone()
                .unwrap_or_else(|| (None, "your library".to_string()));
            out.push(DjChapterKind::FreshDiscovery {
                seed_artist,
                seed_title,
            });
        }

        let playable_feed = lib.feed.iter().filter(|t| is_playable(t, lib)).count();
        if playable_feed >= 2 {
            out.push(DjChapterKind::FromYourFeed);
        }

        if !lib_tracks.is_empty() {
            let default_arch = match hour_0_to_23 % 24 {
                5..=11 => DjArchetype::Warmup,
                12..=17 => DjArchetype::PeakEnergy,
                _ => DjArchetype::DeepFlow,
            };
            out.push(DjChapterKind::EnergySet {
                archetype: default_arch,
            });
            let alt_arch = if default_arch == DjArchetype::PeakEnergy {
                DjArchetype::DeepFlow
            } else {
                DjArchetype::PeakEnergy
            };
            out.push(DjChapterKind::EnergySet {
                archetype: alt_arch,
            });
        }

        out
    }

    fn choose_next_chapter(
        &self,
        lib: &DjRadioLibrary<'_>,
        avoid_key: Option<&str>,
        exclude_ids: &HashSet<u64>,
        hour_0_to_23: u8,
    ) -> Option<DjChapterPlan> {
        let candidates = self.available_candidates(lib, hour_0_to_23);
        if candidates.is_empty() {
            return None;
        }
        let not_current: Vec<DjChapterKind> = candidates
            .iter()
            .filter(|k| avoid_key.is_none_or(|ak| k.key() != ak))
            .cloned()
            .collect();
        let pool = if !not_current.is_empty() {
            not_current
        } else {
            candidates
        };

        let mut fresh: Vec<DjChapterKind> = pool
            .iter()
            .filter(|k| !self.recent_chapter_keys.contains(&k.key()))
            .cloned()
            .collect();
        if fresh.is_empty() {
            let mut ranked: Vec<(DjChapterKind, usize)> = pool
                .into_iter()
                .map(|k| {
                    let key = k.key();
                    let pos = self
                        .recent_chapter_keys
                        .iter()
                        .rposition(|rk| rk == &key)
                        .unwrap_or(0);
                    (k, pos)
                })
                .collect();
            ranked.sort_by_key(|(_, pos)| *pos);
            let take_n = (ranked.len() / 2).max(1);
            fresh = ranked.into_iter().take(take_n).map(|(k, _)| k).collect();
        }

        let mut rng = rand::rng();
        fresh.shuffle(&mut rng);
        for kind in fresh {
            if let Some(plan) = self.build_chapter(lib, kind, exclude_ids) {
                return Some(plan);
            }
        }
        // Final fallback: allow reusing track IDs so small libraries still form a set.
        if !exclude_ids.is_empty() {
            return self.choose_next_chapter(lib, avoid_key, &HashSet::new(), hour_0_to_23);
        }
        None
    }

    fn build_chapter(
        &self,
        lib: &DjRadioLibrary<'_>,
        kind: DjChapterKind,
        exclude_ids: &HashSet<u64>,
    ) -> Option<DjChapterPlan> {
        let mut raw_pool = match &kind {
            DjChapterKind::GenreSpotlight { genre } => {
                let target = genre.trim().to_ascii_lowercase();
                collect_genre_pool(lib, &target)
            }
            DjChapterKind::HeavyRotation => {
                let mut v = collect_unique_library_tracks(lib)
                    .into_iter()
                    .filter(|t| lib.play_stats.get(&t.id).is_some_and(|s| s.play_count > 0))
                    .collect::<Vec<_>>();
                v.sort_by(|a, b| {
                    let pa = lib.play_stats.get(&a.id).map_or(0, |s| s.play_count);
                    let pb = lib.play_stats.get(&b.id).map_or(0, |s| s.play_count);
                    pb.cmp(&pa)
                });
                v
            }
            DjChapterKind::Throwbacks => {
                let mut v = collect_unique_library_tracks(lib)
                    .into_iter()
                    .filter(|t| lib.play_stats.get(&t.id).is_none_or(|s| s.play_count == 0))
                    .collect::<Vec<_>>();
                if v.is_empty() {
                    v = collect_unique_library_tracks(lib);
                }
                v
            }
            DjChapterKind::ArtistSpotlight { artist } => {
                let target = artist.trim().to_ascii_lowercase();
                collect_unique_library_tracks(lib)
                    .into_iter()
                    .filter(|t| t.artist_name().trim().to_ascii_lowercase() == target)
                    .collect::<Vec<_>>()
            }
            DjChapterKind::FreshDiscovery { .. } => {
                if !lib.include_discovery {
                    return None;
                }
                let mut seen = HashSet::new();
                lib.discovery_pool
                    .iter()
                    .filter(|t| is_playable(t, lib) && seen.insert(t.id))
                    .cloned()
                    .collect::<Vec<_>>()
            }
            DjChapterKind::FromYourFeed => {
                let mut seen = HashSet::new();
                lib.feed
                    .iter()
                    .filter(|t| is_playable(t, lib) && seen.insert(t.id))
                    .cloned()
                    .collect::<Vec<_>>()
            }
            DjChapterKind::EnergySet { .. } => collect_unique_library_tracks(lib),
            DjChapterKind::CustomPrompt { query } => collect_prompt_pool(lib, query),
        };

        if raw_pool.is_empty() {
            return None;
        }

        let allow_same_artist = matches!(kind, DjChapterKind::ArtistSpotlight { .. });
        let mut rng = rand::rng();
        if !matches!(kind, DjChapterKind::HeavyRotation | DjChapterKind::CustomPrompt { .. }) {
            raw_pool.shuffle(&mut rng);
        }

        let mut picked: Vec<Track> = Vec::with_capacity(CHAPTER_TARGET_TRACKS);
        let mut picked_ids: HashSet<u64> = HashSet::new();
        let mut artist_counts: HashMap<String, usize> = HashMap::new();

        // Pass 1: fresh tracks not excluded and not in recent history, max 2 per artist.
        for tr in &raw_pool {
            if picked.len() >= CHAPTER_TARGET_TRACKS {
                break;
            }
            if exclude_ids.contains(&tr.id) || self.recent_track_ids.contains(&tr.id) {
                continue;
            }
            let a_key = tr.artist_name().trim().to_ascii_lowercase();
            if !allow_same_artist && artist_counts.get(&a_key).copied().unwrap_or(0) >= 2 {
                continue;
            }
            if picked_ids.insert(tr.id) {
                *artist_counts.entry(a_key).or_insert(0) += 1;
                picked.push(tr.clone());
            }
        }

        // Pass 2: allow recently played tracks (still avoiding exclude_ids if possible).
        if picked.len() < CHAPTER_TARGET_TRACKS {
            for tr in &raw_pool {
                if picked.len() >= CHAPTER_TARGET_TRACKS {
                    break;
                }
                if exclude_ids.contains(&tr.id) || picked_ids.contains(&tr.id) {
                    continue;
                }
                let a_key = tr.artist_name().trim().to_ascii_lowercase();
                if !allow_same_artist && artist_counts.get(&a_key).copied().unwrap_or(0) >= 2 {
                    continue;
                }
                picked_ids.insert(tr.id);
                *artist_counts.entry(a_key).or_insert(0) += 1;
                picked.push(tr.clone());
            }
        }

        // Pass 3: relax artist cap if still short.
        if picked.len() < CHAPTER_TARGET_TRACKS {
            for tr in &raw_pool {
                if picked.len() >= CHAPTER_TARGET_TRACKS {
                    break;
                }
                if exclude_ids.contains(&tr.id) || picked_ids.contains(&tr.id) {
                    continue;
                }
                picked_ids.insert(tr.id);
                picked.push(tr.clone());
            }
        }

        if picked.is_empty() && !exclude_ids.is_empty() {
            // Very small library fallback: only allow overlap when strictly required for primary.
            if !self.active {
                for tr in raw_pool.into_iter().take(CHAPTER_TARGET_TRACKS) {
                    if picked_ids.insert(tr.id) {
                        picked.push(tr);
                    }
                }
            } else {
                return None;
            }
        }

        if picked.is_empty() {
            return None;
        }
        sort_tracks_for_dj(&mut picked, kind.archetype());
        Some(DjChapterPlan {
            kind,
            tracks: picked,
        })
    }
}

fn push_capped<T>(deque: &mut VecDeque<T>, item: T, cap: usize) {
    deque.push_back(item);
    while deque.len() > cap {
        deque.pop_front();
    }
}

fn is_playable(track: &Track, lib: &DjRadioLibrary<'_>) -> bool {
    if track.id == 0 || lib.blocked_tracks.contains(&track.id) {
        return false;
    }
    if track
        .user
        .as_ref()
        .is_some_and(|u| u.id > 0 && lib.blocked_artists.contains(&u.id))
    {
        return false;
    }
    if lib.drm_policy == DrmPolicy::SkipInShuffle {
        let summary = track.transcoding_summary();
        if !summary.has_native_playable && (summary.widevine_drm > 0 || summary.unsupported_drm > 0)
        {
            return false;
        }
    }
    true
}

fn collect_unique_library_tracks(lib: &DjRadioLibrary<'_>) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tr in lib
        .likes
        .iter()
        .chain(lib.playlist_tracks.iter())
        .chain(lib.feed.iter())
    {
        if is_playable(tr, lib) && seen.insert(tr.id) {
            out.push(tr.clone());
        }
    }
    out
}

fn collect_genre_pool(lib: &DjRadioLibrary<'_>, target_lower: &str) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tr in collect_unique_library_tracks(lib) {
        if clean_genre_for_dj_speech(&tr)
            .is_some_and(|g| g.to_ascii_lowercase() == target_lower)
            && seen.insert(tr.id)
        {
            out.push(tr);
        }
    }
    if lib.include_discovery {
        if let Some(extra) = lib.genre_discovery.get(target_lower) {
            for tr in extra {
                if is_playable(tr, lib) && seen.insert(tr.id) {
                    out.push(tr.clone());
                }
            }
        }
        for tr in lib.discovery_pool {
            if is_playable(tr, lib)
                && clean_genre_for_dj_speech(tr)
                    .is_some_and(|g| g.to_ascii_lowercase() == target_lower)
                && seen.insert(tr.id)
            {
                out.push(tr.clone());
            }
        }
    }
    out
}

fn collect_prompt_pool(lib: &DjRadioLibrary<'_>, raw_query: &str) -> Vec<Track> {
    let key = raw_query.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Vec::new();
    }
    const STOP_WORDS: &[&str] = &[
        "for", "the", "a", "an", "some", "with", "music", "songs", "tracks", "vibes", "vibe",
        "set", "mix", "play", "more", "like", "something", "und", "für", "mit", "ein", "eine",
        "bisschen", "musik", "lieder",
    ];
    let raw_words: Vec<String> = key
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '&')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let mut tokens: Vec<String> = raw_words
        .iter()
        .filter(|w| w.chars().count() >= 2 && !STOP_WORDS.contains(&w.as_str()))
        .cloned()
        .collect();
    if tokens.is_empty() {
        tokens = raw_words;
    }

    let min_hits = if tokens.len() >= 3 {
        tokens.len().div_ceil(2)
    } else {
        tokens.len()
    };

    let mut seen = HashSet::new();
    let mut scored: Vec<(usize, Track)> = Vec::new();
    if min_hits > 0 {
        for tr in collect_unique_library_tracks(lib)
            .into_iter()
            .chain(lib.discovery_pool.iter().filter(|t| is_playable(t, lib)).cloned())
        {
            if !seen.insert(tr.id) {
                continue;
            }
            let hay = format!(
                "{} {} {} {}",
                tr.title.to_lowercase(),
                tr.artist_name().to_lowercase(),
                tr.genre.as_deref().unwrap_or("").to_lowercase(),
                tr.tag_list.as_deref().unwrap_or("").to_lowercase()
            );
            let hits = tokens.iter().filter(|tok| hay.contains(tok.as_str())).count();
            if hits >= min_hits {
                scored.push((hits, tr));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<Track> = scored.into_iter().map(|(_, tr)| tr).collect();
    let mut out_ids: HashSet<u64> = out.iter().map(|t| t.id).collect();

    if let Some(extra) = lib.prompt_discovery.get(&key) {
        for tr in extra {
            if is_playable(tr, lib) && out_ids.insert(tr.id) {
                out.push(tr.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dj_voice::DjScriptGenerator;
    use sc_model::{DjVoiceId, TrackMedia, TrackUser, Transcoding, TranscodingFormat};

    fn mk_track(id: u64, title: &str, artist_id: u64, artist: &str, genre: &str, drm: bool) -> Track {
        let (protocol, mime) = if drm {
            ("ctr-encrypted-hls", "audio/mp4")
        } else {
            ("hls", "audio/mp4")
        };
        Track {
            id,
            title: title.to_string(),
            duration: 190_000,
            genre: Some(genre.to_string()),
            user: Some(TrackUser {
                id: artist_id,
                username: artist.to_string(),
                ..Default::default()
            }),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/t".to_string(),
                    format: Some(TranscodingFormat {
                        protocol: protocol.to_string(),
                        mime_type: mime.to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        }
    }

    fn base_lib<'a>(
        likes: &'a [Track],
        feed: &'a [Track],
        playlist_tracks: &'a [Track],
        discovery_pool: &'a [Track],
        genre_discovery: &'a HashMap<String, Vec<Track>>,
        prompt_discovery: &'a HashMap<String, Vec<Track>>,
        play_stats: &'a HashMap<u64, TrackPlayStats>,
        blocked_tracks: &'a HashSet<u64>,
        blocked_artists: &'a HashSet<u64>,
        include_discovery: bool,
    ) -> DjRadioLibrary<'a> {
        DjRadioLibrary {
            likes,
            feed,
            playlist_tracks,
            discovery_pool,
            genre_discovery,
            prompt_discovery,
            discovery_seed: Some((Some("Sub Focus".to_string()), "Solar System".to_string())),
            play_stats,
            blocked_tracks,
            blocked_artists,
            drm_policy: DrmPolicy::SkipInShuffle,
            include_discovery,
        }
    }

    #[test]
    fn detected_genres_groups_and_filters_library_genres() {
        let likes = vec![
            mk_track(1, "A", 1, "Art1", "Drum & Bass", false),
            mk_track(2, "B", 2, "Art2", "dnb", false),
            mk_track(3, "C", 3, "Art3", "Drum and Bass", false),
            mk_track(4, "D", 4, "Art4", "Electronic", false),
            mk_track(5, "E", 5, "Art5", "electronic", false),
            mk_track(6, "F", 6, "Art6", "Electronic", false),
            mk_track(7, "G", 7, "Art7", "None", false),
            mk_track(8, "H", 8, "Art8", "Jazz", false),
        ];
        let gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);
        let genres = DjRadioSession::detected_genres(&lib, 8);
        assert_eq!(genres.len(), 2);
        assert!(genres.iter().any(|(g, c)| g == "Drum and Bass" && *c == 3));
        assert!(genres.iter().any(|(g, c)| g == "Electronic" && *c == 3));
    }

    #[test]
    fn start_and_change_vibe_switches_chapters_without_repeating_same_genre() {
        let mut likes = Vec::new();
        for i in 1..=5 {
            likes.push(mk_track(i, &format!("DnB {i}"), i, &format!("DArt{i}"), "Drum & Bass", false));
        }
        for i in 6..=10 {
            likes.push(mk_track(i, &format!("House {i}"), i, &format!("HArt{i}"), "House", false));
        }
        let gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);

        let mut session = DjRadioSession::new();
        let (first, lh) = session
            .start_or_switch(
                &lib,
                Some(DjChapterKind::GenreSpotlight {
                    genre: "Drum and Bass".to_string(),
                }),
                19,
            )
            .unwrap();
        assert_eq!(first.kind.key(), "genre:drum and bass");
        assert_eq!(first.tracks.len(), 5);
        assert!(lh.is_some());
        assert_ne!(lh.unwrap().kind.key(), first.kind.key());

        let (switched, _) = session.start_or_switch(&lib, None, 19).unwrap();
        assert_ne!(switched.kind.key(), first.kind.key());
        assert_eq!(session.chapters_played(), 2);
    }

    #[test]
    fn advance_to_lookahead_promotes_chapter_and_plans_new_lookahead() {
        let mut likes = Vec::new();
        for i in 1..=6 {
            likes.push(mk_track(i, &format!("T{i}"), i, &format!("A{i}"), "House", false));
        }
        let feed = vec![
            mk_track(20, "F1", 20, "FA1", "Techno", false),
            mk_track(21, "F2", 21, "FA2", "Techno", false),
            mk_track(22, "F3", 22, "FA3", "Techno", false),
        ];
        let gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &feed, &[], &[], &gd, &pd, &stats, &bt, &ba, true);

        let mut session = DjRadioSession::new();
        let (first, lh) = session
            .start_or_switch(
                &lib,
                Some(DjChapterKind::GenreSpotlight {
                    genre: "House".to_string(),
                }),
                21,
            )
            .unwrap();
        let lh = lh.expect("expected lookahead chapter");
        assert!(session.advance_to_track(first.tracks[1].id, &lib, 21).is_none());
        assert_eq!(session.current_track_pos(), 1);

        let promoted = session
            .advance_to_track(lh.tracks[0].id, &lib, 21)
            .expect("expected promotion to lookahead chapter");
        assert_eq!(promoted.0.key(), lh.kind.key());
        assert_eq!(session.chapters_played(), 2);
        assert_eq!(session.current_track_pos(), 0);
    }

    #[test]
    fn respects_discovery_toggle_and_blocklist_and_drm_policy() {
        let likes = vec![
            mk_track(1, "Keep1", 10, "Good1", "House", false),
            mk_track(2, "BlockedTr", 11, "Good2", "House", false),
            mk_track(3, "BlockedArt", 99, "BadArt", "House", false),
            mk_track(4, "DrmOnly", 12, "Good3", "House", true),
        ];
        let discovery = vec![
            mk_track(50, "Disc1", 50, "D1", "House", false),
            mk_track(51, "Disc2", 51, "D2", "House", false),
        ];
        let gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let mut bt = HashSet::new();
        bt.insert(2);
        let mut ba = HashSet::new();
        ba.insert(99);

        let lib_no_disc = base_lib(&likes, &[], &[], &discovery, &gd, &pd, &stats, &bt, &ba, false);
        let mut session = DjRadioSession::new();
        assert!(
            session
                .start_or_switch(
                    &lib_no_disc,
                    Some(DjChapterKind::FreshDiscovery {
                        seed_artist: None,
                        seed_title: "x".to_string(),
                    }),
                    12,
                )
                .is_none()
        );
        let (plan, _) = session.start_or_switch(&lib_no_disc, None, 12).unwrap();
        assert_eq!(plan.tracks.len(), 1);
        assert_eq!(plan.tracks[0].id, 1);

        let lib_disc = base_lib(&likes, &[], &[], &discovery, &gd, &pd, &stats, &bt, &ba, true);
        let (disc_plan, _) = session
            .start_or_switch(
                &lib_disc,
                Some(DjChapterKind::FreshDiscovery {
                    seed_artist: Some("Good1".to_string()),
                    seed_title: "Keep1".to_string(),
                }),
                12,
            )
            .unwrap();
        assert_eq!(disc_plan.tracks.len(), 2);
    }

    #[test]
    fn genre_discovery_supplies_fresh_tracks_when_small_genre_exhausted() {
        let likes = vec![
            mk_track(1, "HS1", 1, "A1", "Hardstyle", false),
            mk_track(2, "HS2", 2, "A2", "Hardstyle", false),
            mk_track(3, "HS3", 3, "A3", "Hardstyle", false),
        ];
        let mut gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();

        let mut session = DjRadioSession::new();
        for id in [1, 2, 3] {
            session.recent_track_ids.push_back(id);
        }
        let lib_empty = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);
        assert!(session.genre_needs_discovery("Hardstyle", &lib_empty));

        let fresh: Vec<Track> = (101..=105)
            .map(|id| mk_track(id, &format!("Fresh{id}"), id, &format!("DA{id}"), "Hardstyle", false))
            .collect();
        gd.insert("hardstyle".to_string(), fresh);
        let lib_filled = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);
        assert!(!session.genre_needs_discovery("Hardstyle", &lib_filled));

        let (plan, _) = session
            .start_or_switch(
                &lib_filled,
                Some(DjChapterKind::GenreSpotlight {
                    genre: "Hardstyle".to_string(),
                }),
                20,
            )
            .unwrap();
        assert_eq!(plan.tracks.len(), 5);
        assert!(plan.tracks.iter().all(|t| t.id >= 101));
    }

    #[test]
    fn seed_hopping_picks_discovered_tracks_after_library_seeds_used() {
        let likes = vec![mk_track(1, "LibSeed", 1, "LA1", "Hardcore", false)];
        let discovery = vec![mk_track(50, "DiscSeed", 50, "DA1", "Hardcore", false)];
        let mut gd = HashMap::new();
        gd.insert(
            "hardcore".to_string(),
            vec![mk_track(60, "GenreSeed", 60, "GA1", "Hardcore", false)],
        );
        let stats = HashMap::new();
        let pd = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &[], &[], &discovery, &gd, &pd, &stats, &bt, &ba, true);

        // Both library (1) and discovery (50) seeds are fresh; two calls must visit both without repeating.
        let mut session = DjRadioSession::new();
        let first = session.pick_discovery_seed(&lib).unwrap();
        let second = session.pick_discovery_seed(&lib).unwrap();
        assert_ne!(first.id, second.id);
        assert!(matches!(first.id, 1 | 50));
        assert!(matches!(second.id, 1 | 50));

        // Once all library seeds have been used, seed-hopping must deterministically pick the discovery track.
        let mut exhausted_lib_session = DjRadioSession::new();
        exhausted_lib_session.recent_seed_ids.push_back(1);
        let hopped = exhausted_lib_session.pick_discovery_seed(&lib).unwrap();
        assert_eq!(hopped.id, 50);

        let mut g_session = DjRadioSession::new();
        g_session.recent_seed_ids.push_back(1);
        let g_hopped = g_session.pick_genre_seed("Hardcore", &lib).unwrap();
        assert!(matches!(g_hopped.id, 50 | 60));
    }

    #[test]
    fn chapter_voice_scripts_produce_clean_english_lines_for_all_kinds() {
        let tr = mk_track(1, "Solar System [FREE DL]", 1, "Sub Focus", "Drum & Bass", false);
        let kinds = [
            DjChapterKind::GenreSpotlight {
                genre: "Drum and Bass".to_string(),
            },
            DjChapterKind::HeavyRotation,
            DjChapterKind::Throwbacks,
            DjChapterKind::ArtistSpotlight {
                artist: "Sub Focus".to_string(),
            },
            DjChapterKind::FreshDiscovery {
                seed_artist: Some("Sub Focus".to_string()),
                seed_title: "Solar System".to_string(),
            },
            DjChapterKind::FromYourFeed,
            DjChapterKind::EnergySet {
                archetype: DjArchetype::PeakEnergy,
            },
            DjChapterKind::CustomPrompt {
                query: "melodic techno for a morning".to_string(),
            },
        ];
        let mut script_gen = DjScriptGenerator::new();
        for kind in &kinds {
            for skip in [false, true] {
                let line = script_gen.build_chapter_line(kind, skip, DjVoiceId::Ben, Some(&tr), 20);
                assert!(!line.speech_text.trim().is_empty());
                assert!(!line.speech_text.to_lowercase().contains("free dl"));
                assert!(line.subtitle.chars().count() <= 140);
            }
        }
    }

    #[test]
    fn interpret_prompt_routes_auto_genre_artist_intents_and_custom_queries() {
        let likes = vec![
            mk_track(1, "Alpha", 10, "Pashanim", "Techno", false),
            mk_track(2, "Beta", 10, "Pashanim", "Techno", false),
            mk_track(3, "Gamma", 11, "Sub Focus", "Techno", false),
        ];
        let gd = HashMap::new();
        let pd = HashMap::new();
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);
        let session = DjRadioSession::new();

        assert_eq!(session.interpret_prompt("let dj pick", &lib), DjPromptIntent::AutoPick);
        assert_eq!(session.interpret_prompt("   ", &lib), DjPromptIntent::AutoPick);
        assert_eq!(
            session.interpret_prompt("more techno", &lib),
            DjPromptIntent::Chapter(DjChapterKind::GenreSpotlight {
                genre: "Techno".to_string()
            })
        );
        assert_eq!(
            session.interpret_prompt("more like Pashanim", &lib),
            DjPromptIntent::Chapter(DjChapterKind::ArtistSpotlight {
                artist: "Pashanim".to_string()
            })
        );
        assert!(matches!(
            session.interpret_prompt("stuff I haven't heard", &lib),
            DjPromptIntent::Chapter(DjChapterKind::FreshDiscovery { .. })
        ));
        assert_eq!(
            session.interpret_prompt("heavy rotation", &lib),
            DjPromptIntent::Chapter(DjChapterKind::HeavyRotation)
        );
        assert_eq!(
            session.interpret_prompt("throwbacks", &lib),
            DjPromptIntent::Chapter(DjChapterKind::Throwbacks)
        );
        assert_eq!(
            session.interpret_prompt("chill", &lib),
            DjPromptIntent::Chapter(DjChapterKind::EnergySet {
                archetype: DjArchetype::Warmup
            })
        );
        assert_eq!(
            session.interpret_prompt("melodic techno for a morning", &lib),
            DjPromptIntent::Custom {
                query: "melodic techno for a morning".to_string(),
                needs_remote_search: true,
            }
        );
    }

    #[test]
    fn custom_prompt_chapter_builds_from_local_tags_and_prompt_discovery() {
        let mut tagged = mk_track(1, "Sunrise Drive", 1, "ArtistA", "Techno", false);
        tagged.tag_list = Some("melodic morning".to_string());
        let likes = vec![tagged, mk_track(2, "Hard Kick", 2, "ArtistB", "Hardcore", false)];
        let gd = HashMap::new();
        let mut pd = HashMap::new();
        pd.insert(
            "melodic techno for a morning".to_string(),
            vec![
                mk_track(101, "Mist", 11, "D1", "Melodic Techno", false),
                mk_track(102, "Dawn", 12, "D2", "Melodic Techno", false),
            ],
        );
        let stats = HashMap::new();
        let bt = HashSet::new();
        let ba = HashSet::new();
        let lib = base_lib(&likes, &[], &[], &[], &gd, &pd, &stats, &bt, &ba, true);
        let mut session = DjRadioSession::new();
        let (plan, _) = session
            .start_or_switch(
                &lib,
                Some(DjChapterKind::CustomPrompt {
                    query: "melodic techno for a morning".to_string(),
                }),
                8,
            )
            .unwrap();
        let ids: Vec<u64> = plan.tracks.iter().map(|t| t.id).collect();
        assert!(ids.contains(&1));
        assert!(ids.contains(&101));
        assert!(ids.contains(&102));
        assert!(!ids.contains(&2));
    }
}
