//! port-of: main/services/create-images/quit-confirm-core.test.ts

use aiden_create_images::quit_confirm::{
    ImageQuitCoverage, ImageRunQuitPrompt, image_run_quit_confirmation, image_runs_allow_quit,
};
use pretty_assertions::assert_eq;

/// ts: no prompt without in-flight image requests
#[test]
fn no_prompt_without_in_flight_image_requests() {
    assert_eq!(image_run_quit_confirmation(0), None);
}

/// ts: the prompt counts in-flight requests, defaults to staying open and says they may be billed
#[test]
fn the_prompt_counts_in_flight_requests_defaults_to_staying_open_and_says_they_may_be_billed() {
    let one = image_run_quit_confirmation(1).unwrap();
    assert_eq!(one.message, "1 image request in progress.");
    assert_eq!(one.detail, "Quitting cancels them. Requests already sent may still be billed by the provider.");
    assert_eq!(one.buttons[one.default_id], "Keep Aiden Open");
    assert_eq!(one.cancel_id, one.default_id);
    assert_eq!(image_run_quit_confirmation(3).unwrap().message, "3 image requests in progress.");
}

/// ts: the prompt states the real situation: no mock wording and no zero-dollar claim
#[test]
fn the_prompt_states_the_real_situation_no_mock_wording_and_no_zero_dollar_claim() {
    let prompt = image_run_quit_confirmation(2).unwrap();
    let text = [prompt.title, &prompt.message, prompt.detail, &prompt.buttons.join(" ")].join(" ").to_lowercase();
    for claim in ["mock", "fake", "$", "free"] {
        assert!(!text.contains(claim), "{claim}");
    }
    assert_eq!(prompt.buttons, ["Keep Aiden Open", "Quit and Cancel Requests"]);
    assert_eq!(image_run_quit_confirmation(1).unwrap().buttons[1], "Quit and Cancel Request");
}

/// A user who answers every prompt with one button, and what they were shown.
struct User {
    shown: Vec<String>,
}

impl User {
    fn press(&mut self, button: Option<usize>) -> impl FnOnce(&ImageRunQuitPrompt) -> Option<usize> {
        move |prompt| {
            self.shown.push(prompt.message.clone());
            button
        }
    }
}

/// ts: quitting is decided by the in-flight count and the pressed button
#[test]
fn quitting_is_decided_by_the_in_flight_count_and_the_pressed_button() {
    let mut user = User { shown: Vec::new() };
    assert!(image_runs_allow_quit(0, user.press(Some(0)), 0));
    assert!(user.shown.is_empty(), "no prompt when nothing is on the wire");
    assert!(!image_runs_allow_quit(2, user.press(Some(0)), 0), "Keep Aiden Open");
    assert!(image_runs_allow_quit(2, user.press(Some(1)), 0), "Quit and Cancel Requests");
    assert!(!image_runs_allow_quit(1, user.press(None), 0), "a dismissed prompt keeps Aiden open");
    assert_eq!(
        user.shown,
        ["2 image requests in progress.", "2 image requests in progress.", "1 image request in progress."]
    );
}

/// ts: requests the user already agreed to cancel are not asked about again, new ones are
#[test]
fn requests_the_user_already_agreed_to_cancel_are_not_asked_about_again_new_ones_are() {
    let mut user = User { shown: Vec::new() };
    assert!(image_runs_allow_quit(2, user.press(Some(1)), 2));
    assert!(image_runs_allow_quit(1, user.press(Some(1)), 2), "some finished since the confirmation");
    assert!(user.shown.is_empty());
    assert!(
        image_runs_allow_quit(3, user.press(Some(1)), 2),
        "the answer was Quit, but a run started mid-close so it asks first"
    );
    assert_eq!(user.shown, ["3 image requests in progress."]);
}

/// ts: window-close coverage across the quit it triggers
#[test]
fn window_close_coverage_across_the_quit_it_triggers() {
    let mut coverage = ImageQuitCoverage::new();
    let mut user = User { shown: Vec::new() };
    // What the no-window before-quit does: consume the coverage, then ask about anything it did not cover.
    let before_quit = |coverage: &mut ImageQuitCoverage, user: &mut User, in_flight: usize| {
        assert!(image_runs_allow_quit(in_flight, user.press(Some(1)), coverage.consume()));
        user.shown.len()
    };

    // Confirmed 2 on a close that quits: the quit it triggers does not ask again.
    coverage.record_window_close_confirmation(true, 2);
    assert_eq!(before_quit(&mut coverage, &mut user, 2), 0);

    // The coverage is consumed once: a later quit with requests in flight asks.
    assert_eq!(before_quit(&mut coverage, &mut user, 2), 1);

    // A close that does not quit the app (macOS) covers nothing, whatever the user pressed.
    coverage.record_window_close_confirmation(false, 2);
    assert_eq!(before_quit(&mut coverage, &mut user, 2), 2);

    // A close confirmed with nothing in flight covers nothing: a run that starts mid-close is asked about.
    coverage.record_window_close_confirmation(true, 0);
    assert_eq!(before_quit(&mut coverage, &mut user, 1), 3);

    // A close that was confirmed and then aborted (veto, retry) leaves no stale coverage behind.
    coverage.record_window_close_confirmation(true, 2);
    coverage.clear();
    assert_eq!(before_quit(&mut coverage, &mut user, 2), 4);

    // A run that started mid-close beyond the confirmed count is asked about, with the live count.
    coverage.record_window_close_confirmation(true, 2);
    assert_eq!(before_quit(&mut coverage, &mut user, 3), 5);
    assert_eq!(user.shown.last().unwrap(), "3 image requests in progress.");
}

/// ts: an aborted close clears the coverage even when it is retried
#[test]
fn an_aborted_close_clears_the_coverage_even_when_it_is_retried() {
    let mut coverage = ImageQuitCoverage::new();
    coverage.record_window_close_confirmation(true, 2);
    coverage.clear();
    assert_eq!(coverage.consume(), 0);
    coverage.record_window_close_confirmation(true, 2);
    assert_eq!(coverage.consume(), 2);
    assert_eq!(coverage.consume(), 0, "consumed once");
}
