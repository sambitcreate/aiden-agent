//! port-of: main/services/onboarding-reset-lifecycle.test.ts
//!
//! The TS test reads the order of calls out of `main/index.ts`; here the lifecycle itself runs.

use aiden_settings_service::onboarding_reset::{OnboardingResetError, OnboardingResetLifecycle, run_onboarding_reset};
use pretty_assertions::assert_eq;

struct App {
    events: Vec<&'static str>,
    authorized: bool,
    closes: bool,
    clears: bool,
    complete: bool,
    window_open: bool,
}

impl App {
    fn new() -> Self {
        Self { events: vec![], authorized: true, closes: true, clears: true, complete: true, window_open: true }
    }
}

impl OnboardingResetLifecycle for App {
    fn authorize(&mut self) -> bool {
        self.events.push("authorize");
        self.authorized
    }
    fn clear_completion(&mut self) -> bool {
        self.events.push("clear completion");
        std::mem::take(&mut self.complete)
    }
    fn restore_completion(&mut self, was_complete: bool) {
        self.complete = was_complete;
    }
    fn persist_window_state(&mut self) {
        self.events.push("persist window");
    }
    fn close_window(&mut self) -> bool {
        self.events.push("close window");
        self.window_open = !self.closes;
        self.closes
    }
    fn clear_data(&mut self) -> Result<(), OnboardingResetError> {
        self.events.push("clear data");
        if self.clears { Ok(()) } else { Err(OnboardingResetError { failures: vec!["locked".to_owned()] }) }
    }
    fn reopen_window(&mut self, _error: &OnboardingResetError) {
        self.window_open = true;
    }
    fn arm_relaunch(&mut self) {
        self.events.push("relaunch");
    }
    fn quit(&mut self) {
        self.events.push("quit");
    }
}

/// ts: the onboarding reset closes the renderer before destructive cleanup and preserves unrelated local storage
#[test]
fn the_reset_closes_the_window_before_destructive_cleanup_and_recovers_when_it_cannot_finish() {
    let mut app = App::new();
    assert!(run_onboarding_reset(&mut app));
    assert_eq!(
        app.events,
        ["authorize", "clear completion", "persist window", "close window", "clear data", "relaunch", "quit"]
    );

    let mut declined = App { authorized: false, ..App::new() };
    assert!(!run_onboarding_reset(&mut declined));
    assert_eq!(declined.events, ["authorize"]);

    let mut stuck = App { closes: false, ..App::new() };
    assert!(!run_onboarding_reset(&mut stuck));
    assert_eq!(stuck.events.last(), Some(&"close window"));
    assert!(stuck.complete && stuck.window_open);

    let mut failed = App { clears: false, ..App::new() };
    assert!(!run_onboarding_reset(&mut failed));
    assert_eq!(failed.events.last(), Some(&"clear data"));
    assert!(failed.window_open);
}
