use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Token bucket speed limiter. Shared by all connections that should be
/// limited together. A rate of 0 means unlimited. The rate can change live.
///
/// Connections wait until the bucket is out of debt, then read one chunk and
/// pay for it. So the debt is at most one chunk per connection, a low limit
/// never puts one connection to sleep for minutes, and a new rate takes
/// effect within one short wait.
#[derive(Debug)]
pub struct RateLimiter {
    inner: Mutex<Bucket>,
    /// Copy of the rate, read without the lock on every chunk.
    fast_rate: AtomicU64,
}

#[derive(Debug)]
struct Bucket {
    rate: u64,
    tokens: f64,
    last: Instant,
}

/// How much can be sent in one burst, as a share of one second.
const BURST_SECS: f64 = 0.25;
/// Longest single wait, so rate changes and cancels are seen quickly.
pub(crate) const SLICE: Duration = Duration::from_millis(100);

impl Bucket {
    fn refill(&mut self) {
        let now = Instant::now();
        let rate = self.rate as f64;
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * rate).min(rate * BURST_SECS);
    }
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        RateLimiter {
            inner: Mutex::new(Bucket { rate: bytes_per_sec, tokens: 0.0, last: Instant::now() }),
            fast_rate: AtomicU64::new(bytes_per_sec),
        }
    }

    pub fn rate(&self) -> u64 {
        self.inner.lock().unwrap().rate
    }

    /// A limit is set (no lock taken).
    pub fn is_limited(&self) -> bool {
        self.fast_rate.load(Ordering::Relaxed) != 0
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.fast_rate.store(bytes_per_sec, Ordering::Relaxed);
        let mut b = self.inner.lock().unwrap();
        if b.rate != bytes_per_sec {
            b.rate = bytes_per_sec;
            // Old debt belongs to the old rate.
            b.tokens = b.tokens.max(0.0);
            b.last = Instant::now();
        }
    }

    /// How long until the bucket is out of debt (zero when it already is).
    pub fn wait_time(&self) -> Duration {
        if !self.is_limited() {
            return Duration::ZERO;
        }
        let mut b = self.inner.lock().unwrap();
        if b.rate == 0 {
            return Duration::ZERO;
        }
        b.refill();
        if b.tokens >= 0.0 { Duration::ZERO } else { Duration::from_secs_f64(-b.tokens / b.rate as f64) }
    }

    /// Pays for `n` bytes already used.
    pub fn charge(&self, n: usize) {
        if !self.is_limited() {
            return;
        }
        let mut b = self.inner.lock().unwrap();
        if b.rate == 0 {
            return;
        }
        b.refill();
        b.tokens -= n as f64;
    }

    /// Takes `n` bytes and returns how long to wait for them (old style:
    /// the caller sleeps the whole debt).
    pub fn reserve(&self, n: usize) -> Duration {
        self.charge(n);
        self.wait_time()
    }

    /// Waits until the bucket is out of debt, in short slices.
    pub async fn ready(&self) {
        loop {
            let w = self.wait_time();
            if w.is_zero() {
                return;
            }
            tokio::time::sleep(w.min(SLICE)).await;
        }
    }

    /// Waits until `n` bytes may be used.
    pub async fn acquire(&self, n: usize) {
        self.ready().await;
        self.charge(n);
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
        let w2 = l.reserve(500);
        assert!(w2 >= Duration::from_millis(950), "{w2:?}");
    }

    #[test]
    fn rate_change_forgets_debt() {
        let l = RateLimiter::new(1000);
        l.charge(60_000);
        assert!(l.wait_time() > Duration::from_secs(50));
        l.set_rate(1_000_000);
        assert_eq!(l.wait_time(), Duration::ZERO);
        l.set_rate(0);
        assert_eq!(l.reserve(5000), Duration::ZERO);
    }
}
