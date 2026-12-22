//! Configuration from the environment.

use std::net::SocketAddr;

pub const DEFAULT_BIND: &str = "0.0.0.0:5000";

/// The listen address: `FRAMEIT_BIND`, default `0.0.0.0:5000`.
pub fn bind_addr() -> Result<SocketAddr, String> {
    parse_bind(std::env::var("FRAMEIT_BIND").ok().as_deref())
}

pub fn parse_bind(value: Option<&str>) -> Result<SocketAddr, String> {
    let raw = match value {
        Some(v) if !v.trim().is_empty() => v.trim(),
        _ => DEFAULT_BIND,
    };
    raw.parse()
        .map_err(|_| format!("FRAMEIT_BIND={raw:?} is not an address like 0.0.0.0:5000"))
}

#[cfg(test)]
mod tests {
    use super::parse_bind;

    #[test]
    fn default_and_explicit() {
        assert_eq!(parse_bind(None).unwrap().to_string(), "0.0.0.0:5000");
        assert_eq!(parse_bind(Some(" ")).unwrap().to_string(), "0.0.0.0:5000");
        assert_eq!(
            parse_bind(Some("[::1]:8080")).unwrap().to_string(),
            "[::1]:8080"
        );
        assert!(parse_bind(Some("localhost")).is_err());
    }
}
