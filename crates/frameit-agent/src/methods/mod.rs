//! The Contract 1 method table: one function per method, each running only
//! the fixed commands in [`crate::exec`].
//!
//! Params arrive already typed and validated ([`frameit_proto::Call::parse`]
//! runs before anything here), so a function only ever sees values that passed
//! the shared checks.

pub mod apt;
pub mod display;
pub mod network;
pub mod system;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use frameit_proto::{Call, ErrorBody, ErrorCode};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use url::Url;

use crate::exec::{Exec, ExecError};

/// Everything a method needs. One per agent process, shared by every request.
#[derive(Debug)]
pub struct Ctx {
    pub exec: Exec,
    pub host: Host,
    /// The user whose X session `xset` talks to.
    pub kiosk_user: String,
    /// `<kiosk user's home>/.Xauthority`.
    pub xauthority: String,
    pub http: reqwest::Client,
    /// The server the agent enrolled with: the only origin it downloads from.
    pub server: Url,
    /// The running binary, which `agent.update` replaces.
    pub exe: PathBuf,
    /// How long `system.reboot` waits after replying.
    pub reboot_delay: Duration,
    apt: watch::Sender<Claim>,
    update: watch::Sender<Claim>,
}

impl Ctx {
    pub fn new(
        exec: Exec,
        host: Host,
        kiosk_user: String,
        http: reqwest::Client,
        server: Url,
        exe: PathBuf,
    ) -> Self {
        let xauthority = format!("{}/.Xauthority", home_of(&kiosk_user).trim_end_matches('/'));
        Self {
            exec,
            host,
            kiosk_user,
            xauthority,
            http,
            server,
            exe,
            reboot_delay: Duration::from_secs(2),
            apt: watch::Sender::new(Claim::Free),
            update: watch::Sender::new(Claim::Free),
        }
    }

    /// Claims the single apt slot to run apt; `None` if an `apt.*` or an
    /// update is running, or this process is about to end.
    pub fn try_apt(self: &Arc<Self>) -> Option<Slot> {
        Slot::claim(self, |c| &c.apt, Claim::Running)
    }

    /// Claims the same slot to keep apt out, for something that ends this
    /// process. [`Ctx::apt_finished`] doesn't wait for this one.
    pub fn try_block_apt(self: &Arc<Self>) -> Option<Slot> {
        Slot::claim(self, |c| &c.apt, Claim::Blocked)
    }

    /// Claims the single update slot.
    pub fn try_update(self: &Arc<Self>) -> Option<Slot> {
        Slot::claim(self, |c| &c.update, Claim::Running)
    }

    /// Whether an apt command holds the slot.
    pub fn apt_running(&self) -> bool {
        *self.apt.borrow() == Claim::Running
    }

    /// Returns once no apt command is running. A slot that only keeps apt out
    /// doesn't count: a restart never gives it back, so waiting for that
    /// would never end, and no apt can be running then.
    pub async fn apt_finished(&self) {
        // Only fails when the sender is gone, and `self` owns it.
        let _ = self
            .apt
            .subscribe()
            .wait_for(|c| *c != Claim::Running)
            .await;
    }
}

/// Who holds a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Free,
    /// The command the slot is for.
    Running,
    /// Nothing runs; the slot is held so that nothing starts.
    Blocked,
}

/// A held apt or update slot, released on drop (also when the task panics).
pub struct Slot {
    ctx: Arc<Ctx>,
    slot: fn(&Ctx) -> &watch::Sender<Claim>,
}

impl Slot {
    fn claim(
        ctx: &Arc<Ctx>,
        slot: fn(&Ctx) -> &watch::Sender<Claim>,
        claim: Claim,
    ) -> Option<Slot> {
        // The closure runs under the channel's lock: check and claim are one step.
        slot(ctx)
            .send_if_modified(|c| {
                let free = *c == Claim::Free;
                if free {
                    *c = claim;
                }
                free
            })
            .then(|| Slot {
                ctx: Arc::clone(ctx),
                slot,
            })
    }

    /// Keeps the slot claimed for as long as this process lives.
    pub(crate) fn keep(self) {
        std::mem::forget(self);
    }
}

impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Slot")
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        (self.slot)(&self.ctx).send_replace(Claim::Free);
    }
}

/// The kiosk user's home directory from the passwd database, or the Debian
/// default when the user isn't there (as the legacy agent did).
fn home_of(user: &str) -> String {
    match nix::unistd::User::from_name(user) {
        Ok(Some(u)) => u.dir.to_string_lossy().into_owned(),
        _ => format!("/home/{user}"),
    }
}

/// The user the agent runs as: the kiosk user unless config.toml says otherwise.
pub fn current_user() -> String {
    match nix::unistd::User::from_uid(nix::unistd::getuid()) {
        Ok(Some(u)) => u.name,
        _ => "pi".to_owned(),
    }
}

/// Where `/proc`, `/sys` and `/etc/os-release` are read from. `/` on a Pi; a
/// temp dir with fake files in tests.
#[derive(Debug, Clone)]
pub struct Host {
    pub root: PathBuf,
    /// The window `cpu_percent` is measured over.
    pub cpu_sample: Duration,
}

impl Host {
    pub fn system() -> Self {
        Self {
            root: PathBuf::from("/"),
            cpu_sample: Duration::from_millis(500),
        }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
}

/// What the connection does once the response is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Nothing,
    /// `system.reboot`: reboot after [`Ctx::reboot_delay`].
    Reboot,
    /// `system.service_restart` of `frameit-agent`: systemd stops this
    /// process (and the systemctl it runs) mid-restart, so the response has
    /// to go out first.
    RestartAgent,
    /// `agent.update`: close the connection and exit 0; systemd starts the
    /// new binary.
    Exit,
}

/// A method's outcome.
#[derive(Debug)]
pub struct Done {
    pub result: Result<Value, ErrorBody>,
    pub after: After,
    /// The apt slot, with [`After::RestartAgent`] only. It travels with the
    /// response to [`restart_self`]: if the connection is lost first, the
    /// restart never happens and dropping this frees apt again.
    pub apt: Option<Slot>,
}

impl Done {
    fn ok<T: Serialize>(v: &T) -> Self {
        Self::then(v, After::Nothing)
    }

    fn then<T: Serialize>(v: &T, after: After) -> Self {
        match serde_json::to_value(v) {
            Ok(v) => Done {
                result: Ok(v),
                after,
                apt: None,
            },
            Err(e) => Done::err(failed(format!("cannot encode result: {e}"))),
        }
    }

    fn err(e: ErrorBody) -> Self {
        Done {
            result: Err(e),
            after: After::Nothing,
            apt: None,
        }
    }

    fn from<T: Serialize>(r: Result<T, ErrorBody>) -> Self {
        match r {
            Ok(v) => Done::ok(&v),
            Err(e) => Done::err(e),
        }
    }
}

pub fn failed(message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        code: ErrorCode::Failed,
        message: message.into(),
    }
}

pub fn busy(message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        code: ErrorCode::Busy,
        message: message.into(),
    }
}

/// Why the apt slot can't be claimed, for every `busy` answer about it. It
/// names all holders, because a failed agent restart keeps the slot with no apt
/// running: told only about apt, the admin would wait for something that never
/// ends.
pub const APT_SLOT_HELD: &str = "apt is already running, or the agent is updating or restarting; \
     if this doesn't clear, reboot the Pi";

impl From<ExecError> for ErrorBody {
    fn from(e: ExecError) -> Self {
        let code = match e {
            ExecError::Timeout(_) => ErrorCode::Timeout,
            _ => ErrorCode::Failed,
        };
        ErrorBody {
            code,
            message: e.to_string(),
        }
    }
}

/// Runs one call. `lines` receives a streaming method's output; it is dropped
/// when the method returns, which ends the stream.
pub async fn call(ctx: &Arc<Ctx>, call: Call, lines: Option<mpsc::Sender<String>>) -> Done {
    // Parse already validated; this second check keeps a hand-built Call
    // (tests, future callers) from skipping it.
    if let Err(e) = call.validate() {
        return Done::err(ErrorBody {
            code: ErrorCode::BadParams,
            message: e.0,
        });
    }
    match call {
        Call::SystemInfo(_) => Done::from(system::info(ctx).await),
        Call::SystemReboot(_) => Done::then(
            &frameit_proto::MessageResult {
                message: "Rebooting in 2 seconds".into(),
            },
            After::Reboot,
        ),
        Call::SystemServices(_) => Done::from(system::services(ctx).await),
        Call::SystemServiceRestart(p) if p.name == frameit_proto::ServiceName::FrameitAgent => {
            // systemd's default KillMode stops everything in the unit's
            // cgroup, a running apt included. Same guard as agent.update.
            let Some(slot) = ctx.try_block_apt() else {
                return Done::err(busy(format!(
                    "{APT_SLOT_HELD}. Try the restart again once it has cleared"
                )));
            };
            Done {
                apt: Some(slot),
                ..Done::then(
                    &frameit_proto::ServiceRestartResult {
                        ok: true,
                        output: "restarting frameit-agent".into(),
                    },
                    After::RestartAgent,
                )
            }
        }
        Call::SystemServiceRestart(p) => Done::from(system::restart(ctx, p.name).await),
        Call::KioskReload(_) => Done::from(system::kiosk_reload(ctx).await),
        Call::AptUpdate(_) => Done::from(apt::run(ctx, apt::Op::Update, lines).await),
        Call::AptUpgrade(_) => Done::from(apt::run(ctx, apt::Op::Upgrade, lines).await),
        Call::NetworkStatus(_) => Done::from(network::status(ctx).await),
        Call::WifiScan(_) => Done::from(network::wifi_scan(ctx).await),
        Call::WifiConnect(p) => Done::from(network::wifi_connect(ctx, &p).await),
        Call::DisplayStatus(_) => Done::from(display::status(ctx).await),
        Call::DisplaySet(p) => Done::from(display::set(ctx, p.on).await),
        Call::AgentUpdate(p) => match crate::update::apply(ctx, &p).await {
            Ok(v) => Done::then(&v, After::Exit),
            Err(e) => Done::err(e),
        },
    }
}

/// Runs apt with the slot the connection claimed when the request arrived.
pub async fn run_apt(
    ctx: &Ctx,
    _slot: Slot,
    op: apt::Op,
    lines: Option<mpsc::Sender<String>>,
) -> Done {
    Done::from(apt::run_claimed(ctx, op, lines).await)
}

/// Restarts this agent's own unit; called after the response is sent.
///
/// From here on the apt slot is never released: systemd may stop this process
/// at any moment, and would take an apt started now with it. That includes a
/// systemctl that failed or timed out, since the restart may still be queued.
/// After a failure `apt.*`, `agent.update` and another restart therefore answer
/// `busy` until the process is restarted some other way.
pub async fn restart_self(ctx: &Ctx, apt: Slot) {
    apt.keep();
    let cmd = system::restart_cmd(frameit_proto::ServiceName::FrameitAgent);
    match ctx.exec.run(cmd).await {
        Ok(out) if out.success() => {}
        Ok(out) => {
            tracing::error!(code = out.code, stderr = %out.stderr.trim(), "restarting frameit-agent failed; apt stays blocked until it restarts")
        }
        Err(e) => {
            tracing::error!(error = %e, "restarting frameit-agent failed; apt stays blocked until it restarts")
        }
    }
}

/// Runs the reboot command; called by the connection after the delay.
pub async fn reboot(ctx: &Ctx) {
    let cmd = crate::exec::Cmd::sudo(&[crate::exec::REBOOT], Duration::from_secs(30));
    match ctx.exec.run(cmd).await {
        Ok(out) if out.success() => {}
        Ok(out) => tracing::error!(code = out.code, stderr = %out.stderr.trim(), "reboot failed"),
        Err(e) => tracing::error!(error = %e, "reboot failed"),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A [`Ctx`] over the exec fake and a fake host root.

    use super::*;
    use crate::exec::{Cmd, FakeLog, FakeReply};

    pub fn ctx(
        reply: impl Fn(&Cmd) -> FakeReply + Send + Sync + 'static,
    ) -> (Arc<Ctx>, FakeLog, tempfile::TempDir) {
        let (exec, log) = Exec::fake(reply);
        let dir = tempfile::tempdir().unwrap();
        let host = Host {
            root: dir.path().to_owned(),
            cpu_sample: Duration::from_millis(5),
        };
        let tls = crate::tls::client_config(None).unwrap();
        let http = crate::http_client(&tls).unwrap();
        let mut ctx = Ctx::new(
            exec,
            host,
            "kiosk".into(),
            http,
            Url::parse("http://127.0.0.1:9").unwrap(),
            dir.path().join("frameit-agent"),
        );
        ctx.xauthority = "/home/kiosk/.Xauthority".into();
        (Arc::new(ctx), log, dir)
    }

    pub fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }
}
