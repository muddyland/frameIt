//! `/api/trailers`. The downloads behind it are in `downloads.rs`; parsing a
//! YouTube URL is a unit test in `src/trailers.rs`.
//!
//! Ported: test_trailers.py, minus the `/next` cases (#6). Changed on purpose:
//! the field is `url_or_id`, and uncached thumbnails come from `i.ytimg.com`,
//! the host the CSP allows.

mod common;

use axum::http::StatusCode;
use common::{Client, Resp, TestServer};
use serde_json::{Value, json};

const ID: &str = "dQw4w9WgXcQ";
/// Only its presence matters: no worker runs in these tests.
const YTDLP: &[(&str, &str)] = &[("YTDLP_BIN", "/bin/sh")];

async fn add(admin: &mut Client<'_>, url: &str, title: &str) -> Resp {
    admin
        .post_json(
            "/api/trailers",
            &json!({ "url_or_id": url, "title": title }),
        )
        .await
}

async fn set(s: &TestServer, sql: &'static str) {
    sqlx::query(sql).execute(&s.state.db.write).await.unwrap();
}

#[tokio::test]
async fn add_and_list() {
    let s = TestServer::with_env(YTDLP).await;
    let mut admin = s.admin().await;
    assert_eq!(admin.get("/api/trailers").await.json(), json!([]));
    let r = add(
        &mut admin,
        "https://youtu.be/dQw4w9WgXcQ?si=x",
        " Never Gonna ",
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let t = r.json();
    assert_eq!(t["youtube_id"], ID);
    assert_eq!(t["title"], "Never Gonna");
    assert_eq!(t["active"], true);
    assert_eq!(t["cache_status"], Value::Null);
    assert_eq!(t["cached_url"], Value::Null);
    assert_eq!(
        t["thumb_url"],
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
    );
    assert!(s.state.downloads.is_waiting(ID));
    assert_eq!(admin.get("/api/trailers").await.json(), json!([t]));

    // The same video by another URL is the same trailer.
    let r = add(
        &mut admin,
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "Dup",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), t);
    assert_eq!(
        admin
            .get("/api/trailers")
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn bad_input_is_a_400_and_stores_nothing() {
    let s = TestServer::with_env(YTDLP).await;
    let mut admin = s.admin().await;
    for bad in [
        json!({ "url_or_id": "not-a-video-url", "title": "T" }),
        json!({ "url_or_id": "--exec=touch /tmp/x", "title": "T" }),
        json!({ "url_or_id": "https://evil.example/dQw4w9WgXcQ", "title": "T" }),
        json!({ "url_or_id": ID, "title": "" }),
        json!({ "url_or_id": ID }),
        json!({ "url_or_id": "", "title": "T" }),
        json!({ "url_or_id": 7, "title": "T" }),
        json!({ "url_or_id": ID, "title": "x".repeat(256) }),
        json!([]),
    ] {
        let r = admin.post_json("/api/trailers", &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
        assert!(!r.detail().is_empty());
    }
    assert_eq!(admin.get("/api/trailers").await.json(), json!([]));
    assert!(!s.state.downloads.is_waiting(ID));
}

#[tokio::test]
async fn patch_title_and_active() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    add(&mut admin, ID, "T").await;
    let url = "/api/trailers/1";
    let t = admin
        .patch_json(url, &json!({ "title": "Updated" }))
        .await
        .json();
    assert_eq!(
        (&t["title"], &t["active"]),
        (&json!("Updated"), &json!(true))
    );
    let t = admin
        .patch_json(url, &json!({ "active": false }))
        .await
        .json();
    assert_eq!(
        (&t["title"], &t["active"]),
        (&json!("Updated"), &json!(false))
    );
    for bad in [
        json!({ "title": "" }),
        json!({ "title": null }),
        json!({ "title": "ok", "active": [] }),
    ] {
        let r = admin.patch_json(url, &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(admin.get("/api/trailers").await.json()[0], t);
    let r = admin
        .patch_json("/api/trailers/9", &json!({ "title": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// Puts a finished download on disk and in the database.
async fn cached(s: &TestServer) -> [std::path::PathBuf; 2] {
    set(
        s,
        "UPDATE trailer SET cache_status = 'ready', cached_filename = youtube_id || '.mp4', \
         download_attempts = 4, last_attempt_at = 1, last_error = 'old'",
    )
    .await;
    ["mp4", "jpg"].map(|ext| {
        let p = s.dir.path().join(format!("videos/{ID}.{ext}"));
        std::fs::write(&p, b"fake").unwrap();
        p
    })
}

#[tokio::test]
async fn cached_trailers_point_at_the_local_files() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    add(&mut admin, ID, "T").await;
    set(&s, "UPDATE trailer SET cache_status = 'downloading'").await;
    let t = admin.get("/api/trailers").await.json()[0].clone();
    assert_eq!(t["cache_status"], "downloading");
    assert_eq!(t["cached_url"], Value::Null);
    cached(&s).await;
    let t = admin.get("/api/trailers").await.json()[0].clone();
    assert_eq!(t["cache_status"], "ready");
    assert_eq!(t["cached_url"], "/videos/dQw4w9WgXcQ.mp4");
    assert_eq!(t["thumb_url"], "/videos/dQw4w9WgXcQ.jpg");
}

#[tokio::test]
async fn clearing_the_cache_deletes_the_files_and_queues_again() {
    let s = TestServer::with_env(YTDLP).await;
    let mut admin = s.admin().await;
    set(
        &s,
        "INSERT INTO trailer (youtube_id, title) VALUES ('dQw4w9WgXcQ', 'T')",
    )
    .await;
    let files = cached(&s).await;
    assert!(!s.state.downloads.is_waiting(ID));
    let r = admin.delete("/api/trailers/1/cache").await;
    assert_eq!(r.status, StatusCode::OK);
    let t = r.json();
    assert_eq!(t["cache_status"], Value::Null);
    assert_eq!(t["cached_url"], Value::Null);
    assert_eq!(t["download_attempts"], 0);
    assert_eq!(t["last_error"], Value::Null);
    assert!(files.iter().all(|f| !f.exists()));
    assert!(s.state.downloads.is_waiting(ID));
    let r = admin.delete("/api/trailers/9/cache").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_removes_the_row_and_the_files() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    add(&mut admin, ID, "T").await;
    let files = cached(&s).await;
    let other = s.dir.path().join("videos/aaaaaaaaaaa.mp4");
    std::fs::write(&other, b"x").unwrap();
    let r = admin.delete("/api/trailers/1").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(admin.get("/api/trailers").await.json(), json!([]));
    assert!(files.iter().all(|f| !f.exists()));
    assert!(other.exists());
    let r = admin.delete("/api/trailers/1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
