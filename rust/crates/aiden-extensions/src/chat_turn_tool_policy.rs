//! Port of `main/services/chat-turn-tool-policy.ts`: which tools a workspace chat declares,
//! and which calls a given turn refuses in `beforeToolCall` while keeping the tool declaration
//! list stable across turns (prompt prefix stability).

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use aiden_json::Value;

/// Tool name constants matching TS.
pub const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
/// `check_back`.
pub const CHECK_BACK_TOOL_NAME: &str = "check_back";
/// `child_chats`.
pub const CHILD_CHATS_TOOL_NAME: &str = "child_chats";
/// `workspace_artifact`.
pub const WORKSPACE_ARTIFACT_TOOL_NAME: &str = "workspace_artifact";
/// `computer_use`.
pub const COMPUTER_USE_TOOL_NAME: &str = "computer_use";
/// `form_fill`.
pub const FORM_FILL_TOOL_NAME: &str = "form_fill";
/// `hooks`.
pub const HOOKS_TOOL_NAME: &str = "hooks";
/// `todo`.
pub const TODO_TOOL_NAME: &str = "todo";
/// `advisor`.
pub const ADVISOR_TOOL_NAME: &str = "advisor";
/// `propose_goal`.
pub const PROPOSE_GOAL_TOOL_NAME: &str = "propose_goal";
/// `subagent`.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";
/// `render_artifact`.
pub const RENDER_ARTIFACT_TOOL_NAME: &str = "render_artifact";
/// `render_ui`.
pub const RENDER_UI_TOOL_NAME: &str = "render_ui";
/// `preview_visual`.
pub const PREVIEW_VISUAL_TOOL_NAME: &str = "preview_visual";

/// `preloadedVisualToolNames`: the on-demand visual tools declared from the start on `/visualize`,
/// design canvas, or ACP harness turns.
pub fn preloaded_visual_tool_names(
    visualize: bool,
    design_canvas: bool,
    agent_harness: bool,
) -> &'static [&'static str] {
    if visualize || design_canvas || agent_harness {
        &aiden_genui_core::generative_ui::VISUAL_TOOL_NAMES_WITH_GUIDE
    } else {
        &[]
    }
}

/// `InlineVisualsMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineVisualsMode {
    /// `"automatic"`.
    Automatic,
    /// `"on_request"`.
    OnRequest,
}

/// The chat's own surface: fixed for every turn of the chat (`ChatToolSurface`).
#[derive(Debug, Clone, Default)]
pub struct ChatToolSurface {
    /// Usage source (e.g. `"chat"`, `"schedule"`).
    pub usage_source: Option<String>,
    /// Interaction surface (e.g. `"telegram"`).
    pub interaction_surface: Option<String>,
    /// Bot chat.
    pub bot: bool,
    /// Assistant mode.
    pub assistant: bool,
    /// Harness provider.
    pub harness_provider: bool,
    /// Excluded tool names.
    pub excluded_tool_names: BTreeSet<String>,
}

/// Who and what this one turn serves (`ChatTurnAudience`).
#[derive(Debug, Clone, Default)]
pub struct ChatTurnAudience {
    /// Nobody is watching: an unattended follow-up.
    pub unattended: bool,
    /// A phone or paired Mac sent the turn and sees its results.
    pub remote_audience: bool,
    /// The paired device that sent the turn cannot answer a question prompt.
    pub question_prompts_unavailable: bool,
    /// Inline visuals mode.
    pub inline_visuals: Option<InlineVisualsMode>,
    /// The person used `/visualize` in this turn.
    pub visualize: bool,
    /// Main started this workspace chat turn and no window owns it.
    pub windowless: bool,
    /// A windowless turn answering the person's own queued message.
    pub answers_person: bool,
    /// Window-dependent tools declared from runtime sources (read live on each call).
    pub window_only_tool_names: Option<Arc<RwLock<BTreeSet<String>>>>,
    /// A round of a goal the person started.
    pub goal_round: bool,
    /// A lead chat sent this turn into a chat it started.
    pub lead_chat_turn: bool,
    /// A scheduled task's run (schedule, trigger, or Run now).
    pub scheduled_run: bool,
    /// Granted workflow id for a workflow resume turn.
    pub workflow_resume_grant: Option<String>,
}

/// What a generation's execution options say about who the turn serves (`ChatTurnAudienceOptions`).
#[derive(Debug, Clone, Default)]
pub struct ChatTurnAudienceOptions {
    /// Unattended follow-up.
    pub unattended: bool,
    /// `"remote"` when from a paired device.
    pub visual_audience: Option<String>,
    /// Paired device cannot show question prompts.
    pub question_prompts_unavailable: bool,
    /// Windowless chat turn.
    pub windowless: bool,
    /// Answers the person's own queued message.
    pub answers_person: bool,
    /// Goal round.
    pub goal_round: bool,
    /// Lead chat turn.
    pub lead_chat_turn: bool,
    /// Scheduled run.
    pub scheduled_run: bool,
    /// Workflow resume grant.
    pub workflow_resume_grant: Option<String>,
}

/// What the turn's own parameters say about inline visuals (`ChatTurnAudienceParams`).
#[derive(Debug, Clone, Default)]
pub struct ChatTurnAudienceParams {
    /// Inline visuals mode.
    pub inline_visuals: Option<InlineVisualsMode>,
    /// `/visualize` used in this turn.
    pub visualize: bool,
}

/// Minimal message projection for [`screened_prompt_answers_person`].
#[derive(Debug, Clone)]
pub struct ScreenedMessage {
    /// Message id.
    pub id: String,
    /// Role (`"user"`, `"assistant"`, etc.).
    pub role: String,
    /// Whether this message is a host notice.
    pub has_notice: bool,
}

/// `screenedPromptAnswersPerson`.
pub fn screened_prompt_answers_person(messages: &[ScreenedMessage], screened_message_id: Option<&str>) -> bool {
    let Some(target) = screened_message_id else {
        return false;
    };
    messages.iter().any(|m| m.id == target && m.role == "user" && !m.has_notice)
}

/// `chatTurnAudienceFor`.
pub fn chat_turn_audience_for(options: &ChatTurnAudienceOptions, params: &ChatTurnAudienceParams) -> ChatTurnAudience {
    ChatTurnAudience {
        unattended: options.unattended,
        remote_audience: options.visual_audience.as_deref() == Some("remote"),
        question_prompts_unavailable: options.question_prompts_unavailable,
        inline_visuals: params.inline_visuals,
        visualize: params.visualize,
        windowless: options.windowless,
        answers_person: options.windowless && options.answers_person && !options.unattended,
        window_only_tool_names: None,
        goal_round: options.goal_round,
        lead_chat_turn: options.lead_chat_turn,
        scheduled_run: options.scheduled_run,
        workflow_resume_grant: options.workflow_resume_grant.clone(),
    }
}

/// Who started a turn, as the client sees its owner (`ChatTurnOwnerScope`).
#[derive(Debug, Clone, Default)]
pub struct ChatTurnOwnerScope {
    /// A desktop window on this computer owns the turn.
    pub window: bool,
    /// A paired phone or Mac sent the turn.
    pub remote: bool,
    /// Usage source.
    pub usage_source: Option<String>,
    /// Interaction surface.
    pub interaction_surface: Option<String>,
    /// Assistant mode.
    pub assistant_mode: bool,
    /// Bot chat.
    pub bot_bound: bool,
}

/// `windowlessChatTurn`.
pub fn windowless_chat_turn(scope: &ChatTurnOwnerScope) -> bool {
    !scope.window
        && !scope.remote
        && scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && !scope.assistant_mode
        && !scope.bot_bound
}

/// `declaresWindowTools`.
pub fn declares_window_tools(scope: &ChatTurnOwnerScope) -> bool {
    scope.window || windowless_chat_turn(scope)
}

/// `declaresAppTools`.
pub fn declares_app_tools(scope: &ChatTurnOwnerScope, attended_assistant: bool, scheduling_allowed: bool) -> bool {
    !scope.bot_bound
        && (!scope.assistant_mode || attended_assistant)
        && scope.interaction_surface.as_deref() != Some("telegram")
        && scheduling_allowed
        && (declares_window_tools(scope) || scope.remote)
}

const WINDOW_TOOL_NAMES: &[&str] = &[
    COMPUTER_USE_TOOL_NAME,
    FORM_FILL_TOOL_NAME,
    HOOKS_TOOL_NAME,
    ASK_USER_QUESTION_TOOL_NAME,
    TODO_TOOL_NAME,
    ADVISOR_TOOL_NAME,
];

/// `approvalAllowableAwayFromOwner`.
pub fn approval_allowable_away_from_owner(tool_name: &str) -> bool {
    !matches!(tool_name, "classify" | "generate_image")
}

/// A per-turn refusal callback (`TurnToolRefusal`).
pub type TurnToolRefusal = Arc<dyn Fn(&str, &Value) -> Option<String> + Send + Sync>;

/// `firstTurnToolRefusal`: reads the shared refusal list on each call so refusals added later
/// still apply.
pub fn first_turn_tool_refusal(refusals: Arc<RwLock<Vec<TurnToolRefusal>>>) -> TurnToolRefusal {
    Arc::new(move |name: &str, args: &Value| {
        let list = refusals.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for refusal in list.iter() {
            if let Some(reason) = refusal(name, args) {
                return Some(reason);
            }
        }
        None
    })
}

/// `ChildChatsOfferInput`.
#[derive(Debug, Clone, Default)]
pub struct ChildChatsOfferInput {
    /// Follow-through available.
    pub follow_through_available: bool,
    /// Temporary Quick Chat.
    pub temporary: bool,
    /// In a workspace.
    pub workspace: bool,
    /// `None` = unreadable; `Some(true)` = started by another chat; `Some(false)` = root chat.
    pub lineage_started_by: Option<bool>,
    /// Settings -> Chats keeps the feature on.
    pub enabled: bool,
    /// Host supports it.
    pub host_supports: bool,
    /// Excluded tool names.
    pub excluded_tool_names: BTreeSet<String>,
}

/// `offersChildChats`.
pub fn offers_child_chats(input: &ChildChatsOfferInput) -> bool {
    input.follow_through_available
        && !input.temporary
        && input.workspace
        && input.lineage_started_by == Some(false)
        && input.enabled
        && input.host_supports
        && !input.excluded_tool_names.contains(CHILD_CHATS_TOOL_NAME)
}

/// `refusedForWantOfWindow`.
pub fn refused_for_want_of_window(turn: &ChatTurnAudience, name: &str) -> bool {
    if !turn.windowless {
        return false;
    }
    if WINDOW_TOOL_NAMES.contains(&name) {
        return true;
    }
    if let Some(set) = &turn.window_only_tool_names
        && set.read().unwrap_or_else(std::sync::PoisonError::into_inner).contains(name)
    {
        return true;
    }
    turn.goal_round && !approval_allowable_away_from_owner(name)
}

fn runs_workspace_chat_hooks(surface: &ChatToolSurface) -> bool {
    surface.usage_source.as_deref() == Some("chat")
        && surface.interaction_surface.as_deref() != Some("telegram")
        && !surface.bot
        && !surface.assistant
        && !surface.harness_provider
}

/// `ChatToolOffers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatToolOffers {
    /// Whether `hooks` is declared.
    pub hooks: bool,
}

/// `chatToolOffers`.
pub fn chat_tool_offers(surface: &ChatToolSurface) -> ChatToolOffers {
    ChatToolOffers {
        hooks: runs_workspace_chat_hooks(surface) && !surface.excluded_tool_names.contains(HOOKS_TOOL_NAME),
    }
}

/// `hooksToolUnavailableReason`.
pub fn hooks_tool_unavailable_reason(name: &str, unattended: bool, remote_audience: bool) -> Option<String> {
    if name != HOOKS_TOOL_NAME {
        return None;
    }
    if unattended {
        return Some(format!(
            "{HOOKS_TOOL_NAME} is not available in this turn: nobody is watching this follow-up to approve a hook. Mention the hook in your reply instead."
        ));
    }
    if remote_audience {
        return Some(format!(
            "{HOOKS_TOOL_NAME} is not available in this turn: the request came from a paired device, and hooks are approved only on this computer. Ask the person to open the chat here."
        ));
    }
    None
}

/// `generativeUiUnavailableReason`.
pub fn generative_ui_unavailable_reason(name: &str, on_request: bool, visualize: bool) -> Option<String> {
    if !on_request
        || visualize
        || !matches!(name, RENDER_ARTIFACT_TOOL_NAME | RENDER_UI_TOOL_NAME | PREVIEW_VISUAL_TOOL_NAME)
    {
        return None;
    }
    Some(format!(
        "{name} is not available in this turn: inline visuals are set to On request and this message did not use /visualize. Answer in text; the person can send /visualize to ask for a visual."
    ))
}

/// `chatTurnToolRefusal`: name-only refusal reason, or `None`.
pub fn chat_turn_tool_refusal_reason(
    _surface: &ChatToolSurface,
    turn: &ChatTurnAudience,
    name: &str,
) -> Option<String> {
    if let Some(reason) = hooks_tool_unavailable_reason(name, turn.unattended, turn.remote_audience) {
        return Some(reason);
    }
    if turn.unattended && matches!(name, COMPUTER_USE_TOOL_NAME | FORM_FILL_TOOL_NAME) {
        return Some(format!(
            "{name} is not available in this turn: nobody is watching this follow-up to grant Computer Use. Describe what you would do on screen instead."
        ));
    }
    if turn.remote_audience && matches!(name, COMPUTER_USE_TOOL_NAME | FORM_FILL_TOOL_NAME) {
        return Some(format!(
            "{name} is not available in this turn: the request came from a paired device, and Computer Use is granted only on this computer. Describe what you would do on screen instead."
        ));
    }
    if turn.question_prompts_unavailable && name == ASK_USER_QUESTION_TOOL_NAME {
        return Some(format!(
            "{ASK_USER_QUESTION_TOOL_NAME} is not available in this turn: the paired device that sent it cannot show question prompts. Ask your question in your reply instead."
        ));
    }
    if refused_for_want_of_window(turn, name) {
        if turn.goal_round {
            return Some(format!(
                "{name} is not available in this round: the chat isn't open on screen, and this tool needs the chat's own window. Say in your reply what you would do with it; the next round can use it once the person opens the chat and presses Continue here."
            ));
        }
        return Some(format!(
            "{name} is not available in this turn: Aiden started this turn itself and no window owns it, and this tool needs the chat's own window. Say in your reply what you would do with it."
        ));
    }
    if turn.remote_audience && name == WORKSPACE_ARTIFACT_TOOL_NAME {
        return Some(format!(
            "{WORKSPACE_ARTIFACT_TOOL_NAME} is not available in this turn: the request came from a paired device, which cannot show workspace artifacts. Open the chat on this computer to create, refresh or run one."
        ));
    }
    generative_ui_unavailable_reason(name, turn.inline_visuals == Some(InlineVisualsMode::OnRequest), turn.visualize)
}

/// `chatTurnToolRefusal` as a [`TurnToolRefusal`] closure.
pub fn chat_turn_tool_refusal(surface: ChatToolSurface, turn: ChatTurnAudience) -> TurnToolRefusal {
    Arc::new(move |name: &str, _args: &Value| chat_turn_tool_refusal_reason(&surface, &turn, name))
}

/// `aidenStartedTurn`.
pub fn aiden_started_turn(turn: &ChatTurnAudience) -> bool {
    turn.unattended
        || (turn.windowless && !turn.answers_person)
        || turn.goal_round
        || turn.lead_chat_turn
        || turn.scheduled_run
}

/// `personWroteChatTurn`.
pub fn person_wrote_chat_turn(usage_source: Option<&str>, turn: &ChatTurnAudience) -> bool {
    matches!(usage_source, None | Some("chat")) && !aiden_started_turn(turn)
}

fn subagent_background_enabled() -> bool {
    aiden_core::EnvSnapshot::capture(["AIDEN_SUBAGENT_BACKGROUND_ENABLED"]).get("AIDEN_SUBAGENT_BACKGROUND_ENABLED")
        != Some("0")
}

fn capabilities_write(value: Option<&Value>) -> bool {
    let Some(Value::Object(caps)) = value else {
        return false;
    };
    let mutations = caps.get("mcpMutations").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    caps.get("workspaceWrite").and_then(Value::as_bool) == Some(true)
        || caps.get("shell").and_then(Value::as_bool) == Some(true)
        || caps.get("delegate").and_then(Value::as_bool) == Some(true)
        || mutations
}

fn is_read_or_control_subagent_action(action: Option<&str>) -> bool {
    matches!(action, Some("list" | "status" | "wait" | "stop" | "steer"))
}

fn is_background_launch_subagent_action(action: Option<&str>) -> bool {
    matches!(action, Some("retry" | "resume" | "detach"))
}

/// `subagentCallMayWrite`.
pub fn subagent_call_may_write(args: &aiden_json::Object) -> bool {
    let action = args.get("action").and_then(Value::as_str);
    if is_read_or_control_subagent_action(action) {
        return false;
    }
    if is_background_launch_subagent_action(action) {
        return true;
    }
    if capabilities_write(args.get("capabilities")) {
        return true;
    }
    let Some(tasks) = args.get("tasks").and_then(Value::as_array) else {
        return false;
    };
    tasks.iter().any(|entry| {
        let Some(task) = entry.as_object() else {
            return false;
        };
        let role = task.get("role").and_then(Value::as_str);
        !matches!(role, Some("scout" | "planner" | "reviewer")) || capabilities_write(task.get("capabilities"))
    })
}

/// `subagentCallLaunchesBackground`.
pub fn subagent_call_launches_background(args: &aiden_json::Object) -> bool {
    subagent_call_launches_background_with(args, subagent_background_enabled())
}

/// Testable variant of [`subagent_call_launches_background`] with explicit `background_enabled`.
pub fn subagent_call_launches_background_with(args: &aiden_json::Object, background_enabled: bool) -> bool {
    let action = args.get("action").and_then(Value::as_str);
    if is_read_or_control_subagent_action(action) {
        return false;
    }
    if is_background_launch_subagent_action(action) {
        return true;
    }
    if args.get("action").is_some() && action != Some("run") {
        return true;
    }
    match args.get("execution").and_then(Value::as_str) {
        Some("foreground") => false,
        Some("background") => true,
        _ => background_enabled,
    }
}

/// One `(tool, arguments)` refusal rule (`TurnArgsRefusalRule`).
pub struct TurnArgsRefusalRule {
    /// Tool name.
    pub tool: &'static str,
    /// Which turns this rule applies to.
    pub turns: fn(&ChatTurnAudience) -> bool,
    /// Which arguments this rule refuses.
    pub args: Arc<dyn Fn(&aiden_json::Object) -> bool + Send + Sync>,
    /// Model-facing refusal reason.
    pub reason: String,
}

/// Matches a call whose `key` argument equals one of `values` (`argIs`).
pub fn arg_is(key: &'static str, values: Vec<Value>) -> Arc<dyn Fn(&aiden_json::Object) -> bool + Send + Sync> {
    Arc::new(move |args: &aiden_json::Object| args.get(key).is_some_and(|v| values.contains(v)))
}

fn resumes_granted_workflow(turn: &ChatTurnAudience, name: &str, args: &aiden_json::Object) -> bool {
    let Some(grant) = &turn.workflow_resume_grant else {
        return false;
    };
    name == SUBAGENT_TOOL_NAME
        && args.get("action").and_then(Value::as_str) == Some("resume_workflow")
        && args.get("workflowId").and_then(Value::as_str) == Some(grant.as_str())
        && args.len() == 2
}

/// Default `TURN_ARGS_REFUSAL_RULES`.
pub fn default_turn_args_refusal_rules(background_enabled: bool) -> Vec<TurnArgsRefusalRule> {
    vec![
        TurnArgsRefusalRule {
            tool: PROPOSE_GOAL_TOOL_NAME,
            turns: |turn| aiden_started_turn(turn) || turn.remote_audience,
            args: Arc::new(|_| true),
            reason: format!(
                "{PROPOSE_GOAL_TOOL_NAME} is not available in this turn: Aiden started it (a keep-going round or a follow-up), or a paired device sent it, and a goal is suggested only to the person at this computer. Carry on with the work; say in your reply if you think a goal would help."
            ),
        },
        TurnArgsRefusalRule {
            tool: CHECK_BACK_TOOL_NAME,
            turns: aiden_started_turn,
            args: arg_is("action", vec![Value::String("set".into())]),
            reason: format!(
                "{CHECK_BACK_TOOL_NAME} cannot set a check-back in this turn: Aiden started it, not the person, and a check-back set here could chain into another. Finish what you can now, or say in your reply what is still left to check. list and cancel still work."
            ),
        },
        TurnArgsRefusalRule {
            tool: SUBAGENT_TOOL_NAME,
            turns: |turn| turn.unattended,
            args: Arc::new(|args| !is_read_or_control_subagent_action(args.get("action").and_then(Value::as_str))),
            reason: format!(
                "{SUBAGENT_TOOL_NAME} cannot launch, retry, resume, or detach helpers in an unattended follow-up turn: nobody is watching to approve or break wakeup loops. list, status, wait, stop, and steer still work on existing helpers; do the remaining work yourself or report what is left."
            ),
        },
        TurnArgsRefusalRule {
            tool: SUBAGENT_TOOL_NAME,
            turns: |turn| turn.goal_round,
            args: Arc::new(subagent_call_may_write),
            reason: format!(
                "{SUBAGENT_TOOL_NAME} can only run read-only helpers in a keep-going round: scout, planner or reviewer, without workspace writes, shell, mutating connectors or nesting. Make the change yourself in this round, or delegate only the reading."
            ),
        },
        TurnArgsRefusalRule {
            tool: SUBAGENT_TOOL_NAME,
            turns: aiden_started_turn,
            args: Arc::new(move |args| subagent_call_launches_background_with(args, background_enabled)),
            reason: format!(
                "{SUBAGENT_TOOL_NAME} cannot launch background helpers (or retry, resume, or detach into the background) in a turn Aiden started, to prevent wakeup loops. Pass execution: \"foreground\" for bounded synchronous read-only helpers when allowed, or use list, status, wait, stop, and steer on existing helpers."
            ),
        },
        TurnArgsRefusalRule {
            tool: CHILD_CHATS_TOOL_NAME,
            turns: aiden_started_turn,
            args: arg_is("action", vec![Value::String("start".into())]),
            reason: format!(
                "{CHILD_CHATS_TOOL_NAME} cannot start chats in this turn: starting chats needs the person here, and Aiden started this turn. list, read, wait, send and stop still work; say in your reply what you would start."
            ),
        },
    ]
}

/// `chatTurnArgsToolRefusal` with explicit rules.
pub fn chat_turn_args_tool_refusal_with_rules(
    turn: ChatTurnAudience,
    rules: Vec<TurnArgsRefusalRule>,
) -> TurnToolRefusal {
    Arc::new(move |name: &str, args: &Value| {
        let empty = aiden_json::Object::new();
        let values = args.as_object().unwrap_or(&empty);
        if resumes_granted_workflow(&turn, name, values) {
            return None;
        }
        for rule in &rules {
            if rule.tool == name && (rule.turns)(&turn) && (rule.args)(values) {
                return Some(rule.reason.clone());
            }
        }
        None
    })
}

/// `chatTurnArgsToolRefusal` with the default rules.
pub fn chat_turn_args_tool_refusal(turn: ChatTurnAudience) -> TurnToolRefusal {
    chat_turn_args_tool_refusal_with_rules(turn, default_turn_args_refusal_rules(subagent_background_enabled()))
}
