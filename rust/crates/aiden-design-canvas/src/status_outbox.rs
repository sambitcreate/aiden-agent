//! Status snapshots that reach their listeners in the order they were taken.
//!
//! Main's servers change their state, take the snapshot and call the listeners in one turn of one
//! thread. Here a job's exit, a poll and a start change the state on threads of their own, so a
//! snapshot taken first could be told last: a listener then kept a run that ended, or lost one that
//! was running, until something else changed.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Snapshots on their way to the listeners.
pub(crate) struct StatusOutbox<T> {
    waiting: Mutex<Waiting<T>>,
}

struct Waiting<T> {
    snapshots: VecDeque<T>,
    telling: bool,
}

impl<T> Default for StatusOutbox<T> {
    fn default() -> Self {
        Self { waiting: Mutex::new(Waiting { snapshots: VecDeque::new(), telling: false }) }
    }
}

/// Lets the next snapshot find somebody to tell it when a listener panicked.
struct Telling<'a, T>(&'a StatusOutbox<T>);

impl<T> Drop for Telling<'_, T> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.lock().telling = false;
        }
    }
}

impl<T> StatusOutbox<T> {
    fn lock(&self) -> MutexGuard<'_, Waiting<T>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a snapshot and tells it after every older one. While another thread, or a listener
    /// further up this one, is telling, that one tells this snapshot too.
    pub(crate) fn send(&self, take: impl FnOnce() -> T, tell: impl Fn(T)) {
        {
            let mut waiting = self.lock();
            // Taken under the lock: the order here is the order the state had.
            let snapshot = take();
            waiting.snapshots.push_back(snapshot);
            if std::mem::replace(&mut waiting.telling, true) {
                return;
            }
        }
        let _telling = Telling(self);
        loop {
            let next = {
                let mut waiting = self.lock();
                let next = waiting.snapshots.pop_front();
                waiting.telling = next.is_some();
                next
            };
            let Some(snapshot) = next else { return };
            tell(snapshot);
        }
    }
}
