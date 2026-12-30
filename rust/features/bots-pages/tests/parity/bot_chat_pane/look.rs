//! rust-only: where the parts of the chat stand, and what its way back to the end and the question
//! card's own buttons do.

use super::*;

fn long_chat() -> Harness<PaneHarness> {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.entries = (0..40)
        .flat_map(|n| {
            [user(&format!("u{n}"), &format!("Ask {n}")), assistant(&format!("a{n}"), &format!("Answer {n}"))]
        })
        .collect();
    let mut h = mount_pane(pane_with(snap));
    h.settle();
    h
}

fn top_of(h: &Harness<PaneHarness>, key: &str) -> f32 {
    h.by_key(key).unwrap_or_else(|| panic!("{key} is on the page")).info.rect[1]
}

/// `ScrollToBottomButton` and `useScrollFollow`: a person who scrolled up keeps their place while the
/// Bot writes, and the button goes back to the end.
#[test]
fn scrolled_up_the_chat_stays_where_it_is_and_offers_the_way_back() {
    let mut h = long_chat();
    let at_end = top_of(&h, "bcp-message-u0");
    assert!(at_end < 0.0, "a chat opens at its end: {at_end}");
    assert!(h.by_role("button", "Scroll to bottom").is_none());
    // Time passes frame by frame: `settle` would land every motion and take the chat to its end.
    assert!(h.wheel("bcp-transcript", 600.0));
    h.advance(2_000.0);
    assert!(h.by_role("button", "Scroll to bottom").is_some());
    let place = top_of(&h, "bcp-message-u0");
    assert!((place - at_end - 600.0).abs() <= 1.0, "{at_end} {place}");
    let written = "Once upon a time there was a fox.".to_owned();
    h.update(|s, _| s.pane.snapshot.as_mut().expect("open").partial = Some(written));
    h.advance(2_000.0);
    assert!((top_of(&h, "bcp-message-u0") - place).abs() <= 1.0, "the reader keeps their place");
    let button = h.by_role("button", "Scroll to bottom").expect("the way back");
    h.click_node(&button);
    h.advance(2_000.0);
    assert!(h.by_role("button", "Scroll to bottom").is_none());
    assert!(top_of(&h, "bcp-message-u0") <= at_end, "back at the end, which the partial reply moved down");
}

/// `commit` and `onCancel` in `renderer/components/ask-user-question-composer.tsx`: Skip goes on
/// without an answer, and the card's close button answers nothing at all.
#[test]
fn skip_answers_without_a_choice_and_close_ends_the_questionnaire() {
    for (button, cancelled) in [("Skip", false), ("Close questionnaire", true)] {
        let mut snap = snapshot();
        snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
        snap.question = Some(colour_question());
        let mut h = mount_pane(pane_with(snap));
        assert!(click_role(&mut h, "button", button));
        h.settle();
        let sent: Vec<_> = h
            .state()
            .effects
            .iter()
            .filter_map(|effect| match effect {
                BotChatEffect::AnswerQuestion { response, .. } => Some(response.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1, "{button}");
        assert_eq!((sent[0].cancelled, sent[0].answers.len()), (cancelled, 0), "{button}");
    }
}

/// `focusChoice` in `renderer/components/ask-user-question-composer.tsx:55`: the first answer holds
/// the keyboard, so Enter picks it at once.
#[test]
fn the_first_answer_of_a_question_holds_the_keyboard() {
    let mut h = mount_pane(pane_with(snapshot()));
    emit(&mut h, BotLiveEventKind::Question(Some(colour_question())));
    let focused = h.focused_node().expect("an answer has the keyboard");
    assert!(focused.name().is_some_and(|name| name.starts_with("Blue")), "{:?}", focused.name());
    let write = h.by_role("button", "Type your own answer").expect("offered");
    h.click_node(&write);
    h.settle();
    h.type_text("Green");
    assert_eq!(h.state().edits.question_custom.text, "Green", "the field takes the keyboard when it opens");
}
