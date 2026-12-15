//! port-of: main/services/approval-gate/approval-analytics.test.ts
//!
//! Approval cards are counted through the real coordinators, filtered by the real analytics
//! registry: what a card was, never what it said.

use std::sync::{Arc, Mutex};

use aiden_analytics::event::{ApprovalMode, Event};
use aiden_approvals::approval_analytics::{ApprovalAnalyticsSource, ApprovalCardAnalytics};
use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::coordinator::{
    ApprovalOutcome, ApprovalRequest, DecisionPayloadInput, ToolApprovalCoordinator, ToolApprovalPrompt,
};
use aiden_json::{Value, json};

struct Capture {
    prompts: Arc<Mutex<Vec<ToolApprovalPrompt>>>,
    events: Arc<Mutex<Vec<Event>>>,
}

fn workspace_coordinator(mode: ApprovalMode) -> (ToolApprovalCoordinator, Capture) {
    let prompts: Arc<Mutex<Vec<ToolApprovalPrompt>>> = Arc::new(Mutex::new(Vec::new()));
    let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
    let published = prompts.clone();
    let reported = events.clone();
    let analytics = Arc::new(ApprovalCardAnalytics::new(
        ApprovalAnalyticsSource { surface: "workspace", mode: Arc::new(move |_| mode) },
        Arc::new(move |event: &Event| reported.lock().unwrap().push(event.clone())),
    ));
    let coordinator = ToolApprovalCoordinator::new(
        Box::new(move |prompt: &ToolApprovalPrompt| {
            published.lock().unwrap().push(prompt.clone());
            Ok(())
        }),
        None,
        None,
        Some(analytics),
    );
    (coordinator, Capture { prompts, events })
}

fn events_json(events: &[Event]) -> Value {
    Value::Array(
        events
            .iter()
            .map(|event| {
                let mut out = aiden_json::Object::new();
                out.insert("event", Value::from(event.name().as_str()));
                out.insert("props", Value::Object(event.props()));
                Value::Object(out)
            })
            .collect(),
    )
}

fn request(stream: &str, call: &str, tool: &str, summary: &str) -> ApprovalRequest {
    ApprovalRequest {
        stream_id: stream.into(),
        tool_call_id: call.into(),
        tool_name: tool.into(),
        summary: summary.into(),
        ..Default::default()
    }
}

fn decide_payload(scope: &str) -> Option<DecisionPayloadInput> {
    Some(DecisionPayloadInput { form_fill_excluded_orders: None, scope: Some(json!(scope)) })
}

/// ts: a shown command card and its remembered answer are counted by kind, mode and scope only
#[test]
fn a_shown_command_card_and_its_remembered_answer_are_counted_by_kind_mode_and_scope_only() {
    let (coordinator, capture) = workspace_coordinator(ApprovalMode::Ask);
    let mut req = request("s1", "c1", "run_command", "Run command: rm -rf ~/secret-project");
    req.scopes = Some(vec![
        aiden_shared::tool_approval_scope::ToolApprovalScope::Once,
        aiden_shared::tool_approval_scope::ToolApprovalScope::Chat,
        aiden_shared::tool_approval_scope::ToolApprovalScope::Always,
    ]);
    let pending = coordinator.request(req, None, None);
    let approval_id = capture.prompts.lock().unwrap()[0].approval_id.clone();
    assert!(coordinator.decide(&approval_id, true, None, decide_payload("always")));
    assert_eq!(pending.wait(), ApprovalOutcome::Allowed);
    let events = capture.events.lock().unwrap();
    aiden_testkit::assert_json_eq(
        &events_json(&events),
        &json!([
            {"event": "approval_shown", "props": {"kind": "command", "mode": "ask", "chat": "workspace"}},
            {"event": "approval_answered", "props": {"kind": "command", "mode": "ask", "chat": "workspace", "scope": "workspace"}}
        ]),
    );
    let text = aiden_json::to_string(&events_json(&events));
    assert!(!text.contains("secret-project"));
    assert!(!text.contains("rm -rf"));
}

/// ts: a scope the card never offered is counted as once, and a deny as deny
#[test]
fn a_scope_the_card_never_offered_is_counted_as_once_and_a_deny_as_deny() {
    let (coordinator, capture) = workspace_coordinator(ApprovalMode::Ask);
    let allowed = coordinator.request(request("s1", "c1", "edit_file", "Edit file: a.ts"), None, None);
    let approval_id = capture.prompts.lock().unwrap()[0].approval_id.clone();
    coordinator.decide(&approval_id, true, None, decide_payload("always"));
    assert_eq!(allowed.wait(), ApprovalOutcome::Allowed);
    let denied = coordinator.request(request("s1", "c2", "write_file", "Create or replace file: b.ts"), None, None);
    let approval_id = capture.prompts.lock().unwrap()[1].approval_id.clone();
    coordinator.decide(&approval_id, false, None, None);
    assert_eq!(denied.wait(), ApprovalOutcome::Denied);
    let answered: Vec<Value> = capture
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.name().as_str() == "approval_answered")
        .map(|event| Value::Object(event.props()))
        .collect();
    aiden_testkit::assert_json_eq(
        &Value::Array(answered),
        &json!([
            {"kind": "file", "mode": "ask", "chat": "workspace", "scope": "once"},
            {"kind": "file", "mode": "ask", "chat": "workspace", "scope": "deny"}
        ]),
    );
}

/// ts: a card that leaves without the person's answer is shown but never answered
#[test]
fn a_card_that_leaves_without_the_persons_answer_is_shown_but_never_answered() {
    let (coordinator, capture) = workspace_coordinator(ApprovalMode::Full);
    let signal = AbortSignal::new();
    let pending = coordinator.request(request("s1", "c1", "computer_use", "click"), Some(signal.clone()), None);
    signal.abort();
    assert_eq!(pending.wait(), ApprovalOutcome::Cancelled);
    let events = capture.events.lock().unwrap();
    aiden_testkit::assert_json_eq(
        &events_json(&events),
        &json!([{"event": "approval_shown", "props": {"kind": "computer_use", "mode": "full", "chat": "workspace"}}]),
    );
}

/// ts: identical parallel calls share one counted card, and a re-ask after Deny is not counted
#[test]
fn identical_parallel_calls_share_one_counted_card_and_a_re_ask_after_deny_is_not_counted() {
    let (coordinator, capture) = workspace_coordinator(ApprovalMode::Ask);
    let effect = aiden_approvals::coordinator::tool_call_approval_effect(
        "run_command",
        Some(&json!({"command": "npm test"})),
        None,
    );
    let card = |call: &str| ApprovalRequest {
        stream_id: "s1".into(),
        tool_call_id: call.into(),
        tool_name: "run_command".into(),
        summary: "Run command: npm test".into(),
        effect: effect.clone(),
        ..Default::default()
    };
    let first = coordinator.request(card("c1"), None, None);
    let second = coordinator.request(card("c2"), None, None);
    let approval_id = capture.prompts.lock().unwrap()[0].approval_id.clone();
    coordinator.decide(&approval_id, false, None, None);
    assert_eq!(first.wait(), ApprovalOutcome::Denied);
    assert_eq!(second.wait(), ApprovalOutcome::Denied);
    let third = coordinator.request(card("c3"), None, None);
    assert_eq!(third.wait(), ApprovalOutcome::Denied);
    let names: Vec<&str> = capture.events.lock().unwrap().iter().map(|event| event.name().as_str()).collect();
    assert_eq!(names, vec!["approval_shown", "approval_answered"]);
}

/// ts: a subagent's card is counted as the subagent's
#[test]
fn a_subagents_card_is_counted_as_the_subagents() {
    let (coordinator, capture) = workspace_coordinator(ApprovalMode::Ask);
    let mut req = request("s1", "c1", "subagent_run_grant", "Allow writes");
    req.details = Some(json!({"kind": "subagent-run-grant"}));
    let pending = coordinator.request(req, None, None);
    let approval_id = capture.prompts.lock().unwrap()[0].approval_id.clone();
    coordinator.decide(&approval_id, true, None, None);
    assert_eq!(pending.wait(), ApprovalOutcome::Allowed);
    let events = capture.events.lock().unwrap();
    aiden_testkit::assert_json_eq(
        &Value::Object(events[0].props()),
        &json!({"kind": "subagent", "mode": "ask", "chat": "subagent"}),
    );
}

/// rust-only: on the Bot surface an Always counts as the Bot's allow list, and a decision the host
/// marks as not the person's is not counted. `BotApprovals` does not report card events yet, so the TS
/// case that drives it stays excluded.
#[test]
fn the_bot_surface_counts_always_as_the_bots_allow_list_and_skips_a_host_decision() {
    let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
    let reported = events.clone();
    let analytics = Arc::new(ApprovalCardAnalytics::new(
        ApprovalAnalyticsSource { surface: "bot", mode: Arc::new(|_| ApprovalMode::Bot) },
        Arc::new(move |event: &Event| reported.lock().unwrap().push(event.clone())),
    ));
    let coordinator = ToolApprovalCoordinator::new(Box::new(|_| Ok(())), None, None, Some(analytics));

    let bot_request = |wait_id: &str| ApprovalRequest {
        stream_id: "bot:b1".into(),
        approval_id: Some(wait_id.into()),
        tool_call_id: format!("call-{wait_id}"),
        tool_name: "send_email".into(),
        summary: "Send email".into(),
        scopes: Some(vec![
            aiden_shared::tool_approval_scope::ToolApprovalScope::Once,
            aiden_shared::tool_approval_scope::ToolApprovalScope::Always,
        ]),
        ..Default::default()
    };

    let always = coordinator.request(bot_request("w1"), None, None);
    assert!(coordinator.decide_as_host("w1", true, decide_payload("always"), true));
    assert_eq!(always.wait(), ApprovalOutcome::Allowed);

    let expired = coordinator.request(bot_request("w2"), None, None);
    // An expiry settles as Denied with by_person = false, so it is not counted as the person's answer.
    assert!(coordinator.decide_as_host("w2", false, None, false));
    assert_eq!(expired.wait(), ApprovalOutcome::Denied);

    let events = events.lock().unwrap();
    aiden_testkit::assert_json_eq(
        &events_json(&events),
        &json!([
            {"event": "approval_shown", "props": {"kind": "tool", "mode": "bot", "chat": "bot"}},
            {"event": "approval_answered", "props": {"kind": "tool", "mode": "bot", "chat": "bot", "scope": "bot"}},
            {"event": "approval_shown", "props": {"kind": "tool", "mode": "bot", "chat": "bot"}},
        ]),
    );
}
