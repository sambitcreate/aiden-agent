//! port-of: renderer/components/settings/diagnostics-settings.test.tsx
//!
//! The TS cases read component and handler sources; Rune has one process, so each case checks
//! the same contract on the real app path instead: the UI error reporter
//! ([`aiden_desktop::App::report_ui_event`], the `diagnostics:renderer-event` handler) admits
//! categorical reports through the main-owned limiter, and About → Diagnostics shows the damaged
//! chat notice, local-only controls, and explicit session-only crash capture. Crash-capture e2e
//! tests run in isolated child invocations of this test binary so the process-wide panic hook
//! never races deliberate panics in sibling e2e tests under plain `cargo test`.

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

fn open_about(app: &mut AppHarness) {
    app.click_button("Settings");
    app.h.settle();
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("the diagnostics controls", |a| a.has_text_containing("Nothing is uploaded automatically."));
}

const CRASH_QUESTION: &str = "Enable local crash capture?";
const CRASH_E2E_CHILD_MARKER: &str = ".aiden-crash-e2e-child";

fn run_isolated_crash_e2e(child_test: &str) {
    let dir = tempfile::tempdir().expect("marker dir");
    std::fs::write(dir.path().join(CRASH_E2E_CHILD_MARKER), "").expect("write child marker");
    let output = std::process::Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", child_test, "--nocapture"])
        .current_dir(dir.path())
        .output()
        .expect("spawn isolated crash e2e child");
    let log = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{child_test} failed:\n{log}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("finished")).unwrap_or_default(),
        "yes",
        "{child_test} did not complete:\n{log}"
    );
}

fn set_dump_age(path: &std::path::Path, age: std::time::Duration) {
    use aiden_core::Clock as _;
    let now_ms = aiden_core::SystemClock::new().now_ms();
    let then = std::time::Duration::from_millis(now_ms as u64).saturating_sub(age);
    std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open dump for mtime")
        .set_modified(std::time::UNIX_EPOCH + then)
        .expect("set dump mtime");
}

/// Enabling crash capture prunes expired/excess dumps first, lasts for this run only, never
/// silently includes dumps in UI export, and its dumps outlive the run until deleted. Runs in an
/// isolated child process so the process-global panic hook never races concurrent e2e tests.
#[test]
fn crash_capture_is_on_until_restart_and_its_dumps_stay_until_deleted() {
    run_isolated_crash_e2e("diagnostics_settings::crash_capture_lifecycle_child");
}

#[test]
fn crash_capture_lifecycle_child() {
    use std::time::Duration;

    use aiden_analytics::crash_capture::{CrashRecord, CrashTarget, write_crash_dump};
    use aiden_analytics::diagnostic_journal::JournalProfile;
    use aiden_feature_settings::SettingsHost as _;

    if !std::path::Path::new(CRASH_E2E_CHILD_MARKER).exists() {
        return;
    }

    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_about(&mut app);

    // Seed an expired dump (>7 days) and four recent dumps AFTER opening About (whose initial
    // status check already ran) so confirming Enable must prune them itself before starting.
    let dumps_path = app.paths().user_data.join("Crashpad");
    std::fs::create_dir_all(&dumps_path).expect("crashpad dir");
    let expired = dumps_path.join("expired-before-enable.dmp");
    std::fs::write(&expired, "expired").expect("write expired dump");
    set_dump_age(&expired, Duration::from_secs(8 * 24 * 60 * 60));
    let seeded: Vec<std::path::PathBuf> = (0..4)
        .map(|index| {
            let path = dumps_path.join(format!("seed-{index}.dmp"));
            std::fs::write(&path, format!("seed-{index}")).expect("write seeded dump");
            set_dump_age(&path, Duration::from_secs(40 - (index as u64) * 10));
            path
        })
        .collect();

    app.click_button("Enable…");
    app.wait_until("the question", |a| a.has_text_containing(CRASH_QUESTION));
    app.click_button("Enable until restart");
    app.wait_until("the success toast", |a| a.has_text("Diagnostic mode is active until Aiden restarts."));
    app.wait_until("the question to close", |a| !a.has_text_containing(CRASH_QUESTION));
    assert!(!expired.exists(), "confirming Enable must prune expired (>7d) dumps");
    assert!(!seeded[0].exists(), "confirming Enable must prune excess (>3) dumps");
    for kept in &seeded[1..] {
        assert!(kept.exists(), "newest 3 dumps must be retained: {}", kept.display());
    }
    assert!(app.has_text_containing("Active until Aiden restarts. 3 local crash dumps retained."));
    assert!(app.is_disabled("button", "Active until restart"));
    let active_status = app.state().diagnostics_status().expect("active diagnostics status");
    assert_eq!((active_status.crash_capture_active, active_status.crash_dump_count), (true, 3));
    assert!(app.state().flush_diagnostics());
    let started = records(&app, "diagnostic-mode-enabled");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["level"].as_str(), Some("warn"));
    assert_eq!(started[0]["area"].as_str(), Some("diagnostics"));
    assert_eq!(started[0]["outcome"].as_str(), Some("started"));
    assert_eq!(started[0]["fields"]["uploadEnabled"].as_bool(), Some(false));

    let mut app = app.relaunch_with(|profile| {
        let dumps_path = profile.paths.user_data.join("Crashpad");
        if let Ok(entries) = std::fs::read_dir(&dumps_path) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().ends_with(".dmp") {
                    drop(std::fs::remove_file(entry.path()));
                }
            }
        }
        let target =
            CrashTarget { dumps_path, app_version: "1.2.3".to_owned(), runtime_profile: JournalProfile::Development };
        write_crash_dump(&target, &CrashRecord { message: "view failed".to_owned(), ..CrashRecord::default() })
            .unwrap();
    });
    open_about(&mut app);
    assert!(app.has_text_containing("Off by default."));
    assert!(app.button("Enable…").is_some() && !app.is_disabled("button", "Enable…"));
    let status = app.state().diagnostics_status().expect("diagnostics status");
    assert_eq!((status.crash_capture_active, status.crash_dump_count), (false, 1));

    // Normal UI export never silently includes crash dumps, and the journal's
    // `diagnostic-mode-enabled` record survives export validation.
    let export_path = app.paths().user_data.join("ui-export.json.gz");
    app.h.update(|s, _| s.export_diagnostics(&export_path).expect("privacy-safe export"));
    let exported = aiden_analytics::diagnostic_support::read_diagnostic_export(&export_path).expect("read export");
    assert!(exported.get("crashDumps").is_none(), "UI export must never silently include crash dumps");
    let exported_mode_events: Vec<_> = aiden_analytics::diagnostic_support::export_general_records(&exported)
        .into_iter()
        .filter(|record| record.get("event").and_then(aiden_json::Value::as_str) == Some("diagnostic-mode-enabled"))
        .collect();
    assert_eq!(exported_mode_events.len(), 1);
    assert_eq!(
        exported_mode_events[0]
            .get("fields")
            .and_then(|fields| fields.get("uploadEnabled"))
            .and_then(aiden_json::Value::as_bool),
        Some(false)
    );

    app.click_button("Delete…");
    app.wait_until("the delete confirmation", |a| a.button("Delete diagnostic data").is_some());
    app.click_button("Delete diagnostic data");
    app.wait_until("the dump to go", |a| a.state().diagnostics_status().is_some_and(|s| s.crash_dump_count == 0));
    std::fs::write("finished", "yes").expect("write finished marker");
}

/// Capture that can't write says so, stays off and leaves the question open for another try.
#[test]
fn crash_capture_that_cannot_write_keeps_the_question_open() {
    run_isolated_crash_e2e("diagnostics_settings::crash_capture_unwritable_child");
}

#[test]
fn crash_capture_unwritable_child() {
    if !std::path::Path::new(CRASH_E2E_CHILD_MARKER).exists() {
        return;
    }

    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_about(&mut app);
    let dumps = app.paths().user_data.join("Crashpad");
    drop(std::fs::remove_dir_all(&dumps));
    std::fs::write(&dumps, "not a directory").unwrap();
    app.click_button("Enable…");
    app.wait_until("the question", |a| a.has_text_containing(CRASH_QUESTION));
    app.click_button("Enable until restart");
    app.wait_until("the failure toast", |a| {
        a.state().live_toasts().iter().any(|t| t == "Aiden could not enable local crash capture.")
    });
    assert!(app.has_text_containing(CRASH_QUESTION));
    assert!(app.state().flush_diagnostics());
    assert!(records(&app, "diagnostic-mode-enabled").is_empty());

    std::fs::remove_file(&dumps).unwrap();
    app.click_button("Enable until restart");
    app.wait_until("capture to turn on", |a| a.has_text_containing("Active until Aiden restarts."));
    assert!(!app.has_text_containing(CRASH_QUESTION));
    assert!(app.state().flush_diagnostics());
    let started = records(&app, "diagnostic-mode-enabled");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["fields"]["uploadEnabled"].as_bool(), Some(false));
    std::fs::write("finished", "yes").expect("write finished marker");
}
