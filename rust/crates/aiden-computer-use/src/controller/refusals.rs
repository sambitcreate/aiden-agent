//! What a refused or uncertain `cua-driver` action tells the model: the next step, whether the
//! capture still holds, and the driver's own recovery hint (`refusalError` in `controller.ts`).

use aiden_json::{Object, Value};

use super::{ComputerUseController, ControllerError, InternalDriverActionError, identifier, safe_string};
use crate::access_gate::COMPUTER_USE_SETUP_REASON;
use crate::safety::ComputerUseSafetyError;

/// The most driver detail a refusal repeats to the model.
const REFUSAL_DETAIL_MAX_CHARS: usize = 1_000;
const DRIVER_REJECTED_PREFIX: &str = "cua-driver rejected the action: ";
const WINDOW_TARGET_REFUSALS: [&str; 6] = [
    "ambiguous_window_target",
    "window_target_not_found",
    "window_id_not_found",
    "window_owner_pid_mismatch",
    "desktop_coordinate_scope_required",
    "element_bounds_unavailable",
];
/// Refusals proving the target lacked keyboard focus or document menu context; nothing was sent.
/// Since 0.37 macOS sends both `window_not_key` (including sibling-window `invoke_menu`) and
/// `target_focus_unconfirmed` (`press_key`).
const FOCUS_REFUSALS: [&str; 2] = ["window_not_key", "target_focus_unconfirmed"];
const READINESS_REFUSALS: [&str; 3] =
    ["windowserver_connection_invalid", "permission_required", "direct_capture_consent_required"];
const FOREGROUND_REFUSALS: [&str; 2] = ["background_unavailable", "electron_main_process_unavailable"];

impl ComputerUseController {
    pub(super) fn refusal_error(&self, error: InternalDriverActionError) -> ControllerError {
        let detail: String = error.message.chars().take(REFUSAL_DETAIL_MAX_CHARS).collect();
        let code = error.code.as_deref();
        if error.execution_unknown || code == Some("foreground_partial_unknown") {
            self.invalidate_active_target_snapshot();
            let suffix = code.map(|c| format!(" ({c})")).unwrap_or_default();
            return ComputerUseSafetyError::new(
                "execution_unknown",
                format!(
                    "cua-driver could not report whether this action ran{suffix}; it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. ({detail})"
                ),
            )
            .into();
        }
        if code == Some("stale_element_token") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "stale_element",
                format!("The element token from the latest capture is no longer valid. Capture the window again before acting. ({detail})"),
            )
            .into();
        }
        if code == Some("screenshot_context_missing") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "snapshot_required",
                format!("cua-driver holds no screenshot of this window from this session. Capture it again with a screenshot before using pixel coordinates. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && WINDOW_TARGET_REFUSALS.contains(&c)
        {
            self.clear_target();
            return ComputerUseSafetyError::new(
                "target_unavailable",
                format!("The captured window no longer resolves to one exact target ({c}). Call list_windows, then capture the intended pid and window_id again. ({detail})"),
            )
            .into();
        }
        if code == Some("write_not_applied") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "write_not_applied",
                format!("cua-driver read the control back and the value did not change. Capture the window again and choose another route (an element click or the key action) instead of repeating set_value. ({detail})"),
            )
            .into();
        }
        if code == Some("screen_locked") {
            // Display sleep, a screen saver or the lock hides every app's windows, and foreground
            // input would reach the lock screen: never suggest a foreground retry.
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "screen_locked",
                format!("The screen is locked or showing the screen saver, so cua-driver refused to send input. Wake and unlock the Mac, then capture the window again before acting; do not retry in the foreground while locked. ({detail})"),
            )
            .into();
        }
        if code == Some("select_menu_would_raise_window") {
            // Clicking a background web <select> would raise the browser window; nothing was sent,
            // so the capture stays, and set_value chooses an option in the background.
            return ComputerUseSafetyError::new(
                "select_menu_would_raise_window",
                format!("Opening a web <select> menu in the background would raise the window, so nothing was sent. Choose the option with action \"set_value\" on that element instead, or retry with delivery_mode \"foreground\" if you need to open the menu visibly. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && FOCUS_REFUSALS.contains(&c)
        {
            return ComputerUseSafetyError::new(
                "focus_unconfirmed",
                format!("The target did not have keyboard focus, so nothing was sent. Click the element first or capture again. ({detail})"),
            )
            .into();
        }
        let readiness = if let Some(c) = code
            && READINESS_REFUSALS.contains(&c)
        {
            Some(c)
        } else if code == Some("background_unavailable")
            && error.reason.as_deref() == Some("windowserver_connection_invalid")
        {
            Some("windowserver_connection_invalid")
        } else {
            None
        };
        if let Some(r) = readiness {
            return ComputerUseSafetyError::new(
                "permission_required",
                format!("macOS has not granted Aiden Computer Use what this action needs ({r}). {COMPUTER_USE_SETUP_REASON} ({detail})"),
            )
            .into();
        }
        if code == Some("background_unavailable")
            && (error.reason.as_deref() == Some("drag_and_drop_session")
                || error.effect.as_deref().is_some_and(|e| e != "refused"))
        {
            self.invalidate_active_target_snapshot();
            if error.reason.as_deref() == Some("drag_and_drop_session") {
                return ComputerUseSafetyError::new(
                    "drag_released",
                    format!("The background drag started a macOS drag-and-drop session and was released at once, so the drop did not land at the requested point but the window may have changed. Capture the window again and check what changed. Prefer a route that is not a drag (a button, menu, or key action); only if nothing changed and the drag is the only route, retry it with delivery_mode \"foreground\", which visibly fronts the window and needs its own approval. ({detail})"),
                )
                .into();
            }
            let eff = error.effect.as_deref().map(|e| format!(" (effect {e})")).unwrap_or_default();
            return ComputerUseSafetyError::new(
                "execution_unknown",
                format!("cua-driver stopped this background action after some input was already sent{eff}, so it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && FOREGROUND_REFUSALS.contains(&c)
        {
            return ComputerUseSafetyError::new(
                "foreground_required",
                format!("cua-driver cannot deliver this action in the background. Retry it with delivery_mode \"foreground\", which visibly fronts the window and needs its own approval. ({detail})"),
            )
            .into();
        }
        ControllerError::DriverAction { message: error.message, code: error.code }
    }
}

/// The refusal's machine code, wherever this driver version puts it.
pub(super) fn refusal_code(structured: Option<&Object>) -> Option<String> {
    let s = structured?;
    identifier(
        s.get("code")
            .or_else(|| s.get("refusal").and_then(Value::as_object).and_then(|r| r.get("code")))
            .or_else(|| s.get("error").and_then(Value::as_object).and_then(|e| e.get("code"))),
    )
}

/// Bounded recovery hint from `error.hint`, `refusal.hint`, or the top-level `hint` 0.38 sends.
pub(super) fn refusal_hint(structured: Option<&Object>) -> Option<String> {
    let s = structured?;
    let nested = |key: &str| s.get(key).and_then(Value::as_object).and_then(|o| o.get("hint"));
    [nested("error"), nested("refusal"), s.get("hint")]
        .into_iter()
        .filter_map(|hint| safe_string(hint, 1_000))
        .map(|hint| hint.trim().to_owned())
        .find(|hint| !hint.is_empty())
}

/// The driver's own text plus its recovery hint, which must survive [`REFUSAL_DETAIL_MAX_CHARS`]
/// however long the text is: the hint tells the model the next step.
pub(super) fn rejected_action_message(text: &str, hint: Option<&str>) -> String {
    const SEPARATOR: &str = " — ";
    let raw = text.trim();
    let detail = match hint {
        None => raw.chars().take(2_000).collect(),
        Some(hint) => {
            let budget = REFUSAL_DETAIL_MAX_CHARS - DRIVER_REJECTED_PREFIX.len();
            let capped: String = raw.chars().take(budget).collect();
            if capped.contains(hint) {
                capped
            } else {
                let used = hint.chars().count() + SEPARATOR.chars().count();
                let bounded: String = raw.chars().take(budget.saturating_sub(used)).collect();
                match bounded.trim_end() {
                    "" => hint.chars().take(budget).collect(),
                    bounded => format!("{bounded}{SEPARATOR}{hint}"),
                }
            }
        }
    };
    if detail.is_empty() {
        "cua-driver rejected the action.".to_owned()
    } else {
        format!("{DRIVER_REJECTED_PREFIX}{detail}")
    }
}
