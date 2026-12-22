-- FrameIT v2 schema, ported from the legacy models.py.
--
-- Conventions:
--   * Timestamps are INTEGER unix seconds, UTC. They compare and sort as
--     numbers, and there is no naive-vs-aware datetime to get wrong. The API
--     renders them as RFC 3339 strings.
--   * Booleans are INTEGER 0/1 with a CHECK.
--   * Credentials are stored as lowercase hex sha256 digests, never in plain
--     text (enrollment tokens, agent secrets, API tokens, the now-playing
--     token). Admin passwords are argon2id PHC strings (or a legacy werkzeug
--     hash until its first successful login).
--   * frame and admin_user use AUTOINCREMENT so an id is never reused: the
--     frame token is derived from the frame id, and a deleted frame's old
--     kiosk URL must not start working for the next frame created.

CREATE TABLE poster (
    id          INTEGER PRIMARY KEY,
    filename    TEXT    NOT NULL,
    title_above TEXT,
    title_below TEXT,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    active      INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE trailer (
    id                INTEGER PRIMARY KEY,
    youtube_id        TEXT    NOT NULL UNIQUE,
    title             TEXT    NOT NULL,
    active            INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at        INTEGER NOT NULL DEFAULT (unixepoch()),
    -- pending / downloading / ready / error; NULL = never queued.
    cache_status      TEXT CHECK (cache_status IN ('pending', 'downloading', 'ready', 'error')),
    cached_filename   TEXT,
    download_attempts INTEGER NOT NULL DEFAULT 0,
    last_attempt_at   INTEGER,
    last_error        TEXT
);
CREATE INDEX ix_trailer_cache_status ON trailer (cache_status);

-- Frames are identified by id. The legacy unique `ip`, `agent_url`,
-- `agent_token`, `agent_secret` and `pending_command` are gone: the agent
-- dials out over a WebSocket and commands go out over SSE. `ip` stays as
-- information only (last address seen), not unique.
CREATE TABLE frame (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    name               TEXT,
    ip                 TEXT,
    last_seen          INTEGER,
    rotation           INTEGER NOT NULL DEFAULT 0 CHECK (rotation IN (0, 90, 180, 270)),
    interval_seconds   INTEGER NOT NULL DEFAULT 300,
    content_mode       TEXT    NOT NULL DEFAULT 'pool' CHECK (content_mode IN ('pool', 'pinned')),
    pinned_type        TEXT CHECK (pinned_type IN ('poster', 'trailer')),
    pinned_id          INTEGER,
    -- Opt-in, as in legacy: an upgrade never starts covering a frame's
    -- rotation with album art nobody asked for.
    show_now_playing   INTEGER NOT NULL DEFAULT 0 CHECK (show_now_playing IN (0, 1)),
    agent_id           TEXT UNIQUE,      -- uuid, set at enrollment
    agent_secret_hash  TEXT,             -- sha256 hex of the agent's secret
    agent_version      TEXT,
    agent_arch         TEXT,
    agent_hostname     TEXT,
    agent_os           TEXT,
    agent_connected_at INTEGER,
    agent_last_seen    INTEGER
);

CREATE TABLE frame_log (
    id           INTEGER PRIMARY KEY,
    frame_id     INTEGER NOT NULL REFERENCES frame (id) ON DELETE CASCADE,
    content_type TEXT    NOT NULL,       -- poster / trailer / now_playing
    content_id   INTEGER NOT NULL,
    shown_at     INTEGER NOT NULL DEFAULT (unixepoch())
);
-- The hot path is "most recent log row for this frame"; the second index
-- serves the retention sweep.
CREATE INDEX ix_framelog_frame_shown ON frame_log (frame_id, shown_at);
CREATE INDEX ix_framelog_shown ON frame_log (shown_at);

-- One-time agent enrollment tokens (Contract 1): single use, 24 h expiry.
-- A token bound to a frame re-enrolls that frame; deleting the frame deletes
-- its tokens, so a bound token can never turn into an unbound one.
CREATE TABLE enrollment_token (
    id         INTEGER PRIMARY KEY,
    token_hash TEXT    NOT NULL UNIQUE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    expires_at INTEGER NOT NULL,
    used_at    INTEGER,
    frame_id   INTEGER REFERENCES frame (id) ON DELETE CASCADE
);

-- Admin API tokens (bearer, full admin scope, CSRF-exempt). `prefix` is the
-- first characters of the token, shown in the UI so a token can be told apart
-- without storing it.
CREATE TABLE api_token (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    name         TEXT    NOT NULL,
    token_hash   TEXT    NOT NULL UNIQUE,
    prefix       TEXT    NOT NULL,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at INTEGER
);

CREATE TABLE admin_user (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL
);

-- Singleton (id = 1), created here so no request ever races to create it.
-- The legacy strict_agent_auth / strict_frame_auth / allow_bypass_frames
-- switches are gone: v2 always enforces agent and frame auth.
CREATE TABLE settings (
    id                          INTEGER PRIMARY KEY CHECK (id = 1),
    default_title_above         TEXT,
    default_title_below         TEXT,
    default_interval_seconds    INTEGER NOT NULL DEFAULT 300,
    default_rotation            INTEGER NOT NULL DEFAULT 0 CHECK (default_rotation IN (0, 90, 180, 270)),
    default_content_mode        TEXT    NOT NULL DEFAULT 'pool' CHECK (default_content_mode IN ('pool', 'pinned')),
    default_pinned_type         TEXT CHECK (default_pinned_type IN ('poster', 'trailer')),
    default_pinned_id           INTEGER,
    pool_order                  TEXT    NOT NULL DEFAULT 'random' CHECK (pool_order IN ('random', 'sequential')),
    trailer_weight_percent      INTEGER,                  -- NULL = count-based
    dashboard_refresh_seconds   INTEGER NOT NULL DEFAULT 30,
    signal_poll_seconds         INTEGER NOT NULL DEFAULT 1,
    log_retention_days          INTEGER,                  -- NULL = keep forever
    default_title_above_options TEXT,
    default_title_below_options TEXT,
    -- sha256 hex of the Home Assistant webhook bearer; the plain value is
    -- shown once by POST /api/settings/now-playing-token.
    now_playing_token_hash      TEXT,
    now_playing_stale_seconds   INTEGER NOT NULL DEFAULT 120
);

-- The legacy defaults for a new database (get_settings()): 30-day log
-- retention and the cycling banner texts.
INSERT INTO settings (
    id, default_title_above, default_title_below, default_interval_seconds,
    log_retention_days, default_title_above_options, default_title_below_options
) VALUES (
    1, 'Now Playing', '', 300, 30,
    'Now Playing' || char(10) || 'Coming Soon' || char(10) || 'Now in Theaters' || char(10) ||
    'Get Your Tickets' || char(10) || 'Feature Presentation' || char(10) || 'Now Showing',
    'Now in Theaters' || char(10) || 'Only in Theaters' || char(10) || 'Reserve Your Seats Today' || char(10) ||
    'Experience the Magic' || char(10) || 'Coming Soon to Theaters'
);

-- Singleton (id = 1). Machine-written on every media-player change, so it is
-- kept apart from the admin-edited settings row.
CREATE TABLE now_playing (
    id             INTEGER PRIMARY KEY CHECK (id = 1),
    state          TEXT NOT NULL DEFAULT 'idle' CHECK (state IN ('playing', 'paused', 'idle', 'off')),
    entity_id      TEXT,
    title          TEXT,
    artist         TEXT,
    album          TEXT,
    image_filename TEXT,
    updated_at     INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO now_playing (id) VALUES (1);
