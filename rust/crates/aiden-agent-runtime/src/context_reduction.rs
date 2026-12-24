//! `main/services/generation-context.ts`, the passes that shrink assistant messages before a
//! request drops whole tool batches: old reasoning goes first, then the oversized arguments of
//! tool calls that already finished. Only the outbound request changes, never the journal.
//!
//! The chat projection and the runtime's own (child agents, side chats, the advisor) both run
//! these passes.

use std::collections::{BTreeMap, HashSet};

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, Content, ThinkingContent};

use crate::harness_context::{estimate_tokens, format_us_integer, truncate_text};

const TOOL_CALL_ARG_TEXT_LIMIT_CHARS: usize = 2_000;
const TOOL_CALL_ARG_TOTAL_LIMIT_CHARS: usize = 4_000;
const TOOL_CALL_ARG_COMPACT_STRING_CHARS: usize = 200;
const MAX_TOOL_ARG_DEPTH: usize = 8;
const LARGE_THINKING_SIGNATURE_CHARS: usize = 512;
const PRIORITY_TOOL_ARG_KEYS: [&str; 9] =
    ["path", "file", "filePath", "filepath", "target", "command", "url", "name", "id"];
/// Characters kept free for the note that says how many argument keys were left out.
const OMITTED_KEYS_NOTE_RESERVE_CHARS: usize = 160;
/// What a reply that was only reasoning leaves in a request.
pub const OMITTED_THINKING_TEXT: &str = "[Prior reasoning omitted to stay within the model context window.]";
/// Field names some providers report in place of a signature: the reasoning is plain text.
const PLAIN_TEXT_THINKING_SIGNATURES: [&str; 3] = ["reasoning", "reasoning_content", "reasoning_text"];

/// What a reduction pass needs from the projection that runs it.
pub trait ReductionHost {
    /// Whether the request still passes its input budget.
    fn over_budget(&self, messages: &[AgentMessage]) -> bool;
    /// `messages[index]` replaced `old`: move the usage anchor and measure again.
    fn replaced(&mut self, messages: &[AgentMessage], index: usize, old: &AgentMessage);
}

/// `activeTurnBoundaryIndex`: where the running turn starts. The latest prompt or summary, or
/// the end of the leading system messages, so a pass never crosses a checkpoint.
pub fn active_turn_boundary_index(messages: &[AgentMessage]) -> Option<usize> {
    messages
        .iter()
        .rposition(|m| {
            matches!(m, AgentMessage::User(_) | AgentMessage::CompactionSummary(_) | AgentMessage::BranchSummary(_))
        })
        .or_else(|| messages.iter().take_while(|m| matches!(m, AgentMessage::System(_))).count().checked_sub(1))
}

/// `hasCompactionAtOrAfterAnchor`: an assistant message kept from before a checkpoint still
/// carries that request's usage, which does not measure the compacted one.
pub fn has_compaction_at_or_after_anchor(messages: &[AgentMessage], anchor_index: usize) -> bool {
    let anchor_at = messages.get(anchor_index).map(AgentMessage::timestamp).filter(|at| at.is_finite());
    messages.iter().enumerate().any(|(index, message)| {
        matches!(message, AgentMessage::CompactionSummary(_))
            && index != anchor_index
            && (index > anchor_index
                || anchor_at.is_none_or(|at| !message.timestamp().is_finite() || message.timestamp() >= at))
    })
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn json_len(value: &Value) -> usize {
    js_len(&aiden_json::to_string(value))
}

fn is_signed(thinking: &ThinkingContent) -> bool {
    let signature = thinking.thinking_signature.as_deref().unwrap_or_default().trim();
    !signature.is_empty() && !PLAIN_TEXT_THINKING_SIGNATURES.contains(&signature)
}

/// `stripThinkingFromAssistant`: the message without its reasoning, or `None` when there is none
/// to remove or removing it saves nothing.
fn without_thinking(message: &AssistantMessage, include_signed: bool) -> Option<AssistantMessage> {
    let mut stripped = false;
    let mut dropped_large_signature = false;
    let mut content: Vec<Content> = message
        .content
        .iter()
        .filter(|part| match part {
            Content::Thinking(thinking) if include_signed || !is_signed(thinking) => {
                stripped = true;
                dropped_large_signature |= thinking
                    .thinking_signature
                    .as_deref()
                    .is_some_and(|signature| js_len(signature) >= LARGE_THINKING_SIGNATURE_CHARS);
                false
            }
            _ => true,
        })
        .cloned()
        .collect();
    if !stripped {
        return None;
    }
    let says_something = content.iter().any(|part| match part {
        Content::ToolCall(_) | Content::Thinking(_) => true,
        Content::Text(text) => !text.text.trim().is_empty(),
        Content::Image(_) => false,
    });
    if !says_something {
        content = vec![Content::text(OMITTED_THINKING_TEXT)];
    }
    let next = AssistantMessage { content, ..message.clone() };
    let tokens = |m: &AssistantMessage| estimate_tokens(&AgentMessage::Assistant(m.clone()));
    (dropped_large_signature || tokens(&next) < tokens(message)).then_some(next)
}

fn container_marker(value: &Value, deep: bool) -> String {
    let prefix = if deep { "deeply nested " } else { "" };
    let label = match value {
        Value::Array(items) => format!("array of {} items", format_us_integer(items.len())),
        other => {
            format!("object with {} keys", format_us_integer(other.as_object().map_or(0, Object::len)))
        }
    };
    format!("[... {prefix}{label} ({} chars) compacted ...]", format_us_integer(json_len(value)))
}

/// `compactLargeToolArgValue`: shortens long nested strings and folds what is nested too deep.
/// `None` when nothing changed.
fn shorten_value(value: &Value, depth: usize) -> Option<Value> {
    if let Some(text) = value.as_str() {
        return (depth > 0 && js_len(text) > TOOL_CALL_ARG_TEXT_LIMIT_CHARS)
            .then(|| truncate_text(text, TOOL_CALL_ARG_TEXT_LIMIT_CHARS).into());
    }
    if !matches!(value, Value::Array(_) | Value::Object(_)) {
        return None;
    }
    if depth > MAX_TOOL_ARG_DEPTH {
        return (json_len(value) > 128).then(|| container_marker(value, true).into());
    }
    match value {
        Value::Array(items) => {
            let next: Vec<Option<Value>> = items.iter().map(|item| shorten_value(item, depth + 1)).collect();
            next.iter().any(Option::is_some).then(|| {
                Value::Array(next.into_iter().zip(items).map(|(n, old)| n.unwrap_or_else(|| old.clone())).collect())
            })
        }
        Value::Object(object) => shorten_object(object, depth).map(Value::Object),
        _ => None,
    }
}

fn shorten_object(object: &Object, depth: usize) -> Option<Object> {
    let mut next: Option<Object> = None;
    for (key, item) in object.iter() {
        if let Some(shorter) = shorten_value(item, depth + 1) {
            next.get_or_insert_with(|| object.clone()).insert(key.as_str(), shorter);
        }
    }
    next
}

/// The smaller stand-in for one oversized top-level argument, if it has one.
fn compact_argument(item: &Value) -> Option<Value> {
    match item {
        Value::Array(_) | Value::Object(_) => Some(container_marker(item, false).into()),
        _ => item
            .as_str()
            .filter(|text| js_len(text) > TOOL_CALL_ARG_COMPACT_STRING_CHARS + 64)
            .map(|text| truncate_text(text, TOOL_CALL_ARG_COMPACT_STRING_CHARS).into()),
    }
}

/// `compactToolCallArguments`: long strings are cut, then the largest arguments, then whole keys
/// until the arguments fit. `None` when they already did.
fn compact_arguments(arguments: &Object) -> Option<Object> {
    let object_len = |object: &Object| json_len(&Value::Object(object.clone()));
    let shortened = shorten_object(arguments, 0);
    let mut record = shortened.clone().unwrap_or_else(|| arguments.clone());
    let mut compacted = shortened.is_some();
    let mut remaining = object_len(&record);
    if remaining <= TOOL_CALL_ARG_TOTAL_LIMIT_CHARS {
        return shortened;
    }
    let entry_size = |key: &str, value: &Value| json_len(value) + js_len(key) + 4;
    let mut measured: Vec<(String, usize)> =
        record.iter().map(|(key, value)| (key.clone(), entry_size(key, value))).collect();
    measured.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    for (key, size) in measured {
        if remaining <= TOOL_CALL_ARG_TOTAL_LIMIT_CHARS {
            break;
        }
        let Some(replacement) = record.get(&key).and_then(compact_argument) else { continue };
        let replacement_size = entry_size(&key, &replacement);
        if replacement_size < size {
            record.insert(key, replacement);
            compacted = true;
            remaining = remaining.saturating_sub(size - replacement_size);
        }
    }
    if object_len(&record) <= TOOL_CALL_ARG_TOTAL_LIMIT_CHARS {
        return compacted.then_some(record);
    }
    let priority = |key: &str| PRIORITY_TOOL_ARG_KEYS.contains(&key);
    let ordered = record.iter().filter(|(k, _)| priority(k)).chain(record.iter().filter(|(k, _)| !priority(k)));
    let mut kept = Object::new();
    let mut used = 2;
    let mut omitted = 0usize;
    for (key, value) in ordered {
        let size = entry_size(key, value) + 1;
        if used + size + OMITTED_KEYS_NOTE_RESERVE_CHARS <= TOOL_CALL_ARG_TOTAL_LIMIT_CHARS {
            kept.insert(key.as_str(), value.clone());
            used += size;
        } else {
            omitted += 1;
        }
    }
    if omitted == 0 {
        return compacted.then_some(record);
    }
    let note = format!("[... {} additional argument keys compacted ...]", format_us_integer(omitted));
    kept.insert("_compactedArgs", note.into());
    Some(kept)
}

/// `compactCompletedToolCallsInAssistant`: the message with the arguments of its finished calls
/// shortened, or `None` when they are small already.
fn with_compact_calls(message: &AssistantMessage, completed: &HashSet<String>) -> Option<AssistantMessage> {
    let shorter: BTreeMap<usize, Object> = message
        .content
        .iter()
        .enumerate()
        .filter_map(|(index, part)| match part {
            Content::ToolCall(call) if completed.contains(&call.id) => {
                Some((index, compact_arguments(&call.arguments)?))
            }
            _ => None,
        })
        .collect();
    if shorter.is_empty() {
        return None;
    }
    let mut next = message.clone();
    for (index, arguments) in shorter {
        if let Some(Content::ToolCall(call)) = next.content.get_mut(index) {
            call.arguments = arguments;
        }
    }
    Some(next)
}

/// Rewrites assistant messages oldest first until the request fits. Returns how many changed.
fn reduce_assistants(
    messages: &mut [AgentMessage],
    host: &mut dyn ReductionHost,
    reduce: impl Fn(usize, &AssistantMessage) -> Option<AssistantMessage>,
) -> usize {
    let mut reduced = 0;
    for index in 0..messages.len() {
        if !host.over_budget(messages) {
            break;
        }
        let AgentMessage::Assistant(assistant) = &messages[index] else { continue };
        let Some(next) = reduce(index, assistant) else { continue };
        let old = std::mem::replace(&mut messages[index], AgentMessage::Assistant(next));
        host.replaced(messages, index, &old);
        reduced += 1;
    }
    reduced
}

/// `stripThinkingPass`: removes reasoning, oldest first, until the request fits. Signed reasoning
/// in the running turn stays; with `include_signed_in_current_turn` only a step that calls a tool
/// keeps it, because the provider checks that signature.
pub fn strip_thinking_pass(
    messages: &mut [AgentMessage],
    host: &mut dyn ReductionHost,
    include_signed_in_current_turn: bool,
) -> usize {
    let boundary = active_turn_boundary_index(messages);
    reduce_assistants(messages, host, |index, message| {
        let prior_turn = boundary.is_some_and(|boundary| index < boundary);
        let calls_tools = message.content.iter().any(|part| matches!(part, Content::ToolCall(_)));
        without_thinking(message, prior_turn || (include_signed_in_current_turn && !calls_tools))
    })
}

/// `compactCompletedToolCallsPass`: shortens the arguments of finished tool calls, oldest first,
/// until the request fits.
pub fn compact_completed_tool_calls_pass(messages: &mut [AgentMessage], host: &mut dyn ReductionHost) -> usize {
    let completed: HashSet<String> = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::ToolResult(result) => Some(result.tool_call_id.clone()),
            _ => None,
        })
        .collect();
    if completed.is_empty() {
        return 0;
    }
    reduce_assistants(messages, host, |_, message| with_compact_calls(message, &completed))
}
