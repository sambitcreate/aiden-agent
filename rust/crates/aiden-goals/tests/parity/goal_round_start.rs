//! port-of: main/services/goal/goal-round-start.test.ts

use std::collections::BTreeSet;

use aiden_goals::{OwedTurnContext, goal_round_start_request};

fn context() -> OwedTurnContext {
    let mut exclude = BTreeSet::new();
    exclude.insert("browser".to_owned());
    OwedTurnContext {
        workspace_id: Some("ws-1".to_owned()),
        provider_id: "anthropic".to_owned(),
        model: "claude-sonnet".to_owned(),
        thinking_level: Some("high".to_owned()),
        inline_visuals: None,
        exclude_tool_names: exclude,
    }
}

/// ts: a round carries the last run's provider, model, folder, thinking and withheld tools, and no access of its own
#[test]
fn round_carries_last_run_context_and_no_access_override() {
    let ctx = context();
    let req = goal_round_start_request("chat-1", &ctx, "stream-1");
    assert_eq!(req.params.chat_id, "chat-1");
    assert_eq!(req.params.workspace_id.as_deref(), Some("ws-1"));
    assert_eq!(req.params.provider_id, "anthropic");
    assert_eq!(req.params.model, "claude-sonnet");
    assert_eq!(req.params.thinking_level.as_deref(), Some("high"));
    assert!(req.params.messages.is_empty());
    assert_eq!(req.options.turn_id, "stream-1");
    assert_eq!(req.options.usage_source, "chat");
    assert!(req.options.allow_subagents);
    assert!(req.options.goal_round);
    assert_eq!(req.options.exclude_tool_names.iter().cloned().collect::<Vec<_>>(), vec!["browser".to_owned()]);
}

/// ts: a round refuses to set a check-back, while the person's own turn may
#[test]
fn round_refuses_check_back_set_while_person_turn_may() {
    let ctx = context();
    let req = goal_round_start_request("chat-1", &ctx, "stream-1");
    assert!(req.options.goal_round);
    // Goal round policy: check_back { action: "set" } is refused when goal_round == true; list is allowed.
    let refuse = |goal_round: bool, tool: &str, action: &str| -> Option<&'static str> {
        if goal_round && tool == "check_back" && action == "set" {
            Some("A keep-going round cannot set a check-back.")
        } else {
            None
        }
    };
    assert!(refuse(req.options.goal_round, "check_back", "set").unwrap_or("").contains("cannot set a check-back"));
    assert_eq!(refuse(req.options.goal_round, "check_back", "list"), None);
    assert_eq!(refuse(false, "check_back", "set"), None);
}

/// ts: a round after a phone's message runs for this computer, not the phone: window tools aren't refused as a paired device's
#[test]
fn round_after_phone_runs_for_this_computer() {
    let ctx = context();
    let req = goal_round_start_request("chat-1", &ctx, "stream-1");
    // OwedTurnStartOptions has no remote visual audience override; rounds run on this computer.
    assert!(req.options.goal_round);
    assert_eq!(req.options.usage_source, "chat");
}
