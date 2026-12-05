//! port-of: renderer/lib/user-message-fold.test.ts

use aiden_transcript_core::fold::{USER_MESSAGE_FOLD_LINES, user_message_folds, user_message_may_fold};

fn lines(count: usize, prefix: &str) -> String {
    (0..count).map(|i| format!("{prefix} {i}")).collect::<Vec<_>>().join("\n")
}

/// ts: a short prompt or a couple of sentences never folds on first paint
#[test]
fn a_short_prompt_or_a_couple_of_sentences_never_folds_on_first_paint() {
    assert!(!user_message_may_fold("Hi there"));
    assert!(!user_message_may_fold(
        "Add the Umbrel server to the global MCP config. Then say hello and tell me what you find."
    ));
    assert!(!user_message_may_fold(""));
}

/// ts: a long paste or a many-line prompt folds before its height is known
#[test]
fn a_long_paste_or_a_many_line_prompt_folds_before_its_height_is_known() {
    assert!(user_message_may_fold(&"word ".repeat(80)));
    assert!(user_message_may_fold(&format!("Bearer {}", "a1b2c3d4".repeat(48))));
    assert!(user_message_may_fold(&lines(8, "line")));
}

/// ts: a prompt only one line past the fold stays open rather than hiding a single line
#[test]
fn a_prompt_only_one_line_past_the_fold_stays_open_rather_than_hiding_a_single_line() {
    let just_past = lines(USER_MESSAGE_FOLD_LINES as usize + 1, "step");
    assert!(!user_message_may_fold(&just_past));
    let line_height = 20.0;
    assert!(!user_message_folds(line_height * (USER_MESSAGE_FOLD_LINES + 1.0), line_height));
    assert!(user_message_folds(line_height * (USER_MESSAGE_FOLD_LINES + 2.0), line_height));
}

/// ts: the measured height decides once the bubble has wrapped, whatever the guess was
#[test]
fn the_measured_height_decides_once_the_bubble_has_wrapped_whatever_the_guess_was() {
    assert!(user_message_may_fold(&"x ".repeat(200)));
    assert!(!user_message_folds(4.0 * 20.0, 20.0));
    assert!(user_message_folds(10.0 * 22.0, 22.0));
}

/// ts: an unmeasured body (no layout yet, or no line height) never folds
#[test]
fn an_unmeasured_body_no_layout_yet_or_no_line_height_never_folds() {
    assert!(!user_message_folds(0.0, 20.0));
    assert!(!user_message_folds(400.0, f64::NAN));
    assert!(!user_message_folds(400.0, 0.0));
}
