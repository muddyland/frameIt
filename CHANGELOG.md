# Changelog

## Unreleased

**Operator action:** copy `frameit-v2.db` before you upgrade, with the server
stopped. This version adds to the database, and an older server doesn't start on it
any more: going back needs that copy.

### New

- Single sign-on with an OpenID Connect provider, set up under **Settings → Single sign-on** (see [Single sign-on](README.md#single-sign-on) in the README). It is off by default, and nobody gets in until you allow a user or a group. Everybody you allow is an administrator. The password keeps working
- `SSL_CERT_FILE` names CA certificates to trust besides the public ones, for a provider behind a private CA

### Fixed

- Two servers started together on an empty `config` directory use the same `secret.key`. Each could make its own, and admin sessions and frame tokens from the one that was overwritten stopped working at the next restart
- A new passphrase for a Wi-Fi network the Pi already knows now works on Debian 13 (NetworkManager 1.52), which refused it with `key-mgmt: property is missing`
- A Wi-Fi profile with no `mode` line is recognised as a known network now, instead of being replaced by a second profile beside it
- A mistyped Wi-Fi passphrase no longer replaces the one the Pi had for that network
- The Pi installer no longer takes a Pi offline that uses dhcpcd (Raspberry Pi OS before Bookworm) and is only on Wi-Fi. It stops before it changes anything, and says what to do

### Security

- The Wi-Fi helper on the Pi no longer puts the passphrase in `nmcli`'s arguments, where every local account could read it while the Pi connected. **Operator action:** an agent update doesn't replace the helper. Run the installer again on each Pi, with a token from **Re-enroll this frame**

## 2.0.0 — Rust server, Vue web app, Rust agent

**Operator action:** upgrading from v1 needs the v2 installer run on every Pi
(see [Upgrading from v1](README.md#upgrading-from-v1) in the README), and a
reverse proxy in front of the server needs the WebSocket headers from the
README's [Reverse proxy (nginx)](README.md#reverse-proxy-nginx) section, or no
agent can connect.

### New

- A Rust server: one static binary with the admin and kiosk pages embedded, and one SQLite file
- A new admin UI and kiosk page in Vue
- A Rust agent: one static binary for arm64, armv7 and amd64. It dials out to the server over a WebSocket and listens on no port
- API tokens for scripts and integrations. The Home Assistant integration (2.1.0 or newer) uses one instead of the admin password
- **Preview** on every frame opens its kiosk page in a new tab. Posters open in full, and trailers play, from their libraries
- **Re-enroll this frame**: reinstall a Pi and keep the frame's id, name and settings
- v1's database is imported on the first start, without changing v1's file. `import-legacy --dry-run` shows what would be imported

### Changed

- Same volumes, same `secret.key`, same uid (10001) as v1. The database is a new file, `frameit-v2.db`
- Commands, settings and now-playing changes are pushed to the frames instead of polled for
- Passwords are hashed with argon2id. A v1 password still signs in, and is rehashed then
- The image is built for amd64 and arm64. Python is in it only for yt-dlp

### Removed

- The Python server and agent. Their last commit is `f444a2f`
- Port 5001 on the Pi
- The strict-mode switches: agent and frame credentials are always required
- Preview frames made with `?bypass_install=1`. **Preview** replaces them, without adding a frame
- The **Frame Command Poll** setting

### Security

- The server no longer connects to the Pis, and an agent runs only a fixed list of commands, without a shell
- The kiosk takes its frame token out of the address once it has read it
- A Content-Security-Policy without `'unsafe-inline'` on every page
- yt-dlp runs with a fixed command line and environment, and is stopped when it takes too long or too much space
