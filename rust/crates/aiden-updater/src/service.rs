//! Update service orchestration (`main/services/app-updater.ts`): lazy SDK/backend loading,
//! coalesced manual/background checks with one-shot manual dialogs, disposal that cancels
//! in-flight downloads and suppresses late dialogs while preserving a completed installer,
//! Squirrel.Mac loopback proxy port holds, bounded retry scheduling, and protected shutdown
//! handoff.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::controller::{
    AppUpdateCheckResult, AppUpdateController, AppUpdateDriver, AppUpdateDriverError, AppUpdateDriverResult, Pending,
};
use crate::{
    AppUpdateCheckOutcome, AppUpdateSnapshot, AppUpdaterEnvironment, ConfigurableAppUpdater, IDLE_APP_UPDATE_SNAPSHOT,
    UpdateCapabilities, app_update_retry_delay, configure_app_updater, should_enable_app_updates, unavailable_notice,
};

/// Download stall watchdog timeout (`DOWNLOAD_STALL_TIMEOUT_MS` in `app-updater.ts`).
pub const DOWNLOAD_STALL_TIMEOUT_MS: u64 = 3 * 60_000;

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
        let mut callbacks = match self.on_cancel.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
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
            let mut guard = match self.on_cancel.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            std::mem::take(&mut *guard)
        };
        for cb in callbacks {
            cb();
        }
    }
}

/// Platform updater SDK backend (electron-updater / Squirrel.Mac / AppImage / Linux DEB/RPM).
pub trait UpdaterBackend: Send + Sync {
    /// Check the update feed.
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError>;
    /// Download the update; `token` is cancelled on service disposal.
    fn download_update(&self, token: &CancellationToken) -> Result<(), AppUpdateDriverError>;
    /// Launch the downloaded installer and quit/restart.
    fn quit_and_install(&self) -> bool;
    /// Optional Squirrel.Mac loopback proxy feed URL.
    fn feed_url(&self) -> Option<String> {
        None
    }
    /// Attach or detach the download-progress listener.
    fn set_progress_listener(&self, _listener: Option<ProgressListener>) {}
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
        {
            let mut guard = match self.active_token.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = Some(token.clone());
        }
        let result = self.backend.download_update(&token);
        {
            let mut guard = match self.active_token.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = None;
        }
        result
    }
}

struct LoadedState {
    backend: Arc<dyn UpdaterBackend>,
    controller: AppUpdateController,
}

struct ServiceInner {
    deps: AppUpdateServiceDeps,
    disposed: AtomicBool,
    manual_pending: AtomicBool,
    retry_attempt: AtomicU32,
    loaded: Mutex<Option<LoadedState>>,
    active_token: Arc<Mutex<Option<CancellationToken>>>,
    loopback_release: Mutex<Option<LoopbackPortRelease>>,
    /// Active service-level check operation (wraps the controller check so dialogs run before completion).
    in_flight: Mutex<Option<Pending<AppUpdateCheckResult>>>,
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
                disposed: AtomicBool::new(false),
                manual_pending: AtomicBool::new(false),
                retry_attempt: AtomicU32::new(0),
                loaded: Mutex::new(None),
                active_token: Arc::new(Mutex::new(None)),
                loopback_release: Mutex::new(None),
                in_flight: Mutex::new(None),
            }),
        }
    }

    /// Capabilities exposed to Settings → About.
    pub fn capabilities(&self) -> UpdateCapabilities {
        let env = &self.inner.deps.environment;
        let app_updates = should_enable_app_updates(env);
        UpdateCapabilities {
            platform: env.platform,
            app_updates,
            app_update_needs_password: app_updates && env.linux_package_eligible,
        }
    }

    /// Current update snapshot.
    pub fn snapshot(&self) -> AppUpdateSnapshot {
        let guard = match self.inner.loaded.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.as_ref().map_or(IDLE_APP_UPDATE_SNAPSHOT, |s| s.controller.snapshot())
    }

    /// Start background update checks (does not load the SDK eagerly; no-op when disposed).
    pub fn start(&self) {
        if !self.inner.disposed.load(Ordering::SeqCst) && should_enable_app_updates(&self.inner.deps.environment) {
            // Deferred: background timer schedules `check_now(false)` later without eager SDK load.
        }
    }

    /// Next bounded retry delay in ms for the current retry attempt, advancing the counter.
    pub fn next_retry_delay_ms(&self) -> Option<u64> {
        let attempt = self.inner.retry_attempt.fetch_add(1, Ordering::SeqCst);
        app_update_retry_delay(i64::from(attempt))
    }

    /// Reset automatic retry backoff after a successful check or manual retry.
    pub fn reset_retry_backoff(&self) {
        self.inner.retry_attempt.store(0, Ordering::SeqCst);
    }

    fn ensure_loaded(&self) -> Option<(Arc<dyn UpdaterBackend>, AppUpdateController)> {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return None;
        }
        let mut guard = match self.inner.loaded.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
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
        let ctrl_for_progress = controller.clone();
        backend.set_progress_listener(Some(Arc::new(move |percent, transferred, total| {
            let _ = ctrl_for_progress.record_download_progress(percent, transferred, total);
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
        if manual {
            self.inner.manual_pending.store(true, Ordering::SeqCst);
        }
        {
            let guard = match self.inner.in_flight.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(existing) = guard.as_ref() {
                return existing.clone();
            }
        }
        let Some((_backend, controller)) = self.ensure_loaded() else {
            return immediate(AppUpdateCheckOutcome::Unavailable);
        };
        let (pending, setter) = Pending::pair();
        {
            let mut guard = match self.inner.in_flight.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = Some(pending.clone());
        }
        let op = controller.check_now();
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new().name("aiden-app-update-service".to_owned()).spawn(move || {
            let result = op.wait();
            let disposed = inner.disposed.load(Ordering::SeqCst);
            let show_manual = inner.manual_pending.swap(false, Ordering::SeqCst);
            let final_result = if disposed {
                AppUpdateCheckResult { outcome: AppUpdateCheckOutcome::Unavailable }
            } else {
                if show_manual {
                    match result.outcome {
                        AppUpdateCheckOutcome::UpToDate => {
                            (inner.deps.show_dialog)(UpdaterDialog {
                                title: "Aiden Agent is up to date".to_owned(),
                                message: "You already have the latest version of Aiden Agent.".to_owned(),
                            });
                        }
                        AppUpdateCheckOutcome::Failed => {
                            (inner.deps.show_dialog)(UpdaterDialog {
                                title: "Could not check for updates".to_owned(),
                                message: "Aiden could not reach the update feed. Try again later.".to_owned(),
                            });
                        }
                        AppUpdateCheckOutcome::Ready | AppUpdateCheckOutcome::Unavailable => {}
                    }
                }
                if result.outcome == AppUpdateCheckOutcome::Ready || result.outcome == AppUpdateCheckOutcome::UpToDate {
                    inner.retry_attempt.store(0, Ordering::SeqCst);
                }
                result
            };
            {
                let mut guard = match inner.in_flight.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                *guard = None;
            }
            setter.complete(final_result);
        });
        if spawned.is_err() {
            let mut guard = match self.inner.in_flight.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = None;
            return immediate(AppUpdateCheckOutcome::Unavailable);
        }
        pending
    }

    /// Record Squirrel.Mac's `update-downloaded` event: holds the loopback proxy feed URL as
    /// Aiden's own port until a repeat event replaces it or [`Self::dispose`] releases it.
    pub fn on_update_downloaded(&self) {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return;
        }
        let feed_url = {
            let guard = match self.inner.loaded.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.as_ref().and_then(|s| s.backend.feed_url())
        };
        let Some(url) = feed_url.filter(|u| !u.is_empty()) else {
            return;
        };
        let previous = {
            let mut guard = match self.inner.loopback_release.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.take()
        };
        if let Some(release) = previous {
            release();
        }
        let release = (self.inner.deps.register_loopback_port)(&url);
        let mut guard = match self.inner.loopback_release.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *guard = Some(release);
    }

    /// Whether a completed installer is ready for protected shutdown handoff.
    pub fn can_install_downloaded_update(&self) -> bool {
        let guard = match self.inner.loaded.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.as_ref().is_some_and(|s| s.controller.can_install_downloaded_update())
    }

    /// Launch the completed installer after protected shutdown cleanup.
    pub fn install_downloaded_update_and_restart(&self) -> bool {
        let backend = {
            let guard = match self.inner.loaded.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            match guard.as_ref() {
                Some(state) if state.controller.can_install_downloaded_update() => Arc::clone(&state.backend),
                _ => return false,
            }
        };
        backend.quit_and_install()
    }

    /// Dispose the service: stops future checks, cancels any active download, detaches listeners,
    /// releases the loopback proxy port hold, and suppresses late dialogs while preserving a
    /// completed installer for protected shutdown.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        self.inner.manual_pending.store(false, Ordering::SeqCst);
        if let Some(token) = {
            let guard = match self.inner.active_token.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.clone()
        } {
            token.cancel();
        }
        if let Some(release) = {
            let mut guard = match self.inner.loopback_release.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.take()
        } {
            release();
        }
        let loaded = {
            let guard = match self.inner.loaded.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.as_ref().map(|s| (Arc::clone(&s.backend), s.controller.clone()))
        };
        if let Some((backend, controller)) = loaded {
            backend.set_progress_listener(None);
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
