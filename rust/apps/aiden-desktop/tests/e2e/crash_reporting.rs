//! port-of: tests/e2e/crash-reporting.spec.ts
//!
//! E2E has no project key, so nothing can reach PostHog. `AIDEN_ANALYTICS_DEBUG=1` routes every
//! message through the same outgoing guard into the dev log, which is what these checks read.
//! Sending, consent, sanitizing and the pending-crash file are the real code paths in the real app.
//!
//! Electron has separate renderer processes; Rune runs one process, so a renderer report enters
//! through the same diagnostics journal with the renderer's raw fields attached, and a process
//! death is the same journal event Electron's monitor would write.

use std::sync::Arc;

use aiden_analytics::crash::PENDING_CRASH_FILE;
use aiden_analytics::sanitize::ErrorInput;
use aiden_analytics::service::AnalyticsService;
use aiden_core::Clock;
use aiden_desktop::diagnostics::{UiErrorContext, UiErrorKind, UiErrorReport};
use aiden_e2e::{AppHarness, Options};

const SECRET: &str = "my landlord refuses to fix the mould";

fn debug_lines(app: &AppHarness) -> Vec<String> {
    let path = app.paths().user_data.join("logs").join("aiden-dev.log");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("[analytics debug]"))
        .map(str::to_owned)
        .collect()
}

fn reports(app: &AppHarness, needle: &str) -> usize {
    debug_lines(app).iter().filter(|line| line.contains(needle)).count()
}

fn analytics(app: &AppHarness) -> Arc<AnalyticsService> {
    Arc::clone(&app.state().services.analytics)
}

fn raw_error(message: &str) -> Arc<dyn std::any::Any + Send + Sync> {
    Arc::new(ErrorInput::error(
        "TypeError",
        message,
        format!(
            "TypeError: {message}\n    at run (/Applications/Aiden.app/Contents/Resources/app.asar/build/main/index.js:9:1)"
        ),
    ))
}

fn dispatch(
    app: &AppHarness,
    event: &str,
    fields: Option<aiden_json::Value>,
    raw: Option<Arc<dyn std::any::Any + Send + Sync>>,
) {
    let event = aiden_analytics::crash::CrashDiagnosticEvent {
        event: event.to_owned(),
        fields: fields.and_then(|value| value.as_object().cloned()),
    };
    let detail = aiden_analytics::crash::CrashDiagnosticDetail { raw_error: raw, during_shutdown: false };
    analytics(app).handle_diagnostic_event(&event, Some(&detail));
}

fn wait_for(app: &mut AppHarness, label: &str, check: impl Fn(&AppHarness) -> bool) {
    app.wait_until(label, check);
}

/// ts: uncaught errors, process deaths and a fatal main crash are reported, sanitized, across a relaunch
#[test]
fn uncaught_errors_process_deaths_and_a_fatal_main_crash_are_reported_sanitized_across_a_relaunch() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_env("AIDEN_ANALYTICS_DEBUG", "1")
            .with_env("AIDEN_ANALYTICS", "1")
            .with_env("DO_NOT_TRACK", "0"),
    );
    let pending = app.paths().user_data.join(PENDING_CRASH_FILE);

    // Nothing is reported until onboarding has shown the usage data row.
    assert!(app.has_text_containing("Set up Aiden"));
    assert!(app.state().report_ui_error(UiErrorKind::GlobalError, "TypeError", Some("before the notice")).accepted);
    app.finish_lm_studio_onboarding();
    wait_for(&mut app, "app_opened", |a| reports(a, "app_opened") == 1);
    assert_eq!(reports(&app, "$exception"), 0, "a crash from before the notice is never reported");

    // A renderer error: raw fields cross the boundary and are sanitized in main.
    assert!(
        app.state()
            .report_ui_event(UiErrorReport {
                kind: UiErrorKind::GlobalError,
                error_type: "TypeError".into(),
                context: UiErrorContext::Window,
                suppressed: None,
                error: Some(aiden_analytics::renderer_diagnostics::RendererErrorDetails {
                    name: Some("TypeError".into()),
                    message: Some(format!("{SECRET} at /Users/jane/private/notes.md")),
                    stack: Some(format!(
                        "TypeError: {SECRET}\n    at save (file:///Applications/Aiden.app/Contents/Resources/app.asar/build/renderer/app.js:1:1)"
                    )),
                }),
            })
            .accepted
    );
    wait_for(&mut app, "the renderer exception", |a| reports(a, "\"source\":\"renderer\"") == 1);

    // A renderer rejection takes the same path.
    assert!(
        app.state()
            .report_ui_event(UiErrorReport {
                kind: UiErrorKind::UnhandledRejection,
                error_type: "Error".into(),
                context: UiErrorContext::Window,
                suppressed: None,
                error: Some(aiden_analytics::renderer_diagnostics::RendererErrorDetails {
                    name: Some("Error".into()),
                    message: Some(SECRET.into()),
                    stack: Some(format!(
                        "Error: {SECRET}\n    at load (file:///Applications/Aiden.app/Contents/Resources/app.asar/build/renderer/app.js:2:1)"
                    )),
                }),
            })
            .accepted
    );
    wait_for(&mut app, "the renderer rejection", |a| {
        reports(a, "\"source\":\"renderer\"") == 2 && reports(a, "\"origin\":\"unhandled_rejection\"") == 1
    });

    // A main-process rejection the app survives is an error, not a fatal, with nothing on disk.
    dispatch(&app, "unhandled-rejection", None, Some(raw_error(SECRET)));
    wait_for(&mut app, "the main rejection", |a| {
        reports(a, "\"source\":\"main\"") >= 1 && reports(a, "\"origin\":\"unhandled_rejection\"") >= 1
    });
    assert!(!pending.exists());

    // A renderer process dies: reported once, categorical only.
    dispatch(&app, "renderer-process-gone", Some(aiden_json::json!({ "reason": "crashed", "exitCode": 9 })), None);
    wait_for(&mut app, "the process death", |a| reports(a, "\"kind\":\"renderer\"") == 1);

    // A fatal main-process exception whose process does not survive. Electron writes this record
    // from its crash path; the shared sanitizer and writer are the same call the service makes.
    let state = aiden_desktop::providers::analytics::analytics_state(&app.state().services.stores);
    let run_id = std::fs::read_to_string(app.paths().user_data.join("analytics-run.marker")).ok();
    let context = {
        let mut context = aiden_analytics::ExceptionContext::new(
            aiden_analytics::ExceptionSource::Main,
            aiden_analytics::ExceptionLevel::Fatal,
        );
        context.process_type = Some(aiden_analytics::ExceptionProcessType::Browser);
        context.origin = Some(aiden_analytics::ExceptionOrigin::UncaughtException);
        context.uptime_seconds = Some(90.0);
        context.app_version = Some("1.40.0".into());
        context
    };
    let exception = aiden_analytics::sanitize::sanitize_exception(
        &ErrorInput::error(
            "TypeError",
            SECRET,
            format!(
                "TypeError: {SECRET}\n    at run (/Applications/Aiden.app/Contents/Resources/app.asar/build/main/index.js:9:1)"
            ),
        ),
        &["/Applications/Aiden.app/Contents/Resources/app.asar".to_owned()],
    );
    aiden_analytics::crash::write_pending_crash_sync(
        &app.paths().user_data,
        &exception,
        &context,
        app.clock.now_ms(),
        &aiden_analytics::crash::PendingCrashIdentity {
            install_id: state.install_id.clone(),
            run_id,
            ..Default::default()
        },
    );
    assert!(pending.exists(), "the crash reaches disk first");
    let record = std::fs::read_to_string(&pending).unwrap();
    assert!(!record.contains("landlord"));
    assert!(record.contains("[message withheld]"));

    let mut app = app.relaunch_after_crash(|_| {});
    wait_for(&mut app, "the replayed crash", |a| reports(a, "\"origin\":\"pending_crash\"") == 1);
    wait_for(&mut app, "after_crash", |a| {
        reports(a, "app_opened") >= 1 && reports(a, "\"launch_kind\":\"after_crash\"") >= 1
    });
    assert!(!pending.exists(), "the acknowledged record is removed");
    assert_eq!(reports(&app, "unclean_exit"), 0, "the crash explains the unclean exit");

    let everything = debug_lines(&app).join("\n");
    for leak in ["landlord", "mould", "jane", "notes.md"] {
        assert!(!everything.contains(leak), "leaked {leak}");
    }
}
