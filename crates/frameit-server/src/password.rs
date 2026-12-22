//! Admin password hashes: argon2id for everything new, plus verification of
//! the two werkzeug formats a legacy database can hold, so an upgraded admin
//! signs in with the old password and is rehashed on that first login.
//!
//! Werkzeug's formats (werkzeug.security, 2.3 and 3.x):
//! - `scrypt:<N>:<r>:<p>$<salt>$<hex>`: `hashlib.scrypt(pw, salt=salt, n=N,
//!   r=r, p=p)`, 64-byte output. The default since werkzeug 3.0.
//! - `pbkdf2:<sha256|sha512>:<iterations>$<salt>$<hex>`:
//!   `hashlib.pbkdf2_hmac(name, pw, salt, iterations)`, digest-sized output.
//!
//! In both the salt is the literal ASCII text between the `$`s, not decoded.
//!
//! The parameters come from our own database, but they are still bounded:
//! a corrupted or hostile row must not turn one login into minutes of CPU or
//! gigabytes of RAM.

use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use sha2::{Sha256, Sha512};
use subtle::ConstantTimeEq;

/// Upper bounds for legacy parameters. Werkzeug's defaults are N=2^15, r=8,
/// p=1 (32 MiB) and 1,000,000 pbkdf2 iterations; these allow headroom over
/// that and no more.
const MAX_SCRYPT_LOG_N: u8 = 20;
const MAX_SCRYPT_R: u32 = 32;
const MAX_SCRYPT_P: u32 = 16;
const MAX_SCRYPT_MEM: u64 = 256 * 1024 * 1024;
const MAX_PBKDF2_ITERATIONS: u32 = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Wrong password, or a hash this server can't read.
    Mismatch,
    /// Right password, hash is current.
    Ok,
    /// Right password, but the stored hash is a legacy one: replace it.
    OkRehash,
}

impl Verdict {
    pub fn matched(self) -> bool {
        self != Self::Mismatch
    }
}

/// A new argon2id PHC string with the crate's default parameters (OWASP's
/// baseline: 19 MiB, t=2, p=1) and a random salt.
pub fn hash(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| format!("argon2: {e}"))
}

/// Checks `password` against a stored hash of any supported format. CPU
/// heavy: call from `spawn_blocking`.
pub fn verify(password: &str, stored: &str) -> Verdict {
    let pw = password.as_bytes();
    if stored.starts_with("$argon2") {
        return match Argon2::default().verify_password(pw, stored) {
            Ok(()) => Verdict::Ok,
            Err(_) => Verdict::Mismatch,
        };
    }
    let matched = if let Some(rest) = stored.strip_prefix("scrypt:") {
        verify_scrypt(pw, rest)
    } else if let Some(rest) = stored.strip_prefix("pbkdf2:") {
        verify_pbkdf2(pw, rest)
    } else {
        tracing::warn!("[security] admin password hash has an unknown format");
        false
    };
    if matched {
        Verdict::OkRehash
    } else {
        Verdict::Mismatch
    }
}

/// `<method args>$<salt>$<hex>` → (args, salt, expected bytes).
fn split_legacy(rest: &str) -> Option<(&str, &str, Vec<u8>)> {
    let mut it = rest.splitn(3, '$');
    let (args, salt, hex) = (it.next()?, it.next()?, it.next()?);
    if salt.is_empty() {
        return None;
    }
    Some((args, salt, unhex(hex)?))
}

fn verify_scrypt(pw: &[u8], rest: &str) -> bool {
    let Some((args, salt, expected)) = split_legacy(rest) else {
        return false;
    };
    let mut nums = args.split(':').map(str::parse::<u64>);
    let (Some(Ok(n)), Some(Ok(r)), Some(Ok(p)), None) =
        (nums.next(), nums.next(), nums.next(), nums.next())
    else {
        return false;
    };
    if n < 2 || !n.is_power_of_two() || expected.is_empty() || expected.len() > 128 {
        return false;
    }
    let log_n = n.trailing_zeros() as u8;
    let (Ok(r), Ok(p)) = (u32::try_from(r), u32::try_from(p)) else {
        return false;
    };
    if log_n > MAX_SCRYPT_LOG_N
        || r == 0
        || r > MAX_SCRYPT_R
        || p == 0
        || p > MAX_SCRYPT_P
        || 128 * n * u64::from(r) > MAX_SCRYPT_MEM
    {
        tracing::warn!("[security] legacy scrypt hash parameters out of range; refusing");
        return false;
    }
    let Ok(params) = scrypt::Params::new(log_n, r, p) else {
        return false;
    };
    let mut out = vec![0u8; expected.len()];
    if scrypt::scrypt(pw, salt.as_bytes(), &params, &mut out).is_err() {
        return false;
    }
    bool::from(out.ct_eq(&expected))
}

fn verify_pbkdf2(pw: &[u8], rest: &str) -> bool {
    let Some((args, salt, expected)) = split_legacy(rest) else {
        return false;
    };
    let (name, iterations) = match args.split_once(':') {
        Some((name, it)) => match it.parse::<u32>() {
            Ok(it) => (name, it),
            Err(_) => return false,
        },
        None => return false,
    };
    if iterations == 0 || iterations > MAX_PBKDF2_ITERATIONS || expected.len() > 128 {
        return false;
    }
    let mut out = vec![0u8; expected.len()];
    match name {
        "sha256" => pbkdf2::pbkdf2_hmac::<Sha256>(pw, salt.as_bytes(), iterations, &mut out),
        "sha512" => pbkdf2::pbkdf2_hmac::<Sha512>(pw, salt.as_bytes(), iterations, &mut out),
        _ => return false,
    }
    !expected.is_empty() && bool::from(out.ct_eq(&expected))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_round_trip() {
        let h = hash("hunter2-but-longer").unwrap();
        assert!(h.starts_with("$argon2id$"), "{h}");
        assert_eq!(verify("hunter2-but-longer", &h), Verdict::Ok);
        assert_eq!(verify("hunter2-but-longeR", &h), Verdict::Mismatch);
    }

    #[test]
    fn malformed_and_unknown_hashes_never_match() {
        for h in [
            "",
            "plain",
            "sha1$salt$abcd",
            "scrypt:16384:8:1$salt$zz",
            "scrypt:16384:8:1$$00",
            "scrypt:16384:8$salt$00",
            "scrypt:1000:8:1$salt$00",
            "scrypt:16384:0:1$salt$00",
            "pbkdf2:md5:1000$salt$00",
            "pbkdf2:sha256:0$salt$00",
            "pbkdf2:sha256$salt$00",
            "pbkdf2:sha256:1000$salt$",
            "$argon2id$garbage",
        ] {
            assert_eq!(verify("pw", h), Verdict::Mismatch, "{h:?}");
        }
    }

    #[test]
    fn oversized_legacy_parameters_are_refused_without_running() {
        // N = 2^24 with r = 8 would need 2 GiB.
        let start = std::time::Instant::now();
        assert_eq!(
            verify("pw", "scrypt:16777216:8:1$salt$00"),
            Verdict::Mismatch
        );
        assert_eq!(
            verify("pw", "pbkdf2:sha256:4000000000$salt$00"),
            Verdict::Mismatch
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
