//! `boundPreparationRetainedTail` (`main/services/pi-compaction-core.ts`): Pi's cut keeps the
//! message that crosses `keepRecentTokens` whole, so one oversized step (long reasoning, a large
//! file write) can fill most of the window with the kept tail. The bound moves more of the tail
//! into the summary, but never input the model has not answered yet.

use std::collections::HashSet;

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_json::Value;
use aiden_pi_ai::{Content, Model, StopReason};

use crate::engine::{CompactionSettings, FileOps, Preparation, estimate_tokens, retained_tail_system_tokens};

/// A summary request quotes at most this much of each tool result.
const SUMMARY_TOOL_RESULT_MAX_CHARS: usize = 2_000;

/// `isRetainedTailTurnStart`.
pub(crate) fn is_turn_start(message: &AgentMessage) -> bool {
    matches!(message, AgentMessage::User(_) | AgentMessage::BranchSummary(_))
}

fn call_ids(message: &AgentMessage) -> impl Iterator<Item = &str> {
    let content = match message {
        AgentMessage::Assistant(assistant) => assistant.content.as_slice(),
        _ => &[],
    };
    content.iter().filter_map(|part| match part {
        Content::ToolCall(call) if !call.id.is_empty() => Some(call.id.as_str()),
        _ => None,
    })
}

/// `orphansToolResultAt`: a cut here would keep a tool result whose call it drops.
fn orphans_tool_result(tail: &[AgentMessage], cut: usize) -> bool {
    let (dropped, kept) = tail.split_at(cut);
    let calls: HashSet<&str> = dropped.iter().flat_map(call_ids).collect();
    kept.iter().any(
        |message| matches!(message, AgentMessage::ToolResult(result) if calls.contains(result.tool_call_id.as_str())),
    )
}

/// `summaryQuotesToolResultInFull`.
fn summary_quotes_in_full(result: &AgentToolResultMessage) -> bool {
    let mut chars = 0;
    for part in &result.content {
        let Content::Text(text) = part else { return false };
        chars += text.text.encode_utf16().count();
    }
    chars <= SUMMARY_TOOL_RESULT_MAX_CHARS
}

/// `unansweredInputStart`: the first message the bound must keep because the model has not
/// answered it. That is input after its last completed reply, or that reply itself when its tool
/// calls are still open or an unread result is too large for a summary to quote. A failed,
/// cut-off or stopped reply answers nothing: an overflow retry resends the prompt before it.
fn unanswered_input_start(tail: &[AgentMessage]) -> usize {
    let answered = tail.iter().rposition(|message| {
        matches!(message, AgentMessage::Assistant(reply)
            if matches!(reply.stop_reason, StopReason::Stop | StopReason::ToolUse))
    });
    let after = answered.map_or(0, |index| index + 1);
    let start = tail[after..]
        .iter()
        .position(|message| is_turn_start(message) || matches!(message, AgentMessage::Custom(_)))
        .map_or(tail.len(), |index| after + index);
    let Some(answered) = answered else { return start };
    let mut open: HashSet<&str> = call_ids(&tail[answered]).collect();
    for message in &tail[after..] {
        let AgentMessage::ToolResult(result) = message else { continue };
        open.remove(result.tool_call_id.as_str());
        if !summary_quotes_in_full(result) {
            return answered;
        }
    }
    if !open.is_empty() || orphans_tool_result(tail, start) { answered } else { start }
}

/// `extractAidenFileOpsFromMessage`: Pi's file tools and Aiden's own names for them.
fn extract_aiden_file_ops(message: &AgentMessage, ops: &mut FileOps) {
    let AgentMessage::Assistant(assistant) = message else { return };
    for part in &assistant.content {
        let Content::ToolCall(call) = part else { continue };
        let Some(path) = call.arguments.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) else { continue };
        let files = match call.name.as_str() {
            "read" | "read_file" => &mut ops.read,
            "write" | "write_file" => &mut ops.written,
            "edit" | "edit_file" => &mut ops.edited,
            _ => continue,
        };
        files.insert(path.to_owned());
    }
}

/// `maxRetainedTailTokensForModel`. A small model's `keepRecentTokens` is half its usable window,
/// so an ordinary cut can land slightly above that; 65% catches only tails that are truly too big.
fn max_tail_tokens(context_window: f64, settings: &CompactionSettings) -> f64 {
    let usable = (context_window - settings.reserve_tokens).max(0.0);
    (usable * 0.65).floor().min((settings.keep_recent_tokens * 2.0).max((usable * 0.4).floor().min(2_000.0)))
}

/// Where to cut an oversized tail: the earliest turn start whose suffix fits, then the earliest
/// valid step inside a turn, then everything the model already answered.
fn choose_cut(preparation: &Preparation, fits: impl Fn(usize) -> Option<f64>) -> usize {
    let tail = &preparation.retained_tail;
    let latest = unanswered_input_start(tail);
    let last = latest.min(tail.len() - 1);
    let clean = (1..=last)
        .find(|&index| is_turn_start(&tail[index]) && !orphans_tool_result(tail, index) && fits(index).is_some());
    if let Some(cut) = clean {
        return cut;
    }
    // A cut inside a turn needs its own summary of the turn's earlier part. A turn that is not
    // split yet is only worth one when a fair share of recent work survives.
    (1..=last)
        .filter(|&index| !matches!(tail[index], AgentMessage::ToolResult(_)) && !orphans_tool_result(tail, index))
        .find_map(|index| fits(index).map(|kept| (index, kept)))
        .filter(|(_, kept)| preparation.is_split_turn || *kept >= preparation.settings.keep_recent_tokens / 4.0)
        .map_or(latest, |(index, _)| index)
}

/// `boundPreparationRetainedTail`: the preparation with an oversized tail moved into the summary,
/// or `None` when the tail fits as it is.
pub fn bound_preparation_retained_tail(preparation: &Preparation, model: &Model) -> Option<Preparation> {
    let tail = &preparation.retained_tail;
    let measure = |messages: &[AgentMessage]| {
        messages.iter().map(estimate_tokens).sum::<f64>() + retained_tail_system_tokens(model, messages)
    };
    let max_tokens = max_tail_tokens(model.context_window, &preparation.settings);
    if tail.is_empty() || measure(tail) <= max_tokens {
        return None;
    }
    let cut = choose_cut(preparation, |index| Some(measure(&tail[index..])).filter(|kept| *kept <= max_tokens));
    let (moved, kept) = tail.split_at(cut);
    // System messages alone add nothing to a summary.
    if moved.iter().all(|message| matches!(message, AgentMessage::System(_))) {
        return None;
    }
    let mut next = Preparation { retained_tail: kept.to_vec(), ..preparation.clone() };
    for message in moved {
        extract_aiden_file_ops(message, &mut next.file_ops);
    }
    if kept.first().is_none_or(is_turn_start) {
        next.messages_to_summarize.append(&mut next.turn_prefix_messages);
        next.messages_to_summarize.extend_from_slice(moved);
        next.is_split_turn = false;
    } else if let Some(turn_start) = moved.iter().rposition(is_turn_start) {
        next.messages_to_summarize.append(&mut next.turn_prefix_messages);
        next.messages_to_summarize.extend_from_slice(&moved[..turn_start]);
        next.turn_prefix_messages = moved[turn_start..].to_vec();
        next.is_split_turn = true;
    } else if preparation.is_split_turn {
        next.turn_prefix_messages.extend_from_slice(moved);
    } else {
        next.messages_to_summarize.extend_from_slice(moved);
        next.turn_prefix_messages = Vec::new();
    }
    Some(next)
}
