//! `GET /install.sh`. What the script does on a Pi is tested by
//! `ci/installer_test.sh`, in a container; this covers how it is served.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::{Resp, TestServer};

async fn install_sh(headers: &[(&str, &str)]) -> Resp {
    let s = TestServer::new().await;
    let mut req = Request::get("/install.sh");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    s.send(req.body(Body::empty()).unwrap()).await
}

// Ported: tests/test_misc.py::TestInstallScript.
#[tokio::test]
async fn is_a_public_plain_text_script() {
    let r = install_sh(&[("host", "frames.lan:5000")]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    assert!(r.body.starts_with("#!/bin/bash\n"));
    for want in [
        "/api/agents/releases/manifest",
        "systemctl enable frameit-agent frameit-ui",
        "--server",
        "--token",
        "--user",
    ] {
        assert!(r.body.contains(want), "{want}");
    }
    assert!(!r.body.contains("python3") && !r.body.contains("agent-requirements"));
}

#[tokio::test]
async fn names_the_address_it_was_fetched_from() {
    let r = install_sh(&[("host", "frames.lan:5000")]).await;
    assert!(
        r.body
            .contains("curl -fsSL http://frames.lan:5000/install.sh -o frameit-install.sh")
    );
    assert!(!r.body.contains("{{"), "a placeholder was left in");

    let r = install_sh(&[
        ("host", "127.0.0.1:5000"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-host", "frames.example"),
    ])
    .await;
    assert!(r.body.contains("--server https://frames.example --token"));
    assert!(!r.body.contains("127.0.0.1"));
}

#[tokio::test]
async fn a_host_with_shell_syntax_never_reaches_the_script() {
    for host in ["a$(reboot)", "a`reboot`", "a;reboot", "a b"] {
        let r = install_sh(&[("host", host)]).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{host}");
        assert!(!r.body.contains("reboot"), "{host}: {}", r.body);
    }
}
