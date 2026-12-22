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
//! - every command has a timeout and is killed when it expires (or when the
//!   future is dropped);
//! - the stdin payload (the Wi-Fi passphrase) never appears in `Debug` output.
//!
//! It does not sandbox the commands themselves: what `apt-get upgrade` or the
//! Wi-Fi helper do is the sudoers rule's and the helper's business.
//!
//! [`Exec::fake`] swaps the process runner for a recorder, so method tests
//! assert the exact argv, stdin and environment without running anything.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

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

/// One command to run.
#[derive(Clone)]
pub struct Cmd {
    pub program: &'static str,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub env: Vec<(&'static str, String)>,
    pub timeout: Duration,
}

impl Cmd {
    pub fn new(program: &'static str, args: &[&str], timeout: Duration) -> Self {
        Self {
            program,
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            stdin: None,
            env: Vec::new(),
            timeout,
        }
    }

    /// `sudo -n <args>`: `-n` makes a missing sudoers rule fail at once
    /// instead of waiting for a password nobody will type.
    pub fn sudo(args: &[&str], timeout: Duration) -> Self {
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
            ["-n", APT_GET, "upgrade", "-y"] => true,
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
        Exec(Arc::new(SystemRunner))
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

struct SystemRunner;

impl Runner for SystemRunner {
    fn run<'a>(
        &'a self,
        cmd: &'a Cmd,
        lines: Option<&'a mpsc::Sender<String>>,
    ) -> BoxFut<'a, Result<Output, ExecError>> {
        Box::pin(async move {
            let mut command = Command::new(cmd.program);
            command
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
                .kill_on_drop(true);
            let mut child = command.spawn().map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => ExecError::NotFound(cmd.program),
                _ => ExecError::Io(e),
            })?;
            let stdin = child.stdin.take();
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let work = async {
                let feed = async {
                    if let (Some(mut pipe), Some(data)) = (stdin, cmd.stdin.as_ref()) {
                        // A child that exits without reading stdin is not an error.
                        let _ = pipe.write_all(data.as_bytes()).await;
                        let _ = pipe.shutdown().await;
                    }
                };
                let (out, err) = match lines {
                    Some(tx) => {
                        let ((), (), ()) =
                            tokio::join!(feed, pump_lines(stdout, tx), pump_lines(stderr, tx));
                        (Vec::new(), Vec::new())
                    }
                    None => {
                        let ((), out, err) =
                            tokio::join!(feed, read_capped(stdout), read_capped(stderr));
                        (out, err)
                    }
                };
                let status = child.wait().await.map_err(ExecError::Io)?;
                Ok::<_, ExecError>(Output {
                    code: exit_code(status),
                    stdout: String::from_utf8_lossy(&out).into_owned(),
                    stderr: String::from_utf8_lossy(&err).into_owned(),
                })
            };
            match tokio::time::timeout(cmd.timeout, work).await {
                Ok(r) => r,
                // Dropping `work` drops the child, and kill_on_drop kills it.
                Err(_) => Err(ExecError::Timeout(cmd.timeout)),
            }
        })
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

async fn read_capped<R: AsyncRead + Unpin>(pipe: Option<R>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut kept = Vec::new();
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
    kept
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
                return Err(ExecError::Timeout(cmd.timeout));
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

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn the_table_is_exact() {
        assert!(allowed(SUDO, &s(&["-n", REBOOT])));
        assert!(allowed(SUDO, &s(&["-n", APT_GET, "upgrade", "-y"])));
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
        SystemRunner.run(&cmd, lines).await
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
