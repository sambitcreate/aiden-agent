//! `projectApprovalDetails` (main/services/run-event-projection.ts), the single allowlist for
//! approval facts any run journal or Remote stream may keep.
//!
//! Only recognized detail kinds survive, and only their declared fields: internal state riding on
//! a recognized kind (a classifier's `state`, say) is dropped rather than copied. The subagent
//! kinds and the scheduled-task kinds are validated by the renderer guards they mirror
//! (`renderer/shared/assistant.ts`), so a malformed privileged claim never keeps an Allow action.

use std::collections::HashSet;

use aiden_json::{Object, Value};

/// `ASSISTANT_AUTOMATION_*_LIMIT` (UTF-16 units, matching JS `.length`).
mod limits {
    /// Name.
    pub const NAME: usize = 120;
    /// Instructions.
    pub const PROMPT: usize = 32 * 1024;
    /// Cron, or a trigger label.
    pub const CRON: usize = 256;
    /// Time zone.
    pub const TIMEZONE: usize = 128;
    /// Task id.
    pub const TASK_ID: usize = 160;
    /// Workspace id.
    pub const WORKSPACE_ID: usize = 160;
    /// Workspace name.
    pub const WORKSPACE_NAME: usize = 120;
    /// Connector count.
    pub const MCP_SERVERS: usize = 16;
    /// Connector id.
    pub const MCP_SERVER_ID: usize = 160;
    /// Connector display name.
    pub const MCP_SERVER_NAME: usize = 120;
    /// Provider id.
    pub const PROVIDER_ID: usize = 160;
    /// Provider name.
    pub const PROVIDER_NAME: usize = 120;
    /// Model id.
    pub const MODEL_ID: usize = 256;
    /// Model name.
    pub const MODEL_NAME: usize = 256;
    /// A subagent's label.
    pub const CHILD_LABEL: usize = 120;
    /// A workspace-relative path.
    pub const PATH: usize = 512;
    /// A workspace label.
    pub const WORKSPACE_LABEL: usize = 120;
    /// A managed worktree label.
    pub const WORKTREE_LABEL: usize = 160;
    /// A diff preview.
    pub const DIFF_PREVIEW: usize = 12 * 1024;
    /// The largest file a child may write.
    pub const MAX_BYTES: f64 = 10.0 * 1024.0 * 1024.0;
    /// A digest prefix's hex length.
    pub const DIGEST_PREFIX: usize = 12;
    /// A mutation's displayed argument bytes.
    pub const MUTATION_INPUT_BYTES: usize = 8 * 1024;
    /// A mutation's displayed escaped characters.
    pub const MUTATION_ESCAPED_CHARS: usize = 64 * 1024;
    /// A full-host command's displayed characters.
    pub const SHELL_COMMAND_CHARS: usize = 32 * 1024;
}

/// The declared fields of an Assistant automation approval (`pickDeclared` order).
const ASSISTANT_AUTOMATION_DETAIL_KEYS: [&str; 22] = [
    "kind",
    "action",
    "taskId",
    "enabled",
    "name",
    "prompt",
    "cron",
    "timezone",
    "nextRunAt",
    "notify",
    "mode",
    "permission",
    "workspaceId",
    "workspaceName",
    "mcpServerIds",
    "mcpServerNames",
    "providerId",
    "providerName",
    "model",
    "modelName",
    "schedulerEnabled",
    "whenLabel",
];

/// The declared fields of a scheduled-task approval (`pickDeclared` order).
const SCHEDULED_TASK_DETAIL_KEYS: [&str; 25] = [
    "kind",
    "action",
    "taskId",
    "expectedUpdatedAt",
    "enabled",
    "name",
    "prompt",
    "script",
    "cron",
    "timezone",
    "nextRunAt",
    "notify",
    "mode",
    "permission",
    "workspaceId",
    "workspaceName",
    "mcpServerIds",
    "mcpServerNames",
    "providerId",
    "providerName",
    "model",
    "modelName",
    "legacyGlobalMcp",
    "schedulerEnabled",
    "postsIn",
];

/// `SubagentShellApprovalDetails` exact keys.
const SUBAGENT_SHELL_KEYS: [&str; 20] = [
    "kind",
    "childLabel",
    "command",
    "initialCwd",
    "shell",
    "argumentDigestPrefix",
    "rootDigestPrefix",
    "effectDigestPrefix",
    "timeoutMs",
    "stdoutLimitBytes",
    "stderrLimitBytes",
    "workspaceLabel",
    "isManagedWorktree",
    "worktreeLabel",
    "environmentProfile",
    "osSandboxed",
    "rollbackAvailable",
    "outputSentToModel",
    "arbitraryNetworkAvailable",
    "detachedProcessesMaySurvive",
];

/// `SubagentRunGrantApprovalDetails` exact keys.
const SUBAGENT_RUN_GRANT_KEYS: [&str; 10] = [
    "kind",
    "lane",
    "runId",
    "childLabel",
    "workspaceLabel",
    "worktreeLabel",
    "isManagedWorktree",
    "workspaceRevisionPrefix",
    "fullHostAccess",
    "noRollback",
];

/// `SubagentWorkspaceWriteApprovalDetails` exact keys.
const SUBAGENT_WORKSPACE_WRITE_KEYS: [&str; 15] = [
    "kind",
    "operation",
    "childLabel",
    "path",
    "workspaceLabel",
    "worktreeLabel",
    "isManagedWorktree",
    "preDigestPrefix",
    "postDigestPrefix",
    "beforeBytes",
    "afterBytes",
    "diffPreview",
    "diffTruncated",
    "commandWillRun",
    "refuseIfChanged",
];

/// `SubagentMcpMutationApprovalDetails` exact keys.
const SUBAGENT_MCP_MUTATION_KEYS: [&str; 18] = [
    "kind",
    "childLabel",
    "serverId",
    "toolName",
    "connectionDigestPrefix",
    "schemaDigestPrefix",
    "profileDigestPrefix",
    "argumentDigestPrefix",
    "classification",
    "destructive",
    "idempotency",
    "openWorld",
    "taskSupport",
    "timeoutMs",
    "canonicalArguments",
    "priorUnknownEffect",
    "automaticRetry",
    "rollbackAvailable",
];

/// `projectApprovalDetails`: only recognized kinds and declared fields survive.
#[must_use]
pub fn project_approval_details(value: Option<&Value>) -> Option<Value> {
    let record = value?.as_object()?;
    let kind = record.get("kind")?.as_str()?;
    match kind {
        "assistant-automation" => {
            assistant_automation_details_valid(record).then(|| pick_declared(record, &ASSISTANT_AUTOMATION_DETAIL_KEYS))
        }
        "scheduled-task" => {
            scheduled_task_details_valid(record).then(|| pick_declared(record, &SCHEDULED_TASK_DETAIL_KEYS))
        }
        "subagent-workspace-write" if subagent_workspace_write_details_valid(record) => {
            Some(Value::Object(record.clone()))
        }
        "subagent-mcp-mutation" if subagent_mcp_mutation_details_valid(record) => Some(Value::Object(record.clone())),
        "subagent-shell" if subagent_shell_details_valid(record) => Some(Value::Object(record.clone())),
        "subagent-run-grant" if subagent_run_grant_details_valid(record) => Some(Value::Object(record.clone())),
        // The access card carries no facts beyond its kind.
        "computer-use-access" => Some(aiden_json::json!({ "kind": "computer-use-access" })),
        // `hook-proposal` is deliberately absent: it stays on the Mac that runs the chat.
        _ => None,
    }
}

fn pick_declared(record: &Object, keys: &[&str]) -> Value {
    let mut picked = Object::new();
    for key in keys {
        if let Some(value) = record.get(key) {
            picked.insert(*key, value.clone());
        }
    }
    Value::Object(picked)
}

fn has_exact_keys(record: &Object, keys: &[&str]) -> bool {
    record.len() == keys.len() && record.keys().all(|key| keys.contains(&key.as_str()))
}

fn is_null(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Null))
}

fn is_bool(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(_)))
}

/// `unsafeApprovalCodePoint`: control, bidi and line-separator code points.
fn unsafe_approval_code_point(code_point: u32, multiline: bool) -> bool {
    let allowed_whitespace = multiline && matches!(code_point, 0x09 | 0x0a | 0x0d);
    (!allowed_whitespace && code_point <= 0x1f)
        || (0x7f..=0x9f).contains(&code_point)
        || matches!(code_point, 0x061c | 0x200e | 0x200f | 0x2028 | 0x2029)
        || (0x202a..=0x202e).contains(&code_point)
        || (0x2066..=0x2069).contains(&code_point)
}

/// `safeApprovalText`: non-empty, trimmed, bounded text with no control or bidi characters.
fn safe_approval_text(value: Option<&Value>, limit: usize, multiline: bool) -> bool {
    let Some(text) = value.and_then(Value::as_str) else { return false };
    !text.is_empty()
        && text.encode_utf16().count() <= limit
        && text.trim() == text
        && !text.chars().any(|c| unsafe_approval_code_point(c as u32, multiline))
}

/// `safeApprovalPreview`: a bounded, non-blank preview that may span lines.
fn safe_approval_preview(value: Option<&Value>) -> bool {
    let Some(text) = value.and_then(Value::as_str) else { return false };
    !text.trim().is_empty()
        && text.encode_utf16().count() <= limits::DIFF_PREVIEW
        && !text.chars().any(|c| unsafe_approval_code_point(c as u32, true))
}

/// `safeWorkspaceRelativePath`: a normalized, relative path with real segments.
///
/// TS also refuses text `normalize("NFKC")` would change; this port has no Unicode normalizer,
/// so a canonically-equivalent path (fullwidth letters, say) is the one accepted shape TS refuses.
fn safe_workspace_relative_path(value: Option<&Value>) -> bool {
    if !safe_approval_text(value, limits::PATH, false) {
        return false;
    }
    let Some(path) = value.and_then(Value::as_str) else { return false };
    if path.starts_with('/') || path.starts_with('~') || path.contains('\\') {
        return false;
    }
    !path.is_empty() && path.split('/').all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// `safeShellCommand`: bounded, non-blank, no control or bidi characters.
fn safe_shell_command(value: Option<&Value>) -> bool {
    let Some(command) = value.and_then(Value::as_str) else { return false };
    !command.trim().is_empty()
        && command.chars().count() <= limits::SHELL_COMMAND_CHARS
        && !command.chars().any(|c| unsafe_approval_code_point(c as u32, false))
}

/// `safeMutationDigestPrefix`: exactly twelve lowercase hex characters.
fn safe_mutation_digest_prefix(value: Option<&Value>) -> bool {
    let Some(text) = value.and_then(Value::as_str) else { return false };
    text.len() == limits::DIGEST_PREFIX && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `safeDigestPrefix`: exactly twelve lowercase hex characters.
fn safe_digest_prefix(value: Option<&Value>) -> bool {
    safe_mutation_digest_prefix(value)
}

fn safe_byte_count(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| n.fract() == 0.0 && (0.0..=limits::MAX_BYTES).contains(&n))
}

fn safe_timeout(value: Option<&Value>, maximum: f64) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| n.fract() == 0.0 && n >= 1.0 && n <= maximum)
}

/// The managed-worktree pair both write kinds share.
fn worktree_valid(record: &Object) -> bool {
    match record.get("isManagedWorktree") {
        Some(Value::Bool(false)) => is_null(record.get("worktreeLabel")),
        Some(Value::Bool(true)) => safe_approval_text(record.get("worktreeLabel"), limits::WORKTREE_LABEL, false),
        _ => false,
    }
}

fn subagent_shell_details_valid(record: &Object) -> bool {
    if !has_exact_keys(record, &SUBAGENT_SHELL_KEYS) {
        return false;
    }
    record.get("kind").and_then(Value::as_str) == Some("subagent-shell")
        && safe_approval_text(record.get("childLabel"), limits::CHILD_LABEL, false)
        && safe_shell_command(record.get("command"))
        && safe_approval_text(record.get("initialCwd"), 1_024, false)
        && record.get("initialCwd").and_then(Value::as_str).is_some_and(|cwd| cwd.starts_with('/'))
        && matches!(record.get("shell").and_then(Value::as_str), Some("/bin/zsh -f -c" | "/bin/sh -c"))
        && safe_mutation_digest_prefix(record.get("argumentDigestPrefix"))
        && safe_mutation_digest_prefix(record.get("rootDigestPrefix"))
        && safe_mutation_digest_prefix(record.get("effectDigestPrefix"))
        && safe_timeout(record.get("timeoutMs"), 120_000.0)
        && record.get("stdoutLimitBytes").and_then(Value::as_f64) == Some(524_288.0)
        && record.get("stderrLimitBytes").and_then(Value::as_f64) == Some(524_288.0)
        && safe_approval_text(record.get("workspaceLabel"), limits::WORKSPACE_LABEL, false)
        && worktree_valid(record)
        && record.get("environmentProfile").and_then(Value::as_str) == Some("minimal-private-0700-v1")
        && record.get("osSandboxed") == Some(&Value::Bool(false))
        && record.get("rollbackAvailable") == Some(&Value::Bool(false))
        && record.get("outputSentToModel") == Some(&Value::Bool(true))
        && record.get("arbitraryNetworkAvailable") == Some(&Value::Bool(true))
        && record.get("detachedProcessesMaySurvive") == Some(&Value::Bool(true))
}

fn subagent_run_grant_details_valid(record: &Object) -> bool {
    if !has_exact_keys(record, &SUBAGENT_RUN_GRANT_KEYS) {
        return false;
    }
    let lane = record.get("lane").and_then(Value::as_str);
    let run_id_ok = record
        .get("runId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty() && id.len() <= 160 && is_run_id(id));
    record.get("kind").and_then(Value::as_str) == Some("subagent-run-grant")
        && matches!(lane, Some("write" | "shell"))
        && run_id_ok
        && safe_approval_text(record.get("childLabel"), limits::CHILD_LABEL, false)
        && safe_approval_text(record.get("workspaceLabel"), limits::WORKSPACE_LABEL, false)
        && worktree_valid(record)
        && safe_mutation_digest_prefix(record.get("workspaceRevisionPrefix"))
        && record.get("fullHostAccess") == Some(&Value::Bool(lane == Some("shell")))
        && record.get("noRollback") == Some(&Value::Bool(lane == Some("shell")))
}

/// `/^[A-Za-z0-9._:-]{1,160}$/`.
fn is_run_id(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn subagent_workspace_write_details_valid(record: &Object) -> bool {
    if !has_exact_keys(record, &SUBAGENT_WORKSPACE_WRITE_KEYS) {
        return false;
    }
    let operation = record.get("operation").and_then(Value::as_str);
    let operation_ok = matches!(operation, Some("create" | "replace" | "edit"));
    let preimage_ok = if operation == Some("create") {
        is_null(record.get("preDigestPrefix")) && record.get("beforeBytes").and_then(Value::as_f64) == Some(0.0)
    } else {
        safe_digest_prefix(record.get("preDigestPrefix"))
    };
    record.get("kind").and_then(Value::as_str) == Some("subagent-workspace-write")
        && operation_ok
        && safe_approval_text(record.get("childLabel"), limits::CHILD_LABEL, false)
        && safe_workspace_relative_path(record.get("path"))
        && safe_approval_text(record.get("workspaceLabel"), limits::WORKSPACE_LABEL, false)
        && worktree_valid(record)
        && preimage_ok
        && safe_digest_prefix(record.get("postDigestPrefix"))
        && safe_byte_count(record.get("beforeBytes"))
        && safe_byte_count(record.get("afterBytes"))
        && safe_approval_preview(record.get("diffPreview"))
        && is_bool(record.get("diffTruncated"))
        && record.get("commandWillRun") == Some(&Value::Bool(false))
        && record.get("refuseIfChanged") == Some(&Value::Bool(true))
}

fn subagent_mcp_mutation_details_valid(record: &Object) -> bool {
    if !has_exact_keys(record, &SUBAGENT_MCP_MUTATION_KEYS) {
        return false;
    }
    record.get("kind").and_then(Value::as_str) == Some("subagent-mcp-mutation")
        && safe_approval_text(record.get("childLabel"), limits::CHILD_LABEL, false)
        && safe_approval_text(record.get("serverId"), 128, false)
        && safe_approval_text(record.get("toolName"), 128, false)
        && safe_mutation_digest_prefix(record.get("connectionDigestPrefix"))
        && safe_mutation_digest_prefix(record.get("schemaDigestPrefix"))
        && safe_mutation_digest_prefix(record.get("profileDigestPrefix"))
        && safe_mutation_digest_prefix(record.get("argumentDigestPrefix"))
        && matches!(
            record.get("classification").and_then(Value::as_str),
            Some("declared_mutating" | "unproven_mutating")
        )
        && matches!(record.get("destructive").and_then(Value::as_str), Some("destructive" | "additive" | "unknown"))
        && matches!(record.get("idempotency").and_then(Value::as_str), Some("idempotent" | "not_declared"))
        && matches!(record.get("openWorld").and_then(Value::as_str), Some("open" | "closed" | "unknown"))
        && matches!(record.get("taskSupport").and_then(Value::as_str), Some("forbidden" | "optional"))
        && safe_timeout(record.get("timeoutMs"), 120_000.0)
        && safe_canonical_mutation_arguments(record.get("canonicalArguments"))
        && is_bool(record.get("priorUnknownEffect"))
        && record.get("automaticRetry") == Some(&Value::Bool(false))
        && record.get("rollbackAvailable") == Some(&Value::Bool(false))
}

/// `safeCanonicalMutationArguments`: the displayed arguments are exactly the canonical JSON, escaped.
fn safe_canonical_mutation_arguments(value: Option<&Value>) -> bool {
    let Some(text) = value.and_then(Value::as_str) else { return false };
    let units = text.encode_utf16().count();
    if !(2..=limits::MUTATION_ESCAPED_CHARS).contains(&units) {
        return false;
    }
    let Ok(parsed) = aiden_json::parse(text) else { return false };
    if !parsed.is_object() {
        return false;
    }
    let Ok(canonical) = aiden_approvals::coordinator::canonical_json(&parsed) else { return false };
    if canonical.len() > limits::MUTATION_INPUT_BYTES {
        return false;
    }
    escape_mutation_json(&canonical) == text
}

/// `escapeSubagentMcpMutationApprovalJson`: every raw control, bidi or separator code point escaped.
fn escape_mutation_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        let code_point = character as u32;
        if unsafe_approval_code_point(code_point, false) {
            if code_point <= 0xffff {
                out.push_str(&format!("\\u{code_point:04x}"));
            } else {
                let adjusted = code_point - 0x1_0000;
                let high = 0xd800 + (adjusted >> 10);
                let low = 0xdc00 + (adjusted & 0x3ff);
                out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// `scheduleWhenIsValid`.
fn schedule_when_is_valid(record: &Object) -> bool {
    match record.get("whenLabel") {
        None => safe_approval_text(record.get("cron"), limits::CRON, false),
        label => {
            record.get("cron").and_then(Value::as_str) == Some("")
                && record.get("nextRunAt").and_then(Value::as_f64) == Some(0.0)
                && safe_approval_text(label, limits::CRON, false)
        }
    }
}

/// The facts both schedule kinds share (project, connectors, runtime, timing).
fn shared_schedule_facts_valid(record: &Object) -> bool {
    let project_valid = (is_null(record.get("workspaceId")) && is_null(record.get("workspaceName")))
        || (safe_approval_text(record.get("workspaceId"), limits::WORKSPACE_ID, false)
            && safe_approval_text(record.get("workspaceName"), limits::WORKSPACE_NAME, false));
    let (Some(ids), Some(names)) =
        (record.get("mcpServerIds").and_then(Value::as_array), record.get("mcpServerNames").and_then(Value::as_array))
    else {
        return false;
    };
    let unique: HashSet<String> = ids.iter().map(aiden_json::to_string).collect();
    let servers_valid = ids.len() <= limits::MCP_SERVERS
        && ids.len() == names.len()
        && unique.len() == ids.len()
        && ids.iter().all(|id| safe_approval_text(Some(id), limits::MCP_SERVER_ID, false))
        && names.iter().all(|name| safe_approval_text(Some(name), limits::MCP_SERVER_NAME, false));
    let next_run_valid = record.get("nextRunAt").and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0);
    let permission = record.get("permission").and_then(Value::as_str);
    safe_approval_text(record.get("name"), limits::NAME, false)
        && schedule_when_is_valid(record)
        && safe_approval_text(record.get("timezone"), limits::TIMEZONE, false)
        && next_run_valid
        && is_bool(record.get("notify"))
        && matches!(permission, Some("read-only" | "full"))
        && project_valid
        && servers_valid
        && (is_null(record.get("workspaceId")) || ids.is_empty())
        && safe_approval_text(record.get("providerId"), limits::PROVIDER_ID, false)
        && safe_approval_text(record.get("providerName"), limits::PROVIDER_NAME, false)
        && safe_approval_text(record.get("model"), limits::MODEL_ID, false)
        && safe_approval_text(record.get("modelName"), limits::MODEL_NAME, false)
        && (ids.is_empty() || permission == Some("full"))
        && is_bool(record.get("schedulerEnabled"))
}

/// `isScheduledTaskApprovalDetails`.
fn scheduled_task_details_valid(record: &Object) -> bool {
    let action = record.get("action").and_then(Value::as_str);
    let action_valid = matches!(action, Some("create" | "update" | "pause" | "resume" | "remove" | "run_now"));
    let identity_valid = if action == Some("create") {
        is_null(record.get("taskId")) && is_null(record.get("expectedUpdatedAt"))
    } else {
        safe_approval_text(record.get("taskId"), limits::TASK_ID, false)
            && record
                .get("expectedUpdatedAt")
                .and_then(Value::as_f64)
                .is_some_and(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n))
    };
    let content_valid = match record.get("mode").and_then(Value::as_str) {
        Some("llm") => safe_approval_text(record.get("prompt"), limits::PROMPT, true) && is_null(record.get("script")),
        Some("script") => {
            is_null(record.get("prompt")) && safe_approval_text(record.get("script"), limits::PROMPT, false)
        }
        _ => false,
    };
    let posts_in_valid = match record.get("postsIn") {
        None => true,
        Some(value) => matches!(value.as_str(), Some("this_chat" | "own_chat")),
    };
    action_valid
        && identity_valid
        && is_bool(record.get("enabled"))
        && content_valid
        && shared_schedule_facts_valid(record)
        && is_bool(record.get("legacyGlobalMcp"))
        && posts_in_valid
}

/// `isAssistantAutomationApprovalDetails`.
fn assistant_automation_details_valid(record: &Object) -> bool {
    let action_valid = match record.get("action").and_then(Value::as_str) {
        Some("create") => !record.contains_key("taskId") && !record.contains_key("enabled"),
        Some("edit") => {
            safe_approval_text(record.get("taskId"), limits::TASK_ID, false) && is_bool(record.get("enabled"))
        }
        _ => false,
    };
    let ids_empty = record.get("mcpServerIds").and_then(Value::as_array).is_none_or(Vec::is_empty);
    action_valid
        && safe_approval_text(record.get("prompt"), limits::PROMPT, true)
        && record.get("mode").and_then(Value::as_str) == Some("llm")
        && shared_schedule_facts_valid(record)
        && (record.get("permission").and_then(Value::as_str) != Some("full")
            || !is_null(record.get("workspaceId"))
            || !ids_empty)
}
