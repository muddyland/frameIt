//! Checks an ID token: the signature, then what it says.
//!
//! On `ring`, which is in the build for TLS anyway. The JWT crates would add a
//! second crypto library: `aws-lc-rs`, which this project's armv7 cross build
//! hasn't been tried with, or the `rsa` crate. What is left to do here is to pick
//! the algorithm and the key, and that is kept narrow on purpose:
//! - The algorithm must be in [`algorithm`]. `none` isn't, and neither is any HMAC:
//!   that would make the client secret, or a public key, a signing key.
//! - A key is used only with an algorithm of its own type.
//! - A header with `crit` is refused: it names extensions we must understand.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::signature::{self as sig, RsaPublicKeyComponents, UnparsedPublicKey};
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

/// How far the provider's clock may be off.
const LEEWAY_SECONDS: f64 = 60.0;

enum Check {
    Rsa(&'static sig::RsaParameters),
    /// The length of a coordinate, in bytes.
    Ec(&'static dyn sig::VerificationAlgorithm, usize),
    Ed25519,
}

struct Algorithm {
    kty: &'static str,
    crv: Option<&'static str>,
    check: Check,
}

const NAMES: &[&str] = &[
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "EdDSA",
];

fn algorithm(name: &str) -> Option<Algorithm> {
    let rsa = |params| ("RSA", None, Check::Rsa(params));
    let (kty, crv, check) = match name {
        "RS256" => rsa(&sig::RSA_PKCS1_2048_8192_SHA256),
        "RS384" => rsa(&sig::RSA_PKCS1_2048_8192_SHA384),
        "RS512" => rsa(&sig::RSA_PKCS1_2048_8192_SHA512),
        "PS256" => rsa(&sig::RSA_PSS_2048_8192_SHA256),
        "PS384" => rsa(&sig::RSA_PSS_2048_8192_SHA384),
        "PS512" => rsa(&sig::RSA_PSS_2048_8192_SHA512),
        "ES256" => {
            let check = Check::Ec(&sig::ECDSA_P256_SHA256_FIXED, 32);
            ("EC", Some("P-256"), check)
        }
        "ES384" => {
            let check = Check::Ec(&sig::ECDSA_P384_SHA384_FIXED, 48);
            ("EC", Some("P-384"), check)
        }
        "EdDSA" => ("OKP", Some("Ed25519"), Check::Ed25519),
        _ => return None,
    };
    Some(Algorithm { kty, crv, check })
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

fn bytes(v: &Value, key: &str) -> Option<Vec<u8>> {
    B64.decode(text(v, key)?).ok()
}

/// Whether the key `jwk` may check signatures made with `alg`.
fn fits(jwk: &Value, name: &str, alg: &Algorithm) -> bool {
    text(jwk, "kty") == Some(alg.kty)
        && (alg.crv.is_none() || text(jwk, "crv") == alg.crv)
        && text(jwk, "use").is_none_or(|u| u == "sig")
        && text(jwk, "alg").is_none_or(|a| a == name)
}

fn signature_ok(jwk: &Value, alg: &Algorithm, message: &[u8], signature: &[u8]) -> Option<()> {
    match alg.check {
        Check::Rsa(params) => {
            // ring wants no leading zeros, which some providers send.
            let number = |key| {
                let n = bytes(jwk, key)?;
                let zeros = n.iter().take_while(|b| **b == 0).count();
                Some(n[zeros..].to_vec())
            };
            let key = RsaPublicKeyComponents {
                n: number("n")?,
                e: number("e")?,
            };
            key.verify(params, message, signature).ok()
        }
        Check::Ec(params, len) => {
            let (x, y) = (bytes(jwk, "x")?, bytes(jwk, "y")?);
            if x.len() != len || y.len() != len {
                return None;
            }
            let point = [&[4u8][..], &x, &y].concat();
            UnparsedPublicKey::new(params, point)
                .verify(message, signature)
                .ok()
        }
        Check::Ed25519 => UnparsedPublicKey::new(&sig::ED25519, bytes(jwk, "x")?)
            .verify(message, signature)
            .ok(),
    }
}

/// Whether a token signed with this key could be checked at all.
pub fn usable(jwk: &Value) -> bool {
    NAMES
        .iter()
        .any(|name| algorithm(name).is_some_and(|alg| fits(jwk, name, &alg)))
}

/// The payload of `token`, if one of `keys` signed it.
fn verify_signature(token: &str, keys: &[Value]) -> Result<Vec<u8>, String> {
    let unreadable = || "the ID token is not a signed token".to_owned();
    let (message, signature) = token.rsplit_once('.').ok_or_else(unreadable)?;
    let (header, payload) = message.split_once('.').ok_or_else(unreadable)?;
    let header: Value = B64
        .decode(header)
        .ok()
        .and_then(|h| serde_json::from_slice(&h).ok())
        .ok_or_else(unreadable)?;
    let signature = B64.decode(signature).map_err(|_| unreadable())?;
    let payload = B64.decode(payload).map_err(|_| unreadable())?;

    let name = text(&header, "alg").unwrap_or("none");
    let Some(alg) = algorithm(name) else {
        let shown: String = name.chars().take(16).collect();
        return Err(format!(
            "the ID token is signed with {shown:?}, which is not accepted; \
             set the provider to one of {}",
            NAMES.join(", ")
        ));
    };
    if header.get("crit").is_some() {
        return Err("the ID token needs an extension this server doesn't know".into());
    }
    let kid = text(&header, "kid");
    let mut candidates = keys
        .iter()
        .filter(|k| fits(k, name, &alg))
        .filter(|k| kid.is_none() || text(k, "kid").is_none() || text(k, "kid") == kid)
        .peekable();
    if candidates.peek().is_none() {
        return Err("none of the provider's keys belongs to the ID token".into());
    }
    if candidates.any(|k| signature_ok(k, &alg, message.as_bytes(), &signature).is_some()) {
        Ok(payload)
    } else {
        Err("the ID token's signature is wrong".into())
    }
}

/// What the ID token of one sign-in has to say.
pub struct Expected<'a> {
    /// The issuer exactly as the discovery document spells it.
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
}

/// The claims of `token`, if it is a valid answer to this sign-in at `now` (unix
/// seconds). The error is for the log, and never quotes the token.
pub fn verify_id_token(
    token: &str,
    keys: &[Value],
    want: &Expected<'_>,
    now: i64,
) -> Result<Map<String, Value>, String> {
    let payload = verify_signature(token, keys)?;
    let Ok(Value::Object(claims)) = serde_json::from_slice(&payload) else {
        return Err("the ID token holds no claims".into());
    };
    let fail = |why: &str| Err(format!("the ID token {why}"));
    let claim = |key: &str| claims.get(key).and_then(Value::as_str);

    if claim("iss") != Some(want.issuer) {
        return fail("comes from another issuer");
    }
    let audience: Vec<&str> = match claims.get("aud") {
        Some(Value::String(a)) => vec![a],
        Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if !audience.contains(&want.client_id) {
        return fail("is meant for another client (aud)");
    }
    // OpenID Connect Core 3.1.3.7, steps 4 and 5.
    match claims.get("azp") {
        None if audience.len() > 1 => return fail("names several clients and no azp"),
        None => {}
        Some(azp) if azp.as_str() == Some(want.client_id) => {}
        Some(_) => return fail("was issued to another client (azp)"),
    }
    // Seconds since 1970 fit an f64 exactly.
    let now = now as f64;
    match claims.get("exp").and_then(Value::as_f64) {
        Some(exp) if now < exp + LEEWAY_SECONDS => {}
        Some(_) => return fail("has expired"),
        None => return fail("has no expiry"),
    }
    for key in ["nbf", "iat"] {
        match claims.get(key).map(Value::as_f64) {
            None => {}
            Some(Some(t)) if t <= now + LEEWAY_SECONDS => {}
            Some(_) => return fail("is from the future; compare the clocks of both servers"),
        }
    }
    let nonce = claim("nonce").unwrap_or_default();
    if !bool::from(nonce.as_bytes().ct_eq(want.nonce.as_bytes())) {
        return fail("belongs to another sign-in (nonce)");
    }
    if claim("sub").is_none_or(|s| s.trim().is_empty()) {
        return fail("doesn't say who signed in (sub)");
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair};
    use serde_json::json;

    const NOW: i64 = 1_800_000_000;
    const WANT: Expected<'_> = Expected {
        issuer: "https://auth.example.com",
        client_id: "frameit",
        nonce: "n1",
    };

    type Sign = Box<dyn Fn(&[u8]) -> Vec<u8>>;

    struct Signer {
        jwk: Value,
        alg: &'static str,
        sign: Sign,
    }

    fn ed25519(kid: &str) -> Signer {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
        let x = B64.encode(pair.public_key());
        Signer {
            jwk: json!({ "kty": "OKP", "crv": "Ed25519", "kid": kid, "x": x }),
            alg: "EdDSA",
            sign: Box::new(move |m| pair.sign(m).as_ref().to_vec()),
        }
    }

    fn ecdsa(alg: &'static str) -> Signer {
        let (params, crv) = match alg {
            "ES256" => (&sig::ECDSA_P256_SHA256_FIXED_SIGNING, "P-256"),
            _ => (&sig::ECDSA_P384_SHA384_FIXED_SIGNING, "P-384"),
        };
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(params, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(params, doc.as_ref(), &rng).unwrap();
        let (x, y) = pair.public_key().as_ref()[1..].split_at(pair.public_key().as_ref().len() / 2);
        Signer {
            jwk: json!({ "kty": "EC", "crv": crv, "x": B64.encode(x), "y": B64.encode(y) }),
            alg,
            sign: Box::new(move |m| pair.sign(&rng, m).unwrap().as_ref().to_vec()),
        }
    }

    fn token(s: &Signer, header: &Value, claims: &Value) -> String {
        let message = format!(
            "{}.{}",
            B64.encode(header.to_string()),
            B64.encode(claims.to_string())
        );
        let signature = B64.encode((s.sign)(message.as_bytes()));
        format!("{message}.{signature}")
    }

    fn claims() -> Value {
        json!({
            "iss": WANT.issuer, "aud": WANT.client_id, "sub": "u1", "nonce": WANT.nonce,
            "exp": NOW + 300, "iat": NOW,
        })
    }

    fn check(token: &str, keys: &[Value]) -> Result<Map<String, Value>, String> {
        verify_id_token(token, keys, &WANT, NOW)
    }

    #[test]
    fn accepts_each_kind_of_key_it_can_make_here() {
        for s in [ed25519("a"), ecdsa("ES256"), ecdsa("ES384")] {
            let t = token(&s, &json!({ "alg": s.alg }), &claims());
            // An entry nobody knows doesn't spoil the set.
            let keys = [json!({ "kty": "FUTURE" }), s.jwk.clone()];
            assert_eq!(check(&t, &keys).unwrap()["sub"], "u1", "{}", s.alg);
            assert!(usable(&s.jwk) && !usable(&keys[0]));
            let other = json!({ "alg": s.alg, "kid": "z" });
            assert!(
                check(&token(&s, &other, &claims()), &keys).is_ok() == s.jwk.get("kid").is_none()
            );
        }
    }

    #[test]
    fn refuses_a_signature_that_is_not_the_providers() {
        let (ours, theirs) = (ed25519("a"), ed25519("a"));
        let header = json!({ "alg": "EdDSA", "kid": "a" });
        let keys = std::slice::from_ref(&ours.jwk);
        let e = check(&token(&theirs, &header, &claims()), keys).unwrap_err();
        assert!(e.contains("signature is wrong"), "{e}");
        // Changed after signing.
        let good = token(&ours, &header, &claims());
        let mut parts: Vec<&str> = good.split('.').collect();
        let mut changed = claims();
        changed["sub"] = json!("admin");
        let payload = B64.encode(changed.to_string());
        parts[1] = &payload;
        assert!(check(&parts.join("."), keys).is_err());
        assert!(check(&good, keys).is_ok());
        for junk in ["", ".", "..", "a.b", "a.b.c", "a.b.c.d.e"] {
            assert!(check(junk, keys).is_err(), "{junk:?}");
        }
    }

    /// RFC 7520, 4.1 and 4.2: RSA signatures somebody else made.
    #[test]
    fn rsa_signatures_of_the_jose_cookbook() {
        const N: &str = "n4EPtAOCc9AlkeQHPzHStgAbgs7bTZLwUBZdR8_KuKPEHLd4rHVTeT-O-\
        XV2jRojdNhxJWTDvNd7nqQ0VEiZQHz_AJmSCpMaJMRBSFKrKb2wqVwGU_NsYOYL-\
        QtiWN2lbzcEe6XC0dApr5ydQLrHqkHHig3RBordaZ6Aj-oBHqFEHYpPe7Tpe-OfVfHd1E6cS6M1F\
        ZcD1NNLYD5lFHpPI9bTwJlsde3uhGqC0ZCuEHg8lhzwOHrtIQbS0FVbb9k3-\
        tVTU4fg_3L_vniUFAKwuCLqKnS2BYwdq_mzSnbLY7h_qixoR7jig3__kRhuaxwUkRz5iaiQkqgc5\
        gHdrNP5zw";
        const PAYLOAD: &str = "SXTigJlzIGEgZGFuZ2Vyb3VzIGJ1c2luZXNzLCBGcm9kbywgZ29pbmcgb3V0IHlvdXIgZG9vci4g\
        WW91IHN0ZXAgb250byB0aGUgcm9hZCwgYW5kIGlmIHlvdSBkb24ndCBrZWVwIHlvdXIgZmVldCwg\
        dGhlcmXigJlzIG5vIGtub3dpbmcgd2hlcmUgeW91IG1pZ2h0IGJlIHN3ZXB0IG9mZiB0by4";
        const RS256: &str = "MRjdkly7_-\
        oTPTS3AXP41iQIGKa80A0ZmTuV5MEaHoxnW2e5CZ5NlKtainoFmKZopdHM1O2U4mwzJdQx996ivp\
        83xuglII7PNDi84wnB-BDkoBwA78185hX-Es4JIwmDLJK3lfWRa-XtL0RnltuYv746iYTh_qHRD6\
        8BNt1uSNCrUCTJDt5aAE6x8wW1Kt9eRo4QPocSadnHXFxnt8Is9UzpERV0ePPQdLuW3IS_de3xyI\
        rDaLGdjluPxUAhb6L2aXic1U12podGU0KLUQSE_oI-\
        ZnmKJ3F4uOZDnd6QZWJushZ41Axf_fcIe8u9ipH84ogoree7vjbU5y18kDquDg";
        const PS384: &str = "cu22eBqkYDKgIlTpzDXGvaFfz6WGoz7fUDcfT0kkOy42miAh2qyBzk1xEsnk2IpN6-\
        tPid6VrklHkqsGqDqHCdP6O8TTB5dDDItllVo6_1OLPpcbUrhiUSMxbbXUvdvWXzg-UD8biiReQF\
        lfz28zGWVsdiNAUf8ZnyPEgVFn442ZdNqiVJRmBqrYRXe8P_ijQ7p8Vdz0TTrxUeT3lm8d9shnr2\
        lfJT8ImUjvAA2Xez2Mlp8cBE5awDzT0qI0n6uiP1aCN_2_jLAeQTlqRHtfa64QQSUmFAAjVKPbBy\
        i7xho0uTOcbH510a6GYmJUAfmWjwZ6oD4ifKo8DYM-X72Eaw";
        let kid = "bilbo.baggins@hobbiton.example";
        let key = json!({ "kty": "RSA", "kid": kid, "use": "sig", "n": N, "e": "AQAB" });
        let check = |alg: &str, signature: &str, key: &Value| {
            let header = B64.encode(format!(r#"{{"alg":"{alg}","kid":"{kid}"}}"#));
            let token = format!("{header}.{PAYLOAD}.{signature}");
            verify_signature(&token, std::slice::from_ref(key))
        };
        for (alg, signature) in [("RS256", RS256), ("PS384", PS384)] {
            let payload = check(alg, signature, &key).unwrap();
            assert!(payload.starts_with("It\u{2019}s a dangerous business".as_bytes()));
        }
        assert!(check("PS384", RS256, &key).is_err());
        assert!(check("RS256", PS384, &key).is_err());
        // A leading zero in the modulus, as some providers send it.
        let mut padded = key.clone();
        padded["n"] = json!(B64.encode([&[0][..], &B64.decode(N).unwrap()].concat()));
        assert!(check("RS256", RS256, &padded).is_ok());
    }

    #[test]
    fn refuses_none_hmac_and_a_mismatched_algorithm() {
        let s = ed25519("a");
        let keys = [s.jwk.clone(), json!({ "kty": "oct", "k": "AAAA" })];
        for alg in [
            "none", "None", "", "HS256", "HS384", "HS512", "ES512", "RS1",
        ] {
            let e = check(&token(&s, &json!({ "alg": alg }), &claims()), &keys).unwrap_err();
            assert!(e.contains("not accepted"), "{alg}: {e}");
        }
        assert!(check(&token(&s, &json!({}), &claims()), &keys).is_err());
        // The right key, named as another type.
        for alg in ["RS256", "ES256"] {
            let e = check(&token(&s, &json!({ "alg": alg }), &claims()), &keys).unwrap_err();
            assert!(e.contains("none of the provider's keys"), "{alg}: {e}");
        }
        let crit = json!({ "alg": "EdDSA", "crit": ["exp"] });
        assert!(check(&token(&s, &crit, &claims()), &keys).is_err());
    }

    #[test]
    fn a_key_is_used_only_for_what_it_is_for() {
        let s = ed25519("a");
        let t = token(&s, &json!({ "alg": "EdDSA" }), &claims());
        for (field, value, ok) in [
            ("use", "sig", true),
            ("use", "enc", false),
            ("alg", "EdDSA", true),
            ("alg", "ES256", false),
        ] {
            let mut jwk = s.jwk.clone();
            jwk[field] = json!(value);
            assert_eq!(check(&t, &[jwk]).is_ok(), ok, "{field}={value}");
        }
    }

    #[test]
    fn checks_every_claim() {
        let s = ed25519("a");
        let header = json!({ "alg": "EdDSA" });
        let with = |field: &str, value: Option<Value>| {
            let mut c = claims();
            match value {
                Some(v) => c[field] = v,
                None => drop(c.as_object_mut().unwrap().remove(field)),
            }
            check(&token(&s, &header, &c), std::slice::from_ref(&s.jwk))
        };
        for (field, value) in [
            ("iss", json!("https://evil.example.com")),
            ("iss", json!("https://auth.example.com/")),
            ("aud", json!("another-app")),
            ("aud", json!([])),
            ("aud", json!(["frameit", "another-app"])),
            ("azp", json!("another-app")),
            ("exp", json!(NOW - 61)),
            ("exp", json!("never")),
            ("nbf", json!(NOW + 61)),
            ("iat", json!(NOW + 61)),
            ("nonce", json!("n2")),
            ("nonce", json!(1)),
            ("sub", json!(" ")),
            ("sub", json!(7)),
        ] {
            assert!(with(field, Some(value.clone())).is_err(), "{field}={value}");
        }
        for field in ["iss", "aud", "exp", "nonce", "sub"] {
            assert!(with(field, None).is_err(), "without {field}");
        }
        for (field, value) in [
            ("aud", json!(["frameit"])),
            ("azp", json!("frameit")),
            // Within the leeway for a clock that is off.
            ("exp", json!(NOW - 30)),
            ("iat", json!(NOW + 30)),
        ] {
            assert!(with(field, Some(value.clone())).is_ok(), "{field}={value}");
        }
    }
}
