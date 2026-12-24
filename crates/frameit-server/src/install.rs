//! `GET /install.sh`: the Pi installer, embedded in the binary.
//!
//! Public, because the Pi has no credential yet, and nothing in it is secret.
//! The only thing filled in is this server's address, in the usage text. The
//! enrollment token is passed on the command line, so it never appears in a
//! URL, a proxy log or a cached copy of the script.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::net::base_url;
use crate::state::AppState;

const TEMPLATE: &str = include_str!("install.sh");
const BASE_URL: &str = "{{ base_url }}";

/// The address comes from the request and lands in a script that runs as root.
/// [`base_url`] refuses a host with anything a shell would interpret.
pub async fn script(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(base) = base_url(&headers, &state.config) else {
        return (
            StatusCode::BAD_REQUEST,
            "cannot tell this server's address from the Host header\n",
        )
            .into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            // The body depends on the address it was asked for under.
            (header::CACHE_CONTROL, "no-store"),
        ],
        TEMPLATE.replace(BASE_URL, &base),
    )
        .into_response()
}
