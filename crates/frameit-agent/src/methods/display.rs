//! `display.status` and `display.set`, through `xset` on the kiosk's X server.

use std::time::Duration;

use frameit_proto::{DisplayResult, ErrorBody};

use super::{Ctx, failed};
use crate::exec::{Cmd, XSET};

const XSET_TIMEOUT: Duration = Duration::from_secs(10);

/// `xset` as the kiosk user would run it: `DISPLAY=:0` and the kiosk user's
/// `.Xauthority`. The agent runs as the kiosk user, so no sudo is involved.
fn xset(ctx: &Ctx, args: &[&str]) -> Cmd {
    Cmd::new(XSET, args, XSET_TIMEOUT)
        .env("DISPLAY", ":0")
        .env("XAUTHORITY", ctx.xauthority.clone())
}

pub async fn status(ctx: &Ctx) -> Result<DisplayResult, ErrorBody> {
    let out = ctx.exec.run(xset(ctx, &["q"])).await?;
    if !out.success() {
        return Err(failed(format!("xset q failed: {}", out.stderr.trim())));
    }
    Ok(DisplayResult {
        on: is_on(&out.stdout),
    })
}

/// The legacy rule: on when DPMS is off altogether, or when it says the
/// monitor is on.
fn is_on(xset_q: &str) -> bool {
    xset_q.contains("DPMS is Disabled") || xset_q.contains("Monitor is On")
}

/// On: wake the screen, then disable DPMS so it stays on. Off: enable DPMS,
/// then force it off. Same order as the legacy agent. Each step's failure is
/// reported; the result is what `xset q` says afterwards.
pub async fn set(ctx: &Ctx, on: bool) -> Result<DisplayResult, ErrorBody> {
    let steps: [&[&str]; 2] = if on {
        [&["dpms", "force", "on"], &["-dpms"]]
    } else {
        [&["+dpms"], &["dpms", "force", "off"]]
    };
    for args in steps {
        let out = ctx.exec.run(xset(ctx, args)).await?;
        if !out.success() {
            return Err(failed(format!(
                "xset {} failed: {}",
                args.join(" "),
                out.stderr.trim()
            )));
        }
    }
    status(ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::FakeReply;
    use crate::methods::call;
    use crate::methods::testing::{argv, ctx};
    use frameit_proto::Call;
    use serde_json::json;

    fn xenv() -> Vec<(String, String)> {
        vec![
            ("DISPLAY".into(), ":0".into()),
            ("XAUTHORITY".into(), "/home/kiosk/.Xauthority".into()),
        ]
    }

    #[tokio::test]
    async fn status_reads_xset_q_with_the_kiosk_x_env() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok("DPMS (Energy Star):\n  Monitor is Off\n"));
        let done = call(&c, Call::parse("display.status", json!({})).unwrap(), None).await;
        assert_eq!(done.result.unwrap(), json!({"on": false}));
        let rec = log.take();
        assert_eq!(rec[0].argv, argv(&["/usr/bin/xset", "q"]));
        assert_eq!(rec[0].env, xenv());
    }

    #[tokio::test]
    async fn set_on_and_off_run_the_legacy_sequence() {
        let (c, log, _dir) = ctx(|cmd| {
            if cmd.args == ["q"] {
                FakeReply::ok("  DPMS is Disabled\n")
            } else {
                FakeReply::ok("")
            }
        });
        let done = call(
            &c,
            Call::parse("display.set", json!({"on": true})).unwrap(),
            None,
        )
        .await;
        assert_eq!(done.result.unwrap(), json!({"on": true}));
        let rec = log.take();
        let argvs: Vec<_> = rec.iter().map(|r| r.argv.clone()).collect();
        assert_eq!(
            argvs,
            vec![
                argv(&["/usr/bin/xset", "dpms", "force", "on"]),
                argv(&["/usr/bin/xset", "-dpms"]),
                argv(&["/usr/bin/xset", "q"]),
            ]
        );
        assert!(rec.iter().all(|r| r.env == xenv() && r.stdin.is_none()));

        call(
            &c,
            Call::parse("display.set", json!({"on": false})).unwrap(),
            None,
        )
        .await
        .result
        .unwrap();
        assert_eq!(
            log.argvs(),
            vec![
                argv(&["/usr/bin/xset", "+dpms"]),
                argv(&["/usr/bin/xset", "dpms", "force", "off"]),
                argv(&["/usr/bin/xset", "q"]),
            ]
        );
    }

    #[tokio::test]
    async fn set_reports_a_failed_step() {
        let (c, log, _dir) = ctx(|_| FakeReply::exit(1, "", "unable to open display \":0\"\n"));
        let e = set(&c, false).await.unwrap_err();
        assert!(
            e.message.contains("unable to open display"),
            "{}",
            e.message
        );
        assert_eq!(log.take().len(), 1, "stops at the first failure");
    }

    #[test]
    fn on_detection() {
        assert!(is_on("  DPMS is Disabled"));
        assert!(is_on("DPMS is Enabled\n  Monitor is On"));
        assert!(!is_on("DPMS is Enabled\n  Monitor is Off"));
    }
}
