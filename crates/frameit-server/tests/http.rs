//! The router end to end: healthz, the root redirect, static serving with
//! the admin SPA's history fallback, and the security headers on every kind
//! of response.

mod common;

use std::time::Duration;

use axum::http::{StatusCode, header};
use common::TestServer;
use frameit_server::{
    API_VERSION, healthcheck,
    security::{DEFAULT_CSP, HSTS, KIOSK_CSP},
    version,
};

async fn get(uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let s = TestServer::new().await;
    let r = s.get(uri).await;
    (r.status, r.headers, r.body)
}

#[tokio::test]
async fn healthz_reports_ok_api_and_version() {
    let (status, headers, body) = get("/api/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["api"], API_VERSION);
    assert_eq!(json["api"], 2);
    assert_eq!(json["version"], version());
    let v = json["version"].as_str().unwrap();
    assert!(
        v.starts_with(env!("CARGO_PKG_VERSION")) && v.contains('+'),
        "{v}"
    );
}

#[tokio::test]
async fn unknown_api_path_is_a_json_404_not_the_spa() {
    let (status, headers, body) = get("/api/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert!(!body.contains("<!doctype"));
}

#[tokio::test]
async fn root_redirects_to_admin() {
    let (status, headers, _) = get("/").await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(headers[header::LOCATION], "/admin/");
}

#[tokio::test]
async fn app_prefix_without_slash_redirects() {
    for (from, to) in [("/admin", "/admin/"), ("/kiosk", "/kiosk/")] {
        let (status, headers, _) = get(from).await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT, "{from}");
        assert_eq!(headers[header::LOCATION], to, "{from}");
    }
}

#[tokio::test]
async fn admin_index_and_assets() {
    let (status, headers, body) = get("/admin/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>admin</title>"));
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );

    let (status, headers, body) = get("/admin/assets/app-1a2b.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "console.log('admin')");
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert!(
        headers[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
}

#[tokio::test]
async fn admin_deep_links_fall_back_to_index() {
    for uri in ["/admin/frames", "/admin/frames/7", "/admin/settings/"] {
        let (status, _, body) = get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.contains("<title>admin</title>"), "{uri}");
    }
}

#[tokio::test]
async fn missing_files_with_an_extension_stay_404() {
    // A stale chunk must not come back as HTML with a 200.
    for uri in ["/admin/assets/gone-9999.js", "/admin/favicon.ico"] {
        let (status, _, body) = get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!body.contains("<title>admin</title>"), "{uri}");
    }
}

#[tokio::test]
async fn kiosk_serves_its_page_without_history_fallback() {
    let (status, _, body) = get("/kiosk/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>kiosk</title>"));
    let (status, _, _) = get("/kiosk/?frame=7").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = get("/kiosk/assets/kiosk-3c4d.css").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "body{}"));
    let (status, _, _) = get("/kiosk/elsewhere").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn traversal_and_cross_app_paths_do_not_resolve() {
    for uri in [
        "/admin/../kiosk/index.html",
        "/admin/%2e%2e/kiosk/index.html",
        "/admin/assets/..%2f..%2fkiosk%2findex.html",
        "/admin/a%5c..%5cb",
    ] {
        let (status, _, body) = get(uri).await;
        assert!(
            !body.contains("<title>kiosk</title>"),
            "{uri} leaked the kiosk page ({status})"
        );
    }
}

#[tokio::test]
async fn unknown_top_level_path_is_404() {
    let (status, _, _) = get("/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn healthcheck_subcommand_logic_against_a_live_server() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = TestServer::new().await;
    let app = server.app.clone();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let ok = tokio::task::spawn_blocking(move || {
        healthcheck::check(healthcheck::target(addr), Duration::from_secs(4))
    })
    .await
    .unwrap();
    assert_eq!(ok, Ok(()));
    drop(server);
}

#[tokio::test]
async fn healthcheck_fails_when_nothing_listens() {
    // Bind then drop, so the port is very likely closed.
    let addr = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let res = tokio::task::spawn_blocking(move || healthcheck::check(addr, Duration::from_secs(2)))
        .await
        .unwrap();
    assert!(res.is_err());
}

// ── Security headers (#18) ─────────────────────────────────────────────────

/// One path per kind of response: API, API 404, redirect, SPA index, SPA
/// history fallback, hashed asset, kiosk page, top-level 404.
const HEADER_PATHS: &[&str] = &[
    "/api/healthz",
    "/api/nope",
    "/",
    "/admin/",
    "/admin/frames/7",
    "/admin/assets/app-1a2b.js",
    "/kiosk/",
    "/nope",
];

#[tokio::test]
async fn every_response_carries_the_security_headers() {
    let s = TestServer::new().await;
    for uri in HEADER_PATHS {
        let r = s.get(uri).await;
        let h = |n: header::HeaderName| {
            r.headers
                .get(&n)
                .unwrap_or_else(|| panic!("{uri}: no {n}"))
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(h(header::X_CONTENT_TYPE_OPTIONS), "nosniff", "{uri}");
        assert_eq!(h(header::REFERRER_POLICY), "same-origin", "{uri}");
        assert_eq!(h(header::X_FRAME_OPTIONS), "SAMEORIGIN", "{uri}");
        let csp = h(header::CONTENT_SECURITY_POLICY);
        let want = if uri.starts_with("/kiosk/") {
            KIOSK_CSP
        } else {
            DEFAULT_CSP
        };
        assert_eq!(csp, want, "{uri}");
        assert!(
            r.headers.get(header::STRICT_TRANSPORT_SECURITY).is_none(),
            "{uri}: HSTS without FORCE_HTTPS"
        );
    }
}

#[tokio::test]
async fn hsts_only_with_force_https() {
    let s = TestServer::with_env(&[("FORCE_HTTPS", "1")]).await;
    for uri in HEADER_PATHS {
        let r = s.get(uri).await;
        assert_eq!(r.headers[header::STRICT_TRANSPORT_SECURITY], HSTS, "{uri}");
    }
}

#[test]
fn the_policies_themselves() {
    for (name, csp) in [("default", DEFAULT_CSP), ("kiosk", KIOSK_CSP)] {
        assert!(!csp.contains("unsafe-inline"), "{name}: unsafe-inline");
        assert!(!csp.contains("unsafe-eval"), "{name}: unsafe-eval");
        assert!(csp.contains("frame-ancestors 'self'"), "{name}");
        assert!(csp.contains("object-src 'none'"), "{name}");
        assert!(csp.contains("base-uri 'self'"), "{name}");
        assert!(csp.contains("form-action 'self'"), "{name}");
        let script = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("script-src"))
            .unwrap();
        assert!(!script.contains("unsafe-inline"), "{name}: {script}");
    }
    assert!(!DEFAULT_CSP.contains("youtube.com"));
    assert!(DEFAULT_CSP.contains("frame-src 'none'"));
    assert!(KIOSK_CSP.contains("script-src 'self' https://www.youtube.com https://s.ytimg.com"));
    assert!(
        KIOSK_CSP.contains("frame-src https://www.youtube.com https://www.youtube-nocookie.com")
    );
}

#[tokio::test]
async fn only_the_kiosk_allows_youtube() {
    let s = TestServer::new().await;
    for uri in [
        "/kiosk/",
        "/kiosk/assets/kiosk-3c4d.css",
        "/kiosk/elsewhere",
    ] {
        let csp = s.get(uri).await.headers[header::CONTENT_SECURITY_POLICY].clone();
        assert!(csp.to_str().unwrap().contains("www.youtube.com"), "{uri}");
    }
    // Not a prefix match on "/kiosk": the redirect and look-alikes get the
    // default policy.
    for uri in ["/kiosk", "/kioskx/", "/admin/", "/api/healthz"] {
        let csp = s.get(uri).await.headers[header::CONTENT_SECURITY_POLICY].clone();
        assert!(!csp.to_str().unwrap().contains("youtube"), "{uri}");
    }
}

#[tokio::test]
async fn api_responses_are_not_cached() {
    let s = TestServer::new().await;
    for uri in ["/api/healthz", "/api/nope", "/api/auth/session"] {
        assert_eq!(
            s.get(uri).await.headers[header::CACHE_CONTROL],
            "no-store",
            "{uri}"
        );
    }
    // The SPA keeps its own caching rules.
    assert_eq!(
        s.get("/admin/").await.headers[header::CACHE_CONTROL],
        "no-cache"
    );
}
