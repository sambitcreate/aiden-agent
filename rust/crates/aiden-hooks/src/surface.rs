//! Aiden hooks for surfaces outside desktop workspace chats
//! (`main/services/agent-surface-hooks.ts`).

use std::sync::Arc;

use aiden_core::utf16_prefix;
use aiden_shared::command_output::CommandOutputRedactor;
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::aliases::{claude_tool_input, claude_tool_name};
use crate::config::hook_scopes_for;
use crate::service::HookService;
use crate::types::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookScope, fence_as_data,
};
use crate::workspace_chat::{hook_dispatch_failure, hook_notice_lines};

pub use crate::workspace_chat::{MAX_STOP_HOOK_CONTINUATIONS, hook_stop_message};

/// Where one surface's hooks run and whose they are.
#[derive(Debug, Clone)]
pub struct SurfaceHookTarget {
    pub scopes: Vec<HookScope>,
    pub cwd: String,
    pub session_id: String,
}

pub type HookLinesReporter = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// How much of one hook message a log keeps (bot-durable.ts:228, bots.ts:320).
const LOGGED_HOOK_LINE_CHARS: usize = 500;

/// Hook messages as Aiden's log may hold them: secrets masked, each on one line and cut. Main logs
/// them as the hook printed them.
pub fn hook_lines_for_log(lines: &[String]) -> Vec<String> {
    let logged = |line: &String| {
        let masked = CommandOutputRedactor::new().push(&format!("{line}\n"));
        let parts = masked.split(['\r', '\n']).filter(|part| !part.is_empty());
        utf16_prefix(&parts.collect::<Vec<_>>().join(" "), LOGGED_HOOK_LINE_CHARS).to_owned()
    };
    lines.iter().map(logged).collect()
}

#[derive(Clone)]
pub struct SurfaceHooks {
    target: SurfaceHookTarget,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    report: Option<HookLinesReporter>,
}

impl SurfaceHooks {
    pub fn new(
        target: SurfaceHookTarget,
        dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
        report: Option<HookLinesReporter>,
    ) -> Self {
        Self { target, dispatcher, report }
    }

    pub fn target(&self) -> &SurfaceHookTarget {
        &self.target
    }

    pub fn has(&self, event: HookEvent, tool_name: Option<&str>) -> bool {
        (self.dispatcher)().has_hooks(event, &self.target.scopes, tool_name)
    }

    pub async fn dispatch(
        &self,
        event: HookEvent,
        mut payload: HookPayload,
        idempotency_key: Option<String>,
        signal: Option<CancellationToken>,
        report: Option<HookLinesReporter>,
    ) -> Option<HookOutcome> {
        let tool_name = payload.aiden_tool_name.as_deref();
        if !self.has(event, tool_name) {
            return None;
        }
        payload.hook_event_name = event;
        payload.session_id = self.target.session_id.clone();
        payload.cwd = self.target.cwd.clone();
        let report_async = report.or_else(|| self.report.clone());
        let ctx = HookDispatchContext {
            scopes: self.target.scopes.clone(),
            cwd: self.target.cwd.clone(),
            session_id: self.target.session_id.clone(),
            idempotency_key,
            signal,
            report_async,
        };
        match (self.dispatcher)().dispatch(event, payload, ctx).await {
            Ok(outcome) => Some(outcome),
            Err(err) => hook_dispatch_failure(event, &err),
        }
    }

    pub fn observe(
        &self,
        event: HookEvent,
        payload: HookPayload,
        idempotency_key: Option<String>,
        report: Option<HookLinesReporter>,
    ) {
        if !self.has(event, None) {
            return;
        }
        let this = self.clone();
        let reporter = report.or_else(|| self.report.clone());
        tokio::spawn(async move {
            let outcome = this.dispatch(event, payload, idempotency_key, None, reporter.clone()).await;
            let lines = hook_notice_lines(outcome.as_ref());
            if !lines.is_empty()
                && let Some(cb) = reporter
            {
                cb(lines);
            }
        });
    }
}

pub fn bot_surface_hooks(
    bot_id: &str,
    bot_folder: &str,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    report: Option<HookLinesReporter>,
) -> SurfaceHooks {
    SurfaceHooks::new(
        SurfaceHookTarget {
            scopes: hook_scopes_for(None, Some(bot_id), None),
            cwd: bot_folder.to_owned(),
            session_id: bot_id.to_owned(),
        },
        dispatcher,
        report,
    )
}

/// Runs the hooks a person set for a Bot's routines (`RoutineRun`, `RoutineFailed`) in the Bot's
/// folder (`observeRoutineHooks`, scheduled-bot-routines.ts:214). The caller never waits for them.
pub fn observe_bot_routine_hooks(
    service: &HookService,
    event: &str,
    bot_folder: &str,
    fields: &Value,
    report: impl Fn(&str, Vec<String>) + Send + Sync + 'static,
) {
    let (Some(event), Value::Object(fields)) = (HookEvent::parse(event), fields) else { return };
    let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let bot_id = text("bot_id");
    let mut payload = HookPayload::new(event, bot_id.clone(), bot_folder);
    payload.extra = fields.clone().into_iter().collect();
    let key = format!("{}:{}:{}", event.as_str(), text("routine_id"), text("run_id"));
    let dispatcher: Arc<dyn HookDispatcher> = Arc::new(service.dispatcher().clone());
    let reported = bot_id.clone();
    let report: HookLinesReporter = Arc::new(move |lines| report(&reported, lines));
    bot_surface_hooks(&bot_id, bot_folder, Arc::new(move || Arc::clone(&dispatcher)), Some(report)).observe(
        event,
        payload,
        Some(key),
        None,
    );
}

/// Characters of a helper's summary a `SubagentStop` hook reads (`SUBAGENT_STOP_HOOK_SUMMARY_CHARS`).
const SUBAGENT_STOP_SUMMARY_CHARS: usize = 8_000;

/// A helper that ended.
#[derive(Debug, Clone, Copy)]
pub struct SubagentStop<'a> {
    pub generation_id: &'a str,
    pub run_id: &'a str,
    pub role: &'a str,
    pub label: &'a str,
    pub status: &'a str,
    pub summary: &'a str,
}

/// Runs the `SubagentStop` hooks for a helper that ended (`finishRun`, subagent-supervisor-core.ts:1246).
/// The caller never waits for them.
pub fn observe_subagent_stop(hooks: &SurfaceHooks, ended: &SubagentStop<'_>) {
    let mut payload = HookPayload::new(HookEvent::SubagentStop, "", "");
    payload.stop_hook_active = Some(false);
    let summary = utf16_prefix(ended.summary, SUBAGENT_STOP_SUMMARY_CHARS);
    payload.extra = [
        ("agent_id", ended.run_id),
        ("agent_type", ended.role),
        ("aiden_label", ended.label),
        ("aiden_status", ended.status),
        ("last_assistant_message", summary),
    ]
    .map(|(key, value)| (key.to_owned(), Value::String(value.to_owned())))
    .into();
    let key = format!("SubagentStop:{}:{}", ended.generation_id, ended.run_id);
    hooks.observe(HookEvent::SubagentStop, payload, Some(key), None);
}

struct UnavailableBotDispatcher {
    inner: Arc<dyn HookDispatcher>,
    error: String,
}

#[async_trait]
impl HookDispatcher for UnavailableBotDispatcher {
    async fn dispatch(
        &self,
        _event: HookEvent,
        _payload: HookPayload,
        _context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        Err(format!("the Bot's folder could not be read ({})", self.error))
    }

    fn has_hooks(&self, event: HookEvent, scopes: &[HookScope], tool_name: Option<&str>) -> bool {
        self.inner.has_hooks(event, scopes, tool_name)
    }
}

pub fn bot_hooks_without_folder(
    bot_id: &str,
    error: &str,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    report: Option<HookLinesReporter>,
) -> SurfaceHooks {
    let err = error.to_owned();
    let unavailable: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync> =
        Arc::new(move || Arc::new(UnavailableBotDispatcher { inner: dispatcher(), error: err.clone() }));
    bot_surface_hooks(bot_id, "", unavailable, report)
}

pub fn chat_surface_hooks(
    chat_id: &str,
    cwd: &str,
    workspace_root: Option<&str>,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    report: Option<HookLinesReporter>,
) -> SurfaceHooks {
    SurfaceHooks::new(
        SurfaceHookTarget {
            scopes: hook_scopes_for(workspace_root, None, Some(chat_id)),
            cwd: cwd.to_owned(),
            session_id: chat_id.to_owned(),
        },
        dispatcher,
        report,
    )
}

/// Build a tool payload with Claude spellings.
pub fn hook_tool_payload(event: HookEvent, tool_name: &str, input: &Value, tool_use_id: Option<&str>) -> HookPayload {
    let mut payload = HookPayload::new(event, "", "");
    payload.tool_name = Some(claude_tool_name(tool_name));
    payload.aiden_tool_name = Some(tool_name.to_owned());
    payload.tool_input = Some(claude_tool_input(tool_name, input.as_object()).unwrap_or_default());
    if let Some(id) = tool_use_id {
        payload.extra.insert("tool_use_id".to_owned(), Value::String(id.to_owned()));
    }
    payload
}

pub fn hooks_label(outcome: &HookOutcome, noun: &str) -> String {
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
    let text = outcome.reason_for_model.as_deref().unwrap_or("").trim();
    if text.is_empty() { fallback.to_owned() } else { text.to_owned() }
}

pub fn hook_block_text(outcome: &HookOutcome) -> String {
    format!("Blocked by {}: {}", hooks_label(outcome, "hook"), model_reason(outcome, "no reason given"))
}

pub fn hook_ask_text(outcome: &HookOutcome) -> String {
    let reason = outcome.reason.as_deref().unwrap_or("").trim();
    let suffix = if reason.is_empty() { "asks for your approval" } else { reason };
    format!("{}: {suffix}", capitalized(&hooks_label(outcome, "hook")))
}

pub fn hook_stop_continuation(outcome: Option<&HookOutcome>) -> Option<String> {
    let outcome = outcome?;
    if outcome.continue_turn != Some(true) || outcome.stop_turn == Some(true) {
        return None;
    }
    let instruction = outcome.reason_for_model.as_deref()?.trim();
    if instruction.is_empty() {
        return None;
    }
    Some(format!(
        "[Aiden hook] {} asked you to keep going before you finish:\n{instruction}",
        capitalized(&hooks_label(outcome, "Stop hook"))
    ))
}

pub fn hook_post_tool_additions(outcome: Option<&HookOutcome>) -> Option<String> {
    let outcome = outcome?;
    let mut additions = Vec::new();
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
    if additions.is_empty() { None } else { Some(additions.join("\n\n")) }
}

pub fn hook_context_text(context: Option<&str>) -> Option<String> {
    let ctx = context?;
    if ctx.trim().is_empty() {
        return None;
    }
    Some(format!("[Aiden hook] Context from the person's hooks for this turn:\n\n{ctx}"))
}

#[derive(Debug, Clone)]
pub struct WorktreeSetupHookInput {
    pub source_folder_path: String,
    pub source_root: String,
    pub worktree_path: String,
    pub workspace_path: String,
    pub workspace_id: String,
    pub branch: String,
}

pub struct WorktreeSetupHookResult {
    pub notices: Vec<String>,
    pub ran_hooks: Vec<String>,
}

fn worktree_setup_surface(
    input: &WorktreeSetupHookInput,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
) -> SurfaceHooks {
    SurfaceHooks::new(
        SurfaceHookTarget {
            scopes: hook_scopes_for(Some(&input.source_folder_path), None, None),
            cwd: input.workspace_path.clone(),
            session_id: input.workspace_id.clone(),
        },
        dispatcher,
        None,
    )
}

/// Whether anything might run for `input`: a caller that would have to wait can go straight on.
pub fn has_worktree_setup_hooks(
    input: &WorktreeSetupHookInput,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
) -> bool {
    worktree_setup_surface(input, dispatcher).has(HookEvent::WorktreeSetup, None)
}

/// Runs the new worktree's setup hooks. `signal` stops them, for a worktree that is deleted while
/// they still work in it.
pub async fn run_worktree_setup_hooks_with_result(
    input: &WorktreeSetupHookInput,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
    signal: Option<CancellationToken>,
) -> WorktreeSetupHookResult {
    let hooks = worktree_setup_surface(input, dispatcher);
    let mut payload = HookPayload::new(HookEvent::WorktreeSetup, &input.workspace_id, &input.workspace_path);
    payload.extra.insert("worktree_path".to_owned(), Value::String(input.worktree_path.clone()));
    payload.extra.insert("branch".to_owned(), Value::String(input.branch.clone()));
    payload.extra.insert("source_root".to_owned(), Value::String(input.source_root.clone()));
    // The worktree is part of the key: a helper's worktree carries its parent workspace's id, and
    // each of them has to be set up.
    let once = format!("WorktreeSetup:{}:{}", input.workspace_id, input.worktree_path);
    let outcome = hooks.dispatch(HookEvent::WorktreeSetup, payload, Some(once), signal, None).await;
    WorktreeSetupHookResult {
        notices: hook_notice_lines(outcome.as_ref()),
        ran_hooks: outcome.map_or_else(Vec::new, |o| o.ran_hooks),
    }
}

pub async fn run_worktree_setup_hooks(
    input: &WorktreeSetupHookInput,
    dispatcher: Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>,
) -> Vec<String> {
    run_worktree_setup_hooks_with_result(input, dispatcher, None).await.notices
}
