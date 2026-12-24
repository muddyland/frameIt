//! Agent enrollment, the agent WebSocket, the admin relay and the release
//! downloads, against a fake agent: a WebSocket client that speaks Contract 1
//! by hand. Messages come from the protocol crate's fixtures where there is
//! one. `real_agent.rs` does a round trip with the real binary.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{Client, PASSWORD, Resp, TestServer};
use frameit_proto::{Call, Method, Welcome, agent_bearer};
use frameit_server::events::Event;
use frameit_server::hub::{HubOptions, StreamEvent};
use frameit_server::session::credential_hash;
use frameit_server::time::now;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(10);

// ── Fixtures ────────────────────────────────────────────────────────────────

fn fixture_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../frameit-proto/tests/fixtures")
}

fn fixture(name: &str) -> Value {
    let path = fixture_dir().join(format!("{name}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Names (without `.json`) of the fixtures that start with `prefix`.
fn fixtures_named(prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter_map(|n| n.strip_suffix(".json").map(str::to_owned))
        .filter(|n| n.starts_with(prefix))
        .collect();
    names.sort();
    names
}

// ── The fake agent ──────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Credential {
    agent_id: Uuid,
    frame_id: i64,
    secret: String,
}

impl Credential {
    fn bearer(&self) -> String {
        agent_bearer(&self.agent_id, &self.secret)
    }
}

struct Agent {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Agent {
    /// The handshake alone. `Err` is the HTTP status that refused it.
    async fn dial(addr: SocketAddr, bearer: Option<&str>) -> Result<Agent, StatusCode> {
        Self::dial_with(addr, bearer, &[]).await
    }

    /// The handshake with extra headers, as a proxy in front would add.
    async fn dial_with(
        addr: SocketAddr,
        bearer: Option<&str>,
        headers: &[(&'static str, &str)],
    ) -> Result<Agent, StatusCode> {
        let mut req = format!("ws://{addr}/api/agents/ws")
            .into_client_request()
            .unwrap();
        if let Some(b) = bearer {
            req.headers_mut().insert(
                header::AUTHORIZATION,
                format!("Bearer {b}").parse().unwrap(),
            );
        }
        for (name, value) in headers {
            req.headers_mut().insert(*name, value.parse().unwrap());
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok((ws, _)) => Ok(Agent { ws }),
            Err(WsError::Http(resp)) => Err(resp.status()),
            Err(e) => panic!("handshake: {e}"),
        }
    }

    /// Connects, says hello and takes the welcome.
    async fn connect(addr: SocketAddr, cred: &Credential) -> Agent {
        let mut a = Agent::dial(addr, Some(&cred.bearer())).await.unwrap();
        a.hello(cred.agent_id).await;
        let w = a.recv().await;
        assert_eq!(w["type"], "welcome", "{w}");
        assert_eq!(w["frame_id"], cred.frame_id);
        a
    }

    async fn hello(&mut self, agent_id: Uuid) {
        let mut hello = fixture("agent-hello");
        hello["agent_id"] = json!(agent_id);
        self.send(&hello).await;
    }

    async fn send(&mut self, v: &Value) {
        self.ws.send(Message::text(v.to_string())).await.unwrap();
    }

    async fn heartbeat(&mut self) {
        self.send(&fixture("agent-heartbeat")).await;
    }

    async fn respond(&mut self, id: &Value, result: Value) {
        self.send(&json!({"type": "response", "id": id, "ok": true, "result": result}))
            .await;
    }

    async fn fail(&mut self, id: &Value, code: &str, message: &str) {
        self.send(&json!({"type": "response", "id": id, "ok": false,
            "error": {"code": code, "message": message}}))
            .await;
    }

    async fn line(&mut self, id: &Value, data: &str) {
        self.send(&json!({"type": "stream", "id": id, "data": data}))
            .await;
    }

    /// The next JSON message from the server.
    async fn recv(&mut self) -> Value {
        loop {
            let m = tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("a message from the server");
            match m {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                other => panic!("connection ended: {other:?}"),
            }
        }
    }

    /// Reads until the server closes; the close code.
    async fn closed(&mut self) -> u16 {
        tokio::time::timeout(WAIT, async {
            loop {
                match self.ws.next().await {
                    Some(Ok(Message::Close(Some(f)))) => return f.code.into(),
                    Some(Ok(Message::Close(None)) | Err(_)) | None => {
                        panic!("closed without a code")
                    }
                    Some(Ok(_)) => {}
                }
            }
        })
        .await
        .expect("the server closes the connection")
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

async fn new_token(admin: &mut Client<'_>, frame_id: Option<i64>) -> String {
    let body = frame_id.map_or_else(|| json!({}), |id| json!({"frame_id": id}));
    let r = admin.post_json("/api/enrollment-tokens", &body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.json()["token"].as_str().unwrap().to_owned()
}

async fn enroll_with(s: &TestServer, token: &str, hostname: &str, ip: &str) -> Resp {
    let mut body = fixture("http-enroll-request");
    body["token"] = json!(token);
    body["hostname"] = json!(hostname);
    let mut c = s.client();
    c.forwarded_for = Some(ip.to_owned());
    c.post_json("/api/agents/enroll", &body).await
}

async fn enroll(s: &TestServer, token: &str) -> Credential {
    let r = enroll_with(s, token, "pi", "10.0.0.7").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let resp: frameit_proto::EnrollResponse = serde_json::from_str(&r.body).unwrap();
    resp.validate().unwrap();
    Credential {
        agent_id: resp.agent_id,
        frame_id: resp.frame_id,
        secret: resp.secret,
    }
}

async fn eventually(what: &str, f: impl AsyncFn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Runs a statement with one bound integer.
async fn sql(s: &TestServer, query: &'static str, value: i64) {
    sqlx::query(query)
        .bind(value)
        .execute(&s.state.db.write)
        .await
        .unwrap();
}

async fn last_seen(s: &TestServer, frame_id: i64) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(agent_last_seen, -1) FROM frame WHERE id = ?")
        .bind(frame_id)
        .fetch_one(&s.state.db.read)
        .await
        .unwrap()
}

/// A server with one enrolled frame and its agent connected.
struct Rig {
    s: TestServer,
    addr: SocketAddr,
    api_token: String,
    cred: Credential,
}

impl Rig {
    async fn new() -> (Rig, Agent) {
        Self::with(HubOptions::default(), &[]).await
    }

    async fn with(hub: HubOptions, env: &[(&str, &str)]) -> (Rig, Agent) {
        let s = TestServer::with_hub(env, hub).await;
        let addr = s.listen().await;
        let (api_token, cred) = {
            let mut admin = s.admin().await;
            let r = admin
                .post_json("/api/api-tokens", &json!({"name": "t"}))
                .await;
            let api_token = r.json()["token"].as_str().unwrap().to_owned();
            let token = new_token(&mut admin, None).await;
            (api_token, enroll(&s, &token).await)
        };
        let agent = Agent::connect(addr, &cred).await;
        let rig = Rig {
            s,
            addr,
            api_token,
            cred,
        };
        (rig, agent)
    }

    fn url(&self, method: &str) -> String {
        format!("/api/frames/{}/agent/{method}", self.cred.frame_id)
    }

    /// An admin client that uses the API token.
    fn api(&self) -> Client<'_> {
        let mut c = self.s.client();
        c.bearer = Some(self.api_token.clone());
        c
    }

    /// Sends a relay request from its own task, so the test can play the agent
    /// while it waits.
    fn relay(&self, method: &str, params: Option<Value>) -> tokio::task::JoinHandle<Resp> {
        let mut req = Request::post(self.url(method))
            .header(header::AUTHORIZATION, format!("Bearer {}", self.api_token));
        let body = match params {
            Some(p) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(p.to_string())
            }
            None => Body::empty(),
        };
        let req = req.body(body).unwrap();
        let app = self.s.app.clone();
        tokio::spawn(async move {
            let resp = app.oneshot(req).await.unwrap();
            let (parts, body) = resp.into_parts();
            let body = body.collect().await.unwrap().to_bytes();
            Resp {
                status: parts.status,
                headers: parts.headers,
                body: String::from_utf8(body.into()).unwrap(),
            }
        })
    }

    /// The same over a real socket; returns once the request is written.
    async fn relay_tcp(&self, method: &str) -> TcpStream {
        let mut c = TcpStream::connect(self.addr).await.unwrap();
        let req = format!(
            "POST {} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {}\r\ncontent-length: 0\r\n\r\n",
            self.url(method),
            self.api_token
        );
        c.write_all(req.as_bytes()).await.unwrap();
        c
    }

    /// One relayed call from end to end: the connection works.
    async fn works(&self, agent: &mut Agent) {
        let call = self.relay("kiosk.reload", None);
        let req = agent.recv().await;
        assert_eq!(req["method"], "kiosk.reload");
        agent.respond(&req["id"], json!({"ok": true})).await;
        assert_eq!(call.await.unwrap().status, StatusCode::OK);
    }
}

// ── Enrollment tokens ───────────────────────────────────────────────────────

// Ported: tests/test_tokens_agents.py::TestTokens.
#[tokio::test]
async fn token_is_shown_once_with_an_install_command() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    assert_eq!(admin.get("/api/enrollment-tokens").await.json(), json!([]));

    // No body at all is an unbound token.
    let r = admin.post("/api/enrollment-tokens").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let t = r.json();
    let token = t["token"].as_str().unwrap();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        t["install_command"],
        format!(
            "curl -fsSL http://frames.example/install.sh -o frameit-install.sh && \
             sudo bash frameit-install.sh --server http://frames.example --token {token}"
        )
    );
    let (hash, lifetime): (String, i64) =
        sqlx::query_as("SELECT token_hash, expires_at - created_at FROM enrollment_token")
            .fetch_one(&s.state.db.read)
            .await
            .unwrap();
    assert_eq!(hash, credential_hash(token), "only the hash is stored");
    assert_eq!(lifetime, 86_400);

    let list = admin.get("/api/enrollment-tokens").await;
    assert!(!list.body.contains(token) && !list.body.contains(&hash));
    assert_eq!(list.json()[0]["used_at"], Value::Null);
    assert_eq!(list.json()[0]["id"], t["id"]);
}

#[tokio::test]
async fn install_command_uses_the_proxy_headers_and_refuses_shell_syntax() {
    let (rig, _agent) = Rig::new().await;
    let create = async |host: &str| {
        let req = Request::post("/api/enrollment-tokens")
            .header(header::AUTHORIZATION, format!("Bearer {}", rig.api_token))
            .header(header::HOST, "127.0.0.1:5000")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-host", host)
            .body(Body::empty())
            .unwrap();
        rig.s.send(req).await
    };
    let r = create("frames.example").await;
    let cmd = r.json()["install_command"].as_str().unwrap().to_owned();
    assert!(
        cmd.contains("--server https://frames.example --token"),
        "{cmd}"
    );
    let r = create("frames.example;reboot").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn tokens_can_be_revoked_until_they_are_used() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let r = admin.post("/api/enrollment-tokens").await.json();
    let uri = format!("/api/enrollment-tokens/{}", r["id"]);
    assert_eq!(admin.delete(&uri).await.status, StatusCode::OK);
    assert_eq!(admin.delete(&uri).await.status, StatusCode::NOT_FOUND);
    let revoked = enroll_with(&s, r["token"].as_str().unwrap(), "pi", "10.0.0.7").await;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED);

    let token = new_token(&mut admin, None).await;
    let cred = enroll(&s, &token).await;
    let used = admin.get("/api/enrollment-tokens").await.json()[0].clone();
    assert!(used["used_at"].is_string());
    assert_eq!(
        used["frame_id"], cred.frame_id,
        "shows which frame it became"
    );
    let uri = format!("/api/enrollment-tokens/{}", used["id"]);
    assert_eq!(admin.delete(&uri).await.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_bound_token_needs_an_existing_frame() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    for (body, status) in [
        (json!({"frame_id": 99}), StatusCode::NOT_FOUND),
        // A typo must not turn into an unbound token.
        (json!({"frame": 1}), StatusCode::BAD_REQUEST),
        (json!({"frame_id": "1"}), StatusCode::BAD_REQUEST),
    ] {
        let r = admin.post_json("/api/enrollment-tokens", &body).await;
        assert_eq!(r.status, status, "{body}: {}", r.body);
    }
    assert_eq!(admin.get("/api/enrollment-tokens").await.json(), json!([]));
}

// ── Enroll ──────────────────────────────────────────────────────────────────

// Ported: TestAgentRegister (valid token, creates the frame, marks it used).
#[tokio::test]
async fn an_unbound_token_creates_a_frame_from_the_defaults() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let settings = json!({"default_rotation": 90, "default_interval_seconds": 77,
        "default_content_mode": "pinned", "default_pinned_type": "poster", "default_pinned_id": 5});
    let r = admin.patch_json("/api/settings", &settings).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let token = new_token(&mut admin, None).await;
    let cred = enroll(&s, &token).await;

    type Row = (
        String,
        String,
        i64,
        i64,
        String,
        String,
        i64,
        String,
        String,
    );
    let row: Row = sqlx::query_as(
        "SELECT name, ip, rotation, interval_seconds, content_mode, pinned_type, pinned_id, \
         agent_id, agent_secret_hash FROM frame WHERE id = ?",
    )
    .bind(cred.frame_id)
    .fetch_one(&s.state.db.read)
    .await
    .unwrap();
    let want: Row = (
        "pi".into(),
        "10.0.0.7".into(),
        90,
        77,
        "pinned".into(),
        "poster".into(),
        5,
        cred.agent_id.to_string(),
        credential_hash(&cred.secret),
    );
    assert_eq!(row, want);

    // In pool mode a leftover pinned item isn't copied (as legacy).
    let pool = json!({"default_content_mode": "pool"});
    admin.patch_json("/api/settings", &pool).await;
    let token = new_token(&mut admin, None).await;
    let second = enroll(&s, &token).await;
    let pinned: Option<i64> = sqlx::query_scalar("SELECT pinned_id FROM frame WHERE id = ?")
        .bind(second.frame_id)
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(pinned, None);
}

// Replaces the legacy re-register tests: a spent token is never accepted again.
#[tokio::test]
async fn bad_tokens_all_get_the_same_401() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let used = new_token(&mut admin, None).await;
    enroll(&s, &used).await;
    let expired = new_token(&mut admin, None).await;
    let expire = "UPDATE enrollment_token SET expires_at = ? WHERE used_at IS NULL";
    sql(&s, expire, now()).await;
    for (what, token) in [
        ("used", used.as_str()),
        ("expired", &expired),
        ("unknown", &"a".repeat(64)),
        ("malformed", "bad_token"),
        ("empty", ""),
    ] {
        let r = enroll_with(&s, token, "pi", "10.0.0.8").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{what}");
        assert_eq!(r.json(), fixture("http-enroll-401"), "{what}");
    }
    let frames: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM frame")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(frames, 1);
}

#[tokio::test]
async fn a_token_works_once_even_when_two_agents_race() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let token = new_token(&mut admin, None).await;
    let (a, b) = tokio::join!(
        enroll_with(&s, &token, "one", "10.0.0.1"),
        enroll_with(&s, &token, "two", "10.0.0.2")
    );
    let mut got = [a.status.as_u16(), b.status.as_u16()];
    got.sort_unstable();
    assert_eq!(got, [200, 401]);
}

#[tokio::test]
async fn a_bad_request_does_not_spend_the_token() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let token = new_token(&mut admin, None).await;
    let r = enroll_with(&s, &token, "pi\nx", "10.0.0.8").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    enroll(&s, &token).await;
}

#[tokio::test]
async fn a_bound_token_rotates_the_credential_and_keeps_the_frame() {
    let (rig, mut agent) = Rig::new().await;
    let id = rig.cred.frame_id;
    let configure = "UPDATE frame SET name = 'Hall', rotation = 270 WHERE id = ?";
    sql(&rig.s, configure, id).await;
    let token = new_token(&mut rig.api(), Some(id)).await;
    let new = enroll(&rig.s, &token).await;
    assert_eq!(new.frame_id, id);
    assert_ne!(new.agent_id, rig.cred.agent_id);
    assert_ne!(new.secret, rig.cred.secret);
    let kept: (String, i64) = sqlx::query_as("SELECT name, rotation FROM frame WHERE id = ?")
        .bind(id)
        .fetch_one(&rig.s.state.db.read)
        .await
        .unwrap();
    assert_eq!(kept, ("Hall".into(), 270));

    // The connection opened with the old secret is closed, and the old
    // credential, or the old secret under the new id, doesn't get back in.
    assert_eq!(agent.closed().await, 4401);
    let mixed = agent_bearer(&new.agent_id, &rig.cred.secret);
    for old in [rig.cred.bearer(), mixed] {
        let refused = Agent::dial(rig.addr, Some(&old)).await.err();
        assert_eq!(refused, Some(StatusCode::UNAUTHORIZED));
    }
    Agent::connect(rig.addr, &new).await;
}

// Ported: TestAgentRegister::test_used_token_with_deleted_frame_rejected.
#[tokio::test]
async fn a_token_bound_to_a_deleted_frame_is_refused() {
    let (rig, _agent) = Rig::new().await;
    let id = rig.cred.frame_id;
    let token = new_token(&mut rig.api(), Some(id)).await;
    sql(&rig.s, "DELETE FROM frame WHERE id = ?", id).await;
    let r = enroll_with(&rig.s, &token, "pi", "10.0.0.8").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn enroll_attempts_are_limited_per_address_and_apart_from_logins() {
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let token = new_token(&mut admin, None).await;
    for i in 0..10 {
        let r = enroll_with(&s, &"b".repeat(64), "pi", "10.0.0.9").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    let r = enroll_with(&s, &token, "pi", "10.0.0.9").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key(header::RETRY_AFTER));

    let mut browser = s.client();
    browser.forwarded_for = Some("10.0.0.9".into());
    let login = json!({"username": common::ADMIN, "password": PASSWORD});
    let r = browser.post_json("/api/auth/login", &login).await;
    assert_eq!(r.status, StatusCode::OK, "the login isn't locked out");
    enroll(&s, &token).await;
}

// ── The connection ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_bad_credential_is_refused_before_the_upgrade() {
    let (rig, _agent) = Rig::new().await;
    let token = new_token(&mut rig.api(), None).await;
    let other = enroll(&rig.s, &token).await;
    let wrong_secret = agent_bearer(&rig.cred.agent_id, &other.secret);
    let unknown_agent = agent_bearer(&Uuid::new_v4(), &rig.cred.secret);
    let stored_hash = format!(
        "{}.{}",
        rig.cred.agent_id,
        credential_hash(&rig.cred.secret)
    );
    for bearer in [
        None,
        Some(""),
        Some("junk"),
        Some(wrong_secret.as_str()),
        Some(&unknown_agent),
        Some(&stored_hash),
        Some(&rig.api_token),
    ] {
        let refused = Agent::dial(rig.addr, bearer).await.err();
        assert_eq!(refused, Some(StatusCode::UNAUTHORIZED), "{bearer:?}");
    }
}

#[tokio::test]
async fn hello_is_stored_and_answered_with_the_kiosk_url() {
    let (rig, _first) = Rig::new().await;
    let id = rig.cred.frame_id;
    let mut a = Agent::dial(rig.addr, Some(&rig.cred.bearer()))
        .await
        .unwrap();
    a.hello(rig.cred.agent_id).await;
    let w = a.recv().await;
    assert_eq!(w["type"], "welcome");
    let w: Welcome = serde_json::from_value(w).unwrap();
    w.validate().unwrap();
    assert_eq!(w.heartbeat_seconds, 30);
    let token = rig.s.state.keys.frame_token(id);
    assert_eq!(
        w.kiosk_url,
        format!("http://{}/kiosk/?frame={id}#t={token}", rig.addr)
    );

    type Row = (String, String, String, String, String, i64, i64);
    let row: Row = sqlx::query_as(
        "SELECT agent_version, agent_arch, agent_hostname, agent_os, ip, agent_connected_at, \
         agent_last_seen FROM frame WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&rig.s.state.db.read)
    .await
    .unwrap();
    let hello = fixture("agent-hello");
    assert_eq!(json!(row.0), hello["version"]);
    assert_eq!(json!(row.1), hello["arch"]);
    assert_eq!(json!(row.2), hello["hostname"]);
    assert_eq!(json!(row.3), hello["os"]);
    assert_eq!(row.4, "127.0.0.1");
    assert!((now() - row.5).abs() <= 5 && row.5 == row.6);
}

// Traefik names the WebSocket scheme on a handshake: `wss`, not `https`.
#[tokio::test]
async fn the_kiosk_url_is_https_behind_a_proxy_that_says_wss() {
    let (rig, _first) = Rig::new().await;
    let headers = [
        ("x-forwarded-proto", "wss"),
        ("x-forwarded-host", "frames.example"),
    ];
    let mut a = Agent::dial_with(rig.addr, Some(&rig.cred.bearer()), &headers)
        .await
        .unwrap();
    a.hello(rig.cred.agent_id).await;
    let w = a.recv().await;
    let url = w["kiosk_url"].as_str().unwrap();
    assert!(url.starts_with("https://frames.example/kiosk/"), "{url}");
}

// `disconnect` can't see a connection that hasn't said hello yet, so the
// hello itself has to be checked against the stored credential.
#[tokio::test]
async fn a_credential_rotated_during_the_handshake_is_refused_at_hello() {
    let (rig, mut live) = Rig::new().await;
    let id = rig.cred.frame_id;
    let mut late = Agent::dial(rig.addr, Some(&rig.cred.bearer()))
        .await
        .unwrap();
    let token = new_token(&mut rig.api(), Some(id)).await;
    let new = enroll(&rig.s, &token).await;
    assert_eq!(live.closed().await, 4401);

    late.hello(rig.cred.agent_id).await;
    assert_eq!(late.closed().await, 4401);
    assert!(!rig.s.state.hub.is_connected(id));
    let mut agent = Agent::connect(rig.addr, &new).await;
    rig.works(&mut agent).await;
}

#[tokio::test]
async fn a_new_connection_replaces_the_old_one() {
    let (rig, mut old) = Rig::new().await;
    let id = rig.cred.frame_id;
    let mut new = Agent::connect(rig.addr, &rig.cred).await;
    assert_eq!(old.closed().await, 4409);
    // The old connection's cleanup must not take the new one down with it.
    drop(old);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rig.s.state.hub.is_connected(id));
    rig.works(&mut new).await;

    drop(new);
    eventually("the hub forgets a lost connection", async || {
        !rig.s.state.hub.is_connected(id)
    })
    .await;
}

#[tokio::test]
async fn a_connection_must_start_with_the_right_hello() {
    let hub = HubOptions {
        hello_timeout: Duration::from_millis(1500),
        ..HubOptions::default()
    };
    let (rig, mut good) = Rig::with(hub, &[]).await;
    let bearer = rig.cred.bearer();
    let dial = async || Agent::dial(rig.addr, Some(&bearer)).await.unwrap();

    let mut a = dial().await;
    a.heartbeat().await;
    assert_eq!(a.closed().await, 1002, "something else first");
    let mut a = dial().await;
    assert_eq!(a.closed().await, 1002, "nothing at all");
    let mut a = dial().await;
    a.hello(Uuid::new_v4()).await;
    assert_eq!(a.closed().await, 1008, "another agent's id");
    let mut a = dial().await;
    let mut hello = fixture("agent-hello");
    hello["agent_id"] = json!(rig.cred.agent_id);
    hello["protocol"] = json!(2);
    a.send(&hello).await;
    assert_eq!(a.closed().await, 1002, "another protocol version");

    // None of them disturbed the live connection.
    rig.works(&mut good).await;
}

// Ported: TestAgentHeartbeat.
#[tokio::test]
async fn heartbeats_update_last_seen_but_not_every_time() {
    const RESET: &str = "UPDATE frame SET agent_last_seen = 0 WHERE id = ?";
    // The default: the hello has just written it, so a heartbeat right after
    // doesn't.
    let (rig, mut agent) = Rig::new().await;
    let id = rig.cred.frame_id;
    sql(&rig.s, RESET, id).await;
    agent.heartbeat().await;
    rig.works(&mut agent).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(last_seen(&rig.s, id).await, 0);

    let hub = HubOptions {
        last_seen_every: Duration::ZERO,
        ..HubOptions::default()
    };
    let (rig, mut agent) = Rig::with(hub, &[]).await;
    let id = rig.cred.frame_id;
    sql(&rig.s, RESET, id).await;
    agent.heartbeat().await;
    eventually("last seen is written", async || {
        last_seen(&rig.s, id).await > 0
    })
    .await;
}

#[tokio::test]
async fn three_missed_heartbeats_close_the_connection() {
    let hub = HubOptions {
        heartbeat: Duration::from_millis(300),
        ..HubOptions::default()
    };
    let (rig, mut agent) = Rig::with(hub, &[]).await;
    // Alive well past three intervals as long as heartbeats come.
    for _ in 0..15 {
        agent.heartbeat().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(rig.s.state.hub.is_connected(rig.cred.frame_id));
    // `closed` keeps answering pings, which is not enough.
    assert_eq!(agent.closed().await, 1008);
    assert!(!rig.s.state.hub.is_connected(rig.cred.frame_id));
}

#[tokio::test]
async fn deleting_the_frame_ends_its_connection() {
    let hub = HubOptions {
        last_seen_every: Duration::ZERO,
        ..HubOptions::default()
    };
    let (rig, mut agent) = Rig::with(hub, &[]).await;
    sql(&rig.s, "DELETE FROM frame WHERE id = ?", rig.cred.frame_id).await;
    agent.heartbeat().await;
    assert_eq!(agent.closed().await, 4401);
    let refused = Agent::dial(rig.addr, Some(&rig.cred.bearer())).await.err();
    assert_eq!(refused, Some(StatusCode::UNAUTHORIZED));
}

#[tokio::test]
async fn a_flood_closes_the_connection() {
    let hub = HubOptions {
        message_burst: 50,
        messages_per_second: 1,
        ..HubOptions::default()
    };
    let (_rig, mut agent) = Rig::with(hub, &[]).await;
    for _ in 0..60 {
        // The server may hang up before the last ones are written.
        let m = Message::text(fixture("agent-heartbeat").to_string());
        if agent.ws.send(m).await.is_err() {
            break;
        }
    }
    assert_eq!(agent.closed().await, 1008);
}

#[tokio::test]
async fn an_oversized_message_closes_the_connection() {
    let (rig, mut agent) = Rig::new().await;
    // Exactly at the cap is fine.
    let mut big = json!({"type": "x", "pad": ""});
    let room = 64 * 1024 - big.to_string().len();
    big["pad"] = json!("x".repeat(room));
    agent.send(&big).await;
    rig.works(&mut agent).await;

    big["pad"] = json!("x".repeat(room + 1));
    let _ = agent.ws.send(Message::text(big.to_string())).await;
    eventually("an oversized message ends the connection", async || {
        !rig.s.state.hub.is_connected(rig.cred.frame_id)
    })
    .await;
}

// ── The relay ───────────────────────────────────────────────────────────────

// Ported: TestAgentProxy::test_proxy_forwards_to_agent.
#[tokio::test]
async fn every_method_is_relayed() {
    let (rig, mut agent) = Rig::new().await;
    let names = fixtures_named("server-request-");
    assert_eq!(names.len(), Method::ALL.len());
    for name in names {
        let method = name.strip_prefix("server-request-").unwrap();
        let sent = fixture(&name);
        let answer = fixture(&format!("agent-response-{method}"));
        let call = rig.relay(method, Some(sent["params"].clone()));
        let got = agent.recv().await;
        assert_eq!(got["type"], "request", "{method}");
        assert_eq!(got["method"], method);
        assert_eq!(got["params"], sent["params"], "{method}");
        agent.respond(&got["id"], answer["result"].clone()).await;
        let r = call.await.unwrap();
        assert_eq!(r.status, StatusCode::OK, "{method}: {}", r.body);
        if Method::from_name(method).unwrap().is_streaming() {
            let code = &answer["result"]["exit_code"];
            assert_eq!(r.body, format!("[frameit] exit code {code}\n"));
        } else {
            assert_eq!(r.json(), json!({"result": answer["result"]}), "{method}");
        }
    }
}

// Ported: TestAgentProxy::test_proxy_rejects_unknown_subpath.
#[tokio::test]
async fn unknown_methods_and_bad_params_never_reach_the_agent() {
    let (rig, mut agent) = Rig::new().await;
    for name in fixtures_named("invalid-") {
        let req = fixture(&name);
        let method = req["method"].as_str().unwrap();
        let r = rig
            .relay(method, Some(req["params"].clone()))
            .await
            .unwrap();
        let (status, code) = if name.starts_with("invalid-unknown_method") {
            (StatusCode::NOT_FOUND, "unknown_method")
        } else {
            (StatusCode::BAD_REQUEST, "bad_params")
        };
        assert_eq!(r.status, status, "{name}: {}", r.body);
        assert_eq!(r.json()["code"], code, "{name}");
    }
    let r = rig.relay("..%2f..%2fetc%2fpasswd", None).await.unwrap();
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Had any of them been forwarded, it would be first in line here.
    rig.works(&mut agent).await;
}

#[tokio::test]
async fn an_agent_error_is_a_502_with_its_code() {
    let (rig, mut agent) = Rig::new().await;
    for method in ["wifi.scan", "apt.update"] {
        let call = rig.relay(method, None);
        let req = agent.recv().await;
        agent
            .fail(&req["id"], "busy", "another apt command is running")
            .await;
        let r = call.await.unwrap();
        assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{method}");
        assert_eq!(
            r.json(),
            json!({"detail": "another apt command is running", "code": "busy"})
        );
    }
}

// Ported: TestAgentProxy (no agent, agent unreachable).
#[tokio::test]
async fn offline_is_503_and_an_unknown_frame_404() {
    let (rig, mut agent) = Rig::new().await;
    // Lost while a call waits: answered at once, not after the timeout.
    let call = rig.relay("system.info", None);
    agent.recv().await;
    drop(agent);
    let r = tokio::time::timeout(WAIT, call).await.unwrap().unwrap();
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);

    for method in ["system.info", "apt.update", "agent.update"] {
        let r = rig.relay(method, None).await.unwrap();
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{method}");
        assert_eq!(r.detail(), "agent offline");
    }
    let r = rig.api().post("/api/frames/999/agent/system.info").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn no_answer_in_time_is_a_504() {
    let hub = HubOptions {
        // kiosk.reload keeps its real limit: `works` must not race it.
        method_timeout: |m| match m {
            Method::KioskReload => m.server_timeout(),
            _ => Duration::from_millis(200),
        },
        ..HubOptions::default()
    };
    let (rig, mut agent) = Rig::with(hub, &[]).await;
    let r = rig.relay("system.info", None).await.unwrap();
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT);
    let r = rig.relay("apt.update", None).await.unwrap();
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT);
    let info = agent.recv().await;
    let apt = agent.recv().await;
    let cancel = agent.recv().await;
    assert_eq!(cancel, json!({"type": "cancel", "id": apt["id"]}));

    // A late answer is ignored, and the connection still works.
    agent.respond(&info["id"], json!({})).await;
    rig.works(&mut agent).await;
}

#[tokio::test]
async fn apt_output_is_streamed_line_by_line() {
    let (rig, mut agent) = Rig::new().await;
    let mut client = rig.relay_tcp("apt.upgrade").await;
    let req = agent.recv().await;
    assert_eq!(req["method"], "apt.upgrade");
    let mut seen = String::new();
    let mut buf = [0u8; 4096];
    // Each line arrives while the command is still running.
    for line in ["Reading package lists...\n", "Unpacking vim\n"] {
        agent.line(&req["id"], line).await;
        while !seen.contains(line) {
            let n = tokio::time::timeout(WAIT, client.read(&mut buf))
                .await
                .expect("the line arrives")
                .unwrap();
            assert!(n > 0, "the response ended early: {seen}");
            seen.push_str(std::str::from_utf8(&buf[..n]).unwrap());
        }
    }
    let head = seen.to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 200"), "{seen}");
    assert!(head.contains("content-type: text/plain"), "{seen}");
    assert!(head.contains("x-accel-buffering: no"), "{seen}");

    // An error after the output has started can only be reported in it.
    let call = rig.relay("apt.update", None);
    let req = agent.recv().await;
    agent.line(&req["id"], "Get:1 trixie\n").await;
    agent.fail(&req["id"], "failed", "apt went away").await;
    let r = call.await.unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, "Get:1 trixie\n[frameit] error: apt went away\n");
}

// A graceful shutdown must not wait out an open apt stream: it closes the
// agent connections, and the stream ends with an error instead of hanging.
#[tokio::test]
async fn shutdown_closes_agents_and_ends_streams() {
    let (rig, mut agent) = Rig::new().await;
    let call = rig.relay("apt.upgrade", None);
    let req = agent.recv().await;
    agent.line(&req["id"], "Reading package lists...\n").await;
    rig.works(&mut agent).await;
    frameit_server::hub::shutdown_on(async {}, rig.s.state.hub.clone()).await;
    assert_eq!(agent.closed().await, 1001);
    let r = tokio::time::timeout(WAIT, call).await.unwrap().unwrap();
    assert_eq!(
        r.body,
        "Reading package lists...\n[frameit] error: agent offline\n"
    );
}

// Without the note, output cut short at the end would look complete.
#[tokio::test]
async fn lines_skipped_at_the_end_are_reported_before_the_exit_code() {
    const SENT: usize = 1500;
    let (rig, mut agent) = Rig::new().await;
    // Straight from the hub: over HTTP, socket buffers would take up the slack.
    let call = Call::parse("apt.update", Value::Null).unwrap();
    let mut output = rig.s.state.hub.stream(rig.cred.frame_id, call).unwrap();
    let req = agent.recv().await;
    for i in 0..SENT {
        agent.line(&req["id"], &format!("{i}\n")).await;
    }
    agent.respond(&req["id"], json!({"exit_code": 0})).await;
    // Messages are handled in order, so once this answer is through, the
    // final response is too, and nothing has been read yet.
    rig.works(&mut agent).await;

    let mut delivered = 0;
    let note = loop {
        match output.next().await {
            StreamEvent::Line(l) if l == format!("{delivered}\n") => delivered += 1,
            other => break other,
        }
    };
    assert!(delivered > 0 && delivered < SENT, "{delivered} delivered");
    let skipped = SENT - delivered;
    assert_eq!(
        note,
        StreamEvent::Line(format!(
            "[frameit] {skipped} lines skipped: the reader is too slow\n"
        ))
    );
    assert_eq!(output.next().await, StreamEvent::End(Ok(0)));
}

#[tokio::test]
async fn a_client_that_hangs_up_cancels_the_stream() {
    let (rig, mut agent) = Rig::new().await;
    let mut client = rig.relay_tcp("apt.upgrade").await;
    let req = agent.recv().await;
    agent.line(&req["id"], "Reading package lists...\n").await;
    let mut buf = [0u8; 4096];
    assert!(client.read(&mut buf).await.unwrap() > 0);
    drop(client);
    let cancel = agent.recv().await;
    assert_eq!(cancel, json!({"type": "cancel", "id": req["id"]}));

    // Also when it hangs up before the first line.
    let client = rig.relay_tcp("apt.update").await;
    let req = agent.recv().await;
    drop(client);
    let cancel = agent.recv().await;
    assert_eq!(cancel, json!({"type": "cancel", "id": req["id"]}));
}

#[tokio::test]
async fn display_results_are_published() {
    let (rig, mut agent) = Rig::new().await;
    let mut events = rig.s.state.events.subscribe(rig.cred.frame_id);
    for (method, params, on) in [
        ("display.set", json!({"on": false}), false),
        ("display.status", json!({}), true),
    ] {
        let call = rig.relay(method, Some(params));
        let req = agent.recv().await;
        agent.respond(&req["id"], json!({"on": on})).await;
        call.await.unwrap();
        let e = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
        assert_eq!(e, Some(Event::Display { on }), "{method}");
    }
}

// Events aren't replayed, so this is how a kiosk that was away learns it.
#[tokio::test]
async fn the_kiosk_config_says_whether_the_display_is_on() {
    let (rig, mut agent) = Rig::new().await;
    let id = rig.cred.frame_id;
    let display_on = async || {
        let r = rig.api().get(&format!("/api/kiosk/{id}/config")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.json()["display_on"].clone()
    };
    let answer = async |agent: &mut Agent, method: &str, params: Value, on: bool| {
        let call = rig.relay(method, Some(params));
        let req = agent.recv().await;
        agent.respond(&req["id"], json!({"on": on})).await;
        assert_eq!(call.await.unwrap().status, StatusCode::OK);
    };
    assert_eq!(display_on().await, true, "unknown");
    answer(&mut agent, "display.set", json!({"on": false}), false).await;
    assert_eq!(display_on().await, false);
    answer(&mut agent, "display.set", json!({"on": true}), true).await;
    assert_eq!(display_on().await, true);
    answer(&mut agent, "display.status", json!({}), false).await;
    assert_eq!(display_on().await, false);

    // A failed command says nothing about the display.
    let call = rig.relay("display.set", Some(json!({"on": true})));
    let req = agent.recv().await;
    agent.fail(&req["id"], "failed", "no X server").await;
    assert_eq!(call.await.unwrap().status, StatusCode::BAD_GATEWAY);
    assert_eq!(display_on().await, false);

    // What the old connection said doesn't carry over to the next one.
    let mut agent = Agent::connect(rig.addr, &rig.cred).await;
    assert_eq!(display_on().await, true, "a new connection");
    answer(&mut agent, "display.set", json!({"on": false}), false).await;
    assert_eq!(display_on().await, false);
    drop(agent);
    eventually("the agent is disconnected", async || {
        !rig.s.state.hub.is_connected(id)
    })
    .await;
    assert_eq!(display_on().await, true, "disconnected");
}

// The kiosk's new X session lights the screen, and the agent's connection stays
// up through it, so nothing else would clear the old state.
#[tokio::test]
async fn a_kiosk_restart_makes_the_display_state_unknown() {
    let (rig, mut agent) = Rig::new().await;
    let id = rig.cred.frame_id;
    let display_on = async || {
        let r = rig.api().get(&format!("/api/kiosk/{id}/config")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.json()["display_on"].clone()
    };
    let answer = async |agent: &mut Agent, method: &str, params: &Value, result: Value| {
        let call = rig.relay(method, Some(params.clone()));
        let req = agent.recv().await;
        assert_eq!(req["method"], method);
        agent.respond(&req["id"], result).await;
        assert_eq!(call.await.unwrap().status, StatusCode::OK);
    };
    let off = json!({"on": false});
    let mut events = rig.s.state.events.subscribe(id);
    for (method, params, output) in [
        ("kiosk.reload", json!({}), None),
        (
            "system.service_restart",
            json!({"name": "frameit-ui"}),
            Some(""),
        ),
    ] {
        let result = |ok: bool| match output {
            Some(output) => json!({"ok": ok, "output": output}),
            None => json!({"ok": ok}),
        };
        answer(&mut agent, "display.set", &off, off.clone()).await;
        assert_eq!(display_on().await, false);
        let e = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
        assert_eq!(e, Some(Event::Display { on: false }));

        answer(&mut agent, method, &params, result(false)).await;
        assert_eq!(display_on().await, false, "{method} failed");
        answer(&mut agent, method, &params, result(true)).await;
        assert_eq!(display_on().await, true, "{method}");
    }

    // Restarting the agent itself leaves the kiosk and its screen alone. The
    // first event since the last round is this one: a restart publishes none.
    answer(&mut agent, "display.set", &off, off.clone()).await;
    let e = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
    assert_eq!(e, Some(Event::Display { on: false }));
    let params = json!({"name": "frameit-agent"});
    let result = json!({"ok": true, "output": ""});
    answer(&mut agent, "system.service_restart", &params, result).await;
    assert_eq!(display_on().await, false, "frameit-agent");
}

// ── Releases ────────────────────────────────────────────────────────────────

fn write_builds(dir: &std::path::Path, archs: &[&str]) {
    let mut sums = String::new();
    for arch in archs {
        let name = format!("frameit-agent-linux-{arch}");
        let body = format!("binary for {arch}");
        std::fs::write(dir.join(&name), &body).unwrap();
        sums += &format!("{}  {name}\n", credential_hash(&body));
    }
    std::fs::write(dir.join("SHA256SUMS"), sums).unwrap();
    std::fs::write(dir.join("VERSION"), "9.9.9+abc1234\n").unwrap();
}

#[tokio::test]
async fn the_manifest_and_the_downloads_need_no_credential() {
    let s = TestServer::new().await;
    let r = s.get("/api/agents/releases/manifest").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["files"], json!({}), "no binaries");
    let r = s.get("/api/agents/releases/linux/amd64").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let bins = tempfile::tempdir().unwrap();
    write_builds(bins.path(), &["amd64", "arm"]);
    let dir = bins.path().to_str().unwrap();
    let s = TestServer::with_env(&[("AGENT_BIN_DIR", dir)]).await;
    let m = s.get("/api/agents/releases/manifest").await.json();
    assert_eq!(m["version"], "9.9.9+abc1234");
    assert_eq!(m["files"].as_object().unwrap().len(), 2);
    let file = &m["files"]["linux/arm"];
    let r = s.get(file["url"].as_str().unwrap()).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(r.body, "binary for arm");
    assert_eq!(file["size"], r.body.len());
    assert_eq!(file["sha256"], credential_hash(&r.body));
    for arch in ["arm64", "mips", "VERSION", "..%2fVERSION"] {
        let r = s.get(&format!("/api/agents/releases/linux/{arch}")).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{arch}");
    }
}

#[tokio::test]
async fn the_frame_shows_its_agent_until_it_is_deleted() {
    let (rig, mut agent) = Rig::new().await;
    let url = format!("/api/frames/{}", rig.cred.frame_id);
    let hello = fixture("agent-hello");
    let shown = rig.api().get(&url).await.json()["agent"].take();
    assert_eq!(shown["connected"], true);
    for field in ["version", "arch", "hostname", "os"] {
        assert_eq!(shown[field], hello[field], "{field}");
    }
    assert!(shown["last_seen"].as_str().unwrap().ends_with('Z'));
    assert_eq!(rig.api().get("/api/frames").await.json()[0]["agent"], shown);

    let r = rig.api().delete(&url).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(agent.closed().await, 4401);
    let again = Agent::dial(rig.addr, Some(&rig.cred.bearer())).await;
    assert_eq!(again.err(), Some(StatusCode::UNAUTHORIZED));
}

#[tokio::test]
async fn an_update_without_params_offers_the_bundled_build() {
    let bins = tempfile::tempdir().unwrap();
    // The fake agent's hello says `arm`.
    write_builds(bins.path(), &["arm"]);
    let dir = bins.path().to_str().unwrap();
    let env = [("AGENT_BIN_DIR", dir)];
    let (rig, mut agent) = Rig::with(HubOptions::default(), &env).await;
    let m = rig.s.state.releases.manifest();
    let file = &m.files["linux/arm"];
    for body in [None, Some(json!({}))] {
        let call = rig.relay("agent.update", body);
        let req = agent.recv().await;
        assert_eq!(req["method"], "agent.update");
        assert_eq!(
            req["params"],
            json!({"version": m.version, "url": file.url, "sha256": file.sha256, "size": file.size})
        );
        agent
            .respond(&req["id"], json!({"message": "updated"}))
            .await;
        assert_eq!(call.await.unwrap().status, StatusCode::OK);
    }

    let bins = tempfile::tempdir().unwrap();
    write_builds(bins.path(), &["amd64"]);
    let env = [("AGENT_BIN_DIR", bins.path().to_str().unwrap())];
    let (rig, _agent) = Rig::with(HubOptions::default(), &env).await;
    let r = rig.relay("agent.update", None).await.unwrap();
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        r.json(),
        json!({"detail": "this server has no agent build for linux/arm", "code": "failed"})
    );
}
