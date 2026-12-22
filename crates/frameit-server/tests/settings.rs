//! `GET/PATCH /api/settings` and the now-playing token.
//!
//! Ported from `tests/test_settings.py` (TestSettingsAPI, TestSignalPollSetting's
//! settings cases) and `tests/test_stability.py::TestInputCoercion::
//! test_settings_reject_bad_types`. The cases about `/next` and checkin
//! belong to #6.

mod common;

use axum::http::StatusCode;
use common::TestServer;
use frameit_server::session::credential_hash;
use serde_json::json;

#[tokio::test]
async fn get_returns_the_legacy_defaults() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c.get("/api/settings").await;
    assert_eq!(r.status, StatusCode::OK);
    let b = r.json();
    assert_eq!(b["default_title_above"], "Now Playing");
    assert_eq!(b["default_title_below"], "");
    assert_eq!(b["default_interval_seconds"], 300);
    assert_eq!(b["default_rotation"], 0);
    assert_eq!(b["default_content_mode"], "pool");
    assert_eq!(b["default_pinned_type"], "");
    assert!(b["default_pinned_id"].is_null());
    assert_eq!(b["pool_order"], "random");
    assert!(b["trailer_weight_percent"].is_null());
    assert_eq!(b["dashboard_refresh_seconds"], 30);
    assert_eq!(b["signal_poll_seconds"], 1);
    assert_eq!(b["log_retention_days"], 30);
    assert!(
        b["default_title_above_options"]
            .as_str()
            .unwrap()
            .starts_with("Now Playing\nComing Soon\n")
    );
    assert!(
        b["default_title_below_options"]
            .as_str()
            .unwrap()
            .ends_with("\nComing Soon to Theaters")
    );
    assert_eq!(b["now_playing_token_set"], false);
    assert_eq!(b["now_playing_stale_seconds"], 120);
    // The dropped strict-mode switches are gone.
    for k in [
        "strict_agent_auth",
        "strict_frame_auth",
        "allow_bypass_frames",
    ] {
        assert!(b.get(k).is_none(), "{k}");
    }
}

#[tokio::test]
async fn patch_titles_persist_and_partial_patches_leave_the_rest() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .patch_json(
            "/api/settings",
            &json!({ "default_title_above": "In Cinemas" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["default_title_above"], "In Cinemas");
    let r = c
        .patch_json(
            "/api/settings",
            &json!({ "default_title_below": "Buy Tickets Now" }),
        )
        .await;
    assert_eq!(r.json()["default_title_below"], "Buy Tickets Now");
    let b = c.get("/api/settings").await.json();
    assert_eq!(b["default_title_above"], "In Cinemas");
    assert_eq!(b["default_title_below"], "Buy Tickets Now");
}

#[tokio::test]
async fn patch_empty_string_clears_to_blank() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    c.patch_json("/api/settings", &json!({ "default_title_above": "" }))
        .await;
    assert_eq!(
        c.get("/api/settings").await.json()["default_title_above"],
        ""
    );
    let stored: Option<String> =
        sqlx::query_scalar("SELECT default_title_above FROM settings WHERE id = 1")
            .fetch_one(&s.state.db.read)
            .await
            .unwrap();
    assert_eq!(stored, None, "empty is stored as NULL, as legacy did");
}

#[tokio::test]
async fn signal_poll_seconds_clamps_and_rejects_bad_types() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let p = |v| json!({ "signal_poll_seconds": v });
    let r = c.patch_json("/api/settings", &p(json!(5))).await;
    assert_eq!(
        (r.status, r.json()["signal_poll_seconds"].clone()),
        (StatusCode::OK, json!(5))
    );
    assert_eq!(
        c.patch_json("/api/settings", &p(json!(0))).await.json()["signal_poll_seconds"],
        1
    );
    assert_eq!(
        c.patch_json("/api/settings", &p(json!(9999))).await.json()["signal_poll_seconds"],
        60
    );
    let r = c.patch_json("/api/settings", &p(json!("fast"))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.detail().contains("signal_poll_seconds"));
}

#[tokio::test]
async fn every_field_clamps_or_rejects_like_legacy() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    // (field, value sent, value stored) for the clamping fields.
    for (k, sent, stored) in [
        ("default_interval_seconds", json!(1), json!(10)),
        ("default_interval_seconds", json!(10_000_000), json!(86_400)),
        ("default_interval_seconds", json!("120"), json!(120)),
        ("dashboard_refresh_seconds", json!(1), json!(5)),
        ("dashboard_refresh_seconds", json!(99_999), json!(3600)),
        ("log_retention_days", json!(0), json!(1)),
        ("log_retention_days", json!(99_999), json!(3650)),
        ("log_retention_days", json!(null), json!(null)),
        ("log_retention_days", json!(""), json!(null)),
        ("now_playing_stale_seconds", json!(1), json!(10)),
        ("now_playing_stale_seconds", json!(99_999), json!(3600)),
        ("trailer_weight_percent", json!(40), json!(40)),
        ("trailer_weight_percent", json!(null), json!(null)),
        ("default_pinned_id", json!(7), json!(7)),
        ("default_pinned_id", json!(null), json!(null)),
        ("default_rotation", json!(90), json!(90)),
        ("default_content_mode", json!("pinned"), json!("pinned")),
        ("default_pinned_type", json!("trailer"), json!("trailer")),
        ("default_pinned_type", json!(""), json!("")),
        ("pool_order", json!("sequential"), json!("sequential")),
        (
            "default_title_above_options",
            json!(" A\nB "),
            json!("A\nB"),
        ),
    ] {
        let r = c.patch_json("/api/settings", &json!({ k: sent })).await;
        assert_eq!(r.status, StatusCode::OK, "{k}={sent}: {}", r.body);
        assert_eq!(r.json()[k], stored, "{k}={sent}");
    }
    // The 400s, each naming its field.
    for (k, sent) in [
        ("trailer_weight_percent", json!("lots")),
        ("trailer_weight_percent", json!(500)),
        ("trailer_weight_percent", json!(-1)),
        ("default_pinned_id", json!(0)),
        ("default_pinned_id", json!("x")),
        ("default_rotation", json!(45)),
        ("default_rotation", json!(null)),
        ("default_content_mode", json!("shuffle")),
        ("default_pinned_type", json!("song")),
        ("pool_order", json!("")),
        ("default_interval_seconds", json!(null)),
        ("default_interval_seconds", json!(true)),
        ("signal_poll_seconds", json!([1])),
        ("default_title_above", json!(42)),
        ("default_title_above", json!("x".repeat(256))),
        ("default_title_below_options", json!("x".repeat(4001))),
    ] {
        let r = c.patch_json("/api/settings", &json!({ k: sent })).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{k}={sent}: {}", r.body);
        assert!(r.detail().contains(k), "{k}={sent}: {}", r.detail());
    }
}

#[tokio::test]
async fn a_bad_field_writes_nothing() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .patch_json(
            "/api/settings",
            &json!({ "default_title_above": "Changed", "trailer_weight_percent": 500 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        c.get("/api/settings").await.json()["default_title_above"],
        "Now Playing"
    );
}

#[tokio::test]
async fn patch_body_must_be_an_object_and_unknown_keys_are_ignored() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    for body in [json!([1]), json!("x"), json!(null)] {
        let r = c.patch_json("/api/settings", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let before = c.get("/api/settings").await.json();
    let r = c
        .patch_json(
            "/api/settings",
            &json!({ "nope": 1, "now_playing_token_set": true, "strict_agent_auth": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), before);
}

#[tokio::test]
async fn now_playing_token_is_shown_once_and_stored_hashed() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c.post("/api/settings/now-playing-token").await;
    assert_eq!(r.status, StatusCode::OK);
    let token = r.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));

    let b = c.get("/api/settings").await;
    assert_eq!(b.json()["now_playing_token_set"], true);
    assert!(!b.body.contains(&token));
    let stored: String = sqlx::query_scalar("SELECT now_playing_token_hash FROM settings")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(stored, credential_hash(&token));

    // Regenerating replaces it.
    let again = c.post("/api/settings/now-playing-token").await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(again, token);
    let stored: String = sqlx::query_scalar("SELECT now_playing_token_hash FROM settings")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(stored, credential_hash(&again));
}

#[tokio::test]
async fn settings_need_an_admin() {
    let s = TestServer::new().await;
    s.admin().await;
    let mut anon = s.client();
    assert_eq!(
        anon.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        anon.patch_json("/api/settings", &json!({ "pool_order": "sequential" }))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        anon.post("/api/settings/now-playing-token").await.status,
        StatusCode::UNAUTHORIZED
    );
}
