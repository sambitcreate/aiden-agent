//! Platform support for Computer Use (`main/services/computer-use/platform.ts`).

use serde::{Deserialize, Serialize};

/// macOS TCC permission report for Computer Use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUsePermissions {
    /// Accessibility permission (`None` when unknown / unsupported).
    pub accessibility: Option<bool>,
    /// Screen Recording permission (`None` when unknown / unsupported).
    pub screen_recording: Option<bool>,
}

/// Computer Use readiness state (`ComputerUseStatus["state"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerUseState {
    /// Beta toggle is off.
    Disabled,
    /// Platform or OS version is unsupported.
    Unsupported,
    /// Signed packaged build is required.
    ProductionBuildRequired,
    /// Bundled helper failed integrity or compatibility check.
    Incompatible,
    /// Bundled helper is missing/unavailable.
    Unavailable,
    /// macOS Accessibility and/or Screen Recording permission is required.
    PermissionRequired,
    /// Ready to control the computer.
    Ready,
    /// Transient readiness check error.
    Error,
}

impl ComputerUseState {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Unsupported => "unsupported",
            Self::ProductionBuildRequired => "production_build_required",
            Self::Incompatible => "incompatible",
            Self::Unavailable => "unavailable",
            Self::PermissionRequired => "permission_required",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }
}

/// Readiness status payload (`ComputerUseStatus` in `main/services/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseStatus {
    /// Whether the Computer Use beta switch is enabled.
    pub enabled: bool,
    /// Always true while Computer Use is beta.
    pub beta: bool,
    /// Readiness state.
    pub state: ComputerUseState,
    /// Human-readable status summary.
    pub detail: String,
    /// Whether Computer Use is ready for tool calls.
    pub ready: bool,
    /// Whether Computer Use is available on this machine/build (even if permissions are pending).
    pub available: bool,
    /// Whether retrying the status check may recover.
    pub retryable: bool,
    /// Whether requesting macOS permissions can advance readiness.
    pub can_request_permissions: bool,
    /// Pinned driver version when probed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    /// Permission states.
    pub permissions: ComputerUsePermissions,
}

/// Returns whether Computer Use is exposed on `platform` (`"darwin"`, `"linux"`, `"win32"`).
#[must_use]
pub fn computer_use_supported(platform: &str) -> bool {
    platform == "darwin"
}

/// Returns whether Computer Use is exposed on the current compiled OS.
#[must_use]
pub fn computer_use_supported_host() -> bool {
    cfg!(target_os = "macos")
}

/// Unsupported platform fallback status (`unsupportedComputerUseStatus`).
#[must_use]
pub fn unsupported_computer_use_status() -> ComputerUseStatus {
    ComputerUseStatus {
        enabled: false,
        beta: true,
        state: ComputerUseState::Unsupported,
        detail: "Computer Use is not included on this platform.".to_owned(),
        ready: false,
        available: false,
        retryable: false,
        can_request_permissions: false,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
    }
}
