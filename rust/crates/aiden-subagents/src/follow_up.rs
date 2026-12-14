//! Resuming linked helper conversations across rounds
//! (1:1 port of `main/services/subagents/subagent-follow-up.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::forked_context::{SubagentContextCapture, capture_persisted_subagent_context};
use crate::wire::{
    SubagentRole, SubagentRunSnapshot, SubagentRunState, SubagentTranscriptEntry, SubagentTranscriptV1,
    project_subagent_run_snapshot_to_v1,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const MAX_FOLLOW_UP_HISTORY_CHARS: usize = 48_000;
const MAX_FOLLOW_UP_ROUNDS: usize = 32;

#[derive(Debug, Clone)]
pub struct LoadedHelperConversation {
    pub capture: SubagentContextCapture,
    pub run_id: String,
    pub label: String,
    pub role: SubagentRole,
}

fn state_str(state: SubagentRunState) -> &'static str {
    match state {
        SubagentRunState::Queued => "queued",
        SubagentRunState::Starting => "starting",
        SubagentRunState::Running => "running",
        SubagentRunState::Completed => "completed",
        SubagentRunState::Failed => "failed",
        SubagentRunState::TimedOut => "timed_out",
        SubagentRunState::Interrupted => "interrupted",
    }
}

fn take_tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars { s.to_owned() } else { s.chars().skip(count - max_chars).collect() }
}

fn take_head_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Loads a finished helper's linked rounds (advancing from an older round along recorded
/// `previous_run_id` links only; never matching by label alone and never reading foreign chats).
pub async fn load_helper_conversation<F>(
    chat_id: &str,
    run_id: &str,
    runs: &[SubagentRunSnapshot],
    mut read_transcript: F,
    signal: Option<&CancellationToken>,
) -> Result<LoadedHelperConversation, String>
where
    F: FnMut(String) -> BoxFuture<'static, Option<SubagentTranscriptV1>>,
{
    let projected: Vec<_> = runs
        .iter()
        .map(|s| match s {
            SubagentRunSnapshot::V1(v1) => (**v1).clone(),
            SubagentRunSnapshot::V2(v2) => project_subagent_run_snapshot_to_v1(v2),
        })
        .collect();
    let Some(source) = projected.iter().find(|r| r.run_id == run_id && r.chat_id == chat_id) else {
        return Err("That helper is unavailable or still running.".to_owned());
    };
    if source.finished_at.is_none() {
        return Err("That helper is unavailable or still running.".to_owned());
    }

    let check_abort = || -> Result<(), String> {
        if signal.is_some_and(CancellationToken::is_cancelled) { Err("Cancelled.".to_owned()) } else { Ok(()) }
    };

    // Advance along recorded `previous_run_id` links for the same chat + label.
    let mut candidates: Vec<_> = projected
        .iter()
        .filter(|r| {
            r.chat_id == chat_id
                && r.label == source.label
                && r.started_at > source.started_at
                && r.finished_at.is_some()
        })
        .collect();
    candidates.sort_by_key(|r| r.started_at);

    let mut latest = source;
    for candidate in candidates {
        check_abort()?;
        let transcript = read_transcript(candidate.run_id.clone()).await;
        check_abort()?;
        if let Some(SubagentTranscriptEntry::Task { previous_run_id: Some(prev), .. }) =
            transcript.as_ref().and_then(|t| t.entries.first())
            && prev == &latest.run_id
        {
            latest = candidate;
        }
    }

    let mut history: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut remaining: isize = MAX_FOLLOW_UP_HISTORY_CHARS as isize;
    let mut current_id: Option<String> = Some(latest.run_id.clone());

    while let Some(id) = current_id {
        if remaining <= 0 || seen.len() >= MAX_FOLLOW_UP_ROUNDS {
            break;
        }
        check_abort()?;
        let Some(run) = projected.iter().find(|r| r.run_id == id && r.chat_id == chat_id) else {
            return Err("That helper conversation is unavailable or still running.".to_owned());
        };
        if run.finished_at.is_none() || !seen.insert(id.clone()) {
            return Err("That helper conversation is unavailable or still running.".to_owned());
        }
        let transcript = read_transcript(id).await;
        check_abort()?;
        let task_entry = transcript.as_ref().and_then(|t| t.entries.first());
        let (task_text, previous) = match task_entry {
            Some(SubagentTranscriptEntry::Task { text, previous_run_id }) => {
                (Some(text.as_str()), previous_run_id.clone())
            }
            _ => (None, None),
        };
        let mut entry_lines: Vec<String> = Vec::new();
        if let Some(ref tr) = transcript {
            for entry in tr.entries.iter().skip(1) {
                if let SubagentTranscriptEntry::Message { text, steps, .. } = entry {
                    if !text.is_empty() {
                        entry_lines.push(text.clone());
                    }
                    for step in steps {
                        if step.get("kind").and_then(|v| v.as_str()) == Some("tool") {
                            let parts: Vec<&str> = ["status", "label", "target"]
                                .iter()
                                .filter_map(|k| step.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                                .collect();
                            if !parts.is_empty() {
                                entry_lines.push(parts.join(" "));
                            }
                        }
                    }
                }
            }
        }
        let prompt_src = task_text
            .filter(|s| !s.is_empty())
            .or_else(|| (!run.task_preview.is_empty()).then_some(run.task_preview.as_str()))
            .unwrap_or(run.label.as_str());
        let prompt = take_head_chars(prompt_src, 4_000);
        let report_src = run
            .terminal_markdown
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| run.latest_text.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("");
        let report = take_tail_chars(report_src, 8_000);
        let max_notes = (remaining as usize).clamp(1, 16_000);
        let notes = take_tail_chars(&entry_lines.join("\n"), max_notes);
        let mut parts: Vec<String> = vec![format!("Prior helper task: {prompt}")];
        if !notes.is_empty() {
            parts.push(notes);
        }
        parts.push(format!("Status: {}", state_str(run.state)));
        for w in &run.warnings {
            if !w.is_empty() {
                parts.push(w.clone());
            }
        }
        if !report.is_empty() {
            parts.push(format!("Result: {report}"));
        }
        let content = parts.join("\n");
        let clipped = take_tail_chars(&content, remaining.max(0) as usize);
        history.insert(0, json!({ "role": "assistant", "content": clipped, "createdAt": run.started_at }));
        remaining -= content.chars().count() as isize;
        current_id = previous;
    }

    let capture = capture_persisted_subagent_context(chat_id, latest.started_at, &history, None)?;
    Ok(LoadedHelperConversation {
        capture,
        run_id: latest.run_id.clone(),
        label: latest.label.clone(),
        role: latest.role,
    })
}
