//! Shared test harness: a server on a temp data dir, driven through the real
//! router with `oneshot`, plus a cookie-carrying client like a browser.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use frameit_server::{AppState, assets::Memory, config::Config, hub::HubOptions, router};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub const ADMIN: &str = "admin";
pub const PASSWORD: &str = "testpass";

pub fn assets() -> Memory {
    Memory::default()
        .with("admin/index.html", "<!doctype html><title>admin</title>")
        .with("admin/assets/app-1a2b.js", "console.log('admin')")
        .with("kiosk/index.html", "<!doctype html><title>kiosk</title>")
        .with("kiosk/assets/kiosk-3c4d.css", "body{}")
}

/// A multipart body; a part with a file name is a file.
pub fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, filename, data) in parts {
        b.extend_from_slice(b"--XX\r\nContent-Disposition: form-data; name=\"");
        b.extend_from_slice(name.as_bytes());
        b.push(b'"');
        if let Some(f) = filename {
            b.extend_from_slice(format!("; filename=\"{f}\"").as_bytes());
        }
        b.extend_from_slice(b"\r\n\r\n");
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(b"--XX--\r\n");
    b
}

/// What both waiting for something to happen and a stuck test are bounded by.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// An open `/api/kiosk/{id}/events` response.
pub struct Events(Body);

impl Events {
    /// The next thing on the wire, as text. `None` when the server ended it.
    pub async fn chunk(&mut self) -> Option<String> {
        let frame = tokio::time::timeout(WAIT, self.0.frame())
            .await
            .expect("something on the event stream")?;
        let data = frame.unwrap().into_data().unwrap();
        Some(String::from_utf8(data.to_vec()).unwrap())
    }

    /// The next event's data.
    pub async fn event(&mut self) -> Value {
        let chunk = self.chunk().await.expect("the stream has ended");
        let data = chunk
            .strip_prefix("data: ")
            .and_then(|c| c.strip_suffix("\n\n"))
            .unwrap_or_else(|| panic!("not one event: {chunk:?}"));
        serde_json::from_str(data).unwrap()
    }
}

pub struct TestServer {
    pub state: AppState,
    pub app: Router,
    pub dir: tempfile::TempDir,
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", self.body))
    }

    pub fn detail(&self) -> String {
        self.json()["detail"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

impl TestServer {
    pub async fn new() -> Self {
        Self::with_env(&[]).await
    }

    pub async fn with_env(vars: &[(&str, &str)]) -> Self {
        Self::with_hub(vars, HubOptions::default()).await
    }

    pub async fn with_hub(vars: &[(&str, &str)], hub: HubOptions) -> Self {
        Self::in_dir(tempfile::tempdir().unwrap(), vars, hub).await
    }

    /// On whatever is in `dir` already.
    pub async fn in_dir(dir: tempfile::TempDir, vars: &[(&str, &str)], hub: HubOptions) -> Self {
        let mut env = vec![
            (
                "DATA_DIR".to_owned(),
                dir.path().join("config").display().to_string(),
            ),
            (
                "IMAGES_DIR".to_owned(),
                dir.path().join("images").display().to_string(),
            ),
            (
                "VIDEOS_DIR".to_owned(),
                dir.path().join("videos").display().to_string(),
            ),
            (
                "AGENT_BIN_DIR".to_owned(),
                dir.path().join("agent-bin").display().to_string(),
            ),
            ("FRAMEIT_DISABLE_WORKERS".to_owned(), "1".to_owned()),
        ];
        env.extend(vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        let config = Config::load_from(|k| {
            env.iter()
                .rev()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
        })
        .unwrap();
        let state = AppState::with_hub_options(config, Arc::new(assets()), hub)
            .await
            .unwrap();
        let app = router(state.clone());
        Self { state, app, dir }
    }

    /// Serves the same app on a real socket, for WebSockets and for clients
    /// that hang up.
    pub async fn listen(&self) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = self
            .app
            .clone()
            .into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    pub async fn send(&self, req: Request<Body>) -> Resp {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    pub async fn get(&self, uri: &str) -> Resp {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    /// Runs a statement without parameters.
    pub async fn sql(&self, sql: &'static str) {
        sqlx::query(sql)
            .execute(&self.state.db.write)
            .await
            .unwrap();
    }

    pub async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.state.db.read)
            .await
            .unwrap()
    }

    pub async fn add_frame(&self, name: &str) -> i64 {
        sqlx::query_scalar("INSERT INTO frame (name) VALUES (?) RETURNING id")
            .bind(name)
            .fetch_one(&self.state.db.write)
            .await
            .unwrap()
    }

    /// `/api/kiosk/{id}/{what}` with the frame's token, as its screen asks.
    pub async fn kiosk(&self, id: i64, what: &str) -> Resp {
        let token = self.state.keys.frame_token(id);
        self.get(&format!("/api/kiosk/{id}/{what}?t={token}")).await
    }

    pub async fn events(&self, id: i64) -> Events {
        let token = self.state.keys.frame_token(id);
        let req = Request::get(format!("/api/kiosk/{id}/events?t={token}"));
        let resp = self
            .app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream");
        assert_eq!(resp.headers()["x-accel-buffering"], "no");
        Events(resp.into_body())
    }

    /// A browser-like client with no cookie yet.
    pub fn client(&self) -> Client<'_> {
        Client {
            server: self,
            cookie: None,
            csrf: None,
            bearer: None,
            forwarded_for: None,
        }
    }

    /// Runs setup with [`ADMIN`]/[`PASSWORD`] and returns the signed-in client.
    pub async fn admin(&self) -> Client<'_> {
        let mut c = self.client();
        let r = c
            .post_json(
                "/api/auth/setup",
                &serde_json::json!({ "username": ADMIN, "password": PASSWORD, "confirm": PASSWORD }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        c
    }

    /// A second browser signing in as the admin.
    pub async fn login(&self, password: &str) -> (Client<'_>, Resp) {
        let mut c = self.client();
        let r = c
            .post_json(
                "/api/auth/login",
                &serde_json::json!({ "username": ADMIN, "password": password }),
            )
            .await;
        (c, r)
    }
}

pub struct Client<'a> {
    pub server: &'a TestServer,
    /// The `frameit_session=...` pair, as a browser would send it back.
    pub cookie: Option<String>,
    /// Sent as `X-CSRF-Token` on non-GET requests, like the admin UI does.
    pub csrf: Option<String>,
    pub bearer: Option<String>,
    pub forwarded_for: Option<String>,
}

impl Client<'_> {
    pub async fn request(&mut self, method: Method, uri: &str, body: Option<&Value>) -> Resp {
        let mut b = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::HOST, "frames.example");
        if let Some(c) = &self.cookie {
            b = b.header(header::COOKIE, c);
        }
        if let Some(t) = &self.bearer {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if method != Method::GET
            && let Some(t) = &self.csrf
        {
            b = b.header("x-csrf-token", t);
        }
        if let Some(ip) = &self.forwarded_for {
            b = b.header("x-forwarded-for", ip);
        }
        let req = match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        let resp = self.server.send(req).await;
        self.absorb(&resp);
        resp
    }

    /// Keeps a `Set-Cookie` and a returned `csrf`, as the browser and the UI's
    /// API client do.
    fn absorb(&mut self, resp: &Resp) {
        if let Some(sc) = resp.headers.get(header::SET_COOKIE) {
            let pair = sc.to_str().unwrap().split(';').next().unwrap().to_owned();
            if pair.ends_with('=') {
                self.cookie = None;
                self.csrf = None;
            } else {
                self.cookie = Some(pair);
            }
        }
        if resp
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
            && let Ok(v) = serde_json::from_str::<Value>(&resp.body)
            && let Some(csrf) = v.get("csrf").and_then(Value::as_str)
        {
            self.csrf = Some(csrf.to_owned());
        }
    }

    pub async fn get(&mut self, uri: &str) -> Resp {
        self.request(Method::GET, uri, None).await
    }

    pub async fn post_json(&mut self, uri: &str, body: &Value) -> Resp {
        self.request(Method::POST, uri, Some(body)).await
    }

    pub async fn post(&mut self, uri: &str) -> Resp {
        self.request(Method::POST, uri, None).await
    }

    pub async fn patch_json(&mut self, uri: &str, body: &Value) -> Resp {
        self.request(Method::PATCH, uri, Some(body)).await
    }

    pub async fn delete(&mut self, uri: &str) -> Resp {
        self.request(Method::DELETE, uri, None).await
    }
}
