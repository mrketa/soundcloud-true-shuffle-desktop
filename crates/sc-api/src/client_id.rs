use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use reqwest::Client;
use reqwest::header::{ACCEPT, USER_AGENT};

use crate::ApiError;

const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
const DISCOVERY_BUDGET: Duration = Duration::from_secs(30);

fn sc_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"__sc_version\s*=\s*["']([A-Za-z0-9._-]{1,32})["']"#).expect("valid regex")
    })
}

fn script_src_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)<script\b[^>]*\bsrc=["'](https?://(?:[a-z0-9-]+\.)?sndcdn\.com/[^"'\s>]+\.js(?:\?[^"'\s>]*)?)["']"#,
        )
        .expect("valid regex")
    })
}

fn high_signal_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|[\/._-])(?:config|env|app|main|index|client|bootstrap|vendor|runtime)(?:[\/._-]|$)",
        )
        .expect("valid regex")
    })
}

fn bundle_client_id_regexes() -> &'static [Regex; 3] {
    static RES: OnceLock<[Regex; 3]> = OnceLock::new();
    RES.get_or_init(|| {
        [
            Regex::new(r#"(?:client_id|clientId)["']?\s*[:=]\s*["']([A-Za-z0-9_-]{20,64})["']"#)
                .expect("valid regex"),
            Regex::new(r#"(?i)["']x-client-id["']\s*[,:]\s*["']([A-Za-z0-9_-]{20,64})["']"#)
                .expect("valid regex"),
            Regex::new(r#"[?&]client_id=([A-Za-z0-9_-]{20,64})(?:[&"'`\s]|$)"#)
                .expect("valid regex"),
        ]
    })
}

async fn read_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> Option<String> {
    let mut buf = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len() >= max_bytes {
                    break;
                }
                let remaining = max_bytes - buf.len();
                let take = chunk.len().min(remaining);
                buf.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => {
                return (!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned());
            }
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone)]
pub struct DiscoveredClientId {
    pub client_id: String,
    pub app_version: Option<String>,
    pub bundle_url: String,
    pub bundles_scanned: usize,
}

#[derive(Debug, Default, Clone)]
pub struct ClientIdPool {
    active: Option<String>,
    app_version: Option<String>,
    rejected: HashSet<String>,
}

impl ClientIdPool {
    pub fn new(active: Option<String>, app_version: Option<String>) -> Self {
        Self {
            active: active.filter(|s| sc_auth::is_valid_client_id(s)),
            app_version: app_version.filter(|s| !s.trim().is_empty()),
            rejected: HashSet::new(),
        }
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn app_version(&self) -> Option<&str> {
        self.app_version.as_deref()
    }

    pub fn set_active(&mut self, cid: String, app_version: Option<String>) {
        if sc_auth::is_valid_client_id(&cid) {
            self.active = Some(cid);
        }
        if let Some(av) = app_version.filter(|s| !s.trim().is_empty()) {
            self.app_version = Some(av);
        }
    }

    pub fn rejected(&self) -> &HashSet<String> {
        &self.rejected
    }

    /// Reject a `client_id` ONLY on genuine global auth failures — never because a single
    /// private/geo-blocked track returned 401/403.
    pub fn mark_global_failure(&mut self, failed_cid: &str, is_global_auth_failure: bool) {
        if !is_global_auth_failure {
            return;
        }
        self.rejected.insert(failed_cid.to_string());
        if self.active.as_deref() == Some(failed_cid) {
            self.active = None;
        }
    }

    pub fn try_jwt_fallback(&mut self, oauth_token: &str) -> Option<String> {
        let jwt_cid = sc_auth::extract_jwt_client_id(oauth_token)?;
        if self.rejected.contains(&jwt_cid) {
            return None;
        }
        if self.active.as_deref() != Some(jwt_cid.as_str()) {
            self.active = Some(jwt_cid.clone());
            return Some(jwt_cid);
        }
        None
    }
}

pub fn extract_sc_version_from_html(html: &str) -> Option<String> {
    sc_version_regex()
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub async fn discover_client_id_from_bundles(
    http: &Client,
    user_agent: &str,
    excluded: &HashSet<String>,
) -> Result<DiscoveredClientId, ApiError> {
    let deadline = Instant::now() + DISCOVERY_BUDGET;
    let html_fut = http
        .get("https://soundcloud.com/discover")
        .header(ACCEPT, "text/html,application/xhtml+xml")
        .header(USER_AGENT, user_agent)
        .send();
    let html_res = tokio::time::timeout(DISCOVERY_BUDGET, html_fut)
        .await
        .map_err(|_| ApiError::Network("client_id discovery timed out".to_string()))?
        .map_err(|e| ApiError::Network(e.to_string()))?;
    let status = html_res.status();
    let remaining = deadline.saturating_duration_since(Instant::now());
    let html = tokio::time::timeout(remaining, read_body_capped(html_res, MAX_BUNDLE_BYTES))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError::Http {
            status: status.as_u16(),
            body_snippet: crate::truncate_str(&html, 200),
        });
    }

    let app_version = extract_sc_version_from_html(&html);
    let script_re = script_src_regex();
    let high_signal_re = high_signal_regex();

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

    let bundle_patterns = bundle_client_id_regexes();

    let mut scanned = 0usize;
    for src in &prioritized {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        scanned += 1;
        let fetch_fut = http
            .get(src)
            .header(ACCEPT, "*/*")
            .header(USER_AGENT, user_agent)
            .send();
        let Ok(Ok(resp)) = tokio::time::timeout(remaining, fetch_fut).await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok(Some(text)) =
            tokio::time::timeout(remaining, read_body_capped(resp, MAX_BUNDLE_BYTES)).await
        else {
            continue;
        };
        for pattern in bundle_patterns {
            for cap in pattern.captures_iter(&text) {
                if let Some(m) = cap.get(1) {
                    let cid = m.as_str();
                    if !excluded.contains(cid) {
                        return Ok(DiscoveredClientId {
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

    Err(ApiError::ClientIdMissing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_never_blacklists_on_non_global_failure() {
        let mut pool = ClientIdPool::new(Some("validClientId123456".to_string()), None);
        pool.mark_global_failure("validClientId123456", false);
        assert_eq!(pool.active(), Some("validClientId123456"));
        assert!(pool.rejected().is_empty());

        pool.mark_global_failure("validClientId123456", true);
        assert_eq!(pool.active(), None);
        assert!(pool.rejected().contains("validClientId123456"));
    }
}
