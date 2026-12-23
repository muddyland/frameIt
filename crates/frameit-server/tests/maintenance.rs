//! The database sweeps. The ones for videos are in `downloads.rs`.
//!
//! Ported: test_stability.py::TestMaintenance, the two prune cases.

mod common;

use common::TestServer;
use frameit_server::maintenance::{prune_frame_logs, remove_expired_enrollment_tokens, run_once};

async fn with_logs() -> TestServer {
    let s = TestServer::new().await;
    s.add_frame("a").await;
    s.sql(
        "INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) VALUES \
         (1, 'poster', 1, unixepoch() - 90 * 86400), (1, 'poster', 2, unixepoch() - 29 * 86400), \
         (1, 'poster', 3, unixepoch())",
    )
    .await;
    s
}

const LOGS: &str = "SELECT COUNT(*) FROM frame_log";

#[tokio::test]
async fn old_history_is_pruned() {
    let s = with_logs().await;
    assert_eq!(
        prune_frame_logs(&s.state).await.unwrap(),
        1,
        "30 days is the default"
    );
    assert_eq!(s.count(LOGS).await, 2);
    assert_eq!(prune_frame_logs(&s.state).await.unwrap(), 0);
}

#[tokio::test]
async fn without_a_retention_history_is_kept() {
    let s = with_logs().await;
    for unset in [
        "UPDATE settings SET log_retention_days = NULL",
        "UPDATE settings SET log_retention_days = 0",
    ] {
        s.sql(unset).await;
        assert_eq!(prune_frame_logs(&s.state).await.unwrap(), 0, "{unset}");
    }
    assert_eq!(s.count(LOGS).await, 3);
}

const TOKENS: &str = "INSERT INTO enrollment_token (token_hash, expires_at, used_at) VALUES \
    ('expired', unixepoch() - 1, NULL), ('valid', unixepoch() + 60, NULL), ('used', 1, 1)";

#[tokio::test]
async fn expired_tokens_are_removed_and_used_ones_kept() {
    let s = TestServer::new().await;
    s.sql(TOKENS).await;
    assert_eq!(remove_expired_enrollment_tokens(&s.state).await.unwrap(), 1);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT token_hash FROM enrollment_token ORDER BY token_hash")
            .fetch_all(&s.state.db.read)
            .await
            .unwrap();
    assert_eq!(left, ["used", "valid"]);
}

#[tokio::test]
async fn the_task_runs_both() {
    let s = with_logs().await;
    s.sql(TOKENS).await;
    run_once(&s.state).await;
    assert_eq!(s.count(LOGS).await, 2);
    assert_eq!(s.count("SELECT COUNT(*) FROM enrollment_token").await, 2);
}
