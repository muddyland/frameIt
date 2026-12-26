//! A throwaway OpenID Connect provider for the tests: https with a certificate from
//! its own CA, discovery, keys, a token endpoint that checks what it is sent, and
//! userinfo. Nothing leaves the machine.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::{
    Form, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use frameit_server::time::now;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, rustls, server::TlsStream};

pub const CLIENT_ID: &str = "frameit";
pub const CLIENT_SECRET: &str = "s3cret:with/odd chars";
pub const ACCESS_TOKEN: &str = "access-token-never-logged";

fn key() -> Ed25519KeyPair {
    let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap()
}

/// What the browser was sent to the provider with.
#[derive(Clone)]
struct Grant {
    challenge: String,
    redirect_uri: String,
    claims: Value,
}

/// How the next sign-in goes. Change it with [`Provider::set`].
pub struct Behaviour {
    /// Laid over the claims of the ID token; null removes one.
    pub claims: Value,
    pub userinfo: Option<Value>,
    /// Sign with a key that isn't in the key set.
    pub wrong_key: bool,
    pub alg: &'static str,
    /// Laid over the discovery document; null removes a field.
    pub discovery: Value,
    /// No secret, PKCE only.
    pub public_client: bool,
    /// Every endpoint answers 503.
    pub down: bool,
}

struct Shared {
    issuer: String,
    key: Ed25519KeyPair,
    other_key: Ed25519KeyPair,
    behaviour: Mutex<Behaviour>,
    grants: Mutex<HashMap<String, Grant>>,
    requests: AtomicUsize,
    /// Requests to the route a 307 from the token endpoint points at.
    redirect_hits: AtomicUsize,
    /// While held, the token endpoint waits for `release_token`.
    token_held: AtomicBool,
    token_entered: tokio::sync::Notify,
    token_release: tokio::sync::Notify,
}

pub struct Provider {
    shared: Arc<Shared>,
    dir: tempfile::TempDir,
}

struct Tls {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
}

impl axum::serve::Listener for Tls {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (tcp, addr) = self.tcp.accept().await.unwrap();
            // A client that doesn't trust the certificate hangs up here.
            if let Ok(tls) = self.acceptor.accept(tcp).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

fn tls(dir: &tempfile::TempDir) -> TlsAcceptor {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let pem = ca.self_signed(&ca_key).unwrap().pem();
    std::fs::write(dir.path().join("ca.pem"), pem).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_owned()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();
    #[allow(deprecated)] // As in the agent: ring is what this project builds with.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], leaf_key.into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// Lays `over` on `base`; null removes a key.
fn overlay(mut base: Value, over: &Value) -> Value {
    for (k, v) in over.as_object().unwrap() {
        if v.is_null() {
            base.as_object_mut().unwrap().remove(k);
        } else {
            base[k] = v.clone();
        }
    }
    base
}

impl Provider {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let acceptor = tls(&dir);
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let shared = Arc::new(Shared {
            issuer: format!("https://localhost:{port}/realm"),
            key: key(),
            other_key: key(),
            behaviour: Mutex::new(Behaviour {
                claims: json!({}),
                userinfo: None,
                wrong_key: false,
                alg: "EdDSA",
                discovery: json!({}),
                public_client: false,
                down: false,
            }),
            grants: Mutex::default(),
            requests: AtomicUsize::new(0),
            redirect_hits: AtomicUsize::new(0),
            token_held: AtomicBool::new(false),
            token_entered: tokio::sync::Notify::new(),
            token_release: tokio::sync::Notify::new(),
        });
        let app = Router::new()
            .route("/realm/.well-known/openid-configuration", get(discovery))
            .route("/realm/keys", get(keys))
            .route("/realm/token", post(token))
            .route("/realm/token-redirect", post(token_redirect))
            .route("/realm/token-target", post(token_target))
            .route("/realm/me", get(userinfo))
            .with_state(shared.clone());
        tokio::spawn(async move { axum::serve(Tls { tcp, acceptor }, app).await.unwrap() });
        Self { shared, dir }
    }

    pub fn issuer(&self) -> &str {
        &self.shared.issuer
    }

    pub fn ca_file(&self) -> PathBuf {
        self.dir.path().join("ca.pem")
    }

    pub fn set(&self, change: impl FnOnce(&mut Behaviour)) {
        change(&mut self.shared.behaviour.lock().unwrap());
    }

    /// How many requests it has had, of any kind.
    pub fn requests(&self) -> usize {
        self.shared.requests.load(Ordering::SeqCst)
    }

    /// How many requests the redirect's target has had.
    pub fn redirect_hits(&self) -> usize {
        self.shared.redirect_hits.load(Ordering::SeqCst)
    }

    /// Holds the token endpoint until [`release_token`](Self::release_token).
    pub fn hold_token(&self) {
        self.shared.token_held.store(true, Ordering::SeqCst);
    }

    /// Waits until a held token request has arrived at the endpoint.
    pub async fn wait_for_token(&self) {
        self.shared.token_entered.notified().await;
    }

    pub fn release_token(&self) {
        self.shared.token_held.store(false, Ordering::SeqCst);
        // `notify_one` keeps a permit, so a release before the handler
        // waits for it is not lost.
        self.shared.token_release.notify_one();
    }

    /// Somebody signs in at the page FrameIT sent the browser to (`params` is that
    /// page's query). Returns the code for the callback.
    pub fn approve(&self, params: &HashMap<String, String>) -> String {
        let claims = json!({
            "iss": self.shared.issuer, "aud": params["client_id"], "sub": "user-1",
            "nonce": params["nonce"], "iat": now(), "exp": now() + 300,
        });
        let grant = Grant {
            challenge: params["code_challenge"].clone(),
            redirect_uri: params["redirect_uri"].clone(),
            claims: overlay(claims, &self.shared.behaviour.lock().unwrap().claims),
        };
        let mut grants = self.shared.grants.lock().unwrap();
        let code = format!("code-never-logged-{}", grants.len());
        grants.insert(code.clone(), grant);
        code
    }
}

type Answer = Result<Json<Value>, Response>;

/// Counts a request, and refuses it while the provider is down.
fn arrived(s: &Shared) -> Result<(), Response> {
    s.requests.fetch_add(1, Ordering::SeqCst);
    if s.behaviour.lock().unwrap().down {
        return Err(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    Ok(())
}

async fn discovery(State(s): State<Arc<Shared>>) -> Answer {
    arrived(&s)?;
    let at = |path: &str| format!("{}/{path}", s.issuer);
    let doc = json!({
        "issuer": s.issuer,
        "authorization_endpoint": at("authorize?tenant=1"),
        "token_endpoint": at("token"),
        "jwks_uri": at("keys"),
        "userinfo_endpoint": at("me"),
        "scopes_supported": ["openid", "email", "profile", "groups"],
        "code_challenge_methods_supported": ["S256"],
    });
    Ok(Json(overlay(doc, &s.behaviour.lock().unwrap().discovery)))
}

async fn keys(State(s): State<Arc<Shared>>) -> Answer {
    arrived(&s)?;
    let x = B64.encode(s.key.public_key());
    Ok(Json(json!({ "keys": [
        { "kty": "FUTURE", "kid": "x" },
        { "kty": "OKP", "crv": "Ed25519", "kid": "k1", "use": "sig", "x": x },
    ] })))
}

async fn token(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Answer {
    arrived(&s)?;
    if s.token_held.load(Ordering::SeqCst) {
        s.token_entered.notify_one();
        s.token_release.notified().await;
    }
    // The description repeats what it was sent, as a careless provider might.
    let refuse = |error: &str| {
        let body = json!({ "error": error, "error_description": format!("got {form:?}") });
        (StatusCode::BAD_REQUEST, Json(body)).into_response()
    };
    let behaviour = s.behaviour.lock().unwrap();
    let field = |k: &str| form.get(k).map(String::as_str);
    let authenticated = if behaviour.public_client {
        !headers.contains_key(header::AUTHORIZATION)
            && field("client_id") == Some(CLIENT_ID)
            && field("client_secret").is_none()
    } else {
        // RFC 6749 2.3.1: form-encoded, then Basic.
        let pair = format!("{CLIENT_ID}:s3cret%3Awith%2Fodd+chars");
        let want = format!("Basic {}", STANDARD.encode(pair));
        headers
            .get(header::AUTHORIZATION)
            .is_some_and(|v| *v == *want)
    };
    if !authenticated {
        return Err(refuse("invalid_client"));
    }
    // A code works once.
    let grant = field("code").and_then(|c| s.grants.lock().unwrap().remove(c));
    let challenge = field("code_verifier").map(|v| B64.encode(Sha256::digest(v)));
    let Some(grant) = grant.filter(|g| {
        field("grant_type") == Some("authorization_code")
            && field("redirect_uri") == Some(&g.redirect_uri)
            && challenge.as_ref() == Some(&g.challenge)
    }) else {
        return Err(refuse("invalid_grant"));
    };
    let head = json!({ "alg": behaviour.alg, "kid": "k1" }).to_string();
    let message = format!(
        "{}.{}",
        B64.encode(head),
        B64.encode(grant.claims.to_string())
    );
    let key = if behaviour.wrong_key {
        &s.other_key
    } else {
        &s.key
    };
    let id_token = format!("{message}.{}", B64.encode(key.sign(message.as_bytes())));
    Ok(Json(
        json!({ "id_token": id_token, "access_token": ACCESS_TOKEN, "token_type": "Bearer" }),
    ))
}

/// Answers a token request with a 307 to [`token_target`]. A client that
/// follows it resends the request, client secret and all, to another address.
async fn token_redirect(State(s): State<Arc<Shared>>) -> Response {
    let _ = arrived(&s); // Count it; a down provider still redirects here.
    let location = format!("{}/token-target", s.issuer);
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, location)
        .body(axum::body::Body::empty())
        .unwrap()
}

async fn token_target(State(s): State<Arc<Shared>>) -> Response {
    s.redirect_hits.fetch_add(1, Ordering::SeqCst);
    Json(json!({})).into_response()
}

async fn userinfo(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Answer {
    arrived(&s)?;
    let want = format!("Bearer {ACCESS_TOKEN}");
    if headers
        .get(header::AUTHORIZATION)
        .is_none_or(|v| *v != *want)
    {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    }
    let info = s.behaviour.lock().unwrap().userinfo.clone();
    info.map(Json)
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
}
