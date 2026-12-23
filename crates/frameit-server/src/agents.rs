//! The agents' HTTP side (Contract 2): the WebSocket handshake, the admin
//! relay `POST /api/frames/{id}/agent/{method}`, and the release downloads.
//! The connections themselves are in [`crate::hub`].

use std::convert::Infallible;
use std::time::Duration;

use axum::{
    Json,
    body::Body,
    extract::{
        State,
        ws::{WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use frameit_proto::{Call, CallError, ErrorCode, Method, ReleaseManifest, parse_agent_bearer};
use futures_util::stream;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::auth::{Admin, bearer};
use crate::error::{ApiError, ApiPath, ApiResult, OptionalJson};
use crate::hub::{AgentStream, HubError, MAX_MESSAGE, Peer, StreamEvent};
use crate::net::{ClientIp, base_url};
use crate::session::credential_hash;
use crate::state::AppState;

/// How long a streaming relay waits for the agent's first word before it
/// commits to a 200. Long enough for a refusal (`busy`) to become a proper
/// error status, short enough that a silent apt doesn't look like a hang.
const FIRST_EVENT_WAIT: Duration = Duration::from_secs(2);

// ── WebSocket handshake ─────────────────────────────────────────────────────

/// `GET /api/agents/ws`. The credential is checked before the upgrade: a
/// caller without one gets a 401 and never a WebSocket.
pub async fn ws(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    let upgrade = upgrade.map_err(|e| ApiError::new(e.status(), e.body_text()))?;
    let Some((frame_id, agent_id, secret_hash)) = authenticate(&state, &headers).await? else {
        tracing::warn!("[security] agent connection from {ip} refused: bad credential");
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "agent credential rejected",
        ));
    };
    let base = base_url(&headers, &state.config).ok_or_else(|| {
        ApiError::bad_request("cannot tell this server's address from the Host header")
    })?;
    let token = state.keys.frame_token(frame_id);
    let peer = Peer {
        frame_id,
        agent_id,
        secret_hash,
        ip,
        kiosk_url: format!("{base}/kiosk/?frame={frame_id}#t={token}"),
    };
    Ok(upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(async move |socket| state.hub.serve(&state.db, socket, peer).await))
}

/// The frame, agent id and stored secret hash behind `Bearer
/// <agent_id>.<secret>`. The lookup is by agent id, which isn't secret; the
/// secret's hash is compared in constant time.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
) -> ApiResult<Option<(i64, uuid::Uuid, String)>> {
    let Some((agent_id, secret)) = bearer(headers).and_then(parse_agent_bearer) else {
        return Ok(None);
    };
    let row: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, agent_secret_hash FROM frame \
         WHERE agent_id = ? AND agent_secret_hash IS NOT NULL",
    )
    .bind(agent_id.to_string())
    .fetch_optional(&state.db.read)
    .await?;
    Ok(row.and_then(|(frame_id, stored)| {
        let sent = credential_hash(secret);
        bool::from(stored.as_bytes().ct_eq(sent.as_bytes())).then_some((frame_id, agent_id, stored))
    }))
}

// ── The admin relay ─────────────────────────────────────────────────────────

fn code_name(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::BadParams => "bad_params",
        ErrorCode::UnknownMethod => "unknown_method",
        ErrorCode::Failed => "failed",
        ErrorCode::Timeout => "timeout",
        ErrorCode::Busy => "busy",
    }
}

impl From<HubError> for ApiError {
    fn from(e: HubError) -> Self {
        let detail = e.to_string();
        match e {
            HubError::Offline => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, detail),
            HubError::Timeout => ApiError::new(StatusCode::GATEWAY_TIMEOUT, detail),
            HubError::Agent { code, .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, detail).with_code(code_name(code))
            }
        }
    }
}

impl From<CallError> for ApiError {
    fn from(e: CallError) -> Self {
        let status = match e {
            CallError::UnknownMethod => StatusCode::NOT_FOUND,
            CallError::BadParams(_) => StatusCode::BAD_REQUEST,
        };
        ApiError::new(status, e.message()).with_code(code_name(e.code()))
    }
}

/// `POST /api/frames/{id}/agent/{method}`: the JSON body is the method's
/// params, and may be left out when there are none. The method and params are
/// checked with the same code the agent uses, so nothing the contract doesn't
/// know ever reaches a Pi.
pub async fn relay(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath((frame_id, method)): ApiPath<(i64, String)>,
    OptionalJson(params): OptionalJson<Value>,
) -> ApiResult<Response> {
    let params = params.unwrap_or(Value::Null);
    let no_params = params.is_null() || params.as_object().is_some_and(|o| o.is_empty());
    // An update without params means "this server's build", which can only be
    // filled in once the agent's architecture is known.
    let call = if method == Method::AgentUpdate.as_str() && no_params {
        None
    } else {
        Some(Call::parse(&method, params)?)
    };
    let frame: Option<i64> = sqlx::query_scalar("SELECT id FROM frame WHERE id = ?")
        .bind(frame_id)
        .fetch_optional(&state.db.read)
        .await?;
    if frame.is_none() {
        return Err(ApiError::not_found("frame not found"));
    }
    let call = match call {
        Some(c) => c,
        None => bundled_update(&state, frame_id)?,
    };
    if call.method().is_streaming() {
        return stream_response(state.hub.stream(frame_id, call)?).await;
    }
    let result = state.hub.call(frame_id, call).await?;
    Ok(Json(json!({ "result": result })).into_response())
}

/// `agent.update` to the build this server carries for the agent's arch.
fn bundled_update(state: &AppState, frame_id: i64) -> Result<Call, HubError> {
    let arch = state.hub.arch(frame_id).ok_or(HubError::Offline)?;
    let params = state
        .releases
        .update_params(arch)
        .ok_or_else(|| HubError::Agent {
            code: ErrorCode::Failed,
            message: format!("this server has no agent build for {}", arch.platform()),
        })?;
    Ok(Call::AgentUpdate(params))
}

/// The output as `text/plain`, line by line. The status has long been sent
/// when the command ends, so the last line says how it went: `[frameit] exit
/// code N`, or `[frameit] error: ...`. When the client goes away, the body is
/// dropped, and the stream with it, which sends `cancel`.
async fn stream_response(mut output: AgentStream) -> ApiResult<Response> {
    let first = match tokio::time::timeout(FIRST_EVENT_WAIT, output.next()).await {
        Ok(StreamEvent::End(Err(e))) => return Err(e.into()),
        Ok(event) => Some(event),
        Err(_) => None,
    };
    let body = stream::unfold(Some((output, first)), async |state| {
        let (mut output, first) = state?;
        let event = match first {
            Some(e) => e,
            None => output.next().await,
        };
        Some(match event {
            StreamEvent::Line(line) => (Ok::<_, Infallible>(line), Some((output, None))),
            StreamEvent::End(Ok(code)) => (Ok(format!("[frameit] exit code {code}\n")), None),
            StreamEvent::End(Err(e)) => (Ok(format!("[frameit] error: {e}\n")), None),
        })
    });
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        ),
        // nginx would otherwise collect the output and deliver it in one go.
        (
            header::HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        ),
    ];
    Ok((headers, Body::from_stream(body)).into_response())
}

// ── Releases ────────────────────────────────────────────────────────────────

pub async fn manifest(State(state): State<AppState>) -> Json<ReleaseManifest> {
    Json(state.releases.manifest())
}

pub async fn download(
    State(state): State<AppState>,
    ApiPath(arch): ApiPath<String>,
) -> ApiResult<Response> {
    let bytes = state
        .releases
        .binary(&arch)
        .ok_or_else(|| ApiError::not_found("no agent build for this architecture"))?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}
