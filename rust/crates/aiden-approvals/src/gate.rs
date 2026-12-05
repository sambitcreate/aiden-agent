//! The one pure approval gate (port of `main/services/approval-gate/gate.ts`).
//!
//! Steps, in order: 1 block, 2 money, 3 explicit-only, 4 never ask, 5 ask rule, 6 new
//! destination, 7 always allow, 8 consequential, 9 otherwise allow. The judge runs only at steps
//! 6 and 8; in v0.1 no caller has a judge (D8), so Auto behaves as Ask there. Callers keep every
//! side effect: a `lookup` decision names the read the caller does before asking again.

use serde::{Deserialize, Serialize};

use crate::approval_mode::{ApprovalMode, MacGrantClass};

/// `GateSurface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateSurface {
    /// A workspace chat.
    Workspace,
    /// A Bot turn.
    Bot,
    /// A subagent.
    Subagent,
    /// An ACP harness.
    Acp,
}

/// `GateAccess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateAccess {
    /// Full.
    Full,
    /// Ask.
    Ask,
    /// Read-only.
    ReadOnly,
    /// None.
    None,
}

/// `GateAttendance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateAttendance {
    /// The person.
    Person,
    /// Only routine inputs.
    Routine,
    /// Nobody watching.
    Unattended,
    /// Another Bot's message.
    BotMessage,
    /// Another Bot's delegated work.
    Peer,
}

/// A hook's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookVerdict {
    /// Deny.
    Deny,
    /// Ask.
    Ask,
    /// Allow.
    Allow,
}

/// `GateContext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateContext {
    /// Surface.
    pub surface: GateSurface,
    /// Folder access.
    pub access: GateAccess,
    /// The mode in force (absent: the access's legacy mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ApprovalMode>,
    /// This caller can ask the judge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<bool>,
    /// The hooks' verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<HookVerdict>,
    /// Who started or joined the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attendance: Option<GateAttendance>,
    /// The legacy routines "Go ahead without asking" applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_go_ahead: Option<bool>,
}

impl GateContext {
    /// A context with only surface and access.
    pub fn new(surface: GateSurface, access: GateAccess) -> Self {
        Self { surface, access, mode: None, judge: None, hook: None, attendance: None, routine_go_ahead: None }
    }
}

/// A rule's behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleBehavior {
    /// Ask first.
    Ask,
    /// The person does it.
    HandOff,
}

/// `GateRule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateRule {
    /// Behavior.
    pub behavior: RuleBehavior,
    /// One of the locked rules.
    pub locked: bool,
    /// Only Aiden's own spending rule hands it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spending: Option<bool>,
}

/// The rules page's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PageRule {
    /// Always allow.
    Allow,
    /// Always ask.
    Ask,
    /// Block.
    Block,
    /// The rules file could not be read exactly.
    Unreadable,
}

/// A remembered workspace approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Remembered {
    /// For this chat.
    Chat,
    /// Always in this workspace.
    Always,
    /// Nothing remembered.
    None,
}

/// A judge verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JudgeVerdict {
    /// Allow.
    Pass,
    /// Ask.
    Defer,
}

/// A plan's cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanCover {
    /// Covered.
    Covered,
    /// Not covered.
    NotCovered,
}

/// An allow-list read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AllowListMatch {
    /// Matched.
    Match,
    /// No match.
    NoMatch,
}

/// Delegated policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Delegate {
    /// Memory's own policy.
    Memory,
}

/// `GateAction`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateAction {
    /// Tool name.
    pub tool_name: String,
    /// Runs on the person's Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<bool>,
    /// Which part of the Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_class: Option<MacGrantClass>,
    /// A workspace grant covers that part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_granted: Option<bool>,
    /// One of the Bot's own things.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt: Option<bool>,
    /// A new destination after outside content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_destination: Option<bool>,
    /// The judge's verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<JudgeVerdict>,
    /// Changes or sends something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consequential: Option<bool>,
    /// Asks in every mode, never remembered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_only: Option<bool>,
    /// Its own policy decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate: Option<Delegate>,
    /// The strictest matching Bot rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<GateRule>,
    /// The rules page's decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_rule: Option<PageRule>,
    /// Its authority went stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
    /// Declined earlier in this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_in_run: Option<bool>,
    /// A grant already covers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<bool>,
    /// A workspace scope target exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rememberable: Option<bool>,
    /// The remembered approval, once read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remembered: Option<Remembered>,
    /// A plan can pre-approve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_available: Option<bool>,
    /// The plan's cover, once asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanCover>,
    /// The Bot's allow list can answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_list_available: Option<bool>,
    /// The allow list's answer, once read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_list: Option<AllowListMatch>,
}

/// `GateStep`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateStep {
    /// 1.
    Block,
    /// 2.
    Money,
    /// 3.
    ExplicitOnly,
    /// 4.
    NeverAsk,
    /// The Bot's own things.
    Exempt,
    /// 5.
    AskRule,
    /// 6.
    NewDestination,
    /// 7.
    AlwaysAllow,
    /// 8.
    Consequential,
    /// 9.
    Default,
}

/// `GateBlockReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateBlockReason {
    /// A hook denied it.
    Hook,
    /// Access refuses it.
    NoAccess,
    /// Its authority went stale.
    Stale,
    /// Declined earlier in the run.
    Declined,
    /// The person must do it.
    NeedsPerson,
    /// A rule's card nobody can answer.
    UnattendedRule,
    /// Another Bot's delegated work.
    Peer,
    /// A Block rule.
    Rule,
    /// A run nobody started.
    Unattended,
}

/// `GateAskOffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateAskOffer {
    /// Allow once and Deny.
    Once,
    /// Once, chat, always in this workspace.
    WorkspaceScopes,
    /// The Bot's allow list may remember it.
    BotRemember,
    /// A rule made this card.
    Rule,
    /// A Mac card.
    Mac,
}

/// `GateAllowVia`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateAllowVia {
    /// Legacy Full access.
    FullAccess,
    /// The chosen Never ask.
    NeverAsk,
    /// The Bot's own things.
    Exempt,
    /// The judge passed it.
    Judge,
    /// The routines switch.
    RoutineGoAhead,
    /// A plan covered it.
    Plan,
    /// A remembered approval.
    Remembered,
    /// A hook allowed it.
    HookAllow,
    /// The Bot's allow list.
    AllowList,
    /// A grant.
    Grant,
    /// An Always-allow rule.
    Rule,
}

/// What a lookup reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateLookup {
    /// A remembered approval.
    Remembered,
    /// A plan's cover.
    Plan,
    /// The Bot's allow list.
    AllowList,
    /// The judge.
    Judge,
}

/// `GateDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum GateDecision {
    /// Refused.
    Block {
        /// Step.
        step: GateStep,
        /// Why.
        reason: GateBlockReason,
    },
    /// The person does it.
    HandOff {
        /// Always `money`.
        step: GateStep,
    },
    /// A card.
    Ask {
        /// Step.
        step: GateStep,
        /// Which choices.
        offer: GateAskOffer,
    },
    /// Runs.
    Allow {
        /// Step.
        step: GateStep,
        /// Why, when not the default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        via: Option<GateAllowVia>,
    },
    /// Its own policy decides.
    Delegate {
        /// Always `explicit-only`.
        step: GateStep,
        /// The policy.
        to: Delegate,
    },
    /// The caller reads a fact and asks again.
    Lookup {
        /// Step.
        step: GateStep,
        /// What to read.
        lookup: GateLookup,
    },
}

impl GateDecision {
    /// The `outcome` string.
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Block { .. } => "block",
            Self::HandOff { .. } => "hand-off",
            Self::Ask { .. } => "ask",
            Self::Allow { .. } => "allow",
            Self::Delegate { .. } => "delegate",
            Self::Lookup { .. } => "lookup",
        }
    }
}

fn unwatched(attendance: GateAttendance) -> bool {
    matches!(attendance, GateAttendance::Routine | GateAttendance::Unattended | GateAttendance::Peer)
}

/// `gateMode`: its own mode, or its access's legacy mode.
pub fn gate_mode(context: &GateContext) -> ApprovalMode {
    context.mode.unwrap_or(if context.access == GateAccess::Ask { ApprovalMode::Ask } else { ApprovalMode::Never })
}

/// `planActionGate`.
pub fn plan_action_gate(context: &GateContext, action: &GateAction) -> GateDecision {
    let decision = decide(context, action);
    // A routine has nobody to ask: where the gate would show a card, it refuses and reports.
    if let GateDecision::Ask { step, .. } = decision
        && context.attendance.unwrap_or(GateAttendance::Person) == GateAttendance::Routine
    {
        return GateDecision::Block { step, reason: GateBlockReason::Unattended };
    }
    decision
}

fn yes(v: Option<bool>) -> bool {
    v == Some(true)
}

fn block(step: GateStep, reason: GateBlockReason) -> GateDecision {
    GateDecision::Block { step, reason }
}

fn ask(step: GateStep, offer: GateAskOffer) -> GateDecision {
    GateDecision::Ask { step, offer }
}

fn allow(step: GateStep, via: GateAllowVia) -> GateDecision {
    GateDecision::Allow { step, via: Some(via) }
}

fn lookup(step: GateStep, lookup: GateLookup) -> GateDecision {
    GateDecision::Lookup { step, lookup }
}

/// The gate's decision before the unattended-routine rewrite.
pub fn decide(context: &GateContext, action: &GateAction) -> GateDecision {
    use GateStep as S;
    let attendance = context.attendance.unwrap_or(GateAttendance::Person);
    let unwatched = unwatched(attendance);
    let mode = gate_mode(context);
    let chosen_never = context.mode == Some(ApprovalMode::Never);
    let rule = match action.rule {
        Some(r) if chosen_never && r.behavior == RuleBehavior::HandOff && r.spending == Some(true) => {
            Some(GateRule { behavior: RuleBehavior::Ask, locked: r.locked, spending: None })
        }
        other => other,
    };
    let consequential = yes(action.consequential);
    let needs_answer =
        consequential || rule.is_some() || matches!(action.page_rule, Some(PageRule::Ask | PageRule::Unreadable));
    let mac = yes(action.mac);
    let mac_open = mac && !yes(action.granted) && !yes(action.mac_granted) && !chosen_never;

    // 1. Block.
    if context.hook == Some(HookVerdict::Deny) {
        return block(S::Block, GateBlockReason::Hook);
    }
    if action.page_rule == Some(PageRule::Block) {
        return block(S::Block, GateBlockReason::Rule);
    }
    if yes(action.stale) {
        return block(S::Block, GateBlockReason::Stale);
    }
    if yes(action.declined_in_run) {
        return block(S::Block, GateBlockReason::Declined);
    }
    if consequential
        && context.surface != GateSurface::Workspace
        && matches!(context.access, GateAccess::ReadOnly | GateAccess::None)
    {
        return block(S::Block, GateBlockReason::NoAccess);
    }
    if attendance == GateAttendance::Peer && needs_answer && rule.map(|r| r.behavior) != Some(RuleBehavior::HandOff) {
        return block(S::Block, GateBlockReason::Peer);
    }

    // 2. Money.
    if rule.map(|r| r.behavior) == Some(RuleBehavior::HandOff) {
        if unwatched || attendance == GateAttendance::BotMessage {
            return block(S::Money, GateBlockReason::NeedsPerson);
        }
        return GateDecision::HandOff { step: S::Money };
    }

    // 3. Explicit-only.
    if let Some(to) = action.delegate {
        return GateDecision::Delegate { step: S::ExplicitOnly, to };
    }
    if yes(action.explicit_only)
        || context.hook == Some(HookVerdict::Ask)
        || action.page_rule == Some(PageRule::Unreadable)
    {
        return ask(S::ExplicitOnly, GateAskOffer::Once);
    }

    // 4. Never ask and run-scoped pre-approvals.
    if needs_answer && !mac_open {
        if mode == ApprovalMode::Never && (rule.is_none() || context.mode.is_some()) {
            return allow(
                S::NeverAsk,
                if context.mode.is_none() { GateAllowVia::FullAccess } else { GateAllowVia::NeverAsk },
            );
        }
        if yes(context.routine_go_ahead) && attendance == GateAttendance::Routine {
            return allow(S::NeverAsk, GateAllowVia::RoutineGoAhead);
        }
    }
    if mode == ApprovalMode::Never && yes(action.new_destination) && !mac_open && !needs_answer {
        return allow(S::NeverAsk, GateAllowVia::NeverAsk);
    }
    if needs_answer && yes(action.plan_available) {
        match action.plan {
            None => return lookup(S::NeverAsk, GateLookup::Plan),
            Some(PlanCover::Covered) => return allow(S::NeverAsk, GateAllowVia::Plan),
            Some(PlanCover::NotCovered) => {}
        }
    }

    // 5. A rule asks first.
    if rule.map(|r| r.behavior) == Some(RuleBehavior::Ask) {
        if !consequential && unwatched {
            return block(S::AskRule, GateBlockReason::UnattendedRule);
        }
        return ask(S::AskRule, GateAskOffer::Rule);
    }
    if action.page_rule == Some(PageRule::Ask) && (mode != ApprovalMode::Never || context.mode.is_none()) {
        if !consequential && unwatched {
            return block(S::AskRule, GateBlockReason::UnattendedRule);
        }
        return ask(S::AskRule, GateAskOffer::Once);
    }

    if yes(action.exempt) {
        return allow(S::Exempt, GateAllowVia::Exempt);
    }

    // 6. New destination.
    if yes(action.new_destination)
        && !mac_open
        && let Some(judged) = judge_step(context, action, mode, S::NewDestination)
    {
        return judged;
    }

    // 7. Always allow.
    if yes(action.granted) {
        return allow(S::AlwaysAllow, GateAllowVia::Grant);
    }
    if action.page_rule == Some(PageRule::Allow) && !mac {
        return allow(S::AlwaysAllow, GateAllowVia::Rule);
    }
    if mac && yes(action.mac_granted) {
        return allow(S::AlwaysAllow, GateAllowVia::Grant);
    }
    if consequential && yes(action.rememberable) {
        if context.hook == Some(HookVerdict::Allow) {
            return allow(S::AlwaysAllow, GateAllowVia::HookAllow);
        }
        match action.remembered {
            None => return lookup(S::AlwaysAllow, GateLookup::Remembered),
            Some(Remembered::None) => {}
            Some(_) => return allow(S::AlwaysAllow, GateAllowVia::Remembered),
        }
    }
    if consequential && yes(action.allow_list_available) {
        match action.allow_list {
            None => return lookup(S::AlwaysAllow, GateLookup::AllowList),
            Some(AllowListMatch::Match) => return allow(S::AlwaysAllow, GateAllowVia::AllowList),
            Some(AllowListMatch::NoMatch) => {}
        }
    }

    // 8. Consequential.
    if consequential {
        if !mac && let Some(judged) = judge_step(context, action, mode, S::Consequential) {
            return judged;
        }
        let offer = if mac && action.mac_class.is_some() {
            GateAskOffer::Mac
        } else if yes(action.rememberable) {
            GateAskOffer::WorkspaceScopes
        } else if yes(action.allow_list_available) {
            GateAskOffer::BotRemember
        } else {
            GateAskOffer::Once
        };
        return ask(S::Consequential, offer);
    }
    if yes(action.new_destination) && mac_open {
        return ask(S::NewDestination, GateAskOffer::Once);
    }

    // 9. Otherwise allow.
    GateDecision::Allow { step: S::Default, via: None }
}

/// Steps 6 and 8 in Auto: a judge's pass allows; otherwise a new destination asks and a
/// consequential call falls through to its card. Fails closed.
fn judge_step(context: &GateContext, action: &GateAction, mode: ApprovalMode, step: GateStep) -> Option<GateDecision> {
    if mode == ApprovalMode::Auto && context.judge == Some(true) {
        match action.judge {
            None => return Some(lookup(step, GateLookup::Judge)),
            Some(JudgeVerdict::Pass) => return Some(allow(step, GateAllowVia::Judge)),
            Some(JudgeVerdict::Defer) => {}
        }
    }
    (step == GateStep::NewDestination).then(|| ask(step, GateAskOffer::Once))
}
