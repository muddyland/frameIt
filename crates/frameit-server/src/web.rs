//! Static serving of the two web apps: the admin SPA at `/admin/` and the
//! kiosk page at `/kiosk/`.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};

use crate::assets::AssetSource;

#[derive(Clone, Copy)]
struct App {
    /// Directory under `web/dist` and URL prefix.
    name: &'static str,
    /// Serve `index.html` for unknown extension-less paths, so vue-router's
    /// history mode survives a reload on a deep link. Only the admin SPA routes
    /// client-side; the kiosk is one page, so anything else there is a 404.
    history_fallback: bool,
}

const ADMIN: App = App {
    name: "admin",
    history_fallback: true,
};
const KIOSK: App = App {
    name: "kiosk",
    history_fallback: false,
};

pub(crate) fn routes(assets: Arc<dyn AssetSource>) -> Router {
    let mut router = Router::new();
    for app in [ADMIN, KIOSK] {
        let root = format!("/{}", app.name);
        let index = format!("/{}/", app.name);
        let target = index.clone();
        router = router
            .route(
                &root,
                get(move || async move { Redirect::permanent(&target) }),
            )
            .route(
                &index,
                get(move |State(a): State<Arc<dyn AssetSource>>| async move {
                    serve(a.as_ref(), app, "")
                }),
            )
            .route(
                &format!("/{}/{{*path}}", app.name),
                get(
                    move |State(a): State<Arc<dyn AssetSource>>, Path(path): Path<String>| async move {
                        serve(a.as_ref(), app, &path)
                    },
                ),
            );
    }
    router.with_state(assets)
}

/// `path` is percent-decoded and relative to the app's prefix.
fn serve(assets: &dyn AssetSource, app: App, path: &str) -> Response {
    if !is_clean(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = if path.is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path.to_owned()
    };
    if let Some(body) = assets.get(&format!("{}/{file}", app.name)) {
        return file_response(&file, body.into_owned());
    }
    // A missing file with an extension (a stale hashed chunk, a typo'd image)
    // stays a 404: answering it with index.html would hand the browser HTML
    // where it expects JavaScript and hide the real error.
    if app.history_fallback
        && !last_segment(path).contains('.')
        && let Some(body) = assets.get(&format!("{}/index.html", app.name))
    {
        return file_response("index.html", body.into_owned());
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Rejects `.`/`..` segments, empty segments and backslashes. The embedded
/// tree can't be escaped anyway (lookups are exact keys, nothing touches the
/// filesystem), so this is about keeping odd paths from resolving to files at
/// all rather than about traversal.
fn is_clean(path: &str) -> bool {
    if path.contains('\\') || path.contains('\0') {
        return false;
    }
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    trimmed.is_empty()
        || trimmed
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn last_segment(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_response(file: &str, body: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(file).first_or_octet_stream();
    // Vite fingerprints everything under assets/, so those can be cached
    // forever; index.html must be revalidated or a deploy never reaches the
    // browser.
    let cache = if file.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut resp = body.into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(mime.as_ref()) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::is_clean;

    #[test]
    fn clean_paths() {
        for p in ["", "assets/a.js", "frames/7", "frames/7/"] {
            assert!(is_clean(p), "{p:?}");
        }
        for p in ["..", "../x", "a/../b", "./a", "a//b", "a\\b", "/etc/passwd"] {
            assert!(!is_clean(p), "{p:?}");
        }
    }
}
