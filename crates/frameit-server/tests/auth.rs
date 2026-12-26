//! Admin auth, CSRF, sessions, throttling and API tokens.
//!
//! Ported from the legacy `tests/test_security.py` (TestCSRF,
//! TestSessionInvalidation, TestLoginThrottle, TestSecurityHeaders) against
//! the v2 JSON API, plus new cases for setup, the session cookie, API tokens
//! and the stability ones that apply (WAL and busy_timeout, migrations).

mod common;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use common::{ADMIN, PASSWORD, TestServer};
use frameit_server::{
    db::{DB_FILE, Db, MIGRATOR},
    session::COOKIE_NAME,
    state::HASH_SLOTS,
    throttle::LOGIN_MAX_ATTEMPTS,
};
use serde_json::json;

// ── setup and session ──────────────────────────────────────────────────────

#[tokio::test]
async fn session_reports_setup_required_until_an_admin_exists() {
    let s = TestServer::new().await;
    let r = s.get("/api/auth/session").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({ "setup_required": true, "user": null, "csrf": null, "sso": null })
    );

    let mut admin = s.admin().await;
    let r = admin.get("/api/auth/session").await;
    let body = r.json();
    assert_eq!(body["setup_required"], false);
    assert_eq!(body["user"]["username"], ADMIN);
    assert_eq!(body["csrf"].as_str().unwrap().len(), 43);
    // Another browser: no setup needed, nobody signed in.
    let r = s.get("/api/auth/session").await;
    assert_eq!(
        r.json(),
        json!({ "setup_required": false, "user": null, "csrf": null, "sso": null })
    );
}

#[tokio::test]
async fn setup_only_while_no_admin_exists() {
    let s = TestServer::new().await;
    s.admin().await;
    let mut other = s.client();
    let r = other
        .post_json(
            "/api/auth/setup",
            &json!({ "username": "eve", "password": "evil-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.headers.get(header::SET_COOKIE).is_none());
    let (_, r) = s.login("evil-password").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn concurrent_setups_create_exactly_one_admin() {
    let s = TestServer::new().await;
    let mut tasks = Vec::new();
    for i in 0..4 {
        let app = s.app.clone();
        tasks.push(tokio::spawn(async move {
            use tower::ServiceExt;
            let req = Request::post("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": format!("admin{i}"), "password": "long-enough-pw" })
                        .to_string(),
                ))
                .unwrap();
            app.oneshot(req).await.unwrap().status()
        }));
    }
    let mut codes = Vec::new();
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    assert_eq!(
        codes.iter().filter(|c| **c == StatusCode::CREATED).count(),
        1,
        "{codes:?}"
    );
    assert!(
        codes
            .iter()
            .all(|c| *c == StatusCode::CREATED || *c == StatusCode::CONFLICT)
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn setup_validates_its_input() {
    let s = TestServer::new().await;
    let mut c = s.client();
    for (body, want) in [
        (
            json!({ "username": "", "password": "long-enough" }),
            "required",
        ),
        (
            json!({ "username": "a", "password": "short" }),
            "at least 8",
        ),
        (
            json!({ "username": "a", "password": "long-enough", "confirm": "other" }),
            "do not match",
        ),
        (
            json!({ "username": "a".repeat(65), "password": "long-enough" }),
            "at most 64",
        ),
        (json!({ "username": "a", "password": 12_345_678 }), ""),
        (json!({ "username": "a" }), "password"),
    ] {
        let r = c.post_json("/api/auth/setup", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
        assert!(r.detail().contains(want), "{body}: {}", r.detail());
    }
    // Not JSON at all (an HTML form post) is refused before anything else.
    let r = s
        .send(
            Request::post("/api/auth/setup")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("username=a&password=long-enough"))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(!r.detail().is_empty());
    assert!(
        s.get("/api/auth/session").await.json()["setup_required"]
            .as_bool()
            .unwrap()
    );
}

#[tokio::test]
async fn new_passwords_are_argon2id() {
    let s = TestServer::new().await;
    s.admin().await;
    let h: String = sqlx::query_scalar("SELECT password_hash FROM admin_user")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert!(h.starts_with("$argon2id$v=19$"), "{h}");
}

#[tokio::test]
async fn session_cookie_flags() {
    // Ported: TestSecurityHeaders.test_session_cookie_flags.
    let s = TestServer::new().await;
    let mut c = s.client();
    let r = c
        .post_json(
            "/api/auth/setup",
            &json!({ "username": ADMIN, "password": PASSWORD }),
        )
        .await;
    let sc = r.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(sc.starts_with(&format!("{COOKIE_NAME}=v1.")), "{sc}");
    assert!(sc.contains("; HttpOnly") && sc.contains("; SameSite=Lax") && sc.contains("; Path=/"));
    assert!(!sc.contains("Secure"), "Secure without FORCE_HTTPS: {sc}");

    let s = TestServer::with_env(&[("FORCE_HTTPS", "true")]).await;
    let mut c = s.client();
    let r = c
        .post_json(
            "/api/auth/setup",
            &json!({ "username": ADMIN, "password": PASSWORD }),
        )
        .await;
    assert!(
        r.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .ends_with("; Secure")
    );
}

#[tokio::test]
async fn tampered_or_foreign_cookies_are_rejected() {
    let s = TestServer::new().await;
    let admin = s.admin().await;
    let good = admin.cookie.clone().unwrap();
    let value = good.split_once('=').unwrap().1.to_owned();
    let mut c = s.client();
    for bad in [
        value.replacen("v1.1.", "v1.2.", 1),
        format!("{value}x"),
        "v1.1.99999999999.0000000000000000.csrf.AAAA".to_owned(),
        String::new(),
    ] {
        c.cookie = Some(format!("{COOKIE_NAME}={bad}"));
        assert_eq!(
            c.get("/api/settings").await.status,
            StatusCode::UNAUTHORIZED,
            "{bad}"
        );
    }
    // A cookie from a server with another secret key.
    let other = TestServer::new().await;
    let foreign = other.admin().await.cookie.unwrap();
    c.cookie = Some(foreign);
    assert_eq!(
        c.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
    // A junk cookie of the same name ahead of the real one doesn't hide it.
    c.cookie = Some(format!("{COOKIE_NAME}=junk; {good}"));
    assert_eq!(c.get("/api/settings").await.status, StatusCode::OK);
}

#[tokio::test]
async fn logout_clears_the_cookie() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c.post("/api/auth/logout").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert!(c.cookie.is_none());
    assert_eq!(
        c.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn unauthenticated_api_calls_are_json_401s() {
    let s = TestServer::new().await;
    s.admin().await;
    let r = s.get("/api/settings").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(r.detail(), "not authenticated");
}

// ── CSRF (ported: TestCSRF) ────────────────────────────────────────────────

#[tokio::test]
async fn post_with_wrong_csrf_token_is_rejected() {
    // An authenticated session is not on its own enough to mutate state.
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    c.csrf = Some("wrong-value".into());
    let r = c
        .post_json("/api/api-tokens", &json!({ "name": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.detail().contains("CSRF"), "{}", r.detail());
    c.csrf = None;
    let r = c
        .post_json("/api/api-tokens", &json!({ "name": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Nothing was created.
    let r = s.admin_count_tokens().await;
    assert_eq!(r, 0);
}

#[tokio::test]
async fn post_with_valid_csrf_token_is_accepted() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .post_json("/api/api-tokens", &json!({ "name": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[tokio::test]
async fn delete_and_patch_without_csrf_are_rejected() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let id = c
        .post_json("/api/api-tokens", &json!({ "name": "x" }))
        .await
        .json()["id"]
        .clone();
    let csrf = c.csrf.take();
    assert_eq!(
        c.delete(&format!("/api/api-tokens/{id}")).await.status,
        StatusCode::FORBIDDEN
    );
    let r = c
        .patch_json("/api/settings", &json!({ "default_title_above": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        c.post("/api/auth/logout").await.status,
        StatusCode::FORBIDDEN
    );
    c.csrf = csrf;
    assert_eq!(
        c.delete(&format!("/api/api-tokens/{id}")).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn get_requests_need_no_csrf_token() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    c.csrf = Some("nope".into());
    assert_eq!(c.get("/api/settings").await.status, StatusCode::OK);
}

#[tokio::test]
async fn csrf_token_is_per_session() {
    let s = TestServer::new().await;
    let mut a = s.admin().await;
    let (mut b, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_ne!(a.csrf, b.csrf);
    // b's cookie with a's token.
    b.csrf.clone_from(&a.csrf);
    let r = b
        .patch_json("/api/settings", &json!({ "default_title_above": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = a
        .patch_json("/api/settings", &json!({ "default_title_above": "x" }))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn public_endpoints_need_no_csrf() {
    // Ported in spirit from test_agent_endpoints_are_exempt: login and setup
    // run before there is a session, so they can't need its token.
    let s = TestServer::new().await;
    s.admin().await;
    let (_, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
}

// ── session invalidation (ported: TestSessionInvalidation) ─────────────────

#[tokio::test]
async fn password_change_invalidates_other_sessions() {
    let s = TestServer::new().await;
    let mut me = s.admin().await;
    let (mut other, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(other.get("/api/settings").await.status, StatusCode::OK);

    let r = me
        .post_json(
            "/api/auth/password",
            &json!({ "current": PASSWORD, "new": "a-much-longer-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The other session's fingerprint no longer matches the stored hash.
    assert_eq!(
        other.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
    // The session that changed it stays signed in (with a new cookie).
    assert_eq!(me.get("/api/settings").await.status, StatusCode::OK);
    assert_eq!(s.login(PASSWORD).await.1.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        s.login("a-much-longer-password").await.1.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn short_new_password_rejected() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .post_json(
            "/api/auth/password",
            &json!({ "current": PASSWORD, "new": "short" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.detail().contains("at least"), "{}", r.detail());
}

#[tokio::test]
async fn non_string_password_rejected() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .post_json(
            "/api/auth/password",
            &json!({ "current": PASSWORD, "new": 12345 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wrong_current_password_rejected() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .post_json(
            "/api/auth/password",
            &json!({ "current": "not-the-password", "new": "a-much-longer-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.detail().contains("incorrect"));
    assert_eq!(s.login(PASSWORD).await.1.status, StatusCode::OK);
}

#[tokio::test]
async fn api_tokens_cannot_change_the_password() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let token = c
        .post_json("/api/api-tokens", &json!({ "name": "ha" }))
        .await
        .json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut bot = s.client();
    bot.bearer = Some(token);
    let r = bot
        .post_json(
            "/api/auth/password",
            &json!({ "current": PASSWORD, "new": "a-much-longer-password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

// ── login throttle (ported: TestLoginThrottle) ─────────────────────────────

#[tokio::test]
async fn lockout_after_repeated_failures() {
    let s = TestServer::new().await;
    s.admin().await;
    let mut attacker = s.client();
    let mut codes = Vec::new();
    for _ in 0..LOGIN_MAX_ATTEMPTS + 2 {
        let r = attacker
            .post_json(
                "/api/auth/login",
                &json!({ "username": ADMIN, "password": "wrong" }),
            )
            .await;
        codes.push(r.status);
    }
    assert_eq!(codes[0], StatusCode::UNAUTHORIZED);
    assert!(codes.contains(&StatusCode::TOO_MANY_REQUESTS), "{codes:?}");
    // Locked out even with the right password, with a Retry-After.
    let r = attacker
        .post_json(
            "/api/auth/login",
            &json!({ "username": ADMIN, "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        r.headers[header::RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > 0
    );
}

#[tokio::test]
async fn successful_login_clears_the_counter() {
    let s = TestServer::new().await;
    s.admin().await;
    let (_, r) = s.login("wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(!s.state.throttle.is_empty());
    let (_, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(s.state.throttle.is_empty());
}

/// 60 POSTs of `body` to `uri` at the same time from one client address, with
/// `who`'s cookie and CSRF token if it has them. Returns the status codes.
async fn storm(who: &common::Client<'_>, uri: &str, body: &serde_json::Value) -> Vec<StatusCode> {
    let tasks: Vec<_> = (0..60)
        .map(|_| {
            let mut req = Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", "203.0.113.7");
            if let (Some(cookie), Some(csrf)) = (&who.cookie, &who.csrf) {
                req = req
                    .header(header::COOKIE, cookie)
                    .header("x-csrf-token", csrf);
            }
            let req = req.body(Body::from(body.to_string())).unwrap();
            let app = who.server.app.clone();
            tokio::spawn(async move {
                use tower::ServiceExt;
                app.oneshot(req).await.unwrap().status()
            })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    codes
}

/// Exactly the allowed number of guesses got an answer; the rest were refused.
fn assert_storm_was_throttled(codes: &[StatusCode], wrong: StatusCode) {
    let count = |want| codes.iter().filter(|c| **c == want).count();
    let allowed = LOGIN_MAX_ATTEMPTS as usize;
    assert_eq!(
        (count(wrong), count(StatusCode::TOO_MANY_REQUESTS)),
        (allowed, codes.len() - allowed),
        "{codes:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_wrong_logins_cannot_outrun_the_lockout() {
    // The limit is on guesses, not on answers: requests in flight together
    // must not all pass the check before the first failure is counted.
    let s = TestServer::new().await;
    s.admin().await;
    let codes = storm(
        &s.client(),
        "/api/auth/login",
        &json!({ "username": ADMIN, "password": "wrong" }),
    )
    .await;
    assert_storm_was_throttled(&codes, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_wrong_current_passwords_cannot_outrun_the_lockout() {
    let s = TestServer::new().await;
    let admin = s.admin().await;
    let codes = storm(
        &admin,
        "/api/auth/password",
        &json!({ "current": "wrong", "new": "a-much-longer-password" }),
    )
    .await;
    assert_storm_was_throttled(&codes, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_correct_current_password_is_not_held_against_the_client() {
    // Attempts are counted before the password is checked, so a correct one
    // has to clear its count: someone whose NEW password keeps being refused
    // must not lock themselves out.
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    for _ in 0..LOGIN_MAX_ATTEMPTS + 2 {
        let r = c
            .post_json(
                "/api/auth/password",
                &json!({ "current": PASSWORD, "new": "short" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert!(r.detail().contains("at least"), "{}", r.detail());
    }
    assert!(s.state.throttle.is_empty());
}

#[tokio::test]
async fn throttle_key_is_the_trusted_proxy_hop() {
    // TRUSTED_PROXY_HOPS=1: the right-most X-Forwarded-For entry is the
    // client. Forging the left part doesn't buy a new key.
    let s = TestServer::new().await;
    s.admin().await;
    for i in 0..LOGIN_MAX_ATTEMPTS {
        let mut c = s.client();
        c.forwarded_for = Some(format!("10.9.9.{i}, 203.0.113.7"));
        c.post_json(
            "/api/auth/login",
            &json!({ "username": ADMIN, "password": "wrong" }),
        )
        .await;
    }
    let mut c = s.client();
    c.forwarded_for = Some("198.51.100.1, 203.0.113.7".into());
    let r = c
        .post_json(
            "/api/auth/login",
            &json!({ "username": ADMIN, "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // A different real client is unaffected.
    c.forwarded_for = Some("203.0.113.8".into());
    let r = c
        .post_json(
            "/api/auth/login",
            &json!({ "username": ADMIN, "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_user_and_wrong_password_look_the_same() {
    let s = TestServer::new().await;
    s.admin().await;
    let mut c = s.client();
    let a = c
        .post_json(
            "/api/auth/login",
            &json!({ "username": "nobody", "password": PASSWORD }),
        )
        .await;
    let b = c
        .post_json(
            "/api/auth/login",
            &json!({ "username": ADMIN, "password": "wrong-one" }),
        )
        .await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED);
    assert_eq!((a.status, a.body), (b.status, b.body));
}

#[tokio::test]
async fn login_trims_the_username() {
    let s = TestServer::new().await;
    s.admin().await;
    let mut c = s.client();
    let r = c
        .post_json(
            "/api/auth/login",
            &json!({ "username": " admin ", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

// ── hash slots ─────────────────────────────────────────────────────────────

/// Polls until the server's hash semaphore has exactly `want` permits free,
/// or panics once `timeout` has passed.
async fn wait_for_free_permits(s: &TestServer, want: usize, timeout: std::time::Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let free = s.state.hash_slots.available_permits();
        if free == want {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "hash_slots stuck at {free} free permits, wanted {want}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hung_up_login_keeps_its_slot_until_the_hash_finishes() {
    // A spawn_blocking task that has started cannot be cancelled, so the slot
    // must be released when the hash finishes, not when the request goes
    // away: otherwise hang-ups pile hashes up past HASH_SLOTS (issue #21).
    let s = TestServer::new().await;
    s.admin().await;
    // A slow legacy hash (256 MiB scrypt, the server's memory ceiling) so the
    // check is still running when the request is aborted. Made by real
    // werkzeug 3.1.8 for PASSWORD, which the login below sends, like
    // fixtures/werkzeug_hashes.tsv.
    let slow_hash = "scrypt:262144:8:1$TxkzaM0TTTjS9Ekf$47bb58f1c0e46c56172043644786a91886af945362f81480daed1057dde535a5d6125a1f8d5e92f932109beb0ffd885d0117c378621d7730316189ace307b2d6";
    sqlx::query("UPDATE admin_user SET password_hash = ?")
        .bind(slow_hash)
        .execute(&s.state.db.write)
        .await
        .unwrap();

    let app = s.app.clone();
    let login = tokio::spawn(async move {
        use tower::ServiceExt;
        let req = Request::post("/api/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "username": ADMIN, "password": PASSWORD }).to_string(),
            ))
            .unwrap();
        app.oneshot(req).await.unwrap()
    });

    // The permit is taken just before the blocking task starts; give the hash
    // a moment to be really running before hanging up. The slow hash runs for
    // hundreds of milliseconds, so aborting this soon cannot race its end.
    wait_for_free_permits(&s, HASH_SLOTS - 1, std::time::Duration::from_secs(10)).await;
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;

    // The client hangs up mid-hash.
    login.abort();
    let _ = login.await;

    // The hash is still running, so its slot must still be held. On the old
    // code the permit died with the request future and this reads HASH_SLOTS.
    assert_eq!(
        s.state.hash_slots.available_permits(),
        HASH_SLOTS - 1,
        "a hung-up login freed its slot while the hash was still running"
    );

    // And the slot comes back once the hash finishes.
    wait_for_free_permits(&s, HASH_SLOTS, std::time::Duration::from_secs(120)).await;

    // The hash is for PASSWORD, so with the slot back a correct password
    // logs in; this fails if the stored hash does not match what is sent.
    let (_, r) = s.login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
}

// ── API tokens ─────────────────────────────────────────────────────────────

impl TestServer {
    async fn admin_count_tokens(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM api_token")
            .fetch_one(&self.state.db.read)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn api_token_lifecycle() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    let r = c
        .post_json("/api/api-tokens", &json!({ "name": "  Home Assistant " }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let created = r.json();
    let token = created["token"].as_str().unwrap().to_owned();
    assert!(
        token.starts_with("fit_") && token.len() == 4 + 43,
        "{token}"
    );
    assert_eq!(created["name"], "Home Assistant");
    assert_eq!(created["prefix"], &token[..8]);
    assert!(created["created_at"].as_str().unwrap().ends_with('Z'));
    assert!(created["last_used_at"].is_null());

    // Only the hash is stored.
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM api_token")
        .fetch_one(&s.state.db.read)
        .await
        .unwrap();
    assert_eq!(stored.len(), 64);
    assert!(!stored.contains(&token[4..]));

    // GET never shows the token again.
    let list = c.get("/api/api-tokens").await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(!list.body.contains(&token[4..]), "list leaks the token");
    let list = list.json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(list[0].get("token").is_none());

    // It authenticates, needs no CSRF, and records its use.
    let mut bot = s.client();
    bot.bearer = Some(token.clone());
    assert_eq!(bot.get("/api/settings").await.status, StatusCode::OK);
    let r = bot
        .patch_json(
            "/api/settings",
            &json!({ "default_title_above": "Via token" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["default_title_above"], "Via token");
    let list = c.get("/api/api-tokens").await.json();
    assert!(list[0]["last_used_at"].as_str().is_some());

    // Deleting revokes it at once.
    let id = created["id"].as_i64().unwrap();
    assert_eq!(
        c.delete(&format!("/api/api-tokens/{id}")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        bot.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = c.delete(&format!("/api/api-tokens/{id}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.detail(), "API token not found");
}

#[tokio::test]
async fn api_token_validation() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    for body in [
        json!({}),
        json!({ "name": "  " }),
        json!({ "name": 5 }),
        json!({ "name": "x".repeat(65) }),
    ] {
        let r = c.post_json("/api/api-tokens", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!r.detail().is_empty());
    }
    let r = c.delete("/api/api-tokens/abc").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.json().get("detail").is_some());
}

#[tokio::test]
async fn bad_bearer_tokens_are_401_even_with_a_valid_cookie() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    for bad in [
        "fit_nope",
        "nope",
        "fit_",
        &format!("fit_{}", "A".repeat(43)),
    ] {
        c.bearer = Some(bad.to_owned());
        assert_eq!(
            c.get("/api/settings").await.status,
            StatusCode::UNAUTHORIZED,
            "{bad}"
        );
    }
    // A non-Bearer Authorization header (a proxy's Basic auth) is ignored and
    // the cookie decides.
    c.bearer = None;
    let mut req = Request::builder()
        .method(Method::GET)
        .uri("/api/settings")
        .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz");
    req = req.header(header::COOKIE, c.cookie.clone().unwrap());
    let r = s.send(req.body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK);
}

// ── database (ported: the applicable TestSqlitePragmas / TestMigrations) ───

#[tokio::test]
async fn wal_busy_timeout_and_foreign_keys_are_on() {
    let s = TestServer::new().await;
    for pool in [&s.state.db.read, &s.state.db.write] {
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(pool)
            .await
            .unwrap();
        let busy: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(pool)
            .await
            .unwrap();
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        assert!(busy >= 5000, "{busy}");
        assert_eq!(fk, 1);
    }
}

#[tokio::test]
async fn reads_cannot_write() {
    // The read pool is read-only, so a write that slips onto it fails loudly
    // instead of quietly competing with the single writer.
    let s = TestServer::new().await;
    let r = sqlx::query("UPDATE settings SET pool_order = 'sequential'")
        .execute(&s.state.db.read)
        .await;
    assert!(r.is_err());
}

#[tokio::test]
async fn migrations_are_idempotent_and_survive_reopen() {
    let s = TestServer::new().await;
    let mut c = s.admin().await;
    c.patch_json("/api/settings", &json!({ "pool_order": "sequential" }))
        .await;
    let path = s.state.config.data_dir.join(DB_FILE);
    // A second open of the same file (a restart) applies nothing new and
    // keeps the data.
    let again = Db::open(&path).await.unwrap();
    let order: String = sqlx::query_scalar("SELECT pool_order FROM settings WHERE id = 1")
        .fetch_one(&again.read)
        .await
        .unwrap();
    assert_eq!(order, "sequential");
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&again.read)
        .await
        .unwrap();
    assert_eq!(applied, MIGRATOR.iter().count() as i64);
    again.close().await;
}

#[tokio::test]
async fn schema_has_the_indexes_and_singletons() {
    let s = TestServer::new().await;
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index'")
            .fetch_all(&s.state.db.read)
            .await
            .unwrap();
    for ix in [
        "ix_framelog_frame_shown",
        "ix_framelog_shown",
        "ix_trailer_cache_status",
    ] {
        assert!(names.iter().any(|n| n == ix), "{ix} missing: {names:?}");
    }
    for table in ["settings", "now_playing"] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&s.state.db.read)
                .await
                .unwrap();
        assert_eq!(n, 1, "{table}");
    }
    // A second settings row is impossible.
    let r = sqlx::query("INSERT INTO settings (id) VALUES (2)")
        .execute(&s.state.db.write)
        .await;
    assert!(r.is_err());
    // Frame columns from the issue, and none of the dropped ones.
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('frame')")
        .fetch_all(&s.state.db.read)
        .await
        .unwrap();
    for c in [
        "agent_id",
        "agent_secret_hash",
        "agent_version",
        "agent_arch",
        "agent_hostname",
        "agent_os",
        "agent_connected_at",
        "agent_last_seen",
        "last_seen",
        "name",
        "rotation",
        "interval_seconds",
        "content_mode",
        "pinned_type",
        "pinned_id",
        "show_now_playing",
    ] {
        assert!(cols.iter().any(|x| x == c), "frame.{c} missing");
    }
    for c in [
        "agent_token",
        "agent_secret",
        "pending_command",
        "agent_url",
    ] {
        assert!(!cols.iter().any(|x| x == c), "frame.{c} should be gone");
    }
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('settings')")
        .fetch_all(&s.state.db.read)
        .await
        .unwrap();
    for c in [
        "strict_agent_auth",
        "strict_frame_auth",
        "allow_bypass_frames",
    ] {
        assert!(!cols.iter().any(|x| x == c), "settings.{c} should be gone");
    }
}

#[tokio::test]
async fn deleting_a_frame_cascades_to_its_logs_and_tokens() {
    let s = TestServer::new().await;
    let w = &s.state.db.write;
    let id: i64 = sqlx::query_scalar("INSERT INTO frame (name) VALUES ('f') RETURNING id")
        .fetch_one(w)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO frame_log (frame_id, content_type, content_id) VALUES (?, 'poster', 1)",
    )
    .bind(id)
    .execute(w)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO enrollment_token (token_hash, expires_at, frame_id) VALUES ('h', 0, ?)",
    )
    .bind(id)
    .execute(w)
    .await
    .unwrap();
    sqlx::query("DELETE FROM frame WHERE id = ?")
        .bind(id)
        .execute(w)
        .await
        .unwrap();
    for t in ["frame_log", "enrollment_token"] {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {t}")))
            .fetch_one(w)
            .await
            .unwrap();
        assert_eq!(n, 0, "{t}");
    }
    // AUTOINCREMENT: the next frame never reuses the deleted id (its frame
    // token is derived from the id).
    let next: i64 = sqlx::query_scalar("INSERT INTO frame (name) VALUES ('g') RETURNING id")
        .fetch_one(w)
        .await
        .unwrap();
    assert!(next > id);
}

#[tokio::test]
async fn read_then_write_transactions_never_see_database_is_locked() {
    // The case the single write connection exists for. Two pooled
    // connections that each BEGIN, read, then write: under WAL the second
    // writer's lock upgrade fails at once with SQLITE_BUSY (busy_timeout
    // can't help, waiting would deadlock). One write connection serialises
    // them in the pool instead.
    let s = TestServer::new().await;
    let mut tasks = Vec::new();
    for i in 0..16 {
        let pool = s.state.db.write.clone();
        tasks.push(tokio::spawn(async move {
            let mut tx = pool.begin().await?;
            let n: i64 =
                sqlx::query_scalar("SELECT signal_poll_seconds FROM settings WHERE id = 1")
                    .fetch_one(&mut *tx)
                    .await?;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            sqlx::query("UPDATE settings SET signal_poll_seconds = ? WHERE id = 1")
                .bind(n % 60 + 1 + i % 2)
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        }));
    }
    for t in tasks {
        t.await.unwrap().expect("a write transaction failed");
    }
    assert_eq!(s.state.db.write.options().get_max_connections(), 1);
}

#[tokio::test]
async fn concurrent_writes_never_see_database_is_locked() {
    let s = TestServer::new().await;
    let c = s.admin().await;
    let cookie = c.cookie.clone().unwrap();
    let csrf = c.csrf.clone().unwrap();
    let mut tasks = Vec::new();
    for i in 0..40 {
        let app = s.app.clone();
        let (cookie, csrf) = (cookie.clone(), csrf.clone());
        tasks.push(tokio::spawn(async move {
            use tower::ServiceExt;
            let (method, uri, body) = if i % 2 == 0 {
                (
                    Method::PATCH,
                    "/api/settings",
                    json!({ "signal_poll_seconds": i % 60 + 1 }),
                )
            } else {
                (
                    Method::POST,
                    "/api/api-tokens",
                    json!({ "name": format!("t{i}") }),
                )
            };
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, cookie)
                .header("x-csrf-token", csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            app.oneshot(req).await.unwrap().status()
        }));
    }
    for t in tasks {
        let status = t.await.unwrap();
        assert!(status.is_success(), "{status}");
    }
    assert_eq!(s.admin_count_tokens().await, 20);
}
