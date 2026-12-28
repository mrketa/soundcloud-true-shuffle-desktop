use serde_json::Value;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/mrketa/soundcloud-true-shuffle-desktop/releases/latest";
pub const RELEASES_PAGE_URL: &str =
    "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases";
const ALLOWED_REPO_URL_PREFIX: &str =
    "https://github.com/mrketa/soundcloud-true-shuffle-desktop/";
pub const UPDATE_CHECK_INTERVAL_SECS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub body_preview: String,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current: String },
    UpdateAvailable(ReleaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_string())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => {
            let mut ia = pa.split('.');
            let mut ib = pb.split('.');
            loop {
                match (ia.next(), ib.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(xa), Some(xb)) => {
                        if xa == xb {
                            continue;
                        }
                        let ord = match (xa.parse::<u64>(), xb.parse::<u64>()) {
                            (Ok(na), Ok(nb)) => na.cmp(&nb),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => xa.cmp(xb),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(c), Some(l)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    match (l.major, l.minor, l.patch).cmp(&(c.major, c.minor, c.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            compare_prerelease(l.prerelease.as_deref(), c.prerelease.as_deref())
                == std::cmp::Ordering::Greater
        }
    }
}

pub fn parse_github_release_json(
    body: &str,
    current_version: &str,
) -> Result<UpdateCheckOutcome, String> {
    let val: Value = serde_json::from_str(body).map_err(|e| format!("invalid release JSON: {e}"))?;
    let tag_name = val
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing tag_name in release payload".to_string())?
        .to_string();

    if !is_newer_version(current_version, &tag_name) {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
        });
    }

    let html_url = val
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with(ALLOWED_REPO_URL_PREFIX))
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();

    let raw_notes = val
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let body_preview = if raw_notes.chars().count() > 280 {
        let mut s: String = raw_notes.chars().take(277).collect();
        s.push_str("...");
        s
    } else {
        raw_notes.to_string()
    };

    let published_at = val
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::to_string);

    Ok(UpdateCheckOutcome::UpdateAvailable(ReleaseInfo {
        tag_name,
        html_url,
        body_preview,
        published_at,
    }))
}

pub async fn check_latest_release(http: &reqwest::Client) -> Result<UpdateCheckOutcome, String> {
    let resp = http
        .get(RELEASES_API_URL)
        .header(
            reqwest::header::USER_AGENT,
            format!("SoundCloudTrueShuffleDesktop/{APP_VERSION}"),
        )
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: APP_VERSION.to_string(),
        });
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("failed to read response: {e}"))?;
    parse_github_release_json(&body, APP_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_handles_v_prefix_and_prerelease() {
        assert_eq!(
            parse_semver("0.1.0"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 0,
                prerelease: None,
            })
        );
        assert_eq!(
            parse_semver("v1.2.3"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3,
                prerelease: None,
            })
        );
        assert_eq!(
            parse_semver("V2.0.0-beta.1"),
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 0,
                prerelease: Some("beta.1".to_string()),
            })
        );
        assert_eq!(parse_semver("bad"), None);
        assert_eq!(parse_semver("1.2"), None);

        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0-alpha.1", "0.1.0"));
        assert!(is_newer_version("0.2.0-alpha.1", "0.2.0-beta.1"));
        assert!(is_newer_version("0.2.0-beta.2", "0.2.0-beta.10"));
        assert!(!is_newer_version("0.2.0-beta.1", "0.2.0-alpha.1"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.1.0", "0.1.0-rc.1"));
    }

    #[test]
    fn parses_github_release_json_and_validates_url_prefix() {
        let newer = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/tag/v0.2.0",
            "body": "Added installer and UI polish.",
            "published_at": "2026-12-28T10:00:00Z"
        }"#;
        match parse_github_release_json(newer, "0.1.0").unwrap() {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.tag_name, "v0.2.0");
                assert!(info.html_url.ends_with("/tag/v0.2.0"));
                assert_eq!(info.body_preview, "Added installer and UI polish.");
            }
            UpdateCheckOutcome::UpToDate { .. } => panic!("expected update available"),
        }

        let untrusted = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://evil.example/download.exe",
            "body": "notes"
        }"#;
        match parse_github_release_json(untrusted, "0.1.0").unwrap() {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.html_url, RELEASES_PAGE_URL);
            }
            _ => panic!("expected update available"),
        }

        let same = r#"{"tag_name": "v0.1.0", "body": ""}"#;
        assert_eq!(
            parse_github_release_json(same, "0.1.0").unwrap(),
            UpdateCheckOutcome::UpToDate {
                current: "0.1.0".to_string()
            }
        );
    }
}
