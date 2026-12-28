use std::collections::BTreeMap;

use reqwest::Client;
use reqwest::header::{ACCEPT, COOKIE, HeaderValue, ORIGIN, REFERER, USER_AGENT};

use crate::{AuthError, AuthSession, MAX_SECRET_BLOB_BYTES, extract_jwt_client_id, parse_set_cookie_pairs};

const REFRESH_ENDPOINT: &str = "https://soundcloud.com/n/api/refresh-token";

#[derive(Debug, Clone)]
pub struct RefreshOutcome {
    pub status: u16,
    pub ok: bool,
    pub token_changed: bool,
    pub updated_session: AuthSession,
}

pub async fn refresh_oauth_token(
    http: &Client,
    session: &AuthSession,
    user_agent: &str,
) -> Result<RefreshOutcome, AuthError> {
    let mut req = http
        .post(REFRESH_ENDPOINT)
        .header(ACCEPT, "application/json")
        .header(ORIGIN, "https://soundcloud.com")
        .header(REFERER, "https://soundcloud.com/")
        .header(USER_AGENT, user_agent);

    if let Some(cookie_header) = session.assembled_cookie_header()
        && let Ok(val) = HeaderValue::from_str(&cookie_header)
    {
        req = req.header(COOKIE, val);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AuthError::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    let x_dd_b = resp
        .headers()
        .get("x-dd-b")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let set_cookies = parse_set_cookie_pairs(resp.headers());
    let body_text = resp.text().await.unwrap_or_default();

    let body_json: Option<serde_json::Value> = serde_json::from_str(&body_text).ok();
    let challenge_url = body_json
        .as_ref()
        .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(str::to_string));
    if status == 403
        && (x_dd_b.is_some()
            || challenge_url.as_deref().is_some_and(|u| {
                let lower = u.to_ascii_lowercase();
                lower.contains("captcha-delivery") || lower.contains("datadome")
            }))
    {
        return Err(AuthError::ChallengeRequired {
            status,
            x_dd_b,
            challenge_url,
        });
    }

    let mut updated = session.clone();
    let prev_token = session.oauth_token.clone();

    let mut extra_cookies: BTreeMap<String, String> = BTreeMap::new();
    if let Some(existing) = updated.refresh_cookies.as_deref() {
        for pair in existing.split(';') {
            if let Some((k, v)) = pair.trim().split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if !k.is_empty() && !v.is_empty() {
                    extra_cookies.insert(k.to_string(), v.to_string());
                }
            }
        }
    }

    for (name, val) in set_cookies {
        match name.as_str() {
            "oauth_token" => updated.oauth_token = Some(val),
            "datadome" => updated.datadome_cookie = Some(val),
            "oauth_refresh_token" | "sc_session" | "sc_session_id" | "sc_anonymous_id"
            | "sc_tracking_anonymous_id" => {
                extra_cookies.insert(name, val);
            }
            _ => {}
        }
    }

    if updated.oauth_token == prev_token
        && let Some(json) = body_json.as_ref()
        && let Some(tok) = json
            .get("access_token")
            .or_else(|| json.get("oauth_token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        updated.oauth_token = Some(tok.to_string());
    }

    let mut rebuilt = String::new();
    for (k, v) in extra_cookies {
        let pair = format!("{k}={v}");
        let sep = if rebuilt.is_empty() { 0 } else { 2 };
        if rebuilt.len() + sep + pair.len() <= MAX_SECRET_BLOB_BYTES {
            if !rebuilt.is_empty() {
                rebuilt.push_str("; ");
            }
            rebuilt.push_str(&pair);
        }
    }
    if !rebuilt.is_empty() {
        updated.refresh_cookies = Some(rebuilt);
    }

    if updated.meta.client_id.is_none()
        && let Some(tok) = updated.oauth_token.as_deref()
    {
        updated.meta.client_id = extract_jwt_client_id(tok);
    }

    let token_changed = updated.oauth_token.is_some() && updated.oauth_token != prev_token;
    Ok(RefreshOutcome {
        status,
        ok: (200..300).contains(&status),
        token_changed,
        updated_session: updated,
    })
}
