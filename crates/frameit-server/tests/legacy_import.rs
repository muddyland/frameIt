//! Importing a FrameIT v1 database. The database is the one v1 itself made with
//! `tools/legacy/make_legacy_v1.py`.
//!
//! What the importer does to files and locks is tested on the real binary: it is
//! about what other processes see, and a process doesn't conflict with its own
//! locks the way another one does.

mod common;

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{ADMIN, TestServer, multipart};
use frameit_server::db::{DB_FILE, Db};
use frameit_server::healthcheck;
use frameit_server::hub::HubOptions;
use frameit_server::legacy_import::{self, LEGACY_FILE, MARKER_FILE, Report};
use frameit_server::session::credential_hash;
use frameit_server::startup_lock::StartupLock;
use frameit_server::time::rfc3339;
use nix::fcntl::{Flock, FlockArg};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection};

/// `NOW` in the script.
const NOW: i64 = 1_797_768_000;
const DAY: i64 = 86_400;
const PASSWORD: &str = "legacy-password";
const BACKUP: &str = "frameit.db.v1-backup-20261220T120000Z";

/// Puts v1's database into `dir`, changed by `sql`, and returns v1's connection.
async fn open_legacy(dir: &Path, sql: &str) -> SqliteConnection {
    std::fs::create_dir_all(dir).unwrap();
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.join(LEGACY_FILE))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(false)
        .connect()
        .await
        .unwrap();
    for sql in [include_str!("fixtures/legacy_v1.sql"), sql] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn
}

async fn legacy(dir: &Path, sql: &str) {
    open_legacy(dir, sql).await.close().await.unwrap();
}

/// A table as JSON objects by id, with whatever columns it has: one that is
/// added to the schema later shows up in the comparisons below.
async fn rows(conn: &mut SqliteConnection, table: &str) -> Vec<Value> {
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
        .bind(table)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let pairs: Vec<String> = columns.iter().map(|c| format!("'{c}', {c}")).collect();
    let sql = format!(
        "SELECT json_object({}) FROM {table} ORDER BY id",
        pairs.join(", ")
    );
    let found: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_all(conn)
        .await
        .unwrap();
    found
        .iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect()
}

async fn open(path: &Path) -> SqliteConnection {
    SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .connect()
        .await
        .unwrap()
}

async fn run(dir: &Path) -> Option<Report> {
    let lock = StartupLock::take(dir).unwrap();
    legacy_import::run(&lock, NOW).await.unwrap()
}

async fn import(dir: &Path) -> Report {
    run(dir).await.expect("an import")
}

/// The names in `dir`, without the ones SQLite makes next to an open database.
fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.ends_with("-wal") && !n.ends_with("-shm") && n != ".startup.lock")
        .collect();
    names.sort();
    names
}

// ── What is imported ────────────────────────────────────────────────────────

#[tokio::test]
async fn every_field_is_carried_over() {
    assert_eq!(rfc3339(NOW), "2026-12-20T12:00:00Z");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    legacy(dir, "").await;
    let before = std::fs::read(dir.join(LEGACY_FILE)).unwrap();

    let report = import(dir).await;
    let counts = [
        ("admin users", 1),
        ("settings", 1),
        ("posters", 2),
        ("trailers", 2),
        ("frames", 3),
        ("now playing", 1),
        ("frame log entries of the last 30 days", 3),
    ];
    assert_eq!(report.counts, counts);
    assert_eq!(report.warnings, Vec::<String>::new());

    let mut v1 = open(&dir.join(LEGACY_FILE)).await;
    let mut v2 = open(&dir.join(DB_FILE)).await;
    // Different in every run of the script, so taken from v1's side.
    let (admin, posters) = (
        rows(&mut v1, "admin_user").await,
        rows(&mut v1, "poster").await,
    );
    let settings = rows(&mut v1, "settings").await;

    assert!(
        admin[0]["password_hash"]
            .as_str()
            .unwrap()
            .starts_with("scrypt:32768:8:1$")
    );
    assert_eq!(
        rows(&mut v2, "admin_user").await,
        [json!({ "id": 1, "username": ADMIN, "password_hash": admin[0]["password_hash"] })]
    );
    let token = settings[0]["now_playing_webhook_token"].as_str().unwrap();
    assert_eq!(
        rows(&mut v2, "settings").await,
        [json!({
            "id": 1,
            "default_title_above": "Tonight",
            "default_title_below": "Bring popcorn, it's free",
            "default_interval_seconds": 90,
            "default_rotation": 270,
            "default_content_mode": "pinned",
            "default_pinned_type": "poster",
            "default_pinned_id": 2,
            "pool_order": "sequential",
            "trailer_weight_percent": 35,
            "dashboard_refresh_seconds": 45,
            "signal_poll_seconds": 3,
            "log_retention_days": 60,
            "default_title_above_options": "Tonight\nDemnächst",
            "default_title_below_options": "Só aqui",
            "now_playing_token_hash": credential_hash(token),
            "now_playing_stale_seconds": 240,
            // Not in v1: off, and nobody allowed.
            "public_url": null, "oidc_enabled": 0, "oidc_issuer": null, "oidc_client_id": null,
            "oidc_client_secret": null, "oidc_display_name": "SSO",
            "oidc_scopes": "openid email profile", "oidc_allowed_users": null,
            "oidc_allowed_groups": null,
        })]
    );
    assert_eq!(
        rows(&mut v2, "poster").await,
        [
            json!({
                "id": 1, "filename": posters[0]["filename"], "title_above": "Now Playing",
                "title_below": "Só hoje", "sort_order": 1, "active": 1,
                "created_at": NOW - 100 * DAY - 1,
            }),
            json!({
                "id": 2, "filename": posters[1]["filename"], "title_above": null,
                "title_below": null, "sort_order": 0, "active": 0,
                "created_at": NOW - 100 * DAY - 2,
            }),
        ]
    );
    assert_eq!(
        rows(&mut v2, "trailer").await,
        [
            json!({
                "id": 1, "youtube_id": "dQw4w9WgXcQ", "title": "Cached trailer", "active": 1,
                "created_at": NOW - 90 * DAY - 1, "cache_status": "ready",
                "cached_filename": "dQw4w9WgXcQ.mp4", "download_attempts": 1,
                "last_attempt_at": NOW - 80 * DAY - 1, "last_error": null,
            }),
            json!({
                "id": 2, "youtube_id": "HOfdboHvshg", "title": "Failed trailer", "active": 0,
                "created_at": NOW - 90 * DAY - 2, "cache_status": "error",
                "cached_filename": null, "download_attempts": 1,
                "last_attempt_at": NOW - 80 * DAY - 2, "last_error": "HTTP Error 403: Forbidden",
            }),
        ]
    );
    let frame = |id, name: Option<&str>, rotation, interval, pinned: Option<&str>, playing| {
        json!({
            "id": id, "name": name, "ip": null, "last_seen": null, "rotation": rotation,
            "interval_seconds": interval,
            "content_mode": if pinned.is_some() { "pinned" } else { "pool" },
            "pinned_type": pinned, "pinned_id": pinned.map(|_| 1), "show_now_playing": playing,
            "agent_id": null, "agent_secret_hash": null, "agent_version": null,
            "agent_arch": null, "agent_hostname": null, "agent_os": null,
            "agent_connected_at": null, "agent_last_seen": null,
        })
    };
    assert_eq!(
        rows(&mut v2, "frame").await,
        [
            frame(1, Some("Living room"), 90, 45, None, 1),
            frame(2, Some("hall"), 0, 600, Some("poster"), 0),
            // v1 stored "" and showed the address.
            frame(3, None, 180, 90, Some("trailer"), 0),
        ]
    );
    assert_eq!(
        rows(&mut v2, "now_playing").await,
        [json!({
            "id": 1, "state": "paused", "entity_id": "media_player.living_room",
            "title": "Só Danço Samba", "artist": "João d'Ávila", "album": "Getz/Gilberto",
            "image_filename": "now_playing/current.jpg", "updated_at": NOW - 30,
        })]
    );
    // Entry 1 is one second too old, entry 4 one second young enough.
    let log = |id, frame, kind, shown_at| {
        json!({ "id": id, "frame_id": frame, "content_type": kind, "content_id": 1,
                "shown_at": shown_at })
    };
    assert_eq!(
        rows(&mut v2, "frame_log").await,
        [
            log(4, 1, "trailer", NOW - 30 * DAY + 1),
            log(5, 2, "poster", NOW - 2 * DAY),
            log(6, 3, "trailer", NOW - 300),
        ]
    );
    assert_eq!(rows(&mut v1, "registration_token").await.len(), 4);
    assert_eq!(rows(&mut v2, "enrollment_token").await, Vec::<Value>::new());
    assert_eq!(rows(&mut v2, "api_token").await, Vec::<Value>::new());

    // And the files around it. v1 was stopped properly, so there is no WAL worth
    // a backup.
    assert!(!dir.join(format!("{BACKUP}-wal")).exists());
    assert!(std::fs::read(dir.join(LEGACY_FILE)).unwrap() == before);
    assert!(std::fs::read(dir.join(BACKUP)).unwrap() == before);
    assert_eq!(files(dir), [MARKER_FILE, DB_FILE, LEGACY_FILE, BACKUP]);
    let marker = std::fs::read_to_string(dir.join(MARKER_FILE)).unwrap();
    assert_eq!(
        marker,
        format!(
            "imported from: frameit.db\nat: 2026-12-20T12:00:00Z\nbackup: {BACKUP}\n\
             admin users: 1\nsettings: 1\nposters: 2\ntrailers: 2\nframes: 3\nnow playing: 1\n\
             frame log entries of the last 30 days: 3\n"
        )
    );
}

/// v1 before the hardened release stored some values unchecked, and most of its
/// columns may be NULL.
#[tokio::test]
async fn values_v2_does_not_allow_become_the_default() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    legacy(
        dir,
        "UPDATE frame SET rotation = 45, content_mode = 'slideshow', pinned_type = 'video', \
         pinned_id = 1.5, interval_seconds = 5 WHERE id = 1; \
         UPDATE frame SET rotation = NULL, content_mode = NULL, interval_seconds = NULL, \
         show_now_playing = NULL, name = NULL WHERE id = 2; \
         UPDATE poster SET sort_order = NULL, active = NULL, created_at = NULL, \
         filename = 'my photo.jpg' WHERE id = 1; \
         UPDATE trailer SET cache_status = 'downloading' WHERE id = 1; \
         UPDATE trailer SET cache_status = 'queued', created_at = 'yesterday' WHERE id = 2; \
         UPDATE settings SET pool_order = 'shuffle', default_rotation = 1, \
         default_pinned_id = 'abc', now_playing_webhook_token = NULL; \
         UPDATE now_playing SET state = 'buffering', updated_at = NULL; \
         INSERT INTO frame_log VALUES (7, 99, 'poster', 1, '2026-12-20 11:00:00.000000'); \
         INSERT INTO frame_log VALUES (8, 1, 'poster', 1, NULL);",
    )
    .await;

    let report = import(dir).await;
    let mut warnings = report.warnings;
    warnings.sort();
    let replaced = |column| format!("{column}: 1 value(s) that v2 doesn't allow were replaced");
    assert_eq!(
        warnings,
        [
            replaced("frame.content_mode"),
            replaced("frame.interval_seconds"),
            replaced("frame.pinned_id"),
            replaced("frame.pinned_type"),
            replaced("frame.rotation"),
            replaced("now_playing.state"),
            "poster 1: v2 can't show a file named \"my photo.jpg\", upload it again".to_owned(),
            replaced("settings.default_pinned_id"),
            replaced("settings.default_rotation"),
            replaced("settings.pool_order"),
        ]
    );

    let mut v2 = open(&dir.join(DB_FILE)).await;
    let pick = |row: &Value, keys: &[&str]| -> Vec<Value> {
        keys.iter().map(|k| row[*k].clone()).collect()
    };
    let frames = rows(&mut v2, "frame").await;
    let keys = [
        "name",
        "rotation",
        "content_mode",
        "pinned_type",
        "pinned_id",
        "interval_seconds",
        "show_now_playing",
    ];
    assert_eq!(
        json!(pick(&frames[0], &keys)),
        json!(["Living room", 0, "pool", null, null, 10, 1])
    );
    assert_eq!(
        json!(pick(&frames[1], &keys)),
        json!([null, 0, "pool", "poster", 1, 300, 0])
    );
    let posters = rows(&mut v2, "poster").await;
    assert_eq!(
        json!(pick(&posters[0], &["sort_order", "active", "created_at"])),
        json!([0, 1, NOW])
    );
    let trailers = rows(&mut v2, "trailer").await;
    let keys = ["cache_status", "download_attempts", "created_at"];
    assert_eq!(
        json!(pick(&trailers[0], &keys)),
        json!(["pending", 0, NOW - 90 * DAY - 1])
    );
    assert_eq!(json!(pick(&trailers[1], &keys)), json!([null, 1, NOW]));
    let settings = rows(&mut v2, "settings").await;
    let keys = [
        "pool_order",
        "default_rotation",
        "default_pinned_id",
        "now_playing_token_hash",
    ];
    assert_eq!(
        json!(pick(&settings[0], &keys)),
        json!(["random", 0, null, null])
    );
    let playing = rows(&mut v2, "now_playing").await;
    assert_eq!(
        json!(pick(&playing[0], &["state", "updated_at"])),
        json!(["idle", 0])
    );
    // Not the entry of a frame that doesn't exist, nor the one without a time.
    let logs = rows(&mut v2, "frame_log").await;
    assert_eq!(
        logs.iter().map(|l| l["id"].clone()).collect::<Vec<_>>(),
        [4, 5, 6]
    );
}

/// v1 that was killed leaves its latest changes in the WAL.
#[tokio::test]
async fn changes_still_in_the_wal_are_imported_and_backed_up() {
    let tmp = tempfile::tempdir().unwrap();
    let (running, dir) = (tmp.path().join("v1"), tmp.path().join("data"));
    let v1 = open_legacy(
        &running,
        "UPDATE frame SET name = 'From the WAL' WHERE id = 1",
    )
    .await;
    std::fs::create_dir(&dir).unwrap();
    for suffix in ["", "-wal"] {
        let name = format!("{LEGACY_FILE}{suffix}");
        std::fs::copy(running.join(&name), dir.join(&name)).unwrap();
    }
    drop(v1);
    let read = |suffix: &str| std::fs::read(dir.join(format!("{LEGACY_FILE}{suffix}"))).unwrap();
    let before = (read(""), read("-wal"));
    assert!(!before.1.is_empty());

    import(&dir).await;
    assert!(
        (read(""), read("-wal")) == before,
        "v1's files were changed"
    );
    for file in [DB_FILE, BACKUP] {
        let mut conn = open(&dir.join(file)).await;
        let name = rows(&mut conn, "frame").await[0]["name"].clone();
        assert_eq!(name, "From the WAL", "{file}");
    }
}

/// A WAL without its database: SQLite would apply it to the new one.
#[tokio::test]
async fn a_leftover_v2_wal_does_not_end_up_in_the_new_database() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let old = Db::open(&dir.join(DB_FILE)).await.unwrap();
    sqlx::query("INSERT INTO frame (name) VALUES ('old')")
        .execute(&old.write)
        .await
        .unwrap();
    let wal = std::fs::read(dir.join(format!("{DB_FILE}-wal"))).unwrap();
    old.close().await;
    std::fs::remove_file(dir.join(DB_FILE)).unwrap();
    std::fs::write(dir.join(format!("{DB_FILE}-wal")), wal).unwrap();
    legacy(dir, "").await;

    import(dir).await;
    let db = Db::open(&dir.join(DB_FILE)).await.unwrap();
    let names: Vec<Option<String>> = sqlx::query_scalar("SELECT name FROM frame ORDER BY id")
        .fetch_all(&db.read)
        .await
        .unwrap();
    assert_eq!(
        names,
        [
            Some("Living room".to_owned()),
            Some("hall".to_owned()),
            None
        ]
    );
}

#[tokio::test]
async fn only_a_v1_database_is_imported() {
    let tmp = tempfile::tempdir().unwrap();
    for (case, sql) in [
        ("no posters", "DROP TABLE poster"),
        ("no frames", "DROP TABLE frame"),
        ("sqlx", "CREATE TABLE _sqlx_migrations (version INTEGER)"),
    ] {
        let dir = tmp.path().join(case);
        legacy(&dir, sql).await;
        assert!(run(&dir).await.is_none(), "{case}");
        assert_eq!(files(&dir), [LEGACY_FILE], "{case}");
    }
    assert!(run(tmp.path()).await.is_none());
}

// ── v2 on an imported database ──────────────────────────────────────────────

#[tokio::test]
async fn v2_works_with_what_was_imported() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("config");
    legacy(&dir, "").await;
    let token: String = {
        let mut v1 = open(&dir.join(LEGACY_FILE)).await;
        sqlx::query_scalar("SELECT now_playing_webhook_token FROM settings")
            .fetch_one(&mut v1)
            .await
            .unwrap()
    };
    import(&dir).await;
    let s = TestServer::in_dir(tmp, &[], HubOptions::default()).await;

    // The old password, stored as argon2id from then on.
    let hash = "SELECT password_hash LIKE '$argon2id$%' FROM admin_user";
    let (_, r) = s.login("not-the-password").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.count(hash).await, 0);
    let (mut admin, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(s.count(hash).await, 1);
    let (_, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    let session = admin.get("/api/auth/session").await.json();
    assert_eq!(session["setup_required"], false);

    let frames = admin.get("/api/frames").await.json();
    assert_eq!(frames.as_array().unwrap().len(), 3);
    for (id, name) in [
        (1, json!("Living room")),
        (2, json!("hall")),
        (3, Value::Null),
    ] {
        let frame = admin.get(&format!("/api/frames/{id}")).await.json();
        assert_eq!(frame["name"], name);
        assert_eq!(frame["agent"], Value::Null);
        assert!(frame.as_object().unwrap().contains_key("agent"));
        assert!(frames.as_array().unwrap().contains(&frame));
    }
    // Oldest first.
    let trailers = admin.get("/api/trailers").await.json();
    assert_eq!(trailers[1]["cached_url"], "/videos/dQw4w9WgXcQ.mp4");

    // A new Pi doesn't get the id, and so the kiosk URL, of an old frame.
    assert_eq!(s.add_frame("new").await, 4);

    // Home Assistant keeps its token.
    let body = multipart(&[("state", None, b"playing"), ("title", None, b"Song")]);
    let req = axum::http::Request::post("/api/now-playing")
        .header("content-type", "multipart/form-data; boundary=XX")
        .header("authorization", format!("Bearer {token}"))
        .body(body.into())
        .unwrap();
    let r = s.send(req).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["frames_signalled"], 1);
}

/// SQLite keeps text in an INTEGER column, and v2 can't read a row that has some:
/// one such frame made the whole list a 500.
#[tokio::test]
async fn a_pinned_id_that_is_not_a_number_does_not_break_the_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("config");
    legacy(
        &dir,
        "UPDATE frame SET pinned_id = 'abc' WHERE id = 2; \
         UPDATE settings SET default_pinned_id = 'abc'",
    )
    .await;
    let report = import(&dir).await;
    assert_eq!(
        report.warnings,
        [
            "settings.default_pinned_id: 1 value(s) that v2 doesn't allow were replaced",
            "frame.pinned_id: 1 value(s) that v2 doesn't allow were replaced",
        ]
    );

    let s = TestServer::in_dir(tmp, &[], HubOptions::default()).await;
    let (mut admin, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for uri in ["/api/frames", "/api/frames/2", "/api/settings"] {
        let r = admin.get(uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
    }
    let frame = admin.get("/api/frames/2").await.json();
    assert_eq!(frame["pinned_id"], Value::Null);
    // Still set to "pinned", but with nothing pinned it shows the pool.
    assert_eq!(frame["content_mode"], "pinned");
    let r = s.kiosk(2, "next").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

// ── The binary ──────────────────────────────────────────────────────────────

fn server(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_frameit-server"));
    c.env("DATA_DIR", root.join("data"))
        .env("IMAGES_DIR", root.join("images"))
        .env("VIDEOS_DIR", root.join("videos"))
        .env("FRAMEIT_BIND", "127.0.0.1:0")
        .env("FRAMEIT_DISABLE_WORKERS", "1")
        .env("RUST_LOG", "info");
    c
}

fn dry_run(root: &Path) -> Output {
    server(root)
        .args(["import-legacy", "--dry-run"])
        .output()
        .unwrap()
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).into_owned()
}

/// Runs a server that is expected to give up, and returns what it logged.
fn refuses_to_start(root: &Path) -> String {
    let mut child = server(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > limit {
            child.kill().unwrap();
            let out = child.wait_with_output().unwrap();
            panic!("the server started: {}", text(&out.stdout));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    text(&out.stdout) + &text(&out.stderr)
}

/// A server on an address of its own, with its log in a pipe.
struct Running {
    child: Child,
    addr: SocketAddr,
}

/// Starts `n` servers at the same time.
fn spawn(root: &Path, n: usize) -> Vec<Running> {
    // The port was free a moment ago. On 127.0.0.1 another test's server could
    // get it in between, and there are many here, so each has its own address.
    static NEXT: AtomicU8 = AtomicU8::new(1);
    let addrs: Vec<SocketAddr> = (0..n)
        .map(|_| {
            let ip = Ipv4Addr::new(127, 46, 0, NEXT.fetch_add(1, Ordering::Relaxed));
            let port = TcpListener::bind((ip, 0)).unwrap();
            port.local_addr().unwrap()
        })
        .collect();
    addrs
        .into_iter()
        .map(|addr| Running {
            child: server(root)
                .env("FRAMEIT_BIND", addr.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
            addr,
        })
        .collect()
}

/// Waits until all of them are healthy, stops them and returns their logs.
fn healthy_then_stopped(mut servers: Vec<Running>) -> Vec<String> {
    let limit = Instant::now() + Duration::from_secs(20);
    let mut results = Vec::new();
    for s in &mut servers {
        let mut healthy = healthcheck::check(s.addr, Duration::from_secs(1));
        while healthy.is_err() && Instant::now() < limit && s.child.try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(20));
            healthy = healthcheck::check(s.addr, Duration::from_secs(1));
        }
        results.push(healthy);
    }
    // All are stopped before anything can panic: a server that is left behind
    // outlives the test.
    let mut logs = Vec::new();
    for s in servers {
        // Fails when the server is gone, which the status below shows.
        let _ = kill(Pid::from_raw(s.child.id() as i32), Signal::SIGTERM);
        let out = s.child.wait_with_output().unwrap();
        logs.push((out.status, text(&out.stdout)));
    }
    for (healthy, (status, log)) in results.iter().zip(&logs) {
        assert!(healthy.is_ok(), "{healthy:?}, {status}: {log}");
        assert!(status.success(), "{status}: {log}");
    }
    logs.into_iter().map(|(_, log)| log).collect()
}

/// Starts the server, waits until it is healthy and stops it.
fn starts(root: &Path) {
    healthy_then_stopped(spawn(root, 1));
}

#[tokio::test]
async fn the_first_start_imports_and_the_next_ones_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, dir) = (tmp.path(), tmp.path().join("data"));
    legacy(&dir, "").await;
    // From an import that was killed.
    std::fs::create_dir(dir.join(".v1-import")).unwrap();
    std::fs::write(dir.join(".v1-import").join(DB_FILE), "half").unwrap();

    starts(root);
    let after = files(&dir);
    assert_eq!(after.len(), 5, "{after:?}");
    assert!(after.iter().any(|f| f.starts_with("frameit.db.v1-backup-")));
    let marker = std::fs::read(dir.join(MARKER_FILE)).unwrap();

    // Changed in both since: v2's stays, and v1's is not looked at.
    let db = Db::open(&dir.join(DB_FILE)).await.unwrap();
    sqlx::query("DELETE FROM frame WHERE id = 1")
        .execute(&db.write)
        .await
        .unwrap();
    db.close().await;
    std::fs::write(dir.join(LEGACY_FILE), "not a database any more").unwrap();
    starts(root);
    assert_eq!(files(&dir), after);
    assert_eq!(std::fs::read(dir.join(MARKER_FILE)).unwrap(), marker);
    let db = Db::open(&dir.join(DB_FILE)).await.unwrap();
    let frames: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM frame")
        .fetch_one(&db.read)
        .await
        .unwrap();
    assert_eq!(frames, 2);

    let out = dry_run(root);
    assert!(out.status.success());
    assert!(text(&out.stdout).contains("already has a frameit-v2.db"));
}

#[tokio::test]
async fn a_failed_import_changes_nothing_and_stops_the_server() {
    type Damage = fn(&mut Vec<u8>);
    let none: Damage = |_| {};
    // Page 1 is the schema; the pages after it are the tables.
    let page: Damage = |db| db[4096..4096 + 512].fill(0xa5);
    let header: Damage = |db| db[..16].fill(0);
    let cut: Damage = |db| db.truncate(db.len() / 2);
    let tmp = tempfile::tempdir().unwrap();
    for (case, sql, damage, message) in [
        ("page", "", page, "the file is damaged"),
        ("header", "", header, "file is not a database"),
        ("cut", "", cut, "malformed"),
        // Fails at the last step but one, with most of it copied.
        (
            "old version",
            "ALTER TABLE now_playing DROP COLUMN album",
            none,
            "start the newest v1 once",
        ),
    ] {
        let root = tmp.path().join(case);
        let dir = root.join("data");
        legacy(&dir, sql).await;
        let file = dir.join(LEGACY_FILE);
        let mut db = std::fs::read(&file).unwrap();
        damage(&mut db);
        std::fs::write(&file, &db).unwrap();

        // Twice: a container that is restarted over and over must not fill the
        // disk with backups.
        for _ in 0..2 {
            let log = refuses_to_start(&root);
            assert!(log.contains(message), "{case}: {log}");
            assert!(log.contains("which is unchanged"), "{case}: {log}");
            assert!(std::fs::read(&file).unwrap() == db, "{case}");
            let left: Vec<String> = files(&dir)
                .into_iter()
                .filter(|f| f != "secret.key")
                .collect();
            assert_eq!(left, [LEGACY_FILE], "{case}");
        }
        let out = dry_run(&root);
        assert_eq!(out.status.code(), Some(1), "{case}");
        assert!(text(&out.stderr).contains(message), "{case}");
    }
}

#[tokio::test]
async fn a_running_v1_is_not_imported() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, dir) = (tmp.path(), tmp.path().join("data"));
    // Idle, as v1 is most of the time: no transaction is open.
    let v1 = open_legacy(&dir, "").await;

    let log = refuses_to_start(root);
    assert!(log.contains("is in use: stop FrameIT v1"), "{log}");
    assert!(!dir.join(DB_FILE).exists());

    let out = dry_run(root);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("FrameIT v1 is running"));

    v1.close().await.unwrap();
    starts(root);
    assert!(dir.join(DB_FILE).exists());
}

/// As when a container is replaced: the old server and the new one overlap.
#[test]
fn servers_started_together_on_an_empty_directory_all_run() {
    let tmp = tempfile::tempdir().unwrap();
    for round in 0..20 {
        healthy_then_stopped(spawn(&tmp.path().join(round.to_string()), 2));
    }
}

#[tokio::test]
async fn servers_started_together_on_a_v1_database_import_it_once() {
    let tmp = tempfile::tempdir().unwrap();
    for round in 0..20 {
        let root = tmp.path().join(round.to_string());
        let dir = root.join("data");
        legacy(&dir, "").await;

        let logs = healthy_then_stopped(spawn(&root, 2));
        // Two imports in the same second would leave one backup.
        let imports = logs
            .iter()
            .filter(|l| l.contains("from FrameIT v1: 3 frames"));
        assert_eq!(imports.count(), 1, "{logs:?}");
        let left = files(&dir);
        let backups = left.iter().filter(|f| f.contains(".v1-backup-"));
        assert_eq!(backups.count(), 1, "{left:?}");
        assert_eq!(left.len(), 5, "{left:?}");
    }
}

/// The lock is v1's as well, so this takes it the way v1 does, by name.
#[tokio::test]
async fn a_server_looks_at_the_databases_only_with_the_startup_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, dir) = (tmp.path(), tmp.path().join("data"));
    std::fs::create_dir(&dir).unwrap();
    let file = std::fs::File::create(dir.join(".startup.lock")).unwrap();
    let lock = Flock::lock(file, FlockArg::LockExclusive).unwrap();

    let servers = spawn(root, 1);
    // The last thing a server does before it needs the lock.
    let limit = Instant::now() + Duration::from_secs(20);
    while !dir.join("secret.key").exists() && Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    let made = dir.join(DB_FILE).exists();
    // Not there when the server started. It is imported only if the server
    // looks for it after it has the lock.
    legacy(&dir, "").await;
    drop(lock);
    healthy_then_stopped(servers);
    assert!(!made, "made a database without the lock");
    assert!(dir.join(MARKER_FILE).exists(), "didn't import");
}

#[tokio::test]
async fn the_dry_run_only_prints() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, dir) = (tmp.path(), tmp.path().join("data"));
    let out = dry_run(root);
    assert!(out.status.success());
    assert!(text(&out.stdout).contains("no FrameIT v1 database"));
    assert!(!dir.exists(), "made the data directory");

    // A name that needs escaping in a URI. Relative paths work as well.
    let root = root.join("50% off?#1 é");
    let dir = root.join("data");
    legacy(&dir, "UPDATE poster SET filename = 'x.jpg' WHERE id = 2").await;
    let before = std::fs::read(dir.join(LEGACY_FILE)).unwrap();
    for data_dir in [dir.as_path(), Path::new("data")] {
        let out = server(&root)
            .args(["import-legacy", "--dry-run"])
            .env("DATA_DIR", data_dir)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        let stdout = text(&out.stdout);
        // The fixture's log is older than 30 days at some point, so not its count.
        for line in [
            "would import from ",
            "admin users: 1\nsettings: 1\nposters: 2\ntrailers: 2\nframes: 3\nnow playing: 1\n",
            "warning: poster 2: v2 can't show a file named \"x.jpg\"",
        ] {
            assert!(stdout.contains(line), "{stdout}");
        }
        assert!(!stdout.contains("is running"), "{stdout}");
        assert_eq!(files(&dir), [LEGACY_FILE]);
        assert!(std::fs::read(dir.join(LEGACY_FILE)).unwrap() == before);
    }

    let out = server(&root).arg("import-legacy").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}
