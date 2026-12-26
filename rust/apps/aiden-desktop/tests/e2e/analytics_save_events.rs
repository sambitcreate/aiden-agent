//! port-of: main/services/analytics/analytics-save-events.test.ts
//!
//! The desktop binding (`analytics_wiring::install_reporter`, TS `analytics-main.ts`): shared
//! services report through `aiden_analytics::report`, which reaches the app's analytics service
//! only once that service exists. The other two cases (custom provider, connector) live beside
//! their save services (`providers/mod.rs`, `aiden-chat-orchestration/tests/analytics_save_events.rs`).
//!
//! E2E has no project key, so `AIDEN_ANALYTICS_DEBUG=1` routes every message through the outgoing
//! guard into the dev log, which is what this reads (as `skill_analytics.rs` does).

use aiden_e2e::{AppHarness, Options};

/// The options that write every analytics message to the dev log.
pub(crate) fn reporting(options: Options) -> Options {
    options.with_env("AIDEN_ANALYTICS_DEBUG", "1").with_env("AIDEN_ANALYTICS", "1").with_env("DO_NOT_TRACK", "0")
}

/// The dev log's lines for `event`.
pub(crate) fn reported(app: &AppHarness, event: &str) -> Vec<String> {
    let path = app.paths().user_data.join("logs").join("aiden-dev.log");
    let log = std::fs::read_to_string(path).unwrap_or_default();
    log.lines().filter(|line| line.contains("[analytics debug]") && line.contains(event)).map(str::to_owned).collect()
}

/// ts: the desktop binding connects shared services to the analytics service
#[test]
fn the_desktop_binding_connects_shared_services_to_the_analytics_service() {
    // The reporter is one per process; no other harness may launch (and replace it) meanwhile.
    let _seams = aiden_e2e::hold_process_seams();
    // Nothing is connected until the service exists: a report before launch goes nowhere.
    aiden_analytics::report::set_analytics_reporter(None, None);
    aiden_analytics::report::report_analytics_event("terminal_opened", None);
    let mut app = AppHarness::launch(reporting(Options::default()));
    app.finish_lm_studio_onboarding();
    for _ in 0..20 {
        app.pump();
    }
    assert_eq!(reported(&app, "terminal_opened").len(), 0, "the early report was not queued for later");

    // Once the app built its service, a shared service's report reaches it.
    aiden_analytics::report::report_analytics_event("terminal_opened", None);
    app.wait_until("terminal_opened tracked", |a| reported(a, "terminal_opened").len() == 1);
}
