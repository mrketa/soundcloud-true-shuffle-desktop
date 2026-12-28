pub mod client_id;
pub mod endpoints;
pub mod stream_cache;

use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use reqwest::{Client, Method, Response};
use sc_auth::{AuthError, AuthSession, CredentialStore, refresh::refresh_oauth_token};
use thiserror::Error;
use url::Url;

pub use client_id::{ClientIdPool, DiscoveredClientId, discover_client_id_from_bundles};
pub use stream_cache::SignedStreamCache;

pub const API_V2_HOST: &str = "api-v2.soundcloud.com";
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const MAX_AUTH_ATTEMPTS: usize = 4;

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
        })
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
        self.session = self.store.load()?;
        self.client_ids = ClientIdPool::new(
            self.session.effective_client_id(),
            self.session.meta.app_version.clone(),
        );
        Ok(())
    }

    pub async fn ensure_client_id(&mut self) -> Result<String, ApiError> {
        if let Some(cid) = self.client_ids.active() {
            return Ok(cid.to_string());
        }
        let discovered = discover_client_id_from_bundles(
            &self.http,
            &self.user_agent,
            self.client_ids.rejected(),
        )
        .await?;
        self.client_ids
            .set_active(discovered.client_id.clone(), discovered.app_version);
        Ok(discovered.client_id)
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
        let mut client_id_rotated = false;
        let mut oauth_refreshed = false;

        for _attempt in 0..MAX_AUTH_ATTEMPTS {
            let cid = self.ensure_client_id().await?;
            let url = build_api_v2_url(
                path_or_url,
                &cid,
                self.client_ids.app_version(),
                &self.session.meta.app_locale,
                extra_query,
            )?;
            let headers = self.build_headers(include_auth)?;
            let resp = self
                .http
                .request(method.clone(), url)
                .headers(headers)
                .send()
                .await
                .map_err(|e| ApiError::Network(e.to_string()))?;
            let raw = classify_response(resp).await?;

            if raw.datadome_challenge {
                // NEVER blind-retry DataDome challenges.
                return Err(ApiError::ChallengeRequired {
                    status: raw.status,
                    x_dd_b: raw.x_dd_b,
                    challenge_url: raw.challenge_url,
                });
            }

            if (200..300).contains(&raw.status) {
                return Ok(raw);
            }
            if raw.status == 404 {
                return Err(ApiError::NotFound(path_or_url.to_string()));
            }
            if raw.status == 401 && global_auth_recovery {
                if !client_id_rotated {
                    client_id_rotated = true;
                    let failed = cid.clone();
                    self.client_ids.mark_global_failure(&failed, true);
                    if let Some(tok) = self.session.oauth_token.clone()
                        && self.client_ids.try_jwt_fallback(&tok).is_some()
                    {
                        continue;
                    }
                    if let Ok(disc) = discover_client_id_from_bundles(
                        &self.http,
                        &self.user_agent,
                        self.client_ids.rejected(),
                    )
                    .await
                    {
                        self.client_ids
                            .set_active(disc.client_id, disc.app_version);
                        continue;
                    }
                    // Restore failed client_id if discovery found nothing better.
                    self.client_ids.set_active(failed, None);
                }
                if include_auth && !oauth_refreshed {
                    oauth_refreshed = true;
                    match refresh_oauth_token(&self.http, &self.session, &self.user_agent).await {
                        Ok(outcome) if outcome.ok || outcome.token_changed => {
                            self.session = outcome.updated_session;
                            let _ = self.store.save(&self.session);
                            continue;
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
                        _ => {}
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

fn build_api_v2_url(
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
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ApiError::InvalidUrl(format!(
            "refused non-api-v2 URL: {}",
            url.as_str()
        )));
    }

    let existing_keys: std::collections::HashSet<String> =
        url.query_pairs().map(|(k, _)| k.into_owned()).collect();
    {
        let mut pairs = url.query_pairs_mut();
        if !existing_keys.contains("client_id") {
            pairs.append_pair("client_id", client_id);
        }
        if let Some(av) = app_version.filter(|s| !s.is_empty())
            && !existing_keys.contains("app_version")
        {
            pairs.append_pair("app_version", av);
        }
        if !app_locale.is_empty() && !existing_keys.contains("app_locale") {
            pairs.append_pair("app_locale", app_locale);
        }
        for (k, v) in extra_query {
            if !existing_keys.contains(*k) {
                pairs.append_pair(k, v);
            }
        }
    }
    Ok(url)
}

async fn classify_response(resp: Response) -> Result<ApiRawResponse, ApiError> {
    let status = resp.status().as_u16();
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
mod tests {
    use super::*;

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
    }
}
