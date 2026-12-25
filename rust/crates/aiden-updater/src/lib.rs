//! Update snapshot types, copy and the `unavailable` outcome (zero update traffic in v0.1).
//!
//! Ports `renderer/shared/app-update.ts` (snapshot model, version normalisation, restart copy),
//! the Software update row's copy from `renderer/components/settings/about-settings.tsx:28-63`,
//! the sidebar banner key from `renderer/components/chat-sidebar.tsx:261-272`, and the
//! unpackaged-build answer of `main/services/app-updater.ts:341-358`. Every v0.1 build is
//! unpackaged, so [`UpdaterService`] only ever answers `unavailable` and never touches the network
//! (integrations.md 1.16, 2.1, 5 item 4).

#![forbid(unsafe_code)]

pub mod backend;
pub mod controller;
pub mod detect;
pub mod feed;
#[cfg(unix)]
pub mod linux;
// NOTE(S-final3): DEB/RPM pkexec update engine (app-updater-linux-package.ts).
#[cfg(unix)]
pub mod linux_package;
pub mod macos;
pub mod service;
pub mod whats_new;

pub use crate::backend::{
    DefaultInstallExecutor, InstallExecutor, LoopbackHttpTransport, ReleaseUpdaterBackend,
    ReleaseUpdaterBackendOptions, StagedUpdate, TransportDownloadOptions, UpdateTransport, UpdateTransportError,
};
pub use crate::controller::{
    AppUpdateCheckResult, AppUpdateController, AppUpdateDriver, AppUpdateDriverError, AppUpdateDriverResult,
    ManualCheckAction, Pending, SnapshotListener, Unsubscribe, UpdateToastStage, UpdateWatch, UpdateWatchPhase,
    VERIFYING_PERCENT_THRESHOLD, format_download_progress,
};
pub use crate::detect::{
    DesktopRuntimeProbe, DetectedDesktopUpdateRuntime, detect_desktop_environment, macos_app_bundle_for_executable,
    resolve_bundle_layout,
};
pub use crate::service::{
    AppUpdateService, AppUpdateServiceDeps, CHECK_INTERVAL_MS, CancellationToken, DOWNLOAD_STALL_TIMEOUT_MS,
    INITIAL_CHECK_DELAY_MS, LoopbackPortRelease, ProgressListener, UpdateDownloadedListener, UpdaterBackend,
    UpdaterDialog, register_feed_proxy_port, run_protected_update_shutdown,
};
pub use crate::whats_new::{
    BUNDLED_WHATS_NEW, LAST_SEEN_WHATS_NEW_VERSION_KEY, WhatsNewNotes, bundled_notes_for_version,
    is_dev_or_prerelease_version, is_version_bump, parse_stable_semver, should_show_whats_new,
};
use aiden_core::Platform;
use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// The public source repository (`about-settings.tsx:12`).
pub const REPOSITORY_URL: &str = "https://github.com/sambitcreate/aiden-agent";
/// Where "Open releases" goes (`about-settings.tsx:13`).
pub const RELEASES_URL: &str = "https://github.com/sambitcreate/aiden-agent/releases";

/// Why an update failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppUpdateErrorKind {
    /// The update feed could not be read.
    CheckFailed,
    /// The update could not be downloaded.
    DownloadFailed,
}

impl AppUpdateErrorKind {
    /// The wire value (`check-failed`, `download-failed`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CheckFailed => "check-failed",
            Self::DownloadFailed => "download-failed",
        }
    }
}

/// `AppUpdateSnapshot`: what the updater is doing, as the renderer sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum AppUpdateSnapshot {
    /// Nothing in progress.
    Idle {
        /// Always `null`.
        version: Option<String>,
    },
    /// Checking the feed.
    Checking {
        /// Always `null`.
        version: Option<String>,
    },
    /// Downloading `version`.
    Downloading {
        /// The version being downloaded.
        version: String,
        /// 0–100, when known.
        percent: Option<f64>,
        /// Bytes so far, when consistent with `total`.
        transferred: Option<f64>,
        /// Total bytes, when known.
        total: Option<f64>,
    },
    /// `version` is downloaded and waits for a restart.
    Ready {
        /// The downloaded version.
        version: String,
    },
    /// A check or download failed.
    Error {
        /// The version concerned, when known.
        version: Option<String>,
        /// What failed.
        error: AppUpdateErrorKind,
    },
}

/// `IDLE_APP_UPDATE_SNAPSHOT`.
pub const IDLE_APP_UPDATE_SNAPSHOT: AppUpdateSnapshot = AppUpdateSnapshot::Idle { version: None };

impl Default for AppUpdateSnapshot {
    fn default() -> Self {
        IDLE_APP_UPDATE_SNAPSHOT
    }
}

impl AppUpdateSnapshot {
    /// The status name (`idle`, `checking`, `downloading`, `ready`, `error`).
    pub const fn status_name(&self) -> &'static str {
        match self {
            Self::Idle { .. } => "idle",
            Self::Checking { .. } => "checking",
            Self::Downloading { .. } => "downloading",
            Self::Ready { .. } => "ready",
            Self::Error { .. } => "error",
        }
    }

    /// The snapshot as the renderer's JSON value (key order as TS builds it).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        match self {
            Self::Idle { .. } => {
                o.insert("status", "idle".into());
                o.insert("version", Value::Null);
            }
            Self::Checking { .. } => {
                o.insert("status", "checking".into());
                o.insert("version", Value::Null);
            }
            Self::Downloading { version, percent, transferred, total } => {
                o.insert("status", "downloading".into());
                o.insert("version", version.as_str().into());
                o.insert("percent", (*percent).into());
                o.insert("transferred", (*transferred).into());
                o.insert("total", (*total).into());
            }
            Self::Ready { version } => {
                o.insert("status", "ready".into());
                o.insert("version", version.as_str().into());
            }
            Self::Error { version, error } => {
                o.insert("status", "error".into());
                o.insert("version", version.as_deref().into());
                o.insert("error", error.as_str().into());
            }
        }
        Value::Object(o)
    }
}

/// `AppUpdateCheckResult["outcome"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppUpdateCheckOutcome {
    /// No newer version.
    UpToDate,
    /// A newer version is downloaded.
    Ready,
    /// The check failed.
    Failed,
    /// This build cannot update itself (every v0.1 build).
    Unavailable,
}

/// Why a restart into an update was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppUpdateRestartRefusal {
    /// Another window action is in progress.
    Busy,
    /// The update is no longer ready.
    NotReady,
    /// This build cannot restart into an update.
    Unavailable,
    /// A Linux DEB/RPM password prompt was closed.
    InstallCancelled,
    /// A Linux DEB/RPM install failed.
    InstallFailed,
}

/// `AppUpdateRestartResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppUpdateRestartResult {
    /// The restart was accepted.
    Accepted,
    /// The restart was refused.
    Refused(AppUpdateRestartRefusal),
}

/// `updateRestartError`: the toast or banner copy for a refused restart.
pub fn update_restart_error(result: AppUpdateRestartResult) -> Option<&'static str> {
    let AppUpdateRestartResult::Refused(reason) = result else { return None };
    Some(match reason {
        AppUpdateRestartRefusal::Busy => "Aiden is already preparing another window action.",
        AppUpdateRestartRefusal::NotReady => "That update is no longer ready. Check for updates again.",
        AppUpdateRestartRefusal::Unavailable => "Aiden could not restart into the update.",
        AppUpdateRestartRefusal::InstallCancelled => {
            "The update wasn\u{2019}t installed because the password prompt was closed."
        }
        AppUpdateRestartRefusal::InstallFailed => {
            "Aiden couldn\u{2019}t install the update. Try again, or install it from GitHub Releases."
        }
    })
}

/// What a failed update says: why, and what is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateFaultDetail {
    /// What went wrong.
    pub cause: String,
    /// What the failure left alone.
    pub preserved: String,
    /// Bytes a retry does not fetch again. A failed download's partial file is deleted
    /// (`ReleaseUpdaterBackend`), so this is `0`: a retry never claims to resume.
    pub resumed_bytes: u64,
}

/// [`UpdateFaultDetail`] for `error` while Aiden `current` runs; `version` is the update's, when
/// the feed answered.
pub fn update_fault_detail(error: AppUpdateErrorKind, version: Option<&str>, current: &str) -> UpdateFaultDetail {
    let (cause, preserved) = match error {
        AppUpdateErrorKind::CheckFailed => (
            "Couldn\u{2019}t reach the update feed. You may be offline, or GitHub may be unavailable.".to_owned(),
            format!("Nothing changed. Aiden {current} keeps working."),
        ),
        AppUpdateErrorKind::DownloadFailed => {
            let name = version.map_or_else(|| "the update".to_owned(), |v| format!("Aiden {v}"));
            (
                format!("The download of {name} was interrupted or didn\u{2019}t pass its safety check."),
                format!("Nothing was installed. Aiden {current} keeps working."),
            )
        }
    };
    UpdateFaultDetail { cause, preserved, resumed_bytes: 0 }
}

/// JavaScript `String.prototype.trim` whitespace.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `0|[1-9]\d*` at the start of `s`; returns the rest.
fn numeric_identifier(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || (digits > 1 && s.starts_with('0')) {
        return None;
    }
    Some(&s[digits..])
}

/// `[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*` as the whole of `s`.
fn dot_identifiers(s: &str) -> bool {
    s.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// The semantic-version pattern of `app-update.ts` (`SEMANTIC_APP_UPDATE_VERSION`).
fn is_semantic_version(version: &str) -> bool {
    let Some(rest) = numeric_identifier(version) else { return false };
    let Some(rest) = rest.strip_prefix('.').and_then(numeric_identifier) else { return false };
    let Some(rest) = rest.strip_prefix('.').and_then(numeric_identifier) else { return false };
    let (pre, build) = match rest.split_once('+') {
        Some((pre, build)) => (pre, Some(build)),
        None => (rest, None),
    };
    let pre_ok = pre.is_empty() || pre.strip_prefix('-').is_some_and(dot_identifiers);
    pre_ok && build.is_none_or(dot_identifiers)
}

/// `normalizeAppUpdateVersion` for a string.
pub fn normalize_app_update_version_str(value: &str) -> Option<String> {
    if value.chars().any(|c| (c as u32) <= 31 || c as u32 == 127) {
        return None;
    }
    let version = value.trim_matches(is_js_whitespace);
    if version.is_empty() || version.encode_utf16().count() > 128 || !is_semantic_version(version) {
        return None;
    }
    Some(version.to_owned())
}

/// `normalizeAppUpdateVersion`: a bounded semantic version, or `None`.
pub fn normalize_app_update_version(value: &Value) -> Option<String> {
    let Value::String(s) = value else { return None };
    if s.has_lone_surrogates() {
        return None;
    }
    normalize_app_update_version_str(s.as_str())
}

fn progress_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn progress_bytes(value: Option<&Value>) -> Option<f64> {
    progress_number(value).filter(|n| n.fract() == 0.0 && *n <= MAX_SAFE_INTEGER)
}

/// `parseAppUpdateSnapshot`: anything malformed fails closed to idle.
pub fn parse_app_update_snapshot(value: &Value) -> AppUpdateSnapshot {
    let Value::Object(record) = value else { return IDLE_APP_UPDATE_SNAPSHOT };
    let raw_version = record.get("version");
    let version = raw_version.and_then(normalize_app_update_version);
    match record.get("status").and_then(Value::as_str) {
        Some("checking") if matches!(raw_version, Some(Value::Null)) => AppUpdateSnapshot::Checking { version: None },
        Some("downloading") => {
            let Some(version) = version else { return IDLE_APP_UPDATE_SNAPSHOT };
            let percent = progress_number(record.get("percent"));
            let transferred = progress_bytes(record.get("transferred"));
            let total = progress_bytes(record.get("total"));
            let valid_bytes = matches!((transferred, total), (Some(t), Some(n)) if n > 0.0 && t <= n);
            AppUpdateSnapshot::Downloading {
                version,
                percent: percent.filter(|p| *p <= 100.0),
                transferred: if valid_bytes { transferred } else { None },
                total: if valid_bytes { total } else { None },
            }
        }
        Some("ready") => match version {
            Some(version) => AppUpdateSnapshot::Ready { version },
            None => IDLE_APP_UPDATE_SNAPSHOT,
        },
        Some("error") => {
            let error = match record.get("error").and_then(Value::as_str) {
                Some("check-failed") => AppUpdateErrorKind::CheckFailed,
                Some("download-failed") => AppUpdateErrorKind::DownloadFailed,
                _ => return IDLE_APP_UPDATE_SNAPSHOT,
            };
            if matches!(raw_version, Some(Value::Null)) || version.is_some() {
                AppUpdateSnapshot::Error { version, error }
            } else {
                IDLE_APP_UPDATE_SNAPSHOT
            }
        }
        _ => IDLE_APP_UPDATE_SNAPSHOT,
    }
}

/// `updateBannerKey` (`chat-sidebar.tsx:261-272`): the sidebar banner shows only for a non-null
/// key, and a dismissal is keyed by it.
pub fn update_banner_key(snapshot: &AppUpdateSnapshot) -> Option<String> {
    match snapshot {
        AppUpdateSnapshot::Downloading { version, .. } => Some(format!("downloading:{version}")),
        AppUpdateSnapshot::Ready { version } => Some(format!("ready:{version}")),
        AppUpdateSnapshot::Error { version, error } => {
            Some(format!("error:{}:{}", error.as_str(), version.as_deref().unwrap_or("unknown")))
        }
        AppUpdateSnapshot::Idle { .. } | AppUpdateSnapshot::Checking { .. } => None,
    }
}

/// The capabilities the Software update row reads (`Pick<AppCapabilities, ...>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateCapabilities {
    /// The host platform.
    pub platform: Platform,
    /// This build can update itself (`false` in every v0.1 build).
    pub app_updates: bool,
    /// Installing asks for a password (Linux DEB/RPM).
    pub app_update_needs_password: bool,
}

impl UpdateCapabilities {
    /// What every v0.1 (unpackaged) build reports.
    pub const fn v0_1(platform: Platform) -> Self {
        Self { platform, app_updates: false, app_update_needs_password: false }
    }

    /// Whether the row shows update controls rather than "Open releases" (`showUpdateControls`).
    pub fn shows_update_controls(&self) -> bool {
        self.platform == Platform::MacOs || self.app_updates
    }
}

fn megabytes(bytes: f64) -> String {
    format!("{} MB", aiden_json::js_to_fixed(bytes / (1_024.0 * 1_024.0), 1))
}

/// `softwareUpdateDescription` (`about-settings.tsx:28-63`), verbatim.
pub fn software_update_description(snapshot: &AppUpdateSnapshot, capabilities: &UpdateCapabilities) -> String {
    let linux = capabilities.platform == Platform::Linux;
    if capabilities.platform != Platform::MacOs && !capabilities.app_updates {
        return if linux {
            "Install updates through your package manager, or download the newest Linux package from GitHub Releases."
                .to_owned()
        } else {
            "Download the newest production build from GitHub Releases.".to_owned()
        };
    }
    match snapshot {
        AppUpdateSnapshot::Idle { .. } => if linux {
            "Aiden checks automatically and downloads updates without interrupting your work."
        } else {
            "Aiden checks automatically and downloads signed updates without interrupting your work."
        }
        .to_owned(),
        AppUpdateSnapshot::Checking { .. } => if linux {
            "Checking the Aiden Agent update feed\u{2026}"
        } else {
            "Checking the signed Aiden Agent update feed\u{2026}"
        }
        .to_owned(),
        AppUpdateSnapshot::Downloading { version, percent, transferred, total } => {
            let progress = match (transferred, total, percent) {
                (Some(t), Some(n), _) => format!("{} of {}", megabytes(*t), megabytes(*n)),
                (_, _, Some(p)) => format!("{}%", p.floor()),
                _ => "Starting\u{2026}".to_owned(),
            };
            format!("Downloading Aiden Agent {version} \u{b7} {progress}")
        }
        AppUpdateSnapshot::Ready { version } => {
            if capabilities.app_update_needs_password {
                format!("Aiden Agent {version} is ready. Update and restart asks for your password to install it.")
            } else {
                format!("Aiden Agent {version} is ready. Restart to finish installing it.")
            }
        }
        AppUpdateSnapshot::Error { version, error } => match error {
            AppUpdateErrorKind::DownloadFailed => format!(
                "Aiden Agent{} couldn\u{2019}t finish downloading. Check your connection and try again.",
                version.as_deref().map(|v| format!(" {v}")).unwrap_or_default()
            ),
            AppUpdateErrorKind::CheckFailed => if linux {
                "Aiden couldn\u{2019}t reach the update feed. Check your connection and try again."
            } else {
                "Aiden couldn\u{2019}t reach the signed update feed. Check your connection and try again."
            }
            .to_owned(),
        },
    }
}

/// The information dialog a manual "Check for Updates…" shows in a build that cannot update
/// (`app-updater.ts:343-353`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableNotice {
    /// Dialog title.
    pub title: &'static str,
    /// Dialog message.
    pub message: &'static str,
}

/// The unavailable dialog copy for `platform`.
pub fn unavailable_notice(platform: Platform) -> UnavailableNotice {
    UnavailableNotice {
        title: "Updates unavailable in this build",
        message: if platform == Platform::Linux {
            "In-app updates are supported on Aiden Agent .deb or .rpm packages (with pkexec) and writable AppImages. For pacman, AUR, or other package-manager installs, update through your package manager."
        } else {
            "Automatic updates are available in signed Aiden Agent distribution builds."
        },
    }
}

/// What a check asks the host to do besides returning its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdaterEffect {
    /// Show the "Updates unavailable in this build" dialog (manual checks only).
    ShowUnavailable(UnavailableNotice),
}

/// A downloaded Linux DEB/RPM package staged for `pkexec` installation on restart.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedLinuxPackage {
    /// Package format (DEB or RPM).
    pub kind: linux_package::LinuxPackageKind,
    /// Absolute path to the downloaded package file.
    pub installer: std::path::PathBuf,
    /// Base64 SHA-512 digest from the verified release feed.
    pub sha512: String,
    /// Target version announced by the release feed.
    pub version: String,
}

/// Desktop updater service facade.
///
/// In unpackaged/source builds (`is_packaged == false` or `Development` or missing `app-update.yml`),
/// [`should_enable_app_updates`] is always `false`: zero update requests are made, no backend or
/// background timer is created, and every check returns `unavailable`. In eligible packaged
/// production builds, [`Self::with_app_service`] delegates checks, progress snapshots, background
/// scheduling, restart handoff, and disposal to [`AppUpdateService`] backed by
/// [`ReleaseUpdaterBackend`].
#[derive(Debug, Clone)]
pub struct UpdaterService {
    environment: AppUpdaterEnvironment,
    disposed: bool,
    is_root: bool,
    app_service: Option<AppUpdateService>,
    #[cfg(unix)]
    linux_runtime: Option<linux_package::LinuxPackageUpdateRuntime>,
    #[cfg(unix)]
    staged_linux_package: Option<StagedLinuxPackage>,
}

impl UpdaterService {
    /// The updater for a source/unpackaged build on `platform` (zero update traffic).
    pub const fn new(platform: Platform) -> Self {
        Self {
            environment: AppUpdaterEnvironment {
                is_packaged: false,
                platform,
                runtime_profile: RuntimeProfile::Development,
                update_config_exists: false,
                linux_appimage_eligible: false,
                linux_package_eligible: false,
            },
            disposed: false,
            is_root: false,
            app_service: None,
            #[cfg(unix)]
            linux_runtime: None,
            #[cfg(unix)]
            staged_linux_package: None,
        }
    }

    /// Construct the desktop updater backed by a live [`AppUpdateService`] (packaged production
    /// builds where [`should_enable_app_updates`] is true).
    pub fn with_app_service(environment: AppUpdaterEnvironment, service: AppUpdateService, is_root: bool) -> Self {
        Self {
            environment,
            disposed: false,
            is_root,
            app_service: Some(service),
            #[cfg(unix)]
            linux_runtime: None,
            #[cfg(unix)]
            staged_linux_package: None,
        }
    }

    /// Construct the desktop updater from the running app's environment, probing Linux DEB/RPM
    /// eligibility via [`linux_package::inspect_linux_package`] when packaged on Linux.
    #[cfg(unix)]
    pub fn for_desktop(
        mut environment: AppUpdaterEnvironment,
        linux_runtime: Option<linux_package::LinuxPackageUpdateRuntime>,
    ) -> Self {
        let is_root = linux_runtime.as_ref().is_some_and(|rt| rt.uid == Some(0));
        if environment.platform == Platform::Linux
            && environment.is_packaged
            && environment.runtime_profile == RuntimeProfile::Production
            && environment.update_config_exists
            && !environment.linux_appimage_eligible
            && let Some(ref runtime) = linux_runtime
        {
            environment.linux_package_eligible = linux_package::inspect_linux_package(runtime).is_some();
        }
        Self { environment, disposed: false, is_root, app_service: None, linux_runtime, staged_linux_package: None }
    }

    /// Stage a verified Linux DEB/RPM download for installation on restart.
    #[cfg(unix)]
    pub fn stage_linux_package(&mut self, staged: StagedLinuxPackage) {
        self.staged_linux_package = Some(staged);
    }

    /// The resolved updater environment.
    pub fn environment(&self) -> &AppUpdaterEnvironment {
        &self.environment
    }

    /// Underlying [`AppUpdateService`] when wired for a packaged build.
    pub fn app_service(&self) -> Option<&AppUpdateService> {
        self.app_service.as_ref()
    }

    /// The capabilities this updater reports (`appUpdates`, `appUpdateNeedsPassword`).
    pub fn capabilities(&self) -> UpdateCapabilities {
        if let Some(service) = &self.app_service {
            return service.capabilities();
        }
        let app_updates = should_enable_app_updates(&self.environment);
        UpdateCapabilities {
            platform: self.environment.platform,
            app_updates,
            app_update_needs_password: app_updates && self.environment.linux_package_eligible && !self.is_root,
        }
    }

    /// The current snapshot.
    pub fn snapshot(&self) -> AppUpdateSnapshot {
        if let Some(service) = &self.app_service {
            return service.snapshot();
        }
        #[cfg(unix)]
        if let Some(staged) = &self.staged_linux_package {
            return AppUpdateSnapshot::Ready { version: staged.version.clone() };
        }
        IDLE_APP_UPDATE_SNAPSHOT
    }

    /// Observe live snapshot transitions when backed by [`AppUpdateService`].
    pub fn subscribe(&self, listener: SnapshotListener) -> Option<Unsubscribe> {
        self.app_service.as_ref().map(|service| service.subscribe(listener))
    }

    /// Start periodic background checks (no-op in source/dev builds or when disposed).
    pub fn start(&self) {
        if !self.disposed
            && should_enable_app_updates(&self.environment)
            && let Some(service) = &self.app_service
        {
            service.start();
        }
    }

    /// Start an asynchronous update check when backed by [`AppUpdateService`], or `None` when
    /// running in synchronous/unavailable mode. UI hosts should prefer this over [`Self::check_now`].
    pub fn check_now_async(&self, manual: bool) -> Option<Pending<AppUpdateCheckResult>> {
        if self.disposed || !should_enable_app_updates(&self.environment) {
            return None;
        }
        self.app_service.as_ref().map(|service| service.check_now(manual))
    }

    /// Whether this eligible packaged build updates through a privileged Linux DEB/RPM package install.
    pub fn is_linux_package_install(&self) -> bool {
        self.environment.linux_package_eligible
    }

    /// `checkNow(manual)`: in an unpackaged build always `unavailable`; a manual check also shows
    /// the dialog. Note: when backed by a live [`AppUpdateService`], callers on the UI thread must
    /// use [`Self::check_now_async`] instead to avoid blocking while waiting for the check to settle.
    pub fn check_now(&self, manual: bool) -> (AppUpdateCheckOutcome, Vec<UpdaterEffect>) {
        if !should_enable_app_updates(&self.environment) {
            let effects = if manual && !self.disposed {
                vec![UpdaterEffect::ShowUnavailable(unavailable_notice(self.environment.platform))]
            } else {
                Vec::new()
            };
            return (AppUpdateCheckOutcome::Unavailable, effects);
        }
        if let Some(service) = &self.app_service {
            let outcome = service.check_now(manual).wait().outcome;
            return (outcome, Vec::new());
        }
        #[cfg(unix)]
        if self.staged_linux_package.is_some() {
            return (AppUpdateCheckOutcome::Ready, Vec::new());
        }
        (AppUpdateCheckOutcome::UpToDate, Vec::new())
    }

    /// Whether a verified installer is ready for protected shutdown handoff.
    pub fn can_install_downloaded_update(&self) -> bool {
        if let Some(service) = &self.app_service {
            return service.can_install_downloaded_update();
        }
        #[cfg(unix)]
        {
            should_enable_app_updates(&self.environment) && self.staged_linux_package.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Quietly install a completed non-interactive update (macOS / AppImage) on ordinary quit
    /// without relaunching. Must be invoked only after the profile lease has been released.
    /// Linux DEB/RPM installs never run on ordinary quit (`autoInstallOnAppQuit = false`).
    pub fn install_downloaded_update_on_quit(&self) -> bool {
        if self.environment.linux_package_eligible {
            return false;
        }
        self.app_service.as_ref().is_some_and(AppUpdateService::install_downloaded_update_without_relaunch)
    }

    /// `restartToUpdate`: installs a ready update via the live service or staged Linux package;
    /// otherwise refused as `Unavailable` (source build) or `NotReady`.
    pub fn restart_to_update(&mut self) -> AppUpdateRestartResult {
        if let Some(service) = &self.app_service {
            return service.restart_to_update();
        }
        #[cfg(unix)]
        if self.environment.linux_package_eligible {
            let Some(staged) = self.staged_linux_package.clone() else {
                return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::NotReady);
            };
            let Some(runtime) = self.linux_runtime.clone() else {
                return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
            };
            return self.install_staged_linux_package_with(&staged, &runtime, &mut linux_package::run_command);
        }
        if !should_enable_app_updates(&self.environment) {
            return AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable);
        }
        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::NotReady)
    }

    /// Run [`linux_package::install_linux_package_update`] with an injected command runner (used
    /// by tests and by [`Self::restart_to_update`] with [`linux_package::run_command`]).
    #[cfg(unix)]
    pub fn install_staged_linux_package_with(
        &mut self,
        staged: &StagedLinuxPackage,
        runtime: &linux_package::LinuxPackageUpdateRuntime,
        run: &mut dyn FnMut(&std::path::Path, &[String]) -> linux_package::CommandResult,
    ) -> AppUpdateRestartResult {
        let outcome = linux_package::install_linux_package_update(linux_package::LinuxPackageInstallOptions {
            kind: staged.kind,
            runtime,
            installer: &staged.installer,
            sha512: &staged.sha512,
            version: &staged.version,
            uid: runtime.uid,
            run,
            tools: runtime.tools.as_ref(),
            log: None,
        });
        match outcome {
            linux_package::LinuxPackageInstallOutcome::Installed => {
                self.staged_linux_package = None;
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

    /// Stop future checks, cancel any in-flight download, release loopback holds, and stop
    /// answering manual checks with dialogs (app quit). Preserves any already-ready installer.
    pub fn dispose(&mut self) {
        self.disposed = true;
        if let Some(service) = &self.app_service {
            service.dispose();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v0_1_updater_is_always_unavailable() {
        let mut service = UpdaterService::new(Platform::Linux);
        assert_eq!(service.snapshot(), IDLE_APP_UPDATE_SNAPSHOT);
        let (outcome, effects) = service.check_now(true);
        assert_eq!(outcome, AppUpdateCheckOutcome::Unavailable);
        assert_eq!(effects, vec![UpdaterEffect::ShowUnavailable(unavailable_notice(Platform::Linux))]);
        assert_eq!(service.check_now(false), (AppUpdateCheckOutcome::Unavailable, Vec::new()));
        service.dispose();
        assert_eq!(service.check_now(true).1, Vec::new());
        assert_eq!(update_restart_error(service.restart_to_update()), Some("Aiden could not restart into the update."));
        assert!(!service.capabilities().shows_update_controls());
        assert!(UpdaterService::new(Platform::MacOs).capabilities().shows_update_controls());
    }

    #[test]
    fn row_copy_matches_the_about_page() {
        let idle = IDLE_APP_UPDATE_SNAPSHOT;
        assert_eq!(
            software_update_description(&idle, &UpdateCapabilities::v0_1(Platform::Linux)),
            "Install updates through your package manager, or download the newest Linux package from GitHub Releases."
        );
        assert_eq!(
            software_update_description(&idle, &UpdateCapabilities::v0_1(Platform::Other)),
            "Download the newest production build from GitHub Releases."
        );
        assert_eq!(
            software_update_description(&idle, &UpdateCapabilities::v0_1(Platform::MacOs)),
            "Aiden checks automatically and downloads signed updates without interrupting your work."
        );
        let downloading = AppUpdateSnapshot::Downloading {
            version: "1.2.3".into(),
            percent: Some(48.9),
            transferred: Some(3_145_728.0),
            total: Some(10_485_760.0),
        };
        let mac = UpdateCapabilities::v0_1(Platform::MacOs);
        assert_eq!(
            software_update_description(&downloading, &mac),
            "Downloading Aiden Agent 1.2.3 \u{b7} 3.0 MB of 10.0 MB"
        );
        let percent_only = AppUpdateSnapshot::Downloading {
            version: "1.2.3".into(),
            percent: Some(48.9),
            transferred: None,
            total: None,
        };
        assert_eq!(software_update_description(&percent_only, &mac), "Downloading Aiden Agent 1.2.3 \u{b7} 48%");
        let failed = AppUpdateSnapshot::Error { version: None, error: AppUpdateErrorKind::DownloadFailed };
        assert_eq!(
            software_update_description(&failed, &mac),
            "Aiden Agent couldn\u{2019}t finish downloading. Check your connection and try again."
        );
        assert_eq!(update_banner_key(&failed).as_deref(), Some("error:download-failed:unknown"));
        assert_eq!(update_banner_key(&idle), None);
    }

    #[cfg(unix)]
    #[test]
    fn desktop_updater_wires_linux_package_restart_mapping() {
        let env = AppUpdaterEnvironment {
            is_packaged: false,
            platform: Platform::Linux,
            runtime_profile: RuntimeProfile::Development,
            update_config_exists: false,
            linux_appimage_eligible: false,
            linux_package_eligible: false,
        };
        let mut svc = UpdaterService::for_desktop(env, Some(linux_package::LinuxPackageUpdateRuntime::default()));
        assert!(!svc.capabilities().app_updates, "source builds never enable updates");
        assert_eq!(svc.restart_to_update(), AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable));
    }
}

/// `currentRuntimeProfile`: production for an installed build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeProfile {
    /// A production build.
    Production,
    /// A development build.
    Development,
}

/// `AppUpdaterEnvironment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUpdaterEnvironment {
    /// `app.isPackaged`.
    pub is_packaged: bool,
    /// The host platform.
    pub platform: Platform,
    /// The resolved runtime profile.
    pub runtime_profile: RuntimeProfile,
    /// `app-update.yml` exists in the bundle.
    pub update_config_exists: bool,
    /// A mounted type-2 AppImage.
    pub linux_appimage_eligible: bool,
    /// A system-owned DEB/RPM install with the installer tools.
    pub linux_package_eligible: bool,
}

/// `shouldEnableAppUpdates`.
pub fn should_enable_app_updates(environment: &AppUpdaterEnvironment) -> bool {
    let platform_ok = environment.platform == Platform::MacOs
        || (environment.platform == Platform::Linux
            && (environment.linux_appimage_eligible || environment.linux_package_eligible));
    platform_ok
        && environment.is_packaged
        && environment.runtime_profile == RuntimeProfile::Production
        && environment.update_config_exists
}

/// The mutable knobs electron-updater exposes (`ConfigurableAppUpdater`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigurableAppUpdater {
    /// `autoDownload`.
    pub auto_download: bool,
    /// `autoInstallOnAppQuit`.
    pub auto_install_on_app_quit: bool,
    /// `allowDowngrade`.
    pub allow_downgrade: bool,
    /// `allowPrerelease`.
    pub allow_prerelease: bool,
    /// `disableDifferentialDownload`.
    pub disable_differential_download: bool,
    /// `fullChangelog`.
    pub full_changelog: bool,
}

/// `configureAppUpdater`: own full ZIP/AppImage downloads so failures and retries are observable.
pub fn configure_app_updater(updater: &mut ConfigurableAppUpdater) {
    updater.auto_download = false;
    updater.auto_install_on_app_quit = true;
    updater.allow_downgrade = false;
    updater.allow_prerelease = false;
    updater.disable_differential_download = true;
    updater.full_changelog = false;
}

const APP_UPDATE_RETRY_DELAYS_MS: [u64; 3] = [30_000, 5 * 60_000, 30 * 60_000];

/// `appUpdateRetryDelay`: a bounded backoff; `None` after the last retry.
pub fn app_update_retry_delay(attempt: i64) -> Option<u64> {
    if attempt < 0 {
        return None;
    }
    usize::try_from(attempt).ok().and_then(|index| APP_UPDATE_RETRY_DELAYS_MS.get(index).copied())
}

/// `AppUpdateInstallHandoff`: `quitAndInstall` returns void even when the install fails.
#[derive(Debug, Clone, Default)]
pub struct AppUpdateInstallHandoff {
    installed: bool,
}

impl AppUpdateInstallHandoff {
    /// Record what an install callback reported.
    pub fn record_install(&mut self, install: impl FnOnce() -> bool) -> bool {
        self.installed = false;
        self.installed = install();
        self.installed
    }

    /// Run the upstream handoff and report whether it actually installed.
    pub fn run(&mut self, quit_and_install: impl FnOnce()) -> bool {
        self.installed = false;
        quit_and_install();
        self.installed
    }
}

#[cfg(test)]
mod core_tests {
    use super::*;

    #[test]
    fn retries_use_a_bounded_backoff() {
        assert_eq!(app_update_retry_delay(0), Some(30_000));
        assert_eq!(app_update_retry_delay(1), Some(5 * 60_000));
        assert_eq!(app_update_retry_delay(2), Some(30 * 60_000));
        assert_eq!(app_update_retry_delay(3), None);
        assert_eq!(app_update_retry_delay(-1), None);
    }

    #[test]
    fn configuration_owns_full_downloads() {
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
}
