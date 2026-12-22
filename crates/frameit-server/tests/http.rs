//! The router end to end: healthz, the root redirect, and static serving with
//! the admin SPA's history fallback.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use frameit_server::{API_VERSION, assets::Memory, healthcheck, router, version};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn assets() -> Memory {
    Memory::default()
        .with("admin/index.html", "<!doctype html><title>admin</title>")
        .with("admin/assets/app-1a2b.js", "console.log('admin')")
        .with("kiosk/index.html", "<!doctype html><title>kiosk</title>")
        .with("kiosk/assets/kiosk-3c4d.css", "body{}")
}

async fn get(uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let app = router(Arc::new(assets()));
    let resp = app
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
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
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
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
    tokio::spawn(async move {
        axum::serve(listener, router(Arc::new(assets())))
            .await
            .unwrap();
    });
    let ok = tokio::task::spawn_blocking(move || {
        healthcheck::check(healthcheck::target(addr), Duration::from_secs(4))
    })
    .await
    .unwrap();
    assert_eq!(ok, Ok(()));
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
