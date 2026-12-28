use std::collections::HashSet;

use regex::Regex;
use reqwest::Client;
use reqwest::header::{ACCEPT, USER_AGENT};

use crate::ApiError;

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
    let re = Regex::new(r#"__sc_version\s*=\s*["']([A-Za-z0-9._-]{1,32})["']"#).ok()?;
    re.captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub async fn discover_client_id_from_bundles(
    http: &Client,
    user_agent: &str,
    excluded: &HashSet<String>,
) -> Result<DiscoveredClientId, ApiError> {
    let html_res = http
        .get("https://soundcloud.com/discover")
        .header(ACCEPT, "text/html,application/xhtml+xml")
        .header(USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|e| ApiError::Network(e.to_string()))?;
    let status = html_res.status();
    let html = html_res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError::Http {
            status: status.as_u16(),
            body_snippet: crate::truncate_str(&html, 200),
        });
    }

    let app_version = extract_sc_version_from_html(&html);
    let script_re = Regex::new(
        r#"(?i)<script\b[^>]*\bsrc=["'](https?://(?:[a-z0-9-]+\.)?sndcdn\.com/[^"'\s>]+\.js(?:\?[^"'\s>]*)?)["']"#,
    )
    .map_err(|e| ApiError::Parse(e.to_string()))?;
    let high_signal_re = Regex::new(
        r"(?i)(?:^|[\/._-])(?:config|env|app|main|index|client|bootstrap|vendor|runtime)(?:[\/._-]|$)",
    )
    .map_err(|e| ApiError::Parse(e.to_string()))?;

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

    let bundle_patterns = [
        Regex::new(r#"(?:client_id|clientId)["']?\s*[:=]\s*["']([A-Za-z0-9_-]{20,64})["']"#)
            .map_err(|e| ApiError::Parse(e.to_string()))?,
        Regex::new(r#"(?i)["']x-client-id["']\s*[,:]\s*["']([A-Za-z0-9_-]{20,64})["']"#)
            .map_err(|e| ApiError::Parse(e.to_string()))?,
        Regex::new(r#"[?&]client_id=([A-Za-z0-9_-]{20,64})(?:[&"'`\s]|$)"#)
            .map_err(|e| ApiError::Parse(e.to_string()))?,
    ];

    let mut scanned = 0usize;
    for src in &prioritized {
        scanned += 1;
        let Ok(resp) = http
            .get(src)
            .header(ACCEPT, "*/*")
            .header(USER_AGENT, user_agent)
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
