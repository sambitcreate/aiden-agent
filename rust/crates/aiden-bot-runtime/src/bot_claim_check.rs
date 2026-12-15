//! False-success claim check for Bot turns (`main/services/bot-runtime/bot-claim-check.ts`).
//!
//! Builds a [`GenerationTimeline`] from a Bot turn's projected transcript entries and delegates to
//! `aiden_transcript_core::claim_check::detect_unverified_success_claim` so no detection patterns
//! are duplicated.

use std::collections::HashSet;

use aiden_protocol::{
    AgentStep, AgentStepStatus, AgentToolStep, Extra, GENERATION_TIMELINE_VERSION, GenerationClaimCheck,
    GenerationTimeline, GenerationTimelineStatus, JsString,
};
use aiden_transcript_core::claim_check::detect_unverified_success_claim;

use crate::live_projection::{BotToolResultStatus, BotTranscriptEntry};

/// Fixed line appended to a flagged routine result.
pub const BOT_ROUTINE_UNVERIFIED_LINE: &str = "One step didn't work: {step}. Check the chat.";

fn step_status(status: BotToolResultStatus, is_error: bool) -> AgentStepStatus {
    match status {
        BotToolResultStatus::Ok => {
            if is_error {
                AgentStepStatus::Failed
            } else {
                AgentStepStatus::Completed
            }
        }
        BotToolResultStatus::Failed => AgentStepStatus::Failed,
        BotToolResultStatus::Blocked => AgentStepStatus::Blocked,
        BotToolResultStatus::Stopped => AgentStepStatus::Cancelled,
    }
}

/// The newest turn: everything after the last person (`User`) or `Routine` input.
pub fn latest_bot_turn(entries: &[BotTranscriptEntry]) -> &[BotTranscriptEntry] {
    let mut start = 0;
    for (idx, entry) in entries.iter().enumerate().rev() {
        if matches!(entry, BotTranscriptEntry::User { .. } | BotTranscriptEntry::Routine { .. }) {
            start = idx + 1;
            break;
        }
    }
    &entries[start..]
}

/// Build a finished [`GenerationTimeline`] of the turn's tool steps (one per `ToolResult`).
pub fn bot_turn_timeline(turn: &[BotTranscriptEntry]) -> GenerationTimeline {
    let mut steps = Vec::new();
    for entry in turn {
        let BotTranscriptEntry::ToolResult { id, tool_call_id, tool_name, is_error, status, at, .. } = entry else {
            continue;
        };
        let ts = at.unwrap_or(0) as f64;
        steps.push(AgentStep::Tool(AgentToolStep {
            id: id.clone(),
            order: steps.len() as f64,
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            label: JsString::from(tool_name.clone()),
            status: step_status(*status, *is_error),
            started_at: ts,
            updated_at: ts,
            finished_at: Some(ts),
            content_offset: None,
            line_changes: None,
            target: None,
            detail: None,
            stopped_by_user: None,
            extra: Extra::default(),
        }));
    }
    GenerationTimeline {
        version: GENERATION_TIMELINE_VERSION,
        generation_id: "bot-turn".to_owned(),
        status: GenerationTimelineStatus::Completed,
        started_at: 0.0,
        finished_at: None,
        steps,
        claim_check: None,
        cancellation_origin: None,
        extra: Extra::default(),
    }
}

fn turn_text(turn: &[BotTranscriptEntry]) -> String {
    turn.iter()
        .filter_map(|e| match e {
            BotTranscriptEntry::Assistant { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Result of [`check_bot_turn_claims`].
#[derive(Debug, Clone, PartialEq)]
pub struct BotTurnClaimCheck {
    pub claim_check: GenerationClaimCheck,
    pub tool_names: Vec<String>,
}

/// Check the newest turn's reply against its own tool steps. Earlier turns are ignored.
pub fn check_bot_turn_claims(
    entries: &[BotTranscriptEntry],
    is_connector_tool: Option<&dyn Fn(&str) -> bool>,
) -> Option<BotTurnClaimCheck> {
    let turn = latest_bot_turn(entries);
    let timeline = bot_turn_timeline(turn);
    let text = turn_text(turn);
    let claim_check = detect_unverified_success_claim(&text, &timeline, is_connector_tool)?;
    let flagged: HashSet<&str> = claim_check.step_ids.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut tool_names = Vec::new();
    for step in &timeline.steps {
        if let AgentStep::Tool(t) = step
            && flagged.contains(t.id.as_str())
            && seen.insert(t.tool_name.clone())
        {
            tool_names.push(t.tool_name.clone());
        }
    }
    Some(BotTurnClaimCheck { claim_check, tool_names })
}

/// The fixed line a flagged routine result gets, naming the failed step.
pub fn unverified_routine_line(tool_names: &[&str]) -> String {
    let step = tool_names.first().copied().unwrap_or("a step");
    BOT_ROUTINE_UNVERIFIED_LINE.replace("{step}", step)
}
