//! The production clock and timers: one short-lived thread per armed timer, cancellable through
//! a channel so a cleared timer never runs (the fake clocks in the parity tests drive the
//! controller without threads).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::controller::KeepAwakeClock;

/// Epoch milliseconds (from the app's `Clock`).
pub type NowSource = Arc<dyn Fn() -> i64 + Send + Sync>;

struct TimerEntry {
    cancelled: Arc<AtomicBool>,
    /// Dropped on clear so the waiting thread wakes up at once.
    _wake: Sender<()>,
}

pub struct TimerClockInner {
    next: AtomicU64,
    timers: Mutex<HashMap<u64, TimerEntry>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host clock: `now` from the app, timers on their own threads.
pub struct TimerClock {
    inner: Arc<TimerClockInner>,
    now: NowSource,
}

impl TimerClock {
    /// A clock reading `now` for epoch milliseconds.
    pub fn new(now: NowSource) -> Self {
        Self { inner: Arc::new(TimerClockInner { next: AtomicU64::new(1), timers: Mutex::new(HashMap::new()) }), now }
    }
}

impl KeepAwakeClock for TimerClock {
    fn now_ms(&self) -> i64 {
        (self.now)()
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, ms: i64) -> u64 {
        let id = self.inner.next.fetch_add(1, Ordering::SeqCst);
        let (wake, wait) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        lock(&self.inner.timers).insert(id, TimerEntry { cancelled: Arc::clone(&cancelled), _wake: wake });
        let inner = Arc::clone(&self.inner);
        let delay = Duration::from_millis(u64::try_from(ms.max(0)).unwrap_or(0));
        let thread = std::thread::Builder::new().name("aiden-keep-awake-timer".to_owned()).spawn(move || {
            let woke = wait.recv_timeout(delay);
            // A clear sends (or drops the sender): the timer was cancelled and must not run.
            if matches!(woke, Ok(()) | Err(RecvTimeoutError::Disconnected)) {
                lock(&inner.timers).remove(&id);
                return;
            }
            lock(&inner.timers).remove(&id);
            if !cancelled.load(Ordering::SeqCst) {
                callback();
            }
        });
        if thread.is_err() {
            lock(&self.inner.timers).remove(&id);
        }
        id
    }

    fn clear_timeout(&self, id: u64) {
        if let Some(entry) = lock(&self.inner.timers).remove(&id) {
            entry.cancelled.store(true, Ordering::SeqCst);
        }
    }
}
