//! `frameit-server healthcheck`: the image's HEALTHCHECK.
//!
//! The runtime image may have no shell and no curl, so the binary checks
//! itself: one plain HTTP/1.1 GET of `/api/healthz` over loopback with std's
//! blocking socket, which keeps an HTTP client crate out of the server.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// Largest response read; healthz is well under 1 KiB.
const MAX_RESPONSE: u64 = 64 * 1024;

/// Where to reach a server bound to `bind`: a wildcard bind is reached over
/// loopback of the same address family, a specific address directly.
pub fn target(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

/// Ok when `GET /api/healthz` answers 200 with `"ok":true`.
pub fn check(addr: SocketAddr, timeout: Duration) -> Result<(), String> {
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect {addr}: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|e| e.to_string())?;
    let request = format!("GET /api/healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE)
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let status = text.lines().next().unwrap_or_default();
    if !(status.starts_with("HTTP/1.1 200 ") || status.starts_with("HTTP/1.0 200 ")) {
        return Err(format!("unexpected status: {status:?}"));
    }
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    let json: serde_json::Value =
        serde_json::from_str(body.trim()).map_err(|e| format!("body is not JSON: {e}"))?;
    if json.get("ok") != Some(&serde_json::Value::Bool(true)) {
        return Err(format!("not ok: {body}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn wildcard_binds_are_checked_over_loopback() {
        let t = |s: &str| target(s.parse().unwrap()).to_string();
        assert_eq!(t("0.0.0.0:5000"), "127.0.0.1:5000");
        assert_eq!(t("[::]:5000"), "[::1]:5000");
        assert_eq!(t("10.1.2.3:80"), "10.1.2.3:80");
    }
}
