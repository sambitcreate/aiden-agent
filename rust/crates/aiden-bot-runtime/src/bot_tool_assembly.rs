//! Bot tool assembly, policy checking, rules enforcement, taint classification,
//! and computer/browser/file/routine tool wiring (`main/services/bot-runtime/bot-tool-assembly.ts`).

use std::collections::HashSet;

use aiden_approvals::tool_classes::brings_outside_content;
use aiden_bots::file_tool_router::BOT_FILE_TOOL_NAMES;
use aiden_bots::rules::classify::BotClassifiableAction;
use aiden_bots::rules::types::BotRule;
use aiden_mcp::identity::has_mcp_agent_tool_name_shape;
use serde_json::Value;

use crate::bot_call_decision::{BotCallDecision, BotCallFacts, decide_bot_call};
use crate::bot_computer_candidates::{BotComputerCandidateInput, bot_computer_candidates};
use crate::bot_tool_policy::{
    BotToolFacts, BotToolTurn, bot_ingress_allows_tool_with_peer, bot_ingress_refusal_with_peer,
    bot_tool_approval_summary_with_peer, bot_tool_verdict_with_peer, bot_turn_of_request,
};
use crate::durable_harness::ToolReplay;
use crate::tools::{BotToolCandidate, BotToolReplay};

/// Bot tools whose results bring outside content (taint sources).
pub const BOT_TAINT_SOURCE_TOOL_NAMES: &[&str] = &["computer", "computer_shell", "browser", "inspect_image"];

/// Bot tools whose results never carry outside content.
pub const BOT_NON_TAINTING_TOOL_NAMES: &[&str] = &[
    "bot_memory",
    "bot_recall",
    "tidy_memory",
    "routine_notes",
    "wake_up",
    "ask_user_question",
    "hand_off",
    "sign_in",
    "propose_plan",
    "request_access",
    "update_bot",
];

/// Tools that must NEVER be replayed after a restart (Review-H1-bot-core security invariant).
pub const BOT_NEVER_REPLAY_TOOLS: &[&str] = &["update_bot", "workspace_chats", "subagent", "message_bot"];

/// Whether `tool_name` brings outside content into the conversation.
pub fn bot_brings_outside_content(tool_name: &str) -> bool {
    brings_outside_content(tool_name) || BOT_TAINT_SOURCE_TOOL_NAMES.contains(&tool_name)
}

/// Whether a tool result already in the conversation's history taints it.
pub fn bot_history_tool_taints(tool_name: &str) -> bool {
    if bot_brings_outside_content(tool_name) || has_mcp_agent_tool_name_shape(tool_name) {
        return true;
    }
    if BOT_NON_TAINTING_TOOL_NAMES.contains(&tool_name) || BOT_FILE_TOOL_NAMES.contains(&tool_name) {
        return false;
    }
    true
}

/// Determine the effective [`ToolReplay`] policy for a candidate tool.
/// `update_bot`, `workspace_chats`, MCP tools, and subagents are ALWAYS [`ToolReplay::Unsafe`].
pub fn effective_tool_replay(candidate: &BotToolCandidate) -> ToolReplay {
    let name = candidate.tool.name();
    if candidate.mcp || has_mcp_agent_tool_name_shape(name) || BOT_NEVER_REPLAY_TOOLS.contains(&name) {
        return ToolReplay::Unsafe;
    }
    match candidate.replay {
        Some(BotToolReplay::Safe) => ToolReplay::Safe,
        Some(BotToolReplay::Unsafe) | None => ToolReplay::Unsafe,
    }
}

/// Policy decision for one Bot tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAssembledPolicyDecision {
    Allow,
    Ask { summary: String, rule_label: Option<String> },
    Handoff { action: String, rule_label: String },
    Block { reason: String },
}

/// Context for assembling and checking Bot tools for a turn.
#[derive(Clone)]
pub struct BotToolAssemblyContext {
    pub bot_id: String,
    pub facts: BotToolFacts,
    pub turn: BotToolTurn,
    pub request_ids: Vec<Option<String>>,
    pub peer_ingress: bool,
    pub rules: Vec<BotRule>,
    /// The person lets routines go ahead without asking.
    pub routines_go_ahead: bool,
    /// Every input of this run was committed as a routine the person accepted. A request id alone does
    /// not say so, and the go-ahead needs both.
    pub routine_inputs_accepted: bool,
}

impl BotToolAssemblyContext {
    /// Construct a context for a turn identified by `request_id`.
    pub fn for_request(
        bot_id: impl Into<String>,
        facts: BotToolFacts,
        request_id: Option<&str>,
        peer_ingress: bool,
    ) -> Self {
        let tf = bot_turn_of_request(request_id);
        Self {
            bot_id: bot_id.into(),
            facts,
            turn: BotToolTurn {
                bot_message: tf.bot_message,
                telegram: tf.telegram,
                routine: tf.routine,
                peer: tf.peer || peer_ingress,
                offer: false,
            },
            request_ids: vec![request_id.map(str::to_owned)],
            peer_ingress,
            rules: Vec::new(),
            routines_go_ahead: false,
            routine_inputs_accepted: false,
        }
    }
}

/// Assemble the offered [`BotToolCandidate`] list for a Bot turn, including real
/// `BotComputerTool` and `BotComputerShellTool` from `aiden-bot-computers` when the Bot has a computer,
/// and filtering every candidate through `bot_tool_verdict_with_peer` and `bot_ingress_allows_tool_with_peer`.
pub async fn assemble_bot_tool_candidates(
    ctx: &BotToolAssemblyContext,
    mut base_candidates: Vec<BotToolCandidate>,
    computer_input: Option<BotComputerCandidateInput>,
) -> Vec<BotToolCandidate> {
    if ctx.facts.has_computer
        && let Some(input) = computer_input
        && let Ok(comp_tools) = bot_computer_candidates(&ctx.bot_id, input).await
    {
        base_candidates.extend(comp_tools);
    }

    // The offer depends on the Bot's access alone, never on this turn's ingress, so every
    // turn of a chat declares the same tools and the provider's cached prefix survives a
    // routine or Telegram turn. Call-time policy checks the calling run's ingress instead.
    let offer_turn = BotToolTurn { offer: true, ..BotToolTurn::default() };
    let mut seen = HashSet::new();
    let mut offered = Vec::new();
    for candidate in base_candidates {
        let name = candidate.tool.name().to_owned();
        if !seen.insert(name.clone()) {
            continue;
        }
        let Ok(verdict) = bot_tool_verdict_with_peer(&name, &ctx.facts, offer_turn, None, false).await else {
            continue;
        };
        if !verdict.allowed {
            continue;
        }
        offered.push(candidate);
    }
    offered
}

/// Check policy and Bot rules for one tool call, returning [`BotAssembledPolicyDecision`].
pub async fn check_bot_tool_policy(
    ctx: &BotToolAssemblyContext,
    tool_name: &str,
    arguments: &Value,
    classifiable: Option<BotClassifiableAction>,
) -> BotAssembledPolicyDecision {
    let req_refs: Vec<Option<&str>> = ctx.request_ids.iter().map(|s| s.as_deref()).collect();
    if !bot_ingress_allows_tool_with_peer(tool_name, &req_refs, ctx.peer_ingress) {
        let reason = bot_ingress_refusal_with_peer(tool_name, &req_refs, ctx.peer_ingress);
        return BotAssembledPolicyDecision::Block { reason };
    }
    let verdict =
        match bot_tool_verdict_with_peer(tool_name, &ctx.facts, ctx.turn, Some(arguments), ctx.peer_ingress).await {
            Ok(v) => v,
            Err(err) => return BotAssembledPolicyDecision::Block { reason: err.to_string() },
        };
    if !verdict.allowed {
        return BotAssembledPolicyDecision::Block {
            reason: verdict.reason.unwrap_or_else(|| format!("Tool {tool_name} is not allowed.")),
        };
    }
    let approval =
        match bot_tool_approval_summary_with_peer(tool_name, Some(arguments), &ctx.facts, ctx.peer_ingress).await {
            Ok(approval) => approval,
            Err(err) => return BotAssembledPolicyDecision::Block { reason: err.to_string() },
        };
    let facts = BotCallFacts {
        approval: approval.as_deref(),
        action: classifiable.as_ref(),
        rules: &ctx.rules,
        peer_ingress: ctx.peer_ingress,
        routine_go_ahead: ctx.routines_go_ahead && ctx.routine_inputs_accepted,
        ..BotCallFacts::new(tool_name, arguments, &ctx.request_ids)
    };
    match decide_bot_call(&facts) {
        BotCallDecision::Allow => BotAssembledPolicyDecision::Allow,
        BotCallDecision::Ask { summary, rule } => {
            BotAssembledPolicyDecision::Ask { summary, rule_label: rule.map(|rule| rule.label) }
        }
        BotCallDecision::HandOff { rule, action, .. } => {
            BotAssembledPolicyDecision::Handoff { action, rule_label: rule.label }
        }
        BotCallDecision::Block(reason) => BotAssembledPolicyDecision::Block { reason },
        // No plan was offered above.
        BotCallDecision::AskPlan => {
            BotAssembledPolicyDecision::Block { reason: "This plan no longer permits the action.".to_owned() }
        }
    }
}

/// Canonical JSON string (sorted object keys recursively) for argument identity checks.
pub fn canonical_json_string(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), canonical_json_string(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json_string).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned()),
    }
}
