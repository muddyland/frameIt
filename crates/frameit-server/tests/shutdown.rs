//! SIGTERM to the real binary: what `main.rs` does before it exits.
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use frameit_server::db::{DB_FILE, Db};
use frameit_server::session::Keys;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// SIGTERM, then the exit status, or `None` if it had to be killed.
async fn stop(server: &mut Child) -> Option<ExitStatus> {
    kill(Pid::from_raw(server.id() as i32), Signal::SIGTERM).unwrap();
    let limit = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(s) = server.try_wait().unwrap() {
            return Some(s);
        }
        if Instant::now() > limit {
            server.kill().unwrap();
            server.wait().unwrap();
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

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
    let status = stop(&mut server).await;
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

/// A kiosk's event stream has no end of its own, and a graceful stop waits for
/// open responses: without closing it, the container would be killed instead.
#[tokio::test]
async fn sigterm_does_not_wait_for_an_open_event_stream() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let secret = "0123456789abcdef";
    std::fs::create_dir(root.join("data")).unwrap();
    let db = Db::open(&root.join("data").join(DB_FILE)).await.unwrap();
    sqlx::query("INSERT INTO frame (id) VALUES (1)")
        .execute(&db.write)
        .await
        .unwrap();
    db.close().await;
    // A port that was free a moment ago: the server doesn't say which one it
    // got for port 0 in a form worth parsing.
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_frameit-server"))
        .env("FRAMEIT_BIND", addr.to_string())
        .env("DATA_DIR", root.join("data"))
        .env("IMAGES_DIR", root.join("images"))
        .env("VIDEOS_DIR", root.join("videos"))
        .env("SECRET_KEY", secret)
        .env("FRAMEIT_DISABLE_WORKERS", "1")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    let kiosk = loop {
        match TcpStream::connect(addr).await {
            Ok(c) => break Some(c),
            Err(_) if Instant::now() < limit => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(_) => break None,
        }
    };
    let mut head = [0; 15];
    if let Some(mut c) = kiosk {
        let token = Keys::new(secret).frame_token(1);
        let req = format!("GET /api/kiosk/1/events?t={token} HTTP/1.1\r\nhost: x\r\n\r\n");
        c.write_all(req.as_bytes()).await.unwrap();
        let _ = timeout(Duration::from_secs(10), c.read_exact(&mut head)).await;
        let status = stop(&mut server).await;
        // Still held open by the client.
        drop(c);
        assert_eq!(&head, b"HTTP/1.1 200 OK");
        assert!(status.is_some_and(|s| s.success()), "{status:?}");
    } else {
        let _ = stop(&mut server).await;
        panic!("the server never listened");
    }
}
