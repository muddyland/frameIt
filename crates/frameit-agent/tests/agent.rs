//! The agent against an in-test server speaking Contract 1: enroll over
//! HTTP, the WebSocket session (axum's WebSocket, which is tokio-tungstenite
//! underneath, the same stack #5's server uses), agent updates from a local
//! HTTP server, and wss through a private CA loaded from a PEM file.
//!
//! Commands never run: the agent's exec is the recording fake.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, State as AxState};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use frameit_agent::config::{Paths, State};
use frameit_agent::conn::{Agent, Options};
use frameit_agent::exec::{Cmd, Exec, FakeLog, FakeReply};
use frameit_agent::methods::{Ctx, Host};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SECRET: &str = "fixture_secret_fixture_secret_fixture_secre";
const WAIT: Duration = Duration::from_secs(10);

// ── The fake server ─────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Shared {
    conns: Option<mpsc::Sender<WebSocket>>,
    /// Every Authorization header the WebSocket endpoint saw.
    ws_auth: Arc<Mutex<Vec<String>>>,
    /// Answer the WebSocket with 401 before the upgrade.
    reject: Arc<AtomicBool>,
    /// Paths under /api/agents/releases/ and what they serve.
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    file_hits: Arc<AtomicUsize>,
    /// Lets one download under /api/agents/releases/held/ go ahead.
    unhold: Arc<Notify>,
    agent_id: Uuid,
}

struct Server {
    addr: SocketAddr,
    conns: mpsc::Receiver<WebSocket>,
    shared: Shared,
}

impl Server {
    async fn start() -> Server {
        let (tx, rx) = mpsc::channel(8);
        let shared = Shared {
            conns: Some(tx),
            agent_id: Uuid::new_v4(),
            ..Shared::default()
        };
        let app = Router::new()
            .route("/api/agents/enroll", post(enroll))
            .route("/api/agents/ws", get(ws))
            .route("/api/agents/releases/{*name}", get(release))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Server {
            addr,
            conns: rx,
            shared,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    async fn accept(&mut self) -> Session {
        let ws = tokio::time::timeout(WAIT, self.conns.recv())
            .await
            .expect("agent connects")
            .unwrap();
        let mut s = Session { ws };
        let hello = s.recv().await;
        assert_eq!(hello["type"], "hello", "{hello}");
        s
    }

    fn serve(&self, name: &str, body: Vec<u8>) {
        self.shared
            .files
            .lock()
            .unwrap()
            .insert(name.to_owned(), body);
    }
}

async fn enroll(AxState(s): AxState<Shared>, body: axum::Json<Value>) -> Response {
    if body["token"] != TOKEN {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"detail": "invalid or expired token"})),
        )
            .into_response();
    }
    assert!(
        matches!(body["arch"].as_str(), Some("amd64" | "arm64" | "arm")),
        "{}",
        body.0
    );
    assert_eq!(body["version"], frameit_agent::version::version());
    axum::Json(json!({"agent_id": s.agent_id, "frame_id": 7, "secret": SECRET, "protocol": 1}))
        .into_response()
}

async fn ws(AxState(s): AxState<Shared>, headers: HeaderMap, up: WebSocketUpgrade) -> Response {
    let auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    s.ws_auth.lock().unwrap().push(auth);
    if s.reject.load(Ordering::SeqCst) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let tx = s.conns.clone().unwrap();
    up.on_upgrade(move |sock| async move {
        let _ = tx.send(sock).await;
    })
}

/// `/api/agents/releases/<name>` serves the bytes with a Content-Length;
/// `/api/agents/releases/chunked/<name>` streams them without one;
/// `/api/agents/releases/held/<name>` waits for `unhold` first.
async fn release(AxState(s): AxState<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    s.file_hits.fetch_add(1, Ordering::SeqCst);
    let name = match name.strip_prefix("held/") {
        Some(k) => {
            s.unhold.notified().await;
            k.to_owned()
        }
        None => name,
    };
    let (chunked, key) = match name.strip_prefix("chunked/") {
        Some(k) => (true, k.to_owned()),
        None => (false, name),
    };
    let Some(body) = s.files.lock().unwrap().get(&key).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if chunked {
        let parts: Vec<Result<Bytes, std::io::Error>> = body
            .chunks(1024)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        Body::from_stream(futures_util::stream::iter(parts)).into_response()
    } else {
        body.into_response()
    }
}

/// The server's end of one agent connection.
struct Session {
    ws: WebSocket,
}

impl Session {
    async fn send(&mut self, v: Value) {
        self.ws
            .send(Message::Text(v.to_string().into()))
            .await
            .unwrap();
    }

    /// The next text frame, skipping heartbeats unless asked for.
    async fn recv_any(&mut self) -> Value {
        loop {
            let msg = tokio::time::timeout(WAIT, self.ws.recv())
                .await
                .expect("a message from the agent");
            match msg {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
                Some(Ok(Message::Close(c))) => panic!("agent closed: {c:?}"),
                Some(Ok(_)) => {}
                other => panic!("connection ended: {other:?}"),
            }
        }
    }

    async fn recv(&mut self) -> Value {
        loop {
            let v = self.recv_any().await;
            if v["type"] != "heartbeat" {
                return v;
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Uuid {
        let id = Uuid::new_v4();
        self.send(json!({"type": "request", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    /// Sends a request and waits for its response (no streaming methods).
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.request(method, params).await;
        let r = self.recv().await;
        assert_eq!(r["type"], "response", "{r}");
        assert_eq!(r["id"], json!(id), "{r}");
        r
    }

    async fn welcome(&mut self, kiosk_url: &str, heartbeat: u64) {
        self.send(json!({"type": "welcome", "frame_id": 7, "kiosk_url": kiosk_url, "heartbeat_seconds": heartbeat}))
            .await;
    }

    async fn close(&mut self, code: u16) {
        let _ = self
            .ws
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: "".into(),
            })))
            .await;
    }
}

// ── The agent under test ────────────────────────────────────────────────────

struct Pi {
    _dir: tempfile::TempDir,
    paths: Paths,
    exe: PathBuf,
    log: FakeLog,
    ctx: Arc<Ctx>,
    handle: tokio::task::JoinHandle<Result<(), String>>,
}

/// What the fake answers. apt streams 20 lines 50 ms apart.
fn pi_reply(cmd: &Cmd) -> FakeReply {
    let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
    match (cmd.program, args.as_slice()) {
        (_, ["-n", "/usr/bin/apt-get", ..]) => FakeReply {
            code: 0,
            lines: (1..=20).map(|i| format!("line {i}\n")).collect(),
            line_delay: Duration::from_millis(50),
            ..FakeReply::default()
        },
        // One that works ends the process, which the fake can't show.
        (_, ["-n", "/usr/bin/systemctl", "restart", "frameit-agent"]) => {
            FakeReply::exit(1, "", "failed\n")
        }
        ("/usr/bin/systemctl", ["is-active", "frameit-ui"]) => FakeReply::exit(3, "inactive\n", ""),
        ("/usr/bin/systemctl", _) => FakeReply::ok("active\n"),
        ("/usr/bin/nmcli", _) => FakeReply::ok("Home:80\nCafe:40\n"),
        ("/sbin/iwgetid", _) => FakeReply::ok("Home\n"),
        ("/usr/bin/xset", ["q"]) => FakeReply::ok("  Monitor is On\n"),
        (_, ["-n", "/usr/local/sbin/frameit-wifi-connect", _]) => FakeReply::ok("connected\n"),
        _ => FakeReply::ok(""),
    }
}

fn opts() -> Options {
    Options {
        backoff_min: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        backoff_reset_after: Duration::from_secs(60),
        rejected_retry: Duration::from_millis(300),
        default_heartbeat: Duration::from_secs(30),
    }
}

/// Enrolls against `server` and starts `run`.
async fn start_pi(server: &Server) -> Pi {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("etc"), dir.path().join("state"));
    let tls = frameit_agent::tls::client_config(None).unwrap();
    let http = frameit_agent::http_client(&tls).unwrap();
    let state =
        frameit_agent::enroll::enroll(&http, &paths, &server.url(), TOKEN, "pi-test".into())
            .await
            .unwrap();
    assert_eq!(
        (state.frame_id, state.agent_id),
        (7, server.shared.agent_id)
    );
    start_run(dir, paths, tls, http, server, opts()).await
}

async fn start_run(
    dir: tempfile::TempDir,
    paths: Paths,
    tls: Arc<rustls::ClientConfig>,
    http: reqwest::Client,
    server: &Server,
    opts: Options,
) -> Pi {
    let exe = dir.path().join("opt").join("frameit-agent");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"old binary").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (exec, log) = Exec::fake(pi_reply);
    let host = Host {
        root: dir.path().to_owned(),
        cpu_sample: Duration::from_millis(5),
    };
    let server_url = frameit_agent::config::parse_server_url(&server.url()).unwrap();
    let mut ctx = Ctx::new(exec, host, "kiosk".into(), http, server_url, exe.clone());
    ctx.reboot_delay = Duration::from_millis(50);
    let ctx = Arc::new(ctx);
    let agent = Agent::new(Arc::clone(&ctx), paths.clone(), tls, opts);
    let handle = tokio::spawn(async move { agent.run().await });
    Pi {
        _dir: dir,
        paths,
        exe,
        log,
        ctx,
        handle,
    }
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn enroll_hello_welcome_and_heartbeat() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;

    let state_file = pi.paths.state_file();
    assert_eq!(mode(&state_file), 0o600);
    let stored: Value = serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(stored["secret"], SECRET);
    assert_eq!(stored["server_url"], server.url());
    assert!(
        !String::from_utf8(std::fs::read(&state_file).unwrap())
            .unwrap()
            .contains(TOKEN),
        "the token isn't kept"
    );

    // hello, with the bearer the contract names.
    let ws = tokio::time::timeout(WAIT, server.conns.recv())
        .await
        .unwrap()
        .unwrap();
    let mut s = Session { ws };
    let hello = s.recv().await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["agent_id"], json!(server.shared.agent_id));
    assert_eq!(hello["version"], frameit_agent::version::version());
    assert!(hello["hostname"].as_str().is_some_and(|h| !h.is_empty()));
    assert_eq!(
        server.shared.ws_auth.lock().unwrap().as_slice(),
        [format!("Bearer {}.{SECRET}", server.shared.agent_id)]
    );

    // welcome writes kiosk-url (0600) and restarts the kiosk once.
    let kiosk = format!("{}/kiosk/?frame=7#t=0123abcd", server.url());
    s.welcome(&kiosk, 1).await;
    let url_file = pi.paths.kiosk_url_file();
    eventually("kiosk-url written", || {
        std::fs::read_to_string(&url_file).ok() == Some(format!("{kiosk}\n"))
    })
    .await;
    assert_eq!(mode(&url_file), 0o600);
    let restart = vec![
        "/usr/bin/sudo",
        "-n",
        "/usr/bin/systemctl",
        "restart",
        "frameit-ui",
    ];
    eventually("frameit-ui restarted", || {
        pi.log.argvs().iter().any(|a| *a == restart)
    })
    .await;

    // A heartbeat follows within the new interval.
    let hb = s.recv_any().await;
    assert_eq!(hb["type"], "heartbeat", "{hb}");
    assert!(hb["uptime_seconds"].is_u64());

    // The same URL again: no rewrite, no restart.
    s.welcome(&kiosk, 1).await;
    // An unknown message type is ignored; the session carries on.
    s.send(json!({"type": "from-the-future", "x": 1})).await;
    let r = s.call("display.status", json!({})).await;
    assert_eq!(r["result"], json!({"on": true}));
    assert!(
        !pi.log.argvs().iter().any(|a| *a == restart),
        "no second kiosk restart"
    );

    // An invalid welcome (a second line smuggled into the URL) is ignored.
    s.welcome(&format!("{kiosk}\nhttps://evil.example/"), 30)
        .await;
    s.call("display.status", json!({})).await;
    assert_eq!(
        std::fs::read_to_string(&url_file).unwrap(),
        format!("{kiosk}\n")
    );
    pi.handle.abort();
}

#[tokio::test]
async fn enroll_with_a_bad_token_writes_nothing() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("etc"), dir.path().join("state"));
    let tls = frameit_agent::tls::client_config(None).unwrap();
    let http = frameit_agent::http_client(&tls).unwrap();
    let bad = "f".repeat(64);
    let err = frameit_agent::enroll::enroll(&http, &paths, &server.url(), &bad, "pi".into())
        .await
        .unwrap_err();
    assert!(
        matches!(err, frameit_agent::enroll::EnrollError::Rejected(_)),
        "{err}"
    );
    assert!(!err.to_string().contains(&bad));
    assert!(!paths.state_file().exists());
    // A malformed token is refused before anything is sent.
    let err = frameit_agent::enroll::enroll(&http, &paths, &server.url(), "short", "pi".into())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("64 hex"), "{err}");
}

#[tokio::test]
async fn every_method_answers() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;

    let ok = |r: &Value| -> Value {
        assert_eq!(r["ok"], true, "{r}");
        r["result"].clone()
    };

    let info = ok(&s.call("system.info", json!({})).await);
    for key in [
        "hostname",
        "uptime_seconds",
        "cpu_percent",
        "ram_percent",
        "disk_percent",
        "cpu_temp",
        "version",
        "arch",
        "os",
    ] {
        assert!(info.get(key).is_some(), "system.info lacks {key}: {info}");
    }
    assert_eq!(
        ok(&s.call("system.services", Value::Null).await),
        json!({"frameit-agent": true, "frameit-ui": false})
    );
    assert_eq!(
        ok(&s
            .call("system.service_restart", json!({"name": "frameit-ui"}))
            .await),
        json!({"ok": true, "output": ""})
    );
    let net = ok(&s.call("network.status", json!({})).await);
    assert_eq!(net["ssid"], "Home");
    assert!(net["interfaces"].is_array());
    assert_eq!(
        ok(&s.call("wifi.scan", json!({})).await),
        json!({"networks": [{"ssid": "Home", "signal": 80}, {"ssid": "Cafe", "signal": 40}]})
    );
    assert_eq!(
        ok(&s
            .call(
                "wifi.connect",
                json!({"ssid": "Home", "psk": "correct horse"})
            )
            .await),
        json!({"ok": true, "output": "connected\n"})
    );
    assert_eq!(
        ok(&s.call("display.status", json!({})).await),
        json!({"on": true})
    );
    assert_eq!(
        ok(&s.call("display.set", json!({"on": true})).await),
        json!({"on": true})
    );
    assert_eq!(
        ok(&s.call("kiosk.reload", json!({})).await),
        json!({"ok": true})
    );

    // Refusals carry the request's id and the contract's codes.
    let r = s.call("system.shell", json!({"cmd": "id"})).await;
    assert_eq!(
        (r["ok"].clone(), r["error"]["code"].clone()),
        (json!(false), json!("unknown_method"))
    );
    let r = s
        .call("system.service_restart", json!({"name": "ssh"}))
        .await;
    assert_eq!(r["error"]["code"], "bad_params");
    let r = s
        .call("wifi.connect", json!({"ssid": "Home", "psk": "two\nlines"}))
        .await;
    assert_eq!(r["error"]["code"], "bad_params");
    assert!(!r.to_string().contains("two\\nlines"));

    // The commands that ran, in order: nothing from the refused requests.
    let rec = pi.log.take();
    let argv: Vec<Vec<&str>> = rec
        .iter()
        .map(|r| r.argv.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        argv,
        vec![
            vec!["/usr/bin/systemctl", "is-active", "frameit-agent"],
            vec!["/usr/bin/systemctl", "is-active", "frameit-ui"],
            vec![
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/systemctl",
                "restart",
                "frameit-ui"
            ],
            vec!["/sbin/iwgetid", "-r"],
            vec![
                "/usr/bin/nmcli",
                "-t",
                "-f",
                "ssid,signal",
                "dev",
                "wifi",
                "list"
            ],
            vec![
                "/usr/bin/sudo",
                "-n",
                "/usr/local/sbin/frameit-wifi-connect",
                "Home"
            ],
            vec!["/usr/bin/xset", "q"],
            vec!["/usr/bin/xset", "dpms", "force", "on"],
            vec!["/usr/bin/xset", "-dpms"],
            vec!["/usr/bin/xset", "q"],
            vec![
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/systemctl",
                "restart",
                "frameit-ui"
            ],
        ]
    );
    assert_eq!(rec[5].stdin.as_deref(), Some("correct horse\n"));
    assert!(rec[6].env.contains(&("DISPLAY".into(), ":0".into())));

    // Restarting the agent itself: the response first, then the command.
    let r = s
        .call("system.service_restart", json!({"name": "frameit-agent"}))
        .await;
    assert_eq!(r["result"]["ok"], true);
    let restart_self = vec![
        "/usr/bin/sudo",
        "-n",
        "/usr/bin/systemctl",
        "restart",
        "frameit-agent",
    ];
    eventually("frameit-agent restart", || {
        pi.log.argvs().iter().any(|a| *a == restart_self)
    })
    .await;
    // The process is about to go: apt must not start in it any more.
    let r = s.call("apt.upgrade", json!({})).await;
    assert_eq!(r["error"]["code"], "busy");
    let reason = r["error"]["message"].as_str().unwrap();
    assert!(reason.contains("restarting"), "{reason}");

    // Reboot: the response first, then sudo reboot after the delay.
    let r = s.call("system.reboot", json!({})).await;
    assert_eq!(r["result"]["message"], "Rebooting in 2 seconds");
    eventually("reboot", || {
        pi.log
            .argvs()
            .iter()
            .any(|a| *a == ["/usr/bin/sudo", "-n", "/sbin/reboot"])
    })
    .await;
    pi.handle.abort();
}

#[tokio::test]
async fn apt_streams_cancels_and_is_busy() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;

    let a = s.request("apt.update", json!({})).await;
    let first = s.recv().await;
    assert_eq!(
        (
            first["type"].clone(),
            first["id"].clone(),
            first["data"].clone()
        ),
        (json!("stream"), json!(a), json!("line 1\n"))
    );

    // A second apt while the first runs: busy, at once, and it never runs.
    let b = s.request("apt.upgrade", json!({})).await;
    let busy = loop {
        let m = s.recv().await;
        if m["id"] == json!(b) {
            break m;
        }
        assert_eq!(m["type"], "stream");
    };
    assert_eq!(
        (busy["type"].clone(), busy["error"]["code"].clone()),
        (json!("response"), json!("busy"))
    );

    // Cancel stops the stream; apt runs on and the final response arrives.
    s.send(json!({"type": "cancel", "id": a})).await;
    let mut after_cancel = 0;
    let done = loop {
        let m = s.recv().await;
        if m["type"] == "response" {
            break m;
        }
        after_cancel += 1;
    };
    assert_eq!(done["id"], json!(a));
    assert_eq!(done["result"], json!({"exit_code": 0}));
    assert!(
        after_cancel <= 2,
        "{after_cancel} stream frames after the cancel"
    );

    // Exactly one apt ran; the slot is free again.
    let rec = pi.log.take();
    assert_eq!(rec.len(), 1);
    assert_eq!(
        rec[0].argv,
        ["/usr/bin/sudo", "-n", "/usr/bin/apt-get", "update"]
    );
    let c = s.request("apt.upgrade", json!({})).await;
    let mut lines = 0;
    let done = loop {
        let m = s.recv().await;
        assert_eq!(m["id"], json!(c));
        if m["type"] == "response" {
            break m;
        }
        lines += 1;
    };
    assert_eq!((lines, done["ok"].clone()), (20, json!(true)));
    let rec = pi.log.take();
    assert_eq!(
        rec[0].argv,
        [
            "/usr/bin/sudo",
            "-n",
            "/usr/bin/apt-get",
            "-o",
            "Dpkg::Options::=--force-confdef",
            "-o",
            "Dpkg::Options::=--force-confold",
            "upgrade",
            "-y"
        ]
    );
    assert_eq!(
        rec[0].env,
        vec![("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned())]
    );
    pi.handle.abort();
}

#[tokio::test]
async fn apt_keeps_its_slot_across_a_reconnect() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;
    s.request("apt.update", json!({})).await;
    assert_eq!(s.recv().await["type"], "stream");
    drop(s);

    // The fake apt runs for a second; the reconnect takes at most 50 ms.
    let mut s = server.accept().await;
    let r = s.call("apt.upgrade", json!({})).await;
    assert_eq!(r["error"]["code"], "busy", "{r}");
    assert_eq!(pi.log.take().len(), 1, "the second apt never ran");

    // Free once the first has exited.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        s.request("apt.upgrade", json!({})).await;
        if s.recv().await["type"] == "stream" {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "still busy");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    pi.handle.abort();
}

#[tokio::test]
async fn rejected_credentials_keep_the_state_and_retry() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let state_before = std::fs::read(pi.paths.state_file()).unwrap();

    // Close 4401 after hello.
    let mut s = server.accept().await;
    s.close(4401).await;
    drop(s);
    // The next try waits rejected_retry (300 ms), not backoff_min (50 ms).
    let t = tokio::time::Instant::now();
    let s = server.accept().await;
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "retried after {:?}",
        t.elapsed()
    );
    assert_eq!(std::fs::read(pi.paths.state_file()).unwrap(), state_before);
    drop(s);

    // 401 before the upgrade: same, and the state file stays.
    server.shared.reject.store(true, Ordering::SeqCst);
    let seen = server.shared.ws_auth.lock().unwrap().len();
    eventually("two rejected attempts", || {
        server.shared.ws_auth.lock().unwrap().len() >= seen + 2
    })
    .await;
    assert_eq!(std::fs::read(pi.paths.state_file()).unwrap(), state_before);

    // Re-enrolling rewrites state.json; the agent picks the new secret up on
    // its next attempt without a restart.
    let mut state = State::load(&pi.paths.state_file()).unwrap();
    state.secret = "renewed_secret_renewed_secret_renewed_secre".into();
    state.save(&pi.paths.state_file()).unwrap();
    server.shared.reject.store(false, Ordering::SeqCst);
    let _s = server.accept().await;
    let last = server
        .shared
        .ws_auth
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert!(
        last.ends_with(".renewed_secret_renewed_secret_renewed_secre"),
        "{last}"
    );
    assert!(!pi.handle.is_finished());
    pi.handle.abort();
}

#[tokio::test]
async fn reconnects_after_the_server_drops() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let s = server.accept().await;
    drop(s);
    let mut s = server.accept().await;
    assert_eq!(s.call("display.status", json!({})).await["ok"], true);
    pi.handle.abort();
}

#[tokio::test]
async fn agent_update() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;
    let new_bin = b"\x7fELF new agent build".repeat(100);
    let sha = sha256_hex(&new_bin);
    let size = new_bin.len() as u64;
    server.serve("linux/amd64", new_bin.clone());
    let params = |url: &str, sha: &str, size: u64| json!({"version": "2.0.1+abc1234", "url": url, "sha256": sha, "size": size});
    let unchanged = |pi: &Pi| {
        assert_eq!(std::fs::read(&pi.exe).unwrap(), b"old binary");
        let names: Vec<_> = std::fs::read_dir(pi.exe.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from("frameit-agent")],
            "no .new left behind"
        );
    };

    // A different origin, or anything that isn't a path: refused before any download.
    for url in [
        "http://evil.example/api/agents/releases/linux/amd64".to_owned(),
        format!(
            "http://localhost:{}/api/agents/releases/linux/amd64",
            server.addr.port()
        ),
        "//evil.example/api/agents/releases/linux/amd64".to_owned(),
        "/api/agents/../../etc/passwd".to_owned(),
    ] {
        let r = s.call("agent.update", params(&url, &sha, size)).await;
        assert_eq!(r["error"]["code"], "bad_params", "{url}: {r}");
    }
    // Over 32 MiB announced: refused.
    let r = s
        .call(
            "agent.update",
            params(
                "/api/agents/releases/linux/amd64",
                &sha,
                32 * 1024 * 1024 + 1,
            ),
        )
        .await;
    assert_eq!(r["error"]["code"], "bad_params");
    assert_eq!(
        server.shared.file_hits.load(Ordering::SeqCst),
        0,
        "nothing was fetched"
    );
    unchanged(&pi);

    // A bad hash: downloaded, refused, the binary untouched.
    let r = s
        .call(
            "agent.update",
            params("/api/agents/releases/linux/amd64", &"0".repeat(64), size),
        )
        .await;
    assert_eq!(
        (r["error"]["code"].clone(), r["error"]["message"].clone()),
        (json!("failed"), json!("sha256 mismatch"))
    );
    unchanged(&pi);

    // A body bigger than announced, with and without a Content-Length.
    let r = s
        .call(
            "agent.update",
            params("/api/agents/releases/linux/amd64", &sha, size - 1),
        )
        .await;
    assert_eq!(r["error"]["code"], "failed", "{r}");
    let r = s
        .call(
            "agent.update",
            params("/api/agents/releases/chunked/linux/amd64", &sha, size - 1),
        )
        .await;
    assert_eq!(
        r["error"]["message"], "download is larger than the announced size",
        "{r}"
    );
    unchanged(&pi);
    // A missing file.
    let r = s
        .call(
            "agent.update",
            params("/api/agents/releases/linux/arm", &sha, size),
        )
        .await;
    assert_eq!(r["error"]["message"], "download failed: HTTP 404");
    unchanged(&pi);

    // The good one: renamed over the binary, 0755, then the agent exits.
    let r = s
        .call(
            "agent.update",
            params("/api/agents/releases/chunked/linux/amd64", &sha, size),
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    let ended = tokio::time::timeout(WAIT, pi.handle)
        .await
        .expect("the agent exits after an update")
        .unwrap();
    assert_eq!(ended, Ok(()));
    assert_eq!(std::fs::read(&pi.exe).unwrap(), new_bin);
    assert_eq!(mode(&pi.exe), 0o755);
    let names: Vec<_> = std::fs::read_dir(pi.exe.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

#[tokio::test]
async fn an_update_that_outlives_its_connection_still_exits() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;
    let new_bin = b"new binary".to_vec();
    server.serve("linux/amd64", new_bin.clone());
    s.request(
        "agent.update",
        json!({
            "version": "2.0.1+abc1234",
            "url": "/api/agents/releases/held/linux/amd64",
            "sha256": sha256_hex(&new_bin),
            "size": new_bin.len(),
        }),
    )
    .await;
    eventually("the download starts", || {
        server.shared.file_hits.load(Ordering::SeqCst) == 1
    })
    .await;
    drop(s);

    // The new connection stays up: the agent has to exit without losing it,
    // or apt would be blocked for as long as it lasts.
    let _s = server.accept().await;
    server.shared.unhold.notify_one();
    let ended = tokio::time::timeout(WAIT, pi.handle)
        .await
        .expect("the agent exits after an update")
        .unwrap();
    assert_eq!(ended, Ok(()));
    assert_eq!(std::fs::read(&pi.exe).unwrap(), new_bin);
    assert!(pi.ctx.try_apt().is_none());
}

/// What `enroll` against another server leaves in state.json.
fn name_another_server(pi: &Pi) {
    let mut state = State::load(&pi.paths.state_file()).unwrap();
    state.server_url = "http://127.0.0.1:9".into();
    state.save(&pi.paths.state_file()).unwrap();
}

#[tokio::test]
async fn another_server_waits_for_apt() {
    let mut server = Server::start().await;
    let mut pi = start_pi(&server).await;
    let s = server.accept().await;
    let apt = pi.ctx.try_apt().unwrap();
    name_another_server(&pi);
    drop(s);

    // The reconnect, where state.json is read again, takes at most 50 ms.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut pi.handle)
            .await
            .is_err(),
        "the agent exited while apt was running"
    );
    assert!(server.conns.try_recv().is_err(), "no reconnect meanwhile");

    drop(apt);
    let ended = tokio::time::timeout(WAIT, pi.handle)
        .await
        .expect("the agent exits once apt has finished")
        .unwrap();
    assert!(ended.unwrap_err().contains("names another server"));
}

#[tokio::test]
async fn another_server_does_not_wait_for_a_failed_restart() {
    let mut server = Server::start().await;
    let pi = start_pi(&server).await;
    let mut s = server.accept().await;
    let r = s
        .call("system.service_restart", json!({"name": "frameit-agent"}))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    eventually("systemctl ran", || !pi.log.argvs().is_empty()).await;
    assert!(pi.ctx.try_apt().is_none(), "the restart keeps the slot");
    name_another_server(&pi);
    drop(s);

    let ended = tokio::time::timeout(WAIT, pi.handle)
        .await
        .expect("no apt is running, so nothing to wait for")
        .unwrap();
    assert!(ended.unwrap_err().contains("names another server"));
    assert!(pi.ctx.try_apt().is_none(), "the slot was never released");
}

// ── The real binary, logging at trace ───────────────────────────────────────

/// Enroll and run with the CLI at `RUST_LOG=trace` (everything the agent and
/// its crates log), then check no output holds the token, the secret, or the
/// passphrase of a refused request. Only messages that run no command are sent:
/// this is the real binary with the real exec.
#[tokio::test]
async fn the_binary_never_logs_secrets() {
    use tokio::io::AsyncReadExt;
    let bin = env!("CARGO_BIN_EXE_frameit-agent");
    let mut server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (etc, state) = (dir.path().join("etc"), dir.path().join("state"));
    let cli = |args: &[&str]| {
        let mut c = tokio::process::Command::new(bin);
        c.args(args)
            .arg("--config-dir")
            .arg(&etc)
            .arg("--state-dir")
            .arg(&state)
            .env("RUST_LOG", "trace")
            .env_remove("SSL_CERT_FILE")
            .kill_on_drop(true);
        c
    };

    let out = cli(&["version"]).output().await.unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        frameit_agent::version::version()
    );

    let out = cli(&["run"]).output().await.unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not enrolled"));

    let out = cli(&["enroll", "--server", &server.url(), "--token", TOKEN])
        .output()
        .await
        .unwrap();
    let mut logs =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{logs}");
    assert!(logs.contains("enrolled as frame 7"), "{logs}");
    assert_eq!(mode(&state.join("state.json")), 0o600);

    let mut child = cli(&["run"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut s = server.accept().await;
    // No welcome: a first kiosk URL would make the real exec restart the
    // kiosk with sudo. A refused wifi.connect (bad params) runs nothing but
    // carries a passphrase through the parser.
    let r = s
        .call("wifi.connect", json!({"ssid": "x", "psk": "hunter2-psk\n"}))
        .await;
    assert_eq!(r["error"]["code"], "bad_params");
    s.send(json!({"type": "request", "id": "not-a-uuid", "method": "wifi.connect", "params": {"psk": "hunter2-psk"}}))
        .await;
    let r = s.call("system.shell", json!({})).await;
    assert_eq!(r["error"]["code"], "unknown_method");
    child.start_kill().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .await
        .unwrap();
    logs.push_str(&stderr);

    assert!(logs.contains("connected"), "{logs}");
    for secret in [TOKEN, SECRET, "hunter2"] {
        assert!(!logs.contains(secret), "logs contain {secret}:\n{logs}");
    }
}

// ── wss through a private CA ────────────────────────────────────────────────

#[tokio::test]
async fn wss_trusts_an_extra_ca_from_a_pem_file() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};

    // A private CA and a localhost certificate it signed.
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_owned()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], leaf_key.into())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (hello_tx, mut hello_rx) = mpsc::channel::<(String, String)>(4);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            let hello_tx = hello_tx.clone();
            tokio::spawn(async move {
                // An untrusted client aborts the handshake; that's the point.
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let auth = Arc::new(Mutex::new(String::new()));
                let seen = Arc::clone(&auth);
                let cb = move |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                               resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    *seen.lock().unwrap() =
                        req.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                    Ok(resp)
                };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tls, cb).await else {
                    return;
                };
                use futures_util::StreamExt;
                if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t))) = ws.next().await
                {
                    let a = auth.lock().unwrap().clone();
                    let _ = hello_tx.send((a, t.to_string())).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let pem = dir.path().join("private-ca.pem");
    std::fs::write(&pem, ca_cert.pem()).unwrap();
    let server =
        frameit_agent::config::parse_server_url(&format!("https://localhost:{port}")).unwrap();
    let state = State {
        agent_id: Uuid::new_v4(),
        frame_id: 7,
        secret: SECRET.into(),
        server_url: server.as_str().trim_end_matches('/').into(),
    };

    // The webpki roots alone don't trust it.
    let plain = frameit_agent::tls::client_config(None).unwrap();
    assert!(
        frameit_agent::conn::connect(&server, &state, plain)
            .await
            .is_err()
    );

    // With the CA file it connects, and the session says hello.
    let tls = frameit_agent::tls::client_config(Some(&pem)).unwrap();
    let ws = frameit_agent::conn::connect(&server, &state, Arc::clone(&tls))
        .await
        .expect("wss with the private CA");
    let paths = Paths::new(dir.path().join("etc"), dir.path().join("state"));
    let (exec, _log) = Exec::fake(|_| FakeReply::default());
    let http = frameit_agent::http_client(&tls).unwrap();
    let host = Host {
        root: dir.path().to_owned(),
        cpu_sample: Duration::from_millis(5),
    };
    let ctx = Arc::new(Ctx::new(
        exec,
        host,
        "kiosk".into(),
        http,
        server.clone(),
        dir.path().join("frameit-agent"),
    ));
    let agent = Agent::new(ctx, paths, tls, opts());
    let st = state.clone();
    let session = tokio::spawn(async move { agent.session(&st, ws).await });
    let (auth, hello) = tokio::time::timeout(WAIT, hello_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(auth, format!("Bearer {}.{SECRET}", state.agent_id));
    let hello: Value = serde_json::from_str(&hello).unwrap();
    assert_eq!(hello["type"], "hello");
    session.abort();
}
