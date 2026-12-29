//! What to summarize of a Bot's conversation and what to keep (pi-durable `harness/compaction.js`). The
//! desktop's Bots ask for the summary through their execution service, those of `aiden serve` through
//! their model's own stream.

use std::collections::HashSet;

use aiden_bots::memory::compaction::{
    pi_summarization_system_prompt, serialize_for_summary, steered_transcript_prompt, with_unattended_summary_labels,
};
use aiden_bots::memory::review::memory_provenance;
use aiden_compaction::engine::calculate_context_tokens;
use aiden_compaction::{CompactionSettings, feasible_settings};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, Usage};
use serde_json::{Value, json};

use crate::bot_compaction::{DurableMemoryConversation, durable_to_memory_entry};
use crate::durable_harness::{DurableConversation, EntryRecord};
use crate::proactive::tools::{COMPACTED_OUTSIDE_CONTENT_KEY, entry_brings_outside_content};

/// The conversation outgrew the model's window (pi-durable `generation.js:95`).
pub(crate) const THRESHOLD: &str = "threshold";
/// The provider refused a request as too long (pi-durable `generation.js:663`).
pub(crate) const OVERFLOW: &str = "overflow";

/// Pi Durable's `DEFAULT_COMPACTION_POLICY` (`harness/agent.js:11`): room left for the answer.
pub(crate) const RESERVE_TOKENS: usize = 16_384;
/// The same policy: how much of the newest conversation stays as it is.
pub(crate) const KEEP_RECENT_TOKENS: usize = 20_000;

/// What a picture counts for (pi-ai `utils/estimate.js`).
const IMAGE_CHARS: usize = 4_800;
/// A summary request always takes this much transcript, whatever window the model says it has.
const MIN_TRANSCRIPT_TOKENS: usize = 4_000;

/// What one compaction replaces, and with what.
pub(crate) struct Summary {
    pub(crate) first_kept: u64,
    pub(crate) text: String,
    /// Whether it may repeat what the person did not write.
    pub(crate) outside_content: bool,
}

/// The entries a compaction summarizes, and the first one it keeps.
pub(crate) struct Range {
    pub(crate) entries: Vec<EntryRecord>,
    pub(crate) first_kept: u64,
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
pub(crate) fn context_tokens(entries: &[EntryRecord]) -> usize {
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
pub(crate) fn summary_text(message: &AssistantMessage) -> Result<String, String> {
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
    let text = crate::bot_execution::assistant_text(message).trim().to_owned();
    if text.is_empty() { Err("Summarization produced no text".to_owned()) } else { Ok(text) }
}

pub(crate) fn range_of(entries: Vec<EntryRecord>, keep_recent_tokens: usize) -> Option<Range> {
    let cut = select_cut(&entries, keep_recent_tokens)?;
    Some(range_at(entries, cut))
}

pub(crate) fn range_at(mut entries: Vec<EntryRecord>, cut: usize) -> Range {
    let first_kept = entries[cut].id;
    entries.truncate(cut);
    Range { entries, first_kept }
}

/// The budgets for a model's window, smaller for one that cannot hold them.
pub(crate) struct Limits {
    settings: CompactionSettings,
    context_window: usize,
}

impl Limits {
    pub(crate) fn new(reserve_tokens: usize, keep_recent_tokens: usize, context_window: usize) -> Option<Self> {
        let settings = CompactionSettings {
            enabled: true,
            reserve_tokens: reserve_tokens as f64,
            keep_recent_tokens: keep_recent_tokens as f64,
        };
        let settings = feasible_settings(settings, context_window as f64).ok()?;
        Some(Self { settings, context_window })
    }

    /// The size from which a conversation leaves too little room for its answer.
    pub(crate) fn blocking(&self) -> usize {
        self.context_window.saturating_sub(self.settings.reserve_tokens as usize)
    }

    /// What to summarize of a conversation that has grown too long, and how many tokens of it one
    /// summary request may carry.
    pub(crate) fn before_request(&self, entries: Vec<EntryRecord>) -> Option<(Range, usize)> {
        Some((range_of(entries, self.settings.keep_recent_tokens as usize)?, self.blocking() * 3 / 4))
    }

    /// The same, after the provider refused `entries` as too long. The window the model declares may be
    /// larger than the real one, so what is known to be too much sets the measure: keep at most a third
    /// of what was said, summarize half of it at a time.
    pub(crate) fn after_refusal(&self, entries: Vec<EntryRecord>) -> Option<(Range, usize)> {
        let refused = context_tokens(&entries);
        let said = entries.iter().flat_map(|entry| &entry.model).filter(|message| !is_system(message));
        let keep = (self.settings.keep_recent_tokens as usize).min(said.map(message_tokens).sum::<usize>() / 3);
        let cut = latest_cut(&entries, keep)?;
        Some((range_at(entries, cut), self.blocking().min(refused) / 2))
    }
}

/// The transcript of `entries` for the summarizer, in pieces of about `room` tokens.
pub(crate) fn transcript_pieces(
    conversation: &DurableConversation,
    entries: &[EntryRecord],
    room: usize,
) -> Vec<String> {
    let mut pieces = pieces(labelled_transcript(conversation, entries), room.max(MIN_TRANSCRIPT_TOKENS) * 4);
    if pieces.is_empty() {
        // Pictures alone have no transcript; the model says so rather than nobody.
        pieces.push(String::new());
    }
    pieces
}

/// The request for the summary of `piece`, which goes on from the summary of the pieces before it.
pub(crate) fn summary_request(piece: &str, earlier: Option<&str>) -> String {
    match earlier {
        None => steered_transcript_prompt(piece, None),
        Some(earlier) => steered_transcript_prompt(&format!("[Earlier summary]: {earlier}\n\n{piece}"), None),
    }
}

/// What the summarizer is told to do.
pub(crate) fn summary_system_prompt() -> String {
    pi_summarization_system_prompt().to_owned()
}

/// Whether a summary of `entries` may repeat what the person did not write.
pub(crate) fn has_outside_content(entries: &[EntryRecord]) -> bool {
    entries.iter().any(entry_brings_outside_content)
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

/// Puts `summary` in the place of what it summarizes.
pub(crate) fn save_summary(conversation: &DurableConversation, reason: &str, summary: &Summary) -> Result<(), String> {
    let data = json!({ "reason": reason, COMPACTED_OUTSIDE_CONTENT_KEY: summary.outside_content });
    let saved = conversation.append_compaction(Some(summary.first_kept), Some(data), &summary.text);
    saved.map(drop).map_err(|error| error.to_string())
}
