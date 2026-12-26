//! Every `/api` route is either on the explicit public allowlist or rejects
//! an unauthenticated request with 401, proven by calling it.
//!
//! The allowlist is the Auth section of Contract 2 (dev-projects/frameit#1), and
//! the two routes a sign-in through an OIDC provider goes through (#64).
//! A route that should be public must be added here, in review, on purpose.

mod common;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::TestServer;
use frameit_server::routes::{Access, api_routes};

/// `/api`-relative paths (or prefixes ending in `/`) that need no admin.
const PUBLIC: &[&str] = &[
    "/healthz",
    "/auth/session",
    "/auth/setup",
    "/auth/login",
    "/auth/oidc/start",
    "/auth/oidc/callback",
    "/agents/enroll",
    "/agents/ws",
    "/agents/releases/",
    "/kiosk/",
    "/now-playing",
];

fn on_allowlist(path: &str) -> bool {
    PUBLIC.iter().any(|p| {
        if p.ends_with('/') {
            path.starts_with(p)
        } else {
            path == *p
        }
    })
}

/// A concrete URL for an axum route path: `{param}` → `1`.
fn concrete(path: &str) -> String {
    path.split('/')
        .map(|seg| if seg.starts_with('{') { "1" } else { seg })
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn public_routes_are_exactly_the_allowlisted_ones() {
    let routes = api_routes();
    assert!(!routes.is_empty());
    for r in &routes {
        match r.access {
            Access::Public => assert!(
                on_allowlist(r.path),
                "{} {} is Public but not on the allowlist",
                r.method,
                r.path
            ),
            Access::Admin => assert!(
                !on_allowlist(r.path),
                "{} {} is on the public allowlist but registered Admin",
                r.method,
                r.path
            ),
        }
    }
    // One entry per (method, path): two would mean one is shadowed.
    let mut seen = std::collections::HashSet::new();
    for r in &routes {
        assert!(
            seen.insert((r.method.clone(), r.path)),
            "duplicate {} {}",
            r.method,
            r.path
        );
    }
}

#[tokio::test]
async fn every_admin_route_rejects_anonymous_requests() {
    let s = TestServer::new().await;
    // An admin exists, so nothing is in first-run state.
    s.admin().await;
    let mut checked = 0;
    for r in api_routes()
        .into_iter()
        .filter(|r| r.access == Access::Admin)
    {
        let uri = format!("/api{}", concrete(r.path));
        // A body that would be valid-looking JSON, so a missing Admin
        // extractor can't hide behind a 400 for a bad body.
        let req = Request::builder()
            .method(r.method.clone())
            .uri(&uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = s.send(req).await;
        assert_eq!(
            resp.status,
            StatusCode::UNAUTHORIZED,
            "{} {uri} answered {} without credentials: {}",
            r.method,
            resp.status,
            resp.body
        );
        assert_eq!(resp.detail(), "not authenticated", "{} {uri}", r.method);
        // And with a junk path parameter: auth comes before path parsing.
        if r.path.contains('{') {
            let junk = uri.replace("/1", "/not-a-number");
            let req = Request::builder()
                .method(r.method.clone())
                .uri(&junk)
                .body(Body::empty())
                .unwrap();
            assert_eq!(s.send(req).await.status, StatusCode::UNAUTHORIZED, "{junk}");
        }
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} admin routes checked");
}

#[tokio::test]
async fn admin_routes_also_reject_a_session_without_csrf() {
    let s = TestServer::new().await;
    let admin = s.admin().await;
    let cookie = admin.cookie.clone().unwrap();
    for r in api_routes()
        .into_iter()
        .filter(|r| r.access == Access::Admin)
    {
        if r.method == Method::GET {
            continue;
        }
        let uri = format!("/api{}", concrete(r.path));
        let req = Request::builder()
            .method(r.method.clone())
            .uri(&uri)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = s.send(req).await;
        assert_eq!(
            resp.status,
            StatusCode::FORBIDDEN,
            "{} {uri}: {}",
            r.method,
            resp.body
        );
    }
}

#[tokio::test]
async fn public_routes_answer_without_credentials() {
    let s = TestServer::new().await;
    for r in api_routes()
        .into_iter()
        .filter(|r| r.access == Access::Public)
    {
        let uri = format!("/api{}", concrete(r.path));
        let req = Request::builder()
            .method(r.method.clone())
            .uri(&uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = s.send(req).await;
        // It may ask for a credential of its own (a frame's token, say), but
        // not for an admin.
        assert_ne!(resp.detail(), "not authenticated", "{} {uri}", r.method);
        // A handler may have nothing to serve (no agent builds here), but it
        // must be the handler that says so, not the router's fallback.
        assert!(
            resp.status != StatusCode::NOT_FOUND || resp.detail() != "not found",
            "{} {uri} isn't routed",
            r.method
        );
    }
}

#[tokio::test]
async fn wrong_method_is_a_json_405() {
    let s = TestServer::new().await;
    let r = s
        .send(Request::delete("/api/healthz").body(Body::empty()).unwrap())
        .await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(r.detail(), "method not allowed");
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let s = TestServer::new().await;
    let big = format!(
        "{{\"username\":\"a\",\"password\":\"{}\"}}",
        "x".repeat(2 * 1024 * 1024)
    );
    let r = s
        .send(
            Request::post("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(big))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!r.detail().is_empty(), "{}", r.body);
}
