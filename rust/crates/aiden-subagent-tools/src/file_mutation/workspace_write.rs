//! Subagent workspace-write approval broker and tool descriptors
//! (1:1 port of `main/services/subagents/subagent-workspace-write.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::gate::GateAccess;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Object, Value};
use aiden_subagents::approval_v2::{
    PrepareSubagentApprovalV2Input, SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, SubagentApprovalLedgerV2,
    SubagentRunGrantV2,
};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, subagent_authority_digest_v2};
use aiden_subagents::outbound_approval_v2::same_subagent_authority_binding_v2;
use aiden_subagents::wire::SubagentExecutionModeV2;
use aiden_tools::coding::{PROTECTED_AGENT_CONFIG_WRITE_MESSAGE, is_protected_agent_config_path, line_change_counts};
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

use crate::file_mutation::core::{
    PreparedSubagentFileMutation, SubagentFileMutationOperation, SubagentFileMutationPreparer,
    SubagentFilePreparationError, SubagentFilePreparationFailure, SubagentWorkspaceRootIdentity,
    canonical_subagent_file_relative_path, pin_subagent_workspace_root,
};
use crate::file_mutation::helper::MutatorTestHooks;
use crate::file_mutation::io::{
    CreateSubagentFileMutatorClientOptions, SubagentFileMutatorClient, SubagentFileMutatorError,
};
use crate::file_mutation::transaction::{SubagentFileMutationOutcome, commit_subagent_file_mutation};

pub const SUBAGENT_WRITE_FILE_TOOL_NAME: &str = "write_file";
pub const SUBAGENT_EDIT_FILE_TOOL_NAME: &str = "edit_file";
pub const SUBAGENT_WORKSPACE_WRITE_APPROVAL_WINDOW_MS: i64 = 60_000;

pub const SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT: usize = 120;
pub const SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT: usize = 512;
pub const SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT: usize = 120;
pub const SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT: usize = 160;
pub const SUBAGENT_WORKSPACE_WRITE_DIFF_PREVIEW_LIMIT: usize = 12 * 1024;
pub const SUBAGENT_WORKSPACE_WRITE_DIGEST_PREFIX_LENGTH: usize = 12;
pub const SUBAGENT_WORKSPACE_WRITE_MAX_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspacePermission {
    Read,
    Ask,
    Full,
}

impl WorkspacePermission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWorktreeInfo {
    pub repository_path: String,
    pub worktree_path: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_git_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_inode: Option<String>,
    pub created_from_head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    pub permission: WorkspacePermission,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_worktree: Option<ManagedWorktreeInfo>,
    pub updated_at: i64,
}

/// Admission handle owned by [`WorkspaceOperationRegistry`].
pub struct WorkspaceOperationAdmission {
    id: u64,
    workspace_id: String,
    token: CancellationToken,
    registry: Arc<WorkspaceOperationRegistry>,
    released: AtomicBool,
}

impl WorkspaceOperationAdmission {
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }

    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let notify = {
            let mut active = self.registry.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut notify = None;
            if let Some(entries) = active.get_mut(&self.workspace_id) {
                if let Some(pos) = entries.iter().position(|e| e.id == self.id) {
                    notify = Some(entries.remove(pos).done);
                }
                if entries.is_empty() {
                    active.remove(&self.workspace_id);
                }
            }
            notify
        };
        if let Some(n) = notify {
            n.notify_waiters();
        }
    }
}

impl Drop for WorkspaceOperationAdmission {
    fn drop(&mut self) {
        self.release();
    }
}

struct ActiveOperationEntry {
    id: u64,
    token: CancellationToken,
    done: Arc<Notify>,
}

/// Own every file/Git operation from admission through final cleanup.
#[derive(Default)]
pub struct WorkspaceOperationRegistry {
    active: StdMutex<HashMap<String, Vec<ActiveOperationEntry>>>,
    next_id: AtomicU64,
}

impl WorkspaceOperationRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit(self: &Arc<Self>, workspace_id: &str) -> WorkspaceOperationAdmission {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let token = CancellationToken::new();
        let done = Arc::new(Notify::new());
        {
            let mut active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            active.entry(workspace_id.to_owned()).or_default().push(ActiveOperationEntry {
                id,
                token: token.clone(),
                done,
            });
        }
        WorkspaceOperationAdmission {
            id,
            workspace_id: workspace_id.to_owned(),
            token,
            registry: Arc::clone(self),
            released: AtomicBool::new(false),
        }
    }

    pub async fn cancel_and_settle(&self, workspace_id: &str, timeout_ms: Option<u64>) -> Result<(), String> {
        let selected: Vec<(CancellationToken, Arc<Notify>)> = {
            let active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            active
                .get(workspace_id)
                .map(|v| v.iter().map(|e| (e.token.clone(), Arc::clone(&e.done))).collect())
                .unwrap_or_default()
        };
        for (token, _) in &selected {
            token.cancel();
        }
        if selected.is_empty() {
            return Ok(());
        }
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(5_000));
        let wait_all = async {
            for (_, notify) in selected {
                notify.notified().await;
            }
        };
        tokio::time::timeout(timeout, wait_all)
            .await
            .map_err(|_| "A workspace operation did not stop in time. The workspace was not changed.".to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorkspaceWriteToolBindingV2 {
    pub tool_name: String,
    pub operation: SubagentFileMutationOperation,
}

/// Line counts only, never contents, as the main chat's file tools report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentFileLineChanges {
    pub kind: String,
    pub version: u8,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorkspaceWriteApprovalDetails {
    pub kind: String,
    pub operation: String,
    pub child_label: String,
    pub path: String,
    pub workspace_label: String,
    pub worktree_label: Option<String>,
    pub is_managed_worktree: bool,
    pub pre_digest_prefix: Option<String>,
    pub post_digest_prefix: String,
    pub before_bytes: usize,
    pub after_bytes: usize,
    pub diff_preview: String,
    pub diff_truncated: bool,
    pub command_will_run: bool,
    pub refuse_if_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRunGrantApprovalDetails {
    pub kind: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkspaceWriteApprovalDetails {
    Exact(SubagentWorkspaceWriteApprovalDetails),
    RunGrant(SubagentRunGrantApprovalDetails),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceWriteApprovalDescriptor {
    pub stream_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub details: WorkspaceWriteApprovalDetails,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeToolCallBlock {
    pub block: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceWriteBeforeToolCallContext {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceWriteExecuteInput {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Value,
    pub signal: Option<CancellationToken>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceWriteToolResult {
    pub text: String,
    pub details: Option<SubagentFileLineChanges>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceWriteToolDescriptor {
    pub name: String,
    pub label: String,
    pub description: String,
    pub parameters: Value,
}

pub type CurrentAuthorityFn = Arc<dyn Fn(&str) -> Option<SubagentAuthorityV2> + Send + Sync>;
pub type CurrentWorkspaceFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<WorkspaceRecord>> + Send>> + Send + Sync>;
pub type ValidateWorkspaceFn =
    Arc<dyn Fn(WorkspaceRecord) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;
pub type RequestApprovalFn = Arc<
    dyn Fn(
            WorkspaceWriteApprovalDescriptor,
            CancellationToken,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;
pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct SubagentWorkspaceWriteApprovalBrokerV2Input {
    pub authority: SubagentAuthorityV2,
    pub child_id: String,
    pub child_label: String,
    pub workspace: WorkspaceRecord,
    pub parent_permission: Option<WorkspacePermission>,
    pub workspace_root: String,
    pub bindings: Vec<SubagentWorkspaceWriteToolBindingV2>,
    pub ledger: Arc<StdMutex<SubagentApprovalLedgerV2>>,
    pub current_authority: CurrentAuthorityFn,
    pub current_workspace: CurrentWorkspaceFn,
    pub validate_workspace: ValidateWorkspaceFn,
    pub request_approval: RequestApprovalFn,
    pub binary: Option<PathBuf>,
    pub test_hooks: Option<MutatorTestHooks>,
    pub run_signal: Option<CancellationToken>,
    pub implementer_run_grant: bool,
    pub pre_granted_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub registry: Option<Arc<WorkspaceOperationRegistry>>,
    pub now: Option<ClockFn>,
}

fn blocked(reason: impl Into<String>) -> BeforeToolCallBlock {
    BeforeToolCallBlock { block: true, reason: reason.into() }
}

fn digest_fields(fields: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for field in fields {
        let bytes = field.as_bytes();
        let len = (bytes.len() as u32).to_be_bytes();
        hasher.update(len);
        hasher.update(bytes);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `subagentWorkspaceRevisionV2`.
pub fn subagent_workspace_revision_v2(workspace: &WorkspaceRecord) -> String {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ManagedWorktreeRevision<'a> {
        repository_path: &'a str,
        worktree_path: &'a str,
        branch: &'a str,
        worktree_git_dir: Option<&'a str>,
        ownership_token: Option<&'a str>,
        worktree_device: Option<&'a str>,
        worktree_inode: Option<&'a str>,
        created_from_head: &'a str,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct WorkspaceRevisionPayload<'a> {
        id: &'a str,
        folder_path: Option<&'a str>,
        permission: &'a str,
        managed_worktree: Option<ManagedWorktreeRevision<'a>>,
        updated_at: i64,
    }
    let payload = WorkspaceRevisionPayload {
        id: &workspace.id,
        folder_path: workspace.folder_path.as_deref(),
        permission: workspace.permission.as_str(),
        managed_worktree: workspace.managed_worktree.as_ref().map(|mw| ManagedWorktreeRevision {
            repository_path: &mw.repository_path,
            worktree_path: &mw.worktree_path,
            branch: &mw.branch,
            worktree_git_dir: mw.worktree_git_dir.as_deref(),
            ownership_token: mw.ownership_token.as_deref(),
            worktree_device: mw.worktree_device.as_deref(),
            worktree_inode: mw.worktree_inode.as_deref(),
            created_from_head: &mw.created_from_head,
        }),
        updated_at: workspace.updated_at,
    };
    let json = serde_json::to_string(&payload).unwrap_or_default();
    Sha256::digest(json.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn unsafe_approval_code_point(point: u32) -> bool {
    point <= 0x1f
        || (0x7f..=0x9f).contains(&point)
        || point == 0x061c
        || point == 0x200e
        || point == 0x200f
        || (0x2028..=0x202e).contains(&point)
        || (0x2066..=0x2069).contains(&point)
}

fn escaped_code_point(point: u32) -> String {
    format!("\\u{{{:04x}}}", point)
}

fn escaped_preview_line(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    for ch in value.chars() {
        let point = ch as u32;
        if unsafe_approval_code_point(point) && point != 0x09 {
            result.push_str(&escaped_code_point(point));
        } else {
            result.push(ch);
        }
    }
    result
}

/// `approvalDisplayLabel`.
pub fn approval_display_label(value: &str, limit: usize, fallback: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let first_visible = chars.iter().position(|c| !c.is_whitespace());
    let last_visible = chars.iter().rposition(|c| !c.is_whitespace());
    let tokens: Vec<String> = chars
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let point = *ch as u32;
            let boundary_whitespace = ch.is_whitespace()
                && match (first_visible, last_visible) {
                    (Some(first), Some(last)) => idx < first || idx > last,
                    _ => true,
                };
            if unsafe_approval_code_point(point) || boundary_whitespace {
                escaped_code_point(point)
            } else {
                ch.to_string()
            }
        })
        .collect();
    if tokens.is_empty() {
        return fallback.to_owned();
    }
    let full: String = tokens.concat();
    if full.encode_utf16().count() <= limit {
        return full;
    }
    let marker = "…";
    let marker_len = marker.encode_utf16().count();
    let mut result = String::new();
    let mut result_utf16 = 0usize;
    for token in &tokens {
        let tok_len = token.encode_utf16().count();
        if result_utf16 + tok_len + marker_len > limit {
            break;
        }
        result.push_str(token);
        result_utf16 += tok_len;
    }
    if result.is_empty() { fallback.to_owned() } else { format!("{result}{marker}") }
}

fn split_lines_js(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(&text[start..i]);
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(&text[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(&text[start..]);
    lines
}

fn utf16_slice_prefix(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    &s[..end]
}

fn utf16_slice_suffix(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut start = s.len();
    for (idx, ch) in s.char_indices().rev() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        start = idx;
    }
    &s[start..]
}

fn diff_preview(before: &str, after: &str) -> (String, bool) {
    let mut parts = Vec::new();
    parts.push("--- current".to_owned());
    parts.push("+++ proposed".to_owned());
    for line in split_lines_js(before) {
        parts.push(format!("-{}", escaped_preview_line(line)));
    }
    for line in split_lines_js(after) {
        parts.push(format!("+{}", escaped_preview_line(line)));
    }
    let full = parts.join("\n");
    let full_len = full.encode_utf16().count();
    if full_len <= SUBAGENT_WORKSPACE_WRITE_DIFF_PREVIEW_LIMIT {
        return (full, false);
    }
    let marker = "\n… preview truncated …\n";
    let marker_len = marker.encode_utf16().count();
    let available = SUBAGENT_WORKSPACE_WRITE_DIFF_PREVIEW_LIMIT.saturating_sub(marker_len);
    let head = available / 2;
    let tail = available - head;
    let preview = format!("{}{}{}", utf16_slice_prefix(&full, head), marker, utf16_slice_suffix(&full, tail));
    (preview, true)
}

#[derive(Debug, Clone)]
enum MutationArguments {
    Write { path: String, content: String },
    Edit { path: String, old_string: String, new_string: String },
}

impl MutationArguments {
    fn path(&self) -> &str {
        match self {
            Self::Write { path, .. } | Self::Edit { path, .. } => path,
        }
    }
}

fn is_nfkc_normalized(value: &str) -> bool {
    let normalizer = ComposingNormalizerBorrowed::new_nfkc();
    normalizer.is_normalized(value)
}

fn parse_arguments(tool_name: &str, value: &Value) -> Result<MutationArguments, SubagentFilePreparationError> {
    let Some(obj) = value.as_object() else {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    };
    let expected: &[&str] = match tool_name {
        SUBAGENT_WRITE_FILE_TOOL_NAME => &["content", "path"],
        SUBAGENT_EDIT_FILE_TOOL_NAME => &["new_string", "old_string", "path"],
        _ => return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput)),
    };
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != expected {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    }
    let Some(raw_path) = obj.get("path").and_then(Value::as_str) else {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    };
    let path = canonical_subagent_file_relative_path(raw_path)?;
    if path.encode_utf16().count() > SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT
        || !is_nfkc_normalized(&path)
        || path.trim() != path
        || path.chars().any(|ch| unsafe_approval_code_point(ch as u32))
    {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    }
    if tool_name == SUBAGENT_WRITE_FILE_TOOL_NAME {
        let Some(content) = obj.get("content").and_then(Value::as_str) else {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
        };
        return Ok(MutationArguments::Write { path, content: content.to_owned() });
    }
    if tool_name == SUBAGENT_EDIT_FILE_TOOL_NAME {
        let Some(old_string) = obj.get("old_string").and_then(Value::as_str) else {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
        };
        let Some(new_string) = obj.get("new_string").and_then(Value::as_str) else {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
        };
        if old_string.is_empty() {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
        }
        return Ok(MutationArguments::Edit {
            path,
            old_string: old_string.to_owned(),
            new_string: new_string.to_owned(),
        });
    }
    Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput))
}

/// `subagentWorkspaceWriteTargetPath`.
pub fn subagent_workspace_write_target_path(tool_name: &str, args: &Value) -> Option<String> {
    if tool_name != SUBAGENT_WRITE_FILE_TOOL_NAME && tool_name != SUBAGENT_EDIT_FILE_TOOL_NAME {
        return None;
    }
    parse_arguments(tool_name, args).ok().map(|a| a.path().to_owned())
}

fn argument_digest(tool_name: &str, args: &MutationArguments) -> String {
    match args {
        MutationArguments::Write { path, content } => digest_fields(&[tool_name, path, content]),
        MutationArguments::Edit { path, old_string, new_string } => {
            digest_fields(&[tool_name, path, old_string, new_string])
        }
    }
}

fn is_safe_single_line(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= limit
        && value.trim() == value
        && !value.chars().any(|c| unsafe_approval_code_point(c as u32))
}

fn is_safe_multiline(value: &str, limit: usize) -> bool {
    value.encode_utf16().count() <= limit
        && !value.chars().any(|c| {
            let p = c as u32;
            p != 0x09 && p != 0x0a && unsafe_approval_code_point(p)
        })
}

fn is_digest_prefix(value: &str) -> bool {
    value.len() == SUBAGENT_WORKSPACE_WRITE_DIGEST_PREFIX_LENGTH
        && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_write_approval_details(d: &SubagentWorkspaceWriteApprovalDetails) -> bool {
    d.kind == "subagent-workspace-write"
        && matches!(d.operation.as_str(), "create" | "replace" | "edit")
        && is_safe_single_line(&d.child_label, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT)
        && is_safe_single_line(&d.path, SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT)
        && is_safe_single_line(&d.workspace_label, SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT)
        && match (&d.worktree_label, d.is_managed_worktree) {
            (Some(wt), true) => is_safe_single_line(wt, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT),
            (None, false) => true,
            _ => false,
        }
        && match (&d.pre_digest_prefix, d.operation.as_str()) {
            (None, "create") => true,
            (Some(p), "replace" | "edit") => is_digest_prefix(p),
            _ => false,
        }
        && is_digest_prefix(&d.post_digest_prefix)
        && d.before_bytes <= SUBAGENT_WORKSPACE_WRITE_MAX_BYTES
        && d.after_bytes <= SUBAGENT_WORKSPACE_WRITE_MAX_BYTES
        && is_safe_multiline(&d.diff_preview, SUBAGENT_WORKSPACE_WRITE_DIFF_PREVIEW_LIMIT)
        && !d.command_will_run
        && d.refuse_if_changed
}

fn validate_run_grant_details(d: &SubagentRunGrantApprovalDetails) -> bool {
    d.kind == "subagent-run-grant"
        && matches!(d.lane.as_str(), "write" | "shell")
        && is_safe_single_line(&d.run_id, 160)
        && is_safe_single_line(&d.child_label, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT)
        && is_safe_single_line(&d.workspace_label, SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT)
        && match (&d.worktree_label, d.is_managed_worktree) {
            (Some(wt), true) => is_safe_single_line(wt, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT),
            (None, false) => true,
            _ => false,
        }
        && is_digest_prefix(&d.workspace_revision_prefix)
}

fn build_approval_details(
    child_label: &str,
    workspace: &WorkspaceRecord,
    effect: &PreparedSubagentFileMutation,
    before: &str,
) -> Result<SubagentWorkspaceWriteApprovalDetails, SubagentFilePreparationError> {
    let (preview, truncated) = diff_preview(before, &effect.postimage.content);
    let operation = match effect.operation {
        SubagentFileMutationOperation::Edit => "edit",
        SubagentFileMutationOperation::Write => {
            if effect.expected_revision == "absent" {
                "create"
            } else {
                "replace"
            }
        }
    };
    let details = SubagentWorkspaceWriteApprovalDetails {
        kind: "subagent-workspace-write".to_owned(),
        operation: operation.to_owned(),
        child_label: approval_display_label(child_label, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT, "Subagent"),
        path: effect.relative_path.clone(),
        workspace_label: approval_display_label(
            &workspace.name,
            SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
            "Workspace",
        ),
        worktree_label: workspace.managed_worktree.as_ref().map(|mw| {
            approval_display_label(&mw.branch, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT, "Managed worktree")
        }),
        is_managed_worktree: workspace.managed_worktree.is_some(),
        pre_digest_prefix: if effect.expected_revision == "absent" {
            None
        } else {
            Some(effect.expected_revision[..SUBAGENT_WORKSPACE_WRITE_DIGEST_PREFIX_LENGTH].to_owned())
        },
        post_digest_prefix: effect.postimage.sha256[..SUBAGENT_WORKSPACE_WRITE_DIGEST_PREFIX_LENGTH].to_owned(),
        before_bytes: before.len(),
        after_bytes: effect.postimage.bytes,
        diff_preview: preview,
        diff_truncated: truncated,
        command_will_run: false,
        refuse_if_changed: true,
    };
    if !validate_write_approval_details(&details) {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    }
    Ok(details)
}

/// `createSubagentWorkspaceWriteTools`.
pub fn create_subagent_workspace_write_tools(
    implementer: bool,
) -> (Vec<WorkspaceWriteToolDescriptor>, Vec<SubagentWorkspaceWriteToolBindingV2>) {
    let write_params = aiden_json::json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "maxLength": SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT },
            "content": { "type": "string" }
        },
        "required": ["path", "content"],
        "additionalProperties": false
    });
    let edit_params = aiden_json::json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "maxLength": SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT },
            "old_string": { "type": "string" },
            "new_string": { "type": "string" }
        },
        "required": ["path", "old_string", "new_string"],
        "additionalProperties": false
    });
    let tools = vec![
        WorkspaceWriteToolDescriptor {
            name: SUBAGENT_WRITE_FILE_TOOL_NAME.to_owned(),
            label: "Write File".to_owned(),
            description: if implementer {
                "Create or replace one workspace-relative text file under this run's write grant. Every target is checked for drift."
            } else {
                "Create or replace one workspace-relative text file after exact attended approval. No command runs."
            }
            .to_owned(),
            parameters: write_params,
        },
        WorkspaceWriteToolDescriptor {
            name: SUBAGENT_EDIT_FILE_TOOL_NAME.to_owned(),
            label: "Edit File".to_owned(),
            description: if implementer {
                "Replace exactly one occurrence in one workspace-relative text file under this run's write grant. Every target is checked for drift."
            } else {
                "Replace exactly one occurrence in one workspace-relative text file after exact attended approval. No command runs."
            }
            .to_owned(),
            parameters: edit_params,
        },
    ];
    let bindings = vec![
        SubagentWorkspaceWriteToolBindingV2 {
            tool_name: SUBAGENT_WRITE_FILE_TOOL_NAME.to_owned(),
            operation: SubagentFileMutationOperation::Write,
        },
        SubagentWorkspaceWriteToolBindingV2 {
            tool_name: SUBAGENT_EDIT_FILE_TOOL_NAME.to_owned(),
            operation: SubagentFileMutationOperation::Edit,
        },
    ];
    (tools, bindings)
}

#[derive(Debug)]
enum MutationFailure {
    CommittedRecoveryKept,
    CommittedCleanupUnknown,
    Mutator(SubagentFileMutatorError),
    Preparation(SubagentFilePreparationError),
    Generic,
}

impl MutationFailure {
    fn message(&self) -> String {
        match self {
            Self::CommittedRecoveryKept => {
                "The approved workspace file change was committed, but its recovery cleanup could not be confirmed. A recovery artifact was preserved."
                    .to_owned()
            }
            Self::CommittedCleanupUnknown => {
                "The approved workspace file change was committed, but its recovery cleanup outcome is unknown."
                    .to_owned()
            }
            Self::Mutator(e) => e.message.clone(),
            Self::Preparation(e) => e.message.clone(),
            Self::Generic => "The requested workspace operation could not be completed safely.".to_owned(),
        }
    }
}

struct MutationLifecycle {
    admission: WorkspaceOperationAdmission,
    signal: CancellationToken,
    client: StdMutex<Option<Arc<SubagentFileMutatorClient>>>,
    settled: Arc<Notify>,
    settled_flag: AtomicBool,
    released: AtomicBool,
}

impl MutationLifecycle {
    fn is_settled(&self) -> bool {
        self.settled_flag.load(Ordering::SeqCst)
    }

    async fn wait_settled(&self) {
        while !self.is_settled() {
            let notified = self.settled.notified();
            if self.is_settled() {
                break;
            }
            notified.await;
        }
    }

    fn set_client(&self, client: Arc<SubagentFileMutatorClient>) {
        *self.client.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(client);
    }

    fn get_client(&self) -> Option<Arc<SubagentFileMutatorClient>> {
        self.client.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

struct PendingMutation {
    approval_id: String,
    expires_at: i64,
    tool_name: String,
    argument_digest: String,
    authority_digest: String,
    effect: PreparedSubagentFileMutation,
    client: Arc<SubagentFileMutatorClient>,
    lifecycle: Arc<MutationLifecycle>,
    signal: CancellationToken,
    line_changes: SubagentFileLineChanges,
}

struct BrokerMutableState {
    authorized: HashMap<String, PendingMutation>,
    reserved_tool_call_ids: HashSet<String>,
    lifecycles: HashMap<String, Arc<MutationLifecycle>>,
    shutting_down: bool,
}

/// `SubagentWorkspaceWriteApprovalGateV2` implementation.
pub struct SubagentWorkspaceWriteApprovalBrokerV2 {
    authority: SubagentAuthorityV2,
    child_id: String,
    child_label: String,
    workspace_root: String,
    grant_permission: GateAccess,
    run_grant: Option<Arc<SubagentRunGrantV2>>,
    registry: Arc<WorkspaceOperationRegistry>,
    bindings: HashMap<String, SubagentWorkspaceWriteToolBindingV2>,
    ledger: Arc<StdMutex<SubagentApprovalLedgerV2>>,
    current_authority: CurrentAuthorityFn,
    current_workspace: CurrentWorkspaceFn,
    validate_workspace: ValidateWorkspaceFn,
    request_approval: RequestApprovalFn,
    binary: Option<PathBuf>,
    test_hooks: Option<MutatorTestHooks>,
    run_signal: Option<CancellationToken>,
    now: ClockFn,
    state: StdMutex<BrokerMutableState>,
    shutdown_lock: AsyncMutex<()>,
}

fn bridge_cancellation_to_abort(token: &CancellationToken) -> AbortSignal {
    let abort = AbortSignal::new();
    if token.is_cancelled() {
        abort.abort();
    } else {
        let abort_clone = abort.clone();
        let tok = token.clone();
        tokio::spawn(async move {
            tok.cancelled().await;
            abort_clone.abort();
        });
    }
    abort
}

fn combine_tokens(tokens: &[Option<&CancellationToken>]) -> CancellationToken {
    let combined = CancellationToken::new();
    for tok in tokens.iter().flatten() {
        if tok.is_cancelled() {
            combined.cancel();
            return combined;
        }
        let child = combined.clone();
        let src = (*tok).clone();
        tokio::spawn(async move {
            tokio::select! {
                () = src.cancelled() => child.cancel(),
                () = child.cancelled() => {}
            }
        });
    }
    combined
}

impl SubagentWorkspaceWriteApprovalBrokerV2 {
    /// `createSubagentWorkspaceWriteApprovalBrokerV2`.
    pub fn new(input: SubagentWorkspaceWriteApprovalBrokerV2Input) -> Result<Self, String> {
        let clock_fn: ClockFn = input.now.unwrap_or_else(|| {
            let clock = SystemClock::new();
            Arc::new(move || clock.now_ms())
        });
        let parent_perm = input.parent_permission.unwrap_or(input.workspace.permission);
        let grant_permission =
            if input.workspace.permission == WorkspacePermission::Full && parent_perm == WorkspacePermission::Full {
                GateAccess::Full
            } else {
                GateAccess::Ask
            };
        let run_grant = if let Some(pre) = input.pre_granted_run_grant {
            Some(pre)
        } else if input.implementer_run_grant {
            let run_abort = input.run_signal.as_ref().map(bridge_cancellation_to_abort);
            Some(Arc::new(SubagentRunGrantV2::with_clock(
                &input.authority,
                grant_permission,
                run_abort,
                Arc::clone(&clock_fn),
            )))
        } else {
            None
        };
        let registry = input.registry.unwrap_or_else(|| Arc::new(WorkspaceOperationRegistry::new()));
        let mut bindings = HashMap::new();
        for b in &input.bindings {
            bindings.insert(b.tool_name.clone(), b.clone());
        }
        let valid_execution = input.authority.execution == SubagentExecutionModeV2::Foreground
            || (input.authority.execution == SubagentExecutionModeV2::Background
                && input.authority.depth == 1
                && input.authority.parent_run_id.is_none());
        let bad_binding = input.bindings.iter().any(|b| {
            (b.tool_name == SUBAGENT_WRITE_FILE_TOOL_NAME && b.operation != SubagentFileMutationOperation::Write)
                || (b.tool_name == SUBAGENT_EDIT_FILE_TOOL_NAME && b.operation != SubagentFileMutationOperation::Edit)
        });
        if !valid_execution
            || !input.authority.capabilities.workspace_write
            || !matches!(input.workspace.permission, WorkspacePermission::Ask | WorkspacePermission::Full)
            || input.workspace.folder_path.as_deref() != Some(input.workspace_root.as_str())
            || subagent_workspace_revision_v2(&input.workspace) != input.authority.workspace_revision
            || bindings.len() != input.bindings.len()
            || bad_binding
        {
            return Err("Subagent workspace-write authority is unavailable.".to_owned());
        }
        Ok(Self {
            authority: input.authority,
            child_id: input.child_id,
            child_label: input.child_label,
            workspace_root: input.workspace_root,
            grant_permission,
            run_grant,
            registry,
            bindings,
            ledger: input.ledger,
            current_authority: input.current_authority,
            current_workspace: input.current_workspace,
            validate_workspace: input.validate_workspace,
            request_approval: input.request_approval,
            binary: input.binary,
            test_hooks: input.test_hooks,
            run_signal: input.run_signal,
            now: clock_fn,
            state: StdMutex::new(BrokerMutableState {
                authorized: HashMap::new(),
                reserved_tool_call_ids: HashSet::new(),
                lifecycles: HashMap::new(),
                shutting_down: false,
            }),
            shutdown_lock: AsyncMutex::new(()),
        })
    }

    fn release_lifecycle(&self, tool_call_id: &str, lifecycle: &Arc<MutationLifecycle>) {
        if lifecycle.released.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.lifecycles.get(tool_call_id).is_some_and(|l| Arc::ptr_eq(l, lifecycle)) {
                st.lifecycles.remove(tool_call_id);
            }
            st.reserved_tool_call_ids.remove(tool_call_id);
        }
        lifecycle.admission.release();
        lifecycle.settled_flag.store(true, Ordering::SeqCst);
        lifecycle.settled.notify_waiters();
    }

    fn admit_lifecycle(&self, tool_call_id: &str, caller_signal: Option<&CancellationToken>) -> Arc<MutationLifecycle> {
        let admission = self.registry.admit(&self.authority.workspace_id);
        let admission_token = admission.token();
        let signal = combine_tokens(&[caller_signal, self.run_signal.as_ref(), Some(&admission_token)]);
        let lifecycle = Arc::new(MutationLifecycle {
            admission,
            signal,
            client: StdMutex::new(None),
            settled: Arc::new(Notify::new()),
            settled_flag: AtomicBool::new(false),
            released: AtomicBool::new(false),
        });
        let shutting_down = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.lifecycles.insert(tool_call_id.to_owned(), Arc::clone(&lifecycle));
            st.shutting_down
        };
        if shutting_down {
            lifecycle.admission.cancel();
        }
        lifecycle
    }

    fn live_authority(&self) -> Result<SubagentAuthorityV2, String> {
        let current = (self.current_authority)(&self.authority.run_id);
        let Some(curr) = current else {
            return Err("Subagent workspace-write authority expired or was revoked.".to_owned());
        };
        if !same_subagent_authority_binding_v2(&self.authority, Some(&curr))
            || curr.expires_at <= (self.now)()
            || !curr.capabilities.workspace_write
        {
            return Err("Subagent workspace-write authority expired or was revoked.".to_owned());
        }
        Ok(curr)
    }

    async fn live_workspace(
        &self,
        signal: &CancellationToken,
    ) -> Result<WorkspaceRecord, SubagentFilePreparationError> {
        if signal.is_cancelled() {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Cancelled));
        }
        let workspace = (self.current_workspace)(self.authority.workspace_id.clone()).await;
        let Some(ws) = workspace else {
            return Err(SubagentFilePreparationError::new(if signal.is_cancelled() {
                SubagentFilePreparationFailure::Cancelled
            } else {
                SubagentFilePreparationFailure::Conflict
            }));
        };
        if signal.is_cancelled()
            || ws.folder_path.as_deref() != Some(self.workspace_root.as_str())
            || !matches!(ws.permission, WorkspacePermission::Ask | WorkspacePermission::Full)
            || subagent_workspace_revision_v2(&ws) != self.authority.workspace_revision
        {
            return Err(SubagentFilePreparationError::new(if signal.is_cancelled() {
                SubagentFilePreparationFailure::Cancelled
            } else {
                SubagentFilePreparationFailure::Conflict
            }));
        }
        (self.validate_workspace)(ws.clone())
            .await
            .map_err(|_| SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict))?;
        if signal.is_cancelled() {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Cancelled));
        }
        Ok(ws)
    }

    #[allow(clippy::too_many_arguments)]
    fn ledger_input(
        &self,
        authority: &SubagentAuthorityV2,
        expires_at: i64,
        arg_digest: &str,
        auth_digest: &str,
        effect: &PreparedSubagentFileMutation,
        tool_call_id: &str,
        tool_name: &str,
    ) -> PrepareSubagentApprovalV2Input {
        let mut args_obj = Object::new();
        args_obj.insert("originalArgumentDigest", Value::from(arg_digest));
        args_obj.insert("effectDigest", Value::from(effect.effect_digest.as_str()));
        args_obj.insert("workspaceRevision", Value::from(authority.workspace_revision.as_str()));
        args_obj.insert("authorityDigest", Value::from(auth_digest));
        PrepareSubagentApprovalV2Input {
            tree_root_id: authority.tree_root_id.clone(),
            run_id: authority.run_id.clone(),
            child_id: self.child_id.clone(),
            chat_id: authority.chat_id.clone(),
            workspace_id: authority.workspace_id.clone(),
            owner_document_id: authority.owner_document_id.clone(),
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            authority_revision: authority.authority_revision,
            arguments: Value::Object(args_obj),
            expires_at,
        }
    }

    async fn cleanup_pending(&self, tool_call_id: &str, pending: PendingMutation) {
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.authorized.remove(tool_call_id);
        }
        if !pending.approval_id.is_empty() {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            ledger.deny(&pending.approval_id, &self.authority.owner_document_id);
        }
        pending.client.close(None).await.ok();
        self.release_lifecycle(tool_call_id, &pending.lifecycle);
    }

    /// `beforeToolCall`.
    pub async fn before_tool_call(
        &self,
        context: WorkspaceWriteBeforeToolCallContext,
        caller_signal: Option<&CancellationToken>,
    ) -> Option<BeforeToolCallBlock> {
        let binding = self.bindings.get(&context.tool_name)?.clone();
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.shutting_down {
                return Some(blocked("This subagent workspace-write broker is shutting down."));
            }
            if st.reserved_tool_call_ids.contains(&context.tool_call_id) {
                return Some(blocked("This subagent workspace-write call was already prepared."));
            }
            st.reserved_tool_call_ids.insert(context.tool_call_id.clone());
        }
        let args = match parse_arguments(&binding.tool_name, &context.args) {
            Ok(a) => a,
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .reserved_tool_call_ids
                    .remove(&context.tool_call_id);
                return Some(blocked("This subagent workspace-write request is invalid or no longer authorized."));
            }
        };
        if self.live_authority().is_err() {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reserved_tool_call_ids
                .remove(&context.tool_call_id);
            return Some(blocked("This subagent workspace-write request is invalid or no longer authorized."));
        }
        let joined_root = Path::new(&self.workspace_root).join(args.path()).to_string_lossy().into_owned();
        if is_protected_agent_config_path(args.path()) || is_protected_agent_config_path(&joined_root) {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reserved_tool_call_ids
                .remove(&context.tool_call_id);
            return Some(blocked(PROTECTED_AGENT_CONFIG_WRITE_MESSAGE));
        }

        let lifecycle = self.admit_lifecycle(&context.tool_call_id, caller_signal);
        let signal = lifecycle.signal.clone();
        let mut client_opt: Option<Arc<SubagentFileMutatorClient>> = None;
        let mut retained = false;

        let outcome: Result<Option<BeforeToolCallBlock>, MutationFailure> = async {
            let workspace = self.live_workspace(&signal).await.map_err(MutationFailure::Preparation)?;
            let root: SubagentWorkspaceRootIdentity = pin_subagent_workspace_root(&self.workspace_root, Some(&signal))
                .map_err(MutationFailure::Preparation)?;
            let canonical_joined = Path::new(&root.canonical_path).join(args.path()).to_string_lossy().into_owned();
            if is_protected_agent_config_path(&canonical_joined) {
                return Ok(Some(blocked(PROTECTED_AGENT_CONFIG_WRITE_MESSAGE)));
            }
            let client = Arc::new(
                SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
                    workspace_root: root,
                    binary: self.binary.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    request_timeout_ms: None,
                    effectful_request_timeout_ms: None,
                    hooks: self.test_hooks.clone(),
                    spawner: None,
                })
                .map_err(MutationFailure::Mutator)?,
            );
            lifecycle.set_client(Arc::clone(&client));
            client_opt = Some(Arc::clone(&client));

            let preparer = SubagentFileMutationPreparer::new(None);
            let effect_id = preparer.create_effect_id().map_err(MutationFailure::Preparation)?;
            let inspection =
                client.inspect(&effect_id, args.path(), Some(&signal)).await.map_err(MutationFailure::Mutator)?;
            let effect = match (&binding.operation, &args) {
                (SubagentFileMutationOperation::Write, MutationArguments::Write { content, .. }) => {
                    preparer.prepare_write(&inspection, content).map_err(MutationFailure::Preparation)?
                }
                (SubagentFileMutationOperation::Edit, MutationArguments::Edit { old_string, new_string, .. }) => {
                    preparer.prepare_edit(&inspection, old_string, new_string).map_err(MutationFailure::Preparation)?
                }
                _ => {
                    return Err(MutationFailure::Preparation(SubagentFilePreparationError::new(
                        SubagentFilePreparationFailure::InvalidInput,
                    )));
                }
            };
            client.prepare(effect.clone(), Some(&signal)).await.map_err(MutationFailure::Mutator)?;
            let authority = self.live_authority().map_err(|_| MutationFailure::Generic)?;
            let approval_window_ms = if authority.execution == SubagentExecutionModeV2::Background {
                SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS
            } else {
                SUBAGENT_WORKSPACE_WRITE_APPROVAL_WINDOW_MS
            };
            let expires_at = authority.expires_at.min((self.now)() + approval_window_ms);
            let before_str = inspection.current_content.as_deref().unwrap_or("");
            let (additions, deletions) = line_change_counts(before_str, &effect.postimage.content);
            let arg_digest = argument_digest(&binding.tool_name, &args);
            let auth_digest = subagent_authority_digest_v2(&authority);

            let mut pending = PendingMutation {
                approval_id: String::new(),
                expires_at,
                tool_name: binding.tool_name.clone(),
                argument_digest: arg_digest.clone(),
                authority_digest: auth_digest.clone(),
                effect: effect.clone(),
                client: Arc::clone(&client),
                lifecycle: Arc::clone(&lifecycle),
                signal: signal.clone(),
                line_changes: SubagentFileLineChanges {
                    kind: "file_line_changes".to_owned(),
                    version: 1,
                    additions,
                    deletions,
                },
            };

            let prepare_input = self.ledger_input(
                &authority,
                pending.expires_at,
                &pending.argument_digest,
                &pending.authority_digest,
                &pending.effect,
                &context.tool_call_id,
                &binding.tool_name,
            );
            let (approval_id, _) = {
                let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                ledger.prepare(&prepare_input).map_err(|_| MutationFailure::Generic)?
            };
            pending.approval_id = approval_id;

            let details = match build_approval_details(&self.child_label, &workspace, &effect, before_str) {
                Ok(d) => d,
                Err(e) => {
                    self.cleanup_pending(&context.tool_call_id, pending).await;
                    return Err(MutationFailure::Preparation(e));
                }
            };

            let allowed = if let Some(ref run_grant) = self.run_grant {
                let grant_details = SubagentRunGrantApprovalDetails {
                    kind: "subagent-run-grant".to_owned(),
                    lane: "write".to_owned(),
                    run_id: authority.run_id.clone(),
                    child_label: details.child_label.clone(),
                    workspace_label: details.workspace_label.clone(),
                    worktree_label: details.worktree_label.clone(),
                    is_managed_worktree: details.is_managed_worktree,
                    workspace_revision_prefix: authority.workspace_revision
                        [..12.min(authority.workspace_revision.len())]
                        .to_owned(),
                    full_host_access: false,
                    no_rollback: false,
                };
                if !validate_run_grant_details(&grant_details) {
                    self.cleanup_pending(&context.tool_call_id, pending).await;
                    return Err(MutationFailure::Preparation(SubagentFilePreparationError::new(
                        SubagentFilePreparationFailure::InvalidInput,
                    )));
                }
                let descriptor = WorkspaceWriteApprovalDescriptor {
                    stream_id: authority.generation_id.clone(),
                    tool_call_id: context.tool_call_id.clone(),
                    tool_name: context.tool_name.clone(),
                    summary: format!("Allow writes for this subagent run: {}", self.child_label),
                    details: WorkspaceWriteApprovalDetails::RunGrant(grant_details),
                };
                let req_fn = Arc::clone(&self.request_approval);
                let sig = signal.clone();
                let owner_doc = authority.owner_document_id.clone();
                run_grant.ensure(&authority, self.grant_permission, move || req_fn(descriptor, sig, owner_doc)).await
            } else {
                let path_json =
                    serde_json::to_string(&details.path).unwrap_or_else(|_| format!("\"{}\"", details.path));
                let ws_json = serde_json::to_string(&details.workspace_label)
                    .unwrap_or_else(|_| format!("\"{}\"", details.workspace_label));
                let summary = format!("{} {} in {}", details.operation, path_json, ws_json);
                let descriptor = WorkspaceWriteApprovalDescriptor {
                    stream_id: authority.generation_id.clone(),
                    tool_call_id: context.tool_call_id.clone(),
                    tool_name: context.tool_name.clone(),
                    summary,
                    details: WorkspaceWriteApprovalDetails::Exact(details),
                };
                match (self.request_approval)(descriptor, signal.clone(), authority.owner_document_id.clone()).await {
                    Ok(v) => v,
                    Err(_) => {
                        self.cleanup_pending(&context.tool_call_id, pending).await;
                        return Err(MutationFailure::Generic);
                    }
                }
            };

            if !allowed || signal.is_cancelled() {
                self.cleanup_pending(&context.tool_call_id, pending).await;
                return Ok(Some(blocked(if signal.is_cancelled() {
                    "This subagent workspace-write operation was cancelled."
                } else {
                    "The user denied this subagent workspace-write operation."
                })));
            }

            let current_authority = match self.live_authority() {
                Ok(a) => a,
                Err(_) => {
                    self.cleanup_pending(&context.tool_call_id, pending).await;
                    return Err(MutationFailure::Generic);
                }
            };
            if let Err(e) = self.live_workspace(&signal).await {
                self.cleanup_pending(&context.tool_call_id, pending).await;
                return Err(MutationFailure::Preparation(e));
            }
            let current_ledger_in = self.ledger_input(
                &current_authority,
                pending.expires_at,
                &pending.argument_digest,
                &pending.authority_digest,
                &pending.effect,
                &context.tool_call_id,
                &binding.tool_name,
            );
            let authorized_ok = subagent_authority_digest_v2(&current_authority) == pending.authority_digest && {
                let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                ledger.authorize(&pending.approval_id, &current_authority.owner_document_id, &current_ledger_in)
            };
            if !authorized_ok {
                self.cleanup_pending(&context.tool_call_id, pending).await;
                return Ok(Some(blocked("This subagent workspace-write approval expired or changed.")));
            }
            {
                let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                st.authorized.insert(context.tool_call_id.clone(), pending);
            }
            retained = true;
            Ok(None)
        }
        .await;

        let result = match outcome {
            Ok(block_opt) => block_opt,
            Err(failure) => {
                if !retained && let Some(c) = client_opt {
                    c.close(None).await.ok();
                }
                Some(blocked(failure.message()))
            }
        };

        if !retained {
            self.release_lifecycle(&context.tool_call_id, &lifecycle);
        }
        result
    }

    /// `execute`.
    pub async fn execute(&self, input: WorkspaceWriteExecuteInput) -> Result<WorkspaceWriteToolResult, String> {
        let pending = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.authorized.remove(&input.tool_call_id)
        };
        let Some(pending) = pending else {
            return Err("This subagent workspace-write call has no live one-shot approval.".to_owned());
        };

        let result: Result<WorkspaceWriteToolResult, MutationFailure> = async {
            if pending.tool_name != input.tool_name {
                return Err(MutationFailure::Preparation(SubagentFilePreparationError::new(
                    SubagentFilePreparationFailure::Conflict,
                )));
            }
            let args = parse_arguments(&pending.tool_name, &input.arguments).map_err(MutationFailure::Preparation)?;
            let authority = self.live_authority().map_err(|_| MutationFailure::Generic)?;
            self.live_workspace(&pending.signal).await.map_err(MutationFailure::Preparation)?;

            let current_ledger_in = self.ledger_input(
                &authority,
                pending.expires_at,
                &pending.argument_digest,
                &pending.authority_digest,
                &pending.effect,
                &input.tool_call_id,
                &input.tool_name,
            );
            let run_grant_ok = self.run_grant.as_ref().is_none_or(|rg| rg.valid(&authority, self.grant_permission));
            let consumed = !pending.signal.is_cancelled()
                && argument_digest(&input.tool_name, &args) == pending.argument_digest
                && subagent_authority_digest_v2(&authority) == pending.authority_digest
                && run_grant_ok
                && {
                    let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    ledger.consume(&pending.approval_id, &current_ledger_in)
                };
            if !consumed {
                return Err(MutationFailure::Preparation(SubagentFilePreparationError::new(
                    if pending.signal.is_cancelled() {
                        SubagentFilePreparationFailure::Cancelled
                    } else {
                        SubagentFilePreparationFailure::Conflict
                    },
                )));
            }

            let commit_signal = match input.signal.as_ref() {
                Some(sig) => combine_tokens(&[Some(&pending.signal), Some(sig)]),
                None => pending.signal.clone(),
            };
            let outcome =
                commit_subagent_file_mutation(pending.client.as_ref(), &pending.effect.effect_id, Some(&commit_signal))
                    .await;
            match outcome {
                SubagentFileMutationOutcome::Committed => Ok(WorkspaceWriteToolResult {
                    text: "The approved workspace file change was committed.".to_owned(),
                    details: Some(pending.line_changes.clone()),
                }),
                SubagentFileMutationOutcome::NotCommitted(error) | SubagentFileMutationOutcome::Unknown(error) => {
                    Err(MutationFailure::Mutator(error))
                }
                SubagentFileMutationOutcome::RecoveryKept => Err(MutationFailure::CommittedRecoveryKept),
                SubagentFileMutationOutcome::CleanupUnknown => Err(MutationFailure::CommittedCleanupUnknown),
            }
        }
        .await;

        {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            ledger.deny(&pending.approval_id, &self.authority.owner_document_id);
        }
        pending.client.close(None).await.ok();
        self.release_lifecycle(&input.tool_call_id, &pending.lifecycle);

        result.map_err(|f| f.message())
    }

    /// `shutdown`.
    pub async fn shutdown(&self) {
        let _guard = self.shutdown_lock.lock().await;
        if let Some(ref rg) = self.run_grant {
            rg.revoke();
        }
        let (active_lifecycles, pending_approvals): (Vec<(String, Arc<MutationLifecycle>)>, Vec<String>) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.shutting_down = true;
            let active = st.lifecycles.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect();
            let approvals = st.authorized.drain().map(|(_, p)| p.approval_id).collect();
            (active, approvals)
        };
        for (_, lc) in &active_lifecycles {
            lc.admission.cancel();
        }
        {
            let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for approval_id in pending_approvals {
                if !approval_id.is_empty() {
                    ledger.deny(&approval_id, &self.authority.owner_document_id);
                }
            }
        }
        for (_, lc) in &active_lifecycles {
            if let Some(client) = lc.get_client() {
                client.close(None).await.ok();
            }
        }
        for (id, lc) in &active_lifecycles {
            self.release_lifecycle(id, lc);
        }
        for (_, lc) in &active_lifecycles {
            lc.wait_settled().await;
        }
    }
}
