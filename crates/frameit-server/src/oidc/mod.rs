//! Sign-in with an OpenID Connect provider: authorization code flow with PKCE.
//!
//! It is set up on the settings page. Everybody the lists there allow is an
//! administrator like the one with the password; there are no accounts or roles
//! behind it. The password always works as well and shares nothing with this, not
//! even the throttle, so neither a broken provider nor a typo in these settings
//! locks anybody out.
//!
//! Threats and what covers them:
//! - Somebody the provider knows, but who has no business here: with both lists
//!   empty nobody gets in. A user matches on `sub`, or on an address the provider
//!   marks as verified; never on a name, which people can often change
//!   themselves. Group names are compared whole.
//! - A forged or replayed answer: `state`, `nonce` and the PKCE verifier are random
//!   per sign-in, work once and only in the browser that started ([`flow`]), and
//!   the ID token is checked in [`jwt`].
//! - A forged `Host`: the redirect URL comes from the stored public URL.
//! - A copy of the database: the client secret in it is encrypted with a key
//!   derived from the secret key, and sessions are stored as hashes.
//! - A session that outlives its permission: every request compares the session
//!   with the settings as they are then ([`session_for`]).
//!
//! Not covered: what changes at the provider. FrameIT hears about somebody who was
//! removed there, or left a group, at that person's next sign-in, so a session
//! lasts [`SESSION_SECONDS`] and not a password session's 30 days. An
//! administrator can also have this server request any https address (the issuer
//! URL), which an administrator is trusted with.

mod flow;
mod jwt;
mod provider;

use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqliteExecutor};
use url::{Url, form_urlencoded};

use crate::auth::Admin;
use crate::error::{ApiError, ApiJson, ApiResult};
use crate::net::ClientIp;
use crate::session::{self, credential_hash, random_b64};
use crate::state::AppState;
use crate::throttle::LoginThrottle;
use crate::time::now;

use flow::{FLOW_LIFETIME, Flow, Flows};
use provider::{Discovery, Provider, error_code};

/// How long a sign-in lasts.
pub const SESSION_SECONDS: i64 = 86_400;
/// Marks the session cookie of a sign-in from here. A password session's starts
/// with `v1.`.
const COOKIE_PREFIX: &str = "o1.";
const FLOW_COOKIE: &str = "frameit_oidc";
const FLOW_PATH: &str = "/api/auth/oidc";
const MAX_NAME: usize = 100;
/// The longest `next` kept, in bytes: a longer one is replaced with `/` when
/// the sign-in starts, so neither the flow table nor a failed callback's
/// `Location` repeats it, and [`admin_page`] drops it as well.
const MAX_NEXT_LEN: usize = 2000;

/// Part of [`AppState`].
pub struct Oidc {
    provider: Provider,
    flows: Flows,
    /// Apart from the password's: failures here must not lock that out.
    throttle: LoginThrottle,
}

impl Oidc {
    pub fn new(extra_ca: Option<&std::path::Path>) -> Self {
        Self {
            provider: Provider::new(extra_ca),
            flows: Flows::default(),
            throttle: LoginThrottle::default(),
        }
    }

    /// Lifts every lockout. For tests, which make many attempts from one address.
    #[doc(hidden)]
    pub fn forget_attempts(&self) {
        self.throttle.clear(&start_key("unknown"));
        self.throttle.clear(&callback_key("unknown"));
    }
}

// ── Settings ────────────────────────────────────────────────────────────────

/// The stored settings, while single sign-on is on. No `Debug`: it holds the
/// client secret, if only encrypted.
#[derive(sqlx::FromRow)]
pub struct Config {
    public_url: String,
    issuer: String,
    client_id: String,
    sealed_secret: Option<String>,
    display_name: String,
    scopes: String,
    allowed_users: String,
    allowed_groups: String,
}

impl Config {
    /// `None` while single sign-on is off, or there is no local admin yet: the
    /// first one is made on the setup page and nowhere else.
    pub async fn load(db: impl SqliteExecutor<'_>) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(
            "SELECT public_url, oidc_issuer AS issuer, oidc_client_id AS client_id, \
             oidc_client_secret AS sealed_secret, oidc_display_name AS display_name, \
             oidc_scopes AS scopes, COALESCE(oidc_allowed_users, '') AS allowed_users, \
             COALESCE(oidc_allowed_groups, '') AS allowed_groups \
             FROM settings WHERE id = 1 AND oidc_enabled = 1 AND public_url IS NOT NULL \
             AND oidc_issuer IS NOT NULL AND oidc_client_id IS NOT NULL \
             AND EXISTS (SELECT 1 FROM admin_user)",
        )
        .fetch_optional(db)
        .await
    }

    /// What the sign-in page needs. The link is absolute, because the sign-in has
    /// to start on the address it ends on: the cookie belongs to that host.
    pub fn button(&self) -> Value {
        json!({ "name": self.display_name, "url": format!("{}{FLOW_PATH}/start", self.public_url) })
    }

    fn redirect_uri(&self) -> String {
        format!("{}{FLOW_PATH}/callback", self.public_url)
    }

    fn allows(&self, who: &Identity) -> bool {
        lines(&self.allowed_users).any(|u| {
            u == who.subject
                || (u.contains('@')
                    && who
                        .email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(u)))
        }) || lines(&self.allowed_groups).any(|g| who.groups.iter().any(|has| has == g))
    }
}

/// The entries of a list setting: one per line.
fn lines(list: &str) -> impl Iterator<Item = &str> {
    list.lines().map(str::trim).filter(|l| !l.is_empty())
}

/// Providers differ in whether their issuer ends with a slash, and people in
/// whether they copy it. It carries no meaning.
pub fn same_issuer(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The origin in `s`, as `scheme://host[:port]`; FrameIT is always at the root.
pub fn public_origin(s: &str) -> Option<String> {
    let url = Url::parse(s).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    plain.then(|| url.origin().ascii_serialization())
}

pub fn is_issuer_url(s: &str) -> bool {
    Url::parse(s).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

// ── People ──────────────────────────────────────────────────────────────────

/// What the provider says about somebody.
struct Identity {
    subject: String,
    /// For display and the log. Decides nothing.
    name: String,
    /// Only an address the provider has verified.
    email: Option<String>,
    groups: Vec<String>,
}

impl Identity {
    fn from_claims(claims: &Map<String, Value>) -> Self {
        let text = |key: &str| {
            let s = claims.get(key)?.as_str()?.trim();
            (!s.is_empty()).then(|| s.to_owned())
        };
        let verified = match claims.get("email_verified") {
            Some(Value::Bool(b)) => *b,
            // Some providers send it as text.
            Some(Value::String(s)) => s == "true",
            _ => false,
        };
        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let name = ["name", "preferred_username", "email"]
            .into_iter()
            .find_map(text)
            .unwrap_or_else(|| subject.clone());
        Self {
            name: name
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME)
                .collect(),
            email: text("email").filter(|_| verified),
            groups: match claims.get("groups") {
                Some(Value::Array(all)) => all
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                // One name. Not split: a comma or a space may be part of it.
                Some(Value::String(one)) => vec![one.clone()],
                _ => vec![],
            },
            subject,
        }
    }
}

/// Adds what the ID token leaves out. What it does say wins: that is signed.
fn add_userinfo(claims: &mut Map<String, Value>, info: Value) -> Result<(), String> {
    let Value::Object(info) = info else {
        return Err("userinfo is not an object".into());
    };
    if info.get("sub").and_then(Value::as_str) != claims.get("sub").and_then(Value::as_str) {
        return Err("userinfo describes somebody else than the ID token".into());
    }
    // An address and the word that it is verified have to come from one place.
    let has_email = claims.contains_key("email");
    if !has_email {
        claims.remove("email_verified");
    }
    for (key, value) in info {
        if !(has_email && key == "email_verified") {
            claims.entry(key).or_insert(value);
        }
    }
    Ok(())
}

// ── Sessions ────────────────────────────────────────────────────────────────

/// A signed-in session from the provider.
#[derive(Debug, Clone)]
pub struct OidcSession {
    pub token_hash: String,
    pub csrf: String,
    pub name: String,
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    token_hash: String,
    csrf: String,
    issuer: String,
    client_id: String,
    subject: String,
    name: String,
    email: Option<String>,
    groups: String,
}

impl SessionRow {
    /// Whether whoever this is may still be signed in under `config`. A `sub`
    /// means nothing at another issuer, so changing that ends the session too.
    fn allowed_by(&self, config: &Config) -> bool {
        same_issuer(&self.issuer, &config.issuer)
            && self.client_id == config.client_id
            && config.allows(&Identity {
                subject: self.subject.clone(),
                name: String::new(),
                email: self.email.clone(),
                groups: serde_json::from_str(&self.groups).unwrap_or_default(),
            })
    }
}

/// The session behind a session cookie's value, if it is one from here and the
/// settings still allow the person.
pub async fn session_for(state: &AppState, cookie: &str) -> ApiResult<Option<OidcSession>> {
    let Some(token) = cookie.strip_prefix(COOKIE_PREFIX) else {
        return Ok(None);
    };
    let row: Option<SessionRow> =
        sqlx::query_as("SELECT * FROM oidc_session WHERE token_hash = ? AND expires_at > ?")
            .bind(credential_hash(token))
            .bind(now())
            .fetch_optional(&state.db.read)
            .await?;
    let Some(row) = row else { return Ok(None) };
    let config = Config::load(&state.db.read).await?;
    Ok(config
        .is_some_and(|c| row.allowed_by(&c))
        .then_some(OidcSession {
            token_hash: row.token_hash,
            csrf: row.csrf,
            name: row.name,
        }))
}

/// Deletes the sessions the settings no longer allow. [`session_for`] refuses
/// them anyway; without this they would work again if the change was undone.
pub async fn end_disallowed(db: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let config = Config::load(&mut *db).await?;
    let rows: Vec<SessionRow> = sqlx::query_as("SELECT * FROM oidc_session")
        .fetch_all(&mut *db)
        .await?;
    for row in rows {
        if !config.as_ref().is_some_and(|c| row.allowed_by(c)) {
            end(&mut *db, &row.token_hash).await?;
            tracing::info!("[security] ended the OIDC session of {:?}", row.name);
        }
    }
    Ok(())
}

pub async fn end(db: impl SqliteExecutor<'_>, token_hash: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM oidc_session WHERE token_hash = ?")
        .bind(token_hash)
        .execute(db)
        .await
        .map(drop)
}

/// Ends every session, except the one with this hash.
pub async fn end_others(
    db: impl SqliteExecutor<'_>,
    keep: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM oidc_session WHERE token_hash IS NOT ?")
        .bind(keep)
        .execute(db)
        .await
        .map(drop)
}

/// Starts a session; returns the cookie's value. `None` if the settings changed
/// while the person was signing in and no longer allow it: the check and the
/// insert are one transaction, as is a change of the settings.
async fn begin_session(
    state: &AppState,
    who: &Identity,
    flow: &Flow,
) -> Result<Option<String>, sqlx::Error> {
    let token = random_b64(32);
    let mut tx = state.db.write.begin().await?;
    let config = Config::load(&mut *tx).await?;
    let Some(config) = config
        .filter(|c| c.issuer == flow.issuer && c.client_id == flow.client_id && c.allows(who))
    else {
        return Ok(None);
    };
    // Only the groups that count: the rest is nobody's business here.
    let groups: Vec<&String> = who
        .groups
        .iter()
        .filter(|has| lines(&config.allowed_groups).any(|g| g == *has))
        .collect();
    sqlx::query(
        "INSERT INTO oidc_session (token_hash, csrf, issuer, client_id, subject, name, email, \
         groups, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(credential_hash(&token))
    .bind(random_b64(32))
    .bind(&config.issuer)
    .bind(&config.client_id)
    .bind(&who.subject)
    .bind(&who.name)
    .bind(&who.email)
    .bind(json!(groups).to_string())
    .bind(now() + SESSION_SECONDS)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(format!("{COOKIE_PREFIX}{token}")))
}

// ── Routes ──────────────────────────────────────────────────────────────────

/// The admin page `next` names, as a path on this server; the dashboard if it
/// isn't one. The rule of `web/admin/afterLogin.ts`: only a path inside the app.
/// Resolved as a browser would, so `/../` can't lead out of it.
fn admin_page(next: &str) -> String {
    let inside =
        next.starts_with('/') && !next[1..].starts_with(['/', '\\']) && next.len() <= MAX_NEXT_LEN;
    Url::parse(&format!("http://app/admin{next}"))
        .ok()
        .filter(|url| inside && url.path().starts_with("/admin/"))
        .map_or_else(
            || "/admin/".to_owned(),
            |url| url[url::Position::BeforePath..].to_owned(),
        )
}

fn redirect(to: &str, cookies: &[String]) -> Response {
    let mut resp = StatusCode::SEE_OTHER.into_response();
    let mut add = |name: HeaderName, value: &str| {
        if let Ok(v) = HeaderValue::from_str(value) {
            resp.headers_mut().append(name, v);
        }
    };
    add(header::LOCATION, to);
    for cookie in cookies {
        add(header::SET_COOKIE, cookie);
    }
    resp
}

/// Back to the sign-in page, which has a text for each of these codes. `next` is
/// the page that was asked for, so that the password still leads there.
fn sign_in_page(error: &str, next: Option<&str>, cookies: &[String]) -> Response {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("error", error);
    if let Some(next) = next.filter(|n| *n != "/") {
        query.append_pair("redirect", next);
    }
    redirect(&format!("/admin/login?{}", query.finish()), cookies)
}

/// The first value of a query parameter. Not axum's `Query`, whose own errors
/// would be neither JSON nor a page.
fn param(query: Option<&str>, name: &str) -> Option<String> {
    form_urlencoded::parse(query?.as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

/// `SameSite=Lax`, not `Strict`: it has to come along when the provider sends the
/// browser back here.
fn flow_cookie(value: &str, max_age: u64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{FLOW_COOKIE}={value}; Path={FLOW_PATH}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    )
}

fn off() -> ApiError {
    ApiError::not_found("single sign-on is switched off")
}

fn secure_cookies(state: &AppState, config: &Config) -> bool {
    state.config.force_https || config.public_url.starts_with("https:")
}

/// `GET /api/auth/oidc/start?next=<page>` (public, throttled per client address):
/// sends the browser to the provider.
pub async fn start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let config = Config::load(&state.db.read).await?.ok_or_else(off)?;
    let next = param(query.as_deref(), "next").unwrap_or_else(|| "/".into());
    // Before the throttle and before the flow table: a `next` too long to be a
    // page is not worth keeping, and a failed callback must not repeat it in a
    // `Location` header a proxy may reject.
    let next = if next.len() > MAX_NEXT_LEN {
        "/".into()
    } else {
        next
    };
    if state.oidc.throttle.begin(&start_key(&ip)).is_err() {
        return Ok(sign_in_page("throttled", Some(&next), &[]));
    }
    let discovery = match state.oidc.provider.discover(&config.issuer).await {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("[oidc] the provider can't be used: {e}");
            return Ok(sign_in_page("provider", Some(&next), &[]));
        }
    };
    let flow = Flow {
        nonce: random_b64(32),
        verifier: random_b64(32),
        redirect_uri: config.redirect_uri(),
        next,
        issuer: config.issuer.clone(),
        client_id: config.client_id.clone(),
    };
    let mut url = discovery.authorization_endpoint.clone();
    let challenge = B64.encode(Sha256::digest(flow.verifier.as_bytes()));
    let nonce = flow.nonce.clone();
    let (flow_state, browser) = state.oidc.flows.add(flow);
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", &config.redirect_uri())
        .append_pair("scope", &config.scopes)
        .append_pair("state", &flow_state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    let secure = secure_cookies(&state, &config);
    let cookie = flow_cookie(&browser, FLOW_LIFETIME.as_secs(), secure);
    Ok(redirect(url.as_str(), &[cookie]))
}

// Counted apart, so that one sign-in is one attempt at each.
fn start_key(ip: &str) -> String {
    format!("start {ip}")
}

fn callback_key(ip: &str) -> String {
    format!("callback {ip}")
}

/// `GET /api/auth/oidc/callback` (public, throttled per client address): the
/// provider sends the browser here with a code.
pub async fn callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let config = Config::load(&state.db.read).await?.ok_or_else(off)?;
    let secure = secure_cookies(&state, &config);
    let done = flow_cookie("", 0, secure);
    if state.oidc.throttle.begin(&callback_key(&ip)).is_err() {
        return Ok(sign_in_page("throttled", None, &[done]));
    }
    let query = query.as_deref();

    // Before anything else is looked at: this browser started this sign-in, it
    // hasn't been finished yet, and the provider is still the same one.
    let flow = param(query, "state").and_then(|s| {
        session::cookies_named(&headers, FLOW_COOKIE)
            .into_iter()
            .find_map(|browser| state.oidc.flows.take(&s, browser))
    });
    let Some(flow) = flow.filter(|f| f.issuer == config.issuer && f.client_id == config.client_id)
    else {
        tracing::warn!("[security] OIDC callback from {ip} that belongs to no sign-in");
        return Ok(sign_in_page("expired", None, &[done]));
    };
    let failed = |error: &str| {
        Ok(sign_in_page(
            error,
            Some(&flow.next),
            std::slice::from_ref(&done),
        ))
    };

    let who = match identify(&state, &config, &flow, query).await {
        Ok(who) => who,
        Err(Failure::Denied) => {
            tracing::warn!("[security] the OIDC provider refused a sign-in from {ip}");
            return failed("denied");
        }
        Err(Failure::Other(e)) => {
            tracing::warn!("[security] OIDC sign-in from {ip} failed: {e}");
            return failed("failed");
        }
    };
    let Some(cookie) = begin_session(&state, &who, &flow).await? else {
        // Names what an administrator would put on the list.
        let groups: String = format!("{:?}", who.groups).chars().take(500).collect();
        tracing::warn!(
            "[security] OIDC sign-in from {ip} refused: {:?} is not on the list \
             (sub {:?}, verified e-mail {:?}, groups {groups})",
            who.name,
            who.subject,
            who.email.as_deref().unwrap_or("none"),
        );
        return failed("denied");
    };
    state.oidc.throttle.clear(&start_key(&ip));
    state.oidc.throttle.clear(&callback_key(&ip));
    tracing::info!(
        "[security] OIDC sign-in: {:?} (sub {:?}) from {ip}",
        who.name,
        who.subject
    );
    let cookie = session::set_cookie(&cookie, SESSION_SECONDS, secure);
    Ok(redirect(&admin_page(&flow.next), &[cookie, done]))
}

enum Failure {
    /// The provider itself said no.
    Denied,
    Other(String),
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

/// Who came back from the provider. Whether they may come in is not decided here.
async fn identify(
    state: &AppState,
    config: &Config,
    flow: &Flow,
    query: Option<&str>,
) -> Result<Identity, Failure> {
    let provider = &state.oidc.provider;
    let discovery = provider.discover(&config.issuer).await?;
    // RFC 9207: which provider this answer is from, if it says so.
    match param(query, "iss") {
        Some(iss) if !same_issuer(&iss, &discovery.issuer) => {
            return Err("the answer names another issuer".to_owned().into());
        }
        None if discovery.sends_iss => {
            return Err("the answer doesn't name its issuer".to_owned().into());
        }
        _ => {}
    }
    if let Some(error) = param(query, "error") {
        return Err(match error_code(Some(&error)) {
            "access_denied" => Failure::Denied,
            code => Failure::Other(format!("the provider answered {code}")),
        });
    }
    let code = param(query, "code").ok_or_else(|| "the answer has no code".to_owned())?;
    let secret = match &config.sealed_secret {
        None => None,
        Some(sealed) => Some(state.keys.open_secret(sealed).ok_or_else(|| {
            "the stored client secret can't be decrypted, because the secret key has \
             changed; enter it again"
                .to_owned()
        })?),
    };
    let tokens = provider
        .exchange(
            &discovery,
            &config.client_id,
            secret.as_deref(),
            &code,
            &flow.verifier,
            &flow.redirect_uri,
        )
        .await?;
    let keys = provider.keys(&discovery).await?;
    let expected = jwt::Expected {
        issuer: &discovery.issuer,
        client_id: &config.client_id,
        nonce: &flow.nonce,
    };
    let mut claims = jwt::verify_id_token(&tokens.id_token, &keys, &expected, now())?;
    if ["email", "groups", "name"]
        .iter()
        .any(|k| !claims.contains_key(*k))
    {
        fill_in(provider, &discovery, &tokens, &mut claims).await?;
    }
    Ok(Identity::from_claims(&claims))
}

async fn fill_in(
    provider: &Provider,
    discovery: &Discovery,
    tokens: &provider::Tokens,
    claims: &mut Map<String, Value>,
) -> Result<(), String> {
    match provider.userinfo(discovery, tokens).await {
        Ok(Some(info)) => add_userinfo(claims, info),
        Ok(None) => Ok(()),
        // The ID token may be enough. If not, the list refuses the person.
        Err(e) => {
            tracing::warn!("[oidc] userinfo: {e}");
            Ok(())
        }
    }
}

#[derive(serde::Deserialize)]
pub struct TestBody {
    issuer: String,
    #[serde(default)]
    scopes: String,
}

/// `POST /api/settings/oidc-test`: reads the provider's discovery document and
/// keys, for the values in the form, saved or not. Signs nobody in and doesn't
/// send the client secret, so it can't say whether that is right.
pub async fn test(
    _admin: Admin,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<TestBody>,
) -> ApiResult<Json<Value>> {
    let issuer = body.issuer.trim();
    if !is_issuer_url(issuer) {
        return Err(ApiError::bad_request("'issuer' must be an https URL"));
    }
    let (ok, message, warnings) = match state.oidc.provider.test(issuer, &body.scopes).await {
        Ok((message, warnings)) => (true, message, warnings),
        Err(e) => (false, e, vec![]),
    };
    Ok(Json(
        json!({ "ok": ok, "message": message, "warnings": warnings }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(users: &str, groups: &str) -> Config {
        Config {
            public_url: "https://frames.example.com".into(),
            issuer: "https://auth.example.com".into(),
            client_id: "frameit".into(),
            sealed_secret: None,
            display_name: "SSO".into(),
            scopes: "openid".into(),
            allowed_users: users.into(),
            allowed_groups: groups.into(),
        }
    }

    fn who(claims: Value) -> Identity {
        Identity::from_claims(claims.as_object().unwrap())
    }

    #[test]
    fn nobody_is_allowed_by_default() {
        let c = config("", " \n ");
        for claims in [
            json!({ "sub": "u1" }),
            json!({ "sub": "", "groups": ["", " "], "email": "", "email_verified": true }),
        ] {
            assert!(!c.allows(&who(claims)));
        }
    }

    #[test]
    fn users_match_on_sub_or_a_verified_address_only() {
        let c = config("ann@example.com\n  sub-7  \n", "");
        let address = |verified: Value| {
            let claims =
                json!({ "sub": "1", "email": "Ann@Example.com", "email_verified": verified });
            c.allows(&who(claims))
        };
        assert!(address(json!(true)) && address(json!("true")));
        for no in [json!(false), json!("false"), json!(1), json!(null)] {
            assert!(!address(no.clone()), "{no}");
        }
        assert!(c.allows(&who(json!({ "sub": "sub-7" }))));
        for claims in [
            json!({ "sub": "1", "email": "ann@example.com" }),
            json!({ "sub": "1", "preferred_username": "sub-7", "name": "ann@example.com" }),
            json!({ "sub": "SUB-7" }),
            json!({ "sub": "sub-77" }),
            json!({ "sub": "1", "groups": ["sub-7"] }),
            // An address on the list needs the @, or a name would do.
            json!({ "sub": "1", "email": "sub-7", "email_verified": true }),
        ] {
            assert!(!c.allows(&who(claims.clone())), "{claims}");
        }
    }

    #[test]
    fn groups_match_whole() {
        let c = config("", "admins\nframe it");
        let has = |groups: Value| c.allows(&who(json!({ "sub": "1", "groups": groups })));
        assert!(has(json!(["x", "admins"])) && has(json!(["frame it"])) && has(json!("admins")));
        for no in [
            json!([]),
            json!(["not-admins"]),
            json!(["admins2"]),
            json!(["Admins"]),
            json!(["admins@other.example"]),
            json!("not,admins"),
            json!("not admins"),
            json!([["admins"]]),
            json!({ "admins": true }),
        ] {
            assert!(!has(no.clone()), "{no}");
        }
    }

    #[test]
    fn userinfo_fills_gaps_and_overrides_nothing() {
        let merged = |token: Value, info: Value| {
            let mut claims = token.as_object().unwrap().clone();
            add_userinfo(&mut claims, info).map(|()| claims)
        };
        let c = merged(
            json!({ "sub": "1", "email": "a@x", "name": "signed" }),
            json!({ "sub": "1", "name": "other", "groups": ["g"], "email_verified": true }),
        )
        .unwrap();
        let want = json!({ "sub": "1", "email": "a@x", "name": "signed", "groups": ["g"] });
        assert_eq!(Value::Object(c), want);
        // Verified, says the token, about an address it doesn't name.
        let c = merged(
            json!({ "sub": "1", "email_verified": true }),
            json!({ "sub": "1", "email": "a@x" }),
        )
        .unwrap();
        assert!(Identity::from_claims(&c).email.is_none());
        for info in [json!({ "sub": "2" }), json!({}), json!([])] {
            assert!(merged(json!({ "sub": "1" }), info).is_err());
        }
    }

    #[test]
    fn only_a_page_of_the_admin_app_is_opened_afterwards() {
        for (next, page) in [
            ("/", "/admin/"),
            ("/settings#sso", "/admin/settings#sso"),
            ("/frames?x=1&y=/a", "/admin/frames?x=1&y=/a"),
            ("/ä b", "/admin/%C3%A4%20b"),
        ] {
            assert_eq!(admin_page(next), page);
        }
        for bad in [
            "",
            "frames",
            "//evil.example",
            "/\\evil.example",
            "https://evil.example",
            "javascript:alert(1)",
            "/../api/healthz",
            "/%2e%2e/kiosk/",
            "/a/../../kiosk/",
        ] {
            assert_eq!(admin_page(bad), "/admin/", "{bad:?}");
        }
        assert_eq!(admin_page(&format!("/{}", "a".repeat(2000))), "/admin/");
        // A line break can't split the header, nor hide a second slash.
        assert_eq!(
            admin_page("/\t/evil.example\r\nX: y"),
            "/admin//evil.exampleX:%20y"
        );
    }

    #[test]
    fn addresses() {
        for (s, origin) in [
            (
                "https://frames.example.com",
                Some("https://frames.example.com"),
            ),
            (
                "https://Frames.example.com:443/",
                Some("https://frames.example.com"),
            ),
            ("http://10.0.0.5:5000", Some("http://10.0.0.5:5000")),
            ("frames.example.com", None),
            ("ftp://frames.example.com", None),
            ("https://frames.example.com/app", None),
            ("https://u:p@frames.example.com", None),
            ("https://frames.example.com/?x", None),
            ("https://frames.example.com/#x", None),
            ("", None),
        ] {
            assert_eq!(public_origin(s).as_deref(), origin, "{s:?}");
        }
        assert!(is_issuer_url("https://auth.example.com/realms/home/"));
        for bad in [
            "http://auth.example.com",
            "auth.example.com",
            "https://u:p@auth.example.com",
            "https://auth.example.com/?tenant=1",
            "https://auth.example.com/#x",
            "",
        ] {
            assert!(!is_issuer_url(bad), "{bad:?}");
        }
        assert!(same_issuer("https://a/b/", "https://a/b"));
        assert!(!same_issuer("https://a/b", "https://a/c"));
    }
}
