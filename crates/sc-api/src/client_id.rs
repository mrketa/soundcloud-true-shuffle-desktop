use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use reqwest::Client;
use reqwest::header::{ACCEPT, USER_AGENT};

use crate::ApiError;

const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
const DISCOVERY_BUDGET: Duration = Duration::from_secs(30);
const MAX_REJECTED_CLIENT_IDS: usize = 64;
const MAX_PENDING_CLIENT_IDS: usize = 32;
const REJECTED_CLIENT_ID_TTL: Duration = Duration::from_secs(3600);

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
    rejected_order: VecDeque<(String, Instant)>,
    pending: VecDeque<(String, Option<String>)>,
}

impl ClientIdPool {
    pub fn new(active: Option<String>, app_version: Option<String>) -> Self {
        Self {
            active: active.filter(|s| sc_auth::is_valid_client_id(s)),
            app_version: app_version.filter(|s| !s.trim().is_empty()),
            rejected: HashSet::new(),
            rejected_order: VecDeque::new(),
            pending: VecDeque::new(),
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

    fn prune_rejected(&mut self) {
        let now = Instant::now();
        while let Some((_, ts)) = self.rejected_order.front() {
            if now.duration_since(*ts) >= REJECTED_CLIENT_ID_TTL {
                if let Some((cid, _)) = self.rejected_order.pop_front() {
                    self.rejected.remove(&cid);
                }
            } else {
                break;
            }
        }
        while self.rejected_order.len() > MAX_REJECTED_CLIENT_IDS {
            if let Some((cid, _)) = self.rejected_order.pop_front() {
                self.rejected.remove(&cid);
            }
        }
    }

    /// Reject a `client_id` ONLY on genuine global auth failures — never because a single
    /// private/geo-blocked track returned 401/403.
    pub fn mark_global_failure(&mut self, failed_cid: &str, is_global_auth_failure: bool) {
        if !is_global_auth_failure {
            return;
        }
        self.prune_rejected();
        if self.rejected.contains(failed_cid) {
            self.rejected_order.retain(|(c, _)| c != failed_cid);
        } else {
            while self.rejected_order.len() >= MAX_REJECTED_CLIENT_IDS {
                if let Some((cid, _)) = self.rejected_order.pop_front() {
                    self.rejected.remove(&cid);
                }
            }
            self.rejected.insert(failed_cid.to_string());
        }
        self.rejected_order
            .push_back((failed_cid.to_string(), Instant::now()));
        if self.active.as_deref() == Some(failed_cid) {
            self.active = None;
        }
    }

    pub fn try_jwt_fallback(&mut self, oauth_token: &str) -> Option<String> {
        self.prune_rejected();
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

    pub fn enqueue_candidates(&mut self, candidates: Vec<DiscoveredClientId>) {
        self.prune_rejected();
        for disc in candidates {
            if self.pending.len() >= MAX_PENDING_CLIENT_IDS {
                break;
            }
            if !sc_auth::is_valid_client_id(&disc.client_id)
                || self.rejected.contains(&disc.client_id)
                || self.pending.iter().any(|(c, _)| c == &disc.client_id)
            {
                continue;
            }
            self.pending.push_back((disc.client_id, disc.app_version));
        }
    }

    pub fn pop_next_candidate(&mut self) -> Option<(String, Option<String>)> {
        self.prune_rejected();
        while let Some((cid, av)) = self.pending.pop_front() {
            if !self.rejected.contains(&cid) {
                return Some((cid, av));
            }
        }
        None
    }

    /// Restores the original `(client_id, app_version)` and un-rejects any IDs added during a
    /// failed full-rotation attempt so transient/account-level 401s do not poison valid IDs.
    pub fn restore_after_exhaustion(
        &mut self,
        original_cid: String,
        original_app_version: Option<String>,
        newly_rejected: &[String],
    ) {
        for cid in newly_rejected {
            self.rejected.remove(cid);
        }
        self.rejected_order
            .retain(|(c, _)| !newly_rejected.iter().any(|n| n == c));
        if sc_auth::is_valid_client_id(&original_cid) {
            self.active = Some(original_cid);
        }
        self.app_version = original_app_version.filter(|s| !s.trim().is_empty());
    }
}

pub fn extract_sc_version_from_html(html: &str) -> Option<String> {
    sc_version_regex()
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn extract_client_id_candidates(
    text: &str,
    excluded: &HashSet<String>,
    seen: &mut HashSet<String>,
    max_candidates: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    for pattern in bundle_client_id_regexes() {
        for cap in pattern.captures_iter(text) {
            if let Some(m) = cap.get(1) {
                let cid = m.as_str();
                if sc_auth::is_valid_client_id(cid)
                    && !excluded.contains(cid)
                    && seen.insert(cid.to_string())
                {
                    out.push(cid.to_string());
                    if out.len() >= max_candidates {
                        return out;
                    }
                }
            }
        }
    }
    out
}

pub async fn discover_client_id_from_bundles(
    http: &Client,
    user_agent: &str,
    excluded: &HashSet<String>,
) -> Result<DiscoveredClientId, ApiError> {
    let mut list = discover_client_ids_from_bundles(http, user_agent, excluded, 1).await?;
    list.drain(..).next().ok_or(ApiError::ClientIdMissing)
}

pub async fn discover_client_ids_from_bundles(
    http: &Client,
    user_agent: &str,
    excluded: &HashSet<String>,
    max_candidates: usize,
) -> Result<Vec<DiscoveredClientId>, ApiError> {
    discover_client_ids_from_url_inner(
        http,
        "https://soundcloud.com/discover",
        user_agent,
        excluded,
        max_candidates.max(1),
        false,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn discover_client_ids_from_test_url(
    http: &Client,
    discover_url: &str,
    user_agent: &str,
    excluded: &HashSet<String>,
    max_candidates: usize,
) -> Result<Vec<DiscoveredClientId>, ApiError> {
    discover_client_ids_from_url_inner(
        http,
        discover_url,
        user_agent,
        excluded,
        max_candidates.max(1),
        true,
    )
    .await
}

async fn discover_client_ids_from_url_inner(
    http: &Client,
    discover_url: &str,
    user_agent: &str,
    excluded: &HashSet<String>,
    max_candidates: usize,
    allow_any_script_host: bool,
) -> Result<Vec<DiscoveredClientId>, ApiError> {
    let deadline = Instant::now() + DISCOVERY_BUDGET;
    let html_fut = http
        .get(discover_url)
        .header(ACCEPT, "text/html,application/xhtml+xml")
        .header(USER_AGENT, user_agent)
        .send();
    let html_res = tokio::time::timeout(DISCOVERY_BUDGET, html_fut)
        .await
        .map_err(|_| ApiError::Network("client_id discovery timed out".to_string()))?
        .map_err(|e| ApiError::Network(e.without_url().to_string()))?;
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
    let high_signal_re = high_signal_regex();

    let mut seen_urls = HashSet::new();
    let mut all_urls = Vec::new();
    if allow_any_script_host {
        let local_re = Regex::new(
            r#"(?i)<script\b[^>]*\bsrc=["'](https?://[^"'\s>]+\.js(?:\?[^"'\s>]*)?)["']"#,
        )
        .expect("valid regex");
        for cap in local_re.captures_iter(&html) {
            if let Some(m) = cap.get(1) {
                let u = m.as_str().to_string();
                if seen_urls.insert(u.clone()) {
                    all_urls.push(u);
                }
            }
        }
    } else {
        let script_re = script_src_regex();
        for cap in script_re.captures_iter(&html) {
            if let Some(m) = cap.get(1) {
                let u = m.as_str().to_string();
                if seen_urls.insert(u.clone()) {
                    all_urls.push(u);
                }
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

    let mut seen_cids = HashSet::new();
    let mut found = Vec::new();
    let mut scanned = 0usize;
    for src in &prioritized {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || found.len() >= max_candidates {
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
        let need = max_candidates.saturating_sub(found.len());
        for cid in extract_client_id_candidates(&text, excluded, &mut seen_cids, need) {
            found.push(DiscoveredClientId {
                client_id: cid,
                app_version: app_version.clone(),
                bundle_url: src.clone(),
                bundles_scanned: scanned,
            });
        }
    }

    if found.is_empty() {
        Err(ApiError::ClientIdMissing)
    } else {
        Ok(found)
    }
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

    #[test]
    fn collects_multiple_unique_candidates_skipping_excluded() {
        let mut excluded = HashSet::new();
        excluded.insert("staleClientId_000000001".to_string());
        let mut seen = HashSet::new();
        let text = r#"
            const a = { client_id: "staleClientId_000000001" };
            const b = { clientId: "candidateOne_111111111" };
            const c = "https://api-v2.soundcloud.com/me?client_id=candidateOne_111111111&x=1";
            const d = { "x-client-id": "candidateTwo_222222222" };
            const e = { client_id: "candidateThree_33333333" };
        "#;
        let out = extract_client_id_candidates(text, &excluded, &mut seen, 5);
        assert_eq!(
            out,
            vec![
                "candidateOne_111111111",
                "candidateThree_33333333",
                "candidateTwo_222222222",
            ]
        );
    }
}
