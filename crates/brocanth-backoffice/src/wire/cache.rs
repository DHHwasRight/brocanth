//! The members of staff each end keeps for a short time (S6).
//!
//! The key is the SHA-256 of the session value, so a heap dump holds no
//! credential. At most [`STAFF_CACHE`] entries; the oldest goes first. A
//! time to live of zero keeps nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::STAFF_CACHE;

type Key = [u8; 32];

pub(crate) struct Cards<T> {
    ttl: Duration,
    max: usize,
    held: Mutex<Held<T>>,
}

struct Held<T> {
    entries: HashMap<Key, (Instant, T)>,
    order: VecDeque<Key>,
}

fn key(session: &str) -> Key {
    Sha256::digest(session.as_bytes()).into()
}

impl<T: Clone> Cards<T> {
    pub(crate) fn new(ttl: Duration) -> Cards<T> {
        Cards::bounded(ttl, STAFF_CACHE)
    }

    pub(crate) fn bounded(ttl: Duration, max: usize) -> Cards<T> {
        Cards {
            ttl,
            max,
            held: Mutex::new(Held {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Held<T>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The entry for `session`, while it is younger than the time to live.
    pub(crate) fn get(&self, session: &str) -> Option<T> {
        if self.ttl.is_zero() {
            return None;
        }
        let key = key(session);
        let mut held = self.lock();
        match held.entries.get(&key) {
            Some((at, value)) if at.elapsed() < self.ttl => Some(value.clone()),
            Some(_) => {
                held.entries.remove(&key);
                None
            }
            None => None,
        }
    }

    pub(crate) fn put(&self, session: &str, value: T) {
        if self.ttl.is_zero() {
            return;
        }
        let key = key(session);
        let mut held = self.lock();
        if held.entries.insert(key, (Instant::now(), value)).is_none() {
            held.order.push_back(key);
        }
        while held.entries.len() > self.max {
            match held.order.pop_front() {
                Some(oldest) => {
                    held.entries.remove(&oldest);
                }
                None => break,
            }
        }
        // Keys forgotten or expired leave stale places in the order.
        if held.order.len() > self.max * 2 {
            let Held { entries, order } = &mut *held;
            order.retain(|key| entries.contains_key(key));
        }
    }

    pub(crate) fn forget(&self, session: &str) {
        self.lock().entries.remove(&key(session));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_lives_for_its_time_and_the_oldest_goes_first() {
        let cards = Cards::bounded(Duration::from_secs(60), 2);
        cards.put("a", 1);
        cards.put("b", 2);
        cards.put("c", 3);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards.get("a"), None, "the oldest went");
        assert_eq!(cards.get("c"), Some(3));
        cards.forget("c");
        assert_eq!(cards.get("c"), None);
    }

    #[test]
    fn a_time_of_zero_keeps_nothing() {
        let cards = Cards::new(Duration::ZERO);
        cards.put("a", 1);
        assert_eq!(cards.get("a"), None);
    }

    #[test]
    fn an_old_entry_is_not_answered() {
        let cards = Cards::new(Duration::from_millis(20));
        cards.put("a", 1);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(cards.get("a"), None);
    }
}
