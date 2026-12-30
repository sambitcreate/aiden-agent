//! Shortening a Bot's conversation (pi-durable `harness/compaction.js` and `generation.js:89-104`,
//! `:651-668`): before a request that would leave too little room, and once more when the provider
//! says that a request was too long. The summary is part of the Bot's turn: its model, its spending,
//! its Stop and its Resume.

use aiden_compaction::is_context_overflow;

use super::*;
use crate::bot_execution_scope::bot_execution_slot;
use crate::durable_harness::{EntryRecord, ModelFailures};
use crate::harness_host::SessionSlot;
use crate::model_requests::retry::{may_pass, wait_before_retry};
use crate::model_requests::shortening::{
    KEEP_RECENT_TOKENS, Limits, OVERFLOW, RESERVE_TOKENS, Range, Summary, THRESHOLD, context_tokens,
    has_outside_content, range_of, save_summary, summary_request, summary_system_prompt, summary_text,
    transcript_pieces,
};

/// When a Bot's conversation is shortened, and how much of it is kept.
#[derive(Debug, Clone)]
pub struct BotExecutionCompactionConfig {
    pub enabled: bool,
    /// Room left for the answer: above the window less this, the conversation is shortened first.
    pub reserve_tokens: usize,
    /// How much of the newest conversation stays as it is.
    pub keep_recent_tokens: usize,
    pub background_tokens: usize,
    pub call_slots: usize,
    pub first_slot_body_salt: Option<String>,
}

impl Default for BotExecutionCompactionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            reserve_tokens: 128,
            keep_recent_tokens: 0,
            background_tokens: 0,
            call_slots: 1,
            first_slot_body_salt: None,
        }
    }
}

impl BotExecutionCompactionConfig {
    /// Pi Durable's `DEFAULT_COMPACTION_POLICY` (`harness/agent.js:11`), which main's Bots run with
    /// (`BOT_HARNESS_SETTINGS`, harness-host.ts:55-58), without its head start in the background: a
    /// Bot shortens its conversation when it must, before the request that needs it.
    pub fn pi() -> Self {
        Self {
            enabled: true,
            reserve_tokens: RESERVE_TOKENS,
            keep_recent_tokens: KEEP_RECENT_TOKENS,
            ..Self::default()
        }
    }
}

/// A compaction about to run, as `beforeCompact` hooks read it.
#[derive(Clone)]
pub struct BotBeforeCompact {
    /// The conversation that is shortened.
    pub slot: SessionSlot,
    /// `threshold`, `overflow` or `manual`.
    pub reason: String,
    /// Whether `bot_memory` is offered on the turn.
    pub memory_offered: bool,
    pub conversation: Option<DurableConversation>,
    /// The entries being summarized away, oldest first.
    pub entries: Vec<EntryRecord>,
    /// The first entry kept as it is.
    pub first_kept: Option<u64>,
    /// The turn's signal: a Stop ends the compaction too.
    pub signal: Option<BotSignal>,
}

impl BotBeforeCompact {
    /// A compaction of everything `conversation` holds now, in the run that goes on.
    pub fn of(conversation: &DurableConversation, bot_id: &str, reason: &str) -> Self {
        Self {
            slot: bot_execution_slot(bot_id),
            reason: reason.to_owned(),
            memory_offered: false,
            conversation: Some(conversation.clone()),
            entries: conversation.context(None).map(|context| context.entries).unwrap_or_default(),
            first_kept: None,
            signal: conversation.running_signal(),
        }
    }
}

impl ExecutionInner {
    /// Shorten the conversation when the next request would leave too little room for its answer.
    pub(super) async fn make_room(
        self: &Arc<Self>,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        signal: BotSignal,
    ) -> Result<(), String> {
        if !self.compaction.enabled {
            return Ok(());
        }
        let run = match self.ensure_active_run(slot, conversation, signal.clone()).await {
            Ok(run) => run,
            Err(OpError::Blocked(error)) => return self.wait_unclaimed(slot, conversation, error, &signal).await,
            // The request says what is wrong, in the words the person knows.
            Err(OpError::Fatal(_)) => return Ok(()),
        };
        let Some(limits) = self.limits(&run) else { return Ok(()) };
        let entries = conversation.context(None).map_err(|error| error.to_string())?.entries;
        let tokens = context_tokens(&entries);
        let doc = read_bot_execution_doc(conversation, &run.task_id)?;
        let round = self.generation_round(conversation, run.start_entry_id);
        if doc.compaction_done || doc.compacted_rounds.contains(&round) {
            return Ok(());
        }
        if tokens < limits.blocking() {
            if self.compaction.background_tokens > 0 && tokens >= self.compaction.background_tokens {
                self.compact_in_background(&run, conversation)?;
            }
            return Ok(());
        }
        let Some((range, room)) = limits.before_request(entries) else { return Ok(()) };
        match self.compact_round(&run, conversation, round, THRESHOLD, range, room).await {
            Ok(()) => Ok(()),
            Err(OpError::Fatal(message)) => Err(message),
            Err(error) => self.finish_op_error(&run, conversation, error).await.map(drop),
        }
    }

    /// Whether the request `message` answers may go again, which [`Self::recover`] decides.
    pub(super) fn may_recover(&self, message: &AssistantMessage) -> bool {
        self.too_long(message) || (self.retry.is_some_and(|retry| retry.enabled) && may_pass(message))
    }

    /// Whether `message` says that its request was too long and the conversation can get shorter.
    fn too_long(&self, message: &AssistantMessage) -> bool {
        self.compaction.enabled && message.stop_reason == StopReason::Error && is_context_overflow(message, None)
    }

    /// A request failed: shorten the conversation when it was too long, once a request, or wait out a
    /// passing failure. `false` leaves the failure as the turn's end.
    pub(super) async fn recover(
        self: &Arc<Self>,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        failed: &AssistantMessage,
        before: ModelFailures,
        signal: BotSignal,
    ) -> Result<bool, String> {
        if !self.may_recover(failed) || self.ended_deferred(slot) {
            return Ok(false);
        }
        let run = self.run_for(slot, conversation, signal.clone()).await?;
        if self.too_long(failed) {
            return self.recover_overflow(&run, conversation, failed, signal).await;
        }
        if let Some(wait) = self.retry.and_then(|policy| wait_before_retry(&policy, failed, before.retries)) {
            // Noted first: the next try is a request of its own, also when the app closes meanwhile.
            let round = self.generation_round(conversation, run.start_entry_id);
            self.update_doc(conversation, &run.task_id, |doc| {
                doc.retried_rounds.push(round);
                Ok(())
            })?;
            tokio::time::sleep(wait).await;
            return Ok(true);
        }
        self.report_refusal(&run, failed).await;
        Ok(false)
    }

    async fn recover_overflow(
        self: &Arc<Self>,
        run: &Arc<ActiveRun>,
        conversation: &DurableConversation,
        refused: &AssistantMessage,
        signal: BotSignal,
    ) -> Result<bool, String> {
        match self.shorten_after_refusal(run, conversation).await {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error @ OpError::Blocked(_)) => {
                return self.finish_op_error(run, conversation, error).await.map(|_| false);
            }
            Err(OpError::Fatal(_)) if signal.aborted() => return Err("aborted".to_owned()),
            Err(OpError::Fatal(error)) => {
                eprintln!(
                    "aiden-bot-runtime: Bot {}: {}",
                    run.bot_id,
                    aiden_shared::redaction::redact_diagnostic_text(&error)
                );
            }
        }
        self.report_refusal(run, refused).await;
        Ok(false)
    }

    /// Now the failure is the turn's answer, for the person and for whoever waits.
    async fn report_refusal(&self, run: &ActiveRun, failed: &AssistantMessage) {
        self.report_provider_error(&run.bot_id, &run.claim, failed);
        self.report_reply(&run.slot, failed).await;
    }

    async fn shorten_after_refusal(
        self: &Arc<Self>,
        run: &Arc<ActiveRun>,
        conversation: &DurableConversation,
    ) -> Result<bool, OpError> {
        let Some(limits) = self.limits(run) else { return Ok(false) };
        let doc = read_bot_execution_doc(conversation, &run.task_id).map_err(OpError::fatal)?;
        let round = self.generation_round(conversation, run.start_entry_id);
        if doc.compaction_done || doc.compacted_rounds.contains(&round) {
            return Ok(false);
        }
        let entries = conversation.context(None).map_err(|error| OpError::fatal(error.to_string()))?.entries;
        let Some((range, room)) = limits.after_refusal(entries) else { return Ok(false) };
        self.compact_round(run, conversation, round, OVERFLOW, range, room).await?;
        Ok(true)
    }

    pub(super) async fn run_for(
        self: &Arc<Self>,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        signal: BotSignal,
    ) -> Result<Arc<ActiveRun>, String> {
        match self.ensure_active_run(slot, conversation, signal.clone()).await {
            Ok(run) => Ok(run),
            Err(OpError::Blocked(error)) => {
                self.wait_unclaimed(slot, conversation, error, &signal).await?;
                Err("aborted".to_owned())
            }
            Err(OpError::Fatal(error)) => Err(error),
        }
    }

    async fn wait_unclaimed(
        &self,
        slot: &SessionSlot,
        conversation: &DurableConversation,
        error: BotExecutionError,
        signal: &BotSignal,
    ) -> Result<(), String> {
        self.block_and_wait(slot, conversation, None, &empty_claim(slot.bot_id()), error, signal).await
    }

    /// The configured budgets, smaller for a window that cannot hold them.
    fn limits(&self, run: &ActiveRun) -> Option<Limits> {
        let settings = &self.compaction;
        Limits::new(settings.reserve_tokens, settings.keep_recent_tokens, run.runtime.context_window)
    }

    /// One compaction the turn waits for. The round is noted before the summary is saved: a crash in
    /// between can cost this turn its second try, never repeat a finished request with another body.
    async fn compact_round(
        self: &Arc<Self>,
        run: &Arc<ActiveRun>,
        conversation: &DurableConversation,
        round: usize,
        reason: &str,
        range: Range,
        room: usize,
    ) -> Result<(), OpError> {
        let _tidying = conversation.tidying();
        // The Bot's hooks and memory belong to its tools, which this turn may not have opened yet.
        let tool_names = self.refresh_tools_for_run(run, conversation, Vec::new()).await.map_err(OpError::from)?;
        self.wrap_registry_tools(&run.slot);
        let mut env = self.env_for(run, conversation, run.runtime.clone(), "pi.compaction", "compact", tool_names);
        env.attempt = u32::try_from(round).unwrap_or(u32::MAX).saturating_add(1);
        let summary = self.summarize(&env, reason, range, room).await?;
        self.update_doc(conversation, &run.task_id, |doc| {
            doc.compacted_rounds.push(round);
            if reason == OVERFLOW {
                doc.overflow_rounds.push(round);
            }
            Ok(())
        })
        .map_err(OpError::fatal)?;
        save_summary(conversation, reason, &summary).map_err(OpError::fatal)
    }

    fn compact_in_background(
        self: &Arc<Self>,
        run: &Arc<ActiveRun>,
        conversation: &DurableConversation,
    ) -> Result<(), String> {
        if self.background_compaction.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.update_doc(conversation, &run.task_id, |doc| {
            doc.compaction_done = true;
            Ok(())
        })?;
        let (inner, run, conversation) = (Arc::clone(self), Arc::clone(run), conversation.clone());
        tokio::spawn(async move {
            if let Some(enter) = &inner.on_background_compaction_enter {
                enter().await;
            }
            let resolved = with_bot_connector_task_scope(
                run.claim.connector_restriction.clone(),
                run.claim.connector_server_id.clone(),
                inner.port.resolve(run.bot_id.clone(), run.claim.clone(), run.signal.clone()),
            );
            if let Ok(runtime) = resolved.await {
                let entries = conversation.context(None).map(|context| context.entries).unwrap_or_default();
                if let Some(range) = range_of(entries, inner.compaction.keep_recent_tokens) {
                    let room = runtime.context_window;
                    let env =
                        inner.env_for(&run, &conversation, runtime.clone(), "pi.compaction", "compact", Vec::new());
                    if let Ok(summary) = inner.summarize(&env, THRESHOLD, range, room).await {
                        let _ = save_summary(&conversation, THRESHOLD, &summary);
                    }
                }
                runtime.release();
            }
            inner.background_compaction.store(false, Ordering::SeqCst);
        });
        Ok(())
    }

    /// The summary of `range`: a hook's, or the Bot's own model's. `room` is how many tokens of
    /// transcript one request may carry; a longer one is summarized piece by piece.
    async fn summarize(
        self: &Arc<Self>,
        env: &OpEnv,
        reason: &str,
        range: Range,
        room: usize,
    ) -> Result<Summary, OpError> {
        let Range { entries, first_kept } = range;
        let outside_content = has_outside_content(&entries);
        if let Some(text) = self.ask_before_compact(env, reason, &entries, first_kept).await? {
            return Ok(Summary { first_kept, text, outside_content });
        }
        let slots = self.compaction.call_slots.max(1);
        let mut text = String::new();
        for (index, piece) in transcript_pieces(&env.conversation, &entries, room).iter().enumerate() {
            let prompt = summary_request(piece, (index > 0).then_some(text.as_str()));
            for slot in 0..slots {
                let mut body = prompt.clone();
                if slot > 0 {
                    body.push_str(&format!("\n\nImprove this earlier summary (pass {}):\n{text}", slot + 1));
                } else if let Some(salt) = &self.compaction.first_slot_body_salt {
                    body.push_str(&format!("\n\n({salt})"));
                }
                let context =
                    StreamContext { system_prompt: Some(summary_system_prompt()), ..StreamContext::default() };
                let request = vec![json!({ "role": "user", "content": body })];
                let outcome = self.ask_for_summary(env, index * slots + slot, request, context).await?;
                text = match summary_text(&outcome.message) {
                    Ok(text) => text,
                    Err(error) => {
                        let error = format!("Compaction failed: {error}");
                        self.report_bad_summary(env, reason, outcome.message, &error);
                        return Err(OpError::fatal(error));
                    }
                };
            }
        }
        Ok(Summary { first_kept, text, outside_content })
    }

    /// One summary request, sent again after a passing failure (`compaction.js:138-143`). Each try is a
    /// phase of its own, so none is taken for the one before.
    async fn ask_for_summary(
        &self,
        env: &OpEnv,
        call_index: usize,
        request: Vec<Value>,
        context: StreamContext,
    ) -> Result<StreamOutcome, OpError> {
        let mut env = env.clone();
        let mut retries = 0;
        loop {
            let outcome = self.run_stream_operation(&env, call_index, request.clone(), false, context.clone()).await?;
            let wait = self.retry.and_then(|policy| wait_before_retry(&policy, &outcome.message, retries));
            let Some(wait) = wait else { return Ok(outcome) };
            retries += 1;
            env.phase = format!("compact-retry-{retries}");
            tokio::select! {
                () = env.task_signal.cancelled() => return Err(OpError::fatal("aborted")),
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// The turn ends without an answer, so the person is told why. What the provider refused for good
    /// was reported with its request, and a request it found too long is reported by its refusal.
    fn report_bad_summary(&self, env: &OpEnv, reason: &str, mut summary: AssistantMessage, error: &str) {
        let told =
            matches!(summary.stop_reason, StopReason::Error | StopReason::Aborted) && !self.may_recover(&summary);
        if reason == THRESHOLD && !told {
            summary.stop_reason = StopReason::Error;
            summary.error_message = Some(error.to_owned());
            self.report_provider_error(&env.bot_id, &env.claim, &summary);
        }
    }

    async fn ask_before_compact(
        self: &Arc<Self>,
        env: &OpEnv,
        reason: &str,
        entries: &[EntryRecord],
        first_kept: u64,
    ) -> Result<Option<String>, OpError> {
        let Some(hook) = self.before_compact.clone() else { return Ok(None) };
        let handle = Arc::new(BotExecutionRuntimeHandle::new(
            Arc::clone(self),
            env.slot.clone(),
            env.conversation.clone(),
            env.claim.clone(),
            env.runtime.clone(),
            env.task_id.clone(),
            env.scope_id.clone(),
            env.tool_names.clone(),
            env.kind.clone(),
            env.phase.clone(),
            env.task_signal.clone(),
            env.claim.id.clone(),
        ));
        let scope = BotExecutionScope {
            bot_id: env.bot_id.clone(),
            routine_id: env.slot.routine_id().map(str::to_owned),
            claim: BotExecutionClaimScope {
                id: env.claim.id.clone(),
                bot_id: env.claim.bot_id.clone(),
                request_id: env.claim.request_id.clone(),
                connector_server_id: env.claim.connector_server_id.clone(),
                connector_restriction: env.claim.connector_restriction.clone(),
            },
            task_id: env.task_id.clone(),
            request_ids: vec![env.claim.request_id.clone()],
            scope_id: Some(env.scope_id.clone()),
        };
        let asked = hook(BotBeforeCompact {
            slot: env.slot.clone(),
            reason: reason.to_owned(),
            memory_offered: false,
            conversation: Some(env.conversation.clone()),
            entries: entries.to_vec(),
            first_kept: Some(first_kept),
            signal: Some(env.task_signal.clone()),
        });
        let answer = with_bot_connector_task_scope(
            env.claim.connector_restriction.clone(),
            env.claim.connector_server_id.clone(),
            with_bot_execution_scope(scope, with_execution_runtime(handle, asked)),
        )
        .await;
        match answer {
            Ok(summary) => Ok(summary.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())),
            Err(_) if env.task_signal.aborted() => Err(OpError::fatal("aborted")),
            Err(error) => Err(OpError::blocked(BotExecutionErrorKind::Unavailable, error)),
        }
    }
}
