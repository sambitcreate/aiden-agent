//! The person's hooks in a Bot's older chats on `aiden serve`, which nobody watches: the global ones and
//! the Bot's own, run in the Bot's folder (`packages/cli/src/daemon-chats.ts:613`). A durable Bot's turns
//! run theirs through the shared runtime (`serve_startup/bot/hooks.rs`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_hooks::{
    HookDispatcher, HookEvent, HookLinesReporter, HookOutcome, HookPayload, HookPermissionDecision, HookService,
    SurfaceHooks, bot_hooks_without_folder, bot_surface_hooks, hook_block_text, hook_lines_for_log, hook_notice_lines,
    hook_post_tool_additions, hook_stop_message, hook_tool_payload,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// The hooks of one turn.
pub(crate) struct BotTurnHooks {
    service: Option<Arc<HookService>>,
    bot_id: String,
    folder: PathBuf,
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

/// What the hooks around one call said.
pub(crate) struct HookAnswer {
    /// Why the call may not run.
    pub(crate) blocked: Option<String>,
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
        Self { blocked: None, addition, notices, stop: stop.is_some() }
    }
}

/// Writes what hooks print for the person to the server's log: a Bot's conversation has no row for it.
pub(crate) fn log_hook_lines(bot_id: &str, lines: &[String]) {
    for line in hook_lines_for_log(lines) {
        eprintln!("aiden: Bot {bot_id} hook: {line}");
    }
}

/// The name hooks know a tool by.
pub(crate) fn hook_name(tool: &str) -> &str {
    if tool == "subagents" { "subagent" } else { tool }
}

impl BotTurnHooks {
    pub(crate) fn new(service: Option<Arc<HookService>>, bot_id: &str, folder: PathBuf) -> Self {
        let run = uuid::Uuid::new_v4().simple().to_string();
        Self { service, bot_id: bot_id.to_owned(), folder, run, calls: AtomicU64::new(0) }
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
        let payload = hook_tool_payload(HookEvent::PreToolUse, name, call.args, Some(call.id));
        let outcome = self.dispatch(HookEvent::PreToolUse, Some(name), payload, cancel).await;
        if cancel.is_cancelled() {
            return Err("The turn stopped before the hook answered.".to_owned());
        }
        let context = outcome.as_ref().and_then(|outcome| outcome.additional_context.clone());
        let mut answer = HookAnswer::new(outcome.as_ref(), context);
        answer.blocked = outcome.as_ref().and_then(|outcome| match outcome.decision {
            Some(HookPermissionDecision::Deny) => Some(hook_block_text(outcome)),
            Some(HookPermissionDecision::Ask) => {
                Some(format!("{} No one is here to approve it on this turn.", hook_block_text(outcome)))
            }
            _ => None,
        });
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
}
