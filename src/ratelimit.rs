//! A per-key token bucket on an injected clock (milliseconds). SDK-free.

use std::collections::HashMap;

/// Most keys tracked at once. At the limit idle buckets are purged; if none is idle the new key
/// is refused (fail closed).
pub const MAX_KEYS: usize = 4096;
/// A bucket idle this long is full again and may be dropped.
const IDLE_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug)]
struct Bucket {
    /// Tokens in thousandths.
    milli_tokens: u64,
    last_ms: u64,
}

/// Allows `per_second` events per second per key with a burst of one second.
#[derive(Debug, Default)]
pub struct RateLimiter {
    buckets: HashMap<u128, Bucket>,
}

impl RateLimiter {
    /// An empty limiter.
    #[must_use]
    pub fn new() -> Self {
        RateLimiter::default()
    }

    /// Takes one token for `key` at time `now_ms`. `per_second == 0` allows everything.
    pub fn allow(&mut self, key: u128, per_second: u32, now_ms: u64) -> bool {
        if per_second == 0 {
            return true;
        }
        let capacity = u64::from(per_second) * 1000;
        if !self.buckets.contains_key(&key) && self.buckets.len() >= MAX_KEYS {
            self.buckets
                .retain(|_, b| now_ms.saturating_sub(b.last_ms) < IDLE_MS);
            if self.buckets.len() >= MAX_KEYS {
                return false;
            }
        }
        let b = self.buckets.entry(key).or_insert(Bucket {
            milli_tokens: capacity,
            last_ms: now_ms,
        });
        let elapsed = now_ms.saturating_sub(b.last_ms);
        // per_second tokens per 1000 ms is per_second milli-tokens per ms.
        let refill = elapsed.saturating_mul(u64::from(per_second));
        b.milli_tokens = b.milli_tokens.saturating_add(refill).min(capacity);
        b.last_ms = now_ms.max(b.last_ms);
        if b.milli_tokens >= 1000 {
            b.milli_tokens -= 1000;
            true
        } else {
            false
        }
    }

    /// Forgets a key (the player left).
    pub fn forget(&mut self, key: u128) {
        self.buckets.remove(&key);
    }

    /// How many keys are tracked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buckets.len()
    }

    /// Whether nothing is tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_means_unlimited() {
        let mut r = RateLimiter::new();
        for _ in 0..10_000 {
            assert!(r.allow(1, 0, 0));
        }
        assert!(r.is_empty());
    }

    #[test]
    fn burst_then_refuse() {
        let mut r = RateLimiter::new();
        for i in 0..5 {
            assert!(r.allow(1, 5, 0), "{i}");
        }
        assert!(!r.allow(1, 5, 0));
    }

    #[test]
    fn refills_over_time() {
        let mut r = RateLimiter::new();
        for _ in 0..5 {
            assert!(r.allow(1, 5, 0));
        }
        assert!(!r.allow(1, 5, 100));
        // 200 ms is one token at 5 per second.
        assert!(r.allow(1, 5, 200));
        assert!(!r.allow(1, 5, 200));
        // A long pause refills to the capacity, not beyond.
        for i in 0..5 {
            assert!(r.allow(1, 5, 60_000), "{i}");
        }
        assert!(!r.allow(1, 5, 60_000));
    }

    #[test]
    fn keys_are_independent() {
        let mut r = RateLimiter::new();
        assert!(r.allow(1, 1, 0));
        assert!(!r.allow(1, 1, 0));
        assert!(r.allow(2, 1, 0));
    }

    #[test]
    fn a_clock_that_goes_backwards_does_not_panic_or_refill() {
        let mut r = RateLimiter::new();
        assert!(r.allow(1, 1, 1000));
        assert!(!r.allow(1, 1, 500));
        assert!(!r.allow(1, 1, 0));
    }

    #[test]
    fn forget_resets() {
        let mut r = RateLimiter::new();
        assert!(r.allow(1, 1, 0));
        assert!(!r.allow(1, 1, 0));
        r.forget(1);
        assert!(r.allow(1, 1, 0));
    }

    #[test]
    fn the_key_table_is_bounded() {
        let mut r = RateLimiter::new();
        for k in 0..MAX_KEYS as u128 {
            assert!(r.allow(k, 5, 0));
        }
        // Full of fresh buckets: a new key is refused, known keys still work.
        assert!(!r.allow(u128::MAX, 5, 1));
        assert!(r.allow(0, 5, 1));
        // After the idle time the table is purged and the new key is accepted.
        assert!(r.allow(u128::MAX, 5, 20_000));
        assert!(r.len() < MAX_KEYS);
    }

    #[test]
    fn huge_rates_and_times_do_not_overflow() {
        let mut r = RateLimiter::new();
        assert!(r.allow(1, u32::MAX, u64::MAX / 2));
        assert!(r.allow(1, u32::MAX, u64::MAX));
    }
}
