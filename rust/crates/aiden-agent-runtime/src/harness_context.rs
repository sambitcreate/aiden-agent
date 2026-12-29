//! Context projection, bounded emergency compaction, and private failure markers
//! (`main/services/generation-context.ts`, `main/services/pi-runtime-failure.ts`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_agent_core::{AgentMessage, AgentTool, AgentToolResultMessage, tool_declaration};
use aiden_generation_core::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS;
use aiden_generation_core::context::{GenerationEmergencyProjection, NextContextUsageProjection};
use aiden_generation_core::private_failure::{
    PiRuntimePrivateFailure, lookup_private_failure_key, mark_private_failure_key,
};
use aiden_json::Value;
use aiden_pi_ai::transcript::{current_system_message, render_system_message_update, system_message_text};
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, StopReason, SystemMessage, Usage, UserMessage,
};

use crate::context_reduction::{
    ReductionHost, active_turn_boundary_index, compact_completed_tool_calls_pass, has_compaction_at_or_after_anchor,
    strip_thinking_pass,
};
use crate::media::{MediaLimitsResolver, resolve_media_limits, trim_request_media};

const TOOL_RESULT_TEXT_LIMIT_CHARS: usize = 32_000;
const RECENT_TOOL_OUTPUT_BUDGET_TOKENS: f64 = 40_000.0;
const MIN_RECENT_TOOL_RESULTS: usize = 2;
const RESPONSE_RESERVE_RATIO: f64 = 0.2;
const SAFETY_RESERVE_RATIO: f64 = 0.05;
const MIN_RESERVE_TOKENS: f64 = 1_024.0;
const ESTIMATED_IMAGE_CHARS: f64 = 4_800.0;
const CONTEXT_FALLBACK_TEXT: &str = "[Aiden context notice: The active conversation could not be safely retained within this model's context window. Explain that the user should retry with a larger-context model or fewer/lower-size attachments. Do not call tools for this notice.]";
const OMITTED_IMAGE_TEXT: &str =
    "[Image content retained in Aiden's private journal but omitted from this text-only model request.]";

/// Attaches host-only failure provenance off JSON, IPC, and Pi journal payloads.
pub fn mark_pi_runtime_private_failure(message: &AssistantMessage, failure: PiRuntimePrivateFailure) {
    mark_private_failure_key(
        &message.api,
        &message.provider,
        &message.model,
        message.timestamp,
        message.error_message.as_deref(),
        failure,
    );
}

/// Reads host-only failure provenance for an assistant message, if any.
pub fn pi_runtime_private_failure(message: &AssistantMessage) -> Option<PiRuntimePrivateFailure> {
    lookup_private_failure_key(
        &message.api,
        &message.provider,
        &message.model,
        message.timestamp,
        message.error_message.as_deref(),
    )
}

/// `modelRetainsSystemUpdates`: `compat.supportsMidConvoSystemMessages === true`.
pub fn model_retains_system_updates(model: &Model) -> bool {
    model.compat_bool("supportsMidConvoSystemMessages") == Some(true)
}

/// `GenerationContextOptions`.
#[derive(Clone, Default)]
pub struct GenerationContextOptions {
    /// User budget reserve override.
    pub compaction_reserve_tokens: Option<f64>,
    /// Model context window.
    pub context_window: f64,
    /// Active system prompt text.
    pub system_prompt: String,
    /// Declared tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Authoritative provider id.
    pub provider_id: Option<String>,
    /// Authoritative model id.
    pub model_id: Option<String>,
    /// Whether the model accepts image blocks.
    pub supports_images: bool,
    /// Whether later system updates stay in place (`supportsMidConvoSystemMessages`).
    pub retains_system_updates: bool,
    /// Deferred tools held behind `codemode` / `tool_search` (unpriced up front).
    pub deferred_tools: Vec<Arc<dyn AgentTool>>,
    /// Prompt sections attributed to static breakdown categories (`skills`, `memory`, `bot-instructions`).
    pub context_prompt_sections: BTreeMap<String, String>,
    /// The route's inline media limits, read for every request; the shared defaults without one.
    pub media_limits: Option<MediaLimitsResolver>,
}

impl GenerationContextOptions {
    /// Options initialized for a model, system prompt, and declared tools.
    pub fn for_model(model: &Model, system_prompt: impl Into<String>, tools: Vec<Arc<dyn AgentTool>>) -> Self {
        Self {
            compaction_reserve_tokens: None,
            context_window: model.context_window,
            system_prompt: system_prompt.into(),
            tools,
            provider_id: Some(model.provider.clone()),
            model_id: Some(model.id.clone()),
            supports_images: model.input.iter().any(|m| m == "image"),
            retains_system_updates: model_retains_system_updates(model),
            deferred_tools: Vec::new(),
            context_prompt_sections: BTreeMap::new(),
            media_limits: None,
        }
    }
}

/// `GenerationContextCompaction`.
#[derive(Debug, Clone)]
pub struct GenerationContextCompaction {
    /// Outbound projected messages.
    pub messages: Vec<AgentMessage>,
    /// Whether compaction ran.
    pub compacted: bool,
    /// Estimated tokens before compaction.
    pub estimated_tokens_before: f64,
    /// Estimated tokens after compaction.
    pub estimated_tokens_after: f64,
    /// Input budget tokens (`contextWindow - reserveTokens`).
    pub input_budget_tokens: f64,
    /// Number of truncated tool results.
    pub truncated_tool_results: usize,
    /// Number of omitted earlier tool results.
    pub compacted_tool_results: usize,
    /// Number of assistant messages whose reasoning or finished tool arguments were shortened.
    pub reduced_assistant_payloads: usize,
    /// Number of removed historical messages.
    pub removed_history_messages: usize,
    /// Number of removed current-turn messages.
    pub removed_current_turn_messages: usize,
    /// Whether the active payload was replaced with the fallback notice.
    pub used_context_fallback: bool,
    /// Emergency outcome classification.
    pub emergency_projection: GenerationEmergencyProjection,
}

#[derive(Debug, Clone, Copy)]
struct ContextLimits {
    context_window: f64,
    reserve_tokens: f64,
    static_tokens: f64,
    input_budget_tokens: f64,
}

fn js_len(text: &str) -> f64 {
    text.encode_utf16().count() as f64
}

fn tool_chars(tool: &dyn AgentTool) -> f64 {
    let decl = tool_declaration(tool);
    let obj = aiden_json::json!({
        "name": decl.name,
        "label": tool.label(),
        "description": decl.description,
        "parameters": decl.parameters,
    });
    let serialized = aiden_json::to_string(&obj);
    if !serialized.is_empty() {
        serialized.encode_utf16().count() as f64
    } else {
        js_len(tool.name()) + js_len(tool.label()) + js_len(tool.description()) + 64.0
    }
}

/// `estimateStaticContextTokens`.
pub fn estimate_static_context_tokens(options: &GenerationContextOptions) -> f64 {
    let mut chars = js_len(&options.system_prompt);
    for tool in &options.tools {
        chars += tool_chars(tool.as_ref());
    }
    (chars / 4.0).ceil()
}

fn context_limits(options: &GenerationContextOptions) -> ContextLimits {
    let context_window = if options.context_window.is_finite() && options.context_window > 0.0 {
        options.context_window.floor().max(1.0)
    } else {
        1.0
    };
    let response_reserve = DEFAULT_COMPACTION_RESERVE_TOKENS
        .min((context_window * RESPONSE_RESERVE_RATIO).floor().max(MIN_RESERVE_TOKENS));
    let safety_reserve = (context_window * SAFETY_RESERVE_RATIO).floor().max(MIN_RESERVE_TOKENS);
    let requested = options.compaction_reserve_tokens.unwrap_or(0.0);
    let reserve_tokens = (context_window - 1.0).min((response_reserve + safety_reserve).max(requested));
    ContextLimits {
        context_window,
        reserve_tokens,
        static_tokens: estimate_static_context_tokens(options),
        input_budget_tokens: (context_window - reserve_tokens).max(0.0),
    }
}

fn content_chars(content: &MessageContent) -> f64 {
    match content {
        MessageContent::Text(t) => js_len(t),
        MessageContent::Blocks(b) => blocks_chars(b),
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

pub(crate) fn estimate_tokens(message: &AgentMessage) -> f64 {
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

fn calculate_context_tokens(usage: &Usage) -> f64 {
    if usage.total_tokens != 0.0 && !usage.total_tokens.is_nan() {
        usage.total_tokens
    } else {
        usage.input + usage.output + usage.cache_read + usage.cache_write
    }
}

struct ContextEstimate {
    tokens: f64,
    usage_tokens: f64,
    last_usage_index: Option<usize>,
}

fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextEstimate {
    let anchor = messages.iter().enumerate().rev().find_map(|(i, m)| match m {
        AgentMessage::Assistant(a)
            if !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error)
                && calculate_context_tokens(&a.usage) > 0.0 =>
        {
            Some((i, &a.usage))
        }
        _ => None,
    });
    match anchor {
        None => ContextEstimate {
            tokens: messages.iter().map(estimate_tokens).sum(),
            usage_tokens: 0.0,
            last_usage_index: None,
        },
        Some((index, usage)) => {
            let usage_tokens = calculate_context_tokens(usage);
            let trailing: f64 = messages[index + 1..].iter().map(estimate_tokens).sum();
            ContextEstimate { tokens: usage_tokens + trailing, usage_tokens, last_usage_index: Some(index) }
        }
    }
}

fn message_tokens(messages: &[AgentMessage]) -> f64 {
    messages.iter().map(|m| if matches!(m, AgentMessage::System(_)) { 0.0 } else { estimate_tokens(m) }).sum()
}

fn current_system_prompt_from_agent(messages: &[AgentMessage]) -> String {
    let sys: Vec<Message> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some(Message::System(s.clone())),
            _ => None,
        })
        .collect();
    current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default()
}

fn retained_system_update_tokens(messages: &[AgentMessage]) -> f64 {
    let sys: Vec<&SystemMessage> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some(s),
            _ => None,
        })
        .collect();
    if sys.is_empty() {
        return 0.0;
    }
    let leading = messages.first().and_then(|m| match m {
        AgentMessage::System(s) => Some(s),
        _ => None,
    });
    let mut sent_chars = 0.0;
    for s in &sys {
        if leading.is_none_or(|l| !std::ptr::eq(*s, l)) {
            sent_chars += js_len(&render_system_message_update(s));
        }
    }
    let replayed_chars =
        js_len(&current_system_prompt_from_agent(messages)) - leading.map_or(0.0, |l| js_len(&system_message_text(l)));
    ((sent_chars - replayed_chars) / 4.0).ceil().max(0.0)
}

fn retained_tail_system_tokens(messages: &[AgentMessage], retains: bool) -> f64 {
    if !retains {
        return 0.0;
    }
    messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some((js_len(&render_system_message_update(s)) / 4.0).ceil()),
            _ => None,
        })
        .sum()
}

fn post_anchor_prompt_chars(messages: &[AgentMessage], anchor_index: usize) -> f64 {
    let mut chars = 0.0;
    let mut active_sections: indexmap::IndexMap<String, (usize, f64)> = indexmap::IndexMap::new();
    for (index, message) in messages.iter().enumerate() {
        let AgentMessage::System(system) = message else { continue };
        if index > anchor_index {
            let no_sections = SystemMessage { sections: None, ..system.clone() };
            chars += js_len(&system_message_text(&no_sections));
        }
        for (name, value) in system.sections.iter().flatten() {
            if value.is_null() {
                active_sections.shift_remove(name);
            } else {
                active_sections.insert(name.clone(), (index, js_len(value.as_str().unwrap_or_default())));
            }
        }
    }
    for (index, len) in active_sections.values() {
        if *index > anchor_index {
            chars += len;
        }
    }
    chars
}

fn retained_tail_system_tokens_beyond_prompt(messages: &[AgentMessage], anchor_index: usize, retains: bool) -> f64 {
    if !retains {
        return 0.0;
    }
    let mut sent_chars = 0.0;
    for m in messages.get(anchor_index + 1..).unwrap_or(&[]) {
        if let AgentMessage::System(s) = m {
            sent_chars += js_len(&render_system_message_update(s));
        }
    }
    ((sent_chars - post_anchor_prompt_chars(messages, anchor_index)) / 4.0).ceil().max(0.0)
}

fn transcript_message_tokens(messages: &[AgentMessage], retains: bool) -> f64 {
    message_tokens(messages) + if retains { retained_system_update_tokens(messages) } else { 0.0 }
}

/// `projectMessagesForModel(messages, supportsImages)`: a text-only model request replaces each
/// image block with the one retained-image notice. The golden legacy-context test asserts this
/// projection is model-neutral at rest and changed only at request time.
pub fn project_messages_for_model(messages: &[AgentMessage], supports_images: bool) -> Vec<AgentMessage> {
    if supports_images {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|message| match message {
            AgentMessage::User(u) => match &u.content {
                MessageContent::Blocks(blocks) if blocks.iter().any(|p| matches!(p, Content::Image(_))) => {
                    let mut next: Vec<Content> =
                        blocks.iter().filter(|p| !matches!(p, Content::Image(_))).cloned().collect();
                    next.push(Content::text(OMITTED_IMAGE_TEXT));
                    AgentMessage::User(UserMessage { content: MessageContent::Blocks(next), timestamp: u.timestamp })
                }
                _ => message.clone(),
            },
            AgentMessage::ToolResult(t) if t.content.iter().any(|p| matches!(p, Content::Image(_))) => {
                let mut next: Vec<Content> =
                    t.content.iter().filter(|p| !matches!(p, Content::Image(_))).cloned().collect();
                next.push(Content::text(OMITTED_IMAGE_TEXT));
                AgentMessage::ToolResult(AgentToolResultMessage { content: next, ..t.clone() })
            }
            _ => message.clone(),
        })
        .collect()
}

/// `projectRequestMessages`: the request's messages for a model, with its images trimmed.
fn project_request_messages(messages: &[AgentMessage], options: &GenerationContextOptions) -> Vec<AgentMessage> {
    trim_request_media(
        project_messages_for_model(messages, options.supports_images),
        resolve_media_limits(options.media_limits.as_ref()),
    )
}

fn last_user_index(messages: &[AgentMessage]) -> Option<usize> {
    messages.iter().rposition(|m| matches!(m, AgentMessage::User(_)))
}

fn should_compact_budget(context_tokens: f64, context_window: f64, reserve_tokens: f64) -> bool {
    context_tokens > context_window - reserve_tokens
}

/// `projectNextContextUsage(messages, options)`.
pub fn project_next_context_usage(
    messages: &[AgentMessage],
    options: &GenerationContextOptions,
) -> NextContextUsageProjection {
    let projected = project_request_messages(messages, options);
    let static_tokens = estimate_static_context_tokens(options);
    let estimated_messages = transcript_message_tokens(&projected, options.retains_system_updates);
    let provider_estimate = estimate_context_tokens(&projected);
    let anchor_index = provider_estimate.last_usage_index.filter(|&idx| {
        matches!(
            projected.get(idx),
            Some(AgentMessage::Assistant(a))
                if !has_compaction_at_or_after_anchor(&projected, idx)
                    && options.provider_id.as_deref() == Some(a.provider.as_str())
                    && options.model_id.as_deref() == Some(a.model.as_str())
        )
    });
    let trailing = match anchor_index {
        None => estimated_messages,
        Some(idx) => {
            message_tokens(projected.get(idx + 1..).unwrap_or(&[]))
                + retained_tail_system_tokens_beyond_prompt(&projected, idx, options.retains_system_updates)
        }
    };
    let provider_anchored_tokens = match anchor_index {
        None => 0.0,
        Some(idx) => {
            provider_estimate.tokens
                + retained_tail_system_tokens(projected.get(idx + 1..).unwrap_or(&[]), options.retains_system_updates)
        }
    };
    let provider_usage_tokens = if anchor_index.is_some() { provider_estimate.usage_tokens } else { 0.0 };
    let anchored_with_static =
        if provider_usage_tokens > 0.0 { provider_usage_tokens + static_tokens + trailing } else { 0.0 };
    let context_tokens =
        (static_tokens + estimated_messages).max(provider_anchored_tokens).max(anchored_with_static).ceil();
    let compressible_history_messages = match last_user_index(&projected) {
        None => projected.len(),
        Some(idx) => idx,
    };
    let limits = context_limits(options);
    NextContextUsageProjection {
        context_tokens,
        message_tokens: estimated_messages,
        static_tokens,
        provider_usage_tokens,
        added_after_usage_anchor_tokens: trailing,
        usage_anchor_index: anchor_index,
        compressible_history_messages,
        should_compact: should_compact_budget(context_tokens, limits.context_window, limits.reserve_tokens),
        compacted: projected.iter().any(|message| matches!(message, AgentMessage::CompactionSummary(_))),
    }
}

pub(crate) fn format_us_integer(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return text.to_owned();
    }
    let omitted = units.len() - max_chars;
    let marker = format!("\n\n[... {} characters compacted ...]\n\n", format_us_integer(omitted));
    let marker_len = marker.encode_utf16().count();
    let available = max_chars.saturating_sub(marker_len);
    let head_len = available.div_ceil(2);
    let tail_len = available / 2;
    let head = String::from_utf16_lossy(&units[..head_len]);
    let tail = if tail_len > 0 { String::from_utf16_lossy(&units[units.len() - tail_len..]) } else { String::new() };
    format!("{head}{marker}{tail}")
}

fn truncate_tool_result(message: &AgentToolResultMessage) -> (AgentToolResultMessage, bool) {
    let joined = message
        .content
        .iter()
        .filter_map(|p| match p {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if joined.encode_utf16().count() <= TOOL_RESULT_TEXT_LIMIT_CHARS {
        return (message.clone(), false);
    }
    let mut content = vec![Content::text(truncate_text(&joined, TOOL_RESULT_TEXT_LIMIT_CHARS))];
    content.extend(message.content.iter().filter(|p| matches!(p, Content::Image(_))).cloned());
    (AgentToolResultMessage { content, ..message.clone() }, true)
}

fn compacted_tool_result(message: &AgentToolResultMessage) -> AgentToolResultMessage {
    let outcome = if message.is_error { "error payload" } else { "result payload" };
    AgentToolResultMessage {
        content: vec![Content::text(format!(
            "[Earlier {} {outcome} omitted to stay within the model context window. This tool call already completed; do not repeat it solely because its payload was omitted.]",
            message.tool_name
        ))],
        ..message.clone()
    }
}

fn context_fallback(messages: &[AgentMessage]) -> AgentMessage {
    let timestamp = messages.iter().map(AgentMessage::timestamp).filter(|t| t.is_finite()).fold(0.0_f64, f64::max);
    AgentMessage::user_text(CONTEXT_FALLBACK_TEXT, if timestamp > 0.0 { timestamp } else { 1.0 })
}

fn system_message_from_agent_slice(messages: &[AgentMessage]) -> Option<SystemMessage> {
    let sys: Vec<Message> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some(Message::System(s.clone())),
            _ => None,
        })
        .collect();
    current_system_message(&sys)
}

fn current_turn_start(messages: &[AgentMessage]) -> usize {
    active_turn_boundary_index(messages).map_or(0, |boundary| boundary + 1)
}

fn current_turn_tool_results(messages: &[AgentMessage]) -> Vec<usize> {
    (current_turn_start(messages)..messages.len())
        .filter(|&i| matches!(messages[i], AgentMessage::ToolResult(_)))
        .collect()
}

/// The reduction passes measure each candidate in full here. The usage anchor is found by its
/// timestamp, which a shortened message keeps.
struct Fitting<'a, F>(&'a F);

impl<F: Fn(&[AgentMessage]) -> bool> ReductionHost for Fitting<'_, F> {
    fn over_budget(&self, messages: &[AgentMessage]) -> bool {
        (self.0)(messages)
    }

    fn replaced(&mut self, _messages: &[AgentMessage], _index: usize, _old: &AgentMessage) {}
}

/// `compactGenerationContext(messages, options)`.
pub fn compact_generation_context(
    messages: &[AgentMessage],
    options: &GenerationContextOptions,
) -> GenerationContextCompaction {
    let retained = project_request_messages(messages, options);
    let limits = context_limits(options);
    let estimated_message_tokens_before = transcript_message_tokens(&retained, options.retains_system_updates);
    let provider_estimate = estimate_context_tokens(&retained);
    let usage_anchor_idx = provider_estimate.last_usage_index.filter(|&idx| {
        matches!(
            retained.get(idx),
            Some(AgentMessage::Assistant(a))
                if !has_compaction_at_or_after_anchor(&retained, idx)
                    && options.provider_id.as_deref() == Some(a.provider.as_str())
                    && options.model_id.as_deref() == Some(a.model.as_str())
        )
    });
    let usage_anchor_ts = usage_anchor_idx.and_then(|idx| retained.get(idx)).map(AgentMessage::timestamp);
    let provider_aware_tokens = match usage_anchor_idx {
        Some(idx) => {
            provider_estimate.tokens
                + retained_tail_system_tokens(retained.get(idx + 1..).unwrap_or(&[]), options.retains_system_updates)
        }
        None => 0.0,
    };
    let estimated_tokens_before = provider_aware_tokens.max(estimated_message_tokens_before + limits.static_tokens);
    let estimated_prefix_tokens = match usage_anchor_idx {
        Some(idx) => message_tokens(&retained[..=idx]),
        None => 0.0,
    };
    let anchor_static_tokens = match usage_anchor_idx {
        Some(idx) if options.retains_system_updates => {
            (limits.static_tokens - (post_anchor_prompt_chars(&retained, idx) / 4.0).ceil()).max(0.0)
        }
        _ => limits.static_tokens,
    };
    let provider_prefix_ratio =
        if usage_anchor_idx.is_some() && provider_estimate.usage_tokens > 0.0 && estimated_prefix_tokens > 0.0 {
            ((provider_estimate.usage_tokens - anchor_static_tokens) / estimated_prefix_tokens).max(1.0)
        } else {
            1.0
        };
    let estimated_total_tokens = |candidate: &[AgentMessage]| -> f64 {
        let estimated_msgs = transcript_message_tokens(candidate, options.retains_system_updates);
        let heuristic_total = limits.static_tokens + estimated_msgs;
        let Some(anchor_ts) = usage_anchor_ts else {
            return heuristic_total.ceil();
        };
        let Some(anchor_pos) =
            candidate.iter().position(|m| matches!(m, AgentMessage::Assistant(a) if a.timestamp == anchor_ts))
        else {
            return heuristic_total.ceil();
        };
        let retained_prefix = message_tokens(&candidate[..=anchor_pos]);
        let trailing = message_tokens(candidate.get(anchor_pos + 1..).unwrap_or(&[]))
            + retained_tail_system_tokens_beyond_prompt(candidate, anchor_pos, options.retains_system_updates);
        heuristic_total.max(limits.static_tokens + retained_prefix * provider_prefix_ratio + trailing).ceil()
    };
    let message_budget_tokens =
        ((limits.input_budget_tokens - limits.static_tokens) / provider_prefix_ratio).floor().max(0.0);

    if !should_compact_budget(estimated_tokens_before, limits.context_window, limits.reserve_tokens) {
        return GenerationContextCompaction {
            messages: retained,
            compacted: false,
            estimated_tokens_before,
            estimated_tokens_after: estimated_tokens_before,
            input_budget_tokens: limits.input_budget_tokens,
            truncated_tool_results: 0,
            compacted_tool_results: 0,
            reduced_assistant_payloads: 0,
            removed_history_messages: 0,
            removed_current_turn_messages: 0,
            used_context_fallback: false,
            emergency_projection: GenerationEmergencyProjection::None,
        };
    }

    let mut truncated_tool_results = 0usize;
    let mut transformed: Vec<AgentMessage> = retained
        .iter()
        .map(|m| match m {
            AgentMessage::ToolResult(t) => {
                let (next, truncated) = truncate_tool_result(t);
                if truncated {
                    truncated_tool_results += 1;
                }
                AgentMessage::ToolResult(next)
            }
            other => other.clone(),
        })
        .collect();

    let over_budget = |cand: &[AgentMessage]| estimated_total_tokens(cand) > limits.input_budget_tokens;

    if over_budget(&transformed)
        && let Some(sys) = system_message_from_agent_slice(&transformed)
    {
        let mut next = vec![AgentMessage::System(sys)];
        next.extend(transformed.into_iter().filter(|m| !matches!(m, AgentMessage::System(_))));
        transformed = next;
    }

    let mut removed_history_messages = 0usize;
    let mut compacted_tool_results = 0usize;
    let mut removed_current_turn_messages = 0usize;
    let mut used_context_fallback = false;

    // Step 1: remove oldest historical user turns while keeping the newest 2 user turns.
    if over_budget(&transformed) {
        let user_indexes: Vec<usize> = transformed
            .iter()
            .enumerate()
            .filter_map(|(i, m)| matches!(m, AgentMessage::User(_)).then_some(i))
            .collect();
        if user_indexes.len() > 2 {
            let first_user = user_indexes[0];
            let prefix = transformed[..first_user].to_vec();
            let mut low = 1usize;
            let high = user_indexes.len() - 2;
            while low < high {
                let mut cand = prefix.clone();
                cand.extend(transformed[user_indexes[low]..].iter().cloned());
                if over_budget(&cand) {
                    low += 1;
                } else {
                    break;
                }
            }
            let removed = user_indexes[low] - first_user;
            if removed > 0 {
                transformed.drain(first_user..user_indexes[low]);
                removed_history_messages += removed;
            }
        }
    }

    // Step 2: compact earlier tool results in current turn.
    if over_budget(&transformed) {
        let tool_indexes = current_turn_tool_results(&transformed);
        let recent_budget =
            RECENT_TOOL_OUTPUT_BUDGET_TOKENS.min((message_budget_tokens * 0.45).floor().max(MIN_RESERVE_TOKENS));
        let mut protected = BTreeSet::new();
        let mut tokens = 0.0;
        for &idx in tool_indexes.iter().rev() {
            let next_tokens = tokens + estimate_tokens(&transformed[idx]);
            if protected.len() < MIN_RECENT_TOOL_RESULTS || next_tokens <= recent_budget {
                protected.insert(idx);
                tokens = next_tokens;
            } else {
                break;
            }
        }
        for &idx in &tool_indexes {
            if !over_budget(&transformed) {
                break;
            }
            if protected.contains(&idx) {
                continue;
            }
            if let AgentMessage::ToolResult(t) = &transformed[idx] {
                transformed[idx] = AgentMessage::ToolResult(compacted_tool_result(t));
                compacted_tool_results += 1;
            }
        }
        let newest_protected: Vec<usize> = protected.into_iter().collect();
        let mut cursor = 0usize;
        while over_budget(&transformed) && newest_protected.len().saturating_sub(cursor) > MIN_RECENT_TOOL_RESULTS {
            let idx = newest_protected[cursor];
            cursor += 1;
            if let AgentMessage::ToolResult(t) = &transformed[idx] {
                transformed[idx] = AgentMessage::ToolResult(compacted_tool_result(t));
                compacted_tool_results += 1;
            }
        }
    }

    // Step 3: remove remaining pre-current-turn history if still over budget.
    if over_budget(&transformed)
        && let Some(current_user) = last_user_index(&transformed)
        && current_user > 0
    {
        let checkpoint_index =
            transformed[..current_user].iter().rposition(|m| matches!(m, AgentMessage::CompactionSummary(_)));
        let system_prefix_end = transformed.iter().take_while(|m| matches!(m, AgentMessage::System(_))).count();
        let start = system_prefix_end.max(checkpoint_index.map_or(0, |i| i + 1));
        if current_user > start {
            let removed = current_user - start;
            transformed.drain(start..current_user);
            removed_history_messages += removed;
        }
    }

    // Step 4: remove old reasoning, then shorten the arguments of finished tool calls.
    let mut fitting = Fitting(&over_budget);
    let mut reduced_assistant_payloads = strip_thinking_pass(&mut transformed, &mut fitting, false);
    reduced_assistant_payloads += compact_completed_tool_calls_pass(&mut transformed, &mut fitting);

    // Step 5: remove oldest assistant batches in the current turn.
    if over_budget(&transformed) {
        let assistant_indexes: Vec<usize> = (current_turn_start(&transformed)..transformed.len())
            .filter(|&i| matches!(transformed[i], AgentMessage::Assistant(_)))
            .collect();
        if assistant_indexes.len() > 1 {
            let start = assistant_indexes[0];
            let prefix = transformed[..start].to_vec();
            let mut low = 1usize;
            let high = assistant_indexes.len() - 1;
            while low < high {
                let mut cand = prefix.clone();
                cand.extend(transformed[assistant_indexes[low]..].iter().cloned());
                if over_budget(&cand) {
                    low += 1;
                } else {
                    break;
                }
            }
            let removed = assistant_indexes[low] - start;
            if removed > 0 {
                transformed.drain(start..assistant_indexes[low]);
                removed_current_turn_messages += removed;
            }
        }
    }

    // Step 6: compact even the newest tool results in current turn.
    if over_budget(&transformed) {
        for idx in current_turn_tool_results(&transformed) {
            if !over_budget(&transformed) {
                break;
            }
            if let AgentMessage::ToolResult(t) = &transformed[idx] {
                let already_omitted = t.content.first().is_some_and(|p| match p {
                    Content::Text(txt) => txt.text.contains("payload omitted to stay within"),
                    _ => false,
                });
                if !already_omitted {
                    transformed[idx] = AgentMessage::ToolResult(compacted_tool_result(t));
                    compacted_tool_results += 1;
                }
            }
        }
    }

    // Step 7: signed reasoning in the running turn goes too, where no tool call needs it.
    reduced_assistant_payloads += strip_thinking_pass(&mut transformed, &mut Fitting(&over_budget), true);

    // Step 8: active fallback notice.
    if over_budget(&transformed) {
        let system_prefix_end = transformed.iter().take_while(|m| matches!(m, AgentMessage::System(_))).count();
        removed_current_turn_messages += transformed.len().saturating_sub(system_prefix_end);
        transformed.truncate(system_prefix_end);
        transformed.push(context_fallback(&retained));
        used_context_fallback = true;
    }

    let emergency_projection = if used_context_fallback {
        GenerationEmergencyProjection::ActivePayloadReplaced {
            category: "active_context_too_large".to_owned(),
            requires_durable_checkpoint: false,
        }
    } else if removed_history_messages > 0 {
        GenerationEmergencyProjection::HistoryRemoved { removed_history_messages, requires_durable_checkpoint: true }
    } else if truncated_tool_results + compacted_tool_results + reduced_assistant_payloads > 0 {
        GenerationEmergencyProjection::ActivePayloadReduced {
            truncated_tool_results,
            compacted_tool_results,
            reduced_assistant_payloads,
            requires_durable_checkpoint: false,
        }
    } else {
        GenerationEmergencyProjection::None
    };

    let estimated_tokens_after = estimated_total_tokens(&transformed);
    GenerationContextCompaction {
        messages: transformed,
        compacted: true,
        estimated_tokens_before,
        estimated_tokens_after,
        input_budget_tokens: limits.input_budget_tokens,
        truncated_tool_results,
        compacted_tool_results,
        reduced_assistant_payloads,
        removed_history_messages,
        removed_current_turn_messages,
        used_context_fallback,
        emergency_projection,
    }
}

/// Stateful transform matching `createGenerationContextTransform` so `RuntimeHarness` can
/// inspect `take_last_emergency_projection()` after `transform_context`.
#[derive(Clone)]
pub struct GenerationContextTransform {
    options: Arc<Mutex<GenerationContextOptions>>,
    last_emergency: Arc<Mutex<GenerationEmergencyProjection>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl GenerationContextTransform {
    /// Creates a transform over `options`.
    pub fn new(options: GenerationContextOptions) -> Self {
        Self {
            options: Arc::new(Mutex::new(options)),
            last_emergency: Arc::new(Mutex::new(GenerationEmergencyProjection::None)),
        }
    }

    /// Updates dynamic system prompt and declared tool schemas while keeping the captured budget.
    pub fn update_context(&self, system_prompt: String, tools: Vec<Arc<dyn AgentTool>>) {
        let mut opts = lock(&self.options);
        opts.system_prompt = system_prompt;
        opts.tools = tools;
    }

    /// Runs emergency fitting on `messages` and remembers the resulting emergency projection.
    pub fn transform(&self, messages: &[AgentMessage]) -> Vec<AgentMessage> {
        let opts = lock(&self.options).clone();
        let result = compact_generation_context(messages, &opts);
        *lock(&self.last_emergency) = result.emergency_projection;
        result.messages
    }

    /// Takes and resets the last emergency projection.
    pub fn take_last_emergency_projection(&self) -> GenerationEmergencyProjection {
        std::mem::take(&mut *lock(&self.last_emergency))
    }

    /// Snapshot of current options.
    pub fn options(&self) -> GenerationContextOptions {
        lock(&self.options).clone()
    }
}

/// One static category in [`RuntimeContextBreakdown`].
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeContextBreakdownCategory {
    pub id: String,
    pub tokens: f64,
}

/// One server's deferred tool summary in [`RuntimeDeferredCategory`].
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeDeferredServer {
    pub name: String,
    pub count: usize,
    pub tokens: f64,
}

/// Deferred tool category in [`RuntimeContextBreakdown`].
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeDeferredCategory {
    pub id: String,
    pub tokens: f64,
    pub count: usize,
    pub servers: Vec<RuntimeDeferredServer>,
}

/// Static + deferred breakdown for a runtime context projection (`estimateContextBreakdown`).
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeContextBreakdown {
    pub categories: Vec<RuntimeContextBreakdownCategory>,
    pub deferred: Vec<RuntimeDeferredCategory>,
}

fn is_mcp_tool(tool: &dyn AgentTool) -> bool {
    tool.mcp_identity().is_some() || (tool.codemode() == Some(true) && tool.discovery().is_some())
}

/// `estimateContextBreakdown`: partitions `estimate_static_context_tokens(options)` across static
/// categories so their sum equals `static_tokens`, and groups `deferred_tools` by server label.
pub fn estimate_context_breakdown(options: &GenerationContextOptions) -> RuntimeContextBreakdown {
    let total_static = estimate_static_context_tokens(options);
    let mut prompt_remaining = js_len(&options.system_prompt);
    let mut raw: Vec<(&'static str, f64)> = Vec::new();

    for (key, id) in [
        ("skills", "skills"),
        ("memory", "memory"),
        ("bot-instructions", "bot-instructions"),
        ("project-instructions", "project-instructions"),
        ("mcp-instructions", "mcp-instructions"),
    ] {
        if let Some(section) = options.context_prompt_sections.get(key) {
            let chars = js_len(section).min(prompt_remaining);
            if chars > 0.0 {
                prompt_remaining -= chars;
                raw.push((id, chars));
            }
        }
    }
    if prompt_remaining > 0.0 {
        raw.push(("system-prompt", prompt_remaining));
    }

    let mut builtin_chars = 0.0;
    let mut mcp_chars = 0.0;
    for tool in &options.tools {
        let chars = tool_chars(tool.as_ref());
        if is_mcp_tool(tool.as_ref()) {
            mcp_chars += chars;
        } else {
            builtin_chars += chars;
        }
    }
    if builtin_chars > 0.0 {
        raw.push(("builtin-tools", builtin_chars));
    }
    if mcp_chars > 0.0 {
        raw.push(("mcp-tools", mcp_chars));
    }

    let mut categories = Vec::new();
    let total_chars: f64 = raw.iter().map(|(_, c)| *c).sum();
    if total_static > 0.0 && total_chars > 0.0 {
        let exact: Vec<(&'static str, f64)> =
            raw.iter().map(|(id, c)| (*id, (*c / total_chars) * total_static)).collect();
        let mut floors: Vec<(&'static str, f64, f64)> =
            exact.iter().map(|(id, v)| (*id, v.floor(), v - v.floor())).collect();
        let mut assigned: f64 = floors.iter().map(|(_, f, _)| *f).sum();
        let mut order: Vec<usize> = (0..floors.len()).collect();
        order.sort_by(|&a, &b| floors[b].2.total_cmp(&floors[a].2));
        let mut idx = 0;
        while assigned < total_static && !order.is_empty() {
            let target = order[idx % order.len()];
            floors[target].1 += 1.0;
            assigned += 1.0;
            idx += 1;
        }
        for (id, tokens, _) in floors {
            if tokens > 0.0 {
                categories.push(RuntimeContextBreakdownCategory { id: id.to_owned(), tokens });
            }
        }
    }

    let mut by_server: BTreeMap<String, (String, usize, f64)> = BTreeMap::new();
    for tool in &options.deferred_tools {
        let Some(disc) = tool.discovery() else { continue };
        let entry = by_server.entry(disc.namespace.clone()).or_insert_with(|| (disc.label.clone(), 0, 0.0));
        entry.1 += 1;
        entry.2 += tool_chars(tool.as_ref());
    }
    let mut servers: Vec<RuntimeDeferredServer> = by_server
        .into_values()
        .map(|(name, count, chars)| RuntimeDeferredServer { name, count, tokens: (chars / 4.0).ceil() })
        .collect();
    servers.sort_by(|a, b| b.tokens.total_cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    let deferred = if servers.is_empty() {
        Vec::new()
    } else {
        let tokens: f64 = servers.iter().map(|s| s.tokens).sum();
        let count: usize = servers.iter().map(|s| s.count).sum();
        vec![RuntimeDeferredCategory { id: "mcp-tools".to_owned(), tokens, count, servers }]
    };

    RuntimeContextBreakdown { categories, deferred }
}

#[allow(dead_code)]
fn _keep_unused_warnings_away(_: VecDeque<()>) {}
