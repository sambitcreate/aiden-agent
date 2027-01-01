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

/// The keyboard is on a button of the card on show and the box holds a half-written message.
fn half_written(h: &mut Harness<PaneHarness>, button: &str) {
    set_text(h, "bcp-composer", "And what about");
    h.focus(button);
    assert_eq!(h.focused().as_deref(), Some(button));
}

fn nothing_left(h: &Harness<PaneHarness>) -> bool {
    h.state().pane.draft == "And what about"
        && !h.state().effects.iter().any(|effect| {
            matches!(effect, BotChatEffect::AnswerHandoff { .. } | BotChatEffect::AnswerQuestion { .. })
                || matches!(effect, BotChatEffect::Send { .. })
        })
}

/// `NeedsYouFocusScope` (renderer/components/bots/needs-you-slot.tsx:145): the keyboard goes to the
/// next card as a whole, so a quick second Return sends no half-written message.
#[test]
fn a_second_return_neither_sends_the_draft_nor_answers_the_next_card() {
    let mut h = mount_pane(base_pane());
    emit_prompt(&mut h, approval("wait-1", "send_email"));
    emit_prompt(&mut h, approval("wait-2", "delete_event"));
    half_written(&mut h, "bcp-appr-allow");
    h.press("Enter");
    h.settle();
    assert_eq!(approval_effects(&h).len(), 1);
    // The answer is on its way: the buttons are off, and the keyboard waits on the card.
    h.press("Enter");
    h.settle();
    assert!(nothing_left(&h), "{:?}", h.state().effects);
    assert_ne!(h.focused().as_deref(), Some("bcp-composer"));
    h.update(|s, _| s.pane.on_approval_settled("wait-1"));
    h.settle();
    assert!(all_text(&h).contains("Delete event"));
    assert_eq!(h.focused().as_deref(), Some("bcp-approval-card"));
    h.press("Enter");
    h.settle();
    assert_eq!(approval_effects(&h).len(), 1);
    assert!(nothing_left(&h), "{:?}", h.state().effects);
    // Tab goes on into the card.
    h.press("Tab");
    assert!(h.focused().is_some_and(|key| key.starts_with("bcp-appr")), "{:?}", h.focused());
    // Nothing waits any more: the keyboard is back in the box.
    h.update(|s, _| s.pane.on_approval_settled("wait-2"));
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bcp-composer"));
}

/// While a hand-off waits, Send marks its step done with the text as the note.
#[test]
fn a_second_return_never_marks_a_hand_off_done_with_a_half_written_draft() {
    let mut h = mount_pane(running(|snap| snap.handoff = Some(handoff("wait-h", "action", true))));
    half_written(&mut h, "bcp-ho-take");
    h.press("Enter");
    h.settle();
    h.press("Enter");
    h.settle();
    h.update(|s, _| s.pane.on_handoff_open("wait-h", "browser", None));
    h.settle();
    h.press("Enter");
    h.settle();
    assert!(nothing_left(&h), "{:?} {:?}", h.focused(), h.state().effects);

    // A step with no page to open: "I'm done" stands there at once.
    let step = RemoteBotHandoff { open_url: None, ..handoff("wait-h", "action", true) };
    let mut h = mount_pane(running(|snap| snap.handoff = Some(step)));
    half_written(&mut h, "bcp-ho-take");
    for _ in 0..2 {
        h.press("Enter");
        h.settle();
    }
    assert!(has_role_name(&h, "button", "I’m done"));
    assert!(nothing_left(&h), "{:?} {:?}", h.focused(), h.state().effects);
}

/// A question takes the message box's place: its card gets the keyboard, not the answer the Bot recommends.
#[test]
fn a_second_return_does_not_accept_the_recommended_answer_of_the_question_behind_a_card() {
    let mut question = colour_question();
    question.questions[0].options[0].label = "Blue (Recommended)".to_owned();
    let mut h = mount_pane(running(|snap| snap.question = Some(question)));
    // The question alone: Return accepts what the Bot recommends (ask-user-question-composer.tsx:25).
    h.press("Enter");
    h.settle();
    let answers = |h: &Harness<PaneHarness>| {
        h.state().effects.iter().filter(|effect| matches!(effect, BotChatEffect::AnswerQuestion { .. })).count()
    };
    assert_eq!(answers(&h), 1);

    let mut question = colour_question();
    question.questions[0].options[0].label = "Blue (Recommended)".to_owned();
    let mut h = mount_pane(base_pane());
    emit_prompt(&mut h, approval("wait-1", "send_email"));
    emit(&mut h, BotLiveEventKind::Question(Some(question)));
    let allow = h.by_role("button", "Allow once").expect("the card").key().to_owned();
    h.focus(&allow);
    h.press("Enter");
    h.settle();
    h.update(|s, _| s.pane.on_approval_settled("wait-1"));
    h.settle();
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    h.press("Enter");
    h.settle();
    assert_eq!(answers(&h), 0, "{:?}", h.focused());
    assert_eq!(h.focused().as_deref(), Some("bcp-question-title"));
    // The card's keys work from there.
    h.press("2");
    h.settle();
    assert!(h.state().pane.question_draft.is_chosen("Red"));
}

/// A press in the frame in which the plan is revised answers nothing: the person has not read the new one.
#[test]
fn a_press_on_a_plan_never_answers_its_new_revision() {
    let mut h = mount_pane(running(|snap| snap.plan = Some(pending_plan("pending"))));
    let revised = BotPlanView { revision: 2, ..pending_plan("pending") };
    h.update(|s, _| {
        s.pane.on_snapshot(BotLiveSnapshot { seq: 9, plan: Some(revised), ..snapshot() });
    });
    let mut approve = |revision: u32| {
        h.update(|s, _| {
            let effects = s.pane.handle_action(BotChatPaneAction::AnswerPlan {
                plan_id: "plan-1".to_owned(),
                revision: Some(revision),
                decision: "approve".to_owned(),
            });
            s.effects.extend(effects);
        });
        h.settle();
        h.state().effects.iter().filter(|effect| matches!(effect, BotChatEffect::RespondPlan { .. })).count()
    };
    assert_eq!(approve(1), 0);
    assert_eq!(approve(2), 1);
}
