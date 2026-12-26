//! Single sign-on (#64) against a throwaway provider (`common/provider.rs`).

mod common;
#[path = "common/provider.rs"]
mod provider;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::sync::Once;
use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use common::{ADMIN, Client, PASSWORD, Resp, TestServer};
use frameit_server::{session::credential_hash, throttle::LOGIN_MAX_ATTEMPTS, time::now};
use provider::{ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET, Provider};
use serde_json::{Value, json};
use url::Url;

const PUBLIC_URL: &str = "https://frames.example.com";

struct Rig {
    server: TestServer,
    provider: Provider,
}

impl Rig {
    /// A set-up server with single sign-on on, and `allowed` over its settings.
    async fn new(allowed: Value) -> Self {
        let rig = Self::off().await;
        let mut settings = json!({
            "public_url": PUBLIC_URL,
            "oidc_enabled": true,
            "oidc_issuer": rig.provider.issuer(),
            "oidc_client_id": CLIENT_ID,
            "oidc_client_secret": CLIENT_SECRET,
            "oidc_display_name": "Home",
        });
        for (k, v) in allowed.as_object().unwrap() {
            settings[k] = v.clone();
        }
        rig.configure(settings).await;
        rig
    }

    async fn off() -> Self {
        capture_log();
        let provider = Provider::start().await;
        let ca = provider.ca_file().display().to_string();
        let server = TestServer::with_env(&[("SSL_CERT_FILE", &ca)]).await;
        server.admin().await;
        Self { server, provider }
    }

    /// Changes settings as the administrator with the password.
    async fn configure(&self, settings: Value) {
        let (mut admin, _) = self.server.login(PASSWORD).await;
        let r = admin.patch_json("/api/settings", &settings).await;
        assert_eq!(r.status, StatusCode::OK, "{settings}: {}", r.body);
    }

    fn browser(&self) -> Browser<'_> {
        Browser {
            client: self.server.client(),
            flow: None,
        }
    }

    /// The whole way through the provider, in a new browser.
    async fn sign_in(&self) -> (Client<'_>, Resp) {
        let mut b = self.browser();
        let query = b.start("/").await;
        let r = b.come_back(&self.answer(&query)).await;
        (b.client, r)
    }

    /// The provider's answer to a sign-in that was started with `query`.
    fn answer(&self, query: &HashMap<String, String>) -> Vec<(&'static str, String)> {
        vec![
            ("code", self.provider.approve(query)),
            ("state", query["state"].clone()),
        ]
    }

    async fn refused(&self, why: &str) {
        let (mut c, r) = self.sign_in().await;
        assert_refused(&r, why);
        assert_signed_out(&mut c).await;
    }
}

/// [`Client`] keeps the session cookie; this adds the one of a started sign-in.
struct Browser<'a> {
    client: Client<'a>,
    flow: Option<String>,
}

impl Browser<'_> {
    /// Opens the start link; returns the query of the provider's page.
    async fn start(&mut self, next: &str) -> HashMap<String, String> {
        let next: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
        let r = self
            .client
            .get(&format!("/api/auth/oidc/start?next={next}"))
            .await;
        // Not a session, which is what the client took it for.
        self.client.cookie = None;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        let cookie = cookies(&r).remove(0);
        for flag in [
            "frameit_oidc=",
            "; Path=/api/auth/oidc;",
            "; HttpOnly",
            "; SameSite=Lax",
            "; Secure",
        ] {
            assert!(cookie.contains(flag), "{flag} is missing: {cookie}");
        }
        self.flow = cookie.split(';').next().map(str::to_owned);
        query_of(location(&r))
    }

    async fn come_back(&mut self, answer: &[(&str, String)]) -> Resp {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(answer)
            .finish();
        self.client.cookie = self.flow.clone();
        let r = self
            .client
            .get(&format!("/api/auth/oidc/callback?{query}"))
            .await;
        // As a browser: the session cookie is one of several.
        self.client.cookie = cookies(&r)
            .into_iter()
            .find(|c| c.starts_with("frameit_session="))
            .map(|c| c.split(';').next().unwrap().to_owned());
        r
    }
}

fn cookies(r: &Resp) -> Vec<String> {
    r.headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

fn location(r: &Resp) -> &str {
    r.headers[header::LOCATION].to_str().unwrap()
}

fn query_of(url: &str) -> HashMap<String, String> {
    let base = Url::parse(PUBLIC_URL).unwrap();
    base.join(url).unwrap().query_pairs().into_owned().collect()
}

#[track_caller]
fn assert_refused(r: &Resp, why: &str) {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let to = location(r);
    assert!(to.starts_with("/admin/login?"), "{to}");
    assert_eq!(query_of(to).get("error").map(String::as_str), Some(why));
    let all = cookies(r);
    assert!(
        !all.iter().any(|c| c.starts_with("frameit_session")),
        "{all:?}"
    );
}

async fn assert_signed_out(c: &mut Client<'_>) {
    let r = c.get("/api/settings").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(c.get("/api/auth/session").await.json()["user"].is_null());
}

async fn assert_signed_in(c: &mut Client<'_>) {
    let r = c.get("/api/settings").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn by_sub() -> Value {
    json!({ "oidc_allowed_users": "user-1" })
}

// ── Signing in ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn an_allowed_user_gets_in_as_an_admin() {
    let rig = Rig::new(by_sub()).await;
    rig.provider
        .set(|b| b.claims = json!({ "name": "Ann", "email": "a@x", "groups": [] }));
    let s = rig.server.get("/api/auth/session").await.json();
    let start = format!("{PUBLIC_URL}/api/auth/oidc/start");
    assert_eq!(s["sso"], json!({ "name": "Home", "url": start }));

    let mut b = rig.browser();
    let query = b.start("/settings#sso").await;
    let want = |k: &str, v: &str| assert_eq!(query[k], v, "{k}");
    want("response_type", "code");
    want("client_id", CLIENT_ID);
    want("scope", "openid email profile");
    want("code_challenge_method", "S256");
    want("tenant", "1");
    want(
        "redirect_uri",
        &format!("{PUBLIC_URL}/api/auth/oidc/callback"),
    );
    for k in ["state", "nonce", "code_challenge"] {
        assert_eq!(query[k].len(), 43, "{k}");
    }
    assert!(!query.contains_key("client_secret"));

    let r = b.come_back(&rig.answer(&query)).await;
    assert_eq!(location(&r), "/admin/settings#sso", "{}", r.body);
    let all = cookies(&r);
    let session = &all[0];
    for flag in ["Max-Age=86400;", "; HttpOnly", "; SameSite=Lax", "; Secure"] {
        assert!(session.contains(flag), "{flag} is missing: {session}");
    }
    assert!(all[1].starts_with("frameit_oidc=;") && all[1].contains("Max-Age=0"));

    let mut c = b.client;
    let s = c.get("/api/auth/session").await.json();
    assert_eq!(
        s["user"],
        json!({ "id": null, "username": "Ann", "sso": true })
    );
    assert_signed_in(&mut c).await;
    // Everything an admin may do, with the same CSRF protection.
    let change = json!({ "pool_order": "sequential" });
    let r = c.patch_json("/api/settings", &change).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let csrf = c.csrf.take();
    let r = c.patch_json("/api/settings", &change).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    c.csrf = csrf;

    // Signing out ends the session itself, not only the cookie.
    let cookie = c.cookie.clone();
    assert_eq!(c.post("/api/auth/logout").await.status, StatusCode::OK);
    c.cookie = cookie;
    assert_signed_out(&mut c).await;
}

#[tokio::test]
async fn who_gets_in_and_who_does_not() {
    let verified = json!({ "email": "Ann@Example.com", "email_verified": true });
    let unverified = json!({ "email": "ann@example.com", "email_verified": false });
    let named = json!({ "preferred_username": "ann@example.com", "name": "ann@example.com" });
    let users = json!({ "oidc_allowed_users": "ann@example.com\nuser-9" });
    let groups = json!({ "oidc_allowed_groups": "admins" });
    for (allowed, claims, ok) in [
        (&users, &verified, true),
        (&users, &json!({ "sub": "user-9" }), true),
        (&users, &unverified, false),
        (&users, &json!({ "email": "ann@example.com" }), false),
        (&users, &named, false),
        (&users, &json!({ "sub": "user-99" }), false),
        (&groups, &json!({ "groups": ["x", "admins"] }), true),
        (
            &groups,
            &json!({ "groups": ["not-admins", "admins2"] }),
            false,
        ),
        (&groups, &json!({}), false),
        // Closed by default.
        (&json!({}), &verified, false),
        (&json!({ "oidc_allowed_users": " \n " }), &verified, false),
    ] {
        let rig = Rig::new(allowed.clone()).await;
        rig.provider.set(|b| b.claims = claims.clone());
        if ok {
            let (mut c, r) = rig.sign_in().await;
            assert_eq!(location(&r), "/admin/", "{allowed} {claims}");
            assert_signed_in(&mut c).await;
        } else {
            rig.refused("denied").await;
        }
    }
}

#[tokio::test]
async fn an_id_token_that_does_not_check_out_is_refused() {
    let rig = Rig::new(by_sub()).await;
    for claims in [
        json!({ "nonce": "another" }),
        json!({ "nonce": null }),
        json!({ "exp": now() - 3600 }),
        json!({ "exp": null }),
        json!({ "aud": "another-app" }),
        json!({ "aud": [CLIENT_ID, "another-app"] }),
        json!({ "iss": "https://evil.example.com" }),
    ] {
        rig.provider.set(|b| b.claims = claims.clone());
        rig.refused("failed").await;
        rig.server.state.oidc.forget_attempts();
    }
    rig.provider.set(|b| b.claims = json!({}));
    rig.provider.set(|b| b.wrong_key = true);
    rig.refused("failed").await;
    rig.provider.set(|b| b.wrong_key = false);
    for alg in ["none", "HS256", "RS256"] {
        rig.provider.set(|b| b.alg = alg);
        rig.refused("failed").await;
    }
    // Nothing else was wrong.
    rig.provider.set(|b| b.alg = "EdDSA");
    assert_signed_in(&mut rig.sign_in().await.0).await;
}

#[tokio::test]
async fn a_callback_needs_its_state_its_browser_and_works_once() {
    let rig = Rig::new(by_sub()).await;
    let mut b = rig.browser();
    let query = b.start("/").await;
    let good = rig.answer(&query);
    let code = good[0].1.clone();

    let before = rig.provider.requests();
    for wrong in [
        vec![("code", code.clone()), ("state", "x".repeat(43))],
        vec![("code", code.clone())],
        vec![("state", String::new())],
        vec![],
    ] {
        let r = b.come_back(&wrong).await;
        assert_refused(&r, "expired");
    }
    // Another browser with the right link: login CSRF.
    let mut other = rig.browser();
    assert_refused(&other.come_back(&good).await, "expired");
    other.start("/").await;
    assert_refused(&other.come_back(&good).await, "expired");
    assert_eq!(rig.provider.requests(), before, "a code was sent on");

    let r = b.come_back(&good).await;
    assert_eq!(location(&r), "/admin/");
    assert_signed_in(&mut b.client).await;
    // Again, even with a fresh code from the provider.
    assert_refused(&b.come_back(&good).await, "expired");
    let fresh = rig.answer(&query);
    assert_refused(&b.come_back(&fresh).await, "expired");
}

#[tokio::test]
async fn only_a_page_of_this_app_is_opened_afterwards() {
    let rig = Rig::new(by_sub()).await;
    for (next, page) in [
        ("/frames?x=1", "/admin/frames?x=1"),
        ("//evil.example", "/admin/"),
        ("https://evil.example", "/admin/"),
        ("/../api/healthz", "/admin/"),
    ] {
        let mut b = rig.browser();
        let query = b.start(next).await;
        let r = b.come_back(&rig.answer(&query)).await;
        assert_eq!(location(&r), page, "{next}");
    }
}

#[tokio::test]
async fn a_next_too_long_is_dropped_before_the_flow_is_stored() {
    let rig = Rig::new(by_sub()).await;
    let back = async |next: &str| {
        let mut b = rig.browser();
        let query = b.start(next).await;
        let mut answer = rig.answer(&query);
        answer.push(("error", "server_error".to_owned()));
        b.come_back(&answer).await
    };
    // One byte over the limit: replaced with `/` at start, so the flow stores
    // that and a failed callback has nothing to repeat in its `Location`.
    let long = format!("/{}", "a".repeat(2000));
    let r = back(&long).await;
    assert_refused(&r, "failed");
    assert!(!location(&r).contains("redirect"), "{}", location(&r));
    // Exactly at the limit is still kept, so the password still leads there.
    let at_limit = format!("/{}", "a".repeat(1999));
    let r = back(&at_limit).await;
    assert_refused(&r, "failed");
    assert_eq!(query_of(location(&r))["redirect"], at_limit);
}

#[tokio::test]
async fn the_providers_own_refusal_and_a_mixed_up_issuer() {
    let rig = Rig::new(by_sub()).await;
    let back = async |extra: &[(&'static str, &str)]| {
        let mut b = rig.browser();
        let query = b.start("/posters").await;
        let mut answer = rig.answer(&query);
        answer.extend(extra.iter().map(|(k, v)| (*k, (*v).to_owned())));
        b.come_back(&answer).await
    };
    let r = back(&[("error", "access_denied")]).await;
    assert_refused(&r, "denied");
    // The password still leads to the page that was asked for.
    assert_eq!(query_of(location(&r))["redirect"], "/posters");
    assert_refused(&back(&[("error", "server_error")]).await, "failed");
    // RFC 9207.
    let evil = [("iss", "https://evil.example.com")];
    assert_refused(&back(&evil).await, "failed");
    let r = back(&[("iss", rig.provider.issuer())]).await;
    assert_eq!(location(&r), "/admin/posters");
}

#[tokio::test]
async fn a_provider_that_promises_iss_has_to_send_it() {
    let rig = Rig::new(by_sub()).await;
    rig.provider.set(|b| {
        b.discovery = json!({ "authorization_response_iss_parameter_supported": true });
    });
    rig.refused("failed").await;
}

#[tokio::test]
async fn a_token_endpoint_redirect_is_not_followed() {
    let rig = Rig::new(by_sub()).await;
    let endpoint = format!("{}/token-redirect", rig.provider.issuer());
    rig.provider.set(|b| {
        b.discovery = json!({
            "token_endpoint": endpoint,
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
        });
    });
    rig.refused("failed").await;
    // Following the 307 would resend the request, secret and all, to
    // `token-target`; the client must not ask it at all.
    assert_eq!(rig.provider.redirect_hits(), 0);
}

#[tokio::test]
async fn a_public_client_sends_no_secret() {
    let rig = Rig::new(json!({ "oidc_allowed_users": "user-1", "oidc_client_secret": "" })).await;
    rig.provider.set(|b| b.public_client = true);
    assert_signed_in(&mut rig.sign_in().await.0).await;
}

#[tokio::test]
async fn userinfo_supplies_what_the_id_token_leaves_out() {
    let rig = Rig::new(json!({ "oidc_allowed_groups": "admins" })).await;
    let info = |sub: &str| Some(json!({ "sub": sub, "groups": ["admins"], "name": "Ann" }));
    rig.provider.set(|b| b.userinfo = info("user-1"));
    let (mut c, _) = rig.sign_in().await;
    assert_signed_in(&mut c).await;
    rig.provider.set(|b| b.userinfo = info("somebody-else"));
    rig.refused("failed").await;
}

#[tokio::test]
async fn attempts_are_limited_apart_from_the_password() {
    let rig = Rig::new(json!({})).await;
    for _ in 0..LOGIN_MAX_ATTEMPTS {
        rig.refused("denied").await;
    }
    let before = rig.provider.requests();
    let mut c = rig.server.client();
    let r = c.get("/api/auth/oidc/start").await;
    assert_refused(&r, "throttled");
    // A `next` one byte over the limit is dropped before the throttle, so a
    // throttled start repeats nothing of it in the `Location` either.
    let long = format!("/{}", "a".repeat(2000));
    let r = c.get(&format!("/api/auth/oidc/start?next={long}")).await;
    assert_refused(&r, "throttled");
    assert!(!location(&r).contains("redirect"), "{}", location(&r));
    let r = c.get("/api/auth/oidc/callback?state=x&code=y").await;
    assert_refused(&r, "throttled");
    assert_eq!(rig.provider.requests(), before);
    let (_, r) = rig.server.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn the_password_works_while_the_provider_is_down() {
    let rig = Rig::new(by_sub()).await;
    rig.provider.set(|b| b.down = true);
    let mut c = rig.server.client();
    assert_refused(&c.get("/api/auth/oidc/start").await, "provider");
    let before = rig.provider.requests();
    let (mut admin, r) = rig.server.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_signed_in(&mut admin).await;
    assert_eq!(rig.provider.requests(), before, "the password asked it");
}

#[tokio::test]
async fn a_certificate_from_an_unknown_ca_is_not_trusted() {
    let provider = Provider::start().await;
    let s = TestServer::new().await;
    let mut admin = s.admin().await;
    let r = admin
        .post_json(
            "/api/settings/oidc-test",
            &json!({ "issuer": provider.issuer() }),
        )
        .await
        .json();
    assert_eq!(r["ok"], false);
    let message = r["message"].as_str().unwrap().to_lowercase();
    assert!(message.contains("certificate"), "{message}");
    assert_eq!(provider.requests(), 0);
}

// ── Sessions ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_change_of_the_settings_ends_the_sessions_it_no_longer_allows() {
    for change in [
        json!({ "oidc_enabled": false }),
        json!({ "oidc_allowed_users": "somebody-else" }),
        json!({ "oidc_allowed_users": "" }),
        json!({ "oidc_client_id": "another" }),
        json!({ "oidc_issuer": "https://other.example.com", "oidc_client_secret": "new" }),
    ] {
        let rig = Rig::new(by_sub()).await;
        let (mut c, _) = rig.sign_in().await;
        assert_signed_in(&mut c).await;
        // Something else doesn't.
        rig.configure(json!({ "oidc_display_name": "Other", "pool_order": "random" }))
            .await;
        assert_signed_in(&mut c).await;

        rig.configure(change.clone()).await;
        assert_signed_out(&mut c).await;
        // Undone, the old session stays ended.
        rig.configure(json!({
            "oidc_enabled": true, "oidc_allowed_users": "user-1", "oidc_client_id": CLIENT_ID,
            "oidc_issuer": rig.provider.issuer(), "oidc_client_secret": CLIENT_SECRET,
        }))
        .await;
        assert_signed_out(&mut c).await;
    }
}

/// The request itself compares, whatever a change of the settings cleaned up.
#[tokio::test]
async fn every_request_checks_the_settings() {
    let rig = Rig::new(json!({ "oidc_allowed_groups": "admins\nothers" })).await;
    rig.provider
        .set(|b| b.claims = json!({ "groups": ["admins", "private"] }));
    let (mut c, _) = rig.sign_in().await;
    assert_signed_in(&mut c).await;
    // A group that has nothing to do with FrameIT isn't kept.
    let groups: String = sqlx::query_scalar("SELECT groups FROM oidc_session")
        .fetch_one(&rig.server.state.db.read)
        .await
        .unwrap();
    assert_eq!(groups, r#"["admins"]"#);

    let s = &rig.server;
    s.sql("UPDATE settings SET oidc_allowed_groups = 'others'")
        .await;
    assert_signed_out(&mut c).await;
    s.sql("UPDATE settings SET oidc_allowed_groups = 'admins'")
        .await;
    assert_signed_in(&mut c).await;
    s.sql("UPDATE settings SET oidc_enabled = 0").await;
    assert_signed_out(&mut c).await;
    s.sql("UPDATE settings SET oidc_enabled = 1").await;
    s.sql("UPDATE oidc_session SET expires_at = unixepoch()")
        .await;
    assert_signed_out(&mut c).await;
    frameit_server::maintenance::run_once(&s.state).await;
    assert_eq!(s.count("SELECT COUNT(*) FROM oidc_session").await, 0);
}

#[tokio::test]
async fn a_sign_in_that_is_under_way_ends_with_the_settings_it_started_with() {
    let rig = Rig::new(by_sub()).await;
    let mut b = rig.browser();
    let query = b.start("/").await;
    let answer = rig.answer(&query);
    rig.configure(json!({ "oidc_client_id": "another" })).await;
    assert_refused(&b.come_back(&answer).await, "expired");
}

/// Holds the token request, changes `settings_change` while it is under way,
/// then releases it: `begin_session` must refuse, since the settings it
/// started with no longer hold. The callback's own check already ran with
/// the old settings, so only the re-check in `begin_session` can catch it.
///
/// Bounded: if the callback ever answers before it asks the token
/// endpoint, `wait_for_token` would never return and the test would run
/// until the job's time limit with no message.
async fn settings_changed_while_the_token_request_is_under_way(settings_change: Value) {
    let rig = Rig::new(by_sub()).await;
    let mut b = rig.browser();
    let query = b.start("/").await;
    let answer = rig.answer(&query);
    rig.provider.hold_token();
    let callback = b.come_back(&answer);
    let change = async {
        rig.provider.wait_for_token().await;
        rig.configure(settings_change).await;
        rig.provider.release_token();
    };
    let (r, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(callback, change)
    })
    .await
    .expect("the token endpoint was never asked");
    assert_refused(&r, "denied");
    assert_eq!(
        rig.server.count("SELECT COUNT(*) FROM oidc_session").await,
        0
    );
}

#[tokio::test]
async fn a_client_id_changed_while_the_token_request_is_under_way_refuses() {
    // The user is still on the list; only the client ID changed.
    settings_changed_while_the_token_request_is_under_way(json!({
        "oidc_client_id": "another"
    }))
    .await;
}

#[tokio::test]
async fn an_issuer_changed_while_the_token_request_is_under_way_refuses() {
    // A `sub` means nothing across issuers, so the issuer must be re-checked
    // too. The secret goes again: a stored one doesn't follow the issuer.
    settings_changed_while_the_token_request_is_under_way(json!({
        "oidc_issuer": "https://other.example.com/realm",
        "oidc_client_secret": CLIENT_SECRET
    }))
    .await;
}

#[tokio::test]
async fn only_the_hash_of_a_session_is_stored() {
    let rig = Rig::new(by_sub()).await;
    let (c, _) = rig.sign_in().await;
    let cookie = c.cookie.unwrap();
    let token = cookie.strip_prefix("frameit_session=o1.").unwrap();
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM oidc_session")
        .fetch_one(&rig.server.state.db.read)
        .await
        .unwrap();
    assert_eq!(stored, credential_hash(token));
    for forged in [&stored, "", "x"] {
        let mut c = rig.server.client();
        c.cookie = Some(format!("frameit_session=o1.{forged}"));
        assert_signed_out(&mut c).await;
    }
}

#[tokio::test]
async fn the_password_can_be_changed_but_not_reset() {
    let rig = Rig::new(by_sub()).await;
    let (mut c, _) = rig.sign_in().await;
    let (mut other, _) = rig.sign_in().await;
    let (mut local, _) = rig.server.login(PASSWORD).await;
    c.get("/api/auth/session").await;

    let body = |current: &str| json!({ "current": current, "new": "a new password" });
    let r = c.post_json("/api/auth/password", &body("a guess")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(r.detail(), "current password is incorrect");
    assert_signed_in(&mut local).await;

    let r = c.post_json("/api/auth/password", &body(PASSWORD)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["user"]["sso"], true);
    // Every session but this one is over, of either kind.
    assert_signed_in(&mut c).await;
    assert_signed_out(&mut other).await;
    assert_signed_out(&mut local).await;
    let (mut local, r) = rig.server.login("a new password").await;
    assert_eq!(r.json()["user"]["username"], ADMIN);
    // And the other way round.
    let body = json!({ "current": "a new password", "new": PASSWORD });
    let r = local.post_json("/api/auth/password", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_signed_out(&mut c).await;
    assert_signed_in(&mut local).await;
}

#[tokio::test]
async fn it_cannot_create_the_first_admin() {
    let rig = Rig::new(by_sub()).await;
    let (mut c, _) = rig.sign_in().await;
    rig.server.sql("DELETE FROM admin_user").await;
    let s = rig.server.get("/api/auth/session").await.json();
    assert_eq!(s["setup_required"], true);
    assert!(s["sso"].is_null());
    let r = rig.server.get("/api/auth/oidc/start").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_signed_out(&mut c).await;
}

// ── Settings ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn off_by_default_and_not_switched_on_half_configured() {
    let rig = Rig::off().await;
    assert!(rig.server.get("/api/auth/session").await.json()["sso"].is_null());
    for path in ["start", "callback?state=x&code=y"] {
        let r = rig.server.get(&format!("/api/auth/oidc/{path}")).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
    }
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    let b = admin.get("/api/settings").await.json();
    assert_eq!(b["oidc_enabled"], false);
    assert_eq!(b["oidc_client_secret_set"], false);
    assert_eq!(b["oidc_scopes"], "openid email profile");

    let full = json!({
        "public_url": PUBLIC_URL, "oidc_issuer": "https://auth.example.com",
        "oidc_client_id": "frameit", "oidc_enabled": true,
    });
    for missing in ["public_url", "oidc_issuer", "oidc_client_id"] {
        let mut body = full.clone();
        body[missing] = json!("");
        let r = admin.patch_json("/api/settings", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{missing}");
        assert!(r.detail().contains(missing), "{}", r.detail());
        // Nothing of it was kept.
        assert_eq!(admin.get("/api/settings").await.json(), b);
    }
    let r = admin.patch_json("/api/settings", &full).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Nor can one be emptied while it is on.
    let r = admin
        .patch_json("/api/settings", &json!({ "oidc_client_id": null }))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn bad_values_are_refused() {
    let rig = Rig::off().await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    for (key, value) in [
        ("public_url", json!("https://frames.example.com/app")),
        ("public_url", json!("frames.example.com")),
        ("oidc_enabled", json!("true")),
        ("oidc_enabled", json!(null)),
        ("oidc_issuer", json!("http://auth.example.com")),
        ("oidc_scopes", json!("email profile")),
        ("oidc_client_secret", json!(7)),
        ("oidc_allowed_users", json!(["a"])),
    ] {
        let r = admin
            .patch_json("/api/settings", &json!({ key: value }))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{key}={value}");
        assert!(r.detail().contains(key), "{}", r.detail());
    }
    let r = admin
        .patch_json(
            "/api/settings",
            &json!({ "oidc_scopes": " openid   groups ", "oidc_display_name": " " }),
        )
        .await
        .json();
    assert_eq!(r["oidc_scopes"], "openid groups");
    assert_eq!(r["oidc_display_name"], "SSO");
}

#[tokio::test]
async fn the_client_secret_is_encrypted_and_never_answered() {
    let rig = Rig::new(by_sub()).await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    let stored = async || -> Option<String> {
        sqlx::query_scalar("SELECT oidc_client_secret FROM settings")
            .fetch_one(&rig.server.state.db.read)
            .await
            .unwrap()
    };
    let sealed = stored().await.unwrap();
    assert!(!sealed.contains(CLIENT_SECRET));
    assert_eq!(
        rig.server.state.keys.open_secret(&sealed).as_deref(),
        Some(CLIENT_SECRET)
    );
    let all = admin.get("/api/settings").await;
    let unrelated = json!({ "pool_order": "random" });
    let patched = admin.patch_json("/api/settings", &unrelated).await;
    let again = json!({ "oidc_client_secret": CLIENT_SECRET });
    let written = admin.patch_json("/api/settings", &again).await;
    for r in [&all, &patched, &written] {
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.json()["oidc_client_secret_set"], true);
        assert!(r.json().get("oidc_client_secret").is_none());
        for secret in [CLIENT_SECRET, "s3cret", &sealed] {
            assert!(!r.body.contains(secret), "{}", r.body);
        }
    }
    let r = admin
        .patch_json("/api/settings", &json!({ "oidc_client_secret": "" }))
        .await;
    assert_eq!(r.json()["oidc_client_secret_set"], false);
    assert_eq!(stored().await, None);
}

#[tokio::test]
async fn a_discovery_answer_larger_than_1_mib_is_refused() {
    let rig = Rig::off().await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    rig.provider.set(|b| {
        b.discovery = json!({ "padding": "x".repeat(1024 * 1024 + 1) });
    });
    let r = admin
        .post_json(
            "/api/settings/oidc-test",
            &json!({ "issuer": rig.provider.issuer() }),
        )
        .await
        .json();
    assert_eq!(r["ok"], false);
    assert!(
        r["message"]
            .as_str()
            .is_some_and(|m| m.contains("larger than 1 MiB")),
        "{r}"
    );
}

/// Or an API token would be enough to have the secret sent somewhere else.
#[tokio::test]
async fn a_stored_secret_does_not_follow_the_issuer_to_another_provider() {
    let rig = Rig::new(by_sub()).await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    let elsewhere = "https://evil.example.com";
    for body in [
        json!({ "oidc_issuer": elsewhere }),
        json!({ "oidc_issuer": "", "oidc_enabled": false }),
    ] {
        let r = admin.patch_json("/api/settings", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(r.detail().contains("oidc_client_secret"), "{}", r.detail());
    }
    for secret in ["", "another"] {
        let body = json!({ "oidc_issuer": elsewhere, "oidc_client_secret": secret });
        let r = admin.patch_json("/api/settings", &body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}

#[tokio::test]
async fn the_test_button_says_what_is_wrong_and_signs_nobody_in() {
    let rig = Rig::off().await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    let issuer = rig.provider.issuer().to_owned();
    let mut ask = async |issuer: &str, scopes: &str| {
        let body = json!({ "issuer": issuer, "scopes": scopes });
        let r = admin.post_json("/api/settings/oidc-test", &body).await;
        assert!(r.headers.get(header::SET_COOKIE).is_none());
        r
    };
    let r = ask(&issuer, "openid groups").await.json();
    let found = "Found the provider and 1 signing key.";
    assert_eq!(r, json!({ "ok": true, "message": found, "warnings": [] }));
    let r = ask(&issuer, "openid offline").await.json();
    assert_eq!(r["ok"], true);
    assert!(r["warnings"][0].as_str().unwrap().contains("offline"));

    let r = ask("http://auth.example.com", "").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = ask(&format!("{issuer}/nowhere"), "").await.json();
    assert_eq!(r["ok"], false);
    assert!(r["message"].as_str().unwrap().contains("404"));
    rig.provider
        .set(|b| b.discovery = json!({ "issuer": "https://auth.example.com" }));
    let r = ask(&issuer, "").await.json();
    assert!(r["message"].as_str().unwrap().contains("calls itself"));
    let none = "SELECT COUNT(*) FROM oidc_session";
    assert_eq!(rig.server.count(none).await, 0);
}

// ── Logs ────────────────────────────────────────────────────────────────────

thread_local! {
    /// What this test logged: a tokio test runs on one thread, and so do its tasks.
    static LOG: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

struct Log;

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        LOG.with_borrow_mut(|log| log.extend_from_slice(buf));
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One subscriber for all tests. `tracing` remembers per log line whether anybody
/// listens, so with one in a single test, the others could switch lines off.
fn capture_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(|| Log)
            .init();
    });
}

#[tokio::test]
async fn the_log_names_who_signed_in_and_no_secret() {
    let rig = Rig::new(by_sub()).await;
    rig.provider
        .set(|b| b.claims = json!({ "name": "Ann\nroot" }));
    let mut b = rig.browser();
    let query = b.start("/").await;
    let r = b.come_back(&rig.answer(&query)).await;
    assert_eq!(location(&r), "/admin/");
    rig.provider.set(|b| b.claims = json!({ "sub": "user-2" }));
    rig.refused("denied").await;
    // The provider repeats the code and the verifier in its error.
    let mut other = rig.browser();
    let mut answer = rig.answer(&other.start("/").await);
    answer[0].1 = "code-never-logged-wrong".into();
    assert_refused(&other.come_back(&answer).await, "failed");
    rig.provider.set(|b| b.wrong_key = true);
    rig.refused("failed").await;

    let text = String::from_utf8(LOG.take()).unwrap();
    let ours: Vec<&str> = text.lines().filter(|l| l.contains("OIDC")).collect();
    assert!(
        ours.iter()
            .any(|l| l.contains("OIDC sign-in: \"Annroot\" (sub \"user-1\")")),
        "{ours:?}"
    );
    assert!(
        ours.iter().any(|l| l.contains("(sub \"user-2\"")),
        "{ours:?}"
    );
    assert!(ours.iter().any(|l| l.contains("invalid_grant")), "{ours:?}");
    let session = b.client.cookie.unwrap();
    let session = session.strip_prefix("frameit_session=o1.").unwrap();
    for secret in [
        CLIENT_SECRET,
        "s3cret",
        ACCESS_TOKEN,
        "code-never-logged",
        "eyJ",
        &query["state"],
        &query["nonce"],
        session,
    ] {
        assert!(!text.contains(secret), "{secret:?} is in the log");
    }
}

#[tokio::test]
async fn an_api_token_configures_it_but_is_no_session() {
    let rig = Rig::new(by_sub()).await;
    let (mut admin, _) = rig.server.login(PASSWORD).await;
    let r = admin
        .post_json("/api/api-tokens", &json!({ "name": "script" }))
        .await;
    let mut c = rig.server.client();
    c.bearer = Some(r.json()["token"].as_str().unwrap().to_owned());
    let body = json!({ "oidc_allowed_users": "" });
    let r = c.request(Method::PATCH, "/api/settings", Some(&body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rig.refused("denied").await;
}
