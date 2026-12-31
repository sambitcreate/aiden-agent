//! What a person can do in the chat while a card waits for them.

use super::*;

fn approval(wait_id: &str, tool: &str) -> BotApprovalPrompt {
    BotApprovalPrompt {
        bot_id: "bot-1".to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: format!("call-{wait_id}"),
        tool_name: tool.to_owned(),
        summary: "Do it.".to_owned(),
        ..BotApprovalPrompt::default()
    }
}

/// `NeedsYouFocusScope` (renderer/components/bots/needs-you-slot.tsx:145): a second Enter must not
/// allow the next card unread.
#[test]
fn the_keyboard_does_not_stay_on_allow_once_when_the_next_card_comes() {
    let mut h = mount_pane(base_pane());
    emit_prompt(&mut h, approval("wait-1", "send_email"));
    emit_prompt(&mut h, approval("wait-2", "delete_event"));
    let first = h.by_role("button", "Allow once").expect("the first card").key().to_owned();
    h.focus(&first);
    assert_eq!(h.focused_node().and_then(|node| node.name().map(str::to_owned)).as_deref(), Some("Allow once"));
    h.update(|s, _| s.pane.on_approval_settled("wait-1"));
    h.settle();
    assert!(all_text(&h).contains("Delete event"), "{}", all_text(&h));
    h.press("Enter");
    h.settle();
    assert_eq!(approval_effects(&h), []);
    let second = h.by_role("button", "Allow once").expect("the second card").key().to_owned();
    h.focus(&second);
    h.press("Enter");
    h.settle();
    assert_eq!(approval_effects(&h), [("wait-2".to_owned(), "allow".to_owned(), None)]);
}

/// `attachDisabled` and the microphone (renderer/components/composer.tsx:3074 and :4780) do not ask
/// whether the message can be sent yet.
#[test]
fn a_plan_that_waits_leaves_attach_and_the_microphone_on() {
    let mut h = mount_pane(running(|snap| snap.plan = Some(pending_plan("pending"))));
    assert!(all_text(&h).contains("Answer the plan above, then send a message."));
    for (name, started) in [("Attach files or images", "attach"), ("Start voice input", "listen")] {
        assert!(!states(&h, "button", name).iter().any(|state| state == "disabled"), "{name}");
        assert!(click_role(&mut h, "button", name));
        h.settle();
        let done = h.state().effects.iter().any(|effect| match effect {
            BotChatEffect::PickAttachments { .. } => started == "attach",
            BotChatEffect::StartVoiceInput { .. } => started == "listen",
            _ => false,
        });
        assert!(done, "{name}");
    }
    assert!(click_role(&mut h, "button", "Stop voice input"), "a recording can be ended");
    h.settle();
    assert!(h.state().effects.iter().any(|effect| matches!(effect, BotChatEffect::StopVoiceInput { .. })));
    assert!(
        states(&h, "button", "Send message")
            .iter()
            .chain(&states(&h, "button", "Queue message"))
            .any(|state| state == "disabled")
    );
}

/// `canSend` (renderer/components/composer.tsx:1699): an empty note does not mark the step done.
#[test]
fn an_empty_note_does_not_answer_a_hand_off() {
    let mut h = mount_pane(running(|snap| snap.handoff = Some(handoff("wait-h", "action", true))));
    assert!(states(&h, "button", "Send message").iter().any(|state| state == "disabled"));
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    let answered = |h: &Harness<PaneHarness>| {
        h.state().effects.iter().any(|effect| matches!(effect, BotChatEffect::AnswerHandoff { .. }))
    };
    assert!(!answered(&h));
    set_text(&mut h, "bcp-composer", "It is done");
    click_send(&mut h);
    assert!(answered(&h));
}

/// `bot-chat-pane.tsx:1142`: what is in the pictures tells two messages apart, not their names.
#[test]
fn a_swapped_picture_of_the_same_name_is_a_new_message() {
    let picture = |data: &str| aiden_feature_bots_pages::chat_pane::BotChatAttachment {
        id: format!("id-{data}"),
        name: "Pasted image.png".to_owned(),
        mime_type: "image/png".to_owned(),
        path: None,
        data: Some(data.to_owned()),
    };
    let sent_twice = |first: &str, second: &str| {
        let mut pane = pane_with(snapshot());
        pane.draft = "Look".to_owned();
        pane.add_attachment(picture(first));
        let (request_id, _) = pane.send(false).unwrap();
        pane.on_send_failed(&request_id, "Busy.");
        pane.clear_attachments();
        pane.add_attachment(picture(second));
        pane.send(false).unwrap().0 == request_id
    };
    assert!(sent_twice("aaaa", "aaaa"));
    assert!(!sent_twice("aaaa", "bbbb"));
}

/// rust-only (`canSubmit={canSend}` at renderer/components/composer.tsx:4413, `ready` false while a
/// plan waits): the busy send button is off while the box can't send.
#[test]
fn the_queue_button_is_off_while_a_plan_waits_for_its_answer() {
    let mut pane = pane_with(working());
    pane.draft = "And Porto".to_owned();
    let mut h = mount_pane(pane);
    let off = |h: &Harness<PaneHarness>| states(h, "button", "Queue message").iter().any(|s| s == "disabled");
    assert!(!off(&h));
    let mut waiting = working();
    waiting.plan = Some(pending_plan("pending"));
    h.update(|s, _| s.pane.on_snapshot(BotLiveSnapshot { seq: 9, ..waiting }));
    h.settle();
    assert!(off(&h));
    click_role(&mut h, "button", "Queue message");
    h.settle();
    assert_eq!(send_effects(&h), []);
    assert!(!all_text(&h).contains("Composer is blocked."));
}
