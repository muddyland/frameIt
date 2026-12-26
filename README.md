# FrameIT

FrameIT turns a Raspberry Pi and a monitor into a self-updating movie poster display. It cycles through poster images and trailers, managed from a web-based admin panel. Multiple frames can be managed from a single server, each with its own rotation, content schedule, and pinned item.

![My Frame](https://cdn.mudhut.social/media_attachments/files/113/462/298/824/058/125/original/29ae776333bc73b9.jpeg)

---

## Features

- Upload and manage movie poster images with custom banner text above and below
- Add YouTube trailers; the server downloads and caches them, and the kiosk plays the cached copy
- Multiple frames, each independently configurable (rotation, interval, content pool or pinned item)
- Now playing: Home Assistant can push what is playing, with album art, to frames that opt in
- Per-frame agent for remote Pi management: system info, reboot, service restarts, `apt update`/`apt upgrade` with streamed output, network and Wi-Fi config, display power, kiosk reload, self-update
- Token-based agent enrollment with a one-command installer
- Agent update from the server — push a new agent build without touching the Pi
- API tokens for scripts and integrations
- A single admin account, created on first visit; no config files needed
- Optional single sign-on with an OpenID Connect provider, set up in the admin UI

---

## Architecture

```
      FrameIT server                            Raspberry Pi
┌───────────────────────────────┐        ┌───────────────────────────────┐
│  Rust server, SQLite          │        │                               │
│  admin and kiosk pages        │◄───────│  frameit-agent                │
│  embedded in one binary       │  WS    │  dials out over WebSocket     │
│                               │◄───────│  /api/agents/ws; listens on   │
│                               │ HTTPS  │  no port                      │
│                               │        │                               │
│                               │◄───────│  Chromium kiosk               │
└───────────────────────────────┘        │  loads the /kiosk/ page and   │
                                         │  the /api/kiosk/{id}/events   │
                                         │  stream                       │
                                         └───────────────────────────────┘
```

Both connections go from the Pi to the server; the server never dials the Pi. The agent registers with the server using a one-time token, then keeps one WebSocket connection open (`/api/agents/ws`) and answers management commands pushed over it — it listens on no port. The kiosk is a Chromium window that loads the server's kiosk page and subscribes to its event stream; commands and now-playing updates arrive over that stream, not by polling.

The server can run anywhere — a spare Pi, a home server, or a VPS. It needs internet access to download trailers with yt-dlp. The Pi does not need internet access once its trailers are cached: it needs the server, DNS, a time server and an apt mirror.

---

## Hardware

### Screen
A 15" portable monitor in a custom wood frame. Portable monitors are available on Amazon at reasonable prices. 180° HDMI and USB-C adapters keep the cables tidy inside the frame. The screen is powered via a 12V-to-5V step-down supply — useful for long wall runs where voltage drop on USB power is a concern.

### Raspberry Pi
A Raspberry Pi 3B+ with a 64GB microSD card, also powered by a 12V-to-5V step-down. A Pi 4 or Pi Zero 2W will work as well.

Supported architectures are arm64, armv7 and amd64. A Pi Zero (first generation) or Pi 1 (ARMv6) is not supported.

---

## Server installation

### Docker

The `Dockerfile` builds the server image. It needs BuildKit (Docker 23 or newer):

```bash
docker build -t frameit .
```

The image runs as uid 10001 and keeps its data in `/frameit/config`, `/frameit/images` and `/frameit/videos` (declared as volumes), so host directories mounted there must belong to uid 10001. A compose example:

```yaml
services:
  frameit:
    image: frameit
    ports:
      - "5000:5000"
    volumes:
      - ./data/config:/frameit/config
      - ./data/images:/frameit/images
      - ./data/videos:/frameit/videos
    read_only: true
    tmpfs:
      - /tmp
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    init: true
    restart: unless-stopped
```

`init: true` reaps helpers of a killed trailer download; `read_only: true` plus the tmpfs `/tmp` keeps the root filesystem unwritable.

On first visit to `/admin/` you will be prompted to create the admin account. No config file needed.

#### Hardened base image

By default the image builds on `python:3.14-slim` (Python is in the runtime image only for yt-dlp). It can instead be built on a [Docker Hardened Image](https://docs.docker.com/dhi/), which has no shell and no package manager, by pointing the two build args at a matching DHI pair — the `-dev` variant to build in, its runtime sibling to ship:

```bash
docker build \
  --build-arg PYTHON_BUILDER_IMAGE=dhi/python:3.14-debian13-dev \
  --build-arg PYTHON_RUNTIME_IMAGE=dhi/python:3.14-debian13 \
  -t frameit .
```

Use the `debian13` variants: ffmpeg is installed from Debian's packages in the build stage and copied across with the libraries it needs, so both stages have to be glibc. In CI, `USE_DHI=true` does the same.

On the hardened image `docker exec <container> sh` fails, because there is no shell. Use `docker debug <container>` for an interactive shell.

### Without Docker

The web app is embedded in the server binary, so build it first:

```bash
cd web && npm ci && npm run build && cd ..
cargo build --release -p frameit-server
```

Run the binary under systemd. An example unit:

```ini
[Unit]
Description=FrameIT Server
After=network.target

[Service]
User=frameit
WorkingDirectory=/var/lib/frameit
EnvironmentFile=/etc/frameit.env
ExecStart=/usr/local/bin/frameit-server serve
Restart=always

[Install]
WantedBy=multi-user.target
```

`yt-dlp`, `deno` and `ffmpeg` must be installed; their paths are set with `YTDLP_BIN`, `DENO_BIN` and `FFMPEG_BIN` in the environment file. The server also looks for agent builds in `AGENT_BIN_DIR` (default `/app/agent-bin`, which only exists in the Docker image); without it the server has no agent to offer to the Pis, so the image is the easier way.

All environment variables, with defaults and meanings: [crates/frameit-server/README.md](crates/frameit-server/README.md). The three that matter most in a deployment:

- `TRUSTED_PROXY_HOPS` — reverse proxies in front of the server; set to `0` when the server is exposed directly, so a client cannot forge `X-Forwarded-For`
- `FORCE_HTTPS` — `Secure` on the session cookie and HSTS; only when actually served over HTTPS
- `MAX_UPLOAD_MB` — the poster upload cap, 16 by default

**Upgrading an existing v1 install?** See [Upgrading from v1](#upgrading-from-v1).

---

## Reverse proxy (nginx)

A complete HTTPS server block. The `map` goes at `http` level, outside any `server` block:

```nginx
# http level
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      '';
}

server {
    listen 443 ssl;
    server_name your-server;
    ssl_certificate     /path/to/fullchain.pem;
    ssl_certificate_key /path/to/privkey.pem;

    # nginx's own default body limit is 1 MB and would refuse larger
    # posters; the server itself stops at 16 MB (MAX_UPLOAD_MB).
    client_max_body_size 20m;

    location / {
        proxy_pass http://127.0.0.1:5000;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        # apt upgrade and the kiosk event stream are long-lived.
        proxy_read_timeout 1h;
    }
}
```

- **Without the `Upgrade` and `Connection` headers no agent can connect**: the agent's WebSocket handshake is not upgraded and fails.
- **`client_max_body_size`**: nginx's default 1 MB limit refuses larger poster uploads before they reach the server. 20m leaves headroom over the server's own 16 MB cap (`MAX_UPLOAD_MB`).
- **Buffering**: the server sends `X-Accel-Buffering: no` on its streams (the kiosk event stream and the apt output), which nginx follows, so they stream through as-is. Another proxy may not: switch response buffering off there for `/api/kiosk/` and `/api/frames/` (the apt output).

---

## Set up a Pi

Flash a Pi with **Raspberry Pi OS Lite** using the Raspberry Pi Imager. Enable SSH and configure your user in the imager, then boot and SSH in.

In the FrameIT admin UI, go to **Frames** and click **Add frame**. That gives you a token and the install command. Download the installer, read it, then run it:

```bash
curl -fsSL http://your-server:5000/install.sh -o frameit-install.sh
sudo bash frameit-install.sh \
  --server http://your-server:5000 \
  --token <your-token>
```

If your Pi user is not `pi` — the installer's default — pass `--user <username>`:

```bash
sudo bash frameit-install.sh \
  --server http://your-server:5000 \
  --token <your-token> \
  --user myuser
```

The token is valid for 24 hours and works once. The script is downloaded and run as two steps rather than piped into `sudo bash`, so you can read it first and keep a copy of what actually ran. Serve the server over HTTPS if it is reachable beyond a trusted LAN — the installer and the agent's self-update both fetch code over this connection.

The installer will:

- Install X, openbox, Chromium and NetworkManager with apt
- Download the agent for the Pi's architecture and check it against the server's checksum
- Write the config, the sudo rules and the systemd units
- Enroll the frame with the server
- Start the `frameit-agent` and `frameit-ui` services

No reboot is needed: the installer enables and restarts both services itself, and the kiosk comes up with `frameit-ui`.

On a Pi that still uses dhcpcd (Raspberry Pi OS before Bookworm), the installer switches to NetworkManager, which doesn't take over the old Wi-Fi settings. If such a Pi is only on Wi-Fi, the installer stops before it changes anything and says what to do: use a network cable for the install and set up Wi-Fi afterwards, or install Bookworm or newer first.

The files it writes, the sudo rules and how to remove the agent again: [crates/frameit-agent/README.md](crates/frameit-agent/README.md).

### Display orientation

Rotation is configured per-frame from the admin panel (0°, 90°, 180°, 270°). Portrait mode is applied in software — no need to change anything on the Pi itself.

---

## Admin UI

| Page | What it is for |
|------|----------------|
| Setup | First visit only: creates the one admin account |
| Sign in | Login; rate-limited with lockout. With single sign-on on, also a button for the provider |
| Dashboard | Frames online/offline, agent status, recent activity |
| Posters | Upload posters, view them in full, set the banner text above and below, manage the rotation pool |
| Trailers | Add YouTube trailers by URL or video ID and play them; the download is queued at once |
| Frames | **Add frame** (token and install command), **Configure** and **Agent** per frame, **Re-enroll this frame**, delete, and the list of enrollment tokens |
| Settings | **New frames** (defaults), **Content** (default poster text, pool order, trailer mix), **Now Playing**, **API tokens**, **Single sign-on**, **System** (dashboard auto-refresh, activity log retention, password) |

Each registered frame has two buttons:

- **Configure** — display name, rotation (0°/90°/180°/270°), interval, content (pool or pinned item), and whether the frame shows "Now Playing" album art
- **Agent** (enabled once the agent is installed) — system info, services, display on/off, kiosk reload, `apt update`/`apt upgrade` with live streamed output, reboot, agent self-update, network / Wi-Fi config

**Preview** opens what a frame shows in a new tab, upright whatever the frame's rotation. It takes a turn in that frame's rotation, so the dashboard then lists what the preview showed last. A trailer that isn't cached yet appears as a picture.

Commands reach the frames over the server's event stream, so **Next**, **Refresh** and now-playing artwork land without the frame asking for them.

---

## Single sign-on

People can sign in to the admin pages with an OpenID Connect provider. The password always keeps working next to it.

At the provider, create a client for the authorization code flow:

- **Redirect URL**: `<public URL>/api/auth/oidc/callback`. The settings page shows it, with a copy button.
- **Client type**: confidential (with a client secret), or public (PKCE only).
- **PKCE**: S256. FrameIT always sends it, so it can be required.
- **ID token signature**: RS256, RS384, RS512, PS256, PS384, PS512, ES256, ES384 or EdDSA with Ed25519. HS256 is not accepted.

Then open **Settings → Single sign-on** in FrameIT:

1. Enter the issuer URL (`https` only), the client ID and the client secret. Leave the secret empty for a public client.
2. Enter the public URL, the address people open FrameIT with, for example `https://frames.example.com`.
3. Choose **Test**. It reads the provider's discovery document and keys, and says what is wrong. It doesn't check the client ID, the secret or the redirect URL; only a real sign-in does.
4. Add who may sign in, one per line. **With both lists empty, nobody can.**
   - **Allowed users**: an e-mail address the provider marks as verified (`email_verified`), or a subject (`sub`). User names don't count, because people can often change their own.
   - **Allowed groups**: a name from the `groups` claim, exactly as the provider sends it. Some providers send it only with the scope `groups`, and some send `name@domain`.
5. Switch it on and save. No restart is needed.

Everybody you allow has the same full admin rights as the password. When somebody is refused, the server's log has their `sub`, verified address and groups, which is what to put on the lists.

A provider with a certificate from a private CA: set `SSL_CERT_FILE` to a PEM file with the CA's certificate, in a path the server can read, and restart. The public CAs stay trusted.

---

## Home Assistant

The separate FrameIT integration for Home Assistant needs version 2.1.0 or newer to work with this server, and it authenticates with an API token from **Settings → API tokens**. The token is shown once, at creation, and has full admin rights.

The now-playing webhook keeps its own token: **Settings → Now Playing** generates it and shows it once; a new one replaces the old one at once. Frames with "Show "Now Playing" album art" switched on display what the integration reports.

---

## Security model

FrameIT is built for a trusted LAN. It is not hardened against a hostile network, and the server should not be exposed to the internet without a reverse proxy terminating TLS and, ideally, an authenticating layer in front.

What it does do:

| | |
|---|---|
| Admin session | Signed cookie, `HttpOnly`, `SameSite=Lax`, bound to the password: changing the password signs out every other session |
| Single sign-on | Off by default, and closed until a user or group is allowed. Authorization code flow with PKCE, `state` and `nonce`, each good for one sign-in in the browser that started it. A session lasts a day, and ends at once when its user is taken off the list or single sign-on is switched off |
| Client secret | Encrypted in the database with a key derived from `secret.key`, and never shown again |
| Admin API | CSRF token required on every state-changing request |
| Login | Rate-limited with lockout; 8-character minimum password, hashed with argon2id |
| Agents | Per-frame credential issued at enrollment, compared in constant time; one connection per frame |
| Agent updates | Downloads are verified against a server-published SHA-256 before being applied |
| Agent commands | The server runs a fixed set of methods and validates params with the same code the agent uses |
| Frames | Content endpoints accept a per-frame token derived from the server key |
| Uploads | Verified by magic bytes and size-capped |
| Pi sudo | Limited to a fixed set of commands plus one fixed-arity Wi-Fi helper |
| Headers | `X-Content-Type-Options`, `Referrer-Policy`, `X-Frame-Options` and a Content-Security-Policy on every response; HSTS with `FORCE_HTTPS` |

Things worth knowing:

- **The agent's traffic is only as private as the connection.** The credential is protected against guessing but not against sniffing, and the installer and agent updates fetch code over the same connection. Keep frames on a network you trust, and use https beyond a trusted LAN.
- **FrameIT hears about changes at the sign-in provider only at the next sign-in.** Somebody who is removed there, or leaves a group, stays signed in for up to a day. Take them off the list in FrameIT to end it at once.
- **An API token belongs to nobody.** One that somebody created keeps working after they lose access; revoke it under **Settings → API tokens**.
- **A copy of the whole `config` directory contains everything**, the client secret included: `secret.key` is next to the database.
- **There are no "strict mode" switches any more.** v2 always requires agent and frame credentials; there is nothing to turn on after an upgrade.

---

## Upgrading from v1

v2 is a new server and a new agent for the Pis. It uses the same volumes and the
same `secret.key` as v1. On its first start it copies v1's database, `frameit.db`,
into its own, `frameit-v2.db`. It never changes `frameit.db`, so you can go back.

You need a few minutes per Pi. A frame shows nothing new from the moment v1 stops
until the installer has run on its Pi.

### 1. Bring v1 up to date

The import reads the database of the newest v1. If yours is older, start the
newest v1 once: it updates the database. Otherwise the import stops with a
message that says so, and changes nothing.

The newest v1 is the last commit that still has v1, `f444a2f`:

```bash
git checkout f444a2f && docker build -t frameit:v1 .
```

Run that image once, then continue. That same `frameit:v1` image is the one to
go back to (see [Going back to v1](#going-back-to-v1) below).

### 2. Stop v1 and back up

Stop the v1 container and leave it stopped: what v1 writes after the import isn't
in v2. The import doesn't run while v1 has the database open.

Then copy all three volumes: `config` (the database and `secret.key`), `images`
and `videos`. The import also makes a backup of the database, but not of the
pictures, and only next to the original.

```bash
docker compose stop
sudo cp -a /path/to/your/frameit/data /path/to/your/frameit/data-v1
```

### 3. Look at what will be imported (optional)

This changes nothing:

```bash
docker run --rm -v /path/to/config:/frameit/config <v2 image> import-legacy --dry-run
```

`<v2 image>` is the image you built in [Server installation](#server-installation)
(`frameit`, or whatever you tagged it).

`docker run` starts the image as uid 10001, which owns the files of a v1
container. Lines that begin with `warning:` are about things that will be
different in v2.

### 4. Deploy v2

Change the image to v2, keep the volumes, and start it. The log says what was
imported, and so does the file `IMPORTED_FROM_V1` next to the database.

| | |
|---|---|
| Admin user and password | Kept |
| Settings | Kept, except the three security switches: v2 always requires what they turned on |
| Posters and trailers | Kept, with the videos that are cached already |
| Frames | Name, rotation, interval, content, pinned item and *show now playing* |
| Now playing | Kept, with its token: Home Assistant's updates are still accepted |
| History | The last 30 days |
| Registration tokens and agent credentials | Not imported: the v2 agent gets its own |

If the import fails, the server says why and exits. It hasn't changed anything
then, and tries again on the next start.

If a reverse proxy sits in front of the server, it needs the WebSocket headers
from [Reverse proxy (nginx)](#reverse-proxy-nginx) before the agents can
connect.

### 5. Sign in

Use the same user name and password as before.

### 6. Run the installer on every Pi

The frames are listed, but without an agent, until the v2 installer has run on
their Pi. In the admin UI, open **Frames**. For each frame, open the menu (⋮),
choose **Re-enroll this frame** and generate a token. The frame then keeps its id,
name and settings. A token from **Add frame** makes a new frame instead.

The same through the API, with an API token from `POST /api/api-tokens`.
`GET /api/frames` lists the ids.

```bash
curl -X POST https://your-server/api/enrollment-tokens \
  -H "Authorization: Bearer $FRAMEIT_API_TOKEN" \
  -H "Content-Type: application/json" -d '{"frame_id": 1}'
```

Run the install command (`install_command` in the API's answer) on the frame's Pi within 24 hours. If the Pi's user is not `pi`, add `--user <username>` to the command.

### 7. Update the Home Assistant integration

The integration must be version 2.1.0 or newer, and it gets an API token: open
**Settings → Devices & Services → FrameIT → Configure** in Home Assistant and
paste a token from **Settings → API tokens** in the FrameIT admin UI. The token
is shown once. v2 doesn't accept the user name and password there any more. The
now-playing token is kept, so artwork keeps flowing once the integration is
configured.

### Going back to v1

1. Stop v2.
2. Start the `frameit:v1` image again, on the same volumes. `frameit.db` is as v1 left it.
   If you need the backup instead, copy `frameit.db.v1-backup-<time>` over
   `frameit.db`. If there is a `frameit.db.v1-backup-<time>-wal`, copy that over
   `frameit.db-wal`; if not, delete `frameit.db-wal`. Delete `frameit.db-shm`.
3. Run the v1 installer on every Pi that already has the v2 agent, with a token
   from v1.

Changes made in v2 aren't in v1. Posters and trailers that were deleted in v2 are
still listed there, but their files are gone: restore `images` and `videos` from
your own backup.

### Importing again

The import runs only while there is no `frameit-v2.db`. To start over, stop v2,
delete `frameit-v2.db` (everything done in v2 is lost) and start it again.
`IMPORTED_FROM_V1` is only information, deleting it does nothing.

Once you are sure that you stay with v2, you can delete `frameit.db`,
`frameit.db-wal`, `frameit.db-shm` and the `frameit.db.v1-backup-*` files. They
contain v1's agent credentials and password hash, and the now-playing token in
plain text. v2 still accepts that token. To end it, choose **Regenerate token**
under **Settings**, **Now Playing**, and enter the new token in Home Assistant.

Delete the copy from step 2, `/path/to/your/frameit/data-v1`, too. It holds the
same database, and `secret.key`, which v2 still uses: every frame's token is
derived from it, and **Regenerate token** doesn't change that. Keep the
`secret.key` in `config`: v2 needs it.

---

## Development

Repo layout:

```
crates/frameit-server   the Rust server: HTTP API, agent hub, embedded web app
crates/frameit-agent    the Rust agent for the Pis
crates/frameit-proto    the message and method types shared by server and agent
web/                    the Vue apps: admin and kiosk (built into the server binary)
ci/                     CI definitions and test scripts
tools/legacy/           makes the v1 database that the import test uses
```

Rust checks, as CI runs them (`ci/rust.yml`):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Web checks, as CI runs them (`ci/web.yml`):

```bash
cd web
npm ci --no-audit --no-fund
npm run lint
npm run typecheck
npm test
npm run build
```

The build produces `dist/admin/index.html` and `dist/kiosk/index.html`, which
the server embeds.

---

## License

MIT. Do what you want with it.

---

## A note on AI

This project was built with help from Claude (Anthropic's AI assistant). Writing software solo, with limited time, is hard. AI assistance made it possible to move faster, think through architecture decisions, catch bugs early, and build things that would otherwise have sat on the backlog indefinitely.

I think that's a good thing. AI used responsibly — as a collaborator, not a replacement for judgement — is genuinely useful for people building real things in the real world. Side projects, small teams, busy lives: AI helps close that gap between what you can imagine and what you can actually ship.

If you use this project, feel free to do the same.
