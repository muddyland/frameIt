//! `/api/trailers`: YouTube trailers and their local cache. The downloading
//! itself is in [`crate::downloader`].

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use crate::auth::Admin;
use crate::downloader::remove_cached_files;
use crate::error::{ApiError, ApiJson, ApiPath, ApiResult};
use crate::input::{self, MAX_TITLE};
use crate::media::is_youtube_id;
use crate::state::AppState;
use crate::time::{now, rfc3339};

/// YouTube's thumbnail host: the one the CSP allows (`i.ytimg.com`; v1 used its
/// alias `img.youtube.com`).
pub const THUMBNAIL_ORIGIN: &str = "https://i.ytimg.com";

#[derive(Debug, sqlx::FromRow)]
pub struct TrailerRow {
    pub id: i64,
    pub youtube_id: String,
    pub title: String,
    pub active: bool,
    pub created_at: i64,
    pub cache_status: Option<String>,
    pub cached_filename: Option<String>,
    pub download_attempts: i64,
    pub last_attempt_at: Option<i64>,
    pub last_error: Option<String>,
}

/// The local thumbnail once the trailer is cached, YouTube's until then.
pub fn thumb_url(youtube_id: &str, cache_status: Option<&str>) -> String {
    if cache_status == Some("ready") {
        format!("/videos/{youtube_id}.jpg")
    } else {
        format!("{THUMBNAIL_ORIGIN}/vi/{youtube_id}/mqdefault.jpg")
    }
}

impl TrailerRow {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "youtube_id": self.youtube_id,
            "title": self.title,
            "active": self.active,
            "created_at": rfc3339(self.created_at),
            "cache_status": self.cache_status,
            "cached_url": self.cached_filename.as_ref().map(|f| format!("/videos/{f}")),
            "thumb_url": thumb_url(&self.youtube_id, self.cache_status.as_deref()),
            "download_attempts": self.download_attempts,
            "last_error": self.last_error,
        })
    }
}

/// The video id in a YouTube URL (`...v=<id>`, `youtu.be/<id>`) or a bare id.
/// Port of the legacy `parse_youtube_id`, which searched for
/// `(?:v=|youtu\.be/)([A-Za-z0-9_-]{11})`, then matched a bare id.
pub fn parse_youtube_id(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    raw.char_indices()
        .find_map(|(i, _)| {
            let rest = &raw[i..];
            let rest = rest
                .strip_prefix("v=")
                .or_else(|| rest.strip_prefix("youtu.be/"))?;
            rest.get(..11).filter(|id| is_youtube_id(id))
        })
        .or_else(|| is_youtube_id(raw).then_some(raw))
}

fn not_found() -> ApiError {
    ApiError::not_found("trailer not found")
}

pub async fn list(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<TrailerRow> = sqlx::query_as("SELECT * FROM trailer ORDER BY created_at, id")
        .fetch_all(&state.db.read)
        .await?;
    Ok(Json(rows.iter().map(TrailerRow::to_json).collect()))
}

/// `POST /api/trailers {url_or_id, title}`: 201, or 200 with the existing
/// trailer when that video is already there.
pub async fn add(
    _admin: Admin,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Response> {
    let body = input::object(body)?;
    let raw = input::required_text(&body, "url_or_id", 2048)?;
    let title = input::required_text(&body, "title", MAX_TITLE)?;
    let id = parse_youtube_id(&raw)
        .ok_or_else(|| ApiError::bad_request("could not find a YouTube video id in 'url_or_id'"))?;
    let added: Option<TrailerRow> = sqlx::query_as(
        "INSERT INTO trailer (youtube_id, title, created_at) VALUES (?, ?, ?) \
         ON CONFLICT (youtube_id) DO NOTHING RETURNING *",
    )
    .bind(id)
    .bind(&title)
    .bind(now())
    .fetch_optional(&state.db.write)
    .await?;
    if let Some(row) = added {
        state.downloads.enqueue(id);
        return Ok((StatusCode::CREATED, Json(row.to_json())).into_response());
    }
    let row: TrailerRow = sqlx::query_as("SELECT * FROM trailer WHERE youtube_id = ?")
        .bind(id)
        .fetch_optional(&state.db.read)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(row.to_json()).into_response())
}

pub async fn patch(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let body = input::object(body)?;
    let title = body
        .contains_key("title")
        .then(|| input::required_text(&body, "title", MAX_TITLE))
        .transpose()?;
    let active = body
        .contains_key("active")
        .then(|| input::flag(&body, "active"))
        .transpose()?;
    let row: Option<TrailerRow> = sqlx::query_as(
        "UPDATE trailer SET title = COALESCE(?, title), active = COALESCE(?, active) \
         WHERE id = ? RETURNING *",
    )
    .bind(title)
    .bind(active)
    .bind(id)
    .fetch_optional(&state.db.write)
    .await?;
    row.map(|r| Json(r.to_json())).ok_or_else(not_found)
}

// Both deletes change the row first and then stop a running download. The
// download can only record its result on a row it still owns, so it can't bring
// back what was just cleared, and it removes its own files when stopped.

pub async fn delete(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<StatusCode> {
    let youtube_id: Option<String> =
        sqlx::query_scalar("DELETE FROM trailer WHERE id = ? RETURNING youtube_id")
            .bind(id)
            .fetch_optional(&state.db.write)
            .await?;
    let youtube_id = youtube_id.ok_or_else(not_found)?;
    state.downloads.cancel(&youtube_id);
    remove_cached_files(&state.config.videos_dir, &youtube_id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/trailers/{id}/cache`: drops the cached files and the retry
/// history, and queues a new download.
pub async fn clear_cache(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Json<Value>> {
    let row: Option<TrailerRow> = sqlx::query_as(
        "UPDATE trailer SET cache_status = NULL, cached_filename = NULL, download_attempts = 0, \
         last_attempt_at = NULL, last_error = NULL WHERE id = ? RETURNING *",
    )
    .bind(id)
    .fetch_optional(&state.db.write)
    .await?;
    let row = row.ok_or_else(not_found)?;
    state.downloads.cancel(&row.youtube_id);
    remove_cached_files(&state.config.videos_dir, &row.youtube_id).await;
    state.downloads.enqueue(&row.youtube_id);
    Ok(Json(row.to_json()))
}

#[cfg(test)]
mod tests {
    use super::parse_youtube_id;

    // Ported: test_trailers.py::TestParseYoutubeId.
    #[test]
    fn youtube_ids() {
        let id = Some("dQw4w9WgXcQ");
        for ok in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s",
            "https://www.youtube.com/watch?v=short&v=dQw4w9WgXcQ",
            "  dQw4w9WgXcQ  ",
        ] {
            assert_eq!(parse_youtube_id(ok), id, "{ok}");
        }
        for bad in [
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "not a video!",
            "abc123",
            "",
            "v=",
            "v=dQw4w9WgXc",
            "v=dQw4w9WgXé",
            "--exec=touch x",
            "dQw4w9WgXcQ; id",
        ] {
            assert_eq!(parse_youtube_id(bad), None, "{bad}");
        }
    }
}
