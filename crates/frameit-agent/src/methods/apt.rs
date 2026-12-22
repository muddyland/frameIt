//! `apt.update` and `apt.upgrade`: one at a time, output streamed line by line.

use std::sync::Arc;
use std::time::Duration;

use frameit_proto::{AptResult, ErrorBody};
use tokio::sync::mpsc;

use super::{Ctx, busy};
use crate::exec::{APT_GET, Cmd};

/// Just under the server's 2 h limit for streaming methods.
const APT_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60 - 60);

#[derive(Debug, Clone, Copy)]
pub enum Op {
    Update,
    Upgrade,
}

pub fn cmd(op: Op) -> Cmd {
    match op {
        Op::Update => Cmd::sudo(&[APT_GET, "update"], APT_TIMEOUT),
        // sudo's env_reset drops DEBIAN_FRONTEND, but apt-get -y with no TTY
        // and stdin on /dev/null doesn't prompt either way; the variable is
        // set as the contract says for a sudoers file that keeps it.
        Op::Upgrade => Cmd::sudo(&[APT_GET, "upgrade", "-y"], APT_TIMEOUT)
            .env("DEBIAN_FRONTEND", "noninteractive"),
    }
}

/// Runs apt, sending its output to `lines`. A second call while one runs is
/// `busy`. The slot is normally claimed by the connection before it spawns the
/// task (so `busy` is decided in arrival order); this function claims it only
/// when called directly.
pub async fn run(
    ctx: &Arc<Ctx>,
    op: Op,
    lines: Option<mpsc::Sender<String>>,
) -> Result<AptResult, ErrorBody> {
    let Some(_slot) = ctx.try_apt() else {
        return Err(busy("another apt command is running"));
    };
    run_claimed(ctx, op, lines).await
}

/// [`run`] for a caller that already holds the apt slot.
pub async fn run_claimed(
    ctx: &Ctx,
    op: Op,
    lines: Option<mpsc::Sender<String>>,
) -> Result<AptResult, ErrorBody> {
    let out = match lines {
        Some(tx) => ctx.exec.stream(cmd(op), tx).await?,
        None => ctx.exec.run(cmd(op)).await?,
    };
    Ok(AptResult {
        exit_code: out.code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::FakeReply;
    use crate::methods::call;
    use crate::methods::testing::{argv, ctx};
    use frameit_proto::{Call, ErrorCode};
    use serde_json::json;

    #[tokio::test]
    async fn update_streams_and_reports_the_exit_code() {
        let (c, log, _dir) = ctx(|_| FakeReply {
            code: 100,
            lines: vec!["Hit:1 http://deb\n".into(), "E: oops\n".into()],
            ..FakeReply::default()
        });
        let (tx, mut rx) = mpsc::channel(8);
        let done = call(&c, Call::parse("apt.update", json!({})).unwrap(), Some(tx)).await;
        assert_eq!(done.result.unwrap(), json!({"exit_code": 100}));
        assert_eq!(rx.recv().await.unwrap(), "Hit:1 http://deb\n");
        assert_eq!(rx.recv().await.unwrap(), "E: oops\n");
        assert!(rx.recv().await.is_none(), "the stream ends with the method");
        let rec = log.take();
        assert_eq!(
            rec[0].argv,
            argv(&["/usr/bin/sudo", "-n", "/usr/bin/apt-get", "update"])
        );
        assert!(rec[0].streamed);
        assert!(rec[0].env.is_empty());
        assert_eq!(rec[0].stdin, None);
    }

    #[tokio::test]
    async fn upgrade_is_noninteractive() {
        let (c, log, _dir) = ctx(|_| FakeReply::default());
        let (tx, _rx) = mpsc::channel(8);
        let done = call(&c, Call::parse("apt.upgrade", json!({})).unwrap(), Some(tx)).await;
        assert_eq!(done.result.unwrap(), json!({"exit_code": 0}));
        let rec = log.take();
        assert_eq!(
            rec[0].argv,
            argv(&["/usr/bin/sudo", "-n", "/usr/bin/apt-get", "upgrade", "-y"])
        );
        assert_eq!(
            rec[0].env,
            vec![("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_second_apt_is_busy() {
        let (c, log, _dir) = ctx(|_| FakeReply::default());
        let slot = c.try_apt().unwrap();
        let done = call(&c, Call::parse("apt.upgrade", json!({})).unwrap(), None).await;
        assert_eq!(done.result.unwrap_err().code, ErrorCode::Busy);
        assert!(log.take().is_empty());
        drop(slot);
        assert!(
            call(&c, Call::parse("apt.update", json!({})).unwrap(), None)
                .await
                .result
                .is_ok()
        );
    }
}
