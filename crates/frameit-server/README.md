# frameit-server

The FrameIT server: the HTTP API, the admin and kiosk web apps (embedded in
the binary), and the agent hub. One static binary, one SQLite file.

```
frameit-server [serve]     # run the server (default)
frameit-server version     # print <version>+<git sha>
frameit-server healthcheck # GET /api/healthz on the local server; exit 0 if healthy
frameit-server import-legacy --dry-run # print what the first start would import from v1
```

## Configuration

All from the environment, validated once at start. A bad value stops the
server with a message naming the variable and **exit code 2**. Empty counts as
unset.

| Variable | Default | Meaning |
|---|---|---|
| `FRAMEIT_BIND` | `0.0.0.0:5000` | Listen address. |
| `DATA_DIR` | `./config` | Database (`frameit-v2.db`) and `secret.key`. Created if missing. The image's working directory is `/frameit`, so this is the `/frameit/config` volume, as in v1. |
| `IMAGES_DIR` | `./images` | Poster and now-playing artwork. Created if missing. |
| `VIDEOS_DIR` | `./videos` | Cached trailers. Created if missing. |
| `AGENT_BIN_DIR` | `/app/agent-bin` | The agent builds this server offers: `VERSION`, `SHA256SUMS` and `frameit-agent-linux-{amd64,arm64,arm}`, as the image has them. Read once at start. Missing: the server starts with no agent to offer. |
| `SECRET_KEY` | unset | Signs admin sessions and derives every frame token. At least 16 characters. Unset: read from `DATA_DIR/secret.key`, created (random, 64 hex, mode 0600) if missing. An existing key file with looser permissions is tightened to 0600, never regenerated, so v1's key carries over and its kiosk URLs and frame tokens stay valid. Changing the key signs every admin out who used the password, invalidates every frame token, and makes the stored OIDC client secret unreadable: enter that again. |
| `TRUSTED_PROXY_HOPS` | `1` | Reverse proxies in front of the server (0-16). The client address (login and enrollment throttling, logs) is the Nth `X-Forwarded-For` entry from the right, and only that: entries further left are client-supplied and ignored. `X-Forwarded-Proto` and `X-Forwarded-Host` are read by the same rule, for the server address in install commands and kiosk URLs (`https` and `wss` both mean https); without them it is plain http and `Host`. Fewer entries than N, or `0`: the TCP peer. **Set `0` when clients reach the server directly**; otherwise anyone can pick their own address and dodge the login lockout. |
| `FORCE_HTTPS` | off | `1`/`true`/`yes`/`on`: the session cookie gets `Secure`, and every response sends `Strict-Transport-Security: max-age=31536000; includeSubDomains`. Only for a deployment actually served over HTTPS: on plain HTTP the browser drops a Secure cookie and nobody can sign in. |
| `MAX_UPLOAD_MB` | `16` | Largest poster or now-playing artwork upload (1-4096), the whole request counted. Every other API body stops at 1 MiB. |
| `MAX_DOWNLOAD_MB` | `600` | Largest trailer download (1-65536). yt-dlp applies it to each stream, and not at all to a video served in segments (HLS). So that a trailer can't fill the disk under the database, a download only starts with twice this plus 256 MB free in `VIDEOS_DIR`, and is stopped when its files take more than twice this plus 128 MB. |
| `YTDLP_BIN` | `/usr/local/bin/yt-dlp` | yt-dlp, run for each trailer download. Missing: the server starts anyway and trailers play from YouTube. The three `*_BIN` paths must be absolute. |
| `DENO_BIN` | `/usr/local/bin/deno` | The JavaScript runtime yt-dlp uses for YouTube. |
| `FFMPEG_BIN` | `/usr/bin/ffmpeg` | Merges separate video and audio streams, for 720p. `ffprobe` is expected next to it. Missing: only pre-merged streams, usually 480p or less. |
| `SSL_CERT_FILE` | unset | A PEM file with CA certificates to trust besides the public ones, for a sign-in provider behind a private CA. Read once at start. A file that can't be used is an error in the log and in the settings page's **Test**, and stops single sign-on only. The hardened base image sets it to its own bundle. |
| `MAINTENANCE_INTERVAL_SECONDS` | `900` | How often the maintenance sweep runs (10 s to 7 days): log retention, expired enrollment tokens and OIDC sessions, orphaned videos, stalled downloads. |
| `FRAMEIT_DISABLE_WORKERS` | off | `1`: no download worker or maintenance sweep (tests, one-shot commands). |
| `RUST_LOG` | `info` | Log filter (`tracing-subscriber` syntax), e.g. `frameit_server=debug`. |

Boolean variables accept `1/0`, `true/false`, `yes/no`, `on/off`; anything
else is an error rather than a silent "off".

## Database

SQLite in WAL mode, `busy_timeout` 5 s, foreign keys on. Writes go through a
single connection and reads through a read-only pool, so no request ever sees
"database is locked" (see `src/db.rs`). Migrations live in `migrations/`,
are embedded in the binary with `sqlx::migrate!`, and run at start.

Servers that start on one `DATA_DIR` at the same time, as when a container is
replaced, take turns: each holds a lock on `DATA_DIR/.startup.lock` until its
database is open (see `src/startup_lock.rs`).
`secret.key` is made before that and settles it by itself: the key is linked into
place complete, and only if there is no such file. An empty `secret.key` is
filled in place, under a lock on that file. A server that comes second uses the
key it finds.

Queries are plain `sqlx::query`/`query_as` with `FromRow`, not the `query!`
macros: those need a live database or a committed `.sqlx/` cache at compile
time, which the cross build in `Dockerfile` doesn't have.

### Importing v1's database

Without a `frameit-v2.db`, but with v1's `frameit.db` in `DATA_DIR`, the server
imports the latter when it starts. v1's file is only read. The import leaves a
copy, `frameit.db.v1-backup-<time>`, and `IMPORTED_FROM_V1` with the counts. If it
fails, or v1 still has the file open, the server exits with code 1 and nothing has
changed. [Upgrading from v1](../../README.md#upgrading-from-v1) has the steps for
an administrator, and `src/legacy_import.rs` the reasons.

`tests/fixtures/legacy_v1.sql` is a database made by v1 itself. The script that
made it is `tools/legacy/make_legacy_v1.py`, which needs a checkout that still has
v1.

## Admin authentication

- First run: `GET /api/auth/session` says `setup_required: true`, and
  `POST /api/auth/setup {username, password[, confirm]}` creates the one admin.
  It refuses once an admin exists.
- `POST /api/auth/login {username, password}` sets the session cookie
  (`frameit_session`: HttpOnly, SameSite=Lax, 30 days, Secure with
  `FORCE_HTTPS`). It is signed with a key derived from the secret key and is
  bound to the password: changing the password signs out every other session.
- Every cookie-authenticated request other than GET/HEAD must send the
  session's CSRF token in `X-CSRF-Token`; the token comes from
  `GET /api/auth/session`.
- Ten failed logins in five minutes from one client address lock it out for
  five minutes (429 with `Retry-After`).
- Passwords: at least 8 characters, hashed with argon2id. A v1 password hash
  (werkzeug `scrypt:` or `pbkdf2:`) still signs in and is replaced with
  argon2id on that first login.
- API tokens (`POST /api/api-tokens {name}`, shown once) authenticate with
  `Authorization: Bearer fit_...`, have full admin scope and need no CSRF
  token. Only their sha256 is stored. `DELETE /api/api-tokens/{id}` revokes one.

### Single sign-on

[Single sign-on](../../README.md#single-sign-on) has the steps for an
administrator, and `src/oidc/mod.rs` the threats and the reasons.

- The settings are `public_url` and `oidc_*` in `GET`/`PATCH /api/settings`.
  `oidc_client_secret` can only be written: the answer has
  `oidc_client_secret_set`. When the issuer changes, the secret has to be sent
  again or removed, so that a stored one never goes to another provider.
- `POST /api/settings/oidc-test {issuer, scopes}` reads the discovery document and
  the keys and answers `{ok, message, warnings}`.
- `GET /api/auth/session` has the button as `sso: {name, url}`, or `null`.
- `GET /api/auth/oidc/start?next=<page>` sends the browser to the provider, and
  `/api/auth/oidc/callback` is where it comes back. An error leads to
  `/admin/login?error=<code>`; the reason is in the log. Ten attempts in five
  minutes from one client address lock it out for five minutes, separately from the
  password. A successful sign-in resets the count.
- A session is a row in `oidc_session`, and the cookie holds a random token. Every
  request compares the row with the current settings. It lasts a day, and signing
  out deletes it. It doesn't depend on the password, but changing that ends all
  other sessions of both kinds.
- From such a session the local admin's password can be changed, with the current
  password, as from any other. First-run setup can't be done this way.

`tests/oidc.rs` runs all of this against a provider of its own
(`tests/common/provider.rs`), over TLS and without a network.

Every `/api` route is registered in `src/routes.rs` with its access level, and
`tests/route_coverage.rs` fails if any route outside the public allowlist
answers an anonymous request with anything but 401.

## Agents

- `POST /api/enrollment-tokens {frame_id?}` returns a token (shown once, valid
  24 hours, works once) and the install command that carries it. Without
  `frame_id` the token creates a new frame from the default settings; with it,
  the frame keeps its id and settings and gets a new agent credential, and the
  old one stops working at once.
- `GET /install.sh` is the Pi installer that command downloads
  (`src/install.sh`, embedded in the binary). It is public and holds no secret:
  only this server's address is filled in, and the token is passed on the
  command line. What it does, and how to undo it, is in
  `crates/frameit-agent/README.md`.
- Ten enrollment attempts in five minutes from one client address lock it out
  for five minutes, separately from logins.
- Agents connect to `/api/agents/ws`. The credential is checked before the
  upgrade (401). One connection per frame: a newer one replaces the older, which
  is closed with 4409. The server closes with 4401 when the credential is
  replaced or its frame is gone, and with 1008 for a flood, an oversized message
  (over 64 KiB) or three missed heartbeats.
- `POST /api/frames/{id}/agent/{method}` runs one of Contract 1's methods, with
  its params as the JSON body. The server checks both with the same code the
  agent uses, and refuses without contacting the agent.

  | Status | When |
  |---|---|
  | 200 | `{"result": ...}` |
  | 400 | bad params |
  | 404 | unknown method or frame |
  | 502 | the agent answered with an error: `{"detail", "code"}` |
  | 503 | the agent is offline, or its connection was lost during the call |
  | 504 | no answer in time (30 s; `wifi.connect` 60 s; `apt.*` 2 h) |

- `apt.update` and `apt.upgrade` answer with the output as `text/plain`, line by
  line. The status is sent before the command ends, so the last line is the
  outcome: `[frameit] exit code N` or `[frameit] error: ...`. A client that hangs
  up stops the output, not apt; until apt is done the agent answers `busy`.
- `agent.update` without params updates the agent to the build this server
  carries for its architecture. The builds are public, under
  `/api/agents/releases/`; one that doesn't match `SHA256SUMS` is left out, with
  an error in the log.

The connection handling and its limits are in `src/hub.rs`.

## Frames and the kiosk

- `GET /api/frames` and `GET`/`PATCH`/`DELETE /api/frames/{id}`. A frame's
  `agent` is `null` until one has been enrolled, and `preview` is what it showed
  last. Deleting a frame also closes its agent's connection and its kiosk's
  event stream.
- `POST /api/frames/{id}/command {command}` (`next` or `refresh`) reaches the
  kiosks that are connected at that moment. It isn't kept for later.
- `GET /api/kiosk/{id}/config`, `/next` and `/events` take the frame token
  (`X-Frame-Token` or `?t=`) or an admin session or API token, for a preview. A
  wrong token is a 401 even with an admin session. A preview doesn't make the
  frame count as online, but it does take a turn in the frame's rotation.
- `/config` returns `frame_id`, `name`, `rotation`, `interval_seconds` and
  `display_on`. That is the last display state the frame's agent reported, and
  `true` when there is none or the agent is disconnected. A restart of the kiosk
  (`kiosk.reload`, or `system.service_restart` of `frameit-ui`) makes the state
  unknown, so it is `true` again until the next report.
- `/next` returns one of the types `poster`, `trailer`, `now_playing` or
  `empty`. The rules are in `src/selection.rs`.
- `/events` is a stream of server-sent events whose data is JSON with a `type`:
  `command`, `config`, `now_playing` or `display`. Nothing is replayed, so read
  `/config` and `/next` again after connecting. A reader that falls more than 64
  events behind loses the oldest.
- A frame's `last_seen` moves only when its kiosk sends a request, and connecting
  to `/events` is one. An open stream doesn't count: after a power or network
  loss it looks open to the server for about 15 minutes. So read `/config` every
  30 s while the stream is open. The admin UI shows a frame as offline after a
  minute without a request.

`?t=` puts the token in the URL, where a reverse proxy may log it. Use the header
for everything but `EventSource`, which can't send one.

The kiosk page (`web/kiosk`) is at `/kiosk/?frame=<id>#t=<frame token>`. It takes
the token out of the address once it has read it. Without a token it is a
preview, for a browser that is signed in to the admin pages: it says so in a
corner, and plays on when the frame's own display is off. It is upright whatever
the frame's rotation, and shows a trailer that isn't cached as a picture: YouTube's
script would otherwise run with the administrator's session.

## Now playing

`POST /api/now-playing` takes the v1 form with the token from
`POST /api/settings/now-playing-token` as the bearer: `state` (`playing`,
`paused`, `idle` or `off`), and optionally `entity_id`, `title`, `artist`,
`album`, an `image` file (JPEG, PNG or WebP) and `artwork=none`. Without an image
the form may be urlencoded. An update that has neither `image` nor `artwork`
keeps the stored artwork. Frames with `show_now_playing` show it while it is
playing or paused, until no update has come for `now_playing_stale_seconds`.

## Posters and trailers

Posters are uploaded as multipart (`POST /api/posters`). The type is decided by
the file's first bytes (JPEG, PNG, WebP or GIF), and the stored name is random.
A poster title is `null` (use the default banner rotation) or text, where `""`
means deliberately blank.

Trailers are cached one at a time by yt-dlp, as `<youtube id>.mp4` with a
`.jpg` thumbnail in `VIDEOS_DIR`. A failed download is retried after 5 minutes,
doubling each time, and given up after 5 attempts; `last_error` in
`GET /api/trailers` says why. `DELETE /api/trailers/{id}/cache` starts over.

yt-dlp runs with a fixed command line, without a shell, and with only `PATH`,
`HOME`, `PYTHONNOUSERSITE` and `PYTHONPATH` in its environment. It loads no
configuration, plugins or Python packages from its home directory, `/tmp`. It is
killed after 20 minutes, or when its files outgrow their space. It does run as
the server's own user in the same container, so it is contained by how the
container is run: read-only root, no capabilities, `no-new-privileges`, and
`/tmp` as a tmpfs. Use `--init` as well (`init: true`
in compose), so that helpers of a killed yt-dlp are reaped. Proxy variables are
not passed on: downloads need direct internet access.

`/images/{file}` and `/videos/{file}` are public, because a kiosk has no admin
session. They serve only names the server generates, and never follow a symlink
inside those directories.

## Security headers

Every response carries `X-Content-Type-Options: nosniff`,
`Referrer-Policy: same-origin`, `X-Frame-Options: SAMEORIGIN` and a
Content-Security-Policy (HSTS too with `FORCE_HTTPS`); `/api` responses are
`Cache-Control: no-store`. The two policies are in `src/security.rs`: the
default one allows nothing but this origin (plus `i.ytimg.com` thumbnails),
and the kiosk's adds the YouTube IFrame player. Neither allows
`'unsafe-inline'`.
