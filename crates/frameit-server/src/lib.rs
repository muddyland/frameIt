//! FrameIT v2 server.
//!
//! The binary in `main.rs` is a thin shell around [`router`]: everything that
//! answers HTTP lives here so the integration tests drive the real router with
//! `tower::ServiceExt::oneshot`, no socket needed.
#![forbid(unsafe_code)]

pub mod assets;
pub mod config;
pub mod healthcheck;
mod web;

use std::sync::Arc;

use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Redirect},
    routing::get,
};
use serde_json::{Value, json};

use crate::assets::AssetSource;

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

/// The router with the web build that was embedded at compile time.
pub fn app() -> Router {
    router(Arc::new(assets::Embedded))
}

/// The router serving `assets` as the web UI. Tests pass an in-memory source.
pub fn router(assets: Arc<dyn AssetSource>) -> Router {
    let api = Router::new()
        .route("/healthz", get(healthz))
        // Unknown API paths get a JSON 404, never the SPA's index.html: a
        // client calling a misspelled endpoint must not see a 200 with HTML.
        .fallback(api_not_found);

    Router::new()
        .nest("/api", api)
        .route("/", get(|| async { Redirect::temporary("/admin/") }))
        .merge(web::routes(assets))
        .fallback(not_found)
}

async fn healthz() -> Json<Value> {
    Json(json!({ "ok": true, "api": API_VERSION, "version": version() }))
}

async fn api_not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "detail": "not found" })),
    )
}

async fn not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "not found\n")
}
