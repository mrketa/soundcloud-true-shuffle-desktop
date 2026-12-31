use sc_model::{DjArchetype, MixTransitionStyle, Track};

use crate::TrueShuffleQueue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CamelotKey {
    pub number: u8,
    pub mode: char,
}

impl CamelotKey {
    pub fn new(number: u8, mode: char) -> Option<Self> {
        let mode_up = mode.to_ascii_uppercase();
        if (1..=12).contains(&number) && (mode_up == 'A' || mode_up == 'B') {
            Some(Self {
                number,
                mode: mode_up,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackMusicalProfile {
    pub key: Option<CamelotKey>,
    pub bpm: Option<f32>,
    pub genre: Option<String>,
    pub artist: String,
}

impl TrackMusicalProfile {
    pub fn from_track(track: &Track) -> Self {
        let genre = track
            .genre
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());
        let key = parse_camelot_key(&track.title)
            .or_else(|| genre.as_deref().and_then(parse_camelot_key));
        let bpm = parse_bpm(&track.title).or_else(|| genre.as_deref().and_then(parse_bpm));
        Self {
            key,
            bpm,
            genre,
            artist: track.artist_name().trim().to_lowercase(),
        }
    }
}

/// Shortest distance around the Camelot wheel.
/// - Same key => 0
/// - ±1 wheel step (wrapping 12 <-> 1) OR relative major/minor (A <-> B) => 1
/// - +2/-2 boost or diagonal => 2
pub fn harmonic_distance(a: CamelotKey, b: CamelotKey) -> u8 {
    let diff = (a.number as i16 - b.number as i16).abs();
    let wheel = diff.min(12 - diff) as u8;
    let mode_step = u8::from(a.mode != b.mode);
    wheel + mode_step
}

/// Parses Camelot (`8A`, `11B`, `12a`) or common musical key hints (`F#m`, `Am`, `C major`, `Dbm`, `Bb minor`).
pub fn parse_camelot_key(text: &str) -> Option<CamelotKey> {
    let tokens = split_hint_tokens(text);
    // 1. Direct Camelot codes (e.g., 8A, 11B, 12a)
    for tok in &tokens {
        if let Some(key) = parse_direct_camelot(tok) {
            return Some(key);
        }
    }
    // 2. Explicit "major"/"minor"/"maj"/"min" two-token phrases (e.g., "C major", "Bb minor")
    for pair in tokens.windows(2) {
        let mode = match pair[1].to_ascii_lowercase().as_str() {
            "minor" | "min" => Some('A'),
            "major" | "maj" => Some('B'),
            _ => None,
        };
        if let Some(m) = mode
            && let Some(key) = note_to_camelot(pair[0], m == 'A')
        {
            return Some(key);
        }
    }
    // 3. Compact minor notation (e.g., "Am", "F#m", "Dbm", "Bbm", "Em")
    // Require exact uppercase root note so ordinary lowercase words like "am" do not false-match.
    for tok in &tokens {
        if let Some(root) = tok.strip_suffix('m')
            && is_explicit_note_root(root)
            && let Some(key) = note_to_camelot(root, true)
        {
            return Some(key);
        }
        if let Some(root) = tok.strip_suffix("min")
            && is_explicit_note_root(root)
            && let Some(key) = note_to_camelot(root, true)
        {
            return Some(key);
        }
        if let Some(root) = tok.strip_suffix("maj")
            && is_explicit_note_root(root)
            && let Some(key) = note_to_camelot(root, false)
        {
            return Some(key);
        }
    }
    None
}

fn split_hint_tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/' | ',' | '-' | '_' | ':')
    })
    .filter(|s| !s.is_empty())
    .collect()
}

fn parse_direct_camelot(tok: &str) -> Option<CamelotKey> {
    let b = tok.as_bytes();
    if b.len() != 2 && b.len() != 3 {
        return None;
    }
    let last = (*b.last()?).to_ascii_uppercase() as char;
    if last != 'A' && last != 'B' {
        return None;
    }
    let num_str = &tok[..tok.len() - 1];
    if !num_str.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let num: u8 = num_str.parse().ok()?;
    CamelotKey::new(num, last)
}

fn is_explicit_note_root(root: &str) -> bool {
    matches!(
        root,
        "A" | "A#" | "Ab" | "B" | "Bb" | "C" | "C#" | "Db" | "D" | "D#" | "Eb" | "E" | "F" | "F#" | "Gb" | "G" | "G#"
    )
}

fn note_to_camelot(raw_root: &str, minor: bool) -> Option<CamelotKey> {
    let norm = raw_root.to_ascii_lowercase();
    let num = if minor {
        match norm.as_str() {
            "ab" | "g#" => 1,
            "eb" | "d#" => 2,
            "bb" | "a#" => 3,
            "f" => 4,
            "c" => 5,
            "g" => 6,
            "d" => 7,
            "a" => 8,
            "e" => 9,
            "b" => 10,
            "f#" | "gb" => 11,
            "db" | "c#" => 12,
            _ => return None,
        }
    } else {
        match norm.as_str() {
            "b" => 1,
            "f#" | "gb" => 2,
            "db" | "c#" => 3,
            "ab" | "g#" => 4,
            "eb" | "d#" => 5,
            "bb" | "a#" => 6,
            "f" => 7,
            "c" => 8,
            "g" => 9,
            "d" => 10,
            "a" => 11,
            "e" => 12,
            _ => return None,
        }
    };
    CamelotKey::new(num, if minor { 'A' } else { 'B' })
}

/// Parses BPM hints in `[60.0..=200.0]` such as `"128 BPM"`, `"128bpm"`, or `"BPM 124"`.
pub fn parse_bpm(text: &str) -> Option<f32> {
    let tokens = split_hint_tokens(text);
    for tok in &tokens {
        let lower = tok.to_ascii_lowercase();
        if let Some(prefix) = lower.strip_suffix("bpm")
            && let Some(val) = valid_bpm_str(prefix)
        {
            return Some(val);
        }
        if let Some(suffix) = lower.strip_prefix("bpm")
            && let Some(val) = valid_bpm_str(suffix)
        {
            return Some(val);
        }
    }
    for pair in tokens.windows(2) {
        if pair[1].eq_ignore_ascii_case("bpm")
            && let Some(val) = valid_bpm_str(pair[0])
        {
            return Some(val);
        }
        if pair[0].eq_ignore_ascii_case("bpm")
            && let Some(val) = valid_bpm_str(pair[1])
        {
            return Some(val);
        }
    }
    None
}

fn valid_bpm_str(raw: &str) -> Option<f32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let val: f32 = raw.parse().ok()?;
    if val.is_finite() && (60.0..=200.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

fn transition_score(
    prev: &TrackMusicalProfile,
    cand: &TrackMusicalProfile,
    archetype: DjArchetype,
) -> f32 {
    let mut score = 0.0_f32;

    if let (Some(k_prev), Some(k_cand)) = (prev.key, cand.key) {
        let dist = harmonic_distance(k_prev, k_cand);
        let key_bonus = match dist {
            0 => 3.5,
            1 => 4.0,
            2 => 2.0,
            3 => 0.2,
            _ => -1.5,
        };
        let weight = match archetype {
            DjArchetype::DeepFlow => 1.35,
            DjArchetype::Warmup => 1.15,
            DjArchetype::PeakEnergy => 1.0,
            DjArchetype::Discovery => 0.75,
        };
        score += key_bonus * weight;
    }

    if let (Some(b_prev), Some(b_cand)) = (prev.bpm, cand.bpm) {
        let signed = b_cand - b_prev;
        let abs_d = signed.abs();
        let bpm_score = match archetype {
            DjArchetype::Warmup => {
                if (0.0..=6.0).contains(&signed) {
                    3.0
                } else if (-3.0..0.0).contains(&signed) {
                    1.2
                } else if abs_d <= 12.0 {
                    0.0
                } else {
                    -2.5
                }
            }
            DjArchetype::PeakEnergy => {
                if abs_d <= 4.0 {
                    2.8
                } else if b_cand >= b_prev && abs_d <= 10.0 {
                    2.0
                } else if b_cand < b_prev - 8.0 {
                    -2.5
                } else {
                    -0.5
                }
            }
            DjArchetype::DeepFlow => {
                if abs_d <= 3.0 {
                    3.5
                } else if abs_d <= 7.0 {
                    1.5
                } else if abs_d <= 12.0 {
                    -0.5
                } else {
                    -3.0
                }
            }
            DjArchetype::Discovery => {
                if abs_d <= 8.0 {
                    1.5
                } else if abs_d <= 20.0 {
                    0.5
                } else {
                    -0.8
                }
            }
        };
        score += bpm_score;
    }

    if let (Some(g_prev), Some(g_cand)) = (prev.genre.as_deref(), cand.genre.as_deref()) {
        if g_prev == g_cand {
            score += match archetype {
                DjArchetype::Discovery => -0.5,
                DjArchetype::DeepFlow => 2.0,
                _ => 1.2,
            };
        } else if archetype == DjArchetype::Discovery {
            score += 1.2;
        }
    }

    if !prev.artist.is_empty() && prev.artist != "unknown" && prev.artist == cand.artist {
        score -= 8.0;
    }

    score
}

#[derive(Debug, Clone)]
pub struct AutoTransitionContext<'a> {
    pub outgoing: &'a Track,
    pub incoming: &'a Track,
    pub dj_radio_active: bool,
    pub dj_chapter_changed: bool,
    pub dj_archetype: Option<DjArchetype>,
    pub dj_chapter_kind_key: Option<&'a str>,
    pub dj_voice_announcing: bool,
}

fn genre_has_any(profile: &TrackMusicalProfile, keywords: &[&str]) -> bool {
    profile
        .genre
        .as_deref()
        .is_some_and(|g| keywords.iter().any(|kw| g.contains(kw)))
}

fn is_electronic_club(profile: &TrackMusicalProfile) -> bool {
    const KEYWORDS: &[&str] = &[
        "techno",
        "hardtekk",
        "tekk",
        "frenchcore",
        "hardstyle",
        "hardcore",
        "uptempo",
        "gabber",
        "house",
        "trance",
        "dnb",
        "drum & bass",
        "drum and bass",
        "edm",
        "dubstep",
        "electro",
        "club",
        "rave",
        "psytrance",
    ];
    genre_has_any(profile, KEYWORDS)
}

fn is_hardcore_rave(profile: &TrackMusicalProfile) -> bool {
    genre_has_any(profile, &["hardcore", "frenchcore", "uptempo", "gabber"])
}

fn is_chill_genre(profile: &TrackMusicalProfile) -> bool {
    const KEYWORDS: &[&str] = &[
        "chill", "ambient", "lo-fi", "lofi", "acoustic", "indie", "r&b", "rnb", "soul", "jazz",
    ];
    genre_has_any(profile, KEYWORDS)
}

fn is_urban_or_rock(profile: &TrackMusicalProfile) -> bool {
    const KEYWORDS: &[&str] = &[
        "hip-hop", "hip hop", "rap", "trap", "phonk", "drill", "rock", "metal",
    ];
    genre_has_any(profile, KEYWORDS)
}

fn is_hard_urban_or_metal(profile: &TrackMusicalProfile) -> bool {
    genre_has_any(profile, &["phonk", "trap", "drill", "metal"])
}

/// Selects a concrete `MixTransitionStyle` for `Auto` mode based on track profiles
/// and active True DJ radio context. Never returns `Auto` or `None`.
pub fn pick_auto_mix_transition(ctx: &AutoTransitionContext<'_>) -> MixTransitionStyle {
    let out_p = TrackMusicalProfile::from_track(ctx.outgoing);
    let in_p = TrackMusicalProfile::from_track(ctx.incoming);
    let seed = ctx.outgoing.id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ctx.incoming.id;

    // Rule 1: DJ voice announcing (avoid Slam so voice stays clear).
    if ctx.dj_voice_announcing {
        let high_energy = ctx.dj_archetype == Some(DjArchetype::PeakEnergy)
            || ctx.dj_chapter_kind_key == Some("heavy")
            || is_electronic_club(&in_p)
            || is_electronic_club(&out_p);
        return if high_energy {
            if seed % 2 == 0 {
                MixTransitionStyle::Rise
            } else {
                MixTransitionStyle::Blend
            }
        } else if seed % 2 == 0 {
            MixTransitionStyle::Afterglow
        } else {
            MixTransitionStyle::Dissolve
        };
    }

    // Rule 2: Active DJ radio chapter transitions.
    if ctx.dj_radio_active && ctx.dj_chapter_changed {
        if ctx.dj_archetype == Some(DjArchetype::PeakEnergy)
            || ctx.dj_chapter_kind_key == Some("heavy")
        {
            return MixTransitionStyle::Surge;
        }
        if ctx.dj_chapter_kind_key == Some("throwbacks") {
            return MixTransitionStyle::Afterglow;
        }
        if ctx.dj_archetype == Some(DjArchetype::Warmup) {
            return MixTransitionStyle::Melt;
        }
        if let Some(key) = ctx.dj_chapter_kind_key {
            if matches!(key, "discovery" | "feed") || key.starts_with("prompt:") {
                return if seed % 2 == 0 {
                    MixTransitionStyle::Wave
                } else {
                    MixTransitionStyle::Dissolve
                };
            }
            if key.starts_with("genre:") || key.starts_with("artist:") {
                return if is_electronic_club(&in_p) {
                    MixTransitionStyle::Blend
                } else {
                    MixTransitionStyle::Rise
                };
            }
        }
    }

    // Rule 3: Electronic / club / rave genres.
    if is_electronic_club(&out_p) || is_electronic_club(&in_p) {
        let bpm_close = match (out_p.bpm, in_p.bpm) {
            (Some(bpm_out), Some(bpm_in)) => (bpm_in - bpm_out).abs() <= 10.0,
            _ => false,
        };
        let key_close = match (out_p.key, in_p.key) {
            (Some(k_out), Some(k_in)) => harmonic_distance(k_out, k_in) <= 1,
            _ => false,
        };
        if bpm_close || key_close {
            return MixTransitionStyle::Blend;
        }
        if let (Some(bpm_out), Some(bpm_in)) = (out_p.bpm, in_p.bpm)
            && bpm_in > bpm_out + 12.0
        {
            return MixTransitionStyle::Surge;
        }
        if is_hardcore_rave(&out_p) || is_hardcore_rave(&in_p) {
            return match seed % 3 {
                0 => MixTransitionStyle::Slam,
                1 => MixTransitionStyle::Surge,
                _ => MixTransitionStyle::Blend,
            };
        }
        return match seed % 3 {
            0 => MixTransitionStyle::Blend,
            1 => MixTransitionStyle::Surge,
            _ => MixTransitionStyle::Rise,
        };
    }

    // Rule 4: Chill / ambient / lo-fi / acoustic / indie / R&B / soul / jazz.
    if is_chill_genre(&out_p) || is_chill_genre(&in_p) {
        let same_genre = out_p.genre.is_some() && out_p.genre == in_p.genre;
        let slow_bpm = out_p.bpm.is_some_and(|b| b <= 105.0) || in_p.bpm.is_some_and(|b| b <= 105.0);
        return if same_genre || slow_bpm {
            if seed % 2 == 0 {
                MixTransitionStyle::Melt
            } else {
                MixTransitionStyle::Afterglow
            }
        } else {
            MixTransitionStyle::Dissolve
        };
    }

    // Rule 5: Hip-hop / rap / trap / phonk / drill / rock / metal.
    if is_urban_or_rock(&out_p) || is_urban_or_rock(&in_p) {
        return if is_hard_urban_or_metal(&out_p) || is_hard_urban_or_metal(&in_p) {
            if seed % 2 == 0 {
                MixTransitionStyle::Slam
            } else {
                MixTransitionStyle::Rise
            }
        } else if seed % 2 == 0 {
            MixTransitionStyle::Wave
        } else {
            MixTransitionStyle::Fade
        };
    }

    // Rule 6: Fallback / unknown metadata.
    if ctx.dj_radio_active {
        match ctx.dj_archetype {
            Some(DjArchetype::PeakEnergy) => MixTransitionStyle::Surge,
            Some(DjArchetype::Warmup) => MixTransitionStyle::Melt,
            Some(DjArchetype::DeepFlow) => MixTransitionStyle::Blend,
            Some(DjArchetype::Discovery) | None => MixTransitionStyle::Wave,
        }
    } else {
        const FALLBACKS: [MixTransitionStyle; 4] = [
            MixTransitionStyle::Fade,
            MixTransitionStyle::Wave,
            MixTransitionStyle::Blend,
            MixTransitionStyle::Dissolve,
        ];
        FALLBACKS[(seed as usize) % 4]
    }
}

/// Greedily orders `tracks` in-place (preserving `tracks[0]` as anchor) for harmonic/BPM flow,
/// genre continuity, and avoiding back-to-back same-artist plays.
pub fn sort_tracks_for_dj(tracks: &mut Vec<Track>, archetype: DjArchetype) {
    if tracks.len() <= 2 {
        return;
    }
    let mut remaining = tracks.split_off(1);
    let mut prev_profile = TrackMusicalProfile::from_track(&tracks[0]);
    let mut profiles: std::collections::HashMap<u64, TrackMusicalProfile> =
        std::collections::HashMap::with_capacity(remaining.len());
    for tr in &remaining {
        profiles.insert(tr.id, TrackMusicalProfile::from_track(tr));
    }
    while !remaining.is_empty() {
        let mut best_pos = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (pos, cand) in remaining.iter().enumerate() {
            let s = profiles
                .get(&cand.id)
                .map(|p| transition_score(&prev_profile, p, archetype))
                .unwrap_or(0.0);
            if s > best_score {
                best_score = s;
                best_pos = pos;
            }
        }
        let chosen = remaining.swap_remove(best_pos);
        if let Some(p) = profiles.get(&chosen.id) {
            prev_profile = p.clone();
        }
        tracks.push(chosen);
    }
}

impl TrueShuffleQueue {
    /// Greedily optimizes upcoming tracks (after the pinned current track and FIFO Play-Next slots)
    /// for harmonic/BPM flow, genre continuity, and avoiding back-to-back same-artist plays.
    /// Returns the number of slots whose position changed.
    pub fn optimize_upcoming_for_dj(&mut self, archetype: DjArchetype) -> usize {
        let Some(cur_idx) = self.current_index else {
            return 0;
        };
        let pinned_end = (cur_idx + 1 + self.play_next_count).min(self.order.len());
        if pinned_end + 1 >= self.order.len() {
            return 0;
        }

        let original_tail = self.order[pinned_end..].to_vec();
        let mut remaining = original_tail.clone();
        let mut profiles = std::collections::HashMap::with_capacity(remaining.len() + 1);
        for &id in &remaining {
            if let Some(track) = self.tracks.get(&id) {
                profiles.insert(id, TrackMusicalProfile::from_track(track));
            }
        }

        let anchor_id = self.order[pinned_end - 1];
        let mut prev_profile = self
            .tracks
            .get(&anchor_id)
            .map(TrackMusicalProfile::from_track)
            .unwrap_or(TrackMusicalProfile {
                key: None,
                bpm: None,
                genre: None,
                artist: String::new(),
            });

        const LOOKAHEAD_THRESHOLD: usize = 512;
        const LOOKAHEAD_WINDOW: usize = 256;

        let mut ordered = Vec::with_capacity(remaining.len());
        while !remaining.is_empty() {
            let search_len = if remaining.len() > LOOKAHEAD_THRESHOLD {
                LOOKAHEAD_WINDOW
            } else {
                remaining.len()
            };
            let mut best_pos = 0usize;
            let mut best_score = f32::NEG_INFINITY;
            for (pos, &cand_id) in remaining[..search_len].iter().enumerate() {
                let s = profiles
                    .get(&cand_id)
                    .map(|p| transition_score(&prev_profile, p, archetype))
                    .unwrap_or(0.0);
                if s > best_score {
                    best_score = s;
                    best_pos = pos;
                }
            }
            let chosen = remaining.swap_remove(best_pos);
            if let Some(p) = profiles.get(&chosen) {
                prev_profile = p.clone();
            }
            ordered.push(chosen);
        }

        let moved = original_tail
            .iter()
            .zip(ordered.iter())
            .filter(|(a, b)| a != b)
            .count();
        self.order.splice(pinned_end.., ordered);
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_model::{TrackMedia, TrackUser, Transcoding, TranscodingFormat};

    fn mk(id: u64, title: &str, artist: &str, genre: &str) -> Track {
        Track {
            id,
            title: title.to_string(),
            duration: 180_000,
            genre: Some(genre.to_string()),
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

    #[test]
    fn parses_camelot_and_musical_keys_without_english_false_positives() {
        assert_eq!(parse_camelot_key("Sunset Mix (8A)"), CamelotKey::new(8, 'A'));
        assert_eq!(parse_camelot_key("Track [11b]"), CamelotKey::new(11, 'B'));
        assert_eq!(parse_camelot_key("Night Drive - F#m"), CamelotKey::new(11, 'A'));
        assert_eq!(parse_camelot_key("Intro (Am) 124bpm"), CamelotKey::new(8, 'A'));
        assert_eq!(parse_camelot_key("Theme in C major"), CamelotKey::new(8, 'B'));
        assert_eq!(parse_camelot_key("Midnight Dbm"), CamelotKey::new(12, 'A'));
        assert_eq!(parse_camelot_key("Bb minor dub"), CamelotKey::new(3, 'A'));
        assert_eq!(parse_camelot_key("i am awake"), None);
    }

    #[test]
    fn camelot_wheel_wrap_distance_is_symmetric() {
        let k12a = CamelotKey::new(12, 'A').unwrap();
        let k1a = CamelotKey::new(1, 'A').unwrap();
        let k8a = CamelotKey::new(8, 'A').unwrap();
        let k8b = CamelotKey::new(8, 'B').unwrap();
        let k10a = CamelotKey::new(10, 'A').unwrap();

        assert_eq!(harmonic_distance(k12a, k12a), 0);
        assert_eq!(harmonic_distance(k12a, k1a), 1);
        assert_eq!(harmonic_distance(k1a, k12a), 1);
        assert_eq!(harmonic_distance(k8a, k8b), 1);
        assert_eq!(harmonic_distance(k8a, k10a), 2);
    }

    #[test]
    fn parses_bpm_hints_in_valid_range() {
        assert_eq!(parse_bpm("Track [128 BPM]"), Some(128.0));
        assert_eq!(parse_bpm("Deep Dub 124bpm (8A)"), Some(124.0));
        assert_eq!(parse_bpm("BPM: 174 Drum"), Some(174.0));
        assert_eq!(parse_bpm("Track 2026 bpm"), None);
        assert_eq!(parse_bpm("Track 40 bpm"), None);
    }

    #[test]
    fn dj_optimizer_pins_current_and_play_next_and_improves_flow() {
        let mut q = TrueShuffleQueue::new(false);
        let tracks = vec![
            mk(1, "Opener (8A) 120 BPM", "Alpha", "House"),
            mk(2, "SameArtist (8A) 120 BPM", "Alpha", "House"),
            mk(3, "JumpKey (2B) 160 BPM", "Beta", "DnB"),
            mk(4, "SmoothNext (9A) 122 BPM", "Gamma", "House"),
            mk(5, "PeakHit (10A) 124 BPM", "Delta", "House"),
        ];
        q.replace_source(crate::SourceId::Likes, "Likes", tracks, Some(1));
        assert!(q.play_next(mk(99, "Pinned Next", "PinArtist", "Ambient")));

        let moved = q.optimize_upcoming_for_dj(DjArchetype::DeepFlow);
        assert!(moved > 0);
        // Current track (1) and FIFO Play-Next track (99) remain pinned.
        assert_eq!(q.order()[0], 1);
        assert_eq!(q.order()[1], 99);
        // Verify Gamma (9A, 122) and Delta (10A, 124) are placed adjacent before the 160 BPM jump.
        let pos_4 = q.order().iter().position(|&id| id == 4).unwrap();
        let pos_5 = q.order().iter().position(|&id| id == 5).unwrap();
        assert_eq!((pos_4 as isize - pos_5 as isize).abs(), 1);
    }

    fn base_ctx<'a>(outgoing: &'a Track, incoming: &'a Track) -> AutoTransitionContext<'a> {
        AutoTransitionContext {
            outgoing,
            incoming,
            dj_radio_active: false,
            dj_chapter_changed: false,
            dj_archetype: None,
            dj_chapter_kind_key: None,
            dj_voice_announcing: false,
        }
    }

    #[test]
    fn pick_auto_rule1_dj_voice_never_slams_and_respects_energy() {
        let hard_out = mk(10, "Rave (8A)", "ArtistA", "Hardcore");
        let hard_in = mk(11, "Kick (9A)", "ArtistB", "Hardcore");
        let mut ctx = base_ctx(&hard_out, &hard_in);
        ctx.dj_voice_announcing = true;
        let picked = pick_auto_mix_transition(&ctx);
        assert!(matches!(
            picked,
            MixTransitionStyle::Rise | MixTransitionStyle::Blend
        ));
        assert_ne!(picked, MixTransitionStyle::Slam);

        let chill_out = mk(10, "Calm", "ArtistA", "Ambient");
        let chill_in = mk(11, "Soft", "ArtistB", "Jazz");
        let mut ctx_chill = base_ctx(&chill_out, &chill_in);
        ctx_chill.dj_voice_announcing = true;
        let picked_chill = pick_auto_mix_transition(&ctx_chill);
        assert!(matches!(
            picked_chill,
            MixTransitionStyle::Afterglow | MixTransitionStyle::Dissolve
        ));

        let mut ctx_peak = base_ctx(&chill_out, &chill_in);
        ctx_peak.dj_voice_announcing = true;
        ctx_peak.dj_archetype = Some(DjArchetype::PeakEnergy);
        assert!(matches!(
            pick_auto_mix_transition(&ctx_peak),
            MixTransitionStyle::Rise | MixTransitionStyle::Blend
        ));
    }

    #[test]
    fn pick_auto_rule2_dj_radio_chapter_changes() {
        let t1 = mk(1, "One", "A", "");
        let t2 = mk(2, "Two", "B", "");

        let mut peak = base_ctx(&t1, &t2);
        peak.dj_radio_active = true;
        peak.dj_chapter_changed = true;
        peak.dj_archetype = Some(DjArchetype::PeakEnergy);
        assert_eq!(pick_auto_mix_transition(&peak), MixTransitionStyle::Surge);

        let mut heavy = base_ctx(&t1, &t2);
        heavy.dj_radio_active = true;
        heavy.dj_chapter_changed = true;
        heavy.dj_chapter_kind_key = Some("heavy");
        assert_eq!(pick_auto_mix_transition(&heavy), MixTransitionStyle::Surge);

        let mut throwbacks = base_ctx(&t1, &t2);
        throwbacks.dj_radio_active = true;
        throwbacks.dj_chapter_changed = true;
        throwbacks.dj_chapter_kind_key = Some("throwbacks");
        assert_eq!(
            pick_auto_mix_transition(&throwbacks),
            MixTransitionStyle::Afterglow
        );

        let mut warmup = base_ctx(&t1, &t2);
        warmup.dj_radio_active = true;
        warmup.dj_chapter_changed = true;
        warmup.dj_archetype = Some(DjArchetype::Warmup);
        assert_eq!(pick_auto_mix_transition(&warmup), MixTransitionStyle::Melt);

        for key in ["discovery", "feed", "prompt:late-night"] {
            let mut disc = base_ctx(&t1, &t2);
            disc.dj_radio_active = true;
            disc.dj_chapter_changed = true;
            disc.dj_chapter_kind_key = Some(key);
            assert!(matches!(
                pick_auto_mix_transition(&disc),
                MixTransitionStyle::Wave | MixTransitionStyle::Dissolve
            ));
        }

        let elec_in = mk(3, "Club", "C", "Techno");
        let mut genre_elec = base_ctx(&t1, &elec_in);
        genre_elec.dj_radio_active = true;
        genre_elec.dj_chapter_changed = true;
        genre_elec.dj_chapter_kind_key = Some("genre:techno");
        assert_eq!(
            pick_auto_mix_transition(&genre_elec),
            MixTransitionStyle::Blend
        );

        let mut artist_non_elec = base_ctx(&t1, &t2);
        artist_non_elec.dj_radio_active = true;
        artist_non_elec.dj_chapter_changed = true;
        artist_non_elec.dj_chapter_kind_key = Some("artist:42");
        assert_eq!(
            pick_auto_mix_transition(&artist_non_elec),
            MixTransitionStyle::Rise
        );
    }

    #[test]
    fn pick_auto_rule3_electronic_bpm_harmonic_jump_and_hardcore() {
        let bpm1 = mk(1, "Track 128 BPM", "A", "House");
        let bpm2 = mk(2, "Track 132 BPM", "B", "Techno");
        assert_eq!(
            pick_auto_mix_transition(&base_ctx(&bpm1, &bpm2)),
            MixTransitionStyle::Blend
        );

        let key1 = mk(3, "Track (8A)", "A", "Trance");
        let key2 = mk(4, "Track (9A)", "B", "Trance");
        assert_eq!(
            pick_auto_mix_transition(&base_ctx(&key1, &key2)),
            MixTransitionStyle::Blend
        );

        let jump_out = mk(5, "Warm 120 BPM", "A", "House");
        let jump_in = mk(6, "Fast 140 BPM", "B", "DnB");
        assert_eq!(
            pick_auto_mix_transition(&base_ctx(&jump_out, &jump_in)),
            MixTransitionStyle::Surge
        );

        let hc1 = mk(7, "Kick", "A", "Frenchcore");
        let hc2 = mk(8, "Bass", "B", "Uptempo");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&hc1, &hc2)),
            MixTransitionStyle::Slam | MixTransitionStyle::Surge | MixTransitionStyle::Blend
        ));

        let elec1 = mk(9, "Synth", "A", "EDM");
        let elec2 = mk(10, "Drop", "B", "Dubstep");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&elec1, &elec2)),
            MixTransitionStyle::Blend | MixTransitionStyle::Surge | MixTransitionStyle::Rise
        ));
    }

    #[test]
    fn pick_auto_rule4_chill_and_rule5_hiphop_phonk() {
        let c1 = mk(1, "Misty", "A", "Lo-Fi");
        let c2 = mk(2, "Rain", "B", "Lo-Fi");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&c1, &c2)),
            MixTransitionStyle::Melt | MixTransitionStyle::Afterglow
        ));

        let c_slow = mk(3, "Slow 90 BPM", "A", "Ambient");
        let c_diff = mk(4, "Drift", "B", "Jazz");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&c_slow, &c_diff)),
            MixTransitionStyle::Melt | MixTransitionStyle::Afterglow
        ));

        let c_indie = mk(5, "Sun", "A", "Indie");
        let c_soul = mk(6, "Moon", "B", "Soul");
        assert_eq!(
            pick_auto_mix_transition(&base_ctx(&c_indie, &c_soul)),
            MixTransitionStyle::Dissolve
        );

        let p1 = mk(7, "Drift", "A", "Phonk");
        let p2 = mk(8, "808", "B", "Trap");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&p1, &p2)),
            MixTransitionStyle::Slam | MixTransitionStyle::Rise
        ));

        let r1 = mk(9, "Bars", "A", "Hip-Hop");
        let r2 = mk(10, "Flow", "B", "Rap");
        assert!(matches!(
            pick_auto_mix_transition(&base_ctx(&r1, &r2)),
            MixTransitionStyle::Wave | MixTransitionStyle::Fade
        ));
    }

    #[test]
    fn pick_auto_rule6_fallback_and_never_returns_auto_or_none() {
        let u1 = mk(1, "Mystery", "A", "");
        let u2 = mk(2, "Unknown", "B", "");

        for (arch, expected) in [
            (Some(DjArchetype::PeakEnergy), MixTransitionStyle::Surge),
            (Some(DjArchetype::Warmup), MixTransitionStyle::Melt),
            (Some(DjArchetype::DeepFlow), MixTransitionStyle::Blend),
            (Some(DjArchetype::Discovery), MixTransitionStyle::Wave),
            (None, MixTransitionStyle::Wave),
        ] {
            let mut ctx = base_ctx(&u1, &u2);
            ctx.dj_radio_active = true;
            ctx.dj_archetype = arch;
            assert_eq!(pick_auto_mix_transition(&ctx), expected);
        }

        let mut seen = std::collections::HashSet::new();
        for id in 0..32u64 {
            let a = mk(id, "A", "X", "");
            let b = mk(100, "B", "Y", "");
            let picked = pick_auto_mix_transition(&base_ctx(&a, &b));
            assert_ne!(picked, MixTransitionStyle::Auto);
            assert_ne!(picked, MixTransitionStyle::None);
            assert!(matches!(
                picked,
                MixTransitionStyle::Fade
                    | MixTransitionStyle::Wave
                    | MixTransitionStyle::Blend
                    | MixTransitionStyle::Dissolve
            ));
            seen.insert(picked);
        }
        assert_eq!(seen.len(), 4);

        // Exhaustive check across varied combinations: never Auto or None.
        let genres = ["", "Techno", "Hardcore", "Lo-Fi", "Jazz", "Phonk", "Rap", "Metal"];
        for (i, g1) in genres.iter().enumerate() {
            for (j, g2) in genres.iter().enumerate() {
                let a = mk((i as u64) + 100, "Track 124 BPM (8A)", "A", g1);
                let b = mk((j as u64) + 200, "Track 140 BPM (9A)", "B", g2);
                for voice in [false, true] {
                    for radio in [false, true] {
                        let mut ctx = base_ctx(&a, &b);
                        ctx.dj_voice_announcing = voice;
                        ctx.dj_radio_active = radio;
                        ctx.dj_chapter_changed = radio;
                        let picked = pick_auto_mix_transition(&ctx);
                        assert_ne!(picked, MixTransitionStyle::Auto);
                        assert_ne!(picked, MixTransitionStyle::None);
                        assert!(picked.is_enabled_style());
                    }
                }
            }
        }
    }
}
