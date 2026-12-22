//! Who is on the other end of a request.

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, request::Parts},
};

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
    // Several X-Forwarded-For headers are one list, in order (RFC 9110 5.3).
    let entries: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    if entries.len() < hops {
        return peer_ip();
    }
    match entries[entries.len() - hops].parse::<IpAddr>() {
        Ok(ip) => ip.to_string(),
        // Our own proxy wrote that entry, so garbage there is a config
        // problem; don't let it become a free-form throttle key.
        Err(_) => peer_ip(),
    }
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
    use super::client_ip;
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
}
