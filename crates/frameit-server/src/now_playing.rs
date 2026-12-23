//! `POST /api/now-playing`: the Home Assistant integration reports what a media
//! player is doing, and the frames that opted in show it.
//!
//! The legacy contract, unchanged. Artwork has three meanings:
//! - an `image` file: new art, store it;
//! - `artwork=none`: this item has no art, so remove what is stored, or the
//!   previous cover would hang behind the new title;
//! - neither: nothing about the art. Heartbeats and pauses of the same item look
//!   like this, and the cover must stay.
//!
//! The body is multipart, or urlencoded when there is no image: that is what the
//! integration's HTTP client makes of a form without a file, and legacy took
//! both.
//!
//! Threat: this is a public route that stores a file. The bearer token (only its
//! sha256 is in the database; none is set until an admin makes one) is checked
//! before any of the body is read. The file's type comes from its first bytes,
//! and its name is one of three fixed ones, never the client's. The size limit
//! is `MAX_UPLOAD_MB`. Not covered: a holder of the token can put any picture and
//! text on the frames that opted in, which is what the token is for.

use std::collections::HashMap;
use std::path::Path;
use std::time::UNIX_EPOCH;

use axum::{
    Form, Json,
    extract::{FromRequest, Multipart, Request, State},
    http::{HeaderMap, StatusCode, header},
};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::auth::bearer;
use crate::error::{ApiError, ApiResult};
use crate::events::Event;
use crate::input::{self, MAX_TITLE};
use crate::media::ImageFormat;
use crate::session::credential_hash;
use crate::state::AppState;
use crate::time::now;
use crate::upload::{TempFile, multipart_error, receive_image};

const STATES: &[&str] = &["playing", "paused", "idle", "off"];
const NOT_AN_IMAGE: &str = "that file is not a valid JPEG, PNG or WebP image";

/// Where the artwork is, below `IMAGES_DIR` and so below `/images/`.
const DIR: &str = "now_playing";
/// One file name per format, so nothing piles up over a long listening session.
const FORMATS: [ImageFormat; 3] = [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::Webp];

fn image_filename(format: ImageFormat) -> String {
    format!("{DIR}/current.{}", format.extension())
}

/// The artwork's URL. The file name never changes, so the version is what tells
/// a browser that the picture has.
pub(crate) async fn image_url(images_dir: &Path, filename: &str) -> String {
    let url = format!("/images/{filename}");
    let modified = tokio::fs::metadata(images_dir.join(filename))
        .await
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    match modified {
        Some(t) => format!("{url}?v={}", t.as_millis()),
        None => url,
    }
}

async fn authorized(state: &AppState, headers: &HeaderMap) -> ApiResult<bool> {
    let Some(token) = bearer(headers) else {
        return Ok(false);
    };
    let stored: Option<String> =
        sqlx::query_scalar("SELECT now_playing_token_hash FROM settings WHERE id = 1")
            .fetch_one(&state.db.read)
            .await?;
    Ok(stored.is_some_and(|stored| {
        let sent = credential_hash(token);
        bool::from(stored.as_bytes().ct_eq(sent.as_bytes()))
    }))
}

type Image = (TempFile, ImageFormat);

/// The form's text fields and its image. Of a repeated field the first counts,
/// as in Flask.
async fn read_form(
    state: &AppState,
    req: Request,
) -> ApiResult<(HashMap<String, String>, Option<Image>)> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut fields = HashMap::new();
    let mut image = None;
    if content_type.starts_with("multipart/form-data") {
        let dir = state.config.images_dir.join(DIR);
        let mut form = Multipart::from_request(req, state)
            .await
            .map_err(|e| ApiError::new(e.status(), e.body_text()))?;
        while let Some(field) = form.next_field().await.map_err(multipart_error)? {
            let name = field.name().unwrap_or_default().to_owned();
            match field.file_name() {
                None => {
                    let text = field.text().await.map_err(multipart_error)?;
                    fields.entry(name).or_insert(text);
                }
                // A browser's empty file input has an empty file name.
                Some(file) if name == "image" && !file.is_empty() && image.is_none() => {
                    tokio::fs::create_dir_all(&dir)
                        .await
                        .map_err(ApiError::internal)?;
                    let (tmp, format) = receive_image(field, &dir, NOT_AN_IMAGE).await?;
                    if !FORMATS.contains(&format) {
                        return Err(ApiError::bad_request(NOT_AN_IMAGE));
                    }
                    image = Some((tmp, format));
                }
                Some(_) => {}
            }
        }
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        let Form(all) = Form::<Vec<(String, String)>>::from_request(req, state)
            .await
            .map_err(|e| match e.status() {
                StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(e.status(), e.body_text()),
                _ => ApiError::bad_request(e.body_text()),
            })?;
        for (name, value) in all {
            fields.entry(name).or_insert(value);
        }
    }
    // Anything else has no fields, and so no `state`: a 400, as in legacy.
    Ok((fields, image))
}

enum Artwork {
    New(Image),
    Clear,
    Keep,
}

struct Update {
    state: String,
    entity_id: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    artwork: Artwork,
}

impl Update {
    fn from_form(fields: &HashMap<String, String>, image: Option<Image>) -> ApiResult<Self> {
        let state = fields
            .get("state")
            .filter(|s| STATES.contains(&s.as_str()))
            .ok_or_else(|| {
                ApiError::bad_request(format!("'state' must be one of: {}", STATES.join(", ")))
            })?;
        let clear = match fields.get("artwork").map(String::as_str) {
            None | Some("") => false,
            Some("none") => true,
            Some(_) => return Err(ApiError::bad_request("'artwork' must be one of: none")),
        };
        let text = |key: &str| -> ApiResult<Option<String>> {
            let sent = fields.get(key).map_or("", String::as_str);
            Ok(Some(input::limited(key, sent, MAX_TITLE)?).filter(|s| !s.is_empty()))
        };
        Ok(Self {
            state: state.clone(),
            entity_id: text("entity_id")?,
            title: text("title")?,
            artist: text("artist")?,
            album: text("album")?,
            // An image that was sent wins over a stray `artwork=none`.
            artwork: match image {
                Some(image) => Artwork::New(image),
                None if clear => Artwork::Clear,
                None => Artwork::Keep,
            },
        })
    }

    /// Stores the update. The caller holds `state.now_playing`.
    ///
    /// New art is in place before the row names it, and old art goes only after
    /// the row has let go of it, so at no point does the row name a missing file.
    async fn store(self, state: &AppState) -> ApiResult<()> {
        let images = &state.config.images_dir;
        let (change_image, filename) = match self.artwork {
            Artwork::New((tmp, format)) => {
                let filename = image_filename(format);
                tokio::fs::rename(tmp.path(), images.join(&filename))
                    .await
                    .map_err(ApiError::internal)?;
                (true, Some(filename))
            }
            Artwork::Clear => (true, None),
            Artwork::Keep => (false, None),
        };
        sqlx::query(
            "UPDATE now_playing SET state = ?1, entity_id = ?2, title = ?3, artist = ?4, \
             album = ?5, updated_at = ?6, \
             image_filename = CASE WHEN ?7 THEN ?8 ELSE image_filename END WHERE id = 1",
        )
        .bind(self.state)
        .bind(self.entity_id)
        .bind(self.title)
        .bind(self.artist)
        .bind(self.album)
        .bind(now())
        .bind(change_image)
        .bind(&filename)
        .execute(&state.db.write)
        .await?;
        if change_image {
            for old in FORMATS.map(image_filename) {
                if Some(&old) == filename.as_ref() {
                    continue;
                }
                if let Err(e) = tokio::fs::remove_file(images.join(&old)).await
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!("[now-playing] could not remove {old}: {e}");
                }
            }
        }
        Ok(())
    }
}

pub async fn webhook(State(state): State<AppState>, req: Request) -> ApiResult<Json<Value>> {
    if !authorized(&state, req.headers()).await? {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid or missing now-playing token",
        ));
    }
    let (fields, image) = read_form(&state, req).await?;
    let update = Update::from_form(&fields, image)?;
    let playing = update.state.clone();
    // A task of its own: a client that hangs up drops this handler, and an update
    // stored halfway would show the new cover under the old title.
    let signalled = tokio::spawn(async move {
        // One at a time: two updates in different formats would otherwise delete
        // each other's file.
        let _one = state.now_playing.lock().await;
        update.store(&state).await?;
        let frames: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM frame WHERE show_now_playing = 1")
                .fetch_all(&state.db.read)
                .await?;
        // On a stop too, so the frame is back to its own content at once.
        for id in &frames {
            state.events.publish(Some(*id), Event::NowPlaying);
        }
        Ok::<_, ApiError>(frames.len())
    })
    .await??;
    Ok(Json(json!({
        "ok": true,
        "state": playing,
        "frames_signalled": signalled,
    })))
}
