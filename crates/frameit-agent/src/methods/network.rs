//! `network.status`, `wifi.scan`, `wifi.connect`.

use std::collections::BTreeSet;
use std::time::Duration;

use frameit_proto::{
    ErrorBody, Interface, NetworkStatusResult, WifiConnectParams, WifiConnectResult, WifiNetwork,
    WifiScanResult,
};

use super::{Ctx, failed};
use crate::exec::{Cmd, ExecError, IWGETID, NMCLI, WIFI_HELPER};

const QUERY_TIMEOUT: Duration = Duration::from_secs(15);
/// Under the server's 60 s for `wifi.connect`, so the agent answers first.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

pub async fn status(ctx: &Ctx) -> Result<NetworkStatusResult, ErrorBody> {
    Ok(NetworkStatusResult {
        hostname: super::system::hostname(),
        interfaces: interfaces(),
        ssid: ssid(ctx).await,
    })
}

/// IPv4 addresses of every non-loopback interface (as the legacy agent).
fn interfaces() -> Vec<Interface> {
    let Ok(addrs) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    addrs
        .filter(|a| !a.interface_name.starts_with("lo"))
        .filter_map(|a| {
            let ip = a.address.as_ref()?.as_sockaddr_in()?.ip();
            Some(Interface {
                name: a.interface_name,
                ip: ip.to_string(),
            })
        })
        .filter(|i| seen.insert((i.name.clone(), i.ip.clone())))
        .collect()
}

/// The connected SSID: `iwgetid -r`, or nmcli when iwgetid isn't installed.
async fn ssid(ctx: &Ctx) -> Option<String> {
    match ctx
        .exec
        .run(Cmd::new(IWGETID, &["-r"], QUERY_TIMEOUT))
        .await
    {
        Ok(out) => {
            let s = out.stdout.trim();
            (!s.is_empty()).then(|| s.to_owned())
        }
        Err(ExecError::NotFound(_)) => {
            let out = ctx
                .exec
                .run(Cmd::new(
                    NMCLI,
                    &["-t", "-f", "active,ssid", "dev", "wifi"],
                    QUERY_TIMEOUT,
                ))
                .await
                .ok()?;
            out.stdout
                .lines()
                .find_map(|l| l.strip_prefix("yes:"))
                .map(unescape_nmcli)
                .filter(|s| !s.is_empty())
        }
        Err(e) => {
            tracing::debug!(error = %e, "iwgetid failed");
            None
        }
    }
}

pub async fn wifi_scan(ctx: &Ctx) -> Result<WifiScanResult, ErrorBody> {
    let out = ctx
        .exec
        .run(Cmd::new(
            NMCLI,
            &["-t", "-f", "ssid,signal", "dev", "wifi", "list"],
            QUERY_TIMEOUT,
        ))
        .await?;
    if !out.success() {
        return Err(failed(first_line(&out.stderr, "nmcli failed")));
    }
    Ok(WifiScanResult {
        networks: parse_scan(&out.stdout),
    })
}

/// nmcli terse output: `ssid:signal`, with `:` and `\` in the SSID escaped as
/// `\:` and `\\`. Hidden networks (empty SSID) are skipped, and each SSID is
/// listed once with its strongest signal, strongest first.
fn parse_scan(text: &str) -> Vec<WifiNetwork> {
    let mut best: std::collections::BTreeMap<String, u8> = Default::default();
    for line in text.lines() {
        let Some((ssid, signal)) = split_last_field(line) else {
            continue;
        };
        let ssid = unescape_nmcli(ssid);
        if ssid.is_empty() {
            continue;
        }
        let signal = signal.trim().parse::<u8>().unwrap_or(0).min(100);
        let e = best.entry(ssid).or_insert(signal);
        *e = (*e).max(signal);
    }
    let mut v: Vec<WifiNetwork> = best
        .into_iter()
        .map(|(ssid, signal)| WifiNetwork { ssid, signal })
        .collect();
    v.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.ssid.cmp(&b.ssid)));
    v
}

/// Splits at the last unescaped `:`.
fn split_last_field(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == b':' {
            let backslashes = bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count();
            if backslashes % 2 == 0 {
                return Some((&line[..i], &line[i + 1..]));
            }
        }
    }
    None
}

fn unescape_nmcli(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `sudo frameit-wifi-connect <ssid>` with the passphrase on stdin, so it never
/// shows in the process table or the sudo log. The SSID is one argv element
/// (no shell), already checked for length and printable characters.
pub async fn wifi_connect(
    ctx: &Ctx,
    p: &WifiConnectParams,
) -> Result<WifiConnectResult, ErrorBody> {
    let cmd = Cmd::sudo(&[WIFI_HELPER], CONNECT_TIMEOUT)
        .arg(p.ssid.clone())
        .stdin(format!("{}\n", p.psk));
    let out = ctx.exec.run(cmd).await?;
    if !out.success() {
        let msg = if out.stderr.trim().is_empty() {
            out.stdout.trim()
        } else {
            out.stderr.trim()
        };
        return Err(failed(first_line(msg, "connection failed")));
    }
    Ok(WifiConnectResult {
        ok: true,
        output: out.stdout,
    })
}

fn first_line(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(500)
        .collect()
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
    async fn connect_passes_the_psk_on_stdin_only() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok("Device 'wlan0' successfully activated\n"));
        let params = json!({"ssid": "My Net: 5G", "psk": "s3cret pass"});
        let done = call(&c, Call::parse("wifi.connect", params).unwrap(), None).await;
        assert_eq!(
            done.result.unwrap(),
            json!({"ok": true, "output": "Device 'wlan0' successfully activated\n"})
        );
        let rec = log.take();
        assert_eq!(
            rec[0].argv,
            argv(&[
                "/usr/bin/sudo",
                "-n",
                "/usr/local/sbin/frameit-wifi-connect",
                "My Net: 5G"
            ])
        );
        assert_eq!(rec[0].stdin.as_deref(), Some("s3cret pass\n"));
        assert!(rec[0].argv.iter().all(|a| !a.contains("s3cret")));
    }

    #[tokio::test]
    async fn connect_open_network_sends_an_empty_line() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        call(
            &c,
            Call::parse("wifi.connect", json!({"ssid": "Cafe"})).unwrap(),
            None,
        )
        .await
        .result
        .unwrap();
        assert_eq!(log.take()[0].stdin.as_deref(), Some("\n"));
    }

    #[tokio::test]
    async fn connect_failure_reports_stderr_without_the_psk() {
        let (c, _log, _dir) =
            ctx(|_| FakeReply::exit(10, "", "Error: No network with SSID 'x' found.\n"));
        let e = call(
            &c,
            Call::parse("wifi.connect", json!({"ssid": "x", "psk": "pw"})).unwrap(),
            None,
        )
        .await
        .result
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Failed);
        assert_eq!(e.message, "Error: No network with SSID 'x' found.");
    }

    #[tokio::test]
    async fn bad_ssids_never_reach_exec() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok(""));
        for params in [
            json!({"ssid": ""}),
            json!({"ssid": "a\nb"}),
            json!({"ssid": "x".repeat(33)}),
        ] {
            assert!(Call::parse("wifi.connect", params).is_err());
        }
        drop(c);
        assert!(log.take().is_empty());
    }

    #[tokio::test]
    async fn scan_parses_nmcli() {
        let out = "Home:70\nHome:82\n:40\nCafe\\: Free:55\nback\\\\slash:10\nGarbage\n";
        let (c, log, _dir) = ctx(move |_| FakeReply::ok(out));
        let done = call(&c, Call::parse("wifi.scan", json!({})).unwrap(), None).await;
        assert_eq!(
            done.result.unwrap(),
            json!({"networks": [
                {"ssid": "Home", "signal": 82},
                {"ssid": "Cafe: Free", "signal": 55},
                {"ssid": "back\\slash", "signal": 10},
            ]})
        );
        assert_eq!(
            log.argvs(),
            vec![argv(&[
                "/usr/bin/nmcli",
                "-t",
                "-f",
                "ssid,signal",
                "dev",
                "wifi",
                "list"
            ])]
        );
    }

    #[tokio::test]
    async fn status_uses_iwgetid() {
        let (c, log, _dir) = ctx(|_| FakeReply::ok("HomeNet\n"));
        let done = call(&c, Call::parse("network.status", json!({})).unwrap(), None).await;
        let v: NetworkStatusResult = serde_json::from_value(done.result.unwrap()).unwrap();
        assert_eq!(v.ssid.as_deref(), Some("HomeNet"));
        assert!(v.interfaces.iter().all(|i| !i.name.starts_with("lo")));
        assert_eq!(log.argvs(), vec![argv(&["/sbin/iwgetid", "-r"])]);
    }

    #[tokio::test]
    async fn status_falls_back_to_nmcli() {
        let (c, log, _dir) = ctx(|cmd| {
            if cmd.program == IWGETID {
                FakeReply {
                    not_found: true,
                    ..FakeReply::default()
                }
            } else {
                FakeReply::ok("no:Other\nyes:Home\\:Net\n")
            }
        });
        let v = status(&c).await.unwrap();
        assert_eq!(v.ssid.as_deref(), Some("Home:Net"));
        assert_eq!(
            log.argvs(),
            vec![
                argv(&["/sbin/iwgetid", "-r"]),
                argv(&["/usr/bin/nmcli", "-t", "-f", "active,ssid", "dev", "wifi"])
            ]
        );
    }

    #[tokio::test]
    async fn status_without_wifi() {
        let (c, _log, _dir) = ctx(|_| FakeReply::exit(255, "", ""));
        assert_eq!(status(&c).await.unwrap().ssid, None);
    }
}
