//! port-of: main/services/computer-use/computer-use-tool.test.ts
//! How the controller reports each driver refusal, and whether the capture survives it.

use super::*;

async fn refuse_after_capture(
    code: &str,
    tool: &str,
    args: &Value,
) -> (Harness, aiden_computer_use::controller::ControllerError) {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let code_s = code.to_owned();
    let tool_s = tool.to_owned();
    h.session.set_sync_handler(
        move |name, a, driver| {
            if name == tool_s { refused_action(&code_s) } else { driver.call(name, a) }
        },
    );
    let app = h.controller.approval_for(args, None).await.unwrap().unwrap();
    h.controller.authorize(code, args, &app).unwrap();
    let err = h.controller.execute(code, args, None).await.unwrap_err();
    (h, err)
}

/// ts: write_not_applied invalidates the capture and asks for another route
#[tokio::test]
async fn write_not_applied_invalidates_the_capture_and_asks_for_another_route() {
    let (h, err) = refuse_after_capture(
        "write_not_applied",
        "set_value",
        &json!({ "action": "set_value", "element": 1, "value": "Blue" }),
    )
    .await;
    assert_eq!(err.code(), Some("write_not_applied"));
    assert!(
        err.to_string().starts_with(
            "cua-driver read the control back and the value did not change. Capture the window again and choose another route (an element click or the key action) instead of repeating set_value."
        ),
        "{err}"
    );
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: ${code} reports that nothing was sent and keeps the capture
#[tokio::test]
async fn focus_unconfirmed_codes_report_nothing_sent_and_keep_capture() {
    for code in ["window_not_key", "target_focus_unconfirmed"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("focus_unconfirmed"));
        assert!(
            err.to_string().starts_with(
                "The target did not have keyboard focus, so nothing was sent. Click the element first or capture again."
            ),
            "{err}"
        );
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        assert!(capture_still_usable(&h.controller).await);
        h.controller.close().await;
    }
}

/// ts: ${code} is reported as unfinished macOS setup
#[tokio::test]
async fn setup_codes_are_reported_as_unfinished_macos_setup() {
    for code in ["windowserver_connection_invalid", "permission_required", "direct_capture_consent_required"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("permission_required"));
        assert!(err.to_string().contains(COMPUTER_USE_SETUP_REASON));
        assert!(err.to_string().contains(code));
        h.controller.close().await;
    }
}

/// Second TS loop sharing the same template title as line 1429 (`computer-use-tool.test.ts:2148`).
#[tokio::test]
async fn coordinate_scope_codes_drop_the_active_target_and_ask_to_recapture() {
    for code in ["desktop_coordinate_scope_required", "element_bounds_unavailable"] {
        let (h, err) = refuse_after_capture(code, "type_text", &json!({ "action": "type", "text": "hi" })).await;
        assert_eq!(err.code(), Some("target_unavailable"));
        assert!(err.to_string().contains("list_windows"));
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
        assert!(
            h.controller
                .approval_for(&json!({ "action": "type", "text": "hi" }), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("No active window")
        );
        h.controller.close().await;
    }
}

/// ts: foreground_partial_unknown is an unknown execution that invalidates the capture
#[tokio::test]
async fn foreground_partial_unknown_is_an_unknown_execution_that_invalidates_the_capture() {
    let (h, err) =
        refuse_after_capture("foreground_partial_unknown", "type_text", &json!({ "action": "type", "text": "hello" }))
            .await;
    assert_eq!(err.code(), Some("execution_unknown"));
    assert!(err.to_string().contains("may already have taken effect"));
    assert!(err.to_string().contains("never repeat"));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: electron_main_process_unavailable asks for an approved foreground retry
#[tokio::test]
async fn electron_main_process_unavailable_asks_for_an_approved_foreground_retry() {
    let (h, err) = refuse_after_capture(
        "electron_main_process_unavailable",
        "type_text",
        &json!({ "action": "type", "text": "hi" }),
    )
    .await;
    assert_eq!(err.code(), Some("foreground_required"));
    assert!(err.to_string().contains("delivery_mode \"foreground\""));
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: screen_locked invalidates the capture and never suggests a foreground retry
#[tokio::test]
async fn screen_locked_invalidates_the_capture_and_never_suggests_a_foreground_retry() {
    let (h, err) = refuse_after_capture("screen_locked", "type_text", &json!({ "action": "type", "text": "hi" })).await;
    assert_eq!(err.code(), Some("screen_locked"));
    let message = err.to_string();
    assert!(message.contains("Wake and unlock the Mac"), "{message}");
    assert!(message.contains("do not retry in the foreground"), "{message}");
    assert!(!message.contains("Retry it with delivery_mode"), "{message}");
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// ts: select_menu_would_raise_window keeps the capture and steers to set_value
#[tokio::test]
async fn select_menu_would_raise_window_keeps_the_capture_and_steers_to_set_value() {
    let (h, err) =
        refuse_after_capture("select_menu_would_raise_window", "click", &json!({ "action": "click", "element": 0 }))
            .await;
    assert_eq!(err.code(), Some("select_menu_would_raise_window"));
    let message = err.to_string();
    assert!(message.contains("nothing was sent"), "{message}");
    assert!(message.contains("\"set_value\""), "{message}");
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// Captures, then answers the next click with `response` and returns the controller's error.
async fn click_answered_with(response: Value) -> aiden_computer_use::controller::ControllerError {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(
        move |name, args, driver| {
            if name == "click" { response.clone() } else { driver.call(name, args) }
        },
    );
    let result = approved_result(&h.controller, "click", &json!({ "action": "click", "element": 0 })).await;
    h.controller.close().await;
    result.expect_err("the driver refused the click")
}

/// ts: isError 0.38 refusal preserves bounded top-level recovery hint alongside code, effect, reason, and execution_state
#[tokio::test]
async fn is_error_refusal_preserves_the_bounded_top_level_recovery_hint() {
    // code and hint beside each other at the top level.
    let refused = click_answered_with(json!({
        "isError": true,
        "content": [{ "type": "text", "text": "select refused" }],
        "structuredContent": {
            "code": "select_menu_would_raise_window",
            "hint": "Choose the option with set_value instead."
        }
    }))
    .await;
    assert_eq!(refused.code(), Some("select_menu_would_raise_window"));
    assert!(refused.to_string().contains("select refused — Choose the option with set_value instead."), "{refused}");

    // effect and reason still decide the mapping.
    let released = click_answered_with(json!({
        "isError": true,
        "content": [{ "type": "text", "text": "drag released" }],
        "structuredContent": {
            "code": "background_unavailable",
            "effect": "partial",
            "reason": "drag_and_drop_session",
            "hint": "Retry in foreground."
        }
    }))
    .await;
    assert_eq!(released.code(), Some("drag_released"));
    assert!(released.to_string().contains("Retry in foreground."), "{released}");

    let unknown = click_answered_with(json!({
        "isError": true,
        "content": [{ "type": "text", "text": "uncertain" }],
        "structuredContent": {
            "code": "action_outcome_mismatch",
            "execution_state": "unknown",
            "hint": "Capture before retrying."
        }
    }))
    .await;
    assert_eq!(unknown.code(), Some("execution_unknown"));
    assert!(unknown.to_string().contains("Capture before retrying."), "{unknown}");
}

/// ts: refused ActionResult falls back to 0.38 top-level recovery hint when error.hint is absent
#[tokio::test]
async fn a_refused_action_result_falls_back_to_the_top_level_recovery_hint() {
    let answer = |error: Value| {
        json!({
            "content": [{ "type": "text", "text": "refused" }],
            "structuredContent": {
                "effect": "refused",
                "route": "accessibility",
                "error": error,
                "hint": "Choose the option with set_value instead.",
                "next_call": { "tool": "get_window_state", "arguments": { "pid": 42, "window_id": 7 } }
            }
        })
    };
    let fallback = click_answered_with(answer(json!({ "code": "select_menu_would_raise_window" }))).await;
    assert_eq!(fallback.code(), Some("select_menu_would_raise_window"));
    assert!(fallback.to_string().contains("Choose the option with set_value instead."), "{fallback}");
    // The error's own hint wins when there is one.
    let own = click_answered_with(answer(json!({ "code": "write_not_applied", "hint": "Pick another route." }))).await;
    assert!(own.to_string().contains("Pick another route."), "{own}");
    assert!(!own.to_string().contains("Choose the option"), "{own}");
}

/// ts: Linux AT-SPI password text role marks secureFieldInCapture just like AXSecureTextField
#[tokio::test]
async fn linux_at_spi_password_text_role_marks_a_secure_field_in_the_capture() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| {
        vec![
            json!({ "role": "entry", "label": "Username", "value": "ada", "frame": { "x": 110, "y": 60, "w": 80, "h": 20 }, "depth": 1 }),
            json!({ "role": "password text", "label": "Secret", "value": "••••••••", "frame": { "x": 110, "y": 90, "w": 80, "h": 20 }, "depth": 1 }),
        ]
    });
    capture(&h.controller, "som").await;
    let descriptor =
        h.controller.approval_for(&json!({ "action": "type", "text": "hunter2" }), None).await.unwrap().unwrap();
    assert_eq!(descriptor.secure_field_in_capture, Some(true));
    h.controller.close().await;
}

/// ts: mapped isError refusal preserves full recovery hint even when driver text exceeds 1,200 chars
#[tokio::test]
async fn a_mapped_refusal_preserves_the_full_recovery_hint_when_the_driver_text_is_long() {
    let hint = "Choose the option with set_value instead.";
    let filler = "Driver diagnostic detail. ".repeat(55);
    assert!(filler.len() > 1_200);
    // Also when the text ends with the hint, past what the refusal keeps.
    for text in [filler.clone(), format!("{filler}{hint}")] {
        let err = click_answered_with(json!({
            "isError": true,
            "content": [{ "type": "text", "text": text }],
            "structuredContent": {
                "effect": "refused",
                "route": "accessibility",
                "error": { "code": "select_menu_would_raise_window" },
                "hint": hint
            }
        }))
        .await;
        assert_eq!(err.code(), Some("select_menu_would_raise_window"));
        assert!(err.to_string().contains(hint), "{err}");
    }
}

/// rust-only: #1245: 0.84.1 refusal codes map to actionable recovery errors with expected snapshot invalidation
#[tokio::test]
async fn refusal_codes_map_to_recovery_errors_with_the_expected_snapshot_invalidation() {
    for (driver_code, expected_code, expected_text, keeps_capture) in [
        ("app_unresponsive", "app_unresponsive", "did not respond", false),
        ("security_prompt_protected", "security_prompt_protected", "security or consent prompt", true),
        ("user_busy", "user_busy", "typing or dragging", true),
        ("element_disabled", "element_disabled", "disables this control", true),
        ("target_occluded", "target_occluded", "covers that target", false),
        ("automation_consent_required", "permission_required", "automation_consent_required", true),
        ("save_indeterminate", "execution_unknown", "save_indeterminate", false),
        ("invalid_element_token", "stale_element", "no longer valid", false),
        ("input_interrupted", "input_interrupted", "Focus left the target window", false),
        ("foreground_unavailable", "foreground_unavailable", "foreground delivery", false),
        ("primary_target_busy", "primary_target_busy", "busy with another input", true),
        ("client_not_bound", "client_not_bound", "not bound for input", true),
        ("stale_revision", "stale_revision", "UI tree changed", false),
    ] {
        let (h, err) = refuse_after_capture(driver_code, "click", &json!({ "action": "click", "element": 0 })).await;
        assert_eq!(err.code(), Some(expected_code), "{driver_code}");
        let message = err.to_string();
        assert!(message.contains(expected_text), "{driver_code}: {message}");
        assert!(message.contains(&format!("{driver_code} from driver")), "the driver's own hint survives: {message}");
        assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready, "{driver_code}");
        assert_eq!(capture_still_usable(&h.controller).await, keeps_capture, "{driver_code}");
        h.controller.close().await;
    }
}

/// `window_target_mismatch` (0.84.1) proves the pid and window no longer belong together.
#[tokio::test]
async fn a_window_target_mismatch_drops_the_active_window() {
    let (h, err) =
        refuse_after_capture("window_target_mismatch", "click", &json!({ "action": "click", "element": 0 })).await;
    assert_eq!(err.code(), Some("target_unavailable"));
    let next = h.controller.approval_for(&json!({ "action": "type", "text": "hi" }), None).await.unwrap_err();
    assert_eq!(next.code(), Some("target_required"));
    h.controller.close().await;
}
