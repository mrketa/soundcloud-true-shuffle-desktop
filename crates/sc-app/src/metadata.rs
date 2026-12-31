use std::collections::VecDeque;
use std::time::Duration;

use reqwest::Client;
use sc_model::parse_clean_track_metadata;
use sc_scripts::protocol::{ScriptSyncedLyricLine, ScriptTrackEnrichment};
use serde::Deserialize;

const MAX_EXTERNAL_BODY_BYTES: usize = 256 * 1024;
const MAX_LYRIC_LINES: usize = 400;
const MAX_CACHE_ENTRIES: usize = 128;
const EXTERNAL_TIMEOUT: Duration = Duration::from_secs(6);
const EXTERNAL_USER_AGENT: &str = concat!(
    "SoundCloudTrueShuffleDesktop/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mrketa/soundcloud-true-shuffle-desktop)"
);

/// Builds a plain cookie-less, auth-less HTTP client strictly for public metadata/lyrics APIs.
pub fn build_external_http_client() -> Client {
    Client::builder()
        .timeout(EXTERNAL_TIMEOUT)
        .connect_timeout(Duration::from_secs(4))
        .user_agent(EXTERNAL_USER_AGENT)
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .unwrap_or_else(|_| Client::new())
}

#[derive(Debug, Default)]
pub struct EnrichmentCache {
    entries: VecDeque<(String, ScriptTrackEnrichment)>,
}

impl EnrichmentCache {
    pub fn cache_key(artist: &str, title: &str, include_lyrics: bool) -> String {
        format!(
            "{}|{}|{}",
            artist.trim().to_lowercase(),
            title.trim().to_lowercase(),
            u8::from(include_lyrics)
        )
    }

    pub fn get(&self, key: &str) -> Option<ScriptTrackEnrichment> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    pub fn insert(&mut self, key: String, value: ScriptTrackEnrichment) {
        if value.sources.is_empty() {
            return;
        }
        self.entries.retain(|(k, _)| k != &key);
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn trim_for_tray(&mut self, keep_prefix: Option<&str>) {
        if let Some(prefix) = keep_prefix.filter(|p| !p.is_empty()) {
            self.entries.retain(|(k, _)| k.starts_with(prefix));
        } else {
            self.entries.clear();
        }
        self.entries.shrink_to_fit();
    }
}

/// Parses LRC-formatted synced lyrics into sorted `(time_secs, text)` entries.
/// Supports `[mm:ss.xx]`, `[mm:ss.xxx]`, and multi-timestamp lines (`[00:10.00][01:05.50]Chorus`).
pub fn parse_lrc_lyrics(raw: &str) -> Vec<ScriptSyncedLyricLine> {
    let mut lines = Vec::new();
    'outer: for raw_line in raw.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close];
            if let Some(secs) = parse_lrc_timestamp(tag) {
                timestamps.push(secs);
                rest = rest[close + 1..].trim_start();
            } else {
                // Skip metadata tags such as `[ar:Artist]` or `[ti:Title]`
                if timestamps.is_empty() {
                    rest = "";
                }
                break;
            }
        }
        if timestamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_string();
        for time_secs in timestamps {
            lines.push(ScriptSyncedLyricLine {
                time_secs,
                text: text.clone(),
            });
            if lines.len() >= MAX_LYRIC_LINES * 2 {
                break 'outer;
            }
        }
    }
    lines.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    lines.truncate(MAX_LYRIC_LINES);
    lines.shrink_to_fit();
    lines
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (mins_str, secs_str) = tag.trim().split_once(':')?;
    if mins_str.is_empty() || !mins_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: f64 = mins_str.parse().ok()?;
    let (whole_str, frac_str) = match secs_str.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (secs_str, None),
    };
    if whole_str.is_empty() || !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: f64 = whole_str.parse().ok()?;
    if whole >= 60.0 {
        return None;
    }
    let frac = if let Some(f) = frac_str {
        if f.is_empty() || f.len() > 3 || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val: f64 = f.parse().ok()?;
        val / 10_f64.powi(f.len() as i32)
    } else {
        0.0
    };
    let total = mins * 60.0 + whole + frac;
    total.is_finite().then_some(total)
}

async fn read_body_capped(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > MAX_EXTERNAL_BODY_BYTES as u64
    {
        return Err("external response too large".to_string());
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| crate::diagnostics::redact_secrets(&e.without_url().to_string()))?
    {
        if out.len().saturating_add(chunk.len()) > MAX_EXTERNAL_BODY_BYTES {
            return Err("external response exceeded size cap".to_string());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
struct ItunesResponse {
    #[serde(default)]
    results: Vec<ItunesItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesItem {
    artist_name: Option<String>,
    track_name: Option<String>,
    collection_name: Option<String>,
    primary_genre_name: Option<String>,
    release_date: Option<String>,
    artwork_url100: Option<String>,
    track_time_millis: Option<u64>,
}

struct ItunesMatch {
    matched_artist: Option<String>,
    matched_title: Option<String>,
    album: Option<String>,
    release_year: Option<u32>,
    genre: Option<String>,
    artwork_url: Option<String>,
}

fn token_overlap_score(needle: &str, haystack: &str) -> f64 {
    let n = needle.trim().to_lowercase();
    let h = haystack.trim().to_lowercase();
    if n.is_empty() || h.is_empty() {
        return 0.0;
    }
    if n == h {
        return 3.0;
    }
    if h.contains(&n) || n.contains(&h) {
        return 2.0;
    }
    let mut hits = 0usize;
    let mut total = 0usize;
    for tok in n.split(|c: char| !c.is_alphanumeric()).filter(|s| s.len() >= 2) {
        total += 1;
        if h.contains(tok) {
            hits += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        (hits as f64 / total as f64) * 1.5
    }
}

fn upgrade_itunes_artwork(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host.ends_with(".mzstatic.com") && host != "mzstatic.com" {
        return None;
    }
    let mut upgraded = raw.trim().to_string();
    if let Some(pos) = upgraded.rfind("/100x100bb.") {
        upgraded.replace_range(pos..pos + 11, "/600x600bb.");
    }
    Some(upgraded)
}

fn parse_year_prefix(raw: &str) -> Option<u32> {
    let year_str = raw.trim().get(..4)?;
    if !year_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: u32 = year_str.parse().ok()?;
    (1900..=2100).contains(&year).then_some(year)
}

fn pick_best_itunes_match(
    body: &[u8],
    query_artist: &str,
    query_title: &str,
    duration_secs: Option<f64>,
) -> Option<ItunesMatch> {
    let parsed: ItunesResponse = serde_json::from_slice(body).ok()?;
    let mut best_score = 0.0_f64;
    let mut best_item: Option<ItunesItem> = None;

    for item in parsed.results {
        let cand_title = item.track_name.as_deref().unwrap_or("");
        let cand_artist = item.artist_name.as_deref().unwrap_or("");
        let title_score = token_overlap_score(query_title, cand_title);
        if title_score < 0.75 {
            continue;
        }
        let artist_score = token_overlap_score(query_artist, cand_artist);
        let dur_bonus = match (duration_secs, item.track_time_millis) {
            (Some(target), Some(ms)) if target > 0.0 && ms > 0 => {
                let diff = ((ms as f64 / 1000.0) - target).abs();
                if diff <= 3.0 {
                    1.5
                } else if diff <= 10.0 {
                    0.5
                } else if diff > 30.0 {
                    -1.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        let total = title_score * 2.0 + artist_score * 1.5 + dur_bonus;
        if total > best_score && total >= 2.0 {
            best_score = total;
            best_item = Some(item);
        }
    }

    let item = best_item?;
    Some(ItunesMatch {
        matched_artist: item.artist_name,
        matched_title: item.track_name,
        album: item.collection_name,
        release_year: item.release_date.as_deref().and_then(parse_year_prefix),
        genre: item.primary_genre_name,
        artwork_url: item.artwork_url100.as_deref().and_then(upgrade_itunes_artwork),
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibTrack {
    artist_name: Option<String>,
    track_name: Option<String>,
    album_name: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
}

struct LrclibMatch {
    matched_artist: Option<String>,
    matched_title: Option<String>,
    album: Option<String>,
    plain_lyrics: Option<String>,
    synced_lyrics: Vec<ScriptSyncedLyricLine>,
    instrumental: bool,
}

fn lrclib_to_match(item: LrclibTrack) -> Option<LrclibMatch> {
    let plain = item
        .plain_lyrics
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let synced = item
        .synced_lyrics
        .as_deref()
        .map(parse_lrc_lyrics)
        .unwrap_or_default();
    if plain.is_none() && synced.is_empty() && !item.instrumental {
        return None;
    }
    Some(LrclibMatch {
        matched_artist: item.artist_name.filter(|s| !s.trim().is_empty()),
        matched_title: item.track_name.filter(|s| !s.trim().is_empty()),
        album: item.album_name.filter(|s| !s.trim().is_empty()),
        plain_lyrics: plain,
        synced_lyrics: synced,
        instrumental: item.instrumental,
    })
}

fn pick_best_lrclib_search_match(
    body: &[u8],
    query_artist: &str,
    query_title: &str,
    duration_secs: Option<f64>,
) -> Option<LrclibMatch> {
    let items: Vec<LrclibTrack> = serde_json::from_slice(body).ok()?;
    let mut best_score = 0.0_f64;
    let mut best: Option<LrclibMatch> = None;

    for item in items {
        let title_score = token_overlap_score(
            query_title,
            item.track_name.as_deref().unwrap_or(""),
        );
        if title_score < 0.75 {
            continue;
        }
        let artist_score = token_overlap_score(
            query_artist,
            item.artist_name.as_deref().unwrap_or(""),
        );
        let dur_bonus = match (duration_secs, item.duration) {
            (Some(t), Some(d)) if t > 0.0 && d > 0.0 => {
                let diff = (d - t).abs();
                if diff <= 3.0 {
                    1.5
                } else if diff <= 10.0 {
                    0.5
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        let synced_bonus = if item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            0.6
        } else {
            0.0
        };
        let score = title_score * 2.0 + artist_score * 1.5 + dur_bonus + synced_bonus;
        if score > best_score && score >= 2.0
            && let Some(m) = lrclib_to_match(item)
        {
            best_score = score;
            best = Some(m);
        }
    }
    best
}

async fn fetch_itunes_metadata(
    http: &Client,
    artist: &str,
    title: &str,
    duration_secs: Option<f64>,
) -> Option<ItunesMatch> {
    let term = if artist.is_empty() || artist.eq_ignore_ascii_case("Unknown Artist") {
        title.to_string()
    } else {
        format!("{artist} {title}")
    };
    let mut url = reqwest::Url::parse("https://itunes.apple.com/search").ok()?;
    url.query_pairs_mut()
        .append_pair("term", &term)
        .append_pair("media", "music")
        .append_pair("entity", "song")
        .append_pair("limit", "5");

    let resp = http.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = read_body_capped(resp).await.ok()?;
    pick_best_itunes_match(&body, artist, title, duration_secs)
}

async fn fetch_lrclib_lyrics(
    http: &Client,
    artist: &str,
    title: &str,
    duration_secs: Option<f64>,
) -> Option<LrclibMatch> {
    if !artist.is_empty() && !artist.eq_ignore_ascii_case("Unknown Artist") {
        let mut get_url = reqwest::Url::parse("https://lrclib.net/api/get").ok()?;
        {
            let mut qp = get_url.query_pairs_mut();
            qp.append_pair("artist_name", artist);
            qp.append_pair("track_name", title);
            if let Some(dur) = duration_secs.filter(|d| d.is_finite() && *d >= 1.0) {
                qp.append_pair("duration", &format!("{}", dur.round() as u64));
            }
        }
        if let Ok(resp) = http.get(get_url).send().await
            && resp.status().is_success()
            && let Ok(body) = read_body_capped(resp).await
            && let Ok(item) = serde_json::from_slice::<LrclibTrack>(&body)
            && let Some(m) = lrclib_to_match(item)
        {
            return Some(m);
        }
    }

    let query = if artist.is_empty() || artist.eq_ignore_ascii_case("Unknown Artist") {
        title.to_string()
    } else {
        format!("{artist} {title}")
    };
    let mut search_url = reqwest::Url::parse("https://lrclib.net/api/search").ok()?;
    search_url.query_pairs_mut().append_pair("q", &query);

    let resp = http.get(search_url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = read_body_capped(resp).await.ok()?;
    pick_best_lrclib_search_match(&body, artist, title, duration_secs)
}

/// Concurrently fetches clean track metadata from iTunes Search and optional synced/plain
/// lyrics from LRCLIB using a cookie-less, auth-less HTTP client.
pub async fn fetch_external_enrichment(
    http: &Client,
    artist: &str,
    title: &str,
    duration_secs: Option<f64>,
    include_lyrics: bool,
    track_id: Option<u64>,
) -> Result<ScriptTrackEnrichment, String> {
    let parsed = parse_clean_track_metadata(title, artist);
    let q_artist = parsed.clean_artist;
    let q_title = parsed.clean_title;
    if q_title.trim().is_empty() {
        return Err("track title must not be empty".to_string());
    }

    let dur = duration_secs.filter(|d| d.is_finite() && *d > 0.0);
    let (itunes_opt, lrclib_opt) = if include_lyrics {
        tokio::join!(
            fetch_itunes_metadata(http, &q_artist, &q_title, dur),
            fetch_lrclib_lyrics(http, &q_artist, &q_title, dur),
        )
    } else {
        (
            fetch_itunes_metadata(http, &q_artist, &q_title, dur).await,
            None,
        )
    };

    let mut sources = Vec::new();
    if itunes_opt.is_some() {
        sources.push("itunes".to_string());
    }
    if lrclib_opt.is_some() {
        sources.push("lrclib".to_string());
    }

    let itunes_matched_artist = itunes_opt.as_ref().and_then(|m| m.matched_artist.clone());
    let itunes_matched_title = itunes_opt.as_ref().and_then(|m| m.matched_title.clone());
    let itunes_album = itunes_opt.as_ref().and_then(|m| m.album.clone());
    let release_year = itunes_opt.as_ref().and_then(|m| m.release_year);
    let genre = itunes_opt.as_ref().and_then(|m| m.genre.clone());
    let artwork_url = itunes_opt.as_ref().and_then(|m| m.artwork_url.clone());

    let (matched_artist, matched_title, album, plain_lyrics, synced_lyrics, instrumental) =
        match lrclib_opt {
            Some(l) => (
                itunes_matched_artist.or(l.matched_artist),
                itunes_matched_title.or(l.matched_title),
                itunes_album.or(l.album),
                l.plain_lyrics,
                l.synced_lyrics,
                l.instrumental,
            ),
            None => (
                itunes_matched_artist,
                itunes_matched_title,
                itunes_album,
                None,
                Vec::new(),
                false,
            ),
        };

    Ok(ScriptTrackEnrichment {
        track_id,
        query_artist: q_artist,
        query_title: q_title,
        matched_artist,
        matched_title,
        album,
        release_year,
        genre,
        artwork_url,
        plain_lyrics,
        synced_lyrics,
        instrumental,
        sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_lyrics_with_multi_timestamps_and_skips_headers() {
        let sample = "\
[ar:Test Artist]
[ti:Night Run]
[00:12.50]First line
[00:05.00][01:02.250]Chorus hook
[00:20]Whole seconds
bad line
[99:99.00]Invalid seconds
";
        let lines = parse_lrc_lyrics(sample);
        assert_eq!(lines.len(), 4);
        assert!((lines[0].time_secs - 5.0).abs() < 1e-6);
        assert_eq!(lines[0].text, "Chorus hook");
        assert!((lines[1].time_secs - 12.5).abs() < 1e-6);
        assert_eq!(lines[1].text, "First line");
        assert!((lines[2].time_secs - 20.0).abs() < 1e-6);
        assert_eq!(lines[2].text, "Whole seconds");
        assert!((lines[3].time_secs - 62.25).abs() < 1e-6);
        assert_eq!(lines[3].text, "Chorus hook");
    }

    #[test]
    fn scores_itunes_candidates_and_upgrades_mzstatic_artwork() {
        let body = br#"{
          "results": [
            {
              "artistName": "Wrong Artist",
              "trackName": "Something Else",
              "collectionName": "Other",
              "primaryGenreName": "Pop",
              "releaseDate": "2020-01-01T00:00:00Z",
              "artworkUrl100": "https://is1-ssl.mzstatic.com/image/thumb/a/100x100bb.jpg",
              "trackTimeMillis": 200000
            },
            {
              "artistName": "VIOLENT VIRA",
              "trackName": "I Don't Care",
              "collectionName": "Single",
              "primaryGenreName": "Alternative",
              "releaseDate": "2023-06-15T07:00:00Z",
              "artworkUrl100": "https://is1-ssl.mzstatic.com/image/thumb/b/100x100bb.jpg",
              "trackTimeMillis": 165000
            }
          ]
        }"#;
        let m = pick_best_itunes_match(body, "VIOLENT VIRA", "I Don't Care", Some(165.0))
            .expect("should match");
        assert_eq!(m.matched_artist.as_deref(), Some("VIOLENT VIRA"));
        assert_eq!(m.album.as_deref(), Some("Single"));
        assert_eq!(m.release_year, Some(2023));
        assert_eq!(m.genre.as_deref(), Some("Alternative"));
        assert_eq!(
            m.artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/b/600x600bb.jpg")
        );

        assert!(upgrade_itunes_artwork("http://is1-ssl.mzstatic.com/a/100x100bb.jpg").is_none());
        assert!(upgrade_itunes_artwork("https://evil.example.com/a/100x100bb.jpg").is_none());
    }

    #[test]
    fn picks_best_lrclib_search_match_preferring_synced_lyrics() {
        let body = br#"[
          {
            "artistName": "Nova",
            "trackName": "Midnight Drive",
            "albumName": "EP",
            "duration": 180.0,
            "instrumental": false,
            "plainLyrics": "hello world",
            "syncedLyrics": null
          },
          {
            "artistName": "Nova",
            "trackName": "Midnight Drive",
            "albumName": "LP",
            "duration": 180.5,
            "instrumental": false,
            "plainLyrics": "hello world",
            "syncedLyrics": "[00:01.00]hello world"
          }
        ]"#;
        let m = pick_best_lrclib_search_match(body, "Nova", "Midnight Drive", Some(180.0))
            .expect("should match");
        assert_eq!(m.album.as_deref(), Some("LP"));
        assert_eq!(m.synced_lyrics.len(), 1);
        assert_eq!(m.synced_lyrics[0].text, "hello world");
    }

    #[test]
    fn enrichment_cache_evicts_oldest_at_capacity() {
        let mut cache = EnrichmentCache::default();
        for i in 0..=MAX_CACHE_ENTRIES {
            cache.insert(
                format!("k-{i}"),
                ScriptTrackEnrichment {
                    query_artist: "A".to_string(),
                    query_title: format!("T{i}"),
                    sources: vec!["itunes".to_string()],
                    ..Default::default()
                },
            );
        }
        assert!(cache.get("k-0").is_none());
        assert!(cache.get(&format!("k-{MAX_CACHE_ENTRIES}")).is_some());
    }

    #[test]
    fn enrichment_cache_skips_empty_sources_and_supports_remove() {
        let mut cache = EnrichmentCache::default();
        let key = EnrichmentCache::cache_key("Artist", "Song", true);
        cache.insert(
            key.clone(),
            ScriptTrackEnrichment {
                query_artist: "Artist".to_string(),
                query_title: "Song".to_string(),
                sources: Vec::new(),
                ..Default::default()
            },
        );
        assert!(cache.get(&key).is_none());

        cache.insert(
            key.clone(),
            ScriptTrackEnrichment {
                query_artist: "Artist".to_string(),
                query_title: "Song".to_string(),
                sources: vec!["lrclib".to_string()],
                ..Default::default()
            },
        );
        assert!(cache.get(&key).is_some());

        cache.remove(&key);
        assert!(cache.get(&key).is_none());
    }

    #[test]
    fn enrichment_cache_trim_for_tray_retains_prefix_or_clears() {
        let mut cache = EnrichmentCache::default();
        let keep_lyrics = EnrichmentCache::cache_key("Alpha", "Song One", true);
        let keep_plain = EnrichmentCache::cache_key("Alpha", "Song One", false);
        let drop_key = EnrichmentCache::cache_key("Beta", "Song Two", true);
        for (key, artist, title) in [
            (keep_lyrics.clone(), "Alpha", "Song One"),
            (keep_plain.clone(), "Alpha", "Song One"),
            (drop_key.clone(), "Beta", "Song Two"),
        ] {
            cache.insert(
                key,
                ScriptTrackEnrichment {
                    query_artist: artist.to_string(),
                    query_title: title.to_string(),
                    sources: vec!["itunes".to_string()],
                    ..Default::default()
                },
            );
        }

        cache.trim_for_tray(Some("alpha|song one|"));
        assert!(cache.get(&keep_lyrics).is_some());
        assert!(cache.get(&keep_plain).is_some());
        assert!(cache.get(&drop_key).is_none());

        cache.trim_for_tray(Some(""));
        assert!(cache.entries.is_empty());

        cache.insert(
            keep_lyrics.clone(),
            ScriptTrackEnrichment {
                query_artist: "Alpha".to_string(),
                query_title: "Song One".to_string(),
                sources: vec!["itunes".to_string()],
                ..Default::default()
            },
        );
        cache.trim_for_tray(None);
        assert!(cache.get(&keep_lyrics).is_none());
        assert!(cache.entries.is_empty());
    }
}
