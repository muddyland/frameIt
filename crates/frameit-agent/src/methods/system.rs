//! `system.*` and `kiosk.reload`.

use std::fs;
use std::time::Duration;

use frameit_proto::{
    ErrorBody, KioskReloadResult, ServiceName, ServiceRestartResult, ServicesResult,
    SystemInfoResult,
};

use super::Ctx;
use crate::exec::{Cmd, SYSTEMCTL};

const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn info(ctx: &Ctx) -> Result<SystemInfoResult, ErrorBody> {
    let host = &ctx.host;
    let cpu_percent = cpu_percent(ctx).await;
    Ok(SystemInfoResult {
        hostname: hostname(),
        uptime_seconds: uptime_seconds(host),
        cpu_percent,
        ram_percent: ram_percent(host).unwrap_or(0.0),
        disk_percent: disk_percent(host).unwrap_or(0.0),
        cpu_temp: cpu_temp(host),
        version: crate::version::version(),
        arch: crate::version::arch(),
        os: os_name(host),
    })
}

pub fn hostname() -> String {
    nix::unistd::gethostname()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "unknown".into())
}

pub fn uptime_seconds(host: &super::Host) -> u64 {
    fs::read_to_string(host.path("proc/uptime"))
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map_or(0, |v| v.max(0.0) as u64)
}

/// `PRETTY_NAME` from os-release, as `hello.os` and `system.info.os`.
pub fn os_name(host: &super::Host) -> String {
    for rel in ["etc/os-release", "usr/lib/os-release"] {
        if let Ok(text) = fs::read_to_string(host.path(rel)) {
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
                    return v.trim().trim_matches('"').to_owned();
                }
            }
        }
    }
    "Linux".into()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Busy share of all CPU time over [`super::Host::cpu_sample`], from two
/// reads of `/proc/stat` (psutil's method).
async fn cpu_percent(ctx: &Ctx) -> f64 {
    let read = || -> Option<(u64, u64)> {
        let text = fs::read_to_string(ctx.host.path("proc/stat")).ok()?;
        let line = text.lines().find(|l| l.starts_with("cpu "))?;
        let v: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .take(8)
            .filter_map(|x| x.parse().ok())
            .collect();
        if v.len() < 5 {
            return None;
        }
        let idle = v[3] + v[4];
        Some((v.iter().sum(), idle))
    };
    let Some((t0, i0)) = read() else { return 0.0 };
    tokio::time::sleep(ctx.host.cpu_sample).await;
    let Some((t1, i1)) = read() else { return 0.0 };
    let (dt, di) = (t1.saturating_sub(t0), i1.saturating_sub(i0));
    if dt == 0 {
        return 0.0;
    }
    round1((dt.saturating_sub(di)) as f64 * 100.0 / dt as f64)
}

/// `(MemTotal - MemAvailable) / MemTotal`, psutil's `virtual_memory().percent`.
fn ram_percent(host: &super::Host) -> Option<f64> {
    let text = fs::read_to_string(host.path("proc/meminfo")).ok()?;
    let field = |name: &str| -> Option<f64> {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    };
    let total = field("MemTotal:")?;
    let avail = field("MemAvailable:")?;
    (total > 0.0).then(|| round1((total - avail) * 100.0 / total))
}

/// Used share of the root filesystem, as psutil computes it (used / (used +
/// available to unprivileged users)).
fn disk_percent(host: &super::Host) -> Option<f64> {
    let st = nix::sys::statvfs::statvfs(&host.root).ok()?;
    let frsize = st.fragment_size() as f64;
    let used = (st.blocks() as f64 - st.blocks_free() as f64) * frsize;
    let avail = st.blocks_available() as f64 * frsize;
    (used + avail > 0.0).then(|| round1(used * 100.0 / (used + avail)))
}

/// °C from the CPU's thermal zone: the one whose type names the CPU, else the
/// first zone. `None` when there is none (a VM, some x86 boards).
fn cpu_temp(host: &super::Host) -> Option<f64> {
    let base = host.path("sys/class/thermal");
    let mut zones: Vec<_> = fs::read_dir(&base)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("thermal_zone"))
        })
        .collect();
    zones.sort();
    let is_cpu = |p: &std::path::PathBuf| {
        fs::read_to_string(p.join("type")).is_ok_and(|t| {
            matches!(
                t.trim(),
                "cpu-thermal" | "cpu_thermal" | "x86_pkg_temp" | "coretemp"
            )
        })
    };
    let zone = zones.iter().find(|p| is_cpu(p)).or(zones.first())?;
    let milli: f64 = fs::read_to_string(zone.join("temp"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(round1(milli / 1000.0))
}

pub async fn services(ctx: &Ctx) -> Result<ServicesResult, ErrorBody> {
    let active = |name: ServiceName| async move {
        let out = ctx
            .exec
            .run(Cmd::new(
                SYSTEMCTL,
                &["is-active", name.as_str()],
                SYSTEMCTL_TIMEOUT,
            ))
            .await?;
        Ok::<_, ErrorBody>(out.success())
    };
    Ok(ServicesResult {
        frameit_agent: active(ServiceName::FrameitAgent).await?,
        frameit_ui: active(ServiceName::FrameitUi).await?,
    })
}

/// `sudo systemctl restart <name>`. Restarting `frameit-agent` stops this
/// process before systemctl returns, so that one reports `ok` as soon as the
/// restart was asked for; the connection runs it after sending the response
/// (see [`super::After::RestartAgent`]).
pub async fn restart(ctx: &Ctx, name: ServiceName) -> Result<ServiceRestartResult, ErrorBody> {
    let out = ctx.exec.run(restart_cmd(name)).await?;
    Ok(ServiceRestartResult {
        ok: out.success(),
        output: out.stderr,
    })
}

pub fn restart_cmd(name: ServiceName) -> Cmd {
    Cmd::sudo(&[SYSTEMCTL, "restart", name.as_str()], SYSTEMCTL_TIMEOUT)
}

pub async fn kiosk_reload(ctx: &Ctx) -> Result<KioskReloadResult, ErrorBody> {
    let out = ctx.exec.run(restart_cmd(ServiceName::FrameitUi)).await?;
    if !out.success() {
        tracing::warn!(code = out.code, stderr = %out.stderr.trim(), "restarting frameit-ui failed");
    }
    Ok(KioskReloadResult { ok: out.success() })
}

/// Restarts the kiosk after `kiosk-url` changed. Logged, never fatal.
pub async fn restart_kiosk(ctx: &Ctx) {
    match ctx.exec.run(restart_cmd(ServiceName::FrameitUi)).await {
        Ok(out) if out.success() => tracing::info!("kiosk URL changed; restarted frameit-ui"),
        Ok(out) => {
            tracing::warn!(code = out.code, stderr = %out.stderr.trim(), "restarting frameit-ui failed")
        }
        Err(e) => tracing::warn!(error = %e, "restarting frameit-ui failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::FakeReply;
    use crate::methods::testing::{argv, ctx};
    use crate::methods::{After, call};
    use frameit_proto::{Call, ErrorCode};
    use serde_json::json;

    fn write(root: &std::path::Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    #[tokio::test]
    async fn info_reads_the_host_files() {
        let (c, log, dir) = ctx(|_| FakeReply::ok(""));
        let r = dir.path();
        write(r, "proc/uptime", "12345.67 999.0\n");
        write(
            r,
            "proc/meminfo",
            "MemTotal:        1000 kB\nMemFree: 1 kB\nMemAvailable:     250 kB\n",
        );
        write(
            r,
            "proc/stat",
            "cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 1 2 3 4\n",
        );
        write(r, "sys/class/thermal/thermal_zone0/type", "acpitz\n");
        write(r, "sys/class/thermal/thermal_zone0/temp", "30000\n");
        write(r, "sys/class/thermal/thermal_zone1/type", "cpu-thermal\n");
        write(r, "sys/class/thermal/thermal_zone1/temp", "48312\n");
        write(
            r,
            "etc/os-release",
            "NAME=\"Debian\"\nPRETTY_NAME=\"Raspbian GNU/Linux 12 (bookworm)\"\n",
        );
        let done = call(&c, Call::parse("system.info", json!({})).unwrap(), None).await;
        let v: SystemInfoResult = serde_json::from_value(done.result.unwrap()).unwrap();
        assert_eq!(v.uptime_seconds, 12345);
        assert_eq!(v.ram_percent, 75.0);
        assert_eq!(v.cpu_temp, Some(48.3));
        assert_eq!(v.os, "Raspbian GNU/Linux 12 (bookworm)");
        assert_eq!(v.version, crate::version::version());
        assert!((0.0..=100.0).contains(&v.disk_percent));
        assert!(!v.hostname.is_empty());
        assert!(log.take().is_empty(), "system.info runs no commands");
    }

    #[tokio::test]
    async fn info_without_thermal_zone() {
        let (c, _log, _dir) = ctx(|_| FakeReply::ok(""));
        let v = info(&c).await.unwrap();
        assert_eq!(v.cpu_temp, None);
        assert_eq!(v.os, "Linux");
    }

    #[tokio::test]
    async fn services_asks_systemctl_without_sudo() {
        let (c, log, _dir) = ctx(|cmd| {
            if cmd.args[1] == "frameit-ui" {
                FakeReply::exit(3, "inactive\n", "")
            } else {
                FakeReply::ok("active\n")
            }
        });
        let done = call(&c, Call::parse("system.services", json!({})).unwrap(), None).await;
        assert_eq!(
            done.result.unwrap(),
            json!({"frameit-agent": true, "frameit-ui": false})
        );
        assert_eq!(
            log.argvs(),
            vec![
                argv(&["/usr/bin/systemctl", "is-active", "frameit-agent"]),
                argv(&["/usr/bin/systemctl", "is-active", "frameit-ui"]),
            ]
        );
    }

    #[tokio::test]
    async fn restart_ui_runs_sudo_and_reports_stderr() {
        let (c, log, _dir) = ctx(|_| FakeReply::exit(1, "", "Failed to restart\n"));
        let done = call(
            &c,
            Call::parse("system.service_restart", json!({"name": "frameit-ui"})).unwrap(),
            None,
        )
        .await;
        assert_eq!(
            done.result.unwrap(),
            json!({"ok": false, "output": "Failed to restart\n"})
        );
        assert_eq!(done.after, After::Nothing);
        assert_eq!(
            log.argvs(),
            vec![argv(&[
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/systemctl",
                "restart",
                "frameit-ui"
            ])]
        );
    }

    #[tokio::test]
    async fn restart_agent_replies_first() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        let done = call(
            &c,
            Call::parse("system.service_restart", json!({"name": "frameit-agent"})).unwrap(),
            None,
        )
        .await;
        assert_eq!(done.result.unwrap()["ok"], json!(true));
        assert_eq!(done.after, After::RestartAgent);
        assert!(log.take().is_empty(), "the restart runs after the response");
    }

    fn restart_call(name: &str) -> Call {
        Call::parse("system.service_restart", json!({"name": name})).unwrap()
    }

    #[tokio::test]
    async fn restart_agent_is_busy_while_apt_runs() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        let apt = c.try_apt().unwrap();
        let done = call(&c, restart_call("frameit-agent"), None).await;
        assert_eq!(done.result.unwrap_err().code, ErrorCode::Busy);
        assert_eq!(done.after, After::Nothing);
        assert!(log.take().is_empty(), "no systemctl");

        // The kiosk is another unit: restarting it can't touch apt.
        let done = call(&c, restart_call("frameit-ui"), None).await;
        assert_eq!(done.result.unwrap()["ok"], json!(true));
        assert_eq!(log.take().len(), 1);

        drop(apt);
        let done = call(&c, restart_call("frameit-agent"), None).await;
        assert_eq!(done.result.unwrap()["ok"], json!(true));
        assert_eq!(done.after, After::RestartAgent);
    }

    #[tokio::test]
    async fn a_restart_keeps_apt_out_for_good() {
        // Also when systemctl fails: the restart may still be queued.
        for code in [0, 1] {
            let (c, log, _dir) = ctx(move |_| FakeReply::exit(code, "", ""));
            let done = call(&c, restart_call("frameit-agent"), None).await;
            let apt = Call::parse("apt.upgrade", json!({})).unwrap();
            let busy = call(&c, apt.clone(), None).await;
            assert_eq!(busy.result.unwrap_err().code, ErrorCode::Busy);

            crate::methods::restart_self(&c, done.apt.unwrap()).await;
            assert_eq!(log.take().len(), 1, "only systemctl ran");
            // No apt is running, so the reason has to name the restart.
            let update = Call::parse(
                "agent.update",
                json!({"version": "2.0.1", "url": "/agent", "sha256": "0".repeat(64), "size": 1}),
            )
            .unwrap();
            for again in [apt, update, restart_call("frameit-agent")] {
                let method = again.method();
                let e = call(&c, again, None).await.result.unwrap_err();
                assert_eq!(e.code, ErrorCode::Busy, "{method}");
                assert!(e.message.contains("restarting"), "{method}: {}", e.message);
            }
            assert!(log.take().is_empty());
        }
    }

    #[tokio::test]
    async fn a_restart_that_never_ran_frees_apt() {
        // The connection died before the response was handled.
        let (c, _log, _dir) = ctx(|_| FakeReply::ok(""));
        let done = call(&c, restart_call("frameit-agent"), None).await;
        assert!(c.try_apt().is_none());
        drop(done);
        assert!(c.try_apt().is_some());
    }

    #[tokio::test]
    async fn restart_refuses_other_services() {
        assert!(Call::parse("system.service_restart", json!({"name": "ssh"})).is_err());
        assert!(
            Call::parse(
                "system.service_restart",
                json!({"name": "frameit-ui; reboot"})
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn kiosk_reload_restarts_the_ui() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        let done = call(&c, Call::parse("kiosk.reload", json!({})).unwrap(), None).await;
        assert_eq!(done.result.unwrap(), json!({"ok": true}));
        assert_eq!(
            log.argvs(),
            vec![argv(&[
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/systemctl",
                "restart",
                "frameit-ui"
            ])]
        );
    }

    #[tokio::test]
    async fn reboot_replies_then_reboots() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        let done = call(&c, Call::parse("system.reboot", json!({})).unwrap(), None).await;
        assert_eq!(
            done.result.unwrap(),
            json!({"message": "Rebooting in 2 seconds"})
        );
        assert_eq!(done.after, After::Reboot);
        assert!(log.take().is_empty());
        crate::methods::reboot(&c).await;
        assert_eq!(
            log.argvs(),
            vec![argv(&["/usr/bin/sudo", "-n", "/sbin/reboot"])]
        );
    }

    #[tokio::test]
    async fn exec_failures_become_errors() {
        let (c, _log, _dir) = ctx(|_| FakeReply {
            not_found: true,
            ..FakeReply::default()
        });
        let e = services(&c).await.unwrap_err();
        assert_eq!(e.code, frameit_proto::ErrorCode::Failed);
        let (c, _log, _dir) = ctx(|_| FakeReply {
            timeout: true,
            ..FakeReply::default()
        });
        let e = kiosk_reload(&c).await.unwrap_err();
        assert_eq!(e.code, frameit_proto::ErrorCode::Timeout);
    }
}
