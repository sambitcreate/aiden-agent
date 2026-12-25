//! The person's hooks in a Bot's turn on `aiden serve`: the global ones and the Bot's own, run in the
//! Bot's folder (`packages/cli/src/bot-durable.ts:661`, `daemon-chats.ts:613`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_hooks::{
    HookDispatcher, HookEvent, HookLinesReporter, HookOutcome, HookPayload, HookPermissionDecision, HookService,
    MAX_STOP_HOOK_CONTINUATIONS, SubagentStop, SurfaceHooks, bot_hooks_without_folder, bot_surface_hooks,
    hook_ask_text, hook_block_text, hook_context_text, hook_lines_for_log, hook_notice_lines, hook_post_tool_additions,
    hook_stop_continuation, hook_stop_message, hook_tool_payload, observe_subagent_stop,
};
use aiden_subagents::contracts::SubagentTaskResult;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// The hooks of one turn.
pub(crate) struct BotTurnHooks {
    service: Option<Arc<HookService>>,
    bot_id: String,
    folder: PathBuf,
    /// Whether someone can answer a hook that asks.
    attended: bool,
    /// Names this run of the turn. A model may use a call id again, so every call is counted too.
    run: String,
    calls: AtomicU64,
}

/// One tool call, as its hooks are told about it.
#[derive(Clone, Copy)]
pub(crate) struct HookedCall<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) args: &'a Value,
}

/// What a PreToolUse hook decided.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Run,
    /// Ask the person with this text.
    Ask(String),
    Block(String),
}

/// What the hooks around one call said.
pub(crate) struct HookAnswer {
    pub(crate) verdict: Verdict,
    /// A hook heard of the call before it ran, so time may have passed.
    pub(crate) asked: bool,
    /// What the model reads with the call's result.
    pub(crate) addition: Option<String>,
    /// What the person reads.
    pub(crate) notices: Vec<String>,
    /// A hook ends the turn after this call.
    pub(crate) stop: bool,
}

impl HookAnswer {
    fn new(outcome: Option<&HookOutcome>, addition: Option<String>) -> Self {
        let mut notices = hook_notice_lines(outcome);
        let stop = outcome.filter(|outcome| outcome.stop_turn == Some(true));
        if let Some(line) = stop.map(hook_stop_message)
            && !notices.contains(&line)
        {
            notices.push(line);
        }
        Self { verdict: Verdict::Run, asked: false, addition, notices, stop: stop.is_some() }
    }
}

/// Writes what hooks print for the person to the server's log: a Bot's conversation has no row for it.
pub(crate) fn log_hook_lines(bot_id: &str, lines: &[String]) {
    for line in hook_lines_for_log(lines) {
        eprintln!("aiden: Bot {bot_id} hook: {line}");
    }
}

/// The name hooks know a tool by.
fn hook_name(tool: &str) -> &str {
    if tool == "subagents" { "subagent" } else { tool }
}

impl BotTurnHooks {
    pub(crate) fn new(service: Option<Arc<HookService>>, bot_id: &str, folder: PathBuf, attended: bool) -> Self {
        let run = uuid::Uuid::new_v4().simple().to_string();
        Self { service, bot_id: bot_id.to_owned(), folder, attended, run, calls: AtomicU64::new(0) }
    }

    /// While the Bot's folder can't be read its hooks can't run, so a call one could match doesn't either.
    fn surface(&self) -> Option<SurfaceHooks> {
        let dispatcher: Arc<dyn HookDispatcher> = Arc::new(self.service.as_ref()?.dispatcher().clone());
        let dispatcher = Arc::new(move || Arc::clone(&dispatcher));
        let bot_id = self.bot_id.clone();
        let report: HookLinesReporter = Arc::new(move |lines| log_hook_lines(&bot_id, &lines));
        Some(match std::fs::read_dir(&self.folder) {
            Ok(_) => bot_surface_hooks(&self.bot_id, &self.folder.to_string_lossy(), dispatcher, Some(report)),
            Err(error) => bot_hooks_without_folder(&self.bot_id, &error.to_string(), dispatcher, Some(report)),
        })
    }

    async fn dispatch(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        payload: HookPayload,
        cancel: &CancellationToken,
    ) -> Option<HookOutcome> {
        let hooks = self.surface().filter(|hooks| hooks.has(event, tool))?;
        let count = self.calls.fetch_add(1, Ordering::Relaxed);
        let key = format!("{}:bot:{}:{}:{count}", event.as_str(), self.bot_id, self.run);
        hooks.dispatch(event, payload, Some(key), Some(cancel.clone()), None).await
    }

    /// Asks the PreToolUse hooks about a call Aiden's own rules let through.
    pub(crate) async fn before(&self, call: HookedCall<'_>, cancel: &CancellationToken) -> Result<HookAnswer, String> {
        let name = hook_name(call.name);
        let asked = self.surface().is_some_and(|hooks| hooks.has(HookEvent::PreToolUse, Some(name)));
        let payload = hook_tool_payload(HookEvent::PreToolUse, name, call.args, Some(call.id));
        let outcome = self.dispatch(HookEvent::PreToolUse, Some(name), payload, cancel).await;
        if cancel.is_cancelled() {
            return Err("The turn stopped before the hook answered.".to_owned());
        }
        let context = outcome.as_ref().and_then(|outcome| outcome.additional_context.clone());
        let mut answer = HookAnswer { asked, ..HookAnswer::new(outcome.as_ref(), context) };
        if let Some(outcome) = &outcome {
            answer.verdict = match outcome.decision {
                Some(HookPermissionDecision::Deny) => Verdict::Block(hook_block_text(outcome)),
                Some(HookPermissionDecision::Ask) if self.attended => Verdict::Ask(hook_ask_text(outcome)),
                Some(HookPermissionDecision::Ask) => {
                    let why = hook_block_text(outcome);
                    Verdict::Block(format!("{why} No one is here to approve it on this turn."))
                }
                _ => Verdict::Run,
            };
        }
        Ok(answer)
    }

    /// Tells the PostToolUse hooks what a call that ran came to.
    pub(crate) async fn after(
        &self,
        call: HookedCall<'_>,
        text: &str,
        is_error: bool,
        cancel: &CancellationToken,
    ) -> HookAnswer {
        let name = hook_name(call.name);
        let mut payload = hook_tool_payload(HookEvent::PostToolUse, name, call.args, Some(call.id));
        payload.tool_response = Some(json!({ "content": text, "is_error": is_error }));
        let outcome = self.dispatch(HookEvent::PostToolUse, Some(name), payload, cancel).await;
        HookAnswer::new(outcome.as_ref(), hook_post_tool_additions(outcome.as_ref()))
    }

    /// What the SessionStart hooks add to the first message the Bot answers since this server started.
    pub(crate) async fn session_context(&self, resumed: bool, cancel: &CancellationToken) -> Option<String> {
        let mut payload = HookPayload::new(HookEvent::SessionStart, "", "");
        payload.source = Some(if resumed { "resume" } else { "startup" }.to_owned());
        let outcome = self.dispatch(HookEvent::SessionStart, None, payload, cancel).await;
        log_hook_lines(&self.bot_id, &hook_notice_lines(outcome.as_ref()));
        hook_context_text(outcome.as_ref()?.additional_context.as_deref())
    }

    /// What a Stop hook asks for next, or `None` to let the turn end. `continued` counts how often one
    /// did already; the cap ends a hook that always says "keep going".
    pub(crate) async fn keep_going(&self, continued: usize, cancel: &CancellationToken) -> Option<String> {
        if continued >= MAX_STOP_HOOK_CONTINUATIONS as usize {
            return None;
        }
        let mut payload = HookPayload::new(HookEvent::Stop, "", "");
        payload.stop_hook_active = Some(continued > 0);
        let outcome = self.dispatch(HookEvent::Stop, None, payload, cancel).await;
        log_hook_lines(&self.bot_id, &hook_notice_lines(outcome.as_ref()));
        if cancel.is_cancelled() { None } else { hook_stop_continuation(outcome.as_ref()) }
    }

    /// Tells the SubagentStop hooks that a helper of this turn ended. Nobody waits for them.
    pub(crate) fn helper_ended(&self, ended: &SubagentTaskResult) {
        if let Some(hooks) = self.surface() {
            let status = serde_json::to_value(ended.status).unwrap_or_default();
            observe_subagent_stop(
                &hooks,
                &SubagentStop {
                    generation_id: &self.run,
                    run_id: &uuid::Uuid::new_v4().to_string(),
                    role: ended.role.as_str(),
                    label: &ended.label,
                    status: status.as_str().unwrap_or_default(),
                    summary: &ended.summary,
                },
            );
        }
    }
}
