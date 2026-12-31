//! What a person can do in a paired Bot's chat while a card waits for them.

use super::*;

fn access(wait_id: &str, label: &str) -> Value {
    let mut request = docs_access();
    request["waitId"] = json!(wait_id);
    request["label"] = json!(label);
    request
}

/// A press that comes when the next request has taken the card's place answers nothing.
#[test]
fn a_press_on_an_access_card_never_answers_the_request_that_took_its_place() {
    let waiting = session(json!({ "state": "running", "accessRequest": access("wait-docs", "Documents") }));
    let mut h = mount(cards_host(), &waiting);
    let choose =
        |wait_id: &str| RemoteBotChatAction::AnswerAccess { wait_id: wait_id.to_owned(), choice: "always".to_owned() };
    emit(&mut h, "access_request", json!({ "accessRequest": access("wait-taxes", "Taxes") }));
    h.update(|s, _| {
        let effects = s.view.handle_action(choose("wait-docs"));
        s.take(effects);
    });
    h.settle();
    assert_eq!(access_answers(&h), []);
    h.update(|s, _| {
        let effects = s.view.handle_action(choose("wait-taxes"));
        s.take(effects);
    });
    h.settle();
    assert_eq!(access_answers(&h), [("wait-taxes".to_owned(), json!({ "choice": "always" }))]);
}

/// A second Enter must not allow the next request unread (`NeedsYouFocusScope`,
/// renderer/components/bots/needs-you-slot.tsx:145).
#[test]
fn the_keyboard_does_not_stay_on_allow_once_when_the_next_request_comes() {
    let waiting = session(json!({ "state": "running", "accessRequest": access("wait-docs", "Documents") }));
    let mut h = mount(cards_host(), &waiting);
    h.focus("rb-access-once");
    assert_eq!(h.focused().as_deref().map(|key| key.ends_with("rb-access-once")), Some(true));
    emit(&mut h, "access_request", json!({ "accessRequest": access("wait-taxes", "Taxes") }));
    h.press("Enter");
    h.settle();
    assert_eq!(access_answers(&h), []);
    h.focus("rb-access-once");
    h.press("Enter");
    h.settle();
    assert_eq!(access_answers(&h).len(), 1);
}

/// `attachDisabled` and the microphone (renderer/components/composer.tsx:3074 and :4780).
#[test]
fn a_plan_that_waits_leaves_attach_and_the_microphone_on() {
    let mut h = mount(cards_host(), &session(json!({ "state": "running", "plan": trip_plan("pending") })));
    for name in ["Attach files", "Start voice input", "Stop voice input"] {
        assert!(!states(&h, "button", name).iter().any(|state| state == "disabled"), "{name}");
        click_named(&mut h, name);
    }
}

/// `canSend` (renderer/components/composer.tsx:1699): an empty note does not mark the step done.
#[test]
fn an_empty_note_does_not_answer_a_hand_off() {
    let mut h = mount(handoff_host(), &running_with_handoff(&bank_handoff()));
    assert!(states(&h, "button", "Send message").iter().any(|state| state == "disabled"));
    h.update(|s, _| {
        let effects = s.view.handle_action(RemoteBotChatAction::Send);
        s.take(effects);
    });
    h.settle();
    assert_eq!(handoff_answers(&h), []);
}
