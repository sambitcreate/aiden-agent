//! What happens to one Bot tool call: run it, ask, hand it to the person, or refuse
//! (`decidePolicy` in `main/services/bot-runtime/bot-tool-assembly.ts`).
//!
//! The Bot's rules decide first, then the one approval gate every surface shares. The gate runs in Ask
//! here: there is no approval judge, allow list or rules page yet, so nothing it decides is looser than
//! the card the person would otherwise see.

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::gate::{
    GateAccess, GateAction, GateAttendance, GateBlockReason, GateContext, GateDecision, GateLookup, GateRule,
    GateSurface, PlanCover, RuleBehavior, plan_action_gate,
};
use aiden_approvals::tool_classes::{BOT_EXEMPT_TOOL_NAMES, DISCLOSURE_TOOL_NAMES};
use aiden_bots::rules::classify::{BotClassifiableAction, classify_bot_action};
use aiden_bots::rules::composio::summarize_tool_call;
use aiden_bots::rules::decide::{BotRuleDecision, decide_bot_rule};
use aiden_bots::rules::types::{BotBaseline, BotRule, BotRuled, bot_rule_label};
use serde_json::Value;

use crate::bot_tool_policy::bot_turn_of_request;
use crate::contracts::{
    BOT_HANDOFF_ACTION_MAX_CHARS, BOT_HANDOFF_WHY_MAX_CHARS, BotHandoffRule, normalize_bot_handoff_action,
    rule_ask_unattended_block, rule_unattended_block, without_bot_handoff_controls,
};

const RULES_UNREADABLE: &str = "This Bot's rules couldn't be read, so this action didn't run. Tell the person.";
const PEER_NEEDS_PERSON: &str = "Peer work cannot obtain fresh person approval for this action.";
/// A routine has nobody to ask, so a step that needs the person's OK is skipped and reported.
const ROUTINE_NEEDS_PERSON: &str = "This step needs the person's OK, and nobody is here to give it during a routine, so it didn't run. Tell them in your reply.";
const COMPUTER_USE_TOOL_NAME: &str = "computer_use";

/// Everything the decision reads about one call.
#[derive(Debug, Clone, Copy)]
pub struct BotCallFacts<'a> {
    /// The tool.
    pub tool_name: &'a str,
    /// Its arguments.
    pub arguments: &'a Value,
    /// The tool's own approval summary: the call needs the person's OK whatever the rules say.
    pub approval: Option<&'a str>,
    /// What the call does, when it has no approval of its own.
    pub summary: Option<&'a str>,
    /// The action the Bot's rules classify.
    pub action: Option<&'a BotClassifiableAction>,
    /// The card asks every time and no plan covers it.
    pub explicit_only: bool,
    /// The Bot's rules.
    pub rules: &'a [BotRule],
    /// Requests this run answers.
    pub request_ids: &'a [Option<String>],
    /// The run does delegated work for another Bot.
    pub peer_ingress: bool,
    /// Nobody is there to answer a card, whatever the request ids say.
    pub unattended: bool,
    /// The person lets routines go ahead, and every input of this run is a routine they accepted.
    pub routine_go_ahead: bool,
    /// Named on a hand-off card.
    pub bot_name: Option<&'a str>,
    /// `None` when no plan can cover the call; `Some(None)` before the plan was asked.
    pub plan: Option<Option<PlanCover>>,
}

impl<'a> BotCallFacts<'a> {
    /// A call with no approval of its own, no rules and no plan.
    pub fn new(tool_name: &'a str, arguments: &'a Value, request_ids: &'a [Option<String>]) -> Self {
        Self {
            tool_name,
            arguments,
            approval: None,
            summary: None,
            action: None,
            explicit_only: false,
            rules: &[],
            request_ids,
            peer_ingress: false,
            unattended: false,
            routine_go_ahead: false,
            bot_name: None,
            plan: None,
        }
    }
}

/// The decision for one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotCallDecision {
    /// Run it.
    Allow,
    /// Ask the plan whether it covers the call, then decide again.
    AskPlan,
    /// Show a card.
    Ask {
        /// The card's words, naming the rule that made it.
        summary: String,
        /// That rule.
        rule: Option<BotHandoffRule>,
    },
    /// The person does it.
    HandOff {
        /// The rule.
        rule: BotHandoffRule,
        /// What the call was about to do.
        summary: String,
        /// The card's title.
        action: String,
        /// The card's reason.
        why: String,
    },
    /// Refused, with the words the model reads.
    Block(String),
}

/// `botRuleLabel` of a rule.
pub fn rule_label(rule: &BotRule) -> String {
    bot_rule_label(rule.action_class, rule.text.as_deref(), None)
}

fn bounded(text: &str, maximum: usize) -> String {
    if text.chars().count() <= maximum {
        return text.to_owned();
    }
    let kept: String = text.chars().take(maximum - 1).collect();
    format!("{}…", kept.trim_end())
}

/// What a locked (password-or-code, money) rule's card says the Bot was about to do: never the text it
/// was typing, the keys it was pressing, or its own words for typing them.
fn locked_rule_summary(action: &BotClassifiableAction, summary: &str) -> String {
    let (app, element, pressing, typing) = match action {
        BotClassifiableAction::ComputerUse { action, app, element, focused_element, .. } => (
            app,
            element.as_ref().or(focused_element.as_ref()),
            action == "key",
            matches!(action.as_str(), "type" | "set_value"),
        ),
        BotClassifiableAction::Computer { action, app, element, .. } => {
            (app, element.as_ref(), false, matches!(action.as_str(), "type" | "key"))
        }
        _ => return summary.to_owned(),
    };
    let place = app.as_deref().map(str::trim).filter(|app| !app.is_empty());
    let place = place.map(|app| format!(" in {app}")).unwrap_or_default();
    if pressing {
        return format!("press keys{place}");
    }
    if !typing {
        return summary.to_owned();
    }
    let label = element.and_then(|element| element.label.as_deref()).unwrap_or_default();
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let field = if label.is_empty() { "the focused field".to_owned() } else { format!("the “{label}” field") };
    format!("type into {field}{place}")
}

fn attendance(facts: &BotCallFacts<'_>) -> GateAttendance {
    let turns: Vec<_> = facts.request_ids.iter().map(|id| bot_turn_of_request(id.as_deref())).collect();
    if facts.peer_ingress || turns.iter().any(|turn| turn.peer) {
        GateAttendance::Peer
    } else if !turns.is_empty() && turns.iter().all(|turn| turn.routine && !turn.retired_ingress) {
        GateAttendance::Routine
    } else if facts.unattended || turns.iter().any(|turn| turn.routine || turn.retired_ingress || turn.chat_bridge) {
        GateAttendance::Unattended
    } else if turns.iter().any(|turn| turn.bot_message) {
        GateAttendance::BotMessage
    } else {
        GateAttendance::Person
    }
}

/// Decide one call from its facts. Anything the gate asks for that cannot be supplied is a refusal.
pub fn decide_bot_call(facts: &BotCallFacts<'_>) -> BotCallDecision {
    let baseline = if facts.approval.is_some() { BotBaseline::Ask } else { BotBaseline::Allowed };
    let ruled = match facts.action {
        Some(action) => decide_bot_rule(baseline, facts.rules, &classify_bot_action(action, facts.rules)),
        None => BotRuleDecision {
            ruled: if facts.approval.is_some() { BotRuled::Ask } else { BotRuled::Allowed },
            rule: None,
            all_matching_ask: Vec::new(),
            spending_only: false,
        },
    };
    let own_summary = match facts.approval.or(facts.summary) {
        Some(summary) => summary.to_owned(),
        None => summarize_tool_call(facts.tool_name, facts.arguments),
    };
    let summary = match (&ruled.rule, facts.action) {
        (Some(rule), Some(action)) if rule.locked => locked_rule_summary(action, &own_summary),
        _ => own_summary,
    };
    let rule = ruled.rule.as_ref().map(|rule| BotHandoffRule { id: rule.id.clone(), label: rule_label(rule) });
    let locked = ruled.rule.as_ref().is_some_and(|rule| rule.locked);
    let computer_use = facts.tool_name == COMPUTER_USE_TOOL_NAME;
    let mac_class = match facts.tool_name {
        COMPUTER_USE_TOOL_NAME => Some(MacGrantClass::ComputerUse),
        "run_command" => Some(MacGrantClass::Shell),
        _ => None,
    };
    let behavior = match ruled.ruled {
        BotRuled::HandOff => Some(RuleBehavior::HandOff),
        _ => rule.as_ref().map(|_| RuleBehavior::Ask),
    };
    let explicit_only =
        DISCLOSURE_TOOL_NAMES.contains(&facts.tool_name) || (facts.explicit_only && facts.approval.is_some());
    let context = GateContext {
        mode: Some(ApprovalMode::Ask),
        attendance: Some(attendance(facts)),
        routine_go_ahead: (facts.routine_go_ahead && !computer_use).then_some(true),
        ..GateContext::new(GateSurface::Bot, GateAccess::Ask)
    };
    let action = GateAction {
        tool_name: facts.tool_name.to_owned(),
        mac: mac_class.is_some().then_some(true),
        mac_class,
        exempt: BOT_EXEMPT_TOOL_NAMES.contains(&facts.tool_name).then_some(true),
        explicit_only: explicit_only.then_some(true),
        consequential: facts.approval.is_some().then_some(true),
        rule: behavior.map(|behavior| GateRule {
            behavior,
            locked,
            spending: (behavior == RuleBehavior::HandOff && ruled.spending_only).then_some(true),
        }),
        plan_available: facts.plan.map(|_| true),
        plan: facts.plan.flatten(),
        ..GateAction::default()
    };
    let label = rule.as_ref().map(|rule| rule.label.clone()).unwrap_or_default();
    match plan_action_gate(&context, &action) {
        GateDecision::Allow { .. } => BotCallDecision::Allow,
        GateDecision::Lookup { lookup: GateLookup::Plan, .. } => BotCallDecision::AskPlan,
        GateDecision::Ask { .. } => BotCallDecision::Ask {
            summary: if rule.is_some() { format!("Rule · {label} — {summary}") } else { summary },
            rule,
        },
        GateDecision::HandOff { .. } => match rule {
            Some(rule) => {
                let bot = facts.bot_name.unwrap_or("Your Bot");
                let why = format!("Your rule “{label}” hands this to you. {bot} was about to: {summary}");
                BotCallDecision::HandOff {
                    rule,
                    summary,
                    action: bounded(&normalize_bot_handoff_action(&label), BOT_HANDOFF_ACTION_MAX_CHARS),
                    why: bounded(&without_bot_handoff_controls(&why), BOT_HANDOFF_WHY_MAX_CHARS),
                }
            }
            None => BotCallDecision::Block(RULES_UNREADABLE.to_owned()),
        },
        GateDecision::Block { reason, .. } => BotCallDecision::Block(match reason {
            GateBlockReason::NeedsPerson => rule_unattended_block(&label),
            GateBlockReason::UnattendedRule => rule_ask_unattended_block(&label),
            GateBlockReason::Peer => PEER_NEEDS_PERSON.to_owned(),
            GateBlockReason::Unattended => ROUTINE_NEEDS_PERSON.to_owned(),
            _ => RULES_UNREADABLE.to_owned(),
        }),
        GateDecision::Delegate { .. } | GateDecision::Lookup { .. } => {
            BotCallDecision::Block(RULES_UNREADABLE.to_owned())
        }
    }
}
