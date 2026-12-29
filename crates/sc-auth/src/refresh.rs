use std::collections::BTreeMap;

use reqwest::Client;
use reqwest::header::{ACCEPT, COOKIE, HeaderValue, ORIGIN, REFERER, USER_AGENT};

use crate::{
    AuthError, AuthSession, MAX_SECRET_BLOB_UTF16_BYTES, extract_jwt_client_id,
    is_refresh_cookie_name, parse_set_cookie_pairs,
};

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
    refresh_oauth_token_at(http, REFRESH_ENDPOINT, session, user_agent).await
}

pub async fn refresh_oauth_token_at(
    http: &Client,
    endpoint: &str,
    session: &AuthSession,
    user_agent: &str,
) -> Result<RefreshOutcome, AuthError> {
    let mut req = http
        .post(endpoint)
        .header(ACCEPT, "application/json")
        .header(ORIGIN, "https://soundcloud.com")
        .header(REFERER, "https://soundcloud.com/")
        .header(USER_AGENT, user_agent);

    if let Some(cookie_header) = session.assembled_cookie_header() {
        let val = HeaderValue::from_str(&cookie_header).map_err(|_| {
            AuthError::Http("assembled cookie header contains invalid characters".to_string())
        })?;
        req = req.header(COOKIE, val);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AuthError::Http(e.without_url().to_string()))?;
    let status = resp.status().as_u16();
    let x_dd_b = resp
        .headers()
        .get("x-dd-b")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let set_cookies = parse_set_cookie_pairs(resp.headers());
    let body_text = resp.text().await.unwrap_or_default();

    apply_refresh_response(status, x_dd_b, set_cookies, &body_text, session)
}

fn apply_refresh_response(
    status: u16,
    x_dd_b: Option<String>,
    set_cookies: Vec<(String, String)>,
    body_text: &str,
    session: &AuthSession,
) -> Result<RefreshOutcome, AuthError> {
    let body_json: Option<serde_json::Value> = serde_json::from_str(body_text).ok();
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
            "oauth_token" => updated.oauth_token = (!val.is_empty()).then_some(val),
            "datadome" => updated.datadome_cookie = (!val.is_empty()).then_some(val),
            n if is_refresh_cookie_name(n) => {
                if val.is_empty() {
                    extra_cookies.remove(&name);
                } else {
                    extra_cookies.insert(name, val);
                }
            }
            _ => {}
        }
    }

    if (updated.oauth_token.is_none() || updated.oauth_token == prev_token)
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
    let mut rebuilt_utf16_bytes = 0usize;
    for (k, v) in extra_cookies {
        let pair = format!("{k}={v}");
        let sep_bytes = if rebuilt.is_empty() { 0 } else { 4 }; // "; " in UTF-16
        let pair_utf16_bytes = pair.encode_utf16().count() * 2;
        if rebuilt_utf16_bytes + sep_bytes + pair_utf16_bytes <= MAX_SECRET_BLOB_UTF16_BYTES {
            if !rebuilt.is_empty() {
                rebuilt.push_str("; ");
            }
            rebuilt.push_str(&pair);
            rebuilt_utf16_bytes += sep_bytes + pair_utf16_bytes;
        }
    }
    updated.refresh_cookies = (!rebuilt.is_empty()).then_some(rebuilt);

    let token_changed = updated
        .oauth_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
        && updated.oauth_token != prev_token;

    if (token_changed || updated.meta.client_id.is_none())
        && let Some(tok) = updated.oauth_token.as_deref()
        && let Some(jwt_cid) = extract_jwt_client_id(tok)
    {
        updated.meta.client_id = Some(jwt_cid);
    }

    Ok(RefreshOutcome {
        status,
        ok: (200..300).contains(&status),
        token_changed,
        updated_session: updated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use crate::SessionMeta;

    fn fake_jwt(payload: &str) -> String {
        let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
        let p = URL_SAFE_NO_PAD.encode(payload);
        format!("{h}.{p}.sig")
    }

    #[test]
    fn merges_rotated_refresh_cookies_and_updates_jwt_client_id_on_token_change() {
        let old_tok = fake_jwt(r#"{"client_id":"oldClientId_123456"}"#);
        let new_tok = fake_jwt(r#"{"client_id":"newClientId_987654"}"#);
        let session = AuthSession {
            oauth_token: Some(old_tok),
            datadome_cookie: None,
            refresh_cookies: Some("oauth_refresh_token=old_r; __Host-session=old_h".to_string()),
            meta: SessionMeta {
                client_id: Some("oldClientId_123456".to_string()),
                ..Default::default()
            },
        };

        let set_cookies = vec![
            ("oauth_token".to_string(), new_tok.clone()),
            ("sc_refresh_token".to_string(), "rot_ref_1".to_string()),
            ("__Host-session".to_string(), "new_host_sess".to_string()),
            ("sc_auth_xyz".to_string(), "auth_val_2".to_string()),
            ("ignored_tracking".to_string(), "nope".to_string()),
        ];

        let outcome = apply_refresh_response(200, None, set_cookies, "{}", &session).unwrap();
        assert!(outcome.ok);
        assert!(outcome.token_changed);
        assert_eq!(outcome.updated_session.oauth_token.as_deref(), Some(new_tok.as_str()));
        assert_eq!(
            outcome.updated_session.meta.client_id.as_deref(),
            Some("newClientId_987654")
        );

        let cookies = outcome.updated_session.refresh_cookies.unwrap();
        assert!(cookies.contains("oauth_refresh_token=old_r"));
        assert!(cookies.contains("sc_refresh_token=rot_ref_1"));
        assert!(cookies.contains("__Host-session=new_host_sess"));
        assert!(cookies.contains("sc_auth_xyz=auth_val_2"));
        assert!(!cookies.contains("ignored_tracking"));
    }

    #[test]
    fn unchanged_or_cleared_token_reports_token_changed_false() {
        let old_tok = fake_jwt(r#"{"client_id":"existingCid_123456"}"#);
        let session = AuthSession {
            oauth_token: Some(old_tok),
            meta: SessionMeta {
                client_id: Some("existingCid_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        let cleared = apply_refresh_response(
            200,
            None,
            vec![("oauth_token".to_string(), String::new())],
            "{}",
            &session,
        )
        .unwrap();
        assert!(cleared.ok);
        assert!(!cleared.token_changed);
        assert_eq!(cleared.updated_session.oauth_token, None);

        let same = apply_refresh_response(200, None, vec![], "{}", &session).unwrap();
        assert!(same.ok);
        assert!(!same.token_changed);
        assert_eq!(
            same.updated_session.meta.client_id.as_deref(),
            Some("existingCid_123456")
        );
    }

    #[test]
    fn refresh_cookie_name_helper_matches_expected_names() {
        for name in [
            "oauth_refresh_token",
            "sc_refresh_token",
            "refresh_token",
            "sc_session",
            "sc_session_id",
            "session",
            "__Host-session",
            "csrf_token",
            "xsrf-token",
            "sc_anonymous_id",
            "sc_tracking_anonymous_id",
            "sc_auth",
            "sc_auth_xyz",
            "SC_AUTH_UPPER",
        ] {
            assert!(is_refresh_cookie_name(name), "expected match for {name}");
        }
        assert!(!is_refresh_cookie_name("oauth_token"));
        assert!(!is_refresh_cookie_name("datadome"));
        assert!(!is_refresh_cookie_name("unrelated_cookie"));
    }
}
