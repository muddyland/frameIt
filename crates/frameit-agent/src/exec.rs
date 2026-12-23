//! The only way the agent runs a process.
//!
//! Threat: the agent turns server requests into commands, several under sudo.
//! A bug that lets request data choose the program, add an argument, reach a
//! shell or inherit a hostile environment would be code execution as root on
//! the Pi. The guard:
//!
//! - argv only, never a shell; the program is a fixed absolute path;
//! - [`allowed`] holds the full command table from Contract 1 (the same
//!   commands the sudoers file grants), and every [`Exec::run`] checks against
//!   it before spawning, so a new call site can't add a command by accident;
//! - the environment is cleared, then `PATH`, `LANG` and the command's own
//!   variables are set;
//! - every command except apt has a timeout. When it expires the command gets
//!   SIGTERM, [`STOP_GRACE`] to finish, then SIGKILL. Dropping the future
//!   does the same: each command runs in a task of its own, which outlives
//!   the caller;
//! - the stdin payload (the Wi-Fi passphrase) never appears in `Debug` output.
//!
//! It does not sandbox the commands themselves: what `apt-get upgrade` or the
//! Wi-Fi helper do is the sudoers rule's and the helper's business.
//!
//! Stopping a command under sudo has limits. The agent can only signal sudo,
//! which relays SIGTERM to the root command but cannot relay a SIGKILL. So:
//!
//! - SIGTERM always goes first. A root command that ignores it outlives the
//!   SIGKILL that ends its sudo, and nothing here can stop it;
//! - apt has no timeout and is never signalled, dropped future or not: killing
//!   it mid-upgrade is worse than waiting (Contract 1). A hung apt keeps the
//!   apt slot until the Pi reboots;
//! - when the agent itself exits, nothing here signals what is still running,
//!   apt included. That is up to its systemd unit (`KillMode`). `agent.update`
//!   and `system.service_restart` of `frameit-agent` refuse to end the process
//!   while apt runs, and a re-enroll to another server waits for it; a crash
//!   or a `systemctl restart` by hand is not covered.
//!
//! [`Exec::fake`] swaps the process runner for a recorder, so method tests
//! assert the exact argv, stdin and environment without running anything.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, oneshot};

pub const SUDO: &str = "/usr/bin/sudo";
pub const SYSTEMCTL: &str = "/usr/bin/systemctl";
pub const APT_GET: &str = "/usr/bin/apt-get";
pub const REBOOT: &str = "/sbin/reboot";
pub const WIFI_HELPER: &str = "/usr/local/sbin/frameit-wifi-connect";
pub const NMCLI: &str = "/usr/bin/nmcli";
pub const IWGETID: &str = "/sbin/iwgetid";
pub const XSET: &str = "/usr/bin/xset";

/// The `PATH` children see. sudo resets it anyway; the rest find helpers there.
const CHILD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Captured stdout/stderr per stream; output past this is read and dropped.
const MAX_CAPTURE: usize = 1024 * 1024;
/// Streamed lines longer than this are split into chunks of this size.
const MAX_LINE: usize = 16 * 1024;

/// How long a command has between SIGTERM and SIGKILL. `wifi.connect`'s 45 s
/// plus this twice (once more to reap) stays under the server's 60 s.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long to go on reading once the command has exited, for output still in
/// the pipes. Bounded because something it left behind (a daemon started by a
/// package's postinst) can hold them open for good.
const DRAIN: Duration = Duration::from_secs(5);

/// One command to run.
#[derive(Clone)]
pub struct Cmd {
    pub program: &'static str,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub env: Vec<(&'static str, String)>,
    /// `None`: run to completion and never signal it. Only for apt.
    pub timeout: Option<Duration>,
}

impl Cmd {
    pub fn new(program: &'static str, args: &[&str], timeout: impl Into<Option<Duration>>) -> Self {
        Self {
            program,
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            stdin: None,
            env: Vec::new(),
            timeout: timeout.into(),
        }
    }

    /// `sudo -n <args>`: `-n` makes a missing sudoers rule fail at once
    /// instead of waiting for a password nobody will type.
    pub fn sudo(args: &[&str], timeout: impl Into<Option<Duration>>) -> Self {
        let mut all = vec!["-n"];
        all.extend_from_slice(args);
        Self::new(SUDO, &all, timeout)
    }

    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn stdin(mut self, data: String) -> Self {
        self.stdin = Some(data);
        self
    }

    pub fn env(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.env.push((key, value.into()));
        self
    }

    pub fn argv(&self) -> Vec<&str> {
        std::iter::once(self.program)
            .chain(self.args.iter().map(String::as_str))
            .collect()
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cmd")
            .field("argv", &self.argv())
            .field("stdin", &self.stdin.as_ref().map(|_| "<redacted>"))
            .field("env", &self.env)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Whether `program args` is a row of the Contract 1 command table.
pub fn allowed(program: &str, args: &[String]) -> bool {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let service = |s: &str| matches!(s, "frameit-agent" | "frameit-ui");
    match program {
        SUDO => match a.as_slice() {
            ["-n", REBOOT] => true,
            ["-n", APT_GET, "update"] => true,
            [
                "-n",
                APT_GET,
                "-o",
                "Dpkg::Options::=--force-confdef",
                "-o",
                "Dpkg::Options::=--force-confold",
                "upgrade",
                "-y",
            ] => true,
            ["-n", SYSTEMCTL, "restart", s] => service(s),
            // The SSID was validated by the caller (printable, 1-32 chars);
            // one argument exactly, so nothing can be appended.
            ["-n", WIFI_HELPER, ssid] => !ssid.is_empty(),
            _ => false,
        },
        SYSTEMCTL => matches!(a.as_slice(), ["is-active", s] if service(s)),
        NMCLI => matches!(
            a.as_slice(),
            ["-t", "-f", "ssid,signal", "dev", "wifi", "list"]
                | ["-t", "-f", "active,ssid", "dev", "wifi"]
        ),
        IWGETID => a == ["-r"],
        XSET => matches!(
            a.as_slice(),
            ["q"] | ["dpms", "force", "on"] | ["dpms", "force", "off"] | ["-dpms"] | ["+dpms"]
        ),
        _ => false,
    }
}

/// What a finished command produced. In streaming mode stdout and stderr went
/// to the line channel instead and are empty here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// The exit code, or 128 + the signal number if a signal ended it.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == 0
    }
}

#[derive(Debug)]
pub enum ExecError {
    /// The command isn't in the table. A bug in the agent, never user input.
    NotAllowed(String),
    /// The program doesn't exist on this system.
    NotFound(&'static str),
    Timeout(Duration),
    Io(io::Error),
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::NotAllowed(argv) => write!(f, "command not allowed: {argv}"),
            ExecError::NotFound(p) => write!(f, "{p} is not installed"),
            ExecError::Timeout(d) => write!(f, "timed out after {}s", d.as_secs()),
            ExecError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ExecError {}

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

trait Runner: Send + Sync {
    fn run<'a>(
        &'a self,
        cmd: &'a Cmd,
        lines: Option<&'a mpsc::Sender<String>>,
    ) -> BoxFut<'a, Result<Output, ExecError>>;
}

/// Runs commands. Cheap to clone.
#[derive(Clone)]
pub struct Exec(Arc<dyn Runner>);

impl fmt::Debug for Exec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Exec")
    }
}

impl Exec {
    /// Real processes.
    pub fn system() -> Self {
        Exec(Arc::new(SystemRunner::default()))
    }

    /// A recorder that answers every command with `reply(cmd)`.
    pub fn fake(reply: impl Fn(&Cmd) -> FakeReply + Send + Sync + 'static) -> (Self, FakeLog) {
        let log = FakeLog::default();
        let runner = FakeRunner {
            reply: Box::new(reply),
            log: log.clone(),
        };
        (Exec(Arc::new(runner)), log)
    }

    /// Runs `cmd` and captures its output.
    pub async fn run(&self, cmd: Cmd) -> Result<Output, ExecError> {
        check(&cmd)?;
        self.0.run(&cmd, None).await
    }

    /// Runs `cmd`, sending each line of stdout and stderr (newline included)
    /// to `lines` as it arrives. A closed receiver doesn't stop the command:
    /// the output is still read so the process never blocks on a full pipe.
    pub async fn stream(&self, cmd: Cmd, lines: mpsc::Sender<String>) -> Result<Output, ExecError> {
        check(&cmd)?;
        self.0.run(&cmd, Some(&lines)).await
    }
}

fn check(cmd: &Cmd) -> Result<(), ExecError> {
    if allowed(cmd.program, &cmd.args) {
        Ok(())
    } else {
        // Names the argv for debugging; argv never holds a secret (the
        // passphrase travels on stdin).
        Err(ExecError::NotAllowed(cmd.argv().join(" ")))
    }
}

struct SystemRunner {
    grace: Duration,
    drain: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self {
            grace: STOP_GRACE,
            drain: DRAIN,
        }
    }
}

impl Runner for SystemRunner {
    fn run<'a>(
        &'a self,
        cmd: &'a Cmd,
        lines: Option<&'a mpsc::Sender<String>>,
    ) -> BoxFut<'a, Result<Output, ExecError>> {
        Box::pin(async move {
            // The command gets its own task, which owns the process and its
            // pipes. Dropping this future drops `caller`, and that only tells
            // the task: if the pipes closed with it, a command still printing
            // (apt, or anything cleaning up) would die of SIGPIPE.
            let (caller, gone) = oneshot::channel();
            let task = supervise(cmd.clone(), lines.cloned(), gone, self.grace, self.drain);
            let result = tokio::spawn(task).await;
            drop(caller);
            result.unwrap_or_else(|e| Err(ExecError::Io(io::Error::other(e))))
        })
    }
}

/// Runs `cmd` to its exit, or stops it at its timeout or once `caller_gone`
/// resolves. A command without a timeout is never stopped.
async fn supervise(
    cmd: Cmd,
    lines: Option<mpsc::Sender<String>>,
    caller_gone: oneshot::Receiver<()>,
    grace: Duration,
    drain: Duration,
) -> Result<Output, ExecError> {
    let mut child = Command::new(cmd.program)
        .args(&cmd.args)
        .env_clear()
        .env("PATH", CHILD_PATH)
        .env("LANG", "C.UTF-8")
        .envs(cmd.env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(if cmd.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => ExecError::NotFound(cmd.program),
            _ => ExecError::Io(e),
        })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = {
        let io = async {
            let feed = async {
                if let (Some(mut pipe), Some(data)) = (stdin, cmd.stdin.as_ref()) {
                    // A child that exits without reading stdin is not an error.
                    let _ = pipe.write_all(data.as_bytes()).await;
                    let _ = pipe.shutdown().await;
                }
            };
            match &lines {
                Some(tx) => {
                    tokio::join!(feed, pump_lines(stdout, tx), pump_lines(stderr, tx));
                }
                None => {
                    tokio::join!(
                        feed,
                        read_capped(stdout, &mut out),
                        read_capped(stderr, &mut err)
                    );
                }
            }
        };
        let mut io = std::pin::pin!(io);
        let mut io_done = false;
        let stop = async {
            match cmd.timeout {
                Some(limit) => {
                    let _ = tokio::time::timeout(limit, caller_gone).await;
                    limit
                }
                None => std::future::pending().await,
            }
        };
        let ended = tokio::select! {
            status = exited(&mut child, io.as_mut(), &mut io_done) => Ok(status),
            limit = stop => Err(limit),
        };
        let status = match ended {
            Ok(status) => status.map_err(ExecError::Io)?,
            Err(limit) => {
                send_term(&child, cmd.program);
                let stopped = exited(&mut child, io.as_mut(), &mut io_done);
                if tokio::time::timeout(grace, stopped).await.is_err() {
                    force_kill(&mut child, cmd.program, grace).await;
                }
                return Err(ExecError::Timeout(limit));
            }
        };
        if !io_done && tokio::time::timeout(drain, io).await.is_err() {
            tracing::debug!(
                program = cmd.program,
                "exited, but something it started still holds its output open"
            );
        }
        status
    };
    Ok(Output {
        code: exit_code(status),
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
    })
}

/// Waits for the exit while driving `io`. The exit decides, not the end of the
/// output: see [`DRAIN`].
async fn exited(
    child: &mut Child,
    mut io: Pin<&mut impl Future<Output = ()>>,
    io_done: &mut bool,
) -> io::Result<ExitStatus> {
    loop {
        tokio::select! {
            status = child.wait() => return status,
            () = &mut io, if !*io_done => *io_done = true,
        }
    }
}

/// SIGTERM to the child itself; sudo relays it to the command. (It drops
/// signals sent from a process group that sudo or the command leads, so a
/// command can't stop itself through sudo. The agent is never in one.)
fn send_term(child: &Child, program: &str) {
    // No id means it was already reaped, so this can't hit a reused pid.
    let Some(pid) = child.id().and_then(|id| i32::try_from(id).ok()) else {
        return;
    };
    if let Err(e) = kill(Pid::from_raw(pid), Signal::SIGTERM) {
        tracing::warn!(program, error = %e, "cannot send SIGTERM");
    }
}

/// The end of the grace period. The wait is bounded too, so a process that
/// can't be killed doesn't hang the request; tokio reaps it later.
async fn force_kill(child: &mut Child, program: &str, wait: Duration) {
    tracing::warn!(program, "ignored SIGTERM; sending SIGKILL");
    if let Err(e) = child.start_kill() {
        tracing::warn!(program, error = %e, "cannot send SIGKILL");
    }
    if tokio::time::timeout(wait, child.wait()).await.is_err() {
        tracing::error!(program, "still running after SIGKILL");
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

/// Reads `pipe` to its end, keeping the first [`MAX_CAPTURE`] bytes in `kept`
/// (the caller's, so what was read survives giving up on the rest).
async fn read_capped<R: AsyncRead + Unpin>(pipe: Option<R>, kept: &mut Vec<u8>) {
    let Some(mut pipe) = pipe else { return };
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = MAX_CAPTURE.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
}

/// Forwards `pipe` to `tx` line by line. A line longer than [`MAX_LINE`] is
/// split into chunks of that size; every chunk ends in a newline.
async fn pump_lines<R: AsyncRead + Unpin>(pipe: Option<R>, tx: &mpsc::Sender<String>) {
    let Some(pipe) = pipe else { return };
    let mut reader = BufReader::new(pipe);
    let mut line: Vec<u8> = Vec::new();
    loop {
        let (used, end_of_line) = match reader.fill_buf().await {
            Ok([]) | Err(_) => break,
            Ok(buf) => {
                let room = MAX_LINE - line.len();
                let (used, eol) = match buf.iter().position(|&b| b == b'\n') {
                    Some(i) if i < room => (i + 1, true),
                    _ => (buf.len().min(room), false),
                };
                line.extend_from_slice(&buf[..used]);
                (used, eol)
            }
        };
        reader.consume(used);
        if end_of_line || line.len() >= MAX_LINE {
            send_line(tx, &mut line).await;
        }
    }
    if !line.is_empty() {
        send_line(tx, &mut line).await;
    }
}

async fn send_line(tx: &mpsc::Sender<String>, line: &mut Vec<u8>) {
    if line.is_empty() {
        return;
    }
    let mut s = String::from_utf8_lossy(line).into_owned();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    line.clear();
    // A gone receiver (cancelled, disconnected) is fine: keep draining.
    let _ = tx.send(s).await;
}

// ── The fake ────────────────────────────────────────────────────────────────

/// What the fake answers for one command.
#[derive(Debug, Clone, Default)]
pub struct FakeReply {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Streamed in streaming mode, one `send` each, `line_delay` apart.
    pub lines: Vec<String>,
    pub line_delay: Duration,
    /// Simulate a missing program or a timeout instead of an exit.
    pub not_found: bool,
    pub timeout: bool,
    /// The command "runs" until this is notified, then answers as above.
    pub until: Option<Arc<Notify>>,
}

impl FakeReply {
    pub fn ok(stdout: &str) -> Self {
        Self {
            stdout: stdout.into(),
            ..Self::default()
        }
    }

    pub fn exit(code: i32, stdout: &str, stderr: &str) -> Self {
        Self {
            code,
            stdout: stdout.into(),
            stderr: stderr.into(),
            ..Self::default()
        }
    }
}

/// One command the fake saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
    pub env: Vec<(String, String)>,
    pub streamed: bool,
}

/// The fake's log of every command it ran, in order.
#[derive(Debug, Clone, Default)]
pub struct FakeLog(Arc<Mutex<Vec<Recorded>>>);

impl FakeLog {
    pub fn take(&self) -> Vec<Recorded> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.take().into_iter().map(|r| r.argv).collect()
    }

    fn push(&self, r: Recorded) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).push(r);
    }
}

type ReplyFn = Box<dyn Fn(&Cmd) -> FakeReply + Send + Sync>;

struct FakeRunner {
    reply: ReplyFn,
    log: FakeLog,
}

impl Runner for FakeRunner {
    fn run<'a>(
        &'a self,
        cmd: &'a Cmd,
        lines: Option<&'a mpsc::Sender<String>>,
    ) -> BoxFut<'a, Result<Output, ExecError>> {
        Box::pin(async move {
            self.log.push(Recorded {
                argv: cmd.argv().into_iter().map(str::to_owned).collect(),
                stdin: cmd.stdin.clone(),
                env: cmd
                    .env
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect(),
                streamed: lines.is_some(),
            });
            let r = (self.reply)(cmd);
            if r.not_found {
                return Err(ExecError::NotFound(cmd.program));
            }
            if r.timeout {
                let limit = cmd.timeout.expect("a command without a timeout timed out");
                return Err(ExecError::Timeout(limit));
            }
            if let Some(finished) = &r.until {
                finished.notified().await;
            }
            if let Some(tx) = lines {
                for l in &r.lines {
                    if !r.line_delay.is_zero() {
                        tokio::time::sleep(r.line_delay).await;
                    }
                    let _ = tx.send(l.clone()).await;
                }
                return Ok(Output {
                    code: r.code,
                    ..Output::default()
                });
            }
            Ok(Output {
                code: r.code,
                stdout: r.stdout,
                stderr: r.stderr,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn the_table_is_exact() {
        assert!(allowed(SUDO, &s(&["-n", REBOOT])));
        let (confdef, confold) = (
            "Dpkg::Options::=--force-confdef",
            "Dpkg::Options::=--force-confold",
        );
        assert!(allowed(SUDO, &s(&["-n", APT_GET, "update"])));
        assert!(allowed(
            SUDO,
            &s(&["-n", APT_GET, "-o", confdef, "-o", confold, "upgrade", "-y"])
        ));
        assert!(allowed(
            SUDO,
            &s(&["-n", SYSTEMCTL, "restart", "frameit-ui"])
        ));
        assert!(allowed(SUDO, &s(&["-n", WIFI_HELPER, "My Net"])));
        assert!(allowed(SYSTEMCTL, &s(&["is-active", "frameit-agent"])));
        assert!(allowed(XSET, &s(&["dpms", "force", "off"])));
        // Anything else, including near misses, is refused.
        for (p, a) in [
            (SUDO, s(&[REBOOT])),
            (SUDO, s(&["-n", "reboot"])),
            (SUDO, s(&["-n", APT_GET, "upgrade"])),
            // The argv before the conffile options (#20), and near misses:
            // apt's -o can set hooks that run any command as root.
            (SUDO, s(&["-n", APT_GET, "upgrade", "-y"])),
            (SUDO, s(&["-n", APT_GET, "-o", confdef, "upgrade", "-y"])),
            (
                SUDO,
                s(&[
                    "-n",
                    APT_GET,
                    "-o",
                    confdef,
                    "-o",
                    "APT::Update::Pre-Invoke::=id",
                    "upgrade",
                    "-y",
                ]),
            ),
            (
                SUDO,
                s(&[
                    "-n", APT_GET, "-o", confdef, "-o", confold, "upgrade", "-y", "x",
                ]),
            ),
            (SUDO, s(&["-n", APT_GET, "install", "x"])),
            (SUDO, s(&["-n", SYSTEMCTL, "restart", "ssh"])),
            (SUDO, s(&["-n", WIFI_HELPER, "net", "extra"])),
            (SUDO, s(&["-n", WIFI_HELPER])),
            (SUDO, s(&["-n", "/bin/sh", "-c", "id"])),
            (SYSTEMCTL, s(&["restart", "frameit-ui"])),
            ("systemctl", s(&["is-active", "frameit-ui"])),
            ("/bin/sh", s(&["-c", "true"])),
            (NMCLI, s(&["dev", "wifi", "connect", "x"])),
            (XSET, s(&["s", "off"])),
        ] {
            assert!(!allowed(p, &a), "{p} {a:?}");
        }
    }

    #[tokio::test]
    async fn refuses_before_spawning() {
        let (exec, log) = Exec::fake(|_| FakeReply::ok(""));
        let err = exec
            .run(Cmd::new("/bin/sh", &["-c", "id"], Duration::from_secs(1)))
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::NotAllowed(_)));
        assert!(log.take().is_empty());
    }

    #[test]
    fn debug_hides_stdin() {
        let c = Cmd::sudo(&[WIFI_HELPER, "net"], Duration::from_secs(1)).stdin("hunter2\n".into());
        assert!(!format!("{c:?}").contains("hunter2"));
    }

    // The real runner, against programs every Linux has. These bypass the
    // table on purpose: they test the process plumbing, not the allowlist.
    async fn raw(cmd: Cmd, lines: Option<&mpsc::Sender<String>>) -> Result<Output, ExecError> {
        SystemRunner::default().run(&cmd, lines).await
    }

    /// `/bin/sh -c script sh <dir>`: the scripts leave their traces in `$1`.
    fn sh(script: &str, dir: &Path, timeout: impl Into<Option<Duration>>) -> Cmd {
        Cmd::new(
            "/bin/sh",
            &["-c", script, "sh", dir.to_str().unwrap()],
            timeout,
        )
    }

    /// Stands in for sudo: on SIGTERM it stops the command it started, then
    /// leaves a marker. The `echo` comes first, so closed pipes would kill it
    /// with SIGPIPE before it gets that far.
    const RELAY: &str = r#"
        trap 'echo stopping; kill $!; wait $!; echo > "$1/term"; exit 0' TERM
        sleep 30 &
        echo $! > "$1/tmp"; mv "$1/tmp" "$1/pid"
        wait"#;
    /// Ignores SIGTERM (an ignored signal stays ignored across exec).
    const STUBBORN: &str = r#"
        trap '' TERM
        echo $$ > "$1/tmp"; mv "$1/tmp" "$1/pid"
        exec sleep 30"#;

    async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Whether the process that wrote `pid` is still there.
    fn alive(dir: &Path) -> bool {
        let pid = std::fs::read_to_string(dir.join("pid")).unwrap();
        Path::new("/proc").join(pid.trim()).exists()
    }

    /// Starts `cmd` in a task, and drops its future once `pid` is written.
    async fn drop_once_started(runner: SystemRunner, cmd: Cmd, dir: &Path) {
        let task = tokio::spawn(async move { runner.run(&cmd, None).await });
        eventually("the command started", || dir.join("pid").exists()).await;
        assert!(alive(dir));
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn system_runner_env_stdin_and_exit_codes() {
        let out = raw(
            Cmd::new("/usr/bin/env", &[], Duration::from_secs(5)).env("DISPLAY", ":0"),
            None,
        )
        .await
        .unwrap();
        let mut vars: Vec<&str> = out.stdout.lines().collect();
        vars.sort_unstable();
        assert_eq!(
            vars,
            vec!["DISPLAY=:0", "LANG=C.UTF-8", &format!("PATH={CHILD_PATH}")]
        );

        let out = raw(
            Cmd::new("/bin/cat", &[], Duration::from_secs(5)).stdin("secret\n".into()),
            None,
        )
        .await
        .unwrap();
        assert_eq!(out.stdout, "secret\n");

        let out = raw(
            Cmd::new(
                "/bin/sh",
                &["-c", "echo oops >&2; exit 3"],
                Duration::from_secs(5),
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!((out.code, out.stderr.as_str()), (3, "oops\n"));

        let err = raw(
            Cmd::new("/nonexistent/prog", &[], Duration::from_secs(5)),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ExecError::NotFound(_)));
    }

    #[tokio::test]
    async fn system_runner_timeout_kills() {
        let t = std::time::Instant::now();
        let err = raw(
            Cmd::new("/bin/sleep", &["30"], Duration::from_millis(200)),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ExecError::Timeout(_)));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_timeout_sends_sigterm_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let err = raw(sh(RELAY, dir.path(), Duration::from_secs(2)), None)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::Timeout(_)));
        assert!(dir.path().join("term").exists(), "the shell saw SIGTERM");
        assert!(!alive(dir.path()), "its child is gone too");
    }

    #[tokio::test]
    async fn ignoring_sigterm_gets_sigkill_after_the_grace_period() {
        let dir = tempfile::tempdir().unwrap();
        let runner = SystemRunner {
            grace: Duration::from_millis(500),
            ..SystemRunner::default()
        };
        let t = Instant::now();
        let err = runner
            .run(&sh(STUBBORN, dir.path(), Duration::from_secs(2)), None)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::Timeout(_)));
        assert!(t.elapsed() >= Duration::from_millis(2500));
        assert!(!alive(dir.path()));
    }

    #[tokio::test]
    async fn dropping_the_future_stops_the_command_the_same_way() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = sh(RELAY, dir.path(), Duration::from_secs(60));
        drop_once_started(SystemRunner::default(), cmd, dir.path()).await;
        eventually("SIGTERM arrived", || dir.path().join("term").exists()).await;
        assert!(!alive(dir.path()));

        let dir = tempfile::tempdir().unwrap();
        let runner = SystemRunner {
            grace: Duration::from_millis(200),
            ..SystemRunner::default()
        };
        let cmd = sh(STUBBORN, dir.path(), Duration::from_secs(60));
        drop_once_started(runner, cmd, dir.path()).await;
        eventually("SIGKILL after the grace", || !alive(dir.path())).await;
    }

    #[tokio::test]
    async fn without_a_timeout_a_drop_leaves_the_command_running() {
        let dir = tempfile::tempdir().unwrap();
        // The echo would end it with SIGPIPE if the drop closed its stdout.
        let script = r#"
            trap 'echo > "$1/term"' TERM
            echo $$ > "$1/tmp"; mv "$1/tmp" "$1/pid"
            sleep 2; echo still here; echo > "$1/finished""#;
        drop_once_started(
            SystemRunner::default(),
            sh(script, dir.path(), None),
            dir.path(),
        )
        .await;
        eventually("it finished", || dir.path().join("finished").exists()).await;
        assert!(!dir.path().join("term").exists(), "it was signalled");
    }

    #[tokio::test]
    async fn the_exit_counts_even_if_a_leftover_holds_the_output_open() {
        let runner = SystemRunner {
            drain: Duration::from_millis(200),
            ..SystemRunner::default()
        };
        let cmd = Cmd::new("/bin/sh", &["-c", "sleep 8 & echo hi; exit 3"], None);
        let t = Instant::now();
        let out = runner.run(&cmd, None).await.unwrap();
        assert_eq!((out.code, out.stdout.as_str()), (3, "hi\n"));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[tokio::test]
    async fn system_runner_streams_lines() {
        let (tx, mut rx) = mpsc::channel(64);
        let script = "printf 'one\\ntwo\\n'; printf 'err\\n' >&2; printf 'tail'";
        let out = raw(
            Cmd::new("/bin/sh", &["-c", script], Duration::from_secs(5)),
            Some(&tx),
        )
        .await
        .unwrap();
        drop(tx);
        let mut got = Vec::new();
        while let Some(l) = rx.recv().await {
            got.push(l);
        }
        got.sort();
        assert_eq!(got, vec!["err\n", "one\n", "tail\n", "two\n"]);
        assert_eq!(out.code, 0);
    }

    #[tokio::test]
    async fn system_runner_keeps_draining_when_nobody_listens() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        // 200k lines would block on a full pipe if the reader stopped.
        let out = raw(
            Cmd::new("/usr/bin/seq", &["200000"], Duration::from_secs(20)),
            Some(&tx),
        )
        .await
        .unwrap();
        assert_eq!(out.code, 0);
    }

    #[tokio::test]
    async fn long_lines_are_cut() {
        let (tx, mut rx) = mpsc::channel(64);
        let cmd = Cmd::new(
            "/bin/sh",
            &[
                "-c",
                "head -c 40000 /dev/zero | tr '\\0' x; echo; echo next",
            ],
            Duration::from_secs(5),
        );
        raw(cmd, Some(&tx)).await.unwrap();
        drop(tx);
        let mut got = Vec::new();
        while let Some(l) = rx.recv().await {
            got.push(l);
        }
        assert!(
            got.iter()
                .all(|l| l.len() <= MAX_LINE + 1 && l.ends_with('\n')),
            "{:?}",
            got.iter().map(String::len).collect::<Vec<_>>()
        );
        assert_eq!(got.last().map(String::as_str), Some("next\n"));
        assert_eq!(
            got.iter().map(|l| l.trim_end().len()).sum::<usize>(),
            40000 + 4
        );
    }
}
