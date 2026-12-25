use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, IF_RANGE, RANGE, REFERER};
use reqwest::redirect::Policy;
use reqwest::{Client, Method, Proxy, RequestBuilder, Url};

use crate::config::{ProxyConfig, Settings};

pub(crate) fn build_client(s: &Settings) -> Result<Client, String> {
    let mut b = Client::builder()
        .user_agent(s.user_agent.clone())
        // `User-Agent`, not `user-agent`: over HTTP/1.1 no browser writes the names small
        .http1_title_case_headers()
        .connect_timeout(Duration::from_secs(20))
        .pool_idle_timeout(Duration::from_secs(30))
        .redirect(redirect_policy())
        .tcp_nodelay(true);
    // Honor SSL_CERT_FILE (e.g. corporate / local proxy CA bundle) with native-tls.
    if let Ok(ca_path) = std::env::var("SSL_CERT_FILE")
        && !ca_path.trim().is_empty()
        && let Ok(pem) = std::fs::read(&ca_path)
    {
        for cert in parse_pem_certs(&pem) {
            if let Ok(c) = reqwest::Certificate::from_pem(&cert) {
                b = b.add_root_certificate(c);
            }
        }
    }
    b = match &s.proxy {
        ProxyConfig::System => b,
        ProxyConfig::None => b.no_proxy(),
        ProxyConfig::Http { url } | ProxyConfig::Socks5 { url } => {
            b.proxy(Proxy::all(url.as_str()).map_err(|e| format!("bad proxy {url}: {e}"))?)
        }
    };
    b.build().map_err(|e| e.to_string())
}

/// As reqwest's own (ten steps), but a public server can't send RDM into this PC or the local network.
/// A download that starts on a private address may go on there. Names are not looked up: only addresses
/// written out, and `localhost`.
fn redirect_policy() -> Policy {
    Policy::custom(|a| {
        if a.previous().len() > 10 {
            return a.error("too many redirects");
        }
        if a.previous().last().is_some_and(|from| into_private(from, a.url())) {
            return a.error("refused: the server redirected to an address of this computer or the local network");
        }
        a.follow()
    })
}

fn into_private(from: &Url, to: &Url) -> bool {
    !is_private(from) && is_private(to) && !to.host_str().is_some_and(|h| h.starts_with("10.10.34."))
    // 10.10.34.x is the national filter's page: it is followed so that it can be recognised (see `download`)
}

/// Loopback, private or link-local.
fn is_private(u: &Url) -> bool {
    let Some(host) = u.host_str() else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    let v4 = |a: Ipv4Addr| a.is_private() || a.is_loopback() || a.is_link_local() || a.octets()[0] == 0;
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => v4(a),
        Ok(IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(a) => v4(a),
            None => a.is_loopback() || a.is_unspecified() || a.is_unique_local() || a.is_unicast_link_local(),
        },
        Err(_) => host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost"),
    }
}

/// The text of a failed request; a refused redirect says why.
pub(crate) fn error_text(e: &reqwest::Error) -> String {
    match std::error::Error::source(e) {
        Some(why) if e.is_redirect() => why.to_string(),
        _ => e.to_string(),
    }
}

fn parse_pem_certs(pem: &[u8]) -> Vec<Vec<u8>> {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    const END: &[u8] = b"-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = pem;
    while let Some(s) = rest.windows(BEGIN.len()).position(|w| w == BEGIN) {
        rest = &rest[s..];
        let Some(e) = rest.windows(END.len()).position(|w| w == END) else { break };
        let block_end = e + END.len();
        out.push(rest[..block_end].to_vec());
        rest = &rest[block_end..];
    }
    out
}

/// True when `a` and `b` share scheme, host, and effective port.
pub(crate) fn same_origin(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) => {
            a.scheme().eq_ignore_ascii_case(b.scheme())
                && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

/// Headers from the browser that are safe and useful to forward (F-10).
/// Forwards custom headers (`X-*`, `Client-ID`, `Sec-Fetch-*`, ...) while
/// blocking hop-by-hop/client-owned headers and stripping credentials
/// (`Cookie`, `Authorization`) on cross-origin requests.
pub(crate) fn forwardable(name: &str, cross_origin: bool) -> bool {
    let n = name.to_ascii_lowercase();
    if cross_origin && matches!(n.as_str(), "cookie" | "authorization" | "proxy-authorization") {
        return false;
    }
    !(matches!(
        n.as_str(),
        "host"
            | "connection"
            | "keep-alive"
            | "content-length"
            | "content-type"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "expect"
            | "range"
            | "if-range"
            | "if-match"
            | "if-none-match"
            | "if-modified-since"
            | "if-unmodified-since"
            | "accept-encoding"
            | "priority"
            | "proxy-authorization"
            | "proxy-connection"
            | "cache-control"
            | "pragma"
            | "referer"
    ) || n.starts_with(':')
        || n.starts_with("proxy-"))
}

pub(crate) fn request_with_origin(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    range: Option<(u64, Option<u64>)>,
    if_range: Option<&str>,
    origin_url: Option<&str>,
) -> RequestBuilder {
    request_full(client, "GET", url, headers, referrer, range, if_range, origin_url, None, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn request_full(
    client: &Client,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    range: Option<(u64, Option<u64>)>,
    if_range: Option<&str>,
    origin_url: Option<&str>,
    body: Option<&[u8]>,
    content_type: Option<&str>,
) -> RequestBuilder {
    let cross_origin = origin_url.is_some_and(|o| !same_origin(o, url));
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if !forwardable(k, cross_origin) {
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
    let is_post = method.eq_ignore_ascii_case("POST");
    if is_post
        && let Some(ct) = content_type.and_then(|c| HeaderValue::from_str(c).ok())
    {
        map.insert(CONTENT_TYPE, ct);
    }
    let m = if is_post { Method::POST } else { Method::GET };
    let mut rb = client.request(m, url).headers(map);
    if is_post {
        rb = rb.body(body.unwrap_or_default().to_vec());
    }
    rb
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

#[cfg(test)]
mod redirect_tests {
    use super::*;

    #[test]
    fn public_to_private_is_refused_and_private_stays_allowed() {
        let u = |s: &str| Url::parse(s).unwrap();
        let public = u("https://example.com/a");
        for bad in [
            "http://127.0.0.1/", "http://2130706433/", "http://localhost:8080/", "http://a.localhost./", "http://192.168.1.1/",
            "http://10.0.0.1/", "http://172.16.0.1/", "http://169.254.169.254/", "http://0.0.0.0/", "http://[::1]/",
            "http://[fe80::1]/", "http://[fd00::1]/", "http://[::ffff:192.168.1.1]/",
        ] {
            assert!(into_private(&public, &u(bad)), "{bad}");
        }
        for good in ["https://cdn.example.com/", "http://8.8.8.8/", "http://10.10.34.35/", "http://[2001:db8::1]/"] {
            assert!(!into_private(&public, &u(good)), "{good}");
        }
        assert!(!into_private(&u("http://192.168.1.2/a"), &u("http://192.168.1.3/b")));
    }
}
