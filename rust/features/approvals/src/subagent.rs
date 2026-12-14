//! Subagent approval cards (`subagent-shell-approval.tsx`, `subagent-run-grant-approval.tsx`,
//! `subagent-workspace-write-approval.tsx`, `subagent-mcp-mutation-approval.tsx`) and their strict
//! fail-closed boundary parsers (`renderer/shared/assistant.ts`).

use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, col, row, text};

const CHILD_LABEL_LIMIT: usize = 120;
const WORKSPACE_LABEL_LIMIT: usize = 120;
const WORKTREE_LABEL_LIMIT: usize = 120;
const PATH_LIMIT: usize = 512;
const DIFF_PREVIEW_LIMIT: usize = 16 * 1024;
const COMMAND_LIMIT: usize = 16 * 1024;
const CWD_LIMIT: usize = 1024;
const MCP_SERVER_ID_LIMIT: usize = 128;
const MCP_TOOL_NAME_LIMIT: usize = 128;
const MCP_ARGS_LIMIT: usize = 16 * 1024;
const MAX_WRITE_BYTES: u64 = 16 * 1024 * 1024;

/// Allowed shell strings for `subagent-shell` (`isSubagentShellApprovalShell`).
pub fn is_subagent_shell_approval_shell(value: &str) -> bool {
    value == "/bin/zsh -f -c" || value == "/bin/sh -c"
}

fn unsafe_approval_code_point(ch: char, multiline: bool) -> bool {
    let cp = ch as u32;
    let allowed_ws = multiline && matches!(cp, 0x09 | 0x0a | 0x0d);
    (!allowed_ws && cp <= 0x1f)
        || (0x7f..=0x9f).contains(&cp)
        || cp == 0x061c
        || cp == 0x200e
        || cp == 0x200f
        || (0x202a..=0x202e).contains(&cp)
        || cp == 0x2028
        || cp == 0x2029
        || (0x2066..=0x2069).contains(&cp)
}

fn safe_approval_text(value: Option<&Value>, limit: usize, multiline: bool) -> Option<String> {
    let s = value?.as_str()?;
    let utf16_len = s.encode_utf16().count();
    if utf16_len == 0 || utf16_len > limit || s.trim() != s {
        return None;
    }
    if s.chars().any(|ch| unsafe_approval_code_point(ch, multiline)) {
        return None;
    }
    Some(s.to_owned())
}

fn safe_approval_preview(value: Option<&Value>, limit: usize) -> Option<String> {
    let s = value?.as_str()?;
    let utf16_len = s.encode_utf16().count();
    if s.trim().is_empty() || utf16_len > limit {
        return None;
    }
    if s.chars().any(|ch| unsafe_approval_code_point(ch, true)) {
        return None;
    }
    Some(s.to_owned())
}

fn has_exact_keys(obj: &Object, keys: &[&str]) -> bool {
    obj.len() == keys.len() && obj.keys().all(|k| keys.contains(&k.as_str()))
}

fn safe_hex_12(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if s.len() == 12 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        Some(s.to_owned())
    } else {
        None
    }
}

fn safe_run_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if !s.is_empty()
        && s.len() <= 160
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        Some(s.to_owned())
    } else {
        None
    }
}

fn safe_int_in(value: Option<&Value>, min: u64, max: u64) -> Option<u64> {
    let n = value?.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n < min as f64 || n > max as f64 {
        return None;
    }
    Some(n as u64)
}

fn worktree_label(obj: &Object) -> Option<(bool, Option<String>)> {
    let managed = obj.get("isManagedWorktree")?.as_bool()?;
    let raw = obj.get("worktreeLabel")?;
    if !managed {
        if raw.is_null() { Some((false, None)) } else { None }
    } else {
        let label = safe_approval_text(Some(raw), WORKTREE_LABEL_LIMIT, false)?;
        Some((true, Some(label)))
    }
}

/// `SubagentShellApprovalDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentShellApprovalDetails {
    pub child_label: String,
    pub command: String,
    pub initial_cwd: String,
    pub shell: String,
    pub argument_digest_prefix: String,
    pub root_digest_prefix: String,
    pub effect_digest_prefix: String,
    pub timeout_ms: u64,
    pub workspace_label: String,
    pub is_managed_worktree: bool,
    pub worktree_label: Option<String>,
}

/// `SubagentRunGrantApprovalDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRunGrantApprovalDetails {
    pub lane: String,
    pub run_id: String,
    pub child_label: String,
    pub workspace_label: String,
    pub worktree_label: Option<String>,
    pub is_managed_worktree: bool,
    pub workspace_revision_prefix: String,
    pub full_host_access: bool,
    pub no_rollback: bool,
}

/// `SubagentWorkspaceWriteApprovalDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorkspaceWriteApprovalDetails {
    pub child_label: String,
    pub operation: String,
    pub path: String,
    pub workspace_label: String,
    pub is_managed_worktree: bool,
    pub worktree_label: Option<String>,
    pub pre_digest_prefix: Option<String>,
    pub post_digest_prefix: String,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub diff_preview: String,
    pub diff_truncated: bool,
}

/// `SubagentMcpMutationApprovalDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentMcpMutationApprovalDetails {
    pub child_label: String,
    pub server_id: String,
    pub tool_name: String,
    pub classification: String,
    pub destructive: String,
    pub idempotency: String,
    pub open_world: String,
    pub task_support: String,
    pub timeout_ms: u64,
    pub connection_digest_prefix: String,
    pub schema_digest_prefix: String,
    pub profile_digest_prefix: String,
    pub argument_digest_prefix: String,
    pub canonical_arguments: String,
    pub prior_unknown_effect: bool,
}

/// Parsed subagent specialized approval details, or `Malformed` when the payload claims a subagent
/// details kind but fails its strict guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentApprovalDetails {
    None,
    Malformed,
    Shell(SubagentShellApprovalDetails),
    RunGrant(SubagentRunGrantApprovalDetails),
    WorkspaceWrite(SubagentWorkspaceWriteApprovalDetails),
    McpMutation(SubagentMcpMutationApprovalDetails),
}

impl SubagentApprovalDetails {
    pub fn child_label(&self) -> Option<&str> {
        match self {
            Self::Shell(d) => Some(&d.child_label),
            Self::RunGrant(d) => Some(&d.child_label),
            Self::WorkspaceWrite(d) => Some(&d.child_label),
            Self::McpMutation(d) => Some(&d.child_label),
            Self::None | Self::Malformed => None,
        }
    }

    pub fn headline(&self) -> Option<String> {
        match self {
            Self::Shell(d) => Some(format!("{} wants to run a full-host command", d.child_label)),
            Self::RunGrant(d) => {
                let lane = if d.lane == "write" { "writes" } else { "shell" };
                Some(format!("Allow {lane} for {}", d.child_label))
            }
            Self::WorkspaceWrite(d) => {
                let op = match d.operation.as_str() {
                    "create" => "create file",
                    "replace" => "replace file",
                    _ => "edit file",
                };
                Some(format!("{} wants to {op}", d.child_label))
            }
            Self::McpMutation(d) => Some(format!("{} wants to call {}:{}", d.child_label, d.server_id, d.tool_name)),
            Self::None | Self::Malformed => None,
        }
    }

    pub fn footer(&self) -> Option<&'static str> {
        match self {
            Self::Shell(_) => Some("Review this one exact full-host command before Aiden continues."),
            Self::RunGrant(_) => Some("Review this grant for the entire subagent run."),
            Self::WorkspaceWrite(_) => Some("Review this one exact file change before Aiden continues."),
            Self::McpMutation(_) => Some("Review this one exact external mutation before Aiden continues."),
            Self::None | Self::Malformed => None,
        }
    }

    pub fn allow_label(&self) -> Option<&'static str> {
        match self {
            Self::RunGrant(_) => Some("Allow for run"),
            Self::McpMutation(d) => {
                Some(if d.prior_unknown_effect { "Allow once after unknown outcome" } else { "Allow once" })
            }
            Self::Shell(_) | Self::WorkspaceWrite(_) => Some("Allow once"),
            Self::None | Self::Malformed => None,
        }
    }

    pub fn is_specialized(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// `isSubagentShellApprovalDetails`.
pub fn parse_subagent_shell_approval_details(value: &Value) -> Option<SubagentShellApprovalDetails> {
    const KEYS: [&str; 19] = [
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
    ];
    let obj = value.as_object()?;
    const ALL_KEYS: [&str; 20] = [
        KEYS[0],
        KEYS[1],
        KEYS[2],
        KEYS[3],
        KEYS[4],
        KEYS[5],
        KEYS[6],
        KEYS[7],
        KEYS[8],
        KEYS[9],
        KEYS[10],
        KEYS[11],
        KEYS[12],
        KEYS[13],
        KEYS[14],
        KEYS[15],
        KEYS[16],
        KEYS[17],
        KEYS[18],
        "detachedProcessesMaySurvive",
    ];
    if !has_exact_keys(obj, &ALL_KEYS) {
        return None;
    }
    if obj.get("kind").and_then(Value::as_str) != Some("subagent-shell") {
        return None;
    }
    let child_label = safe_approval_text(obj.get("childLabel"), CHILD_LABEL_LIMIT, false)?;
    let command = safe_approval_text(obj.get("command"), COMMAND_LIMIT, true)?;
    let initial_cwd = safe_approval_text(obj.get("initialCwd"), CWD_LIMIT, false)?;
    let shell = obj.get("shell").and_then(Value::as_str)?.to_owned();
    if !is_subagent_shell_approval_shell(&shell) {
        return None;
    }
    let argument_digest_prefix = safe_hex_12(obj.get("argumentDigestPrefix"))?;
    let root_digest_prefix = safe_hex_12(obj.get("rootDigestPrefix"))?;
    let effect_digest_prefix = safe_hex_12(obj.get("effectDigestPrefix"))?;
    let timeout_ms = safe_int_in(obj.get("timeoutMs"), 1, 120_000)?;
    if safe_int_in(obj.get("stdoutLimitBytes"), 512 * 1024, 512 * 1024).is_none()
        || safe_int_in(obj.get("stderrLimitBytes"), 512 * 1024, 512 * 1024).is_none()
    {
        return None;
    }
    let workspace_label = safe_approval_text(obj.get("workspaceLabel"), WORKSPACE_LABEL_LIMIT, false)?;
    let (is_managed_worktree, worktree_label) = worktree_label(obj)?;
    if obj.get("environmentProfile").and_then(Value::as_str) != Some("minimal-private-0700-v1")
        || obj.get("osSandboxed").and_then(Value::as_bool) != Some(false)
        || obj.get("rollbackAvailable").and_then(Value::as_bool) != Some(false)
        || obj.get("outputSentToModel").and_then(Value::as_bool) != Some(true)
        || obj.get("arbitraryNetworkAvailable").and_then(Value::as_bool) != Some(true)
        || obj.get("detachedProcessesMaySurvive").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    Some(SubagentShellApprovalDetails {
        child_label,
        command,
        initial_cwd,
        shell,
        argument_digest_prefix,
        root_digest_prefix,
        effect_digest_prefix,
        timeout_ms,
        workspace_label,
        is_managed_worktree,
        worktree_label,
    })
}

/// `isSubagentRunGrantApprovalDetails`.
pub fn parse_subagent_run_grant_approval_details(value: &Value) -> Option<SubagentRunGrantApprovalDetails> {
    const KEYS: [&str; 10] = [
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
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &KEYS) || obj.get("kind").and_then(Value::as_str) != Some("subagent-run-grant") {
        return None;
    }
    let lane = obj.get("lane").and_then(Value::as_str)?;
    if lane != "write" && lane != "shell" {
        return None;
    }
    let run_id = safe_run_id(obj.get("runId"))?;
    let child_label = safe_approval_text(obj.get("childLabel"), CHILD_LABEL_LIMIT, false)?;
    let workspace_label = safe_approval_text(obj.get("workspaceLabel"), WORKSPACE_LABEL_LIMIT, false)?;
    let (is_managed_worktree, worktree_label) = worktree_label(obj)?;
    let workspace_revision_prefix = safe_hex_12(obj.get("workspaceRevisionPrefix"))?;
    let is_shell = lane == "shell";
    let full_host_access = obj.get("fullHostAccess").and_then(Value::as_bool)?;
    let no_rollback = obj.get("noRollback").and_then(Value::as_bool)?;
    if full_host_access != is_shell || no_rollback != is_shell {
        return None;
    }
    Some(SubagentRunGrantApprovalDetails {
        lane: lane.to_owned(),
        run_id,
        child_label,
        workspace_label,
        worktree_label,
        is_managed_worktree,
        workspace_revision_prefix,
        full_host_access,
        no_rollback,
    })
}

/// `isSubagentWorkspaceWriteApprovalDetails`.
pub fn parse_subagent_workspace_write_approval_details(value: &Value) -> Option<SubagentWorkspaceWriteApprovalDetails> {
    const KEYS: [&str; 15] = [
        "kind",
        "childLabel",
        "operation",
        "path",
        "workspaceLabel",
        "isManagedWorktree",
        "worktreeLabel",
        "preDigestPrefix",
        "postDigestPrefix",
        "beforeBytes",
        "afterBytes",
        "diffPreview",
        "diffTruncated",
        "commandWillRun",
        "refuseIfChanged",
    ];
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &KEYS) || obj.get("kind").and_then(Value::as_str) != Some("subagent-workspace-write") {
        return None;
    }
    // No command runs, and the write is refused if anything drifted since the preview.
    if obj.get("commandWillRun") != Some(&Value::Bool(false)) || obj.get("refuseIfChanged") != Some(&Value::Bool(true))
    {
        return None;
    }
    let child_label = safe_approval_text(obj.get("childLabel"), CHILD_LABEL_LIMIT, false)?;
    let operation = obj.get("operation").and_then(Value::as_str)?;
    if !matches!(operation, "create" | "replace" | "edit") {
        return None;
    }
    let path = safe_approval_text(obj.get("path"), PATH_LIMIT, false)?;
    if path.starts_with('/') || path.starts_with('~') || path.contains('\\') {
        return None;
    }
    if path.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return None;
    }
    let workspace_label = safe_approval_text(obj.get("workspaceLabel"), WORKSPACE_LABEL_LIMIT, false)?;
    let (is_managed_worktree, worktree_label) = worktree_label(obj)?;
    // `preimageIsValid`: a new file has no preimage; an edit or replacement names its digest.
    let pre_digest_prefix = match (operation, obj.get("preDigestPrefix")?) {
        ("create", Value::Null) => None,
        ("create", _) | (_, Value::Null) => return None,
        (_, other) => Some(safe_hex_12(Some(other))?),
    };
    let post_digest_prefix = safe_hex_12(obj.get("postDigestPrefix"))?;
    let before_bytes = safe_int_in(obj.get("beforeBytes"), 0, MAX_WRITE_BYTES)?;
    if operation == "create" && before_bytes != 0 {
        return None;
    }
    let after_bytes = safe_int_in(obj.get("afterBytes"), 0, MAX_WRITE_BYTES)?;
    let diff_preview = safe_approval_preview(obj.get("diffPreview"), DIFF_PREVIEW_LIMIT)?;
    let diff_truncated = obj.get("diffTruncated").and_then(Value::as_bool)?;
    Some(SubagentWorkspaceWriteApprovalDetails {
        child_label,
        operation: operation.to_owned(),
        path,
        workspace_label,
        is_managed_worktree,
        worktree_label,
        pre_digest_prefix,
        post_digest_prefix,
        before_bytes,
        after_bytes,
        diff_preview,
        diff_truncated,
    })
}

/// `isSubagentMcpMutationApprovalDetails`.
pub fn parse_subagent_mcp_mutation_approval_details(value: &Value) -> Option<SubagentMcpMutationApprovalDetails> {
    const KEYS: [&str; 18] = [
        "kind",
        "childLabel",
        "serverId",
        "toolName",
        "classification",
        "destructive",
        "idempotency",
        "openWorld",
        "taskSupport",
        "timeoutMs",
        "connectionDigestPrefix",
        "schemaDigestPrefix",
        "profileDigestPrefix",
        "argumentDigestPrefix",
        "canonicalArguments",
        "priorUnknownEffect",
        "automaticRetry",
        "rollbackAvailable",
    ];
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &KEYS) || obj.get("kind").and_then(Value::as_str) != Some("subagent-mcp-mutation") {
        return None;
    }
    // An external mutation is never retried automatically and cannot be rolled back.
    if obj.get("automaticRetry") != Some(&Value::Bool(false))
        || obj.get("rollbackAvailable") != Some(&Value::Bool(false))
    {
        return None;
    }
    let child_label = safe_approval_text(obj.get("childLabel"), CHILD_LABEL_LIMIT, false)?;
    let server_id = safe_approval_text(obj.get("serverId"), MCP_SERVER_ID_LIMIT, false)?;
    let tool_name = safe_approval_text(obj.get("toolName"), MCP_TOOL_NAME_LIMIT, false)?;
    let classification = obj.get("classification").and_then(Value::as_str)?;
    if !matches!(classification, "declared_mutating" | "unproven_mutating") {
        return None;
    }
    let destructive = obj.get("destructive").and_then(Value::as_str)?;
    if !matches!(destructive, "destructive" | "additive" | "unknown") {
        return None;
    }
    let idempotency = obj.get("idempotency").and_then(Value::as_str)?;
    if !matches!(idempotency, "idempotent" | "not_declared") {
        return None;
    }
    let open_world = obj.get("openWorld").and_then(Value::as_str)?;
    if !matches!(open_world, "open" | "closed" | "unknown") {
        return None;
    }
    let task_support = obj.get("taskSupport").and_then(Value::as_str)?;
    if !matches!(task_support, "forbidden" | "optional") {
        return None;
    }
    let timeout_ms = safe_int_in(obj.get("timeoutMs"), 1, 120_000)?;
    let connection_digest_prefix = safe_hex_12(obj.get("connectionDigestPrefix"))?;
    let schema_digest_prefix = safe_hex_12(obj.get("schemaDigestPrefix"))?;
    let profile_digest_prefix = safe_hex_12(obj.get("profileDigestPrefix"))?;
    let argument_digest_prefix = safe_hex_12(obj.get("argumentDigestPrefix"))?;
    let canonical_arguments = safe_approval_preview(obj.get("canonicalArguments"), MCP_ARGS_LIMIT)?;
    let prior_unknown_effect = obj.get("priorUnknownEffect").and_then(Value::as_bool)?;
    Some(SubagentMcpMutationApprovalDetails {
        child_label,
        server_id,
        tool_name,
        classification: classification.to_owned(),
        destructive: destructive.to_owned(),
        idempotency: idempotency.to_owned(),
        open_world: open_world.to_owned(),
        task_support: task_support.to_owned(),
        timeout_ms,
        connection_digest_prefix,
        schema_digest_prefix,
        profile_digest_prefix,
        argument_digest_prefix,
        canonical_arguments,
        prior_unknown_effect,
    })
}

/// Inspects `pending.details` for any subagent-owned approval payload.
pub fn inspect_subagent_approval(details: Option<&Value>) -> SubagentApprovalDetails {
    let Some(value) = details else {
        return SubagentApprovalDetails::None;
    };
    let Some(kind) = value.as_object().and_then(|o| o.get("kind")).and_then(Value::as_str) else {
        return SubagentApprovalDetails::None;
    };
    match kind {
        "subagent-shell" => parse_subagent_shell_approval_details(value)
            .map_or(SubagentApprovalDetails::Malformed, SubagentApprovalDetails::Shell),
        "subagent-run-grant" => parse_subagent_run_grant_approval_details(value)
            .map_or(SubagentApprovalDetails::Malformed, SubagentApprovalDetails::RunGrant),
        "subagent-workspace-write" => parse_subagent_workspace_write_approval_details(value)
            .map_or(SubagentApprovalDetails::Malformed, SubagentApprovalDetails::WorkspaceWrite),
        "subagent-mcp-mutation" => parse_subagent_mcp_mutation_approval_details(value)
            .map_or(SubagentApprovalDetails::Malformed, SubagentApprovalDetails::McpMutation),
        _ => SubagentApprovalDetails::None,
    }
}

fn format_us_int(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_024 * 1_024 {
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1_024.0 * 1_024.0))
    }
}

fn kv_row(label: &str, value: String, mono: bool, p: &Pal, t: &Type) -> El {
    let val_font = if mono { t.small.family(t.code.family) } else { t.small };
    row()
        .gap(12.0)
        .w_full()
        .child(text(label.to_owned()).font(t.small).color(p.text3).nowrap())
        .child(text(value).font(val_font).color(p.text).wrap().min_w(0.0).grow(1.0))
}

/// `SubagentShellApproval`.
pub fn subagent_shell_approval_view(details: &SubagentShellApprovalDetails, p: &Pal, t: &Type) -> El {
    let workspace = match &details.worktree_label {
        Some(wt) => format!("{} · worktree {wt}", details.workspace_label),
        None => details.workspace_label.clone(),
    };
    let limits = format!("{} ms · stdout/stderr 512 KiB each", format_us_int(details.timeout_ms));
    let digests = format!(
        "arguments {} · root {} · effect {}",
        details.argument_digest_prefix, details.root_digest_prefix, details.effect_digest_prefix
    );
    col()
        .key("subagent-shell-approval")
        .mt(10.0)
        .gap(10.0)
        .w_full()
        .child(
            col()
                .gap(4.0)
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.well)
                .w_full()
                .child(kv_row("Initial cwd", details.initial_cwd.clone(), true, p, t))
                .child(kv_row("Shell", details.shell.clone(), true, p, t))
                .child(kv_row("Workspace", workspace, false, p, t))
                .child(kv_row("Limits", limits, false, p, t))
                .child(kv_row("Digests", digests, true, p, t)),
        )
        .child(
            col()
                .gap(4.0)
                .w_full()
                .child(text("Complete exact command").font(t.small_strong).color(p.text3))
                .child(
                    text(details.command.clone())
                        .key("subagent-shell-command")
                        .focusable(true)
                        .focus_default(p)
                        .font(t.small.family(t.code.family))
                        .color(p.text)
                        .wrap()
                        .px(12.0)
                        .py(8.0)
                        .max_h(160.0)
                        .radius(RADII.control)
                        .fill(p.well),
                ),
        )
        .child(
            text(
                "This command is not OS-sandboxed. It has the current user's filesystem, process, system-tool, Keychain/API, and arbitrary network reach. The minimal environment only reduces ambient secrets. There is no rollback, output is sent to the configured model, and deliberately detached processes may survive cancellation.",
            )
            .font(t.small)
            .color(p.text2)
            .wrap(),
        )
}

/// `SubagentRunGrantApproval`.
pub fn subagent_run_grant_approval_view(details: &SubagentRunGrantApprovalDetails, p: &Pal, t: &Type) -> El {
    let mut dl = col()
        .gap(4.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(p.well)
        .w_full()
        .child(kv_row("Subagent", details.child_label.clone(), false, p, t))
        .child(kv_row("Workspace", details.workspace_label.clone(), false, p, t));
    if details.is_managed_worktree
        && let Some(wt) = &details.worktree_label
    {
        dl = dl.child(kv_row("Worktree", wt.clone(), false, p, t));
    }
    dl = dl.child(kv_row("Scope", "This subagent run only".to_owned(), false, p, t));
    let warning = if details.lane == "write" {
        "Allow this subagent to write and edit files for this run. Later file changes will not ask again. Aiden checks each target and refuses changes if the file or workspace has drifted."
    } else {
        "Allow this subagent to run commands for this run. Later commands will not ask again. Commands have the current user’s full host and network access; they are not OS sandboxed and cannot be rolled back. Detached processes may survive cancellation."
    };
    col()
        .key("subagent-run-grant-approval")
        .mt(10.0)
        .gap(10.0)
        .w_full()
        .child(dl)
        .child(text(warning).font(t.small).color(p.text2).wrap())
}

/// `SubagentWorkspaceWriteApproval`.
pub fn subagent_workspace_write_approval_view(
    details: &SubagentWorkspaceWriteApprovalDetails,
    p: &Pal,
    t: &Type,
) -> El {
    let action = match details.operation.as_str() {
        "create" => "Create file",
        "replace" => "Replace file",
        _ => "Edit file",
    };
    let preimage = match &details.pre_digest_prefix {
        None => "Must not exist".to_owned(),
        Some(prefix) => format!("{prefix} · {}", format_bytes(details.before_bytes)),
    };
    let postimage = format!("{} · {}", details.post_digest_prefix, format_bytes(details.after_bytes));
    let mut dl = col()
        .gap(4.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(p.well)
        .w_full()
        .child(kv_row("Action", action.to_owned(), false, p, t))
        .child(kv_row("File", details.path.clone(), true, p, t))
        .child(kv_row("Workspace", details.workspace_label.clone(), false, p, t));
    if details.is_managed_worktree
        && let Some(wt) = &details.worktree_label
    {
        dl = dl.child(kv_row("Worktree", wt.clone(), false, p, t));
    }
    dl = dl.child(kv_row("Before", preimage, true, p, t)).child(kv_row("After", postimage, true, p, t));
    let preview_head = if details.diff_truncated { "Change preview · truncated" } else { "Change preview" };
    col()
        .key("subagent-write-approval")
        .mt(10.0)
        .gap(10.0)
        .w_full()
        .child(dl)
        .child(
            col()
                .gap(4.0)
                .w_full()
                .child(text(preview_head).font(t.small_strong).color(p.text3))
                .child(
                    text(details.diff_preview.clone())
                        .font(t.small.family(t.code.family))
                        .color(p.text)
                        .wrap()
                        .px(12.0)
                        .py(8.0)
                        .max_h(160.0)
                        .radius(RADII.control)
                        .fill(p.well),
                ),
        )
        .child(
            text("No command will run. Aiden will refuse this change if the workspace or file has drifted since this preview.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        )
}

/// `SubagentMcpMutationApproval`.
pub fn subagent_mcp_mutation_approval_view(details: &SubagentMcpMutationApprovalDetails, p: &Pal, t: &Type) -> El {
    let classification = if details.classification == "declared_mutating" {
        "Server declares mutation"
    } else {
        "Mutation cannot be ruled out"
    };
    let destructive = match details.destructive.as_str() {
        "destructive" => "Destructive",
        "additive" => "Additive hint",
        _ => "Destructiveness unknown",
    };
    let idempotency = if details.idempotency == "idempotent" { "Idempotent hint" } else { "Idempotency not declared" };
    let open_world = match details.open_world.as_str() {
        "open" => "Open-world hint",
        "closed" => "Closed-world hint",
        _ => "World scope unknown",
    };
    let task_support = if details.task_support == "forbidden" { "Task mode forbidden" } else { "Task mode optional" };
    let profile = format!("{destructive} · {idempotency} · {open_world} · {task_support}");
    let digests = format!(
        "connection {} · schema {} · profile {} · arguments {}",
        details.connection_digest_prefix,
        details.schema_digest_prefix,
        details.profile_digest_prefix,
        details.argument_digest_prefix
    );
    let mut root = col().key("subagent-mcp-mutation-approval").mt(10.0).gap(10.0).w_full();
    if details.prior_unknown_effect {
        let warn = p.status(Tone::Warning);
        root = root.child(
            text("A prior call to this target has an unknown outcome. Inspect the remote system before allowing another attempt.")
                .role("alert")
                .font(t.small_strong)
                .color(warn.ink)
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(warn.surface)
                .wrap(),
        );
    }
    root.child(
        col()
            .gap(4.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(p.well)
            .w_full()
            .child(kv_row("Server", details.server_id.clone(), true, p, t))
            .child(kv_row("Tool", details.tool_name.clone(), true, p, t))
            .child(kv_row("Classification", classification.to_owned(), false, p, t))
            .child(kv_row("Profile", profile, false, p, t))
            .child(kv_row("Timeout", format!("{} ms", format_us_int(details.timeout_ms)), false, p, t))
            .child(kv_row("Digests", digests, true, p, t)),
    )
    .child(
        col()
            .gap(4.0)
            .w_full()
            .child(text("Complete canonical arguments").font(t.small_strong).color(p.text3))
            .child(
                text(details.canonical_arguments.clone())
                    .label("Complete canonical MCP mutation arguments")
                    .font(t.small.family(t.code.family))
                    .color(p.text)
                    .wrap()
                    .px(12.0)
                    .py(8.0)
                    .max_h(160.0)
                    .radius(RADII.control)
                    .fill(p.well),
            ),
    )
    .child(
        text("The configured server controls the effect. Data outside Aiden may change. Rollback is unavailable. Timeout or cancellation may leave the outcome unknown. Automatic retry is disabled.")
            .font(t.small)
            .color(p.text2)
            .wrap(),
    )
}
