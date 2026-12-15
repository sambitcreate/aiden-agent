//! Bookkeeping shared by the dispatcher, the watches and the folder watches: the work `idle()`
//! waits for, and cancellable timers by key.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

/// A timer handle returned by `set_timer`. Cancelling one that fired does nothing.
pub struct TimerHandle {
    cancel: Box<dyn Fn() + Send + Sync>,
}

impl TimerHandle {
    pub fn new(cancel: impl Fn() + Send + Sync + 'static) -> Self {
        Self { cancel: Box::new(cancel) }
    }

    pub fn cancel(&self) {
        (self.cancel)();
    }
}

/// `setTimer`.
pub type SetTimer = Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>, u64) -> TimerHandle + Send + Sync>;

/// Work that has started and not settled yet.
#[derive(Default)]
pub(crate) struct Pending {
    count: AtomicUsize,
    settled: Notify,
}

/// Counts one piece of work until it is dropped, also when the work panics or is abandoned.
pub(crate) struct PendingWork(Arc<Pending>);

impl Pending {
    pub(crate) fn start(self: &Arc<Self>) -> PendingWork {
        self.count.fetch_add(1, Ordering::SeqCst);
        PendingWork(self.clone())
    }

    /// Resolves once nothing is in flight.
    pub(crate) async fn idle(&self) {
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            // Registered before the check, so work that ends in between still wakes this.
            settled.as_mut().enable();
            if self.count.load(Ordering::SeqCst) == 0 {
                return;
            }
            settled.await;
        }
    }
}

impl Drop for PendingWork {
    fn drop(&mut self) {
        if self.0.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.settled.notify_waiters();
        }
    }
}

struct Slot<M> {
    token: u64,
    meta: M,
    handle: Option<TimerHandle>,
}

/// At most one armed timer per key. Handles are cancelled outside the lock, because a host's
/// cancel may call back into its owner.
pub(crate) struct TimerSlots<M = ()> {
    next: AtomicU64,
    slots: Mutex<HashMap<String, Slot<M>>>,
}

impl<M> Default for TimerSlots<M> {
    fn default() -> Self {
        Self { next: AtomicU64::new(0), slots: Mutex::default() }
    }
}

impl<M> TimerSlots<M> {
    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot<M>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the timer at `key`. `set` gets the new timer's token and makes it; its callback
    /// must call [`Self::fire`] with that token first.
    pub(crate) fn arm(&self, key: &str, meta: M, set: impl FnOnce(u64) -> TimerHandle) {
        let token = self.next.fetch_add(1, Ordering::SeqCst);
        let previous = self.slots().insert(key.to_owned(), Slot { token, meta, handle: None });
        if let Some(handle) = previous.and_then(|slot| slot.handle) {
            handle.cancel();
        }
        let handle = set(token);
        let stale = match self.slots().get_mut(key).filter(|slot| slot.token == token) {
            Some(slot) => {
                slot.handle = Some(handle);
                None
            }
            // It fired, or was replaced or cleared, while it was being made.
            None => Some(handle),
        };
        if let Some(handle) = stale {
            handle.cancel();
        }
    }

    /// Takes a timer that just went off; false when it was cancelled or replaced meanwhile.
    pub(crate) fn fire(&self, key: &str, token: u64) -> bool {
        let mut slots = self.slots();
        if slots.get(key).is_none_or(|slot| slot.token != token) {
            return false;
        }
        slots.remove(key).is_some()
    }

    pub(crate) fn meta_is(&self, key: &str, test: impl FnOnce(&M) -> bool) -> bool {
        self.slots().get(key).is_some_and(|slot| test(&slot.meta))
    }

    /// Cancels every timer whose key fails `keep`.
    pub(crate) fn retain(&self, keep: impl Fn(&str) -> bool) {
        let dropped: Vec<Slot<M>> = {
            let mut slots = self.slots();
            let gone: Vec<String> = slots.keys().filter(|key| !keep(key)).cloned().collect();
            gone.iter().filter_map(|key| slots.remove(key)).collect()
        };
        for handle in dropped.into_iter().filter_map(|slot| slot.handle) {
            handle.cancel();
        }
    }

    pub(crate) fn clear(&self) {
        self.retain(|_| false);
    }
}

/// Runs its closure when dropped, also when the work it belongs to is abandoned or panics.
pub(crate) struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Defer<F> {
    pub(crate) fn new(run: F) -> Self {
        Self(Some(run))
    }
}

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(run) = self.0.take() {
            run();
        }
    }
}
