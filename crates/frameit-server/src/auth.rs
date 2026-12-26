//! Admin authentication: the [`Admin`] extractor every admin handler takes,
//! and the `/api/auth/*` routes.
//!
//! Three credentials prove an admin:
//! - the signed session cookie ([`crate::session`]), after a password login;
//! - the same cookie after a sign-in through an OpenID Connect provider
//!   ([`crate::oidc`]). On both, every non-GET request must also carry
//!   `X-CSRF-Token`;
//! - an API token, `Authorization: Bearer <token>` ([`crate::api_tokens`]).
//!   Full admin scope, and exempt from CSRF: a browser never attaches it on
//!   its own, so a cross-site page can't make a request carrying it.
//!
//! Only the `Bearer` scheme is read. Any other `Authorization` header (Basic
//! auth from a reverse proxy in front, say) is ignored, and the cookie decides.
//! A `Bearer` header that doesn't match a token is a 401 even when a valid
//! cookie is present, so a script with a stale token fails loudly instead of
//! riding on someone's browser session.

use std::sync::OnceLock;

use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiJson, ApiResult};
use crate::net::ClientIp;
use crate::oidc::{self, OidcSession};
use crate::password::{self, Verdict};
use crate::session::{self, CSRF_HEADER, Session};
use crate::state::AppState;
use crate::time::now;

/// Legacy `MIN_PASSWORD_LENGTH`.
pub const MIN_PASSWORD_LENGTH: usize = 8;
/// Bounds the work one login can ask for; nobody types more.
pub const MAX_PASSWORD_LENGTH: usize = 1024;
pub const MAX_USERNAME_LENGTH: usize = 64;

/// An authenticated admin. Take it as the FIRST argument of every admin
/// handler, before any other extractor, so an unauthenticated request is
/// rejected before its path or body is even parsed.
#[derive(Debug, Clone)]
pub struct Admin {
    pub via: Via,
}

#[derive(Debug, Clone)]
pub enum Via {
    Session {
        session: Session,
        username: String,
        password_hash: String,
    },
    Oidc(OidcSession),
    ApiToken {
        id: i64,
    },
}

fn unauthorized() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "not authenticated")
}

fn csrf_rejected() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "CSRF token missing or invalid")
}

fn is_safe_method(m: &Method) -> bool {
    matches!(
        *m,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    )
}

/// The token in `Authorization: Bearer <token>`, if that is the scheme.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: i64,
    username: String,
    password_hash: String,
}

/// Who a session cookie stands for.
enum SignedIn {
    Password(Session, UserRow),
    Oidc(OidcSession),
}

impl SignedIn {
    fn csrf(&self) -> &str {
        match self {
            Self::Password(s, _) => &s.csrf,
            Self::Oidc(s) => &s.csrf,
        }
    }

    fn user(&self) -> Value {
        match self {
            Self::Password(_, u) => user_json(u.id, &u.username),
            Self::Oidc(s) => oidc_user_json(s),
        }
    }
}

/// The admin behind the request's session cookie, if any cookie verifies and is
/// still good: a password session matches its user's current password hash, an
/// OIDC session the current settings.
async fn session_admin(state: &AppState, headers: &HeaderMap) -> ApiResult<Option<SignedIn>> {
    let t = now();
    for value in session::cookie_values(headers) {
        let Some(s) = Session::decode(value, &state.keys, t) else {
            if let Some(s) = oidc::session_for(state, value).await? {
                return Ok(Some(SignedIn::Oidc(s)));
            }
            continue;
        };
        let user: Option<UserRow> =
            sqlx::query_as("SELECT id, username, password_hash FROM admin_user WHERE id = ?")
                .bind(s.user_id)
                .fetch_optional(&state.db.read)
                .await?;
        if let Some(u) = user
            && session::password_fingerprint(&u.password_hash) == s.fingerprint
        {
            return Ok(Some(SignedIn::Password(s, u)));
        }
    }
    Ok(None)
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        if let Some(token) = bearer(&parts.headers) {
            return match crate::api_tokens::authenticate(state, token).await? {
                Some(id) => Ok(Self {
                    via: Via::ApiToken { id },
                }),
                None => Err(unauthorized()),
            };
        }
        let Some(admin) = session_admin(state, &parts.headers).await? else {
            return Err(unauthorized());
        };
        if !is_safe_method(&parts.method) {
            let sent = parts
                .headers
                .get(CSRF_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if !session::csrf_matches(admin.csrf(), sent) {
                tracing::warn!(
                    "[security] CSRF rejection on {} {}",
                    parts.method,
                    parts.uri.path()
                );
                return Err(csrf_rejected());
            }
        }
        let via = match admin {
            SignedIn::Password(session, user) => Via::Session {
                session,
                username: user.username,
                password_hash: user.password_hash,
            },
            SignedIn::Oidc(s) => Via::Oidc(s),
        };
        Ok(Self { via })
    }
}

// ── Password hashing off the async runtime, a few at a time ─────────────────

/// `stored = None` verifies against [`dummy_hash`] and never matches.
async fn verify_blocking(
    state: &AppState,
    pw: String,
    stored: Option<String>,
) -> ApiResult<Verdict> {
    let slot = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(ApiError::internal)?;
    let known = stored.is_some();
    let verdict = tokio::task::spawn_blocking(move || {
        // The slot lives as long as the hash, not as long as the request: a
        // client that hangs up drops this future, but a spawn_blocking task
        // that has started cannot be cancelled.
        let _slot = slot;
        password::verify(&pw, stored.as_deref().unwrap_or_else(|| dummy_hash()))
    })
    .await?;
    Ok(if known { verdict } else { Verdict::Mismatch })
}

async fn hash_blocking(state: &AppState, pw: String) -> ApiResult<String> {
    let slot = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(ApiError::internal)?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        password::hash(&pw)
    })
    .await?
    .map_err(ApiError::internal)
}

/// Verified when the username doesn't exist, so an unknown user costs the
/// same argon2 work as a wrong password and the response time doesn't say
/// which usernames exist.
fn dummy_hash() -> &'static str {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(|| password::hash("frameit-no-such-user").unwrap_or_default())
}

// ── Responses ───────────────────────────────────────────────────────────────

fn signed_in(state: &AppState, status: StatusCode, s: &Session, user: Value) -> Response {
    let cookie = session::set_cookie(
        &s.encode(&state.keys),
        session::SESSION_SECONDS,
        state.config.force_https,
    );
    let mut resp = (status, Json(json!({ "user": user, "csrf": s.csrf }))).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

fn user_json(id: i64, username: &str) -> Value {
    json!({ "id": id, "username": username, "sso": false })
}

/// There is no account behind an OIDC session, so there is no id either.
fn oidc_user_json(s: &OidcSession) -> Value {
    json!({ "id": null, "username": s.name, "sso": true })
}

fn check_new_password(pw: &str, field: &str) -> ApiResult<()> {
    if pw.chars().count() < MIN_PASSWORD_LENGTH {
        return Err(ApiError::bad_request(format!(
            "{field} must be at least {MIN_PASSWORD_LENGTH} characters"
        )));
    }
    if pw.len() > MAX_PASSWORD_LENGTH {
        return Err(ApiError::bad_request(format!(
            "{field} must be at most {MAX_PASSWORD_LENGTH} bytes"
        )));
    }
    Ok(())
}

async fn admin_count(state: &AppState) -> ApiResult<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&state.db.read)
        .await?)
}

// ── Routes ──────────────────────────────────────────────────────────────────

/// `GET /api/auth/session` (public): whether setup is needed, who is signed
/// in, this session's CSRF token, and the button of the sign-in provider
/// while that is on. Looks at the cookie only; an API token client has no use
/// for a CSRF token.
pub async fn get_session(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let setup_required = admin_count(&state).await? == 0;
    let admin = session_admin(&state, &headers).await?;
    let sso = oidc::Config::load(&state.db.read).await?;
    let body = json!({
        "setup_required": setup_required,
        "user": admin.as_ref().map(SignedIn::user),
        "csrf": admin.as_ref().map(SignedIn::csrf),
        "sso": sso.map(|c| c.button()),
    });
    Ok(Json(body).into_response())
}

#[derive(Deserialize)]
pub struct SetupBody {
    username: String,
    password: String,
    /// Optional: when sent, it must match `password`.
    confirm: Option<String>,
}

/// `POST /api/auth/setup` (public, only while no admin exists): creates the
/// first admin and signs it in.
///
/// Public by necessity, like the legacy `/admin/setup`: until it runs, anyone
/// who reaches the server can claim it. It takes JSON only, so a cross-site
/// page can't submit it from a visitor's browser (that needs a CORS preflight,
/// which this server never grants).
pub async fn setup(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<SetupBody>,
) -> ApiResult<Response> {
    let username = body.username.trim().to_owned();
    if username.is_empty() {
        return Err(ApiError::bad_request("username and password are required"));
    }
    if username.chars().count() > MAX_USERNAME_LENGTH {
        return Err(ApiError::bad_request(format!(
            "username must be at most {MAX_USERNAME_LENGTH} characters"
        )));
    }
    if body.confirm.as_ref().is_some_and(|c| *c != body.password) {
        return Err(ApiError::bad_request("passwords do not match"));
    }
    check_new_password(&body.password, "password")?;
    // Cheap check before the expensive hash; the INSERT below is what
    // actually decides a race between two setups.
    if admin_count(&state).await? > 0 {
        return Err(ApiError::new(StatusCode::CONFLICT, "already set up"));
    }
    let hash = hash_blocking(&state, body.password).await?;
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO admin_user (username, password_hash) \
         SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM admin_user) RETURNING id",
    )
    .bind(&username)
    .bind(&hash)
    .fetch_optional(&state.db.write)
    .await?;
    let Some(id) = id else {
        return Err(ApiError::new(StatusCode::CONFLICT, "already set up"));
    };
    tracing::info!("[security] first admin {username:?} created");
    let s = Session::new(id, &hash, now());
    Ok(signed_in(
        &state,
        StatusCode::CREATED,
        &s,
        user_json(id, &username),
    ))
}

#[derive(Deserialize)]
pub struct LoginBody {
    username: String,
    password: String,
}

/// `POST /api/auth/login` (public, throttled per client address). A legacy
/// werkzeug hash is replaced with argon2id on the first successful login.
pub async fn login(
    State(state): State<AppState>,
    ClientIp(key): ClientIp,
    ApiJson(body): ApiJson<LoginBody>,
) -> ApiResult<Response> {
    if let Err(secs) = state.throttle.begin(&key) {
        let mut e = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "too many failed attempts; try again in {} minute(s)",
                secs / 60 + 1
            ),
        );
        e.retry_after = Some(secs);
        return Err(e);
    }
    let username = body.username.trim().to_owned();
    let user: Option<UserRow> =
        sqlx::query_as("SELECT id, username, password_hash FROM admin_user WHERE username = ?")
            .bind(&username)
            .fetch_optional(&state.db.read)
            .await?;
    let too_long = body.password.len() > MAX_PASSWORD_LENGTH;
    let stored = user.as_ref().map(|u| u.password_hash.clone());
    let verdict = if too_long {
        Verdict::Mismatch
    } else {
        verify_blocking(&state, body.password.clone(), stored).await?
    };
    let (Some(mut user), true) = (user, verdict.matched()) else {
        let shown: String = username.chars().take(64).collect();
        tracing::warn!("[security] failed login for {shown:?} from {key}");
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid username or password",
        ));
    };
    state.throttle.clear(&key);
    if verdict == Verdict::OkRehash {
        let new_hash = hash_blocking(&state, body.password).await?;
        // Compare-and-set: if the hash changed meanwhile (a concurrent
        // password change), keep that one.
        let done = sqlx::query(
            "UPDATE admin_user SET password_hash = ? WHERE id = ? AND password_hash = ?",
        )
        .bind(&new_hash)
        .bind(user.id)
        .bind(&user.password_hash)
        .execute(&state.db.write)
        .await?
        .rows_affected();
        if done == 1 {
            tracing::info!(
                "[security] rehashed legacy password for {:?}",
                user.username
            );
            user.password_hash = new_hash;
        }
    }
    let s = Session::new(user.id, &user.password_hash, now());
    Ok(signed_in(
        &state,
        StatusCode::OK,
        &s,
        user_json(user.id, &user.username),
    ))
}

/// `POST /api/auth/logout`: clears the cookie in this browser. Other sessions
/// stay valid; changing the password ends them all. An OIDC session is over for
/// good, but its person stays signed in at the provider.
pub async fn logout(admin: Admin, State(state): State<AppState>) -> ApiResult<Response> {
    if let Via::Oidc(s) = &admin.via {
        oidc::end(&state.db.write, &s.token_hash).await?;
    }
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&session::clear_cookie(state.config.force_https)) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

#[derive(Deserialize)]
pub struct PasswordBody {
    current: String,
    new: String,
}

/// `POST /api/auth/password`: needs the current password, and a session (an
/// API token has full admin scope, but isn't a person's password login, so it
/// can't change one). Every other session ends, those from the OIDC provider
/// too; this one gets a new cookie.
///
/// From an OIDC session it changes the password of the one local admin, on the
/// same condition: the current password. Being let in by the provider is not a
/// way to reset it.
pub async fn change_password(
    admin: Admin,
    State(state): State<AppState>,
    ClientIp(key): ClientIp,
    ApiJson(body): ApiJson<PasswordBody>,
) -> ApiResult<Response> {
    let (user, oidc_session) = match admin.via {
        Via::Session {
            session,
            username,
            password_hash,
        } => {
            let id = session.user_id;
            let user = UserRow {
                id,
                username,
                password_hash,
            };
            (user, None)
        }
        Via::Oidc(s) => {
            // Setup makes exactly one.
            let user = sqlx::query_as(
                "SELECT id, username, password_hash FROM admin_user ORDER BY id LIMIT 1",
            )
            .fetch_one(&state.db.read)
            .await?;
            (user, Some(s))
        }
        Via::ApiToken { .. } => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "sign in with a password to change it",
            ));
        }
    };
    // A stolen session must not get unlimited guesses at the password.
    if let Err(secs) = state.throttle.begin(&key) {
        let mut e = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too many failed attempts");
        e.retry_after = Some(secs);
        return Err(e);
    }
    let matched = body.current.len() <= MAX_PASSWORD_LENGTH
        && verify_blocking(&state, body.current, Some(user.password_hash.clone()))
            .await?
            .matched();
    if !matched {
        return Err(ApiError::bad_request("current password is incorrect"));
    }
    state.throttle.clear(&key);
    check_new_password(&body.new, "new password")?;
    let new_hash = hash_blocking(&state, body.new).await?;
    let mut tx = state.db.write.begin().await?;
    let done =
        sqlx::query("UPDATE admin_user SET password_hash = ? WHERE id = ? AND password_hash = ?")
            .bind(&new_hash)
            .bind(user.id)
            .bind(&user.password_hash)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if done != 1 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "the password was changed meanwhile; sign in again",
        ));
    }
    let keep = oidc_session.as_ref().map(|s| s.token_hash.as_str());
    oidc::end_others(&mut *tx, keep).await?;
    tx.commit().await?;
    tracing::info!(
        "[security] password changed for {:?}; other sessions ended",
        user.username
    );
    // This session isn't bound to the password, so its cookie stays as it is.
    if let Some(s) = oidc_session {
        return Ok(Json(json!({ "user": oidc_user_json(&s), "csrf": s.csrf })).into_response());
    }
    let s = Session::new(user.id, &new_hash, now());
    Ok(signed_in(
        &state,
        StatusCode::OK,
        &s,
        user_json(user.id, &user.username),
    ))
}

#[cfg(test)]
mod tests {
    use super::bearer;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn only_the_bearer_scheme_is_read() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::AUTHORIZATION, HeaderValue::from_str(v).unwrap());
            m
        };
        assert_eq!(bearer(&h("Bearer abc")), Some("abc"));
        assert_eq!(bearer(&h("bearer  abc ")), Some("abc"));
        assert_eq!(bearer(&h("Basic dXNlcjpwYXNz")), None);
        assert_eq!(bearer(&h("Bearer")), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}
