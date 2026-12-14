//! D4 subagent worktree auto-isolation matrix, managed worktree lifecycle wrapper,
//! and D3 hybrid background approval / run-grant helpers
//! (1:1 port of `main/services/subagents/subagent-worktree.ts` and
//! `main/services/subagents/subagent-hybrid-approvals.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aiden_approvals::gate::GateAccess;
use aiden_worktrees::{is_valid_branch_name, worktree_branch_slug};
use tokio::sync::Mutex;

use crate::approval_v2::SubagentRunGrantV2;
use crate::authority_v2::SubagentAuthorityV2;
use crate::contracts::SubagentWorktreeModeRequest;
use crate::wire::{SubagentExecutionModeV2, SubagentWorktreeDisposition, SubagentWorktreeSummary};

pub const SUBAGENT_WORKTREE_BRANCH_PREFIX: &str = "aiden/subagent/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeIsolationAction {
    Isolate,
    Share,
    FailClosed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeIsolationDecision {
    pub action: WorktreeIsolationAction,
    pub reason: String,
    pub fallback_to_shared: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideWorktreeIsolationInput {
    pub requested: Option<SubagentWorktreeModeRequest>,
    pub execution: SubagentExecutionModeV2,
    pub workspace_write: bool,
    pub shell: bool,
    pub sibling_writer_count: usize,
    pub worktree_enabled: bool,
    pub is_git_repo: bool,
}

/// `decideSubagentWorktreeIsolation`: D4 auto-isolation decision matrix.
pub fn decide_subagent_worktree_isolation(input: DecideWorktreeIsolationInput) -> WorktreeIsolationDecision {
    let mode = input.requested.unwrap_or(SubagentWorktreeModeRequest::Auto);
    let is_writer = input.workspace_write || input.shell;

    match mode {
        SubagentWorktreeModeRequest::None => WorktreeIsolationDecision {
            action: WorktreeIsolationAction::Share,
            reason: "Worktree isolation explicitly disabled by request.".to_owned(),
            fallback_to_shared: false,
        },
        SubagentWorktreeModeRequest::Isolated => {
            if !input.worktree_enabled {
                return WorktreeIsolationDecision {
                    action: WorktreeIsolationAction::FailClosed,
                    reason: "Subagent worktree isolation is disabled by policy.".to_owned(),
                    fallback_to_shared: false,
                };
            }
            if !input.is_git_repo {
                return WorktreeIsolationDecision {
                    action: WorktreeIsolationAction::FailClosed,
                    reason: "Requested isolated worktree requires a Git repository.".to_owned(),
                    fallback_to_shared: false,
                };
            }
            WorktreeIsolationDecision {
                action: WorktreeIsolationAction::Isolate,
                reason: "Worktree isolation explicitly requested.".to_owned(),
                fallback_to_shared: false,
            }
        }
        SubagentWorktreeModeRequest::Auto => {
            if !is_writer || !input.worktree_enabled {
                return WorktreeIsolationDecision {
                    action: WorktreeIsolationAction::Share,
                    reason: "Read-only child or worktree feature disabled.".to_owned(),
                    fallback_to_shared: false,
                };
            }
            let wants_isolation =
                input.execution == SubagentExecutionModeV2::Background || input.sibling_writer_count > 1;
            if !wants_isolation {
                return WorktreeIsolationDecision {
                    action: WorktreeIsolationAction::Share,
                    reason: "Single foreground writer shares workspace.".to_owned(),
                    fallback_to_shared: false,
                };
            }
            if !input.is_git_repo {
                return WorktreeIsolationDecision {
                    action: WorktreeIsolationAction::Share,
                    reason: "Workspace is not a Git repository; sharing workspace.".to_owned(),
                    fallback_to_shared: true,
                };
            }
            WorktreeIsolationDecision {
                action: WorktreeIsolationAction::Isolate,
                reason: if input.execution == SubagentExecutionModeV2::Background {
                    "Auto-isolating background writer in a managed Git worktree.".to_owned()
                } else {
                    "Auto-isolating concurrent sibling writers in managed Git worktrees.".to_owned()
                },
                fallback_to_shared: false,
            }
        }
    }
}

/// `safeSubagentWorktreeBranch`: produces a safe `aiden/subagent/<slug>-<short-id>` branch name.
pub fn safe_subagent_worktree_branch(label: &str, run_id: &str) -> String {
    let slug = worktree_branch_slug(label, 32);
    let slug = if slug.is_empty() { "helper".to_owned() } else { slug };
    let suffix: String =
        run_id.chars().filter(char::is_ascii_alphanumeric).take(8).collect::<String>().to_ascii_lowercase();
    let suffix = if suffix.is_empty() { "run".to_owned() } else { suffix };
    let candidate = format!("{SUBAGENT_WORKTREE_BRANCH_PREFIX}{slug}-{suffix}");
    if is_valid_branch_name(&candidate) {
        candidate
    } else {
        format!("{SUBAGENT_WORKTREE_BRANCH_PREFIX}helper-{suffix}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedSubagentWorktree {
    pub workspace_id: String,
    pub folder_path: PathBuf,
    pub branch: String,
    pub base_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorktreeDiffSummary {
    pub changed_files: u32,
    pub commits_ahead: u32,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait SubagentWorktreeBackend: Send + Sync {
    fn create_worktree<'a>(
        &'a self,
        parent_workspace_id: &'a str,
        branch: &'a str,
    ) -> BoxFuture<'a, Result<CreatedSubagentWorktree, String>>;

    fn inspect_diff<'a>(
        &'a self,
        worktree_path: &'a std::path::Path,
        base_branch: &'a str,
    ) -> BoxFuture<'a, Result<SubagentWorktreeDiffSummary, String>>;

    fn remove_worktree<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

struct TrackedSubagentWorktree {
    created: CreatedSubagentWorktree,
    retained: bool,
}

/// `SubagentWorktreeManager`: creates, tracks, summarizes, retains dirty, and cleans up clean
/// subagent worktrees using the injected `SubagentWorktreeBackend` (wired to `aiden-worktrees`).
pub struct SubagentWorktreeManager {
    backend: Arc<dyn SubagentWorktreeBackend>,
    tracked: Mutex<HashMap<String, TrackedSubagentWorktree>>,
}

impl SubagentWorktreeManager {
    pub fn new(backend: Arc<dyn SubagentWorktreeBackend>) -> Self {
        Self { backend, tracked: Mutex::new(HashMap::new()) }
    }

    pub async fn provision(
        &self,
        run_id: &str,
        parent_workspace_id: &str,
        label: &str,
    ) -> Result<CreatedSubagentWorktree, String> {
        let branch = safe_subagent_worktree_branch(label, run_id);
        let created = self.backend.create_worktree(parent_workspace_id, &branch).await?;
        let mut guard = self.tracked.lock().await;
        guard.insert(run_id.to_owned(), TrackedSubagentWorktree { created: created.clone(), retained: false });
        Ok(created)
    }

    /// Finalizes a worktree when a run ends: retains it if commits/changes exist, or removes it
    /// cleanly when unchanged, returning the renderer-safe `SubagentWorktreeSummary`.
    pub async fn finalize_run(&self, run_id: &str) -> Result<Option<SubagentWorktreeSummary>, String> {
        let entry = {
            let guard = self.tracked.lock().await;
            guard.get(run_id).map(|e| e.created.clone())
        };
        let Some(created) = entry else {
            return Ok(None);
        };
        let diff = self
            .backend
            .inspect_diff(&created.folder_path, &created.base_branch)
            .await
            .unwrap_or(SubagentWorktreeDiffSummary { changed_files: 1, commits_ahead: 0 });
        let disposition = if diff.commits_ahead > 0 {
            if let Some(slot) = self.tracked.lock().await.get_mut(run_id) {
                slot.retained = true;
            }
            SubagentWorktreeDisposition::RetainedCommits
        } else if diff.changed_files > 0 {
            if let Some(slot) = self.tracked.lock().await.get_mut(run_id) {
                slot.retained = true;
            }
            SubagentWorktreeDisposition::RetainedDirty
        } else {
            drop(self.backend.remove_worktree(&created.workspace_id).await);
            self.tracked.lock().await.remove(run_id);
            SubagentWorktreeDisposition::Cleaned
        };
        Ok(Some(SubagentWorktreeSummary {
            branch: created.branch,
            disposition,
            changed_file_count: diff.changed_files,
            ahead_commit_count: diff.commits_ahead,
            changed_files: Vec::new(),
            truncated: None,
            stat_line: None,
        }))
    }

    /// Explicitly removes a retained worktree (e.g., on chat deletion or user discard).
    pub async fn discard_run(&self, run_id: &str) -> Result<bool, String> {
        let removed = self.tracked.lock().await.remove(run_id);
        let Some(entry) = removed else {
            return Ok(false);
        };
        self.backend.remove_worktree(&entry.created.workspace_id).await?;
        Ok(true)
    }

    pub async fn tracked_count(&self) -> usize {
        self.tracked.lock().await.len()
    }
}

/// D3 Hybrid background run grants (`prepareHybridBackgroundRunGrants`).
pub struct HybridBackgroundRunGrants {
    pub workspace_write: Option<SubagentRunGrantV2>,
    pub shell: Option<SubagentRunGrantV2>,
    pub pre_approved_write: bool,
    pub pre_approved_shell: bool,
}

/// Prepares run-scoped grants for a background writer before it detaches:
/// - In `full` permission mode, grants are active automatically without prompting.
/// - In `ask` permission mode, prompts once up front if `pre_approve` callback approves; if
///   declined or deferred, the grant stays pending so per-action `needs_attention` can ask later.
/// - In `none` / `read-only`, returns no write/shell grants.
pub async fn prepare_hybrid_background_run_grants<F, Fut>(
    authority: &SubagentAuthorityV2,
    permission: &str,
    mut request_pre_approval: F,
) -> HybridBackgroundRunGrants
where
    F: FnMut(&str) -> Fut,
    Fut: Future<Output = bool>,
{
    let gate_access = match permission {
        "ask" => GateAccess::Ask,
        "full" => GateAccess::Full,
        _ => {
            return HybridBackgroundRunGrants {
                workspace_write: None,
                shell: None,
                pre_approved_write: false,
                pre_approved_shell: false,
            };
        }
    };
    let mut workspace_write = None;
    let mut pre_approved_write = false;
    if authority.capabilities.workspace_write {
        let grant = SubagentRunGrantV2::new(authority, gate_access, None);
        if gate_access == GateAccess::Full {
            pre_approved_write = grant.valid(authority, gate_access);
        } else if request_pre_approval("workspace_write").await {
            pre_approved_write = grant.ensure(authority, gate_access, || async { Ok(true) }).await;
        }
        workspace_write = Some(grant);
    }
    let mut shell = None;
    let mut pre_approved_shell = false;
    if authority.capabilities.shell {
        let grant = SubagentRunGrantV2::new(authority, gate_access, None);
        if gate_access == GateAccess::Full {
            pre_approved_shell = grant.valid(authority, gate_access);
        } else if request_pre_approval("shell").await {
            pre_approved_shell = grant.ensure(authority, gate_access, || async { Ok(true) }).await;
        }
        shell = Some(grant);
    }
    HybridBackgroundRunGrants { workspace_write, shell, pre_approved_write, pre_approved_shell }
}

/// Wraps a background approval call with `needs_attention` entry and exit notifications
/// (`wrapBackgroundNeedsAttentionApproval`). Always calls `on_exit` even when approval is denied
/// or fails, so a run never stays stuck in `needs_attention`.
pub async fn wrap_background_needs_attention_approval<Enter, EnterFut, Ask, AskFut, Exit, ExitFut>(
    reason: &str,
    on_enter: Enter,
    ask: Ask,
    on_exit: Exit,
) -> Result<bool, String>
where
    Enter: FnOnce(String) -> EnterFut,
    EnterFut: Future<Output = Result<(), String>>,
    Ask: FnOnce() -> AskFut,
    AskFut: Future<Output = Result<bool, String>>,
    Exit: FnOnce(bool) -> ExitFut,
    ExitFut: Future<Output = ()>,
{
    on_enter(reason.to_owned()).await?;
    let outcome = ask().await;
    let approved = outcome.as_ref().copied().unwrap_or(false);
    on_exit(approved).await;
    outcome
}
