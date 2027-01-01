//! What a Bot without an execution service does around its model requests, as pi-durable does for the
//! CLI's Bots (`generation.js:89-104`, `:651-677`): shorten a conversation that leaves no room for the
//! answer or was refused as too long, and send a request again after a passing failure. The summary is
//! asked for through the model's own stream, so access, spending and Stop hold for it as for any request.

use std::sync::Arc;

use aiden_agent_runtime::retry::MODEL_CALL_RETRY_POLICY;
use aiden_compaction::is_context_overflow;
use aiden_pi_ai::types::AssistantMessage;
use serde_json::json;

use crate::bot_execution::{BotBeforeCompact, BotBeforeCompactHook};
use crate::durable_harness::{DurableConversation, DurableModelRequest, ModelFailures};
use crate::error::BotSignal;
use crate::harness_host::{BotModelRuntime, SessionSlot};
use crate::model_requests::retry::wait_before_retry;
use crate::model_requests::shortening::{
    KEEP_RECENT_TOKENS, Limits, OVERFLOW, RESERVE_TOKENS, Range, Summary, THRESHOLD, context_tokens,
    has_outside_content, save_summary, summary_request, summary_system_prompt, summary_text, transcript_pieces,
};

/// How a [`BotModelRuntime`] shortens the conversations it answers.
#[derive(Clone)]
pub struct BotModelCompaction {
    /// The model's window, in tokens.
    pub context_window: usize,
    /// Asked before a summary. `Err`: this Bot may not ask its model for one now, and the request that
    /// follows says why.
    pub before_compact: BotBeforeCompactHook,
    /// Asked before each request for a summary, of which a long conversation needs several. `Err`: the
    /// Bot may not spend more, so the conversation stays as it is and the request that follows says why.
    pub may_ask: BotMayAsk,
}

/// See [`BotModelCompaction::may_ask`].
pub type BotMayAsk = Arc<dyn Fn(&SessionSlot) -> Result<(), String> + Send + Sync>;

impl BotModelCompaction {
    fn limits(&self) -> Option<Limits> {
        Limits::new(RESERVE_TOKENS, KEEP_RECENT_TOKENS, self.context_window)
    }
}

/// Shortens `conversation` when the next request would leave too little room for its answer.
pub(crate) async fn make_room(
    slot: &SessionSlot,
    runtime: Arc<BotModelRuntime>,
    conversation: DurableConversation,
    signal: BotSignal,
) -> Result<(), String> {
    let Some(limits) = runtime.compaction.as_ref().and_then(BotModelCompaction::limits) else { return Ok(()) };
    let entries = conversation.context(None).map_err(|error| error.to_string())?.entries;
    if context_tokens(&entries) < limits.blocking() {
        return Ok(());
    }
    let Some((range, room)) = limits.before_request(entries) else { return Ok(()) };
    shorten(slot, &runtime, &conversation, THRESHOLD, range, room, signal).await.map(drop)
}

/// See [`crate::durable_harness::DurableModelProvider::recover`].
pub(crate) async fn recover(
    slot: &SessionSlot,
    runtime: Arc<BotModelRuntime>,
    conversation: DurableConversation,
    failed: AssistantMessage,
    before: ModelFailures,
    signal: BotSignal,
) -> Result<bool, String> {
    if is_context_overflow(&failed, None) {
        let limits = runtime.compaction.as_ref().filter(|_| !before.shortened).and_then(BotModelCompaction::limits);
        let Some(limits) = limits else { return Ok(false) };
        let entries = conversation.context(None).map_err(|error| error.to_string())?.entries;
        let Some((range, room)) = limits.after_refusal(entries) else { return Ok(false) };
        let shorter = shorten(slot, &runtime, &conversation, OVERFLOW, range, room, signal).await;
        // The refusal itself is what the person is told.
        return Ok(shorter.unwrap_or_else(|error| {
            // The provider's own words can be in it.
            let error = aiden_shared::redaction::redact_diagnostic_text(&error);
            eprintln!("aiden-bot-runtime: Bot {}: {error}", slot.bot_id());
            false
        }));
    }
    let Some(wait) = wait_before_retry(&MODEL_CALL_RETRY_POLICY, &failed, before.retries) else { return Ok(false) };
    tokio::time::sleep(wait).await;
    Ok(true)
}

/// Whether `conversation` is shorter now.
async fn shorten(
    slot: &SessionSlot,
    runtime: &BotModelRuntime,
    conversation: &DurableConversation,
    reason: &str,
    range: Range,
    room: usize,
    signal: BotSignal,
) -> Result<bool, String> {
    let Some(compaction) = &runtime.compaction else { return Ok(false) };
    let _tidying = conversation.tidying();
    let Range { entries, first_kept } = range;
    let asked = (compaction.before_compact)(BotBeforeCompact {
        slot: slot.clone(),
        reason: reason.to_owned(),
        memory_offered: false,
        conversation: Some(conversation.clone()),
        entries: entries.clone(),
        first_kept: Some(first_kept),
        signal: Some(signal.clone()),
    });
    let written = match asked.await {
        Ok(written) => written.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty()),
        Err(_) => return Ok(false),
    };
    let text = match written {
        Some(text) => text,
        None => {
            let mut text: Option<String> = None;
            for piece in transcript_pieces(conversation, &entries, room) {
                let request = summary_request(&piece, text.as_deref());
                let answer = ask_for_summary(slot, runtime, compaction, conversation, request, &signal).await;
                let Some(answer) = answer.transpose() else { return Ok(false) };
                let summary = answer.and_then(|message| summary_text(&message));
                text = Some(summary.map_err(|error| format!("Compaction failed: {error}"))?);
            }
            text.unwrap_or_default()
        }
    };
    let outside_content = has_outside_content(&entries);
    save_summary(conversation, reason, &Summary { first_kept, text, outside_content }).map(|()| true)
}

/// One summary request, sent again after a passing failure (`compaction.js:138-143`). `None`: the Bot
/// may not ask for it any more.
async fn ask_for_summary(
    slot: &SessionSlot,
    runtime: &BotModelRuntime,
    compaction: &BotModelCompaction,
    conversation: &DurableConversation,
    request: String,
    signal: &BotSignal,
) -> Result<Option<AssistantMessage>, String> {
    let request = DurableModelRequest {
        conversation_id: conversation.id().to_owned(),
        model: conversation.model(),
        system_prompt: Some(summary_system_prompt()),
        messages: vec![json!({ "role": "user", "content": request })],
        tool_names: Vec::new(),
    };
    let mut retries = 0;
    loop {
        if (compaction.may_ask)(slot).is_err() {
            return Ok(None);
        }
        let message = runtime.stream.generate(slot, &runtime.model, request.clone(), signal.clone()).await?;
        let Some(wait) = wait_before_retry(&MODEL_CALL_RETRY_POLICY, &message, retries) else {
            return Ok(Some(message));
        };
        retries += 1;
        tokio::time::sleep(wait).await;
    }
}
