//! `portable-config-watch-core.ts`: re-read `~/.aiden/config.json` on window focus and wake.
//! Concurrent triggers coalesce, only a real change is announced, and the last safe snapshot
//! is what credential and connection owners reconcile against.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use serde::Serialize;

/// `createPortableConfigWatcher`: `refresh` joins an in-flight re-read instead of queueing one.
pub struct PortableConfigWatcher<E> {
    reload: Box<dyn Fn() -> Result<bool, E> + Send + Sync>,
    on_changed: Box<dyn Fn() + Send + Sync>,
    on_error: Box<dyn Fn(E) + Send + Sync>,
    pending: Mutex<Option<Arc<Flight>>>,
}

#[derive(Default)]
struct Flight {
    done: Mutex<bool>,
    signal: Condvar,
    joined: AtomicUsize,
}

impl<E> PortableConfigWatcher<E> {
    /// Build a watcher.
    pub fn new(
        reload: impl Fn() -> Result<bool, E> + Send + Sync + 'static,
        on_changed: impl Fn() + Send + Sync + 'static,
        on_error: impl Fn(E) + Send + Sync + 'static,
    ) -> Self {
        Self {
            reload: Box::new(reload),
            on_changed: Box::new(on_changed),
            on_error: Box::new(on_error),
            pending: Mutex::new(None),
        }
    }

    /// How many `refresh` calls are waiting on the re-read in flight (0 when none runs).
    pub fn joined_refreshes(&self) -> usize {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.as_ref().map_or(0, |flight| flight.joined.load(Ordering::SeqCst))
    }

    /// Re-read now, or wait for the re-read already running. Never fails: errors go to
    /// `on_error`.
    pub fn refresh(&self) {
        let (flight, leader) = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            match pending.as_ref() {
                Some(flight) => {
                    flight.joined.fetch_add(1, Ordering::SeqCst);
                    (flight.clone(), false)
                }
                None => {
                    let flight = Arc::new(Flight::default());
                    *pending = Some(flight.clone());
                    (flight, true)
                }
            }
        };
        if !leader {
            let mut done = flight.done.lock().unwrap_or_else(PoisonError::into_inner);
            while !*done {
                done = flight.signal.wait(done).unwrap_or_else(PoisonError::into_inner);
            }
            return;
        }
        // TS clears the slot in `.finally`, so a throwing callback never wedges later refreshes.
        // The guard does the same when `reload` or a listener panics.
        let _settle = Settle { pending: &self.pending, flight: &flight };
        match (self.reload)() {
            Ok(true) => (self.on_changed)(),
            Ok(false) => {}
            Err(e) => (self.on_error)(e),
        }
    }
}

/// Clears the in-flight slot (if it still holds this flight) and wakes every joiner, on return
/// or unwind.
struct Settle<'a> {
    pending: &'a Mutex<Option<Arc<Flight>>>,
    flight: &'a Arc<Flight>,
}

impl Drop for Settle<'_> {
    fn drop(&mut self) {
        {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, self.flight)) {
                *pending = None;
            }
        }
        *self.flight.done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.flight.signal.notify_all();
    }
}

/// `SafeSnapshotTransition`.
#[derive(Debug, Clone, PartialEq)]
pub struct SafeSnapshotTransition<T> {
    /// The last committed safe snapshot.
    pub previous: T,
    /// The new one.
    pub current: T,
}

/// What `afterReload` decided.
#[derive(Debug, Clone, PartialEq)]
pub struct AfterReload<T> {
    /// The transition to reconcile, if any.
    pub comparison: Option<SafeSnapshotTransition<T>>,
    /// Whether to announce a change.
    pub should_notify: bool,
}

/// `createLastSafeSnapshotTracker`.
#[derive(Debug, Clone)]
pub struct LastSafeSnapshotTracker<T> {
    last_safe: Option<T>,
    reconciliation_pending: bool,
}

impl<T> Default for LastSafeSnapshotTracker<T> {
    fn default() -> Self {
        Self { last_safe: None, reconciliation_pending: false }
    }
}

impl<T: Clone> LastSafeSnapshotTracker<T> {
    /// A fresh tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed from the cache before the first disk reload.
    pub fn seed(&mut self, current: Option<T>, safe: bool) {
        if !safe {
            self.reconciliation_pending = true;
            return;
        }
        if self.last_safe.is_none() && current.is_some() {
            self.last_safe = current;
        }
    }

    /// Observe the post-reload cache.
    pub fn after_reload(&mut self, current: Option<T>, safe: bool, content_changed: bool) -> AfterReload<T> {
        let current = match current {
            Some(c) if safe => c,
            _ => {
                self.reconciliation_pending = true;
                return AfterReload { comparison: None, should_notify: false };
            }
        };
        let should_notify = content_changed || self.reconciliation_pending;
        let Some(previous) = self.last_safe.clone() else {
            self.last_safe = Some(current);
            self.reconciliation_pending = false;
            return AfterReload { comparison: None, should_notify };
        };
        if !should_notify {
            return AfterReload { comparison: None, should_notify: false };
        }
        self.reconciliation_pending = true;
        AfterReload { comparison: Some(SafeSnapshotTransition { previous, current }), should_notify: true }
    }

    /// Commit after every reconciliation side effect succeeded.
    pub fn commit(&mut self, current: T) {
        self.last_safe = Some(current);
        self.reconciliation_pending = false;
    }
}

/// Reconciliation that never stabilized.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Portable credential reconciliation did not reach a stable snapshot.")]
pub struct Unstable;

type Reconcile<T> = Box<dyn Fn(&T, &T) + Send + Sync>;

/// `createLastSafeSnapshotReload`: serialized reload plus reconciliation.
pub struct LastSafeSnapshotReload<T> {
    cached_safe: Box<dyn Fn() -> bool + Send + Sync>,
    read_snapshot: Box<dyn Fn() -> T + Send + Sync>,
    reload: Box<dyn Fn() -> bool + Send + Sync>,
    reconcile: Reconcile<T>,
    tracker: Mutex<LastSafeSnapshotTracker<T>>,
}

const MAX_STABILITY_PASSES: usize = 8;

fn same<T: Serialize>(a: &T, b: &T) -> bool {
    serde_json::to_string(a).ok() == serde_json::to_string(b).ok()
}

impl<T: Clone + Serialize> LastSafeSnapshotReload<T> {
    /// Build one.
    pub fn new(
        cached_safe: impl Fn() -> bool + Send + Sync + 'static,
        read_snapshot: impl Fn() -> T + Send + Sync + 'static,
        reload: impl Fn() -> bool + Send + Sync + 'static,
        reconcile: impl Fn(&T, &T) + Send + Sync + 'static,
    ) -> Self {
        Self {
            cached_safe: Box::new(cached_safe),
            read_snapshot: Box::new(read_snapshot),
            reload: Box::new(reload),
            reconcile: Box::new(reconcile),
            tracker: Mutex::new(LastSafeSnapshotTracker::new()),
        }
    }

    fn reconcile_until_stable(
        &self,
        tracker: &mut LastSafeSnapshotTracker<T>,
        previous: T,
        current: T,
    ) -> Result<bool, Unstable> {
        let (mut before, mut target) = (previous, current);
        for _ in 0..MAX_STABILITY_PASSES {
            (self.reconcile)(&before, &target);
            if !(self.cached_safe)() {
                tracker.seed(None, false);
                return Ok(false);
            }
            let latest = (self.read_snapshot)();
            if same(&latest, &target) {
                tracker.commit(target);
                return Ok(true);
            }
            before = target;
            target = latest;
        }
        Err(Unstable)
    }

    /// Reload and reconcile; `Ok(true)` when a change should be announced.
    pub fn run(&self) -> Result<bool, Unstable> {
        let mut tracker = self.tracker.lock().unwrap_or_else(PoisonError::into_inner);
        let safe_before = (self.cached_safe)();
        tracker.seed(safe_before.then(|| (self.read_snapshot)()), safe_before);
        let changed = (self.reload)();
        let safe_after = (self.cached_safe)();
        let current = safe_after.then(|| (self.read_snapshot)());
        let transition = tracker.after_reload(current, safe_after, changed);
        if let Some(t) = transition.comparison
            && !self.reconcile_until_stable(&mut tracker, t.previous, t.current)?
        {
            return Ok(false);
        }
        Ok(transition.should_notify)
    }

    /// `syncCurrent`: advance the baseline after an app-authored mutation, reconciling first.
    pub fn sync_current(&self) -> Result<(), Unstable> {
        let mut tracker = self.tracker.lock().unwrap_or_else(PoisonError::into_inner);
        if !(self.cached_safe)() {
            tracker.seed(None, false);
            return Ok(());
        }
        let current = (self.read_snapshot)();
        let transition = tracker.after_reload(Some(current), true, true);
        if let Some(t) = transition.comparison {
            self.reconcile_until_stable(&mut tracker, t.previous, t.current)?;
        }
        Ok(())
    }
}

/// What a [`ThrottledTrigger`] asks the caller to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerAction {
    /// Run now.
    RunNow,
    /// Arm a timer for this absolute time (ms) and call [`ThrottledTrigger::fire`] then.
    ScheduleAt(i64),
    /// A trailing run is already scheduled.
    Ignore,
}

/// `createThrottledTrigger` as a clock-driven state machine: the first trigger runs now and
/// triggers inside the interval collapse into one trailing run when it ends.
#[derive(Debug, Clone)]
pub struct ThrottledTrigger {
    interval_ms: i64,
    last_run_at: Option<i64>,
    scheduled: bool,
}

impl ThrottledTrigger {
    /// A trigger with `interval_ms` between runs.
    pub fn new(interval_ms: i64) -> Self {
        Self { interval_ms, last_run_at: None, scheduled: false }
    }

    /// A focus or wake arrived at `now_ms`.
    pub fn trigger(&mut self, now_ms: i64) -> TriggerAction {
        if self.scheduled {
            return TriggerAction::Ignore;
        }
        match self.last_run_at {
            Some(last) if last + self.interval_ms - now_ms > 0 => {
                self.scheduled = true;
                TriggerAction::ScheduleAt(last + self.interval_ms)
            }
            _ => {
                self.last_run_at = Some(now_ms);
                TriggerAction::RunNow
            }
        }
    }

    /// The scheduled timer fired at `now_ms`; the caller runs.
    pub fn fire(&mut self, now_ms: i64) {
        self.scheduled = false;
        self.last_run_at = Some(now_ms);
    }

    /// Cancel a scheduled run.
    pub fn dispose(&mut self) {
        self.scheduled = false;
    }
}
