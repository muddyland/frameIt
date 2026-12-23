//! Agent enrollment: the one-time tokens (`/api/enrollment-tokens`) and the
//! endpoint that trades one for a frame's credential (`/api/agents/enroll`).
//!
//! Threat: whoever holds a valid token gets an agent credential, and with a
//! bound token takes over that frame. So a token is 32 random bytes, works
//! once, expires after 24 hours, is shown once and is stored only as its
//! sha256. Spending it is a single UPDATE that also checks that it is unspent
//! and unexpired, so two Pis racing with one token can't both win. The agent
//! secret is 32 random bytes too, returned once and stored as sha256; that much
//! entropy needs no slow hash. Attempts are limited per client address, on a
//! limiter of their own: sharing the login one would let failed enrolls lock an
//! admin out.
//!
//! Not covered: somebody who reads the install command before it is used. The
//! token list shows when and for which frame a token was spent, and an unused
//! one can be revoked.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use frameit_proto::{EnrollRequest, EnrollResponse, PROTOCOL};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::Admin;
use crate::config::hex;
use crate::error::{ApiError, ApiJson, ApiPath, ApiResult, OptionalJson};
use crate::net::{ClientIp, base_url};
use crate::session::{credential_hash, random_b64};
use crate::state::AppState;
use crate::time::{now, rfc3339, rfc3339_opt};

pub const TOKEN_LIFETIME_SECONDS: i64 = 24 * 60 * 60;

#[derive(sqlx::FromRow)]
struct TokenRow {
    id: i64,
    created_at: i64,
    expires_at: i64,
    used_at: Option<i64>,
    frame_id: Option<i64>,
}

fn token_json(t: &TokenRow) -> Value {
    json!({
        "id": t.id,
        "created_at": rfc3339(t.created_at),
        "expires_at": rfc3339(t.expires_at),
        "used_at": rfc3339_opt(t.used_at),
        "frame_id": t.frame_id,
    })
}

pub async fn list(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<TokenRow> = sqlx::query_as(
        "SELECT id, created_at, expires_at, used_at, frame_id FROM enrollment_token \
         ORDER BY id DESC",
    )
    .fetch_all(&state.db.read)
    .await?;
    Ok(Json(Value::Array(rows.iter().map(token_json).collect())))
}

/// Unknown fields are refused: a misspelt `frame_id` would otherwise quietly
/// make a token that creates a new frame.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    frame_id: Option<i64>,
}

pub async fn create(
    _admin: Admin,
    State(state): State<AppState>,
    headers: HeaderMap,
    OptionalJson(body): OptionalJson<CreateBody>,
) -> ApiResult<Response> {
    let base = base_url(&headers, &state.config).ok_or_else(|| {
        ApiError::bad_request("cannot tell this server's address from the Host header")
    })?;
    let frame_id = body.unwrap_or_default().frame_id;
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(ApiError::internal)?;
    let token = hex(&raw);
    let t = now();
    // A bound token selects its frame, so a frame deleted meanwhile is a 404
    // and not a foreign-key error.
    let sql = if frame_id.is_some() {
        "INSERT INTO enrollment_token (token_hash, created_at, expires_at, frame_id) \
         SELECT ?, ?, ?, id FROM frame WHERE id = ? \
         RETURNING id, created_at, expires_at, used_at, frame_id"
    } else {
        "INSERT INTO enrollment_token (token_hash, created_at, expires_at, frame_id) \
         VALUES (?, ?, ?, ?) \
         RETURNING id, created_at, expires_at, used_at, frame_id"
    };
    let row: TokenRow = sqlx::query_as(sql)
        .bind(credential_hash(&token))
        .bind(t)
        .bind(t + TOKEN_LIFETIME_SECONDS)
        .bind(frame_id)
        .fetch_optional(&state.db.write)
        .await?
        .ok_or_else(|| ApiError::not_found("frame not found"))?;
    tracing::info!("[security] enrollment token {} created", row.id);
    let mut body = token_json(&row);
    body["install_command"] = Value::String(install_command(&base, &token));
    body["token"] = Value::String(token);
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// Download, then run, as in legacy: what runs as root is a file that can be
/// read first, not whatever answered the request. `base` comes from
/// [`base_url`], which lets nothing through that a shell would interpret.
fn install_command(base: &str, token: &str) -> String {
    format!(
        "curl -fsSL {base}/install.sh -o frameit-install.sh && \
         sudo bash frameit-install.sh --server {base} --token {token}"
    )
}

pub async fn delete(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<Value>> {
    let done = sqlx::query("DELETE FROM enrollment_token WHERE id = ? AND used_at IS NULL")
        .bind(id)
        .execute(&state.db.write)
        .await?
        .rows_affected();
    if done == 0 {
        let used: Option<i64> = sqlx::query_scalar("SELECT id FROM enrollment_token WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db.read)
            .await?;
        return Err(match used {
            Some(_) => ApiError::bad_request("a token that has been used can't be revoked"),
            None => ApiError::not_found("enrollment token not found"),
        });
    }
    tracing::info!("[security] enrollment token {id} revoked");
    Ok(Json(json!({ "ok": true })))
}

fn invalid_token() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid or expired token")
}

/// `POST /api/agents/enroll`. The token is the credential, so there is no
/// admin here.
pub async fn enroll(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<EnrollRequest>,
) -> ApiResult<Json<EnrollResponse>> {
    state.enroll_throttle.begin(&ip).map_err(|secs| {
        tracing::warn!("[security] enroll attempts from {ip} are locked out");
        ApiError {
            retry_after: Some(secs),
            ..ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too many enrollment attempts; try again later",
            )
        }
    })?;
    // One answer for every bad token, malformed ones included.
    if req.token.len() != 64 || !req.token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid_token());
    }
    // Before the token is spent: a bad hostname mustn't cost the user a token.
    req.validate().map_err(|e| ApiError::bad_request(e.0))?;

    let agent_id = Uuid::new_v4();
    let secret = random_b64(32);
    let t = now();
    let mut tx = state.db.write.begin().await?;
    let spent: Option<(i64, Option<i64>)> = sqlx::query_as(
        "UPDATE enrollment_token SET used_at = ? \
         WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? RETURNING id, frame_id",
    )
    .bind(t)
    .bind(credential_hash(&req.token))
    .bind(t)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((token_id, bound_to)) = spent else {
        tracing::warn!("[security] enroll from {ip} refused: invalid or expired token");
        return Err(invalid_token());
    };
    let frame_id: i64 = match bound_to {
        // The frame keeps its id and settings; only the agent is new.
        Some(frame_id) => {
            sqlx::query_scalar(
                "UPDATE frame SET name = COALESCE(NULLIF(name, ''), ?), ip = ?, agent_id = ?, \
                 agent_secret_hash = ?, agent_version = ?, agent_arch = ?, agent_hostname = ? \
                 WHERE id = ? RETURNING id",
            )
            .bind(&req.hostname)
            .bind(&ip)
            .bind(agent_id.to_string())
            .bind(credential_hash(&secret))
            .bind(&req.version)
            .bind(req.arch.as_str())
            .bind(&req.hostname)
            .bind(frame_id)
            .fetch_one(&mut *tx)
            .await?
        }
        // The legacy rule for the defaults: the pinned item only comes along
        // when the default mode is pinned.
        None => {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO frame (name, ip, agent_id, agent_secret_hash, agent_version, \
                 agent_arch, agent_hostname, rotation, interval_seconds, content_mode, \
                 pinned_type, pinned_id) \
                 SELECT ?, ?, ?, ?, ?, ?, ?, default_rotation, default_interval_seconds, \
                 default_content_mode, \
                 CASE default_content_mode WHEN 'pinned' THEN default_pinned_type END, \
                 CASE default_content_mode WHEN 'pinned' THEN default_pinned_id END \
                 FROM settings WHERE id = 1 RETURNING id",
            )
            .bind(&req.hostname)
            .bind(&ip)
            .bind(agent_id.to_string())
            .bind(credential_hash(&secret))
            .bind(&req.version)
            .bind(req.arch.as_str())
            .bind(&req.hostname)
            .fetch_one(&mut *tx)
            .await?;
            // So the token list shows which frame it became.
            sqlx::query("UPDATE enrollment_token SET frame_id = ? WHERE id = ?")
                .bind(id)
                .bind(token_id)
                .execute(&mut *tx)
                .await?;
            id
        }
    };
    tx.commit().await?;
    // The old secret has just stopped working; so must a connection that was
    // opened with it.
    state.hub.disconnect(frame_id);
    state.enroll_throttle.clear(&ip);
    tracing::info!(
        "[security] frame {frame_id}: agent {agent_id} enrolled from {ip} with token {token_id}"
    );
    Ok(Json(EnrollResponse {
        agent_id,
        frame_id,
        secret,
        protocol: PROTOCOL,
    }))
}
