//! The one list of `/api` routes.
//!
//! Every API route is registered here, and only here, with its access level.
//! `Access::Admin` handlers take the [`crate::auth::Admin`] extractor as their
//! first argument. The integration test `route_coverage` walks [`api`] and
//! sends each `Admin` route an unauthenticated request, which must come back
//! 401 before its path or body is looked at; and it checks that every
//! `Access::Public` route is on its explicit allowlist (the Auth section of
//! Contract 2: healthz, auth/session, auth/setup, auth/login, agents/enroll,
//! agents/ws, agents/releases/*, kiosk/*, now-playing; and auth/oidc/*, #64). Making a new route
//! public therefore means changing that test too, which a reviewer sees.

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::Method,
    routing::{MethodRouter, delete, get, patch, post},
};

use crate::error::{api_method_not_allowed, api_not_found};
use crate::state::AppState;
use crate::{
    agents, api_tokens, auth, enrollment, frames, healthz, kiosk, now_playing, oidc, posters,
    settings, trailers,
};

/// Largest body the API reads, except on [`ApiRoute::upload`] routes. JSON
/// bodies need no more than a few KiB.
pub const API_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// No admin credential. Must be on the allowlist in `route_coverage`.
    Public,
    /// The handler takes `Admin` first.
    Admin,
}

pub struct ApiRoute {
    /// Relative to `/api`, in axum syntax (`/api-tokens/{id}`).
    pub path: &'static str,
    pub method: Method,
    pub access: Access,
    pub handler: MethodRouter<AppState>,
    /// Takes a file: the body limit is `MAX_UPLOAD_MB`, not [`API_BODY_LIMIT`].
    pub upload: bool,
}

impl ApiRoute {
    fn upload(mut self) -> Self {
        self.upload = true;
        self
    }
}

fn r(
    path: &'static str,
    method: Method,
    access: Access,
    handler: MethodRouter<AppState>,
) -> ApiRoute {
    ApiRoute {
        path,
        method,
        access,
        handler,
        upload: false,
    }
}

/// Every `/api` route. Keep one method per entry, so the coverage test can
/// call each one.
pub fn api_routes() -> Vec<ApiRoute> {
    use Access::{Admin, Public};
    vec![
        r("/healthz", Method::GET, Public, get(healthz)),
        // auth
        r("/auth/session", Method::GET, Public, get(auth::get_session)),
        r("/auth/setup", Method::POST, Public, post(auth::setup)),
        r("/auth/login", Method::POST, Public, post(auth::login)),
        // Public: how somebody without a session gets one from the provider.
        r("/auth/oidc/start", Method::GET, Public, get(oidc::start)),
        r(
            "/auth/oidc/callback",
            Method::GET,
            Public,
            get(oidc::callback),
        ),
        r("/auth/logout", Method::POST, Admin, post(auth::logout)),
        r(
            "/auth/password",
            Method::POST,
            Admin,
            post(auth::change_password),
        ),
        // API tokens
        r("/api-tokens", Method::GET, Admin, get(api_tokens::list)),
        r("/api-tokens", Method::POST, Admin, post(api_tokens::create)),
        r(
            "/api-tokens/{id}",
            Method::DELETE,
            Admin,
            delete(api_tokens::delete),
        ),
        // agents
        r(
            "/enrollment-tokens",
            Method::GET,
            Admin,
            get(enrollment::list),
        ),
        r(
            "/enrollment-tokens",
            Method::POST,
            Admin,
            post(enrollment::create),
        ),
        r(
            "/enrollment-tokens/{id}",
            Method::DELETE,
            Admin,
            delete(enrollment::delete),
        ),
        r(
            "/frames/{id}/agent/{method}",
            Method::POST,
            Admin,
            post(agents::relay),
        ),
        // Public: each checks its own credential, or serves nothing secret.
        r(
            "/agents/enroll",
            Method::POST,
            Public,
            post(enrollment::enroll),
        ),
        r("/agents/ws", Method::GET, Public, get(agents::ws)),
        r(
            "/agents/releases/manifest",
            Method::GET,
            Public,
            get(agents::manifest),
        ),
        r(
            "/agents/releases/linux/{arch}",
            Method::GET,
            Public,
            get(agents::download),
        ),
        // frames
        r("/frames", Method::GET, Admin, get(frames::list)),
        r(
            "/frames/apply-defaults",
            Method::POST,
            Admin,
            post(frames::apply_defaults),
        ),
        r("/frames/{id}", Method::GET, Admin, get(frames::get)),
        r("/frames/{id}", Method::PATCH, Admin, patch(frames::patch)),
        r(
            "/frames/{id}",
            Method::DELETE,
            Admin,
            delete(frames::delete),
        ),
        r(
            "/frames/{id}/command",
            Method::POST,
            Admin,
            post(frames::command),
        ),
        r(
            "/dashboard/summary",
            Method::GET,
            Admin,
            get(frames::dashboard_summary),
        ),
        // Public: `Kiosk`, their first argument, takes the frame token or an
        // admin.
        r(
            "/kiosk/{id}/config",
            Method::GET,
            Public,
            get(kiosk::config),
        ),
        r("/kiosk/{id}/next", Method::GET, Public, get(kiosk::next)),
        r(
            "/kiosk/{id}/events",
            Method::GET,
            Public,
            get(kiosk::events),
        ),
        // Public: checks its own bearer token.
        r(
            "/now-playing",
            Method::POST,
            Public,
            post(now_playing::webhook),
        )
        .upload(),
        // settings
        r("/settings", Method::GET, Admin, get(settings::get)),
        r("/settings", Method::PATCH, Admin, patch(settings::patch)),
        r(
            "/settings/now-playing-token",
            Method::POST,
            Admin,
            post(settings::regenerate_now_playing_token),
        ),
        r("/settings/oidc-test", Method::POST, Admin, post(oidc::test)),
        // posters
        r("/posters", Method::GET, Admin, get(posters::list)),
        r("/posters", Method::POST, Admin, post(posters::upload)).upload(),
        r(
            "/posters/reorder",
            Method::POST,
            Admin,
            post(posters::reorder),
        ),
        r("/posters/{id}", Method::PATCH, Admin, patch(posters::patch)),
        r(
            "/posters/{id}",
            Method::DELETE,
            Admin,
            delete(posters::delete),
        ),
        // trailers
        r("/trailers", Method::GET, Admin, get(trailers::list)),
        r("/trailers", Method::POST, Admin, post(trailers::add)),
        r(
            "/trailers/{id}",
            Method::PATCH,
            Admin,
            patch(trailers::patch),
        ),
        r(
            "/trailers/{id}",
            Method::DELETE,
            Admin,
            delete(trailers::delete),
        ),
        r(
            "/trailers/{id}/cache",
            Method::DELETE,
            Admin,
            delete(trailers::clear_cache),
        ),
    ]
}

/// The `/api` router built from [`api_routes`], to be nested at `/api`.
pub fn api(state: AppState) -> Router {
    let mut router = Router::new();
    for route in api_routes() {
        // The innermost DefaultBodyLimit wins, so this overrides the one below.
        let handler = if route.upload {
            route
                .handler
                .layer(DefaultBodyLimit::max(state.config.max_upload_bytes))
        } else {
            route.handler
        };
        router = router.route(route.path, handler);
    }
    router
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method_not_allowed)
        .layer(DefaultBodyLimit::max(API_BODY_LIMIT))
        .with_state(state)
}
