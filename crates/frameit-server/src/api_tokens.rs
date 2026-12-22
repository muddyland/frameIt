//! Admin API tokens: `GET/POST/DELETE /api/api-tokens`.
//!
//! For scripts and the Home Assistant integration: `Authorization: Bearer
//! <token>`, full admin scope, CSRF-exempt. The token is 32 random bytes,
//! base64url, with a `fit_` prefix so a leaked one is recognisable in logs or
//! a secret scanner. Only its sha256 is stored, and the plain value is
//! returned once, by POST. A database leak therefore leaks no usable token;
//! the 256-bit token needs no slow hash. Deleting a token revokes it at once.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::Admin;
use crate::error::{ApiError, ApiJson, ApiPath, ApiResult};
use crate::session::{credential_hash, random_b64};
use crate::state::AppState;
use crate::time::{now, rfc3339, rfc3339_opt};

pub const TOKEN_PREFIX: &str = "fit_";
/// Characters of the token kept in `prefix` for display: `fit_` plus 4.
const DISPLAY_PREFIX_LEN: usize = 8;
pub const MAX_NAME_LENGTH: usize = 64;
/// `last_used_at` is written at most this often per token, so a busy script
/// doesn't turn every read request into a database write.
const LAST_USED_RESOLUTION: i64 = 60;

/// The token's id if `token` is a live API token. Updates `last_used_at`
/// (coarsely). The lookup is by sha256, an indexed equality: comparing hashes
/// of a 256-bit secret leaks nothing useful through timing.
pub async fn authenticate(state: &AppState, token: &str) -> ApiResult<Option<i64>> {
    if !token.starts_with(TOKEN_PREFIX) || token.len() > 128 {
        return Ok(None);
    }
    let hash = credential_hash(token);
    let row: Option<(i64, Option<i64>)> =
        sqlx::query_as("SELECT id, last_used_at FROM api_token WHERE token_hash = ?")
            .bind(&hash)
            .fetch_optional(&state.db.read)
            .await?;
    let Some((id, last_used)) = row else {
        return Ok(None);
    };
    let t = now();
    if last_used.is_none_or(|u| t - u >= LAST_USED_RESOLUTION) {
        sqlx::query("UPDATE api_token SET last_used_at = ? WHERE id = ?")
            .bind(t)
            .bind(id)
            .execute(&state.db.write)
            .await?;
    }
    Ok(Some(id))
}

#[derive(sqlx::FromRow)]
struct TokenRow {
    id: i64,
    name: String,
    prefix: String,
    created_at: i64,
    last_used_at: Option<i64>,
}

fn token_json(t: &TokenRow) -> Value {
    json!({
        "id": t.id,
        "name": t.name,
        "prefix": t.prefix,
        "created_at": rfc3339(t.created_at),
        "last_used_at": rfc3339_opt(t.last_used_at),
    })
}

pub async fn list(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<TokenRow> = sqlx::query_as(
        "SELECT id, name, prefix, created_at, last_used_at FROM api_token ORDER BY id",
    )
    .fetch_all(&state.db.read)
    .await?;
    Ok(Json(Value::Array(rows.iter().map(token_json).collect())))
}

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
}

pub async fn create(
    _admin: Admin,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<Response> {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::bad_request("'name' is required"));
    }
    if name.chars().count() > MAX_NAME_LENGTH {
        return Err(ApiError::bad_request(format!(
            "'name' must be at most {MAX_NAME_LENGTH} characters"
        )));
    }
    let token = format!("{TOKEN_PREFIX}{}", random_b64(32));
    let prefix = &token[..DISPLAY_PREFIX_LEN];
    let row: TokenRow = sqlx::query_as(
        "INSERT INTO api_token (name, token_hash, prefix, created_at) VALUES (?, ?, ?, ?) \
         RETURNING id, name, prefix, created_at, last_used_at",
    )
    .bind(&name)
    .bind(credential_hash(&token))
    .bind(prefix)
    .bind(now())
    .fetch_one(&state.db.write)
    .await?;
    tracing::info!("[security] API token {} ({name:?}) created", row.id);
    let mut body = token_json(&row);
    body["token"] = Value::String(token);
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

pub async fn delete(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<Value>> {
    let done = sqlx::query("DELETE FROM api_token WHERE id = ?")
        .bind(id)
        .execute(&state.db.write)
        .await?
        .rows_affected();
    if done == 0 {
        return Err(ApiError::not_found("API token not found"));
    }
    tracing::info!("[security] API token {id} revoked");
    Ok(Json(json!({ "ok": true })))
}
