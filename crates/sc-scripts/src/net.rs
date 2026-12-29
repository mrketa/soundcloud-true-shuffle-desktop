use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::{HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use url::{Host, Url};

use crate::protocol::validate_connect_domain;

pub const MAX_REQUESTS_PER_WINDOW: usize = 20;
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;
pub const MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub method: String,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResult {
    pub ok: bool,
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub text: String,
}

/// SSRF-hardened, per-script rate-limited HTTPS client for `sc.net.fetch`.
pub struct NetClient {
    rate_windows: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Default for NetClient {
    fn default() -> Self {
        Self::new()
    }
}

impl NetClient {
    pub fn new() -> Self {
        Self {
            rate_windows: Mutex::new(HashMap::new()),
        }
    }

    fn check_rate_limit(&self, script_id: &str) -> Result<(), String> {
        let mut windows = self
            .rate_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let queue = windows.entry(script_id.to_string()).or_default();
        while queue
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) >= RATE_WINDOW)
        {
            queue.pop_front();
        }
        if queue.len() >= MAX_REQUESTS_PER_WINDOW {
            return Err(format!(
                "Network rate limit exceeded (max {MAX_REQUESTS_PER_WINDOW} requests per 60s)"
            ));
        }
        queue.push_back(now);
        Ok(())
    }

    pub async fn fetch(
        &self,
        script_id: &str,
        raw_url: &str,
        allowed_domains: &[String],
        opts: FetchOptions,
    ) -> Result<FetchResult, String> {
        validate_url_syntax_and_domain(raw_url, allowed_domains)?;

        let method = parse_allowed_method(&opts.method)?;
        if let Some(body) = &opts.body
            && body.len() > MAX_REQUEST_BODY_BYTES
        {
            return Err(format!(
                "Request body exceeds {MAX_REQUEST_BODY_BYTES} byte limit"
            ));
        }

        self.check_rate_limit(script_id)?;

        tokio::time::timeout(REQUEST_TIMEOUT, async move {
            let (url, host, pinned_addr) =
                validate_and_resolve_url(raw_url, allowed_domains).await?;

            // Build a clean per-request client pinned to the validated IP to avoid DNS-rebinding TOCTOU.
            let client = reqwest::Client::builder()
                .resolve(&host, pinned_addr)
                .redirect(Policy::none())
                .timeout(REQUEST_TIMEOUT)
                .cookie_store(false)
                .no_proxy()
                .build()
                .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

            let mut req = client.request(method, url);
            for (k, v) in opts.headers {
                let lower = k.trim().to_ascii_lowercase();
                if is_forbidden_request_header(&lower) {
                    continue;
                }
                let name = HeaderName::from_bytes(lower.as_bytes())
                    .map_err(|e| format!("Invalid header name '{k}': {e}"))?;
                let val = HeaderValue::from_str(&v)
                    .map_err(|e| format!("Invalid header value for '{k}': {e}"))?;
                req = req.header(name, val);
            }
            if let Some(body) = opts.body {
                req = req.body(body);
            }

            let mut resp = req
                .send()
                .await
                .map_err(|e| format!("Network request failed: {e}"))?;
            let status = resp.status().as_u16();
            let ok = resp.status().is_success();

            let mut headers = HashMap::new();
            for (name, value) in resp.headers() {
                let key = name.as_str().to_ascii_lowercase();
                if key == "set-cookie" || key == "set-cookie2" {
                    continue;
                }
                if let Ok(text) = value.to_str() {
                    headers.insert(key, text.to_string());
                }
            }

            let mut bytes = Vec::new();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("Failed reading response body: {e}"))?
            {
                if bytes.len() + chunk.len() > MAX_RESPONSE_BODY_BYTES {
                    return Err(format!(
                        "Response body exceeds {MAX_RESPONSE_BODY_BYTES} byte limit"
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }

            Ok(FetchResult {
                ok,
                status,
                headers,
                text: String::from_utf8_lossy(&bytes).into_owned(),
            })
        })
        .await
        .map_err(|_| "Network request timed out after 10 seconds".to_string())?
    }
}

fn parse_allowed_method(raw: &str) -> Result<Method, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Method::GET);
    }
    match trimmed.to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "DELETE" => Ok(Method::DELETE),
        "PATCH" => Ok(Method::PATCH),
        "HEAD" => Ok(Method::HEAD),
        other => Err(format!("Unsupported HTTP method: {other}")),
    }
}

fn is_forbidden_request_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "upgrade"
            | "cookie"
            | "cookie2"
    )
}

/// Returns `true` for any non-public / reserved IPv4 or IPv6 address.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ipv4(v4);
            }
            let seg = v6.segments();
            // Link-local fe80::/10
            if (seg[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // Unique-local fc00::/7
            if (seg[0] & 0xfe00) == 0xfc00 {
                return true;
            }
            // Deprecated IPv4-compatible ::x.x.x.x
            if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0
            {
                return true;
            }
            // NAT64 well-known prefix 64:ff9b::/96
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0
            {
                let v4 = Ipv4Addr::from([
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                ]);
                return is_forbidden_ipv4(v4);
            }
            false
        }
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
        || octets[0] == 0
        // CGNAT 100.64.0.0/10
        || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
        // IETF protocol assignments 192.0.0.0/24 and TEST-NET-1 192.0.2.0/24
        || (octets[0] == 192 && octets[1] == 0 && (octets[2] == 0 || octets[2] == 2))
        // Benchmarking 198.18.0.0/15
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        // TEST-NET-2 198.51.100.0/24
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        // TEST-NET-3 203.0.113.0/24
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
        // Reserved 240.0.0.0/4
        || octets[0] >= 240
}

/// Checks whether `host` matches one of the validated `allowed_domains` exactly or as a subdomain.
pub fn is_host_allowed(host: &str, allowed_domains: &[String]) -> bool {
    let normalized_host = host.trim().to_ascii_lowercase();
    if normalized_host.is_empty() || normalized_host.ends_with('.') {
        return false;
    }
    let Some(normalized_host) = validate_connect_domain(&normalized_host) else {
        return false;
    };
    allowed_domains.iter().any(|entry| {
        let Some(allowed) = validate_connect_domain(entry) else {
            return false;
        };
        normalized_host == allowed
            || normalized_host
                .strip_suffix(&allowed)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn validate_url_syntax_and_domain(
    raw: &str,
    allowed_domains: &[String],
) -> Result<(Url, String, u16), String> {
    if raw
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err("URL contains forbidden whitespace, control characters, or backslash".to_string());
    }

    let url = Url::parse(raw).map_err(|e| format!("Invalid URL: {e}"))?;
    if url.scheme() != "https" {
        return Err("Only https:// URLs are allowed".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL credentials are not allowed".to_string());
    }

    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_ascii_lowercase(),
        _ => return Err("URL must use a DNS hostname (IP literals are forbidden)".to_string()),
    };
    if validate_connect_domain(&host).is_none() {
        return Err(format!("Forbidden hostname: {host}"));
    }
    if !is_host_allowed(&host, allowed_domains) {
        return Err(format!("Host '{host}' is not allowed by @connect"));
    }

    let port = url.port_or_known_default().unwrap_or(443);
    Ok((url, host, port))
}

/// Validates a URL against scheme, credentials, `@connect` allowlist, and SSRF IP rules,
/// returning the parsed URL, normalized host, and a validated `SocketAddr` for pinning.
pub async fn validate_and_resolve_url(
    raw: &str,
    allowed_domains: &[String],
) -> Result<(Url, String, SocketAddr), String> {
    let (url, host, port) = validate_url_syntax_and_domain(raw, allowed_domains)?;

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| format!("DNS lookup failed for '{host}': {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("DNS lookup returned no addresses for '{host}'"));
    }
    for addr in &addrs {
        if is_forbidden_ip(addr.ip()) {
            return Err(format!(
                "Host '{host}' resolved to forbidden address {}",
                addr.ip()
            ));
        }
    }

    let chosen = addrs
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .unwrap_or(addrs[0]);
    Ok((url, host, chosen))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_ip_blocks_non_public_ranges() {
        for raw in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.10",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.1",
            "64:ff9b::127.0.0.1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_forbidden_ip(ip), "expected forbidden: {raw}");
        }

        for raw in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "::ffff:93.184.216.34",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!is_forbidden_ip(ip), "expected allowed: {raw}");
        }
    }

    #[test]
    fn host_allowlist_matches_exact_and_subdomains_only() {
        let allowed = vec!["example.com".to_string(), "*.bad.org".to_string()];
        assert!(is_host_allowed("example.com", &allowed));
        assert!(is_host_allowed("API.Example.COM", &allowed));
        assert!(is_host_allowed("a.b.example.com", &allowed));
        assert!(!is_host_allowed("evil-example.com", &allowed));
        assert!(!is_host_allowed("foo.bad.org", &allowed));
        assert!(!is_host_allowed("localhost", &allowed));
        assert!(!is_host_allowed("example.com.", &allowed));
    }

    #[test]
    fn validate_url_rejects_unsafe_inputs_without_dns() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let allowed = vec!["api.example.com".to_string(), "*.wildcard.com".to_string()];

        for bad in [
            "http://api.example.com/data",
            "file:///etc/passwd",
            "ftp://api.example.com/file",
            "https://user:pass@api.example.com/data",
            "https://api.example.com/a b",
            "https://api.example.com/a\nb",
            "https://api.example.com\\@evil.com",
            "https://other.example.com/data",
            "https://sub.wildcard.com/data",
            "https://127.0.0.1/",
            "https://192.168.1.1/",
            "https://[::1]/",
            "https://localhost/",
            "https://0x7f.0x0.0x0.0x1/",
        ] {
            let res = rt.block_on(validate_and_resolve_url(bad, &allowed));
            assert!(res.is_err(), "expected error for {bad}, got {res:?}");
        }
    }

    #[test]
    fn rate_limit_caps_at_20_requests_per_window() {
        let client = NetClient::new();
        for i in 0..MAX_REQUESTS_PER_WINDOW {
            assert!(client.check_rate_limit("script-a").is_ok(), "call {i} failed");
        }
        assert!(client.check_rate_limit("script-a").is_err());
        // Independent per-script bucket.
        assert!(client.check_rate_limit("script-b").is_ok());
    }
}
