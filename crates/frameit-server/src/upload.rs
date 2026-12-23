//! Receiving an uploaded image: shared by the posters and the now-playing
//! artwork.

use std::path::{Path, PathBuf};

use axum::extract::multipart::{Field, MultipartError};
use tokio::io::AsyncWriteExt;

use crate::config::hex;
use crate::error::{ApiError, ApiResult};
use crate::media::{ImageFormat, SNIFF_LEN, sniff_image_format};

/// A file that is deleted when dropped, unless it was moved into place. Covers
/// every way an upload can end early, a client hanging up included.
pub struct TempFile(PathBuf);

impl TempFile {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn keep(mut self) {
        self.0 = PathBuf::new();
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // Fails harmlessly after a rename (gone) or `keep` (no path).
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn multipart_error(e: MultipartError) -> ApiError {
    ApiError::new(e.status(), e.body_text())
}

pub fn random_name() -> ApiResult<String> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(ApiError::internal)?;
    Ok(hex(&raw))
}

/// Streams the upload to a temporary file in `dir`, where it can be renamed
/// into place, checking the magic bytes before more than the first chunk is
/// written. Anything that isn't an image is a 400 saying `not_an_image`.
pub async fn receive_image(
    mut field: Field<'_>,
    dir: &Path,
    not_an_image: &'static str,
) -> ApiResult<(TempFile, ImageFormat)> {
    let not_an_image = || ApiError::bad_request(not_an_image);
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
