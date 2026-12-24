//! `/api/frames` and `/api/dashboard/summary`: the admin's view of the frames.
//!
//! A frame's JSON is the legacy one with the agent's fields under `agent`, which
//! is `null` until an agent has been enrolled, and without the address and
//! credential fields. Every endpoint that returns a frame returns the same
//! shape, `preview` included.

use axum::{Json, extract::State, http::StatusCode};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

use crate::auth::Admin;
use crate::error::{ApiError, ApiJson, ApiPath, ApiResult};
use crate::events::{Event, KioskCommand};
use crate::input::{self, MAX_TITLE};
use crate::settings::{
    Field, Validator, int_choice, str_choice, text_or_null, validate_fields, want_int,
};
use crate::state::AppState;
use crate::time::{now, rfc3339, rfc3339_opt};
use crate::trailers::thumb_url;

/// How many rows of history the dashboard shows.
const ACTIVITY_ROWS: i64 = 10;

pub(crate) fn not_found() -> ApiError {
    ApiError::not_found("frame not found")
}

/// 404 unless the frame exists.
pub(crate) async fn require(state: &AppState, id: i64) -> ApiResult<()> {
    let found: Option<i64> = sqlx::query_scalar("SELECT id FROM frame WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.db.read)
        .await?;
    found.map(|_| ()).ok_or_else(not_found)
}

// ── What a frame showed ─────────────────────────────────────────────────────

/// The columns of [`Shown`], from a `frame_log` row `l` and [`shown_joins`].
macro_rules! shown_columns {
    () => {
        "l.content_type, l.shown_at, p.filename, p.title_above, p.title_below, \
         t.youtube_id, t.title AS trailer_title, t.cache_status"
    };
}

macro_rules! shown_joins {
    () => {
        " LEFT JOIN poster p ON l.content_type = 'poster' AND p.id = l.content_id \
          LEFT JOIN trailer t ON l.content_type = 'trailer' AND t.id = l.content_id "
    };
}

/// A log row with its poster or trailer, as far as those still exist.
#[derive(sqlx::FromRow)]
struct Shown {
    content_type: Option<String>,
    shown_at: Option<i64>,
    filename: Option<String>,
    title_above: Option<String>,
    title_below: Option<String>,
    youtube_id: Option<String>,
    trailer_title: Option<String>,
    cache_status: Option<String>,
}

impl Shown {
    /// Title and thumbnail; `None` if the item has been deleted since.
    fn item(&self) -> Option<(&str, String)> {
        if let Some(file) = &self.filename {
            let title = [&self.title_above, &self.title_below]
                .into_iter()
                .flatten()
                .find(|t| !t.is_empty())
                .unwrap_or(file);
            return Some((title, format!("/images/{file}")));
        }
        let (id, title) = (self.youtube_id.as_ref()?, self.trailer_title.as_ref()?);
        Some((title, thumb_url(id, self.cache_status.as_deref())))
    }
}

// ── Reading ─────────────────────────────────────────────────────────────────

#[derive(sqlx::FromRow)]
struct FrameRow {
    id: i64,
    name: Option<String>,
    last_seen: Option<i64>,
    rotation: i64,
    interval_seconds: i64,
    content_mode: String,
    pinned_type: Option<String>,
    pinned_id: Option<i64>,
    show_now_playing: bool,
    agent_id: Option<String>,
    agent_version: Option<String>,
    agent_arch: Option<String>,
    agent_hostname: Option<String>,
    agent_os: Option<String>,
    agent_last_seen: Option<i64>,
    #[sqlx(flatten)]
    shown: Shown,
}

impl FrameRow {
    fn to_json(&self, state: &AppState) -> Value {
        let agent = self.agent_id.as_ref().map(|_| {
            let update_available = match (&self.agent_version, &self.agent_arch) {
                (Some(version), Some(arch)) => state.releases.update_available(version, arch),
                _ => false,
            };
            json!({
                "connected": state.hub.is_connected(self.id),
                "version": self.agent_version,
                "arch": self.agent_arch,
                "hostname": self.agent_hostname,
                "os": self.agent_os,
                "last_seen": rfc3339_opt(self.agent_last_seen),
                "update_available": update_available,
            })
        });
        let preview = self.shown.item().map(|(title, thumb_url)| {
            json!({
                "type": self.shown.content_type,
                "title": title,
                "thumb_url": thumb_url,
                "shown_at": rfc3339_opt(self.shown.shown_at),
            })
        });
        json!({
            "id": self.id,
            "name": self.name,
            "last_seen": rfc3339_opt(self.last_seen),
            "rotation": self.rotation,
            "interval_seconds": self.interval_seconds,
            "content_mode": self.content_mode,
            "pinned_type": self.pinned_type,
            "pinned_id": self.pinned_id,
            "show_now_playing": self.show_now_playing,
            "agent": agent,
            "preview": preview,
        })
    }
}

/// One frame, or all of them. A single query either way: the dashboard polls
/// this, and the newest log row per frame is one index lookup.
async fn load(state: &AppState, id: Option<i64>) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<FrameRow> = sqlx::query_as(concat!(
        "SELECT f.id, f.name, f.last_seen, f.rotation, f.interval_seconds, f.content_mode, \
         f.pinned_type, f.pinned_id, f.show_now_playing, f.agent_id, f.agent_version, \
         f.agent_arch, f.agent_hostname, f.agent_os, f.agent_last_seen, ",
        shown_columns!(),
        " FROM frame f LEFT JOIN frame_log l ON l.id = (SELECT id FROM frame_log \
          WHERE frame_id = f.id ORDER BY shown_at DESC, id DESC LIMIT 1)",
        shown_joins!(),
        "WHERE ?1 IS NULL OR f.id = ?1 ORDER BY f.name, f.id"
    ))
    .bind(id)
    .fetch_all(&state.db.read)
    .await?;
    Ok(rows.iter().map(|r| r.to_json(state)).collect())
}

async fn load_one(state: &AppState, id: i64) -> ApiResult<Json<Value>> {
    let mut found = load(state, Some(id)).await?;
    found.pop().map(Json).ok_or_else(not_found)
}

pub async fn list(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(Value::Array(load(&state, None).await?)))
}

pub async fn get(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<Value>> {
    load_one(&state, id).await
}

// ── Changing ────────────────────────────────────────────────────────────────

/// (JSON key = column name, validator), the legacy rules. The column names here
/// are the only ones that can reach the UPDATE statement.
const FIELDS: &[(&str, Validator)] = &[
    ("name", |b, k| text_or_null(b, k, MAX_TITLE)),
    ("rotation", |b, k| int_choice(b, k, &[0, 90, 180, 270])),
    ("interval_seconds", |b, k| {
        want_int(b, k, Some(10), Some(86_400), false, true)
    }),
    ("content_mode", |b, k| {
        str_choice(b, k, &["pool", "pinned"], false)
    }),
    ("pinned_type", |b, k| {
        str_choice(b, k, &["poster", "trailer"], true)
    }),
    ("pinned_id", |b, k| {
        want_int(b, k, Some(1), None, true, false)
    }),
    ("show_now_playing", |b, k| {
        input::flag(b, k).map(|on| Field::Int(on.into()))
    }),
];

pub async fn patch(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let changes = validate_fields(FIELDS, &input::object(body)?)?;
    if !changes.is_empty() {
        let mut tx = state.db.write.begin().await?;
        let before: Option<(i64, i64)> =
            sqlx::query_as("SELECT rotation, interval_seconds FROM frame WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let before = before.ok_or_else(not_found)?;
        let sets: Vec<String> = changes.iter().map(|(c, _)| format!("{c} = ?")).collect();
        let sql = format!(
            "UPDATE frame SET {} WHERE id = ? RETURNING rotation, interval_seconds",
            sets.join(", ")
        );
        let mut q = sqlx::query_as::<_, (i64, i64)>(AssertSqlSafe(sql));
        for (_, v) in changes {
            q = match v {
                Field::Null => q.bind(None::<i64>),
                Field::Int(i) => q.bind(i),
                Field::Text(s) => q.bind(s),
            };
        }
        let after = q.bind(id).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        // Only for what changes the picture. `/config` returns the name too, but
        // the kiosk doesn't show it. What to show next is asked for anyway.
        if before != after {
            state.events.publish(Some(id), Event::Config);
        }
    }
    load_one(&state, id).await
}

/// `DELETE /api/frames/{id}`. The schema deletes its history and its enrollment
/// tokens with it.
pub async fn delete(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<StatusCode> {
    let done = sqlx::query("DELETE FROM frame WHERE id = ?")
        .bind(id)
        .execute(&state.db.write)
        .await?;
    if done.rows_affected() == 0 {
        return Err(not_found());
    }
    // After the row is gone, so neither can come back: a new connection finds no
    // frame.
    state.hub.disconnect(id);
    state.events.close(id);
    tracing::info!("[frames] frame {id} deleted");
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/frames/apply-defaults`: the default settings, on every frame.
pub async fn apply_defaults(
    _admin: Admin,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let updated = sqlx::query(
        "UPDATE frame SET (interval_seconds, rotation, content_mode, pinned_type, pinned_id) = \
         (SELECT default_interval_seconds, default_rotation, default_content_mode, \
         default_pinned_type, default_pinned_id FROM settings WHERE id = 1)",
    )
    .execute(&state.db.write)
    .await?
    .rows_affected();
    state.events.publish(None, Event::Config);
    Ok(Json(json!({ "updated": updated })))
}

/// `POST /api/frames/{id}/command {command: next|refresh}`. Goes to the kiosks
/// that are connected now. One that connects later loads the current state
/// anyway, so nothing is kept for it.
pub async fn command(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let sent = str_choice(
        &input::object(body)?,
        "command",
        &["next", "refresh"],
        false,
    )?;
    let command = if sent == Field::Text("next".into()) {
        KioskCommand::Next
    } else {
        KioskCommand::Refresh
    };
    require(&state, id).await?;
    state.events.publish(Some(id), Event::Command { command });
    Ok(Json(json!({ "ok": true })))
}

// ── Dashboard ───────────────────────────────────────────────────────────────

#[derive(sqlx::FromRow)]
struct Counts {
    posters_active: i64,
    posters_total: i64,
    trailers_active: i64,
    trailers_total: i64,
    trailers_ready: i64,
    trailers_error: i64,
    tokens_unused: i64,
}

#[derive(sqlx::FromRow)]
struct ActivityRow {
    frame_id: i64,
    name: Option<String>,
    agent_hostname: Option<String>,
    #[sqlx(flatten)]
    shown: Shown,
}

impl ActivityRow {
    fn to_json(&self) -> Value {
        let (title, thumb_url) = self.shown.item().unzip();
        // The admin UI's own fallbacks (`frameName` in web/admin/frame.ts).
        let frame_name = [&self.name, &self.agent_hostname]
            .into_iter()
            .flatten()
            .find(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Frame {}", self.frame_id));
        json!({
            "frame_name": frame_name,
            "content_type": self.shown.content_type,
            "shown_at": rfc3339(self.shown.shown_at.unwrap_or_default()),
            "title": title,
            "thumb_url": thumb_url,
        })
    }
}

/// `GET /api/dashboard/summary`, the legacy fields. `tokens_unused` leaves out
/// expired tokens, which legacy didn't have.
pub async fn dashboard_summary(
    _admin: Admin,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let n: Counts = sqlx::query_as(
        "SELECT \
         (SELECT COUNT(*) FROM poster WHERE active = 1) AS posters_active, \
         (SELECT COUNT(*) FROM poster) AS posters_total, \
         (SELECT COUNT(*) FROM trailer WHERE active = 1) AS trailers_active, \
         (SELECT COUNT(*) FROM trailer) AS trailers_total, \
         (SELECT COUNT(*) FROM trailer WHERE cache_status = 'ready') AS trailers_ready, \
         (SELECT COUNT(*) FROM trailer WHERE cache_status = 'error') AS trailers_error, \
         (SELECT COUNT(*) FROM enrollment_token WHERE used_at IS NULL AND expires_at > ?) \
         AS tokens_unused",
    )
    .bind(now())
    .fetch_one(&state.db.read)
    .await?;
    let activity: Vec<ActivityRow> = sqlx::query_as(concat!(
        "SELECT l.frame_id, f.name, f.agent_hostname, ",
        shown_columns!(),
        " FROM frame_log l JOIN frame f ON f.id = l.frame_id",
        shown_joins!(),
        "ORDER BY l.shown_at DESC, l.id DESC LIMIT ?"
    ))
    .bind(ACTIVITY_ROWS)
    .fetch_all(&state.db.read)
    .await?;
    Ok(Json(json!({
        "posters_active": n.posters_active,
        "posters_total": n.posters_total,
        "trailers_active": n.trailers_active,
        "trailers_total": n.trailers_total,
        "trailers_ready": n.trailers_ready,
        "trailers_error": n.trailers_error,
        "tokens_unused": n.tokens_unused,
        "activity": activity.iter().map(ActivityRow::to_json).collect::<Vec<_>>(),
    })))
}
