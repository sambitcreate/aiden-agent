//! A Bot's question with several parts (`renderer/components/ask-user-question-composer.tsx`).

use aiden_feature_bots_pages::chat_pane::BotQuestionAnswer;
use serde_json::{Value, json};

use super::*;

pub(super) fn asked(header: &str, question: &str, multi_select: bool, options: &[&str]) -> BotAskQuestion {
    let options = options.iter().map(|label| BotAskOption { label: (*label).to_owned(), description: None });
    BotAskQuestion {
        question: question.to_owned(),
        header: header.to_owned(),
        multi_select,
        options: options.collect(),
    }
}

/// Colour, days (several answers) and size; the Bot recommends a colour and two days.
fn trip() -> BotPendingQuestion {
    BotPendingQuestion {
        questions: vec![
            asked("Colour", "Which colour?", false, &["Red", "Blue (Recommended)"]),
            asked("Days", "Which days?", true, &["Monday (Recommended)", "Tuesday", "Friday (recommended)"]),
            asked("Size", "Which size?", false, &["Small", "Large"]),
        ],
        ..colour_question()
    }
}

fn mounted() -> Harness<PaneHarness> {
    mount_pane(running(|snap| snap.question = Some(trip())))
}

pub(super) fn answers(h: &Harness<PaneHarness>) -> Vec<Value> {
    let sent = h.state().effects.iter().filter_map(|effect| match effect {
        BotChatEffect::AnswerQuestion { response, .. } => {
            Some(Value::Array(response.answers.iter().map(BotQuestionAnswer::to_wire).collect()))
        }
        _ => None,
    });
    sent.collect()
}

/// `recommendedAskUserAnswers`: what the Bot recommends is chosen beforehand, with a badge in place of
/// the words, and Return accepts it.
#[test]
fn the_recommended_answers_are_chosen_beforehand() {
    let mut h = mounted();
    assert!(has_role_name(&h, "button", "Blue Recommended"));
    assert!(!all_text(&h).contains("(Recommended)"));
    assert!(states(&h, "button", "Blue Recommended").iter().any(|state| state == "checked"));
    assert_eq!(h.focused().as_deref(), Some("bcp-question-option-Blue (Recommended)"));
    h.press("Enter");
    h.settle();
    assert!(has_role_name(&h, "heading", "Which days?"));
    // Return takes a row back where several can be chosen, so the first one has the keyboard.
    assert_eq!(h.focused().as_deref(), Some("bcp-question-option-Monday (Recommended)"));
    click_role(&mut h, "button", "Next");
    h.settle();
    assert!(!has_role_name(&h, "button", "Submit"), "nothing is recommended for the size");
    click_role(&mut h, "button", "Small");
    h.settle();
    click_role(&mut h, "button", "Submit");
    h.settle();
    let wire = json!([
        { "questionIndex": 0, "kind": "option", "answer": "Blue (Recommended)" },
        { "questionIndex": 1, "kind": "multi", "selected": ["Monday (Recommended)", "Friday (recommended)"] },
        { "questionIndex": 2, "kind": "option", "answer": "Small" },
    ]);
    assert_eq!(answers(&h), [wire]);
}

/// `moveTo`: a tab shows its question, keeps what was chosen and typed, and has a check once answered.
#[test]
fn the_tabs_go_back_and_forth_and_show_what_is_answered() {
    let mut h = mounted();
    for name in ["1. Colour Has an answer", "2. Days Has an answer", "3. Size"] {
        assert!(has_role_name(&h, "tab", name), "{name}");
    }
    h.click("bcp-question-tab-2");
    h.settle();
    assert!(has_role_name(&h, "heading", "Which size?"));
    h.click("bcp-question-custom-toggle");
    h.settle();
    set_text(&mut h, "bcp-question-custom", "Medium");
    assert!(has_role_name(&h, "tab", "3. Size Has an answer"));
    h.click("bcp-question-tab-0");
    h.settle();
    assert!(has_role_name(&h, "heading", "Which colour?"));
    assert_eq!(h.focused().as_deref(), Some("bcp-question-tab-0"), "the keyboard stays on the tab");
    // The arrows go around, and the written answer is still in its field.
    h.press("Left");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bcp-question-tab-2"));
    assert_eq!(field(&h, "bcp-question-custom", "value").unwrap_or_default(), "Medium");
    click_role(&mut h, "button", "Submit");
    h.settle();
    let sent = answers(&h);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0][2], json!({ "questionIndex": 2, "kind": "custom", "answer": "Medium" }));
    // While the answer is on its way nothing changes any more.
    h.click("bcp-question-tab-0");
    h.settle();
    assert!(has_role_name(&h, "heading", "Which size?"));
}

/// Skip takes back what was chosen beforehand, and leaves the other answers.
#[test]
fn a_skipped_question_loses_its_recommended_answer() {
    let mut h = mounted();
    click_role(&mut h, "button", "Skip");
    h.settle();
    assert!(has_role_name(&h, "tab", "1. Colour"));
    h.click("bcp-question-tab-2");
    h.settle();
    click_role(&mut h, "button", "Skip");
    h.settle();
    assert_eq!(answers(&h)[0].as_array().map(Vec::len), Some(1));
}
