//! `/api/kiosk/{id}/...`: what the kiosk page on a frame talks to. The rules for
//! what to show are in [`crate::selection`]; the queries and the JSON are here.
//!
//! Threat: these routes are outside the admin's login, and a frame id is easy to
//! guess. So every one takes [`Kiosk`] first, which wants the frame's own token
//! (128 bits, derived from the secret key) or an admin, who gets a preview. A
//! token that is sent must be right: a wrong one is a 401 even in a browser with
//! an admin session, so a stale kiosk URL doesn't look like it works.
//!
//! Not covered: a leaked token can't be revoked for one frame, only by deleting
//! the frame or changing the secret key. `EventSource` can't send headers, so on
//! `/events` the token is in the URL and may end up in a reverse proxy's log. And
//! an event stream that is open when its admin signs out stays open; it carries
//! nothing but commands and display state.

use std::time::Duration;

use axum::{
    Json,
    extract::{FromRequestParts, Query, State},
    http::{HeaderName, HeaderValue, StatusCode, request::Parts},
    response::{IntoResponse, Response, Sse, sse},
};
use futures_util::stream;
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use tokio::time::{Instant, Interval, MissedTickBehavior};

use crate::auth::Admin;
use crate::downloader::maybe_enqueue;
use crate::error::{ApiError, ApiPath, ApiResult};
use crate::events::Subscription;
use crate::frames;
use crate::now_playing;
use crate::selection::{self, Content, Kind, Library, Order, OsRng, Playing};
use crate::state::AppState;
use crate::time::now;

pub const FRAME_TOKEN_HEADER: &str = "x-frame-token";

/// How often an open event stream says something, so that proxies keep it open.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// `last_seen` is written at most this often per frame.
const SEEN_EVERY_SECONDS: i64 = 10;

/// Whoever may see this frame's kiosk page. Take it as the first argument.
#[derive(Debug, Clone, Copy)]
pub struct Kiosk {
    pub frame_id: i64,
    /// The frame's own screen, which has the token. `false` for an admin's
    /// preview.
    pub screen: bool,
}

fn unauthorized() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid or missing frame token")
}

/// The token in `X-Frame-Token`, or in `?t=`. An empty one counts as none.
fn sent_token(parts: &Parts) -> Option<String> {
    let header = parts
        .headers
        .get(FRAME_TOKEN_HEADER)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    let query = || {
        let Query(all) = Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).ok()?;
        all.into_iter().find(|(k, _)| k == "t").map(|(_, v)| v)
    };
    header
        .filter(|t| !t.is_empty())
        .or_else(query)
        .filter(|t| !t.is_empty())
}

impl FromRequestParts<AppState> for Kiosk {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        let ApiPath(frame_id) = ApiPath::<i64>::from_request_parts(parts, state).await?;
        if let Some(token) = sent_token(parts) {
            if !state.keys.frame_token_valid(frame_id, &token) {
                return Err(unauthorized());
            }
            return Ok(Self {
                frame_id,
                screen: true,
            });
        }
        match Admin::from_request_parts(parts, state).await {
            Ok(_) => Ok(Self {
                frame_id,
                screen: false,
            }),
            Err(e) if e.status == StatusCode::UNAUTHORIZED => Err(unauthorized()),
            Err(e) => Err(e),
        }
    }
}

impl Kiosk {
    /// Records that the frame's screen is alive. A preview says nothing about
    /// that. A failure is only logged: the picture matters more.
    async fn seen(self, state: &AppState) {
        if !self.screen {
            return;
        }
        // The last condition: a clock that was set back mustn't stop this.
        let done = sqlx::query(
            "UPDATE frame SET last_seen = ?1 WHERE id = ?2 \
             AND (last_seen IS NULL OR last_seen <= ?1 - ?3 OR last_seen > ?1)",
        )
        .bind(now())
        .bind(self.frame_id)
        .bind(SEEN_EVERY_SECONDS)
        .execute(&state.db.write)
        .await;
        if let Err(e) = done {
            tracing::warn!(
                "[kiosk] frame {}: cannot write last seen: {e}",
                self.frame_id
            );
        }
    }
}

/// `GET /api/kiosk/{id}/config`. A `config` event means: read this again.
pub async fn config(kiosk: Kiosk, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let row: Option<(Option<String>, i64, i64)> =
        sqlx::query_as("SELECT name, rotation, interval_seconds FROM frame WHERE id = ?")
            .bind(kiosk.frame_id)
            .fetch_optional(&state.db.read)
            .await?;
    let (name, rotation, interval_seconds) = row.ok_or_else(frames::not_found)?;
    kiosk.seen(&state).await;
    Ok(Json(json!({
        "frame_id": kiosk.frame_id,
        "name": name,
        "rotation": rotation,
        "interval_seconds": interval_seconds,
    })))
}

// ── What to show next ───────────────────────────────────────────────────────

#[derive(sqlx::FromRow)]
struct FrameRow {
    rotation: i64,
    interval_seconds: i64,
    content_mode: String,
    pinned_type: Option<String>,
    pinned_id: Option<i64>,
    show_now_playing: bool,
}

impl FrameRow {
    fn pinned(&self) -> Option<Content> {
        if self.content_mode != "pinned" {
            return None;
        }
        let kind = Kind::parse(self.pinned_type.as_deref()?)?;
        let id = self.pinned_id?;
        Some(Content { kind, id })
    }
}

#[derive(sqlx::FromRow)]
struct SettingsRow {
    pool_order: String,
    trailer_weight_percent: Option<i64>,
    signal_poll_seconds: i64,
    default_title_above: Option<String>,
    default_title_below: Option<String>,
    default_title_above_options: Option<String>,
    default_title_below_options: Option<String>,
    now_playing_stale_seconds: i64,
}

impl SettingsRow {
    fn order(&self) -> Order {
        match self.pool_order.as_str() {
            "sequential" => Order::Sequential,
            _ => Order::Random {
                trailer_weight_percent: self.trailer_weight_percent,
            },
        }
    }
}

#[derive(sqlx::FromRow)]
struct NowPlayingRow {
    state: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    image_filename: Option<String>,
    updated_at: i64,
}

/// What the frame showed last, and when.
async fn last_shown(
    db: &mut SqliteConnection,
    frame_id: i64,
) -> Result<Option<(Content, i64)>, sqlx::Error> {
    let row: Option<(String, i64, i64)> = sqlx::query_as(
        "SELECT content_type, content_id, shown_at FROM frame_log WHERE frame_id = ? \
         ORDER BY shown_at DESC, id DESC LIMIT 1",
    )
    .bind(frame_id)
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|(kind, id, at)| {
        let kind = Kind::parse(&kind)?;
        Some((Content { kind, id }, at))
    }))
}

/// Adds `content` to the frame's history unless it repeats the newest row. In
/// one write transaction, so two requests at the same moment can't both add it.
async fn log_shown(state: &AppState, frame_id: i64, content: Content) -> Result<(), sqlx::Error> {
    let mut tx = state.db.write.begin().await?;
    let t = now();
    if !selection::is_duplicate(last_shown(&mut tx, frame_id).await?, content, t) {
        // Selects the frame, so one deleted meanwhile is no foreign-key error.
        sqlx::query(
            "INSERT INTO frame_log (frame_id, content_type, content_id, shown_at) \
             SELECT id, ?, ?, ? FROM frame WHERE id = ?",
        )
        .bind(content.kind.as_str())
        .bind(content.id)
        .bind(t)
        .bind(frame_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// `GET /api/kiosk/{id}/next`: the legacy `/next` shapes.
///
/// A preview takes its turn in the frame's history like the screen does:
/// without a new row in it, the sequential order would never move on.
pub async fn next(kiosk: Kiosk, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let Kiosk { frame_id, .. } = kiosk;
    // Before the read transaction: waiting for the writer inside it would hold
    // up one of the few read connections.
    kiosk.seen(&state).await;
    // One read transaction, so an item can't disappear between being chosen and
    // being read.
    let mut db = state.db.read.begin().await?;
    let frame: Option<FrameRow> = sqlx::query_as(
        "SELECT rotation, interval_seconds, content_mode, pinned_type, pinned_id, \
         show_now_playing FROM frame WHERE id = ?",
    )
    .bind(frame_id)
    .fetch_optional(&mut *db)
    .await?;
    let frame = frame.ok_or_else(frames::not_found)?;
    let settings: SettingsRow = sqlx::query_as(
        "SELECT pool_order, trailer_weight_percent, signal_poll_seconds, default_title_above, \
         default_title_below, default_title_above_options, default_title_below_options, \
         now_playing_stale_seconds FROM settings WHERE id = 1",
    )
    .fetch_one(&mut *db)
    .await?;
    let answer = |kind: &str, mut fields: Value| {
        fields["type"] = kind.into();
        fields["rotation"] = frame.rotation.into();
        fields["interval_seconds"] = frame.interval_seconds.into();
        fields["signal_poll_seconds"] = settings.signal_poll_seconds.into();
        Json(fields)
    };

    if frame.show_now_playing {
        let np: NowPlayingRow = sqlx::query_as(
            "SELECT state, title, artist, album, image_filename, updated_at \
             FROM now_playing WHERE id = 1",
        )
        .fetch_one(&mut *db)
        .await?;
        let playing = Playing {
            state: &np.state,
            title: np.title.as_deref(),
            has_image: np.image_filename.is_some(),
            updated_at: np.updated_at,
        };
        if selection::now_playing_active(playing, settings.now_playing_stale_seconds, now()) {
            let url = match &np.image_filename {
                Some(f) => Some(now_playing::image_url(&state.config.images_dir, f).await),
                None => None,
            };
            let fields = json!({
                "state": np.state,
                "url": url,
                "title": np.title.unwrap_or_default(),
                "artist": np.artist.unwrap_or_default(),
                "album": np.album.unwrap_or_default(),
            });
            return Ok(answer("now_playing", fields));
        }
    }

    let posters: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM poster WHERE active = 1 ORDER BY sort_order, id")
            .fetch_all(&mut *db)
            .await?;
    let trailers: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM trailer WHERE active = 1 ORDER BY id")
            .fetch_all(&mut *db)
            .await?;
    let last = last_shown(&mut db, frame_id).await?.map(|(c, _)| c);
    let library = Library {
        posters: &posters,
        trailers: &trailers,
    };
    let chosen = selection::select(frame.pinned(), library, settings.order(), last, &mut OsRng);
    let Some(content) = chosen else {
        return Ok(answer("empty", json!({})));
    };

    match content.kind {
        Kind::Poster => {
            let (filename, above, below): (String, Option<String>, Option<String>) =
                sqlx::query_as(
                    "SELECT filename, title_above, title_below FROM poster WHERE id = ?",
                )
                .bind(content.id)
                .fetch_one(&mut *db)
                .await?;
            drop(db);
            log_shown(&state, frame_id, content).await?;
            let banner =
                |title: Option<String>, options: &Option<String>, default: &Option<String>| {
                    title.unwrap_or_else(|| {
                        selection::pick_banner(options.as_deref(), default.as_deref(), &mut OsRng)
                    })
                };
            let s = &settings;
            let fields = json!({
                "id": content.id,
                "url": format!("/images/{filename}"),
                "title_above": banner(above, &s.default_title_above_options, &s.default_title_above),
                "title_below": banner(below, &s.default_title_below_options, &s.default_title_below),
            });
            Ok(answer("poster", fields))
        }
        Kind::Trailer => {
            let (youtube_id, title, cached): (String, String, Option<String>) = sqlx::query_as(
                "SELECT youtube_id, title, \
                 CASE cache_status WHEN 'ready' THEN cached_filename END \
                 FROM trailer WHERE id = ?",
            )
            .bind(content.id)
            .fetch_one(&mut *db)
            .await?;
            drop(db);
            log_shown(&state, frame_id, content).await?;
            if cached.is_none() {
                maybe_enqueue(&state, &youtube_id).await?;
            }
            let fields = json!({
                "id": content.id,
                "youtube_id": youtube_id,
                "title": title,
                "cached_url": cached.map(|f| format!("/videos/{f}")),
            });
            Ok(answer("trailer", fields))
        }
    }
}

// ── Events ──────────────────────────────────────────────────────────────────

struct EventStream {
    state: AppState,
    kiosk: Kiosk,
    events: Subscription,
    seen: Interval,
}

/// `GET /api/kiosk/{id}/events`: [`crate::events::Event`]s as server-sent events.
/// It ends when the frame is deleted or the server stops. Nothing is replayed,
/// so a kiosk reads `/config` and `/next` again whenever it has connected.
pub async fn events(kiosk: Kiosk, State(state): State<AppState>) -> ApiResult<Response> {
    // Subscribed first: a frame deleted after the check closes the subscription.
    let events = state.events.subscribe(kiosk.frame_id);
    frames::require(&state, kiosk.frame_id).await?;
    kiosk.seen(&state).await;
    let every = Duration::from_secs(SEEN_EVERY_SECONDS.unsigned_abs());
    let mut seen = tokio::time::interval_at(Instant::now() + every, every);
    seen.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let start = EventStream {
        state,
        kiosk,
        events,
        seen,
    };
    let stream = stream::unfold(start, async |mut s| {
        loop {
            tokio::select! {
                event = s.events.recv() => {
                    let event = sse::Event::default().json_data(event?);
                    return Some((event, s));
                }
                _ = s.seen.tick() => {
                    // Not awaited: events mustn't wait for the database.
                    let (kiosk, state) = (s.kiosk, s.state.clone());
                    tokio::spawn(async move { kiosk.seen(&state).await });
                }
            }
        }
    });
    // nginx would otherwise hold events back until its buffer is full.
    let unbuffered = [(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    )];
    let sse = Sse::new(stream).keep_alive(sse::KeepAlive::new().interval(KEEP_ALIVE));
    Ok((unbuffered, sse).into_response())
}
