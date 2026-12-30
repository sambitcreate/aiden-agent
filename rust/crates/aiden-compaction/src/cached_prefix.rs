//! `pi-compaction-core.ts` cached-prefix summaries: a threshold or manual summary sent as the
//! continuation of the chat's last foreground request ([`aiden_agent_runtime::side_call_prefix`]),
//! so the provider reads the prefix it already cached instead of writing a new one.

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::ContinuationRequest;
use aiden_agent_runtime::side_call_prefix::{
    SideCallContinuationOptions, SideCallPrefix, memory_fact_lines_in, side_call_continuation,
};
use aiden_pi_ai::{Content, Message, MessageContent, Model, StopReason, Usage, UserMessage};

use crate::coordinator::MemoryFactsHook;
use crate::engine::{FileOps, calculate_context_tokens, compute_file_lists, estimate_tokens, format_file_operations};
use crate::summary_runtime::SummaryRuntimePort;

/// `cachedPrefixSummaryInstruction(customInstructions, tailShortened)`: the instruction a
/// cached-prefix summary appends as the last user message. It asks for Pi's checkpoint format and
/// for no memory fact; the reply is still filtered before anything is stored. With
/// `tail_shortened` it also asks for what the latest messages held, because most of them go too.
pub fn cached_prefix_summary_instruction(custom_instructions: Option<&str>, tail_shortened: bool) -> String {
    let latest = if tail_shortened {
        "Most of the latest messages are removed too, so also record what they asked for, did and found."
    } else {
        "The latest messages stay in the conversation word for word after this summary."
    };
    let detail = format!(
        "Keep each section concise. Preserve exact file paths, function names, and error messages. Note and preserve the user's reply language so the continuing assistant responds in the same language. Include what any earlier summary in the conversation records. {latest}"
    );
    let mut lines = vec![
        "Stop here and write a checkpoint summary of this conversation so far, for another assistant that will continue the work. Do not answer or continue the conversation and do not call any tool: reply with the summary only.",
        "",
        "Use this EXACT format:",
        "",
        "## Goal",
        "[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]",
        "",
        "## Constraints & Preferences",
        "- [Any constraints, preferences, reply language, or requirements mentioned or used by the user]",
        "- [Or \"(none)\" if none were mentioned]",
        "",
        "## Progress",
        "### Done",
        "- [x] [Completed tasks/changes]",
        "",
        "### In Progress",
        "- [ ] [Current work]",
        "",
        "### Blocked",
        "- [Issues preventing progress, if any]",
        "",
        "## Key Decisions",
        "- **[Decision]**: [Brief rationale]",
        "",
        "## Next Steps",
        "1. [Ordered list of what should happen next]",
        "",
        "## Critical Context",
        "- [Any data, examples, or references needed to continue]",
        "- [Or \"(none)\" if not applicable]",
        "",
        detail.as_str(),
        "",
        "Do not restate memory: leave out every `[memory:...]` line and every fact from the person's saved memory. The assistant is told the current memory separately.",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    if let Some(custom) = custom_instructions.filter(|c| !c.is_empty()) {
        lines.push(String::new());
        lines.push(format!("Additional focus: {custom}"));
    }
    lines.join("\n")
}

/// `CachedPrefixSummaryRequest`.
pub struct CachedPrefixSummaryRequest<'a> {
    /// The recorded request this summary continues.
    pub prefix: &'a SideCallPrefix,
    /// The model (the prefix's).
    pub model: &'a Model,
    /// The files the summarized messages touched, listed after the summary as Pi lists them.
    pub file_ops: &'a FileOps,
    /// `reserveTokens`.
    pub reserve_tokens: f64,
    /// Cancellation.
    pub signal: &'a CancelSignal,
    /// `customInstructions`.
    pub custom_instructions: Option<&'a str>,
    /// The kept tail was cut down, so the summary must cover the latest messages too.
    pub tail_shortened: bool,
    /// The facts the chat may be told now; any approved fact sends the isolated request instead.
    pub approved_memory_facts: Option<&'a MemoryFactsHook>,
    /// The instruction's timestamp (`Date.now()`).
    pub now: f64,
    /// The transport the continuation goes through (with the summary's accounting).
    pub runtime: &'a dyn SummaryRuntimePort,
}

/// `CachedPrefixSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedPrefixSummary {
    /// The summary with Pi's file lists appended.
    pub summary: String,
    /// The summary request's usage.
    pub usage: Option<Usage>,
    /// `readFiles`.
    pub read_files: Vec<String>,
    /// `modifiedFiles`.
    pub modified_files: Vec<String>,
}

/// `CompactionAbortedError`: the signal aborted while the continuation ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedSummaryAborted;

/// `summaryOnCachedPrefix(request)`: one summary request sent as the prefix's continuation, at
/// "short" retention. `Ok(None)`, so the caller sends Pi's isolated and scrubbed request
/// instead, when the prefix states a memory fact or the chat may be told one (a paraphrase could
/// not be filtered out of the reply), when the approved facts cannot be read, and when it would
/// not fit, fails, is cut off or calls a tool. `Err` when `signal` aborts.
pub async fn summary_on_cached_prefix(
    request: CachedPrefixSummaryRequest<'_>,
) -> Result<Option<CachedPrefixSummary>, CachedSummaryAborted> {
    let CachedPrefixSummaryRequest { prefix, model, signal, .. } = request;
    if !memory_fact_lines_in(&prefix.messages).is_empty() {
        return Ok(None);
    }
    if let Some(approved) = request.approved_memory_facts {
        match approved().await {
            Ok(lines) if lines.is_empty() => {}
            _ => return Ok(None),
        }
    }
    let max_tokens = (0.8 * request.reserve_tokens).floor().min(model.max_tokens);
    let instruction = UserMessage {
        content: MessageContent::Blocks(vec![Content::Text(aiden_pi_ai::TextContent {
            text: cached_prefix_summary_instruction(request.custom_instructions, request.tail_shortened),
            text_signature: None,
        })]),
        timestamp: request.now,
    };
    let input_tokens =
        calculate_context_tokens(&prefix.response.usage) + estimate_tokens(&AgentMessage::User(instruction.clone()));
    if max_tokens <= 0.0 || input_tokens + max_tokens > model.context_window {
        return Ok(None);
    }
    // The summary is never continued, so it writes the short cache even when the parent paid
    // for a longer one.
    let continuation = side_call_continuation(
        prefix,
        &[Message::User(instruction)],
        &SideCallContinuationOptions { max_tokens: Some(max_tokens), ..SideCallContinuationOptions::default() },
    );
    let reply = match request
        .runtime
        .complete_continuation(ContinuationRequest {
            model: model.clone(),
            messages: continuation.messages,
            options: continuation.options,
            signal: signal.clone(),
        })
        .await
    {
        Ok(reply) => reply,
        Err(_) if signal.is_cancelled() => return Err(CachedSummaryAborted),
        Err(_) => return Ok(None),
    };
    if signal.is_cancelled() {
        return Err(CachedSummaryAborted);
    }
    if reply.stop_reason != StopReason::Stop {
        return Ok(None);
    }
    let summary = reply
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned();
    if summary.is_empty() {
        return Ok(None);
    }
    let (read_files, modified_files) = compute_file_lists(request.file_ops);
    let files = format_file_operations(&read_files, &modified_files);
    Ok(Some(CachedPrefixSummary { summary: summary + &files, usage: Some(reply.usage), read_files, modified_files }))
}
