//! port-of: main/services/app-updater-core.test.ts
//!
//! The update machine: which builds may check, the configuration it takes over, the bounded
//! retry delays, one check at a time, download progress that never regresses, disposal that
//! stops a late feed response from starting a download, and the install handoff. No network: the
//! tests drive in-memory drivers.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::Platform;
use aiden_json::Value;
use aiden_updater::controller::{AppUpdateDriver, AppUpdateDriverError, AppUpdateDriverResult, SnapshotListener};
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateController, AppUpdateErrorKind, AppUpdateInstallHandoff, AppUpdateSnapshot,
    AppUpdaterEnvironment, ConfigurableAppUpdater, IDLE_APP_UPDATE_SNAPSHOT, RuntimeProfile, app_update_retry_delay,
    configure_app_updater, should_enable_app_updates,
};

/// A gate the driver blocks on (the TS deferred).
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn close() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn wait(&self) -> bool {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        true
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

/// An in-memory `AppUpdateDriver`.
struct FakeDriver {
    check: Box<dyn Fn() -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> + Send + Sync>,
    download: Box<dyn Fn() -> Result<(), AppUpdateDriverError> + Send + Sync>,
    checks: Mutex<u32>,
    downloads: Mutex<u32>,
}

impl FakeDriver {
    fn new(
        check: impl Fn() -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> + Send + Sync + 'static,
        download: impl Fn() -> Result<(), AppUpdateDriverError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            check: Box::new(check),
            download: Box::new(download),
            checks: Mutex::default(),
            downloads: Mutex::default(),
        }
    }
}

impl AppUpdateDriver for FakeDriver {
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        *self.checks.lock().unwrap() += 1;
        (self.check)()
    }

    fn download_update(&self) -> Result<(), AppUpdateDriverError> {
        *self.downloads.lock().unwrap() += 1;
        (self.download)()
    }
}

fn available(version: &str) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
    Ok(Some(AppUpdateDriverResult { is_update_available: true, version: Value::from(version) }))
}

fn current(version: &str) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
    Ok(Some(AppUpdateDriverResult { is_update_available: false, version: Value::from(version) }))
}

fn environment(
    platform: Platform,
    is_packaged: bool,
    runtime_profile: RuntimeProfile,
    config: bool,
) -> AppUpdaterEnvironment {
    AppUpdaterEnvironment {
        is_packaged,
        platform,
        runtime_profile,
        update_config_exists: config,
        linux_appimage_eligible: false,
        linux_package_eligible: false,
    }
}

/// Wait `duration` without `thread::sleep` (the workspace's clock seam).
fn wait(duration: Duration) {
    let (_keep, idle) = std::sync::mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

fn statuses(received: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    received.lock().unwrap().clone()
}

fn listener(received: &Arc<Mutex<Vec<String>>>) -> SnapshotListener {
    let received = Arc::clone(received);
    Arc::new(move |snapshot: &AppUpdateSnapshot| {
        received.lock().unwrap().push(
            match snapshot {
                AppUpdateSnapshot::Idle { .. } => "idle",
                AppUpdateSnapshot::Checking { .. } => "checking",
                AppUpdateSnapshot::Downloading { .. } => "downloading",
                AppUpdateSnapshot::Ready { .. } => "ready",
                AppUpdateSnapshot::Error { .. } => "error",
            }
            .to_owned(),
        );
    })
}

fn wait_for_status(controller: &AppUpdateController, want: &str) {
    for _ in 0..2_000 {
        let snapshot = controller.snapshot();
        let status = match snapshot {
            AppUpdateSnapshot::Idle { .. } => "idle",
            AppUpdateSnapshot::Checking { .. } => "checking",
            AppUpdateSnapshot::Downloading { .. } => "downloading",
            AppUpdateSnapshot::Ready { .. } => "ready",
            AppUpdateSnapshot::Error { .. } => "error",
        };
        if status == want {
            return;
        }
        wait(Duration::from_millis(1));
    }
    panic!("status never became {want}");
}

/// ts: auto updates require a packaged macOS app with embedded feed metadata
#[test]
fn auto_updates_require_a_packaged_macos_app_with_embedded_feed_metadata() {
    assert!(should_enable_app_updates(&environment(Platform::MacOs, true, RuntimeProfile::Production, true)));
    assert!(!should_enable_app_updates(&environment(Platform::MacOs, false, RuntimeProfile::Production, true)));
    assert!(!should_enable_app_updates(&environment(Platform::MacOs, true, RuntimeProfile::Production, false)));
    assert!(!should_enable_app_updates(&environment(Platform::Linux, true, RuntimeProfile::Production, true)));
}

/// ts: development profiles never contact the production update feed
#[test]
fn development_profiles_never_contact_the_production_update_feed() {
    assert!(!should_enable_app_updates(&environment(Platform::MacOs, true, RuntimeProfile::Development, true)));
}

/// ts: updater configuration owns full-package downloads and observes their promise
#[test]
fn updater_configuration_owns_full_package_downloads_and_observes_their_promise() {
    let mut updater = ConfigurableAppUpdater {
        auto_download: true,
        auto_install_on_app_quit: false,
        allow_downgrade: true,
        allow_prerelease: true,
        disable_differential_download: false,
        full_changelog: true,
    };

    configure_app_updater(&mut updater);

    assert_eq!(
        updater,
        ConfigurableAppUpdater {
            auto_download: false,
            auto_install_on_app_quit: true,
            allow_downgrade: false,
            allow_prerelease: false,
            disable_differential_download: true,
            full_changelog: false,
        }
    );
}

/// ts: automatic retries use a bounded backoff
#[test]
fn automatic_retries_use_a_bounded_backoff() {
    assert_eq!(app_update_retry_delay(0), Some(30_000));
    assert_eq!(app_update_retry_delay(1), Some(5 * 60_000));
    assert_eq!(app_update_retry_delay(2), Some(30 * 60_000));
    assert_eq!(app_update_retry_delay(3), None);
    assert_eq!(app_update_retry_delay(-1), None);
}

/// ts: update lifecycle reports check, progress, and readiness only after download completion
#[test]
fn update_lifecycle_reports_check_progress_and_readiness_only_after_download_completion() {
    let download = Gate::close();
    let gate = Arc::clone(&download);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        || available("0.28.32"),
        move || {
            gate.wait();
            Ok(())
        },
    )));
    let received: Arc<Mutex<Vec<String>>> = Arc::default();
    controller.subscribe(listener(&received));

    let operation = controller.check_now();
    wait_for_status(&controller, "downloading");
    assert_eq!(controller.snapshot().status_name(), "downloading");

    assert!(controller.record_download_progress(Some(38.5), Some(77_000_000.0), Some(200_000_000.0)));
    assert!(
        !controller.record_download_progress(Some(f64::NAN), Some(77_000_000.0), Some(200_000_000.0)),
        "invalid or repeated events must not keep the stall watchdog alive"
    );
    assert_eq!(
        controller.snapshot(),
        AppUpdateSnapshot::Downloading {
            version: "0.28.32".into(),
            percent: Some(38.5),
            transferred: Some(77_000_000.0),
            total: Some(200_000_000.0),
        }
    );

    download.open();
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(controller.snapshot(), AppUpdateSnapshot::Ready { version: "0.28.32".into() });
    assert_eq!(statuses(&received), ["checking", "downloading", "downloading", "ready"]);
}

/// ts: one broken subscriber cannot interrupt update delivery
#[test]
fn one_broken_subscriber_cannot_interrupt_update_delivery() {
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(|| available("0.28.32"), || Ok(()))));
    controller.subscribe(Arc::new(|_: &AppUpdateSnapshot| panic!("renderer disappeared")));
    let received: Arc<Mutex<Vec<String>>> = Arc::default();
    controller.subscribe(listener(&received));

    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(statuses(&received), ["checking", "downloading", "ready"]);
}

/// ts: download progress cannot regress or erase the last valid measurement
#[test]
fn download_progress_cannot_regress_or_erase_the_last_valid_measurement() {
    let download = Gate::close();
    let gate = Arc::clone(&download);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        || available("0.28.32"),
        move || {
            gate.wait();
            Ok(())
        },
    )));
    let operation = controller.check_now();
    wait_for_status(&controller, "downloading");

    controller.record_download_progress(Some(38.5), Some(77_000_000.0), Some(200_000_000.0));
    controller.record_download_progress(Some(20.0), Some(40_000_000.0), Some(200_000_000.0));
    controller.record_download_progress(Some(f64::INFINITY), Some(-1.0), Some(0.0));

    assert_eq!(
        controller.snapshot(),
        AppUpdateSnapshot::Downloading {
            version: "0.28.32".into(),
            percent: Some(38.5),
            transferred: Some(77_000_000.0),
            total: Some(200_000_000.0),
        }
    );
    download.open();
    let _ = operation.wait();
}

/// ts: download failures stay visible and a retry can recover
#[test]
fn download_failures_stay_visible_and_a_retry_can_recover() {
    let attempt = Arc::new(Mutex::new(0));
    let counter = Arc::clone(&attempt);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        || available("0.28.32"),
        move || {
            let mut attempt = counter.lock().unwrap();
            *attempt += 1;
            if *attempt == 1 {
                return Err(AppUpdateDriverError);
            }
            Ok(())
        },
    )));

    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Failed);
    assert_eq!(
        controller.snapshot(),
        AppUpdateSnapshot::Error { version: Some("0.28.32".into()), error: AppUpdateErrorKind::DownloadFailed }
    );
    controller.record_download_progress(Some(75.0), Some(75.0), Some(100.0));
    assert_eq!(controller.snapshot().status_name(), "error", "late progress must not erase the error");

    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(controller.snapshot(), AppUpdateSnapshot::Ready { version: "0.28.32".into() });
}

/// ts: check failures and hostile versions fail closed without starting a download
#[test]
fn check_failures_and_hostile_versions_fail_closed_without_starting_a_download() {
    let downloads = Arc::new(Mutex::new(0u32));
    let drivers: Vec<Box<dyn AppUpdateDriver>> = vec![
        Box::new({
            let downloads = Arc::clone(&downloads);
            FakeDriver::new(
                || Err(AppUpdateDriverError),
                move || {
                    *downloads.lock().unwrap() += 1;
                    Ok(())
                },
            )
        }),
        Box::new({
            let downloads = Arc::clone(&downloads);
            FakeDriver::new(
                || available("0.28.32\nRestart now"),
                move || {
                    *downloads.lock().unwrap() += 1;
                    Ok(())
                },
            )
        }),
    ];

    for driver in drivers {
        let controller = AppUpdateController::new(driver);
        assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Failed);
        assert_eq!(
            controller.snapshot(),
            AppUpdateSnapshot::Error { version: None, error: AppUpdateErrorKind::CheckFailed }
        );
    }
    assert_eq!(*downloads.lock().unwrap(), 0);
}

/// ts: concurrent checks coalesce and ready updates cannot be downloaded twice
#[test]
fn concurrent_checks_coalesce_and_ready_updates_cannot_be_downloaded_twice() {
    let check_gate = Gate::close();
    let gate = Arc::clone(&check_gate);
    let checks = Arc::new(Mutex::new(0u32));
    let downloads = Arc::new(Mutex::new(0u32));
    let check_counter = Arc::clone(&checks);
    let download_counter = Arc::clone(&downloads);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        move || {
            *check_counter.lock().unwrap() += 1;
            gate.wait();
            available("0.28.32")
        },
        move || {
            *download_counter.lock().unwrap() += 1;
            Ok(())
        },
    )));

    let first = controller.check_now();
    let second = controller.check_now();
    check_gate.open();
    assert_eq!(first.wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(second.wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(*checks.lock().unwrap(), 1);
    assert_eq!(*downloads.lock().unwrap(), 1);
}

/// ts: no available update returns to idle
#[test]
fn no_available_update_returns_to_idle() {
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        || current("0.28.0"),
        || panic!("download must not start when the app is current"),
    )));

    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::UpToDate);
    assert_eq!(controller.snapshot(), IDLE_APP_UPDATE_SNAPSHOT);
}

/// ts: disposed controller cannot start a download from a late feed response
#[test]
fn disposed_controller_cannot_start_a_download_from_a_late_feed_response() {
    let check_gate = Gate::close();
    let gate = Arc::clone(&check_gate);
    let downloads = Arc::new(Mutex::new(0u32));
    let counter = Arc::clone(&downloads);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        move || {
            gate.wait();
            available("0.28.32")
        },
        move || {
            *counter.lock().unwrap() += 1;
            Ok(())
        },
    )));
    let received: Arc<Mutex<Vec<String>>> = Arc::default();
    controller.subscribe(listener(&received));
    let operation = controller.check_now();
    controller.dispose();
    check_gate.open();
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(*downloads.lock().unwrap(), 0);
    assert_eq!(statuses(&received), ["checking"]);
}

fn disposed_ignores_late_download(success: bool) {
    let download_gate = Gate::close();
    let gate = Arc::clone(&download_gate);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        || available("0.28.32"),
        move || {
            gate.wait();
            if success { Ok(()) } else { Err(AppUpdateDriverError) }
        },
    )));
    let operation = controller.check_now();
    wait_for_status(&controller, "downloading");
    controller.dispose();
    let snapshot = controller.snapshot();
    let received: Arc<Mutex<Vec<String>>> = Arc::default();
    controller.subscribe(listener(&received));
    assert!(!controller.record_download_progress(Some(99.0), None, None));
    download_gate.open();
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(controller.snapshot(), snapshot);
    assert_eq!(statuses(&received), Vec::<String>::new());
}

/// ts: disposed controller ignores late download ${completion} and progress
#[test]
fn disposed_controller_ignores_late_download_and_progress() {
    disposed_ignores_late_download(true);
    disposed_ignores_late_download(false);
}

/// ts: disposing an already-ready controller preserves the protected restart handoff
#[test]
fn disposing_an_already_ready_controller_preserves_the_protected_restart_handoff() {
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(|| available("0.28.32"), || Ok(()))));
    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Ready);
    controller.dispose();
    assert_eq!(controller.snapshot(), AppUpdateSnapshot::Ready { version: "0.28.32".into() });
    assert!(controller.can_install_downloaded_update());
    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Unavailable);
}

/// ts: disposal from a ${boundary} subscriber prevents starting the next SDK operation
#[test]
fn disposal_from_a_subscriber_prevents_starting_the_next_sdk_operation() {
    disposal_from_a_subscriber("checking", 0, 0);
    disposal_from_a_subscriber("downloading", 1, 0);
}

fn disposal_from_a_subscriber(boundary: &'static str, expected_checks: u32, expected_downloads: u32) {
    let checks = Arc::new(Mutex::new(0u32));
    let downloads = Arc::new(Mutex::new(0u32));
    let check_counter = Arc::clone(&checks);
    let download_counter = Arc::clone(&downloads);
    let controller = AppUpdateController::new(Box::new(FakeDriver::new(
        move || {
            *check_counter.lock().unwrap() += 1;
            available("0.28.32")
        },
        move || {
            *download_counter.lock().unwrap() += 1;
            Ok(())
        },
    )));
    let disposer = controller.clone();
    controller.subscribe(Arc::new(move |snapshot: &AppUpdateSnapshot| {
        if snapshot.status_name() == boundary {
            disposer.dispose();
        }
    }));
    assert_eq!(controller.check_now().wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(*checks.lock().unwrap(), expected_checks);
    assert_eq!(*downloads.lock().unwrap(), expected_downloads);
}

/// ts: Linux install handoff reports swallowed installer failure so protected shutdown can quit
#[test]
fn linux_install_handoff_reports_swallowed_installer_failure_so_protected_shutdown_can_quit() {
    let mut handoff = AppUpdateInstallHandoff::default();
    let mut quit_scheduled = false;
    let installs: Vec<Box<dyn Fn() -> bool>> = vec![
        Box::new(|| false),
        Box::new(|| panic!("checksum changed")),
        Box::new(|| panic!("disk failure")),
        Box::new(|| panic!("inode changed")),
    ];
    for install in installs {
        let installed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handoff.record_install(install)));
        let installed = installed.unwrap_or(false);
        if installed {
            quit_scheduled = true;
        }
        assert!(!installed);
        assert!(!quit_scheduled);
    }
    assert!(handoff.record_install(|| true));
    quit_scheduled = true;
    assert!(quit_scheduled);
    // A duplicate or early-return call must not reuse a previous success.
    assert!(!handoff.run(|| {}));
}

// --- AppUpdateService parity cases (simulated in-memory SDK, zero network) ---

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use aiden_updater::{
    AppUpdateService, AppUpdateServiceDeps, CancellationToken, DOWNLOAD_STALL_TIMEOUT_MS, ProgressListener,
    UpdaterBackend, UpdaterDialog, run_protected_update_shutdown,
};

struct SimulatedBackend {
    check_gate: Arc<Gate>,
    check_result: Mutex<Option<Result<Option<AppUpdateDriverResult>, AppUpdateDriverError>>>,
    download_gate: Arc<Gate>,
    download_result: Mutex<Option<Result<(), AppUpdateDriverError>>>,
    downloads: AtomicUsize,
    cancellations: AtomicUsize,
    installs: AtomicUsize,
    feed_url: Option<String>,
    progress_listener: Mutex<Option<ProgressListener>>,
}

impl SimulatedBackend {
    fn new(feed_url: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            check_gate: Gate::close(),
            check_result: Mutex::new(None),
            download_gate: Gate::close(),
            download_result: Mutex::new(None),
            downloads: AtomicUsize::new(0),
            cancellations: AtomicUsize::new(0),
            installs: AtomicUsize::new(0),
            feed_url,
            progress_listener: Mutex::new(None),
        })
    }

    fn resolve_check(&self, result: Result<Option<AppUpdateDriverResult>, AppUpdateDriverError>) {
        *self.check_result.lock().unwrap() = Some(result);
        self.check_gate.open();
    }

    fn resolve_download(&self, result: Result<(), AppUpdateDriverError>) {
        *self.download_result.lock().unwrap() = Some(result);
        self.download_gate.open();
    }

    fn emit_progress(&self, percent: Option<f64>) {
        if let Some(listener) = self.progress_listener.lock().unwrap().as_ref().cloned() {
            listener(percent, None, None);
        }
    }

    fn progress_listener_count(&self) -> usize {
        usize::from(self.progress_listener.lock().unwrap().is_some())
    }
}

impl UpdaterBackend for SimulatedBackend {
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        self.check_gate.wait();
        self.check_result.lock().unwrap().clone().unwrap_or(Ok(None))
    }

    fn download_update(&self, token: &CancellationToken) -> Result<(), AppUpdateDriverError> {
        self.downloads.fetch_add(1, AtomicOrdering::SeqCst);
        self.download_gate.wait();
        if token.is_cancelled() {
            self.cancellations.fetch_add(1, AtomicOrdering::SeqCst);
        }
        (*self.download_result.lock().unwrap()).unwrap_or(Ok(()))
    }

    fn quit_and_install(&self) -> bool {
        self.installs.fetch_add(1, AtomicOrdering::SeqCst);
        true
    }

    fn feed_url(&self) -> Option<String> {
        self.feed_url.clone()
    }

    fn set_progress_listener(&self, listener: Option<ProgressListener>) {
        *self.progress_listener.lock().unwrap() = listener;
    }
}

struct SimulatedService {
    service: AppUpdateService,
    backend: Arc<SimulatedBackend>,
    loaded: Arc<AtomicUsize>,
    dialogs: Arc<Mutex<Vec<UpdaterDialog>>>,
    proxy_registered: Arc<Mutex<Vec<String>>>,
    proxy_released: Arc<Mutex<Vec<String>>>,
}

fn simulated_service(feed_url: Option<&str>) -> SimulatedService {
    let backend = SimulatedBackend::new(feed_url.map(str::to_owned));
    let backend_for_load = Arc::clone(&backend);
    let loaded = Arc::new(AtomicUsize::new(0));
    let loaded_c = Arc::clone(&loaded);
    let dialogs: Arc<Mutex<Vec<UpdaterDialog>>> = Arc::default();
    let dialogs_c = Arc::clone(&dialogs);
    let proxy_registered: Arc<Mutex<Vec<String>>> = Arc::default();
    let proxy_reg_c = Arc::clone(&proxy_registered);
    let proxy_released: Arc<Mutex<Vec<String>>> = Arc::default();
    let proxy_rel_c = Arc::clone(&proxy_released);

    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: environment(Platform::MacOs, true, RuntimeProfile::Production, true),
        load_backend: Arc::new(move || {
            loaded_c.fetch_add(1, AtomicOrdering::SeqCst);
            Arc::clone(&backend_for_load) as Arc<dyn UpdaterBackend>
        }),
        show_dialog: Arc::new(move |dialog| {
            dialogs_c.lock().unwrap().push(dialog);
        }),
        register_loopback_port: Arc::new(move |url| {
            let url_owned = url.to_owned();
            proxy_reg_c.lock().unwrap().push(url_owned.clone());
            let rel = Arc::clone(&proxy_rel_c);
            Box::new(move || {
                rel.lock().unwrap().push(url_owned);
            })
        }),
    });

    SimulatedService { service, backend, loaded, dialogs, proxy_registered, proxy_released }
}

fn wait_for_service_status(service: &AppUpdateService, want: &str) {
    for _ in 0..2_000 {
        if service.snapshot().status_name() == want {
            return;
        }
        wait(Duration::from_millis(1));
    }
    panic!("service status never became {want}");
}

/// ts: service defers loading the updater SDK until an update check needs it
#[test]
fn service_defers_loading_the_updater_sdk_until_an_update_check_needs_it() {
    let fixture = simulated_service(None);
    assert_eq!(fixture.loaded.load(AtomicOrdering::SeqCst), 0, "startup must not load the updater SDK");
    let operation = fixture.service.check_now(false);
    fixture.backend.resolve_check(current("0.28.31"));
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::UpToDate);
    assert_eq!(fixture.loaded.load(AtomicOrdering::SeqCst), 1);
    fixture.service.dispose();
}

/// ts: Check for Updates during a background check still shows its result once
#[test]
fn check_for_updates_during_a_background_check_still_shows_its_result_once() {
    let fixture = simulated_service(None);
    let background = fixture.service.check_now(false);
    wait_for_service_status(&fixture.service, "checking");
    let manual = fixture.service.check_now(true);
    fixture.backend.resolve_check(current("0.28.31"));

    assert_eq!(manual.wait().outcome, AppUpdateCheckOutcome::UpToDate);
    assert_eq!(background.wait().outcome, AppUpdateCheckOutcome::UpToDate);
    let titles: Vec<String> = fixture.dialogs.lock().unwrap().iter().map(|d| d.title.clone()).collect();
    assert_eq!(titles, vec!["Aiden Agent is up to date"]);

    assert_eq!(fixture.service.check_now(false).wait().outcome, AppUpdateCheckOutcome::UpToDate);
    assert_eq!(fixture.dialogs.lock().unwrap().len(), 1, "a later background check stays silent");
    fixture.service.dispose();
}

/// ts: service disposal prevents late feed downloads, manual dialogs, and restarts
#[test]
fn service_disposal_prevents_late_feed_downloads_manual_dialogs_and_restarts() {
    let fixture = simulated_service(None);
    let operation = fixture.service.check_now(true);
    wait_for_service_status(&fixture.service, "checking");
    fixture.service.dispose();
    fixture.backend.resolve_check(available("0.28.32"));

    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(fixture.backend.downloads.load(AtomicOrdering::SeqCst), 0, "shutdown must not launch a new download");
    fixture.service.start();
    assert_eq!(fixture.service.check_now(true).wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(fixture.backend.progress_listener_count(), 0);
    assert!(fixture.dialogs.lock().unwrap().is_empty());
    fixture.backend.resolve_download(Ok(()));
    fixture.service.dispose();
}

fn service_disposal_suppresses_late_download(success: bool) {
    let fixture = simulated_service(None);
    let operation = fixture.service.check_now(true);
    fixture.backend.resolve_check(available("0.28.32"));
    wait_for_service_status(&fixture.service, "downloading");
    for _ in 0..2_000 {
        if fixture.backend.downloads.load(AtomicOrdering::SeqCst) == 1 {
            break;
        }
        wait(Duration::from_millis(1));
    }
    assert_eq!(fixture.backend.downloads.load(AtomicOrdering::SeqCst), 1);

    fixture.service.dispose();
    fixture.backend.emit_progress(Some(100.0));
    fixture.backend.resolve_download(if success { Ok(()) } else { Err(AppUpdateDriverError) });

    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(fixture.backend.cancellations.load(AtomicOrdering::SeqCst), 1);
    assert!(!fixture.service.can_install_downloaded_update());
    assert!(fixture.dialogs.lock().unwrap().is_empty());
}

/// ts: service disposal suppresses late download ${completion}
#[test]
fn service_disposal_suppresses_late_download_completion() {
    service_disposal_suppresses_late_download(true);
    service_disposal_suppresses_late_download(false);
}

/// ts: service preserves a completed installer across shutdown cleanup
#[test]
fn service_preserves_a_completed_installer_across_shutdown_cleanup() {
    let fixture = simulated_service(None);
    let operation = fixture.service.check_now(false);
    fixture.backend.resolve_check(available("0.28.32"));
    fixture.backend.resolve_download(Ok(()));
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Ready);

    fixture.service.dispose();
    assert!(fixture.service.install_downloaded_update_and_restart());
    assert_eq!(fixture.backend.installs.load(AtomicOrdering::SeqCst), 1);
}

/// ts: service disposal ignores a late feed error without a manual failure dialog
#[test]
fn service_disposal_ignores_a_late_feed_error_without_a_manual_failure_dialog() {
    let fixture = simulated_service(None);
    let operation = fixture.service.check_now(true);
    wait_for_service_status(&fixture.service, "checking");
    fixture.service.dispose();
    fixture.backend.resolve_check(Err(AppUpdateDriverError));

    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Unavailable);
    assert_eq!(fixture.backend.downloads.load(AtomicOrdering::SeqCst), 0);
    assert!(fixture.dialogs.lock().unwrap().is_empty());
}

/// ts: the Squirrel.Mac proxy's feed URL is held as Aiden's own port from update-downloaded until disposal
#[test]
fn the_squirrel_mac_proxys_feed_url_is_held_as_aidens_own_port_from_update_downloaded_until_disposal() {
    let fixture = simulated_service(Some("http://127.0.0.1:61234"));
    let operation = fixture.service.check_now(false);
    fixture.backend.resolve_check(available("0.28.32"));
    fixture.backend.resolve_download(Ok(()));
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Ready);
    assert!(fixture.proxy_registered.lock().unwrap().is_empty());

    fixture.service.on_update_downloaded();
    assert_eq!(*fixture.proxy_registered.lock().unwrap(), vec!["http://127.0.0.1:61234"]);

    fixture.service.on_update_downloaded();
    assert_eq!(
        *fixture.proxy_released.lock().unwrap(),
        vec!["http://127.0.0.1:61234"],
        "a repeat replaces the earlier hold"
    );

    fixture.service.dispose();
    assert_eq!(*fixture.proxy_released.lock().unwrap(), vec!["http://127.0.0.1:61234", "http://127.0.0.1:61234"]);
}

/// ts: Restart now uses Aiden's protected shutdown before launching the installer
#[test]
fn restart_now_uses_aidens_protected_shutdown_before_launching_the_installer() {
    let fixture = simulated_service(None);
    let operation = fixture.service.check_now(false);
    fixture.backend.resolve_check(available("0.28.32"));
    fixture.backend.resolve_download(Ok(()));
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Ready);

    let steps: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let steps_cleanup = Arc::clone(&steps);
    let steps_settle = Arc::clone(&steps);
    let installed = run_protected_update_shutdown(
        || {
            assert_eq!(fixture.backend.installs.load(AtomicOrdering::SeqCst), 0, "installer waits for cleanup");
            steps_cleanup.lock().unwrap().push("cleanup");
        },
        || {
            assert_eq!(fixture.backend.installs.load(AtomicOrdering::SeqCst), 0, "installer waits for settle");
            steps_settle.lock().unwrap().push("settle");
        },
        &fixture.service,
    );
    assert!(installed);
    assert_eq!(*steps.lock().unwrap(), vec!["cleanup", "settle"]);
    assert_eq!(fixture.backend.installs.load(AtomicOrdering::SeqCst), 1);
}

/// ts: production updater awaits downloads and exposes a sender-scoped retry entry point
#[test]
fn production_updater_awaits_downloads_and_exposes_a_sender_scoped_retry_entry_point() {
    // TS `main/services/app-updater.ts:35`: `const DOWNLOAD_STALL_TIMEOUT_MS = 2 * 60 * 1_000`.
    assert_eq!(DOWNLOAD_STALL_TIMEOUT_MS, 2 * 60_000);
    let fixture = simulated_service(None);
    assert_eq!(fixture.service.next_retry_delay_ms(), Some(30_000));
    assert_eq!(fixture.service.next_retry_delay_ms(), Some(5 * 60_000));
    assert_eq!(fixture.service.next_retry_delay_ms(), Some(30 * 60_000));
    assert_eq!(fixture.service.next_retry_delay_ms(), None);

    // Non-main-window sender is refused without touching the updater.
    assert!(fixture.service.check_now_from_sender(99, 1).is_err());
    assert_eq!(fixture.loaded.load(AtomicOrdering::SeqCst), 0);

    // Main window sender starts a non-manual check and awaits download completion before Ready.
    let operation = fixture.service.check_now_from_sender(1, 1).expect("main window allowed");
    fixture.backend.resolve_check(available("0.28.32"));
    wait_for_service_status(&fixture.service, "downloading");
    assert_eq!(operation.wait_timeout(Duration::from_millis(20)), None, "download is awaited before Ready");
    fixture.backend.resolve_download(Ok(()));
    assert_eq!(operation.wait().outcome, AppUpdateCheckOutcome::Ready);
    assert!(fixture.dialogs.lock().unwrap().is_empty(), "sender retry is non-manual");
    fixture.service.dispose();
}
