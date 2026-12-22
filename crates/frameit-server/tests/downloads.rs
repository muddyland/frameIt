//! The trailer downloader against a fake yt-dlp (`fixtures/fake-yt-dlp`): what
//! it is started with, every way it can end, and who may start it.
//!
//! Ported: test_stability.py::TestDownloadClaiming, TestDownloadRetry and the
//! video cases of TestMaintenance. `/next` queueing a trailer is #6's; the rule
//! it calls, `maybe_enqueue`, is tested here.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::StatusCode;
use common::TestServer;
use frameit_server::downloader::{
    MAX_ATTEMPTS, Options, claim, max_used_bytes, maybe_enqueue, min_free_bytes, process, run,
    ytdlp_args,
};
use frameit_server::maintenance::{requeue_pending_downloads, sweep_orphan_videos};
use frameit_server::time::now;
use frameit_server::workers::Workers;
use serde_json::{Value, json};

const ID: &str = "dQw4w9WgXcQ";
const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake-yt-dlp");
/// Any executable will do: the server only looks whether it is there.
const FFMPEG: &str = "/bin/sh";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0 fake thumbnail";

struct Rig {
    s: TestServer,
    opts: Options,
}

/// A server whose yt-dlp is the fake one, behaving as `mode` says.
async fn rig(mode: &str) -> Rig {
    rig_with(mode, &[]).await
}

async fn rig_with(mode: &str, extra: &[(&str, &str)]) -> Rig {
    let mut env = vec![
        ("YTDLP_BIN", FAKE),
        ("FFMPEG_BIN", FFMPEG),
        ("DENO_BIN", "/opt/deno"),
        // 258 MB free is enough then, for a small CI disk.
        ("MAX_DOWNLOAD_MB", "1"),
    ];
    env.extend_from_slice(extra);
    let s = TestServer::with_env(&env).await;
    let rig = Rig {
        s,
        opts: Options {
            timeout: Duration::from_secs(30),
            thumbnail_origin: thumbnails().await,
            ..Options::default()
        },
    };
    rig.mode(mode);
    rig
}

/// A stand-in for i.ytimg.com that knows one path.
async fn thumbnails() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        &format!("/vi/{ID}/mqdefault.jpg"),
        axum::routing::get(|| async { JPEG }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await });
    origin
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Row {
    cache_status: Option<String>,
    cached_filename: Option<String>,
    download_attempts: i64,
    last_error: Option<String>,
}

impl Row {
    fn status(&self) -> &str {
        self.cache_status.as_deref().unwrap_or("null")
    }
}

impl Rig {
    fn path(&self, name: &str) -> PathBuf {
        self.s.dir.path().join(name)
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.path("mode"), mode).unwrap();
    }

    async fn add(&self) {
        self.add_id(ID).await;
    }

    async fn add_id(&self, id: &str) {
        self.sql(&format!(
            "INSERT INTO trailer (youtube_id, title) VALUES ('{id}', 't')"
        ))
        .await;
    }

    /// Test-only SQL, built from constants.
    async fn sql(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.s.state.db.write)
            .await
            .unwrap();
    }

    async fn row(&self) -> Row {
        sqlx::query_as(
            "SELECT cache_status, cached_filename, download_attempts, last_error \
             FROM trailer WHERE youtube_id = ?",
        )
        .bind(ID)
        .fetch_one(&self.s.state.db.write)
        .await
        .unwrap()
    }

    async fn download(&self) {
        process(&self.s.state, ID, &self.opts).await.unwrap();
    }

    /// The names in the videos directory, sorted.
    fn videos(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.path("videos"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// How often the fake was started.
    fn runs(&self) -> usize {
        std::fs::read_to_string(self.path("runs")).map_or(0, |s| s.lines().count())
    }

    fn recorded(&self, name: &str) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(name)).unwrap();
        raw.split_terminator('\0').map(str::to_owned).collect()
    }

    /// The pids of a hanging fake and its child, once both run.
    async fn pids(&self) -> Vec<u32> {
        let path = self.path("pids");
        eventually("the fake to start", || path.exists()).await;
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        text.split_whitespace()
            .map(|p| p.parse().unwrap())
            .collect()
    }

    async fn wait_for(&self, status: &str) -> Row {
        for _ in 0..200 {
            let row = self.row().await;
            if row.status() == status {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never became {status}: {:?}", self.row().await);
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("waited 10 s for {what}");
}

/// Gone, or a zombie nobody has reaped (in a container without an init).
fn dead(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_or(true, |s| s.rsplit(") ").next().unwrap().starts_with('Z'))
}

async fn all_dead(pids: &[u32]) {
    assert_eq!(pids.len(), 2, "{pids:?}");
    eventually("yt-dlp and its child to be gone", || {
        pids.iter().all(|p| dead(*p))
    })
    .await;
}

// ── The command ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_download_runs_exactly_this_command() {
    let r = rig("ok").await;
    r.add().await;
    r.download().await;

    let out = format!("{}/{ID}.%(ext)s", r.path("videos").display());
    assert_eq!(
        r.recorded("argv"),
        [
            "--format",
            "bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]\
             /bestvideo[height<=720]+bestaudio/best[height<=720]",
            "--max-filesize",
            "1048576",
            "--socket-timeout",
            "30",
            "--retries",
            "2",
            "--no-playlist",
            "--no-config",
            "--no-exec",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--js-runtimes",
            "deno:/opt/deno",
            "-o",
            out.as_str(),
            "--merge-output-format",
            "mp4",
            "--",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        ]
    );

    let row = r.row().await;
    assert_eq!(row.status(), "ready");
    assert_eq!(row.cached_filename.as_deref(), Some("dQw4w9WgXcQ.mp4"));
    assert_eq!((row.download_attempts, row.last_error), (1, None));
    assert_eq!(r.videos(), ["dQw4w9WgXcQ.jpg", "dQw4w9WgXcQ.mp4"]);
    assert_eq!(
        std::fs::read(r.path("videos/dQw4w9WgXcQ.jpg")).unwrap(),
        JPEG
    );

    let served = r.s.get("/videos/dQw4w9WgXcQ.mp4").await;
    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(served.body, "fake mp4 content");
}

/// Everything the server was started with stays out of yt-dlp's environment,
/// `SECRET_KEY` above all. The test process has plenty (cargo sets CARGO_*).
#[tokio::test]
async fn the_environment_is_cleared() {
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let r = rig("ok").await;
    r.add().await;
    r.download().await;
    let env = r.recorded("environ");
    let mut names: Vec<&str> = env.iter().map(|v| v.split('=').next().unwrap()).collect();
    names.retain(|n| *n != "PYTHONPATH"); // passed on when the server has one
    names.sort_unstable();
    assert_eq!(names, ["HOME", "PATH", "PYTHONNOUSERSITE"], "{env:?}");
    assert!(env.contains(&"HOME=/tmp".to_owned()));
    // HOME is world-writable outside a container, and Python would run code from
    // the packages in it.
    assert!(env.contains(&"PYTHONNOUSERSITE=1".to_owned()));
    // ffmpeg's directory first, so yt-dlp finds that one.
    assert!(env.iter().any(|v| v.starts_with("PATH=/bin:")), "{env:?}");
}

#[tokio::test]
async fn without_ffmpeg_only_merged_streams_are_asked_for() {
    let r = rig_with("ok", &[("FFMPEG_BIN", "/nonexistent/ffmpeg")]).await;
    r.add().await;
    r.download().await;
    let argv = r.recorded("argv");
    assert_eq!(argv[..2], ["--format", "best[height<=720]/best"]);
    assert!(!argv.iter().any(|a| a == "--merge-output-format"));
    assert_eq!(argv[argv.len() - 2], "--");
    assert_eq!(r.row().await.status(), "ready");
}

/// `%` starts a field in yt-dlp's output template.
#[tokio::test]
async fn a_percent_sign_in_the_directory_is_escaped() {
    let dir = tempfile::tempdir().unwrap();
    let videos = dir.path().join("100%(id)s");
    let r = rig_with("ok", &[("VIDEOS_DIR", videos.to_str().unwrap())]).await;
    let args = ytdlp_args(&r.s.state.config, ID).unwrap();
    let out = args[args.iter().position(|a| a == "-o").unwrap() + 1]
        .to_str()
        .unwrap();
    assert!(out.ends_with("/100%%(id)s/dQw4w9WgXcQ.%(ext)s"), "{out}");
}

/// The add route only stores valid ids, but an imported v1 database (#14) could
/// hold anything.
#[tokio::test]
async fn an_id_that_is_not_one_never_reaches_the_command_line() {
    let r = rig("ok").await;
    for bad in ["--exec=id", "../../etc/x", "dQw4w9WgXc", "dQw4w9WgXcQQ"] {
        r.add_id(bad).await;
        process(&r.s.state, bad, &r.opts).await.unwrap();
    }
    assert_eq!(r.runs(), 0);
}

// ── How a run can end ───────────────────────────────────────────────────────

#[tokio::test]
async fn a_failure_keeps_the_end_of_stderr_and_no_files() {
    let r = rig("fail").await;
    r.add().await;
    r.download().await;
    let row = r.row().await;
    assert_eq!((row.status(), row.download_attempts), ("error", 1));
    assert_eq!(row.cached_filename, None);
    let error = row.last_error.unwrap();
    assert_eq!(error.chars().count(), 255, "{error}");
    assert!(
        error.ends_with("ERROR: [youtube] dQw4w9WgXcQ: Video unavailable"),
        "{error}"
    );
    assert_eq!(r.videos(), [""; 0], "the partial file is gone");
}

#[tokio::test]
async fn a_failure_without_a_message_names_the_exit_code() {
    let r = rig("quiet-fail").await;
    r.add().await;
    r.download().await;
    let error = r.row().await.last_error.unwrap();
    assert!(error.contains("exit status: 3"), "{error}");
}

#[tokio::test]
async fn a_video_over_the_size_limit_is_an_error() {
    let r = rig("oversize").await;
    r.add().await;
    r.download().await;
    let row = r.row().await;
    assert_eq!(row.status(), "error");
    assert!(row.last_error.unwrap().contains("size limit"));
}

#[tokio::test]
async fn a_hanging_download_is_killed_with_its_children() {
    let mut r = rig("hang").await;
    r.opts.timeout = Duration::from_secs(1);
    r.add().await;
    r.download().await;
    let row = r.row().await;
    assert_eq!(row.status(), "error");
    assert_eq!(row.last_error.as_deref(), Some("timed out after 1 s"));
    assert_eq!(r.videos(), [""; 0]);
    all_dead(&r.pids().await).await;
}

/// yt-dlp's own limit doesn't add up segments, so the server measures the files.
#[tokio::test]
async fn a_download_that_outgrows_its_space_is_killed_with_its_children() {
    let r = rig("segments-hang").await;
    assert_eq!(max_used_bytes(&r.s.state.config), (2 + 128) << 20);
    r.add().await;
    let start = std::time::Instant::now();
    r.download().await;
    assert!(start.elapsed() < r.opts.timeout / 2, "not the time limit");
    let row = r.row().await;
    assert_eq!(row.status(), "error");
    assert_eq!(
        row.last_error.as_deref(),
        Some("over the size limit: its files took more than 130 MB")
    );
    assert_eq!(r.videos(), [""; 0]);
    all_dead(&r.pids().await).await;
}

#[tokio::test]
async fn a_download_that_outgrew_its_space_just_before_finishing_is_an_error() {
    let r = rig("segments").await;
    r.add().await;
    r.download().await;
    let row = r.row().await;
    assert_eq!((row.status(), &row.cached_filename), ("error", &None));
    assert!(row.last_error.unwrap().contains("size limit"));
    assert_eq!(r.videos(), [""; 0]);
}

#[tokio::test]
async fn a_nearly_full_disk_stops_a_download_before_it_starts() {
    let mut r = rig("ok").await;
    let need = min_free_bytes(&r.s.state.config);
    assert_eq!(
        need,
        (2 + 256) << 20,
        "twice the largest video, plus 256 MB"
    );
    r.opts.free_bytes = |_| Ok((258 << 20) - 1);
    r.add().await;
    r.download().await;
    let row = r.row().await;
    assert_eq!(row.status(), "error");
    assert_eq!(
        row.last_error.as_deref(),
        Some("only 257 MB free, need 258 MB")
    );
    assert_eq!(r.runs(), 0);
}

#[tokio::test]
async fn a_missing_thumbnail_does_not_fail_the_download() {
    let mut r = rig("ok").await;
    r.opts.thumbnail_origin += "/nowhere";
    r.add().await;
    r.download().await;
    assert_eq!(r.row().await.status(), "ready");
    assert_eq!(r.videos(), ["dQw4w9WgXcQ.mp4"]);
}

// ── Claiming ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_claim_is_exclusive() {
    let r = rig("ok").await;
    r.add().await;
    assert!(claim(&r.s.state, ID).await.unwrap().is_some());
    assert!(claim(&r.s.state, ID).await.unwrap().is_none());
    let row = r.row().await;
    assert_eq!((row.status(), row.download_attempts), ("downloading", 1));
    // A second server's worker, then: it leaves the video alone.
    r.download().await;
    assert_eq!((r.runs(), r.row().await), (0, row));
}

#[tokio::test]
async fn errored_and_pending_rows_can_be_claimed_ready_ones_cannot() {
    let r = rig("ok").await;
    r.add().await;
    for (status, claimable) in [("error", true), ("pending", true), ("ready", false)] {
        r.sql(&format!("UPDATE trailer SET cache_status = '{status}'"))
            .await;
        let got = claim(&r.s.state, ID).await.unwrap();
        assert_eq!(got.is_some(), claimable, "{status}");
    }
    assert!(claim(&r.s.state, "not_there_1").await.unwrap().is_none());
}

// ── Queueing and retries ────────────────────────────────────────────────────

#[tokio::test]
async fn adding_a_trailer_downloads_it_and_adding_it_again_does_not() {
    let r = rig("ok").await;
    let worker = tokio::spawn(run(r.s.state.clone(), r.opts.clone()));
    let mut admin = r.s.admin().await;
    let body = json!({ "url_or_id": ID, "title": "T" });
    let added = admin.post_json("/api/trailers", &body).await;
    assert_eq!(added.status, StatusCode::CREATED);
    r.wait_for("ready").await;

    let again = admin.post_json("/api/trailers", &body).await;
    assert_eq!(again.status, StatusCode::OK);
    assert!(!r.s.state.downloads.is_waiting(ID));
    let t = &admin.get("/api/trailers").await.json()[0];
    assert_eq!(t["cached_url"], "/videos/dQw4w9WgXcQ.mp4");
    assert_eq!(t["thumb_url"], "/videos/dQw4w9WgXcQ.jpg");
    assert_eq!(r.runs(), 1);
    worker.abort();
}

#[tokio::test]
async fn only_eligible_trailers_are_queued() {
    let r = rig("ok").await;
    r.add().await;
    let hour_ago = now() - 3600;
    for (set, queued) in [
        ("cache_status = 'pending'", false),
        ("cache_status = 'downloading'", false),
        ("cache_status = 'ready'", false),
        // Just failed, then failed long enough ago, then failed too often.
        (
            &*format!(
                "cache_status = 'error', download_attempts = 1, last_attempt_at = {}",
                now()
            ),
            false,
        ),
        (
            &*format!(
                "cache_status = 'error', download_attempts = {MAX_ATTEMPTS}, last_attempt_at = 0"
            ),
            false,
        ),
        // Last: a queued id stays queued here.
        (
            &*format!(
                "cache_status = 'error', download_attempts = 1, last_attempt_at = {hour_ago}"
            ),
            true,
        ),
    ] {
        r.sql(&format!("UPDATE trailer SET {set}")).await;
        maybe_enqueue(&r.s.state, ID).await.unwrap();
        assert_eq!(r.s.state.downloads.is_waiting(ID), queued, "{set}");
    }
}

#[tokio::test]
async fn a_failing_trailer_is_given_up_after_five_attempts() {
    let r = rig("quiet-fail").await;
    r.add().await;
    let worker = tokio::spawn(run(r.s.state.clone(), r.opts.clone()));
    for attempt in 1..=MAX_ATTEMPTS {
        requeue_pending_downloads(&r.s.state).await.unwrap();
        let row = r.wait_for("error").await;
        assert_eq!(row.download_attempts, attempt);
        // At once: still backing off.
        requeue_pending_downloads(&r.s.state).await.unwrap();
        assert!(!r.s.state.downloads.is_waiting(ID), "attempt {attempt}");
        r.sql("UPDATE trailer SET last_attempt_at = 0").await;
        if attempt < MAX_ATTEMPTS {
            // So that wait_for sees the next result, not this one.
            r.sql("UPDATE trailer SET cache_status = 'pending'").await;
        }
    }
    requeue_pending_downloads(&r.s.state).await.unwrap();
    assert!(!r.s.state.downloads.is_waiting(ID));
    assert_eq!(r.runs(), 5);
    worker.abort();
}

#[tokio::test]
async fn without_ytdlp_the_server_runs_and_trailers_play_from_youtube() {
    let r = rig_with("ok", &[("YTDLP_BIN", "/nonexistent/yt-dlp")]).await;
    assert!(!r.s.state.downloads.available());
    let mut admin = r.s.admin().await;
    let body = json!({ "url_or_id": ID, "title": "T" });
    let t = admin.post_json("/api/trailers", &body).await;
    assert_eq!(t.status, StatusCode::CREATED);
    assert_eq!(t.json()["cached_url"], Value::Null);
    requeue_pending_downloads(&r.s.state).await.unwrap();
    assert!(!r.s.state.downloads.is_waiting(ID));
    assert_eq!(r.row().await.download_attempts, 0, "no attempt is used up");
}

// ── Changes while a download runs ───────────────────────────────────────────

#[tokio::test]
async fn deleting_a_trailer_stops_its_download() {
    let r = rig("hang").await;
    let worker = tokio::spawn(run(r.s.state.clone(), r.opts.clone()));
    let mut admin = r.s.admin().await;
    let body = json!({ "url_or_id": ID, "title": "T" });
    let id = admin.post_json("/api/trailers", &body).await.json()["id"].clone();
    let pids = r.pids().await;
    let gone = admin.delete(&format!("/api/trailers/{id}")).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    all_dead(&pids).await;
    eventually("the partial file to go", || r.videos().is_empty()).await;
    assert_eq!(admin.get("/api/trailers").await.json(), json!([]));

    // And the worker is free for the next one.
    r.mode("ok");
    admin.post_json("/api/trailers", &body).await;
    r.wait_for("ready").await;
    worker.abort();
}

#[tokio::test]
async fn clearing_the_cache_restarts_a_running_download() {
    let r = rig("hang").await;
    let worker = tokio::spawn(run(r.s.state.clone(), r.opts.clone()));
    let mut admin = r.s.admin().await;
    let body = json!({ "url_or_id": ID, "title": "T" });
    let id = admin.post_json("/api/trailers", &body).await.json()["id"].clone();
    let pids = r.pids().await;
    r.mode("ok");
    let cleared = admin.delete(&format!("/api/trailers/{id}/cache")).await;
    assert_eq!(cleared.status, StatusCode::OK);
    all_dead(&pids).await;
    let row = r.wait_for("ready").await;
    assert_eq!((row.download_attempts, r.runs()), (1, 2));
    assert_eq!(r.videos(), ["dQw4w9WgXcQ.jpg", "dQw4w9WgXcQ.mp4"]);
    worker.abort();
}

/// The clear lands when yt-dlp is done and there is nothing left to stop, so only
/// the row says that the result isn't wanted any more.
#[tokio::test]
async fn a_download_that_finishes_after_its_cache_was_cleared_is_dropped() {
    let r = rig("finish-later").await;
    r.add().await;
    let job = tokio::spawn({
        let (state, opts) = (r.s.state.clone(), r.opts.clone());
        async move { process(&state, ID, &opts).await }
    });
    eventually("the video to be written", || {
        r.path("videos/dQw4w9WgXcQ.mp4").exists()
    })
    .await;
    r.sql("UPDATE trailer SET cache_status = NULL").await;
    std::fs::write(r.path("finish"), "").unwrap();
    job.await.unwrap().unwrap();
    let row = r.row().await;
    assert_eq!((row.status(), &row.cached_filename), ("null", &None));
    assert_eq!(r.videos(), [""; 0]);
}

#[tokio::test]
async fn shutdown_kills_the_download_and_gives_it_back() {
    let r = rig_with("hang", &[("FRAMEIT_DISABLE_WORKERS", "0")]).await;
    r.add().await;
    // The maintenance task queues it at start.
    let workers = Workers::start(&r.s.state);
    let pids = r.pids().await;
    assert_eq!(r.row().await.status(), "downloading");
    workers.stop().await;
    let row = r.row().await;
    assert_eq!((row.status(), row.download_attempts), ("pending", 0));
    all_dead(&pids).await;

    // The next start picks it up at once.
    requeue_pending_downloads(&r.s.state).await.unwrap();
    assert!(r.s.state.downloads.is_waiting(ID));
}

// ── Maintenance ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_orphan_sweep_removes_only_unreferenced_media() {
    let r = rig("ok").await;
    r.add().await;
    let touch = |name: &str| std::fs::write(r.path("videos").join(name), b"x").unwrap();
    let keep = [
        "dQw4w9WgXcQ.f137.mp4.part", // a download in progress
        "dQw4w9WgXcQ.jpg",
        "dQw4w9WgXcQ.mp4",
        "notes.part",
        "notmedia.txt",
    ];
    for name in keep {
        touch(name);
    }
    for name in [
        "orphaned11.mp4",
        "aaaaaaaaaaa.jpg",
        "aaaaaaaaaaa.f137.mp4.part",
    ] {
        touch(name);
    }
    assert_eq!(sweep_orphan_videos(&r.s.state).await.unwrap(), 3);
    assert_eq!(r.videos(), keep);
}

/// A symlink is removed itself; what it points at isn't touched.
#[tokio::test]
async fn the_orphan_sweep_does_not_follow_links() {
    let r = rig("ok").await;
    let outside = r.path("outside.mp4");
    std::fs::write(&outside, b"x").unwrap();
    std::os::unix::fs::symlink(&outside, r.path("videos/aaaaaaaaaaa.mp4")).unwrap();
    assert_eq!(sweep_orphan_videos(&r.s.state).await.unwrap(), 1);
    assert!(r.videos().is_empty() && Path::new(&outside).exists());
}

#[tokio::test]
async fn a_stalled_download_is_reset_and_a_fresh_one_left_alone() {
    let r = rig("ok").await;
    r.add().await;
    for (age, status) in [(60, "downloading"), (12 * 3600, "error")] {
        r.sql(&format!(
            "UPDATE trailer SET cache_status = 'downloading', download_attempts = 5, \
             last_attempt_at = {}",
            now() - age
        ))
        .await;
        requeue_pending_downloads(&r.s.state).await.unwrap();
        assert_eq!(r.row().await.status(), status, "{age} s");
    }
    assert_eq!(
        r.row().await.last_error.as_deref(),
        Some("download did not complete")
    );
}
