//! Production [`UpdaterBackend`] implementation (`ReleaseUpdaterBackend`):
//! reads packaged `app-update.yml`, fetches and parses `latest-mac.yml` / `latest-linux*.yml`,
//! streams downloads to private temp files with monotone progress, cancellation, and stall
//! watchdog, verifies exact size and SHA-512, stages verified installers, and executes platform
//! install handoffs (macOS bundle swap, Linux AppImage atomic replace, Linux DEB/RPM pkexec).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aiden_core::Platform;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_json::Value;

use crate::controller::{AppUpdateDriverError, AppUpdateDriverResult};
use crate::detect::DetectedDesktopUpdateRuntime;
use crate::feed::{
    MAX_UPDATE_ASSET_BYTES, UpdateAssetTarget, UpdateFeedFile, feed_filename_for, is_newer_version, parse_update_feed,
    read_app_update_config, redact_url_for_log, select_feed_asset, verify_file_sha512_and_size,
};
#[cfg(unix)]
use crate::linux;
#[cfg(unix)]
use crate::linux_package;
use crate::macos::{
    MacOsBundleSwapOptions, MacOsCodeSignaturePolicy, MacOsInstallTools, run_macos_command,
    stage_and_swap_macos_bundle_with,
};
use crate::service::{
    CancellationToken, DOWNLOAD_STALL_TIMEOUT_MS, ProgressListener, UpdateDownloadedListener, UpdaterBackend,
};
use crate::{
    AppUpdateInstallHandoff, AppUpdateRestartRefusal, AppUpdateRestartResult, ConfigurableAppUpdater,
    configure_app_updater, should_enable_app_updates,
};

/// Maximum update YAML feed bytes accepted by the backend (256 KiB).
pub const MAX_FEED_TEXT_BYTES: usize = 262_144;
/// Feed metadata fetch timeout (30 s).
pub const FEED_FETCH_TIMEOUT_MS: u64 = 30_000;

/// Transport failure (details are always query-string-redacted before storage/logging).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateTransportError {
    /// Operation cancelled by [`CancellationToken`].
    #[error("update transport cancelled")]
    Cancelled,
    /// Download or request timed out / stalled.
    #[error("update transport timed out")]
    Timeout,
    /// Non-2xx HTTP status.
    #[error("update transport HTTP status {0}")]
    HttpStatus(u16),
    /// Response body exceeded its limit.
    #[error("update transport body too large")]
    TooLarge,
    /// Network, TLS, URL, or filesystem error (redacted).
    #[error("{0}")]
    Other(String),
}

impl UpdateTransportError {
    /// Build a redacted error message suitable for logs (`safeUpdaterError` rules).
    pub fn redacted(detail: impl AsRef<str>) -> Self {
        Self::Other(redact_url_for_log(detail.as_ref()))
    }
}

/// Parameters for one streaming download call on [`UpdateTransport`].
pub struct TransportDownloadOptions<'a> {
    /// Absolute `https://` (or test loopback `http://`) asset URL.
    pub url: &'a str,
    /// Pre-created regular temp file (`0600`) to write into.
    pub destination: &'a Path,
    /// Expected total bytes from the feed, when known.
    pub expected_size: Option<u64>,
    /// Per-read/stall timeout in milliseconds.
    pub stall_timeout_ms: u64,
    /// Cancellation token (aborted on disposal or stall watchdog expiry).
    pub cancel: &'a CancellationToken,
    /// Progress callback invoked as bytes arrive `(transferred_bytes, total_bytes)`.
    pub on_progress: &'a dyn Fn(u64, Option<u64>),
}

/// HTTP transport seam for [`ReleaseUpdaterBackend`].
///
/// Production desktop builds supply a transport over `aiden-net-trust` (`ureq` with ring TLS and
/// system + webpki roots). Tests inject in-memory fakes or [`LoopbackHttpTransport`].
pub trait UpdateTransport: Send + Sync {
    /// Fetch UTF-8 text (e.g. `latest-mac.yml` / `latest-linux.yml`) with bounded size and timeout.
    fn fetch_text(&self, url: &str, timeout_ms: u64, max_bytes: usize) -> Result<String, UpdateTransportError>;
    /// Stream a release asset to `options.destination`, honoring cancellation and reporting progress.
    fn download_to_file(&self, options: TransportDownloadOptions<'_>) -> Result<u64, UpdateTransportError>;
}

/// A verified, downloaded update installer staged on disk and ready for restart handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    /// Target version announced by the feed.
    pub version: String,
    /// Asset filename from the feed.
    pub asset_name: String,
    /// Absolute path to the verified installer file in the private staging directory.
    pub installer_path: PathBuf,
    /// Base64 SHA-512 digest verified against the feed.
    pub sha512: String,
    /// Exact byte size verified against the feed.
    pub size: u64,
    /// Target format.
    pub target: UpdateAssetTarget,
    /// Pinned AppImage identity captured before download (Linux AppImage only).
    #[cfg(unix)]
    pub pinned_appimage: Option<linux::AppImageIdentity>,
}

/// Platform install handoff seam used by [`ReleaseUpdaterBackend::install_update`].
pub trait InstallExecutor: Send + Sync {
    /// Install a verified [`StagedUpdate`] for `runtime`.
    fn install(&self, staged: &StagedUpdate, runtime: &DetectedDesktopUpdateRuntime) -> AppUpdateRestartResult;
    /// Install with explicit relaunch override (defaults to [`Self::install`]).
    fn install_with_relaunch(
        &self,
        staged: &StagedUpdate,
        runtime: &DetectedDesktopUpdateRuntime,
        _relaunch: bool,
    ) -> AppUpdateRestartResult {
        self.install(staged, runtime)
    }
}

/// Production platform installer executor (macOS bundle swap, Linux AppImage atomic replace,
/// Linux DEB/RPM `pkexec` root helper).
#[derive(Debug, Clone)]
pub struct DefaultInstallExecutor {
    /// macOS signature & notarization policy.
    pub macos_policy: MacOsCodeSignaturePolicy,
    /// Fixed macOS tool paths.
    pub macos_tools: MacOsInstallTools,
    /// Whether to spawn relaunch after macOS/AppImage install.
    pub relaunch_after_install: bool,
}

impl Default for DefaultInstallExecutor {
    fn default() -> Self {
        Self {
            macos_policy: MacOsCodeSignaturePolicy::default(),
            macos_tools: MacOsInstallTools::default(),
            relaunch_after_install: true,
        }
    }
}

impl InstallExecutor for DefaultInstallExecutor {
    fn install(&self, staged: &StagedUpdate, runtime: &DetectedDesktopUpdateRuntime) -> AppUpdateRestartResult {
        self.install_with_relaunch(staged, runtime, self.relaunch_after_install)
    }

    fn install_with_relaunch(
        &self,
        staged: &StagedUpdate,
        runtime: &DetectedDesktopUpdateRuntime,
        relaunch: bool,
    ) -> AppUpdateRestartResult {
        if !should_enable_app_updates(&runtime.environment) {
            return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
        }
        match &staged.target {
            UpdateAssetTarget::MacZip { .. } => {
                let Some(app_bundle) = runtime.app_bundle_path.as_deref() else {
                    return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
                };
                let mut runner = run_macos_command;
                let result = stage_and_swap_macos_bundle_with(MacOsBundleSwapOptions {
                    target_app_bundle: app_bundle,
                    archive_zip: &staged.installer_path,
                    expected_sha512: &staged.sha512,
                    expected_size: staged.size,
                    expected_version: &staged.version,
                    expected_arch: Some(&runtime.arch),
                    policy: &self.macos_policy,
                    tools: &self.macos_tools,
                    relaunch,
                    skip_zip_header_check: false,
                    run: &mut runner,
                });
                match result {
                    Ok(_) => AppUpdateRestartResult::Accepted,
                    Err(_) => AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed),
                }
            }
            #[cfg(unix)]
            UpdateAssetTarget::LinuxAppImage => {
                let (Some(appimage_rt), Some(pinned)) =
                    (runtime.linux_appimage.as_ref(), staged.pinned_appimage.as_ref())
                else {
                    return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
                };
                let eligible = || {
                    appimage_rt.app_image.as_deref() == Some(pinned.path.as_path())
                        && linux::can_update_linux_app_image(appimage_rt)
                };
                match linux::replace_app_image_atomically(pinned, &staged.installer_path, &staged.sha512, &eligible) {
                    Ok(destination) => {
                        if relaunch {
                            drop(
                                std::process::Command::new(&destination)
                                    .env("APPIMAGE_SILENT_INSTALL", "true")
                                    .spawn_locked(),
                            );
                        }
                        AppUpdateRestartResult::Accepted
                    }
                    Err(_) => AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed),
                }
            }
            #[cfg(unix)]
            UpdateAssetTarget::LinuxDeb | UpdateAssetTarget::LinuxRpm => {
                let Some(pkg_rt) = runtime.linux_package.as_ref() else {
                    return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
                };
                let kind = match staged.target {
                    UpdateAssetTarget::LinuxDeb => linux_package::LinuxPackageKind::Deb,
                    UpdateAssetTarget::LinuxRpm => linux_package::LinuxPackageKind::Rpm,
                    _ => return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable),
                };
                let mut runner = linux_package::run_command;
                let outcome = linux_package::install_linux_package_update(linux_package::LinuxPackageInstallOptions {
                    kind,
                    runtime: pkg_rt,
                    installer: &staged.installer_path,
                    sha512: &staged.sha512,
                    version: &staged.version,
                    uid: runtime.uid,
                    run: &mut runner,
                    tools: pkg_rt.tools.as_ref(),
                    log: None,
                });
                match outcome {
                    linux_package::LinuxPackageInstallOutcome::Installed => {
                        if relaunch {
                            drop(std::process::Command::new(&runtime.executable_path).spawn_locked());
                        }
                        AppUpdateRestartResult::Accepted
                    }
                    linux_package::LinuxPackageInstallOutcome::Cancelled => {
                        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallCancelled)
                    }
                    linux_package::LinuxPackageInstallOutcome::Failed => {
                        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed)
                    }
                }
            }
            #[cfg(not(unix))]
            _ => AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable),
        }
    }
}

/// Configuration options for [`ReleaseUpdaterBackend`].
pub struct ReleaseUpdaterBackendOptions {
    /// Currently running application version (e.g. `"1.0.0"`).
    pub current_version: String,
    /// Detected desktop runtime layout and eligibility.
    pub runtime: DetectedDesktopUpdateRuntime,
    /// Private directory under `userData` for staging downloaded updates.
    pub staging_dir: PathBuf,
    /// HTTP transport implementation.
    pub transport: Arc<dyn UpdateTransport>,
    /// Platform installer executor (default [`DefaultInstallExecutor`]).
    pub executor: Arc<dyn InstallExecutor>,
    /// Download stall timeout in ms (defaults to [`DOWNLOAD_STALL_TIMEOUT_MS`]).
    pub stall_timeout_ms: u64,
    /// Allow `http://127.0.0.1` / `http://[::1]` feed URLs in `app-update.yml` (tests only).
    pub allow_loopback_feed: bool,
}

impl ReleaseUpdaterBackendOptions {
    /// Standard production options (strict `https://github.com` feed, default stall timeout & executor).
    pub fn production(
        current_version: String,
        runtime: DetectedDesktopUpdateRuntime,
        staging_dir: PathBuf,
        transport: Arc<dyn UpdateTransport>,
    ) -> Self {
        Self {
            current_version,
            runtime,
            staging_dir,
            transport,
            executor: Arc::new(DefaultInstallExecutor::default()),
            stall_timeout_ms: DOWNLOAD_STALL_TIMEOUT_MS,
            allow_loopback_feed: false,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingDownload {
    version: String,
    asset: UpdateFeedFile,
    asset_url: String,
    target: UpdateAssetTarget,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Production [`UpdaterBackend`] backed by `app-update.yml`, GitHub Release feeds, and platform
/// install handoffs.
pub struct ReleaseUpdaterBackend {
    current_version: String,
    runtime: DetectedDesktopUpdateRuntime,
    staging_dir: PathBuf,
    transport: Arc<dyn UpdateTransport>,
    executor: Arc<dyn InstallExecutor>,
    stall_timeout_ms: u64,
    allow_loopback_feed: bool,
    config: Mutex<ConfigurableAppUpdater>,
    progress_listener: Mutex<Option<ProgressListener>>,
    downloaded_listener: Mutex<Option<UpdateDownloadedListener>>,
    pending: Mutex<Option<PendingDownload>>,
    staged: Mutex<Option<StagedUpdate>>,
    #[cfg(unix)]
    pinned_appimage: Mutex<Option<linux::AppImageIdentity>>,
    last_error: Mutex<Option<String>>,
    temp_seq: AtomicU64,
}

impl ReleaseUpdaterBackend {
    /// Construct a new release updater backend.
    pub fn new(options: ReleaseUpdaterBackendOptions) -> Self {
        let mut config = ConfigurableAppUpdater {
            auto_download: true,
            auto_install_on_app_quit: false,
            allow_downgrade: true,
            allow_prerelease: true,
            disable_differential_download: false,
            full_changelog: true,
        };
        configure_app_updater(&mut config);
        if options.runtime.environment.linux_package_eligible {
            // TS app-updater.ts:330: DEB/RPM installs need the password prompt, never auto-install on quit.
            config.auto_install_on_app_quit = false;
        }
        Self {
            current_version: options.current_version,
            runtime: options.runtime,
            staging_dir: options.staging_dir,
            transport: options.transport,
            executor: options.executor,
            stall_timeout_ms: options.stall_timeout_ms.max(1),
            allow_loopback_feed: options.allow_loopback_feed,
            config: Mutex::new(config),
            progress_listener: Mutex::new(None),
            downloaded_listener: Mutex::new(None),
            pending: Mutex::new(None),
            staged: Mutex::new(None),
            #[cfg(unix)]
            pinned_appimage: Mutex::new(None),
            last_error: Mutex::new(None),
            temp_seq: AtomicU64::new(0),
        }
    }

    /// Currently staged verified update, if any.
    pub fn staged_update(&self) -> Option<StagedUpdate> {
        lock(&self.staged).clone()
    }

    /// Last redacted error message recorded by check or download.
    pub fn last_error(&self) -> Option<String> {
        lock(&self.last_error).clone()
    }

    fn record_error(&self, detail: &str) {
        *lock(&self.last_error) = Some(redact_url_for_log(detail));
    }

    fn target_format(&self) -> Option<UpdateAssetTarget> {
        match self.runtime.environment.platform {
            Platform::MacOs => Some(UpdateAssetTarget::MacZip { arch: self.runtime.arch.clone() }),
            Platform::Linux => {
                if self.runtime.environment.linux_appimage_eligible {
                    return Some(UpdateAssetTarget::LinuxAppImage);
                }
                #[cfg(unix)]
                if let Some(pkg) = &self.runtime.linux_package_install {
                    return Some(match pkg.kind {
                        linux_package::LinuxPackageKind::Deb => UpdateAssetTarget::LinuxDeb,
                        linux_package::LinuxPackageKind::Rpm => UpdateAssetTarget::LinuxRpm,
                    });
                }
                None
            }
            Platform::Other => None,
        }
    }

    fn ensure_staging_dir(&self) -> Result<(), std::io::Error> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.staging_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            drop(std::fs::set_permissions(&self.staging_dir, std::fs::Permissions::from_mode(0o700)));
        }
        Ok(())
    }

    fn create_private_part_file(&self) -> Result<PathBuf, std::io::Error> {
        self.ensure_staging_dir()?;
        let seq = self.temp_seq.fetch_add(1, Ordering::SeqCst);
        let part_path = self.staging_dir.join(format!(".aiden-update-{}-{seq}.part", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let _file = opts.open(&part_path)?;
        Ok(part_path)
    }

    fn emit_progress(&self, transferred: u64, total: Option<u64>) {
        let listener = lock(&self.progress_listener).clone();
        if let Some(listener) = listener {
            let percent =
                total.filter(|&t| t > 0).map(|t| ((transferred as f64) * 100.0 / (t as f64)).clamp(0.0, 100.0));
            listener(percent, Some(transferred as f64), total.map(|t| t as f64));
        }
    }
}

impl UpdaterBackend for ReleaseUpdaterBackend {
    fn configure(&self, config: &mut ConfigurableAppUpdater) {
        configure_app_updater(config);
        if self.runtime.environment.linux_package_eligible {
            config.auto_install_on_app_quit = false;
        }
        *lock(&self.config) = *config;
    }

    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        if !should_enable_app_updates(&self.runtime.environment) {
            return Ok(None);
        }
        #[cfg(unix)]
        if self.runtime.environment.linux_appimage_eligible {
            let mut pinned = lock(&self.pinned_appimage);
            if pinned.is_none() {
                let Some(path) = self.runtime.linux_appimage.as_ref().and_then(|rt| rt.app_image.as_deref()) else {
                    self.record_error("AppImage path missing while pinning current image.");
                    return Err(AppUpdateDriverError);
                };
                match linux::app_image_identity(path) {
                    Ok(identity) => *pinned = Some(identity),
                    Err(err) => {
                        self.record_error(&err.to_string());
                        return Err(AppUpdateDriverError);
                    }
                }
            }
        }

        let Some(config_path) = self.runtime.app_update_config_path.as_deref() else {
            self.record_error("Missing app-update.yml.");
            return Err(AppUpdateDriverError);
        };
        let app_config = read_app_update_config(config_path, self.allow_loopback_feed).map_err(|err| {
            self.record_error(&err.to_string());
            AppUpdateDriverError
        })?;
        let Some(feed_name) = feed_filename_for(self.runtime.environment.platform, &self.runtime.arch) else {
            self.record_error("Unsupported platform/architecture for update feed.");
            return Err(AppUpdateDriverError);
        };
        let Some(target) = self.target_format() else {
            self.record_error("No eligible update asset target for this runtime.");
            return Err(AppUpdateDriverError);
        };
        let feed_url = format!("{}/{feed_name}", app_config.feed_base_url);
        let feed_yaml =
            self.transport.fetch_text(&feed_url, FEED_FETCH_TIMEOUT_MS, MAX_FEED_TEXT_BYTES).map_err(|err| {
                self.record_error(&err.to_string());
                AppUpdateDriverError
            })?;
        let parsed = parse_update_feed(&feed_yaml).map_err(|err| {
            self.record_error(&err.to_string());
            AppUpdateDriverError
        })?;
        let allow_prerelease = lock(&self.config).allow_prerelease;
        if !is_newer_version(&self.current_version, &parsed.version, allow_prerelease) {
            *lock(&self.pending) = None;
            return Ok(Some(AppUpdateDriverResult {
                is_update_available: false,
                version: Value::from(parsed.version),
            }));
        }
        let Some(asset) = select_feed_asset(&parsed, &target) else {
            self.record_error("Release feed does not contain a matching asset for this platform/format.");
            return Err(AppUpdateDriverError);
        };
        let asset_url = format!("{}/{}", app_config.feed_base_url, asset.url);
        *lock(&self.pending) = Some(PendingDownload { version: parsed.version.clone(), asset, asset_url, target });
        Ok(Some(AppUpdateDriverResult { is_update_available: true, version: Value::from(parsed.version) }))
    }

    fn download_update(&self, token: &CancellationToken) -> Result<(), AppUpdateDriverError> {
        if token.is_cancelled() {
            return Err(AppUpdateDriverError);
        }
        let Some(pending) = lock(&self.pending).clone() else {
            self.record_error("No pending update check available to download.");
            return Err(AppUpdateDriverError);
        };
        let part_path = self.create_private_part_file().map_err(|err| {
            self.record_error(&err.to_string());
            AppUpdateDriverError
        })?;

        // Arm the stall watchdog: any monotone progress resets the timeout; inactivity cancels `token`.
        let (beat_tx, beat_rx) = std::sync::mpsc::channel::<()>();
        let stalled = Arc::new(AtomicBool::new(false));
        let watchdog_stalled = Arc::clone(&stalled);
        let watchdog_token = token.clone();
        let watchdog_timeout = Duration::from_millis(self.stall_timeout_ms);
        let watchdog = std::thread::Builder::new().name("aiden-update-watchdog".to_owned()).spawn(move || {
            loop {
                match beat_rx.recv_timeout(watchdog_timeout) {
                    Ok(()) => {
                        if watchdog_token.is_cancelled() {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        watchdog_stalled.store(true, Ordering::SeqCst);
                        watchdog_token.cancel();
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        let last_transferred = AtomicU64::new(0);
        let on_progress = |transferred: u64, total: Option<u64>| {
            let prev = last_transferred.load(Ordering::SeqCst);
            if transferred > prev {
                last_transferred.store(transferred, Ordering::SeqCst);
                let _sent = beat_tx.send(());
                let resolved_total = total.or(Some(pending.asset.size));
                self.emit_progress(transferred, resolved_total);
            }
        };

        let download_result = self.transport.download_to_file(TransportDownloadOptions {
            url: &pending.asset_url,
            destination: &part_path,
            expected_size: Some(pending.asset.size),
            stall_timeout_ms: self.stall_timeout_ms,
            cancel: token,
            on_progress: &on_progress,
        });

        drop(beat_tx);
        if let Ok(handle) = watchdog {
            drop(handle.join());
        }

        if let Err(err) = download_result {
            drop(std::fs::remove_file(&part_path));
            if stalled.load(Ordering::SeqCst) {
                self.record_error("Update download stalled without progress.");
            } else {
                self.record_error(&err.to_string());
            }
            return Err(AppUpdateDriverError);
        }
        if token.is_cancelled() {
            drop(std::fs::remove_file(&part_path));
            return Err(AppUpdateDriverError);
        }

        if let Err(err) = verify_file_sha512_and_size(&part_path, &pending.asset.sha512, pending.asset.size) {
            drop(std::fs::remove_file(&part_path));
            self.record_error(&err.to_string());
            return Err(AppUpdateDriverError);
        }

        #[cfg(unix)]
        if pending.target == UpdateAssetTarget::LinuxAppImage && !linux::is_regular_app_image(&part_path, None) {
            drop(std::fs::remove_file(&part_path));
            self.record_error("Downloaded AppImage does not carry a valid type-2 AppImage header.");
            return Err(AppUpdateDriverError);
        }

        let staged_path = self.staging_dir.join(&pending.asset.url);
        if let Err(err) = std::fs::rename(&part_path, &staged_path) {
            drop(std::fs::remove_file(&part_path));
            self.record_error(&err.to_string());
            return Err(AppUpdateDriverError);
        }

        #[cfg(unix)]
        let pinned_appimage = lock(&self.pinned_appimage).clone();

        *lock(&self.staged) = Some(StagedUpdate {
            version: pending.version,
            asset_name: pending.asset.url,
            installer_path: staged_path,
            sha512: pending.asset.sha512,
            size: pending.asset.size,
            target: pending.target,
            #[cfg(unix)]
            pinned_appimage,
        });
        *lock(&self.last_error) = None;
        if let Some(listener) = lock(&self.downloaded_listener).clone() {
            listener();
        }
        Ok(())
    }

    fn install_update(&self) -> AppUpdateRestartResult {
        self.install_update_with_relaunch(true)
    }

    fn install_update_with_relaunch(&self, relaunch: bool) -> AppUpdateRestartResult {
        if !should_enable_app_updates(&self.runtime.environment) {
            return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
        }
        let Some(staged) = lock(&self.staged).clone() else {
            return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::NotReady);
        };
        let mut handoff = AppUpdateInstallHandoff::default();
        let outcome = Mutex::new(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed));
        let succeeded = handoff.record_install(|| {
            let result = self.executor.install_with_relaunch(&staged, &self.runtime, relaunch);
            *lock(&outcome) = result;
            result == AppUpdateRestartResult::Accepted
        });
        let final_result = *lock(&outcome);
        if succeeded {
            *lock(&self.staged) = None;
            AppUpdateRestartResult::Accepted
        } else {
            final_result
        }
    }

    fn quit_and_install(&self) -> bool {
        self.install_update() == AppUpdateRestartResult::Accepted
    }

    fn set_progress_listener(&self, listener: Option<ProgressListener>) {
        *lock(&self.progress_listener) = listener;
    }

    fn set_update_downloaded_listener(&self, listener: Option<UpdateDownloadedListener>) {
        *lock(&self.downloaded_listener) = listener;
    }
}

/// Pure-std HTTP/1.1 loopback-only transport (`http://127.0.0.1:...` / `http://[::1]:...`) for
/// self-contained loopback integration tests inside `aiden-updater`. Never connects off loopback.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoopbackHttpTransport;

struct ParsedLoopbackUrl {
    host_port: String,
    host_header: String,
    path_and_query: String,
}

fn parse_loopback_http_url(url: &str) -> Result<ParsedLoopbackUrl, UpdateTransportError> {
    let Some(rest) = url.strip_prefix("http://") else {
        return Err(UpdateTransportError::redacted("LoopbackHttpTransport only accepts http:// loopback URLs."));
    };
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_owned()),
    };
    if authority.contains('@') {
        return Err(UpdateTransportError::redacted("Loopback URL must not include credentials."));
    }
    let is_loopback = authority.starts_with("127.0.0.1:")
        || authority == "127.0.0.1"
        || authority.starts_with("[::1]:")
        || authority == "[::1]";
    if !is_loopback {
        return Err(UpdateTransportError::redacted("LoopbackHttpTransport refuses non-loopback hosts."));
    }
    let host_port = if authority.contains(':') && (!authority.starts_with('[') || authority.contains("]:")) {
        authority.to_owned()
    } else {
        format!("{authority}:80")
    };
    Ok(ParsedLoopbackUrl { host_port, host_header: authority.to_owned(), path_and_query: path })
}

type LoopbackResponse = (u16, Vec<(String, String)>, BufReader<TcpStream>);

fn loopback_request(url: &str, timeout_ms: u64) -> Result<LoopbackResponse, UpdateTransportError> {
    let mut current_url = url.to_owned();
    for _ in 0..6 {
        let parsed = parse_loopback_http_url(&current_url)?;
        let timeout = Duration::from_millis(timeout_ms.max(1));
        let mut stream = TcpStream::connect(&parsed.host_port)
            .map_err(|e| UpdateTransportError::redacted(format!("connect failed: {e}")))?;
        drop(stream.set_read_timeout(Some(timeout)));
        drop(stream.set_write_timeout(Some(timeout)));
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: AidenUpdater/1.0\r\n\r\n",
            parsed.path_and_query, parsed.host_header
        );
        stream.write_all(req.as_bytes()).map_err(|e| UpdateTransportError::redacted(format!("write failed: {e}")))?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).map_err(|e| {
            if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                UpdateTransportError::Timeout
            } else {
                UpdateTransportError::redacted(format!("read status failed: {e}"))
            }
        })?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| UpdateTransportError::redacted("malformed HTTP status line"))?;
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).map_err(|e| {
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                    UpdateTransportError::Timeout
                } else {
                    UpdateTransportError::redacted(format!("read header failed: {e}"))
                }
            })?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
            }
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = headers.iter().find(|(k, _)| k == "location").map(|(_, v)| v.clone()) else {
                return Err(UpdateTransportError::HttpStatus(status));
            };
            if location.starts_with("http://") {
                current_url = location;
            } else if location.starts_with('/') {
                current_url = format!("http://{}{location}", parsed.host_header);
            } else {
                return Err(UpdateTransportError::redacted("unsupported redirect location"));
            }
            continue;
        }
        return Ok((status, headers, reader));
    }
    Err(UpdateTransportError::redacted("too many redirects"))
}

impl UpdateTransport for LoopbackHttpTransport {
    fn fetch_text(&self, url: &str, timeout_ms: u64, max_bytes: usize) -> Result<String, UpdateTransportError> {
        let (status, _headers, mut reader) = loopback_request(url, timeout_ms)?;
        if status != 200 {
            return Err(UpdateTransportError::HttpStatus(status));
        }
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                    UpdateTransportError::Timeout
                } else {
                    UpdateTransportError::redacted(format!("read body failed: {e}"))
                }
            })?;
            if n == 0 {
                break;
            }
            if body.len().saturating_add(n) > max_bytes {
                return Err(UpdateTransportError::TooLarge);
            }
            body.extend_from_slice(&buf[..n]);
        }
        String::from_utf8(body).map_err(|_| UpdateTransportError::redacted("non-UTF8 update feed"))
    }

    fn download_to_file(&self, options: TransportDownloadOptions<'_>) -> Result<u64, UpdateTransportError> {
        if options.cancel.is_cancelled() {
            return Err(UpdateTransportError::Cancelled);
        }
        let (status, headers, mut reader) = loopback_request(options.url, options.stall_timeout_ms)?;
        if status != 200 {
            return Err(UpdateTransportError::HttpStatus(status));
        }
        let content_length =
            headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse::<u64>().ok());
        let total = content_length.or(options.expected_size);
        let limit = options.expected_size.unwrap_or(MAX_UPDATE_ASSET_BYTES).min(MAX_UPDATE_ASSET_BYTES);

        // Poll cancellation at least every 50 ms even if the stall timeout is longer.
        let slice_ms = options.stall_timeout_ms.clamp(1, 50);
        drop(reader.get_ref().set_read_timeout(Some(Duration::from_millis(slice_ms))));

        let mut dest = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(options.destination)
            .map_err(|e| UpdateTransportError::redacted(format!("open destination failed: {e}")))?;

        let mut transferred: u64 = 0;
        let mut buf = [0u8; 32 * 1024];
        loop {
            if options.cancel.is_cancelled() {
                return Err(UpdateTransportError::Cancelled);
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    transferred = transferred.saturating_add(n as u64);
                    if transferred > limit {
                        return Err(UpdateTransportError::TooLarge);
                    }
                    dest.write_all(&buf[..n])
                        .map_err(|e| UpdateTransportError::redacted(format!("write destination failed: {e}")))?;
                    (options.on_progress)(transferred, total);
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if options.cancel.is_cancelled() {
                        return Err(UpdateTransportError::Cancelled);
                    }
                }
                Err(e) => return Err(UpdateTransportError::redacted(format!("stream read failed: {e}"))),
            }
        }
        dest.sync_all().map_err(|e| UpdateTransportError::redacted(format!("sync destination failed: {e}")))?;
        Ok(transferred)
    }
}
