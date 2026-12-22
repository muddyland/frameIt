# frameit-server

The FrameIT v2 server: the HTTP API, the admin and kiosk web apps (embedded in
the binary), and, from #5 on, the agent hub. One static binary, one SQLite
file.

```
frameit-server [serve]     # run the server (default)
frameit-server version     # print <version>+<git sha>
frameit-server healthcheck # GET /api/healthz on the local server; exit 0 if healthy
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
| `SECRET_KEY` | unset | Signs admin sessions and derives every frame token. At least 16 characters. Unset: read from `DATA_DIR/secret.key`, created (random, 64 hex, mode 0600) if missing. An existing key file with looser permissions is tightened to 0600, never regenerated, so v1's key carries over and its kiosk URLs and frame tokens stay valid. Changing the key signs every admin out and invalidates every frame token. |
| `TRUSTED_PROXY_HOPS` | `1` | Reverse proxies in front of the server (0-16). The client address (login throttling, logs) is the Nth `X-Forwarded-For` entry from the right, and only that: entries further left are client-supplied and ignored, and no other header is read. Fewer entries than N, or `0`: the TCP peer. **Set `0` when clients reach the server directly**; otherwise anyone can pick their own address and dodge the login lockout. |
| `FORCE_HTTPS` | off | `1`/`true`/`yes`/`on`: the session cookie gets `Secure`, and every response sends `Strict-Transport-Security: max-age=31536000; includeSubDomains`. Only for a deployment actually served over HTTPS: on plain HTTP the browser drops a Secure cookie and nobody can sign in. |
| `MAX_UPLOAD_MB` | `16` | Largest poster upload (1-4096), the whole request counted. Every other API body stops at 1 MiB. |
| `MAX_DOWNLOAD_MB` | `600` | Largest trailer download (1-65536). yt-dlp applies it to each stream, and not at all to a video served in segments (HLS). So that a trailer can't fill the disk under the database, a download only starts with twice this plus 256 MB free in `VIDEOS_DIR`, and is stopped when its files take more than twice this plus 128 MB. |
| `YTDLP_BIN` | `/usr/local/bin/yt-dlp` | yt-dlp, run for each trailer download. Missing: the server starts anyway and trailers play from YouTube. The three `*_BIN` paths must be absolute. |
| `DENO_BIN` | `/usr/local/bin/deno` | The JavaScript runtime yt-dlp uses for YouTube. |
| `FFMPEG_BIN` | `/usr/bin/ffmpeg` | Merges separate video and audio streams, for 720p. `ffprobe` is expected next to it. Missing: only pre-merged streams, usually 480p or less. |
| `MAINTENANCE_INTERVAL_SECONDS` | `900` | How often the maintenance sweep runs (10 s to 7 days): log retention, orphaned videos, stalled downloads (#6, #7). |
| `FRAMEIT_DISABLE_WORKERS` | off | `1`: no download worker or maintenance sweep (tests, one-shot commands). |
| `RUST_LOG` | `info` | Log filter (`tracing-subscriber` syntax), e.g. `frameit_server=debug`. |

Boolean variables accept `1/0`, `true/false`, `yes/no`, `on/off`; anything
else is an error rather than a silent "off".

## Database

SQLite in WAL mode, `busy_timeout` 5 s, foreign keys on. Writes go through a
single connection and reads through a read-only pool, so no request ever sees
"database is locked" (see `src/db.rs`). Migrations live in `migrations/`,
are embedded in the binary with `sqlx::migrate!`, and run at start.

Queries are plain `sqlx::query`/`query_as` with `FromRow`, not the `query!`
macros: those need a live database or a committed `.sqlx/` cache at compile
time, which the cross build in `Dockerfile.v2` doesn't have.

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

Every `/api` route is registered in `src/routes.rs` with its access level, and
`tests/route_coverage.rs` fails if any route outside the public allowlist
answers an anonymous request with anything but 401.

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
