//! Update service orchestration (`main/services/app-updater.ts`): lazy SDK/backend loading,
//! coalesced manual/background checks with one-shot manual dialogs, disposal that cancels
//! in-flight downloads and suppresses late dialogs while preserving a completed installer,
//! Squirrel.Mac loopback proxy port holds, bounded retry scheduling, and protected shutdown
//! handoff.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aiden_core::Platform;

use crate::controller::{
    AppUpdateCheckResult, AppUpdateController, AppUpdateDriver, AppUpdateDriverError, AppUpdateDriverResult, Pending,
    SnapshotListener, Unsubscribe,
};
use crate::{
    AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateSnapshot,
    AppUpdaterEnvironment, ConfigurableAppUpdater, IDLE_APP_UPDATE_SNAPSHOT, UpdateCapabilities,
    app_update_retry_delay, configure_app_updater, should_enable_app_updates, unavailable_notice,
};

/// Initial background check delay after startup (`INITIAL_CHECK_DELAY_MS` in `app-updater.ts:33`).
pub const INITIAL_CHECK_DELAY_MS: u64 = 15_000;
/// Periodic background check interval (`CHECK_INTERVAL_MS` in `app-updater.ts:34`).
pub const CHECK_INTERVAL_MS: u64 = 6 * 60 * 60 * 1_000;
/// Download stall watchdog timeout (`DOWNLOAD_STALL_TIMEOUT_MS` in `app-updater.ts:35` = 2 min).
pub const DOWNLOAD_STALL_TIMEOUT_MS: u64 = 2 * 60_000;

/// Dialog shown by a manual "Check for Updates…" action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterDialog {
    /// Dialog title.
    pub title: String,
    /// Dialog message.
    pub message: String,
}

/// Progress listener attached to the active [`UpdaterBackend`].
pub type ProgressListener = Arc<dyn Fn(Option<f64>, Option<f64>, Option<f64>) + Send + Sync>;

type CancelCallbacks = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Cancellation token passed to [`UpdaterBackend::download_update`].
#[derive(Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
    on_cancel: CancelCallbacks,
}

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationToken").field("cancelled", &self.is_cancelled()).finish()
    }
}

impl CancellationToken {
    /// Create a fresh uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether [`Self::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Register a callback invoked once when [`Self::cancel`] runs (or immediately if already cancelled).
    pub fn on_cancel(&self, callback: impl FnOnce() + Send + 'static) {
        if self.is_cancelled() {
            callback();
            return;
        }
        let mut callbacks = lock(&self.on_cancel);
        if self.is_cancelled() {
            drop(callbacks);
            callback();
        } else {
            callbacks.push(Box::new(callback));
        }
    }

    /// Cancel the operation.
    pub fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let callbacks = {
            let mut guard = lock(&self.on_cancel);
            std::mem::take(&mut *guard)
        };
        for cb in callbacks {
            cb();
        }
    }
}

/// Listener invoked when the backend finishes downloading an update (`update-downloaded`).
pub type UpdateDownloadedListener = Arc<dyn Fn() + Send + Sync>;

/// Platform updater SDK backend (electron-updater / Squirrel.Mac / AppImage / Linux DEB/RPM).
pub trait UpdaterBackend: Send + Sync {
    /// Check the update feed.
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError>;
    /// Download the update; `token` is cancelled on service disposal.
    fn download_update(&self, token: &CancellationToken) -> Result<(), AppUpdateDriverError>;
    /// Launch the downloaded installer and quit/restart.
    fn quit_and_install(&self) -> bool;
    /// Detailed restart/install handoff (preserves `InstallCancelled` / `InstallFailed` for Linux DEB/RPM).
    fn install_update(&self) -> AppUpdateRestartResult {
        if self.quit_and_install() {
            AppUpdateRestartResult::Accepted
        } else {
            AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable)
        }
    }
    /// Detailed install handoff with explicit relaunch control (`relaunch = false` runs swap/install
    /// without spawning a replacement process, used for pre-quit DEB/RPM and quiet-on-quit swaps).
    fn install_update_with_relaunch(&self, relaunch: bool) -> AppUpdateRestartResult {
        if relaunch {
            self.install_update()
        } else if self.quit_and_install() {
            AppUpdateRestartResult::Accepted
        } else {
            AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable)
        }
    }
    /// Optional Squirrel.Mac loopback proxy feed URL.
    fn feed_url(&self) -> Option<String> {
        None
    }
    /// Attach or detach the download-progress listener.
    fn set_progress_listener(&self, _listener: Option<ProgressListener>) {}
    /// Attach or detach the `update-downloaded` event listener.
    fn set_update_downloaded_listener(&self, _listener: Option<UpdateDownloadedListener>) {}
    /// Apply Aiden's default updater configuration.
    fn configure(&self, config: &mut ConfigurableAppUpdater) {
        configure_app_updater(config);
    }
}

/// Release closure returned by `register_loopback_port`.
pub type LoopbackPortRelease = Box<dyn FnOnce() + Send>;

/// The production `register_loopback_port`: the feed proxy's port joins Aiden's own loopback ports
/// until released. A feed that is not a loopback `http:` URL registers nothing.
pub fn register_feed_proxy_port(feed_url: &str) -> LoopbackPortRelease {
    let registration = aiden_core::loopback_ports::register_loopback_url_port(feed_url);
    Box::new(move || drop(registration))
}

/// Dependencies for [`AppUpdateService`].
pub struct AppUpdateServiceDeps {
    /// Build/platform eligibility environment.
    pub environment: AppUpdaterEnvironment,
    /// Lazy SDK loader: invoked at most once, only when a check needs it.
    pub load_backend: Arc<dyn Fn() -> Arc<dyn UpdaterBackend> + Send + Sync>,
    /// Present a manual-check dialog.
    pub show_dialog: Arc<dyn Fn(UpdaterDialog) + Send + Sync>,
    /// Register a Squirrel.Mac loopback proxy port as Aiden's own until released.
    pub register_loopback_port: Arc<dyn Fn(&str) -> LoopbackPortRelease + Send + Sync>,
}

struct BackendDriver {
    backend: Arc<dyn UpdaterBackend>,
    active_token: Arc<Mutex<Option<CancellationToken>>>,
}

impl AppUpdateDriver for BackendDriver {
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        self.backend.check_for_updates()
    }

    fn download_update(&self) -> Result<(), AppUpdateDriverError> {
        let token = CancellationToken::new();
        *lock(&self.active_token) = Some(token.clone());
        let result = self.backend.download_update(&token);
        *lock(&self.active_token) = None;
        result
    }
}

struct LoadedState {
    backend: Arc<dyn UpdaterBackend>,
    controller: AppUpdateController,
}

struct ServiceInner {
    deps: AppUpdateServiceDeps,
    is_root: AtomicBool,
    app_version: Mutex<Option<String>>,
    started: AtomicBool,
    disposed: AtomicBool,
    manual_pending: AtomicBool,
    retry_attempt: AtomicU32,
    retry_delays_override: Mutex<Option<Vec<u64>>>,
    retry_generation: AtomicU64,
    retry_stop: Mutex<Option<Sender<()>>>,
    loaded: Mutex<Option<LoadedState>>,
    listeners: Arc<Mutex<Vec<(u64, SnapshotListener)>>>,
    next_listener: AtomicU64,
    active_token: Arc<Mutex<Option<CancellationToken>>>,
    loopback_release: Mutex<Option<LoopbackPortRelease>>,
    /// Active service-level check operation (wraps the controller check so dialogs run before completion).
    in_flight: Mutex<Option<Pending<AppUpdateCheckResult>>>,
    /// Stop signal senders for background cadence and retry timers (dropping wakes them immediately).
    timer_stops: Mutex<Vec<Sender<()>>>,
}

/// Full update service (`AppUpdateService` of `main/services/app-updater.ts`).
#[derive(Clone)]
pub struct AppUpdateService {
    inner: Arc<ServiceInner>,
}

impl std::fmt::Debug for AppUpdateService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppUpdateService")
            .field("disposed", &self.inner.disposed.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

fn immediate(outcome: AppUpdateCheckOutcome) -> Pending<AppUpdateCheckResult> {
    let controller = AppUpdateController::new(Box::new(NoopDriver));
    controller.dispose();
    if outcome == AppUpdateCheckOutcome::Unavailable {
        return controller.check_now();
    }
    let (pending, setter) = Pending::pair();
    setter.complete(AppUpdateCheckResult { outcome });
    pending
}

struct NoopDriver;
impl AppUpdateDriver for NoopDriver {
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        Ok(None)
    }
    fn download_update(&self) -> Result<(), AppUpdateDriverError> {
        Ok(())
    }
}

impl AppUpdateService {
    /// Construct the service without loading the updater SDK.
    pub fn new(deps: AppUpdateServiceDeps) -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                deps,
                is_root: AtomicBool::new(false),
                app_version: Mutex::new(None),
                started: AtomicBool::new(false),
                disposed: AtomicBool::new(false),
                manual_pending: AtomicBool::new(false),
                retry_attempt: AtomicU32::new(0),
                retry_delays_override: Mutex::new(None),
                retry_generation: AtomicU64::new(0),
                retry_stop: Mutex::new(None),
                loaded: Mutex::new(None),
                listeners: Arc::default(),
                next_listener: AtomicU64::new(0),
                active_token: Arc::new(Mutex::new(None)),
                loopback_release: Mutex::new(None),
                in_flight: Mutex::new(None),
                timer_stops: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Record whether the current process is running as root (`uid == 0`), matching TS
    /// `appUpdateInstallNeedsPassword` (`linuxPackageUpdateKind() !== null && uid !== 0 && supportsAppUpdates()`).
    pub fn with_running_as_root(self, is_root: bool) -> Self {
        self.inner.is_root.store(is_root, Ordering::SeqCst);
        self
    }

    /// Record the running application version for TS manual "up to date" dialog copy.
    pub fn with_app_version(self, version: impl Into<String>) -> Self {
        let v = version.into();
        if !v.is_empty() {
            *lock(&self.inner.app_version) = Some(v);
        }
        self
    }

    /// Capabilities exposed to Settings → About.
    pub fn capabilities(&self) -> UpdateCapabilities {
        let env = &self.inner.deps.environment;
        let app_updates = should_enable_app_updates(env);
        let is_root = self.inner.is_root.load(Ordering::SeqCst);
        UpdateCapabilities {
            platform: env.platform,
            app_updates,
            app_update_needs_password: app_updates && env.linux_package_eligible && !is_root,
        }
    }

    /// Current update snapshot.
    pub fn snapshot(&self) -> AppUpdateSnapshot {
        let guard = lock(&self.inner.loaded);
        guard.as_ref().map_or(IDLE_APP_UPDATE_SNAPSHOT, |s| s.controller.snapshot())
    }

    /// Observe every snapshot transition, including checks started after subscribing.
    pub fn subscribe(&self, listener: SnapshotListener) -> Unsubscribe {
        let id = self.inner.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.listeners).push((id, listener));
        Unsubscribe::from_parts(id, Arc::clone(&self.inner.listeners))
    }

    /// Start background update checks on the production cadence (15 s initial delay, 6 h interval).
    /// Does not load the updater backend eagerly; no-op when disposed or ineligible.
    pub fn start(&self) {
        self.start_with_schedule(
            Duration::from_millis(INITIAL_CHECK_DELAY_MS),
            Duration::from_millis(CHECK_INTERVAL_MS),
        );
    }

    /// Start background update checks with explicit delays (used by [`Self::start`] and tests).
    /// Never loads the updater backend until the timer actually fires.
    pub fn start_with_schedule(&self, initial_delay: Duration, interval: Duration) {
        if self.inner.disposed.load(Ordering::SeqCst) || !should_enable_app_updates(&self.inner.deps.environment) {
            return;
        }
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        lock(&self.inner.timer_stops).push(stop_tx);
        let service = self.clone();
        drop(std::thread::Builder::new().name("aiden-app-update-schedule".to_owned()).spawn(move || {
            match stop_rx.recv_timeout(initial_delay) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            loop {
                if service.inner.disposed.load(Ordering::SeqCst) {
                    return;
                }
                let _ = service.check_now(false);
                match stop_rx.recv_timeout(interval) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }));
    }

    /// Override bounded retry delays (in ms) for deterministic retry-cancellation tests.
    pub fn with_retry_delays(self, delays_ms: Vec<u64>) -> Self {
        *lock(&self.inner.retry_delays_override) = Some(delays_ms);
        self
    }

    /// Next bounded retry delay in ms for the current retry attempt, advancing the counter.
    pub fn next_retry_delay_ms(&self) -> Option<u64> {
        let attempt = self.inner.retry_attempt.fetch_add(1, Ordering::SeqCst);
        if let Some(custom) = lock(&self.inner.retry_delays_override).as_ref() {
            return custom.get(attempt as usize).copied();
        }
        app_update_retry_delay(i64::from(attempt))
    }

    /// Reset automatic retry backoff after a successful check or manual retry.
    pub fn reset_retry_backoff(&self) {
        self.inner.retry_attempt.store(0, Ordering::SeqCst);
    }

    fn cancel_pending_retry(&self) {
        self.inner.retry_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(stop_tx) = lock(&self.inner.retry_stop).take() {
            let _sent = stop_tx.send(());
        }
    }

    fn schedule_retry_if_started(&self) {
        if self.inner.disposed.load(Ordering::SeqCst) || !self.inner.started.load(Ordering::SeqCst) {
            return;
        }
        let Some(delay_ms) = self.next_retry_delay_ms() else {
            return;
        };
        self.cancel_pending_retry();
        let my_gen = self.inner.retry_generation.load(Ordering::SeqCst);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        *lock(&self.inner.retry_stop) = Some(stop_tx);
        let service = self.clone();
        drop(std::thread::Builder::new().name("aiden-app-update-retry".to_owned()).spawn(move || {
            if matches!(stop_rx.recv_timeout(Duration::from_millis(delay_ms)), Err(RecvTimeoutError::Timeout))
                && !service.inner.disposed.load(Ordering::SeqCst)
                && service.inner.retry_generation.load(Ordering::SeqCst) == my_gen
            {
                let _ = service.check_now(false);
            }
        }));
    }

    fn notify_service_listeners(inner: &Arc<ServiceInner>, snapshot: &AppUpdateSnapshot) {
        if inner.disposed.load(Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<SnapshotListener> =
            lock(&inner.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            let call = std::panic::AssertUnwindSafe(|| listener(snapshot));
            let _ignored = std::panic::catch_unwind(call);
        }
    }

    fn ensure_loaded(&self) -> Option<(Arc<dyn UpdaterBackend>, AppUpdateController)> {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return None;
        }
        let mut guard = lock(&self.inner.loaded);
        if let Some(state) = guard.as_ref() {
            return Some((Arc::clone(&state.backend), state.controller.clone()));
        }
        let backend = (self.inner.deps.load_backend)();
        let mut config = ConfigurableAppUpdater {
            auto_download: true,
            auto_install_on_app_quit: false,
            allow_downgrade: true,
            allow_prerelease: true,
            disable_differential_download: false,
            full_changelog: true,
        };
        backend.configure(&mut config);
        let controller = AppUpdateController::new(Box::new(BackendDriver {
            backend: Arc::clone(&backend),
            active_token: Arc::clone(&self.inner.active_token),
        }));
        let inner_for_sub = Arc::clone(&self.inner);
        let _sub = controller.subscribe(Arc::new(move |snap| {
            Self::notify_service_listeners(&inner_for_sub, snap);
        }));
        let ctrl_for_progress = controller.clone();
        backend.set_progress_listener(Some(Arc::new(move |percent, transferred, total| {
            let _ = ctrl_for_progress.record_download_progress(percent, transferred, total);
        })));
        let service_for_downloaded = self.clone();
        backend.set_update_downloaded_listener(Some(Arc::new(move || {
            if service_for_downloaded.inner.deps.environment.platform == Platform::MacOs {
                service_for_downloaded.on_update_downloaded();
            }
        })));
        *guard = Some(LoadedState { backend: Arc::clone(&backend), controller: controller.clone() });
        Some((backend, controller))
    }

    /// Sender-scoped retry entry point (`app:checkForUpdates` in `main/index.ts`).
    pub fn check_now_from_sender(
        &self,
        sender_id: u64,
        main_window_id: u64,
    ) -> Result<Pending<AppUpdateCheckResult>, &'static str> {
        if sender_id != main_window_id {
            return Err("Only the main window can check for updates.");
        }
        Ok(self.check_now(false))
    }

    /// Run or coalesce an update check. When `manual` is true during an in-flight background
    /// check, the manual dialog is shown once when that check settles.
    pub fn check_now(&self, manual: bool) -> Pending<AppUpdateCheckResult> {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return immediate(AppUpdateCheckOutcome::Unavailable);
        }
        if !should_enable_app_updates(&self.inner.deps.environment) {
            if manual {
                let notice = unavailable_notice(self.inner.deps.environment.platform);
                (self.inner.deps.show_dialog)(UpdaterDialog {
                    title: notice.title.to_owned(),
                    message: notice.message.to_owned(),
                });
            }
            return immediate(AppUpdateCheckOutcome::Unavailable);
        }
        // Any new check cancels a previously scheduled automatic retry timer (`app-updater.ts:367`).
        self.cancel_pending_retry();
        if manual {
            self.inner.manual_pending.store(true, Ordering::SeqCst);
        }
        {
            let guard = lock(&self.inner.in_flight);
            if let Some(existing) = guard.as_ref() {
                return existing.clone();
            }
        }
        let Some((_backend, controller)) = self.ensure_loaded() else {
            return immediate(AppUpdateCheckOutcome::Unavailable);
        };
        let (pending, setter) = Pending::pair();
        *lock(&self.inner.in_flight) = Some(pending.clone());
        let op = controller.check_now();
        let service = self.clone();
        let spawned = std::thread::Builder::new().name("aiden-app-update-service".to_owned()).spawn(move || {
            let result = op.wait();
            let disposed = service.inner.disposed.load(Ordering::SeqCst);
            let show_manual = service.inner.manual_pending.swap(false, Ordering::SeqCst);
            let final_result = if disposed {
                AppUpdateCheckResult { outcome: AppUpdateCheckOutcome::Unavailable }
            } else {
                if result.outcome == AppUpdateCheckOutcome::Ready || result.outcome == AppUpdateCheckOutcome::UpToDate {
                    service.cancel_pending_retry();
                    service.inner.retry_attempt.store(0, Ordering::SeqCst);
                }
                if show_manual {
                    service.show_manual_result(result.outcome);
                }
                if result.outcome == AppUpdateCheckOutcome::Failed {
                    service.schedule_retry_if_started();
                }
                result
            };
            *lock(&service.inner.in_flight) = None;
            setter.complete(final_result);
        });
        if spawned.is_err() {
            *lock(&self.inner.in_flight) = None;
            return immediate(AppUpdateCheckOutcome::Unavailable);
        }
        pending
    }

    fn show_manual_result(&self, outcome: AppUpdateCheckOutcome) {
        let snapshot = self.snapshot();
        match outcome {
            AppUpdateCheckOutcome::UpToDate => {
                let message = match lock(&self.inner.app_version).as_deref() {
                    Some(version) => format!("You\u{2019}re using the latest version ({version})."),
                    None => "You already have the latest version of Aiden Agent.".to_owned(),
                };
                (self.inner.deps.show_dialog)(UpdaterDialog { title: "Aiden Agent is up to date".to_owned(), message });
            }
            AppUpdateCheckOutcome::Ready => {
                let head = match &snapshot {
                    AppUpdateSnapshot::Ready { version } => {
                        format!("Aiden Agent {version} downloaded successfully.")
                    }
                    _ => "The Aiden Agent update downloaded successfully.".to_owned(),
                };
                let detail = if self.inner.deps.environment.linux_package_eligible {
                    "Use Update and restart in Aiden. Linux asks for your password to install it."
                } else {
                    "Use Update and restart in Aiden, or quit normally to finish installing."
                };
                (self.inner.deps.show_dialog)(UpdaterDialog {
                    title: "Update ready".to_owned(),
                    message: format!("{head} {detail}"),
                });
            }
            AppUpdateCheckOutcome::Failed => {
                let download_failed =
                    matches!(snapshot, AppUpdateSnapshot::Error { error: AppUpdateErrorKind::DownloadFailed, .. });
                let title = if download_failed {
                    "Couldn\u{2019}t download the update"
                } else {
                    "Couldn\u{2019}t check for updates"
                };
                let body = if download_failed {
                    "Aiden Agent couldn\u{2019}t finish downloading the update."
                } else {
                    "Aiden Agent couldn\u{2019}t reach its update feed."
                };
                (self.inner.deps.show_dialog)(UpdaterDialog {
                    title: title.to_owned(),
                    message: format!(
                        "{body} Check your internet connection and try again from Settings \u{2192} Storage & About \u{2192} About."
                    ),
                });
            }
            AppUpdateCheckOutcome::Unavailable => {}
        }
    }

    /// Record Squirrel.Mac's `update-downloaded` event: holds the loopback proxy feed URL as
    /// Aiden's own port until a repeat event replaces it or [`Self::dispose`] releases it.
    pub fn on_update_downloaded(&self) {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return;
        }
        let feed_url = {
            let guard = lock(&self.inner.loaded);
            guard.as_ref().and_then(|s| s.backend.feed_url())
        };
        let Some(url) = feed_url.filter(|u| !u.is_empty()) else {
            return;
        };
        let previous = lock(&self.inner.loopback_release).take();
        if let Some(release) = previous {
            release();
        }
        let release = (self.inner.deps.register_loopback_port)(&url);
        *lock(&self.inner.loopback_release) = Some(release);
    }

    /// Whether a completed installer is ready for protected shutdown handoff.
    pub fn can_install_downloaded_update(&self) -> bool {
        if !should_enable_app_updates(&self.inner.deps.environment) {
            return false;
        }
        let guard = lock(&self.inner.loaded);
        guard.as_ref().is_some_and(|s| s.controller.can_install_downloaded_update())
    }

    /// Install the ready update with explicit relaunch control, clearing `Ready` on success so
    /// UI surfaces do not stay latched in a stale ready state.
    pub fn install_update_with_relaunch(&self, relaunch: bool) -> AppUpdateRestartResult {
        if !should_enable_app_updates(&self.inner.deps.environment) {
            return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
        }
        let (backend, controller) = {
            let guard = lock(&self.inner.loaded);
            match guard.as_ref() {
                Some(state) if state.controller.can_install_downloaded_update() => {
                    (Arc::clone(&state.backend), state.controller.clone())
                }
                _ => return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::NotReady),
            }
        };
        let result = backend.install_update_with_relaunch(relaunch);
        if result == AppUpdateRestartResult::Accepted {
            controller.clear_ready_after_install();
        }
        result
    }

    /// Install the ready update and return the detailed restart outcome (including `InstallCancelled`
    /// and `InstallFailed` for Linux DEB/RPM `pkexec` installs).
    pub fn restart_to_update(&self) -> AppUpdateRestartResult {
        self.install_update_with_relaunch(true)
    }

    /// Launch the completed installer after protected shutdown cleanup.
    pub fn install_downloaded_update_and_restart(&self) -> bool {
        if !self.can_install_downloaded_update() {
            return false;
        }
        let (backend, controller) = {
            let guard = lock(&self.inner.loaded);
            match guard.as_ref() {
                Some(state) if state.controller.can_install_downloaded_update() => {
                    (Arc::clone(&state.backend), state.controller.clone())
                }
                _ => return false,
            }
        };
        let ok = backend.quit_and_install();
        if ok {
            controller.clear_ready_after_install();
        }
        ok
    }

    /// Install a completed macOS/AppImage update without relaunching (ordinary quit handoff).
    pub fn install_downloaded_update_without_relaunch(&self) -> bool {
        self.install_update_with_relaunch(false) == AppUpdateRestartResult::Accepted
    }

    /// Dispose the service: stops future checks and timers, cancels any active download, detaches
    /// listeners, releases the loopback proxy port hold, and suppresses late dialogs while
    /// preserving a completed installer for protected shutdown.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        self.inner.started.store(false, Ordering::SeqCst);
        self.inner.manual_pending.store(false, Ordering::SeqCst);
        // Dropping every stop sender wakes background schedule/retry threads immediately.
        self.cancel_pending_retry();
        lock(&self.inner.timer_stops).clear();
        lock(&self.inner.listeners).clear();
        if let Some(token) = lock(&self.inner.active_token).clone() {
            token.cancel();
        }
        if let Some(release) = lock(&self.inner.loopback_release).take() {
            release();
        }
        let loaded = {
            let guard = lock(&self.inner.loaded);
            guard.as_ref().map(|s| (Arc::clone(&s.backend), s.controller.clone()))
        };
        if let Some((backend, controller)) = loaded {
            backend.set_progress_listener(None);
            backend.set_update_downloaded_listener(None);
            controller.dispose();
        }
    }
}

/// Protected shutdown sequence (`runShutdownAndQuit` in `main/index.ts`):
/// cleanup application -> settle scheduled runs -> launch downloaded installer (if ready).
pub fn run_protected_update_shutdown(
    cleanup: impl FnOnce(),
    settle: impl FnOnce(),
    service: &AppUpdateService,
) -> bool {
    cleanup();
    settle();
    service.install_downloaded_update_and_restart()
}
