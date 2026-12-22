//! Login throttling, a port of the legacy `_login_blocked` /
//! `_record_login_failure` with its numbers: 10 failures inside 5 minutes
//! from one client address lock that address out for 5 minutes.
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
    /// Seconds left on a lockout for `key`, or `None` if it may try.
    pub fn blocked(&self, key: &str) -> Option<u64> {
        self.blocked_at(key, Instant::now())
    }

    pub fn record_failure(&self, key: &str) {
        self.record_failure_at(key, Instant::now());
    }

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

    fn blocked_at(&self, key: &str, now: Instant) -> Option<u64> {
        let mut table = self.lock();
        let rec = *table.get(key)?;
        if let Some(until) = rec.locked_until
            && until > now
        {
            return Some((until - now).as_secs() + 1);
        }
        if now.duration_since(rec.first) > LOGIN_WINDOW {
            table.remove(key);
            return None;
        }
        if rec.count >= LOGIN_MAX_ATTEMPTS {
            table.insert(
                key.to_owned(),
                Record {
                    locked_until: Some(now + LOGIN_LOCKOUT),
                    ..rec
                },
            );
            return Some(LOGIN_LOCKOUT.as_secs());
        }
        None
    }

    fn record_failure_at(&self, key: &str, now: Instant) {
        let mut table = self.lock();
        let mut rec = table.get(key).copied().unwrap_or(Record {
            count: 0,
            first: now,
            locked_until: None,
        });
        if now.duration_since(rec.first) > LOGIN_WINDOW {
            rec = Record {
                count: 0,
                first: now,
                locked_until: None,
            };
        }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_after_max_failures_and_expires() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS - 1 {
            t.record_failure_at("a", t0);
            assert_eq!(t.blocked_at("a", t0), None);
        }
        t.record_failure_at("a", t0);
        assert!(t.blocked_at("a", t0).is_some());
        assert_eq!(t.blocked_at("b", t0), None, "other addresses unaffected");
        let later = t0 + LOGIN_LOCKOUT + Duration::from_secs(1);
        assert_eq!(t.blocked_at("a", later), None);
    }

    #[test]
    fn window_resets_the_count() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS - 1 {
            t.record_failure_at("a", t0);
        }
        let later = t0 + LOGIN_WINDOW + Duration::from_secs(1);
        t.record_failure_at("a", later);
        assert_eq!(t.blocked_at("a", later), None);
    }

    #[test]
    fn table_is_bounded_and_keeps_lockouts() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..LOGIN_MAX_ATTEMPTS {
            t.record_failure_at("locked", t0);
        }
        for i in 0..MAX_ENTRIES * 2 {
            t.record_failure_at(&format!("spray-{i}"), t0);
        }
        assert!(t.lock().len() <= MAX_ENTRIES);
        assert!(t.blocked_at("locked", t0).is_some());
    }
}
