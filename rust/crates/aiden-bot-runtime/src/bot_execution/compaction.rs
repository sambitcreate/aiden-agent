//! Shortening a Bot's conversation (pi-durable `harness/compaction.js` and `generation.js:89-104`,
//! `:651-668`): before a request that would leave too little room, and once more when the provider
//! says that a request was too long. The summary is part of the Bot's turn: its model, its spending,
//! its Stop and its Resume.

use aiden_bots::memory::compaction::{
    pi_summarization_system_prompt, serialize_for_summary, steered_transcript_prompt, with_unattended_summary_labels,
};
use aiden_bots::memory::review::memory_provenance;
use aiden_compaction::engine::calculate_context_tokens;
use aiden_compaction::{CompactionSettings, feasible_settings, is_context_overflow};

use super::*;
use crate::bot_compaction::{DurableMemoryConversation, durable_to_memory_entry};
use crate::durable_harness::EntryRecord;
use crate::proactive::tools::{COMPACTED_OUTSIDE_CONTENT_KEY, entry_brings_outside_content};

/// The conversation outgrew the model's window (pi-durable `generation.js:95`).
const THRESHOLD: &str = "threshold";
/// The provider refused a request as too long (pi-durable `generation.js:663`).
const OVERFLOW: &str = "overflow";

/// What a picture counts for (pi-ai `utils/estimate.js`).
const IMAGE_CHARS: usize = 4_800;
/// A summary request always takes this much transcript, whatever window the model says it has.
const MIN_TRANSCRIPT_TOKENS: usize = 4_000;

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
        Self { enabled: true, reserve_tokens: 16_384, keep_recent_tokens: 20_000, ..Self::default() }
    }
}

/// A compaction about to run, as `beforeCompact` hooks read it.
#[derive(Clone)]
pub struct BotBeforeCompact {
    pub bot_id: String,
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
    /// A compaction of everything `conversation` holds now.
    pub fn of(conversation: &DurableConversation, bot_id: &str, reason: &str) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            reason: reason.to_owned(),
            memory_offered: false,
            conversation: Some(conversation.clone()),
            entries: conversation.context(None).map(|context| context.entries).unwrap_or_default(),
            first_kept: None,
            signal: conversation.running_signal(),
        }
    }
}

/// What one compaction replaces, and with what.
struct Summary {
    first_kept: u64,
    text: String,
    /// Whether it may repeat what the person did not write.
    outside_content: bool,
}

/// The entries a compaction summarizes, and the first one it keeps.
struct Range {
    entries: Vec<EntryRecord>,
    first_kept: u64,
}

/// Bytes a request spends on `value`: at four a token, close for English and not too low for others.
fn text_bytes(value: Option<&Value>) -> usize {
    match value {
        Some(Value::String(text)) => text.len(),
        Some(Value::Null) | None => 0,
        Some(other) => other.to_string().len(),
    }
}

/// `estimateMessageTokens` over a saved message.
fn message_tokens(message: &Value) -> usize {
    let content = match message.get("content") {
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text") => text_bytes(part.get("text")),
                Some("thinking") => text_bytes(part.get("thinking")),
                Some("toolCall") => text_bytes(part.get("name")) + text_bytes(part.get("arguments")),
                Some("image") => IMAGE_CHARS,
                _ => 0,
            })
            .sum(),
        content => text_bytes(content),
    };
    let sections = message.get("sections").and_then(Value::as_object);
    let sections = sections.map_or(0, |sections| sections.values().map(|text| text_bytes(Some(text))).sum());
    (content + sections).div_ceil(4)
}

fn entry_tokens(entry: &EntryRecord) -> usize {
    entry.model.iter().map(message_tokens).sum()
}

fn is_system(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("system")
}

/// The context size the provider measured for the request `message` answered, with the answer.
fn measured_tokens(message: &Value) -> Option<usize> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let usage: Usage = serde_json::from_value(message.get("usage")?.clone()).ok()?;
    let tokens = calculate_context_tokens(&usage);
    (tokens > 0.0).then_some(tokens as usize)
}

/// `estimateContext`: what the provider measured last since the newest summary, and an estimate of
/// what came after it.
fn context_tokens(entries: &[EntryRecord]) -> usize {
    let head = entries.first().filter(|entry| entry.head.is_some()).map_or(0, |entry| entry.id);
    let mut tokens = 0;
    for entry in entries.iter().rev() {
        for message in entry.model.iter().rev() {
            if entry.id > head
                && let Some(measured) = measured_tokens(message)
            {
                return tokens + measured;
            }
            tokens += message_tokens(message);
        }
    }
    tokens
}

/// `isCandidate`: whether the kept conversation may start at `index`, so no tool result loses its call.
fn may_start_at(entries: &[EntryRecord], index: usize) -> bool {
    let role = |message: &Value| message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
    match entries[index].model.first().map(role).as_deref() {
        Some("assistant") => return true,
        Some("user") => {}
        _ => return false,
    }
    let before = entries[..index].iter().rev().find_map(|entry| entry.model.iter().rfind(|m| role(m) == "assistant"));
    let calls: HashSet<&str> = before
        .and_then(|message| message.get("content").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("toolCall"))
        .filter_map(|part| part.get("id").and_then(Value::as_str))
        .collect();
    if calls.is_empty() {
        return true;
    }
    for message in entries[index..].iter().flat_map(|entry| &entry.model) {
        match role(message).as_str() {
            "assistant" => return true,
            "toolResult" if message.get("toolCallId").and_then(Value::as_str).is_some_and(|id| calls.contains(id)) => {
                return false;
            }
            _ => {}
        }
    }
    true
}

/// `selectCut`: the index of the first entry kept, or `None` when there is nothing to summarize.
fn select_cut(entries: &[EntryRecord], keep_recent_tokens: usize) -> Option<usize> {
    let start = usize::from(entries.first().is_some_and(|entry| entry.head.is_some()));
    let mut kept = 0;
    let oldest_kept = (start..entries.len()).rev().find(|index| {
        kept += entry_tokens(&entries[*index]);
        kept >= keep_recent_tokens
    })?;
    let cut = (oldest_kept..entries.len())
        .find(|index| may_start_at(entries, *index))
        .or_else(|| (start..oldest_kept).rev().find(|index| may_start_at(entries, *index)))?;
    entries[start..cut].iter().any(|entry| !entry.model.iter().all(is_system)).then_some(cut)
}

/// A cut that keeps no more than `most_tokens`, or else the least it can: the message being answered.
fn latest_cut(entries: &[EntryRecord], most_tokens: usize) -> Option<usize> {
    let start = usize::from(entries.first().is_some_and(|entry| entry.head.is_some()));
    let (mut kept, mut cut) = (0, None);
    for index in (start..entries.len()).rev() {
        kept += entry_tokens(&entries[index]);
        if cut.is_some() && kept > most_tokens {
            break;
        }
        if may_start_at(entries, index) {
            cut = Some(index);
        }
    }
    cut.filter(|cut| entries[start..*cut].iter().any(|entry| !entry.model.iter().all(is_system)))
}

/// The transcript in pieces of at most `limit` bytes, split between messages where that is possible.
fn pieces(messages: Vec<String>, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for message in messages {
        let mut rest = message.as_str();
        while !rest.is_empty() {
            let room = rest.floor_char_boundary(limit.max(4));
            let (piece, left) = rest.split_at(room);
            rest = left;
            match out.last_mut() {
                Some(last) if last.len() + piece.len() + 2 <= limit => {
                    last.push_str("\n\n");
                    last.push_str(piece);
                }
                _ => out.push(piece.to_owned()),
            }
        }
    }
    out
}

/// `summaryText`: the text of a clean stop without a tool call. Anything else is not a summary, and
/// the conversation stays as it is.
fn summary_text(message: &AssistantMessage) -> Result<String, String> {
    match message.stop_reason {
        StopReason::Stop => {}
        StopReason::Length => {
            return Err("Summarization hit the token limit; the summary is incomplete".to_owned());
        }
        StopReason::ToolUse => return Err("Summarization attempted to call a tool".to_owned()),
        reason => {
            let error = message.error_message.as_deref().filter(|error| !error.is_empty());
            return Err(format!("Summarization failed: {}", error.unwrap_or(reason.as_str())));
        }
    }
    if message.content.iter().any(|part| matches!(part, Content::ToolCall(_))) {
        return Err("Summarization attempted to call a tool".to_owned());
    }
    let text = assistant_text(message).trim().to_owned();
    if text.is_empty() { Err("Summarization produced no text".to_owned()) } else { Ok(text) }
}

impl ExecutionInner {
    /// Shorten the conversation when the next request would leave too little room for its answer.
    pub(super) async fn make_room(
        self: &Arc<Self>,
        bot_id: &str,
        conversation: &DurableConversation,
        signal: BotSignal,
    ) -> Result<(), String> {
        if !self.compaction.enabled {
            return Ok(());
        }
        let run = match self.ensure_active_run(bot_id, conversation, signal.clone()).await {
            Ok(run) => run,
            Err(OpError::Blocked(error)) => return self.wait_unclaimed(bot_id, conversation, error, &signal).await,
            // The request says what is wrong, in the words the person knows.
            Err(OpError::Fatal(_)) => return Ok(()),
        };
        let Some(limits) = self.limits(&run) else { return Ok(()) };
        let entries = conversation.context(None).map_err(|error| error.to_string())?.entries;
        let tokens = context_tokens(&entries);
        let blocking = run.runtime.context_window.saturating_sub(limits.reserve_tokens as usize);
        let doc = read_bot_execution_doc(conversation, &run.task_id)?;
        let round = self.generation_round(conversation, run.start_entry_id);
        if doc.compaction_done || doc.compacted_rounds.contains(&round) {
            return Ok(());
        }
        if tokens < blocking {
            if self.compaction.background_tokens > 0 && tokens >= self.compaction.background_tokens {
                self.compact_in_background(&run, conversation)?;
            }
            return Ok(());
        }
        let Some(range) = range_of(entries, limits.keep_recent_tokens as usize) else { return Ok(()) };
        let room = blocking * 3 / 4;
        match self.compact_round(&run, conversation, round, THRESHOLD, range, room).await {
            Ok(()) => Ok(()),
            Err(OpError::Fatal(message)) => Err(message),
            Err(error) => self.finish_op_error(&run, conversation, error).await.map(drop),
        }
    }

    /// Whether `message` says that its request was too long, which [`Self::recover_overflow`] answers.
    pub(super) fn may_recover(&self, message: &AssistantMessage) -> bool {
        self.compaction.enabled && message.stop_reason == StopReason::Error && is_context_overflow(message, None)
    }

    /// The provider refused a request as too long: shorten the conversation so it can go again.
    /// `false` leaves the refusal as the turn's end: once a request, or nothing left to shorten.
    pub(super) async fn recover_overflow(
        self: &Arc<Self>,
        bot_id: &str,
        conversation: &DurableConversation,
        refused: &AssistantMessage,
        signal: BotSignal,
    ) -> Result<bool, String> {
        if !self.may_recover(refused) {
            return Ok(false);
        }
        let run = self.run_for(bot_id, conversation, signal.clone()).await?;
        match self.shorten_after_refusal(&run, conversation).await {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error @ OpError::Blocked(_)) => {
                return self.finish_op_error(&run, conversation, error).await.map(|_| false);
            }
            Err(OpError::Fatal(_)) if signal.aborted() => return Err("aborted".to_owned()),
            Err(OpError::Fatal(error)) => {
                eprintln!(
                    "aiden-bot-runtime: Bot {bot_id}: {}",
                    aiden_shared::redaction::redact_diagnostic_text(&error)
                );
            }
        }
        // Now the refusal is the turn's answer, for the person and for whoever waits.
        self.report_provider_error(&run.bot_id, &run.claim, refused);
        self.report_reply(bot_id, refused).await;
        Ok(false)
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
        // The window the model declares may be larger than the real one, so what is known to be too
        // much sets the measure: keep at most a third of what was said, summarize half of it at a time.
        let refused = context_tokens(&entries);
        let said = entries.iter().flat_map(|entry| &entry.model).filter(|message| !is_system(message));
        let keep = (limits.keep_recent_tokens as usize).min(said.map(message_tokens).sum::<usize>() / 3);
        let Some(range) = latest_cut(&entries, keep).map(|cut| range_at(entries, cut)) else { return Ok(false) };
        let room = (run.runtime.context_window.saturating_sub(limits.reserve_tokens as usize)).min(refused) / 2;
        self.compact_round(run, conversation, round, OVERFLOW, range, room).await?;
        Ok(true)
    }

    pub(super) async fn run_for(
        self: &Arc<Self>,
        bot_id: &str,
        conversation: &DurableConversation,
        signal: BotSignal,
    ) -> Result<Arc<ActiveRun>, String> {
        match self.ensure_active_run(bot_id, conversation, signal.clone()).await {
            Ok(run) => Ok(run),
            Err(OpError::Blocked(error)) => {
                self.wait_unclaimed(bot_id, conversation, error, &signal).await?;
                Err("aborted".to_owned())
            }
            Err(OpError::Fatal(error)) => Err(error),
        }
    }

    async fn wait_unclaimed(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        error: BotExecutionError,
        signal: &BotSignal,
    ) -> Result<(), String> {
        self.block_and_wait(bot_id, conversation, None, &empty_claim(bot_id), error, signal).await
    }

    /// The configured budgets, smaller for a window that cannot hold them.
    fn limits(&self, run: &ActiveRun) -> Option<CompactionSettings> {
        let settings = CompactionSettings {
            enabled: true,
            reserve_tokens: self.compaction.reserve_tokens as f64,
            keep_recent_tokens: self.compaction.keep_recent_tokens as f64,
        };
        feasible_settings(settings, run.runtime.context_window as f64).ok()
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
        self.wrap_registry_tools(&run.bot_id);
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
        save_summary(conversation, reason, &summary)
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
        let outside_content = entries.iter().any(entry_brings_outside_content);
        if let Some(text) = self.ask_before_compact(env, reason, &entries, first_kept).await? {
            return Ok(Summary { first_kept, text, outside_content });
        }
        let mut pieces = pieces(labelled_transcript(&env.conversation, &entries), room.max(MIN_TRANSCRIPT_TOKENS) * 4);
        if pieces.is_empty() {
            // Pictures alone have no transcript; the model says so rather than nobody.
            pieces.push(String::new());
        }
        let slots = self.compaction.call_slots.max(1);
        let mut text = String::new();
        for (index, piece) in pieces.iter().enumerate() {
            let transcript = if index == 0 { piece.clone() } else { format!("[Earlier summary]: {text}\n\n{piece}") };
            for slot in 0..slots {
                let mut body = steered_transcript_prompt(&transcript, None);
                if slot > 0 {
                    body.push_str(&format!("\n\nImprove this earlier summary (pass {}):\n{text}", slot + 1));
                } else if let Some(salt) = &self.compaction.first_slot_body_salt {
                    body.push_str(&format!("\n\n({salt})"));
                }
                let context = StreamContext {
                    system_prompt: Some(pi_summarization_system_prompt().to_owned()),
                    ..StreamContext::default()
                };
                let request = vec![json!({ "role": "user", "content": body })];
                let outcome = self.run_stream_operation(env, index * slots + slot, request, false, context).await?;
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

    /// The turn ends without an answer, so the person is told why. What the provider itself refused
    /// was reported with its request, and a request it found too long is reported by its refusal.
    fn report_bad_summary(&self, env: &OpEnv, reason: &str, mut summary: AssistantMessage, error: &str) {
        if reason == THRESHOLD && !matches!(summary.stop_reason, StopReason::Error | StopReason::Aborted) {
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
            env.bot_id.clone(),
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
            bot_id: env.bot_id.clone(),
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

fn range_of(entries: Vec<EntryRecord>, keep_recent_tokens: usize) -> Option<Range> {
    let cut = select_cut(&entries, keep_recent_tokens)?;
    Some(range_at(entries, cut))
}

fn range_at(mut entries: Vec<EntryRecord>, cut: usize) -> Range {
    let first_kept = entries[cut].id;
    entries.truncate(cut);
    Range { entries, first_kept }
}

/// The entries as the summarizer reads them, one text a message. What no person wrote says so
/// (`withUnattendedSummaryLabels`, bot-memory/compaction.ts), or a summary would turn it into the
/// person's words.
fn labelled_transcript(conversation: &DurableConversation, entries: &[EntryRecord]) -> Vec<String> {
    let entries: Vec<_> = entries.iter().map(durable_to_memory_entry).collect();
    let messages: Vec<_> = entries.iter().filter_map(|entry| entry.model.as_ref()).flatten().cloned().collect();
    let floor = entries.first().map(|entry| entry.id.as_str());
    let provenance = memory_provenance(&DurableMemoryConversation(conversation.clone()), floor).unwrap_or_default();
    with_unattended_summary_labels(&messages, &entries, &provenance)
        .into_iter()
        .map(|message| serialize_for_summary(&[message]))
        .filter(|text| !text.is_empty())
        .collect()
}

fn save_summary(conversation: &DurableConversation, reason: &str, summary: &Summary) -> Result<(), OpError> {
    let data = json!({ "reason": reason, COMPACTED_OUTSIDE_CONTENT_KEY: summary.outside_content });
    conversation
        .append_compaction(Some(summary.first_kept), Some(data), &summary.text)
        .map(drop)
        .map_err(|error| OpError::fatal(error.to_string()))
}
