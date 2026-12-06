//! port-of: tests/e2e/diagnostics-production.spec.ts
//!
//! DEVIATION: the TS spec skips unless `AIDEN_E2E_RUNTIME_PROFILE=production`; the Rust harness
//! runs this case with a production-profile environment instead of skipping. The renderer's
//! `ErrorEvent` dispatch is [`App::report_ui_error`], the UI error boundary's analog in Rune (the
//! journal, export and delete paths are the same real code).

use std::path::Path;

use aiden_analytics::diagnostic_support::read_diagnostic_export;
use aiden_desktop::diagnostics::UiErrorKind;
use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;

fn journal(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn includes(path: &Path, needle: &str) -> bool {
    journal(path).contains(needle)
}

/// ts: production profile retains, exports, and deletes only bounded local diagnostics
#[test]
fn production_profile_retains_exports_and_deletes_only_bounded_local_diagnostics() {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_RUNTIME_PROFILE", "production"));
    app.finish_lm_studio_onboarding();
    let logs = app.paths().user_data.join("logs");
    let target = logs.join("aiden.log");
    app.wait_until("the production journal", |_| includes(&target, "\"profile\":\"production\""));

    app.state().report_ui_error(UiErrorKind::GlobalError, "TypeError", Some("renderer-private-message"));
    app.wait_until("the renderer error record", |_| includes(&target, "renderer-global-error"));
    assert!(!journal(&target).contains("renderer-private-message"));

    let destination = app.root().join("production-diagnostics.json.gz");
    app.click_button("Settings");
    // v0.2's longer settings nav puts About below the fold: scroll the sidebar as a person would.
    app.h.settle();
    if app.button("About").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("About");
    app.wait_until("the Diagnostics group", |a| {
        a.role("button", "Export…").is_some() && a.role("button", "Delete…").is_some()
    });
    app.click_button("Export…");
    app.answer_file_dialog(Some(destination.clone()));
    app.wait_until("the export toast", |a| {
        a.state()
            .live_toasts()
            .iter()
            .any(|title| title == "Diagnostics exported. Aiden did not send the file anywhere.")
    });
    assert!(destination.exists(), "the export was written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&destination).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let bundle = read_diagnostic_export(&destination).expect("a readable export");
    let manifest = bundle.get("manifest").expect("a manifest");
    assert_eq!(
        manifest.get("app").and_then(|app| app.get("runtimeProfile")).and_then(Value::as_str),
        Some("production")
    );
    assert!(
        manifest
            .get("included")
            .and_then(|included| included.get("generalRecords"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            > 0.0
    );

    let neighbor = logs.join("settings.json");
    std::fs::write(&neighbor, "keep").unwrap();
    // The v0.2 Usage data section pushes Delete below the fold: scroll the page as a person would.
    app.h.settle();
    if app.button("Delete…").is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::CONTENT_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button("Delete…");
    app.wait_until("the delete confirmation", |a| a.role("alertdialog", "Delete local diagnostic data?").is_some());
    app.click_button("Delete diagnostic data");
    app.wait_until("the delete toast", |a| {
        a.state().live_toasts().iter().any(|title| title == "Local diagnostic data deleted.")
    });
    assert_eq!(std::fs::read_to_string(&neighbor).unwrap(), "keep");
}
