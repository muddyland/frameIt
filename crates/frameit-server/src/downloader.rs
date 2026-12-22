//! Caches trailers: one worker, one yt-dlp process at a time.
//!
//! Threat: yt-dlp is a large program that parses whatever YouTube sends and
//! runs YouTube's JavaScript in deno. The admin chooses which video. What this
//! module guarantees:
//!
//! - argv only, never a shell, with the fixed flags in [`ytdlp_args`]. The one
//!   variable is an id that passed [`is_youtube_id`], inside a URL, after `--`:
//!   it can't become an option or another site;
//! - nothing under `HOME` adds options or Python code. It is `/tmp`, which any
//!   local user can write to when the server runs outside a container.
//!   `--no-config` and `--no-exec` cover options, `--no-plugin-dirs` yt-dlp's
//!   plugins, and `PYTHONNOUSERSITE` Python's own per-user packages;
//! - a cleared environment (`PATH`, `HOME`, `PYTHONNOUSERSITE`, `PYTHONPATH`),
//!   so `SECRET_KEY` and the rest of the server's environment stay out of it;
//! - a wall-clock limit, a free-disk check before the start, and a limit on the
//!   space its files take while it runs ([`max_used_bytes`]). A full disk would
//!   take the database down with it;
//! - its own process group, killed as a whole, so ffmpeg and deno don't outlive
//!   a stopped yt-dlp.
//!
//! What it doesn't do: yt-dlp runs as the server's own user, in the same
//! container. A code-execution bug in yt-dlp, ffmpeg or deno can read what the
//! server can, the database and `secret.key` included. `--max-filesize` counts
//! each HTTP response on its own, so a video served in segments passes it at any
//! length; only the space limit stops that one. The space limit is measured four
//! times a second, with 128 MB in reserve for what is written in between, and
//! doesn't see what other programs write to the same disk. The environment has no
//! proxy variables, so downloads need direct internet access.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};

use crate::config::Config;
use crate::media::{ImageFormat, is_youtube_id, sniff_image_format};
use crate::state::AppState;
use crate::time::now;
use crate::trailers::THUMBNAIL_ORIGIN;

pub const MAX_ATTEMPTS: i64 = 5;
const RETRY_BASE_SECONDS: i64 = 300;
const RETRY_MAX_SECONDS: i64 = 21_600;
/// `trailer.last_error` keeps this many characters, from the end: yt-dlp prints
/// its warnings first and the reason last.
const MAX_ERROR_CHARS: usize = 255;
/// How much of yt-dlp's stderr is held in memory.
const STDERR_TAIL: usize = 8 * 1024;
const MAX_THUMBNAIL: usize = 2 * 1024 * 1024;
/// How often a running download's files are measured. Often, because ffmpeg's
/// merge writes as fast as the disk goes, not as fast as the network.
const SIZE_CHECK_EVERY: Duration = Duration::from_millis(250);

/// What tests replace.
#[derive(Clone)]
pub struct Options {
    /// Wall-clock limit for one yt-dlp run.
    pub timeout: Duration,
    /// Free bytes on the filesystem holding a directory.
    pub free_bytes: fn(&Path) -> io::Result<u64>,
    /// Where `/vi/<id>/mqdefault.jpg` is fetched from.
    pub thumbnail_origin: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(20 * 60),
            free_bytes,
            thumbnail_origin: THUMBNAIL_ORIGIN.to_owned(),
        }
    }
}

fn free_bytes(dir: &Path) -> io::Result<u64> {
    let st = nix::sys::statvfs::statvfs(dir)?;
    // The field types differ between targets (32-bit ones use u32).
    #[allow(clippy::useless_conversion)]
    let (blocks, size) = (
        u64::from(st.blocks_available()),
        u64::from(st.fragment_size()),
    );
    Ok(blocks.saturating_mul(size))
}

/// Less free space than this and no download starts.
pub fn min_free_bytes(config: &Config) -> u64 {
    config
        .max_download_bytes
        .saturating_mul(2)
        .saturating_add(256 * 1024 * 1024)
}

/// More than this in a download's files, partial ones included, and it is
/// stopped. 128 MB less than [`min_free_bytes`]: at that size itself the disk
/// could be full already, and files keep growing between two measurements. A
/// video at the size limit still fits together with its audio and the merged
/// copy of both.
pub fn max_used_bytes(config: &Config) -> u64 {
    min_free_bytes(config) - 128 * 1024 * 1024
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

// ── The queue ───────────────────────────────────────────────────────────────

/// The download queue. It only avoids queueing an id twice; who may download is
/// decided in the database, by [`claim`].
pub struct Downloads {
    available: bool,
    tx: mpsc::UnboundedSender<String>,
    rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<String>>,
    waiting: Mutex<HashSet<String>>,
    /// The id being downloaded, and how to stop it.
    current: Mutex<Option<(String, Arc<Notify>)>>,
}

/// Nothing panics while holding these locks; recover rather than cascade.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Downloads {
    pub fn new(ytdlp: &Path) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            available: is_executable(ytdlp),
            tx,
            rx: tokio::sync::Mutex::new(rx),
            waiting: Mutex::default(),
            current: Mutex::default(),
        }
    }

    /// Whether yt-dlp is installed. Without it nothing is ever queued and
    /// trailers play from YouTube.
    pub fn available(&self) -> bool {
        self.available
    }

    /// Queues a download. No-op if the id is already waiting.
    pub fn enqueue(&self, youtube_id: &str) {
        if self.available && lock(&self.waiting).insert(youtube_id.to_owned()) {
            // The receiver lives in `self`, so this can't fail.
            let _ = self.tx.send(youtube_id.to_owned());
        }
    }

    /// Whether `youtube_id` is queued and not started yet.
    pub fn is_waiting(&self, youtube_id: &str) -> bool {
        lock(&self.waiting).contains(youtube_id)
    }

    /// Stops the download of `youtube_id` if it is the one running.
    pub fn cancel(&self, youtube_id: &str) {
        if let Some((id, stop)) = &*lock(&self.current)
            && id == youtube_id
        {
            // Keeps a permit, so it isn't lost before the job listens.
            stop.notify_one();
        }
    }

    pub(crate) fn current(&self) -> Option<String> {
        lock(&self.current).as_ref().map(|(id, _)| id.clone())
    }

    async fn next(&self) -> Option<String> {
        let id = self.rx.lock().await.recv().await?;
        lock(&self.waiting).remove(&id);
        Some(id)
    }
}

/// The worker. Runs until its task is aborted.
pub async fn run(state: AppState, opts: Options) {
    while let Some(id) = state.downloads.next().await {
        if let Err(e) = process(&state, &id, &opts).await {
            tracing::error!("[video-cache] {id}: {e}");
        }
    }
}

// ── Retry rules, ported from legacy ─────────────────────────────────────────

/// Whether a failed download has waited long enough: 5 minutes, doubling, at
/// most 6 hours, and never after [`MAX_ATTEMPTS`].
pub fn retry_due(attempts: i64, last_attempt_at: Option<i64>, now: i64) -> bool {
    if attempts >= MAX_ATTEMPTS {
        return false;
    }
    let Some(last) = last_attempt_at else {
        return true;
    };
    let wait = RETRY_BASE_SECONDS << (attempts - 1).max(0);
    now - last >= wait.min(RETRY_MAX_SECONDS)
}

/// Queues a trailer that isn't cached if it is eligible right now. `pending` and
/// `downloading` belong to someone already. For the kiosk's `next` (#6), which
/// calls it when it hands out a trailer without a cached file.
pub async fn maybe_enqueue(state: &AppState, youtube_id: &str) -> Result<(), sqlx::Error> {
    let row: Option<(Option<String>, i64, Option<i64>)> = sqlx::query_as(
        "SELECT cache_status, download_attempts, last_attempt_at FROM trailer WHERE youtube_id = ?",
    )
    .bind(youtube_id)
    .fetch_optional(&state.db.read)
    .await?;
    let Some((status, attempts, last)) = row else {
        return Ok(());
    };
    let eligible = match status.as_deref() {
        None => true,
        Some("error") => retry_due(attempts, last, now()),
        Some(_) => false,
    };
    if eligible {
        state.downloads.enqueue(youtube_id);
    }
    Ok(())
}

// ── One download ────────────────────────────────────────────────────────────

/// Marks the trailer as downloading and returns its row id, or `None` if it is
/// gone, cached, or claimed already. One conditional UPDATE, so two workers (an
/// old and a new server during a restart) can't both get it.
pub async fn claim(state: &AppState, youtube_id: &str) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE trailer SET cache_status = 'downloading', last_attempt_at = ?, \
         download_attempts = download_attempts + 1 \
         WHERE youtube_id = ? AND (cache_status IS NULL OR cache_status IN ('pending', 'error')) \
         RETURNING id",
    )
    .bind(now())
    .bind(youtube_id)
    .fetch_optional(&state.db.write)
    .await
}

enum Failure {
    /// The trailer or its cache was deleted meanwhile.
    Cancelled,
    Error(String),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Error(e.to_string())
    }
}

/// Downloads one trailer and records how it went.
pub async fn process(
    state: &AppState,
    youtube_id: &str,
    opts: &Options,
) -> Result<(), sqlx::Error> {
    // Ids come from the database, which #14 fills from a v1 file.
    if !is_youtube_id(youtube_id) {
        tracing::warn!("[video-cache] {youtube_id:?} is not a YouTube id, skipping");
        return Ok(());
    }
    // Registered before the claim: a delete that arrives in between finds it.
    let stop = Arc::new(Notify::new());
    *lock(&state.downloads.current) = Some((youtube_id.to_owned(), stop.clone()));
    let result = claimed(state, youtube_id, opts, &stop).await;
    *lock(&state.downloads.current) = None;
    result
}

async fn claimed(
    state: &AppState,
    youtube_id: &str,
    opts: &Options,
    stop: &Notify,
) -> Result<(), sqlx::Error> {
    let Some(row_id) = claim(state, youtube_id).await? else {
        tracing::info!("[video-cache] {youtube_id} is not up for download, skipping");
        return Ok(());
    };
    let videos = &state.config.videos_dir;
    let outcome = download(&state.config, youtube_id, opts, stop).await;
    // Every UPDATE below is conditional on still owning the claim: the trailer
    // may have been deleted, or its cache cleared, while this ran.
    let owned = match &outcome {
        Ok(()) => sqlx::query(
            "UPDATE trailer SET cache_status = 'ready', cached_filename = ?, last_error = NULL \
             WHERE id = ? AND cache_status = 'downloading'",
        )
        .bind(format!("{youtube_id}.mp4")),
        Err(Failure::Error(msg)) => sqlx::query(
            "UPDATE trailer SET cache_status = 'error', cached_filename = NULL, last_error = ? \
             WHERE id = ? AND cache_status = 'downloading'",
        )
        .bind(tail_chars(msg, MAX_ERROR_CHARS)),
        // Usually a no-op. If the cache was cleared just before the claim, this
        // gives the claim back, so the download queued after it can run.
        Err(Failure::Cancelled) => sqlx::query(
            "UPDATE trailer SET cache_status = ?, download_attempts = 0, last_attempt_at = NULL \
             WHERE id = ? AND cache_status = 'downloading'",
        )
        .bind(None::<String>),
    }
    .bind(row_id)
    .execute(&state.db.write)
    .await?
    .rows_affected()
        > 0;
    match outcome {
        Ok(()) if owned => {
            tracing::info!("[video-cache] cached {youtube_id}");
            return Ok(());
        }
        Err(Failure::Error(msg)) => tracing::warn!("[video-cache] {youtube_id} failed: {msg}"),
        Ok(()) | Err(Failure::Cancelled) => {
            tracing::info!("[video-cache] {youtube_id} was removed while downloading");
        }
    }
    remove_cached_files(videos, youtube_id).await;
    Ok(())
}

async fn download(
    config: &Config,
    youtube_id: &str,
    opts: &Options,
    stop: &Notify,
) -> Result<(), Failure> {
    let videos = &config.videos_dir;
    tokio::fs::create_dir_all(videos).await?;
    let (free, need) = ((opts.free_bytes)(videos)?, min_free_bytes(config));
    if free < need {
        return Err(Failure::Error(format!(
            "only {} MB free, need {} MB",
            free >> 20,
            need >> 20
        )));
    }
    run_ytdlp(config, youtube_id, opts.timeout, stop).await?;
    // It may have finished before the next measurement.
    let limit = max_used_bytes(config);
    if used_bytes(videos, youtube_id).await? > limit {
        return Err(too_large(limit));
    }
    // Over the size limit, yt-dlp skips the video and still exits 0.
    let made = tokio::fs::metadata(videos.join(format!("{youtube_id}.mp4"))).await;
    if !made.is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err(Failure::Error(
            "no mp4 produced (the video may exceed the size limit)".into(),
        ));
    }
    // Nice to have: a trailer without its thumbnail still plays.
    if let Err(e) = fetch_thumbnail(videos, youtube_id, &opts.thumbnail_origin).await {
        tracing::warn!("[video-cache] no thumbnail for {youtube_id}: {e}");
    }
    Ok(())
}

/// yt-dlp's complete command line.
pub fn ytdlp_args(config: &Config, youtube_id: &str) -> io::Result<Vec<OsString>> {
    // With ffmpeg, separate video and audio streams can be merged for 720p.
    // Without it only pre-merged streams work, usually 480p or less.
    let ffmpeg = is_executable(&config.ffmpeg_bin);
    let format = if ffmpeg {
        "bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]\
         /bestvideo[height<=720]+bestaudio\
         /best[height<=720]"
    } else {
        "best[height<=720]/best"
    };
    let mut js_runtime = OsString::from("deno:");
    js_runtime.push(&config.deno_bin);
    // Absolute, because yt-dlp expands a leading `~`; and `%` is its template
    // character.
    let videos = std::path::absolute(&config.videos_dir)?;
    let videos = videos
        .to_str()
        .ok_or_else(|| io::Error::other("VIDEOS_DIR is not valid UTF-8"))?
        .replace('%', "%%");

    let mut args: Vec<OsString> = vec![
        "--format".into(),
        format.into(),
        "--max-filesize".into(),
        config.max_download_bytes.to_string().into(),
        "--socket-timeout".into(),
        "30".into(),
        "--retries".into(),
        "2".into(),
        "--no-playlist".into(),
        "--no-config".into(),
        "--no-exec".into(),
        "--no-plugin-dirs".into(),
        "--no-cache-dir".into(),
        "--js-runtimes".into(),
        js_runtime,
        "-o".into(),
        format!("{videos}/{youtube_id}.%(ext)s").into(),
    ];
    if ffmpeg {
        args.extend(["--merge-output-format".into(), "mp4".into()]);
    }
    args.push("--".into());
    args.push(format!("https://www.youtube.com/watch?v={youtube_id}").into());
    Ok(args)
}

/// The server's `PATH`, with ffmpeg's directory first: that is how yt-dlp finds
/// ffmpeg and ffprobe.
fn child_path(config: &Config) -> OsString {
    let mut path = OsString::new();
    if let Some(dir) = config.ffmpeg_bin.parent() {
        path.push(dir);
        path.push(":");
    }
    path.push(std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()));
    path
}

/// Kills the process group when dropped, which is what happens when the worker
/// is aborted at shutdown.
struct ProcessGroup(Option<Pid>);

impl ProcessGroup {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            // ESRCH: it is gone already.
            let _ = killpg(pid, Signal::SIGKILL);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn run_ytdlp(
    config: &Config,
    youtube_id: &str,
    timeout: Duration,
    stop: &Notify,
) -> Result<(), Failure> {
    let mut command = Command::new(&config.ytdlp_bin);
    command
        .args(ytdlp_args(config, youtube_id)?)
        .env_clear()
        .env("PATH", child_path(config))
        .env("HOME", "/tmp")
        .env("PYTHONNOUSERSITE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(v) = std::env::var_os("PYTHONPATH") {
        command.env("PYTHONPATH", v);
    }
    let mut child = command
        .spawn()
        .map_err(|e| Failure::Error(format!("cannot run yt-dlp: {e}")))?;
    // process_group(0) makes the child's pid the group's id.
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    let mut group = ProcessGroup(pid.map(Pid::from_raw));
    let stderr = tokio::spawn(read_tail(child.stderr.take()));

    let failure = tokio::select! {
        status = child.wait() => {
            let status = status?;
            // Reaped: the pid may be someone else's from now on.
            group.0 = None;
            if status.success() {
                return Ok(());
            }
            // Bounded: something it left behind could hold the pipe open.
            let said = tokio::time::timeout(Duration::from_secs(5), stderr).await;
            let said = said.ok().and_then(Result::ok).unwrap_or_default();
            return Err(Failure::Error(if said.is_empty() {
                format!("yt-dlp failed: {status}")
            } else {
                said
            }));
        }
        () = tokio::time::sleep(timeout) => {
            Failure::Error(format!("timed out after {} s", timeout.as_secs()))
        }
        () = stop.notified() => Failure::Cancelled,
        failure = outgrown(&config.videos_dir, youtube_id, max_used_bytes(config)) => failure,
    };
    group.kill();
    // Wait for it to be gone before the caller deletes its files.
    let _ = child.wait().await;
    Err(failure)
}

/// Returns once the download's files take more than `limit` bytes, or can't be
/// measured: without the measurement nothing bounds them.
async fn outgrown(videos: &Path, youtube_id: &str, limit: u64) -> Failure {
    loop {
        tokio::time::sleep(SIZE_CHECK_EVERY).await;
        match used_bytes(videos, youtube_id).await {
            Ok(used) if used <= limit => {}
            Ok(_) => return too_large(limit),
            Err(e) => return e.into(),
        }
    }
}

fn too_large(limit: u64) -> Failure {
    Failure::Error(format!(
        "over the size limit: its files took more than {} MB",
        limit >> 20
    ))
}

/// The size of everything a download of `youtube_id` has written so far.
async fn used_bytes(videos: &Path, youtube_id: &str) -> io::Result<u64> {
    let mut dir = tokio::fs::read_dir(videos).await?;
    let mut total = 0u64;
    while let Some(entry) = dir.next_entry().await? {
        if !is_file_of(&entry.file_name(), youtube_id) {
            continue;
        }
        match entry.metadata().await {
            Ok(m) => total = total.saturating_add(m.len()),
            // yt-dlp renames and deletes its partial files as it goes.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// Whether `name` is `<youtube_id>.<something>`, as the video, its thumbnail and
/// all of yt-dlp's partial files are.
fn is_file_of(name: &OsStr, youtube_id: &str) -> bool {
    name.to_str()
        .and_then(|n| n.strip_prefix(youtube_id))
        .is_some_and(|rest| rest.starts_with('.'))
}

/// Reads to the end and keeps the last [`STDERR_TAIL`] bytes.
async fn read_tail(pipe: Option<impl AsyncRead + Unpin>) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut kept: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&buf[..n]);
        if kept.len() > STDERR_TAIL {
            kept.drain(..kept.len() - STDERR_TAIL);
        }
    }
    String::from_utf8_lossy(&kept).trim().to_owned()
}

fn tail_chars(s: &str, max: usize) -> &str {
    let skip = s.chars().count().saturating_sub(max);
    s.char_indices().nth(skip).map_or("", |(i, _)| &s[i..])
}

async fn fetch_thumbnail(videos: &Path, youtube_id: &str, origin: &str) -> Result<(), String> {
    let text = |e: reqwest::Error| e.to_string();
    let client = reqwest::Client::builder()
        // Like yt-dlp, which gets no proxy variables.
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(text)?;
    let mut resp = client
        .get(format!("{origin}/vi/{youtube_id}/mqdefault.jpg"))
        .send()
        .await
        .map_err(text)?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!("HTTP {}", resp.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(text)? {
        if body.len() + chunk.len() > MAX_THUMBNAIL {
            return Err("larger than 2 MiB".into());
        }
        body.extend_from_slice(&chunk);
    }
    if sniff_image_format(&body) != Some(ImageFormat::Jpeg) {
        return Err("not a JPEG".into());
    }
    // Renamed into place, so a half-written file is never served.
    let part = videos.join(format!("{youtube_id}.jpg.part"));
    tokio::fs::write(&part, &body)
        .await
        .map_err(|e| e.to_string())?;
    tokio::fs::rename(&part, videos.join(format!("{youtube_id}.jpg")))
        .await
        .map_err(|e| e.to_string())
}

/// Removes everything a download of `youtube_id` may have left.
pub async fn remove_cached_files(videos: &Path, youtube_id: &str) {
    if !is_youtube_id(youtube_id) {
        return;
    }
    let Ok(mut dir) = tokio::fs::read_dir(videos).await else {
        return;
    };
    while let Ok(Some(entry)) = dir.next_entry().await {
        if is_file_of(&entry.file_name(), youtube_id)
            && let Err(e) = tokio::fs::remove_file(entry.path()).await
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                "[video-cache] could not remove {}: {e}",
                entry.path().display()
            );
        }
    }
}

/// Gives back a download the shutdown interrupted, without counting the attempt.
pub(crate) async fn release(state: &AppState, youtube_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE trailer SET cache_status = 'pending', \
         download_attempts = MAX(download_attempts - 1, 0) \
         WHERE youtube_id = ? AND cache_status = 'downloading'",
    )
    .bind(youtube_id)
    .execute(&state.db.write)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported: test_stability.py::TestDownloadRetry, plus the exact steps.
    #[test]
    fn retry_backoff() {
        let t = 1_000_000;
        assert!(retry_due(0, None, t));
        for (attempts, wait) in [(0, 300), (1, 300), (2, 600), (3, 1200), (4, 2400)] {
            assert!(!retry_due(attempts, Some(t), t + wait - 1), "{attempts}");
            assert!(retry_due(attempts, Some(t), t + wait), "{attempts}");
        }
        assert!(!retry_due(MAX_ATTEMPTS, Some(0), t));
        assert!(!retry_due(MAX_ATTEMPTS, None, t));
    }

    #[test]
    fn errors_keep_their_end() {
        assert_eq!(tail_chars("short", 255), "short");
        assert_eq!(tail_chars("", 255), "");
        let long = format!("{}é: Video unavailable", "x".repeat(400));
        let kept = tail_chars(&long, 255);
        assert_eq!(kept.chars().count(), 255);
        assert!(kept.ends_with("é: Video unavailable"));
    }

    #[test]
    fn the_real_free_space_reading_works() {
        assert!(free_bytes(Path::new("/")).unwrap() > 0);
        assert!(free_bytes(Path::new("/nonexistent")).is_err());
    }
}
