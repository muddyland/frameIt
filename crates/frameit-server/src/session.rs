//! Signed admin session cookies and their CSRF tokens.
//!
//! The cookie is stateless: `v1.<user id>.<expiry>.<fingerprint>.<csrf>.<mac>`,
//! where `mac` is HMAC-SHA256 over everything before it, keyed with a key
//! derived from the secret key. The fingerprint is a digest of the user's
//! stored password hash, so changing the password (or the first-login rehash
//! of a legacy hash) invalidates every other session at its next request, as
//! in the legacy app.
//!
//! Threats and what covers them:
//! - Forged or edited cookie: the MAC, checked in constant time.
//! - Stolen cookie: HttpOnly keeps it from page scripts, Secure (with
//!   `FORCE_HTTPS`) from plain HTTP. It stays valid until it expires (30 days,
//!   the legacy lifetime) or the password changes; logging out clears it in
//!   this browser only. Server-side revocation of a single session is not
//!   covered; changing the password is the kill switch, as before.
//! - Cross-site request forgery: SameSite=Lax, plus a per-session CSRF token
//!   that every cookie-authenticated non-GET request must echo in
//!   `X-CSRF-Token`. The token is inside the signed cookie, so it can't be
//!   swapped, and page scripts get it from `GET /api/auth/session` only.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::hex;

pub const COOKIE_NAME: &str = "frameit_session";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// The legacy `PERMANENT_SESSION_LIFETIME`.
pub const SESSION_SECONDS: i64 = 30 * 86_400;

type HmacSha256 = Hmac<Sha256>;

/// Keys derived from the secret key. Each use gets its own derived key
/// (domain separation), so a value minted for one purpose can never verify
/// as another: a frame token is never a valid session MAC.
#[derive(Clone)]
pub struct Keys {
    secret: Vec<u8>,
    session: [u8; 32],
}

impl Keys {
    pub fn new(secret_key: &str) -> Self {
        let secret = secret_key.as_bytes().to_vec();
        let session = hmac(&secret, b"frameit v2 admin session cookie");
        Self { secret, session }
    }

    /// The legacy frame token: HMAC-SHA256(secret key, `frame:<id>`), hex,
    /// first 32 characters. Same derivation, so an upgraded `secret.key` keeps
    /// every kiosk URL valid (Contract 2).
    pub fn frame_token(&self, frame_id: i64) -> String {
        let mac = hmac(&self.secret, format!("frame:{frame_id}").as_bytes());
        hex(&mac)[..32].to_owned()
    }

    pub fn frame_token_valid(&self, frame_id: i64, token: &str) -> bool {
        bool::from(
            self.frame_token(frame_id)
                .as_bytes()
                .ct_eq(token.as_bytes()),
        )
    }

    fn mac(&self, msg: &str) -> [u8; 32] {
        hmac(&self.session, msg.as_bytes())
    }
}

fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut m = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(msg);
    m.finalize().into_bytes().into()
}

/// The legacy `_password_fingerprint`: sha256 of the stored hash, 16 hex.
pub fn password_fingerprint(password_hash: &str) -> String {
    hex(&Sha256::digest(password_hash.as_bytes()))[..16].to_owned()
}

/// `n` random bytes as base64url, no padding.
pub fn random_b64(n: usize) -> String {
    let mut raw = vec![0u8; n];
    getrandom::fill(&mut raw).expect("the OS random source failed");
    B64.encode(raw)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub user_id: i64,
    pub expires: i64,
    pub fingerprint: String,
    pub csrf: String,
}

impl Session {
    pub fn new(user_id: i64, password_hash: &str, now: i64) -> Self {
        Self {
            user_id,
            expires: now + SESSION_SECONDS,
            fingerprint: password_fingerprint(password_hash),
            csrf: random_b64(32),
        }
    }

    pub fn encode(&self, keys: &Keys) -> String {
        let body = format!(
            "v1.{}.{}.{}.{}",
            self.user_id, self.expires, self.fingerprint, self.csrf
        );
        let mac = B64.encode(keys.mac(&body));
        format!("{body}.{mac}")
    }

    /// The session in `value` if its MAC is valid and it hasn't expired. Says
    /// nothing about whether the user still exists or the fingerprint still
    /// matches; the caller checks those against the database.
    pub fn decode(value: &str, keys: &Keys, now: i64) -> Option<Self> {
        let (body, mac) = value.rsplit_once('.')?;
        let mac = B64.decode(mac).ok()?;
        let mut m = <HmacSha256 as KeyInit>::new_from_slice(&keys.session).ok()?;
        m.update(body.as_bytes());
        m.verify_slice(&mac).ok()?;
        let mut parts = body.split('.');
        let (Some("v1"), Some(uid), Some(exp), Some(fp), Some(csrf), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return None;
        };
        let session = Self {
            user_id: uid.parse().ok()?,
            expires: exp.parse().ok()?,
            fingerprint: fp.to_owned(),
            csrf: csrf.to_owned(),
        };
        (session.expires > now).then_some(session)
    }

    pub fn csrf_matches(&self, sent: &str) -> bool {
        !sent.is_empty() && bool::from(self.csrf.as_bytes().ct_eq(sent.as_bytes()))
    }
}

/// `Set-Cookie` for a signed-in session.
pub fn set_cookie(value: &str, secure: bool) -> String {
    format!(
        "{COOKIE_NAME}={value}; Path=/; Max-Age={SESSION_SECONDS}; HttpOnly; SameSite=Lax{}",
        if secure { "; Secure" } else { "" }
    )
}

/// `Set-Cookie` that removes the session cookie.
pub fn clear_cookie(secure: bool) -> String {
    format!(
        "{COOKIE_NAME}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{}",
        if secure { "; Secure" } else { "" }
    )
}

/// Every `frameit_session` value in the request's `Cookie` headers, in order.
/// More than one can arrive (a cookie set for a parent domain or another
/// path); the caller takes the first that verifies.
pub fn cookie_values(headers: &axum::http::HeaderMap) -> Vec<&str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE_NAME)
        .map(|(_, v)| v)
        .collect()
}

/// sha256 hex of a bearer credential, as stored in the database.
pub fn credential_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_token_matches_the_legacy_derivation() {
        // python3 -c "import hmac,hashlib; print(hmac.new(b'0123456789abcdef', b'frame:7', hashlib.sha256).hexdigest()[:32])"
        let k = Keys::new("0123456789abcdef");
        assert_eq!(k.frame_token(7), "9f5670e7828a1601a813a05b1f1e0f68");
        assert!(k.frame_token_valid(7, "9f5670e7828a1601a813a05b1f1e0f68"));
        assert!(!k.frame_token_valid(8, "9f5670e7828a1601a813a05b1f1e0f68"));
        assert!(!k.frame_token_valid(7, ""));
    }

    #[test]
    fn round_trip_and_tamper() {
        let k = Keys::new("0123456789abcdef");
        let s = Session::new(3, "$argon2id$x", 1000);
        let v = s.encode(&k);
        assert_eq!(Session::decode(&v, &k, 1001), Some(s.clone()));
        // Expired.
        assert_eq!(Session::decode(&v, &k, s.expires), None);
        // Another key.
        assert_eq!(
            Session::decode(&v, &Keys::new("another-secret-key"), 1001),
            None
        );
        // Any edited field breaks the MAC.
        let edited = v.replacen("v1.3.", "v1.1.", 1);
        assert_eq!(Session::decode(&edited, &k, 1001), None);
        let longer = v.replacen(&format!(".{}.", s.expires), ".99999999999.", 1);
        assert_eq!(Session::decode(&longer, &k, 1001), None);
        for junk in ["", ".", "v1", "a.b", &format!("{v}x")] {
            assert_eq!(Session::decode(junk, &k, 1001), None, "{junk:?}");
        }
    }

    #[test]
    fn a_frame_token_is_never_a_session_mac() {
        let k = Keys::new("0123456789abcdef");
        let body = "v1.1.99999999999.0000000000000000.x";
        let forged = format!(
            "{body}.{}",
            B64.encode(hmac(k.secret.as_slice(), body.as_bytes()))
        );
        assert_eq!(Session::decode(&forged, &k, 0), None);
    }

    #[test]
    fn csrf_compare() {
        let s = Session::new(1, "h", 0);
        assert!(s.csrf_matches(&s.csrf.clone()));
        assert!(!s.csrf_matches(""));
        assert!(!s.csrf_matches("nope"));
        assert_eq!(s.csrf.len(), 43);
    }

    #[test]
    fn fingerprint_matches_legacy() {
        // python3 -c "import hashlib; print(hashlib.sha256(b'pbkdf2:sha256:1$a$b').hexdigest()[:16])"
        assert_eq!(
            password_fingerprint("pbkdf2:sha256:1$a$b"),
            "d6776642fc45ceef"
        );
    }

    #[test]
    fn cookie_flags() {
        let c = set_cookie("v", false);
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Lax") && !c.contains("Secure"));
        assert!(set_cookie("v", true).ends_with("; Secure"));
        assert!(clear_cookie(false).contains("Max-Age=0"));
    }
}
