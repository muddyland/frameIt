//! Periodic housekeeping, every `MAINTENANCE_INTERVAL_SECONDS`.
//!
//! One task runs the sweeps in turn. A sweep that fails is logged and the next
//! one still runs.

use std::collections::HashSet;

use crate::downloader::maybe_enqueue;
use crate::media::is_youtube_id;
use crate::state::AppState;
use crate::time::now;

/// A `downloading` row this old was left by a server that died: a download is
/// stopped after 20 minutes.
const STALLED_SECONDS: i64 = 2 * 3600;

/// What yt-dlp leaves behind when it is killed, next to the files it finishes.
const DOWNLOAD_EXTENSIONS: &[&str] = &["mp4", "jpg", "part", "ytdl", "m4a", "webm"];

/// The task. Runs until it is aborted.
pub async fn run(state: AppState) {
    // Downloads a restart interrupted continue at once. The sweep that deletes
    // files waits for the first interval.
    requeue(&state).await;
    let every = state.config.maintenance_interval;
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        timer.tick().await;
        run_once(&state).await;
    }
}

pub async fn run_once(state: &AppState) {
    if let Err(e) = prune_frame_logs(state).await {
        tracing::error!("[maintenance] pruning the frame log failed: {e}");
    }
    if let Err(e) = remove_expired_enrollment_tokens(state).await {
        tracing::error!("[maintenance] removing expired enrollment tokens failed: {e}");
    }
    if let Err(e) = remove_expired_oidc_sessions(state).await {
        tracing::error!("[maintenance] removing expired OIDC sessions failed: {e}");
    }
    if let Err(e) = sweep_orphan_videos(state).await {
        tracing::error!("[maintenance] video sweep failed: {e}");
    }
    requeue(state).await;
}

async fn requeue(state: &AppState) {
    if let Err(e) = requeue_pending_downloads(state).await {
        tracing::error!("[maintenance] requeueing downloads failed: {e}");
    }
}

/// Deletes log rows older than the `log_retention_days` setting and returns how
/// many. Without that setting history is kept forever.
pub async fn prune_frame_logs(state: &AppState) -> Result<u64, sqlx::Error> {
    // With no retention set the comparison is with NULL, which matches nothing.
    let removed = sqlx::query(
        "DELETE FROM frame_log WHERE shown_at < \
         ? - (SELECT NULLIF(log_retention_days, 0) FROM settings WHERE id = 1) * 86400",
    )
    .bind(now())
    .execute(&state.db.write)
    .await?
    .rows_affected();
    if removed > 0 {
        tracing::info!("[maintenance] pruned {removed} frame log row(s)");
    }
    Ok(removed)
}

/// Deletes enrollment tokens that expired unused and returns how many. Used ones
/// stay: they are the record of which token became which frame.
pub async fn remove_expired_enrollment_tokens(state: &AppState) -> Result<u64, sqlx::Error> {
    let removed =
        sqlx::query("DELETE FROM enrollment_token WHERE used_at IS NULL AND expires_at <= ?")
            .bind(now())
            .execute(&state.db.write)
            .await?
            .rows_affected();
    if removed > 0 {
        tracing::info!("[maintenance] removed {removed} expired enrollment token(s)");
    }
    Ok(removed)
}

/// Deletes sessions that are over. They no longer work; this only tidies up.
pub async fn remove_expired_oidc_sessions(state: &AppState) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM oidc_session WHERE expires_at <= ?")
        .bind(now())
        .execute(&state.db.write)
        .await
        .map(|done| done.rows_affected())
}

/// Deletes cached media with no trailer row and returns how many files. Files of
/// a known trailer are never touched, partial ones included: a download may be
/// writing them.
pub async fn sweep_orphan_videos(state: &AppState) -> Result<usize, sqlx::Error> {
    // The directory first, then the rows. The other way round, a trailer added
    // and cached in between would look like an orphan.
    let mut names = Vec::new();
    if let Ok(mut dir) = tokio::fs::read_dir(&state.config.videos_dir).await {
        while let Ok(Some(entry)) = dir.next_entry().await {
            names.extend(entry.file_name().into_string());
        }
    }
    let known: HashSet<String> = sqlx::query_scalar("SELECT youtube_id FROM trailer")
        .fetch_all(&state.db.read)
        .await?
        .into_iter()
        .collect();
    let mut removed = 0;
    for name in names.iter().filter(|n| is_orphan(n, &known)) {
        match tokio::fs::remove_file(state.config.videos_dir.join(name)).await {
            Ok(()) => removed += 1,
            Err(e) => tracing::warn!("[maintenance] could not remove {name}: {e}"),
        }
    }
    if removed > 0 {
        tracing::info!("[maintenance] removed {removed} orphaned cache file(s)");
    }
    Ok(removed)
}

fn is_orphan(name: &str, known: &HashSet<String>) -> bool {
    let (Some((stem, _)), Some((_, ext))) = (name.split_once('.'), name.rsplit_once('.')) else {
        return false;
    };
    if known.contains(stem) {
        return false;
    }
    // As in legacy, any .mp4 or .jpg. The other extensions only on a name that
    // starts with a video id.
    matches!(ext, "mp4" | "jpg") || (is_youtube_id(stem) && DOWNLOAD_EXTENSIONS.contains(&ext))
}

/// Resets stalled downloads and queues everything that is due.
pub async fn requeue_pending_downloads(state: &AppState) -> Result<(), sqlx::Error> {
    let stalled: Vec<String> = sqlx::query_scalar(
        "UPDATE trailer SET cache_status = 'error', last_error = 'download did not complete' \
         WHERE cache_status = 'downloading' AND (last_attempt_at IS NULL OR last_attempt_at < ?) \
         RETURNING youtube_id",
    )
    .bind(now() - STALLED_SECONDS)
    .fetch_all(&state.db.write)
    .await?;
    for id in &stalled {
        tracing::warn!("[maintenance] reset the stalled download of {id}");
    }
    // `maybe_enqueue` leaves pending rows to their owner. Here there is none:
    // the server that had them queued is gone, or they are still waiting, and
    // then this changes nothing.
    let pending: Vec<String> =
        sqlx::query_scalar("SELECT youtube_id FROM trailer WHERE cache_status = 'pending'")
            .fetch_all(&state.db.read)
            .await?;
    for id in &pending {
        state.downloads.enqueue(id);
    }
    let active: Vec<String> = sqlx::query_scalar(
        "SELECT youtube_id FROM trailer WHERE active = 1 \
         AND (cache_status IS NULL OR cache_status = 'error') ORDER BY id",
    )
    .fetch_all(&state.db.read)
    .await?;
    for id in &active {
        maybe_enqueue(state, id).await?;
    }
    Ok(())
}
