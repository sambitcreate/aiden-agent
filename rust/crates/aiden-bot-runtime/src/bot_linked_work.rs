//! Inspection, per-input Stop, and evidence for one accepted input of a real durable session
//! (`main/services/bot-open-work/stop.ts`).
//!
//! A conversation-wide abort withdraws unrelated queued inputs, so a Stop that belongs to one piece
//! of linked work goes through here instead.

use std::time::Duration;

use aiden_bots::open_work::stop::{BotLinkedWorkEvidence, BotLinkedWorkInspection, BotLinkedWorkStopOutcome};
use serde_json::Value;

use crate::durable_harness::{DurableConversation, DurableError, SubmissionRecord, WithdrawOutcome};

/// How long a Stop waits for the running turn to acknowledge it.
pub const LINKED_STOP_DEADLINE: Duration = Duration::from_secs(5);

const EVIDENCE_MAX_BYTES: usize = 32 * 1024;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A submission id exactly as the app writes it: no sign, no leading zero, no rounding.
pub fn parse_submission_id(value: &str) -> Option<u64> {
    if value.starts_with('0') || value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|id| *id <= MAX_SAFE_INTEGER)
}

fn owned_input(conversation: &DurableConversation, source: &str) -> Result<Option<SubmissionRecord>, DurableError> {
    let Some(id) = parse_submission_id(source) else { return Ok(None) };
    let record = conversation.submission_by_id(id)?;
    Ok(record.filter(|row| row.sub_type == "input" && row.conversation_id == conversation.id()))
}

/// Read where an accepted input stands. Never resumes or starts anything.
pub fn inspect_linked_bot_work(
    conversation: &DurableConversation,
    source: &str,
) -> Result<BotLinkedWorkInspection, DurableError> {
    // Read before the record: a turn that ends in between reads as finished, not as missing.
    let running = conversation.running_inputs();
    let Some(record) = owned_input(conversation, source)? else { return Ok(BotLinkedWorkInspection::Missing) };
    match record.status.as_str() {
        "queued" => return Ok(BotLinkedWorkInspection::Queued),
        "done" => {
            return Ok(BotLinkedWorkInspection::Terminal {
                result_entry_id: record.answer.map(|id| id.to_string()),
                stopped: false,
            });
        }
        "unanswered" => {
            return Ok(BotLinkedWorkInspection::Terminal {
                result_entry_id: None,
                stopped: record.reason.as_deref() == Some("aborted"),
            });
        }
        _ => {}
    }
    let names = |ids: &[u64]| ids.iter().map(u64::to_string).collect::<Vec<_>>();
    if running.contains(&record.id) {
        return Ok(BotLinkedWorkInspection::Running {
            task_id: running[0].to_string(),
            input_submission_ids: names(&running),
        });
    }
    if !conversation.running_inputs().is_empty() {
        // Placed, and the turn changed under this read.
        return Ok(BotLinkedWorkInspection::Missing);
    }
    let placed = conversation.placed_inputs()?;
    Ok(match placed.first() {
        Some(first) if placed.contains(&record.id) => {
            BotLinkedWorkInspection::Interrupted { task_id: first.to_string(), input_submission_ids: names(&placed) }
        }
        _ => BotLinkedWorkInspection::Missing,
    })
}

/// Stop only this input. Inputs waiting behind it keep their place, and a turn it shares with another
/// input is left alone. On a paused session the Stop is saved but reported `uncertain`: only a Resume
/// can finish it.
pub async fn stop_linked_bot_work(
    conversation: &DurableConversation,
    source: &str,
    deadline: Duration,
) -> BotLinkedWorkStopOutcome {
    let Some(id) = parse_submission_id(source) else { return BotLinkedWorkStopOutcome::NotRunning };
    let stopping = async {
        for _ in 0..8 {
            match inspect_linked_bot_work(conversation, source)? {
                BotLinkedWorkInspection::Terminal { stopped: true, .. } => {
                    return Ok(BotLinkedWorkStopOutcome::Stopped);
                }
                BotLinkedWorkInspection::Terminal { .. } => return Ok(BotLinkedWorkStopOutcome::AlreadyFinished),
                BotLinkedWorkInspection::Missing => return Ok(BotLinkedWorkStopOutcome::NotRunning),
                BotLinkedWorkInspection::Queued => match conversation.withdraw_submission(id)? {
                    WithdrawOutcome::Withdrawn => return Ok(BotLinkedWorkStopOutcome::Stopped),
                    WithdrawOutcome::NotFound => return Ok(BotLinkedWorkStopOutcome::NotRunning),
                    WithdrawOutcome::Settled => return Ok(BotLinkedWorkStopOutcome::AlreadyFinished),
                    WithdrawOutcome::AlreadyPlaced => {}
                },
                BotLinkedWorkInspection::Running { input_submission_ids, .. } => {
                    if input_submission_ids != [source] {
                        return Ok(BotLinkedWorkStopOutcome::MixedInputs);
                    }
                    if !conversation.abort_sole_input(id).await {
                        // Another input joined, or the turn ended, since the inspection.
                        continue;
                    }
                }
                BotLinkedWorkInspection::Interrupted { input_submission_ids, .. } => {
                    if input_submission_ids != [source] {
                        return Ok(BotLinkedWorkStopOutcome::MixedInputs);
                    }
                    conversation.request_abort(id)?;
                    return Ok(BotLinkedWorkStopOutcome::Uncertain);
                }
            }
        }
        Ok::<_, DurableError>(BotLinkedWorkStopOutcome::Uncertain)
    };
    match tokio::time::timeout(deadline, stopping).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) | Err(_) => BotLinkedWorkStopOutcome::Uncertain,
    }
}

/// Which side of an exchange [`read_linked_bot_work_evidence`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedWorkEvidenceKind {
    /// The input as it was placed.
    Source,
    /// The answer that settled it.
    Result,
}

/// The original input or final answer of one owned submission, including compacted history.
pub fn read_linked_bot_work_evidence(
    conversation: &DurableConversation,
    source: &str,
    kind: LinkedWorkEvidenceKind,
) -> Result<Option<BotLinkedWorkEvidence>, DurableError> {
    let Some(record) = owned_input(conversation, source)? else { return Ok(None) };
    let (entry_id, role) = match kind {
        LinkedWorkEvidenceKind::Source => (record.entry, "user"),
        LinkedWorkEvidenceKind::Result if record.status == "done" => (record.answer, "assistant"),
        LinkedWorkEvidenceKind::Result => return Ok(None),
    };
    let Some(entry) = entry_id.map(|id| conversation.entry_by_id(id)).transpose()?.flatten() else { return Ok(None) };
    let Some(message) = entry.model.first().filter(|message| message.get("role").and_then(Value::as_str) == Some(role))
    else {
        return Ok(None);
    };
    let text = match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let mut end = text.len().min(EVIDENCE_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(Some(BotLinkedWorkEvidence {
        submission_id: source.to_owned(),
        entry_id: entry.id.to_string(),
        text: text[..end].to_owned(),
        truncated: end < text.len(),
        created_at: message.get("timestamp").and_then(Value::as_i64).filter(|at| *at >= 0),
    }))
}
