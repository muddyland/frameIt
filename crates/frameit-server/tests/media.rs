//! `GET /images/{file}` and `GET /videos/{file}`: what is served, how, and what
//! never is. Ported: test_trailers.py::TestServeVideo; the rest is new.

mod common;

use std::os::unix::fs::symlink;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::{Resp, TestServer};

const VIDEO: &str = "/videos/dQw4w9WgXcQ.mp4";
const POSTER: &str = "0123456789abcdef0123456789abcdef.jpg";

async fn server() -> TestServer {
    let s = TestServer::new().await;
    let write = |path: &str, data: &str| std::fs::write(s.dir.path().join(path), data).unwrap();
    write("videos/dQw4w9WgXcQ.mp4", "0123456789");
    write("videos/dQw4w9WgXcQ.mp4.part", "partial");
    write("videos/notes.txt", "x");
    write(&format!("images/{POSTER}"), "poster");
    write("images/.upload-0123456789abcdef0123456789abcdef", "x");
    write("images/evil.html", "<script>");
    std::fs::create_dir(s.dir.path().join("images/now_playing")).unwrap();
    write("images/now_playing/current.jpg", "art");
    s
}

async fn send(s: &TestServer, method: Method, uri: &str, name: &str, value: &str) -> Resp {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(name, value);
    s.send(req.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn files_are_public_typed_and_revalidated() {
    let s = server().await;
    for (uri, mime, body) in [
        (VIDEO.to_owned(), "video/mp4", "0123456789"),
        (format!("/images/{POSTER}"), "image/jpeg", "poster"),
        (
            "/images/now_playing/current.jpg".into(),
            "image/jpeg",
            "art",
        ),
    ] {
        let r = s.get(&uri).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, body), "{uri}");
        assert_eq!(r.headers[header::CONTENT_TYPE], mime);
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-cache");
        // Inside the security-headers layer.
        assert_eq!(r.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        let modified = r.headers[header::LAST_MODIFIED].to_str().unwrap();
        let again = send(&s, Method::GET, &uri, "if-modified-since", modified).await;
        assert_eq!(again.status, StatusCode::NOT_MODIFIED);
        let head = send(&s, Method::HEAD, &uri, "accept", "*/*").await;
        assert_eq!((head.status, head.body.as_str()), (StatusCode::OK, ""));
        assert_eq!(head.headers[header::CONTENT_LENGTH], body.len().to_string());
    }
}

/// Chromium seeks and loops with ranges.
#[tokio::test]
async fn videos_answer_range_requests() {
    let s = server().await;
    let r = send(&s, Method::GET, VIDEO, "range", "bytes=2-4").await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::PARTIAL_CONTENT, "234")
    );
    assert_eq!(r.headers[header::CONTENT_RANGE], "bytes 2-4/10");
    assert_eq!(r.headers[header::CONTENT_TYPE], "video/mp4");
    let r = send(&s, Method::GET, VIDEO, "range", "bytes=99-").await;
    assert_eq!(r.status, StatusCode::RANGE_NOT_SATISFIABLE);
    let r = s.get(VIDEO).await;
    assert_eq!(r.headers[header::ACCEPT_RANGES], "bytes");
}

#[tokio::test]
async fn anything_else_is_a_404() {
    let s = server().await;
    let key = std::fs::read_to_string(s.dir.path().join("config/secret.key")).unwrap();
    for uri in [
        "/videos/aaaaaaaaaaa.mp4", // a valid name, but no file
        "/videos/dQw4w9WgXcQ.mp4.part",
        "/videos/notes.txt",
        "/videos/",
        "/videos/..%2Fconfig%2Fsecret.key",
        "/videos/../config/secret.key",
        "/videos/%2Fetc%2Fpasswd",
        "/images/",
        "/images/evil.html",
        "/images/.upload-0123456789abcdef0123456789abcdef",
        "/images/now_playing",
        "/images/now_playing/",
        "/images/now_playing/other.jpg",
        "/images/now_playing/../../config/secret.key",
        "/images/now_playing%2F..%2F..%2Fconfig%2Fsecret.key",
        "/images/..%2Fconfig%2Fsecret.key",
        "/images/../config/secret.key",
        "/images/%2e%2e/config/secret.key",
        "/images//etc/passwd",
        "/images/0123456789abcdef0123456789abcdef_..%2F..%2Fconfig%2Fsecret.key",
        "/images/0123456789abcdef0123456789abcdef.jpg%00.png",
    ] {
        let r = s.get(uri).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}: {}", r.body);
        assert!(!r.body.contains(key.trim()), "{uri}");
    }
    let r = send(&s, Method::POST, VIDEO, "accept", "*/*").await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
}

/// A link planted in the volume, under a name that would be served.
#[tokio::test]
async fn symlinks_are_not_followed() {
    let s = server().await;
    let root = s.dir.path();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    symlink(
        "../config/secret.key",
        root.join(format!("images/{id}.jpg")),
    )
    .unwrap();
    symlink("../config/secret.key", root.join("videos/aaaaaaaaaaa.mp4")).unwrap();
    std::fs::remove_dir_all(root.join("images/now_playing")).unwrap();
    std::fs::create_dir(root.join("private")).unwrap();
    std::fs::write(root.join("private/current.jpg"), "private").unwrap();
    symlink("../private", root.join("images/now_playing")).unwrap();
    for uri in [
        format!("/images/{id}.jpg"),
        "/videos/aaaaaaaaaaa.mp4".into(),
        "/images/now_playing/current.jpg".into(),
    ] {
        // It would resolve, so a 404 is the check at work.
        assert!(root.join(&uri[1..]).exists(), "{uri}");
        assert_eq!(s.get(&uri).await.status, StatusCode::NOT_FOUND, "{uri}");
    }
}
