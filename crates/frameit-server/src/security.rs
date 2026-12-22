//! Response hardening: one middleware on the top-level router, so every
//! response gets the headers, API, redirects, fallbacks and static files
//! alike.
//!
//! Threat: a logged-in admin's browser being turned against the admin UI.
//! Framing the UI (clickjacking) is stopped by `frame-ancestors 'self'` and
//! `X-Frame-Options`. An XSS bug in the Vue app is contained by a CSP with no
//! `'unsafe-inline'` scripts and no foreign origins outside the kiosk. MIME
//! sniffing is off (`nosniff`), referrers stay on this origin, and API
//! responses are `no-store` so the CSRF token and settings never land in a
//! shared cache. Not covered: a malicious extension or a compromised server.
//!
//! The Vite build has no inline scripts or `<style>` tags, and Vue's `:style`
//! bindings go through CSSOM, which CSP doesn't restrict, so no
//! `'unsafe-inline'` is needed anywhere. If a later item really needs more,
//! it changes the policy here, in this one place, and says why on #1.

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, header},
    middleware::Next,
    response::Response,
};

/// Everything outside `/kiosk/`: admin SPA, API, redirects, errors.
/// `i.ytimg.com` is for trailer thumbnails in the admin lists.
pub const DEFAULT_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data: blob: https://i.ytimg.com; media-src 'self'; connect-src 'self'; \
frame-src 'none'; frame-ancestors 'self'; object-src 'none'; base-uri 'self'; form-action 'self'";

/// `/kiosk/*`: the default plus the YouTube IFrame player, the fallback for
/// trailers that aren't cached yet (#10).
pub const KIOSK_CSP: &str = "default-src 'self'; \
script-src 'self' https://www.youtube.com https://s.ytimg.com; style-src 'self'; \
img-src 'self' data: blob: https://i.ytimg.com; media-src 'self'; connect-src 'self'; \
frame-src https://www.youtube.com https://www.youtube-nocookie.com; frame-ancestors 'self'; \
object-src 'none'; base-uri 'self'; form-action 'self'";

pub const HSTS: &str = "max-age=31536000; includeSubDomains";

/// The policy for a request path.
pub fn csp_for(path: &str) -> &'static str {
    if path.starts_with("/kiosk/") {
        KIOSK_CSP
    } else {
        DEFAULT_CSP
    }
}

/// Sets each header unless the handler already chose one (as the legacy
/// `setdefault` did), so a route can still override a header deliberately.
pub fn apply(path: &str, force_https: bool, headers: &mut HeaderMap) {
    let mut set = |name: HeaderName, value: &'static str| {
        headers
            .entry(name)
            .or_insert_with(|| HeaderValue::from_static(value));
    };
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "same-origin");
    set(header::X_FRAME_OPTIONS, "SAMEORIGIN");
    set(header::CONTENT_SECURITY_POLICY, csp_for(path));
    if force_https {
        set(header::STRICT_TRANSPORT_SECURITY, HSTS);
    }
    if path == "/api" || path.starts_with("/api/") {
        set(header::CACHE_CONTROL, "no-store");
    }
}

/// The middleware. State: `FORCE_HTTPS`.
pub async fn headers(State(force_https): State<bool>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    let mut resp = next.run(req).await;
    apply(&path, force_https, resp.headers_mut());
    resp
}
