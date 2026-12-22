//! Who is on the other end of a request.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, header, request::Parts},
};

use crate::config::Config;
use crate::state::AppState;

/// The client address for throttling and logs.
///
/// With `hops` trusted reverse proxies in front, each appends the address it
/// received the request from to `X-Forwarded-For`, so the client is the
/// `hops`-th entry from the right. Entries further left are whatever the
/// client chose to send and are never used. `X-Real-IP` and friends are never
/// read either. With `hops = 0`, or a header with too few entries (a request
/// that didn't come through the proxy), it is the TCP peer, the same fallback
/// werkzeug's ProxyFix uses.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, hops: usize) -> String {
    let peer_ip = || peer.map_or_else(|| "unknown".to_owned(), |p| p.ip().to_string());
    if hops == 0 {
        return peer_ip();
    }
    match trusted_entry(headers, "x-forwarded-for", hops).map(str::parse::<IpAddr>) {
        Some(Ok(ip)) => ip.to_string(),
        // Our own proxy wrote that entry, so garbage there is a config
        // problem; don't let it become a free-form throttle key.
        Some(Err(_)) | None => peer_ip(),
    }
}

/// The `hops`-th entry from the right of an `X-Forwarded-*` header: the one
/// the outermost trusted proxy wrote. `None` with no trusted proxy, or with
/// fewer entries than proxies.
fn trusted_entry<'a>(headers: &'a HeaderMap, name: &str, hops: usize) -> Option<&'a str> {
    // Several headers of one name are one list, in order (RFC 9110 5.3).
    let entries: Vec<&str> = headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let i = entries.len().checked_sub(hops)?;
    entries.get(i).copied()
}

/// `scheme://host[:port]` as the client sees this server, without a trailing
/// slash: `X-Forwarded-Proto` and `X-Forwarded-Host` from the trusted proxy,
/// else `Host` and plain http. `FORCE_HTTPS` always means https.
///
/// The result goes into a command an admin pastes into a root shell and into
/// the kiosk URL, so a host with anything but letters, digits, `.`, `-`, `_`
/// and a port (or a bracketed IPv6 address) gives `None`.
pub fn base_url(headers: &HeaderMap, config: &Config) -> Option<String> {
    base_url_with(headers, config.trusted_proxy_hops, config.force_https)
}

fn base_url_with(headers: &HeaderMap, hops: usize, force_https: bool) -> Option<String> {
    let https = force_https
        || trusted_entry(headers, "x-forwarded-proto", hops)
            // On a WebSocket handshake Traefik sends `wss` for what it calls
            // `https` on any other request.
            .is_some_and(|p| ["https", "wss"].iter().any(|s| p.eq_ignore_ascii_case(s)));
    let host = trusted_entry(headers, "x-forwarded-host", hops)
        .or_else(|| headers.get(header::HOST)?.to_str().ok())?;
    let scheme = if https { "https" } else { "http" };
    is_plain_host(host).then(|| format!("{scheme}://{host}"))
}

fn is_plain_host(host: &str) -> bool {
    let (name, port) = match host.strip_prefix('[') {
        Some(rest) => {
            let Some((ip, after)) = rest.split_once(']') else {
                return false;
            };
            if ip.parse::<Ipv6Addr>().is_err() {
                return false;
            }
            match after.strip_prefix(':') {
                Some(port) => ("v6", Some(port)),
                None if after.is_empty() => ("v6", None),
                None => return false,
            }
        }
        None => match host.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        },
    };
    // A leading dash would read as an option in a shell command.
    !name.is_empty()
        && name.len() <= 253
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && port.is_none_or(|p| {
            p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0)
        })
}

/// The request's [`client_ip`] under the configured `TRUSTED_PROXY_HOPS`. The
/// TCP peer comes from axum's `ConnectInfo`, which `main` installs; tests may
/// insert it by hand or leave it out.
#[derive(Debug, Clone)]
pub struct ClientIp(pub String);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        Ok(Self(client_ip(
            &parts.headers,
            peer,
            state.config.trusted_proxy_hops,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::{base_url_with, client_ip};
    use axum::http::{HeaderMap, HeaderValue};

    fn h(values: &[&str]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for v in values {
            m.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn counts_hops_from_the_right_only() {
        let peer = Some("10.0.0.1:5000".parse().unwrap());
        // A client-forged left entry is ignored; our proxy's entry is used.
        assert_eq!(client_ip(&h(&["6.6.6.6, 1.2.3.4"]), peer, 1), "1.2.3.4");
        assert_eq!(client_ip(&h(&["6.6.6.6, 1.2.3.4"]), peer, 2), "6.6.6.6");
        // Separate headers concatenate in order.
        assert_eq!(client_ip(&h(&["6.6.6.6", "1.2.3.4"]), peer, 1), "1.2.3.4");
        // Too few entries, no header, or hops = 0: the TCP peer.
        assert_eq!(client_ip(&h(&["1.2.3.4"]), peer, 2), "10.0.0.1");
        assert_eq!(client_ip(&h(&[]), peer, 1), "10.0.0.1");
        assert_eq!(client_ip(&h(&["1.2.3.4"]), peer, 0), "10.0.0.1");
        // Garbage in the trusted slot falls back to the peer.
        assert_eq!(client_ip(&h(&["junk"]), peer, 1), "10.0.0.1");
        assert_eq!(client_ip(&h(&["::1"]), None, 1), "::1");
        assert_eq!(client_ip(&h(&[]), None, 1), "unknown");
    }

    fn hm(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(*k, HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn base_url_trusts_only_the_configured_proxies() {
        let direct = hm(&[("host", "frames.lan:5000")]);
        assert_eq!(
            base_url_with(&direct, 1, false).as_deref(),
            Some("http://frames.lan:5000")
        );
        assert_eq!(
            base_url_with(&direct, 1, true).as_deref(),
            Some("https://frames.lan:5000")
        );
        let proxied = hm(&[
            ("host", "127.0.0.1:5000"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "evil.example, frames.example"),
        ]);
        assert_eq!(
            base_url_with(&proxied, 1, false).as_deref(),
            Some("https://frames.example")
        );
        // No trusted proxy: the client wrote those headers itself.
        assert_eq!(
            base_url_with(&proxied, 0, false).as_deref(),
            Some("http://127.0.0.1:5000")
        );
        assert_eq!(base_url_with(&hm(&[]), 1, false), None);
        for (proto, scheme) in [
            ("wss", "https"),
            ("WSS", "https"),
            ("HTTPS", "https"),
            ("ws", "http"),
            ("http", "http"),
            ("wss, http", "http"),
        ] {
            let got = base_url_with(
                &hm(&[("host", "a"), ("x-forwarded-proto", proto)]),
                1,
                false,
            );
            assert_eq!(got, Some(format!("{scheme}://a")), "{proto}");
        }
    }

    #[test]
    fn base_url_refuses_hosts_a_shell_would_interpret() {
        for good in ["a", "10.0.0.5", "my_pi.local:80", "[::1]", "[fe80::1]:5000"] {
            assert!(
                base_url_with(&hm(&[("host", good)]), 0, false).is_some(),
                "{good}"
            );
        }
        for bad in [
            "", "a;reboot", "a$(id)", "a`id`", "a b", "u@a", "a/x", "a'", "-o", "a:", "a:0",
            "a:99999", "a:80:80", "a:+80", "[::1", "[zz]", "[::1]x", "[::1]:", "::1",
        ] {
            assert_eq!(
                base_url_with(&hm(&[("host", bad)]), 0, false),
                None,
                "{bad:?}"
            );
        }
    }
}
