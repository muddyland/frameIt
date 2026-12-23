//! Login throttling, a port of the legacy `_login_blocked` /
//! `_record_login_failure` with its numbers: 10 failures inside 5 minutes
//! from one client address lock that address out for 5 minutes. Agent
//! enrollment uses a second instance with the same numbers.
//!
//! Keyed by [`crate::net::client_ip`], so it is only as good as
//! `TRUSTED_PROXY_HOPS`: set too high, clients choose their own key. One
//! process, one table (the legacy app had one per gunicorn worker). In memory
//! on purpose: a restart clears it, and there is no database write on the
//! login path. The table is bounded, so a spray from many addresses can't grow
//! it without limit.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const LOGIN_MAX_ATTEMPTS: u32 = 10;
pub const LOGIN_WINDOW: Duration = Duration::from_secs(300);
pub const LOGIN_LOCKOUT: Duration = Duration::from_secs(300);
const MAX_ENTRIES: usize = 2048;

#[derive(Clone, Copy)]
struct Record {
    count: u32,
    first: Instant,
    locked_until: Option<Instant>,
}

#[derive(Default)]
pub struct LoginThrottle {
    table: Mutex<HashMap<String, Record>>,
}

impl LoginThrottle {
    /// Asks to check one password for `key`. `Ok` means go ahead, and the
    /// attempt is already counted as a failure; call [`Self::clear`] if the
    /// password turns out right. `Err` is a lockout, with the seconds left.
    ///
    /// Check and count are one step under the lock because verifying takes
    /// tens of milliseconds: counting only afterwards let any number of
    /// requests sent together pass the check first. It also means an attempt
    /// abandoned halfway (client gone, internal error) stays counted.
    pub fn begin(&self, key: &str) -> Result<(), u64> {
        self.begin_at(key, Instant::now())
    }

    /// Forgets `key`'s attempts, after it proved it knows the password.
    pub fn clear(&self, key: &str) {
        self.lock().remove(key);
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Record>> {
        // A panic while holding this lock can't leave the map inconsistent
        // (every update is a single insert/remove), so poisoning is ignored.
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin_at(&self, key: &str, now: Instant) -> Result<(), u64> {
        let mut table = self.lock();
        let fresh = Record {
            count: 0,
            first: now,
            locked_until: None,
        };
        // The attempt that reaches the maximum sets the lockout below, so a
        // full count always comes with `locked_until`.
        let mut rec = match table.get(key).copied() {
            Some(Record {
                locked_until: Some(until),
                ..
            }) => {
                if until > now {
                    return Err((until - now).as_secs() + 1);
                }
                fresh
            }
            Some(rec) if now.duration_since(rec.first) <= LOGIN_WINDOW => rec,
            _ => fresh,
        };
        rec.count += 1;
        if rec.count >= LOGIN_MAX_ATTEMPTS {
            rec.locked_until = Some(now + LOGIN_LOCKOUT);
        }
        table.insert(key.to_owned(), rec);
        if table.len() > MAX_ENTRIES {
            table.retain(|_, r| {
                r.locked_until.is_some_and(|u| u > now)
                    || now.duration_since(r.first) <= LOGIN_WINDOW
            });
        }
        // Still full of live entries (a spray within one window): drop the
        // oldest unlocked ones rather than grow. A real lockout is never
        // dropped, so the spray can't be used to free a locked address.
        if table.len() > MAX_ENTRIES {
            let mut unlocked: Vec<(String, Instant)> = table
                .iter()
                .filter(|(_, r)| !r.locked_until.is_some_and(|u| u > now))
                .map(|(k, r)| (k.clone(), r.first))
                .collect();
            unlocked.sort_by_key(|(_, first)| *first);
            let excess = table.len() - MAX_ENTRIES;
            for (k, _) in unlocked.into_iter().take(excess) {
                table.remove(&k);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_after_max_failures_and_expires() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for i in 0..LOGIN_MAX_ATTEMPTS {
            assert_eq!(t.begin_at("a", t0), Ok(()), "attempt {i}");
        }
        assert_eq!(t.begin_at("a", t0), Err(LOGIN_LOCKOUT.as_secs() + 1));
        assert_eq!(t.begin_at("b", t0), Ok(()), "other addresses unaffected");
        // Refused attempts don't extend the lockout, and after it the client
        // gets a full set of attempts again.
        let later = t0 + LOGIN_LOCKOUT;
        for i in 0..LOGIN_MAX_ATTEMPTS {
            assert_eq!(t.begin_at("a", later), Ok(()), "attempt {i}");
        }
        assert!(t.begin_at("a", later).is_err());
    }

    #[test]
    fn a_right_password_on_the_last_attempt_lifts_the_lockout() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS {
            assert_eq!(t.begin_at("a", t0), Ok(()));
        }
        t.clear("a");
        assert_eq!(t.begin_at("a", t0), Ok(()));
    }

    #[test]
    fn window_resets_the_count() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS - 1 {
            assert_eq!(t.begin_at("a", t0), Ok(()));
        }
        let later = t0 + LOGIN_WINDOW + Duration::from_secs(1);
        for i in 0..LOGIN_MAX_ATTEMPTS {
            assert_eq!(t.begin_at("a", later), Ok(()), "attempt {i}");
        }
    }

    #[test]
    fn table_is_bounded_and_keeps_lockouts() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS {
            assert_eq!(t.begin_at("locked", t0), Ok(()));
        }
        for i in 0..MAX_ENTRIES * 2 {
            assert_eq!(t.begin_at(&format!("spray-{i}"), t0), Ok(()));
        }
        assert!(t.lock().len() <= MAX_ENTRIES);
        assert!(t.begin_at("locked", t0).is_err());
    }
}
