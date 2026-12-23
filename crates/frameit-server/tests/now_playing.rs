//! `POST /api/now-playing` and what the frames make of it.
//!
//! Ported: test_now_playing.py, except TestTokenAndSettings (`settings.rs`) and
//! TestFrameToggleAPI (`frames.rs`). Changed on purpose: error bodies are
//! `{"detail"}`, and an event replaces the pending `next` command.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::{Resp, TestServer, multipart};
use frameit_server::events::Event;
use serde_json::{Value, json};

const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF fake jpeg";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n fake png";
const WEBP: &[u8] = b"RIFF\x00\x00\x00\x00WEBPVP8 fake";
const GIF: &[u8] = b"GIF89a fake gif image";
const PLAYING: (&str, &str) = ("state", "playing");

struct Rig {
    s: TestServer,
    token: String,
}

async fn new_token(s: &TestServer, admin: &mut common::Client<'_>) -> String {
    let r = admin.post("/api/settings/now-playing-token").await;
    assert_eq!(r.status, StatusCode::OK, "{}", s.dir.path().display());
    r.json()["token"].as_str().unwrap().to_owned()
}

impl Rig {
    /// A poster, an opted-in frame (id 1), and a webhook token.
    async fn new() -> Self {
        Self::with_env(&[]).await
    }

    async fn with_env(env: &[(&str, &str)]) -> Self {
        let s = TestServer::with_env(env).await;
        s.sql("INSERT INTO poster (filename) VALUES ('p.jpg')")
            .await;
        s.sql("INSERT INTO frame (name, show_now_playing) VALUES ('lounge', 1)")
            .await;
        let token = {
            let mut admin = s.admin().await;
            new_token(&s, &mut admin).await
        };
        Self { s, token }
    }

    async fn send(&self, token: Option<&str>, content_type: &str, body: Vec<u8>) -> Resp {
        let mut req = Request::post("/api/now-playing").header(header::CONTENT_TYPE, content_type);
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        self.s.send(req.body(Body::from(body)).unwrap()).await
    }

    async fn post(&self, fields: &[(&str, &str)], image: Option<&[u8]>) -> Resp {
        let mut parts: Vec<(&str, Option<&str>, &[u8])> = fields
            .iter()
            .map(|(k, v)| (*k, None, v.as_bytes()))
            .collect();
        parts.extend(image.map(|i| ("image", Some("art.jpg"), i)));
        let content_type = "multipart/form-data; boundary=XX";
        self.send(Some(&self.token), content_type, multipart(&parts))
            .await
    }

    async fn ok(&self, fields: &[(&str, &str)], image: Option<&[u8]>) {
        let r = self.post(fields, image).await;
        assert_eq!(r.status, StatusCode::OK, "{fields:?}: {}", r.body);
    }

    async fn next(&self) -> Value {
        self.s.kiosk(1, "next").await.json()
    }

    async fn stored_image(&self) -> Option<String> {
        sqlx::query_scalar("SELECT image_filename FROM now_playing")
            .fetch_one(&self.s.state.db.read)
            .await
            .unwrap()
    }

    /// The artwork directory, temporary files included.
    fn files(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(self.s.dir.path().join("images/now_playing")) else {
            return Vec::new();
        };
        dir.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

// ── The credential ──────────────────────────────────────────────────────────

#[tokio::test]
async fn only_the_current_token_is_accepted() {
    let r = Rig::new().await;
    let form = "application/x-www-form-urlencoded";
    let body = || b"state=idle".to_vec();
    // No admin session and no CSRF token: the integration has neither.
    let ok = r.send(Some(&r.token), form, body()).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    let api_token = {
        let (mut admin, _) = r.s.login(common::PASSWORD).await;
        let t = admin
            .post_json("/api/api-tokens", &json!({"name": "x"}))
            .await;
        t.json()["token"].as_str().unwrap().to_owned()
    };
    let frame_token = r.s.state.keys.frame_token(1);
    let wrong = "f".repeat(64);
    for bad in [
        None,
        Some(""),
        Some(&*wrong),
        Some(&*api_token),
        Some(&*frame_token),
    ] {
        let e = r.send(bad, form, body()).await;
        assert_eq!(e.status, StatusCode::UNAUTHORIZED, "{bad:?}");
        assert_eq!(e.detail(), "invalid or missing now-playing token");
    }
    // A new token replaces the old one.
    let new = {
        let (mut admin, _) = r.s.login(common::PASSWORD).await;
        new_token(&r.s, &mut admin).await
    };
    let old = r.send(Some(&r.token), form, body()).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.send(Some(&new), form, body()).await.status,
        StatusCode::OK
    );
    // None configured: nothing gets in.
    r.s.sql("UPDATE settings SET now_playing_token_hash = NULL")
        .await;
    let e = r.send(Some(&new), form, body()).await;
    assert_eq!(e.status, StatusCode::UNAUTHORIZED);
}

/// The token comes first: without it nothing is read or written.
#[tokio::test]
async fn an_upload_without_the_token_leaves_no_trace() {
    let r = Rig::new().await;
    let body = multipart(&[("state", None, b"playing"), ("image", Some("a.jpg"), JPEG)]);
    let e = r
        .send(Some("nope"), "multipart/form-data; boundary=XX", body)
        .await;
    assert_eq!(e.status, StatusCode::UNAUTHORIZED);
    assert_eq!((r.files(), r.stored_image().await), (vec![], None));
}

// ── Validation ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_bad_update_changes_nothing() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("title", "Before")], Some(JPEG)).await;
    let long = "x".repeat(256);
    for (what, fields, image, detail) in [
        (
            "an unknown state",
            vec![("state", "dancing")],
            Some(PNG),
            "'state'",
        ),
        ("no state", vec![("title", "x")], Some(PNG), "'state'"),
        (
            "a script",
            vec![PLAYING],
            Some(&b"#!/bin/sh\nrm -rf /\n"[..]),
            "not a valid",
        ),
        (
            "an empty file",
            vec![PLAYING],
            Some(&b""[..]),
            "not a valid",
        ),
        ("a GIF", vec![PLAYING], Some(GIF), "not a valid"),
        (
            "an unknown artwork value",
            vec![PLAYING, ("artwork", "maybe")],
            None,
            "'artwork'",
        ),
        (
            "a long title",
            vec![PLAYING, ("title", &long)],
            Some(PNG),
            "'title'",
        ),
    ] {
        let e = r.post(&fields, image).await;
        assert_eq!(e.status, StatusCode::BAD_REQUEST, "{what}: {}", e.body);
        assert!(e.detail().contains(detail), "{what}: {}", e.body);
        assert_eq!(r.files(), ["current.jpg"], "{what}");
        assert_eq!(r.next().await["title"], "Before", "{what}");
    }
    let e = r
        .send(
            Some(&r.token),
            "application/json",
            b"{\"state\":\"idle\"}".to_vec(),
        )
        .await;
    assert_eq!(e.status, StatusCode::BAD_REQUEST, "not a form");
}

#[tokio::test]
async fn metadata_is_stored() {
    let r = Rig::new().await;
    let fields = [
        PLAYING,
        ("title", " Bohemian Rhapsody "),
        ("artist", "Queen"),
        ("album", "A Night at the Opera"),
        ("entity_id", "media_player.lounge"),
    ];
    let answer = r.post(&fields, Some(JPEG)).await;
    assert_eq!(
        answer.json(),
        json!({"ok": true, "state": "playing", "frames_signalled": 1})
    );
    let entity: String = sqlx::query_scalar("SELECT entity_id FROM now_playing")
        .fetch_one(&r.s.state.db.read)
        .await
        .unwrap();
    assert_eq!(entity, "media_player.lounge");
    let mut next = r.next().await;
    let url = next["url"].take();
    assert_eq!(
        next,
        json!({"type": "now_playing", "state": "playing", "url": null,
            "title": "Bohemian Rhapsody", "artist": "Queen", "album": "A Night at the Opera",
            "rotation": 0, "interval_seconds": 300, "signal_poll_seconds": 1})
    );
    // The version makes a browser fetch a new cover under the same name.
    let url = url.as_str().unwrap();
    let version = url.strip_prefix("/images/now_playing/current.jpg?v=");
    assert!(version.unwrap().parse::<u64>().unwrap() > 0, "{url}");
    let image = r.s.get(url).await;
    assert_eq!(image.status, StatusCode::OK);
    assert_eq!(image.headers[header::CONTENT_TYPE], "image/jpeg");
}

/// What aiohttp sends for the integration's form when there is no image.
#[tokio::test]
async fn an_update_without_an_image_may_be_urlencoded() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("title", "Before")], Some(JPEG)).await;
    let body = b"state=paused&title=%C3%9Cnder+%26+Pressure&artist=Queen".to_vec();
    let form = "application/x-www-form-urlencoded";
    let answer = r.send(Some(&r.token), form, body).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let next = r.next().await;
    assert_eq!(
        (&next["state"], &next["title"]),
        (&json!("paused"), &json!("Ünder & Pressure"))
    );
    assert_eq!(r.files(), ["current.jpg"], "the art stays");
}

#[tokio::test]
async fn the_size_limit_is_max_upload_mb() {
    let r = Rig::with_env(&[("MAX_UPLOAD_MB", "3")]).await;
    let image = |size: usize| {
        let mut v = PNG.to_vec();
        v.resize(size, 0);
        v
    };
    r.ok(&[PLAYING], Some(&image(2 * 1024 * 1024))).await;
    let e = r.post(&[PLAYING], Some(&image(3 * 1024 * 1024))).await;
    assert_eq!(e.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", e.body);
    assert!(!e.detail().is_empty());
    assert_eq!(r.files(), ["current.png"], "the refused one is gone");
}

// ── Artwork ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn another_format_replaces_the_old_file() {
    let r = Rig::new().await;
    for (image, name) in [
        (JPEG, "current.jpg"),
        (PNG, "current.png"),
        (WEBP, "current.webp"),
        (JPEG, "current.jpg"),
    ] {
        r.ok(&[PLAYING], Some(image)).await;
        assert_eq!(r.stored_image().await, Some(format!("now_playing/{name}")));
        assert_eq!(r.files(), [name]);
    }
}

#[tokio::test]
async fn artwork_none_clears_the_art_and_the_file() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("title", "Under Pressure")], Some(JPEG))
        .await;
    r.ok(
        &[PLAYING, ("title", "Some Video"), ("artwork", "none")],
        None,
    )
    .await;
    assert_eq!((r.stored_image().await, r.files()), (None, vec![]));
    let next = r.next().await;
    assert_eq!(
        (&next["type"], &next["url"]),
        (&json!("now_playing"), &Value::Null)
    );
    assert_eq!(next["title"], "Some Video");
    // And new art is stored again.
    r.ok(&[PLAYING, ("title", "Back With Art")], Some(JPEG))
        .await;
    assert_eq!(r.files(), ["current.jpg"]);
}

/// Heartbeats and pauses say nothing about the art. Read as "no art", they
/// would make the cover blink.
#[tokio::test]
async fn a_repost_without_an_image_keeps_the_art() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("title", "Under Pressure")], Some(JPEG))
        .await;
    let url = r.next().await["url"].clone();
    for state in ["playing", "paused", "playing"] {
        r.ok(&[("state", state), ("artwork", "")], None).await;
        assert_eq!(r.next().await["url"], url, "{state}");
    }
}

#[tokio::test]
async fn an_image_wins_over_artwork_none() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("artwork", "none")], Some(JPEG)).await;
    assert_eq!(r.files(), ["current.jpg"]);
    assert!(r.stored_image().await.is_some());
}

/// Updates in different formats at once must leave the file the row names, and
/// only that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_updates_leave_one_matching_file() {
    let r = Rig::new().await;
    for _ in 0..10 {
        let all = [JPEG, PNG, WEBP, JPEG, PNG, WEBP].map(|i| r.post(&[PLAYING], Some(i)));
        for answer in futures_util::future::join_all(all).await {
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        }
        let named = r.stored_image().await.unwrap();
        assert_eq!(r.files(), [named.strip_prefix("now_playing/").unwrap()]);
    }
}

// ── What the frames show ────────────────────────────────────────────────────

#[tokio::test]
async fn when_it_takes_over_a_frame() {
    let r = Rig::new().await;
    for (state, shown) in [
        ("playing", "now_playing"),
        ("paused", "now_playing"),
        ("idle", "poster"),
        ("off", "poster"),
    ] {
        r.ok(&[("state", state), ("title", "Song")], Some(JPEG))
            .await;
        let next = r.next().await;
        assert_eq!(next["type"], shown, "{state}");
        if shown == "now_playing" {
            assert_eq!(next["state"], state);
        }
    }
    // Neither art nor a title: nothing to show.
    r.ok(&[PLAYING, ("artwork", "none")], None).await;
    assert_eq!(r.next().await["type"], "poster");
    // Not the frame's choice.
    r.ok(&[PLAYING, ("title", "Song")], None).await;
    assert_eq!(r.next().await["type"], "now_playing");
    r.s.sql("UPDATE frame SET show_now_playing = 0").await;
    assert_eq!(r.next().await["type"], "poster");
    // Nothing else to fall back to.
    r.s.sql("DELETE FROM poster").await;
    assert_eq!(r.next().await["type"], "empty");
}

/// An integration that dies in the middle of a song must not hold the frame.
#[tokio::test]
async fn a_stale_update_lets_go() {
    let r = Rig::new().await;
    r.ok(&[PLAYING, ("title", "Song")], None).await;
    r.s.sql("UPDATE now_playing SET updated_at = updated_at - 300")
        .await;
    assert_eq!(r.next().await["type"], "poster");
    r.s.sql("UPDATE settings SET now_playing_stale_seconds = 600")
        .await;
    assert_eq!(r.next().await["type"], "now_playing");
}

#[tokio::test]
async fn album_art_is_not_history() {
    let r = Rig::new().await;
    r.ok(&[PLAYING], Some(JPEG)).await;
    assert_eq!(r.next().await["type"], "now_playing");
    assert_eq!(r.s.count("SELECT COUNT(*) FROM frame_log").await, 0);
}

#[tokio::test]
async fn only_opted_in_frames_are_told_and_a_stop_counts() {
    let r = Rig::new().await;
    let other = r.s.add_frame("hallway").await;
    let mut lounge = r.s.events(1).await;
    let mut hallway = r.s.events(other).await;
    for state in ["playing", "idle"] {
        let answer = r.post(&[("state", state)], None).await;
        assert_eq!(answer.json()["frames_signalled"], 1);
        assert_eq!(lounge.event().await, json!({"type": "now_playing"}));
    }
    r.s.state.events.publish(Some(other), Event::Config);
    assert_eq!(
        hallway.event().await,
        json!({"type": "config"}),
        "nothing before it"
    );
}
