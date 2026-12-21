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

/// Percentage threshold above which a downloading snapshot renders as `Verifying…`
/// until the updater transitions to `Ready`.
pub const VERIFYING_PERCENT_THRESHOLD: f64 = 99.5;

/// Where the manual update progress surface currently sits (`W3-3`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateWatchPhase {
    /// No active manual check/download toast or pill.
    #[default]
    Idle,
    /// Single persistent progress toast is open for `ticket`.
    ShowingToast { ticket: u64 },
    /// User dismissed the toast during an active check/download/verify; collapsed to a compact
    /// titlebar pill for `ticket`.
    TitlebarPill { ticket: u64 },
}

/// Stage displayed by the persistent manual update toast and compact titlebar pill.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateToastStage {
    #[default]
    Checking,
    Downloading {
        version: String,
        percent: Option<f64>,
        transferred: Option<f64>,
        total: Option<f64>,
    },
    Verifying {
        version: String,
    },
    Ready {
        version: String,
    },
    UpToDate {
        version: Option<String>,
    },
    Unavailable,
    Error {
        version: Option<String>,
        error: crate::AppUpdateErrorKind,
    },
}

impl UpdateToastStage {
    /// Whether the stage represents active background work that should collapse to the titlebar
    /// pill when the toast is dismissed instead of disappearing completely.
    pub const fn is_in_flight(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. } | Self::Verifying { .. })
    }

    /// Maps an [`AppUpdateSnapshot`] into the corresponding toast stage.
    pub fn from_snapshot(snapshot: &AppUpdateSnapshot) -> Option<Self> {
        match snapshot {
            AppUpdateSnapshot::Idle { .. } => None,
            AppUpdateSnapshot::Checking { .. } => Some(Self::Checking),
            AppUpdateSnapshot::Downloading { version, percent, transferred, total } => {
                let verifying = percent.is_some_and(|p| p >= VERIFYING_PERCENT_THRESHOLD)
                    || matches!((transferred, total), (Some(tr), Some(tot)) if *tot > 0.0 && tr >= tot);
                if verifying {
                    Some(Self::Verifying { version: version.clone() })
                } else {
                    Some(Self::Downloading {
                        version: version.clone(),
                        percent: *percent,
                        transferred: *transferred,
                        total: *total,
                    })
                }
            }
            AppUpdateSnapshot::Ready { version } => Some(Self::Ready { version: version.clone() }),
            AppUpdateSnapshot::Error { version, error } => {
                Some(Self::Error { version: version.clone(), error: *error })
            }
        }
    }
}

/// Action the caller should take when the user triggers a manual *Check for Updates*.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualCheckAction {
    /// Start a new update check bound to `ticket`.
    StartNew { ticket: u64 },
    /// An update watch is already active; pulse/focus the existing toast without starting a
    /// duplicate check or creating a second toast.
    FocusExisting { ticket: u64, pulse_count: u64 },
}

/// Formats download byte progress as `"Downloading X of Y MB"` when byte counts are known,
/// falling back to percent or a generic downloading label.
pub fn format_download_progress(transferred: Option<f64>, total: Option<f64>, percent: Option<f64>) -> String {
    const MIB: f64 = 1_048_576.0;
    if let (Some(tr), Some(tot)) = (transferred, total)
        && tr.is_finite()
        && tot.is_finite()
        && tot > 0.0
    {
        let tr_mb = (tr.clamp(0.0, tot)) / MIB;
        let tot_mb = tot / MIB;
        return format!("Downloading {tr_mb:.1} of {tot_mb:.1} MB");
    }
    if let Some(p) = percent.filter(|p| p.is_finite()) {
        return format!("Downloading update… {}%", p.clamp(0.0, 100.0).round() as u32);
    }
    "Downloading update…".to_owned()
}

/// Pure state machine driving the persistent update progress toast and compact titlebar pill
/// over existing [`AppUpdateSnapshot`] updates (zero transport or network changes).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateWatch {
    pub phase: UpdateWatchPhase,
    pub stage: UpdateToastStage,
    pub next_ticket: u64,
    pub pulse_count: u64,
    pub last_pulsed_ms: Option<i64>,
    pub restarting: bool,
}

impl UpdateWatch {
    /// Active ticket id while the toast or titlebar pill is open.
    pub const fn active_ticket(&self) -> Option<u64> {
        match self.phase {
            UpdateWatchPhase::Idle => None,
            UpdateWatchPhase::ShowingToast { ticket } | UpdateWatchPhase::TitlebarPill { ticket } => Some(ticket),
        }
    }

    /// Whether the persistent progress toast is currently visible.
    pub const fn showing_toast(&self) -> bool {
        matches!(self.phase, UpdateWatchPhase::ShowingToast { .. })
    }

    /// Whether the collapsed titlebar pill is currently visible.
    pub const fn showing_pill(&self) -> bool {
        matches!(self.phase, UpdateWatchPhase::TitlebarPill { .. })
    }

    /// Begins or re-focuses a manual *Check for Updates* watch.
    ///
    /// - If a check, download, verification, or ready toast/pill is already active, expands (if
    ///   collapsed) and pulses the existing toast without creating a duplicate.
    /// - Otherwise opens a fresh persistent toast with a new ticket.
    pub fn begin_manual_check(&mut self, snapshot: &AppUpdateSnapshot, now_ms: i64) -> ManualCheckAction {
        if let Some(ticket) = self.active_ticket()
            && (self.stage.is_in_flight() || matches!(self.stage, UpdateToastStage::Ready { .. }))
        {
            self.phase = UpdateWatchPhase::ShowingToast { ticket };
            self.pulse_count = self.pulse_count.saturating_add(1);
            self.last_pulsed_ms = Some(now_ms);
            if let Some(next_stage) = UpdateToastStage::from_snapshot(snapshot) {
                self.stage = next_stage;
            }
            return ManualCheckAction::FocusExisting { ticket, pulse_count: self.pulse_count };
        }

        self.next_ticket = self.next_ticket.saturating_add(1);
        let ticket = self.next_ticket;
        self.phase = UpdateWatchPhase::ShowingToast { ticket };
        self.pulse_count = 0;
        self.last_pulsed_ms = None;
        self.restarting = false;
        self.stage = match UpdateToastStage::from_snapshot(snapshot) {
            Some(UpdateToastStage::Error { .. }) | None => UpdateToastStage::Checking,
            Some(stage) => stage,
        };
        ManualCheckAction::StartNew { ticket }
    }

    /// Reconciles the watch with the latest [`AppUpdateSnapshot`].
    pub fn sync_snapshot(&mut self, snapshot: &AppUpdateSnapshot) {
        let Some(ticket) = self.active_ticket() else {
            return;
        };
        match UpdateToastStage::from_snapshot(snapshot) {
            Some(next_stage) => {
                // Surface errors immediately by expanding back out of the titlebar pill so Retry
                // is actionable.
                if matches!(next_stage, UpdateToastStage::Error { .. }) {
                    self.phase = UpdateWatchPhase::ShowingToast { ticket };
                    self.restarting = false;
                }
                if !matches!(next_stage, UpdateToastStage::Ready { .. }) {
                    self.restarting = false;
                }
                self.stage = next_stage;
            }
            None => {
                // Keep terminal manual outcomes (`UpToDate` / `Unavailable`) visible until
                // dismissed; if a collapsed pill returned to `Idle`, clear it.
                if matches!(self.phase, UpdateWatchPhase::TitlebarPill { .. }) {
                    self.phase = UpdateWatchPhase::Idle;
                    self.restarting = false;
                }
            }
        }
    }

    /// Settles a manual update check outcome into the active watch ticket.
    pub fn finish_check(
        &mut self,
        outcome: AppUpdateCheckOutcome,
        snapshot: &AppUpdateSnapshot,
        current_version: Option<&str>,
    ) {
        let Some(ticket) = self.active_ticket() else {
            return;
        };
        match outcome {
            AppUpdateCheckOutcome::UpToDate => {
                self.phase = UpdateWatchPhase::ShowingToast { ticket };
                self.stage = UpdateToastStage::UpToDate { version: current_version.map(str::to_owned) };
                self.restarting = false;
            }
            AppUpdateCheckOutcome::Unavailable => {
                self.phase = UpdateWatchPhase::ShowingToast { ticket };
                self.stage = UpdateToastStage::Unavailable;
                self.restarting = false;
            }
            AppUpdateCheckOutcome::Ready => {
                self.sync_snapshot(snapshot);
            }
            AppUpdateCheckOutcome::Failed => {
                self.phase = UpdateWatchPhase::ShowingToast { ticket };
                self.restarting = false;
                self.stage = match UpdateToastStage::from_snapshot(snapshot) {
                    Some(err @ UpdateToastStage::Error { .. }) => err,
                    _ => UpdateToastStage::Error { version: None, error: crate::AppUpdateErrorKind::CheckFailed },
                };
            }
        }
    }

    /// Dismisses the toast: collapses into the titlebar pill while a check/download/verify is in
    /// flight, or closes completely on terminal states (`Ready`, `UpToDate`, `Unavailable`, `Error`).
    pub fn dismiss(&mut self) {
        match self.phase {
            UpdateWatchPhase::ShowingToast { ticket } if self.stage.is_in_flight() => {
                self.phase = UpdateWatchPhase::TitlebarPill { ticket };
            }
            UpdateWatchPhase::ShowingToast { .. } | UpdateWatchPhase::TitlebarPill { .. } => {
                self.phase = UpdateWatchPhase::Idle;
                self.restarting = false;
            }
            UpdateWatchPhase::Idle => {}
        }
    }

    /// Re-opens the persistent toast when the user clicks the compact titlebar pill.
    pub fn expand_from_pill(&mut self) -> bool {
        if let UpdateWatchPhase::TitlebarPill { ticket } = self.phase {
            self.phase = UpdateWatchPhase::ShowingToast { ticket };
            true
        } else {
            false
        }
    }

    /// Compact label for the titlebar pill (`Updating 67%`, `Verifying…`, `Checking…`,
    /// `Update ready`), or `None` when not collapsed to the pill.
    pub fn pill_label(&self) -> Option<String> {
        if !self.showing_pill() {
            return None;
        }
        match &self.stage {
            UpdateToastStage::Checking => Some("Checking…".to_owned()),
            UpdateToastStage::Downloading { percent: Some(p), .. } if p.is_finite() => {
                Some(format!("Updating {}%", p.clamp(0.0, 100.0).round() as u32))
            }
            UpdateToastStage::Downloading { .. } => Some("Updating…".to_owned()),
            UpdateToastStage::Verifying { .. } => Some("Verifying…".to_owned()),
            UpdateToastStage::Ready { .. } => Some("Update ready".to_owned()),
            UpdateToastStage::UpToDate { .. } | UpdateToastStage::Unavailable | UpdateToastStage::Error { .. } => None,
        }
    }

    /// Progress fraction (`0.0..=1.0`) for the 3 pt progress bar during downloading/verifying.
    pub fn progress_fraction(&self) -> Option<f32> {
        match &self.stage {
            UpdateToastStage::Downloading { percent, transferred, total, .. } => {
                if let Some(p) = percent.filter(|p| p.is_finite()) {
                    Some((p.clamp(0.0, 100.0) / 100.0) as f32)
                } else if let (Some(tr), Some(tot)) = (transferred, total)
                    && tr.is_finite()
                    && tot.is_finite()
                    && *tot > 0.0
                {
                    Some((tr.clamp(0.0, *tot) / *tot) as f32)
                } else {
                    Some(0.0)
                }
            }
            UpdateToastStage::Verifying { .. } => Some(1.0),
            _ => None,
        }
    }
}

#[cfg(test)]
mod watch_tests {
    use super::{ManualCheckAction, UpdateToastStage, UpdateWatch, UpdateWatchPhase, format_download_progress};
    use crate::{AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateSnapshot};

    #[test]
    fn manual_check_progress_collapse_expand_and_ready_lifecycle() {
        let mut watch = UpdateWatch::default();
        assert_eq!(watch.phase, UpdateWatchPhase::Idle);
        assert_eq!(watch.pill_label(), None);

        let idle = AppUpdateSnapshot::Idle { version: None };
        assert_eq!(watch.begin_manual_check(&idle, 1_000), ManualCheckAction::StartNew { ticket: 1 });
        assert_eq!(watch.phase, UpdateWatchPhase::ShowingToast { ticket: 1 });
        assert_eq!(watch.stage, UpdateToastStage::Checking);

        // Downloading updates progress and bytes label.
        let dl = AppUpdateSnapshot::Downloading {
            version: "0.73.0".to_owned(),
            percent: Some(67.2),
            transferred: Some(12.0 * 1_048_576.0),
            total: Some(18.0 * 1_048_576.0),
        };
        watch.sync_snapshot(&dl);
        assert!(matches!(watch.stage, UpdateToastStage::Downloading { .. }));
        assert_eq!(
            format_download_progress(Some(12.0 * 1_048_576.0), Some(18.0 * 1_048_576.0), Some(67.2)),
            "Downloading 12.0 of 18.0 MB"
        );

        // Dismiss during download collapses to titlebar pill.
        watch.dismiss();
        assert_eq!(watch.phase, UpdateWatchPhase::TitlebarPill { ticket: 1 });
        assert_eq!(watch.pill_label().as_deref(), Some("Updating 67%"));

        // Reaching 100% transitions to Verifying… while staying collapsed in pill.
        let verifying = AppUpdateSnapshot::Downloading {
            version: "0.73.0".to_owned(),
            percent: Some(100.0),
            transferred: Some(18.0 * 1_048_576.0),
            total: Some(18.0 * 1_048_576.0),
        };
        watch.sync_snapshot(&verifying);
        assert_eq!(watch.stage, UpdateToastStage::Verifying { version: "0.73.0".to_owned() });
        assert_eq!(watch.pill_label().as_deref(), Some("Verifying…"));

        // Clicking pill re-expands toast.
        assert!(watch.expand_from_pill());
        assert_eq!(watch.phase, UpdateWatchPhase::ShowingToast { ticket: 1 });
        assert_eq!(watch.pill_label(), None);

        // Ready state settles; dismissing terminal Ready closes to Idle.
        let ready = AppUpdateSnapshot::Ready { version: "0.73.0".to_owned() };
        watch.sync_snapshot(&ready);
        assert_eq!(watch.stage, UpdateToastStage::Ready { version: "0.73.0".to_owned() });
        watch.dismiss();
        assert_eq!(watch.phase, UpdateWatchPhase::Idle);
    }

    #[test]
    fn duplicate_manual_check_deduplicates_and_pulses_existing_toast() {
        let mut watch = UpdateWatch::default();
        let checking = AppUpdateSnapshot::Checking { version: None };
        assert_eq!(watch.begin_manual_check(&checking, 1_000), ManualCheckAction::StartNew { ticket: 1 });

        // Collapse to pill, then click Check for Updates again: expands & pulses same ticket.
        watch.dismiss();
        assert_eq!(watch.phase, UpdateWatchPhase::TitlebarPill { ticket: 1 });
        assert_eq!(
            watch.begin_manual_check(&checking, 2_000),
            ManualCheckAction::FocusExisting { ticket: 1, pulse_count: 1 }
        );
        assert_eq!(watch.phase, UpdateWatchPhase::ShowingToast { ticket: 1 });
        assert_eq!(watch.pulse_count, 1);
        assert_eq!(watch.last_pulsed_ms, Some(2_000));

        // Repeat click while toast is already showing pulses again without creating ticket 2.
        assert_eq!(
            watch.begin_manual_check(&checking, 2_500),
            ManualCheckAction::FocusExisting { ticket: 1, pulse_count: 2 }
        );
        assert_eq!(watch.active_ticket(), Some(1));
    }

    #[test]
    fn error_expands_from_pill_and_terminal_outcomes_dismiss_to_idle() {
        let mut watch = UpdateWatch::default();
        let checking = AppUpdateSnapshot::Checking { version: None };
        watch.begin_manual_check(&checking, 100);
        watch.dismiss();
        assert!(watch.showing_pill());

        let err = AppUpdateSnapshot::Error { version: None, error: AppUpdateErrorKind::DownloadFailed };
        watch.sync_snapshot(&err);
        assert!(watch.showing_toast(), "errors must expand out of pill so Retry is visible");
        assert_eq!(watch.stage, UpdateToastStage::Error { version: None, error: AppUpdateErrorKind::DownloadFailed });

        // Retrying after error starts a new ticket.
        assert_eq!(watch.begin_manual_check(&err, 200), ManualCheckAction::StartNew { ticket: 2 });
        watch.finish_check(AppUpdateCheckOutcome::UpToDate, &AppUpdateSnapshot::Idle { version: None }, Some("0.72.0"));
        assert_eq!(watch.stage, UpdateToastStage::UpToDate { version: Some("0.72.0".to_owned()) });
        watch.dismiss();
        assert_eq!(watch.phase, UpdateWatchPhase::Idle);

        // Unavailable outcome on source build settles cleanly and dismisses to Idle.
        assert_eq!(
            watch.begin_manual_check(&AppUpdateSnapshot::Idle { version: None }, 300),
            ManualCheckAction::StartNew { ticket: 3 }
        );
        watch.finish_check(
            AppUpdateCheckOutcome::Unavailable,
            &AppUpdateSnapshot::Idle { version: None },
            Some("0.72.0"),
        );
        assert_eq!(watch.stage, UpdateToastStage::Unavailable);
        watch.dismiss();
        assert_eq!(watch.phase, UpdateWatchPhase::Idle);
    }
}
