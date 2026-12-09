//! port-of: renderer/components/settings/diagnostics-settings.test.tsx
//!
//! The TS cases read component and handler sources; Rune has one process, so each case checks
//! the same contract on the real app path instead: the UI error reporter
//! ([`aiden_desktop::App::report_ui_event`], the `diagnostics:renderer-event` handler) admits
//! categorical reports through the main-owned limiter, and About → Diagnostics shows the damaged
//! chat notice. The two crash-capture cases are excluded to v0.3 (Crashpad crash reporting,
//! docs/plans/rust-rune-port/tests.md "Later milestones": "v0.3: ... `crash-reporting`").

use aiden_analytics::renderer_diagnostics::quarantined_chats_notice;
use aiden_desktop::diagnostics::{UiErrorContext, UiErrorKind, UiErrorReport};
use aiden_e2e::{AppHarness, Options};
use serde_json::Value;

fn journal(app: &AppHarness) -> String {
    std::fs::read_to_string(app.paths().user_data.join("logs").join("aiden-dev.log")).unwrap_or_default()
}

fn records(app: &AppHarness, event: &str) -> Vec<Value> {
    journal(app)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["event"].as_str() == Some(event))
        .collect()
}

fn aggregate(error_type: &str, count: u32) -> UiErrorReport {
    UiErrorReport {
        kind: UiErrorKind::GlobalError,
        error_type: error_type.to_owned(),
        context: UiErrorContext::Window,
        suppressed: Some(count),
        error: None,
    }
}

/// ts: renderer fault forwarding is main-policy-owned, categorical, and rate-limited
#[test]
fn renderer_fault_forwarding_is_main_policy_owned_categorical_and_rate_limited() {
    let app = AppHarness::launch(Options::default());
    let state = app.state();
    // `state.sent < policy.maxPerKey`: three samples per kind/type/context, then refused.
    let accepted: Vec<bool> = (0..4)
        .map(|_| {
            state.report_ui_error(UiErrorKind::GlobalError, "TypeError", Some("renderer-private-message")).accepted
        })
        .collect();
    assert_eq!(accepted, [true, true, true, false]);
    // Another key has its own allowance.
    assert!(state.report_ui_error(UiErrorKind::GlobalError, "RangeError", None).accepted);
    // `suppressed`: one aggregate per key and window.
    assert!(state.report_ui_event(aggregate("TypeError", 7)).accepted);
    assert!(!state.report_ui_event(aggregate("TypeError", 9)).accepted);
    // The uncaught, caught and recoverable reporters each reach the journal under their kind.
    for (kind, event) in [
        (UiErrorKind::ReactUncaught, "renderer-react-uncaught"),
        (UiErrorKind::ReactCaught, "renderer-react-caught"),
        (UiErrorKind::ReactRecoverable, "renderer-react-recoverable"),
    ] {
        assert!(state.report_ui_error(kind, "Error", None).accepted, "{event}");
    }
    assert!(state.flush_diagnostics());
    let global = records(&app, "renderer-global-error");
    assert_eq!(global.len(), 5, "3 TypeError samples, 1 RangeError, 1 aggregate");
    let last = global.last().expect("aggregate");
    assert_eq!(last["level"].as_str(), Some("warn"));
    assert_eq!(last["fields"]["suppressed"].as_f64(), Some(7.0));
    for event in ["renderer-react-uncaught", "renderer-react-caught", "renderer-react-recoverable"] {
        let record = records(&app, event);
        assert_eq!(record.len(), 1, "{event}");
        assert_eq!(record[0]["fields"]["failurePhase"].as_str(), Some("renderer-react"));
        assert_eq!(record[0]["fields"]["rendererContext"].as_str(), Some("root"));
    }
    // Categorical only: the error text never reaches the record.
    assert!(!journal(&app).contains("renderer-private-message"));

    // Main owns the policy: forwarding off records nothing.
    let off = AppHarness::launch(Options::default().with_env("AIDEN_DISABLE_RENDERER_DIAGNOSTICS", "1"));
    assert!(!off.state().report_ui_error(UiErrorKind::GlobalError, "TypeError", None).accepted);
    assert!(off.state().flush_diagnostics());
    assert!(records(&off, "renderer-global-error").is_empty());
}

/// ts: diagnostic IPC surface does not retain the arbitrary devlog writer
#[test]
fn diagnostic_ipc_surface_does_not_retain_the_arbitrary_devlog_writer() {
    let app = AppHarness::launch(Options::default());
    let state = app.state();
    // `parseRendererReport`: a report outside the contract is refused before anything is written.
    assert!(!state.report_ui_event(aggregate("TypeError", 0)).accepted, "suppression count out of range");
    assert!(!state.report_ui_event(aggregate("TypeError", 10_001)).accepted, "suppression count out of range");
    // An open-string type is folded into the closed allowlist, never written as given.
    let sample = state.report_ui_error(UiErrorKind::GlobalError, "SecretCustomerFailure", Some("devlog text"));
    assert!(sample.accepted);
    assert!(state.report_ui_event(aggregate("TypeError", 2)).accepted);
    assert!(state.flush_diagnostics());
    let written = records(&app, "renderer-global-error");
    assert_eq!(written.len(), 2);
    // `rendererDiagnosticClassification(report.errorType, report.suppressed)` and `failurePhase:`.
    let first = &written[0];
    assert_eq!(first["level"].as_str(), Some("error"));
    assert_eq!(first["code"].as_str(), Some("renderer-exception"));
    assert_eq!(first["outcome"].as_str(), Some("failed"));
    assert_eq!(first["fields"]["failurePhase"].as_str(), Some("renderer-script"));
    assert_eq!(first["fields"]["rendererContext"].as_str(), Some("window"));
    assert_eq!(first["fields"]["referenceId"].as_str(), Some(sample.reference_id.as_str()));
    assert_ne!(first["fields"]["errorType"].as_str(), Some("SecretCustomerFailure"));
    let second = &written[1];
    assert_eq!(second["outcome"].as_str(), Some("degraded"));
    assert_eq!(second["fields"]["suppressed"].as_f64(), Some(2.0));
    let text = journal(&app);
    assert!(!text.contains("devlog text") && !text.contains("SecretCustomerFailure"));
}

/// ts: damaged chat files are reported only when some were set aside
#[test]
fn damaged_chat_files_are_reported_only_when_some_were_set_aside() {
    assert_eq!(quarantined_chats_notice(None), None);
    assert_eq!(quarantined_chats_notice(Some(0.0)), None);
    let one = quarantined_chats_notice(Some(1.0)).unwrap_or_default();
    assert!(one.starts_with("1 damaged chat file ") && one.contains("set it aside unchanged"), "{one}");
    let three = quarantined_chats_notice(Some(3.0)).unwrap_or_default();
    assert!(three.starts_with("3 damaged chat files ") && three.contains("set them aside unchanged"), "{three}");

    // About → Diagnostics says so only when a damaged chat file was set aside.
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let chats = app.paths().user_data.join("chats");
    std::fs::create_dir_all(&chats).unwrap();
    std::fs::write(chats.join(".chat-1.json.0b1d6c1e-4d0e-4b7f-9b5a-3c2d1e0f9a8b.corrupt"), "{").unwrap();
    app.click_button("Settings");
    app.h.settle();
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("the damaged chat notice", |a| a.has_text_containing("1 damaged chat file could not be opened."));
}

/// ts: Settings exposes local-only reveal export delete and explicit crash consent
#[test]
fn settings_exposes_local_only_reveal_export_delete_and_explicit_crash_consent() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    app.h.settle();
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("the diagnostics controls", |a| a.has_text_containing("Nothing is uploaded automatically."));
    // Local-only evidence: reveal, export and delete, and the explicit crash consent row.
    for label in ["Reveal", "Export…", "Delete…", "Enable…"] {
        assert!(app.button(label).is_some(), "{label} is missing");
    }
    assert!(app.has_text_containing("Off by default."));
    assert!(app.has_text_containing("may contain sensitive app or workspace data"));
    // The destructive delete confirmation and its focus return.
    app.click_button("Delete…");
    app.wait_until("the delete confirmation", |a| a.has_text_containing("Delete local diagnostic data?"));
    assert!(app.button("Delete diagnostic data").is_some());
}

/// ts: crash capture keeps its sensitivity warning on the row and its retention in a hint
#[test]
fn crash_capture_keeps_its_sensitivity_warning_on_the_row_and_its_retention_in_a_hint() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    app.h.settle();
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("the Crash capture row", |a| a.has_text_containing("Off by default."));
    assert!(app.has_text_containing("may contain sensitive app or workspace data"));
    app.click_button("About crash capture");
    app.wait_until("the crash capture hint", |a| a.has_text_containing("never uploaded automatically"));
    assert!(app.has_text_containing("at most three, for seven days"));
}
