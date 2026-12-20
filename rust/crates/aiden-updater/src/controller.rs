//! The update state machine (`AppUpdateController` of `app-updater-core.ts`): one check at a
//! time, progress that never regresses, a snapshot per listener, disposal that prevents a late
//! feed response or download from starting the next operation, and the install handoff.
//!
//! A source build never constructs a driver, so nothing here reaches the network from the app;
//! the parity tests drive the machine with in-memory fakes.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use aiden_json::Value;

use crate::{AppUpdateCheckOutcome, AppUpdateSnapshot, IDLE_APP_UPDATE_SNAPSHOT, normalize_app_update_version};

/// The update driver failed (the TS `catch {}` around an SDK call).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the update driver failed")]
pub struct AppUpdateDriverError;

/// `AppUpdateDriverResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppUpdateDriverResult {
    /// Whether the feed announced a newer version.
    pub is_update_available: bool,
    /// The version the feed announced.
    pub version: Value,
}

/// `AppUpdateDriver`: the SDK the service feeds (electron-updater in TS).
pub trait AppUpdateDriver: Send + Sync {
    /// Ask the feed; `Err(())` is a check failure.
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError>;
    /// Download the announced update; `Err(())` is a download failure.
    fn download_update(&self) -> Result<(), AppUpdateDriverError>;
}

/// `AppUpdateCheckResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppUpdateCheckResult {
    /// What happened.
    pub outcome: AppUpdateCheckOutcome,
}

impl AppUpdateCheckResult {
    fn new(outcome: AppUpdateCheckOutcome) -> Self {
        Self { outcome }
    }
}

/// A completion another thread can wait on (the TS promise).
pub struct Pending<T> {
    shared: Arc<Completion<T>>,
}

struct Completion<T> {
    result: Mutex<Option<T>>,
    ready: Condvar,
}

impl<T: Clone> Pending<T> {
    fn new() -> (Self, PendingSetter<T>) {
        let shared = Arc::new(Completion { result: Mutex::new(None), ready: Condvar::new() });
        (Self { shared: Arc::clone(&shared) }, PendingSetter { shared })
    }

    pub(crate) fn pair() -> (Self, PendingSetter<T>) {
        Self::new()
    }

    /// Wait for the result.
    pub fn wait(&self) -> T {
        let mut result = lock(&self.shared.result);
        while result.is_none() {
            result = match self.shared.ready.wait(result) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        match result.clone() {
            Some(value) => value,
            None => unreachable!("the result is set before the wait returns"),
        }
    }

    /// Wait at most `timeout`; `None` when the work did not finish.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let mut result = lock(&self.shared.result);
        let mut waited = Duration::ZERO;
        while result.is_none() {
            if waited >= timeout {
                return None;
            }
            let slice = Duration::from_millis(5).min(timeout - waited);
            let (guard, _) = match self.shared.ready.wait_timeout(result, slice) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            result = guard;
            waited += slice;
        }
        result.clone()
    }
}

impl<T> Clone for Pending<T> {
    fn clone(&self) -> Self {
        Self { shared: Arc::clone(&self.shared) }
    }
}

pub(crate) struct PendingSetter<T> {
    shared: Arc<Completion<T>>,
}

impl<T> PendingSetter<T> {
    pub(crate) fn complete(&self, value: T) {
        *lock(&self.shared.result) = Some(value);
        self.shared.ready.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One snapshot listener.
pub type SnapshotListener = Arc<dyn Fn(&AppUpdateSnapshot) + Send + Sync>;

/// A subscription's cancellation (the `subscribe` return value).
#[derive(Clone)]
pub struct Unsubscribe {
    id: u64,
    listeners: Arc<Mutex<Vec<(u64, SnapshotListener)>>>,
}

impl Unsubscribe {
    pub(crate) fn from_parts(id: u64, listeners: Arc<Mutex<Vec<(u64, SnapshotListener)>>>) -> Self {
        Self { id, listeners }
    }

    /// Stop calling the listener.
    pub fn unsubscribe(self) {
        lock(&self.listeners).retain(|(id, _)| *id != self.id);
    }
}

/// `AppUpdateController`.
#[derive(Clone)]
pub struct AppUpdateController {
    inner: Arc<ControllerInner>,
}

struct ControllerInner {
    driver: Box<dyn AppUpdateDriver>,
    disposed: AtomicBool,
    snapshot: Mutex<AppUpdateSnapshot>,
    listeners: Arc<Mutex<Vec<(u64, SnapshotListener)>>>,
    next_listener: AtomicU64,
    next_operation: AtomicU64,
    operation: Mutex<Option<(u64, Pending<AppUpdateCheckResult>)>>,
}

impl std::fmt::Debug for AppUpdateController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppUpdateController").field("disposed", &self.inner.disposed).finish_non_exhaustive()
    }
}

fn immediate(result: AppUpdateCheckResult) -> Pending<AppUpdateCheckResult> {
    let (pending, setter) = Pending::new();
    setter.complete(result);
    pending
}

impl AppUpdateController {
    /// A controller over `driver`. Nothing runs until [`Self::check_now`].
    pub fn new(driver: Box<dyn AppUpdateDriver>) -> Self {
        Self {
            inner: Arc::new(ControllerInner {
                driver,
                disposed: AtomicBool::new(false),
                snapshot: Mutex::new(IDLE_APP_UPDATE_SNAPSHOT),
                listeners: Arc::default(),
                next_listener: AtomicU64::new(0),
                next_operation: AtomicU64::new(0),
                operation: Mutex::new(None),
            }),
        }
    }

    /// The current snapshot.
    pub fn snapshot(&self) -> AppUpdateSnapshot {
        self.inner.snapshot()
    }

    /// Observe every snapshot (the first one arrives with the next change).
    pub fn subscribe(&self, listener: SnapshotListener) -> Unsubscribe {
        let id = self.inner.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.listeners).push((id, listener));
        Unsubscribe { id, listeners: Arc::clone(&self.inner.listeners) }
    }

    /// `announceSnapshot`: a failing listener never aborts or duplicates the download.
    pub fn announce_snapshot(&self) {
        self.inner.announce_snapshot();
    }

    /// `recordDownloadProgress`: monotone percent and bytes; whether this made progress.
    pub fn record_download_progress(&self, percent: Option<f64>, transferred: Option<f64>, total: Option<f64>) -> bool {
        self.inner.record_download_progress(percent, transferred, total)
    }

    /// `checkNow`: one operation at a time; a ready update is never downloaded again.
    pub fn check_now(&self) -> Pending<AppUpdateCheckResult> {
        self.inner.check_now()
    }

    /// `dispose`: pending work cannot publish readiness, but a completed installer stays.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        lock(&self.inner.listeners).clear();
    }

    /// Whether a downloaded installer is ready (the protected restart handoff keeps it).
    pub fn can_install_downloaded_update(&self) -> bool {
        matches!(self.snapshot(), AppUpdateSnapshot::Ready { .. })
    }

    /// Clear `Ready` back to `Idle` once an update has been installed/handed off so UI surfaces
    /// do not keep displaying a stale "Update ready" state.
    pub(crate) fn clear_ready_after_install(&self) {
        let changed = {
            let mut snap = lock(&self.inner.snapshot);
            if matches!(*snap, AppUpdateSnapshot::Ready { .. }) {
                *snap = IDLE_APP_UPDATE_SNAPSHOT;
                true
            } else {
                false
            }
        };
        if changed && !self.inner.disposed.load(Ordering::SeqCst) {
            self.inner.announce_snapshot();
        }
    }
}

impl ControllerInner {
    fn snapshot(&self) -> AppUpdateSnapshot {
        lock(&self.snapshot).clone()
    }

    fn announce_snapshot(&self) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let current = self.snapshot();
        let listeners: Vec<SnapshotListener> =
            lock(&self.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            let call = std::panic::AssertUnwindSafe(|| listener(&current));
            let _ignored = std::panic::catch_unwind(call);
        }
    }

    fn set_snapshot(&self, snapshot: AppUpdateSnapshot) {
        *lock(&self.snapshot) = snapshot;
        self.announce_snapshot();
    }

    fn check_now(self: &Arc<Self>) -> Pending<AppUpdateCheckResult> {
        if self.disposed.load(Ordering::SeqCst) {
            return immediate(AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable));
        }
        if matches!(self.snapshot(), AppUpdateSnapshot::Ready { .. }) {
            return immediate(AppUpdateCheckResult::new(AppUpdateCheckOutcome::Ready));
        }
        {
            let operation = lock(&self.operation);
            if let Some((_, pending)) = &*operation {
                return pending.clone();
            }
        }
        let id = self.next_operation.fetch_add(1, Ordering::SeqCst);
        let (pending, setter) = Pending::new();
        *lock(&self.operation) = Some((id, pending.clone()));
        // TS `runCheck` announces the check before it awaits the feed, so a listener that
        // disposes on "checking" stops the feed request itself.
        self.set_snapshot(AppUpdateSnapshot::Checking { version: None });
        let inner = Arc::clone(self);
        let spawned = std::thread::Builder::new().name("aiden-app-update".to_owned()).spawn(move || {
            let result = inner.run_check();
            {
                let mut operation = lock(&inner.operation);
                if operation.as_ref().is_some_and(|(current, _)| *current == id) {
                    *operation = None;
                }
            }
            setter.complete(result);
        });
        if spawned.is_err() {
            *lock(&self.operation) = None;
            let (pending, setter) = Pending::new();
            setter.complete(AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable));
            return pending;
        }
        pending
    }

    fn record_download_progress(&self, percent: Option<f64>, transferred: Option<f64>, total: Option<f64>) -> bool {
        if self.disposed.load(Ordering::SeqCst) {
            return false;
        }
        let AppUpdateSnapshot::Downloading {
            version,
            percent: previous_percent,
            transferred: previous_transferred,
            total: previous_total,
        } = self.snapshot()
        else {
            return false;
        };
        let percent = percent.filter(|p| p.is_finite() && (0.0..=100.0).contains(p));
        let transferred = transferred.filter(|t| t.fract() == 0.0 && *t >= 0.0 && *t <= 9_007_199_254_740_991.0);
        let total = total.filter(|t| t.fract() == 0.0 && *t > 0.0 && *t <= 9_007_199_254_740_991.0);
        let valid_bytes = matches!((transferred, total), (Some(t), Some(n)) if t <= n);
        let accepted_percent = percent.filter(|p| previous_percent.is_none_or(|old| *p >= old));
        let accepted_bytes =
            valid_bytes && transferred.is_some_and(|t| previous_transferred.is_none_or(|old| t >= old));
        let next_percent = accepted_percent.or(previous_percent);
        let next_transferred = if accepted_bytes { transferred } else { previous_transferred };
        let next_total = if accepted_bytes { total } else { previous_total };
        let made_progress = accepted_percent.is_some_and(|p| previous_percent.is_none_or(|old| p > old))
            || (accepted_bytes && transferred.is_some_and(|t| previous_transferred.is_none_or(|old| t > old)));
        if next_percent == previous_percent && next_transferred == previous_transferred && next_total == previous_total
        {
            return false;
        }
        self.set_snapshot(AppUpdateSnapshot::Downloading {
            version,
            percent: next_percent,
            transferred: next_transferred,
            total: next_total,
        });
        made_progress
    }

    fn run_check(&self) -> AppUpdateCheckResult {
        if self.disposed.load(Ordering::SeqCst) {
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
        }
        let result = match self.driver.check_for_updates() {
            Ok(result) => result,
            Err(_) => {
                if self.disposed.load(Ordering::SeqCst) {
                    return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
                }
                self.set_snapshot(AppUpdateSnapshot::Error {
                    version: None,
                    error: crate::AppUpdateErrorKind::CheckFailed,
                });
                return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Failed);
            }
        };
        if self.disposed.load(Ordering::SeqCst) {
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
        }
        let Some(result) = result.filter(|result| result.is_update_available) else {
            self.set_snapshot(IDLE_APP_UPDATE_SNAPSHOT);
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::UpToDate);
        };
        let Some(version) = normalize_app_update_version(&result.version) else {
            self.set_snapshot(AppUpdateSnapshot::Error {
                version: None,
                error: crate::AppUpdateErrorKind::CheckFailed,
            });
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Failed);
        };
        self.set_snapshot(AppUpdateSnapshot::Downloading {
            version: version.clone(),
            percent: None,
            transferred: None,
            total: None,
        });
        if self.disposed.load(Ordering::SeqCst) {
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
        }
        if self.driver.download_update().is_err() {
            if self.disposed.load(Ordering::SeqCst) {
                return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
            }
            self.set_snapshot(AppUpdateSnapshot::Error {
                version: Some(version),
                error: crate::AppUpdateErrorKind::DownloadFailed,
            });
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Failed);
        }
        if self.disposed.load(Ordering::SeqCst) {
            return AppUpdateCheckResult::new(AppUpdateCheckOutcome::Unavailable);
        }
        self.set_snapshot(AppUpdateSnapshot::Ready { version });
        AppUpdateCheckResult::new(AppUpdateCheckOutcome::Ready)
    }
}
