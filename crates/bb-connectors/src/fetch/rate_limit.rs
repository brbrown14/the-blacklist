//! Per-domain rate limiting (`fetch-layer.md`, "Rate limiter"; ADR I-06).
//!
//! One bucket per registrable domain (Wikimedia sites share one), burst 1,
//! one request in flight per bucket. `governor` enforces the configured
//! floor between two requests; on top of it the bucket keeps a `not_before`
//! instant that adds jitter, an adaptive slow-down after 429/503 and
//! `Retry-After` pauses.
//!
//! The state is in memory, in the one process that consumes the `fetch`
//! queue. A second fetch consumer needs a shared limiter first.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use governor::clock::{Clock, DefaultClock};
use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};

use super::breaker::SIGNAL_WINDOW_SECS;

/// Largest adaptive slow-down factor.
const MAX_SLOW_FACTOR: f64 = 16.0;
/// The slow-down decays back to 1 over this long.
const SLOW_DECAY: Duration = Duration::from_hours(24);

struct Bucket {
    base_delay_ms: u64,
    governor: DefaultDirectRateLimiter,
    not_before: Instant,
    in_flight: bool,
    slow_factor: f64,
    slowed_at: Option<Instant>,
    conn_errors: u8,
    block_signals: Vec<Instant>,
}

// UNVERIFIED: governor 0.10 — `Quota::with_period`, `RateLimiter::direct`,
// `check()` returning `Err(NotUntil)` and `NotUntil::wait_time_from`.
fn new_governor(delay_ms: u64) -> DefaultDirectRateLimiter {
    let period = Duration::from_millis(delay_ms.max(1));
    let quota =
        Quota::with_period(period).unwrap_or_else(|| Quota::per_second(std::num::NonZeroU32::MIN));
    RateLimiter::direct(quota)
}

// UNVERIFIED: see `new_governor`.
fn governor_wait(limiter: &DefaultDirectRateLimiter) -> Option<Duration> {
    match limiter.check() {
        Ok(()) => None,
        Err(not_until) => Some(not_until.wait_time_from(DefaultClock::default().now())),
    }
}

impl Bucket {
    fn new(delay_ms: u64, now: Instant) -> Self {
        Self {
            base_delay_ms: delay_ms,
            governor: new_governor(delay_ms),
            not_before: now,
            in_flight: false,
            slow_factor: 1.0,
            slowed_at: None,
            conn_errors: 0,
            block_signals: Vec::new(),
        }
    }
}

/// The slow-down factor in force `elapsed` after it was set to `factor`:
/// it decays linearly back to 1 over 24 hours.
#[must_use]
pub fn decayed_factor(factor: f64, elapsed: Duration) -> f64 {
    let left = 1.0 - (elapsed.as_secs_f64() / SLOW_DECAY.as_secs_f64()).min(1.0);
    1.0 + (factor.max(1.0) - 1.0) * left
}

/// Gap to the next request: `base × factor × (1 + jitter)`, where `jitter`
/// is a fraction in `0..=jitter_max` given by `roll` (0–1).
#[must_use]
pub fn next_gap(base_delay_ms: u64, factor: f64, jitter_max: f64, roll: f64) -> Duration {
    let jitter = jitter_max.max(0.0) * roll.clamp(0.0, 1.0);
    #[allow(clippy::cast_precision_loss)]
    let ms = base_delay_ms as f64 * factor.max(1.0) * (1.0 + jitter);
    Duration::from_secs_f64(ms / 1000.0)
}

/// The keyed limiter.
#[derive(Default)]
pub struct Limiter {
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl std::fmt::Debug for Limiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Limiter")
    }
}

/// Permission to make one request to a bucket's domain. Dropping it frees
/// the bucket's single in-flight slot.
#[derive(Debug)]
pub struct Slot {
    limiter: Arc<Limiter>,
    key: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut buckets = self
            .limiter
            .buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = buckets.get_mut(&self.key) {
            b.in_flight = false;
        }
    }
}

impl Limiter {
    /// A limiter with no buckets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Tries to take the bucket's slot. `delay_ms` is the floor in force
    /// (domain delay or crawl-delay, whichever is larger); `jitter_max` the
    /// largest jitter fraction (0.3, or 1.0 for strict domains). On refusal
    /// returns how long to wait before trying again.
    pub fn try_acquire(
        self: &Arc<Self>,
        key: &str,
        delay_ms: u64,
        jitter_max: f64,
    ) -> Result<Slot, Duration> {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let bucket = buckets
            .entry(key.to_owned())
            .or_insert_with(|| Bucket::new(delay_ms, now));
        if bucket.base_delay_ms != delay_ms {
            // The floor changed (seed data or crawl-delay). `not_before` is
            // kept, so the fresh governor cannot grant an early request.
            bucket.base_delay_ms = delay_ms;
            bucket.governor = new_governor(delay_ms);
        }
        let floor = Duration::from_millis(delay_ms);
        if bucket.in_flight {
            return Err(floor);
        }
        if now < bucket.not_before {
            return Err(bucket.not_before - now);
        }
        if let Some(wait) = governor_wait(&bucket.governor) {
            return Err(wait.max(Duration::from_millis(50)));
        }
        let factor = match bucket.slowed_at {
            Some(at) => decayed_factor(bucket.slow_factor, now.duration_since(at)),
            None => 1.0,
        };
        bucket.in_flight = true;
        bucket.not_before = now + next_gap(delay_ms, factor, jitter_max, fastrand::f64());
        Ok(Slot {
            limiter: Arc::clone(self),
            key: key.to_owned(),
        })
    }

    /// Doubles the bucket's delay (after a 429 or 503); decays over 24 h.
    pub fn slow_down(&self, key: &str) {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = buckets.get_mut(key) {
            let current = match b.slowed_at {
                Some(at) => decayed_factor(b.slow_factor, now.duration_since(at)),
                None => 1.0,
            };
            b.slow_factor = (current * 2.0).min(MAX_SLOW_FACTOR);
            b.slowed_at = Some(now);
        }
    }

    /// Holds the bucket closed for `pause` (a `Retry-After`, an API quota
    /// header that reached its floor).
    pub fn hold(&self, key: &str, pause: Duration) {
        let until = Instant::now() + pause;
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = buckets.get_mut(key) {
            if until > b.not_before {
                b.not_before = until;
            }
        }
    }

    /// Counts a connection failure; returns how many happened in a row.
    pub fn note_conn_error(&self, key: &str) -> u8 {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        match buckets.get_mut(key) {
            Some(b) => {
                b.conn_errors = b.conn_errors.saturating_add(1);
                b.conn_errors
            }
            None => 1,
        }
    }

    /// Resets the connection-failure streak.
    pub fn note_success(&self, key: &str) {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = buckets.get_mut(key) {
            b.conn_errors = 0;
        }
    }

    /// Records a block signal; returns how many fell inside the ten-minute
    /// window, this one included.
    pub fn note_block_signal(&self, key: &str) -> usize {
        let now = Instant::now();
        let window = Duration::from_secs(SIGNAL_WINDOW_SECS);
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        match buckets.get_mut(key) {
            Some(b) => {
                b.block_signals.retain(|t| now.duration_since(*t) <= window);
                b.block_signals.push(now);
                b.conn_errors = 0;
                b.block_signals.len()
            }
            None => 1,
        }
    }

    /// Forgets the block signals of a bucket (the breaker opened).
    pub fn clear_block_signals(&self, key: &str) {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = buckets.get_mut(key) {
            b.block_signals.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factor_decays_to_one() {
        assert!((decayed_factor(4.0, Duration::ZERO) - 4.0).abs() < 1e-9);
        assert!((decayed_factor(4.0, Duration::from_hours(12)) - 2.5).abs() < 1e-9);
        assert!((decayed_factor(4.0, Duration::from_hours(48)) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn gap_is_never_below_the_floor() {
        for roll in [0.0, 0.25, 0.5, 1.0] {
            let gap = next_gap(5000, 1.0, 0.3, roll);
            assert!(gap >= Duration::from_millis(5000));
            assert!(gap <= Duration::from_millis(6500));
        }
        assert_eq!(next_gap(5000, 2.0, 0.0, 0.7), Duration::from_millis(10_000));
    }

    #[test]
    fn one_request_at_a_time_and_never_closer_than_the_delay() {
        let limiter = Arc::new(Limiter::new());
        let slot = limiter
            .try_acquire("example.com", 60_000, 0.3)
            .expect("first request passes");
        // In flight: refused.
        assert!(limiter.try_acquire("example.com", 60_000, 0.3).is_err());
        drop(slot);
        // Finished, but the delay has not passed.
        let wait = limiter
            .try_acquire("example.com", 60_000, 0.3)
            .expect_err("second request must wait");
        assert!(wait > Duration::from_secs(50));
        // Another domain is unaffected.
        assert!(limiter.try_acquire("example.org", 60_000, 0.3).is_ok());
    }

    #[test]
    fn hold_and_signals() {
        let limiter = Arc::new(Limiter::new());
        drop(limiter.try_acquire("a.example", 1000, 0.0));
        limiter.hold("a.example", Duration::from_secs(120));
        let wait = limiter
            .try_acquire("a.example", 1000, 0.0)
            .expect_err("held");
        assert!(wait > Duration::from_secs(100));
        assert_eq!(limiter.note_block_signal("a.example"), 1);
        assert_eq!(limiter.note_block_signal("a.example"), 2);
        limiter.clear_block_signals("a.example");
        assert_eq!(limiter.note_block_signal("a.example"), 1);
        assert_eq!(limiter.note_conn_error("a.example"), 1);
        assert_eq!(limiter.note_conn_error("a.example"), 2);
        limiter.note_success("a.example");
        assert_eq!(limiter.note_conn_error("a.example"), 1);
    }
}
