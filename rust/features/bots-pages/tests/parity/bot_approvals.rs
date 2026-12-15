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
