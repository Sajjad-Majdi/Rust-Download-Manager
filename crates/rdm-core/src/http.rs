use std::time::Duration;

use reqwest::header::{ACCEPT_ENCODING, HeaderMap, HeaderName, HeaderValue, IF_RANGE, RANGE, REFERER};
use reqwest::{Client, Proxy, RequestBuilder};

use crate::config::{ProxyConfig, Settings};

pub(crate) fn build_client(s: &Settings) -> Result<Client, String> {
    let mut b = Client::builder()
        .user_agent(s.user_agent.clone())
        .connect_timeout(Duration::from_secs(20))
        .pool_idle_timeout(Duration::from_secs(30))
        .tcp_nodelay(true);
    b = match &s.proxy {
        ProxyConfig::System => b,
        ProxyConfig::None => b.no_proxy(),
        ProxyConfig::Http { url } | ProxyConfig::Socks5 { url } => {
            b.proxy(Proxy::all(url.as_str()).map_err(|e| format!("bad proxy {url}: {e}"))?)
        }
    };
    b.build().map_err(|e| e.to_string())
}

/// Headers from the browser that are safe and useful to forward.
fn forwardable(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cookie" | "user-agent" | "authorization" | "origin" | "accept-language" | "accept"
    )
}

pub(crate) fn request(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    range: Option<(u64, Option<u64>)>,
    if_range: Option<&str>,
) -> RequestBuilder {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if !forwardable(k) {
            continue;
        }
        if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            map.insert(k, v);
        }
    }
    if let Some(r) = referrer.and_then(|r| HeaderValue::from_str(r).ok()) {
        map.insert(REFERER, r);
    }
    // Compressed bodies break byte ranges and sizes.
    map.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    if let Some((start, end)) = range {
        let v = match end {
            Some(e) => format!("bytes={start}-{e}"),
            None => format!("bytes={start}-"),
        };
        map.insert(RANGE, HeaderValue::from_str(&v).expect("ascii"));
        if let Some(ir) = if_range.and_then(|v| HeaderValue::from_str(v).ok()) {
            map.insert(IF_RANGE, ir);
        }
    }
    client.get(url).headers(map)
}

/// `Content-Range: bytes 0-99/1000` -> `(0, 99, Some(1000))`.
pub(crate) fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    let (a, b): (u64, u64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a <= b).then_some((a, b, total))
}

/// Total size from `Content-Range: bytes */1000` (416 responses).
pub(crate) fn parse_unsatisfied_total(v: &str) -> Option<u64> {
    v.trim().strip_prefix("bytes")?.trim_start().strip_prefix("*/")?.trim().parse().ok()
}

/// HTTP statuses worth retrying.
pub(crate) fn retryable_status(code: u16) -> bool {
    matches!(code, 408 | 425 | 429 | 500 | 502 | 503 | 504 | 520..=524)
}

/// Short human text for an HTTP error status.
pub(crate) fn status_text(code: u16) -> String {
    match code {
        401 | 407 => format!("HTTP {code}: login needed"),
        403 => "HTTP 403: access denied (the link may have expired)".into(),
        404 | 410 => format!("HTTP {code}: file not found on the server"),
        _ => format!("HTTP {code}"),
    }
}

/// A validator for `If-Range`: a strong ETag, else Last-Modified.
pub(crate) fn if_range_value(etag: Option<&str>, last_modified: Option<&str>) -> Option<String> {
    match etag {
        Some(e) if !e.starts_with("W/") => Some(e.to_string()),
        _ => last_modified.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 0-99/1000"), Some((0, 99, Some(1000))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, 9, None)));
        assert_eq!(parse_content_range("bytes 9-5/10"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
        assert_eq!(parse_unsatisfied_total("bytes */0"), Some(0));
    }

    #[test]
    fn if_range_prefers_strong_etag() {
        assert_eq!(if_range_value(Some("\"a\""), Some("x")).as_deref(), Some("\"a\""));
        assert_eq!(if_range_value(Some("W/\"a\""), Some("x")).as_deref(), Some("x"));
        assert_eq!(if_range_value(None, None), None);
    }
}
