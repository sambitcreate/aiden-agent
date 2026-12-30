//! Aiden hooks for desktop workspace chats (`main/services/workspace-chat-hooks.ts`).

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, AgentError, AgentMessage, AgentTool, CancelSignal, CompletedTurn,
    CustomMessage, TurnAction,
};
use aiden_agent_runtime::{RuntimeExtension, StopEvent};
use aiden_pi_ai::{Content, MessageContent};
use aiden_shared::redaction::redact_untrusted_error;
use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::aliases::{aiden_tool_input, claude_tool_input, claude_tool_name};
use crate::blocked_prompt::{
    PromptHookBlockStore, clear_prompt_hook_block, hook_blocked_field, is_hook_blocked_prompt, mark_prompt_hook_blocked,
};
use crate::config::tool_call_idempotency_key;
use crate::hook_signal::HookSignal;
use crate::merge::hook_may_rewrite_input;
use crate::types::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookPermissionDecision, HookScope,
    fence_as_data,
};

/// Stop hooks keep one person turn going at most this many times.
pub const MAX_STOP_HOOK_CONTINUATIONS: u32 = 8;

/// The Pi custom type of a turn's hook context, journaled right after the prompt it belongs to.
pub const HOOK_CONTEXT_CUSTOM_TYPE: &str = "aiden-hook-context";

/// Chats this process remembers at most for SessionStart/SessionEnd bookkeeping.
pub const MAX_TRACKED_HOOK_SESSIONS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChatHookTarget {
    pub chat_id: String,
    pub workspace_root: Option<String>,
}

/// Global, then the chat's workspace when it has a folder, then the chat.
pub fn workspace_chat_hook_scopes(target: &WorkspaceChatHookTarget) -> Vec<HookScope> {
    let mut scopes = vec![HookScope::Global];
    if let Some(ref root) = target.workspace_root {
        scopes.push(HookScope::Workspace { workspace_root: root.clone() });
    }
    scopes.push(HookScope::Chat { chat_id: target.chat_id.clone() });
    scopes
}

/// Hooks run in the chat's folder, or `home_dir` for a folderless chat.
pub fn workspace_chat_hook_cwd(target: &WorkspaceChatHookTarget, home_dir: &str) -> String {
    target.workspace_root.clone().unwrap_or_else(|| home_dir.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreToolUseHookResult {
    None,
    Block { reason: String },
    Ask { reason: String },
    Allow,
}

fn hooks_label(outcome: &HookOutcome, noun: &str) -> String {
    if outcome.ran_hooks.is_empty() { format!("a {noun}") } else { format!("{noun} {}", outcome.ran_hooks.join(", ")) }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn model_reason(outcome: &HookOutcome, fallback: &str) -> String {
    let text = outcome.reason_for_model.as_deref().or(outcome.reason.as_deref()).unwrap_or("").trim();
    if text.is_empty() { fallback.to_owned() } else { text.to_owned() }
}

/// Text the person should see after any hook event: hook messages and Aiden's notices.
pub fn hook_notice_lines(outcome: Option<&HookOutcome>) -> Vec<String> {
    let Some(outcome) = outcome else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if let Some(ref messages) = outcome.system_messages {
        let prefix = capitalized(&hooks_label(outcome, "hook"));
        for msg in messages {
            lines.push(format!("{prefix}: {msg}"));
        }
    }
    if let Some(ref notices) = outcome.notices {
        lines.extend(notices.iter().cloned());
    }
    lines
}

/// What the person sees when a hook's `continue: false` ends the turn.
pub fn hook_stop_message(outcome: &HookOutcome) -> String {
    let reason = outcome.stop_reason.as_deref().unwrap_or("").trim();
    if reason.is_empty() {
        format!("Stopped by {}.", hooks_label(outcome, "hook"))
    } else {
        format!("Stopped by {}: {reason}", hooks_label(outcome, "hook"))
    }
}

/// Whether a hook could match when Aiden can't ask.
pub const fn hook_check_failed(event: HookEvent) -> bool {
    matches!(event, HookEvent::PreToolUse)
}

/// The answer when the dispatcher itself fails.
pub fn hook_dispatch_failure(event: HookEvent, error: &str) -> Option<HookOutcome> {
    if event != HookEvent::PreToolUse {
        return None;
    }
    let reason = format!("Aiden could not run your hooks, so it blocked this tool call: {error}");
    Some(HookOutcome {
        ran_hooks: Vec::new(),
        decision: Some(HookPermissionDecision::Deny),
        reason_for_model: Some(fence_as_data("Hook result", &reason)),
        notices: Some(vec![format!("{reason}.")]),
        reason: Some(reason),
        ..HookOutcome::default()
    })
}

/// What the person sees when a `UserPromptSubmit` hook refuses the prompt.
pub fn prompt_blocked_message(outcome: &HookOutcome) -> String {
    let reason = outcome.stop_reason.as_deref().or(outcome.reason.as_deref()).unwrap_or("").trim();
    let suffix = if reason.is_empty() { "the prompt was not sent" } else { reason };
    format!("Blocked by {}: {suffix}", hooks_label(outcome, "hook"))
}

/// Hook context for one turn, introduced as host data rather than the person's words.
pub fn hook_turn_context_text(parts: &[Option<&str>]) -> Option<String> {
    let present: Vec<&str> = parts.iter().filter_map(|p| *p).filter(|s| !s.trim().is_empty()).collect();
    if present.is_empty() {
        return None;
    }
    Some(format!("[Aiden hook] Context from the person's hooks for this turn:\n\n{}", present.join("\n\n")))
}

/// Build the journaled custom message that follows the prompt sent at `timestamp`.
pub fn hook_context_message(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::Custom(CustomMessage {
        custom_type: HOOK_CONTEXT_CUSTOM_TYPE.to_owned(),
        content: MessageContent::Text(text.to_owned()),
        display: false,
        details: None,
        timestamp,
    })
}

/// One run's mid-flight `UserPromptSubmit` context.
#[derive(Default, Clone)]
pub struct RunInputContexts {
    inner: Arc<Mutex<RunInputContextsInner>>,
}

#[derive(Default)]
struct RunInputContextsInner {
    by_timestamp: BTreeMap<i64, (String, String)>,
    by_message: BTreeMap<String, String>,
}

impl RunInputContexts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach(&self, timestamp: i64, text: &str, message_id: Option<&str>, context: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.by_timestamp.insert(timestamp, (text.to_owned(), context.to_owned()));
            if let Some(id) = message_id {
                guard.by_message.insert(id.to_owned(), context.to_owned());
            }
        }
    }

    pub fn lookup(&self, timestamp: i64, text: &str) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.by_timestamp.get(&timestamp).filter(|(t, _)| t == text).map(|(_, c)| c.clone()))
    }

    pub fn for_message(&self, message_id: &str) -> Option<String> {
        self.inner.lock().ok().and_then(|g| g.by_message.get(message_id).cloned())
    }
}

fn plain_user_text(content: &MessageContent) -> String {
    content.text("")
}

fn append_user_text(message: AgentMessage, text: &str) -> AgentMessage {
    let AgentMessage::User(mut user) = message else {
        return message;
    };
    let mut blocks = match user.content {
        MessageContent::Text(s) => vec![Content::text(s)],
        MessageContent::Blocks(b) => b,
    };
    blocks.push(Content::text(text.to_owned()));
    user.content = MessageContent::Blocks(blocks);
    AgentMessage::User(user)
}

fn tool_result_text(blocks: &[Content]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Options for [`WorkspaceChatHooks`].
#[derive(Default, Clone)]
pub struct WorkspaceChatHookOptions {
    pub on_messages: Option<Arc<dyn Fn(Vec<String>) + Send + Sync>>,
}

/// Workspace chat hooks controller.
#[derive(Clone)]
pub struct WorkspaceChatHooks {
    target: WorkspaceChatHookTarget,
    scopes: Vec<HookScope>,
    cwd: String,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    on_messages: Option<Arc<dyn Fn(Vec<String>) + Send + Sync>>,
    pre_tool_context: Arc<Mutex<BTreeMap<String, String>>>,
    stop_reason: Arc<Mutex<Option<String>>>,
    /// The run these hooks serve: stopping it ends a hook that is still going.
    run_signal: Option<CancelSignal>,
}

pub type InputContextFn = Arc<dyn Fn(f64, &str) -> Option<String> + Send + Sync>;

impl WorkspaceChatHooks {
    pub fn new(
        target: WorkspaceChatHookTarget,
        home_dir: &str,
        dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
        options: WorkspaceChatHookOptions,
    ) -> Self {
        let scopes = workspace_chat_hook_scopes(&target);
        let cwd = workspace_chat_hook_cwd(&target, home_dir);
        Self {
            target,
            scopes,
            cwd,
            dispatcher,
            on_messages: options.on_messages,
            pre_tool_context: Arc::new(Mutex::new(BTreeMap::new())),
            stop_reason: Arc::new(Mutex::new(None)),
            run_signal: None,
        }
    }

    /// These hooks for one run: each waited hook without a signal of its own ends with the run
    /// (`signal` on every `dispatch` of a generation in `llm-client.ts`).
    pub fn with_run_signal(mut self, signal: CancelSignal) -> Self {
        self.run_signal = Some(signal);
        self
    }

    pub fn target(&self) -> &WorkspaceChatHookTarget {
        &self.target
    }

    /// Shows `lines` to the person through the hooks' reporter (never the model).
    pub fn report_lines(&self, lines: Vec<String>) {
        self.report(lines);
    }

    fn report(&self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        if let Some(ref cb) = self.on_messages {
            cb(lines);
        }
    }

    fn request_stop(&self, outcome: &HookOutcome) {
        if outcome.stop_turn != Some(true) {
            return;
        }
        let msg = hook_stop_message(outcome);
        let should_report = if let Ok(mut guard) = self.stop_reason.lock() {
            if guard.is_none() {
                *guard = Some(msg.clone());
                true
            } else {
                false
            }
        } else {
            false
        };
        if should_report {
            self.report(vec![msg]);
        }
    }

    pub fn stop_requested(&self) -> Option<String> {
        self.stop_reason.lock().ok().and_then(|g| g.clone())
    }

    pub fn has(&self, event: HookEvent, tool_name: Option<&str>) -> bool {
        (self.dispatcher)().has_hooks(event, &self.scopes, tool_name)
    }

    pub async fn dispatch(
        &self,
        event: HookEvent,
        mut payload: HookPayload,
        idempotency_key: Option<String>,
        signal: Option<CancellationToken>,
    ) -> Option<HookOutcome> {
        let tool_name = payload.aiden_tool_name.as_deref();
        if !self.has(event, tool_name) {
            return None;
        }
        payload.hook_event_name = event;
        payload.session_id = self.target.chat_id.clone();
        payload.cwd = self.cwd.clone();
        // Held until the hooks answered.
        let run = self.run_signal.as_ref().filter(|_| signal.is_none()).map(HookSignal::of);
        let signal = signal.or_else(|| run.as_ref().map(HookSignal::token));
        let ctx = HookDispatchContext {
            scopes: self.scopes.clone(),
            cwd: self.cwd.clone(),
            session_id: self.target.chat_id.clone(),
            idempotency_key,
            signal,
            report_async: self.on_messages.clone(),
        };
        let outcome = match (self.dispatcher)().dispatch(event, payload, ctx).await {
            Ok(o) => o,
            Err(err) => hook_dispatch_failure(event, &err)?,
        };
        self.report(hook_notice_lines(Some(&outcome)));
        Some(outcome)
    }

    fn tool_payload(&self, event: HookEvent, tool_name: &str, input: &Value, tool_use_id: &str) -> HookPayload {
        let mut p = HookPayload::new(event, &self.target.chat_id, &self.cwd);
        p.tool_name = Some(claude_tool_name(tool_name));
        p.aiden_tool_name = Some(tool_name.to_owned());
        p.tool_input = Some(claude_tool_input(tool_name, input.as_object()).unwrap_or_default());
        p.extra.insert("tool_use_id".to_owned(), Value::String(tool_use_id.to_owned()));
        p
    }

    /// `PreToolUse` for one call. Mutates `args` in place when a hook rewrites input.
    pub async fn pre_tool_use(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        args: &mut Value,
        tools: &[Arc<dyn AgentTool>],
        signal: Option<CancellationToken>,
    ) -> PreToolUseHookResult {
        if !self.has(HookEvent::PreToolUse, Some(tool_name)) {
            return PreToolUseHookResult::None;
        }
        let idem = tool_call_idempotency_key(&format!("PreToolUse:{}", self.target.chat_id), tool_call_id, Some(args));
        let Some(first) = self
            .dispatch(
                HookEvent::PreToolUse,
                self.tool_payload(HookEvent::PreToolUse, tool_name, args, tool_call_id),
                Some(idem),
                signal.clone(),
            )
            .await
        else {
            return PreToolUseHookResult::None;
        };

        let mut outcome = first;
        if outcome.decision == Some(HookPermissionDecision::Deny) {
            self.request_stop(&outcome);
            return PreToolUseHookResult::Block {
                reason: format!(
                    "Blocked by {}: {}",
                    hooks_label(&outcome, "hook"),
                    model_reason(&outcome, "no reason given")
                ),
            };
        }

        if let Some(updated_input) = outcome.updated_input.clone()
            && hook_may_rewrite_input(tool_name)
            && let Some(orig_map) = args.as_object()
        {
            let tool = tools.iter().find(|t| t.name() == tool_name);
            let mapped = aiden_tool_input(tool_name, &updated_input, Some(orig_map));
            let mapped_val = Value::Object(mapped.clone());
            let validated_res: Result<Map<String, Value>, String> = match tool {
                None => Err("the tool is not available".to_owned()),
                Some(t) => {
                    let schema_val = serde_json::to_value(t.parameters()).unwrap_or(Value::Null);
                    match jsonschema::validator_for(&schema_val) {
                        Ok(validator) => {
                            if let Err(err) = validator.validate(&mapped_val) {
                                Err(err.to_string())
                            } else {
                                Ok(mapped)
                            }
                        }
                        Err(err) => Err(err.to_string()),
                    }
                }
            };
            let validated = match validated_res {
                Ok(v) => v,
                Err(detail) => {
                    self.request_stop(&outcome);
                    return PreToolUseHookResult::Block {
                        reason: format!(
                            "Blocked by {}: its updated input does not fit {tool_name} ({detail}).",
                            hooks_label(&outcome, "hook")
                        ),
                    };
                }
            };
            let validated_val = Value::Object(validated.clone());
            let recheck_idem = tool_call_idempotency_key(
                &format!("PreToolUse:{}", self.target.chat_id),
                tool_call_id,
                Some(&validated_val),
            );
            let Some(checked) = self
                .dispatch(
                    HookEvent::PreToolUse,
                    self.tool_payload(HookEvent::PreToolUse, tool_name, &validated_val, tool_call_id),
                    Some(recheck_idem),
                    signal,
                )
                .await
            else {
                self.request_stop(&outcome);
                return PreToolUseHookResult::Block {
                    reason: format!(
                        "Blocked by {}: its updated input could not be checked.",
                        hooks_label(&outcome, "hook")
                    ),
                };
            };
            self.request_stop(&checked);
            if checked.decision == Some(HookPermissionDecision::Deny) {
                return PreToolUseHookResult::Block {
                    reason: format!(
                        "Blocked by {}: {}",
                        hooks_label(&checked, "hook"),
                        model_reason(&checked, "no reason given")
                    ),
                };
            }
            if let Some(ref second_updated) = checked.updated_input {
                let second_mapped = aiden_tool_input(tool_name, second_updated, Some(&validated));
                if second_mapped != validated {
                    return PreToolUseHookResult::Block {
                        reason: format!(
                            "Blocked by {}: it changed the tool's input again, so there is no settled input to run.",
                            hooks_label(&checked, "hook")
                        ),
                    };
                }
            }
            *args = validated_val;
            outcome = checked;
        } else {
            self.request_stop(&outcome);
        }

        if let Some(ref ctx) = outcome.additional_context
            && let Ok(mut guard) = self.pre_tool_context.lock()
        {
            guard.insert(tool_call_id.to_owned(), ctx.clone());
        }
        if outcome.decision == Some(HookPermissionDecision::Ask) {
            return PreToolUseHookResult::Ask {
                reason: format!(
                    "{}: {}",
                    capitalized(&hooks_label(&outcome, "hook")),
                    model_reason(&outcome, "asks for your approval")
                ),
            };
        }
        if outcome.decision == Some(HookPermissionDecision::Allow) {
            return PreToolUseHookResult::Allow;
        }
        PreToolUseHookResult::None
    }

    pub fn notify(&self, message: &str, notification_type: &str) {
        if !self.has(HookEvent::Notification, None) {
            return;
        }
        // The person hears about a card even when the run ends in the meantime.
        let this = Self { run_signal: None, ..self.clone() };
        let message = message.to_owned();
        let notification_type = notification_type.to_owned();
        tokio::spawn(async move {
            let mut payload = HookPayload::new(HookEvent::Notification, &this.target.chat_id, &this.cwd);
            payload.message = Some(message);
            payload.extra.insert("notification_type".to_owned(), Value::String(notification_type));
            let _ = this.dispatch(HookEvent::Notification, payload, None, None).await;
        });
    }

    /// `onStop` callback for the runtime harness.
    pub async fn on_stop(&self, event: &StopEvent, signal: Option<CancellationToken>) -> Option<String> {
        if self.stop_requested().is_some() {
            return None;
        }
        if event.continuations >= MAX_STOP_HOOK_CONTINUATIONS || !self.has(HookEvent::Stop, None) {
            return None;
        }
        let mut payload = HookPayload::new(HookEvent::Stop, &self.target.chat_id, &self.cwd);
        payload.stop_hook_active = Some(event.continuations > 0);
        let outcome = self.dispatch(HookEvent::Stop, payload, None, signal).await?;
        if outcome.continue_turn != Some(true) || outcome.stop_turn == Some(true) {
            return None;
        }
        let instruction = outcome.reason_for_model.as_deref().or(outcome.reason.as_deref()).unwrap_or("").trim();
        if instruction.is_empty() {
            return None;
        }
        Some(format!(
            "[Aiden hook] {} asked you to keep going before you finish:\n{instruction}",
            capitalized(&hooks_label(&outcome, "Stop hook"))
        ))
    }

    /// Build the `aiden.hooks` [`RuntimeExtension`].
    pub fn extension(
        &self,
        prompt_timestamp: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
        turn_context: Arc<dyn Fn() -> Option<String> + Send + Sync>,
        input_context: Option<InputContextFn>,
    ) -> Arc<dyn RuntimeExtension> {
        Arc::new(WorkspaceChatHooksExtension { hooks: self.clone(), prompt_timestamp, turn_context, input_context })
    }
}

struct WorkspaceChatHooksExtension {
    hooks: WorkspaceChatHooks,
    prompt_timestamp: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
    turn_context: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    input_context: Option<InputContextFn>,
}

#[async_trait]
impl RuntimeExtension for WorkspaceChatHooksExtension {
    fn id(&self) -> &str {
        "aiden.hooks"
    }

    fn has_transform_context(&self) -> bool {
        true
    }

    async fn transform_context(
        &self,
        mut messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        if let Some(ref input_ctx) = self.input_context {
            messages = messages
                .into_iter()
                .map(|msg| {
                    if let AgentMessage::User(ref u) = msg {
                        let txt = plain_user_text(&u.content);
                        if let Some(own) = input_ctx(u.timestamp, &txt) {
                            return append_user_text(msg, &own);
                        }
                    }
                    msg
                })
                .collect();
        }
        let Some(context) = (self.turn_context)() else {
            return Ok(messages);
        };
        let mut index: Option<usize> = None;
        if let Some(anchor) = (self.prompt_timestamp)() {
            index = messages
                .iter()
                .position(|m| matches!(m, AgentMessage::User(u) if (u.timestamp - anchor).abs() < f64::EPSILON));
        }
        if index.is_none() {
            index = messages.iter().rposition(|m| matches!(m, AgentMessage::User(_)));
        }
        if let Some(i) = index {
            let msg = messages[i].clone();
            messages[i] = append_user_text(msg, &context);
        }
        Ok(messages)
    }

    async fn after_tool_call(
        &self,
        context: AfterToolCallContext<'_>,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        let tool_name = context.tool_call.name.as_str();
        let tool_id = context.tool_call.id.as_str();
        let mut additions = Vec::new();
        if let Ok(mut guard) = self.hooks.pre_tool_context.lock()
            && let Some(pre) = guard.remove(tool_id)
        {
            additions.push(pre);
        }
        let outcome = if self.hooks.has(HookEvent::PostToolUse, Some(tool_name)) {
            let args_val = serde_json::to_value(context.args).unwrap_or(Value::Null);
            let mut payload = self.hooks.tool_payload(HookEvent::PostToolUse, tool_name, &args_val, tool_id);
            payload.tool_response = Some(json!({
                "content": tool_result_text(&context.result.content),
                "is_error": context.is_error,
            }));
            self.hooks
                .dispatch(
                    HookEvent::PostToolUse,
                    payload,
                    Some(format!("PostToolUse:{}:{tool_id}", self.hooks.target.chat_id)),
                    None,
                )
                .await
        } else {
            None
        };
        if let Some(ref outcome) = outcome {
            self.hooks.request_stop(outcome);
            if outcome.flagged_result == Some(true) {
                let reason = outcome
                    .reason_for_model
                    .clone()
                    .or_else(|| outcome.reason.as_deref().map(|r| fence_as_data("Hook feedback", r)));
                let mut line = format!("{} flagged this result.", capitalized(&hooks_label(outcome, "hook")));
                if let Some(r) = reason {
                    line.push('\n');
                    line.push_str(&r);
                }
                additions.push(line);
            }
            if let Some(ref ctx) = outcome.additional_context {
                additions.push(ctx.clone());
            }
        }
        if additions.is_empty() {
            return Ok(None);
        }
        let mut content = context.result.content.clone();
        content.push(Content::text(additions.join("\n\n")));
        Ok(Some(AfterToolCallResult {
            content: Some(content),
            details: None,
            structured_content: None,
            usage: None,
            terminate: None,
            is_error: None,
        }))
    }

    async fn finish_turn(&self, _turn: &CompletedTurn) -> Result<Option<TurnAction>, AgentError> {
        if self.hooks.stop_requested().is_some() { Ok(Some(TurnAction::End)) } else { Ok(None) }
    }
}

/// `PreCompact` summary instructions for a chat that runs hooks.
pub async fn pre_compact_summary_instructions(
    hooks: &WorkspaceChatHooks,
    trigger: &str,
    reason: &str,
    signal: Option<CancellationToken>,
) -> Option<String> {
    if !hooks.has(HookEvent::PreCompact, None) {
        return None;
    }
    let mut payload = HookPayload::new(HookEvent::PreCompact, &hooks.target.chat_id, &hooks.cwd);
    payload.trigger = Some(trigger.to_owned());
    payload.extra.insert("aiden_reason".to_owned(), Value::String(reason.to_owned()));
    let outcome = hooks.dispatch(HookEvent::PreCompact, payload, None, signal).await?;
    let ctx = outcome.additional_context?.trim().to_owned();
    if ctx.is_empty() { None } else { Some(format!("Keep what the person's PreCompact hooks point out:\n\n{ctx}")) }
}

/// Prompt intake message for [`run_prompt_intake_hooks`].
#[derive(Debug, Clone)]
pub struct PromptIntakeMessage {
    pub id: Option<String>,
    pub content: String,
    pub hook_blocked: Option<Value>,
    pub is_notice: bool,
}

/// Already-screened prompt info.
#[derive(Debug, Clone)]
pub struct ScreenedPrompt {
    pub message_id: String,
    pub context: Option<String>,
}

/// Run `SessionStart`, then `UserPromptSubmit`, before the model sees a turn.
#[allow(clippy::too_many_arguments)]
pub async fn run_prompt_intake_hooks(
    target: &WorkspaceChatHookTarget,
    hooks: Option<&WorkspaceChatHooks>,
    has_prior_messages: bool,
    prompt: Option<&mut PromptIntakeMessage>,
    screened_prompt: Option<&ScreenedPrompt>,
    store: &dyn PromptHookBlockStore,
    session_start_idem: Option<String>,
    user_prompt_submit_idem: String,
    signal: Option<CancellationToken>,
    on_store_error: &(dyn Fn(&str, &str) + Send + Sync),
) -> Result<Option<String>, String> {
    let screened = prompt.as_deref().and_then(|p| {
        let id = p.id.as_deref()?;
        screened_prompt.filter(|sp| sp.message_id == id)
    });
    let mut context: Option<String> = None;

    if let Some(hooks) = hooks {
        let source = workspace_chat_session_start_source(&target.chat_id, has_prior_messages);
        let session_start = if let Some(src) = source {
            let mut payload = HookPayload::new(HookEvent::SessionStart, &target.chat_id, &hooks.cwd);
            payload.source = Some(src.to_owned());
            hooks.dispatch(HookEvent::SessionStart, payload, session_start_idem, signal.clone()).await
        } else {
            None
        };
        if let Some(ref ss) = session_start
            && ss.stop_turn == Some(true)
        {
            return Err(hook_stop_message(ss));
        }
        if source.is_some() {
            mark_workspace_chat_session_started(target.clone());
        }
        let prompt_submit = if let Some(p) = prompt.as_deref()
            && !p.is_notice
            && screened.is_none()
        {
            let mut payload = HookPayload::new(HookEvent::UserPromptSubmit, &target.chat_id, &hooks.cwd);
            payload.prompt = Some(p.content.clone());
            hooks.dispatch(HookEvent::UserPromptSubmit, payload, Some(user_prompt_submit_idem), signal).await
        } else {
            None
        };
        if let Some(ref ps) = prompt_submit
            && (ps.block_prompt == Some(true) || ps.stop_turn == Some(true))
        {
            let blocked = prompt_blocked_message(ps);
            if let Some(id) = prompt.as_deref().and_then(|p| p.id.as_deref()) {
                mark_prompt_hook_blocked(store, &target.chat_id, id, &blocked, &|err| {
                    on_store_error("Could not mark a hook-blocked prompt.", err);
                })
                .await;
            }
            return Err(blocked);
        }
        context = hook_turn_context_text(&[
            session_start.as_ref().and_then(|s| s.additional_context.as_deref()),
            prompt_submit.as_ref().and_then(|s| s.additional_context.as_deref()),
        ]);
    }

    if let Some(sc) = screened.and_then(|s| s.context.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
        context = Some(match context {
            Some(existing) => format!("{existing}\n\n{sc}"),
            None => sc.to_owned(),
        });
    }

    if let Some(p) = prompt
        && let Some(id) = p.id.clone()
        && is_hook_blocked_prompt("user", Some(&id), p.hook_blocked.as_ref())
    {
        if hooks.is_none() {
            let reason = hook_blocked_field("user", Some(&id), p.hook_blocked.as_ref())
                .map(|b| b.reason)
                .unwrap_or_else(|| "A hook blocked this prompt.".to_owned());
            return Err(reason);
        }
        p.hook_blocked = None;
        clear_prompt_hook_block(store, &target.chat_id, &id, &|err| {
            on_store_error("Could not clear a hook-blocked prompt's mark.", err);
        })
        .await;
    }

    Ok(context)
}

/// Screen mid-flight run input (steer or queued follow-up) with `UserPromptSubmit`.
pub async fn screen_run_input_with_hooks(
    hooks: &WorkspaceChatHooks,
    text: &str,
    idempotency_key: String,
    signal: Option<CancellationToken>,
) -> Result<Option<String>, String> {
    let mut payload = HookPayload::new(HookEvent::UserPromptSubmit, &hooks.target.chat_id, &hooks.cwd);
    payload.prompt = Some(text.to_owned());
    let outcome = hooks.dispatch(HookEvent::UserPromptSubmit, payload, Some(idempotency_key), signal).await;
    if let Some(ref o) = outcome
        && (o.block_prompt == Some(true) || o.stop_turn == Some(true))
    {
        return Err(prompt_blocked_message(o));
    }
    let ctx = outcome.and_then(|o| o.additional_context).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    Ok(ctx.map(|c| format!("[Aiden hook] Context from the person's hooks for this message:\n\n{c}")))
}

struct SessionBookkeeping {
    started: IndexMap<String, WorkspaceChatHookTarget>,
    compacted: IndexSet<String>,
}

static SESSIONS: LazyLock<Mutex<SessionBookkeeping>> =
    LazyLock::new(|| Mutex::new(SessionBookkeeping { started: IndexMap::new(), compacted: IndexSet::new() }));

pub fn workspace_chat_session_start_source(chat_id: &str, has_prior_messages: bool) -> Option<&'static str> {
    let guard = SESSIONS.lock().ok()?;
    if guard.compacted.contains(chat_id) {
        return Some("compact");
    }
    if guard.started.contains_key(chat_id) {
        None
    } else if has_prior_messages {
        Some("resume")
    } else {
        Some("startup")
    }
}

pub fn mark_workspace_chat_session_started(target: WorkspaceChatHookTarget) {
    let Ok(mut guard) = SESSIONS.lock() else {
        return;
    };
    let id = target.chat_id.clone();
    guard.started.shift_remove(&id);
    guard.started.insert(id.clone(), target);
    guard.compacted.shift_remove(&id);
    while guard.started.len() > MAX_TRACKED_HOOK_SESSIONS {
        if let Some((oldest, _)) = guard.started.shift_remove_index(0) {
            guard.compacted.shift_remove(&oldest);
        }
    }
}

pub fn mark_workspace_chat_compacted(chat_id: &str) {
    if let Ok(mut guard) = SESSIONS.lock()
        && guard.started.contains_key(chat_id)
    {
        guard.compacted.insert(chat_id.to_owned());
    }
}

pub fn end_workspace_chat_session(
    chat_id: &str,
    home_dir: &str,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    options: WorkspaceChatHookOptions,
) {
    let target = {
        let Ok(mut guard) = SESSIONS.lock() else {
            return;
        };
        guard.compacted.shift_remove(chat_id);
        guard.started.shift_remove(chat_id)
    };
    let Some(target) = target else {
        return;
    };
    // No chat is left to show the lines, so every host logs them. A hook's stderr can hold a key.
    let on_messages = options.on_messages.map(|show| {
        Arc::new(move |lines: Vec<String>| {
            show(lines.iter().map(|line| redact_untrusted_error(line, 4_096)).collect());
        }) as Arc<dyn Fn(Vec<String>) + Send + Sync>
    });
    let hooks = WorkspaceChatHooks::new(target.clone(), home_dir, dispatcher, WorkspaceChatHookOptions { on_messages });
    tokio::spawn(async move {
        let mut payload = HookPayload::new(HookEvent::SessionEnd, &target.chat_id, &hooks.cwd);
        payload.extra.insert("reason".to_owned(), Value::String("other".to_owned()));
        payload.extra.insert("aiden_reason".to_owned(), Value::String("chat_deleted".to_owned()));
        let _ = hooks.dispatch(HookEvent::SessionEnd, payload, None, None).await;
    });
}

pub fn reset_workspace_chat_sessions_for_tests() {
    if let Ok(mut guard) = SESSIONS.lock() {
        guard.started.clear();
        guard.compacted.clear();
    }
}
