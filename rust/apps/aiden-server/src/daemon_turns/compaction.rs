//! When `aiden serve` and `aiden run` compact a chat, and what a compaction keeps: Pi's
//! `_checkCompaction` with the budgets of `packages/cli/src/daemon-compaction-memory.ts`. A chat is
//! compacted before a turn's first request, between two steps, after a reply, and when a provider
//! says the request was too large. A kept tail that would fill the window moves into the summary too.

use std::path::Path;
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::{CompactionAppend, EntryKind, SessionEntry, SessionPort, build_context_entries};
use aiden_compaction::engine::{
    CompactionSettings, Preparation, SummaryRetryPolicy, compute_file_lists, estimate_context_tokens, estimate_tokens,
    prepare_compaction,
};
use aiden_compaction::{bound_preparation_retained_tail, feasible_settings};
use aiden_hooks::surface::{HookLinesReporter, SurfaceHooks};
use aiden_hooks::types::{HookEvent, HookPayload};
use aiden_hooks::workspace_chat::mark_workspace_chat_compacted;
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::types::{Message, Model, Usage};
use aiden_shared::provider_failure::provider_error_log_label;

use super::summary::{CompactionInput, compact_without_memory_facts};
use super::{
    CanonicalDirectoryIdentity, CliAuthorityCheck, CliModelRuntime, CliWorkspace, DaemonBotTurn, DaemonChats,
    DaemonGenerationRun, OneShotTurn, TurnEvent, WorkspaceAccess, WrittenCompaction, access_for, access_for_workspace,
    assert_canonical_directory_identity, bridge_cancel_to_signal, lock,
};

/// The trigger of a model that reports no context window.
const UNKNOWN_WINDOW_TRIGGER_TOKENS: f64 = 16_000.0;

/// Why a chat is compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionReason {
    /// Its context came near the model's window.
    Threshold,
    /// The model refused a request as too large, or ran out of room while it answered.
    Overflow,
}

impl CompactionReason {
    /// Pi's name for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Threshold => "threshold",
            Self::Overflow => "overflow",
        }
    }

    fn failure(self, error: &str) -> String {
        match self {
            Self::Threshold => format!("Auto-compaction failed: {error}"),
            Self::Overflow => format!("Context overflow recovery failed: {error}"),
        }
    }
}

/// What one turn's compactions need, whichever step they follow.
pub(super) struct TurnCompaction<'a, F> {
    pub(super) stream_id: &'a str,
    pub(super) chat_id: &'a str,
    pub(super) run: &'a Arc<DaemonGenerationRun>,
    pub(super) session: &'a JournalSession,
    pub(super) settings: CompactionSettings,
    pub(super) retry: SummaryRetryPolicy,
    pub(super) runtime: &'a CliModelRuntime,
    pub(super) model: &'a Model,
    pub(super) api_key: Option<&'a str>,
    pub(super) workspace: &'a CliWorkspace,
    pub(super) workspace_root: Option<&'a Path>,
    pub(super) pinned_workspace: Option<&'a CanonicalDirectoryIdentity>,
    pub(super) has_workspace_access: bool,
    /// The Bot of an old Bot chat. Its access and its memory are its own, not the workspace's.
    pub(super) bot: Option<&'a DaemonBotTurn>,
    pub(super) hooks: Option<&'a SurfaceHooks>,
    pub(super) report_hooks: &'a HookLinesReporter,
    pub(super) thinking_level: Option<&'a str>,
    pub(super) one_shot: Option<&'a OneShotTurn>,
    pub(super) send: &'a F,
}

impl<F> TurnCompaction<'_, F> {
    pub(super) fn report(&self, event: TurnEvent) {
        if let Some(one_shot) = self.one_shot {
            (one_shot.on_event)(&event);
        }
    }

    /// `PreCompact`, which only watches: a hook that fails or is slow changes nothing.
    fn observe(&self, reason: CompactionReason) {
        let Some(hooks) = self.hooks else { return };
        let mut payload = HookPayload::new(HookEvent::PreCompact, self.chat_id, &self.workspace.folder_path);
        payload.trigger = Some("auto".to_owned());
        payload.extra.insert("aiden_reason".to_owned(), serde_json::Value::from(reason.as_str()));
        let key = format!("PreCompact:{}:{}:{}", self.chat_id, self.stream_id, reason.as_str());
        hooks.observe(HookEvent::PreCompact, payload, Some(key), Some(Arc::clone(self.report_hooks)));
    }
}

/// The tokens a request's prompt took, wherever the provider counted them: cached parts are not in
/// `input`.
pub(super) fn prompt_tokens(usage: &Usage) -> u64 {
    (usage.input + usage.cache_read + usage.cache_write).max(0.0) as u64
}

/// The size of the newest prompt in a journal, once a provider has reported one.
pub(super) fn last_prompt_tokens(branch: &[SessionEntry]) -> Option<u64> {
    branch.iter().rev().find_map(|entry| match &entry.kind {
        EntryKind::Message { message: AgentMessage::Assistant(reply) } => {
            Some(prompt_tokens(&reply.usage)).filter(|tokens| *tokens > 0)
        }
        _ => None,
    })
}

/// How full the context is. The newest usage counts everything before it, cached or not, so only what
/// came later is estimated. Replies kept from before a compaction report the context it replaced.
fn context_tokens(branch: &[SessionEntry]) -> f64 {
    let since = branch.iter().rposition(|e| matches!(e.kind, EntryKind::Compaction { .. })).map_or(0, |at| at + 1);
    // A provider that counts only its own output has not reported the context.
    if last_prompt_tokens(&branch[since..]).is_some() {
        return estimate_context_tokens(&build_context_entries(&branch[since..])).tokens;
    }
    build_context_entries(branch).iter().map(estimate_tokens).sum()
}

/// Pi's budgets, bound to a small window, and the context size that triggers a compaction.
fn budgets(model: &Model, settings: CompactionSettings) -> Option<(CompactionSettings, f64)> {
    if !settings.enabled {
        return None;
    }
    if model.context_window <= 0.0 {
        return Some((settings, UNKNOWN_WINDOW_TRIGGER_TOKENS));
    }
    let settings = feasible_settings(settings, model.context_window).ok()?;
    Some((settings, model.context_window - settings.reserve_tokens))
}

/// The messages a compaction summarizes and keeps, and whether it cut the kept tail short.
/// `None` when nothing would be summarized.
fn plan(branch: &[SessionEntry], settings: CompactionSettings, model: &Model) -> Option<(Preparation, bool)> {
    let raw = prepare_compaction(branch, settings)?;
    let bounded = (model.context_window > 0.0).then(|| bound_preparation_retained_tail(&raw, model)).flatten();
    let shortened = bounded.is_some();
    let preparation = bounded.unwrap_or(raw);
    let empty = preparation.messages_to_summarize.is_empty() && preparation.turn_prefix_messages.is_empty();
    (!empty).then_some((preparation, shortened))
}

impl DaemonChats {
    /// Compacts the chat when its context, with what `next` adds to it, reached the trigger and holds
    /// more than the kept tail. Returns whether a checkpoint was written, so a running turn continues
    /// from the journal.
    pub(super) async fn compact_turn<F: Fn(&str, Value)>(
        &self,
        turn: &TurnCompaction<'_, F>,
        next: &[Message],
    ) -> Result<bool, String> {
        let Some((settings, trigger)) = budgets(turn.model, turn.settings) else { return Ok(false) };
        let branch = turn.session.branch().await.map_err(|e| e.0)?;
        let added: f64 = next.iter().map(|message| estimate_tokens(&message_to_agent(message))).sum();
        let tokens = context_tokens(&branch);
        if tokens + added < trigger {
            return Ok(false);
        }
        self.write_checkpoint(turn, &branch, settings, tokens, CompactionReason::Threshold).await
    }

    /// Makes room after the model had none left. Returns whether the request can be sent again.
    pub(super) async fn compact_overflow<F: Fn(&str, Value)>(
        &self,
        turn: &TurnCompaction<'_, F>,
    ) -> Result<bool, String> {
        let Some((settings, _)) = budgets(turn.model, turn.settings) else { return Ok(false) };
        let branch = turn.session.branch().await.map_err(|e| e.0)?;
        let tokens = context_tokens(&branch);
        self.write_checkpoint(turn, &branch, settings, tokens, CompactionReason::Overflow).await
    }

    async fn write_checkpoint<F: Fn(&str, Value)>(
        &self,
        turn: &TurnCompaction<'_, F>,
        branch: &[SessionEntry],
        settings: CompactionSettings,
        tokens_before: f64,
        reason: CompactionReason,
    ) -> Result<bool, String> {
        let TurnCompaction { stream_id, chat_id, run, session, model, .. } = *turn;
        let Some((preparation, tail_shortened)) = plan(branch, settings, model) else { return Ok(false) };
        if let Some(bot) = turn.bot {
            (bot.revalidate_before_effect)().await?;
        }
        let told = lock(&self.memory_facts_told).get(chat_id).cloned().unwrap_or_default();
        let approved = self.approved_memory_facts(turn.workspace_root.filter(|_| turn.bot.is_none()));
        // Repeating a request that was too large would only fail again.
        let prefix = (reason == CompactionReason::Threshold)
            .then(|| lock(&self.session_prefixes).get(chat_id).cloned())
            .flatten();
        let context = build_context_entries(branch);
        let last_reply = match context.last() {
            Some(AgentMessage::Assistant(reply)) => Some(reply),
            _ => None,
        };
        let check = self.compaction_authority(turn);
        let runtime = turn.runtime.clone();
        runtime.bind_authority(Arc::clone(&check));
        let ended =
            |written: Option<WrittenCompaction>, aborted: bool, error: Option<String>| TurnEvent::CompactionEnd {
                reason,
                will_retry: written.is_some() && reason == CompactionReason::Overflow,
                written: written.map(Box::new),
                aborted,
                error,
            };
        turn.report(TurnEvent::CompactionStart { reason });
        turn.observe(reason);
        // Tied to the run, so a stop or shutdown aborts the summary at once.
        let abort = AbortHandle::new();
        run.set_abort_handle(Some(abort.clone()));
        let (signal, stopped) = bridge_cancel_to_signal(&run.cancel);
        let outcome = compact_without_memory_facts(CompactionInput {
            runtime: &runtime,
            model,
            api_key: turn.api_key,
            thinking_level: turn.thinking_level,
            preparation: &preparation,
            told_facts: &told,
            approved_facts: &approved,
            cached_prefix: prefix.as_ref().zip(last_reply),
            tail_shortened,
            branch_entries: branch,
            retry: turn.retry,
            assert_authority: Some(&check),
            signal,
            abort,
        })
        .await;
        stopped.abort();
        run.set_abort_handle(None);
        if run.stop_requested() {
            turn.report(ended(None, true, None));
            return Err("Generation cancelled.".to_owned());
        }
        match outcome {
            Ok(Some(summary)) => {
                let (read_files, modified_files) = compute_file_lists(&preparation.file_ops);
                let details = (!read_files.is_empty() || !modified_files.is_empty())
                    .then(|| json!({ "readFiles": read_files, "modifiedFiles": modified_files }));
                session
                    .append_compaction(CompactionAppend {
                        id: format!("compact_{}", uuid::Uuid::new_v4().simple()),
                        summary: summary.text.clone(),
                        retained_tail: preparation.retained_tail,
                        tokens_before,
                        details: details.clone(),
                        usage: summary.usage.clone(),
                    })
                    .await
                    .map_err(|e| e.0)?;
                lock(&self.session_prefixes).remove(chat_id);
                // The chat's next SessionStart hook is told that its history was compacted.
                if turn.bot.is_none() {
                    mark_workspace_chat_compacted(chat_id);
                }
                let kept = turn.session.branch().await.map_err(|e| e.0)?;
                let written = WrittenCompaction {
                    summary: summary.text,
                    tokens_before,
                    tokens_after: context_tokens(&kept),
                    usage: summary.usage,
                    details,
                };
                turn.report(ended(Some(written), false, None));
                Ok(true)
            }
            // The summary restated a removed or told memory fact, so policy discarded it.
            Ok(None) => {
                turn.report(ended(None, false, None));
                Ok(false)
            }
            Err(error) => {
                // The provider's own words can repeat the key it refused, and this line goes to `serve.log`.
                let label = provider_error_log_label(&error);
                self.log_diagnostic(&format!("auto-compaction failed for {chat_id}: {label}"));
                turn.report(ended(None, false, Some(reason.failure(&label))));
                let message = format!("The conversation could not be compacted ({label}).");
                (turn.send)(
                    "chat:status",
                    json!({ "streamId": stream_id, "phase": "compaction_failed", "message": message }),
                );
                Ok(false)
            }
        }
    }

    /// Whether the turn may still act for its workspace, checked before each summary request.
    fn compaction_authority<F>(&self, turn: &TurnCompaction<'_, F>) -> CliAuthorityCheck {
        let run = Arc::clone(turn.run);
        let pinned = turn.pinned_workspace.cloned();
        let (workspace_id, folder) = (turn.workspace.id.clone(), turn.workspace.folder_path.clone());
        let state_dir = self.state_dir.clone();
        // A Bot's turn is stopped when its access ends, which this asks first.
        let has_workspace_access = turn.has_workspace_access && turn.bot.is_none();
        Arc::new(move || {
            if run.stop_requested() {
                return Err("Compaction cancelled.".to_owned());
            }
            if let Some(pinned) = &pinned {
                assert_canonical_directory_identity(pinned)?;
            }
            if has_workspace_access
                && (access_for_workspace(&state_dir, &workspace_id) == WorkspaceAccess::None
                    || access_for(&state_dir, Path::new(&folder)) == WorkspaceAccess::None)
            {
                return Err("Workspace instruction access changed.".to_owned());
            }
            Ok(())
        })
    }
}

pub(super) fn message_to_agent(msg: &Message) -> AgentMessage {
    match msg {
        Message::System(s) => AgentMessage::System(s.clone()),
        Message::User(u) => AgentMessage::User(u.clone()),
        Message::Assistant(a) => AgentMessage::Assistant(a.clone()),
        Message::ToolResult(t) => AgentMessage::ToolResult(t.clone().into()),
    }
}
