//! Requests to the provider: its discovery document, its keys, the token
//! endpoint and userinfo.
//!
//! Only over https, and no redirect is followed: none of these endpoints has a
//! reason to send one, and it could carry the client secret somewhere else.
//! Answers are cut off at [`MAX_BODY`]. An error text says what went wrong and
//! never quotes an answer of the token endpoint.

use std::error::Error;
use std::fmt::{Display, Write as _};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use reqwest::{StatusCode, header};
use serde_json::Value;
use url::{Url, form_urlencoded};

use super::{jwt, same_issuer};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 1024 * 1024;
const DISCOVERY_TTL: Duration = Duration::from_secs(600);

pub struct Discovery {
    /// As the provider spells it, which is how its tokens name it.
    pub issuer: String,
    pub authorization_endpoint: Url,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: Option<String>,
    scopes: Option<Vec<String>>,
    client_auth_methods: Option<Vec<String>>,
    pkce_methods: Option<Vec<String>>,
    /// It promises to name itself in the callback (RFC 9207).
    pub sends_iss: bool,
}

/// What the token endpoint handed out. No `Debug`, so it can't end up in a log.
pub struct Tokens {
    pub id_token: String,
    access_token: Option<String>,
}

pub struct Provider {
    /// An unusable `SSL_CERT_FILE` is reported when somebody needs the client. It
    /// doesn't stop the server: the frames and the password don't depend on it.
    http: Result<reqwest::Client, String>,
    /// The last discovery document, with the issuer it was asked for.
    cache: Mutex<Option<(String, Instant, Arc<Discovery>)>>,
}

impl Provider {
    /// `extra_ca`: a PEM file with certificates to trust besides the public ones,
    /// for a provider behind a private CA.
    pub fn new(extra_ca: Option<&Path>) -> Self {
        let http = client(extra_ca);
        if let Err(e) = &http {
            tracing::error!("[oidc] single sign-on can't be used: {e}");
        }
        Self {
            http,
            cache: Mutex::default(),
        }
    }

    /// The provider's discovery document, at most ten minutes old.
    pub async fn discover(&self, issuer: &str) -> Result<Arc<Discovery>, String> {
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(of, at, _)| of == issuer && at.elapsed() < DISCOVERY_TTL)
            .map(|(_, _, d)| d.clone());
        match cached {
            Some(d) => Ok(d),
            None => self.discover_now(issuer).await,
        }
    }

    async fn discover_now(&self, issuer: &str) -> Result<Arc<Discovery>, String> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let doc = self.get_json(&url, None).await?;
        let d = Arc::new(read_discovery(issuer, &doc)?);
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((issuer.to_owned(), Instant::now(), d.clone()));
        Ok(d)
    }

    /// The provider's signing keys. Read again for every sign-in, so a key the
    /// provider has just replaced or withdrawn is no special case.
    pub async fn keys(&self, d: &Discovery) -> Result<Vec<Value>, String> {
        let mut set = self.get_json(&d.jwks_uri, None).await?;
        match set.get_mut("keys").map(Value::take) {
            Some(Value::Array(keys)) => Ok(keys),
            _ => Err(format!("{} holds no key set", d.jwks_uri)),
        }
    }

    /// Reads everything a sign-in needs, without one. The text is for the
    /// administrator; the warnings are about things that may still work.
    pub async fn test(&self, issuer: &str, scopes: &str) -> Result<(String, Vec<String>), String> {
        let d = self.discover_now(issuer).await?;
        let keys = self.keys(&d).await?;
        let usable = keys.iter().filter(|k| jwt::usable(k)).count();
        if usable == 0 {
            return Err("the provider has no signing key FrameIT can use; \
                        it needs an RSA, P-256, P-384 or Ed25519 key"
                .into());
        }
        let mut warnings = Vec::new();
        if let Some(offered) = &d.scopes {
            let missing: Vec<&str> = scopes
                .split_whitespace()
                .filter(|s| !offered.iter().any(|o| o == s))
                .collect();
            if !missing.is_empty() {
                warnings.push(format!(
                    "The provider doesn't list these scopes: {}.",
                    missing.join(", ")
                ));
            }
        }
        if let Some(methods) = &d.pkce_methods
            && !methods.iter().any(|m| m == "S256")
        {
            warnings.push("The provider doesn't list PKCE with S256.".into());
        }
        let s = if usable == 1 { "" } else { "s" };
        Ok((
            format!("Found the provider and {usable} signing key{s}."),
            warnings,
        ))
    }

    /// Trades the code for tokens.
    pub async fn exchange(
        &self,
        d: &Discovery,
        client_id: &str,
        secret: Option<&str>,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<Tokens, String> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ];
        let mut req = self.http()?.post(&d.token_endpoint);
        match secret {
            None => form.push(("client_id", client_id)),
            Some(secret) if d.wants_secret_in_body() => {
                form.push(("client_id", client_id));
                form.push(("client_secret", secret));
            }
            // RFC 6749 2.3.1: both halves are form-encoded first.
            Some(secret) => {
                req = req.basic_auth(form_encode(client_id), Some(form_encode(secret)));
            }
        }
        let resp = req
            .header(header::ACCEPT, "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|e| chain(&e))?;
        let status = resp.status();
        let body: Value = serde_json::from_slice(&read(resp).await?).unwrap_or_default();
        if status != StatusCode::OK {
            // The code only. The description is free text, and nothing stops a
            // provider from repeating what it was sent.
            let code = error_code(body.get("error").and_then(Value::as_str));
            return Err(format!("the token endpoint answered {status} ({code})"));
        }
        let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(Tokens {
            id_token: text("id_token")
                .ok_or("the token endpoint sent no ID token; is the openid scope allowed?")?,
            access_token: text("access_token"),
        })
    }

    /// The claims at the userinfo endpoint, if the provider has one.
    pub async fn userinfo(&self, d: &Discovery, tokens: &Tokens) -> Result<Option<Value>, String> {
        match (&d.userinfo_endpoint, &tokens.access_token) {
            (Some(url), Some(token)) => self.get_json(url, Some(token)).await.map(Some),
            _ => Ok(None),
        }
    }

    fn http(&self) -> Result<&reqwest::Client, String> {
        self.http.as_ref().map_err(Clone::clone)
    }

    async fn get_json(&self, url: &str, bearer: Option<&str>) -> Result<Value, String> {
        let mut req = self
            .http()?
            .get(url)
            .header(header::ACCEPT, "application/json");
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|e| chain(&e))?;
        let status = resp.status();
        if status != StatusCode::OK {
            return Err(format!("{url} answered {status}"));
        }
        serde_json::from_slice(&read(resp).await?).map_err(|_| format!("{url} didn't answer JSON"))
    }
}

impl Discovery {
    /// Whether the client secret goes into the body of the token request. HTTP
    /// Basic is the default, and what a provider that lists nothing takes.
    fn wants_secret_in_body(&self) -> bool {
        self.client_auth_methods.as_ref().is_some_and(|m| {
            let has = |name: &str| m.iter().any(|x| x == name);
            has("client_secret_post") && !has("client_secret_basic")
        })
    }
}

fn client(extra_ca: Option<&Path>) -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder()
        // Some firewalls refuse requests that don't say what they are.
        .user_agent(concat!("frameit/", env!("CARGO_PKG_VERSION")))
        // Like the downloads, which get no proxy variables either.
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT);
    let Some(path) = extra_ca else {
        return builder.build().map_err(|e| chain(&e));
    };
    let bad = |e: &dyn Display| format!("SSL_CERT_FILE={}: {e}", path.display());
    let pem = std::fs::read(path).map_err(|e| bad(&e))?;
    let certs = reqwest::Certificate::from_pem_bundle(&pem).map_err(|e| bad(&chain(&e)))?;
    if certs.is_empty() {
        return Err(bad(&"no certificates found"));
    }
    certs
        .into_iter()
        .fold(builder, reqwest::ClientBuilder::add_root_certificate)
        .build()
        .map_err(|e| bad(&chain(&e)))
}

async fn read(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| chain(&e))? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("the provider's answer is larger than 1 MiB".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// An error with its causes: reqwest's own text stops before the interesting
/// part, such as a certificate that isn't trusted.
fn chain(e: &dyn Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let _ = write!(text, ": {cause}");
        source = cause.source();
    }
    text
}

fn read_discovery(configured: &str, doc: &Value) -> Result<Discovery, String> {
    let optional = |key: &str| doc.get(key).and_then(Value::as_str).map(str::to_owned);
    let required =
        |key: &str| optional(key).ok_or_else(|| format!("the discovery document has no {key}"));
    let list = |key: &str| -> Option<Vec<String>> {
        let all = doc.get(key)?.as_array()?;
        Some(
            all.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    };
    let issuer = required("issuer")?;
    // Discovery 4.3. Without it, one tenant of a provider could answer for another.
    if !same_issuer(&issuer, configured) {
        return Err(format!(
            "the provider calls itself {issuer:?}; enter exactly that as the issuer URL"
        ));
    }
    let https = |url: String| {
        Url::parse(&url)
            .ok()
            .filter(|u| u.scheme() == "https" && u.has_host())
            .ok_or_else(|| format!("the provider's endpoint {url:?} is not an https URL"))
    };
    let endpoint = |key: &str| Ok::<_, String>(https(required(key)?)?.to_string());
    Ok(Discovery {
        authorization_endpoint: https(required("authorization_endpoint")?)?,
        token_endpoint: endpoint("token_endpoint")?,
        jwks_uri: endpoint("jwks_uri")?,
        userinfo_endpoint: match optional("userinfo_endpoint") {
            Some(url) => Some(https(url)?.to_string()),
            None => None,
        },
        scopes: list("scopes_supported"),
        client_auth_methods: list("token_endpoint_auth_methods_supported"),
        pkce_methods: list("code_challenge_methods_supported"),
        sends_iss: doc.get("authorization_response_iss_parameter_supported")
            == Some(&Value::Bool(true)),
        issuer,
    })
}

fn form_encode(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// An OAuth `error` code that is safe to log, whoever sent it.
pub fn error_code(code: Option<&str>) -> &str {
    code.filter(|c| (1..=40).contains(&c.len()))
        .filter(|c| c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .unwrap_or("no error code")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ISSUER: &str = "https://auth.example.com/app";

    fn doc(extra: &Value) -> Value {
        let mut doc = json!({
            "issuer": ISSUER,
            "authorization_endpoint": "https://auth.example.com/authorize",
            "token_endpoint": "https://auth.example.com/token",
            "jwks_uri": "https://auth.example.com/keys",
        });
        for (k, v) in extra.as_object().unwrap() {
            doc[k] = v.clone();
        }
        doc
    }

    #[test]
    fn discovery_must_be_the_issuers_own_and_https_throughout() {
        assert!(read_discovery(ISSUER, &doc(&json!({}))).is_ok());
        // Providers differ in the trailing slash; it carries no meaning.
        assert!(read_discovery(&format!("{ISSUER}/"), &doc(&json!({}))).is_ok());
        for (key, value, want) in [
            (
                "issuer",
                json!("https://auth.example.com/b"),
                "calls itself",
            ),
            ("issuer", json!(null), "no issuer"),
            ("jwks_uri", json!(null), "no jwks_uri"),
            (
                "token_endpoint",
                json!("http://a.example/t"),
                "not an https",
            ),
            (
                "authorization_endpoint",
                json!("javascript:a"),
                "not an https",
            ),
            (
                "userinfo_endpoint",
                json!("http://a.example/u"),
                "not an https",
            ),
        ] {
            let e = read_discovery(ISSUER, &doc(&json!({ key: value })))
                .err()
                .unwrap();
            assert!(e.contains(want), "{key}={value}: {e}");
        }
    }

    #[test]
    fn the_secret_goes_where_the_provider_takes_it() {
        for (methods, in_body) in [
            (json!(null), false),
            (json!(["client_secret_basic"]), false),
            (json!(["client_secret_post", "client_secret_basic"]), false),
            (json!(["client_secret_post"]), true),
        ] {
            let extra = json!({ "token_endpoint_auth_methods_supported": methods });
            let d = read_discovery(ISSUER, &doc(&extra)).unwrap();
            assert_eq!(d.wants_secret_in_body(), in_body, "{methods}");
        }
        assert_eq!(form_encode("a b+c:d/ä"), "a+b%2Bc%3Ad%2F%C3%A4");
    }

    #[test]
    fn only_plain_error_codes_are_repeated() {
        assert_eq!(error_code(Some("invalid_grant")), "invalid_grant");
        let long = "a".repeat(41);
        for bad in [
            None,
            Some(""),
            Some("Bad code x1"),
            Some("a\nb"),
            Some(&*long),
        ] {
            assert_eq!(error_code(bad), "no error code");
        }
    }

    #[test]
    fn an_unusable_ca_file_is_an_error_that_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate\n").unwrap();
        for path in [dir.path().join("missing.pem"), empty] {
            let e = client(Some(&path)).unwrap_err();
            assert!(e.contains("SSL_CERT_FILE="), "{e}");
        }
        assert!(client(None).is_ok());
    }
}
