# frameit-agent

The FrameIT agent for the Pis: one static binary per architecture that dials
out to the FrameIT server over a WebSocket and answers a fixed set of methods
(system info, reboot, service restarts, apt, network and Wi-Fi, display power,
kiosk reload, self-update). It never listens on a port. The protocol is
**Contract 1** in issue #1 of this project (the v2 plan);
the message and method types live in `crates/frameit-proto`, shared with the
server.

## Build

`Dockerfile` cross-compiles it for `linux/amd64`, `linux/arm64` and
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

## Install on a Pi

For Raspberry Pi OS Lite or Debian, on arm64, armv7 or amd64. A Pi Zero or Pi 1
(ARMv6) is not supported. Create an enrollment token in the admin panel, then
download the installer, read it, and run it:

```sh
curl -fsSL http://your-server:5000/install.sh -o frameit-install.sh
sudo bash frameit-install.sh --server http://your-server:5000 --token <token>
```

Add `--user <username>` if the kiosk should not run as `pi`. The user must
exist and can't be root.

The installer installs X, openbox, Chromium and NetworkManager with apt, checks
the agent against the server's sha256, writes the files below, enrolls the frame
and starts both services.

A Pi that uses dhcpcd (Raspberry Pi OS before Bookworm) is switched to
NetworkManager, which interrupts the network. A cable comes back by
itself, with an address from DHCP: a static one in `dhcpcd.conf` isn't carried
over. Wi-Fi doesn't: NetworkManager doesn't read `wpa_supplicant.conf`. So the
installer stops before it changes anything or uses the token when such a Pi is
only on Wi-Fi and NetworkManager has no Wi-Fi profile that connects by itself.
Plug in a cable and run it again, then set up Wi-Fi with **Change WiFi** in the
frame's agent panel or with `sudo nmtui` before you unplug it. Or install
Bookworm or newer.

Running it again is safe and needs a new token. To keep a frame's id and
settings, create the token for that frame. On a Pi with a v1 install it stops
the old agent and removes its venv, `agent.py`, `requirements.txt`,
`agent.secret` and `/etc/frameit-agent.env`, and says so.

The checksum catches a damaged download, not a malicious server: whoever
controls the server, or a plain-HTTP connection to it, controls what is
installed. Use https beyond a trusted LAN.

`FRAMEIT_INSTALL_NO_SYSTEMD=1` skips every `systemctl` call, for containers.
`ci/installer_test.sh` tests the installer that way, and never belongs on a real
machine.

## Remove it from a Pi

Not while an upgrade is running: stopping the agent stops apt with it.

```sh
sudo systemctl disable --now frameit-ui frameit-agent
sudo rm -f /etc/systemd/system/frameit-ui.service /etc/systemd/system/frameit-agent.service
sudo systemctl daemon-reload
sudo rm -f /etc/sudoers.d/frameit-agent
sudo rm -f /usr/local/bin/frameit-kiosk.sh /usr/local/sbin/frameit-wifi-connect
sudo rm -rf /opt/frameit-agent /etc/frameit-agent /var/lib/frameit-agent
```

Then delete the frame in the admin panel, which also ends its credential. What
stays: the apt packages, NetworkManager as the network service, and the kiosk
user's membership of `tty`, `video` and `input`. The login prompt on the screen
is back after a reboot.

## Run

```sh
frameit-agent enroll --server https://frames.example --token <64 hex>   # once, from the installer
frameit-agent run                                                       # the systemd service
frameit-agent version                                                   # 2.0.0+<sha>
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
| `/etc/frameit-agent/apt.env` | 0644 | `DEBIAN_FRONTEND=noninteractive`, which sudo sets for every `apt-get` run through it (installer) |
| `/var/lib/frameit-agent/state.json` | 0600 | `agent_id`, `frame_id`, `secret`, `server_url` (enroll) |
| `/var/lib/frameit-agent/kiosk-url` | 0600 | the kiosk URL from `welcome`, one line |
| `/opt/frameit-agent/frameit-agent` | 0755 | the binary, replaced by `agent.update` |
| `/etc/sudoers.d/frameit-agent` | 0440 | the commands below, and nothing else (installer) |
| `/etc/systemd/system/frameit-{agent,ui}.service` | 0644 | the agent, and X with the kiosk (installer) |
| `/usr/local/bin/frameit-kiosk.sh` | 0755 | the X session: waits up to 60 s for `kiosk-url`, then opens it in Chromium (installer) |
| `/usr/local/sbin/frameit-wifi-connect` | 0755 | the Wi-Fi helper (installer) |

All of the agent's writes are atomic: a temp file in the same directory, then fsync and rename.

## Commands it runs

Only these, as argv with absolute paths and no shell (`src/exec.rs` enforces
the list). The sudo rules the installer writes must match them:

- `sudo -n /sbin/reboot`
- `sudo -n /usr/bin/apt-get update`
- `sudo -n /usr/bin/apt-get -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade -y`,
  with `DEBIAN_FRONTEND=noninteractive`. sudo takes the value from
  `/etc/frameit-agent/apt.env` and drops the caller's. The sudo rules must never
  keep the caller's value: debconf runs it as code, as root
- `sudo -n /usr/bin/systemctl restart frameit-ui|frameit-agent`
- `sudo -n /usr/local/sbin/frameit-wifi-connect <ssid>`, with the passphrase on
  stdin. The helper hands it to `nmcli` through a pipe, so it is in no process's
  arguments. It tries it on a profile in memory first, and saves it only once
  that has connected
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
