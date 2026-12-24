//! The live agent connections, and the calls relayed over them (Contract 1).
//!
//! Each connection is one task that owns its socket and its table of
//! unanswered requests, so there is no lock around either. Everybody else
//! talks to it through a channel: [`AgentHub::call`] and [`AgentHub::stream`]
//! queue a request and wait, and dropping either one queues a cancel. When
//! the task ends, for whatever reason, its table goes with it and every waiting
//! caller gets [`HubError::Offline`] at once.
//!
//! Threats, and what covers them:
//! - Somebody without the credential: refused with a 401 before the upgrade
//!   (`agents::ws`), so this module only ever sees authenticated agents.
//! - A credential replaced or deleted while its connection is open:
//!   [`AgentHub::disconnect`] closes it. A connection that was still in its
//!   handshake at that moment is caught by [`store_hello`], which runs after
//!   the connection is registered and writes only if the credential is still
//!   the stored one; every later last-seen write checks the same.
//! - A broken or hostile agent: 64 KiB per message, a message-rate cap, a
//!   deadline for `hello`, a deadline for every write, bounded buffering of
//!   streamed output, and its strings are cleaned before they are stored. It can
//!   only answer requests that were sent on its own connection.
//!
//! Not covered: two agents that hold the same credential (a cloned SD card)
//! take the connection from each other forever. The log shows it, and
//! re-enrolling one of them fixes it.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use frameit_proto::{
    AgentMessage, AptResult, Arch, CLOSE_CREDENTIAL_REJECTED, CLOSE_REPLACED, Call, Cancel,
    DisplayResult, ErrorBody, ErrorCode, Hello, Method, PROTOCOL, Request, ServerMessage,
    ServiceName, Welcome, is_printable,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, timeout, timeout_at};
use uuid::Uuid;

use crate::db::Db;
use crate::events::{Event, EventBus};
use crate::time::now;

/// The largest message an agent may send. Streamed lines are at most 16 KiB
/// and results are small; the WebSocket layer refuses anything bigger while
/// reading it, before it is buffered whole.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// How long one write to an agent may take before the connection is given up.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a closed connection may take to say goodbye.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Streamed lines waiting for a slow reader. Past this, lines are skipped and
/// counted: waiting instead would hold up the agent's heartbeats and every
/// other call on the connection.
const LINE_BUFFER: usize = 1024;

// Close codes from RFC 6455.
const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_PROTOCOL_ERROR: u16 = 1002;
const CLOSE_POLICY: u16 = 1008;
const CLOSE_INTERNAL: u16 = 1011;

/// Timings and limits. The defaults are Contract 1; tests shorten them.
#[derive(Debug, Clone)]
pub struct HubOptions {
    /// Sent in `welcome`. Three of these without a heartbeat and the
    /// agent counts as gone.
    pub heartbeat: Duration,
    /// How long after the upgrade `hello` may take.
    pub hello_timeout: Duration,
    /// `agent_last_seen` is written at most this often per agent.
    pub last_seen_every: Duration,
    /// How long to wait for a method's response.
    pub method_timeout: fn(Method) -> Duration,
    /// Messages an agent may send in one burst, and per second after that.
    /// Far above what a verbose apt upgrade prints.
    pub message_burst: u32,
    pub messages_per_second: u32,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(30),
            hello_timeout: Duration::from_secs(10),
            last_seen_every: Duration::from_secs(10),
            method_timeout: Method::server_timeout,
            message_burst: 4000,
            messages_per_second: 500,
        }
    }
}

/// Why a call has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubError {
    /// Not connected, or the connection was lost before the answer came.
    Offline,
    /// The agent answered with an error.
    Agent { code: ErrorCode, message: String },
    /// No answer in time. The agent may still be working on it.
    Timeout,
}

impl fmt::Display for HubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HubError::Offline => f.write_str("agent offline"),
            HubError::Agent { message, .. } => f.write_str(message),
            HubError::Timeout => f.write_str("the agent did not answer in time"),
        }
    }
}

impl std::error::Error for HubError {}

impl From<ErrorBody> for HubError {
    fn from(e: ErrorBody) -> Self {
        HubError::Agent {
            code: e.code,
            message: clean(&e.message, 1000),
        }
    }
}

/// An agent that has proven its credential.
#[derive(Debug, Clone)]
pub struct Peer {
    pub frame_id: i64,
    pub agent_id: Uuid,
    /// The stored hash its secret matched.
    pub secret_hash: String,
    pub ip: String,
    /// For `welcome`. Holds the frame token: never logged.
    pub kiosk_url: String,
}

/// Cheap to clone; every clone is the same hub.
#[derive(Clone)]
pub struct AgentHub(Arc<Inner>);

struct Inner {
    opts: HubOptions,
    events: EventBus,
    next_id: AtomicU64,
    /// One connection per frame, and so per agent.
    conns: Mutex<HashMap<i64, Conn>>,
}

struct Conn {
    /// Tells this connection from the one that replaces it.
    id: u64,
    arch: Arch,
    commands: mpsc::UnboundedSender<Command>,
    /// What the agent last said about its display. Kept here so that it is
    /// forgotten with the connection: nobody knows what happens to the display
    /// while the agent is away. A restart of the kiosk clears it too.
    display_on: Option<bool>,
}

/// What a connection's task can be asked to do. The channel is unbounded
/// because a cancel is sent from `drop`, which can't wait; what goes into it is
/// limited by the admin requests in progress.
enum Command {
    Call { request: Request, reply: Reply },
    Cancel(Uuid),
    Close(u16, &'static str),
}

/// The task's end of one unanswered request.
struct Reply {
    /// Only for streaming methods.
    lines: Option<LineSink>,
    done: oneshot::Sender<Finished>,
}

struct Finished {
    result: Result<Value, ErrorBody>,
    /// Lines skipped since the last one that was delivered.
    skipped: u64,
}

struct LineSink {
    tx: mpsc::Sender<String>,
    skipped: u64,
}

fn skipped_note(n: u64) -> String {
    format!("[frameit] {n} lines skipped: the reader is too slow\n")
}

impl LineSink {
    fn push(&mut self, line: String) {
        if self.skipped > 0 {
            if self.tx.try_send(skipped_note(self.skipped)).is_err() {
                self.skipped += 1;
                return;
            }
            self.skipped = 0;
        }
        if self.tx.try_send(line).is_err() {
            self.skipped += 1;
        }
    }
}

impl AgentHub {
    pub fn new(opts: HubOptions, events: EventBus) -> Self {
        Self(Arc::new(Inner {
            opts,
            events,
            next_id: AtomicU64::new(0),
            conns: Mutex::default(),
        }))
    }

    pub fn is_connected(&self, frame_id: i64) -> bool {
        self.conns().contains_key(&frame_id)
    }

    /// The connected agent's architecture, from its `hello`.
    pub fn arch(&self, frame_id: i64) -> Option<Arch> {
        self.conns().get(&frame_id).map(|c| c.arch)
    }

    /// Whether the frame's display is on, from the last `display.*` result on
    /// the current connection. `None` when no agent is connected, or it hasn't
    /// said since it connected or last restarted the kiosk.
    pub fn display_on(&self, frame_id: i64) -> Option<bool> {
        self.conns().get(&frame_id)?.display_on
    }

    /// Closes the frame's connection because its credential is no longer
    /// valid. Call it after the change to the frame row is committed.
    pub fn disconnect(&self, frame_id: i64) {
        if let Some(c) = self.conns().remove(&frame_id) {
            let _ = c.commands.send(Command::Close(
                CLOSE_CREDENTIAL_REJECTED,
                "credential no longer valid",
            ));
        }
    }

    /// Closes every connection. Streamed responses end with them, so a
    /// graceful shutdown doesn't wait out somebody's apt upgrade.
    pub fn shutdown(&self) {
        for (_, c) in self.conns().drain() {
            let _ = c
                .commands
                .send(Command::Close(CLOSE_GOING_AWAY, "server shutting down"));
        }
    }

    /// Runs `call` on the frame's agent and returns the result as the agent
    /// sent it. For methods that don't stream.
    pub async fn call(&self, frame_id: i64, call: Call) -> Result<Value, HubError> {
        let mut pending = self.start(frame_id, &call, None)?;
        let result = pending.finish().await?.result?;
        match &call {
            Call::DisplaySet(_) | Call::DisplayStatus(_) => {
                if let Ok(d) = serde_json::from_value::<DisplayResult>(result.clone()) {
                    self.display_reported(frame_id, pending.conn_id, d.on);
                }
            }
            Call::KioskReload(_) if succeeded(&result) => {
                self.kiosk_restarted(frame_id, pending.conn_id);
            }
            Call::SystemServiceRestart(p)
                if p.name == ServiceName::FrameitUi && succeeded(&result) =>
            {
                self.kiosk_restarted(frame_id, pending.conn_id);
            }
            _ => {}
        }
        Ok(result)
    }

    /// Keeps the display's state for `/config` and tells the kiosk. Both under
    /// one lock: of two results at the same moment, the one that is kept is also
    /// the last event, and a kiosk that has the event finds it in `/config`.
    fn display_reported(&self, frame_id: i64, conn_id: u64, on: bool) {
        let mut conns = self.conns();
        // An answer that outlived its connection says nothing about the next, and
        // `/config` wouldn't agree with its event.
        if let Some(c) = conns.get_mut(&frame_id).filter(|c| c.id == conn_id) {
            c.display_on = Some(on);
            self.0.events.publish(Some(frame_id), Event::Display { on });
        }
    }

    /// Forgets the display's state: the kiosk's new X session lights the screen,
    /// and the kiosk would stay paused on it if `/config` still said off. No
    /// event, because the page is restarting and reads `/config` when it loads.
    fn kiosk_restarted(&self, frame_id: i64, conn_id: u64) {
        // As above: only the connection that did it.
        if let Some(c) = self.conns().get_mut(&frame_id).filter(|c| c.id == conn_id) {
            c.display_on = None;
        }
    }

    /// Starts a streaming `call` on the frame's agent. Dropping the stream
    /// before its end sends `cancel`.
    pub fn stream(&self, frame_id: i64, call: Call) -> Result<AgentStream, HubError> {
        let (tx, lines) = mpsc::channel(LINE_BUFFER);
        let pending = self.start(frame_id, &call, Some(LineSink { tx, skipped: 0 }))?;
        Ok(AgentStream {
            lines,
            pending,
            end: None,
        })
    }

    fn start(
        &self,
        frame_id: i64,
        call: &Call,
        lines: Option<LineSink>,
    ) -> Result<Pending, HubError> {
        let request = Request::new(call);
        let id = request.id;
        let (tx, done) = oneshot::channel();
        let (conn_id, commands) = self
            .conns()
            .get(&frame_id)
            .map(|c| (c.id, c.commands.clone()))
            .ok_or(HubError::Offline)?;
        let reply = Reply { lines, done: tx };
        commands
            .send(Command::Call { request, reply })
            .map_err(|_| HubError::Offline)?;
        Ok(Pending {
            id,
            conn_id,
            commands,
            done,
            deadline: Instant::now() + (self.0.opts.method_timeout)(call.method()),
            answered: false,
        })
    }

    fn conns(&self) -> MutexGuard<'_, HashMap<i64, Conn>> {
        // Every update is a single insert or remove, or sets one field of an
        // entry, so a panic elsewhere can't have left the map half changed.
        self.0.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes this the frame's connection, closing the one it replaces.
    fn register(
        &self,
        frame_id: i64,
        arch: Arch,
        commands: mpsc::UnboundedSender<Command>,
    ) -> Registration {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        let conn = Conn {
            id,
            arch,
            commands,
            display_on: None,
        };
        let old = self.conns().insert(frame_id, conn);
        if let Some(old) = old {
            tracing::info!("[agent] frame {frame_id}: a new connection replaces the old one");
            let _ = old.commands.send(Command::Close(
                CLOSE_REPLACED,
                "replaced by a new connection",
            ));
        }
        Registration {
            hub: self.clone(),
            frame_id,
            id,
        }
    }

    /// Serves an upgraded connection until it ends.
    pub async fn serve(&self, db: &Db, mut ws: WebSocket, peer: Peer) {
        let End::Close(code, reason) = self.session(db, &mut ws, &peer).await else {
            tracing::info!("[agent] frame {}: disconnected", peer.frame_id);
            return;
        };
        tracing::info!(
            "[agent] frame {}: closing the connection: {reason} ({code})",
            peer.frame_id
        );
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        // Read until the agent has closed its side too. Dropping a socket
        // with unread data resets it, and the agent might never see the code.
        let _ = timeout(CLOSE_TIMEOUT, async {
            if ws.send(Message::Close(Some(frame))).await.is_ok() {
                while let Some(Ok(_)) = ws.recv().await {}
            }
        })
        .await;
    }

    async fn session(&self, db: &Db, ws: &mut WebSocket, peer: &Peer) -> End {
        let opts = &self.0.opts;
        let hello = match timeout(opts.hello_timeout, read_hello(ws)).await {
            Ok(Ok(h)) => h,
            Ok(Err(end)) => return end,
            Err(_) => return End::Close(CLOSE_PROTOCOL_ERROR, "no hello"),
        };
        if hello.protocol != PROTOCOL {
            return End::Close(CLOSE_PROTOCOL_ERROR, "unsupported protocol version");
        }
        if hello.agent_id != peer.agent_id {
            return End::Close(CLOSE_POLICY, "hello names another agent");
        }

        // Registered first, then checked against the database: see the module
        // doc. The registration goes away with this function.
        let (commands, mut queue) = mpsc::unbounded_channel();
        let _registration = self.register(peer.frame_id, hello.arch, commands.clone());
        match store_hello(db, peer, &hello).await {
            Ok(true) => {}
            Ok(false) => {
                return End::Close(CLOSE_CREDENTIAL_REJECTED, "credential no longer valid");
            }
            Err(e) => {
                tracing::error!("[agent] frame {}: cannot store hello: {e}", peer.frame_id);
                return End::Close(CLOSE_INTERNAL, "internal error");
            }
        }
        let welcome = ServerMessage::Welcome(Welcome {
            frame_id: peer.frame_id,
            kiosk_url: peer.kiosk_url.clone(),
            heartbeat_seconds: opts.heartbeat.as_secs().max(1),
        });
        if !send(ws, &welcome).await {
            return End::Gone;
        }
        tracing::info!(
            "[agent] frame {}: connected from {}, version {}",
            peer.frame_id,
            peer.ip,
            clean(&hello.version, 64)
        );

        let mut waiting: HashMap<Uuid, Reply> = HashMap::new();
        let mut bucket = Bucket::new(opts.message_burst, opts.messages_per_second);
        // Heartbeats only: a pong comes from the WebSocket library and says
        // little about the agent behind it.
        let mut last_heartbeat = Instant::now();
        let mut last_seen_written = Instant::now();
        let mut ping = tokio::time::interval(opts.heartbeat);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                incoming = ws.recv() => {
                    let message = match incoming {
                        Some(Ok(Message::Close(_))) | None => return End::Gone,
                        Some(Ok(m)) => m,
                        // Over the size cap, not WebSocket, or the network
                        // went away. The close frame is for the first two.
                        Some(Err(e)) => {
                            tracing::info!("[agent] frame {}: {e}", peer.frame_id);
                            return End::Close(CLOSE_POLICY, "connection error or oversized message");
                        }
                    };
                    if !bucket.take(Instant::now()) {
                        return End::Close(CLOSE_POLICY, "too many messages");
                    }
                    let Message::Text(text) = message else { continue };
                    match serde_json::from_str::<AgentMessage>(&text) {
                        Ok(AgentMessage::Heartbeat(_)) => {
                            last_heartbeat = Instant::now();
                            if last_seen_written.elapsed() >= opts.last_seen_every {
                                last_seen_written = Instant::now();
                                touch(db.clone(), peer.clone(), commands.clone());
                            }
                        }
                        Ok(AgentMessage::Stream(f)) => {
                            if let Some(Reply { lines: Some(l), .. }) = waiting.get_mut(&f.id) {
                                l.push(f.data);
                            }
                        }
                        Ok(AgentMessage::Response(r)) => {
                            // Unknown ids are answers to cancelled or timed-out calls.
                            if let Some(reply) = waiting.remove(&r.id) {
                                let _ = reply.done.send(Finished {
                                    skipped: reply.lines.map_or(0, |l| l.skipped),
                                    result: r.into_result(),
                                });
                            }
                        }
                        Ok(AgentMessage::Hello(_) | AgentMessage::Unknown) => {
                            tracing::debug!("[agent] frame {}: message ignored", peer.frame_id);
                        }
                        // Where it broke, never what it said.
                        Err(e) => tracing::warn!(
                            "[agent] frame {}: unreadable message ignored ({:?} error at column {})",
                            peer.frame_id, e.classify(), e.column()
                        ),
                    }
                }
                command = queue.recv() => match command {
                    Some(Command::Call { request, reply }) => {
                        let id = request.id;
                        waiting.insert(id, reply);
                        if !send(ws, &ServerMessage::Request(request)).await {
                            return End::Gone;
                        }
                    }
                    Some(Command::Cancel(id)) => {
                        // Only streams can be cancelled on the agent. For
                        // anything else this just forgets the request.
                        if waiting.remove(&id).is_some_and(|r| r.lines.is_some())
                            && !send(ws, &ServerMessage::Cancel(Cancel { id })).await
                        {
                            return End::Gone;
                        }
                    }
                    Some(Command::Close(code, reason)) => return End::Close(code, reason),
                    None => return End::Gone,
                },
                _ = ping.tick() => {
                    if last_heartbeat.elapsed() > opts.heartbeat * 3 {
                        return End::Close(CLOSE_POLICY, "3 heartbeats missed");
                    }
                    if !matches!(
                        timeout(WRITE_TIMEOUT, ws.send(Message::Ping(Default::default()))).await,
                        Ok(Ok(()))
                    ) {
                        return End::Gone;
                    }
                }
            }
        }
    }
}

/// Whether the result of a restart says that it worked. The agent answers
/// without an error when `systemctl` fails, and says so in `ok`.
fn succeeded(result: &Value) -> bool {
    result.get("ok") == Some(&Value::Bool(true))
}

/// How a connection ended.
enum End {
    /// The agent closed it, or the network did.
    Gone,
    /// The server closes it, with this code and reason.
    Close(u16, &'static str),
}

/// Takes the connection out of the hub when its task ends, unless another
/// one has replaced it by then.
struct Registration {
    hub: AgentHub,
    frame_id: i64,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut conns = self.hub.conns();
        if conns.get(&self.frame_id).is_some_and(|c| c.id == self.id) {
            conns.remove(&self.frame_id);
        }
    }
}

/// The caller's end of one request. Dropped unanswered, it tells the
/// connection to forget the request and, for a stream, to cancel it.
struct Pending {
    id: Uuid,
    /// The connection it was sent on.
    conn_id: u64,
    commands: mpsc::UnboundedSender<Command>,
    done: oneshot::Receiver<Finished>,
    deadline: Instant,
    answered: bool,
}

impl Pending {
    /// Waits for the final response. Cancel-safe.
    async fn finish(&mut self) -> Result<Finished, HubError> {
        match timeout_at(self.deadline, &mut self.done).await {
            Err(_) => Err(HubError::Timeout),
            Ok(got) => {
                self.answered = true;
                got.map_err(|_| HubError::Offline)
            }
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            let _ = self.commands.send(Command::Cancel(self.id));
        }
    }
}

/// The output of a streaming method, then its exit code.
pub struct AgentStream {
    lines: mpsc::Receiver<String>,
    pending: Pending,
    /// Set when the last thing to report before the end is a skipped-lines note.
    end: Option<Result<i32, HubError>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// One line of output, newline included.
    Line(String),
    /// The command's exit code, or why there is none. Nothing follows it.
    End(Result<i32, HubError>),
}

impl AgentStream {
    /// The next event. Don't call it again after [`StreamEvent::End`].
    /// Cancel-safe.
    pub async fn next(&mut self) -> StreamEvent {
        if let Some(end) = self.end.take() {
            return StreamEvent::End(end);
        }
        match timeout_at(self.pending.deadline, self.lines.recv()).await {
            Err(_) => return StreamEvent::End(Err(HubError::Timeout)),
            Ok(Some(line)) => return StreamEvent::Line(line),
            // The connection drops its sender with the final response, or
            // when it ends. Either way `finish` knows which.
            Ok(None) => {}
        }
        match self.pending.finish().await {
            Err(e) => StreamEvent::End(Err(e)),
            Ok(Finished { result, skipped }) => {
                let end = result.map_err(HubError::from).and_then(|v| {
                    serde_json::from_value::<AptResult>(v)
                        .map(|r| r.exit_code)
                        .map_err(|_| HubError::Agent {
                            code: ErrorCode::Failed,
                            message: "the agent sent no exit code".into(),
                        })
                });
                if skipped == 0 {
                    return StreamEvent::End(end);
                }
                self.end = Some(end);
                StreamEvent::Line(skipped_note(skipped))
            }
        }
    }
}

/// The first message, which must be a `hello`.
async fn read_hello(ws: &mut WebSocket) -> Result<Hello, End> {
    loop {
        match ws.recv().await {
            Some(Ok(Message::Text(text))) => {
                return match serde_json::from_str(&text) {
                    Ok(AgentMessage::Hello(h)) => Ok(h),
                    _ => Err(End::Close(CLOSE_PROTOCOL_ERROR, "expected hello")),
                };
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Binary(_)) | Err(_)) => {
                return Err(End::Close(CLOSE_PROTOCOL_ERROR, "expected hello"));
            }
            Some(Ok(Message::Close(_))) | None => return Err(End::Gone),
        }
    }
}

/// Sends one message; `false` means the connection is unusable.
async fn send(ws: &mut WebSocket, message: &ServerMessage) -> bool {
    let Ok(text) = serde_json::to_string(message) else {
        return false;
    };
    matches!(
        timeout(WRITE_TIMEOUT, ws.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

/// Stores what `hello` says. `false` if the credential the agent signed in
/// with is no longer the frame's.
async fn store_hello(db: &Db, peer: &Peer, hello: &Hello) -> Result<bool, sqlx::Error> {
    let t = now();
    let done = sqlx::query(
        "UPDATE frame SET agent_version = ?, agent_arch = ?, agent_hostname = ?, agent_os = ?, \
         ip = ?, agent_connected_at = ?, agent_last_seen = ? \
         WHERE id = ? AND agent_id = ? AND agent_secret_hash = ?",
    )
    .bind(clean(&hello.version, 64))
    .bind(hello.arch.as_str())
    .bind(clean(&hello.hostname, 255))
    .bind(clean(&hello.os, 255))
    .bind(&peer.ip)
    .bind(t)
    .bind(t)
    .bind(peer.frame_id)
    .bind(peer.agent_id.to_string())
    .bind(&peer.secret_hash)
    .execute(&db.write)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Writes `agent_last_seen` in the background: the connection must not wait
/// for the database writer. Closes the connection if the credential is gone.
fn touch(db: Db, peer: Peer, commands: mpsc::UnboundedSender<Command>) {
    tokio::spawn(async move {
        let done = sqlx::query(
            "UPDATE frame SET agent_last_seen = ? \
             WHERE id = ? AND agent_id = ? AND agent_secret_hash = ?",
        )
        .bind(now())
        .bind(peer.frame_id)
        .bind(peer.agent_id.to_string())
        .bind(&peer.secret_hash)
        .execute(&db.write)
        .await;
        match done {
            Ok(d) if d.rows_affected() == 0 => {
                let _ = commands.send(Command::Close(
                    CLOSE_CREDENTIAL_REJECTED,
                    "credential no longer valid",
                ));
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    "[agent] frame {}: cannot write last seen: {e}",
                    peer.frame_id
                )
            }
        }
    });
}

/// A string from an agent, fit to store and show: printable characters only,
/// and no more than `max` of them.
fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| is_printable(*c)).take(max).collect()
}

/// A token bucket.
struct Bucket {
    tokens: f64,
    burst: f64,
    per_second: f64,
    refilled: Instant,
}

impl Bucket {
    fn new(burst: u32, per_second: u32) -> Self {
        Self {
            tokens: f64::from(burst),
            burst: f64::from(burst),
            per_second: f64::from(per_second),
            refilled: Instant::now(),
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        let gained = now.duration_since(self.refilled).as_secs_f64() * self.per_second;
        self.tokens = (self.tokens + gained).min(self.burst);
        self.refilled = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// Lets `main` run the hub's shutdown as part of axum's graceful one.
pub async fn shutdown_on(signal: impl Future<Output = ()>, hub: AgentHub) {
    signal.await;
    hub.shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[test]
    fn default_limits_are_the_contract() {
        let o = HubOptions::default();
        assert_eq!(o.heartbeat, Duration::from_secs(30));
        assert_eq!(o.last_seen_every, Duration::from_secs(10));
        assert_eq!(MAX_MESSAGE, 65536);
        for (m, secs) in [
            (Method::SystemInfo, 30),
            (Method::WifiConnect, 60),
            (Method::AptUpgrade, 7200),
        ] {
            assert_eq!((o.method_timeout)(m), Duration::from_secs(secs), "{m}");
        }
    }

    #[test]
    fn bucket_allows_a_burst_then_the_steady_rate() {
        let mut b = Bucket::new(10, 5);
        let t0 = b.refilled;
        for i in 0..10 {
            assert!(b.take(t0), "message {i}");
        }
        assert!(!b.take(t0));
        let t1 = t0 + Duration::from_secs(1);
        for i in 0..5 {
            assert!(b.take(t1), "message {i} a second later");
        }
        assert!(!b.take(t1));
        // A long silence refills to the burst size, no further.
        let t2 = t1 + Duration::from_secs(3600);
        assert_eq!((0..100).filter(|_| b.take(t2)).count(), 10);
    }

    #[test]
    fn a_slow_reader_skips_lines_and_is_told_how_many() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut sink = LineSink { tx, skipped: 0 };
        for i in 1..=5 {
            sink.push(format!("{i}\n"));
        }
        assert_eq!(sink.skipped, 3);
        assert_eq!(rx.try_recv().unwrap(), "1\n");
        assert_eq!(rx.try_recv().unwrap(), "2\n");
        sink.push("6\n".into());
        assert_eq!(rx.try_recv().unwrap(), skipped_note(3));
        assert_eq!(rx.try_recv().unwrap(), "6\n");
        assert_eq!(sink.skipped, 0);
    }

    #[test]
    fn a_late_answer_does_not_change_the_next_connections_display() {
        let events = EventBus::default();
        let mut kiosk = events.subscribe(1);
        // What the kiosk has been sent since the last look, if anything.
        let mut event = || kiosk.recv().now_or_never().flatten();
        let off = Some(Event::Display { on: false });
        let hub = AgentHub::new(HubOptions::default(), events);
        let connect = || hub.register(1, Arch::Arm, mpsc::unbounded_channel().0);
        let old = connect();
        hub.display_reported(1, old.id, false);
        assert_eq!(hub.display_on(1), Some(false));
        assert_eq!(event(), off);
        let new = connect();
        assert_eq!(hub.display_on(1), None);
        hub.display_reported(1, old.id, false);
        assert_eq!(hub.display_on(1), None, "an answer from the old connection");
        assert_eq!(event(), None, "the kiosk isn't told what /config denies");
        hub.display_reported(1, new.id, false);
        assert_eq!(event(), off);
        let old_id = old.id;
        drop(old);
        assert_eq!(hub.display_on(1), Some(false), "the old one's cleanup");
        hub.kiosk_restarted(1, old_id);
        assert_eq!(hub.display_on(1), Some(false), "a restart on the old one");
        hub.kiosk_restarted(1, new.id);
        assert_eq!(hub.display_on(1), None, "a restart on this one");
        let new_id = new.id;
        drop(new);
        assert_eq!(hub.display_on(1), None);
        hub.display_reported(1, new_id, false);
        assert_eq!(event(), None, "an answer after the last connection closed");
    }

    #[test]
    fn agent_strings_are_cleaned() {
        assert_eq!(clean("pi\u{1b}[31m\n\u{202e}x", 255), "pi[31mx");
        assert_eq!(clean(&"é".repeat(300), 255).chars().count(), 255);
    }
}
