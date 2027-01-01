//! The field for a written answer on a paired Bot's question
//! (`commitCustom` in `renderer/components/ask-user-question-composer.tsx`).

use super::*;

const FIELD: &str = "rb-question-custom";

/// The colour question with Blue recommended, and `more` after it, with the field open.
fn mounted(more: &[Value]) -> Harness<RemoteHarness> {
    let mut question = colour_question();
    question["questions"][0]["options"][0]["label"] = json!("Blue (Recommended)");
    question["questions"].as_array_mut().unwrap().extend(more.iter().cloned());
    let mut h = mount(host(), &session(json!({ "state": "running" })));
    emit(&mut h, "question", json!({ "question": question }));
    h.click("rb-question-custom-toggle");
    h.settle();
    h
}

fn sent(h: &Harness<RemoteHarness>) -> Vec<Value> {
    question_answers(h).into_iter().map(|(_, body)| body["answers"].clone()).collect()
}

fn can_submit(h: &Harness<RemoteHarness>) -> bool {
    !states(h, "button", "Submit").iter().any(|state| state == "disabled")
}

/// An open, empty field sends nothing; closed again, the option chosen before it is the answer.
#[test]
fn an_empty_field_never_sends_the_option_that_was_left() {
    let mut h = mounted(&[]);
    assert!(!can_submit(&h));
    h.click("rb-question-submit");
    h.focus(FIELD);
    h.press("Enter");
    h.settle();
    h.update(|s, _| {
        let effects = s.view.handle_action(RemoteBotChatAction::SubmitQuestion);
        s.take(effects);
    });
    assert!(sent(&h).is_empty());
    h.click("rb-question-custom-toggle");
    h.settle();
    assert!(can_submit(&h));
    click_named(&mut h, "Submit");
    assert_eq!(sent(&h), [json!([{ "questionIndex": 0, "kind": "option", "answer": "Blue (Recommended)" }])]);
}

/// Return sends the written answer once; before the last question it goes to the next.
#[test]
fn return_in_the_field_sends_the_written_answer() {
    let option = |label: &str| json!({ "label": label, "description": "" });
    let size = json!({
        "question": "Which size?", "header": "Size", "multiSelect": false,
        "options": [option("Small (Recommended)"), option("Large")],
    });
    let mut h = mounted(&[size]);
    set_text(&mut h, FIELD, "Teal");
    h.press("Enter");
    h.settle();
    h.rt.repeat_key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
    h.rt.frame(0.0);
    h.settle();
    assert!(has_role_name(&h, "heading", "Which size?"));
    assert!(sent(&h).is_empty());
    h.click("rb-question-custom-toggle");
    h.settle();
    set_text(&mut h, FIELD, "Medium");
    for _ in 0..2 {
        h.press("Enter");
        h.settle();
    }
    let wire = json!([
        { "questionIndex": 0, "kind": "custom", "answer": "Teal" },
        { "questionIndex": 1, "kind": "custom", "answer": "Medium" },
    ]);
    assert_eq!(sent(&h), [wire]);
}
