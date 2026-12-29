//! Per-subagent managed Git worktrees (1:1 port of
//! `main/services/subagents/subagent-worktree-manager.ts` `createSubagentWorktreeManager`).
//!
//! Reuses Aiden's managed worktree creation ([`ManagedWorktreeGit::create_worktree`]),
//! `.worktreeinclude` provisioning, `(dev, ino)` + ownership-token admission
//! ([`assert_managed_worktree_admission`]), safe clean-only auto-removal (`force: false`), dirty
//! retention across quit, explicit confirmed Discard, and chat-deletion tombstones for startup
//! recovery. The registry is `<registry dir>/subagent-worktrees.json`, written atomically.
//!
//! Every mutation is serialized (TS `mutationTail`); Git work runs on the blocking pool.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use aiden_git::{GitService, ManagedWorktreeDeletionLifecycle};
use aiden_subagents::management_v2::parse_subagent_worktree_summary;
use aiden_subagents::safe_text::{
    collapse_subagent_text_to_single_line, is_safe_subagent_identifier, sanitize_subagent_snapshot_text,
};
use aiden_subagents::wire::{SubagentWorktreeDisposition, SubagentWorktreeSummary};
use aiden_worktrees::{
    CreateWorktreeOptions, GitCreatedWorktree, ManagedWorktree, ManagedWorktreeGit, WorktreeProvisionerDependencies,
    assert_managed_worktree_admission, check_worktree_allocation, provision_worktree_included_files,
    try_check_create_capacity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::workflow::lanes_executor::{AllocatedLaneWorktree, WorkflowLaneWorktreeManager};

/// `REGISTRY_FILE_NAME`.
pub const SUBAGENT_WORKTREE_REGISTRY_FILE_NAME: &str = "subagent-worktrees.json";
/// `MAX_SUBAGENT_WORKTREE_BRANCH_CHARS`.
pub const MAX_SUBAGENT_WORKTREE_BRANCH_CHARS: usize = 120;
/// `MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS`.
pub const MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS: usize = 160;
/// `MAX_SUBAGENT_WORKTREE_SUMMARY_FILES`.
pub const MAX_SUBAGENT_WORKTREE_SUMMARY_FILES: usize = 50;
/// `readWorktreeDiff` `MAX_DIFF_CHARS`.
pub const MAX_SUBAGENT_WORKTREE_DIFF_CHARS: usize = 64_000;
const GIT_SUMMARY_MAX_BUFFER: usize = 2 * 1024 * 1024;
const GIT_SUMMARY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const SAFE_GIT_INSPECT_CONFIG: [&str; 4] = ["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"];

/// `SubagentWorktreeIsolationDecisionInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentWorktreeIsolationInput {
    pub execution: aiden_subagents::wire::SubagentExecutionModeV2,
    pub role: aiden_subagents::wire::SubagentRole,
    pub workspace_write: bool,
    pub shell: bool,
    pub batch_concurrent_writers: usize,
    pub requested_mode: Option<aiden_subagents::contracts::SubagentWorktreeModeRequest>,
    pub is_git_repo: bool,
    pub worktree_enabled: bool,
}

/// `SubagentWorktreeIsolationDecision.mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentWorktreeIsolationMode {
    Isolated,
    Shared,
}

/// `SubagentWorktreeIsolationDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorktreeIsolationDecision {
    pub mode: SubagentWorktreeIsolationMode,
    pub warning: Option<String>,
}

/// `decideSubagentWorktreeIsolation`: the owner-locked D4 auto-isolation policy. Background
/// writers (`workspaceWrite || shell || role === "implementer"`) auto-isolate in Git repos unless
/// `mode: "none"`; any batch with 2+ concurrent writers auto-isolates; a single foreground writer
/// stays in the checkout unless `mode: "isolated"`; non-Git folders share with a warning. Fails
/// (TS throws) only when isolation is requested while the feature is disabled.
pub fn decide_subagent_worktree_isolation(
    input: SubagentWorktreeIsolationInput,
) -> Result<SubagentWorktreeIsolationDecision, String> {
    use aiden_subagents::contracts::SubagentWorktreeModeRequest as M;
    let shared = |warning: Option<&str>| SubagentWorktreeIsolationDecision {
        mode: SubagentWorktreeIsolationMode::Shared,
        warning: warning.map(str::to_owned),
    };
    let isolated =
        || SubagentWorktreeIsolationDecision { mode: SubagentWorktreeIsolationMode::Isolated, warning: None };
    let requested = input.requested_mode.unwrap_or(M::Auto);
    if !input.worktree_enabled {
        if requested == M::Isolated {
            return Err("Subagent worktree isolation is disabled.".to_owned());
        }
        return Ok(shared(None));
    }
    let is_writer =
        input.workspace_write || input.shell || input.role == aiden_subagents::wire::SubagentRole::Implementer;
    let concurrent = input.batch_concurrent_writers;
    match requested {
        M::None => Ok(shared(
            (is_writer && concurrent >= 2)
                .then_some("Multiple subagents are writing to the same checkout without worktree isolation."),
        )),
        M::Isolated if input.is_git_repo => Ok(isolated()),
        M::Isolated => Ok(shared(Some(
            "This folder is not a Git repository; subagent worktree isolation is unavailable and this run will use the shared checkout.",
        ))),
        M::Auto => {
            if !is_writer {
                return Ok(shared(None));
            }
            let should_isolate =
                input.execution == aiden_subagents::wire::SubagentExecutionModeV2::Background || concurrent >= 2;
            if !should_isolate {
                return Ok(shared(None));
            }
            if input.is_git_repo {
                return Ok(isolated());
            }
            Ok(shared(Some(if concurrent >= 2 {
                "This folder is not a Git repository; concurrent writing subagents will share the same checkout."
            } else {
                "This folder is not a Git repository; background subagent writes will share the current checkout."
            })))
        }
    }
}

/// The foreground persistence `prepareRun` inputs that decide one run's D4 isolation.
#[derive(Debug, Clone)]
pub struct ForegroundWorktreeRequest {
    pub run_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    /// The chat workspace's folder (`input.workspace.folderPath`).
    pub workspace_folder: Option<PathBuf>,
    pub role: aiden_subagents::wire::SubagentRole,
    /// TS `value.requestedCapabilities` (`None` = the read-only default).
    pub requested_capabilities: Option<aiden_subagents::contracts::SubagentRequestedCapabilities>,
    pub requested_mode: Option<aiden_subagents::contracts::SubagentWorktreeModeRequest>,
    pub batch_concurrent_writers: usize,
    /// A nested run (`value.parentAuthority`) inherits its parent's workspace.
    pub nested: bool,
    /// TS `input.worktreeEnabled` (`subagentWorktreeEnabled()`).
    pub worktree_enabled: bool,
}

/// The foreground run's isolation outcome: its allocated worktree and/or the fallback warning.
pub struct PreparedForegroundWorktree {
    pub allocation: Option<SubagentWorktreeAllocation>,
    pub warning: Option<String>,
}

/// TS foreground persistence `prepareRun`: for a top-level run, probes Git only when isolation
/// could apply (`mode: "isolated"`, or a writer in a batch of 2+ writers without `mode: "none"`),
/// decides D4 isolation (`execution: "foreground"`), and allocates the managed worktree.
pub async fn prepare_foreground_worktree(
    manager: &SubagentWorktreeManager,
    request: &ForegroundWorktreeRequest,
) -> Result<PreparedForegroundWorktree, String> {
    use aiden_subagents::contracts::SubagentWorktreeModeRequest as M;
    if request.nested {
        return Ok(PreparedForegroundWorktree { allocation: None, warning: None });
    }
    let caps = request.requested_capabilities.as_ref();
    let workspace_write = caps.is_some_and(|c| c.workspace_write);
    let shell = caps.is_some_and(|c| c.shell == Some(true));
    let is_writer = workspace_write || shell || request.role == aiden_subagents::wire::SubagentRole::Implementer;
    let batch_concurrent_writers = request.batch_concurrent_writers.max(1);
    let needs_git_probe = request.workspace_folder.is_some()
        && (request.requested_mode == Some(M::Isolated)
            || (is_writer && batch_concurrent_writers >= 2 && request.requested_mode != Some(M::None)));
    let is_git_repo = match request.workspace_folder.as_deref() {
        Some(folder) if needs_git_probe => manager.is_git_repository(folder).await,
        _ => false,
    };
    let isolation = decide_subagent_worktree_isolation(SubagentWorktreeIsolationInput {
        execution: aiden_subagents::wire::SubagentExecutionModeV2::Foreground,
        role: request.role,
        workspace_write,
        shell,
        batch_concurrent_writers,
        requested_mode: request.requested_mode,
        is_git_repo,
        worktree_enabled: request.worktree_enabled,
    })?;
    if isolation.mode != SubagentWorktreeIsolationMode::Isolated {
        return Ok(PreparedForegroundWorktree { allocation: None, warning: isolation.warning });
    }
    let folder =
        request.workspace_folder.as_deref().ok_or_else(|| "Subagent worktree management is unavailable.".to_owned())?;
    let allocation = manager.allocate_for_run(&request.run_id, &request.chat_id, &request.workspace_id, folder).await?;
    Ok(PreparedForegroundWorktree { allocation: Some(allocation), warning: isolation.warning })
}

/// Receives a foreground run's latest worktree summary (`Some` when finalized) or `None` when
/// the pre-launch allocation was rolled back.
pub type ForegroundWorktreeSummaryFn = Arc<dyn Fn(Option<SubagentWorktreeSummary>) + Send + Sync>;

/// Hands an allocated foreground worktree to its prepared run (TS `prepareRun` result):
/// `workspaceRoot`, `hasAllocatedWorktree`, `worktreeSummary`; `complete` finalizes it
/// (`finalizeWorktree`), `abortPreparation` rolls it back (`rollbackPreLaunch`), and
/// `markDetached` hands finalization to the background runtime.
pub fn attach_foreground_worktree(
    prepared: &mut aiden_subagents::supervisor::PreparedSubagentRunV2,
    manager: &SubagentWorktreeManager,
    run_id: &str,
    allocation: SubagentWorktreeAllocation,
    on_summary: ForegroundWorktreeSummaryFn,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    prepared.workspace_root = Some(allocation.worktree_root.to_string_lossy().into_owned());
    prepared.has_allocated_worktree = true;
    prepared.worktree_summary = Some(allocation.summary);
    // Ownership of the allocation: cleared by whichever of settle / rollback / detach runs first.
    let owned = Arc::new(AtomicBool::new(true));
    let detach_owned = Arc::clone(&owned);
    prepared.mark_detached = Some(Arc::new(move || detach_owned.store(false, Ordering::SeqCst)));
    let (settle_manager, settle_owned, settle_run, settle_summary) =
        (manager.clone(), Arc::clone(&owned), run_id.to_owned(), Arc::clone(&on_summary));
    prepared.settle_worktree = Some(Arc::new(move || {
        let (manager, owned, run_id, on_summary) =
            (settle_manager.clone(), Arc::clone(&settle_owned), settle_run.clone(), Arc::clone(&settle_summary));
        Box::pin(async move {
            if !owned.swap(false, Ordering::SeqCst) {
                return;
            }
            if let Ok(Some(summary)) = manager.finalize_worktree(&run_id).await {
                on_summary(Some(summary));
            }
        })
    }));
    let (rollback_manager, rollback_run) = (manager.clone(), run_id.to_owned());
    prepared.rollback_worktree = Some(Arc::new(move || {
        let (manager, owned, run_id, on_summary) =
            (rollback_manager.clone(), Arc::clone(&owned), rollback_run.clone(), Arc::clone(&on_summary));
        Box::pin(async move {
            if !owned.swap(false, Ordering::SeqCst) {
                return;
            }
            on_summary(None);
            drop(manager.rollback_pre_launch(&run_id).await);
        })
    }));
}

/// `safeSubagentWorktreeBranch`: a flag-safe, bounded branch name for one subagent worktree.
pub fn safe_subagent_worktree_branch(run_id: &str) -> Result<String, String> {
    if !is_safe_subagent_identifier(run_id) {
        return Err("Invalid subagent run identifier for worktree branch.".to_owned());
    }
    let mut slug = String::new();
    let mut in_run = false;
    for ch in run_id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            slug.push(ch);
            in_run = false;
        } else if !in_run {
            slug.push('-');
            in_run = true;
        }
    }
    // `.replace(/\.{2,}/gu, "-")`
    let mut collapsed = String::with_capacity(slug.len());
    let chars: Vec<char> = slug.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '.' && chars.get(index + 1) == Some(&'.') {
            while index < chars.len() && chars[index] == '.' {
                index += 1;
            }
            collapsed.push('-');
        } else {
            collapsed.push(chars[index]);
            index += 1;
        }
    }
    let trimmed: String = collapsed.trim_matches(|c| matches!(c, '-' | '.' | '/')).chars().take(80).collect();
    if trimmed.is_empty() {
        return Err("Could not construct a safe subagent worktree branch name.".to_owned());
    }
    let branch = format!("aiden/subagent-{trimmed}");
    if branch.len() > MAX_SUBAGENT_WORKTREE_BRANCH_CHARS
        || branch.starts_with('-')
        || branch.contains("..")
        || branch.contains("@{")
    {
        return Err("Invalid subagent worktree branch name.".to_owned());
    }
    Ok(branch)
}

/// The persisted `managedWorktree` (TS `ManagedWorktree`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentManagedWorktree {
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub created_from_head: String,
    pub worktree_git_dir: PathBuf,
    pub ownership_token: String,
    pub worktree_device: u64,
    pub worktree_inode: u64,
}

impl SubagentManagedWorktree {
    /// The worktree as a helper's workspace states it (`{...workspace, managedWorktree}`).
    #[must_use]
    pub fn info(&self) -> crate::file_mutation::workspace_write::ManagedWorktreeInfo {
        crate::file_mutation::workspace_write::ManagedWorktreeInfo {
            repository_path: self.repository_path.to_string_lossy().into_owned(),
            worktree_path: self.worktree_path.to_string_lossy().into_owned(),
            branch: self.branch.clone(),
            worktree_git_dir: Some(self.worktree_git_dir.to_string_lossy().into_owned()),
            ownership_token: Some(self.ownership_token.clone()),
            worktree_device: Some(self.worktree_device.to_string()),
            worktree_inode: Some(self.worktree_inode.to_string()),
            created_from_head: self.created_from_head.clone(),
        }
    }

    fn admission(&self) -> ManagedWorktree {
        ManagedWorktree {
            repository_path: self.repository_path.clone(),
            worktree_path: self.worktree_path.clone(),
            branch: self.branch.clone(),
            worktree_git_dir: self.worktree_git_dir.clone(),
            ownership_token: self.ownership_token.clone(),
            worktree_device: i64::try_from(self.worktree_device).unwrap_or(-1),
            worktree_inode: i64::try_from(self.worktree_inode).unwrap_or(-1),
            created_from_head: self.created_from_head.clone(),
        }
    }
}

/// `SubagentWorktreeRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorktreeRecord {
    pub version: u8,
    pub run_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub managed_worktree: SubagentManagedWorktree,
    pub base_commit_sha: String,
    pub created_at: i64,
    pub disposition: SubagentWorktreeDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioned_ignored: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_tombstone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SubagentWorktreeSummary>,
}

impl SubagentWorktreeRecord {
    fn provisioned(&self) -> Vec<String> {
        self.provisioned_ignored.clone().unwrap_or_default()
    }
}

/// `SubagentWorktreeAllocationResult` (`effectiveWorkspace` is the canonical worktree root plus
/// the managed record the caller attaches to its workspace copy).
#[derive(Debug, Clone)]
pub struct SubagentWorktreeAllocation {
    pub record: SubagentWorktreeRecord,
    pub worktree_root: PathBuf,
    pub summary: SubagentWorktreeSummary,
}

/// `SubagentWorktreeGitInspectResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentWorktreeGitInspectResult {
    pub changed_files: Vec<String>,
    pub total_changed_files: u32,
    pub ahead_commit_count: u32,
    pub stat_line: Option<String>,
}

/// `readWorktreeDiff` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorktreeDiff {
    pub summary: SubagentWorktreeSummary,
    pub diff: String,
    pub truncated: bool,
}

/// `inspectWorktree` override.
pub type InspectWorktreeFn = Arc<dyn Fn(&Path, &str) -> Result<SubagentWorktreeGitInspectResult, String> + Send + Sync>;
/// `deleteManagedWorktree` override: `(managed, force, provisionedIgnored)`.
pub type DeleteManagedWorktreeFn =
    Arc<dyn Fn(&SubagentManagedWorktree, bool, &[String]) -> Result<(), String> + Send + Sync>;
/// `provisionIncludedFiles` override: `(sourceRoot, worktreePath) -> provisioned ignored paths`.
pub type ProvisionIncludedFilesFn = Arc<dyn Fn(&Path, &Path) -> Result<Vec<String>, String> + Send + Sync>;
/// A helper's worktree that was just made and admitted.
#[derive(Debug, Clone, Copy)]
pub struct CreatedSubagentWorktree<'a> {
    /// The parent chat's workspace.
    pub workspace_id: &'a str,
    pub source_folder: &'a Path,
    pub source_root: &'a Path,
    /// Also the folder the helper works in.
    pub worktree_path: &'a Path,
    pub branch: &'a str,
}
/// `runWorktreeSetupHooks`: an error takes the worktree back.
pub type WorktreeSetupHookFn = Arc<dyn Fn(CreatedSubagentWorktree<'_>) -> Result<(), String> + Send + Sync>;
/// `verifyAdmission` override.
/// Ends what the person's hooks still do in a worktree that is about to be deleted, and starts no
/// more there while the answer is held. An error keeps the worktree.
pub type CloseWorktreeFn = Arc<dyn Fn(&Path) -> Result<Box<dyn Send>, String> + Send + Sync>;

pub type VerifyAdmissionFn = Arc<dyn Fn(&ManagedWorktree) -> Result<bool, String> + Send + Sync>;

/// `SubagentWorktreeManagerDependencies`.
#[derive(Clone)]
pub struct SubagentWorktreeManagerDeps {
    pub git: Arc<GitService>,
    /// `resolveWorktreeRoot`.
    pub worktree_root: PathBuf,
    /// `resolveRegistryDirectory`.
    pub registry_directory: PathBuf,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    pub inspect_worktree: Option<InspectWorktreeFn>,
    pub delete_managed_worktree: Option<DeleteManagedWorktreeFn>,
    pub provision_included_files: Option<ProvisionIncludedFilesFn>,
    pub run_worktree_setup_hooks: Option<WorktreeSetupHookFn>,
    pub close_worktree: Option<CloseWorktreeFn>,
    pub verify_admission: Option<VerifyAdmissionFn>,
    /// `checkCreateCapacity` / `checkWorktreeAllocation` (tests on small volumes skip it).
    pub check_capacity: bool,
    /// `subagentWorktreeEnabled()`.
    pub worktree_enabled: bool,
    /// The app's `PATH` (TS `process.env.PATH`) for the inspection Git commands.
    pub path_env: Option<String>,
}

impl SubagentWorktreeManagerDeps {
    /// Production defaults over `git`, the app clock (epoch ms), and the app's `PATH`.
    pub fn new(
        git: Arc<GitService>,
        worktree_root: PathBuf,
        registry_directory: PathBuf,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        path_env: Option<String>,
    ) -> Self {
        Self {
            git,
            worktree_root,
            registry_directory,
            now,
            random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
            inspect_worktree: None,
            delete_managed_worktree: None,
            provision_included_files: None,
            run_worktree_setup_hooks: None,
            close_worktree: None,
            verify_admission: None,
            check_capacity: true,
            worktree_enabled: true,
            path_env,
        }
    }
}

fn is_git_sha(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `sanitizeRelativeGitPath`.
fn sanitize_relative_git_path(raw: &str) -> Option<String> {
    let normalized = raw.replace('\\', "/");
    let normalized = normalized.trim();
    let bytes = normalized.as_bytes();
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.starts_with('~')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || normalized.contains('\0')
    {
        return None;
    }
    if normalized.split('/').any(|segment| segment.is_empty() || segment == "." || segment == "..") {
        return None;
    }
    let safe = sanitize_subagent_snapshot_text(&collapse_subagent_text_to_single_line(normalized));
    let safe = safe.trim();
    if safe.is_empty()
        || safe.starts_with('~')
        || utf16_len(safe) > 240
        || sanitize_subagent_snapshot_text(safe) != safe
    {
        return None;
    }
    Some(safe.to_owned())
}

/// `sanitizeStatLine`.
fn sanitize_stat_line(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.is_empty() {
        return None;
    }
    let single = sanitize_subagent_snapshot_text(&collapse_subagent_text_to_single_line(raw));
    let single = single.trim();
    if single.is_empty() {
        return None;
    }
    let bounded = if utf16_len(single) > MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS {
        let mut out = String::new();
        let mut units = 0;
        for ch in single.chars() {
            if units + ch.len_utf16() > MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS - 3 {
                break;
            }
            units += ch.len_utf16();
            out.push(ch);
        }
        format!("{out}...")
    } else {
        single.to_owned()
    };
    (sanitize_subagent_snapshot_text(&bounded) == bounded).then_some(bounded)
}

fn inspect_env(path_env: Option<&str>) -> Vec<(&'static str, String)> {
    vec![
        ("PATH", path_env.unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin").to_owned()),
        ("LANG", "C".to_owned()),
        ("LC_ALL", "C".to_owned()),
        ("GIT_TERMINAL_PROMPT", "0".to_owned()),
        ("GIT_CONFIG_NOSYSTEM", "1".to_owned()),
    ]
}

/// `execFileAsync("git", ["-C", worktree, ...SAFE_GIT_INSPECT_CONFIG, ...args])`.
fn inspect_git(
    worktree_path: &Path,
    args: &[&str],
    max_buffer: usize,
    path_env: Option<&str>,
) -> Result<String, String> {
    let mut git = Command::new("git");
    git.arg("-C").arg(worktree_path).args(SAFE_GIT_INSPECT_CONFIG).args(args).env_clear().envs(inspect_env(path_env));
    let output = aiden_core::bounded_output(&mut git, GIT_SUMMARY_TIMEOUT, 2 * GIT_SUMMARY_MAX_BUFFER as u64)
        .map_err(|error| error.to_string())?;
    let Some(status) = output.status else { return Err("Git did not answer in time.".to_owned()) };
    if !status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    if output.stdout.len() > max_buffer {
        return Err("stdout maxBuffer length exceeded".to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `defaultInspectWorktree`.
pub fn default_inspect_worktree(
    worktree_path: &Path,
    base_commit_sha: &str,
    path_env: Option<&str>,
) -> Result<SubagentWorktreeGitInspectResult, String> {
    if !worktree_path.is_absolute() || !is_git_sha(base_commit_sha) {
        return Err("Invalid worktree inspection inputs.".to_owned());
    }
    let status = inspect_git(
        worktree_path,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        GIT_SUMMARY_MAX_BUFFER,
        path_env,
    )?;
    let tokens: Vec<&str> = status.split('\0').collect();
    let mut changed = BTreeSet::new();
    let mut raw_dirty_count: u32 = 0;
    let mut index = 0;
    while index < tokens.len() {
        let entry = tokens[index];
        if entry.chars().count() >= 4 {
            raw_dirty_count += 1;
            let status_code: String = entry.chars().take(2).collect();
            let file_path: String = entry.chars().skip(3).collect();
            if let Some(safe) = sanitize_relative_git_path(&file_path) {
                changed.insert(safe);
            }
            if status_code.contains('R') || status_code.contains('C') {
                index += 1;
            }
        }
        index += 1;
    }
    let range = format!("{base_commit_sha}..HEAD");
    // Fail conservative: if commit count cannot be proven zero, treat as non-zero so we never
    // delete user work.
    let ahead_commit_count = inspect_git(worktree_path, &["rev-list", "--count", &range, "--"], 65_536, path_env)
        .ok()
        .and_then(|stdout| stdout.trim().parse::<u32>().ok())
        .unwrap_or(1);
    let stat_line = inspect_git(worktree_path, &["diff", "--shortstat", base_commit_sha, "--"], 65_536, path_env)
        .ok()
        .and_then(|stdout| sanitize_stat_line(Some(&stdout)));
    // `localeCompare` order over ASCII-safe relative paths.
    let mut sorted: Vec<String> = changed.into_iter().collect();
    sorted.sort_by(|left, right| left.to_lowercase().cmp(&right.to_lowercase()).then_with(|| left.cmp(right)));
    let total = raw_dirty_count.max(u32::try_from(sorted.len()).unwrap_or(u32::MAX));
    sorted.truncate(MAX_SUBAGENT_WORKTREE_SUMMARY_FILES);
    Ok(SubagentWorktreeGitInspectResult {
        changed_files: sorted,
        total_changed_files: total,
        ahead_commit_count,
        stat_line,
    })
}

fn disposition_wire(disposition: SubagentWorktreeDisposition) -> &'static str {
    match disposition {
        SubagentWorktreeDisposition::Active => "active",
        SubagentWorktreeDisposition::Cleaned => "cleaned",
        SubagentWorktreeDisposition::RetainedDirty => "retained_dirty",
        SubagentWorktreeDisposition::RetainedCommits => "retained_commits",
        SubagentWorktreeDisposition::Discarded => "discarded",
    }
}

/// `buildWorktreeSummary`.
pub fn build_worktree_summary(
    branch: &str,
    disposition: SubagentWorktreeDisposition,
    inspected: Option<&SubagentWorktreeGitInspectResult>,
) -> Result<SubagentWorktreeSummary, String> {
    let safe_branch = sanitize_subagent_snapshot_text(&collapse_subagent_text_to_single_line(branch)).trim().to_owned();
    let mut seen = BTreeSet::new();
    let changed_files: Vec<String> = inspected
        .map(|inspected| inspected.changed_files.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| sanitize_relative_git_path(entry))
        .filter(|entry| seen.insert(entry.clone()))
        .take(MAX_SUBAGENT_WORKTREE_SUMMARY_FILES)
        .collect();
    let listed = u32::try_from(changed_files.len()).unwrap_or(u32::MAX);
    let changed_file_count = listed.max(inspected.map_or(0, |inspected| inspected.total_changed_files));
    let ahead_commit_count = inspected.map_or(0, |inspected| inspected.ahead_commit_count);
    let stat_line = sanitize_stat_line(inspected.and_then(|inspected| inspected.stat_line.as_deref()));
    let mut value = serde_json::json!({
        "branch": safe_branch,
        "disposition": disposition_wire(disposition),
        "changedFileCount": changed_file_count,
        "aheadCommitCount": ahead_commit_count,
        "changedFiles": changed_files,
    });
    if changed_file_count > listed {
        value["truncated"] = Value::Bool(true);
    }
    if let Some(stat_line) = stat_line {
        value["statLine"] = Value::String(stat_line);
    }
    parse_subagent_worktree_summary(&value)
        .ok_or_else(|| "Could not build a safe subagent worktree summary.".to_owned())
}

/// `validatePersistedRecord`.
fn validate_persisted_record(item: &Value) -> Result<SubagentWorktreeRecord, String> {
    const MALFORMED: &str = "Subagent worktree registry contains a malformed record.";
    let Some(object) = item.as_object() else {
        return Err("Subagent worktree registry contains a non-object record.".to_owned());
    };
    let str_of = |key: &str| object.get(key).and_then(Value::as_str);
    let managed = object.get("managedWorktree").and_then(Value::as_object);
    let ok = object.get("version").and_then(Value::as_u64) == Some(1)
        && str_of("runId").is_some_and(is_safe_subagent_identifier)
        && str_of("chatId").is_some_and(is_safe_subagent_identifier)
        && str_of("workspaceId").is_some_and(is_safe_subagent_identifier)
        && str_of("baseCommitSha").is_some_and(is_git_sha)
        && object.get("createdAt").and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0)
        && str_of("disposition")
            .is_some_and(|d| matches!(d, "active" | "cleaned" | "retained_dirty" | "retained_commits" | "discarded"))
        && object.get("deletionTombstone").is_none_or(Value::is_boolean)
        && object.get("provisionedIgnored").is_none_or(|v| {
            v.as_array().is_some_and(|entries| entries.iter().all(|e| e.as_str().is_some_and(|s| !s.is_empty())))
        })
        && object.get("summary").is_none_or(|s| parse_subagent_worktree_summary(s).is_some())
        && managed.is_some_and(|m| {
            let mstr = |key: &str| m.get(key).and_then(Value::as_str);
            let abs = |key: &str| mstr(key).is_some_and(|p| Path::new(p).is_absolute());
            let uint = |key: &str| m.get(key).and_then(Value::as_u64).is_some_and(|n| n < (1u64 << 53));
            abs("repositoryPath")
                && abs("worktreePath")
                && mstr("branch").is_some_and(|b| !b.is_empty() && !b.starts_with('-'))
                && mstr("createdFromHead").is_some_and(is_git_sha)
                && abs("worktreeGitDir")
                && mstr("ownershipToken").is_some_and(|t| !t.is_empty())
                && uint("worktreeDevice")
                && uint("worktreeInode")
        });
    if !ok {
        return Err(MALFORMED.to_owned());
    }
    serde_json::from_value(item.clone()).map_err(|_| MALFORMED.to_owned())
}

/// `readRegistry`.
fn read_registry(file: &Path) -> Result<Vec<SubagentWorktreeRecord>, String> {
    let raw = match std::fs::read_to_string(file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let Some(records) = parsed
        .as_object()
        .filter(|object| object.get("version").and_then(Value::as_u64) == Some(1))
        .and_then(|object| object.get("records"))
        .and_then(Value::as_array)
    else {
        return Err("Subagent worktree registry is malformed.".to_owned());
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in records {
        let record = validate_persisted_record(item)?;
        if !seen.insert(record.run_id.clone()) {
            return Err("Subagent worktree registry contains duplicate run records.".to_owned());
        }
        out.push(record);
    }
    Ok(out)
}

/// `atomicWriteRegistry`.
fn atomic_write_registry(file: &Path, records: &[SubagentWorktreeRecord]) -> Result<(), String> {
    let directory = file.parent().ok_or("Invalid subagent worktree registry path.")?;
    create_private_dir(directory)?;
    let temp = file.with_file_name(format!(
        "{}.{}.tmp",
        file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        uuid::Uuid::new_v4()
    ));
    let payload = serde_json::json!({ "version": 1, "records": records });
    let mut text = serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())?;
    text.push('\n');
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&temp)?;
        handle.write_all(text.as_bytes())?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temp, file)
    })();
    if let Err(error) = result {
        drop(std::fs::remove_file(&temp));
        return Err(error.to_string());
    }
    Ok(())
}

fn create_private_dir(directory: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory).map_err(|error| error.to_string())
}

struct Provisioner<'a>(ManagedWorktreeGit<'a>);

impl WorktreeProvisionerDependencies for Provisioner<'_> {
    fn list_files(&mut self, cwd: &Path, args: &[String]) -> Result<String, String> {
        self.0.list_files(cwd, args).map_err(|error| error.message)
    }
    fn check_ignored(&mut self, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        self.0.check_ignored_paths(cwd, paths, None).map_err(|error| error.message)
    }
}

struct Inner {
    deps: SubagentWorktreeManagerDeps,
    /// TS `mutationTail`: one registry mutation at a time.
    serial: Mutex<()>,
}

/// `createSubagentWorktreeManager(...)`.
#[derive(Clone)]
pub struct SubagentWorktreeManager {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SubagentWorktreeManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentWorktreeManager").finish_non_exhaustive()
    }
}

type Records = BTreeMap<String, SubagentWorktreeRecord>;

impl Inner {
    fn registry_path(&self) -> PathBuf {
        self.deps.registry_directory.join(SUBAGENT_WORKTREE_REGISTRY_FILE_NAME)
    }

    fn load(&self) -> Result<Records, String> {
        Ok(read_registry(&self.registry_path())?.into_iter().map(|r| (r.run_id.clone(), r)).collect())
    }

    fn save(&self, records: &Records) -> Result<(), String> {
        let list: Vec<SubagentWorktreeRecord> = records.values().cloned().collect();
        atomic_write_registry(&self.registry_path(), &list)
    }

    fn serialize<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _guard = self.serial.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        work()
    }

    fn managed_git(&self) -> ManagedWorktreeGit<'_> {
        ManagedWorktreeGit::new(&self.deps.git)
    }

    fn verify(&self, managed: &ManagedWorktree) -> Result<bool, String> {
        if let Some(verify) = &self.deps.verify_admission {
            return verify(managed);
        }
        self.deps
            .git
            .managed_worktree_usable(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                Some(&managed.worktree_git_dir),
                Some(&managed.ownership_token),
                u64::try_from(managed.worktree_device).ok(),
                u64::try_from(managed.worktree_inode).ok(),
                None,
            )
            .map_err(|error| error.to_string())
    }

    fn deletion_pending(&self, managed: &ManagedWorktree) -> Result<bool, String> {
        self.deps
            .git
            .managed_worktree_deletion_pending(
                &managed.worktree_path,
                &managed.worktree_git_dir,
                &managed.ownership_token,
            )
            .map_err(|error| error.to_string())
    }

    /// `assertManagedWorktreeAdmission(workspace, verifyAdmission, deletionPending)`.
    fn admit(&self, folder_path: &Path, managed: &ManagedWorktree) -> Result<(), String> {
        assert_managed_worktree_admission(Some(folder_path), Some(managed), &mut |m| self.verify(m), &mut |m| {
            self.deletion_pending(m)
        })
        .map_err(|error| error.to_string())
    }

    /// Main deletes a helper's worktree while the person's background hooks still work in it.
    fn close(&self, worktree: &Path) -> Result<Option<Box<dyn Send>>, String> {
        self.deps.close_worktree.as_ref().map(|close| close(worktree)).transpose()
    }

    fn delete_managed(
        &self,
        managed: &SubagentManagedWorktree,
        force: bool,
        provisioned: &[String],
    ) -> Result<(), String> {
        let _closed = self.close(&managed.worktree_path)?;
        if let Some(delete) = &self.deps.delete_managed_worktree {
            return delete(managed, force, provisioned);
        }
        let lifecycle =
            ManagedWorktreeDeletionLifecycle { force, snapshot: None, provisioned_ignored: provisioned.to_vec() };
        self.deps
            .git
            .delete_managed_worktree_with_lifecycle(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                &managed.created_from_head,
                Some(&managed.worktree_git_dir),
                Some(&managed.ownership_token),
                Some(managed.worktree_device),
                Some(managed.worktree_inode),
                false,
                Some(&lifecycle),
                None,
            )
            .map(|_| ())
            .map_err(|error| error.error.to_string())
    }

    /// `finalizeDeletion(...).catch(() => undefined)`.
    fn finalize_deletion(&self, managed: &SubagentManagedWorktree) {
        drop(self.deps.git.finalize_managed_worktree_deletion(
            &managed.worktree_path,
            &managed.worktree_git_dir,
            &managed.ownership_token,
        ));
    }

    fn inspect(&self, worktree: &Path, base: &str) -> Result<SubagentWorktreeGitInspectResult, String> {
        match &self.deps.inspect_worktree {
            Some(inspect) => inspect(worktree, base),
            None => default_inspect_worktree(worktree, base, self.deps.path_env.as_deref()),
        }
    }

    fn is_git_repository(&self, folder: &Path) -> bool {
        if folder.as_os_str().is_empty() || !folder.is_absolute() {
            return false;
        }
        self.managed_git().repository_paths(folder).is_ok()
    }

    fn allocate_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        source_folder: &Path,
    ) -> Result<SubagentWorktreeAllocation, String> {
        if !is_safe_subagent_identifier(run_id)
            || !is_safe_subagent_identifier(chat_id)
            || !is_safe_subagent_identifier(workspace_id)
            || source_folder.as_os_str().is_empty()
            || !source_folder.is_absolute()
        {
            return Err("Invalid subagent worktree allocation inputs.".to_owned());
        }
        const ALREADY: &str = "A managed subagent worktree is already registered for this run.";
        if self.serialize(|| Ok(self.load()?.contains_key(run_id)))? {
            return Err(ALREADY.to_owned());
        }
        let git = self.managed_git();
        let (top_level, common_dir) = git.repository_paths(source_folder).map_err(|error| error.message)?;
        let root = self.deps.worktree_root.clone();
        create_private_dir(&root)?;
        let estimated = git.managed_worktree_checkout_bytes(source_folder, None).unwrap_or(0);
        let estimated = u64::try_from(estimated).unwrap_or(0);
        if self.deps.check_capacity {
            try_check_create_capacity(&root, estimated).map_err(|error| error.to_string())?;
            check_worktree_allocation(&root, &common_dir, estimated).map_err(|error| error.to_string())?;
        }
        let branch = safe_subagent_worktree_branch(run_id)?;
        let ownership_token = (self.deps.random_uuid)();
        let created: GitCreatedWorktree = git
            .create_worktree(
                source_folder,
                &root,
                &branch,
                None,
                Some(&CreateWorktreeOptions { ownership_token: Some(ownership_token.clone()), ..Default::default() }),
            )
            .map_err(|error| error.message)?;
        let mut provisioned: Vec<String> = Vec::new();
        let outcome = (|| -> Result<SubagentWorktreeAllocation, String> {
            provisioned = match &self.deps.provision_included_files {
                Some(provision) => provision(&top_level, &created.path)?,
                None => {
                    let mut deps = Provisioner(self.managed_git());
                    provision_worktree_included_files(&mut deps, &top_level, &created.path, |_| {}, &mut || false)
                        .map(|p| p.provisioned)
                        .map_err(|error| error.message)?
                }
            };
            let canonical = std::fs::canonicalize(&created.path).map_err(|error| error.to_string())?;
            let managed = SubagentManagedWorktree {
                repository_path: top_level.clone(),
                worktree_path: canonical.clone(),
                branch: created.branch.clone(),
                created_from_head: created.created_from_head.clone(),
                worktree_git_dir: created.worktree_git_dir.clone(),
                ownership_token: if created.ownership_token.is_empty() {
                    ownership_token.clone()
                } else {
                    created.ownership_token.clone()
                },
                worktree_device: created.worktree_device,
                worktree_inode: created.worktree_inode,
            };
            self.admit(&canonical, &managed.admission())?;
            if let Some(hooks) = &self.deps.run_worktree_setup_hooks {
                hooks(CreatedSubagentWorktree {
                    workspace_id,
                    source_folder,
                    source_root: &top_level,
                    worktree_path: &canonical,
                    branch: &managed.branch,
                })?;
            }
            let summary = build_worktree_summary(&managed.branch, SubagentWorktreeDisposition::Active, None)?;
            let record = SubagentWorktreeRecord {
                version: 1,
                run_id: run_id.to_owned(),
                chat_id: chat_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                base_commit_sha: created.created_from_head.clone(),
                managed_worktree: managed,
                created_at: (self.deps.now)(),
                disposition: SubagentWorktreeDisposition::Active,
                provisioned_ignored: (!provisioned.is_empty()).then(|| provisioned.clone()),
                deletion_tombstone: None,
                summary: Some(summary.clone()),
            };
            self.serialize(|| {
                let mut records = self.load()?;
                if records.contains_key(run_id) {
                    return Err(ALREADY.to_owned());
                }
                records.insert(run_id.to_owned(), record.clone());
                self.save(&records)
            })?;
            Ok(SubagentWorktreeAllocation { record, worktree_root: canonical, summary })
        })();
        if outcome.is_err() {
            match self.close(&created.path) {
                Ok(_closed) => drop(git.rollback_worktree(source_folder, &created, &provisioned)),
                Err(error) => {
                    let error = aiden_shared::redaction::redact_diagnostic_text(&error.to_string());
                    eprintln!("aiden: subagents: An unused helper worktree was kept: {error}");
                }
            }
        }
        outcome
    }

    fn rollback_pre_launch(&self, run_id: &str) -> Result<bool, String> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(false);
        }
        self.serialize(|| {
            let mut records = self.load()?;
            let Some(record) = records.get(run_id).cloned() else { return Ok(false) };
            self.delete_managed(&record.managed_worktree, false, &record.provisioned())?;
            self.finalize_deletion(&record.managed_worktree);
            records.remove(run_id);
            self.save(&records)?;
            Ok(true)
        })
    }

    fn admission_folder(record: &SubagentWorktreeRecord) -> PathBuf {
        record.managed_worktree.worktree_path.clone()
    }

    fn finalize_worktree(&self, run_id: &str) -> Result<Option<SubagentWorktreeSummary>, String> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        self.serialize(|| {
            let mut records = self.load()?;
            let Some(mut record) = records.get(run_id).cloned() else { return Ok(None) };
            let branch = record.managed_worktree.branch.clone();
            let inspected = self
                .admit(&Self::admission_folder(&record), &record.managed_worktree.admission())
                .and_then(|()| self.inspect(&record.managed_worktree.worktree_path, &record.base_commit_sha));
            let inspected = match inspected {
                Ok(inspected) => inspected,
                Err(_) => {
                    // Conservative: if inspection fails, never auto-delete potential user work.
                    let retained = build_worktree_summary(
                        &branch,
                        SubagentWorktreeDisposition::RetainedDirty,
                        Some(&SubagentWorktreeGitInspectResult::default()),
                    )?;
                    record.disposition = SubagentWorktreeDisposition::RetainedDirty;
                    record.summary = Some(retained.clone());
                    records.insert(run_id.to_owned(), record);
                    self.save(&records)?;
                    return Ok(Some(retained));
                }
            };
            if inspected.total_changed_files == 0 && inspected.ahead_commit_count == 0 {
                match self.delete_managed(&record.managed_worktree, false, &record.provisioned()) {
                    Ok(()) => {
                        self.finalize_deletion(&record.managed_worktree);
                        let cleaned =
                            build_worktree_summary(&branch, SubagentWorktreeDisposition::Cleaned, Some(&inspected))?;
                        records.remove(run_id);
                        self.save(&records)?;
                        return Ok(Some(cleaned));
                    }
                    Err(_) => {
                        // If force:false deletion fails (e.g. concurrent change), keep retained safely.
                        let fallback = build_worktree_summary(
                            &branch,
                            SubagentWorktreeDisposition::RetainedDirty,
                            Some(&inspected),
                        )?;
                        record.disposition = SubagentWorktreeDisposition::RetainedDirty;
                        record.summary = Some(fallback.clone());
                        records.insert(run_id.to_owned(), record);
                        self.save(&records)?;
                        return Ok(Some(fallback));
                    }
                }
            }
            let disposition = if inspected.total_changed_files > 0 {
                SubagentWorktreeDisposition::RetainedDirty
            } else {
                SubagentWorktreeDisposition::RetainedCommits
            };
            let retained = build_worktree_summary(&branch, disposition, Some(&inspected))?;
            record.disposition = disposition;
            record.summary = Some(retained.clone());
            records.insert(run_id.to_owned(), record);
            self.save(&records)?;
            Ok(Some(retained))
        })
    }

    fn discard_worktree(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        confirmed: bool,
    ) -> Result<SubagentWorktreeSummary, String> {
        if !confirmed {
            return Err("Discarding a subagent worktree requires explicit confirmation.".to_owned());
        }
        if !is_safe_subagent_identifier(run_id)
            || !is_safe_subagent_identifier(chat_id)
            || !is_safe_subagent_identifier(workspace_id)
        {
            return Err("Invalid subagent worktree discard scope.".to_owned());
        }
        self.serialize(|| {
            let mut records = self.load()?;
            let Some(mut record) = records
                .get(run_id)
                .filter(|record| record.chat_id == chat_id && record.workspace_id == workspace_id)
                .cloned()
            else {
                return Err("Subagent worktree ownership does not match.".to_owned());
            };
            // Durably tombstone before destructive removal so crash recovery completes it.
            record.deletion_tombstone = Some(true);
            records.insert(run_id.to_owned(), record.clone());
            self.save(&records)?;
            self.delete_managed(&record.managed_worktree, true, &record.provisioned())?;
            self.finalize_deletion(&record.managed_worktree);
            let summary =
                build_worktree_summary(&record.managed_worktree.branch, SubagentWorktreeDisposition::Discarded, None)?;
            records.remove(run_id);
            self.save(&records)?;
            Ok(summary)
        })
    }

    fn tombstone_chat_worktrees(&self, chat_id: &str) -> Result<usize, String> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(0);
        }
        self.serialize(|| {
            let mut records = self.load()?;
            let matching: Vec<String> =
                records.values().filter(|record| record.chat_id == chat_id).map(|r| r.run_id.clone()).collect();
            if matching.is_empty() {
                return Ok(0);
            }
            for run_id in &matching {
                if let Some(record) = records.get_mut(run_id) {
                    record.deletion_tombstone = Some(true);
                }
            }
            self.save(&records)?;
            let mut first_error: Option<String> = None;
            let mut removed = 0;
            for run_id in &matching {
                let Some(record) = records.get(run_id).cloned() else { continue };
                match self.delete_managed(&record.managed_worktree, true, &record.provisioned()) {
                    Ok(()) => {
                        self.finalize_deletion(&record.managed_worktree);
                        records.remove(run_id);
                        removed += 1;
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
            self.save(&records)?;
            match first_error {
                Some(error) => Err(error),
                None => Ok(removed),
            }
        })
    }

    fn reconcile_startup(&self) -> Result<usize, String> {
        self.serialize(|| {
            let mut records = self.load()?;
            let tombstoned: Vec<SubagentWorktreeRecord> =
                records.values().filter(|record| record.deletion_tombstone == Some(true)).cloned().collect();
            if tombstoned.is_empty() {
                return Ok(0);
            }
            let mut removed = 0;
            for record in tombstoned {
                // A failure retains the tombstone for the next startup retry.
                if self.delete_managed(&record.managed_worktree, true, &record.provisioned()).is_ok() {
                    self.finalize_deletion(&record.managed_worktree);
                    records.remove(&record.run_id);
                    removed += 1;
                }
            }
            self.save(&records)?;
            Ok(removed)
        })
    }

    fn read_worktree_diff(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<SubagentWorktreeDiff, String> {
        if !is_safe_subagent_identifier(run_id)
            || !is_safe_subagent_identifier(chat_id)
            || !is_safe_subagent_identifier(workspace_id)
        {
            return Err("Invalid subagent worktree diff scope.".to_owned());
        }
        let records = self.load()?;
        let Some(record) = records.get(run_id).filter(|record| {
            record.deletion_tombstone != Some(true)
                && !matches!(
                    record.disposition,
                    SubagentWorktreeDisposition::Discarded | SubagentWorktreeDisposition::Cleaned
                )
                && record.chat_id == chat_id
                && record.workspace_id == workspace_id
        }) else {
            return Err("Subagent worktree is unavailable.".to_owned());
        };
        self.admit(&Self::admission_folder(record), &record.managed_worktree.admission())?;
        let inspected = self.inspect(&record.managed_worktree.worktree_path, &record.base_commit_sha)?;
        let summary = build_worktree_summary(&record.managed_worktree.branch, record.disposition, Some(&inspected))?;
        let raw = inspect_git(
            &record.managed_worktree.worktree_path,
            &["diff", "--no-ext-diff", "--no-color", &record.base_commit_sha, "--"],
            GIT_SUMMARY_MAX_BUFFER,
            self.deps.path_env.as_deref(),
        )
        .unwrap_or_default();
        let (raw, shortened) = shorten_diff(&raw.replace('\0', ""));
        let cleaned = sanitize_subagent_snapshot_text(&raw);
        let truncated = shortened || cleaned.chars().count() > MAX_SUBAGENT_WORKTREE_DIFF_CHARS;
        let diff = if truncated {
            format!(
                "{}\n... [diff truncated]",
                cleaned.chars().take(MAX_SUBAGENT_WORKTREE_DIFF_CHARS).collect::<String>()
            )
        } else {
            cleaned
        };
        Ok(SubagentWorktreeDiff { summary, diff, truncated })
    }
}

/// The most bytes of one diff line that are shown. The filter behind it takes quadratic time on a line, and
/// a minified file is one line.
const MAX_DIFF_LINE_BYTES: usize = 2 * 1024;

/// The part of a diff that can be shown, with its long lines cut, and whether anything is missing. The
/// filter would otherwise read megabytes to show the first [`MAX_SUBAGENT_WORKTREE_DIFF_CHARS`].
fn shorten_diff(raw: &str) -> (String, bool) {
    let (mut out, mut shortened) = (String::new(), false);
    for line in raw.split_inclusive('\n') {
        if out.len() > 4 * MAX_SUBAGENT_WORKTREE_DIFF_CHARS {
            return (out, true);
        }
        if line.len() <= MAX_DIFF_LINE_BYTES {
            out.push_str(line);
            continue;
        }
        // Between two words, so that no half of a credential is left.
        let head = &line[..line.floor_char_boundary(MAX_DIFF_LINE_BYTES)];
        let end = head.rfind([' ', '\t', ',', ';']).unwrap_or(line.floor_char_boundary(1));
        out.push_str(&head[..end]);
        out.push_str(" ... [line shortened]\n");
        shortened = true;
    }
    (out, shortened)
}

async fn blocking<T: Send + 'static>(
    inner: &Arc<Inner>,
    work: impl FnOnce(&Inner) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let inner = Arc::clone(inner);
    tokio::task::spawn_blocking(move || work(&inner))
        .await
        .map_err(|_| "The subagent worktree operation stopped unexpectedly.".to_owned())?
}

impl SubagentWorktreeManager {
    pub fn new(deps: SubagentWorktreeManagerDeps) -> Self {
        Self { inner: Arc::new(Inner { deps, serial: Mutex::new(()) }) }
    }

    /// `subagentWorktreeEnabled()` for this manager's host.
    pub fn worktree_enabled(&self) -> bool {
        self.inner.deps.worktree_enabled
    }

    /// `isGitRepository`.
    pub async fn is_git_repository(&self, folder: &Path) -> bool {
        let folder = folder.to_path_buf();
        blocking(&self.inner, move |inner| Ok(inner.is_git_repository(&folder))).await.unwrap_or(false)
    }

    /// `allocateForRun`.
    pub async fn allocate_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        workspace_folder: &Path,
    ) -> Result<SubagentWorktreeAllocation, String> {
        let (run_id, chat_id, workspace_id, folder) =
            (run_id.to_owned(), chat_id.to_owned(), workspace_id.to_owned(), workspace_folder.to_path_buf());
        blocking(&self.inner, move |inner| inner.allocate_for_run(&run_id, &chat_id, &workspace_id, &folder)).await
    }

    /// `validateAllocatedWorktree(workspace)`.
    pub async fn validate_allocated_worktree_record(&self, record: &SubagentWorktreeRecord) -> Result<(), String> {
        let record = record.clone();
        blocking(&self.inner, move |inner| {
            inner.admit(&record.managed_worktree.worktree_path, &record.managed_worktree.admission())
        })
        .await
    }

    /// `rollbackPreLaunch`.
    pub async fn rollback_pre_launch(&self, run_id: &str) -> Result<bool, String> {
        let run_id = run_id.to_owned();
        blocking(&self.inner, move |inner| inner.rollback_pre_launch(&run_id)).await
    }

    /// `finalizeWorktree`.
    pub async fn finalize_worktree(&self, run_id: &str) -> Result<Option<SubagentWorktreeSummary>, String> {
        let run_id = run_id.to_owned();
        blocking(&self.inner, move |inner| inner.finalize_worktree(&run_id)).await
    }

    /// `discardWorktree`.
    pub async fn discard_worktree(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        confirmed: bool,
    ) -> Result<SubagentWorktreeSummary, String> {
        let (run_id, chat_id, workspace_id) = (run_id.to_owned(), chat_id.to_owned(), workspace_id.to_owned());
        blocking(&self.inner, move |inner| inner.discard_worktree(&run_id, &chat_id, &workspace_id, confirmed)).await
    }

    /// `tombstoneChatWorktrees`.
    pub async fn tombstone_chat_worktrees(&self, chat_id: &str) -> Result<usize, String> {
        let chat_id = chat_id.to_owned();
        blocking(&self.inner, move |inner| inner.tombstone_chat_worktrees(&chat_id)).await
    }

    /// `reconcileStartup`.
    pub async fn reconcile_startup(&self) -> Result<usize, String> {
        blocking(&self.inner, Inner::reconcile_startup).await
    }

    /// `getRecord`.
    pub async fn get_record(&self, run_id: &str) -> Result<Option<SubagentWorktreeRecord>, String> {
        if !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        let run_id = run_id.to_owned();
        blocking(&self.inner, move |inner| Ok(inner.load()?.remove(&run_id))).await
    }

    /// `listRetainedForChat`.
    pub async fn list_retained_for_chat(&self, chat_id: &str) -> Result<Vec<SubagentWorktreeRecord>, String> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(Vec::new());
        }
        let chat_id = chat_id.to_owned();
        blocking(&self.inner, move |inner| {
            Ok(inner
                .load()?
                .into_values()
                .filter(|record| record.chat_id == chat_id && record.deletion_tombstone != Some(true))
                .collect())
        })
        .await
    }

    /// `readWorktreeDiff`.
    pub async fn read_worktree_diff(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<SubagentWorktreeDiff, String> {
        let (run_id, chat_id, workspace_id) = (run_id.to_owned(), chat_id.to_owned(), workspace_id.to_owned());
        blocking(&self.inner, move |inner| inner.read_worktree_diff(&run_id, &chat_id, &workspace_id)).await
    }

    /// The registry record whose canonical worktree root is `worktree_root`.
    async fn record_for_root(&self, worktree_root: &Path) -> Result<Option<SubagentWorktreeRecord>, String> {
        let (manager, root) = (self.clone(), worktree_root.to_path_buf());
        blocking(&self.inner, move |_| manager.record_at(&root)).await
    }

    /// The registry record of the worktree at `worktree_root`, read on the calling thread.
    ///
    /// # Errors
    /// When the registry cannot be read.
    pub fn record_at(&self, worktree_root: &Path) -> Result<Option<SubagentWorktreeRecord>, String> {
        let root = std::fs::canonicalize(worktree_root).unwrap_or_else(|_| worktree_root.to_path_buf());
        Ok(self.inner.load()?.into_values().find(|record| record.managed_worktree.worktree_path == root))
    }
}

/// Resolves the workspace id a chat's runs belong to.
pub type ChatWorkspaceResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
enum WorkspaceSource {
    Fixed(String),
    ByChat(ChatWorkspaceResolver),
}

impl std::fmt::Debug for WorkspaceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fixed(id) => f.debug_tuple("Fixed").field(id).finish(),
            Self::ByChat(_) => f.write_str("ByChat"),
        }
    }
}

impl SubagentWorktreeManager {
    /// This manager seen from one workspace: the [`WorkflowLaneWorktreeManager`] seam carries
    /// only a folder, while TS passes the whole `Workspace` (its id scopes Discard and Diff).
    pub fn for_workspace(&self, workspace_id: &str) -> Arc<dyn WorkflowLaneWorktreeManager> {
        Arc::new(WorkspaceWorktreeManager {
            manager: self.clone(),
            workspace: WorkspaceSource::Fixed(workspace_id.to_owned()),
        })
    }

    /// This manager for callers that span workspaces (background retry/resume): each allocation
    /// records the workspace `resolve(chat_id)` names, and fails closed when it names none.
    pub fn for_chat_workspaces(&self, resolve: ChatWorkspaceResolver) -> Arc<dyn WorkflowLaneWorktreeManager> {
        Arc::new(WorkspaceWorktreeManager { manager: self.clone(), workspace: WorkspaceSource::ByChat(resolve) })
    }
}

/// [`SubagentWorktreeManager`] bound to a workspace id (workflow lanes, background retry and
/// detach).
#[derive(Debug, Clone)]
pub struct WorkspaceWorktreeManager {
    manager: SubagentWorktreeManager,
    workspace: WorkspaceSource,
}

#[async_trait::async_trait]
impl WorkflowLaneWorktreeManager for WorkspaceWorktreeManager {
    async fn is_git_repository(&self, folder: &PathBuf) -> bool {
        self.manager.is_git_repository(folder).await
    }

    async fn allocate_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_root: &PathBuf,
    ) -> Result<AllocatedLaneWorktree, String> {
        let workspace_id = match &self.workspace {
            WorkspaceSource::Fixed(id) => id.clone(),
            WorkspaceSource::ByChat(resolve) => {
                resolve(chat_id).ok_or_else(|| "Invalid subagent worktree allocation inputs.".to_owned())?
            }
        };
        let allocation = self.manager.allocate_for_run(run_id, chat_id, &workspace_id, workspace_root).await?;
        Ok(AllocatedLaneWorktree {
            worktree_root: allocation.worktree_root,
            managed_worktree: allocation.record.managed_worktree.info(),
            summary: allocation.summary,
        })
    }

    async fn validate_allocated_worktree(&self, worktree_root: &PathBuf) -> Result<(), String> {
        let Some(record) = self.manager.record_for_root(worktree_root).await? else {
            return Err(aiden_worktrees::admission::UNAVAILABLE.to_owned());
        };
        self.manager.validate_allocated_worktree_record(&record).await
    }

    async fn rollback_pre_launch(&self, run_id: &str) -> bool {
        self.manager.rollback_pre_launch(run_id).await.unwrap_or(false)
    }

    async fn finalize_worktree(&self, run_id: &str) -> Result<SubagentWorktreeSummary, String> {
        self.manager
            .finalize_worktree(run_id)
            .await?
            .ok_or_else(|| "No managed subagent worktree is registered for this run.".to_owned())
    }
}
