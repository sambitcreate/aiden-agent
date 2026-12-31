//! The LLM compaction engine, ported from the frozen legacy harness
//! (`harness/compaction/compaction.js` and `utils.js`): token estimation, cut points,
//! preparation, conversation serialization and summary requests with byte-identical prompts.

use std::collections::BTreeSet;
use std::sync::Arc;

use aiden_core::IdSource;
use aiden_json::Value;
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, StopReason, SystemMessage, Usage, UserMessage,
};

use aiden_agent_core::{
    AgentError, AgentMessage, BranchSummaryMessage, CancelSignal, CompactionSummaryMessage, convert_to_llm,
};
use aiden_agent_runtime::CompletionRequest;
use aiden_agent_runtime::session::{EntryKind, SessionEntry, build_context_entries};

use crate::prompts::{
    SUMMARIZATION_PROMPT, SUMMARIZATION_SYSTEM_PROMPT, TURN_PREFIX_SUMMARIZATION_PROMPT, UPDATE_SUMMARIZATION_PROMPT,
};
use crate::summary_input::compact_messages_for_llm_summary;
use crate::summary_runtime::{CacheRetention, SummaryRequestMeta, SummaryRuntimePort};
use crate::vcc::{LocalCompileInput, LocalCompiler, VccFailureCode};

/// `CompactionSettings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompactionSettings {
    /// Compaction on.
    pub enabled: bool,
    /// Tokens reserved for the reply.
    pub reserve_tokens: f64,
    /// Recent tokens kept verbatim.
    pub keep_recent_tokens: f64,
}

/// `DEFAULT_COMPACTION_SETTINGS`.
pub const DEFAULT_COMPACTION_SETTINGS: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 16_384.0, keep_recent_tokens: 20_000.0 };

fn js_len(text: &str) -> f64 {
    text.encode_utf16().count() as f64
}

/// `calculateContextTokens(usage)`.
pub fn calculate_context_tokens(usage: &Usage) -> f64 {
    if usage.total_tokens != 0.0 && !usage.total_tokens.is_nan() {
        usage.total_tokens
    } else {
        usage.input + usage.output + usage.cache_read + usage.cache_write
    }
}

fn assistant_usage(message: &AgentMessage) -> Option<&Usage> {
    match message {
        AgentMessage::Assistant(a)
            if !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error)
                && calculate_context_tokens(&a.usage) > 0.0 =>
        {
            Some(&a.usage)
        }
        _ => None,
    }
}

const ESTIMATED_IMAGE_CHARS: f64 = 4800.0;

fn content_chars(content: &MessageContent) -> f64 {
    match content {
        MessageContent::Text(text) => js_len(text),
        MessageContent::Blocks(blocks) => blocks_chars(blocks),
    }
}

fn blocks_chars(blocks: &[Content]) -> f64 {
    blocks
        .iter()
        .map(|b| match b {
            Content::Text(t) => js_len(&t.text),
            Content::Image(_) => ESTIMATED_IMAGE_CHARS,
            _ => 0.0,
        })
        .sum()
}

/// `estimateTokens(message)`: characters over four, rounded up.
pub fn estimate_tokens(message: &AgentMessage) -> f64 {
    let chars = match message {
        AgentMessage::User(m) => content_chars(&m.content),
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .map(|b| match b {
                Content::Text(t) => js_len(&t.text),
                Content::Thinking(t) => js_len(&t.thinking),
                Content::ToolCall(c) => {
                    js_len(&c.name) + js_len(&aiden_json::to_string(&Value::Object(c.arguments.clone())))
                }
                Content::Image(_) => 0.0,
            })
            .sum(),
        AgentMessage::Custom(m) => content_chars(&m.content),
        AgentMessage::ToolResult(m) => blocks_chars(&m.content),
        AgentMessage::BranchSummary(m) => js_len(&m.summary),
        AgentMessage::CompactionSummary(m) => js_len(&m.summary),
        AgentMessage::System(_) => return 0.0,
    };
    (chars / 4.0).ceil()
}

/// `estimateContextTokens(messages)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextEstimate {
    /// Total.
    pub tokens: f64,
    /// From the last valid usage.
    pub usage_tokens: f64,
    /// Estimated after it.
    pub trailing_tokens: f64,
    /// Index of the usage anchor.
    pub last_usage_index: Option<usize>,
}

/// `estimateContextTokens(messages)`: the last valid usage plus an estimate of what follows.
pub fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextEstimate {
    let anchor = messages.iter().enumerate().rev().find_map(|(i, m)| assistant_usage(m).map(|u| (i, u)));
    match anchor {
        None => {
            let estimated = messages.iter().map(estimate_tokens).sum();
            ContextEstimate { tokens: estimated, usage_tokens: 0.0, trailing_tokens: estimated, last_usage_index: None }
        }
        Some((index, usage)) => {
            let usage_tokens = calculate_context_tokens(usage);
            let trailing: f64 = messages[index + 1..].iter().map(estimate_tokens).sum();
            ContextEstimate {
                tokens: usage_tokens + trailing,
                usage_tokens,
                trailing_tokens: trailing,
                last_usage_index: Some(index),
            }
        }
    }
}

/// `shouldCompact(contextTokens, contextWindow, settings)`.
pub fn should_compact(context_tokens: f64, context_window: f64, settings: &CompactionSettings) -> bool {
    settings.enabled && context_tokens > context_window - settings.reserve_tokens
}

/// `modelRetainsSystemUpdates(model)`: `compat.supportsMidConvoSystemMessages === true`.
pub fn model_retains_system_updates(model: &Model) -> bool {
    model.compat_bool("supportsMidConvoSystemMessages") == Some(true)
}

/// `renderSystemMessageUpdate(message)`: a later system message rendered for APIs that accept
/// system messages mid-conversation.
pub fn render_system_message_update(message: &SystemMessage) -> String {
    let mut parts = Vec::new();
    let text = message.content.text("\n");
    if !text.is_empty() {
        parts.push(text);
    }
    for (name, value) in message.sections.iter().flatten() {
        parts.push(if value.is_null() {
            format!("Removed system prompt section \"{name}\".")
        } else {
            format!("Updated system prompt section \"{name}\":\n\n{}", value.as_str().unwrap_or_default())
        });
    }
    parts.join("\n\n")
}

/// `retainedTailSystemTokens(messages)`: tokens later system messages add for a model that keeps
/// them; zero for every other model.
pub fn retained_tail_system_tokens(model: &Model, messages: &[AgentMessage]) -> f64 {
    if !model_retains_system_updates(model) {
        return 0.0;
    }
    messages
        .iter()
        .map(|message| match message {
            AgentMessage::System(system) => {
                (render_system_message_update(system).encode_utf16().count() as f64 / 4.0).ceil()
            }
            _ => 0.0,
        })
        .sum()
}

/// Tokens sent after a known usage anchor that the anchor's usage cannot include.
pub fn retained_system_tokens_after(model: &Model, messages: &[AgentMessage], anchor_index: usize) -> f64 {
    retained_tail_system_tokens(model, messages.get(anchor_index + 1..).unwrap_or_default())
}

/// `anchoredEstimateTokens`: Pi's anchored estimate prices system messages at zero; a model that
/// keeps later system messages is sent each one after the usage anchor in full.
pub fn anchored_estimate_tokens(model: &Model, messages: &[AgentMessage], estimate: &ContextEstimate) -> f64 {
    match estimate.last_usage_index {
        None => estimate.tokens,
        Some(index) => estimate.tokens + retained_system_tokens_after(model, messages, index),
    }
}

/// `transcriptEstimateTokens`: whole-transcript heuristic for a transcript without a
/// current-model usage anchor.
pub fn transcript_estimate_tokens(model: &Model, messages: &[AgentMessage]) -> f64 {
    let later = if matches!(messages.first(), Some(AgentMessage::System(_))) { &messages[1..] } else { messages };
    messages.iter().map(estimate_tokens).sum::<f64>() + retained_tail_system_tokens(model, later)
}

fn entry_message(entry: &SessionEntry) -> Option<&AgentMessage> {
    match &entry.kind {
        EntryKind::Message { message } => Some(message),
        _ => None,
    }
}

fn valid_cut_points(entries: &[SessionEntry], start: usize, end: usize) -> Vec<usize> {
    (start..end)
        .filter(|&i| match &entries[i].kind {
            EntryKind::Message { message } => !matches!(message, AgentMessage::ToolResult(_) | AgentMessage::System(_)),
            EntryKind::BranchSummary { .. } => true,
            _ => false,
        })
        .collect()
}

/// `findTurnStartIndex`.
pub fn find_turn_start_index(entries: &[SessionEntry], entry_index: usize, start: usize) -> Option<usize> {
    (start..=entry_index).rev().find(|&i| match &entries[i].kind {
        EntryKind::BranchSummary { .. } => true,
        EntryKind::Message { message } => matches!(message, AgentMessage::User(_)),
        _ => false,
    })
}

/// `findCutPoint` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutPoint {
    /// First entry kept verbatim.
    pub first_kept_entry_index: usize,
    /// Where the split turn starts.
    pub turn_start_index: Option<usize>,
    /// The cut falls inside a turn.
    pub is_split_turn: bool,
}

/// `findCutPoint(entries, start, end, keepRecentTokens)`.
pub fn find_cut_point(entries: &[SessionEntry], start: usize, end: usize, keep_recent_tokens: f64) -> CutPoint {
    let cut_points = valid_cut_points(entries, start, end);
    let Some(&first) = cut_points.first() else {
        return CutPoint { first_kept_entry_index: start, turn_start_index: None, is_split_turn: false };
    };
    let mut accumulated = 0.0;
    let mut cut_index = first;
    for i in (start..end).rev() {
        let Some(message) = entry_message(&entries[i]) else { continue };
        accumulated += estimate_tokens(message);
        if accumulated >= keep_recent_tokens {
            if let Some(&c) = cut_points.iter().find(|&&c| c >= i) {
                cut_index = c;
            }
            break;
        }
    }
    while cut_index > start {
        match entries[cut_index - 1].kind {
            EntryKind::Compaction { .. } | EntryKind::Message { .. } => break,
            _ => cut_index -= 1,
        }
    }
    let is_user = matches!(entry_message(&entries[cut_index]), Some(AgentMessage::User(_)));
    let turn_start_index = if is_user { None } else { find_turn_start_index(entries, cut_index, start) };
    CutPoint {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn: !is_user && turn_start_index.is_some(),
    }
}

/// File operations seen in summarized tool calls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileOps {
    /// `read`.
    pub read: BTreeSet<String>,
    /// `write`.
    pub written: BTreeSet<String>,
    /// `edit`.
    pub edited: BTreeSet<String>,
}

/// `extractFileOpsFromMessage`.
pub fn extract_file_ops(message: &AgentMessage, ops: &mut FileOps) {
    let AgentMessage::Assistant(a) = message else { return };
    for block in &a.content {
        let Content::ToolCall(call) = block else { continue };
        let Some(path) = call.arguments.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) else { continue };
        match call.name.as_str() {
            "read" => ops.read.insert(path.to_owned()),
            "write" => ops.written.insert(path.to_owned()),
            "edit" => ops.edited.insert(path.to_owned()),
            _ => false,
        };
    }
}

fn js_sorted(set: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut list: Vec<String> = set.into_iter().collect();
    list.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    list.dedup();
    list
}

/// `computeFileLists(fileOps)`: `(readFiles, modifiedFiles)`.
pub fn compute_file_lists(ops: &FileOps) -> (Vec<String>, Vec<String>) {
    let modified: BTreeSet<String> = ops.edited.iter().chain(ops.written.iter()).cloned().collect();
    let read = js_sorted(ops.read.iter().filter(|f| !modified.contains(*f)).cloned());
    (read, js_sorted(modified))
}

/// `formatFileOperations(readFiles, modifiedFiles)`.
pub fn format_file_operations(read: &[String], modified: &[String]) -> String {
    let mut sections = Vec::new();
    if !read.is_empty() {
        sections.push(format!("<read-files>\n{}\n</read-files>", read.join("\n")));
    }
    if !modified.is_empty() {
        sections.push(format!("<modified-files>\n{}\n</modified-files>", modified.join("\n")));
    }
    if sections.is_empty() { String::new() } else { format!("\n\n{}", sections.join("\n\n")) }
}

const TOOL_RESULT_MAX_CHARS: usize = 2000;

fn truncate_for_summary(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= TOOL_RESULT_MAX_CHARS {
        return text.to_owned();
    }
    let head = String::from_utf16_lossy(&units[..TOOL_RESULT_MAX_CHARS]);
    format!("{head}\n\n[... {} more characters truncated]", units.len() - TOOL_RESULT_MAX_CHARS)
}

fn content_text(blocks: &[Content], separator: &str) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(separator)
}

/// `serializeConversation(messages)`.
pub fn serialize_conversation(messages: &[Message]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        match message {
            Message::User(m) => {
                let text = m.content.text("");
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            Message::Assistant(a) => {
                let mut thinking = Vec::new();
                let mut calls = Vec::new();
                for block in &a.content {
                    match block {
                        Content::Thinking(t) => thinking.push(t.thinking.clone()),
                        Content::ToolCall(c) => {
                            let args = c
                                .arguments
                                .iter()
                                .map(|(k, v)| format!("{k}={}", aiden_json::to_string(v)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            calls.push(format!("{}({args})", c.name));
                        }
                        _ => {}
                    }
                }
                if !thinking.is_empty() {
                    parts.push(format!("[Assistant thinking]: {}", thinking.join("\n")));
                }
                if a.content.iter().any(|b| matches!(b, Content::Text(_))) {
                    parts.push(format!("[Assistant]: {}", content_text(&a.content, "\n")));
                }
                if !calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", calls.join("; ")));
                }
            }
            Message::ToolResult(r) => {
                let text = content_text(&r.content, "");
                if !text.is_empty() {
                    parts.push(format!("[Tool result]: {}", truncate_for_summary(&text)));
                }
            }
            Message::System(_) => {}
        }
    }
    parts.join("\n\n")
}

/// `prepareCompaction` result.
#[derive(Debug, Clone, PartialEq)]
pub struct Preparation {
    /// Summarized history.
    pub messages_to_summarize: Vec<AgentMessage>,
    /// The split turn's prefix.
    pub turn_prefix_messages: Vec<AgentMessage>,
    /// Kept verbatim.
    pub retained_tail: Vec<AgentMessage>,
    /// The cut splits a turn.
    pub is_split_turn: bool,
    /// Context tokens before.
    pub tokens_before: f64,
    /// The previous compaction's summary.
    pub previous_summary: Option<String>,
    /// File operations.
    pub file_ops: FileOps,
    /// Settings.
    pub settings: CompactionSettings,
}

pub(crate) fn compaction_message(entry: &SessionEntry) -> Option<AgentMessage> {
    match &entry.kind {
        EntryKind::Message { message } => Some(message.clone()),
        EntryKind::BranchSummary { summary, from_id, .. } => Some(AgentMessage::BranchSummary(BranchSummaryMessage {
            summary: summary.clone(),
            from_id: from_id.clone(),
            timestamp: entry.timestamp,
        })),
        _ => None,
    }
}

/// `prepareCompaction(pathEntries, settings)`: `None` when there is nothing to compact.
pub fn prepare_compaction(path: &[SessionEntry], settings: CompactionSettings) -> Option<Preparation> {
    if path.is_empty() || matches!(path.last().map(|e| &e.kind), Some(EntryKind::Compaction { .. })) {
        return None;
    }
    let previous = path.iter().rposition(|e| matches!(e.kind, EntryKind::Compaction { .. }));
    let mut previous_summary = None;
    let mut file_ops = FileOps::default();
    let compactable: Vec<SessionEntry> = match previous {
        Some(index) => {
            let entry = &path[index];
            let mut virtual_entries = Vec::new();
            if let EntryKind::Compaction { summary, retained_tail, details, from_hook, .. } = &entry.kind {
                previous_summary = Some(summary.clone());
                for (i, message) in retained_tail.iter().enumerate() {
                    virtual_entries.push(SessionEntry {
                        id: format!("{}:retained:{i}", entry.id),
                        parent_id: Some(if i == 0 {
                            entry.id.clone()
                        } else {
                            format!("{}:retained:{}", entry.id, i - 1)
                        }),
                        timestamp: message.timestamp(),
                        kind: EntryKind::Message { message: message.clone() },
                    });
                }
                let own = details.as_ref().filter(|_| !from_hook);
                if let Some(details) = own.and_then(Value::as_object) {
                    for (key, set) in [("readFiles", &mut file_ops.read), ("modifiedFiles", &mut file_ops.edited)] {
                        for path in details.get(key).and_then(Value::as_array).into_iter().flatten() {
                            if let Some(p) = path.as_str() {
                                set.insert(p.to_owned());
                            }
                        }
                    }
                }
            }
            virtual_entries.extend(path[index + 1..].iter().cloned());
            virtual_entries
        }
        None => path.to_vec(),
    };
    let end = compactable.len();
    let tokens_before = estimate_context_tokens(&build_context_entries(path)).tokens;
    let cut = find_cut_point(&compactable, 0, end, settings.keep_recent_tokens);
    let history_end = if cut.is_split_turn { cut.turn_start_index.unwrap_or(0) } else { cut.first_kept_entry_index };
    let messages_to_summarize: Vec<AgentMessage> =
        compactable[..history_end].iter().filter_map(compaction_message).collect();
    let turn_prefix_messages: Vec<AgentMessage> = if cut.is_split_turn {
        compactable[cut.turn_start_index.unwrap_or(0)..cut.first_kept_entry_index]
            .iter()
            .filter_map(compaction_message)
            .collect()
    } else {
        Vec::new()
    };
    let retained_tail = compactable[cut.first_kept_entry_index..end].iter().filter_map(compaction_message).collect();
    for message in messages_to_summarize.iter().chain(turn_prefix_messages.iter()) {
        extract_file_ops(message, &mut file_ops);
    }
    Some(Preparation {
        messages_to_summarize,
        turn_prefix_messages,
        retained_tail,
        is_split_turn: cut.is_split_turn,
        tokens_before,
        previous_summary,
        file_ops,
        settings,
    })
}

/// The summary request a compaction sends (system prompt, user text, output cap).
#[derive(Debug, Clone, PartialEq)]
pub struct SummaryPrompt {
    /// System prompt.
    pub system_prompt: &'static str,
    /// The one user message's text.
    pub text: String,
    /// Output cap.
    pub max_tokens: f64,
}

fn cap(model: &Model, budget: f64) -> f64 {
    if model.max_tokens > 0.0 { budget.min(model.max_tokens) } else { budget }
}

/// `generateSummaryWithRequest`'s prompt.
pub fn summary_prompt(
    messages: &[AgentMessage],
    model: &Model,
    reserve_tokens: f64,
    custom_instructions: Option<&str>,
    previous_summary: Option<&str>,
) -> SummaryPrompt {
    let mut base =
        if previous_summary.is_some() { UPDATE_SUMMARIZATION_PROMPT } else { SUMMARIZATION_PROMPT }.to_owned();
    if let Some(custom) = custom_instructions.filter(|c| !c.is_empty()) {
        base = format!("{base}\n\nAdditional focus: {custom}");
    }
    let conversation = serialize_conversation(&convert_to_llm(messages));
    let mut text = format!("<conversation>\n{conversation}\n</conversation>\n\n");
    if let Some(previous) = previous_summary.filter(|p| !p.is_empty()) {
        text.push_str(&format!("<previous-summary>\n{previous}\n</previous-summary>\n\n"));
    }
    text.push_str(&base);
    SummaryPrompt {
        system_prompt: SUMMARIZATION_SYSTEM_PROMPT,
        text,
        max_tokens: cap(model, (0.8 * reserve_tokens).floor()),
    }
}

/// `generateTurnPrefixSummary`'s prompt.
pub fn turn_prefix_prompt(messages: &[AgentMessage], model: &Model, reserve_tokens: f64) -> SummaryPrompt {
    let conversation = serialize_conversation(&convert_to_llm(messages));
    SummaryPrompt {
        system_prompt: SUMMARIZATION_SYSTEM_PROMPT,
        text: format!("<conversation>\n{conversation}\n</conversation>\n\n{TURN_PREFIX_SUMMARIZATION_PROMPT}"),
        max_tokens: cap(model, (0.5 * reserve_tokens).floor()),
    }
}

/// The code of a summary failure a retry may fix (a transient provider error).
pub const SUMMARY_TRANSIENT: &str = "summarization_transient";

/// The code of a summary the caller cancelled.
pub const SUMMARY_ABORTED: &str = "aborted";

/// The code of a summary whose request exceeds the model context window.
pub const SUMMARY_BUDGET: &str = "summary_budget";

/// `RetryPolicy` for a standalone hidden summary request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SummaryRetryPolicy {
    /// Retries on.
    pub enabled: bool,
    /// Retries after the first attempt.
    pub max_retries: u32,
    /// First wait.
    pub base_delay_ms: f64,
}

impl Default for SummaryRetryPolicy {
    /// Pi's default summary retry: three retries from two seconds.
    fn default() -> Self {
        Self { enabled: true, max_retries: 3, base_delay_ms: 2_000.0 }
    }
}

/// Callback invoked when a transient summary failure schedules a retry:
/// `(attempt, max_attempts, delay_ms, error_message)`.
pub type RetryScheduledCallback = Arc<dyn Fn(u32, u32, f64, &str) + Send + Sync>;
/// Callback invoked when a retry attempt is about to start.
pub type RetryAttemptStartCallback = Arc<dyn Fn() + Send + Sync>;
/// Callback invoked once a retried summary finishes: `(success, attempt, final_error)`.
pub type RetryFinishedCallback = Arc<dyn Fn(bool, u32, Option<&str>) + Send + Sync>;

/// `RetryCallbacks` for the isolated summary request.
#[derive(Clone, Default)]
pub struct SummaryRetryCallbacks {
    /// A transient failure scheduled a retry: `(attempt, maxAttempts, delayMs, errorMessage)`.
    pub on_retry_scheduled: Option<RetryScheduledCallback>,
    /// The retry request is starting.
    pub on_retry_attempt_start: Option<RetryAttemptStartCallback>,
    /// The retry request finished: `(success, attempt, finalError)`.
    pub on_retry_finished: Option<RetryFinishedCallback>,
}

/// A compaction failure (`CompactionError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CompactionError {
    /// `aborted`, `summarization_failed` or [`SUMMARY_TRANSIENT`].
    pub code: &'static str,
    /// Message.
    pub message: String,
}

/// What `compactWithRequest` produces.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionResult {
    /// The summary with its file lists.
    pub summary: String,
    /// Tokens before.
    pub tokens_before: f64,
    /// Summary usage.
    pub usage: Option<Usage>,
    /// Kept verbatim.
    pub retained_tail: Vec<AgentMessage>,
    /// `{ readFiles, modifiedFiles }`.
    pub details: Value,
}

fn aborted_error(what: &str) -> CompactionError {
    CompactionError { code: SUMMARY_ABORTED, message: format!("{what} aborted") }
}

/// One summary request through the summary transport, with Pi's retry, its own request
/// identity, and no cache write.
pub(crate) async fn request(
    context: &SummaryRequestContext<'_>,
    prompt: SummaryPrompt,
    what: &str,
) -> Result<(String, Usage), CompactionError> {
    let model = context.model;
    let signal = context.signal;
    let retry = context.retry;
    let callbacks = context.callbacks;
    let reasoning = (model.reasoning && context.thinking_level.is_some_and(|l| l != "off"))
        .then(|| context.thinking_level.unwrap_or("off").to_owned());
    let request = CompletionRequest {
        model: model.clone(),
        system_prompt: prompt.system_prompt.to_owned(),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Blocks(vec![Content::text(prompt.text)]),
            timestamp: context.now,
        })],
        max_tokens: prompt.max_tokens,
        temperature: None,
        reasoning,
        signal: signal.clone(),
    };
    // Every standalone summary request has its own identity; its retry is the same request.
    let meta = SummaryRequestMeta { session_id: Some(context.ids.uuid()), cache_retention: Some(CacheRetention::None) };
    let mut attempt = 0u32;
    loop {
        if signal.is_cancelled() {
            return Err(aborted_error(what));
        }
        let response = context.runtime.complete_summary(request.clone(), meta.clone()).await;
        let (outcome, raw_message) = match response {
            Ok(response) => {
                let raw = response.error_message.clone().filter(|e| !e.is_empty());
                (finish_response(&response, what), raw)
            }
            Err(AgentError(message)) => (
                Err(CompactionError { code: "summarization_failed", message: format!("{what} failed: {message}") }),
                Some(message),
            ),
        };
        match outcome {
            Ok(value) => {
                if attempt > 0
                    && let Some(finished) = &callbacks.on_retry_finished
                {
                    finished(true, attempt, None);
                }
                return Ok(value);
            }
            Err(error) if error.code == SUMMARY_TRANSIENT && retry.enabled && attempt < retry.max_retries => {
                attempt += 1;
                let delay = retry.base_delay_ms * f64::from(1u32 << attempt.saturating_sub(1).min(30));
                if let Some(scheduled) = &callbacks.on_retry_scheduled {
                    scheduled(attempt, retry.max_retries, delay, raw_message.as_deref().unwrap_or(&error.message));
                }
                if signal.is_cancelled() {
                    return Err(aborted_error(what));
                }
                if delay > 0.0 {
                    tokio::select! {
                        () = signal.cancelled() => return Err(aborted_error(what)),
                        () = tokio::time::sleep(std::time::Duration::from_millis(delay as u64)) => {}
                    }
                }
                if signal.is_cancelled() {
                    return Err(aborted_error(what));
                }
                if let Some(start) = &callbacks.on_retry_attempt_start {
                    start();
                }
            }
            Err(error) => {
                if attempt > 0
                    && let Some(finished) = &callbacks.on_retry_finished
                {
                    finished(false, attempt, Some(&error.message));
                }
                return Err(error);
            }
        }
    }
}

fn finish_response(response: &AssistantMessage, what: &str) -> Result<(String, Usage), CompactionError> {
    match response.stop_reason {
        StopReason::Aborted => Err(CompactionError {
            code: "aborted",
            message: response
                .error_message
                .clone()
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| format!("{what} aborted")),
        }),
        StopReason::Error => Err(CompactionError {
            code: if crate::classify::is_retryable_assistant_error(response) {
                SUMMARY_TRANSIENT
            } else {
                "summarization_failed"
            },
            message: format!(
                "{what} failed: {}",
                response.error_message.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| "Unknown error".to_owned())
            ),
        }),
        // Pi keeps whatever text such an answer has. A checkpoint takes the place of the conversation
        // it summarizes, so half of one, or none, would lose it.
        StopReason::Length => Err(unusable(format!("{what} hit the token limit; the summary is incomplete"))),
        // What it wrote so far leads up to a tool that never runs here.
        StopReason::ToolUse => Err(unusable(format!("{what} asked for a tool instead of finishing the summary"))),
        _ => {
            let text = content_text(&response.content, "\n");
            if text.trim().is_empty() {
                return Err(unusable(format!("{what} produced no text")));
            }
            Ok((text, response.usage.clone()))
        }
    }
}

fn unusable(message: String) -> CompactionError {
    CompactionError { code: "summarization_failed", message }
}

fn add_usage(a: &Usage, b: &Usage) -> Usage {
    let mut out = a.clone();
    out.input += b.input;
    out.output += b.output;
    out.cache_read += b.cache_read;
    out.cache_write += b.cache_write;
    out.total_tokens += b.total_tokens;
    out.cost.input += b.cost.input;
    out.cost.output += b.cost.output;
    out.cost.cache_read += b.cost.cache_read;
    out.cost.cache_write += b.cost.cache_write;
    out.cost.total += b.cost.total;
    out
}

/// Everything one compaction's summary requests need besides the preparation.
pub struct SummaryRequestContext<'a> {
    /// The summary transport.
    pub runtime: &'a dyn SummaryRuntimePort,
    /// Request ids.
    pub ids: &'a dyn IdSource,
    /// Transient retry for each standalone request.
    pub retry: &'a SummaryRetryPolicy,
    /// Retry lifecycle callbacks.
    pub callbacks: &'a SummaryRetryCallbacks,
    /// The model.
    pub model: &'a Model,
    /// A chat's PreCompact instructions.
    pub custom_instructions: Option<&'a str>,
    /// Thinking level.
    pub thinking_level: Option<&'a str>,
    /// Cancellation.
    pub signal: &'a CancelSignal,
    /// Request timestamp.
    pub now: f64,
    /// Shrinks a request that does not fit the window; without it such a request fails.
    pub local_compiler: Option<&'a LocalCompiler>,
}

/// `compactWithRequest(preparation, …)`.
pub async fn compact(
    preparation: &Preparation,
    context: SummaryRequestContext<'_>,
) -> Result<CompactionResult, CompactionError> {
    compact_with_budget_recovery(preparation, context).await.map(|(result, _)| result)
}

const RECOVERY_REDUCTION_ATTEMPTS: usize = 3;

/// The code of a local compiler failure; [`CompactionError::message`] is its closed text.
pub const SUMMARY_LOCAL_COMPILER: &str = "local_compiler";

/// `recoveryChannelInput`: one prepared compaction channel as a self-contained compiler input.
fn recovery_channel_input(
    messages: &[AgentMessage],
    preparation: &Preparation,
    context_window: f64,
) -> LocalCompileInput {
    let id = |index: usize| format!("budget-recovery:{index}");
    LocalCompileInput {
        branch: messages
            .iter()
            .enumerate()
            .map(|(index, message)| SessionEntry {
                id: id(index),
                parent_id: index.checked_sub(1).map(id),
                timestamp: message.timestamp(),
                kind: EntryKind::Message { message: message.clone() },
            })
            .collect(),
        preparation: Preparation {
            messages_to_summarize: messages.to_vec(),
            turn_prefix_messages: Vec::new(),
            retained_tail: Vec::new(),
            is_split_turn: false,
            previous_summary: None,
            ..preparation.clone()
        },
        context_window,
    }
}

/// `reduceChannel`: the request for one channel, without reasoning and with bounded tool
/// arguments. A request that fits is sent as it is. Otherwise the local compiler shrinks the
/// channel, which it reads unclipped so its encoded-payload scrubber sees whole base64 runs, to
/// the room left by everything else the request holds: its prompt, the preserved prior
/// checkpoint, the output allowance and the safety reserve.
async fn fit_channel<F>(
    messages: &[AgentMessage],
    preparation: &Preparation,
    context: &SummaryRequestContext<'_>,
    build: F,
) -> Result<(SummaryPrompt, Option<crate::diagnostics::CompactionSummaryBudgetError>), CompactionError>
where
    F: Fn(&[AgentMessage]) -> SummaryPrompt,
{
    let measure = |prompt: &SummaryPrompt| crate::diagnostics::summary_request_tokens(prompt, context.model);
    let prompt = build(&compact_messages_for_llm_summary(messages));
    let over = measure(&prompt);
    if over.over_budget_tokens() <= 0.0 {
        return Ok((prompt, None));
    }
    let Some(compiler) = context.local_compiler.filter(|_| !messages.is_empty()) else {
        return Err(CompactionError { code: SUMMARY_BUDGET, message: over.to_string() });
    };
    let failed = |code: VccFailureCode| CompactionError {
        code: if code == VccFailureCode::Cancelled { SUMMARY_ABORTED } else { SUMMARY_LOCAL_COMPILER },
        message: code.message().to_owned(),
    };
    let mut content_budget = -measure(&build(&[AgentMessage::user_text("", context.now)])).over_budget_tokens();
    for _ in 0..RECOVERY_REDUCTION_ATTEMPTS {
        if content_budget <= 0.0 {
            break;
        }
        let window = content_budget + preparation.settings.reserve_tokens;
        let input = recovery_channel_input(messages, preparation, window);
        let local = compiler(input, context.signal.clone()).await.map_err(failed)?;
        let reduced = build(&[AgentMessage::user_text(local.summary, context.now)]);
        let spare = -measure(&reduced).over_budget_tokens();
        if spare >= 0.0 {
            return Ok((reduced, Some(over)));
        }
        // The compiler's estimate differs from the request guard, for example on dense Unicode:
        // tighten by the measured overshoot.
        content_budget += spare;
    }
    Err(failed(VccFailureCode::InsufficientReduction))
}

/// `compact`, with every request checked against the model window first. A channel that does not
/// fit is reduced by the context's local compiler; the summary is still the model's. Returns the
/// first budget error when that happened.
pub async fn compact_with_budget_recovery(
    preparation: &Preparation,
    context: SummaryRequestContext<'_>,
) -> Result<(CompactionResult, Option<crate::diagnostics::CompactionSummaryBudgetError>), CompactionError> {
    let reserve = preparation.settings.reserve_tokens;
    let model = context.model;
    let history_prompt = |messages: &[AgentMessage]| {
        summary_prompt(messages, model, reserve, context.custom_instructions, preparation.previous_summary.as_deref())
    };
    let split = preparation.is_split_turn && !preparation.turn_prefix_messages.is_empty();
    let history = if split && preparation.messages_to_summarize.is_empty() {
        None
    } else {
        Some(fit_channel(&preparation.messages_to_summarize, preparation, &context, history_prompt).await?)
    };
    let prefix = if split {
        let build = |messages: &[AgentMessage]| turn_prefix_prompt(messages, model, reserve);
        Some(fit_channel(&preparation.turn_prefix_messages, preparation, &context, build).await?)
    } else {
        None
    };
    let mut budget_failure = None;
    let (mut summary, mut usage) = ("No prior history.".to_owned(), None);
    if let Some((prompt, recovered)) = history {
        budget_failure = recovered;
        let (text, used) = request(&context, prompt, "Summarization").await?;
        (summary, usage) = (text, Some(used));
    }
    if let Some((prompt, recovered)) = prefix {
        budget_failure = budget_failure.or(recovered);
        let (text, used) = request(&context, prompt, "Turn prefix summarization").await?;
        summary = format!("{summary}\n\n---\n\n**Turn Context (split turn):**\n\n{text}");
        usage = Some(usage.map_or(used.clone(), |history| add_usage(&history, &used)));
    }
    let (read, modified) = compute_file_lists(&preparation.file_ops);
    summary.push_str(&format_file_operations(&read, &modified));
    let details = aiden_json::json!({ "readFiles": read, "modifiedFiles": modified });
    Ok((
        CompactionResult {
            summary,
            tokens_before: preparation.tokens_before,
            usage,
            retained_tail: preparation.retained_tail.clone(),
            details,
        },
        budget_failure,
    ))
}

/// A compaction summary message (`createCompactionSummaryMessage`).
pub fn compaction_summary_message(summary: &str, tokens_before: f64, timestamp: f64) -> AgentMessage {
    AgentMessage::CompactionSummary(CompactionSummaryMessage { summary: summary.to_owned(), tokens_before, timestamp })
}
