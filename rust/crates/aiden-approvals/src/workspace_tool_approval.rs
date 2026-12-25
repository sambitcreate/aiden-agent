//! Ports main/services/approval-gate/workspace-tool-approval.ts
//!
//! A workspace chat's tool call through the approval gate, from the facts the
//! generation has gathered at the point it decides. The caller keeps every
//! side effect (hooks, reviews, remembered reads, the card); this only decides.

use std::collections::BTreeSet;

use aiden_json::Value;

use crate::app_tool_classes::{AIDEN_GIT_TOOL_NAME, AppToolApproval, TERMINAL_PANEL_TOOL_NAME, app_tool_approval};
use crate::approval_mode::{ApprovalMode, MacGrantClass};
use crate::approval_rules::approval_rule_host_of;
use crate::gate::{
    Delegate, GateAccess, GateAction, GateAllowVia, GateAskOffer, GateBlockReason, GateContext, GateDecision,
    GateLookup, GateSurface, HookVerdict, JudgeVerdict, PageRule, Remembered, plan_action_gate,
};
use crate::rules::{ToolApprovalRuleTarget, WorkspaceApprovalIdentity, tool_approval_rule_target};
use crate::tool_classes::{ConnectorToolEffect, DISCLOSURE_TOOL_NAMES, connector_tool_effect, mac_tool_class};

/// Aiden's own name for the tool that drives the Mac's screen.
pub const WORKSPACE_COMPUTER_USE_TOOL: &str = "computer_use";
/// Form Fill.
pub const WORKSPACE_FORM_FILL_TOOL: &str = "form_fill";
const DEVICE_SCREENSHOT_TOOL: &str = "device_screenshot";
const GENERATE_IMAGE_TOOL: &str = "generate_image";
const WRITE_FILE_TOOL: &str = "write_file";

/// `APPROVAL_TOOL_NAMES` (coding-tools.ts).
pub const APPROVAL_TOOL_NAMES: [&str; 3] = ["write_file", "edit_file", "run_command"];
/// `BROWSER_MUTATION_TOOL_NAMES` (browser-tools.ts).
pub const BROWSER_MUTATION_TOOL_NAMES: [&str; 5] =
    ["browser_click", "browser_type", "browser_press", "browser_scroll", "browser_evaluate"];
const DEVICE_APPROVAL_TOOL_NAMES: [&str; 2] = ["device_open", "device_close"];
const BACKGROUND_JOB_TOOL_NAME: &str = "background_job";
const CHILD_CHATS_TOOL_NAME: &str = "child_chats";
const REMEMBER_MEMORY_TOOL_NAME: &str = "remember_fact";
const FORGET_MEMORY_TOOL_NAME: &str = "forget_fact";
const SCHEDULE_TOOL_NAME: &str = "schedule_task";
const EDIT_AUTOMATION_TOOL_NAME: &str = "edit_automation";
const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";

/// `REVIEWED_CARDLESS_TOOLS`: tools whose calls skip the per-call card after a review, each with why.
pub const REVIEWED_CARDLESS_TOOLS: [(&str, &str); 1] = [(
    "design_app",
    "design-mode dev-server control and design app scaffolding: per-call approval skipped after workspace consent; main's own card asks before any start or scaffold",
)];

fn action_of(args: &Value) -> Option<&str> {
    args.as_object()?.get("action")?.as_str()
}

/// `deviceToolRequiresApproval`.
pub fn device_tool_requires_approval(name: &str, args: &Value) -> bool {
    if DEVICE_APPROVAL_TOOL_NAMES.contains(&name) {
        return true;
    }
    name == DEVICE_SCREENSHOT_TOOL && args.as_object().is_some_and(|o| o.get("saveTo").is_some())
}

/// `backgroundJobRequiresApproval`.
pub fn background_job_requires_approval(tool_name: &str, args: &Value) -> bool {
    tool_name == BACKGROUND_JOB_TOOL_NAME && action_of(args) == Some("start")
}

/// `childChatsRequiresApproval`.
pub fn child_chats_requires_approval(tool_name: &str, args: &Value) -> bool {
    tool_name == CHILD_CHATS_TOOL_NAME && action_of(args) == Some("start")
}

/// `scheduleToolRequiresApproval`.
pub fn schedule_tool_requires_approval(args: &Value) -> bool {
    action_of(args) != Some("list")
}

/// `fileWriteRuleTool`: write_file for a generate_image call that keeps its image as a file.
pub fn file_write_rule_tool(tool_name: &str, args: &Value) -> Option<&'static str> {
    let saves = tool_name == GENERATE_IMAGE_TOOL
        && args.as_object().and_then(|o| o.get("savePath")).is_some_and(|v| v.as_str().is_some());
    saves.then_some(WRITE_FILE_TOOL)
}

/// The tool whose Settings → Approvals rule also covers this call (`terminalPanelRequiresApproval`
/// in `llm-client.ts`): Block or Ask on `run_command` holds for the Terminal panel's shells too.
pub fn shell_rule_tool(tool_name: &str, args: &Value) -> Option<&'static str> {
    (tool_name == TERMINAL_PANEL_TOOL_NAME && app_tool_approval(tool_name, args).is_some()).then_some("run_command")
}

fn page_rule_rank(rule: PageRule) -> u8 {
    match rule {
        PageRule::Allow => 1,
        PageRule::Ask => 2,
        PageRule::Unreadable => 3,
        PageRule::Block => 4,
    }
}

/// `stricterPageRule`: the other rule may only make the call stricter.
pub fn stricter_page_rule(own: Option<PageRule>, also: Option<PageRule>) -> Option<PageRule> {
    match also {
        None | Some(PageRule::Allow) => own,
        Some(also) => match own {
            None => Some(also),
            Some(own) if page_rule_rank(also) > page_rule_rank(own) => Some(also),
            Some(own) => Some(own),
        },
    }
}

/// A PreToolUse hook's verdict as the workspace reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceHook {
    /// Refuse.
    Block,
    /// Ask.
    Ask,
    /// Allow.
    Allow,
}

impl WorkspaceHook {
    fn verdict(self) -> HookVerdict {
        match self {
            Self::Block => HookVerdict::Deny,
            Self::Ask => HookVerdict::Ask,
            Self::Allow => HookVerdict::Allow,
        }
    }
}

/// The run's approval mode and "Allowed in this workspace" grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunModeGrants {
    /// Mode.
    pub mode: ApprovalMode,
    /// Mac grants.
    pub mac_grants: BTreeSet<MacGrantClass>,
}

/// A connector (MCP) tool: its real remote name and declared read-only hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorFacts {
    /// Remote name.
    pub remote_name: String,
    /// `readOnlyHint`.
    pub read_only_hint: Option<bool>,
}

/// `WorkspaceToolApprovalInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceToolApprovalInput {
    /// Tool name.
    pub tool_name: String,
    /// Arguments.
    pub args: Value,
    /// The generation's workspace access.
    pub permission: GateAccess,
    /// The PreToolUse hooks' verdict.
    pub hook: Option<WorkspaceHook>,
    /// A legacy Bot-bound turn.
    pub bot_bound: bool,
    /// A Bot-bound turn's mutating connection tool.
    pub bot_mutating: bool,
    /// The artifact review asked for a card.
    pub artifact_required: bool,
    /// The browser's local-file review asked for a card.
    pub browser_file_required: bool,
    /// Workspace id.
    pub workspace_id: Option<String>,
    /// Verified folder incarnation.
    pub workspace_identity: Option<WorkspaceApprovalIdentity>,
    /// A remembered approval for this exact target (`chat` or `always`).
    pub remembered: Option<Remembered>,
    /// The run's mode and grants; absent: the legacy mode of `permission`.
    pub approval: Option<RunModeGrants>,
    /// Connector facts.
    pub connector: Option<ConnectorFacts>,
    /// A new destination after outside content.
    pub new_destination: bool,
    /// This run can ask the judge.
    pub judge_available: bool,
    /// The judge's verdict, once read.
    pub judge: Option<JudgeVerdict>,
    /// Settings → Approvals' rule for this call.
    pub page_rule: Option<PageRule>,
}

impl WorkspaceToolApprovalInput {
    /// A call with only its name, arguments and access.
    pub fn new(tool_name: impl Into<String>, args: Value, permission: GateAccess) -> Self {
        Self {
            tool_name: tool_name.into(),
            args,
            permission,
            hook: None,
            bot_bound: false,
            bot_mutating: false,
            artifact_required: false,
            browser_file_required: false,
            workspace_id: None,
            workspace_identity: None,
            remembered: None,
            approval: None,
            connector: None,
            new_destination: false,
            judge_available: false,
            judge: None,
            page_rule: None,
        }
    }
}

/// Why a workspace call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceBlockReason {
    /// A hook (or a hand-off the workspace cannot do).
    Hook,
    /// A rules-page Block.
    Rule,
}

/// Why a workspace call runs, when not the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAllowVia {
    /// A remembered approval.
    Remembered,
    /// A hook's Allow.
    HookAllow,
    /// A `REVIEWED_CARDLESS_TOOLS` call.
    ReviewedException,
}

/// `WorkspaceToolApproval`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceToolApproval {
    /// Refused.
    Block {
        /// Why.
        reason: WorkspaceBlockReason,
    },
    /// Runs.
    Allow {
        /// Why, when not the default.
        via: Option<WorkspaceAllowVia>,
    },
    /// The memory policy decides.
    Memory,
    /// A card.
    Ask {
        /// The exact-target rule a remembered approval matched against.
        rule_target: Option<ToolApprovalRuleTarget>,
        /// A Mac card's grant offer.
        mac_grant: Option<MacGrantClass>,
    },
}

impl WorkspaceToolApproval {
    /// `outcome`.
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Block { .. } => "block",
            Self::Allow { .. } => "allow",
            Self::Memory => "memory",
            Self::Ask { .. } => "ask",
        }
    }

    const PLAIN_ASK: Self = Self::Ask { rule_target: None, mac_grant: None };
}

/// `WorkspaceToolApprovalDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceToolApprovalDecision {
    /// Decision.
    pub decision: WorkspaceToolApproval,
    /// The remembered-approval target to read before deciding again.
    pub reads_remembered: Option<ToolApprovalRuleTarget>,
    /// Ask the judge, then decide again.
    pub reads_judge: bool,
}

impl WorkspaceToolApprovalDecision {
    fn of(decision: WorkspaceToolApproval) -> Self {
        Self { decision, reads_remembered: None, reads_judge: false }
    }
}

/// `workspaceMacClass`: the part of the person's Mac a workspace call reaches.
pub fn workspace_mac_class(tool_name: &str, args: &Value) -> Option<MacGrantClass> {
    if APPROVAL_TOOL_NAMES.contains(&tool_name) {
        return mac_tool_class(tool_name);
    }
    if background_job_requires_approval(tool_name, args) {
        return Some(MacGrantClass::Shell);
    }
    // Git's changes can run the repository's hooks or a signing helper, so a files grant is not enough.
    // A Terminal panel session is a shell.
    if matches!(tool_name, AIDEN_GIT_TOOL_NAME | TERMINAL_PANEL_TOOL_NAME)
        && app_tool_approval(tool_name, args).is_some()
    {
        return Some(MacGrantClass::Shell);
    }
    if tool_name == DEVICE_SCREENSHOT_TOOL && device_tool_requires_approval(tool_name, args) {
        return Some(MacGrantClass::Files);
    }
    None
}

fn flag(value: bool) -> Option<bool> {
    value.then_some(true)
}

/// `workspaceGateAction`: the gate's facts for one workspace tool call.
pub fn workspace_gate_action(input: &WorkspaceToolApprovalInput) -> GateAction {
    let tool_name = input.tool_name.as_str();
    let args = &input.args;
    if tool_name == WORKSPACE_COMPUTER_USE_TOOL {
        return GateAction {
            tool_name: tool_name.to_owned(),
            mac: Some(true),
            mac_class: Some(MacGrantClass::ComputerUse),
            consequential: Some(true),
            granted: Some(true),
            ..GateAction::default()
        };
    }
    let app_tool = app_tool_approval(tool_name, args);
    let mac_class = workspace_mac_class(tool_name, args);
    let mac_granted = mac_class.is_some_and(|class| match &input.approval {
        Some(approval) => approval.mac_grants.contains(&class),
        None => input.permission != GateAccess::Ask,
    });
    let consequential = input
        .connector
        .as_ref()
        .is_some_and(|c| connector_tool_effect(&c.remote_name, c.read_only_hint) == ConnectorToolEffect::Write)
        || APPROVAL_TOOL_NAMES.contains(&tool_name)
        || BROWSER_MUTATION_TOOL_NAMES.contains(&tool_name)
        || device_tool_requires_approval(tool_name, args)
        || background_job_requires_approval(tool_name, args)
        || app_tool.is_some()
        || child_chats_requires_approval(tool_name, args);
    let explicit_only = tool_name == WORKSPACE_FORM_FILL_TOOL
        || (tool_name == SCHEDULE_TOOL_NAME && schedule_tool_requires_approval(args))
        || tool_name == EDIT_AUTOMATION_TOOL_NAME
        || app_tool == Some(AppToolApproval::Explicit)
        || DISCLOSURE_TOOL_NAMES.contains(&tool_name)
        || input.bot_mutating
        || input.artifact_required
        || input.browser_file_required;
    let memory = tool_name == REMEMBER_MEMORY_TOOL_NAME || tool_name == FORGET_MEMORY_TOOL_NAME;
    let rule_target = if !input.bot_bound && APPROVAL_TOOL_NAMES.contains(&tool_name) {
        tool_approval_rule_target(tool_name, args, input.workspace_id.as_deref(), input.workspace_identity.as_ref())
    } else {
        None
    };
    let unreadable_asks = input.page_rule == Some(PageRule::Unreadable) && tool_name != ASK_USER_QUESTION_TOOL_NAME;
    let page_rule = match input.page_rule {
        Some(PageRule::Block) => Some(PageRule::Block),
        Some(PageRule::Unreadable) if unreadable_asks => Some(PageRule::Unreadable),
        Some(rule @ (PageRule::Allow | PageRule::Ask)) if !input.bot_bound && input.approval.is_some() => Some(rule),
        _ => None,
    };
    GateAction {
        tool_name: tool_name.to_owned(),
        mac: mac_class.map(|_| true),
        mac_class,
        mac_granted: flag(mac_class.is_some() && mac_granted),
        new_destination: flag(input.new_destination),
        page_rule,
        judge: input.judge,
        consequential: flag(consequential),
        explicit_only: flag(explicit_only),
        delegate: memory.then_some(Delegate::Memory),
        rememberable: flag(rule_target.is_some()),
        remembered: if rule_target.is_some() { input.remembered } else { None },
        ..GateAction::default()
    }
}

fn context_of(input: &WorkspaceToolApprovalInput, judge: bool) -> GateContext {
    let mut context = GateContext::new(GateSurface::Workspace, input.permission);
    context.mode = input.approval.as_ref().map(|a| a.mode);
    if judge && input.judge_available {
        context.judge = Some(true);
    }
    context.hook = input.hook.map(WorkspaceHook::verdict);
    context
}

fn block_reason(reason: GateBlockReason) -> WorkspaceBlockReason {
    if reason == GateBlockReason::Rule { WorkspaceBlockReason::Rule } else { WorkspaceBlockReason::Hook }
}

fn is_reviewed_cardless(tool_name: &str) -> bool {
    REVIEWED_CARDLESS_TOOLS.iter().any(|(name, _)| *name == tool_name)
}

/// `workspaceToolApproval`: whether a workspace chat's tool call runs, asks or is refused.
pub fn workspace_tool_approval(input: &WorkspaceToolApprovalInput) -> WorkspaceToolApprovalDecision {
    if is_reviewed_cardless(&input.tool_name) {
        return reviewed_cardless_approval(input);
    }
    let context = context_of(input, true);
    let action = workspace_gate_action(input);
    let decision = plan_action_gate(&context, &action);
    let rule_target = if action.rememberable == Some(true) {
        tool_approval_rule_target(
            &input.tool_name,
            &input.args,
            input.workspace_id.as_deref(),
            input.workspace_identity.as_ref(),
        )
    } else {
        None
    };
    match decision {
        GateDecision::Block { reason, .. } => {
            WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Block { reason: block_reason(reason) })
        }
        GateDecision::Delegate { .. } => WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Memory),
        GateDecision::Lookup { lookup: GateLookup::Judge, .. } => WorkspaceToolApprovalDecision {
            decision: WorkspaceToolApproval::PLAIN_ASK,
            reads_remembered: None,
            reads_judge: true,
        },
        GateDecision::Lookup { .. } => WorkspaceToolApprovalDecision {
            decision: WorkspaceToolApproval::Ask { rule_target: rule_target.clone(), mac_grant: action.mac_class },
            reads_remembered: rule_target,
            reads_judge: false,
        },
        GateDecision::Ask { offer, .. } => {
            let scoped = offer == GateAskOffer::WorkspaceScopes || offer == GateAskOffer::Mac;
            WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Ask {
                rule_target: if scoped { rule_target } else { None },
                mac_grant: if offer == GateAskOffer::Mac { action.mac_class } else { None },
            })
        }
        GateDecision::Allow { via, .. } => WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Allow {
            via: match via {
                Some(GateAllowVia::Remembered) => Some(WorkspaceAllowVia::Remembered),
                Some(GateAllowVia::HookAllow) => Some(WorkspaceAllowVia::HookAllow),
                _ => None,
            },
        }),
        // Workspace chats have no hand-off rules; refuse rather than run.
        GateDecision::HandOff { .. } => {
            WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Block { reason: WorkspaceBlockReason::Hook })
        }
    }
}

fn reviewed_cardless_approval(input: &WorkspaceToolApprovalInput) -> WorkspaceToolApprovalDecision {
    let context = context_of(input, false);
    let page_rule = workspace_gate_action(input).page_rule;
    let action = GateAction { tool_name: input.tool_name.clone(), page_rule, ..GateAction::default() };
    match plan_action_gate(&context, &action) {
        GateDecision::Block { reason, .. } => {
            WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Block { reason: block_reason(reason) })
        }
        GateDecision::Allow { .. } => WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::Allow {
            via: Some(WorkspaceAllowVia::ReviewedException),
        }),
        _ => WorkspaceToolApprovalDecision::of(WorkspaceToolApproval::PLAIN_ASK),
    }
}

/// `workspaceAutoWouldJudge`: whether switching this Ask-mode call to Auto would hand it to the judge.
pub fn workspace_auto_would_judge(input: &WorkspaceToolApprovalInput) -> bool {
    let Some(approval) = input.approval.as_ref().filter(|a| a.mode == ApprovalMode::Ask) else { return false };
    if !input.judge_available {
        return false;
    }
    let mut call = input.clone();
    call.judge = None;
    call.remembered = None;
    call.approval = Some(RunModeGrants { mode: ApprovalMode::Auto, mac_grants: approval.mac_grants.clone() });
    workspace_tool_approval(&call).reads_judge
}

/// `workspaceRuleHost`: the `url` the call names, or, for a browser mutation,
/// the page its tab shows now. A tab that can't be read names no site.
pub fn workspace_rule_host<E>(
    tool_name: &str,
    args: &Value,
    current_tab_url: impl FnOnce() -> Result<Option<String>, E>,
) -> Option<String> {
    let named = approval_rule_host_of(args);
    if named.is_some() || !BROWSER_MUTATION_TOOL_NAMES.contains(&tool_name) {
        return named;
    }
    let url = current_tab_url().ok()??;
    let mut object = aiden_json::Object::new();
    object.insert("url", Value::from(url));
    approval_rule_host_of(&Value::from(object))
}
