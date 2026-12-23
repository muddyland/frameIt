# frameit-agent

The FrameIT agent for the Pis: one static binary per architecture that dials
out to the FrameIT server over a WebSocket and answers a fixed set of methods
(system info, reboot, service restarts, apt, network and Wi-Fi, display power,
kiosk reload, self-update). It never listens on a port. The protocol is
**Contract 1** in issue #1 of this project (the v2 plan);
the message and method types live in `crates/frameit-proto`, shared with the
server.

## Build

`Dockerfile.v2` cross-compiles it for `linux/amd64`, `linux/arm64` and
`linux/arm` (armv7, 32-bit Pi OS) with cargo-zigbuild and bundles all three
into the server image, which serves them to the installer and to updates.
Locally:

```sh
cargo test -p frameit-agent -p frameit-proto
cargo build --release -p frameit-agent
```

TLS is rustls (ring) with the webpki roots. No OpenSSL or native-tls. If
`SSL_CERT_FILE` names a PEM file, its certificates are trusted as well, for a
server behind a private CA.

## Run

```sh
frameit-agent enroll --server https://frames.example --token <64 hex>   # once, from the installer
frameit-agent run                                                       # the systemd service
frameit-agent version                                                   # 2.0.0-dev+<sha>
```

`enroll`, `run` and `version` all take `--config-dir DIR` (default
`/etc/frameit-agent`) and `--state-dir DIR` (default `/var/lib/frameit-agent`).
Point both at a temp dir to run it unprivileged. `RUST_LOG=debug` turns up the
logging, which goes to stderr (journald).

On a rejected credential (HTTP 401 or close 4401) it logs "credential rejected,
re-enroll this frame" and retries every 5 minutes. It never deletes its state;
re-running `enroll` rewrites it and the running agent picks it up. If it now
names another server, the agent exits at its next reconnect so systemd starts it
afresh. While apt runs it waits for apt to finish first, and is connected to
neither server until then.

## Files

| Path | Mode | What |
|---|---|---|
| `/etc/frameit-agent/config.toml` | 0644 | `server_url`, `kiosk_user` (installer) |
| `/var/lib/frameit-agent/state.json` | 0600 | `agent_id`, `frame_id`, `secret`, `server_url` (enroll) |
| `/var/lib/frameit-agent/kiosk-url` | 0600 | the kiosk URL from `welcome`, one line |
| `/opt/frameit-agent/frameit-agent` | 0755 | the binary, replaced by `agent.update` |

All writes are atomic: a temp file in the same directory, then fsync and rename.

## Commands it runs

Only these, as argv with absolute paths and no shell (`src/exec.rs` enforces
the list). The sudo rules the installer writes must match them:

- `sudo -n /sbin/reboot`
- `sudo -n /usr/bin/apt-get update`
- `sudo -n /usr/bin/apt-get -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade -y`,
  with `DEBIAN_FRONTEND=noninteractive` (the sudo rules must keep that variable
  for `apt-get`)
- `sudo -n /usr/bin/systemctl restart frameit-ui|frameit-agent`
- `sudo -n /usr/local/sbin/frameit-wifi-connect <ssid>`, with the passphrase on stdin
- without sudo: `/usr/bin/systemctl is-active <unit>`, `/sbin/iwgetid -r`,
  `/usr/bin/nmcli -t ...`, `/usr/bin/xset ...` (`DISPLAY=:0`, the kiosk user's
  `XAUTHORITY`)

A command that runs into its timeout gets SIGTERM (sudo relays it), 5 seconds
to finish, then SIGKILL. apt is the exception: it has no timeout and the agent
never signals it. Until it exits, further `apt.*` and `agent.update` requests
are answered `busy`, and so is `system.service_restart` of `frameit-agent`:
systemd would stop apt along with the agent. Restarting `frameit-ui` stays
allowed. After an agent restart that failed or timed out, the same requests stay
`busy` until the agent process is restarted or the Pi reboots. A crash of the
agent, or a `systemctl restart frameit-agent` by hand, is not guarded.
