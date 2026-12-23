//! The connection to the server: connect, hello/welcome, heartbeat, request
//! dispatch, streaming and cancel, and reconnect with jittered backoff.
//!
//! One WebSocket, dialled out; the agent never listens. Requests run as
//! tasks so a slow method never blocks the heartbeat or a `cancel`, and every
//! frame back to the server goes through one channel, so stream frames and
//! the final response for an id arrive in order.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use frameit_proto::{
    AgentMessage, CLOSE_CREDENTIAL_REJECTED, Call, ErrorBody, ErrorCode, Heartbeat, Hello, Method,
    PROTOCOL, Request, Response, ServerMessage, StreamFrame, Welcome,
};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode, header::AUTHORIZATION};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};
use url::Url;
use uuid::Uuid;

use crate::config::{self, Paths, State};
use crate::methods::{self, After, Ctx, Slot, apt, system};

pub type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Server frames are small JSON; anything near this is not Contract 1.
const MAX_MESSAGE: usize = 1024 * 1024;
/// Requests running at once; more are answered `busy`.
const MAX_IN_FLIGHT: usize = 8;

/// Timings, all overridable for tests.
#[derive(Debug, Clone)]
pub struct Options {
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Connected this long, the next reconnect starts at `backoff_min` again.
    pub backoff_reset_after: Duration,
    /// The wait after a rejected credential.
    pub rejected_retry: Duration,
    /// Heartbeat interval until a `welcome` sets one.
    pub default_heartbeat: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            backoff_reset_after: Duration::from_secs(60),
            rejected_retry: Duration::from_secs(5 * 60),
            default_heartbeat: Duration::from_secs(30),
        }
    }
}

#[derive(Debug)]
pub enum ConnectError {
    /// 401 before the upgrade.
    Rejected,
    Other(String),
}

/// Opens the WebSocket to `<server>/api/agents/ws` with the agent's bearer.
pub async fn connect(
    server: &Url,
    state: &State,
    tls: Arc<rustls::ClientConfig>,
) -> Result<Ws, ConnectError> {
    let mut url = config::server_endpoint(server, "/api/agents/ws");
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| ConnectError::Other("cannot build the WebSocket URL".into()))?;
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|e| ConnectError::Other(e.to_string()))?;
    let bearer = format!(
        "Bearer {}",
        frameit_proto::agent_bearer(&state.agent_id, &state.secret)
    );
    let mut auth = HeaderValue::from_str(&bearer)
        .map_err(|_| ConnectError::Other("the stored secret is not a valid header".into()))?;
    auth.set_sensitive(true);
    req.headers_mut().insert(AUTHORIZATION, auth);
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let attempt = tokio_tungstenite::connect_async_tls_with_config(
        req,
        Some(ws_config),
        true,
        Some(Connector::Rustls(tls)),
    );
    match tokio::time::timeout(CONNECT_TIMEOUT, attempt).await {
        Err(_) => Err(ConnectError::Other("connect timed out".into())),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tungstenite::Error::Http(resp))) if resp.status() == StatusCode::UNAUTHORIZED => {
            Err(ConnectError::Rejected)
        }
        Ok(Err(tungstenite::Error::Http(resp))) => Err(ConnectError::Other(format!(
            "server answered HTTP {}",
            resp.status().as_u16()
        ))),
        Ok(Err(e)) => Err(ConnectError::Other(e.to_string())),
    }
}

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 401 or close 4401.
    Rejected,
    Lost,
    /// `agent.update` replaced the binary: exit so systemd starts it.
    Updated,
}

/// Something a request task hands back to the connection.
enum Out {
    Frame(AgentMessage),
    Done(Response, After, Option<Slot>),
}

pub struct Agent {
    ctx: Arc<Ctx>,
    paths: Paths,
    tls: Arc<rustls::ClientConfig>,
    opts: Options,
    /// Set once an update has replaced the binary, even if the connection
    /// died before the response went out: the process must still exit.
    updated: Arc<AtomicBool>,
    /// Woken when the connection an update came in on was gone by the time it
    /// finished, so nothing else is left to act on it.
    updated_notify: Arc<Notify>,
}

impl Agent {
    pub fn new(ctx: Arc<Ctx>, paths: Paths, tls: Arc<rustls::ClientConfig>, opts: Options) -> Self {
        Self {
            ctx,
            paths,
            tls,
            opts,
            updated: Arc::new(AtomicBool::new(false)),
            updated_notify: Arc::new(Notify::new()),
        }
    }

    /// Runs until an update asks for a restart (`Ok`), or the state file
    /// stops making sense (`Err`). A rejected credential is retried every
    /// [`Options::rejected_retry`], and the state file is never deleted: the
    /// fix is to re-enroll, which rewrites it, and the next attempt reads it.
    ///
    /// Returning ends the process, and systemd's default `KillMode` then stops
    /// a running apt too. So a state file that names another server is acted on
    /// only once apt has exited; until then the agent stays disconnected.
    pub async fn run(&self) -> Result<(), String> {
        let mut state = State::load(&self.paths.state_file())?;
        let server = state.server()?;
        if server != self.ctx.server {
            return Err(
                "the state file names another server than this agent was started with".into(),
            );
        }
        config::ensure_private_dir(&self.paths.state_dir)
            .map_err(|e| format!("{}: {e}", self.paths.state_dir.display()))?;
        let mut backoff = self.opts.backoff_min;
        loop {
            if self.updated.load(Ordering::Acquire) {
                return Ok(());
            }
            // Pick up a re-enroll (new id and secret) without a restart.
            match State::load(&self.paths.state_file()) {
                Ok(s) if s.server_url == state.server_url => state = s,
                Ok(_) => {
                    // No session is open, so no new apt can start meanwhile.
                    if self.ctx.apt_running() {
                        tracing::info!(
                            "state.json now names another server; restarting once apt has finished"
                        );
                        self.ctx.apt_finished().await;
                    }
                    return Err(
                        "state.json now names another server; restarting to pick it up".into(),
                    );
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot re-read the state file; using the copy in memory")
                }
            }
            let mut connected_for = Duration::ZERO;
            let outcome = match connect(&server, &state, Arc::clone(&self.tls)).await {
                Ok(ws) => {
                    tracing::info!(server = %server, "connected");
                    let since = Instant::now();
                    let o = self.session(&state, ws).await;
                    connected_for = since.elapsed();
                    o
                }
                Err(ConnectError::Rejected) => Outcome::Rejected,
                Err(ConnectError::Other(e)) => {
                    tracing::warn!(error = %e, "cannot connect to the server");
                    Outcome::Lost
                }
            };
            // The response of a finished update may have been queued when the
            // connection died. Don't sit out the backoff first.
            if self.updated.load(Ordering::Acquire) {
                return Ok(());
            }
            let wait = match outcome {
                Outcome::Updated => return Ok(()),
                Outcome::Rejected => {
                    tracing::error!("credential rejected, re-enroll this frame");
                    backoff = self.opts.backoff_min;
                    self.opts.rejected_retry
                }
                Outcome::Lost => {
                    if connected_for >= self.opts.backoff_reset_after {
                        backoff = self.opts.backoff_min;
                    }
                    let wait = jitter(backoff);
                    backoff = (backoff * 2).min(self.opts.backoff_max);
                    tracing::info!(retry_in_ms = wait.as_millis() as u64, "disconnected");
                    wait
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.updated_notify.notified() => {}
            }
        }
    }

    /// One connected session, from hello to disconnect.
    pub async fn session(&self, state: &State, mut ws: Ws) -> Outcome {
        let hello = AgentMessage::Hello(Hello {
            protocol: PROTOCOL,
            agent_id: state.agent_id,
            version: crate::version::version(),
            arch: crate::version::arch(),
            hostname: system::hostname(),
            os: system::os_name(&self.ctx.host),
        });
        if send(&mut ws, &hello).await.is_err() {
            return Outcome::Lost;
        }
        let (out_tx, mut out_rx) = mpsc::channel::<Out>(256);
        let mut cancels: HashMap<Uuid, Arc<AtomicBool>> = HashMap::new();
        let limit = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
        let mut every = self.opts.default_heartbeat;
        let mut heartbeat = ticker(every);
        let mut last_rx = Instant::now();

        loop {
            tokio::select! {
                incoming = ws.next() => {
                    let msg = match incoming {
                        Some(Ok(m)) => m,
                        Some(Err(e)) => {
                            tracing::warn!(error = %e, "connection error");
                            return Outcome::Lost;
                        }
                        None => return Outcome::Lost,
                    };
                    last_rx = Instant::now();
                    match msg {
                        Message::Text(text) => match serde_json::from_str::<ServerMessage>(&text) {
                            Ok(ServerMessage::Welcome(w)) => {
                                if let Some(hb) = self.welcome(&w) {
                                    every = hb;
                                    heartbeat = ticker(every);
                                }
                            }
                            Ok(ServerMessage::Request(r)) => {
                                if let Some(resp) = self.request(r, &out_tx, &mut cancels, &limit)
                                    && send(&mut ws, &AgentMessage::Response(resp)).await.is_err()
                                {
                                    return Outcome::Lost;
                                }
                            }
                            Ok(ServerMessage::Cancel(c)) => {
                                if let Some(flag) = cancels.get(&c.id) {
                                    tracing::info!(id = %c.id, "stream cancelled; the command runs to completion");
                                    flag.store(true, Ordering::Release);
                                }
                            }
                            Ok(ServerMessage::Unknown) => tracing::debug!("ignoring a message of unknown type"),
                            // The text may hold a passphrase: log where it
                            // broke, never what it said.
                            Err(e) => tracing::warn!(line = e.line(), column = e.column(), kind = ?e.classify(), "ignoring an unreadable message"),
                        },
                        Message::Close(frame) => {
                            let code = frame.as_ref().map(|f| u16::from(f.code));
                            if code == Some(CLOSE_CREDENTIAL_REJECTED) {
                                return Outcome::Rejected;
                            }
                            tracing::info!(code = ?code, "server closed the connection");
                            return Outcome::Lost;
                        }
                        // tungstenite queues the pong; flush it now rather
                        // than with the next frame.
                        Message::Ping(_) if ws.flush().await.is_err() => return Outcome::Lost,
                        _ => {}
                    }
                }
                Some(out) = out_rx.recv() => match out {
                    Out::Frame(m) => {
                        if send(&mut ws, &m).await.is_err() {
                            return Outcome::Lost;
                        }
                    }
                    Out::Done(resp, after, apt) => {
                        cancels.remove(&resp.id);
                        let sent = send(&mut ws, &AgentMessage::Response(resp)).await;
                        match after {
                            After::Nothing => {}
                            After::Reboot => {
                                let ctx = Arc::clone(&self.ctx);
                                tokio::spawn(async move {
                                    tokio::time::sleep(ctx.reboot_delay).await;
                                    methods::reboot(&ctx).await;
                                });
                            }
                            After::RestartAgent => {
                                if let Some(slot) = apt {
                                    let ctx = Arc::clone(&self.ctx);
                                    tokio::spawn(async move { methods::restart_self(&ctx, slot).await });
                                }
                            }
                            After::Exit => {
                                let _ = ws.close(None).await;
                                return Outcome::Updated;
                            }
                        }
                        if sent.is_err() {
                            return Outcome::Lost;
                        }
                    }
                },
                // An update that came in on an earlier connection.
                () = self.updated_notify.notified() => {
                    let _ = ws.close(None).await;
                    return Outcome::Updated;
                }
                _ = heartbeat.tick() => {
                    if last_rx.elapsed() > every * 3 {
                        tracing::warn!("nothing from the server for 3 heartbeats; reconnecting");
                        return Outcome::Lost;
                    }
                    let hb = AgentMessage::Heartbeat(Heartbeat { uptime_seconds: system::uptime_seconds(&self.ctx.host) });
                    if send(&mut ws, &hb).await.is_err() || ws.send(Message::Ping(Default::default())).await.is_err() {
                        return Outcome::Lost;
                    }
                }
            }
        }
    }

    /// Writes `kiosk-url` and restarts the kiosk if it changed. Returns the
    /// new heartbeat interval, or `None` for a welcome that fails validation.
    fn welcome(&self, w: &Welcome) -> Option<Duration> {
        if let Err(e) = w.validate() {
            tracing::warn!(error = %e, "ignoring an invalid welcome");
            return None;
        }
        // The kiosk URL carries the frame token: never logged.
        match config::update_kiosk_url(&self.paths.kiosk_url_file(), &w.kiosk_url) {
            Ok(true) => {
                tracing::info!(frame_id = w.frame_id, "kiosk URL changed");
                let ctx = Arc::clone(&self.ctx);
                tokio::spawn(async move { system::restart_kiosk(&ctx).await });
            }
            Ok(false) => {}
            Err(e) => {
                tracing::error!(error = %e, path = %self.paths.kiosk_url_file().display(), "cannot write the kiosk URL")
            }
        }
        Some(Duration::from_secs(w.heartbeat_seconds))
    }

    /// Starts a request. Returns a response to send right away (bad params,
    /// unknown method, busy), or `None` when a task will answer.
    fn request(
        &self,
        r: Request,
        out: &mpsc::Sender<Out>,
        cancels: &mut HashMap<Uuid, Arc<AtomicBool>>,
        limit: &Arc<Semaphore>,
    ) -> Option<Response> {
        let id = r.id;
        let call = match Call::parse(&r.method, r.params) {
            Ok(c) => c,
            Err(e) => {
                tracing::info!(id = %id, method = %r.method.chars().take(64).collect::<String>(), code = ?e.code(), "request refused");
                return Some(Response::failure(id, e.code(), e.message()));
            }
        };
        let method = call.method();
        let Ok(permit) = Arc::clone(limit).try_acquire_owned() else {
            return Some(Response::failure(
                id,
                ErrorCode::Busy,
                "too many requests in flight",
            ));
        };
        tracing::info!(id = %id, method = %method, "request");
        let ctx = Arc::clone(&self.ctx);
        let out = out.clone();

        if method.is_apt() {
            // Claimed here, not in the task, so `busy` follows arrival order.
            let Some(slot) = ctx.try_apt() else {
                return Some(Response::failure(
                    id,
                    ErrorCode::Busy,
                    methods::APT_SLOT_HELD,
                ));
            };
            let op = if method == Method::AptUpdate {
                apt::Op::Update
            } else {
                apt::Op::Upgrade
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            cancels.insert(id, Arc::clone(&cancelled));
            tokio::spawn(async move {
                let _permit = permit;
                let (lines_tx, mut lines_rx) = mpsc::channel::<String>(256);
                let frames = out.clone();
                // After a cancel (or a lost connection) the output is still
                // read, so apt never blocks on a full pipe; it's just not sent.
                let forward = tokio::spawn(async move {
                    while let Some(data) = lines_rx.recv().await {
                        if cancelled.load(Ordering::Acquire) {
                            continue;
                        }
                        let frame = AgentMessage::Stream(StreamFrame { id, data });
                        if frames.send(Out::Frame(frame)).await.is_err() {
                            cancelled.store(true, Ordering::Release);
                        }
                    }
                });
                let done = methods::run_apt(&ctx, slot, op, Some(lines_tx)).await;
                let _ = forward.await;
                let _ = out
                    .send(Out::Done(response(id, done.result), done.after, done.apt))
                    .await;
            });
            return None;
        }

        let updated = Arc::clone(&self.updated);
        let notify = Arc::clone(&self.updated_notify);
        tokio::spawn(async move {
            let _permit = permit;
            let done = methods::call(&ctx, call, None).await;
            let exit = done.after == After::Exit;
            if exit {
                updated.store(true, Ordering::Release);
            }
            let sent = out
                .send(Out::Done(response(id, done.result), done.after, done.apt))
                .await;
            // Only then: a live connection sends the response before it exits.
            if exit && sent.is_err() {
                notify.notify_one();
            }
        });
        None
    }
}

fn response(id: Uuid, result: Result<serde_json::Value, ErrorBody>) -> Response {
    match result {
        Ok(v) => Response {
            id,
            ok: true,
            result: Some(v),
            error: None,
        },
        Err(e) => Response {
            id,
            ok: false,
            result: None,
            error: Some(e),
        },
    }
}

async fn send(ws: &mut Ws, msg: &AgentMessage) -> Result<(), tungstenite::Error> {
    let text =
        serde_json::to_string(msg).map_err(|e| tungstenite::Error::Io(std::io::Error::other(e)))?;
    ws.send(Message::text(text)).await
}

fn ticker(every: Duration) -> tokio::time::Interval {
    let mut t = tokio::time::interval_at(Instant::now() + every, every);
    t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    t
}

/// Somewhere in `[d/2, d]`, so a fleet of frames that lost the server at the
/// same moment doesn't come back in lockstep.
pub fn jitter(d: Duration) -> Duration {
    let ms = d.as_millis().min(u128::from(u64::MAX)) as u64;
    if ms < 2 {
        return d;
    }
    Duration::from_millis(rand::random_range(ms / 2..=ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_stays_in_range() {
        for _ in 0..1000 {
            let j = jitter(Duration::from_secs(8));
            assert!(j >= Duration::from_secs(4) && j <= Duration::from_secs(8));
        }
        assert_eq!(jitter(Duration::ZERO), Duration::ZERO);
    }

    #[tokio::test]
    async fn an_update_queued_on_a_dying_connection_skips_the_backoff() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (mut c, _log, dir) = methods::testing::ctx(|_| crate::exec::FakeReply::default());
        Arc::get_mut(&mut c).unwrap().server = config::parse_server_url(&url).unwrap();
        let paths = Paths::new(dir.path().join("etc"), dir.path().join("state"));
        config::ensure_private_dir(&paths.state_dir).unwrap();
        State {
            agent_id: Uuid::new_v4(),
            frame_id: 7,
            secret: "A".repeat(43),
            server_url: url,
        }
        .save(&paths.state_file())
        .unwrap();
        let opts = Options {
            backoff_min: Duration::from_secs(60),
            ..Options::default()
        };
        let agent = Agent::new(c, paths, crate::tls::client_config(None).unwrap(), opts);
        let updated = Arc::clone(&agent.updated);
        let run = tokio::spawn(async move { agent.run().await });
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("the agent connects")
            .unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.next().await.unwrap().unwrap(); // hello: the session is open
        // As if the response had been queued: the flag is set, nobody is notified.
        updated.store(true, Ordering::Release);
        drop(ws);
        let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
        assert_eq!(ended.expect("exits without the backoff").unwrap(), Ok(()));
    }
}
