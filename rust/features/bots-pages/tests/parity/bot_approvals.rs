//! port-of: renderer/main/bots/bot-approvals.test.tsx

use aiden_feature_bots_pages::approvals::{BotApprovalPrompt, BotApprovalsState};

fn prompt(bot_id: &str, wait_id: &str, tool_call_id: &str, tool_name: &str, summary: &str) -> BotApprovalPrompt {
    BotApprovalPrompt {
        bot_id: bot_id.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        tool_name: tool_name.to_owned(),
        summary: summary.to_owned(),
        arguments_hash: None,
        run_hash: None,
        always: None,
        auto_would_judge: false,
    }
}

fn shown(state: &BotApprovalsState) -> String {
    state.prompts().iter().map(|p| p.wait_id.as_str()).collect::<Vec<_>>().join(",")
}

/// ts: approvals a Bot stopped listening for don't come back when it listens again
#[test]
fn approvals_a_bot_stopped_listening_for_dont_come_back_when_it_listens_again() {
    let mut state = BotApprovalsState::new(Some("bot-1".to_owned()));
    let gen1 = state.generation();
    state.apply_pending(gen1, vec![prompt("bot-1", "wait-1", "c1", "send_email", "Email Sam.")]);
    assert_eq!(shown(&state), "wait-1");

    // Bubbled: the chat stops listening, and the wait is answered in the bubble meanwhile.
    state.set_bot_id(None);
    assert_eq!(shown(&state), "");

    let gen2 = state.set_bot_id(Some("bot-1".to_owned())).unwrap();
    assert_eq!(shown(&state), "");
    // Re-read returns empty pending list; stale gen1 response would also be ignored.
    state.apply_pending(gen1, vec![prompt("bot-1", "wait-1", "c1", "send_email", "Email Sam.")]);
    state.apply_pending(gen2, vec![]);
    assert_eq!(shown(&state), "");

    // New waits still arrive.
    state.on_approval(prompt("bot-1", "wait-2", "c2", "x", "y"));
    assert_eq!(shown(&state), "wait-2");
}

/// ts: switching to another Bot drops the first Bot's waiting approvals
#[test]
fn switching_to_another_bot_drops_the_first_bots_waiting_approvals() {
    let mut state = BotApprovalsState::new(Some("bot-1".to_owned()));
    let gen1 = state.generation();
    state.apply_pending(gen1, vec![prompt("bot-1", "wait-1", "c1", "x", "y")]);
    assert_eq!(shown(&state), "wait-1");

    let gen2 = state.set_bot_id(Some("bot-2".to_owned())).unwrap();
    assert_eq!(shown(&state), "");
    state.apply_pending(gen2, vec![]);
    assert_eq!(shown(&state), "");
}

/// rust-only: ⌘↩ and ⌘⌫ belong to the card on show when they went down. When that card is gone by the
/// time the press arrives, the card behind it is not answered.
#[test]
fn a_shortcut_pressed_on_a_card_that_is_gone_answers_no_other_card() {
    use aiden_feature_bots_pages::chat_pane::{BotChatAttachment, BotChatEffect, BotChatPaneAction, BotChatPaneState};

    let mut pane = BotChatPaneState { bot_id: "bot-1".to_owned(), ..BotChatPaneState::default() };
    pane.approvals = BotApprovalsState::new(Some("bot-1".to_owned()));
    pane.on_approval_prompt(prompt("bot-1", "wait-1", "call-1", "bash", "List the pantry"));
    pane.on_approval_prompt(prompt("bot-1", "wait-2", "call-2", "bash", "Delete the pantry"));
    let pressed_on = pane.approval_on_keys().expect("a card on show");
    assert_eq!(pressed_on, "wait-1");
    // A file in the box keeps the keys, as words do (renderer/lib/approval-shortcuts.ts:67).
    let list = BotChatAttachment {
        id: "a1".to_owned(),
        name: "pantry.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        path: None,
        data: Some("Lentils".to_owned()),
    };
    pane.attachments.push(list);
    assert_eq!(pane.approval_on_keys(), None);
    pane.attachments.clear();
    // Answered on a phone meanwhile.
    pane.on_approval_settled("wait-1");
    assert_eq!(pane.approval_on_keys().as_deref(), Some("wait-2"));
    for allow in [true, false] {
        let press = BotChatPaneAction::ApprovalShortcut { wait_id: pressed_on.clone(), allow };
        assert!(pane.handle_action(press).is_empty());
    }
    let press = BotChatPaneAction::ApprovalShortcut { wait_id: "wait-2".to_owned(), allow: true };
    let effects = pane.handle_action(press);
    assert!(matches!(effects.as_slice(), [BotChatEffect::Approve { wait_id, .. }] if wait_id == "wait-2"));
}
