use std::collections::{HashMap, HashSet};

use reqwest::Method;
use sc_auth::CredentialStore;
use sc_model::{
    CollectionPage, Playlist, ResolvedResource, ResolvedStream, StreamEncryption,
    StreamPreference, Track, UserProfile, codec_priority, extract_secret_token,
    extract_system_playlist_urn, parse_signed_stream_expiry_ms,
    track::classify_transcoding_format,
};
use serde_json::Value;
use url::Url;

use crate::{ApiError, AuthRecoveryMode, ScClient, redact_url_for_error};

const TRACKS_BATCH_SIZE: usize = 50;

impl<S: CredentialStore> ScClient<S> {
    pub async fn get_me(&mut self) -> Result<UserProfile, ApiError> {
        if !self.session.is_logged_in() {
            return Err(ApiError::Unauthorized);
        }
        let raw = self
            .request_json(Method::GET, "/me", &[], true, true)
            .await?;
        serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))
    }

    pub async fn fetch_likes_page(
        &mut self,
        user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage<Track>, ApiError> {
        let path_owned = format!("/users/{user_id}/track_likes");
        let target = next_href.unwrap_or(&path_owned);
        let query = if next_href.is_some() {
            vec![]
        } else {
            vec![
                ("limit", limit.clamp(1, 200).to_string()),
                ("linked_partitioning", "1".to_string()),
            ]
        };
        let raw = self
            .request_json(Method::GET, target, &query, self.session.is_logged_in(), true)
            .await?;
        parse_track_collection_page(&raw.body_text)
    }

    pub async fn fetch_all_likes(
        &mut self,
        user_id: u64,
        max_pages: usize,
    ) -> Result<Vec<Track>, ApiError> {
        let mut all = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_hrefs = HashSet::new();
        let mut next: Option<String> = None;
        for _ in 0..max_pages.max(1) {
            let page = self
                .fetch_likes_page(user_id, next.as_deref(), 200)
                .await?;
            for track in page.items {
                if seen.insert(track.id) {
                    all.push(track);
                }
            }
            match page.next_href {
                Some(n) if !n.is_empty() && seen_hrefs.insert(n.clone()) => next = Some(n),
                _ => break,
            }
        }
        Ok(all)
    }

    pub async fn fetch_user_playlists_page(
        &mut self,
        user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage<Playlist>, ApiError> {
        let path_owned = format!("/users/{user_id}/playlists_without_albums");
        let target = next_href.unwrap_or(&path_owned);
        let query = if next_href.is_some() {
            vec![]
        } else {
            vec![
                ("limit", limit.clamp(1, 200).to_string()),
                ("linked_partitioning", "1".to_string()),
            ]
        };
        let raw = self
            .request_json(Method::GET, target, &query, self.session.is_logged_in(), true)
            .await?;
        parse_playlist_collection_page(&raw.body_text)
    }

    pub async fn fetch_playlist_full(
        &mut self,
        playlist_id: u64,
        secret_token: Option<&str>,
    ) -> Result<Playlist, ApiError> {
        let mut query = vec![("representation", "full".to_string())];
        if let Some(tok) = secret_token.filter(|s| !s.trim().is_empty()) {
            query.push(("secret_token", tok.trim().to_string()));
        }
        let raw = self
            .request_json(
                Method::GET,
                &format!("/playlists/{playlist_id}"),
                &query,
                self.session.is_logged_in(),
                true,
            )
            .await?;
        let mut playlist: Playlist =
            serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
        self.hydrate_playlist_stubs(&mut playlist).await?;
        Ok(playlist)
    }

    pub async fn fetch_system_playlist(&mut self, urn_or_url: &str) -> Result<Playlist, ApiError> {
        let urn = extract_system_playlist_urn(urn_or_url).ok_or_else(|| {
            ApiError::InvalidUrl(format!(
                "not a system playlist: {}",
                redact_url_for_error(urn_or_url)
            ))
        })?;
        let raw = self
            .request_json(
                Method::GET,
                &format!("/system-playlists/{urn}"),
                &[("representation", "full".to_string())],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        let mut playlist: Playlist =
            serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
        self.hydrate_playlist_stubs(&mut playlist).await?;
        Ok(playlist)
    }

    pub async fn fetch_tracks_batch(&mut self, ids: &[u64]) -> Result<Vec<Track>, ApiError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in ids.chunks(TRACKS_BATCH_SIZE) {
            let csv = chunk
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let raw = self
                .request_json(
                    Method::GET,
                    "/tracks",
                    &[("ids", csv)],
                    self.session.is_logged_in(),
                    true,
                )
                .await?;
            let raw_items: Vec<Value> =
                serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
            for item in raw_items {
                match serde_json::from_value::<Track>(item) {
                    Ok(track) if track.id > 0 => out.push(track),
                    Ok(_) => {}
                    Err(err) => {
                        eprintln!("sc-api: skipping malformed track in /tracks batch: {err}");
                    }
                }
            }
        }
        Ok(out)
    }

    async fn hydrate_playlist_stubs(&mut self, playlist: &mut Playlist) -> Result<(), ApiError> {
        let mut seen_ids = HashSet::new();
        let stub_ids: Vec<u64> = playlist
            .tracks
            .iter()
            .filter(|t| t.is_stub() && t.id > 0 && seen_ids.insert(t.id))
            .map(|t| t.id)
            .collect();
        if stub_ids.is_empty() {
            return Ok(());
        }
        let mut hydrated = Vec::new();
        for chunk in stub_ids.chunks(TRACKS_BATCH_SIZE) {
            let res = match self.fetch_tracks_batch(chunk).await {
                Ok(batch) => Ok(batch),
                Err(err @ (ApiError::ChallengeRequired { .. } | ApiError::Unauthorized)) => {
                    return Err(err);
                }
                Err(_) => self.fetch_tracks_batch(chunk).await,
            };
            match res {
                Ok(batch) => hydrated.extend(batch),
                Err(err @ (ApiError::ChallengeRequired { .. } | ApiError::Unauthorized)) => {
                    return Err(err);
                }
                Err(_) => {}
            }
        }
        apply_hydrated_tracks(&mut playlist.tracks, hydrated);
        Ok(())
    }

    pub async fn fetch_feed_page(
        &mut self,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage<Track>, ApiError> {
        if !self.session.is_logged_in() {
            return Err(ApiError::Unauthorized);
        }
        let target = next_href.unwrap_or("/stream");
        let query = if next_href.is_some() {
            vec![]
        } else {
            vec![
                ("limit", limit.clamp(1, 250).to_string()),
                ("linked_partitioning", "1".to_string()),
                ("promoted_playlist", "true".to_string()),
            ]
        };
        let raw = self
            .request_json(Method::GET, target, &query, true, true)
            .await?;
        parse_track_collection_page(&raw.body_text)
    }

    pub async fn fetch_user_profile(&mut self, user_id: u64) -> Result<UserProfile, ApiError> {
        let raw = self
            .request_json(
                Method::GET,
                &format!("/users/{user_id}"),
                &[],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))
    }

    pub async fn fetch_user_tracks_page(
        &mut self,
        user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage<Track>, ApiError> {
        let path_owned = format!("/users/{user_id}/tracks");
        let target = next_href.unwrap_or(&path_owned);
        let query = if next_href.is_some() {
            vec![]
        } else {
            vec![
                ("representation", String::new()),
                ("limit", limit.clamp(1, 200).to_string()),
                ("linked_partitioning", "1".to_string()),
            ]
        };
        let raw = self
            .request_json(Method::GET, target, &query, self.session.is_logged_in(), true)
            .await?;
        parse_track_collection_page(&raw.body_text)
    }

    pub async fn fetch_user_reposts_page(
        &mut self,
        user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage<Track>, ApiError> {
        let path_owned = format!("/stream/users/{user_id}/reposts");
        let target = next_href.unwrap_or(&path_owned);
        let query = if next_href.is_some() {
            vec![]
        } else {
            vec![
                ("limit", limit.clamp(1, 200).to_string()),
                ("linked_partitioning", "1".to_string()),
            ]
        };
        let raw = self
            .request_json(Method::GET, target, &query, self.session.is_logged_in(), true)
            .await?;
        parse_track_collection_page(&raw.body_text)
    }

    pub async fn search_tracks(
        &mut self,
        query: &str,
        limit: usize,
    ) -> Result<CollectionPage<Track>, ApiError> {
        let raw = self
            .request_json(
                Method::GET,
                "/search/tracks",
                &[
                    ("q", query.trim().to_string()),
                    ("limit", limit.clamp(1, 200).to_string()),
                    ("linked_partitioning", "1".to_string()),
                ],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        parse_track_collection_page(&raw.body_text)
    }

    pub async fn search_playlists(
        &mut self,
        query: &str,
        limit: usize,
    ) -> Result<CollectionPage<Playlist>, ApiError> {
        let raw = self
            .request_json(
                Method::GET,
                "/search/playlists",
                &[
                    ("q", query.trim().to_string()),
                    ("limit", limit.clamp(1, 200).to_string()),
                    ("linked_partitioning", "1".to_string()),
                ],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        parse_playlist_collection_page(&raw.body_text)
    }

    pub async fn fetch_related_tracks(
        &mut self,
        seed_id: u64,
        limit: usize,
    ) -> Result<Vec<Track>, ApiError> {
        let raw = self
            .request_json(
                Method::GET,
                &format!("/tracks/{seed_id}/related"),
                &[("limit", limit.clamp(1, 50).to_string())],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        Ok(parse_track_collection_page(&raw.body_text)?.items)
    }

    pub async fn resolve_url(&mut self, raw_url: &str) -> Result<ResolvedResource, ApiError> {
        let trimmed = raw_url.trim();
        if let Some(urn) = extract_system_playlist_urn(trimmed) {
            let pl = self.fetch_system_playlist(&urn).await?;
            return Ok(ResolvedResource::SystemPlaylist(pl));
        }

        let secret = extract_secret_token(trimmed);
        let raw = self
            .request_json(
                Method::GET,
                "/resolve",
                &[("url", trimmed.to_string())],
                self.session.is_logged_in(),
                true,
            )
            .await?;
        let val: Value =
            serde_json::from_str(&raw.body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
        let kind = val.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "track" => {
                let track: Track =
                    serde_json::from_value(val).map_err(|e| ApiError::Parse(e.to_string()))?;
                Ok(ResolvedResource::Track(track))
            }
            "playlist" => {
                let mut pl: Playlist =
                    serde_json::from_value(val).map_err(|e| ApiError::Parse(e.to_string()))?;
                if pl.secret_token.is_none() {
                    pl.secret_token = secret;
                }
                self.hydrate_playlist_stubs(&mut pl).await?;
                Ok(ResolvedResource::Playlist(pl))
            }
            "system-playlist" => {
                let mut pl: Playlist =
                    serde_json::from_value(val).map_err(|e| ApiError::Parse(e.to_string()))?;
                self.hydrate_playlist_stubs(&mut pl).await?;
                Ok(ResolvedResource::SystemPlaylist(pl))
            }
            "user" => {
                let user: UserProfile =
                    serde_json::from_value(val).map_err(|e| ApiError::Parse(e.to_string()))?;
                Ok(ResolvedResource::User(user))
            }
            other => Err(ApiError::Parse(format!("unsupported resolved kind: '{other}'"))),
        }
    }

    pub async fn resolve_playable_streams(
        &mut self,
        track: &Track,
        pref: StreamPreference,
    ) -> Result<Vec<ResolvedStream>, ApiError> {
        if let Some(cached) = self.stream_cache.get_fresh(track.id, pref) {
            return Ok(cached);
        }

        let cid = self.ensure_client_id().await?;
        let mut resolved: Vec<ResolvedStream> = Vec::new();
        let now = crate::stream_cache::now_ms();
        let margin = crate::stream_cache::DEFAULT_EXPIRY_MARGIN_MS;

        for direct in [track.hls_aac_160_url.as_deref(), track.hls_aac_96_url.as_deref()]
            .into_iter()
            .flatten()
        {
            let direct = direct.trim();
            if !is_http_url(direct) {
                continue;
            }
            let expires_at_ms = parse_signed_stream_expiry_ms(direct);
            if expires_at_ms.is_some_and(|exp| now.saturating_add(margin) >= exp) {
                continue;
            }
            if preference_matches(
                pref,
                StreamEncryption::HlsPlain,
                "audio/mp4",
                "direct_aac",
                direct,
            ) && !resolved.iter().any(|r| r.url == direct)
            {
                resolved.push(ResolvedStream {
                    url: direct.to_string(),
                    encryption: StreamEncryption::HlsPlain,
                    protocol: "hls".to_string(),
                    mime_type: "audio/mp4".to_string(),
                    preset: "direct_aac".to_string(),
                    expires_at_ms,
                    priority: 0,
                });
            }
        }

        let transcodings = track
            .media
            .as_ref()
            .map(|m| m.transcodings.as_slice())
            .unwrap_or(&[]);

        let mut candidates = Vec::new();
        for t in transcodings {
            if t.url.trim().is_empty() {
                continue;
            }
            let proto = t.format.as_ref().map(|f| f.protocol.as_str()).unwrap_or("");
            let mime = t.format.as_ref().map(|f| f.mime_type.as_str()).unwrap_or("");
            let enc = classify_transcoding_format(proto, mime, &t.preset, &t.url);
            if !enc.is_native_playable() {
                continue;
            }
            if !preference_matches(pref, enc, mime, &t.preset, &t.url) {
                continue;
            }
            let prio = codec_priority(mime, &t.preset, &t.quality, &t.url);
            candidates.push((t, enc, prio));
        }

        candidates.sort_by_key(|(t, enc, prio)| {
            let enc_rank = match (pref, *enc) {
                (StreamPreference::EncryptedHls, StreamEncryption::HlsAes128) => 0,
                (StreamPreference::Progressive, StreamEncryption::Progressive) => 0,
                (_, StreamEncryption::HlsPlain) => 0,
                (_, StreamEncryption::Progressive) => 1,
                (_, StreamEncryption::HlsAes128) => 2,
                _ => 3,
            };
            (u8::from(t.snipped), enc_rank, *prio)
        });

        let mut have_hls = resolved
            .iter()
            .any(|r| r.encryption == StreamEncryption::HlsPlain);
        let mut have_prog = resolved
            .iter()
            .any(|r| r.encryption == StreamEncryption::Progressive);
        let mut last_err: Option<ApiError> = None;
        let mut remaining = candidates;
        while resolved.len() < 2 && !remaining.is_empty() {
            let pick_idx = if resolved.len() == 1
                && pref == StreamPreference::Auto
                && have_hls
                && !have_prog
            {
                remaining
                    .iter()
                    .position(|(t, enc, _)| !t.snipped && *enc == StreamEncryption::Progressive)
                    .or_else(|| remaining.iter().position(|(t, _, _)| !t.snipped))
                    .or_else(|| {
                        remaining
                            .iter()
                            .position(|(_, enc, _)| *enc == StreamEncryption::Progressive)
                    })
                    .unwrap_or(0)
            } else if resolved.len() == 1
                && pref == StreamPreference::Auto
                && have_prog
                && !have_hls
            {
                remaining
                    .iter()
                    .position(|(t, enc, _)| !t.snipped && *enc == StreamEncryption::HlsPlain)
                    .or_else(|| remaining.iter().position(|(t, _, _)| !t.snipped))
                    .or_else(|| {
                        remaining
                            .iter()
                            .position(|(_, enc, _)| *enc == StreamEncryption::HlsPlain)
                    })
                    .unwrap_or(0)
            } else {
                0
            };
            let (t, enc, prio) = remaining.remove(pick_idx);
            let Ok(mut ep) = Url::parse(&t.url) else {
                continue;
            };
            let existing_pairs: Vec<(String, String)> = ep
                .query_pairs()
                .filter(|(k, _)| {
                    !k.eq_ignore_ascii_case("client_id")
                        && !k.eq_ignore_ascii_case("track_authorization")
                })
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            ep.set_query(None);
            {
                let mut pairs = ep.query_pairs_mut();
                for (k, v) in &existing_pairs {
                    pairs.append_pair(k, v);
                }
                pairs.append_pair("client_id", &cid);
                if !track.track_authorization.is_empty() {
                    pairs.append_pair("track_authorization", &track.track_authorization);
                }
            }
            let include_auth = self.session.is_logged_in();
            let recovery = if include_auth {
                AuthRecoveryMode::OAuthOnly
            } else {
                AuthRecoveryMode::None
            };
            let attempt = self
                .request_json_with_recovery(Method::GET, ep.as_str(), &[], include_auth, recovery)
                .await;
            let raw = match attempt {
                Ok(r) => r,
                Err(ApiError::Unauthorized) if include_auth => {
                    match self
                        .request_json(Method::GET, ep.as_str(), &[], false, false)
                        .await
                    {
                        Ok(r) => r,
                        Err(ApiError::ChallengeRequired {
                            status,
                            x_dd_b,
                            challenge_url,
                        }) => {
                            if !resolved.is_empty() {
                                break;
                            }
                            return Err(ApiError::ChallengeRequired {
                                status,
                                x_dd_b,
                                challenge_url,
                            });
                        }
                        Err(err) => {
                            last_err = Some(err);
                            continue;
                        }
                    }
                }
                Err(ApiError::ChallengeRequired {
                    status,
                    x_dd_b,
                    challenge_url,
                }) => {
                    if !resolved.is_empty() {
                        break;
                    }
                    return Err(ApiError::ChallengeRequired {
                        status,
                        x_dd_b,
                        challenge_url,
                    });
                }
                Err(err) => {
                    last_err = Some(err);
                    continue;
                }
            };
            let Ok(val) = serde_json::from_str::<Value>(&raw.body_text) else {
                continue;
            };
            if let Some(stream_url) = val.get("url").and_then(|u| u.as_str())
                && is_http_url(stream_url)
                && !resolved.iter().any(|r| r.url == stream_url)
            {
                resolved.push(ResolvedStream {
                    url: stream_url.to_string(),
                    encryption: enc,
                    protocol: t.format.as_ref().map(|f| f.protocol.clone()).unwrap_or_default(),
                    mime_type: t.format.as_ref().map(|f| f.mime_type.clone()).unwrap_or_default(),
                    preset: t.preset.clone(),
                    expires_at_ms: parse_signed_stream_expiry_ms(stream_url),
                    priority: prio,
                });
                if enc == StreamEncryption::HlsPlain {
                    have_hls = true;
                } else if enc == StreamEncryption::Progressive {
                    have_prog = true;
                }
            }
        }

        if resolved.is_empty()
            && let Some(err) = last_err
        {
            return Err(err);
        }
        if !resolved.is_empty() {
            self.stream_cache.insert(track.id, pref, resolved.clone());
        }
        Ok(resolved)
    }

    pub async fn resolve_playable_streams_with_rehydrate(
        &mut self,
        track: &Track,
        pref: StreamPreference,
    ) -> Result<(Track, Vec<ResolvedStream>), ApiError> {
        let first = self.resolve_playable_streams(track, pref).await;
        let needs_rehydrate = match &first {
            Ok(streams) => streams.is_empty(),
            Err(ApiError::ChallengeRequired { .. }) => false,
            Err(ApiError::Unauthorized | ApiError::NotFound(_)) => true,
            Err(ApiError::Http { status: 403, .. }) => true,
            Err(_) => false,
        };
        if !needs_rehydrate {
            return first.map(|streams| (track.clone(), streams));
        }

        self.invalidate_stream_cache(track.id);
        let hydrated = match self.fetch_tracks_batch(&[track.id]).await {
            Ok(list) => list.into_iter().find(|t| t.id == track.id),
            Err(err @ (ApiError::ChallengeRequired { .. } | ApiError::Unauthorized)) => {
                return Err(err);
            }
            Err(_) => None,
        };
        let Some(hydrated_track) = hydrated else {
            return first.map(|streams| (track.clone(), streams));
        };
        let streams = self.resolve_playable_streams(&hydrated_track, pref).await?;
        Ok((hydrated_track, streams))
    }
}

pub fn apply_hydrated_tracks(tracks: &mut [Track], hydrated: Vec<Track>) {
    let map: HashMap<u64, Track> = hydrated.into_iter().map(|t| (t.id, t)).collect();
    for slot in tracks.iter_mut() {
        if slot.is_stub()
            && let Some(full) = map.get(&slot.id)
        {
            *slot = full.clone();
        }
    }
}

fn parse_track_collection_page(body_text: &str) -> Result<CollectionPage<Track>, ApiError> {
    let mut val: Value =
        serde_json::from_str(body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
    let next_href = val
        .get_mut("next_href")
        .map(Value::take)
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        });
    let mut items = Vec::new();
    if let Some(Value::Array(arr)) = val.get_mut("collection").map(Value::take) {
        for mut entry in arr {
            let candidate = match entry.get_mut("track") {
                Some(inner) => inner.take(),
                None => entry,
            };
            if candidate.get("kind").and_then(|k| k.as_str()) == Some("playlist") {
                continue;
            }
            if let Ok(track) = serde_json::from_value::<Track>(candidate)
                && track.id > 0
                && !track.title.is_empty()
            {
                items.push(track);
            }
        }
    }
    Ok(CollectionPage { items, next_href })
}

fn parse_playlist_collection_page(body_text: &str) -> Result<CollectionPage<Playlist>, ApiError> {
    let mut val: Value =
        serde_json::from_str(body_text).map_err(|e| ApiError::Parse(e.to_string()))?;
    let next_href = val
        .get_mut("next_href")
        .map(Value::take)
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        });
    let mut items = Vec::new();
    if let Some(Value::Array(arr)) = val.get_mut("collection").map(Value::take) {
        for mut entry in arr {
            let candidate = match entry.get_mut("playlist") {
                Some(inner) => inner.take(),
                None => entry,
            };
            if let Ok(pl) = serde_json::from_value::<Playlist>(candidate)
                && pl.id > 0
            {
                items.push(pl);
            }
        }
    }
    Ok(CollectionPage { items, next_href })
}

fn preference_matches(
    pref: StreamPreference,
    enc: StreamEncryption,
    mime: &str,
    preset: &str,
    url: &str,
) -> bool {
    let hint = format!("{mime} {preset} {url}").to_ascii_lowercase();
    match pref {
        StreamPreference::Auto => true,
        StreamPreference::Progressive => enc == StreamEncryption::Progressive,
        StreamPreference::HlsAac => {
            enc == StreamEncryption::HlsPlain
                && (hint.contains("aac") || hint.contains("mp4a") || hint.contains("audio/mp4"))
        }
        StreamPreference::HlsMp3 => {
            enc == StreamEncryption::HlsPlain
                && !hint.contains("mpegurl")
                && (hint.contains("mp3") || hint.contains("audio/mpeg"))
        }
        StreamPreference::EncryptedHls => enc == StreamEncryption::HlsAes128,
    }
}

fn is_http_url(s: &str) -> bool {
    Url::parse(s).is_ok_and(|u| u.scheme() == "https" || u.scheme() == "http")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hydrates_stubs_in_order_and_tolerates_missing_entries() {
        let mut list = vec![
            Track { id: 1, title: "Full 1".to_string(), ..Default::default() },
            Track { id: 2, ..Default::default() }, // stub -> hydrated
            Track { id: 3, ..Default::default() }, // stub -> missing private track
        ];
        let hydrated = vec![Track {
            id: 2,
            title: "Hydrated 2".to_string(),
            ..Default::default()
        }];
        apply_hydrated_tracks(&mut list, hydrated);
        assert_eq!(list[0].title, "Full 1");
        assert_eq!(list[1].title, "Hydrated 2");
        assert_eq!(list[2].id, 3);
        assert!(list[2].is_stub());
    }

    #[tokio::test]
    async fn filters_expired_direct_hls_urls() {
        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store).unwrap();
        let future_exp_sec = (crate::stream_cache::now_ms() / 1000) + 3600;
        let past_exp_sec = 1_600_000_000i64;
        let valid_url = format!("https://cf.sndcdn.com/fresh.m3u8?Expires={future_exp_sec}");
        let expired_url = format!("https://cf.sndcdn.com/stale.m3u8?Expires={past_exp_sec}");
        let track = Track {
            id: 501,
            title: "Direct Test".to_string(),
            hls_aac_160_url: Some(expired_url),
            hls_aac_96_url: Some(valid_url.clone()),
            ..Default::default()
        };

        let streams = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, valid_url);
    }

    #[tokio::test]
    async fn datadome_403_on_candidate_two_keeps_candidate_one() {
        let (base, _seen) = crate::tests::spawn_mock_server(|path, _, _| {
            if path.starts_with("/media/1/hls") {
                return crate::tests::MockResp::json(
                    200,
                    r#"{"url":"https://cf.sndcdn.com/ok1.m3u8"}"#,
                );
            }
            if path.starts_with("/media/1/prog") {
                return crate::tests::MockResp {
                    status: 403,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("x-dd-b".to_string(), "2".to_string()),
                    ],
                    body: r#"{"url":"https://geo.captcha-delivery.com/captcha/?t=fe"}"#.to_string(),
                };
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let track = Track {
            id: 1,
            title: "Two Candidates".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![
                    sc_model::Transcoding {
                        url: format!("{base}/media/1/hls"),
                        preset: "aac_160k".to_string(),
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                    sc_model::Transcoding {
                        url: format!("{base}/media/1/prog"),
                        preset: "mp3_1_0".to_string(),
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "progressive".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };

        let streams = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, "https://cf.sndcdn.com/ok1.m3u8");
    }

    #[tokio::test]
    async fn resolve_playable_streams_with_rehydrate_recovers_from_stale_track_auth() {
        let base_slot = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let base_srv = std::sync::Arc::clone(&base_slot);
        let (base, _seen) = crate::tests::spawn_mock_server(move |path, _, _| {
            let b = base_srv.lock().unwrap().clone();
            if path.starts_with("/media/7/hls") {
                if path.contains("track_authorization=fresh_auth") {
                    return crate::tests::MockResp::json(
                        200,
                        r#"{"url":"https://cf.sndcdn.com/rehydrated.m3u8"}"#,
                    );
                }
                return crate::tests::MockResp::json(403, r#"{"error":"forbidden"}"#);
            }
            if path.starts_with("/tracks") {
                let body = format!(
                    r#"[{{
                        "id": 7,
                        "title": "Rehydrated",
                        "track_authorization": "fresh_auth",
                        "media": {{
                            "transcodings": [{{
                                "url": "{b}/media/7/hls",
                                "preset": "aac_160k",
                                "format": {{"protocol":"hls","mime_type":"audio/mp4"}}
                            }}]
                        }}
                    }}]"#
                );
                return crate::tests::MockResp::json(200, body);
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;
        *base_slot.lock().unwrap() = base.clone();

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let stale_track = Track {
            id: 7,
            title: "Stale".to_string(),
            track_authorization: "stale_auth".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![sc_model::Transcoding {
                    url: format!("{base}/media/7/hls"),
                    preset: "aac_160k".to_string(),
                    format: Some(sc_model::TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let (hydrated, streams) = client
            .resolve_playable_streams_with_rehydrate(&stale_track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(hydrated.track_authorization, "fresh_auth");
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, "https://cf.sndcdn.com/rehydrated.m3u8");
    }

    #[tokio::test]
    async fn oauth_refresh_on_media_stream_401_succeeds_and_persists_token() {
        let old_tok = crate::tests::fake_jwt(r#"{"client_id":"validClientId_123456","sub":"old"}"#);
        let new_tok = crate::tests::fake_jwt(r#"{"client_id":"validClientId_123456","sub":"new"}"#);
        let new_tok_srv = new_tok.clone();
        let (base, _seen) = crate::tests::spawn_mock_server(move |path, req, _| {
            if path.starts_with("/refresh") {
                return crate::tests::MockResp {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        (
                            "Set-Cookie".to_string(),
                            format!("oauth_token={new_tok_srv}; Path=/"),
                        ),
                    ],
                    body: "{}".to_string(),
                };
            }
            if path.starts_with("/media/9/stream/hls") {
                if req.contains(&format!("OAuth {new_tok_srv}")) {
                    return crate::tests::MockResp::json(
                        200,
                        r#"{"url":"https://cf.sndcdn.com/after_refresh.m3u8"}"#,
                    );
                }
                return crate::tests::MockResp::json(401, "{}");
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            oauth_token: Some(old_tok),
            refresh_cookies: Some("oauth_refresh_token=r1".to_string()),
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store.clone())
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let track = Track {
            id: 9,
            title: "Auth Media".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![sc_model::Transcoding {
                    url: format!("{base}/media/9/stream/hls"),
                    preset: "aac_160k".to_string(),
                    format: Some(sc_model::TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let streams = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].url, "https://cf.sndcdn.com/after_refresh.m3u8");
        assert_eq!(
            store.load().unwrap().oauth_token.as_deref(),
            Some(new_tok.as_str())
        );
    }

    #[tokio::test]
    async fn per_track_401_does_not_blacklist_client_id_or_scrape_bundles() {
        let (base, seen) = crate::tests::spawn_mock_server(move |path, _, _| {
            if path.starts_with("/refresh") {
                return crate::tests::MockResp::json(200, "{}");
            }
            if path.starts_with("/discover") {
                panic!("per-track 401 must not trigger bundle discovery");
            }
            crate::tests::MockResp::json(401, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            oauth_token: Some(crate::tests::fake_jwt(r#"{"client_id":"validClientId_123456"}"#)),
            refresh_cookies: Some("oauth_refresh_token=r1".to_string()),
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let track = Track {
            id: 11,
            title: "Private Track".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![sc_model::Transcoding {
                    url: format!("{base}/media/11/stream/hls"),
                    preset: "aac_160k".to_string(),
                    format: Some(sc_model::TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let err = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::Unauthorized));
        assert_eq!(client.client_id(), Some("validClientId_123456"));
        assert!(client.client_ids.rejected().is_empty());
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("/refresh")));
        assert!(!seen.lock().unwrap().iter().any(|s| s.starts_with("/discover")));
    }

    #[tokio::test]
    async fn backup_selection_prefers_non_snipped_progressive_over_snipped() {
        let (base, seen) = crate::tests::spawn_mock_server(|path, _, _| {
            if path.starts_with("/media/12/hls") {
                return crate::tests::MockResp::json(
                    200,
                    r#"{"url":"https://cf.sndcdn.com/hls_full.m3u8"}"#,
                );
            }
            if path.starts_with("/media/12/prog_full") {
                return crate::tests::MockResp::json(
                    200,
                    r#"{"url":"https://cf.sndcdn.com/prog_full.mp3"}"#,
                );
            }
            if path.starts_with("/media/12/prog_snip") {
                panic!("should prefer non-snipped progressive fallback over snipped");
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let track = Track {
            id: 12,
            title: "Snip Backup Test".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![
                    sc_model::Transcoding {
                        url: format!("{base}/media/12/hls"),
                        preset: "aac_160k".to_string(),
                        snipped: false,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                    sc_model::Transcoding {
                        url: format!("{base}/media/12/prog_snip"),
                        preset: "mp3_1_0".to_string(),
                        snipped: true,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "progressive".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                    sc_model::Transcoding {
                        url: format!("{base}/media/12/prog_full"),
                        preset: "mp3_1_0".to_string(),
                        snipped: false,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "progressive".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };

        let streams = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].url, "https://cf.sndcdn.com/hls_full.m3u8");
        assert_eq!(streams[1].url, "https://cf.sndcdn.com/prog_full.mp3");
        assert!(!seen.lock().unwrap().iter().any(|s| s.starts_with("/media/12/prog_snip")));
    }

    #[tokio::test]
    async fn backup_selection_prefers_full_same_protocol_over_snipped_opposite_protocol() {
        let (base, seen) = crate::tests::spawn_mock_server(|path, _, _| {
            if path.starts_with("/media/13/hls_primary") {
                return crate::tests::MockResp::json(
                    200,
                    r#"{"url":"https://cf.sndcdn.com/hls_primary.m3u8"}"#,
                );
            }
            if path.starts_with("/media/13/hls_backup") {
                return crate::tests::MockResp::json(
                    200,
                    r#"{"url":"https://cf.sndcdn.com/hls_backup.m3u8"}"#,
                );
            }
            if path.starts_with("/media/13/prog_snip") {
                panic!("must not select snipped opposite-protocol preview over full same-protocol backup");
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let track = Track {
            id: 13,
            title: "Same Protocol Backup".to_string(),
            media: Some(sc_model::TrackMedia {
                transcodings: vec![
                    sc_model::Transcoding {
                        url: format!("{base}/media/13/hls_primary"),
                        preset: "aac_160k".to_string(),
                        snipped: false,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mp4".to_string(),
                        }),
                        ..Default::default()
                    },
                    sc_model::Transcoding {
                        url: format!("{base}/media/13/hls_backup"),
                        preset: "mp3_1_0".to_string(),
                        snipped: false,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                    sc_model::Transcoding {
                        url: format!("{base}/media/13/prog_snip"),
                        preset: "mp3_1_0".to_string(),
                        snipped: true,
                        format: Some(sc_model::TranscodingFormat {
                            protocol: "progressive".to_string(),
                            mime_type: "audio/mpeg".to_string(),
                        }),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };

        let streams = client
            .resolve_playable_streams(&track, StreamPreference::Auto)
            .await
            .unwrap();
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].url, "https://cf.sndcdn.com/hls_primary.m3u8");
        assert_eq!(streams[1].url, "https://cf.sndcdn.com/hls_backup.m3u8");
        assert!(!seen.lock().unwrap().iter().any(|s| s.starts_with("/media/13/prog_snip")));
    }

    #[tokio::test]
    async fn fetch_tracks_batch_skips_malformed_item_without_failing_chunk() {
        let (base, _) = crate::tests::spawn_mock_server(|path, _, _| {
            if path.starts_with("/tracks") {
                return crate::tests::MockResp::json(
                    200,
                    r#"[
                        {"id": 101, "title": "Good One"},
                        {"id": "not-a-number", "title": "Broken"},
                        {"id": 102, "title": "Good Two"}
                    ]"#,
                );
            }
            crate::tests::MockResp::json(404, "{}")
        })
        .await;

        let store = sc_auth::MemoryCredentialStore::with_session(sc_auth::AuthSession {
            meta: sc_auth::SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(crate::TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let tracks = client.fetch_tracks_batch(&[101, 999, 102]).await.unwrap();
        let ids: Vec<u64> = tracks.into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![101, 102]);
    }
}
