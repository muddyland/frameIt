//! `apt.update` and `apt.upgrade`: one at a time, output streamed line by line.
//!
//! The agent never kills apt, so neither has a timeout: the slot is held until
//! the process has exited, whatever the server, a `cancel` or a lost
//! connection does. Releasing it any earlier would let a second apt run into
//! the dpkg lock. The price is that a hung apt answers `busy` until a reboot.

use std::sync::Arc;

use frameit_proto::{AptResult, ErrorBody};
use tokio::sync::mpsc;

use super::{APT_SLOT_HELD, Ctx, busy};
use crate::exec::{APT_GET, Cmd};

#[derive(Debug, Clone, Copy)]
pub enum Op {
    Update,
    Upgrade,
}

pub fn cmd(op: Op) -> Cmd {
    match op {
        Op::Update => Cmd::sudo(&[APT_GET, "update"], None),
        // Nobody is there to answer a prompt. DEBIAN_FRONTEND silences debconf.
        // sudo drops the value set here: apt gets it from the root-owned
        // /etc/frameit-agent/apt.env, named in the installer's sudoers file.
        // Keeping the caller's value would let this user run code as root.
        // dpkg's own conffile question ignores it and fails on the empty
        // stdin, leaving the package half configured; the two options answer
        // it: dpkg's default action where there is one, else keep the Pi's file.
        Op::Upgrade => Cmd::sudo(
            &[
                APT_GET,
                "-o",
                "Dpkg::Options::=--force-confdef",
                "-o",
                "Dpkg::Options::=--force-confold",
                "upgrade",
                "-y",
            ],
            None,
        )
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
        return Err(busy(APT_SLOT_HELD));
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
    use tokio::sync::Notify;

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
            argv(&[
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/apt-get",
                "-o",
                "Dpkg::Options::=--force-confdef",
                "-o",
                "Dpkg::Options::=--force-confold",
                "upgrade",
                "-y"
            ])
        );
        assert_eq!(
            rec[0].env,
            vec![("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned())]
        );
    }

    #[tokio::test]
    async fn the_slot_is_held_until_apt_exits() {
        for op in [Op::Update, Op::Upgrade] {
            assert_eq!(cmd(op).timeout, None, "{op:?} must never be killed");
        }
        let finished = Arc::new(Notify::new());
        let until = Arc::clone(&finished);
        let (c, log, _dir) = ctx(move |_| FakeReply {
            until: Some(Arc::clone(&until)),
            ..FakeReply::default()
        });
        // Nobody reads the output: the server gave up on the request.
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let ctx = Arc::clone(&c);
        let task = tokio::spawn(async move { run(&ctx, Op::Upgrade, Some(tx)).await });
        while log.take().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(c.try_apt().is_none(), "apt is still running");
        finished.notify_one();
        assert_eq!(task.await.unwrap().unwrap().exit_code, 0);
        assert!(c.try_apt().is_some(), "apt has exited");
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
