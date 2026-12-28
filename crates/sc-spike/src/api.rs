use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use reqwest::{Client, Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::auth::StoredSession;

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const API_V2_HOST: &str = "api-v2.soundcloud.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StreamEncryption {
    Progressive,
    HlsPlain,
    HlsAes128,
    WidevineDrm,
    UnsupportedDrm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPreference {
    Auto,
    Progressive,
    HlsAac,
    HlsMp3,
    EncryptedHls,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscodingFormat {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transcoding {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub snipped: bool,
    pub format: Option<TranscodingFormat>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TrackMedia {
    #[serde(default)]
    pub transcodings: Vec<Transcoding>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TrackUser {
    #[serde(default)]
    pub username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub permalink_url: String,
    #[serde(default)]
    pub policy: String,
    #[serde(default)]
    pub track_authorization: String,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default)]
    pub media: Option<TrackMedia>,
    #[serde(default)]
    pub hls_aac_160_url: Option<String>,
    #[serde(default)]
    pub hls_aac_96_url: Option<String>,
}

impl Track {
    pub fn artist_name(&self) -> &str {
        self.user
            .as_ref()
            .map(|u| u.username.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
    }

    pub fn is_preview(&self) -> bool {
        self.policy.eq_ignore_ascii_case("SNIP")
            || self
                .media
                .as_ref()
                .is_some_and(|m| !m.transcodings.is_empty() && m.transcodings.iter().all(|t| t.snipped))
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: String,
    pub encryption: StreamEncryption,
    pub protocol: String,
    pub mime_type: String,
    pub preset: String,
    pub expires_at_ms: Option<i64>,
    pub priority: u8,
}

#[derive(Debug, Clone)]
pub struct DiscoveredClientMeta {
    pub client_id: String,
    pub app_version: Option<String>,
    pub bundle_url: String,
    pub bundles_scanned: usize,
}

#[derive(Debug, Clone)]
pub struct ApiResponseInfo {
    pub status: StatusCode,
    pub datadome_challenge: bool,
    pub x_dd_b: Option<String>,
    pub challenge_url: Option<String>,
    pub body_text: String,
}

#[derive(Debug, Clone)]
pub struct ScApiClient {
    http: Client,
    pub client_id: Option<String>,
    pub app_version: Option<String>,
    pub app_locale: String,
    pub oauth_token: Option<String>,
    pub datadome_cookie: Option<String>,
    pub x_datadome_clientid: Option<String>,
    pub user_agent: String,
    pub send_datadome_header: bool,
}

impl ScApiClient {
    pub fn new(session: Option<&StoredSession>, send_datadome_header: bool) -> Result<Self> {
        let user_agent = session
            .and_then(|s| s.meta.user_agent.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());

        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(&user_agent)
            .build()
            .context("failed to build reqwest native-tls client")?;

        Ok(Self {
            http,
            client_id: session.and_then(StoredSession::effective_client_id),
            app_version: session.and_then(|s| s.meta.app_version.clone()),
            app_locale: session
                .map(|s| s.meta.app_locale.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "en".to_string()),
            oauth_token: session.and_then(|s| s.oauth_token.clone()),
            datadome_cookie: session.and_then(|s| s.datadome_cookie.clone()),
            x_datadome_clientid: session.and_then(|s| s.meta.x_datadome_clientid.clone()),
            user_agent,
            send_datadome_header,
        })
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    #[allow(dead_code)]
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    pub async fn ensure_client_id(&mut self) -> Result<String> {
        if let Some(cid) = self.client_id.clone() {
            return Ok(cid);
        }
        let discovered = self.discover_client_id_from_bundles(&HashSet::new()).await?;
        self.client_id = Some(discovered.client_id.clone());
        if self.app_version.is_none() {
            self.app_version = discovered.app_version.clone();
        }
        Ok(discovered.client_id)
    }

    /// Port of `discoverSoundCloudClientIdFromBundle` from SC Trueshuffle.js.
    pub async fn discover_client_id_from_bundles(
        &self,
        excluded: &HashSet<String>,
    ) -> Result<DiscoveredClientMeta> {
        let discover_url = "https://soundcloud.com/discover";
        let html_res = self
            .http
            .get(discover_url)
            .header(ACCEPT, "text/html,application/xhtml+xml")
            .header(USER_AGENT, &self.user_agent)
            .send()
            .await
            .context("failed to fetch https://soundcloud.com/discover")?;
        let status = html_res.status();
        let html = html_res.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("https://soundcloud.com/discover returned HTTP {status} (len={})", html.len());
        }

        let app_version = extract_sc_version_from_html(&html);
        let script_re = Regex::new(
            r#"(?i)<script\b[^>]*\bsrc=["'](https?://(?:[a-z0-9-]+\.)?sndcdn\.com/[^"'\s>]+\.js(?:\?[^"'\s>]*)?)["']"#,
        )?;
        let high_signal_re = Regex::new(
            r"(?i)(?:^|[\/._-])(?:config|env|app|main|index|client|bootstrap|vendor|runtime)(?:[\/._-]|$)",
        )?;

        let mut seen = HashSet::new();
        let mut all_urls = Vec::new();
        for cap in script_re.captures_iter(&html) {
            if let Some(m) = cap.get(1) {
                let u = m.as_str().to_string();
                if seen.insert(u.clone()) {
                    all_urls.push(u);
                }
            }
        }

        if all_urls.is_empty() {
            bail!("No sndcdn.com JavaScript bundle URLs found in soundcloud.com/discover HTML");
        }

        let mut prioritized = Vec::new();
        for u in all_urls.iter().rev() {
            if high_signal_re.is_match(u) {
                prioritized.push(u.clone());
            }
        }
        for u in all_urls.iter().rev() {
            if !high_signal_re.is_match(u) {
                prioritized.push(u.clone());
            }
        }
        prioritized.truncate(24);

        let bundle_patterns = [
            Regex::new(r#"(?:client_id|clientId)["']?\s*[:=]\s*["']([A-Za-z0-9_-]{20,64})["']"#)?,
            Regex::new(r#"(?i)["']x-client-id["']\s*[,:]\s*["']([A-Za-z0-9_-]{20,64})["']"#)?,
            Regex::new(r#"[?&]client_id=([A-Za-z0-9_-]{20,64})(?:[&"'`\s]|$)"#)?,
        ];

        let mut scanned = 0usize;
        for src in &prioritized {
            scanned += 1;
            let Ok(resp) = self
                .http
                .get(src)
                .header(ACCEPT, "*/*")
                .header(USER_AGENT, &self.user_agent)
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(text) = resp.text().await else {
                continue;
            };
            for pattern in &bundle_patterns {
                for cap in pattern.captures_iter(&text) {
                    if let Some(m) = cap.get(1) {
                        let cid = m.as_str();
                        if !excluded.contains(cid) {
                            return Ok(DiscoveredClientMeta {
                                client_id: cid.to_string(),
                                app_version,
                                bundle_url: src.clone(),
                                bundles_scanned: scanned,
                            });
                        }
                    }
                }
            }
        }

        bail!("Scanned {scanned} sndcdn.com bundles but found no usable client_id")
    }

    fn build_api_headers(&self, include_auth: bool) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(ORIGIN, HeaderValue::from_static("https://soundcloud.com"));
        headers.insert(REFERER, HeaderValue::from_static("https://soundcloud.com/"));
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&self.user_agent).context("invalid User-Agent header")?,
        );

        if include_auth
            && let Some(token) = self.oauth_token.as_deref()
            && !token.trim().is_empty()
        {
            let auth_val = format!("OAuth {}", token.trim());
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&auth_val).context("invalid Authorization header")?,
            );
        }

        if self.send_datadome_header {
            if let Some(dd_cid) = self.x_datadome_clientid.as_deref()
                && !dd_cid.trim().is_empty()
                && let Ok(val) = HeaderValue::from_str(dd_cid.trim())
            {
                headers.insert("x-datadome-clientid", val);
            }
            if let Some(dd_cookie) = self.datadome_cookie.as_deref()
                && !dd_cookie.trim().is_empty()
            {
                let pair = format!("datadome={}", dd_cookie.trim());
                if let Ok(val) = HeaderValue::from_str(&pair) {
                    headers.insert(COOKIE, val);
                }
            }
        }

        Ok(headers)
    }

    pub async fn api_request(
        &mut self,
        method: Method,
        path_or_url: &str,
        extra_query: &[(&str, String)],
        include_auth: bool,
        include_app_meta: bool,
    ) -> Result<ApiResponseInfo> {
        let cid = self.ensure_client_id().await?;
        let mut url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            Url::parse(path_or_url)?
        } else {
            let trimmed = path_or_url.trim_start_matches('/');
            Url::parse(&format!("https://{API_V2_HOST}/{trimmed}"))?
        };
        if url.scheme() != "https" || url.host_str() != Some(API_V2_HOST) {
            bail!("Refusing to send API credentials to untrusted URL: {}", url.as_str());
        }

        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("client_id", &cid);
            if include_app_meta {
                if let Some(av) = self.app_version.as_deref()
                    && !av.is_empty()
                {
                    pairs.append_pair("app_version", av);
                }
                pairs.append_pair("app_locale", &self.app_locale);
            }
            for (k, v) in extra_query {
                pairs.append_pair(k, v);
            }
        }

        let headers = self.build_api_headers(include_auth)?;
        let resp = self
            .http
            .request(method, url)
            .headers(headers)
            .send()
            .await
            .context("api-v2 request failed")?;
        classify_response(resp).await
    }

    pub async fn get_me(&mut self) -> Result<(ApiResponseInfo, Option<serde_json::Value>)> {
        let info = self.api_request(Method::GET, "/me", &[], true, true).await?;
        let json = serde_json::from_str(&info.body_text).ok();
        Ok((info, json))
    }

    pub async fn get_track_likes(
        &mut self,
        user_id: u64,
        limit: usize,
    ) -> Result<(ApiResponseInfo, Vec<Track>)> {
        let info = self
            .api_request(
                Method::GET,
                &format!("/users/{user_id}/track_likes"),
                &[
                    ("limit", limit.to_string()),
                    ("linked_partitioning", "1".to_string()),
                ],
                true,
                true,
            )
            .await?;
        let mut tracks = Vec::new();
        if info.status.is_success()
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&info.body_text)
            && let Some(items) = val.get("collection").and_then(|v| v.as_array())
        {
            for item in items {
                if let Some(track_val) = item.get("track")
                    && let Ok(track) = serde_json::from_value::<Track>(track_val.clone())
                {
                    tracks.push(track);
                }
            }
        }
        Ok((info, tracks))
    }

    pub async fn get_track_like_ids(&mut self, user_id: u64) -> Result<(ApiResponseInfo, HashSet<u64>)> {
        let info = self
            .api_request(
                Method::GET,
                &format!("/users/{user_id}/track_likes/ids"),
                &[("limit", "200".to_string())],
                true,
                true,
            )
            .await?;
        let mut ids = HashSet::new();
        if info.status.is_success()
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&info.body_text)
            && let Some(arr) = val.get("collection").and_then(|v| v.as_array())
        {
            for v in arr {
                if let Some(id) = v.as_u64() {
                    ids.insert(id);
                }
            }
        }
        Ok((info, ids))
    }

    pub async fn get_playlists(&mut self, user_id: u64, limit: usize) -> Result<ApiResponseInfo> {
        self.api_request(
            Method::GET,
            &format!("/users/{user_id}/playlists_without_albums"),
            &[
                ("limit", limit.to_string()),
                ("linked_partitioning", "1".to_string()),
            ],
            true,
            true,
        )
        .await
    }

    pub async fn get_playlist_full(
        &mut self,
        playlist_id: u64,
        secret_token: Option<&str>,
    ) -> Result<ApiResponseInfo> {
        let mut query = vec![("representation", "full".to_string())];
        if let Some(tok) = secret_token.filter(|s| !s.trim().is_empty()) {
            query.push(("secret_token", tok.trim().to_string()));
        }
        self.api_request(
            Method::GET,
            &format!("/playlists/{playlist_id}"),
            &query,
            true,
            true,
        )
        .await
    }

    pub async fn get_stream(&mut self, limit: usize) -> Result<ApiResponseInfo> {
        self.api_request(
            Method::GET,
            "/stream",
            &[
                ("limit", limit.to_string()),
                ("linked_partitioning", "1".to_string()),
            ],
            true,
            true,
        )
        .await
    }

    pub async fn put_like(&mut self, user_id: u64, track_id: u64) -> Result<ApiResponseInfo> {
        self.api_request(
            Method::PUT,
            &format!("/users/{user_id}/track_likes/{track_id}"),
            &[],
            true,
            true,
        )
        .await
    }

    pub async fn delete_like(&mut self, user_id: u64, track_id: u64) -> Result<ApiResponseInfo> {
        self.api_request(
            Method::DELETE,
            &format!("/users/{user_id}/track_likes/{track_id}"),
            &[],
            true,
            true,
        )
        .await
    }

    pub async fn resolve_track(&mut self, url_or_id: &str) -> Result<Track> {
        let include_auth = self.oauth_token.is_some();
        let trimmed = url_or_id.trim();
        let info = if trimmed.chars().all(|c| c.is_ascii_digit()) && !trimmed.is_empty() {
            self.api_request(
                Method::GET,
                &format!("/tracks/{trimmed}"),
                &[],
                include_auth,
                false,
            )
            .await?
        } else {
            self.api_request(
                Method::GET,
                "/resolve",
                &[("url", trimmed.to_string())],
                include_auth,
                false,
            )
            .await?
        };

        if info.datadome_challenge {
            bail!(
                "DataDome challenge required (HTTP 403, x-dd-b={:?}, url={:?})",
                info.x_dd_b,
                info.challenge_url
            );
        }
        if !info.status.is_success() {
            bail!(
                "Failed to resolve track '{trimmed}': HTTP {} body={}",
                info.status,
                truncate_str(&info.body_text, 240)
            );
        }

        let track: Track = serde_json::from_str(&info.body_text)
            .with_context(|| format!("failed to parse track JSON for '{trimmed}'"))?;
        Ok(track)
    }

    pub async fn get_related_tracks(&mut self, seed_id: u64, limit: usize) -> Result<Vec<Track>> {
        let info = self
            .api_request(
                Method::GET,
                &format!("/tracks/{seed_id}/related"),
                &[("limit", limit.to_string())],
                self.oauth_token.is_some(),
                false,
            )
            .await?;
        if !info.status.is_success() {
            bail!("Failed to fetch related tracks for {seed_id}: HTTP {}", info.status);
        }
        let val: serde_json::Value = serde_json::from_str(&info.body_text)?;
        let mut tracks = Vec::new();
        if let Some(arr) = val.get("collection").and_then(|v| v.as_array()) {
            for item in arr {
                if let Ok(track) = serde_json::from_value::<Track>(item.clone()) {
                    tracks.push(track);
                }
            }
        }
        Ok(tracks)
    }

    pub async fn resolve_streams(
        &mut self,
        track: &Track,
        pref: StreamPreference,
    ) -> Result<Vec<ResolvedStream>> {
        let cid = self.ensure_client_id().await?;
        let mut resolved = Vec::new();

        // Direct HLS URLs if present on track payload.
        for direct in [track.hls_aac_160_url.as_deref(), track.hls_aac_96_url.as_deref()]
            .into_iter()
            .flatten()
        {
            if is_https_url(direct) {
                resolved.push(ResolvedStream {
                    url: direct.to_string(),
                    encryption: StreamEncryption::HlsPlain,
                    protocol: "hls".to_string(),
                    mime_type: "audio/mp4".to_string(),
                    preset: "direct_aac".to_string(),
                    expires_at_ms: parse_signed_stream_expiry_ms(direct),
                    priority: 0,
                });
            }
        }

        let transcodings = track
            .media
            .as_ref()
            .map(|m| m.transcodings.as_slice())
            .unwrap_or(&[]);

        let mut candidates: Vec<(&Transcoding, StreamEncryption, u8)> = Vec::new();
        for t in transcodings {
            if t.url.is_empty() {
                continue;
            }
            let protocol = t
                .format
                .as_ref()
                .map(|f| f.protocol.as_str())
                .unwrap_or("");
            let mime = t
                .format
                .as_ref()
                .map(|f| f.mime_type.as_str())
                .unwrap_or("");
            let enc = classify_transcoding(protocol, &t.url);
            if matches!(enc, StreamEncryption::WidevineDrm | StreamEncryption::UnsupportedDrm) {
                continue;
            }
            let priority = codec_priority(mime, &t.preset, &t.quality, &t.url);
            if !preference_matches(pref, enc, mime, &t.preset, &t.url) {
                continue;
            }
            candidates.push((t, enc, priority));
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
            let snipped_rank = if t.snipped { 1 } else { 0 };
            (snipped_rank, enc_rank, *prio)
        });

        for (t, enc, prio) in candidates {
            let Ok(mut endpoint) = Url::parse(&t.url) else {
                continue;
            };
            {
                let mut pairs = endpoint.query_pairs_mut();
                pairs.append_pair("client_id", &cid);
                if !track.track_authorization.is_empty() {
                    pairs.append_pair("track_authorization", &track.track_authorization);
                }
            }
            let headers = self.build_api_headers(self.oauth_token.is_some())?;
            let Ok(resp) = self.http.get(endpoint).headers(headers).send().await else {
                continue;
            };
            let info = classify_response(resp).await?;
            if info.datadome_challenge {
                bail!("DataDome challenge while resolving stream URL (HTTP 403)");
            }
            if !info.status.is_success() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&info.body_text) else {
                continue;
            };
            if let Some(stream_url) = val.get("url").and_then(|v| v.as_str())
                && is_https_url(stream_url)
                && !resolved.iter().any(|r| r.url == stream_url)
            {
                let protocol = t
                    .format
                    .as_ref()
                    .map(|f| f.protocol.clone())
                    .unwrap_or_default();
                let mime_type = t
                    .format
                    .as_ref()
                    .map(|f| f.mime_type.clone())
                    .unwrap_or_default();
                resolved.push(ResolvedStream {
                    url: stream_url.to_string(),
                    encryption: enc,
                    protocol,
                    mime_type,
                    preset: t.preset.clone(),
                    expires_at_ms: parse_signed_stream_expiry_ms(stream_url),
                    priority: prio,
                });
            }
        }

        Ok(resolved)
    }
}

pub fn extract_sc_version_from_html(html: &str) -> Option<String> {
    let re = Regex::new(r#"__sc_version\s*=\s*["']([A-Za-z0-9._-]{1,32})["']"#).ok()?;
    re.captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn is_datadome_challenge(status: u16, x_dd_b: Option<&str>, body_json_url: Option<&str>) -> bool {
    if status != 403 {
        return false;
    }
    if x_dd_b.is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    if let Some(u) = body_json_url {
        let lower = u.to_ascii_lowercase();
        if lower.contains("captcha-delivery") || lower.contains("datadome") {
            return true;
        }
    }
    false
}

async fn classify_response(resp: Response) -> Result<ApiResponseInfo> {
    let status = resp.status();
    let x_dd_b = resp
        .headers()
        .get("x-dd-b")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body_text = resp.text().await.unwrap_or_default();
    let challenge_url = serde_json::from_str::<serde_json::Value>(&body_text)
        .ok()
        .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(str::to_string));
    let datadome_challenge =
        is_datadome_challenge(status.as_u16(), x_dd_b.as_deref(), challenge_url.as_deref());
    Ok(ApiResponseInfo {
        status,
        datadome_challenge,
        x_dd_b,
        challenge_url,
        body_text,
    })
}

pub fn classify_transcoding(protocol: &str, url: &str) -> StreamEncryption {
    let proto = protocol.trim().to_ascii_lowercase();
    let desc = format!("{proto} {}", url.to_ascii_lowercase());
    if desc.contains("cbc-encrypted") || desc.contains("fairplay") {
        return StreamEncryption::UnsupportedDrm;
    }
    if proto == "ctr-encrypted-hls" || (proto.is_empty() && desc.contains("ctr-encrypted-hls")) {
        return StreamEncryption::WidevineDrm;
    }
    // SoundCloud's legacy encrypted-hls uses standard HLS AES-128-CBC (not EME/DRM).
    if proto == "encrypted-hls" {
        return StreamEncryption::HlsAes128;
    }
    if desc.contains("encrypted")
        || desc.contains("widevine")
        || desc.contains("playready")
        || desc.contains("cenc")
        || desc.contains("cbcs")
    {
        return StreamEncryption::UnsupportedDrm;
    }
    if proto == "progressive" {
        return StreamEncryption::Progressive;
    }
    if proto == "hls" || proto.is_empty() {
        return StreamEncryption::HlsPlain;
    }
    StreamEncryption::UnsupportedDrm
}

/// Priority ranking ported from SC Trueshuffle.js:
/// aac_160 (0) > aac_96 (1) > other aac/mp4 (2) > mp3 (3) > other (4) > ogg/opus/vorbis (5).
pub fn codec_priority(mime_type: &str, preset: &str, quality: &str, url: &str) -> u8 {
    let hint = format!("{mime_type} {preset} {quality} {url}").to_ascii_lowercase();
    if hint.contains("aac_160") || hint.contains("aac-160") || hint.contains("160k") {
        0
    } else if hint.contains("aac_96") || hint.contains("aac-96") || hint.contains("96k") {
        1
    } else if hint.contains("audio/mp4") || hint.contains("mp4a") || hint.contains("aac") {
        2
    } else if hint.contains("audio/mpegurl") || hint.contains("abr_sq") {
        4
    } else if hint.contains("audio/mpeg") || hint.contains("mp3") {
        3
    } else if hint.contains("ogg") || hint.contains("opus") || hint.contains("vorbis") {
        5
    } else {
        4
    }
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
                && (hint.contains("mp3") || hint.contains("audio/mpeg"))
        }
        StreamPreference::EncryptedHls => enc == StreamEncryption::HlsAes128,
    }
}

/// Port of `parseSignedStreamExpiryMs` from SC Trueshuffle.js.
pub fn parse_signed_stream_expiry_ms(stream_url: &str) -> Option<i64> {
    let parsed = Url::parse(stream_url).ok()?;
    let to_valid_ms = |raw: &str| -> Option<i64> {
        let num = raw.parse::<f64>().ok()?;
        if !num.is_finite() || num <= 0.0 {
            return None;
        }
        if (1_500_000_000.0..=9_999_999_999.0).contains(&num) {
            Some((num * 1000.0).round() as i64)
        } else if (1_500_000_000_000.0..=9_999_999_999_999.0).contains(&num) {
            Some(num.round() as i64)
        } else {
            None
        }
    };

    let mut amz_date: Option<String> = None;
    let mut amz_expires: Option<String> = None;
    let mut cf_policy: Option<String> = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "Expires" | "expires" | "exp" | "e" => {
                if let Some(ms) = to_valid_ms(&v) {
                    return Some(ms);
                }
            }
            "X-Amz-Date" | "x-amz-date" => amz_date = Some(v.into_owned()),
            "X-Amz-Expires" | "x-amz-expires" => amz_expires = Some(v.into_owned()),
            "Policy" | "policy" => cf_policy = Some(v.into_owned()),
            _ => {}
        }
    }

    if let (Some(date), Some(exp)) = (amz_date, amz_expires)
        && let Ok(ttl_sec) = exp.parse::<i64>()
        && (1..=604_800).contains(&ttl_sec)
        && let Some(base_ms) = parse_iso8601_compact_utc_ms(&date)
    {
        return Some(base_ms + ttl_sec * 1000);
    }

    if let Some(policy) = cf_policy
        && policy.len() <= 4096
    {
        // CloudFront replaces +, =, / with -, _, ~
        let std_b64 = policy
            .replace('-', "+")
            .replace('_', "=")
            .replace('~', "/");
        let decoded = STANDARD
            .decode(&std_b64)
            .or_else(|_| STANDARD_NO_PAD.decode(&std_b64))
            .or_else(|_| URL_SAFE.decode(&policy))
            .or_else(|_| URL_SAFE_NO_PAD.decode(&policy))
            .ok()?;
        let text = String::from_utf8(decoded).ok()?;
        let re = Regex::new(r#""AWS:EpochTime"\s*:\s*(\d{10,13})"#).ok()?;
        if let Some(cap) = re.captures(&text)
            && let Some(m) = cap.get(1)
        {
            return to_valid_ms(m.as_str());
        }
    }

    None
}

fn parse_iso8601_compact_utc_ms(s: &str) -> Option<i64> {
    // Format: YYYYMMDDTHHMMSSZ
    let b = s.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[4..6].parse().ok()?;
    let day: u32 = s[6..8].parse().ok()?;
    let hour: i64 = s[9..11].parse().ok()?;
    let min: i64 = s[11..13].parse().ok()?;
    let sec: i64 = s[13..15].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let total_sec = days * 86_400 + hour * 3600 + min * 60 + sec;
    Some(total_sec * 1000)
}

/// Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn is_https_url(s: &str) -> bool {
    Url::parse(s).is_ok_and(|u| u.scheme() == "https" || u.scheme() == "http")
}

pub fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{out}...")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_signed_stream_expiry_formats() {
        assert_eq!(
            parse_signed_stream_expiry_ms("https://cf.sndcdn.com/a.m3u8?Expires=1767225600"),
            Some(1_767_225_600_000)
        );
        // 2026-12-28T09:00:00Z + 3600s = 2026-12-28T10:00:00Z
        let amz_ms = parse_signed_stream_expiry_ms(
            "https://s3.amazonaws.com/x.m3u8?X-Amz-Date=20261228T090000Z&X-Amz-Expires=3600",
        )
        .unwrap();
        let expected_base = days_from_civil(2026, 12, 28) * 86_400_000 + 9 * 3_600_000;
        assert_eq!(amz_ms, expected_base + 3_600_000);

        let policy = r#"{"Statement":[{"Condition":{"DateLessThan":{"AWS:EpochTime":1770000000}}}]}"#;
        let encoded = STANDARD
            .encode(policy)
            .replace('+', "-")
            .replace('=', "_")
            .replace('/', "~");
        let cf_url = format!("https://cf-hls-media.sndcdn.com/playlist.m3u8?Policy={encoded}");
        assert_eq!(parse_signed_stream_expiry_ms(&cf_url), Some(1_770_000_000_000));
    }

    #[test]
    fn detects_datadome_challenges_strictly() {
        assert!(is_datadome_challenge(403, Some("123456"), None));
        assert!(is_datadome_challenge(
            403,
            None,
            Some("https://geo.captcha-delivery.com/captcha/?t=fe")
        ));
        assert!(is_datadome_challenge(403, None, Some("https://datadome.co/x")));
        assert!(!is_datadome_challenge(403, None, Some("https://soundcloud.com/foo")));
        assert!(!is_datadome_challenge(403, None, None));
        assert!(!is_datadome_challenge(401, Some("123456"), None));
    }

    #[test]
    fn classifies_transcodings_and_codec_priority() {
        assert_eq!(classify_transcoding("progressive", "https://api-v2.soundcloud.com/x"), StreamEncryption::Progressive);
        assert_eq!(classify_transcoding("hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::HlsPlain);
        assert_eq!(classify_transcoding("encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::HlsAes128);
        assert_eq!(classify_transcoding("ctr-encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::WidevineDrm);
        assert_eq!(classify_transcoding("cbc-encrypted-hls", "https://api-v2.soundcloud.com/x"), StreamEncryption::UnsupportedDrm);

        assert!(codec_priority("audio/mp4", "aac_160", "sq", "") < codec_priority("audio/mp4", "aac_96", "sq", ""));
        assert!(codec_priority("audio/mp4", "aac_96", "sq", "") < codec_priority("audio/mpeg", "mp3_1_0", "sq", ""));
        assert!(codec_priority("audio/mpeg", "mp3_1_0", "sq", "") < codec_priority("audio/ogg; codecs=\"opus\"", "opus_0_0", "sq", ""));
    }
}
