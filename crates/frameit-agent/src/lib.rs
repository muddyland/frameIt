//! FrameIT Pi agent (Contract 1 in dev-projects/frameit#1).
//!
//! The agent dials out to the server over one WebSocket and never listens on
//! a port. It answers a fixed set of methods, each of which runs a fixed
//! command through [`exec`]. `main.rs` is only the CLI around this library, so
//! the integration tests drive the same code the Pis run.
#![forbid(unsafe_code)]

pub mod config;
pub mod conn;
pub mod enroll;
pub mod exec;
pub mod methods;
pub mod tls;
pub mod update;
pub mod version;

use std::time::Duration;

/// HTTP client for enroll and updates: the agent's TLS config, no proxy (the
/// WebSocket can't use one either, so both paths behave the same), and no
/// redirects, so a response can never send the agent to another origin.
pub fn http_client(tls: &rustls::ClientConfig) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_preconfigured_tls(tls.clone())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .user_agent(format!("frameit-agent/{}", version::version()))
        .build()
        .map_err(|e| format!("HTTP client: {e}"))
}
