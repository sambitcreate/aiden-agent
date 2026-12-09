//! Combine every matching hook's answer for one event (`main/services/hooks/hook-merge.ts`).

use crate::aliases::aiden_tool_input;
use crate::runner::HookHandlerResult;
use crate::types::{HookEvent, HookOutcome, HookPayload, HookPermissionDecision, HookRunResultKind, fence_as_data};

pub const MAX_HOOK_CONTEXT_CHARS: usize = 10_000;
pub const MAX_EVENT_CONTEXT_CHARS: usize = 20_000;
const MAX_REASON_CHARS: usize = 2_000;
const MAX_MESSAGE_CHARS: usize = 1_000;

const NO_UPDATED_INPUT_TOOLS: &[&str] =
    &["run_command", "background_job", "computer_shell", "codemode", "workspace_artifact"];

/// Whether a hook's `updatedInput` may replace this tool's input.
pub fn hook_may_rewrite_input(tool_name: &str) -> bool {
    !NO_UPDATED_INPUT_TOOLS.contains(&tool_name)
}

/// One hook's name + interpreted result for merging.
#[derive(Debug, Clone)]
pub struct HookMergeEntry {
    pub hook_id: String,
    pub hook_name: String,
    pub result: HookHandlerResult,
}

fn cap(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let prefix: String = text.chars().take(max).collect();
        format!("{prefix}…")
    } else {
        text.to_owned()
    }
}

const fn decision_rank(decision: HookPermissionDecision) -> u8 {
    match decision {
        HookPermissionDecision::Allow => 1,
        HookPermissionDecision::Ask => 2,
        HookPermissionDecision::Deny => 3,
    }
}

/// The stricter of two decisions (`deny > ask > allow`).
pub fn stricter_decision(
    a: Option<HookPermissionDecision>,
    b: Option<HookPermissionDecision>,
) -> Option<HookPermissionDecision> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => {
            if decision_rank(b) > decision_rank(a) {
                Some(b)
            } else {
                Some(a)
            }
        }
    }
}

fn context_blocks(entries: &[HookMergeEntry]) -> Option<String> {
    let mut blocks = Vec::new();
    let mut used = 0usize;
    for entry in entries {
        let Some(text) = entry.result.additional_context.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let label = format!("Context from hook \"{}\"", entry.hook_name);
        let overhead = fence_as_data(&label, "").chars().count() + 2;
        if used + overhead >= MAX_EVENT_CONTEXT_CHARS {
            break;
        }
        let room = MAX_HOOK_CONTEXT_CHARS.min(MAX_EVENT_CONTEXT_CHARS - used - overhead);
        if room == 0 {
            break;
        }
        let block = fence_as_data(&label, &cap(text, room));
        used += block.chars().count() + 2;
        blocks.push(block);
    }
    if blocks.is_empty() { None } else { Some(blocks.join("\n\n")) }
}

/// Merge per-hook results (in definition order) into one outcome for `event`.
pub fn merge_hook_results(event: HookEvent, entries: &[HookMergeEntry], payload: Option<&HookPayload>) -> HookOutcome {
    let mut outcome =
        HookOutcome { ran_hooks: entries.iter().map(|e| e.hook_name.clone()).collect(), ..HookOutcome::default() };

    if event == HookEvent::PreToolUse {
        let mut decision = None;
        for entry in entries {
            decision = stricter_decision(decision, entry.result.decision);
        }
        if let Some(decision) = decision {
            outcome.decision = Some(decision);
            let reasons: Vec<String> = entries
                .iter()
                .filter(|e| e.result.decision == Some(decision))
                .filter_map(|e| {
                    e.result
                        .reason
                        .as_deref()
                        .filter(|r| !r.is_empty())
                        .map(|r| format!("{}: {}", e.hook_name, cap(r, MAX_REASON_CHARS)))
                })
                .collect();
            if !reasons.is_empty() {
                outcome.reason = Some(reasons.join("\n"));
            }
            if decision == HookPermissionDecision::Allow {
                let tool_name = payload.and_then(|p| p.aiden_tool_name.as_deref().or(p.tool_name.as_deref()));
                let winner = entries.iter().find(|e| {
                    e.result.decision == Some(HookPermissionDecision::Allow) && e.result.updated_input.is_some()
                });
                if let (Some(winner), Some(tool_name)) = (winner, tool_name)
                    && let Some(updated) = winner.result.updated_input.as_ref()
                    && hook_may_rewrite_input(tool_name)
                {
                    outcome.updated_input =
                        Some(aiden_tool_input(tool_name, updated, payload.and_then(|p| p.tool_input.as_ref())));
                }
            }
        }
    } else {
        let blocking: Vec<&HookMergeEntry> = entries.iter().filter(|e| e.result.block).collect();
        if !blocking.is_empty() {
            outcome.reason = Some(
                blocking
                    .iter()
                    .map(|e| {
                        let r = e.result.reason.as_deref().unwrap_or("Blocked by hook.");
                        format!("{}: {}", e.hook_name, cap(r, MAX_REASON_CHARS))
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            match event {
                HookEvent::UserPromptSubmit => outcome.block_prompt = Some(true),
                HookEvent::Stop | HookEvent::SubagentStop => outcome.continue_turn = Some(true),
                HookEvent::PostToolUse => outcome.flagged_result = Some(true),
                _ => {}
            }
        }
    }

    if let Some(reason) = outcome.reason.as_deref() {
        outcome.reason_for_model = Some(fence_as_data("Hook result", reason));
    }
    outcome.additional_context = context_blocks(entries);

    let stopping: Vec<&HookMergeEntry> = entries.iter().filter(|e| e.result.stop_turn).collect();
    if !stopping.is_empty() {
        outcome.stop_turn = Some(true);
        let reasons: Vec<String> = stopping
            .iter()
            .filter_map(|e| {
                e.result
                    .stop_reason
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(|r| format!("{}: {}", e.hook_name, cap(r, MAX_REASON_CHARS)))
            })
            .collect();
        if !reasons.is_empty() {
            outcome.stop_reason = Some(reasons.join("\n"));
        }
    }

    let messages: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            e.result
                .system_message
                .as_deref()
                .filter(|m| !m.is_empty())
                .map(|m| format!("{}: {}", e.hook_name, cap(m, MAX_MESSAGE_CHARS)))
        })
        .collect();
    if !messages.is_empty() {
        outcome.system_messages = Some(messages);
    }

    let notices: Vec<String> = entries
        .iter()
        .filter(|e| e.result.result == HookRunResultKind::Error)
        .filter_map(|e| {
            let err = e.result.error.as_deref().filter(|s| !s.is_empty())?;
            if e.result.decision == Some(HookPermissionDecision::Deny) {
                Some(format!("Hook \"{}\" {err}; the tool was blocked.", e.hook_name))
            } else {
                Some(format!("Hook \"{}\" {err}; Aiden continued without it.", e.hook_name))
            }
        })
        .collect();
    if !notices.is_empty() {
        outcome.notices = Some(notices);
    }

    outcome
}
