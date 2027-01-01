//! The field for a written answer on a Bot's question
//! (`commitCustom` in `renderer/components/ask-user-question-composer.tsx`).

use serde_json::json;

use super::question_tabs::{answers, asked};
use super::*;

const FIELD: &str = "bcp-question-custom";

fn mounted(questions: Vec<BotAskQuestion>) -> Harness<PaneHarness> {
    let question = BotPendingQuestion { questions, ..colour_question() };
    let mut h = mount_pane(running(|snap| snap.question = Some(question)));
    h.click("bcp-question-custom-toggle");
    h.settle();
    h
}

fn colour() -> BotAskQuestion {
    asked("Colour", "Which colour?", false, &["Blue (Recommended)", "Red"])
}

fn can_submit(h: &Harness<PaneHarness>) -> bool {
    !states(h, "button", "Submit").iter().any(|state| state == "disabled")
}

/// An open, empty field sends nothing, and never the option that was chosen before it opened.
#[test]
fn an_empty_field_never_sends_the_option_that_was_left() {
    let mut h = mounted(vec![colour()]);
    for typed in ["", "   "] {
        h.focus(FIELD);
        h.type_text(typed);
        h.settle();
        assert!(!can_submit(&h), "{typed:?}");
        h.click("bcp-question-submit");
        h.focus(FIELD);
        h.press("Enter");
        h.settle();
        h.update(|s, _| assert!(s.pane.handle_action(BotChatPaneAction::SubmitQuestion).is_empty()));
        assert!(answers(&h).is_empty(), "{typed:?}");
    }
}

/// Closing the untouched field brings the chosen option back.
#[test]
fn closing_an_untouched_field_leaves_the_chosen_option() {
    let mut h = mounted(vec![colour()]);
    assert!(!can_submit(&h));
    h.click("bcp-question-custom-toggle");
    h.settle();
    assert!(can_submit(&h));
    click_role(&mut h, "button", "Submit");
    h.settle();
    let wire = json!([{ "questionIndex": 0, "kind": "option", "answer": "Blue (Recommended)" }]);
    assert_eq!(answers(&h), [wire]);
}

/// Return sends the written answer once, also with ⌘; before the last question it goes to the next,
/// and while it is held down it does not answer that one too.
#[test]
fn return_in_the_field_sends_the_written_answer() {
    let size = asked("Size", "Which size?", false, &["Small (Recommended)", "Large"]);
    let mut h = mounted(vec![colour(), size]);
    set_text(&mut h, FIELD, "Teal");
    h.press("Enter");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bcp-question-option-Small (Recommended)"));
    for _ in 0..3 {
        h.settle();
        h.rt.repeat_key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
        h.rt.frame(0.0);
    }
    h.settle();
    assert!(has_role_name(&h, "heading", "Which size?"));
    assert!(answers(&h).is_empty());
    h.click("bcp-question-custom-toggle");
    h.settle();
    set_text(&mut h, FIELD, "Medium");
    h.press(if cfg!(target_os = "macos") { "Meta+Enter" } else { "Control+Enter" });
    h.settle();
    h.press("Enter");
    h.settle();
    let wire = json!([
        { "questionIndex": 0, "kind": "custom", "answer": "Teal" },
        { "questionIndex": 1, "kind": "custom", "answer": "Medium" },
    ]);
    assert_eq!(answers(&h), [wire]);
}

/// The Return that takes an input method's word sends nothing.
#[test]
fn return_that_takes_an_input_methods_word_sends_nothing() {
    let mut h = mounted(vec![colour()]);
    set_text(&mut h, FIELD, "Teal");
    h.rt.ime(rune::Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    h.press("Enter");
    h.settle();
    assert!(answers(&h).is_empty());
    h.rt.ime(rune::Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(rune::Ime::Disabled);
    h.rt.frame(0.0);
    h.press("Enter");
    h.settle();
    assert_eq!(answers(&h), [json!([{ "questionIndex": 0, "kind": "custom", "answer": "Teal" }])]);
}

/// Words left in the field by Skip count again when the person comes back to them and sends them.
#[test]
fn words_left_by_skip_are_sent_from_their_field() {
    let size = asked("Size", "Which size?", false, &["Small", "Large"]);
    let mut h = mounted(vec![colour(), size]);
    set_text(&mut h, FIELD, "Teal");
    click_role(&mut h, "button", "Skip");
    h.settle();
    h.click("bcp-question-tab-0");
    h.settle();
    assert_eq!(field(&h, FIELD, "value").unwrap_or_default(), "Teal");
    click_role(&mut h, "button", "Next");
    h.settle();
    click_role(&mut h, "button", "Skip");
    h.settle();
    assert_eq!(answers(&h), [json!([{ "questionIndex": 0, "kind": "custom", "answer": "Teal" }])]);
}

/// A Return still held down does not send the words that wait in the next question's field.
#[test]
fn a_held_return_does_not_send_the_next_field() {
    let size = asked("Size", "Which size?", false, &["Small", "Large"]);
    let mut h = mounted(vec![colour(), size]);
    set_text(&mut h, FIELD, "Teal");
    h.click("bcp-question-tab-1");
    h.settle();
    h.click("bcp-question-custom-toggle");
    h.settle();
    set_text(&mut h, FIELD, "Med");
    h.click("bcp-question-tab-0");
    h.settle();
    h.focus(FIELD);
    h.press("Enter");
    h.settle();
    assert!(h.focused().is_some_and(|key| key.ends_with(FIELD)), "{:?}", h.focused());
    for _ in 0..3 {
        h.rt.repeat_key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
        h.settle();
    }
    assert!(has_role_name(&h, "heading", "Which size?"));
    assert!(answers(&h).is_empty());
    assert_eq!(field(&h, FIELD, "value").unwrap_or_default(), "Med");
}
