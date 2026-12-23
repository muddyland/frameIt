//! SIGTERM to the real binary: what `main.rs` does before it exits.
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use frameit_server::db::{DB_FILE, Db};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

#[tokio::test]
async fn sigterm_gives_a_running_download_back() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let ytdlp = root.join("yt-dlp");
    std::fs::write(&ytdlp, include_str!("fixtures/fake-yt-dlp")).unwrap();
    std::fs::set_permissions(&ytdlp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("mode"), "hang").unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    let file = root.join("data").join(DB_FILE);
    let db = Db::open(&file).await.unwrap();
    sqlx::query(
        "INSERT INTO trailer (youtube_id, title, created_at, cache_status) \
         VALUES ('dQw4w9WgXcQ', 't', 0, 'pending')",
    )
    .execute(&db.write)
    .await
    .unwrap();
    db.close().await;

    let mut server = Command::new(env!("CARGO_BIN_EXE_frameit-server"))
        .env("FRAMEIT_BIND", "127.0.0.1:0")
        .env("DATA_DIR", root.join("data"))
        .env("IMAGES_DIR", root.join("images"))
        .env("VIDEOS_DIR", root.join("videos"))
        .env("YTDLP_BIN", &ytdlp)
        .env("MAX_DOWNLOAD_MB", "1")
        .env_remove("FRAMEIT_DISABLE_WORKERS")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    while !root.join("pids").exists() && Instant::now() < limit {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = root.join("pids").exists();
    kill(Pid::from_raw(server.id() as i32), Signal::SIGTERM).unwrap();
    let limit = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = server.try_wait().unwrap() {
            break Some(s);
        }
        if Instant::now() > limit {
            server.kill().unwrap();
            server.wait().unwrap();
            break None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(started, "the download never started");
    assert!(status.is_some_and(|s| s.success()), "{status:?}");

    let db = Db::open(&file).await.unwrap();
    let row: (Option<String>, i64) =
        sqlx::query_as("SELECT cache_status, download_attempts FROM trailer")
            .fetch_one(&db.read)
            .await
            .unwrap();
    assert_eq!(row, (Some("pending".into()), 0));
}
