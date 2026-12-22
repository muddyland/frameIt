//! `GET /images/{file}` and `GET /videos/{file}`: the files under `IMAGES_DIR`
//! and `VIDEOS_DIR`, public as in legacy (a kiosk has no admin session).
//!
//! Threat: these are the only routes that turn a URL into a filesystem path.
//! The guard is an allowlist of the names the server generates itself, checked
//! on the percent-decoded path, so `..`, absolute paths, dotfiles, uploads in
//! progress and partial downloads have no URL at all. Below the media directory
//! a symlink is refused rather than followed, so one planted on a shared volume
//! can't publish another file. The type sent is fixed per extension, and
//! `nosniff` comes from [`crate::security`], so an uploaded file is never
//! treated as a page.
//!
//! Not covered: a process that can write to the volume and swaps a file for a
//! symlink between the check and the open. It could as well put the content
//! there itself.

use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::Body,
    extract::{Path as UrlPath, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tower_http::services::ServeFile;

use crate::error::ApiError;
use crate::state::AppState;

/// What Flask's `send_from_directory` sent: cache, but revalidate every time
/// (`Last-Modified` makes that a 304).
const CACHE_CONTROL: &str = "no-cache";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
    Gif,
}

impl ImageFormat {
    /// The extension the server stores this format under.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Gif => "gif",
        }
    }
}

/// Bytes [`sniff_image_format`] needs to see.
pub const SNIFF_LEN: usize = 12;

/// The image format by its magic bytes. A file name or a client's
/// `Content-Type` says nothing about what is inside.
pub fn sniff_image_format(head: &[u8]) -> Option<ImageFormat> {
    if head.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat::Jpeg)
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Some(ImageFormat::Webp)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else {
        None
    }
}

/// A poster file name: `<32 hex>.<ext>`, or v1's `<32 hex>_<sanitised upload
/// name>`, which stays valid because v2 keeps v1's images volume.
pub fn is_poster_name(name: &str) -> bool {
    let Some((id, rest)) = name.split_at_checked(32) else {
        return false;
    };
    if !id
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    if let Some(ext) = rest.strip_prefix('.') {
        return matches!(ext, "jpg" | "png" | "webp" | "gif");
    }
    rest.strip_prefix('_').is_some_and(|orig| {
        !orig.is_empty()
            && name.len() <= 255
            && orig
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}

/// The now-playing artwork (#6): one fixed name per format.
fn is_now_playing_path(path: &str) -> bool {
    matches!(
        path,
        "now_playing/current.jpg" | "now_playing/current.png" | "now_playing/current.webp"
    )
}

/// Eleven characters of YouTube's id alphabet. Nothing else ever reaches a file
/// name or yt-dlp's command line.
pub fn is_youtube_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// `<youtube id>.mp4` or its thumbnail `<youtube id>.jpg`.
fn is_video_name(name: &str) -> bool {
    name.strip_suffix(".mp4")
        .or_else(|| name.strip_suffix(".jpg"))
        .is_some_and(is_youtube_id)
}

fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

pub(crate) fn routes(state: AppState) -> Router {
    Router::new()
        // A wildcard only for the artwork's one subdirectory.
        .route("/images/{*path}", get(image))
        .route("/videos/{file}", get(video))
        .with_state(state)
}

async fn image(
    State(state): State<AppState>,
    UrlPath(path): UrlPath<String>,
    req: Request,
) -> Response {
    if !is_poster_name(&path) && !is_now_playing_path(&path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(&state.config.images_dir, &path, req).await
}

async fn video(
    State(state): State<AppState>,
    UrlPath(file): UrlPath<String>,
    req: Request,
) -> Response {
    if !is_video_name(&file) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(&state.config.videos_dir, &file, req).await
}

/// `rel` has passed one of the allowlists above.
async fn serve(root: &Path, rel: &str, req: Request) -> Response {
    let Some(path) = regular_file(root, rel).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Range and conditional requests are ServeFile's job.
    let mut resp = match ServeFile::new(path).try_call(req).await {
        Ok(r) => r.map(Body::new),
        Err(e) => return ApiError::internal(e).into_response(),
    };
    let headers = resp.headers_mut();
    if headers.contains_key(header::CONTENT_TYPE) {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type(rel)),
        );
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    resp
}

/// `root/rel` if it is a regular file reached without a symlink. `root` itself
/// may be one: that is the operator's choice.
async fn regular_file(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = root.to_owned();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let kind = tokio::fs::symlink_metadata(&path).await.ok()?.file_type();
        let expected = if parts.peek().is_some() {
            kind.is_dir()
        } else {
            kind.is_file()
        };
        if !expected {
            return None;
        }
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported: test_security.py::test_sniff_image_format, plus GIF (new in v2).
    #[test]
    fn sniffing() {
        let s = sniff_image_format;
        assert_eq!(s(b"\xff\xd8\xff\xe0rest"), Some(ImageFormat::Jpeg));
        assert_eq!(s(b"\x89PNG\r\n\x1a\nrest"), Some(ImageFormat::Png));
        assert_eq!(s(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
        assert_eq!(s(b"GIF89a..."), Some(ImageFormat::Gif));
        assert_eq!(s(b"GIF87a..."), Some(ImageFormat::Gif));
        for bad in [
            &b""[..],
            b"GIF88a",
            b"RIFF\0\0\0\0WAVE",
            b"RIFF",
            b"\xff\xd8",
            b"<svg xmlns=",
            b"<script>alert(1)</script>",
        ] {
            assert_eq!(s(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_generated_names_are_served() {
        let id = "0123456789abcdef0123456789abcdef";
        for ok in [
            format!("{id}.jpg"),
            format!("{id}.gif"),
            format!("{id}_movie-1.final.jpg"),
        ] {
            assert!(is_poster_name(&ok), "{ok}");
        }
        for bad in [
            String::new(),
            id.to_owned(),
            format!("{id}."),
            format!("{id}.svg"),
            format!("{id}.jpg/.."),
            format!("{id}_"),
            format!("{id}_a/b.jpg"),
            format!("{id}_a b.jpg"),
            format!("{id}_{}.jpg", "x".repeat(250)),
            format!("{}.jpg", id.to_uppercase()),
            format!("../{id}.jpg"),
            format!(".upload-{id}"),
            "é".repeat(20),
        ] {
            assert!(!is_poster_name(&bad), "{bad}");
        }
        assert!(is_video_name("dQw4w9WgXcQ.mp4") && is_video_name("-_w4w9WgXcQ.jpg"));
        for bad in [
            "dQw4w9WgXcQ",
            "dQw4w9WgXcQ.mp4.part",
            "dQw4w9WgXcQ.webm",
            "dQw4w9WgXc.mp4",
            "../4w9WgXcQ.mp4",
            "dQw4w9WgXcQ.f137.mp4",
        ] {
            assert!(!is_video_name(bad), "{bad}");
        }
    }
}
