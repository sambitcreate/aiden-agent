//! port-of: main/services/bot-runtime/bot-tool-assembly.test.ts
//!
//! Most TS cases run whole Bot turns over the app's real tool sources and are not ported yet. These cover
//! what the Rust assembly decides on its own.

use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_approvals::gate::PlanCover;
use aiden_bot_runtime::bot_call_decision::{BotCallDecision, BotCallFacts, decide_bot_call};
use aiden_bot_runtime::bot_tool_assembly::{
    BotAssembledPolicyDecision, BotToolAssemblyContext, assemble_bot_tool_candidates, bot_history_tool_taints,
    canonical_json_string, check_bot_tool_policy,
};
use aiden_bot_runtime::bot_tool_policy::{BotToolAuthority, BotToolFacts};
use aiden_bot_runtime::contracts::{rule_ask_unattended_block, rule_unattended_block};
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
use aiden_bots::rules::classify::{BotClassifiableAction, BotDestructive, BotUiElement};
use aiden_bots::rules::types::default_bot_rules;
use aiden_json::Object;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const PERSON: &str = "desk-1";
const ROUTINE: &str = "routine:r1:100";
const TELEGRAM: &str = "tg:1:2:0:3";
const BOT_MESSAGE: &str = "bot:bot:x:1:00112233-4455-4677-8899-aabbccddeeff";
const SEND_LABEL: &str = "Send a message or email to someone";

struct NamedTool {
    name: &'static str,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for NamedTool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        ""
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text("ok"))
    }
}

fn candidate(name: &'static str) -> BotToolCandidate {
    let parameters = aiden_json::Value::Object(Object::new());
    BotToolCandidate::new(Arc::new(NamedTool { name, parameters }), Some(BotToolReplay::Safe))
}

fn access(capabilities: &[&str]) -> BotToolFacts {
    let other_capabilities = capabilities.iter().map(|name| (*name).to_owned()).collect();
    BotToolFacts::new(BotToolAuthority { other_capabilities, ..BotToolAuthority::default() }, true, 0, false)
}

fn context(capabilities: &[&str], request_id: &str) -> BotToolAssemblyContext {
    let mut context = BotToolAssemblyContext::for_request("bot:a", access(capabilities), Some(request_id), false);
    context.rules = default_bot_rules();
    context
}

fn sending() -> BotClassifiableAction {
    BotClassifiableAction::Mcp {
        model_name: "gmail__send_email".to_owned(),
        server_id: "gmail".to_owned(),
        remote_name: "send_email".to_owned(),
        summary: "Send email".to_owned(),
        description: None,
        annotations: None,
        destructive: BotDestructive::Unknown,
        operations: None,
        never_remembered: None,
    }
}

/// Typing into a password field on the person's Mac.
fn typing_a_password() -> BotClassifiableAction {
    let field = BotUiElement { role: Some("AXSecureTextField".to_owned()), label: Some("Password".to_owned()) };
    BotClassifiableAction::ComputerUse {
        action: "type".to_owned(),
        app: Some("Safari".to_owned()),
        window_title: None,
        element: None,
        focused_element: Some(field),
        secure_field_in_capture: Some(true),
        menu_path: None,
        keys: None,
    }
}

/// Decide one call under the default rules, after `change`.
fn decide(
    tool: &str,
    arguments: &Value,
    action: Option<&BotClassifiableAction>,
    requests: &[&str],
    change: impl FnOnce(&mut BotCallFacts<'_>),
) -> BotCallDecision {
    let rules = default_bot_rules();
    let request_ids: Vec<_> = requests.iter().map(|id| Some((*id).to_owned())).collect();
    let mut facts = BotCallFacts { rules: &rules, action, ..BotCallFacts::new(tool, arguments, &request_ids) };
    change(&mut facts);
    decide_bot_call(&facts)
}

fn is_ask(decision: &BotCallDecision) -> bool {
    matches!(decision, BotCallDecision::Ask { .. })
}

/// rust-only: the offer follows the Bot's access, never the turn, and lists a tool once
#[tokio::test]
async fn the_offer_follows_the_bots_access_never_the_turn() {
    let candidates = || vec![candidate("web_search"), candidate("web_search"), candidate("ask_user_question")];
    let mut offers = Vec::new();
    for (capabilities, request_id) in [(&["web"][..], PERSON), (&["web"], ROUTINE), (&[], PERSON)] {
        let offered = assemble_bot_tool_candidates(&context(capabilities, request_id), candidates(), None).await;
        offers.push(offered.iter().map(|offer| offer.tool.name().to_owned()).collect::<Vec<_>>());
    }
    assert_eq!(offers[0], vec!["web_search", "ask_user_question"]);
    assert_eq!(offers[1], offers[0], "a routine declares the same tools, so the cached prompt survives");
    assert_eq!(offers[2], vec!["ask_user_question"]);
}

/// ts: message_bot is offered only for a person or an eligible hop-1 turn
#[tokio::test]
async fn message_bot_is_offered_only_for_a_person_or_an_eligible_hop_1_turn() {
    const DELIVERY: &str = "00112233-4455-4677-8899-aabbccddeeff";
    let arguments = json!({ "bot": "B", "message": "hi" });
    let turns = [
        (None, true),
        (Some(format!("bot:J:1:{DELIVERY}")), true),
        // Declared on every turn so the tool list holds; the call is refused where the turn can't send.
        (Some(format!("bot:J:2:{DELIVERY}")), false),
        (Some(format!("botreply:{DELIVERY}")), false),
        (Some("routine:x:1".to_owned()), false),
        (Some("tg:x".to_owned()), false),
    ];
    for (request_id, may_send) in turns {
        // Full Access.
        let facts = BotToolFacts::new(BotToolAuthority::default(), true, 0, false);
        let mut turn = BotToolAssemblyContext::for_request("bot-1", facts, request_id.as_deref(), false);
        turn.rules = default_bot_rules();
        let offered = assemble_bot_tool_candidates(&turn, vec![candidate("message_bot")], None).await;
        assert!(offered.iter().any(|offer| offer.tool.name() == "message_bot"), "{request_id:?}");
        let decision = check_bot_tool_policy(&turn, "message_bot", &arguments, None).await;
        let refused = matches!(decision, BotAssembledPolicyDecision::Block { .. });
        assert_eq!(!refused, may_send, "{request_id:?}: {decision:?}");
    }
}

/// rust-only: a call is checked against the access and the ingress of its own run
#[tokio::test]
async fn a_call_is_checked_against_current_access_and_ingress() {
    let run = async |context: BotToolAssemblyContext, tool: &str| {
        check_bot_tool_policy(&context, tool, &json!({}), None).await
    };
    assert_eq!(run(context(&["web"], PERSON), "web_search").await, BotAssembledPolicyDecision::Allow);
    let blocked = |decision| matches!(decision, BotAssembledPolicyDecision::Block { .. });
    assert!(blocked(run(context(&[], PERSON), "web_search").await));
    assert!(blocked(run(context(&[], ROUTINE), "ask_user_question").await));
    let mut peer = context(&["web"], PERSON);
    peer.peer_ingress = true;
    assert_eq!(run(context(&["web"], PERSON), "workspace_chats").await, BotAssembledPolicyDecision::Allow);
    assert!(blocked(run(peer, "workspace_chats").await));
}

/// rust-only: an Ask first rule makes one card that names it, with or without the tool's own approval
#[test]
fn an_ask_first_rule_names_itself_on_the_card() {
    let arguments = json!({});
    for approval in [None, Some("Send “Hi” to Ann")] {
        let decision = decide("gmail__send_email", &arguments, Some(&sending()), &[PERSON], |facts| {
            facts.approval = approval;
            facts.summary = Some("Send “Hi” to Ann");
        });
        let BotCallDecision::Ask { summary, rule } = decision else { panic!("{decision:?}") };
        assert_eq!(summary, format!("Rule · {SEND_LABEL} — Send “Hi” to Ann"));
        assert_eq!(rule.unwrap().id, "default.communicate");
    }
    let plain = decide("gmail__list", &arguments, None, &[PERSON], |_| {});
    assert_eq!(plain, BotCallDecision::Allow);
}

/// rust-only: a locked rule hands the step over, and neither its card nor its answer quotes the typed text
#[test]
fn a_locked_rule_hands_off_without_quoting_the_typed_text() {
    let arguments = json!({ "action": "type", "text": "hunter2" });
    let decision = decide("computer_use", &arguments, Some(&typing_a_password()), &[PERSON], |facts| {
        facts.approval = Some("Type “hunter2” — Safari");
        facts.bot_name = Some("Ada");
        facts.plan = Some(Some(PlanCover::Covered));
        facts.routine_go_ahead = true;
    });
    let BotCallDecision::HandOff { rule, summary, action, why } = decision else { panic!("{decision:?}") };
    assert_eq!(rule.id, "locked.credentials");
    assert_eq!(summary, "type into the “Password” field in Safari");
    assert!(why.contains("Ada was about to: type into the “Password” field in Safari"), "{why}");
    for text in [&summary, &action, &why] {
        assert!(!text.contains("hunter2"), "{text}");
    }
}

/// rust-only: control and direction marks from the screen never reach a hand-off card
#[test]
fn a_hand_off_card_drops_control_and_direction_marks() {
    let mut action = typing_a_password();
    if let BotClassifiableAction::ComputerUse { focused_element: Some(field), .. } = &mut action {
        field.label = Some("Pass\u{202E}word\u{7}".to_owned());
    }
    let decision = decide("computer_use", &json!({}), Some(&action), &[PERSON], |_| {});
    let BotCallDecision::HandOff { why, .. } = decision else { panic!("{decision:?}") };
    assert!(!why.contains(['\u{202E}', '\u{7}']), "{why:?}");
}

/// rust-only: with nobody there, an Ask first step and a hand-off block with what the person needs to do
#[test]
fn unattended_turns_block_instead_of_waiting() {
    let arguments = json!({});
    for request in [ROUTINE, TELEGRAM] {
        let asked = decide("gmail__send_email", &arguments, Some(&sending()), &[request], |_| {});
        assert_eq!(asked, BotCallDecision::Block(rule_ask_unattended_block(SEND_LABEL)), "{request}");
    }
    let label = match decide("computer_use", &arguments, Some(&typing_a_password()), &[PERSON], |_| {}) {
        BotCallDecision::HandOff { rule, .. } => rule.label,
        other => panic!("{other:?}"),
    };
    for request in [ROUTINE, TELEGRAM, BOT_MESSAGE] {
        let handed = decide("computer_use", &arguments, Some(&typing_a_password()), &[request], |_| {});
        assert_eq!(handed, BotCallDecision::Block(rule_unattended_block(&label)), "{request}");
    }
    let session = decide("gmail__send_email", &arguments, Some(&sending()), &[PERSON], |facts| facts.unattended = true);
    assert!(matches!(session, BotCallDecision::Block(_)), "{session:?}");
}

/// rust-only: routines going ahead lowers only an accepted routine's own Ask first steps
#[test]
fn routines_going_ahead_lowers_only_a_routines_own_steps() {
    let arguments = json!({});
    let go = |tool: &str, action: BotClassifiableAction, requests: &[&str]| {
        decide(tool, &arguments, Some(&action), requests, |facts| facts.routine_go_ahead = true)
    };
    assert_eq!(go("gmail__send_email", sending(), &[ROUTINE]), BotCallDecision::Allow);
    assert!(is_ask(&go("gmail__send_email", sending(), &[PERSON])), "a chat still asks");
    assert!(matches!(go("gmail__send_email", sending(), &[TELEGRAM]), BotCallDecision::Block(_)));
    assert!(matches!(go("gmail__send_email", sending(), &[ROUTINE, TELEGRAM]), BotCallDecision::Block(_)));
    assert!(matches!(go("computer_use", typing_a_password(), &[ROUTINE]), BotCallDecision::Block(_)));
    let mac = decide("computer_use", &arguments, None, &[ROUTINE], |facts| {
        facts.approval = Some("Click OK — Notes");
        facts.routine_go_ahead = true;
    });
    assert!(matches!(mac, BotCallDecision::Block(_)), "Computer Use on the person's Mac still needs them: {mac:?}");
}

/// rust-only: a routine go-ahead needs the setting and an accepted routine input, not just a request id
#[tokio::test]
async fn a_request_id_alone_never_earns_the_routine_go_ahead() {
    for (setting, accepted, allowed) in [(true, true, true), (true, false, false), (false, true, false)] {
        let mut context = context(&["web"], ROUTINE);
        context.routines_go_ahead = setting;
        context.routine_inputs_accepted = accepted;
        let decision = check_bot_tool_policy(&context, "web_search", &json!({}), Some(sending())).await;
        assert_eq!(decision == BotAssembledPolicyDecision::Allow, allowed, "{setting} {accepted}: {decision:?}");
    }
}

/// rust-only: work for another Bot cannot obtain the person's approval
#[test]
fn peer_work_never_asks_the_person() {
    let decision = decide("gmail__send_email", &json!({}), Some(&sending()), &[PERSON], |facts| {
        facts.peer_ingress = true;
        facts.plan = Some(Some(PlanCover::NotCovered));
    });
    assert!(matches!(decision, BotCallDecision::Block(_)), "{decision:?}");
}

/// rust-only: a plan is asked before a card, and covers no hand-off and no card that asks every time
#[test]
fn a_plan_covers_only_ordinary_cards() {
    let arguments = json!({});
    let with = |tool: &str, plan, explicit_only| {
        decide(tool, &arguments, Some(&sending()), &[PERSON], |facts| {
            facts.approval = Some("Send email");
            facts.explicit_only = explicit_only;
            facts.plan = Some(plan);
        })
    };
    assert_eq!(with("gmail__send_email", None, false), BotCallDecision::AskPlan);
    assert_eq!(with("gmail__send_email", Some(PlanCover::Covered), false), BotCallDecision::Allow);
    assert!(is_ask(&with("gmail__send_email", Some(PlanCover::NotCovered), false)));
    assert!(is_ask(&with("gmail__send_email", Some(PlanCover::Covered), true)));
    assert!(is_ask(&with("share_image", Some(PlanCover::Covered), false)));
}

/// rust-only: outside content is anything but the Bot's own notes, cards and files
#[test]
fn history_taint_fails_closed() {
    for name in ["web_fetch", "browser", "browser_snapshot", "computer", "inspect_image", "Mail__Read", "a_new_tool"] {
        assert!(bot_history_tool_taints(name), "{name}");
    }
    for name in ["bot_memory", "ask_user_question", "read_file"] {
        assert!(!bot_history_tool_taints(name), "{name}");
    }
}

/// rust-only: argument identity ignores key order and nothing else
#[test]
fn argument_identity_ignores_only_key_order() {
    let left = json!({ "b": [1, { "y": 2, "x": 1 }], "a": "z" });
    let right = json!({ "a": "z", "b": [1, { "x": 1, "y": 2 }] });
    assert_eq!(canonical_json_string(&left), canonical_json_string(&right));
    assert_ne!(canonical_json_string(&json!([1, 2])), canonical_json_string(&json!([2, 1])));
}
