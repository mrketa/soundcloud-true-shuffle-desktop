pub mod client_id;
pub mod endpoints;
pub mod stream_cache;

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use reqwest::{Client, Method, Response};
use sc_auth::{AuthError, AuthSession, CredentialStore, refresh::refresh_oauth_token};
use thiserror::Error;
use url::Url;

pub use client_id::{
    ClientIdPool, DiscoveredClientId, discover_client_id_from_bundles,
    discover_client_ids_from_bundles,
};
pub use stream_cache::SignedStreamCache;

pub const API_V2_HOST: &str = "api-v2.soundcloud.com";
#[cfg(target_os = "macos")]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15";
#[cfg(target_os = "linux")]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
#[cfg(windows)]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_REQUEST_STEPS: usize = 10;
const MAX_BUNDLE_CANDIDATES: usize = 5;
const TRANSIENT_BACKOFF_MS: [u64; 2] = [300, 1000];

static OAUTH_REFRESH_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn oauth_refresh_lock() -> &'static tokio::sync::Mutex<()> {
    OAUTH_REFRESH_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Default)]
struct RotationState {
    original_cid: Option<String>,
    original_app_version: Option<String>,
    newly_rejected: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthRecoveryMode {
    None,
    OAuthOnly,
    Full,
}

/// Strips query strings, fragments, and userinfo from a URL before including it in errors so
/// `client_id`, `track_authorization`, `secret_token`, or signed params never leak.
pub fn redact_url_for_error(raw: &str) -> String {
    if let Ok(url) = Url::parse(raw) {
        if let Some(host) = url.host_str() {
            return format!("{}://{}{}", url.scheme(), host, url.path());
        }
        return url.path().to_string();
    }
    raw.split(['?', '#']).next().unwrap_or(raw).to_string()
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct TestEndpoints {
    pub api_base: String,
    pub refresh_url: String,
    pub discover_url: String,
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("DataDome verification challenge required (HTTP {status}, x-dd-b={x_dd_b:?})")]
    ChallengeRequired {
        status: u16,
        x_dd_b: Option<String>,
        challenge_url: Option<String>,
    },
    #[error("authentication failed or expired (HTTP 401)")]
    Unauthorized,
    #[error("resource not found (HTTP 404): {0}")]
    NotFound(String),
    #[error("invalid SoundCloud URL: {0}")]
    InvalidUrl(String),
    #[error("could not obtain a valid SoundCloud client_id")]
    ClientIdMissing,
    #[error("HTTP {status}: {body_snippet}")]
    Http { status: u16, body_snippet: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("auth error: {0}")]
    Auth(#[from] AuthError),
}

#[derive(Debug, Clone)]
pub struct ApiRawResponse {
    pub status: u16,
    pub x_dd_b: Option<String>,
    pub challenge_url: Option<String>,
    pub datadome_challenge: bool,
    pub body_text: String,
}

pub fn is_datadome_challenge(
    status: u16,
    x_dd_b: Option<&str>,
    body_json_url: Option<&str>,
) -> bool {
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

pub fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{out}...")
    } else {
        out
    }
}

pub struct ScClient<S: CredentialStore> {
    http: Client,
    store: S,
    session: AuthSession,
    client_ids: ClientIdPool,
    stream_cache: SignedStreamCache,
    user_agent: String,
    #[cfg(test)]
    test_endpoints: Option<TestEndpoints>,
}

impl<S: CredentialStore> ScClient<S> {
    pub fn new(store: S) -> Result<Self, ApiError> {
        let session = store.load().unwrap_or_default();
        let user_agent = session
            .meta
            .user_agent
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(&user_agent)
            .build()
            .map_err(|e| ApiError::Network(e.to_string()))?;

        let client_ids = ClientIdPool::new(
            session.effective_client_id(),
            session.meta.app_version.clone(),
        );
        Ok(Self {
            http,
            store,
            session,
            client_ids,
            stream_cache: SignedStreamCache::default(),
            user_agent,
            #[cfg(test)]
            test_endpoints: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_endpoints(mut self, endpoints: TestEndpoints) -> Self {
        self.test_endpoints = Some(endpoints);
        self
    }

    pub fn invalidate_stream_cache(&mut self, track_id: u64) {
        self.stream_cache.invalidate_track(track_id);
    }

    fn persist_session(&self) {
        if let Err(err) = self.store.save(&self.session) {
            eprintln!("sc-api: failed to persist session: {err}");
        }
    }

    fn persist_client_id_and_version(&mut self, cid: &str) {
        let av_opt = self.client_ids.app_version().map(str::to_string);
        let mut dirty = false;
        if self.session.meta.client_id.as_deref() != Some(cid) {
            self.session.meta.client_id = Some(cid.to_string());
            dirty = true;
        }
        if let Some(ref av) = av_opt
            && self.session.meta.app_version.as_deref() != Some(av.as_str())
        {
            self.session.meta.app_version = Some(av.clone());
            dirty = true;
        }
        if !dirty {
            return;
        }
        match self.store.load() {
            Ok(mut latest) => {
                let mut latest_dirty = false;
                if latest.meta.client_id.as_deref() != Some(cid) {
                    latest.meta.client_id = Some(cid.to_string());
                    latest_dirty = true;
                }
                if let Some(ref av) = av_opt
                    && latest.meta.app_version.as_deref() != Some(av.as_str())
                {
                    latest.meta.app_version = Some(av.clone());
                    latest_dirty = true;
                }
                if latest_dirty && let Err(err) = self.store.save(&latest) {
                    eprintln!("sc-api: failed to persist session: {err}");
                }
            }
            Err(err) => {
                eprintln!("sc-api: failed to reload session before persisting client_id: {err}");
            }
        }
    }

    async fn discover_candidates(&self) -> Result<Vec<DiscoveredClientId>, ApiError> {
        #[cfg(test)]
        if let Some(ref ep) = self.test_endpoints {
            return client_id::discover_client_ids_from_test_url(
                &self.http,
                &ep.discover_url,
                &self.user_agent,
                self.client_ids.rejected(),
                MAX_BUNDLE_CANDIDATES,
            )
            .await;
        }
        discover_client_ids_from_bundles(
            &self.http,
            &self.user_agent,
            self.client_ids.rejected(),
            MAX_BUNDLE_CANDIDATES,
        )
        .await
    }

    async fn refresh_token(&self) -> Result<sc_auth::refresh::RefreshOutcome, AuthError> {
        #[cfg(test)]
        if let Some(ref ep) = self.test_endpoints {
            return sc_auth::refresh::refresh_oauth_token_at(
                &self.http,
                &ep.refresh_url,
                &self.session,
                &self.user_agent,
            )
            .await;
        }
        refresh_oauth_token(&self.http, &self.session, &self.user_agent).await
    }

    fn build_request_url(
        &self,
        path_or_url: &str,
        cid: &str,
        extra_query: &[(&str, String)],
    ) -> Result<Url, ApiError> {
        #[cfg(test)]
        if let Some(ref ep) = self.test_endpoints {
            return build_test_url(
                &ep.api_base,
                path_or_url,
                cid,
                self.client_ids.app_version(),
                &self.session.meta.app_locale,
                extra_query,
            );
        }
        build_api_v2_url(
            path_or_url,
            cid,
            self.client_ids.app_version(),
            &self.session.meta.app_locale,
            extra_query,
        )
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    pub fn session(&self) -> &AuthSession {
        &self.session
    }

    pub fn client_id(&self) -> Option<&str> {
        self.client_ids.active()
    }

    pub fn app_version(&self) -> Option<&str> {
        self.client_ids.app_version()
    }

    pub fn stream_cache_mut(&mut self) -> &mut SignedStreamCache {
        &mut self.stream_cache
    }

    pub fn reload_session(&mut self) -> Result<(), ApiError> {
        let session = self.store.load()?;
        let new_user_agent = session
            .meta
            .user_agent
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
        if new_user_agent != self.user_agent {
            let new_http = Client::builder()
                .timeout(Duration::from_secs(20))
                .connect_timeout(Duration::from_secs(10))
                .user_agent(&new_user_agent)
                .build()
                .map_err(|e| ApiError::Network(e.to_string()))?;
            self.http = new_http;
            self.user_agent = new_user_agent;
        }
        self.session = session;
        self.client_ids = ClientIdPool::new(
            self.session.effective_client_id(),
            self.session.meta.app_version.clone(),
        );
        self.stream_cache.clear();
        Ok(())
    }

    pub async fn ensure_client_id(&mut self) -> Result<String, ApiError> {
        if let Some(cid) = self.client_ids.active() {
            return Ok(cid.to_string());
        }
        if let Some((next_cid, next_av)) = self.client_ids.pop_next_candidate() {
            self.client_ids.set_active(next_cid.clone(), next_av);
            return Ok(next_cid);
        }
        let candidates = self.discover_candidates().await?;
        self.client_ids.enqueue_candidates(candidates);
        let Some((cid, av)) = self.client_ids.pop_next_candidate() else {
            return Err(ApiError::ClientIdMissing);
        };
        self.client_ids.set_active(cid.clone(), av);
        Ok(cid)
    }

    fn build_headers(&self, include_auth: bool) -> Result<HeaderMap, ApiError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(ORIGIN, HeaderValue::from_static("https://soundcloud.com"));
        headers.insert(REFERER, HeaderValue::from_static("https://soundcloud.com/"));
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&self.user_agent)
                .map_err(|e| ApiError::InvalidUrl(e.to_string()))?,
        );
        if include_auth
            && let Some(tok) = self
                .session
                .oauth_token
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        {
            let val = format!("OAuth {}", tok.trim());
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&val).map_err(|e| ApiError::InvalidUrl(e.to_string()))?,
            );
            if let Some(dd_cid) = self
                .session
                .meta
                .x_datadome_clientid
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                && let Ok(hv) = HeaderValue::from_str(dd_cid.trim())
            {
                headers.insert("x-datadome-clientid", hv);
            }
        }
        Ok(headers)
    }

    pub async fn request_json(
        &mut self,
        method: Method,
        path_or_url: &str,
        extra_query: &[(&str, String)],
        include_auth: bool,
        global_auth_recovery: bool,
    ) -> Result<ApiRawResponse, ApiError> {
        let recovery = if global_auth_recovery {
            AuthRecoveryMode::Full
        } else {
            AuthRecoveryMode::None
        };
        self.request_json_with_recovery(method, path_or_url, extra_query, include_auth, recovery)
            .await
    }

    pub async fn request_json_with_recovery(
        &mut self,
        method: Method,
        path_or_url: &str,
        extra_query: &[(&str, String)],
        include_auth: bool,
        recovery: AuthRecoveryMode,
    ) -> Result<ApiRawResponse, ApiError> {
        let mut rotation = RotationState::default();
        let result = self
            .request_json_with_recovery_inner(
                method,
                path_or_url,
                extra_query,
                include_auth,
                recovery,
                &mut rotation,
            )
            .await;
        if result.is_err()
            && let Some(orig) = rotation.original_cid
        {
            self.client_ids.restore_after_exhaustion(
                orig,
                rotation.original_app_version,
                &rotation.newly_rejected,
            );
        }
        result
    }

    async fn request_json_with_recovery_inner(
        &mut self,
        method: Method,
        path_or_url: &str,
        extra_query: &[(&str, String)],
        include_auth: bool,
        recovery: AuthRecoveryMode,
        rotation: &mut RotationState,
    ) -> Result<ApiRawResponse, ApiError> {
        let mut oauth_refreshed = false;
        let mut jwt_fallback_tried = false;
        let mut bundle_discovery_tried = false;
        let mut transient_retries = 0usize;

        for _attempt in 0..MAX_REQUEST_STEPS {
            let cid = self.ensure_client_id().await?;
            let url = self.build_request_url(path_or_url, &cid, extra_query)?;
            let headers = self.build_headers(include_auth)?;
            let resp = match self
                .http
                .request(method.clone(), url)
                .headers(headers)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    if method == Method::GET && transient_retries < TRANSIENT_BACKOFF_MS.len() {
                        tokio::time::sleep(Duration::from_millis(
                            TRANSIENT_BACKOFF_MS[transient_retries],
                        ))
                        .await;
                        transient_retries += 1;
                        continue;
                    }
                    return Err(ApiError::Network(e.without_url().to_string()));
                }
            };
            let raw = match classify_response(resp).await {
                Ok(r) => r,
                Err(ApiError::Network(msg)) => {
                    if method == Method::GET && transient_retries < TRANSIENT_BACKOFF_MS.len() {
                        tokio::time::sleep(Duration::from_millis(
                            TRANSIENT_BACKOFF_MS[transient_retries],
                        ))
                        .await;
                        transient_retries += 1;
                        continue;
                    }
                    return Err(ApiError::Network(msg));
                }
                Err(err) => return Err(err),
            };

            if raw.datadome_challenge {
                // NEVER blind-retry DataDome challenges.
                return Err(ApiError::ChallengeRequired {
                    status: raw.status,
                    x_dd_b: raw.x_dd_b,
                    challenge_url: raw.challenge_url,
                });
            }

            if (200..300).contains(&raw.status) {
                self.persist_client_id_and_version(&cid);
                return Ok(raw);
            }
            if raw.status == 404 {
                return Err(ApiError::NotFound(redact_url_for_error(path_or_url)));
            }
            if method == Method::GET
                && (raw.status == 429 || (500..=504).contains(&raw.status))
                && transient_retries < TRANSIENT_BACKOFF_MS.len()
            {
                tokio::time::sleep(Duration::from_millis(
                    TRANSIENT_BACKOFF_MS[transient_retries],
                ))
                .await;
                transient_retries += 1;
                continue;
            }
            if raw.status == 401 && recovery != AuthRecoveryMode::None {
                // Refresh OAuth FIRST before blacklisting/rotating client_id.
                if include_auth
                    && !oauth_refreshed
                    && (self.session.is_logged_in()
                        || self
                            .session
                            .refresh_cookies
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty()))
                {
                    oauth_refreshed = true;
                    let adopted_newer_token = {
                        let _refresh_guard = oauth_refresh_lock().lock().await;
                        let mut adopted = false;
                        if let Ok(latest) = self.store.load() {
                            if !latest.is_logged_in()
                                && latest
                                    .refresh_cookies
                                    .as_deref()
                                    .is_none_or(|s| s.trim().is_empty())
                            {
                                return Err(ApiError::Unauthorized);
                            }
                            let latest_tok = latest
                                .oauth_token
                                .as_deref()
                                .filter(|t| !t.trim().is_empty());
                            let current_tok = self
                                .session
                                .oauth_token
                                .as_deref()
                                .filter(|t| !t.trim().is_empty());
                            if let Some(lt) = latest_tok
                                && Some(lt) != current_tok
                            {
                                self.session = latest;
                                if let Some(new_cid) = self.session.effective_client_id()
                                    && !self.client_ids.rejected().contains(&new_cid)
                                {
                                    self.client_ids.set_active(
                                        new_cid,
                                        self.session.meta.app_version.clone(),
                                    );
                                }
                                adopted = true;
                            } else {
                                self.session = latest;
                            }
                        }
                        if !adopted {
                            let prev_cid = self.session.meta.client_id.clone();
                            let prev_av = self.session.meta.app_version.clone();
                            match self.refresh_token().await {
                                Ok(outcome) => {
                                    let has_non_empty_token = outcome
                                        .updated_session
                                        .oauth_token
                                        .as_deref()
                                        .is_some_and(|t| !t.trim().is_empty());
                                    if outcome.token_changed && has_non_empty_token {
                                        self.session = outcome.updated_session;
                                        // Reload latest client_id/app_version so a concurrent update isn't overwritten.
                                        if let Ok(latest) = self.store.load() {
                                            if latest.meta.client_id.is_some()
                                                && latest.meta.client_id != prev_cid
                                            {
                                                self.session.meta.client_id = latest.meta.client_id;
                                            }
                                            if latest.meta.app_version.is_some()
                                                && latest.meta.app_version != prev_av
                                            {
                                                self.session.meta.app_version =
                                                    latest.meta.app_version;
                                            }
                                        }
                                        if let Some(new_cid) = self.session.effective_client_id()
                                            && !self.client_ids.rejected().contains(&new_cid)
                                        {
                                            self.client_ids.set_active(
                                                new_cid,
                                                self.session.meta.app_version.clone(),
                                            );
                                        }
                                        self.persist_session();
                                        adopted = true;
                                    } else if outcome.ok {
                                        let cookies_changed =
                                            outcome.updated_session.datadome_cookie
                                                != self.session.datadome_cookie
                                                || outcome.updated_session.refresh_cookies
                                                    != self.session.refresh_cookies;
                                        if cookies_changed {
                                            if let Ok(latest) = self.store.load() {
                                                if latest.meta.client_id.is_some() {
                                                    self.session.meta.client_id =
                                                        latest.meta.client_id;
                                                }
                                                if latest.meta.app_version.is_some() {
                                                    self.session.meta.app_version =
                                                        latest.meta.app_version;
                                                }
                                            }
                                            self.session.datadome_cookie =
                                                outcome.updated_session.datadome_cookie;
                                            self.session.refresh_cookies =
                                                outcome.updated_session.refresh_cookies;
                                            self.persist_session();
                                        }
                                    }
                                }
                                Err(AuthError::ChallengeRequired {
                                    status,
                                    x_dd_b,
                                    challenge_url,
                                }) => {
                                    return Err(ApiError::ChallengeRequired {
                                        status,
                                        x_dd_b,
                                        challenge_url,
                                    });
                                }
                                Err(err) => {
                                    eprintln!("sc-api: oauth refresh failed: {err}");
                                }
                            }
                        }
                        adopted
                    };
                    if adopted_newer_token {
                        continue;
                    }
                }

                if recovery == AuthRecoveryMode::OAuthOnly {
                    return Err(ApiError::Unauthorized);
                }

                if rotation.original_cid.is_none() {
                    rotation.original_cid = Some(cid.clone());
                    rotation.original_app_version =
                        self.client_ids.app_version().map(str::to_string);
                }
                if !self.client_ids.rejected().contains(&cid) {
                    rotation.newly_rejected.push(cid.clone());
                }
                self.client_ids.mark_global_failure(&cid, true);

                if !jwt_fallback_tried {
                    jwt_fallback_tried = true;
                    if let Some(tok) = self.session.oauth_token.clone()
                        && self.client_ids.try_jwt_fallback(&tok).is_some()
                    {
                        continue;
                    }
                }
                if let Some((next_cid, next_av)) = self.client_ids.pop_next_candidate() {
                    self.client_ids.set_active(next_cid, next_av);
                    continue;
                }
                if !bundle_discovery_tried {
                    bundle_discovery_tried = true;
                    if let Ok(candidates) = self.discover_candidates().await {
                        self.client_ids.enqueue_candidates(candidates);
                        if let Some((next_cid, next_av)) = self.client_ids.pop_next_candidate() {
                            self.client_ids.set_active(next_cid, next_av);
                            continue;
                        }
                    }
                }
                return Err(ApiError::Unauthorized);
            }
            if raw.status == 401 {
                return Err(ApiError::Unauthorized);
            }

            return Err(ApiError::Http {
                status: raw.status,
                body_snippet: truncate_str(&raw.body_text, 240),
            });
        }

        Err(ApiError::Unauthorized)
    }
}

pub fn build_api_v2_url(
    path_or_url: &str,
    client_id: &str,
    app_version: Option<&str>,
    app_locale: &str,
    extra_query: &[(&str, String)],
) -> Result<Url, ApiError> {
    let mut url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
        Url::parse(path_or_url).map_err(|e| ApiError::InvalidUrl(e.to_string()))?
    } else {
        let trimmed = path_or_url.trim_start_matches('/');
        Url::parse(&format!("https://{API_V2_HOST}/{trimmed}"))
            .map_err(|e| ApiError::InvalidUrl(e.to_string()))?
    };

    if url.scheme() != "https"
        || url.host_str() != Some(API_V2_HOST)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ApiError::InvalidUrl(format!(
            "refused non-api-v2 URL: {}",
            redact_url_for_error(url.as_str())
        )));
    }

    let kept_pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            if k.eq_ignore_ascii_case("client_id") {
                return false;
            }
            if app_version.is_some_and(|s| !s.is_empty()) && k.eq_ignore_ascii_case("app_version") {
                return false;
            }
            true
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let existing_lower: std::collections::HashSet<String> = kept_pairs
        .iter()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    url.set_query(None);
    {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in &kept_pairs {
            pairs.append_pair(k, v);
        }
        pairs.append_pair("client_id", client_id);
        if let Some(av) = app_version.filter(|s| !s.is_empty()) {
            pairs.append_pair("app_version", av);
        }
        if !app_locale.is_empty() && !existing_lower.contains("app_locale") {
            pairs.append_pair("app_locale", app_locale);
        }
        for (k, v) in extra_query {
            if !existing_lower.contains(&k.to_ascii_lowercase()) {
                pairs.append_pair(k, v);
            }
        }
    }
    Ok(url)
}

const MAX_API_BODY_BYTES: usize = 16 * 1024 * 1024;

async fn classify_response(mut resp: Response) -> Result<ApiRawResponse, ApiError> {
    let status = resp.status().as_u16();
    let x_dd_b = resp
        .headers()
        .get("x-dd-b")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_API_BODY_BYTES as u64)
    {
        return Err(ApiError::Network(
            "API response exceeded size limit".to_string(),
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ApiError::Network(e.without_url().to_string()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_API_BODY_BYTES {
            return Err(ApiError::Network(
                "API response exceeded size limit".to_string(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    let challenge_url = if status == 403 {
        serde_json::from_str::<serde_json::Value>(&body_text)
            .ok()
            .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(str::to_string))
    } else {
        None
    };
    let datadome_challenge =
        is_datadome_challenge(status, x_dd_b.as_deref(), challenge_url.as_deref());
    Ok(ApiRawResponse {
        status,
        x_dd_b,
        challenge_url,
        datadome_challenge,
        body_text,
    })
}

#[cfg(test)]
fn build_test_url(
    api_base: &str,
    path_or_url: &str,
    client_id: &str,
    app_version: Option<&str>,
    app_locale: &str,
    extra_query: &[(&str, String)],
) -> Result<Url, ApiError> {
    let base = api_base.trim_end_matches('/');
    let rewritten = if let Some(rest) =
        path_or_url.strip_prefix(&format!("https://{API_V2_HOST}"))
    {
        format!("{base}{rest}")
    } else if path_or_url.starts_with(base) {
        path_or_url.to_string()
    } else if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
        return Err(ApiError::InvalidUrl(format!(
            "refused unexpected test URL: {}",
            redact_url_for_error(path_or_url)
        )));
    } else {
        format!("{base}/{}", path_or_url.trim_start_matches('/'))
    };
    let mut url = Url::parse(&rewritten).map_err(|e| ApiError::InvalidUrl(e.to_string()))?;
    let kept_pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            if k.eq_ignore_ascii_case("client_id") {
                return false;
            }
            if app_version.is_some_and(|s| !s.is_empty()) && k.eq_ignore_ascii_case("app_version") {
                return false;
            }
            true
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let existing_lower: std::collections::HashSet<String> = kept_pairs
        .iter()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    url.set_query(None);
    {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in &kept_pairs {
            pairs.append_pair(k, v);
        }
        pairs.append_pair("client_id", client_id);
        if let Some(av) = app_version.filter(|s| !s.is_empty()) {
            pairs.append_pair("app_version", av);
        }
        if !app_locale.is_empty() && !existing_lower.contains("app_locale") {
            pairs.append_pair("app_locale", app_locale);
        }
        for (k, v) in extra_query {
            if !existing_lower.contains(&k.to_ascii_lowercase()) {
                pairs.append_pair(k, v);
            }
        }
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_auth::{MemoryCredentialStore, SessionMeta};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    pub(crate) struct MockResp {
        pub(crate) status: u16,
        pub(crate) headers: Vec<(String, String)>,
        pub(crate) body: String,
    }

    impl MockResp {
        pub(crate) fn json(status: u16, body: impl Into<String>) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body: body.into(),
            }
        }
    }

    pub(crate) async fn spawn_mock_server<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(String, String, usize) -> MockResp + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let seen_conn = Arc::clone(&seen_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = match sock.read(&mut buf).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let first_line = req_text.lines().next().unwrap_or("").to_string();
                    let path = first_line.split_whitespace().nth(1).unwrap_or("").to_string();
                    let idx = {
                        let mut guard = seen_conn.lock().unwrap();
                        let i = guard.len();
                        guard.push(format!("{path}\n{req_text}"));
                        i
                    };
                    let resp = handler(path, req_text, idx);
                    let mut wire = format!(
                        "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        resp.body.len()
                    );
                    for (k, v) in resp.headers {
                        wire.push_str(&format!("{k}: {v}\r\n"));
                    }
                    wire.push_str("\r\n");
                    wire.push_str(&resp.body);
                    let _ = sock.write_all(wire.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), seen)
    }

    fn b64url_no_pad(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 0x3f) as usize] as char);
            }
        }
        out
    }

    pub(crate) fn fake_jwt(payload: &str) -> String {
        format!(
            "{}.{}.sig",
            b64url_no_pad(br#"{"alg":"HS256"}"#),
            b64url_no_pad(payload.as_bytes())
        )
    }

    #[test]
    fn sc_client_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ScClient<MemoryCredentialStore>>();
    }

    #[test]
    fn datadome_challenge_detection_matches_extension_rules() {
        assert!(is_datadome_challenge(403, Some("2"), None));
        assert!(is_datadome_challenge(
            403,
            None,
            Some("https://geo.captcha-delivery.com/captcha/?t=fe")
        ));
        assert!(!is_datadome_challenge(403, None, None));
        assert!(!is_datadome_challenge(401, Some("2"), None));
    }

    #[test]
    fn api_v2_url_guard_rejects_untrusted_hosts() {
        assert!(build_api_v2_url("/me", "cid12345", Some("1"), "en", &[]).is_ok());
        assert!(build_api_v2_url("https://evil.example/me", "cid12345", None, "en", &[]).is_err());
        assert!(build_api_v2_url("http://api-v2.soundcloud.com/me", "cid12345", None, "en", &[]).is_err());
        assert!(build_api_v2_url("https://api-v2.soundcloud.com:8443/me", "cid12345", None, "en", &[]).is_err());
    }

    #[test]
    fn build_api_v2_url_replaces_client_id_and_app_version_case_insensitively() {
        let updated = build_api_v2_url(
            "https://api-v2.soundcloud.com/users/1/track_likes?CLIENT_ID=oldcid&App_Version=111&offset=20",
            "newcid99",
            Some("222"),
            "en",
            &[],
        )
        .unwrap();
        let pairs: Vec<(String, String)> = updated
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(pairs.iter().filter(|(k, _)| k.eq_ignore_ascii_case("client_id")).count(), 1);
        assert_eq!(pairs.iter().filter(|(k, _)| k.eq_ignore_ascii_case("app_version")).count(), 1);
        assert!(pairs.contains(&("client_id".to_string(), "newcid99".to_string())));
        assert!(pairs.contains(&("app_version".to_string(), "222".to_string())));
        assert!(pairs.contains(&("offset".to_string(), "20".to_string())));
    }

    #[tokio::test]
    async fn request_json_401_refreshes_oauth_first_without_blacklisting_client_id() {
        let old_tok = fake_jwt(r#"{"client_id":"validClientId_000001","sub":"old"}"#);
        let new_tok = fake_jwt(r#"{"client_id":"validClientId_000001","sub":"new"}"#);
        let new_tok_srv = new_tok.clone();
        let (base, seen) = spawn_mock_server(move |path, req, _| {
            if path.starts_with("/refresh") {
                return MockResp {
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
            if path.starts_with("/discover") {
                panic!("should not scrape bundles when OAuth refresh fixes 401");
            }
            if req.contains(&format!("OAuth {new_tok_srv}")) {
                MockResp::json(200, r#"{"ok":true}"#)
            } else {
                MockResp::json(401, "{}")
            }
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(old_tok),
            refresh_cookies: Some("oauth_refresh_token=r1".to_string()),
            meta: SessionMeta {
                client_id: Some("validClientId_000001".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store.clone()).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let raw = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap();
        assert_eq!(raw.status, 200);
        assert_eq!(client.client_id(), Some("validClientId_000001"));
        assert!(!client.client_ids.rejected().contains("validClientId_000001"));
        assert_eq!(
            store.load().unwrap().oauth_token.as_deref(),
            Some(new_tok.as_str())
        );
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("/refresh")));
    }

    #[tokio::test]
    async fn token_changed_false_on_200_refresh_does_not_overwrite_session() {
        let orig_tok = fake_jwt(r#"{"client_id":"cidA_111111111111"}"#);
        let (base, _) = spawn_mock_server(move |path, _, _| {
            if path.starts_with("/refresh") {
                return MockResp {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("Set-Cookie".to_string(), "oauth_token=; Max-Age=0".to_string()),
                    ],
                    body: "{}".to_string(),
                };
            }
            MockResp::json(401, "{}")
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(orig_tok.clone()),
            refresh_cookies: Some("oauth_refresh_token=r1".to_string()),
            meta: SessionMeta {
                client_id: Some("cidA_111111111111".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store.clone()).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let err = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::Unauthorized));
        assert_eq!(
            store.load().unwrap().oauth_token.as_deref(),
            Some(orig_tok.as_str())
        );
        assert_eq!(
            client.session().oauth_token.as_deref(),
            Some(orig_tok.as_str())
        );
    }

    #[tokio::test]
    async fn rotates_stale_meta_to_stale_jwt_to_bundle_candidate_and_persists() {
        let base_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let base_for_srv = Arc::clone(&base_slot);
        let (base, seen) = spawn_mock_server(move |path, _, _| {
            let b = base_for_srv.lock().unwrap().clone();
            if path.starts_with("/refresh") {
                return MockResp::json(200, "{}");
            }
            if path.starts_with("/discover") {
                return MockResp {
                    status: 200,
                    headers: vec![("Content-Type".to_string(), "text/html".to_string())],
                    body: format!(
                        r#"<script>__sc_version="999999"</script><script src="{b}/app.js"></script>"#
                    ),
                };
            }
            if path.starts_with("/app.js") {
                return MockResp {
                    status: 200,
                    headers: vec![("Content-Type".to_string(), "application/javascript".to_string())],
                    body: r#"const cfg={client_id:"bundleClientId_CCCCCCCC"};"#.to_string(),
                };
            }
            if path.contains("client_id=bundleClientId_CCCCCCCC") {
                MockResp::json(200, r#"{"ok":true}"#)
            } else {
                MockResp::json(401, "{}")
            }
        })
        .await;
        *base_slot.lock().unwrap() = base.clone();

        let jwt_b = fake_jwt(r#"{"client_id":"jwtClientId_BBBBBBBB"}"#);
        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(jwt_b),
            meta: SessionMeta {
                client_id: Some("metaClientId_AAAAAAAA".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store.clone()).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let raw = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap();
        assert_eq!(raw.status, 200);
        let reqs: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.lines().next().unwrap_or("").to_string())
            .filter(|p| p.starts_with("/me"))
            .collect();
        assert!(reqs.iter().any(|p| p.contains("client_id=metaClientId_AAAAAAAA")));
        assert!(reqs.iter().any(|p| p.contains("client_id=jwtClientId_BBBBBBBB")));
        assert!(reqs.iter().any(|p| p.contains("client_id=bundleClientId_CCCCCCCC")));

        let saved = store.load().unwrap();
        assert_eq!(saved.meta.client_id.as_deref(), Some("bundleClientId_CCCCCCCC"));
        assert_eq!(saved.meta.app_version.as_deref(), Some("999999"));
    }

    #[tokio::test]
    async fn retries_get_on_503_and_never_retries_datadome_challenge() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let (base, seen) = spawn_mock_server(move |path, _, _| {
            if path.starts_with("/flaky") {
                if hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    return MockResp::json(503, "busy");
                }
                return MockResp::json(200, r#"{"recovered":true}"#);
            }
            MockResp {
                status: 403,
                headers: vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("x-dd-b".to_string(), "2".to_string()),
                ],
                body: r#"{"url":"https://geo.captcha-delivery.com/captcha/?t=fe"}"#.to_string(),
            }
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            meta: SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let ok = client
            .request_json(Method::GET, "/flaky", &[], false, false)
            .await
            .unwrap();
        assert_eq!(ok.status, 200);
        assert_eq!(
            seen.lock().unwrap().iter().filter(|s| s.starts_with("/flaky")).count(),
            2
        );

        let err = client
            .request_json(Method::GET, "/dd", &[], false, true)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::ChallengeRequired { status: 403, .. }));
        assert_eq!(
            seen.lock().unwrap().iter().filter(|s| s.starts_with("/dd")).count(),
            1
        );
    }

    #[test]
    fn redacts_query_fragments_and_userinfo_in_error_urls() {
        assert_eq!(
            redact_url_for_error(
                "https://api-v2.soundcloud.com/media/1/stream/hls?client_id=SECRET&track_authorization=TOK#frag"
            ),
            "https://api-v2.soundcloud.com/media/1/stream/hls"
        );
        assert_eq!(
            redact_url_for_error("https://user:pass@evil.example/me?secret_token=XYZ"),
            "https://evil.example/me"
        );
        assert_eq!(
            redact_url_for_error("/tracks?ids=123&token=ABC#top"),
            "/tracks"
        );
    }

    #[tokio::test]
    async fn exhausted_full_rotation_restores_original_client_id_and_app_version() {
        let base_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let base_srv = Arc::clone(&base_slot);
        let (base, _) = spawn_mock_server(move |path, _, _| {
            let b = base_srv.lock().unwrap().clone();
            if path.starts_with("/refresh") {
                return MockResp::json(200, "{}");
            }
            if path.starts_with("/discover") {
                return MockResp {
                    status: 200,
                    headers: vec![("Content-Type".to_string(), "text/html".to_string())],
                    body: format!(
                        r#"<script>__sc_version="777777"</script><script src="{b}/app.js"></script>"#
                    ),
                };
            }
            if path.starts_with("/app.js") {
                return MockResp {
                    status: 200,
                    headers: vec![("Content-Type".to_string(), "application/javascript".to_string())],
                    body: r#"const cfg={client_id:"bundleClientId_CCCCCCCC"};"#.to_string(),
                };
            }
            MockResp::json(401, "{}")
        })
        .await;
        *base_slot.lock().unwrap() = base.clone();

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(fake_jwt(r#"{"client_id":"jwtClientId_BBBBBBBB"}"#)),
            meta: SessionMeta {
                client_id: Some("origClientId_AAAAAAAA".to_string()),
                app_version: Some("111111".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let err = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::Unauthorized));
        assert_eq!(client.client_id(), Some("origClientId_AAAAAAAA"));
        assert_eq!(client.app_version(), Some("111111"));
        assert!(client.client_ids.rejected().is_empty());
    }

    #[tokio::test]
    async fn not_found_and_invalid_url_errors_redact_sensitive_query_params() {
        let (base, _) = spawn_mock_server(|_, _, _| MockResp::json(404, "{}")).await;
        let store = MemoryCredentialStore::with_session(AuthSession {
            meta: SessionMeta {
                client_id: Some("validClientId_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store).unwrap().with_test_endpoints(TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        });

        let nf = client
            .request_json(
                Method::GET,
                &format!("{base}/media/1/hls?track_authorization=SUPER_SECRET&client_id=CID_SECRET#f"),
                &[],
                false,
                false,
            )
            .await
            .unwrap_err();
        let nf_msg = nf.to_string();
        assert!(!nf_msg.contains("SUPER_SECRET"));
        assert!(!nf_msg.contains("CID_SECRET"));
        assert!(nf_msg.contains("/media/1/hls"));

        let inv = build_api_v2_url(
            "https://evil.example/x?secret_token=TOP_SECRET",
            "cid12345",
            None,
            "en",
            &[],
        )
        .unwrap_err();
        assert!(!inv.to_string().contains("TOP_SECRET"));
        assert!(inv.to_string().contains("https://evil.example/x"));
    }

    #[test]
    fn persist_client_id_merges_without_clobbering_newer_session_fields() {
        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some("old_tok".to_string()),
            datadome_cookie: Some("old_dd".to_string()),
            refresh_cookies: Some("old_rc".to_string()),
            meta: SessionMeta {
                client_id: Some("oldClientId_123456".to_string()),
                app_version: Some("100".to_string()),
                ..Default::default()
            },
        });
        let mut stale_client = ScClient::new(store.clone()).unwrap();
        // Another client updates tokens/cookies in the shared store.
        store
            .save(&AuthSession {
                oauth_token: Some("fresh_tok".to_string()),
                datadome_cookie: Some("fresh_dd".to_string()),
                refresh_cookies: Some("fresh_rc".to_string()),
                meta: SessionMeta {
                    client_id: Some("oldClientId_123456".to_string()),
                    app_version: Some("100".to_string()),
                    ..Default::default()
                },
            })
            .unwrap();

        stale_client
            .client_ids
            .set_active("newClientId_999999".to_string(), Some("200".to_string()));
        stale_client.persist_client_id_and_version("newClientId_999999");

        let saved = store.load().unwrap();
        assert_eq!(saved.oauth_token.as_deref(), Some("fresh_tok"));
        assert_eq!(saved.datadome_cookie.as_deref(), Some("fresh_dd"));
        assert_eq!(saved.refresh_cookies.as_deref(), Some("fresh_rc"));
        assert_eq!(saved.meta.client_id.as_deref(), Some("newClientId_999999"));
        assert_eq!(saved.meta.app_version.as_deref(), Some("200"));
    }

    #[tokio::test]
    async fn concurrent_401_refreshes_single_flight_and_adopts_new_token() {
        let old_tok = fake_jwt(r#"{"client_id":"validClientId_000001","sub":"old"}"#);
        let new_tok = fake_jwt(r#"{"client_id":"validClientId_000001","sub":"new"}"#);
        let new_tok_srv = new_tok.clone();
        let refresh_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let refresh_hits_srv = Arc::clone(&refresh_hits);

        let (base, _) = spawn_mock_server(move |path, req, _| {
            if path.starts_with("/refresh") {
                refresh_hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return MockResp {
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
            if req.contains(&format!("OAuth {new_tok_srv}")) {
                MockResp::json(200, r#"{"ok":true}"#)
            } else {
                MockResp::json(401, "{}")
            }
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(old_tok),
            refresh_cookies: Some("oauth_refresh_token=r1".to_string()),
            meta: SessionMeta {
                client_id: Some("validClientId_000001".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let ep = TestEndpoints {
            api_base: base.clone(),
            refresh_url: format!("{base}/refresh"),
            discover_url: format!("{base}/discover"),
        };
        let mut c1 = ScClient::new(store.clone())
            .unwrap()
            .with_test_endpoints(ep.clone());
        let mut c2 = ScClient::new(store.clone())
            .unwrap()
            .with_test_endpoints(ep);

        let (r1, r2) = tokio::join!(
            c1.request_json(Method::GET, "/me", &[], true, true),
            c2.request_json(Method::GET, "/me", &[], true, true),
        );
        assert_eq!(r1.unwrap().status, 200);
        assert_eq!(r2.unwrap().status, 200);
        assert_eq!(refresh_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            store.load().unwrap().oauth_token.as_deref(),
            Some(new_tok.as_str())
        );
    }

    #[tokio::test]
    async fn refresh_200_persists_rotated_cookies_when_token_unchanged() {
        let orig_tok = fake_jwt(r#"{"client_id":"cidA_111111111111"}"#);
        let (base, _) = spawn_mock_server(move |path, _, _| {
            if path.starts_with("/refresh") {
                return MockResp {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("Set-Cookie".to_string(), "datadome=rotated_dd; Path=/".to_string()),
                        ("Set-Cookie".to_string(), "oauth_refresh_token=rotated_r; Path=/".to_string()),
                    ],
                    body: "{}".to_string(),
                };
            }
            MockResp::json(401, "{}")
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(orig_tok.clone()),
            datadome_cookie: Some("old_dd".to_string()),
            refresh_cookies: Some("oauth_refresh_token=old_r".to_string()),
            meta: SessionMeta {
                client_id: Some("cidA_111111111111".to_string()),
                ..Default::default()
            },
        });
        let mut client = ScClient::new(store.clone())
            .unwrap()
            .with_test_endpoints(TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let err = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::Unauthorized));
        let saved = store.load().unwrap();
        assert_eq!(saved.oauth_token.as_deref(), Some(orig_tok.as_str()));
        assert_eq!(saved.datadome_cookie.as_deref(), Some("rotated_dd"));
        assert_eq!(saved.refresh_cookies.as_deref(), Some("oauth_refresh_token=rotated_r"));
    }

    #[tokio::test]
    async fn rotation_restores_original_client_id_on_non_401_early_exit() {
        let (base, _) = spawn_mock_server(|path, _, _| {
            if path.starts_with("/refresh") {
                return MockResp::json(200, "{}");
            }
            if path.contains("client_id=jwtClientId_BBBBBBBB") {
                return MockResp {
                    status: 403,
                    headers: vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("x-dd-b".to_string(), "2".to_string()),
                    ],
                    body: r#"{"url":"https://geo.captcha-delivery.com/captcha/?t=fe"}"#.to_string(),
                };
            }
            MockResp::json(401, "{}")
        })
        .await;

        let store = MemoryCredentialStore::with_session(AuthSession {
            oauth_token: Some(fake_jwt(r#"{"client_id":"jwtClientId_BBBBBBBB"}"#)),
            meta: SessionMeta {
                client_id: Some("origClientId_AAAAAAAA".to_string()),
                app_version: Some("111111".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store)
            .unwrap()
            .with_test_endpoints(TestEndpoints {
                api_base: base.clone(),
                refresh_url: format!("{base}/refresh"),
                discover_url: format!("{base}/discover"),
            });

        let err = client
            .request_json(Method::GET, "/me", &[], true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::ChallengeRequired { status: 403, .. }));
        assert_eq!(client.client_id(), Some("origClientId_AAAAAAAA"));
        assert_eq!(client.app_version(), Some("111111"));
        assert!(client.client_ids.rejected().is_empty());
    }
}
