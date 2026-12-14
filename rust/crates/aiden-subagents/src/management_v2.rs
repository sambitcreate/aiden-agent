//! Subagent v2 management request parser (1:1 port of `main/services/subagents/management-v2.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::authority_v2::SUBAGENT_AUTHORITY_VERSION;
use crate::safe_text::{is_safe_subagent_identifier, normalize_subagent_model_text};

pub const MAX_SUBAGENT_MANAGEMENT_WAIT_MS: u64 = 30_000;
pub const MAX_SUBAGENT_STEERING_CHARS: usize = 8_000;

/// Validated v2 subagent management request (`SubagentManagementRequestV2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SubagentManagementRequestV2 {
    Status {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
    },
    Stop {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
    },
    Retry {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
    },
    Detach {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
    },
    Wait {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        #[serde(rename = "timeoutMs")]
        timeout_ms: u64,
    },
    Steer {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        instruction: String,
    },
    Resume {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        instruction: String,
    },
    DiscardWorktree {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        confirmed: bool,
    },
    ResumeWorkflow {
        version: u8,
        #[serde(rename = "workflowId")]
        workflow_id: String,
    },
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

fn parse_management_instruction(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?;
    if raw.trim().is_empty() || raw.chars().count() > MAX_SUBAGENT_STEERING_CHARS || raw.contains('\0') {
        return None;
    }
    let normalized = normalize_subagent_model_text(raw);
    if normalized.trim().is_empty() || normalized.chars().count() > MAX_SUBAGENT_STEERING_CHARS {
        return None;
    }
    Some(normalized)
}

/// Strictly validates an untrusted JSON management request (`parseSubagentManagementRequestV2`).
pub fn parse_subagent_management_request_v2(value: &Value) -> Result<SubagentManagementRequestV2, String> {
    let obj = value.as_object().ok_or_else(|| "Invalid subagent management request.".to_owned())?;
    let version = obj.get("version").and_then(Value::as_u64);
    if version != Some(u64::from(SUBAGENT_AUTHORITY_VERSION)) {
        return Err("Invalid subagent management request.".to_owned());
    }
    let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
    if action == "resume_workflow"
        && has_exact_keys(obj, &["version", "action", "workflowId"])
        && let Some(wf) = obj.get("workflowId").and_then(Value::as_str)
        && is_safe_subagent_identifier(wf)
    {
        return Ok(SubagentManagementRequestV2::ResumeWorkflow {
            version: SUBAGENT_AUTHORITY_VERSION,
            workflow_id: wf.to_owned(),
        });
    }
    let run_id = obj
        .get("runId")
        .and_then(Value::as_str)
        .filter(|id| is_safe_subagent_identifier(id))
        .ok_or_else(|| "Invalid subagent management request.".to_owned())?
        .to_owned();

    if matches!(action, "status" | "stop" | "retry" | "detach") && has_exact_keys(obj, &["version", "action", "runId"])
    {
        return Ok(match action {
            "status" => SubagentManagementRequestV2::Status { version: SUBAGENT_AUTHORITY_VERSION, run_id },
            "stop" => SubagentManagementRequestV2::Stop { version: SUBAGENT_AUTHORITY_VERSION, run_id },
            "retry" => SubagentManagementRequestV2::Retry { version: SUBAGENT_AUTHORITY_VERSION, run_id },
            _ => SubagentManagementRequestV2::Detach { version: SUBAGENT_AUTHORITY_VERSION, run_id },
        });
    }

    if action == "wait"
        && has_exact_keys(obj, &["version", "action", "runId", "timeoutMs"])
        && let Some(ms) = obj.get("timeoutMs").and_then(Value::as_u64)
        && ms <= MAX_SUBAGENT_MANAGEMENT_WAIT_MS
    {
        return Ok(SubagentManagementRequestV2::Wait { version: SUBAGENT_AUTHORITY_VERSION, run_id, timeout_ms: ms });
    }

    if matches!(action, "steer" | "resume") && has_exact_keys(obj, &["version", "action", "runId", "instruction"]) {
        let instruction = parse_management_instruction(obj.get("instruction"))
            .ok_or_else(|| "Invalid subagent management instruction.".to_owned())?;
        return Ok(if action == "steer" {
            SubagentManagementRequestV2::Steer { version: SUBAGENT_AUTHORITY_VERSION, run_id, instruction }
        } else {
            SubagentManagementRequestV2::Resume { version: SUBAGENT_AUTHORITY_VERSION, run_id, instruction }
        });
    }

    if action == "discard_worktree"
        && has_exact_keys(obj, &["version", "action", "runId", "confirmed"])
        && obj.get("confirmed").and_then(Value::as_bool) == Some(true)
    {
        return Ok(SubagentManagementRequestV2::DiscardWorktree {
            version: SUBAGENT_AUTHORITY_VERSION,
            run_id,
            confirmed: true,
        });
    }

    Err("Invalid subagent management request fields.".to_owned())
}

// ---------------------------------------------------------------------------------------------
// `parseSubagentManagementResultV2` (`renderer/shared/subagent-management-v2.ts`): every main
// response is parsed again before it enters renderer state.
// ---------------------------------------------------------------------------------------------

fn has_exact_keys_opt(obj: &serde_json::Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|k| obj.contains_key(*k))
        && obj.keys().all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

/// `parseSubagentWorktreeSummary`: exact, bounded, safe worktree summary.
pub fn parse_subagent_worktree_summary(value: &Value) -> Option<crate::wire::SubagentWorktreeSummary> {
    let obj = value.as_object()?;
    if !has_exact_keys_opt(
        obj,
        &["branch", "disposition", "changedFileCount", "aheadCommitCount", "changedFiles"],
        &["truncated", "statLine"],
    ) {
        return None;
    }
    let summary: crate::wire::SubagentWorktreeSummary = serde_json::from_value(value.clone()).ok()?;
    let safe = |text: &str, max: usize| {
        !text.trim().is_empty()
            && text.encode_utf16().count() <= max
            && !text
                .chars()
                .any(|c| (c as u32) <= 31 || (127..=159).contains(&(c as u32)) || c == '\u{2028}' || c == '\u{2029}')
            && crate::safe_text::sanitize_subagent_snapshot_text(text) == text
    };
    let files = &summary.changed_files;
    let unique: std::collections::HashSet<&String> = files.iter().collect();
    let path_ok = |p: &String| {
        !p.is_empty()
            && p.encode_utf16().count() <= 240
            && !p.starts_with('/')
            && !p.contains('\\')
            && !p.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
            && safe(p, 240)
    };
    let ok = safe(&summary.branch, 120)
        && !summary.branch.starts_with('-')
        && !summary.branch.contains("..")
        && !summary.branch.contains("@{")
        && !summary.branch.chars().any(char::is_whitespace)
        && files.len() <= 50
        && files.len() <= summary.changed_file_count as usize
        && files.iter().all(path_ok)
        && unique.len() == files.len()
        && summary.truncated != Some(false)
        && !(summary.changed_file_count as usize > files.len() && summary.truncated != Some(true))
        && summary.stat_line.as_deref().is_none_or(|s| safe(s, 160));
    ok.then_some(summary)
}

/// `parseSubagentManagementResultV2`. Returns the normalized result envelope, or `None` when the
/// response is not an exact, renderer-safe management result.
pub fn parse_subagent_management_result_v2(value: &Value) -> Option<Value> {
    use crate::wire::{SubagentExecutionModeV2, SubagentWorktreeDisposition, parse_subagent_run_snapshot_v2};
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(2) || obj.get("version").and_then(Value::as_f64) != Some(2.0)
    {
        return None;
    }
    let action = obj.get("action")?.as_str()?;
    if action == "resume_workflow"
        && has_exact_keys_opt(
            obj,
            &["version", "action", "workflowId", "status", "reusedStepsCount", "nextResumeChainDepth"],
            &["pendingApprovalReason"],
        )
    {
        let workflow_id = obj.get("workflowId")?.as_str().filter(|id| is_safe_subagent_identifier(id))?;
        let status = obj.get("status")?.as_str().filter(|s| *s == "resumed" || *s == "needs_attention")?;
        let reused = obj.get("reusedStepsCount")?.as_u64().filter(|n| *n <= 64)?;
        let depth = obj.get("nextResumeChainDepth")?.as_u64().filter(|n| (1..=16).contains(n))?;
        let mut out = serde_json::json!({
            "version": 2,
            "action": "resume_workflow",
            "workflowId": workflow_id,
            "status": status,
            "reusedStepsCount": reused,
            "nextResumeChainDepth": depth,
        });
        if let Some(reason) = obj.get("pendingApprovalReason") {
            let reason = reason.as_str()?;
            if reason.is_empty()
                || reason.encode_utf16().count() > 240
                || crate::safe_text::sanitize_subagent_snapshot_text(reason) != reason
            {
                return None;
            }
            out["pendingApprovalReason"] = Value::from(reason);
        }
        return Some(out);
    }
    let snapshot = parse_subagent_run_snapshot_v2(obj.get("snapshot")?)?;
    let snapshot_value = serde_json::to_value(&snapshot).ok()?;
    let with = |extra: &[(&str, Value)]| {
        let mut out = serde_json::json!({ "version": 2, "action": action });
        for (k, v) in extra {
            out[*k] = v.clone();
        }
        out["snapshot"] = snapshot_value.clone();
        Some(out)
    };
    match action {
        "status" | "steer" if has_exact_keys_opt(obj, &["version", "action", "snapshot"], &[]) => with(&[]),
        "wait" if has_exact_keys_opt(obj, &["version", "action", "snapshot", "timedOut"], &[]) => {
            let timed_out = obj.get("timedOut")?.as_bool()?;
            with(&[("timedOut", Value::from(timed_out))])
        }
        "stop" if has_exact_keys_opt(obj, &["version", "action", "snapshot", "changed"], &[]) => {
            let changed = obj.get("changed")?.as_bool()?;
            with(&[("changed", Value::from(changed))])
        }
        "retry" | "resume" | "detach"
            if has_exact_keys_opt(obj, &["version", "action", "sourceSnapshot", "snapshot"], &[]) =>
        {
            let source = parse_subagent_run_snapshot_v2(obj.get("sourceSnapshot")?)?;
            let same_owner = snapshot.chat_id == source.chat_id && snapshot.workspace_id == source.workspace_id;
            let ok = snapshot.run_id != source.run_id
                && same_owner
                && match action {
                    "retry" => snapshot.retry_of_run_id.as_deref() == Some(source.run_id.as_str()),
                    "resume" => snapshot.execution == SubagentExecutionModeV2::Background,
                    _ => {
                        source.execution == SubagentExecutionModeV2::Foreground
                            && snapshot.execution == SubagentExecutionModeV2::Background
                    }
                };
            if !ok {
                return None;
            }
            with(&[("sourceSnapshot", serde_json::to_value(&source).ok()?)])
        }
        "discard_worktree" if has_exact_keys_opt(obj, &["version", "action", "snapshot", "worktreeSummary"], &[]) => {
            let summary = parse_subagent_worktree_summary(obj.get("worktreeSummary")?)?;
            if summary.disposition != SubagentWorktreeDisposition::Discarded {
                return None;
            }
            with(&[("worktreeSummary", serde_json::to_value(&summary).ok()?)])
        }
        _ => None,
    }
}
