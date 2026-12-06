//! port-of: renderer/components/ask-user-question-composer-keys.test.tsx

use aiden_composer_core::ask_user_question::AskUserQuestionAnswer;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, CUSTOM_INPUT_KEY, QUESTION_KEY, option_key};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use super::{focused_on, mount_question, options, question, states, subtree_texts};

fn hint_text(h: &Harness<FakeComposerHost>) -> Option<String> {
    h.by_key("ask-user-question-hints").map(|_| subtree_texts(h, "ask-user-question-hints").concat())
}

/// The states of the first `role` node whose name matches `pattern` anywhere, as the TS test's
/// `getByRole(role, { name: /pattern/u })` finds it (a row's name also carries its number,
/// badge and description).
fn states_like(h: &Harness<FakeComposerHost>, role: &str, pattern: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| {
            n.get("role").and_then(|r| r.as_str()) == Some(role)
                && n.get("name").and_then(|r| r.as_str()).is_some_and(|name| name.contains(pattern))
        })
        .map(|n| states(h, role, n.get("name").and_then(|r| r.as_str()).unwrap_or_default()))
        .unwrap_or_default()
}

fn pressed(h: &Harness<FakeComposerHost>, role: &str, name: &str) -> bool {
    states_like(h, role, name).contains(&"checked".to_owned())
}

fn tab_selected(h: &Harness<FakeComposerHost>, name: &str) -> bool {
    states_like(h, "tab", name).contains(&"selected".to_owned())
}

fn option(i: usize, answer: &str) -> AskUserQuestionAnswer {
    AskUserQuestionAnswer::Option { question_index: i, answer: answer.to_owned() }
}

fn recommended(header: &str, multi: bool) -> aiden_composer_core::ask_user_question::AskUserQuestion {
    options(
        header,
        multi,
        &[
            (&format!("{header} A"), "First"),
            (&format!("{header} B (Recommended)"), "Second"),
            (&format!("{header} C (Recommended)"), "Third"),
        ],
    )
}

/// ts: a number picks an answer, Enter moves on, and Esc skips the last question
#[test]
fn a_number_picks_an_answer_enter_moves_on_and_esc_skips_the_last_question() {
    let mut h = mount_question(vec![question("Database", false), question("Region", false)]);
    assert_eq!(hint_text(&h).as_deref(), Some("1–2choose↵nextescskip"));
    h.press("2");
    h.settle();
    assert!(pressed(&h, "button", "Database B"));
    assert!(focused_on(&h, &option_key(0, 1)));
    h.press("Enter");
    h.settle();
    assert!(tab_selected(&h, "2. Region"));
    assert_eq!(hint_text(&h).as_deref(), Some("1–2choose↵submitescskip"));
    h.press("Escape");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| (r.cancelled, r.answers.clone())).collect();
    assert_eq!(answers, [(false, vec![option(0, "Database B")])]);
}

/// ts: Enter on a row that is not the current answer chooses it instead of moving on
#[test]
fn enter_on_a_row_that_is_not_the_current_answer_chooses_it() {
    let mut h = mount_question(vec![question("Database", false), question("Region", false)]);
    h.press("1");
    h.settle();
    h.focus(&option_key(0, 1));
    h.press("Enter");
    h.settle();
    assert!(tab_selected(&h, "1. Database"));
    assert!(pressed(&h, "button", "Database B"));
    assert!(h.state().answers.is_empty());
}

/// ts: multi-select toggles by number and submits with Command-Enter
#[test]
fn multi_select_toggles_by_number_and_submits_with_command_enter() {
    let mut h = mount_question(vec![question("Extras", true)]);
    assert_eq!(hint_text(&h).as_deref(), Some("1–2toggle⌘↵submitescskip"));
    h.press("1");
    h.press("2");
    h.press("mod+Enter");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| r.answers.clone()).collect();
    assert_eq!(
        answers,
        [vec![AskUserQuestionAnswer::Multi {
            question_index: 0,
            selected: vec!["Extras A".to_owned(), "Extras B".to_owned()]
        }]]
    );
}

/// ts: the shortcut footnote steps aside while a custom answer is being written
#[test]
fn the_shortcut_footnote_steps_aside_while_a_custom_answer_is_being_written() {
    let mut h = mount_question(vec![question("Database", false)]);
    assert!(h.click("ask-user-question-custom"));
    h.settle();
    assert_eq!(hint_text(&h), None);
    h.press("1");
    h.settle();
    assert!(!pressed(&h, "button", "Database A"));
    assert!(h.state().answers.is_empty());
}

/// ts: moving to the next question keeps focus in the card so shortcuts keep working
#[test]
fn moving_to_the_next_question_keeps_focus_in_the_card() {
    let mut h = mount_question(vec![question("Database", false), question("Region", false)]);
    assert!(focused_on(&h, &option_key(0, 0)));
    h.press("1");
    h.press("Enter");
    h.settle();
    assert!(focused_on(&h, &option_key(1, 0)), "focus is on {:?}", h.focused());
    h.press("2");
    h.press("Enter");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| r.answers.clone()).collect();
    assert_eq!(answers, [vec![option(0, "Database A"), option(1, "Region B")]]);
}

/// ts: closing a custom answer with Esc hands focus back to the options
#[test]
fn closing_a_custom_answer_with_esc_hands_focus_back_to_the_options() {
    let mut h = mount_question(vec![question("Database", false)]);
    assert!(h.click("ask-user-question-custom"));
    h.settle();
    assert!(focused_on(&h, CUSTOM_INPUT_KEY));
    assert!(h.by_label("Custom answer for Which database?").is_some());
    h.press("Escape");
    h.settle();
    assert!(focused_on(&h, &option_key(0, 0)));
    h.press("2");
    h.settle();
    assert!(pressed(&h, "button", "Database B"));
}

/// ts: the recommended option starts selected and focused, so Enter accepts it
#[test]
fn the_recommended_option_starts_selected_and_focused_so_enter_accepts_it() {
    let mut h = mount_question(vec![recommended("Database", false)]);
    assert!(pressed(&h, "button", "Database B"));
    assert!(!pressed(&h, "button", "Database C"));
    let texts = subtree_texts(&h, QUESTION_KEY);
    assert!(!texts.iter().any(|t| t.contains("(Recommended)")), "{texts:?}");
    assert!(subtree_texts(&h, &option_key(0, 1)).contains(&"Recommended".to_owned()));
    assert!(focused_on(&h, &option_key(0, 1)));
    h.press("Enter");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| r.answers.clone()).collect();
    assert_eq!(answers, [vec![option(0, "Database B (Recommended)")]]);
}

/// ts: every recommended option of a multi-select starts checked and can be unchecked
#[test]
fn every_recommended_option_of_a_multi_select_starts_checked_and_can_be_unchecked() {
    let mut h = mount_question(vec![recommended("Extras", true)]);
    assert!(focused_on(&h, &option_key(0, 0)));
    h.press("3");
    h.press("mod+Enter");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| r.answers.clone()).collect();
    assert_eq!(
        answers,
        [vec![AskUserQuestionAnswer::Multi { question_index: 0, selected: vec!["Extras B (Recommended)".to_owned()] }]]
    );
}

/// ts: Esc still skips a question that had a recommendation
#[test]
fn esc_still_skips_a_question_that_had_a_recommendation() {
    let mut h = mount_question(vec![recommended("Database", false)]);
    h.press("Escape");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| (r.cancelled, r.answers.clone())).collect();
    assert_eq!(answers, [(false, vec![])]);
}

/// ts: while a question waits, focus sent to the message box lands on the question's answers
#[test]
fn while_a_question_waits_focus_sent_to_the_message_box_lands_on_the_answers() {
    let mut h = mount_question(vec![question("Database", false), question("Region", false)]);
    h.update(|_, tx| tx.blur());
    h.settle();
    h.focus(COMPOSER_INPUT_KEY);
    h.settle();
    assert!(focused_on(&h, &option_key(0, 0)), "focus is on {:?}", h.focused());
    h.press("2");
    h.settle();
    h.update(|_, tx| tx.blur());
    h.focus(COMPOSER_INPUT_KEY);
    h.settle();
    assert!(focused_on(&h, &option_key(0, 1)), "the current answer");
}

/// ts: Enter that confirms an IME composition leaves the custom answer unsent
#[test]
fn enter_that_confirms_an_ime_composition_leaves_the_custom_answer_unsent() {
    let mut h = mount_question(vec![question("Database", false)]);
    assert!(h.click("ask-user-question-custom"));
    h.settle();
    assert!(focused_on(&h, CUSTOM_INPUT_KEY));
    h.update(|s, _| {
        let edit = s.state.question.custom_drafts.entry(0).or_default();
        edit.text = "にほんご".to_owned();
        edit.set_caret(edit.text.len());
    });
    // The IME's candidate confirmation arrives as Enter while still composing.
    h.rt.ime(rune::Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    h.press("Enter");
    h.settle();
    assert!(h.state().answers.is_empty(), "a composing Enter submitted the questionnaire");
    assert!(h.by_key(CUSTOM_INPUT_KEY).is_some(), "the custom answer stays open");

    h.rt.ime(rune::Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(rune::Ime::Disabled);
    h.rt.frame(0.0);
    let draft = h.state().state.question.custom_drafts.get(&0).cloned().unwrap_or_default();
    assert!(!draft.is_composing(), "still composing: {draft:?}, focused: {:?}", h.focused());
    assert_eq!(draft.text, "にほんご");
    h.press("Enter");
    h.settle();
    let answers: Vec<_> = h.state().answers.iter().map(|r| r.answers.clone()).collect();
    assert_eq!(
        answers,
        [vec![AskUserQuestionAnswer::Custom { question_index: 0, answer: "にほんご".to_owned() }]],
        "focused={:?}, custom_open={}, draft={:?}",
        h.focused(),
        h.state().state.question.custom_open,
        h.state().state.question.custom_drafts.get(&0)
    );
}
