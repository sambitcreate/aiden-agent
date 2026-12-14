//! Accessibility permission check/request core and refresh subscription
//! (`renderer/lib/accessibility-permission-core.ts`, `renderer/lib/accessibility-refresh.ts`,
//! `renderer/lib/computer-use-readiness.ts`).

use std::future::Future;

/// `AccessibilityPermissionState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessibilityPermissionState {
    /// Checking trust state.
    Checking,
    /// Accessibility access granted.
    Granted,
    /// Accessibility access still needed.
    Needed,
    /// Native check/request failed with a sanitized user-facing message.
    Error {
        /// User-facing error text (never raw IPC wrapper text).
        message: String,
    },
}

/// Message shown when checking Accessibility fails.
pub const ACCESSIBILITY_CHECK_FAILURE: &str =
    "Aiden couldn\u{2019}t check Accessibility access. Try again or open System Settings.";

/// Message shown when requesting Accessibility fails.
pub const ACCESSIBILITY_REQUEST_FAILURE: &str =
    "Aiden couldn\u{2019}t request Accessibility access. Open System Settings and add the current Aiden app manually.";

/// `checkAccessibilityPermission`.
pub async fn check_accessibility_permission<F, Fut, E>(is_trusted: F) -> AccessibilityPermissionState
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<bool, E>>,
{
    match is_trusted().await {
        Ok(true) => AccessibilityPermissionState::Granted,
        Ok(false) => AccessibilityPermissionState::Needed,
        Err(_) => AccessibilityPermissionState::Error { message: ACCESSIBILITY_CHECK_FAILURE.to_owned() },
    }
}

/// `requestAccessibilityPermission`.
pub async fn request_accessibility_permission<F, Fut, E>(request: F) -> AccessibilityPermissionState
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<bool, E>>,
{
    match request().await {
        Ok(true) => AccessibilityPermissionState::Granted,
        Ok(false) => AccessibilityPermissionState::Needed,
        Err(_) => AccessibilityPermissionState::Error { message: ACCESSIBILITY_REQUEST_FAILURE.to_owned() },
    }
}

/// Window focus listener seam (`WindowEvents` in `accessibility-refresh.ts`).
pub trait WindowFocusEvents {
    /// Registers a focus listener and returns a listener handle id.
    fn add_focus_listener(&mut self, listener: Box<dyn FnMut() + Send>);
    /// Removes the registered focus listener.
    fn remove_focus_listener(&mut self);
}

/// Document visibility listener seam (`DocumentEvents` in `accessibility-refresh.ts`).
pub trait DocumentVisibilityEvents {
    /// Current visibility state (`"visible"` or `"hidden"`).
    fn visibility_state(&self) -> &str;
    /// Registers a visibility-change listener.
    fn add_visibility_listener(&mut self, listener: Box<dyn FnMut(&str) + Send>);
    /// Removes the registered visibility-change listener.
    fn remove_visibility_listener(&mut self);
}

/// Installs focus and visibility refresh listeners, invoking `refresh` on window focus and whenever
/// a visibility change reports `"visible"`. [`uninstall_accessibility_refresh`] removes both
/// listeners (the TS cleanup function).
pub fn install_accessibility_refresh<W, D, R>(refresh: R, window_events: &mut W, document_events: &mut D)
where
    W: WindowFocusEvents,
    D: DocumentVisibilityEvents,
    R: Fn() + Send + Sync + 'static,
{
    let refresh = std::sync::Arc::new(refresh);
    let on_focus = {
        let refresh = std::sync::Arc::clone(&refresh);
        Box::new(move || refresh())
    };
    let on_visibility = Box::new(move |state: &str| {
        if state == "visible" {
            refresh();
        }
    });
    window_events.add_focus_listener(on_focus);
    document_events.add_visibility_listener(on_visibility);
}

/// Removes both listeners installed by [`install_accessibility_refresh`].
pub fn uninstall_accessibility_refresh<W, D>(window_events: &mut W, document_events: &mut D)
where
    W: WindowFocusEvents,
    D: DocumentVisibilityEvents,
{
    window_events.remove_focus_listener();
    document_events.remove_visibility_listener();
}

/// `ComputerUseRefreshState` (`renderer/lib/computer-use-readiness.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComputerUseRefreshState {
    /// Whether a manual refresh is currently running.
    pub refreshing: bool,
    /// Last refresh error, cleared by a fresh start or success.
    pub error: Option<String>,
}

/// `ComputerUseRefreshEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerUseRefreshEvent {
    /// Refresh started.
    Start,
    /// Direct or background status succeeded.
    Succeeded,
    /// Refresh failed.
    Failed {
        /// Error message.
        error: String,
    },
}

/// `reduceComputerUseRefreshState`: a fresh status always replaces any stale manual-retry error.
#[must_use]
pub fn reduce_computer_use_refresh_state(
    _state: &ComputerUseRefreshState,
    event: ComputerUseRefreshEvent,
) -> ComputerUseRefreshState {
    match event {
        ComputerUseRefreshEvent::Start => ComputerUseRefreshState { refreshing: true, error: None },
        ComputerUseRefreshEvent::Failed { error } => ComputerUseRefreshState { refreshing: false, error: Some(error) },
        ComputerUseRefreshEvent::Succeeded => ComputerUseRefreshState { refreshing: false, error: None },
    }
}

/// `computerUseReadinessReady`: stale cached readiness cannot survive a failed readiness query.
#[must_use]
pub fn computer_use_readiness_ready(status_ready: bool, status_failed: boolean_alias::Bool) -> bool {
    status_ready && !status_failed
}

mod boolean_alias {
    pub type Bool = bool;
}
