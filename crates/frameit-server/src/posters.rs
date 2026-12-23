//! `/api/posters`: list, upload, edit, reorder, delete.
//!
//! A title is `null` (use the default banner rotation from the settings) or
//! text, where `""` means deliberately blank. PATCH tells the two apart. An
//! upload form can't send null, so there an empty title means the default, as
//! it did in v1.

use std::path::{Path, PathBuf};

use axum::{
    Json,
    extract::{
        Multipart, State,
        multipart::{Field, MultipartError},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::auth::Admin;
use crate::config::hex;
use crate::error::{ApiError, ApiJson, ApiPath, ApiResult};
use crate::input::{self, MAX_TITLE};
use crate::media::{ImageFormat, SNIFF_LEN, is_poster_name, sniff_image_format};
use crate::settings::{self, want_int};
use crate::state::AppState;
use crate::time::{now, rfc3339};

#[derive(sqlx::FromRow)]
struct PosterRow {
    id: i64,
    filename: String,
    title_above: Option<String>,
    title_below: Option<String>,
    sort_order: i64,
    active: bool,
    created_at: i64,
}

impl PosterRow {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "filename": self.filename,
            "url": format!("/images/{}", self.filename),
            "title_above": self.title_above,
            "title_below": self.title_below,
            "sort_order": self.sort_order,
            "active": self.active,
            "created_at": rfc3339(self.created_at),
        })
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("poster not found")
}

pub async fn list(_admin: Admin, State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<PosterRow> =
        sqlx::query_as("SELECT * FROM poster ORDER BY sort_order, created_at, id")
            .fetch_all(&state.db.read)
            .await?;
    Ok(Json(rows.iter().map(PosterRow::to_json).collect()))
}

// ── Upload ──────────────────────────────────────────────────────────────────

/// A file that is deleted when dropped, unless it was moved into place. Covers
/// every way an upload can end early, a client hanging up included.
struct TempFile(PathBuf);

impl TempFile {
    fn keep(mut self) {
        self.0 = PathBuf::new();
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // Fails harmlessly after a rename (gone) or `keep` (no path).
        let _ = std::fs::remove_file(&self.0);
    }
}

fn multipart_error(e: MultipartError) -> ApiError {
    ApiError::new(e.status(), e.body_text())
}

fn random_name() -> ApiResult<String> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(ApiError::internal)?;
    Ok(hex(&raw))
}

/// Streams the upload to a temporary file next to its destination, checking the
/// magic bytes before more than the first chunk is written.
async fn receive(mut field: Field<'_>, dir: &Path) -> ApiResult<(TempFile, ImageFormat)> {
    let not_an_image =
        || ApiError::bad_request("that file is not a valid JPEG, PNG, WebP or GIF image");
    let tmp = TempFile(dir.join(format!(".upload-{}", random_name()?)));
    let mut out = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp.0)
        .await
        .map_err(ApiError::internal)?;
    let mut head: Vec<u8> = Vec::with_capacity(SNIFF_LEN);
    let mut format = None;
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        if format.is_none() {
            let need = SNIFF_LEN - head.len();
            head.extend_from_slice(&chunk[..chunk.len().min(need)]);
            if head.len() == SNIFF_LEN {
                format = Some(sniff_image_format(&head).ok_or_else(not_an_image)?);
            }
        }
        out.write_all(&chunk).await.map_err(ApiError::internal)?;
    }
    // Still undecided: shorter than any real image.
    let format = format.ok_or_else(not_an_image)?;
    out.flush().await.map_err(ApiError::internal)?;
    Ok((tmp, format))
}

/// `POST /api/posters`, multipart: `file`, and optionally `title_above`,
/// `title_below`, `active`. The stored name is random; the client's file name
/// is never used.
pub async fn upload(
    _admin: Admin,
    State(state): State<AppState>,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> ApiResult<Response> {
    let mut multipart = multipart.map_err(|e| ApiError::new(e.status(), e.body_text()))?;
    let dir = &state.config.images_dir;
    let mut file = None;
    let (mut above, mut below, mut active) = (None, None, true);
    while let Some(field) = multipart.next_field().await.map_err(multipart_error)? {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" if file.is_some() => {
                return Err(ApiError::bad_request("send one 'file' at a time"));
            }
            "file" => file = Some(receive(field, dir).await?),
            "title_above" | "title_below" => {
                let text = field.text().await.map_err(multipart_error)?;
                let title =
                    Some(input::limited(&name, &text, MAX_TITLE)?).filter(|t| !t.is_empty());
                if name == "title_above" {
                    above = title;
                } else {
                    below = title;
                }
            }
            "active" => {
                let text = field.text().await.map_err(multipart_error)?;
                active = !text.trim().eq_ignore_ascii_case("false");
            }
            _ => {}
        }
    }
    let Some((tmp, format)) = file else {
        return Err(ApiError::bad_request("no 'file' provided"));
    };

    let filename = format!("{}.{}", random_name()?, format.extension());
    let path = dir.join(&filename);
    tokio::fs::rename(&tmp.0, &path)
        .await
        .map_err(ApiError::internal)?;
    // From here the guard covers the final name, until the row exists.
    let stored = TempFile(path);
    // New posters go last; the rest of the order is the admin's.
    let row: PosterRow = sqlx::query_as(
        "INSERT INTO poster (filename, title_above, title_below, active, created_at, sort_order) \
         VALUES (?, ?, ?, ?, ?, (SELECT COALESCE(MAX(sort_order) + 1, 0) FROM poster)) RETURNING *",
    )
    .bind(&filename)
    .bind(above)
    .bind(below)
    .bind(active)
    .bind(now())
    .fetch_one(&state.db.write)
    .await?;
    stored.keep();
    tracing::info!("[posters] added {filename}");
    Ok((StatusCode::CREATED, Json(row.to_json())).into_response())
}

// ── Edit, reorder, delete ───────────────────────────────────────────────────

pub async fn patch(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let body = input::object(body)?;
    // Validated in full before anything is written. `None`: leave it alone.
    let title = |key: &str| {
        body.contains_key(key)
            .then(|| input::opt_text(&body, key, MAX_TITLE))
            .transpose()
    };
    let (above, below) = (title("title_above")?, title("title_below")?);
    let active = body
        .contains_key("active")
        .then(|| input::flag(&body, "active"))
        .transpose()?;
    let sort_order = if body.contains_key("sort_order") {
        match want_int(
            &body,
            "sort_order",
            Some(-100_000),
            Some(100_000),
            false,
            false,
        )? {
            settings::Field::Int(n) => Some(n),
            _ => None,
        }
    } else {
        None
    };
    let row: Option<PosterRow> = sqlx::query_as(
        "UPDATE poster SET \
           title_above = CASE WHEN ?1 THEN ?2 ELSE title_above END, \
           title_below = CASE WHEN ?3 THEN ?4 ELSE title_below END, \
           active = COALESCE(?5, active), sort_order = COALESCE(?6, sort_order) \
         WHERE id = ?7 RETURNING *",
    )
    .bind(above.is_some())
    .bind(above.flatten())
    .bind(below.is_some())
    .bind(below.flatten())
    .bind(active)
    .bind(sort_order)
    .bind(id)
    .fetch_optional(&state.db.write)
    .await?;
    row.map(|r| Json(r.to_json())).ok_or_else(not_found)
}

/// `POST /api/posters/reorder {ids: [...]}`: those posters first, in that
/// order. Posters it doesn't name (uploaded in another tab, say) keep their
/// order after them, and ids that no longer exist are skipped.
pub async fn reorder(
    _admin: Admin,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<Value>> {
    let bad = || ApiError::bad_request("'ids' must be a list of poster ids, each at most once");
    let body = input::object(body)?;
    let ids: Vec<i64> = body
        .get("ids")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(Value::as_i64).collect())
        .ok_or_else(bad)?;
    let mut place = std::collections::HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        if place.insert(*id, i).is_some() {
            return Err(bad());
        }
    }
    let mut tx = state.db.write.begin().await?;
    let mut all: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM poster ORDER BY sort_order, created_at, id")
            .fetch_all(&mut *tx)
            .await?;
    // Stable, so the unnamed ones keep their relative order.
    all.sort_by_key(|id| place.get(id).copied().unwrap_or(usize::MAX));
    for (i, id) in all.iter().enumerate() {
        sqlx::query("UPDATE poster SET sort_order = ? WHERE id = ?")
            .bind(i64::try_from(i).unwrap_or(i64::MAX))
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete(
    _admin: Admin,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<StatusCode> {
    let filename: Option<String> =
        sqlx::query_scalar("DELETE FROM poster WHERE id = ? RETURNING filename")
            .bind(id)
            .fetch_optional(&state.db.write)
            .await?;
    let filename = filename.ok_or_else(not_found)?;
    // The name comes from the database, which #14 fills from a v1 file: check
    // it before it becomes a path to delete.
    if is_poster_name(&filename) {
        let path = state.config.images_dir.join(&filename);
        if let Err(e) = tokio::fs::remove_file(&path).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("[posters] could not remove {}: {e}", path.display());
        }
    } else {
        tracing::warn!("[posters] left {filename:?} on disk: not a poster file name");
    }
    Ok(StatusCode::NO_CONTENT)
}
