//! The real `frameit-agent` binary against the real server: enroll over HTTP,
//! connect, and answer `system.info`. This is what catches the two crates
//! disagreeing about something the fake agent in `agents.rs` gets right.
//!
//! `CARGO_BIN_EXE_...` doesn't cross crates, so the test builds the binary.

mod common;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::TestServer;
use serde_json::json;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolls_connects_and_answers() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../frameit-agent/Cargo.toml");
    let bin = tokio::task::spawn_blocking(move || {
        escargot::CargoBuild::new()
            .manifest_path(manifest)
            .bin("frameit-agent")
            .arg("--locked")
            .run()
            .expect("frameit-agent builds")
            .path()
            .to_owned()
    })
    .await
    .unwrap();

    let s = TestServer::new().await;
    let addr = s.listen().await;
    let mut admin = s.admin().await;
    let token = admin.post("/api/enrollment-tokens").await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let dirs = tempfile::tempdir().unwrap();
    let state_dir = dirs.path().join("state");
    let agent = |args: &[&str]| {
        let mut c = Command::new(&bin);
        c.args(args)
            .arg("--config-dir")
            .arg(dirs.path().join("etc"))
            .arg("--state-dir")
            .arg(&state_dir);
        c
    };
    let server = format!("http://{addr}");
    let mut enroll = agent(&["enroll", "--server", &server, "--token", &token]);
    let out = tokio::task::spawn_blocking(move || enroll.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _running = Running(agent(&["run"]).stdout(Stdio::null()).spawn().unwrap());
    let frame_id: i64 = sqlx::query_scalar("SELECT id FROM frame")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !s.state.hub.is_connected(frame_id) {
        assert!(tokio::time::Instant::now() < deadline, "the agent connects");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let r = admin
        .post(&format!("/api/frames/{frame_id}/agent/system.info"))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let info: frameit_proto::SystemInfoResult =
        serde_json::from_value(r.json()["result"].clone()).unwrap();
    assert!(info.uptime_seconds > 0 && !info.hostname.is_empty());

    // The agent took the welcome: the kiosk URL is where the kiosk reads it.
    let url = std::fs::read_to_string(state_dir.join("kiosk-url")).unwrap();
    let frame_token = s.state.keys.frame_token(frame_id);
    assert_eq!(
        url.trim_end(),
        format!("{server}/kiosk/?frame={frame_id}#t={frame_token}")
    );

    // Refused by the server, so the agent never sees it.
    let r = admin
        .post_json(
            &format!("/api/frames/{frame_id}/agent/system.service_restart"),
            &json!({"name": "ssh"}),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
}
