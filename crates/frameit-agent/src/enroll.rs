//! `frameit-agent enroll`: trade the one-time token for an agent id and
//! secret, and store them in `state.json`.

use std::time::Duration;

use frameit_proto::{EnrollRequest, EnrollResponse, ErrorDetail};

use crate::config::{self, Paths, State};

#[derive(Debug)]
pub enum EnrollError {
    /// The server refused the token (401).
    Rejected(String),
    Other(String),
}

impl std::fmt::Display for EnrollError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnrollError::Rejected(d) => write!(f, "the server refused the enrollment token: {d}"),
            EnrollError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for EnrollError {}

/// Enrolls with `server` using `token` and writes `state.json` (0600). The
/// token is never logged and never stored: once spent it is worthless, and
/// the secret replaces it.
///
/// Re-enrolling over an existing state file replaces it; the server issues a
/// new agent id and secret and the old secret stops working, which is the
/// point of re-running the installer.
pub async fn enroll(
    http: &reqwest::Client,
    paths: &Paths,
    server: &str,
    token: &str,
    hostname: String,
) -> Result<State, EnrollError> {
    let server = config::parse_server_url(server).map_err(EnrollError::Other)?;
    let req = EnrollRequest {
        token: token.trim().to_owned(),
        hostname,
        arch: crate::version::arch(),
        version: crate::version::version(),
    };
    req.validate().map_err(|e| EnrollError::Other(e.0))?;
    let url = config::server_endpoint(&server, "/api/agents/enroll");
    let resp = http
        .post(url)
        .json(&req)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| EnrollError::Other(format!("cannot reach {server}: {e}")))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        let detail = resp
            .json::<ErrorDetail>()
            .await
            .map(|d| d.detail)
            .unwrap_or_else(|_| "invalid or expired token".into());
        return Err(EnrollError::Rejected(detail.chars().take(200).collect()));
    }
    if !status.is_success() {
        return Err(EnrollError::Other(format!(
            "enroll failed: HTTP {}",
            status.as_u16()
        )));
    }
    let body: EnrollResponse = resp
        .json()
        .await
        .map_err(|e| EnrollError::Other(format!("unexpected enroll response: {e}")))?;
    body.validate()
        .map_err(|e| EnrollError::Other(format!("unexpected enroll response: {e}")))?;
    let state = State {
        agent_id: body.agent_id,
        frame_id: body.frame_id,
        secret: body.secret,
        server_url: server.as_str().trim_end_matches('/').to_owned(),
    };
    config::ensure_private_dir(&paths.state_dir)
        .map_err(|e| EnrollError::Other(format!("{}: {e}", paths.state_dir.display())))?;
    state
        .save(&paths.state_file())
        .map_err(|e| EnrollError::Other(format!("{}: {e}", paths.state_file().display())))?;
    tracing::info!(agent_id = %state.agent_id, frame_id = state.frame_id, "enrolled");
    Ok(state)
}
