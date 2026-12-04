use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Token bucket speed limiter. Shared by all connections that should be
/// limited together. A rate of 0 means unlimited. The rate can change live.
#[derive(Debug)]
pub struct RateLimiter {
    inner: Mutex<Bucket>,
}

#[derive(Debug)]
struct Bucket {
    rate: u64,
    tokens: f64,
    last: Instant,
}

/// How much can be sent in one burst, as a share of one second.
const BURST_SECS: f64 = 0.25;

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        RateLimiter {
            inner: Mutex::new(Bucket { rate: bytes_per_sec, tokens: 0.0, last: Instant::now() }),
        }
    }

    pub fn rate(&self) -> u64 {
        self.inner.lock().unwrap().rate
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        let mut b = self.inner.lock().unwrap();
        if b.rate != bytes_per_sec {
            b.rate = bytes_per_sec;
            b.tokens = 0.0;
            b.last = Instant::now();
        }
    }

    /// How long the caller must wait before using `n` bytes. Takes the bytes
    /// right away (the bucket may go into debt), so callers wait in turn.
    pub fn reserve(&self, n: usize) -> Duration {
        let mut b = self.inner.lock().unwrap();
        if b.rate == 0 {
            return Duration::ZERO;
        }
        let now = Instant::now();
        let rate = b.rate as f64;
        let elapsed = now.duration_since(b.last).as_secs_f64();
        b.last = now;
        b.tokens = (b.tokens + elapsed * rate).min(rate * BURST_SECS);
        b.tokens -= n as f64;
        if b.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-b.tokens / rate)
        }
    }

    /// Waits until `n` bytes may be used.
    pub async fn acquire(&self, n: usize) {
        let wait = self.reserve(n);
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_never_waits() {
        let l = RateLimiter::new(0);
        assert_eq!(l.reserve(10_000_000), Duration::ZERO);
    }

    #[test]
    fn limited_waits_for_debt() {
        let l = RateLimiter::new(1000);
        // Bucket starts empty: 500 bytes cost about half a second.
        let w = l.reserve(500);
        assert!(w >= Duration::from_millis(450) && w <= Duration::from_millis(550), "{w:?}");
        // The next caller queues behind the first.
        let w2 = l.reserve(500);
        assert!(w2 >= Duration::from_millis(950), "{w2:?}");
    }

    #[test]
    fn rate_change_resets() {
        let l = RateLimiter::new(1000);
        l.reserve(5000);
        l.set_rate(0);
        assert_eq!(l.reserve(5000), Duration::ZERO);
    }
}
