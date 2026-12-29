//! rust-only: the test clock's timers.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_github::follow_through::check_backs::{CheckBackTimers, TimerCallback};

struct FakeTimer {
    id: u64,
    at: i64,
    live: bool,
    cb: Option<TimerCallback>,
}

pub(super) struct FakeTimers {
    now: Arc<AtomicI64>,
    next_id: AtomicUsize,
    entries: Mutex<Vec<FakeTimer>>,
}

impl FakeTimers {
    pub(super) fn new(now: Arc<AtomicI64>) -> Self {
        Self { now, next_id: AtomicUsize::new(1), entries: Mutex::new(Vec::new()) }
    }

    pub(super) fn live_count(&self) -> usize {
        self.entries.lock().unwrap().iter().filter(|e| e.live).count()
    }

    pub(super) fn fire_due(&self, now: i64) -> bool {
        let mut due = Vec::new();
        {
            let mut g = self.entries.lock().unwrap();
            for e in g.iter_mut() {
                if e.live && e.at <= now {
                    e.live = false;
                    if let Some(cb) = e.cb.take() {
                        due.push(cb);
                    }
                }
            }
        }
        let fired = !due.is_empty();
        for cb in due {
            cb();
        }
        fired
    }
}

impl CheckBackTimers for FakeTimers {
    fn set(&self, callback: TimerCallback, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        let at = self.now.load(Ordering::SeqCst) + ms as i64;
        self.entries.lock().unwrap().push(FakeTimer { id, at, live: true, cb: Some(callback) });
        id
    }

    fn clear(&self, handle: u64) {
        for e in self.entries.lock().unwrap().iter_mut() {
            if e.id == handle {
                e.live = false;
                e.cb = None;
            }
        }
    }
}
