//! Time seam. Production code reads time only through [`Clock`]; the real clock lives here.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

/// Wall-clock and monotonic time.
pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch, like JavaScript's `Date.now()`.
    fn now_ms(&self) -> i64;
    /// Time since an arbitrary fixed point; never goes backwards.
    fn monotonic(&self) -> Duration;
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now_ms(&self) -> i64 {
        (**self).now_ms()
    }
    fn monotonic(&self) -> Duration {
        (**self).monotonic()
    }
}

/// The process's real clock. The only allowlisted caller of `SystemTime::now` and
/// `Instant::now` outside the apps.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: std::time::Instant,
}

impl SystemClock {
    /// A clock whose monotonic origin is now.
    #[allow(clippy::disallowed_methods, reason = "aiden-core owns the one real clock (arch-check allowlist)")]
    pub fn new() -> Self {
        Self { origin: std::time::Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    #[allow(clippy::disallowed_methods, reason = "aiden-core owns the one real clock (arch-check allowlist)")]
    fn now_ms(&self) -> i64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
        }
    }

    #[allow(clippy::disallowed_methods, reason = "aiden-core owns the one real clock (arch-check allowlist)")]
    fn monotonic(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A clock tests drive by hand. Clones share the same time.
#[derive(Debug, Clone, Default)]
pub struct FakeClock {
    inner: Arc<FakeClockInner>,
}

#[derive(Debug, Default)]
struct FakeClockInner {
    wall_ms: AtomicI64,
    monotonic_ns: AtomicU64,
}

impl FakeClock {
    /// A fake clock at `now_ms` wall time and zero monotonic time.
    pub fn new(now_ms: i64) -> Self {
        let clock = Self::default();
        clock.inner.wall_ms.store(now_ms, Ordering::SeqCst);
        clock
    }

    /// Move both wall and monotonic time forward by `ms` milliseconds.
    pub fn advance(&self, ms: u64) {
        self.inner.wall_ms.fetch_add(i64::try_from(ms).unwrap_or(i64::MAX), Ordering::SeqCst);
        self.inner.monotonic_ns.fetch_add(ms.saturating_mul(1_000_000), Ordering::SeqCst);
    }

    /// Set the wall clock (monotonic time is unchanged, as when the system clock is adjusted).
    pub fn set_now_ms(&self, now_ms: i64) {
        self.inner.wall_ms.store(now_ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.inner.wall_ms.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> Duration {
        Duration::from_nanos(self.inner.monotonic_ns.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_advances_wall_and_monotonic_time_together() {
        let clock = FakeClock::new(1_000);
        let shared = clock.clone();
        clock.advance(250);
        assert_eq!(shared.now_ms(), 1_250);
        assert_eq!(shared.monotonic(), Duration::from_millis(250));
        clock.set_now_ms(10);
        assert_eq!(shared.now_ms(), 10);
        assert_eq!(shared.monotonic(), Duration::from_millis(250));
    }

    #[test]
    fn system_clock_is_after_2020_and_monotonic() {
        let clock = SystemClock::new();
        assert!(clock.now_ms() > 1_577_836_800_000);
        let first = clock.monotonic();
        assert!(clock.monotonic() >= first);
    }
}
