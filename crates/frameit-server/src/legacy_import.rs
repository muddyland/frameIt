//! The first start on a v1 installation: copies v1's `frameit.db` into a new
//! `frameit-v2.db`.
//!
//! What can go wrong here is losing somebody's posters and settings, so:
//! - v1's file is only ever opened read-only. Going back to v1 is starting the
//!   old image again.
//! - Everything is prepared in a work directory: the backup and the new
//!   database. They are renamed into place at the end, the database last. Until
//!   then there is no v2 database, so an import that failed or was killed starts
//!   over the next time, and a server in a restart loop doesn't leave a backup
//!   behind on every round.
//! - A file that can't be read is an error, not "no v1 database": the server
//!   would start empty, and never import again because a v2 database exists.
//!
//! v1 must be stopped, or what it writes from here on is lost. An open
//! connection of a v1 is noticed (see [`in_use`]), also from another container on
//! the same machine. Not covered: a v1 from before it used WAL, which holds no
//! lock while it is idle, and a v1 on another machine that shares the directory
//! over a network file system without locks.

use std::fmt::{self, Display, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use nix::fcntl::{FcntlArg, Flock, FlockArg, fcntl};
use nix::libc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection};

use crate::db::{DB_FILE, MIGRATOR};
use crate::media::is_poster_name;
use crate::session::credential_hash;
use crate::time::rfc3339;

pub const LEGACY_FILE: &str = "frameit.db";
/// Written after an import, for people. The server doesn't read it.
pub const MARKER_FILE: &str = "IMPORTED_FROM_V1";
const WORK_DIR: &str = ".v1-import";
/// v1 holds a lock on this file while it starts.
const STARTUP_LOCK: &str = ".startup.lock";

#[derive(Debug)]
pub struct ImportError(String);

impl Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImportError {}

/// For `map_err`: says what was being done.
fn failed<E: Display>(doing: impl Display) -> impl FnOnce(E) -> ImportError {
    move |e| ImportError(format!("{doing}: {e}"))
}

/// What was imported, or would be.
#[derive(Debug)]
pub struct Report {
    pub counts: Vec<(&'static str, u64)>,
    /// What isn't in v2 the way it was in v1.
    pub warnings: Vec<String>,
}

impl Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (what, n) in &self.counts {
            writeln!(f, "{what}: {n}")?;
        }
        for w in &self.warnings {
            writeln!(f, "warning: {w}")?;
        }
        Ok(())
    }
}

/// Imports v1's database if there is one and v2 has none yet. `None`: there was
/// nothing to do.
pub async fn run(data_dir: &Path, now: i64) -> Result<Option<Report>, ImportError> {
    let target = data_dir.join(DB_FILE);
    if exists(&target)? {
        return Ok(None);
    }
    let Some(legacy) = find(data_dir).await? else {
        return Ok(None);
    };
    // Of two servers started at once, the second waits here and then finds the
    // work done. A v1 that is starting waits as well.
    let _lock = startup_lock(data_dir).await?;
    if exists(&target)? {
        return Ok(None);
    }
    if in_use(&legacy).map_err(failed(legacy.display()))? {
        return Err(ImportError(format!(
            "{} is in use: stop FrameIT v1, then start this server again",
            legacy.display()
        )));
    }

    let backup = format!(
        "{LEGACY_FILE}.v1-backup-{}",
        rfc3339(now).replace(['-', ':'], "")
    );
    let work = WorkDir::create(data_dir)?;
    // SQLite finds a WAL by its name, so the backup is a database that opens as
    // it is. The third file, `-shm`, is an index SQLite makes again.
    let mut renames = Vec::new();
    for suffix in ["-wal", ""] {
        let from = with_suffix(&legacy, suffix);
        let size = match fs::metadata(&from) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            size => size.map_err(failed(from.display()))?.len(),
        };
        // After a clean stop the WAL is gone or empty.
        if size > 0 {
            let name = format!("{backup}{suffix}");
            copy_file(&from, &work.0.join(&name)).map_err(failed(format!(
                "backing up {} to {}",
                from.display(),
                data_dir.display()
            )))?;
            renames.push(name);
        }
    }

    // SQLite's defaults, no WAL: the result is one file, on disk at the commit.
    let new = SqliteConnectOptions::new()
        .filename(work.0.join(DB_FILE))
        .create_if_missing(true);
    let report = copy_database(&new, &legacy, now).await?;
    renames.push(DB_FILE.to_owned());

    // Left by a v2 database somebody removed to import again. SQLite would
    // replay that WAL into the new file.
    for suffix in ["-wal", "-shm"] {
        let stale = with_suffix(&target, suffix);
        if exists(&stale)? {
            fs::remove_file(&stale).map_err(failed(format!("removing {}", stale.display())))?;
        }
    }
    for name in &renames {
        fs::rename(work.0.join(name), data_dir.join(name))
            .map_err(failed(format!("moving {name} to {}", data_dir.display())))?;
    }
    drop(work);
    // The import is complete from here on, so nothing below stops the server.
    if let Err(e) = File::open(data_dir).and_then(|dir| dir.sync_all()) {
        tracing::warn!("[import] could not sync {}: {e}", data_dir.display());
    }
    let marker = format!(
        "imported from: {LEGACY_FILE}\nat: {}\nbackup: {backup}\n{report}",
        rfc3339(now)
    );
    if let Err(e) = fs::write(data_dir.join(MARKER_FILE), marker) {
        tracing::warn!("[import] could not write {MARKER_FILE}: {e}");
    }
    Ok(Some(report))
}

/// What [`run`] would do, as text. Does the whole import, into memory. Works
/// next to a running v1.
pub async fn dry_run(data_dir: &Path, now: i64) -> Result<String, ImportError> {
    let dir = data_dir.display();
    if exists(&data_dir.join(DB_FILE))? {
        return Ok(format!(
            "{dir} already has a {DB_FILE}: nothing would be imported\n"
        ));
    }
    let Some(legacy) = find(data_dir).await? else {
        return Ok(format!(
            "no FrameIT v1 database in {dir}: nothing would be imported\n"
        ));
    };
    let running = in_use(&legacy).map_err(failed(legacy.display()))?;
    // A new SqliteConnectOptions is an in-memory database.
    let report = copy_database(&SqliteConnectOptions::new(), &legacy, now).await?;
    let mut text = format!("would import from {}:\n{report}", legacy.display());
    if running {
        text.push_str("FrameIT v1 is running: stop it before starting v2\n");
    }
    Ok(text)
}

// ── Files ───────────────────────────────────────────────────────────────────

fn exists(path: &Path) -> Result<bool, ImportError> {
    path.try_exists().map_err(failed(path.display()))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    File::open(to)?.sync_all()
}

/// Removed when dropped, and so on every way out.
struct WorkDir(PathBuf);

impl WorkDir {
    fn create(data_dir: &Path) -> Result<Self, ImportError> {
        let dir = data_dir.join(WORK_DIR);
        // From an import that was killed.
        match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => fs::create_dir(&dir),
        }
        .map_err(failed(format!("making {}", dir.display())))?;
        Ok(Self(dir))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn startup_lock(data_dir: &Path) -> Result<Flock<File>, ImportError> {
    let path = data_dir.join(STARTUP_LOCK);
    let doing = format!("locking {}", path.display());
    // Waits, so not on a thread the runtime needs.
    let lock = tokio::task::spawn_blocking(move || {
        let file = OpenOptions::new().append(true).create(true).open(path)?;
        Flock::lock(file, FlockArg::LockExclusive).map_err(|(_, e)| io::Error::from(e))
    });
    lock.await
        .map_err(io::Error::other)
        .flatten()
        .map_err(failed(doing))
}

/// Whether any process has this database open. In WAL mode every connection
/// keeps a shared lock on the file for as long as it is open. This only asks who
/// holds the bytes SQLite locks (`PENDING_BYTE` and the 511 after it): getting
/// the answer from SQLite takes a connection that may write, and that one would
/// merge the WAL into v1's file when it closes.
///
/// Not while this process has the file open in SQLite: closing any descriptor of
/// a file drops the process's own locks on it.
fn in_use(db: &Path) -> io::Result<bool> {
    let file = File::open(db)?;
    let mut lock = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: 0x4000_0000,
        l_len: 512,
        l_pid: 0,
    };
    fcntl(&file, FcntlArg::F_OFD_GETLK(&mut lock))?;
    Ok(lock.l_type != libc::F_UNLCK as libc::c_short)
}

// ── Databases ───────────────────────────────────────────────────────────────

/// The v1 database in `data_dir`, if there is one.
async fn find(data_dir: &Path) -> Result<Option<PathBuf>, ImportError> {
    let path = data_dir.join(LEGACY_FILE);
    if !exists(&path)? {
        return Ok(None);
    }
    let doing = || format!("reading {}", path.display());
    // SQLite keeps the WAL next to the real file, not next to a link to it.
    let real = path.canonicalize().map_err(failed(doing()))?;
    let tables: Result<Vec<String>, sqlx::Error> = async {
        let mut conn = SqliteConnectOptions::new()
            .filename(&real)
            .read_only(true)
            .connect()
            .await?;
        let tables = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&mut conn)
            .await?;
        conn.close().await?;
        Ok(tables)
    }
    .await;
    let tables = tables.map_err(failed(doing()))?;
    let has = |name: &str| tables.iter().any(|t| t == name);
    if has("frame") && has("poster") && !has("_sqlx_migrations") {
        return Ok(Some(real));
    }
    tracing::warn!(
        "[import] {} is not a FrameIT v1 database, ignoring it",
        path.display()
    );
    Ok(None)
}

/// An SQLite URI, the only way to attach a database read-only.
fn read_only_uri(path: &Path) -> String {
    let mut uri = String::from("file:");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/._-".contains(&b) {
            uri.push(b.into());
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri + "?mode=ro"
}

/// (what, statement). `?1` is the time of the import.
///
/// v1's columns allow more than v2's: most may be NULL, which v1 reads as the
/// default, and versions before the hardened release stored some values
/// unchecked. Those become the default too, see [`CHECKED`]. That includes text
/// and fractions in an INTEGER column: SQLite keeps them, and v2 then can't read
/// the row. v1 stores UTC as `YYYY-MM-DD HH:MM:SS.ffffff`; the fraction is cut
/// off, because SQLite would round it.
const STEPS: &[(&str, &str)] = &[
    (
        "admin users",
        "INSERT INTO main.admin_user (id, username, password_hash) \
         SELECT id, username, password_hash FROM legacy.admin_user",
    ),
    (
        "settings",
        "INSERT OR REPLACE INTO main.settings (id, default_title_above, default_title_below, \
         default_interval_seconds, default_rotation, default_content_mode, default_pinned_type, \
         default_pinned_id, pool_order, trailer_weight_percent, dashboard_refresh_seconds, \
         signal_poll_seconds, log_retention_days, default_title_above_options, \
         default_title_below_options, now_playing_stale_seconds) \
         SELECT id, default_title_above, default_title_below, \
         MIN(MAX(default_interval_seconds, 10), 86400), \
         CASE WHEN default_rotation IN (0, 90, 180, 270) THEN default_rotation ELSE 0 END, \
         CASE WHEN default_content_mode IN ('pool', 'pinned') THEN default_content_mode ELSE 'pool' END, \
         CASE WHEN default_pinned_type IN ('poster', 'trailer') THEN default_pinned_type END, \
         CASE WHEN typeof(default_pinned_id) = 'integer' THEN default_pinned_id END, \
         CASE WHEN pool_order IN ('random', 'sequential') THEN pool_order ELSE 'random' END, \
         trailer_weight_percent, dashboard_refresh_seconds, signal_poll_seconds, \
         log_retention_days, default_title_above_options, default_title_below_options, \
         now_playing_stale_seconds FROM legacy.settings WHERE id = 1",
    ),
    (
        "posters",
        "INSERT INTO main.poster (id, filename, title_above, title_below, sort_order, active, \
         created_at) \
         SELECT id, filename, title_above, title_below, COALESCE(sort_order, 0), \
         COALESCE(active, 1) <> 0, COALESCE(unixepoch(substr(created_at, 1, 19)), ?1) \
         FROM legacy.poster",
    ),
    (
        // v1 is stopped, so a download it had running is nobody's now. Queued
        // again and the attempt given back, as when v2 itself stops.
        "trailers",
        "INSERT INTO main.trailer (id, youtube_id, title, active, created_at, cache_status, \
         cached_filename, download_attempts, last_attempt_at, last_error) \
         SELECT id, youtube_id, title, COALESCE(active, 1) <> 0, \
         COALESCE(unixepoch(substr(created_at, 1, 19)), ?1), \
         CASE WHEN cache_status = 'downloading' THEN 'pending' \
              WHEN cache_status IN ('pending', 'ready', 'error') THEN cache_status END, \
         cached_filename, MAX(download_attempts - (cache_status IS 'downloading'), 0), \
         unixepoch(substr(last_attempt_at, 1, 19)), last_error FROM legacy.trailer",
    ),
    (
        // The id stays: the frame's token is derived from it.
        "frames",
        "INSERT INTO main.frame (id, name, rotation, interval_seconds, content_mode, \
         pinned_type, pinned_id, show_now_playing) \
         SELECT id, NULLIF(name, ''), \
         CASE WHEN rotation IN (0, 90, 180, 270) THEN rotation ELSE 0 END, \
         MIN(MAX(COALESCE(interval_seconds, 300), 10), 86400), \
         CASE WHEN content_mode IN ('pool', 'pinned') THEN content_mode ELSE 'pool' END, \
         CASE WHEN pinned_type IN ('poster', 'trailer') THEN pinned_type END, \
         CASE WHEN typeof(pinned_id) = 'integer' THEN pinned_id END, \
         COALESCE(show_now_playing, 0) <> 0 FROM legacy.frame",
    ),
    (
        "now playing",
        "INSERT OR REPLACE INTO main.now_playing (id, state, entity_id, title, artist, album, \
         image_filename, updated_at) \
         SELECT id, CASE WHEN state IN ('playing', 'paused', 'idle', 'off') THEN state ELSE 'idle' END, \
         entity_id, title, artist, album, image_filename, \
         COALESCE(unixepoch(substr(updated_at, 1, 19)), 0) FROM legacy.now_playing WHERE id = 1",
    ),
    (
        // Early versions of v1 didn't enforce the foreign key.
        "frame log entries of the last 30 days",
        "INSERT INTO main.frame_log (id, frame_id, content_type, content_id, shown_at) \
         SELECT id, frame_id, content_type, content_id, unixepoch(substr(shown_at, 1, 19)) \
         FROM legacy.frame_log \
         WHERE unixepoch(substr(shown_at, 1, 19)) >= ?1 - 30 * 86400 \
         AND frame_id IN (SELECT id FROM legacy.frame)",
    ),
];

/// The columns where a value of v1's may have been replaced by one v2 allows.
const CHECKED: &[(&str, &str)] = &[
    ("settings", "default_interval_seconds"),
    ("settings", "default_rotation"),
    ("settings", "default_content_mode"),
    ("settings", "default_pinned_type"),
    ("settings", "default_pinned_id"),
    ("settings", "pool_order"),
    ("frame", "rotation"),
    ("frame", "interval_seconds"),
    ("frame", "content_mode"),
    ("frame", "pinned_type"),
    ("frame", "pinned_id"),
    ("now_playing", "state"),
];

/// Creates the v2 schema in the new database `to` and copies everything over, in
/// one transaction.
async fn copy_database(
    to: &SqliteConnectOptions,
    legacy: &Path,
    now: i64,
) -> Result<Report, ImportError> {
    let mut conn = to
        .connect()
        .await
        .map_err(failed("creating the new database"))?;
    MIGRATOR
        .run(&mut conn)
        .await
        .map_err(failed("creating the new database"))?;
    let result = copy_rows(&mut conn, legacy, now).await;
    let closed = conn.close().await;
    let report = result.map_err(|ImportError(e)| {
        let hint = if e.contains("no such column") || e.contains("no such table") {
            ". It was last used by an older FrameIT v1: start the newest v1 once, which \
             updates it, stop that again and then start this server"
        } else {
            ""
        };
        ImportError(format!("importing {}: {e}{hint}", legacy.display()))
    })?;
    closed.map_err(failed("closing the new database"))?;
    Ok(report)
}

async fn copy_rows(
    conn: &mut SqliteConnection,
    legacy: &Path,
    now: i64,
) -> Result<Report, ImportError> {
    sqlx::query("ATTACH ? AS legacy")
        .bind(read_only_uri(legacy))
        .execute(&mut *conn)
        .await
        .map_err(failed("opening it"))?;
    // Damage in a page the copy happens not to need would go unnoticed.
    let check: String = sqlx::query_scalar("PRAGMA legacy.quick_check(1)")
        .fetch_one(&mut *conn)
        .await
        .map_err(failed("checking it"))?;
    if check != "ok" {
        return Err(ImportError(format!("the file is damaged: {check}")));
    }

    let mut tx = conn.begin().await.map_err(failed("starting"))?;
    let mut counts = Vec::new();
    for &(what, sql) in STEPS {
        let done = sqlx::query(sql).bind(now).execute(&mut *tx).await;
        counts.push((what, done.map_err(failed(what))?.rows_affected()));
    }

    // Home Assistant keeps the token it has. v2 stores only its hash.
    let token: Option<String> = sqlx::query_scalar(
        "SELECT NULLIF(now_playing_webhook_token, '') FROM legacy.settings WHERE id = 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(failed("now-playing token"))?
    .flatten();
    sqlx::query("UPDATE main.settings SET now_playing_token_hash = ?")
        .bind(token.as_deref().map(credential_hash))
        .execute(&mut *tx)
        .await
        .map_err(failed("now-playing token"))?;

    let mut warnings = Vec::new();
    for (table, column) in CHECKED {
        let n: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM legacy.{table} l JOIN main.{table} n ON n.id = l.id \
             WHERE l.{column} IS NOT NULL AND l.{column} IS NOT n.{column}"
        )))
        .fetch_one(&mut *tx)
        .await
        .map_err(failed(format!("checking {table}.{column}")))?;
        if n > 0 {
            warnings.push(format!(
                "{table}.{column}: {n} value(s) that v2 doesn't allow were replaced"
            ));
        }
    }
    // Posters from the time before v1 had a database kept their own file names.
    // `/images` serves only names a server made up.
    let posters: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, filename FROM main.poster ORDER BY id")
            .fetch_all(&mut *tx)
            .await
            .map_err(failed("checking the posters"))?;
    for (id, filename) in posters.iter().filter(|(_, f)| !is_poster_name(f)) {
        warnings.push(format!(
            "poster {id}: v2 can't show a file named {filename:?}, upload it again"
        ));
    }
    tx.commit().await.map_err(failed("saving"))?;
    Ok(Report { counts, warnings })
}
