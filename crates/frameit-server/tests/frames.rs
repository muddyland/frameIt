//! `/api/frames` and `/api/dashboard/summary`.
//!
//! Ported: test_frames.py::TestGetFrames and ::TestPatchFrame,
//! test_now_playing.py::TestFrameToggleAPI, and the frame cases of
//! test_stability.py::TestInputCoercion. The connected agent's side is in
//! `agents.rs`.

mod common;

use axum::http::{Method, StatusCode};
use common::TestServer;
use frameit_server::events::{Event, KioskCommand};
use frameit_server::session::credential_hash;
use serde_json::{Value, json};

/// 2026-12-29T02:33:00Z
const T: i64 = 1_798_511_580;

/// The exact JSON, so a missing or renamed field, or a timestamp without its
/// `Z`, fails here and not as a wrong status on the dashboard. Keep it in step
/// with `Frame` in web/admin/api/types.ts.
#[tokio::test]
async fn a_frame_has_exactly_the_fields_the_ui_reads() {
    let bin = tempfile::tempdir().unwrap();
    let sums = format!("{}  frameit-agent-linux-arm\n", credential_hash("build"));
    for (name, text) in [
        ("VERSION", "2.0.0+new"),
        ("SHA256SUMS", &sums),
        ("frameit-agent-linux-arm", "build"),
    ] {
        std::fs::write(bin.path().join(name), text).unwrap();
    }
    let s = TestServer::with_env(&[("AGENT_BIN_DIR", bin.path().to_str().unwrap())]).await;
    let mut admin = s.admin().await;
    assert_eq!(admin.get("/api/frames").await.json(), json!([]));

    s.sql(
        "INSERT INTO frame (id, name, ip, last_seen, rotation, interval_seconds, content_mode, \
         pinned_type, pinned_id, show_now_playing, agent_id, agent_secret_hash, agent_version, \
         agent_arch, agent_hostname, agent_os, agent_connected_at, agent_last_seen) VALUES \
         (1, 'Lounge', '10.0.0.7', 1798511580, 90, 60, 'pinned', 'poster', 5, 1, 'a', 'h', \
         '1.9.0+old', 'arm', 'pi', 'Debian', 1798511520, 1798511521), \
         (2, NULL, NULL, NULL, 0, 300, 'pool', NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, \
         NULL, NULL, NULL)",
    )
    .await;
    s.sql("INSERT INTO poster (id, filename, title_below) VALUES (5, 'dune.jpg', 'Dune')")
        .await;
    s.sql(
        "INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) \
         VALUES (1, 'trailer', 1, 1798511500), (1, 'poster', 5, 1798511522)",
    )
    .await;

    let lounge = json!({
        "id": 1,
        "name": "Lounge",
        "last_seen": "2026-12-29T02:33:00Z",
        "rotation": 90,
        "interval_seconds": 60,
        "content_mode": "pinned",
        "pinned_type": "poster",
        "pinned_id": 5,
        "show_now_playing": true,
        "agent": {
            "connected": false,
            "version": "1.9.0+old",
            "arch": "arm",
            "hostname": "pi",
            "os": "Debian",
            "last_seen": "2026-12-29T02:32:01Z",
            "update_available": true,
        },
        "preview": {
            "type": "poster",
            "title": "Dune",
            "thumb_url": "/images/dune.jpg",
            "shown_at": "2026-12-29T02:32:02Z",
        },
    });
    let new = json!({
        "id": 2,
        "name": null,
        "last_seen": null,
        "rotation": 0,
        "interval_seconds": 300,
        "content_mode": "pool",
        "pinned_type": null,
        "pinned_id": null,
        "show_now_playing": false,
        "agent": null,
        "preview": null,
    });
    assert_eq!(admin.get("/api/frames").await.json(), json!([new, lounge]));
    assert_eq!(admin.get("/api/frames/1").await.json(), lounge);
    let r = admin.get("/api/frames/3").await;
    assert_eq!(
        (r.status, r.detail().as_str()),
        (StatusCode::NOT_FOUND, "frame not found")
    );
}

#[tokio::test]
async fn previews() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    s.add_frame("a").await;
    s.sql(
        "INSERT INTO poster (id, filename, title_above) VALUES (1, 'p.jpg', ''), (2, 'q.jpg', 'Q')",
    )
    .await;
    s.sql(
        "INSERT INTO trailer (id, youtube_id, title, cache_status) \
         VALUES (1, 'aaaaaaaaaaa', 'A', 'ready'), (2, 'bbbbbbbbbbb', 'B', NULL)",
    )
    .await;
    for (kind, id, title, thumb) in [
        ("poster", 1, "p.jpg", "/images/p.jpg"),
        ("poster", 2, "Q", "/images/q.jpg"),
        ("trailer", 1, "A", "/videos/aaaaaaaaaaa.jpg"),
        (
            "trailer",
            2,
            "B",
            "https://i.ytimg.com/vi/bbbbbbbbbbb/mqdefault.jpg",
        ),
    ] {
        // All in the same second: the newest row wins.
        sqlx::query(
            "INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) \
             VALUES (1, ?, ?, ?)",
        )
        .bind(kind)
        .bind(id)
        .bind(T)
        .execute(&s.state.db.write)
        .await
        .unwrap();
        let p = admin.get("/api/frames").await.json()[0]["preview"].take();
        assert_eq!(
            p,
            json!({"type": kind, "title": title, "thumb_url": thumb,
                "shown_at": "2026-12-29T02:33:00Z"})
        );
    }
    admin.delete("/api/trailers/2").await;
    let f = admin.get("/api/frames/1").await.json();
    assert_eq!(f["preview"], Value::Null, "the item is gone");
}

#[tokio::test]
async fn patch_changes_what_is_sent() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let id = s.add_frame("tv").await;
    let url = format!("/api/frames/{id}");
    for (sent, field, expected) in [
        (json!({"name": " Kitchen TV "}), "name", json!("Kitchen TV")),
        (json!({"rotation": 90}), "rotation", json!(90)),
        (json!({"rotation": 180}), "rotation", json!(180)),
        (json!({"rotation": 270}), "rotation", json!(270)),
        (json!({"rotation": 0}), "rotation", json!(0)),
        (
            json!({"interval_seconds": 120}),
            "interval_seconds",
            json!(120),
        ),
        // Clamped, not refused.
        (
            json!({"interval_seconds": 1}),
            "interval_seconds",
            json!(10),
        ),
        (
            json!({"interval_seconds": "999999"}),
            "interval_seconds",
            json!(86400),
        ),
        (
            json!({"content_mode": "pinned"}),
            "content_mode",
            json!("pinned"),
        ),
        (
            json!({"pinned_type": "trailer"}),
            "pinned_type",
            json!("trailer"),
        ),
        (json!({"pinned_type": ""}), "pinned_type", Value::Null),
        (json!({"pinned_id": 3}), "pinned_id", json!(3)),
        (json!({"pinned_id": null}), "pinned_id", Value::Null),
        (
            json!({"show_now_playing": true}),
            "show_now_playing",
            json!(true),
        ),
        (
            json!({"show_now_playing": "off"}),
            "show_now_playing",
            json!(false),
        ),
        (
            json!({"show_now_playing": 1}),
            "show_now_playing",
            json!(true),
        ),
    ] {
        let mut wanted = admin.get(&url).await.json();
        wanted[field] = expected;
        let r = admin.patch_json(&url, &sent).await;
        assert_eq!(r.status, StatusCode::OK, "{sent}: {}", r.body);
        assert_eq!(r.json(), wanted, "{sent}: that field and no other");
        assert_eq!(admin.get(&url).await.json(), wanted, "{sent}");
    }
    let r = admin.patch_json(&url, &json!({"name": ""})).await;
    assert_eq!(r.json()["name"], Value::Null);
    // Unknown and read-only keys, such as the UI sending back what it got.
    let before = admin.get(&url).await.json();
    let r = admin
        .patch_json(&url, &json!({"id": 9, "agent": {}, "last_seen": "x"}))
        .await;
    assert_eq!((r.status, r.json()), (StatusCode::OK, before));
}

#[tokio::test]
async fn a_bad_patch_changes_nothing() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let id = s.add_frame("tv").await;
    let url = format!("/api/frames/{id}");
    let before = admin.get(&url).await.json();
    for (field, bad) in [
        ("interval_seconds", json!("soon")),
        ("interval_seconds", Value::Null),
        ("name", json!(42)),
        ("name", json!("x".repeat(256))),
        ("rotation", json!(45)),
        ("rotation", json!("90")),
        ("content_mode", json!("shuffle")),
        ("pinned_type", json!("song")),
        ("pinned_id", json!(0)),
        ("show_now_playing", json!([])),
        ("show_now_playing", Value::Null),
    ] {
        let mut body = json!({"name": "fine", "rotation": 90});
        body[field] = bad;
        let r = admin.patch_json(&url, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(r.detail().contains(field), "{body}: {}", r.body);
        assert_eq!(admin.get(&url).await.json(), before, "{body}");
    }
    let r = admin.patch_json(&url, &json!([1])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    for body in [json!({"name": "Ghost"}), json!({})] {
        let r = admin.patch_json("/api/frames/9999", &body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{body}");
    }
}

/// `config` is for what changes the picture; anything else, the name included,
/// would make a kiosk fetch `/config` for nothing.
#[tokio::test]
async fn a_kiosk_hears_about_a_new_rotation_or_interval() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let id = s.add_frame("tv").await;
    let other = s.add_frame("other").await;
    let mut events = s.state.events.subscribe(id);
    let mut others = s.state.events.subscribe(other);
    let url = format!("/api/frames/{id}");
    for body in [
        json!({"name": "x", "show_now_playing": true}),
        json!({"rotation": 0, "interval_seconds": 300}), // as they were
        json!({"rotation": 90}),
        json!({"rotation": 45}),
        json!({"interval_seconds": 60}),
    ] {
        admin.patch_json(&url, &body).await;
    }
    s.state.events.publish(Some(id), Event::NowPlaying);
    assert_eq!(events.recv().await, Some(Event::Config));
    assert_eq!(events.recv().await, Some(Event::Config));
    assert_eq!(events.recv().await, Some(Event::NowPlaying), "only two");
    s.state.events.publish(Some(other), Event::NowPlaying);
    assert_eq!(others.recv().await, Some(Event::NowPlaying));
}

#[tokio::test]
async fn commands() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let id = s.add_frame("tv").await;
    let url = format!("/api/frames/{id}/command");
    let mut events = s.state.events.subscribe(id);
    for (name, command) in [
        ("next", KioskCommand::Next),
        ("refresh", KioskCommand::Refresh),
    ] {
        let r = admin.post_json(&url, &json!({"command": name})).await;
        assert_eq!((r.status, r.json()), (StatusCode::OK, json!({"ok": true})));
        assert_eq!(events.recv().await, Some(Event::Command { command }));
    }
    for bad in [
        json!({"command": "reboot"}),
        json!({}),
        json!({"command": ""}),
    ] {
        let r = admin.post_json(&url, &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = admin
        .post_json("/api/frames/9999/command", &json!({"command": "next"}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_takes_the_history_and_the_tokens_along() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let (id, other) = (s.add_frame("a").await, s.add_frame("b").await);
    for frame in [id, other] {
        admin
            .post_json("/api/enrollment-tokens", &json!({"frame_id": frame}))
            .await;
    }
    s.sql("INSERT INTO frame_log (frame_id, content_type, content_id) VALUES (1, 'poster', 1), (2, 'poster', 1)")
        .await;
    let mut stream = s.events(id).await;
    let r = admin.delete(&format!("/api/frames/{id}")).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
    assert_eq!(stream.chunk().await, None, "its kiosk's stream ends");
    let r = admin.delete(&format!("/api/frames/{id}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let left = admin.get("/api/frames").await.json();
    assert_eq!(
        (left.as_array().unwrap().len(), &left[0]["id"]),
        (1, &json!(other))
    );
    assert_eq!(s.count("SELECT COUNT(*) FROM frame_log").await, 1);
    assert_eq!(s.count("SELECT COUNT(*) FROM enrollment_token").await, 1);
    // The deleted frame's token opens nothing.
    for what in ["config", "next", "events"] {
        assert_eq!(s.kiosk(id, what).await.status, StatusCode::NOT_FOUND);
    }
    // And its id isn't given out again.
    assert!(s.add_frame("c").await > other);
}

#[tokio::test]
async fn apply_defaults() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let r = admin.post("/api/frames/apply-defaults").await;
    assert_eq!(r.json(), json!({"updated": 0}));
    s.add_frame("a").await;
    s.add_frame("b").await;
    admin
        .patch_json(
            "/api/settings",
            &json!({"default_interval_seconds": 45, "default_rotation": 270,
                "default_content_mode": "pinned", "default_pinned_type": "trailer",
                "default_pinned_id": 4}),
        )
        .await;
    let mut events = s.state.events.subscribe(2);
    let r = admin.post("/api/frames/apply-defaults").await;
    assert_eq!(
        (r.status, r.json()),
        (StatusCode::OK, json!({"updated": 2}))
    );
    for f in admin.get("/api/frames").await.json().as_array().unwrap() {
        assert_eq!(
            (&f["interval_seconds"], &f["rotation"]),
            (&json!(45), &json!(270))
        );
        assert_eq!(f["content_mode"], "pinned");
        assert_eq!(
            (&f["pinned_type"], &f["pinned_id"]),
            (&json!("trailer"), &json!(4))
        );
    }
    assert_eq!(events.recv().await, Some(Event::Config));
}

/// Exact again: `DashboardSummary` in web/admin/api/types.ts.
#[tokio::test]
async fn the_dashboard_summary() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    s.sql("INSERT INTO frame (id, name, agent_hostname) VALUES (1, 'Lounge', 'pi'), (2, NULL, 'pi2'), (3, NULL, NULL)")
        .await;
    s.sql("INSERT INTO poster (id, filename, title_above, active) VALUES (1, 'a.jpg', 'A', 1), (2, 'b.jpg', NULL, 0)")
        .await;
    s.sql(
        "INSERT INTO trailer (id, youtube_id, title, active, cache_status) VALUES \
         (1, 'aaaaaaaaaaa', 'TA', 1, 'ready'), (2, 'bbbbbbbbbbb', 'TB', 1, 'error'), \
         (3, 'ccccccccccc', 'TC', 0, NULL)",
    )
    .await;
    s.sql(
        "INSERT INTO enrollment_token (token_hash, expires_at, used_at) \
         VALUES ('unused', 9999999999, NULL), ('used', 9999999999, 1), ('expired', 1, NULL)",
    )
    .await;
    s.sql(
        "INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) VALUES \
         (3, 'poster', 99, 1798511578), (2, 'trailer', 1, 1798511579), (1, 'poster', 1, 1798511580)",
    )
    .await;
    let r = admin.get("/api/dashboard/summary").await;
    assert_eq!(
        r.json(),
        json!({
            "posters_active": 1,
            "posters_total": 2,
            "trailers_active": 2,
            "trailers_total": 3,
            "trailers_ready": 1,
            "trailers_error": 1,
            "tokens_unused": 1,
            "activity": [
                {"frame_name": "Lounge", "content_type": "poster", "title": "A",
                 "thumb_url": "/images/a.jpg", "shown_at": "2026-12-29T02:33:00Z"},
                {"frame_name": "pi2", "content_type": "trailer", "title": "TA",
                 "thumb_url": "/videos/aaaaaaaaaaa.jpg", "shown_at": "2026-12-29T02:32:59Z"},
                {"frame_name": "Frame 3", "content_type": "poster", "title": null,
                 "thumb_url": null, "shown_at": "2026-12-29T02:32:58Z"},
            ],
        })
    );
    s.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20) \
         INSERT INTO frame_log (frame_id, content_type, content_id) SELECT 1, 'poster', 1 FROM n",
    )
    .await;
    let all = admin.get("/api/dashboard/summary").await.json();
    assert_eq!(all["activity"].as_array().unwrap().len(), 10);
}

#[tokio::test]
async fn an_api_token_works_without_csrf() {
    let s = TestServer::new().await;
    let id = s.add_frame("tv").await;
    let token = {
        let mut admin = s.admin().await;
        let r = admin
            .post_json("/api/api-tokens", &json!({"name": "ha"}))
            .await;
        r.json()["token"].as_str().unwrap().to_owned()
    };
    let mut ha = s.client();
    ha.bearer = Some(token);
    let r = ha
        .request(
            Method::POST,
            &format!("/api/frames/{id}/command"),
            Some(&json!({"command": "next"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
