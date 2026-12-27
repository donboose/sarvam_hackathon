//! Token buckets in a fixed-size table. When it is full, the least recently used entry goes.

use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use lru::LruCache;

pub struct Limiter<K> {
    buckets: Mutex<LruCache<K, Bucket>>,
    burst: f64,
    per_second: f64,
}

struct Bucket {
    tokens: f64,
    filled: Instant,
}

impl<K: Hash + Eq> Limiter<K> {
    pub fn new(entries: usize, burst: u32, per_second: f64) -> Self {
        Self {
            buckets: Mutex::new(LruCache::new(
                NonZeroUsize::new(entries).unwrap_or(NonZeroUsize::MIN),
            )),
            burst: burst.into(),
            per_second,
        }
    }

    /// Takes one token, or says how many seconds until there is one.
    pub fn take(&self, key: K, now: Instant) -> Result<(), u64> {
        self.with(key, now, 1.0, 1.0)
    }

    /// Checks for a token without taking it. For costs known only afterwards; see `charge`.
    pub fn check(&self, key: K, now: Instant) -> Result<(), u64> {
        self.with(key, now, 1.0, 0.0)
    }

    /// Takes any number of tokens, going into debt if needed.
    pub fn charge(&self, key: K, tokens: u64, now: Instant) {
        let _ = self.with(key, now, f64::NEG_INFINITY, tokens as f64);
    }

    fn with(&self, key: K, now: Instant, needed: f64, taken: f64) -> Result<(), u64> {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let bucket = buckets.get_or_insert_mut(key, || Bucket {
            tokens: self.burst,
            filled: now,
        });
        let passed = now.saturating_duration_since(bucket.filled).as_secs_f64();
        bucket.tokens = (bucket.tokens + passed * self.per_second).min(self.burst);
        bucket.filled = now;
        if bucket.tokens < needed {
            return Err(((needed - bucket.tokens) / self.per_second).ceil() as u64);
        }
        bucket.tokens -= taken;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn charges_afterwards() {
        let limiter = Limiter::new(2, 100, 10.0);
        let start = Instant::now();
        assert_eq!(limiter.check(1, start), Ok(()));
        limiter.charge(1, 150, start);
        assert_eq!(limiter.check(1, start), Err(6));
        assert_eq!(limiter.check(2, start), Ok(()));
        assert_eq!(limiter.check(1, start + Duration::from_secs(6)), Ok(()));
    }

    #[test]
    fn limits_refills_and_stays_bounded() {
        let limiter = Limiter::new(2, 3, 0.5);
        let start = Instant::now();
        for _ in 0..3 {
            assert_eq!(limiter.take(1, start), Ok(()));
        }
        assert_eq!(limiter.take(1, start), Err(2));
        assert_eq!(limiter.take(2, start), Ok(()), "keys are separate");
        assert_eq!(limiter.take(1, start + Duration::from_secs(1)), Err(1));
        assert_eq!(limiter.take(1, start + Duration::from_secs(2)), Ok(()));
        let later = start + Duration::from_secs(1000);
        for _ in 0..3 {
            assert_eq!(limiter.take(1, later), Ok(()));
        }
        assert!(limiter.take(1, later).is_err(), "never more than the burst");
        for key in 3..50 {
            limiter.take(key, later).unwrap();
        }
        assert_eq!(limiter.buckets.lock().unwrap().len(), 2);
    }
}
