//! Update snapshot types, copy and the `unavailable` outcome (zero update traffic in v0.1).
//!
//! Ports `renderer/shared/app-update.ts` (snapshot model, version normalisation, restart copy),
//! the Software update row's copy from `renderer/components/settings/about-settings.tsx:28-63`,
//! the sidebar banner key from `renderer/components/chat-sidebar.tsx:261-272`, and the
//! unpackaged-build answer of `main/services/app-updater.ts:341-358`. Every v0.1 build is
//! unpackaged, so [`UpdaterService`] only ever answers `unavailable` and never touches the network
//! (integrations.md 1.16, 2.1, 5 item 4).

#![forbid(unsafe_code)]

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
            "In-app updates need the Aiden Agent .deb or .rpm package (with pkexec), or a writable Aiden Agent AppImage. Otherwise, update with your package manager."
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

/// The v0.1 updater: a source/unpackaged build that never checks, downloads or restarts.
///
/// Mirrors the `!supportsAppUpdates()` branch of `AppUpdaterService.checkNow`. There is no timer
/// and no network client in this crate, so a v0.1 build makes zero update requests.
#[derive(Debug, Clone)]
pub struct UpdaterService {
    platform: Platform,
    disposed: bool,
}

impl UpdaterService {
    /// The updater for a build on `platform`.
    pub const fn new(platform: Platform) -> Self {
        Self { platform, disposed: false }
    }

    /// The capabilities this updater reports (`appUpdates: false`).
    pub const fn capabilities(&self) -> UpdateCapabilities {
        UpdateCapabilities::v0_1(self.platform)
    }

    /// The current snapshot: always idle.
    pub fn snapshot(&self) -> AppUpdateSnapshot {
        IDLE_APP_UPDATE_SNAPSHOT
    }

    /// `checkNow(manual)`: always `unavailable`; a manual check also shows the dialog.
    pub fn check_now(&self, manual: bool) -> (AppUpdateCheckOutcome, Vec<UpdaterEffect>) {
        let effects = if manual && !self.disposed {
            vec![UpdaterEffect::ShowUnavailable(unavailable_notice(self.platform))]
        } else {
            Vec::new()
        };
        (AppUpdateCheckOutcome::Unavailable, effects)
    }

    /// `restartToUpdate`: refused, nothing was downloaded.
    pub fn restart_to_update(&self) -> AppUpdateRestartResult {
        AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable)
    }

    /// Stop answering manual checks with a dialog (app quit).
    pub fn dispose(&mut self) {
        self.disposed = true;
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
}
