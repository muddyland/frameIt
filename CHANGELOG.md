# Changelog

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
