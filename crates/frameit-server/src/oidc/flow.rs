//! Sign-ins that are under way at the provider.
//!
//! Each belongs to the browser that started it: that browser holds a random
//! token in a cookie, and a callback without it is refused. That stops somebody
//! from handing a victim the link that ends their own sign-in (login CSRF).
//!
//! In memory, so an entry can be used once and only once. A restart forgets them,
//! and whoever was signing in starts over. The table is bounded: starting is
//! throttled per client address, and beyond [`MAX_PENDING`] the oldest entry
//! goes. A flood from many addresses can therefore spoil sign-ins through the
//! provider while it lasts, but not the server, and not the password.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq;

use crate::session::{credential_hash, random_b64};

/// Time to sign in at the provider.
pub const FLOW_LIFETIME: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 1024;

/// What has to be known again when the browser comes back.
#[derive(Clone)]
pub struct Flow {
    pub nonce: String,
    /// The PKCE code verifier.
    pub verifier: String,
    pub redirect_uri: String,
    /// The page to open afterwards, already checked.
    pub next: String,
    /// The provider it was started with, in case the settings change meanwhile.
    pub issuer: String,
    pub client_id: String,
}

struct Pending {
    browser_hash: String,
    started: Instant,
    flow: Flow,
}

/// Keyed by the sha256 of `state`.
#[derive(Default)]
pub struct Flows(Mutex<HashMap<String, Pending>>);

impl Flows {
    /// Remembers `flow`; returns its `state` and the token for the cookie.
    pub fn add(&self, flow: Flow) -> (String, String) {
        self.add_at(flow, Instant::now())
    }

    /// The flow with this `state`, if this browser started it. It is gone then.
    /// A wrong browser changes nothing, or a stranger could cancel a sign-in.
    pub fn take(&self, state: &str, browser: &str) -> Option<Flow> {
        self.take_at(state, browser, Instant::now())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Pending>> {
        // Every update is a single insert or remove, so a panic can't leave the
        // map inconsistent.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add_at(&self, flow: Flow, now: Instant) -> (String, String) {
        let (state, browser) = (random_b64(32), random_b64(32));
        let mut table = self.lock();
        table.retain(|_, p| now.duration_since(p.started) < FLOW_LIFETIME);
        if table.len() >= MAX_PENDING {
            let oldest = table.iter().min_by_key(|(_, p)| p.started);
            if let Some(key) = oldest.map(|(k, _)| k.clone()) {
                table.remove(&key);
            }
        }
        table.insert(
            credential_hash(&state),
            Pending {
                browser_hash: credential_hash(&browser),
                started: now,
                flow,
            },
        );
        (state, browser)
    }

    fn take_at(&self, state: &str, browser: &str, now: Instant) -> Option<Flow> {
        let key = credential_hash(state);
        let mut table = self.lock();
        let pending = table.get(&key)?;
        let browser = credential_hash(browser);
        if !bool::from(pending.browser_hash.as_bytes().ct_eq(browser.as_bytes())) {
            return None;
        }
        let pending = table.remove(&key)?;
        (now.duration_since(pending.started) < FLOW_LIFETIME).then_some(pending.flow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(next: &str) -> Flow {
        Flow {
            nonce: "n".into(),
            verifier: "v".into(),
            redirect_uri: "r".into(),
            next: next.into(),
            issuer: "i".into(),
            client_id: "c".into(),
        }
    }

    #[test]
    fn works_once_and_only_in_the_browser_that_started() {
        let flows = Flows::default();
        let (state, browser) = flows.add(flow("/a"));
        let (other_state, other_browser) = flows.add(flow("/b"));
        assert!(flows.take(&state, &other_browser).is_none());
        assert!(flows.take(&state, "").is_none());
        assert!(flows.take("", &browser).is_none());
        // None of that cancelled it.
        assert_eq!(flows.take(&state, &browser).unwrap().next, "/a");
        assert!(flows.take(&state, &browser).is_none(), "used twice");
        assert!(flows.take(&other_state, &other_browser).is_some());
    }

    #[test]
    fn expires() {
        let flows = Flows::default();
        let t0 = Instant::now();
        let (state, browser) = flows.add_at(flow("/"), t0);
        let (late, late_browser) = flows.add_at(flow("/"), t0);
        let end = t0 + FLOW_LIFETIME;
        let just_before = end - Duration::from_secs(1);
        assert!(flows.take_at(&state, &browser, just_before).is_some());
        assert!(flows.take_at(&late, &late_browser, end).is_none());
    }

    #[test]
    fn is_bounded_and_drops_the_oldest() {
        let flows = Flows::default();
        let t0 = Instant::now();
        let (first, first_browser) = flows.add_at(flow("/"), t0);
        for i in 0..MAX_PENDING as u64 {
            flows.add_at(flow("/"), t0 + Duration::from_millis(i + 1));
        }
        assert_eq!(flows.lock().len(), MAX_PENDING);
        assert!(flows.take_at(&first, &first_browser, t0).is_none());
    }
}
