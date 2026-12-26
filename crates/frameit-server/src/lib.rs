//! FrameIT v2 server.
//!
//! The binary in `main.rs` is a thin shell around [`router`]: everything that
//! answers HTTP lives here so the integration tests drive the real router with
//! `tower::ServiceExt::oneshot`, no socket needed.
#![forbid(unsafe_code)]

pub mod agents;
pub mod api_tokens;
pub mod assets;
pub mod auth;
pub mod config;
pub mod db;
pub mod downloader;
pub mod enrollment;
pub mod error;
pub mod events;
pub mod frames;
pub mod healthcheck;
pub mod hub;
mod input;
mod install;
pub mod kiosk;
pub mod legacy_import;
pub mod maintenance;
pub mod media;
pub mod net;
pub mod now_playing;
pub mod oidc;
pub mod password;
pub mod posters;
pub mod releases;
pub mod routes;
pub mod security;
pub mod selection;
pub mod session;
pub mod settings;
pub mod startup_lock;
pub mod state;
pub mod throttle;
pub mod time;
pub mod trailers;
mod upload;
mod web;
pub mod workers;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    middleware,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde_json::json;

pub use crate::state::AppState;

/// Version of the HTTP API. The Home Assistant integration reads it from
/// `/api/healthz` to tell a v2 server from a legacy one.
pub const API_VERSION: u32 = 2;

/// `<crate version>+<git short sha>`. CI passes the sha in as `FRAMEIT_GIT_SHA`
/// at build time; a local `cargo build` without it reports `+unknown`.
pub fn version() -> String {
    let sha = option_env!("FRAMEIT_GIT_SHA")
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    format!("{}+{sha}", env!("CARGO_PKG_VERSION"))
}

/// The state for `config` with the web build embedded at compile time.
pub async fn app_state(config: config::Config) -> Result<AppState, sqlx::Error> {
    AppState::new(config, Arc::new(assets::Embedded)).await
}

/// The whole application: `/api`, the two web apps, and the security headers
/// on every response, fallbacks included.
pub fn router(state: AppState) -> Router {
    let force_https = state.config.force_https;
    Router::new()
        .nest("/api", routes::api(state.clone()))
        .route("/", get(|| async { Redirect::temporary("/admin/") }))
        .route(
            "/install.sh",
            get(install::script).with_state(state.clone()),
        )
        .merge(web::routes(state.assets.clone()))
        .merge(media::routes(state.clone()))
        .fallback(not_found)
        // Outermost, after every route and the fallback, so nothing escapes it.
        .layer(middleware::from_fn_with_state(
            force_https,
            security::headers,
        ))
}

/// `GET /api/healthz`: liveness, including that the database answers.
pub async fn healthz(State(state): State<AppState>) -> Response {
    match sqlx::query("SELECT 1").execute(&state.db.read).await {
        Ok(_) => {
            Json(json!({ "ok": true, "api": API_VERSION, "version": version() })).into_response()
        }
        Err(e) => {
            tracing::error!("[health] database check failed: {e}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "api": API_VERSION, "detail": "database unavailable" })),
            )
                .into_response()
        }
    }
}

async fn not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "not found\n")
}
