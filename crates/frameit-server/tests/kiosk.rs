//! `/api/kiosk/{id}/{config,next,events}`. The choice itself is covered in
//! `src/selection.rs`; here it runs against a database.
//!
//! Ported: test_frames.py::TestFrameNext and ::TestSignalHeartbeat (reading
//! `/config` took over from the signal poll), and from test_stability.py
//! TestDuplicateAdvance, test_next_requeues_an_eligible_error and
//! test_next_no_longer_prunes_inline.

mod common;

use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::TestServer;
use frameit_server::events::{Event, KioskCommand};
use frameit_server::time::now;
use serde_json::{Value, json};

const WHAT: [&str; 3] = ["config", "next", "events"];

async fn last_seen(s: &TestServer) -> Option<i64> {
    sqlx::query_scalar("SELECT last_seen FROM frame WHERE id = 1")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap()
}

// ── Who gets in ─────────────────────────────────────────────────────────────

/// Only the status: an event stream has no end to read to.
async fn status(s: &TestServer, req: axum::http::request::Builder) -> StatusCode {
    use tower::ServiceExt;
    let req = req.body(Body::empty()).unwrap();
    s.app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn the_frame_token_is_required() {
    let s = TestServer::new().await;
    let (id, other) = (s.add_frame("a").await, s.add_frame("b").await);
    let good = s.state.keys.frame_token(id);
    let wrong = [
        "nope".to_owned(),
        "0".repeat(32),
        s.state.keys.frame_token(other),
        good[..31].to_owned(),
        format!("{good}0"),
        good.to_uppercase(),
    ];
    for what in WHAT {
        let url = format!("/api/kiosk/{id}/{what}");
        let get = |query: &str| Request::get(format!("{url}{query}"));
        assert_eq!(
            status(&s, get("")).await,
            StatusCode::UNAUTHORIZED,
            "{what}"
        );
        assert_eq!(status(&s, get("?t=")).await, StatusCode::UNAUTHORIZED);
        for t in &wrong {
            let r = status(&s, get(&format!("?t={t}"))).await;
            assert_eq!(r, StatusCode::UNAUTHORIZED, "{what} ?t={t}");
            let r = status(&s, get("").header("x-frame-token", t)).await;
            assert_eq!(r, StatusCode::UNAUTHORIZED, "{what} header {t}");
        }
        assert_eq!(status(&s, get(&format!("?t={good}"))).await, StatusCode::OK);
        let r = status(&s, get("").header("x-frame-token", &good)).await;
        assert_eq!(r, StatusCode::OK, "{what}");
    }
    let r = s.get(&format!("/api/kiosk/{id}/next")).await;
    assert_eq!(r.detail(), "invalid or missing frame token");
}

#[tokio::test]
async fn an_admin_gets_a_preview() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    let mut admin = s.admin().await;
    let cookie = admin.cookie.clone().unwrap();
    for what in WHAT {
        let url = format!("/api/kiosk/{id}/{what}");
        let req = Request::get(&url).header("cookie", &cookie);
        assert_eq!(status(&s, req).await, StatusCode::OK, "{what}");
        // A token that is sent must be right, whoever sends it.
        let req = Request::get(format!("{url}?t=nope")).header("cookie", &cookie);
        assert_eq!(status(&s, req).await, StatusCode::UNAUTHORIZED, "{what}");
        let req = Request::get(&url).header("cookie", "frameit_session=v1.1.9.x.y.z");
        assert_eq!(status(&s, req).await, StatusCode::UNAUTHORIZED, "{what}");
        assert_eq!(
            admin.get(&format!("/api/kiosk/9999/{what}")).await.status,
            StatusCode::NOT_FOUND
        );
    }
    // Looking at a preview doesn't make the screen online.
    assert_eq!(last_seen(&s).await, None);
}

// ── Config ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn config() {
    let s = TestServer::new().await;
    let id = s.add_frame("Lounge").await;
    s.sql("UPDATE frame SET rotation = 90, interval_seconds = 60")
        .await;
    let r = s.kiosk(id, "config").await;
    assert_eq!(
        r.json(),
        json!({"frame_id": id, "name": "Lounge", "rotation": 90, "interval_seconds": 60,
            "display_on": true})
    );
    assert!(last_seen(&s).await.is_some());
}

// ── Next ────────────────────────────────────────────────────────────────────

async fn library(s: &TestServer) {
    s.sql(
        "INSERT INTO poster (id, filename, title_above, title_below, sort_order, active) VALUES \
         (1, 'one.jpg', 'Above', '', 2, 1), (2, 'two.jpg', NULL, NULL, 1, 1), \
         (3, 'off.jpg', NULL, NULL, 0, 0)",
    )
    .await;
    s.sql(
        "INSERT INTO trailer (id, youtube_id, title, active, cache_status, cached_filename) VALUES \
         (1, 'aaaaaaaaaaa', 'A', 1, 'ready', 'aaaaaaaaaaa.mp4'), \
         (2, 'bbbbbbbbbbb', 'B', 1, 'downloading', NULL), (3, 'ccccccccccc', 'C', 0, NULL, NULL)",
    )
    .await;
}

#[tokio::test]
async fn an_empty_library() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    let empty = json!({"type": "empty", "rotation": 0, "interval_seconds": 300,
        "signal_poll_seconds": 1});
    assert_eq!(s.kiosk(id, "next").await.json(), empty);
    // Inactive items don't count.
    library(&s).await;
    s.sql("UPDATE poster SET active = 0").await;
    s.sql("UPDATE trailer SET active = 0").await;
    assert_eq!(s.kiosk(id, "next").await.json(), empty);
    assert_eq!(s.count("SELECT COUNT(*) FROM frame_log").await, 0);
}

/// The exact shapes, and the whole pool in order. Every request lands in the
/// same second or two, so this also shows that the order doesn't get stuck on
/// history rows with equal times.
#[tokio::test]
async fn the_shapes_in_sequential_order() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    library(&s).await;
    s.sql("UPDATE frame SET rotation = 180, interval_seconds = 60")
        .await;
    s.sql(
        "UPDATE settings SET pool_order = 'sequential', signal_poll_seconds = 5, \
         default_title_above_options = NULL, default_title_above = 'Default', \
         default_title_below_options = ' Only this ' || char(10)",
    )
    .await;
    let base = json!({"rotation": 180, "interval_seconds": 60, "signal_poll_seconds": 5});
    let with = |fields: Value| {
        let mut all = base.clone();
        all.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        all
    };
    let round = [
        with(json!({"type": "poster", "id": 2, "url": "/images/two.jpg",
            "title_above": "Default", "title_below": "Only this"})),
        // A blank title stays blank; only a missing one gets a banner.
        with(json!({"type": "poster", "id": 1, "url": "/images/one.jpg",
            "title_above": "Above", "title_below": ""})),
        with(
            json!({"type": "trailer", "id": 1, "youtube_id": "aaaaaaaaaaa", "title": "A",
            "cached_url": "/videos/aaaaaaaaaaa.mp4"}),
        ),
        with(
            json!({"type": "trailer", "id": 2, "youtube_id": "bbbbbbbbbbb", "title": "B",
            "cached_url": null}),
        ),
    ];
    for wanted in round.iter().chain(&round) {
        assert_eq!(&s.kiosk(id, "next").await.json(), wanted);
    }
    let log: Vec<(String, i64)> =
        sqlx::query_as("SELECT content_type, content_id FROM frame_log ORDER BY id LIMIT 4")
            .fetch_all(&s.state.db.read)
            .await
            .unwrap();
    let log: Vec<(&str, i64)> = log.iter().map(|(k, i)| (k.as_str(), *i)).collect();
    assert_eq!(
        log,
        [("poster", 2), ("poster", 1), ("trailer", 1), ("trailer", 2)]
    );
}

#[tokio::test]
async fn random_order_never_repeats_a_poster_or_shows_an_inactive_item() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    library(&s).await;
    s.sql("UPDATE trailer SET active = 0").await;
    let mut last = Value::Null;
    for _ in 0..10 {
        let next = s.kiosk(id, "next").await.json();
        assert_eq!(next["type"], "poster");
        assert!(next["id"] != 3 && next["id"] != last, "{next} after {last}");
        last = next["id"].clone();
    }
}

#[tokio::test]
async fn pinned() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    library(&s).await;
    let mut admin = s.admin().await;
    for (kind, pinned) in [("poster", 1), ("trailer", 2)] {
        let body = json!({"content_mode": "pinned", "pinned_type": kind, "pinned_id": pinned});
        admin.patch_json("/api/frames/1", &body).await;
        for _ in 0..3 {
            let next = s.kiosk(id, "next").await.json();
            assert_eq!((&next["type"], &next["id"]), (&json!(kind), &json!(pinned)));
        }
    }
    // An inactive item: back to the pool.
    let body = json!({"pinned_type": "poster", "pinned_id": 3});
    admin.patch_json("/api/frames/1", &body).await;
    let next = s.kiosk(id, "next").await.json();
    assert!(next["type"] != "empty" && next["id"] != 3, "{next}");
}

/// A kiosk that hits an unplayable video asks twice at once.
#[tokio::test]
async fn a_rapid_repeat_is_one_history_row() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    s.sql("INSERT INTO poster (filename) VALUES ('a.jpg')")
        .await;
    // Not a loop over time: both are in flight together.
    let (a, b) = tokio::join!(s.kiosk(id, "next"), s.kiosk(id, "next"));
    assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
    let rows = "SELECT COUNT(*) FROM frame_log";
    assert_eq!(s.count(rows).await, 1);
    s.sql("UPDATE frame_log SET shown_at = shown_at - 60").await;
    s.kiosk(id, "next").await;
    assert_eq!(s.count(rows).await, 2);
}

#[tokio::test]
async fn next_leaves_old_history_to_the_maintenance_sweep() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    s.sql("INSERT INTO poster (filename) VALUES ('a.jpg')")
        .await;
    s.sql("INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) VALUES (1, 'poster', 1, 1)")
        .await;
    s.kiosk(id, "next").await;
    assert_eq!(s.count("SELECT COUNT(*) FROM frame_log").await, 2);
}

#[tokio::test]
async fn next_queues_a_download_that_is_due() {
    const ID: &str = "dQw4w9WgXcQ";
    for (status, age, due) in [
        (None, 0, true),
        (Some("error"), 6 * 3600, true),
        (Some("error"), 0, false),
        (Some("downloading"), 0, false),
    ] {
        // Only yt-dlp's presence matters: no worker runs.
        let s = TestServer::with_env(&[("YTDLP_BIN", "/bin/sh")]).await;
        let id = s.add_frame("a").await;
        sqlx::query(
            "INSERT INTO trailer (youtube_id, title, cache_status, download_attempts, \
             last_attempt_at) VALUES (?, 'T', ?, 1, ?)",
        )
        .bind(ID)
        .bind(status)
        .bind(now() - age)
        .execute(&s.state.db.write)
        .await
        .unwrap();
        let next = s.kiosk(id, "next").await.json();
        assert_eq!(next["cached_url"], Value::Null);
        assert_eq!(s.state.downloads.is_waiting(ID), due, "{status:?} {age}");
    }
}

// ── Last seen ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn requests_refresh_last_seen_at_most_every_ten_seconds() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    for what in ["config", "next"] {
        s.sql("UPDATE frame SET last_seen = NULL").await;
        s.kiosk(id, what).await;
        assert!(last_seen(&s).await.is_some(), "{what}");
        // Recent enough to be left alone.
        let recent = now() - 5;
        sqlx::query("UPDATE frame SET last_seen = ?")
            .bind(recent)
            .execute(&s.state.db.write)
            .await
            .unwrap();
        s.kiosk(id, what).await;
        assert_eq!(last_seen(&s).await, Some(recent), "{what}");
        // Old, or from before the clock was set back.
        for stale in [now() - 300, now() + 86_400] {
            sqlx::query("UPDATE frame SET last_seen = ?")
                .bind(stale)
                .execute(&s.state.db.write)
                .await
                .unwrap();
            s.kiosk(id, what).await;
            assert!((now() - last_seen(&s).await.unwrap()).abs() < 5, "{what}");
        }
    }
}

// ── Events ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_command_reaches_the_open_stream() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let (id, other) = (s.add_frame("a").await, s.add_frame("b").await);
    let mut stream = s.events(id).await;
    let mut others = s.events(other).await;
    let command = format!("/api/frames/{id}/command");
    admin.post_json(&command, &json!({"command": "next"})).await;
    assert_eq!(
        stream.event().await,
        json!({"type": "command", "command": "next"})
    );
    let url = format!("/api/frames/{id}");
    admin.patch_json(&url, &json!({"rotation": 90})).await;
    assert_eq!(stream.event().await, json!({"type": "config"}));
    s.state
        .events
        .publish(Some(id), Event::Display { on: false });
    assert_eq!(
        stream.event().await,
        json!({"type": "display", "on": false})
    );
    // The other frame's first event is the first one meant for it.
    s.state.events.publish(Some(other), Event::NowPlaying);
    assert_eq!(others.event().await, json!({"type": "now_playing"}));
}

/// A kiosk that doesn't read for a while loses the oldest events, not the
/// stream.
#[tokio::test]
async fn a_lagging_stream_recovers() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    let mut stream = s.events(id).await;
    let publish = |command| s.state.events.publish(Some(id), Event::Command { command });
    for _ in 0..500 {
        publish(KioskCommand::Next);
    }
    publish(KioskCommand::Refresh);
    let mut skipped_to = 0;
    while stream.event().await["command"] != "refresh" {
        skipped_to += 1;
    }
    assert!(
        skipped_to < 500,
        "nothing was dropped, so this tests nothing"
    );
    publish(KioskCommand::Next);
    assert_eq!(stream.event().await["command"], "next");
}

/// The server can't tell an idle kiosk from one that lost its power: the socket
/// looks open for about 15 minutes. So the stream itself must not count, only
/// what the kiosk sends. The clock is moved, not waited for.
#[tokio::test]
async fn an_idle_stream_stays_open_but_only_requests_keep_the_frame_online() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    let mut stream = s.events(id).await;
    assert!(last_seen(&s).await.is_some(), "connecting counts");
    s.sql("UPDATE frame SET last_seen = 1").await;
    for _ in 0..4 {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(15)).await;
        tokio::time::resume();
        assert_eq!(stream.chunk().await.as_deref(), Some(":\n\n"));
        // A write that the stream left to a background task gets its turn here:
        // there is one write connection, and this waits in line behind it.
        tokio::task::yield_now().await;
        s.sql("UPDATE frame SET name = name").await;
    }
    assert_eq!(last_seen(&s).await, Some(1), "an open stream doesn't count");
    s.kiosk(id, "config").await;
    let seen = last_seen(&s).await.unwrap();
    assert!((now() - seen).abs() < 5, "a request counts: {seen}");
}

#[tokio::test]
async fn an_admins_stream_does_not_mark_the_frame_as_seen() {
    let s = TestServer::new().await;
    let id = s.add_frame("a").await;
    let admin = s.admin().await;
    let req = Request::get(format!("/api/kiosk/{id}/events"))
        .header("cookie", admin.cookie.as_ref().unwrap());
    assert_eq!(status(&s, req).await, StatusCode::OK);
    assert_eq!(last_seen(&s).await, None);
}
