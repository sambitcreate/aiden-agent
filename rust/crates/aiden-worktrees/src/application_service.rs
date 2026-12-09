//! Shared renderer/remote orchestration for Aiden-owned Git worktrees
//! (`main/services/workspace-worktree-application-service.ts`).
//!
//! All filesystem and Git-admin identity is reloaded from persisted desktop state. The host steps
//! (Git, workspace storage, terminals, schedules, follow-through, hooks) come in through
//! [`WorkspaceWorktreeDependencies`]; [`crate::managed_git::ManagedWorktreeGit`] supplies the real
//! Git steps. Workspaces are the persisted JSON records (TS `Workspace`), so fields the service does
//! not own pass through untouched.

use std::path::{Component, Path, PathBuf};

use aiden_git::CancelToken;
use aiden_json::{Object, Value};
use thiserror::Error;

use crate::creation::{CreationDependencies, commit_managed_worktree_creation};
use crate::file_io::ManagedWorktreeRootIdentity;
use crate::first_message::FirstMessageWorktreeBaseSource;
use crate::provisioner::MAX_PROVISIONED_BYTES;
use crate::removal::{RemovalDependencies, RemoveError, remove_managed_workspace};
use crate::snapshot::{ManagedWorktreeSnapshot, capture_provisioned_file, persist_managed_worktree_snapshot};

/// A persisted workspace record (TS `Workspace`).
pub type Workspace = Value;

/// A failure from the service or one of its host steps.
///
/// The flags carry the TS error classes the service branches on: `GitPreservedWorktreeError`
/// (`preserved`), `GitManagedWorktreeDeleteError` (`destructive_mutation_attempted`) and the
/// snapshot-cleanup error that stops even a forced deletion (`snapshot_cleanup`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct WorktreeServiceError {
    /// The user-facing message.
    pub message: String,
    /// The `GitServiceError` code, when Git reported one.
    pub code: Option<String>,
    /// Git deliberately kept a changed or partially provisioned checkout.
    pub preserved: bool,
    /// A managed deletion failed; whether it may already have mutated anything.
    pub destructive_mutation_attempted: Option<bool>,
    /// A failed snapshot left artifacts requiring review.
    pub snapshot_cleanup: bool,
    /// The underlying failure, for logs.
    pub cause: Option<Box<WorktreeServiceError>>,
}

impl WorktreeServiceError {
    /// A plain failure with `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            preserved: false,
            destructive_mutation_attempted: None,
            snapshot_cleanup: false,
            cause: None,
        }
    }

    /// A Git failure with a `GitServiceError` code.
    pub fn with_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: Some(code.into()), ..Self::new(message) }
    }

    /// `GitPreservedWorktreeError`.
    pub fn preserved(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { preserved: true, ..Self::with_code(code, message) }
    }

    /// `GitManagedWorktreeDeleteError`.
    pub fn managed_delete(message: impl Into<String>, attempted: bool, cause: Option<WorktreeServiceError>) -> Self {
        Self { destructive_mutation_attempted: Some(attempted), cause: cause.map(Box::new), ..Self::new(message) }
    }

    fn snapshot_cleanup(cause: WorktreeServiceError) -> Self {
        Self {
            snapshot_cleanup: true,
            cause: Some(Box::new(cause)),
            ..Self::new("A failed managed worktree snapshot left artifacts requiring review; deletion was stopped.")
        }
    }
}

impl From<String> for WorktreeServiceError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for WorktreeServiceError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

impl From<aiden_git::GitError> for WorktreeServiceError {
    fn from(error: aiden_git::GitError) -> Self {
        Self::with_code(error.code.as_str(), error.message)
    }
}

/// The service's result type.
pub type ServiceResult<T> = Result<T, WorktreeServiceError>;

/// A resolved source workspace (TS `{ folderPath, workspace }`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedWorkspace {
    /// The canonical folder.
    pub folder_path: PathBuf,
    /// The persisted record.
    pub workspace: Workspace,
}

/// `GitCreatedWorktree`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCreatedWorktree {
    /// The checkout root.
    pub path: PathBuf,
    /// The workspace folder inside it (a subfolder for a nested workspace).
    pub workspace_path: PathBuf,
    /// The source repository's top level.
    pub repository_path: PathBuf,
    /// `<common-dir>/worktrees/<name>`.
    pub worktree_git_dir: PathBuf,
    /// The `aiden-owner` token.
    pub ownership_token: String,
    /// The checkout's device id.
    pub worktree_device: u64,
    /// The checkout's inode.
    pub worktree_inode: u64,
    /// The commit it started at.
    pub created_from_head: String,
    /// The checkout's HEAD.
    pub head: String,
    /// The branch.
    pub branch: String,
}

/// `onBranchResolved(attempt)`: record the attempt before Git creates anything.
pub type OnWorktreeAttempt<'a> = dyn FnMut(&WorktreeFromBaseAttempt) -> ServiceResult<()> + 'a;
/// `remove(..., validateWorkspace)`: refuse a removal before it begins.
pub type ValidateWorkspace<'a> = dyn FnMut(&Workspace) -> ServiceResult<()> + 'a;

/// `GitCreateWorktreeOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateWorktreeOptions {
    /// Start here instead of HEAD.
    pub start_point: Option<String>,
    /// The ownership token to write instead of a fresh one.
    pub ownership_token: Option<String>,
    /// Extra bytes the allocation admission must hold (`.worktreeinclude` copies). A JS number:
    /// negative or unsafe values are refused as `invalid_input`.
    pub additional_allocation_bytes: Option<i64>,
}

/// `GitWorktreeBaseUpstream`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeBaseUpstream {
    /// The remote name.
    pub remote: String,
    /// The branch on the remote.
    pub branch: String,
    /// `refs/remotes/<remote>/<branch>`.
    pub tracking_ref: String,
}

/// `GitWorktreeBase`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeBase {
    /// The full ref (`refs/heads/main`, `refs/remotes/origin/main`, `HEAD`).
    pub full_ref: String,
    /// The name as the user chose it.
    pub name: String,
    /// The commit.
    pub commit: String,
    /// Where it can be fetched from.
    pub upstream: Option<GitWorktreeBaseUpstream>,
}

/// `ManagedWorktreeDirtyState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeDirtyState {
    /// HEAD.
    pub head: String,
    /// Tracked changes plus untracked files.
    pub uncommitted: usize,
    /// Ignored records.
    pub ignored: usize,
    /// The ignored records' paths (may be fewer than `ignored` when capped).
    pub ignored_paths: Vec<String>,
}

/// `ManagedWorktreeSnapshotCapture`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeSnapshotCapture {
    /// `refs/aiden/snapshots/<id>`.
    pub snapshot_ref: String,
    /// The synthetic commit.
    pub commit: String,
    /// The captured tree.
    pub tree: String,
    /// The worktree HEAD it parents.
    pub head: String,
}

/// The snapshot a deletion carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletionSnapshot {
    /// Snapshot id.
    pub id: String,
    /// Its ref.
    pub snapshot_ref: String,
    /// Its commit.
    pub commit: String,
    /// Its tree.
    pub tree: String,
}

/// `ManagedWorktreeDeletionLifecycle`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeDeletionLifecycle {
    /// A confirmed destructive removal.
    pub force: bool,
    /// The archival snapshot.
    pub snapshot: Option<DeletionSnapshot>,
    /// Ignored files Aiden provisioned.
    pub provisioned_ignored: Vec<String>,
}

/// `GitDeleteWorktreeResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitDeleteWorktreeResult {
    /// The branch was deleted with the checkout.
    pub branch_deleted: bool,
}

/// `rollbackOwnedWorktree` outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedWorktreeRollback {
    /// No registration with that token.
    Absent,
    /// Removed with its unchanged branch.
    RolledBack,
}

/// `discardInterruptedWorktree` outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptedWorktreeOutcome {
    /// Nothing was registered.
    Absent,
    /// Rolled back.
    RolledBack,
    /// Git kept it on purpose.
    Preserved,
}

impl InterruptedWorktreeOutcome {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::RolledBack => "rolled-back",
            Self::Preserved => "preserved",
        }
    }
}

/// A persisted `managedWorktree` record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedWorktreeRecord {
    /// Source repository.
    pub repository_path: PathBuf,
    /// Checkout root.
    pub worktree_path: PathBuf,
    /// Branch.
    pub branch: String,
    /// Admin dir.
    pub worktree_git_dir: Option<PathBuf>,
    /// Ownership token.
    pub ownership_token: Option<String>,
    /// Device.
    pub worktree_device: Option<u64>,
    /// Inode.
    pub worktree_inode: Option<u64>,
    /// The commit it started at.
    pub created_from_head: Option<String>,
    /// Provisioned ignored files.
    pub provisioned_files: Option<Vec<String>>,
}

impl ManagedWorktreeRecord {
    /// Read `workspace.managedWorktree`.
    pub fn from_workspace(workspace: &Workspace) -> Option<Self> {
        let managed = workspace.get("managedWorktree")?.as_object()?;
        let text = |key: &str| managed.get(key).and_then(Value::as_str).map(str::to_owned);
        let number = |key: &str| managed.get(key).and_then(Value::as_f64).filter(|n| *n >= 0.0).map(|n| n as u64);
        Some(Self {
            repository_path: PathBuf::from(text("repositoryPath")?),
            worktree_path: PathBuf::from(text("worktreePath")?),
            branch: text("branch")?,
            worktree_git_dir: text("worktreeGitDir").map(PathBuf::from),
            ownership_token: text("ownershipToken"),
            worktree_device: number("worktreeDevice"),
            worktree_inode: number("worktreeInode"),
            created_from_head: text("createdFromHead"),
            provisioned_files: managed
                .get("provisionedFiles")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()),
        })
    }

    /// The record as stored.
    pub fn to_value(&self) -> Value {
        let mut managed = Object::new();
        managed.insert("repositoryPath", path_value(&self.repository_path));
        managed.insert("worktreePath", path_value(&self.worktree_path));
        managed.insert("branch", Value::from(self.branch.as_str()));
        if let Some(dir) = &self.worktree_git_dir {
            managed.insert("worktreeGitDir", path_value(dir));
        }
        if let Some(token) = &self.ownership_token {
            managed.insert("ownershipToken", Value::from(token.as_str()));
        }
        if let Some(device) = self.worktree_device {
            managed.insert("worktreeDevice", Value::Number(device as f64));
        }
        if let Some(inode) = self.worktree_inode {
            managed.insert("worktreeInode", Value::Number(inode as f64));
        }
        if let Some(head) = &self.created_from_head {
            managed.insert("createdFromHead", Value::from(head.as_str()));
        }
        if let Some(files) = &self.provisioned_files {
            managed.insert(
                "provisionedFiles",
                Value::Array(files.iter().map(|file| Value::from(file.as_str())).collect()),
            );
        }
        Value::Object(managed)
    }
}

fn path_value(path: &Path) -> Value {
    Value::from(path.to_string_lossy().into_owned())
}

/// `ManagedWorktreeCreatedEvent`: a managed worktree Aiden just created and saved.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedWorktreeCreatedEvent {
    /// The new worktree's workspace record.
    pub workspace: Workspace,
    /// The new worktree's workspace folder.
    pub workspace_path: PathBuf,
    /// The workspace it was created from; its hooks are the ones that run.
    pub source_workspace: Workspace,
    /// The source workspace's folder.
    pub source_folder_path: PathBuf,
    /// The source checkout's top level.
    pub source_root: PathBuf,
    /// The new worktree's checkout root.
    pub worktree_path: PathBuf,
    /// The branch.
    pub branch: String,
}

/// What a from-base creation reports before Git creates anything (`WorktreeFromBaseAttempt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFromBaseAttempt {
    /// The branch.
    pub branch: String,
    /// The workspace id it will be saved under.
    pub workspace_id: String,
    /// The ownership token written into its Git registration.
    pub ownership_token: String,
    /// The commit it is about to start at.
    pub base_commit: String,
    /// The start point as shown.
    pub start_point: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
}

/// Progress of a from-base creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFromBaseProgress {
    /// `fetching` or `creating`.
    pub phase: &'static str,
    /// Set once resolved.
    pub branch: Option<String>,
    /// The start point.
    pub start_point: Option<String>,
}

/// `WorktreeFromBaseRequest`.
pub struct WorktreeFromBaseRequest<'a> {
    /// Local branch, remote-tracking branch (`origin/main`), or `HEAD`.
    pub base_ref: String,
    /// Fetch the base from its upstream remote first.
    pub from_origin: bool,
    /// Explicit branch name.
    pub branch_name: Option<String>,
    /// Without `branch_name`: the seed of `aiden/<slug>`.
    pub auto_name_seed: Option<String>,
    /// The requested display name.
    pub requested_name: Option<String>,
    /// Called before Git creates anything.
    pub on_branch_resolved: Option<&'a mut OnWorktreeAttempt<'a>>,
    /// Progress.
    pub on_progress: Option<&'a mut dyn FnMut(WorktreeFromBaseProgress)>,
}

impl WorktreeFromBaseRequest<'_> {
    /// A request without callbacks.
    pub fn new(base_ref: impl Into<String>, from_origin: bool) -> Self {
        Self {
            base_ref: base_ref.into(),
            from_origin,
            branch_name: None,
            auto_name_seed: None,
            requested_name: None,
            on_branch_resolved: None,
            on_progress: None,
        }
    }
}

/// `WorktreeFromBaseResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeFromBaseOutcome {
    /// The saved workspace.
    pub workspace: Workspace,
    /// The branch.
    pub branch: String,
    /// What the worktree started from, as shown.
    pub start_point: String,
    /// The commit.
    pub base_commit: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
}

/// The host steps (TS `WorkspaceWorktreeApplicationDependencies`). Optional TS dependencies have
/// default bodies that report them unavailable.
pub trait WorkspaceWorktreeDependencies {
    /// `environment.resolve(id, forMutation)`.
    fn resolve(&mut self, workspace_id: &str, for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>>;
    /// `environment.run`: admit an operation on a source workspace.
    fn environment_run(&mut self, owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)>;
    /// `environment.runRecord`: admit an operation on a workspace record.
    fn environment_run_record(&mut self, owner: &str, workspace_id: &str) -> ServiceResult<(Workspace, CancelToken)>;
    /// The admitted operation settled.
    fn environment_settled(&mut self, _workspace_id: &str) {}
    /// `<userData>/worktrees`.
    fn ensure_worktree_root(&mut self) -> ServiceResult<PathBuf>;
    /// `<userData>/worktree-snapshots`.
    fn ensure_snapshot_root(&mut self) -> ServiceResult<PathBuf>;
    /// `createWorktree`.
    fn create_worktree(
        &mut self,
        folder_path: &Path,
        root: &Path,
        branch: &str,
        cancel: &CancelToken,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree>;
    /// Whether `resolveWorktreeBase`, `fetchWorktreeBase` and `localBranchNames` are present.
    fn supports_create_from_base(&self) -> bool {
        false
    }
    /// `resolveWorktreeBase`.
    fn resolve_worktree_base(
        &mut self,
        _folder_path: &Path,
        _base_ref: &str,
        _cancel: &CancelToken,
    ) -> ServiceResult<GitWorktreeBase> {
        Err("Creating a worktree from a base branch is unavailable.".into())
    }
    /// `fetchWorktreeBase`.
    fn fetch_worktree_base(
        &mut self,
        _folder_path: &Path,
        _upstream: &GitWorktreeBaseUpstream,
        _cancel: &CancelToken,
    ) -> ServiceResult<String> {
        Err("Creating a worktree from a base branch is unavailable.".into())
    }
    /// `localBranchNames`.
    fn local_branch_names(&mut self, _folder_path: &Path, _cancel: &CancelToken) -> ServiceResult<Vec<String>> {
        Err("Creating a worktree from a base branch is unavailable.".into())
    }
    /// Whether `rollbackOwnedWorktree` is present.
    fn supports_rollback_owned_worktree(&self) -> bool {
        false
    }
    /// `rollbackOwnedWorktree`.
    fn rollback_owned_worktree(
        &mut self,
        _folder_path: &Path,
        _branch: &str,
        _ownership_token: &str,
        _created_from_head: &str,
    ) -> ServiceResult<OwnedWorktreeRollback> {
        Err("Recovering an interrupted worktree is unavailable.".into())
    }
    /// `rollbackWorktree`.
    fn rollback_worktree(
        &mut self,
        folder_path: &Path,
        created: &GitCreatedWorktree,
        provisioned_ignored: &[String],
    ) -> ServiceResult<()>;
    /// `deleteManagedWorktree`.
    fn delete_managed_worktree(
        &mut self,
        managed: &ManagedWorktreeRecord,
        cancel: &CancelToken,
        lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
    ) -> ServiceResult<GitDeleteWorktreeResult>;
    /// `managedWorktreeDeletionPending`.
    fn managed_worktree_deletion_pending(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool>;
    /// `managedWorktreeRegistered`.
    fn managed_worktree_registered(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool>;
    /// `managedWorktreeUsable`.
    fn managed_worktree_usable(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool>;
    /// `finalizeManagedWorktreeDeletion`.
    fn finalize_managed_worktree_deletion(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<()>;
    /// `workspacePathExists`.
    fn workspace_path_exists(&mut self, path: &Path) -> ServiceResult<bool>;
    /// `checkCreateCapacity`.
    fn check_create_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()>;
    /// `checkSnapshotCapacity`.
    fn check_snapshot_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()>;
    /// `provisionIncludedFiles`.
    fn provision_included_files(
        &mut self,
        source_root: &Path,
        worktree_path: &Path,
        cancel: &CancelToken,
        on_provisioned: &mut dyn FnMut(&str),
    ) -> ServiceResult<Vec<String>>;
    /// `repositoryPaths`: `(topLevel, commonDir)`.
    fn repository_paths(&mut self, folder_path: &Path) -> ServiceResult<(PathBuf, PathBuf)>;
    /// `dirtyState`.
    fn dirty_state(&mut self, repository_path: &Path, worktree_path: &Path)
    -> ServiceResult<ManagedWorktreeDirtyState>;
    /// `expandIgnoredPaths`.
    fn expand_ignored_paths(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>>;
    /// `snapshotContentBytes`.
    fn snapshot_content_bytes(&mut self, repository_path: &Path, worktree_path: &Path) -> ServiceResult<u64>;
    /// `captureWorktreeSnapshot`.
    fn capture_worktree_snapshot(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        snapshot_id: &str,
        cancel: &CancelToken,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture>;
    /// `deleteSnapshotRef`.
    fn delete_snapshot_ref(
        &mut self,
        repository_path: &Path,
        snapshot_id: &str,
        expected_commit: &str,
    ) -> ServiceResult<bool>;
    /// Whether `restoreDeletedCheckout` is present.
    fn supports_restore_deleted_checkout(&self) -> bool {
        false
    }
    /// `restoreDeletedCheckout`; `commit` saves the restored record inside Git's lock.
    fn restore_deleted_checkout(
        &mut self,
        _managed: &ManagedWorktreeRecord,
        _root: &Path,
        _workspace_subpath: &str,
        _commit: &mut dyn FnMut(&mut Self, &GitCreatedWorktree) -> ServiceResult<()>,
        _cancel: &CancelToken,
    ) -> ServiceResult<GitCreatedWorktree>
    where
        Self: Sized,
    {
        Err("Restoring a deleted worktree is unavailable.".into())
    }
    /// `saveWorkspace`.
    fn save_workspace(&mut self, workspace: Workspace) -> ServiceResult<Workspace>;
    /// `removeWorkspace`.
    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()>;
    /// `designGrants.revokeRoot`.
    fn revoke_design_grants(&mut self, _workspace_root: &Path) {}
    /// `beginWorkspaceMutation` (the returned finisher is [`Self::finish_workspace_mutation`]).
    fn begin_workspace_mutation(&mut self, workspace_id: &str);
    /// The finisher `beginWorkspaceMutation` returned.
    fn finish_workspace_mutation(&mut self, workspace_id: &str);
    /// `workspaceIsChanging`.
    fn workspace_is_changing(&mut self, workspace_id: &str) -> bool;
    /// `cancelWorkspaceOperations`.
    fn cancel_workspace_operations(&mut self, workspace_id: &str, except: &CancelToken) -> ServiceResult<()>;
    /// `closeWorkspaceTerminals`.
    fn close_workspace_terminals(&mut self, workspace_id: &str) -> ServiceResult<()>;
    /// `closeWorkspaceGitWatcher`.
    fn close_workspace_git_watcher(&mut self, _workspace_id: &str) {}
    /// `cancelWorkspaceGeneration`.
    fn cancel_workspace_generation(&mut self, workspace_id: &str) -> ServiceResult<()>;
    /// `closeWorkspaceFollowThrough`: whether a finisher was returned.
    fn close_workspace_follow_through(&mut self, _workspace_id: &str) -> ServiceResult<bool> {
        Ok(false)
    }
    /// The follow-through finisher, with whether the destructive boundary was crossed.
    fn finish_workspace_follow_through(&mut self, _workspace_id: &str, _committed: bool) -> ServiceResult<()> {
        Ok(())
    }
    /// `cancelWorkspaceSchedules`.
    fn cancel_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()>;
    /// `resumeWorkspaceSchedules`.
    fn resume_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()>;
    /// `createWorkspaceId`.
    fn create_workspace_id(&mut self) -> String;
    /// `randomUUID()` for ownership tokens and snapshot ids.
    fn random_uuid(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
    /// `now`.
    fn now(&mut self) -> ServiceResult<i64>;
    /// `notifyChanged`.
    fn notify_changed(&mut self, created_workspace: Option<&Workspace>);
    /// `logError`.
    fn log_error(&mut self, area: &str, message: &str, error: &str);
    /// `onWorktreeCreated` (the WorktreeSetup hook).
    fn on_worktree_created(&mut self, _event: &ManagedWorktreeCreatedEvent) -> ServiceResult<()> {
        Ok(())
    }
    /// `reportAnalyticsEvent(name, {})`.
    fn report_analytics_event(&mut self, _event: &str) {}
    /// `provisionedFilesReserve()`: the provisioner's maximum where provisioning can run.
    fn provisioned_files_reserve(&self) -> u64 {
        if cfg!(target_os = "macos") { MAX_PROVISIONED_BYTES } else { 0 }
    }
    /// `os.tmpdir()`.
    fn temp_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
}

fn chars_prefix(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn display_name(source: &Workspace, branch: &str, requested: Option<&str>) -> String {
    if let Some(trimmed) = requested.map(str::trim).filter(|value| !value.is_empty()) {
        return chars_prefix(trimmed, 120);
    }
    let base_path = source
        .get("folderPath")
        .and_then(Value::as_str)
        .or_else(|| source.get("name").and_then(Value::as_str))
        .unwrap_or_default();
    let base = Path::new(base_path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    chars_prefix(&format!("{base} · {branch}"), 120)
}

/// `workspaceApprovalFields`: the workspace's own approval mode and Mac grants (Customize only).
fn workspace_approval_fields(source: &Workspace) -> Object {
    let mut fields = Object::new();
    if let Some(mode) = aiden_approvals::approval_mode::parse_approval_mode(source.get("approvalMode")) {
        fields.insert("approvalMode", Value::from(mode.as_str()));
    }
    if let Some(grants) = aiden_approvals::approval_mode::parse_workspace_mac_grants(source.get("macGrants")) {
        fields.insert("macGrants", aiden_approvals::approval_mode::mac_grants_value(&grants));
    }
    fields
}

fn same_approval_fields(left: &Workspace, right: &Workspace) -> bool {
    let a = workspace_approval_fields(left);
    let b = workspace_approval_fields(right);
    let grants = |fields: &Object| {
        let mut keys: Vec<String> = fields
            .get("macGrants")
            .and_then(Value::as_object)
            .map(|grants| grants.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        keys.join(",")
    };
    a.get("approvalMode") == b.get("approvalMode") && grants(&a) == grants(&b)
}

/// `workspaceCapabilityFields`: only the off-lists that hold entries.
fn workspace_capability_fields(source: &Workspace) -> Object {
    let mut fields = Object::new();
    let canonical = |entry: &str| aiden_config::guards::canonical_skill_identity(entry);
    if let Some(skills) = aiden_config::guards::normalize_off_list(source.get("disabledSkills"), Some(&canonical)) {
        fields.insert("disabledSkills", Value::Array(skills.into_iter().map(Value::from).collect()));
    }
    if let Some(servers) = aiden_config::guards::normalize_off_list(source.get("disabledMcpServerIds"), None) {
        fields.insert("disabledMcpServerIds", Value::Array(servers.into_iter().map(Value::from).collect()));
    }
    fields
}

fn text_field<'a>(workspace: &'a Workspace, key: &str) -> Option<&'a str> {
    workspace.get(key).and_then(Value::as_str)
}

/// `path.relative(from, to)` for absolute, lexically normalized paths.
fn relative_path(from: &Path, to: &Path) -> String {
    let normal = |path: &Path| -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        for component in path.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
                Component::ParentDir => {
                    parts.pop();
                }
                _ => {}
            }
        }
        parts
    };
    let from = normal(from);
    let to = normal(to);
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_owned(), from.len() - common).collect();
    parts.extend(to[common..].iter().cloned());
    parts.join("/")
}

/// `createWorkspaceWorktreeApplicationService(dependencies)`.
pub struct WorkspaceWorktreeApplicationService<D: WorkspaceWorktreeDependencies> {
    /// The host steps.
    pub dependencies: D,
}

/// `createWorkspaceWorktreeApplicationService(dependencies)`.
pub fn create_workspace_worktree_application_service<D: WorkspaceWorktreeDependencies>(
    dependencies: D,
) -> WorkspaceWorktreeApplicationService<D> {
    WorkspaceWorktreeApplicationService { dependencies }
}

struct SaveCreated<'a, D: WorkspaceWorktreeDependencies> {
    dependencies: &'a mut D,
    resolved: &'a ResolvedWorkspace,
    source_workspace_id: &'a str,
    cancel: &'a CancelToken,
    workspace: Workspace,
    worktree: &'a GitCreatedWorktree,
    provisioned: &'a [String],
}

impl<D: WorkspaceWorktreeDependencies> CreationDependencies for SaveCreated<'_, D> {
    type Workspace = Workspace;

    fn validate_before_save(&mut self) -> Result<(), String> {
        let latest = self.dependencies.resolve(self.source_workspace_id, true).map_err(|error| error.message)?;
        let unchanged = latest.is_some_and(|latest| {
            !self.cancel.is_cancelled()
                && latest.folder_path == self.resolved.folder_path
                && latest.workspace.get("permission") == self.resolved.workspace.get("permission")
                && same_approval_fields(&latest.workspace, &self.resolved.workspace)
        });
        if !unchanged {
            return Err("The source workspace changed while Aiden was creating the worktree.".to_owned());
        }
        Ok(())
    }

    fn save_workspace(&mut self) -> Result<Workspace, String> {
        self.dependencies.save_workspace(self.workspace.clone()).map_err(|error| error.message)
    }

    fn validate_after_save(&mut self, _workspace: &Workspace) -> Result<(), String> {
        if self.cancel.is_cancelled() || self.dependencies.workspace_is_changing(self.source_workspace_id) {
            return Err("The source workspace changed while Aiden was saving the worktree.".to_owned());
        }
        Ok(())
    }

    fn remove_workspace_record(&mut self, saved: &Workspace) -> Result<(), String> {
        let id = text_field(saved, "id").unwrap_or_default().to_owned();
        self.dependencies.remove_workspace(&id).map_err(|error| error.message)?;
        if let Some(folder) = text_field(saved, "folderPath") {
            self.dependencies.revoke_design_grants(Path::new(folder));
        }
        Ok(())
    }

    fn rollback_worktree(&mut self) -> Result<(), String> {
        self.dependencies
            .rollback_worktree(&self.resolved.folder_path, self.worktree, self.provisioned)
            .map_err(|error| error.message)
    }
}

struct Removal<'a, D: WorkspaceWorktreeDependencies> {
    dependencies: &'a mut D,
    managed: &'a ManagedWorktreeRecord,
    cancel: &'a CancelToken,
    lifecycle: Option<&'a ManagedWorktreeDeletionLifecycle>,
    workspace_id: &'a str,
    folder_path: Option<PathBuf>,
    delete_error: Option<WorktreeServiceError>,
    committed: bool,
}

impl<D: WorkspaceWorktreeDependencies> RemovalDependencies for Removal<'_, D> {
    type Result = GitDeleteWorktreeResult;

    fn delete_worktree(&mut self) -> Result<GitDeleteWorktreeResult, String> {
        self.dependencies.delete_managed_worktree(self.managed, self.cancel, self.lifecycle).map_err(|error| {
            let message = error.message.clone();
            self.delete_error = Some(error);
            message
        })
    }

    fn destructive_mutation_attempted(&self, _error: &str) -> Option<bool> {
        self.delete_error.as_ref().and_then(|error| error.destructive_mutation_attempted)
    }

    fn deletion_pending(&mut self) -> Option<Result<bool, String>> {
        Some(self.dependencies.managed_worktree_deletion_pending(self.managed).map_err(|error| error.message))
    }

    fn workspace_path_exists(&mut self) -> Result<bool, String> {
        self.dependencies.workspace_path_exists(&self.managed.worktree_path).map_err(|error| error.message)
    }

    fn worktree_registered(&mut self) -> Result<bool, String> {
        self.dependencies.managed_worktree_registered(self.managed).map_err(|error| error.message)
    }

    fn worktree_usable(&mut self) -> Option<Result<bool, String>> {
        Some(self.dependencies.managed_worktree_usable(self.managed).map_err(|error| error.message))
    }

    fn remove_workspace_record(&mut self) -> Result<(), String> {
        self.dependencies.remove_workspace(self.workspace_id).map_err(|error| error.message)?;
        if let Some(folder) = &self.folder_path {
            self.dependencies.revoke_design_grants(folder);
        }
        Ok(())
    }

    fn on_destructive_boundary(&mut self) {
        self.committed = true;
    }

    fn reconciled_result(&mut self, _error: &str) -> Option<GitDeleteWorktreeResult> {
        Some(GitDeleteWorktreeResult { branch_deleted: false })
    }
}

impl<D: WorkspaceWorktreeDependencies> WorkspaceWorktreeApplicationService<D> {
    /// The WorktreeSetup hook: never fails or rolls back the saved worktree.
    fn announce_created(&mut self, event: &ManagedWorktreeCreatedEvent) {
        if let Err(error) = self.dependencies.on_worktree_created(event) {
            self.dependencies.log_error(
                "hooks",
                "A WorktreeSetup hook could not finish; the worktree was kept.",
                &error.message,
            );
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors TS createIn(resolved, signal, …)")]
    fn create_in(
        &mut self,
        resolved: &ResolvedWorkspace,
        cancel: &CancelToken,
        source_workspace_id: &str,
        branch: &str,
        requested_name: Option<&str>,
        start: Option<(&str, &str)>,
        identity: Option<(&str, &str)>,
    ) -> ServiceResult<Workspace> {
        let worktree_root = self.dependencies.ensure_worktree_root()?;
        // Reserve room for `.worktreeinclude` copies too; `createWorktree` enforces the combined
        // checkout + reserve allocation before creating directories or Git refs.
        let provisioned_reserve = self.dependencies.provisioned_files_reserve();
        let options = CreateWorktreeOptions {
            start_point: start.map(|(point, _)| point.to_owned()),
            ownership_token: identity.map(|(_, token)| token.to_owned()),
            additional_allocation_bytes: (provisioned_reserve > 0).then_some(provisioned_reserve as i64),
        };
        let has_options = options != CreateWorktreeOptions::default();
        let worktree = self.dependencies.create_worktree(
            &resolved.folder_path,
            &worktree_root,
            branch,
            cancel,
            has_options.then_some(&options),
        )?;
        let mut provisioned: Vec<String> = Vec::new();
        let source_root = worktree.repository_path.clone();
        let provisioning =
            self.dependencies.check_create_capacity(&worktree.path, provisioned_reserve).and_then(|()| {
                self.dependencies
                    .provision_included_files(&source_root, &worktree.path, cancel, &mut |relative| {
                        provisioned.push(relative.to_owned());
                    })
                    .map(|_| ())
            });
        if let Err(error) = provisioning {
            if let Err(rollback_error) =
                self.dependencies.rollback_worktree(&resolved.folder_path, &worktree, &provisioned)
            {
                self.dependencies.log_error(
                    "git",
                    "Aiden could not fully roll back a managed worktree after provisioning failed.",
                    &rollback_error.message,
                );
            }
            return Err(error);
        }
        let now = self.dependencies.now()?;
        let id = match identity {
            Some((workspace_id, _)) => workspace_id.to_owned(),
            None => self.dependencies.create_workspace_id(),
        };
        let mut record = Object::new();
        record.insert("id", Value::from(id));
        record.insert("name", Value::from(display_name(&resolved.workspace, branch, requested_name)));
        record.insert("folderPath", path_value(&worktree.workspace_path));
        record.insert("permission", resolved.workspace.get("permission").cloned().unwrap_or(Value::Null));
        // A worktree starts with its project's skill and connector choices and its approval
        // settings, so a worktree of an Ask workspace stays Ask.
        for (key, value) in workspace_capability_fields(&resolved.workspace).iter() {
            record.insert(key.clone(), value.clone());
        }
        for (key, value) in workspace_approval_fields(&resolved.workspace).iter() {
            record.insert(key.clone(), value.clone());
        }
        let managed = ManagedWorktreeRecord {
            repository_path: worktree.repository_path.clone(),
            worktree_path: worktree.path.clone(),
            branch: branch.to_owned(),
            worktree_git_dir: Some(worktree.worktree_git_dir.clone()),
            ownership_token: Some(worktree.ownership_token.clone()),
            worktree_device: Some(worktree.worktree_device),
            worktree_inode: Some(worktree.worktree_inode),
            created_from_head: Some(worktree.created_from_head.clone()),
            provisioned_files: Some(provisioned.clone()),
        };
        record.insert("managedWorktree", managed.to_value());
        record.insert("createdAt", Value::Number(now as f64));
        record.insert("updatedAt", Value::Number(now as f64));
        let mut save = SaveCreated {
            dependencies: &mut self.dependencies,
            resolved,
            source_workspace_id,
            cancel,
            workspace: Value::Object(record),
            worktree: &worktree,
            provisioned: &provisioned,
        };
        let saved = match commit_managed_worktree_creation(&mut save) {
            Ok(saved) => saved,
            Err(error) => {
                if !error.log_message.is_empty() {
                    let causes = error.errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
                    self.dependencies.log_error("git", &error.log_message, &causes);
                }
                return Err(WorktreeServiceError::new(error.message));
            }
        };
        self.dependencies.notify_changed(Some(&saved));
        self.announce_created(&ManagedWorktreeCreatedEvent {
            workspace: saved.clone(),
            workspace_path: worktree.workspace_path.clone(),
            source_workspace: resolved.workspace.clone(),
            source_folder_path: resolved.folder_path.clone(),
            source_root,
            worktree_path: worktree.path.clone(),
            branch: branch.to_owned(),
        });
        self.dependencies.report_analytics_event("worktree_created");
        Ok(saved)
    }

    /// `create(owner, sourceWorkspaceId, branch, requestedName?)`.
    pub fn create(
        &mut self,
        owner: &str,
        source_workspace_id: &str,
        branch: &str,
        requested_name: Option<&str>,
    ) -> ServiceResult<Workspace> {
        let (resolved, cancel) = self.dependencies.environment_run(owner, source_workspace_id)?;
        let result = self.create_in(&resolved, &cancel, source_workspace_id, branch, requested_name, None, None);
        self.dependencies.environment_settled(source_workspace_id);
        result
    }

    /// `createFromBase`: a managed worktree from a chosen base, optionally fetching it from its
    /// upstream first, through the same admission, hooks-disabled creation, provisioning and
    /// rollback path as [`Self::create`].
    pub fn create_from_base(
        &mut self,
        owner: &str,
        source_workspace_id: &str,
        mut request: WorktreeFromBaseRequest<'_>,
    ) -> ServiceResult<WorktreeFromBaseOutcome> {
        if !self.dependencies.supports_create_from_base() {
            return Err("Creating a worktree from a base branch is unavailable.".into());
        }
        if request.branch_name.is_none() && request.auto_name_seed.is_none() {
            return Err("Choose a branch name for the new worktree.".into());
        }
        let (resolved, cancel) = self.dependencies.environment_run(owner, source_workspace_id)?;
        let result = self.create_from_base_in(&resolved, &cancel, source_workspace_id, &mut request);
        self.dependencies.environment_settled(source_workspace_id);
        result
    }

    fn create_from_base_in(
        &mut self,
        resolved: &ResolvedWorkspace,
        cancel: &CancelToken,
        source_workspace_id: &str,
        request: &mut WorktreeFromBaseRequest<'_>,
    ) -> ServiceResult<WorktreeFromBaseOutcome> {
        let folder = resolved.folder_path.clone();
        let (start_commit, start_point, base_source, existing) = if request.from_origin {
            let base = self.dependencies.resolve_worktree_base(&folder, &request.base_ref, cancel)?;
            // Start at the resolved commit itself, so what is recorded before creation is exactly
            // what the worktree starts at.
            if let Some(upstream) = &base.upstream {
                let remote_name = format!("{}/{}", upstream.remote, upstream.branch);
                if let Some(progress) = request.on_progress.as_mut() {
                    progress(WorktreeFromBaseProgress {
                        phase: "fetching",
                        branch: None,
                        start_point: Some(remote_name.clone()),
                    });
                }
                let commit = self.dependencies.fetch_worktree_base(&folder, upstream, cancel);
                let existing = self.dependencies.local_branch_names(&folder, cancel);
                (commit?, remote_name, FirstMessageWorktreeBaseSource::Fetched, existing?)
            } else {
                let existing = self.dependencies.local_branch_names(&folder, cancel)?;
                (base.commit, base.name, FirstMessageWorktreeBaseSource::NoUpstream, existing)
            }
        } else {
            let base = self.dependencies.resolve_worktree_base(&folder, &request.base_ref, cancel);
            let existing = self.dependencies.local_branch_names(&folder, cancel);
            let base = base?;
            (base.commit, base.name, FirstMessageWorktreeBaseSource::Local, existing?)
        };

        let branch = match &request.branch_name {
            None => {
                let seed = request.auto_name_seed.clone().unwrap_or_default();
                crate::params::unique_branch_name(&crate::params::auto_worktree_branch_name(&seed), &existing, 100)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        WorktreeServiceError::new("Aiden could not find a free branch name for the new worktree.")
                    })?
            }
            Some(branch) => {
                // Refuse before anything is recorded, so a caller never associates an existing
                // branch (or another worktree on it) with this attempt.
                if crate::params::unique_branch_name(branch, &existing, 1).as_deref() != Some(branch.as_str()) {
                    return Err(WorktreeServiceError::new(format!("Branch “{branch}” already exists.")));
                }
                branch.clone()
            }
        };
        if cancel.is_cancelled() {
            return Err("The worktree was cancelled before it was created.".into());
        }
        let workspace_id = self.dependencies.create_workspace_id();
        let ownership_token = self.dependencies.random_uuid();
        if let Some(on_branch_resolved) = request.on_branch_resolved.as_mut() {
            on_branch_resolved(&WorktreeFromBaseAttempt {
                branch: branch.clone(),
                workspace_id: workspace_id.clone(),
                ownership_token: ownership_token.clone(),
                base_commit: start_commit.clone(),
                start_point: start_point.clone(),
                base_source,
            })?;
        }
        if let Some(progress) = request.on_progress.as_mut() {
            progress(WorktreeFromBaseProgress {
                phase: "creating",
                branch: Some(branch.clone()),
                start_point: Some(start_point.clone()),
            });
        }
        let workspace = self.create_in(
            resolved,
            cancel,
            source_workspace_id,
            &branch,
            request.requested_name.as_deref(),
            Some((&start_commit, &start_commit)),
            Some((&workspace_id, &ownership_token)),
        )?;
        let base_commit = ManagedWorktreeRecord::from_workspace(&workspace)
            .and_then(|managed| managed.created_from_head)
            .unwrap_or(start_commit);
        Ok(WorktreeFromBaseOutcome { workspace, branch, start_point, base_commit, base_source })
    }

    /// `discardInterruptedWorktree`: roll back the worktree an interrupted `createFromBase` left
    /// registered in Git but never saved, identified by its branch and ownership token.
    pub fn discard_interrupted_worktree(
        &mut self,
        owner: &str,
        source_workspace_id: &str,
        branch: &str,
        ownership_token: &str,
        base_commit: &str,
    ) -> ServiceResult<InterruptedWorktreeOutcome> {
        if !self.dependencies.supports_rollback_owned_worktree() {
            return Err("Recovering an interrupted worktree is unavailable.".into());
        }
        let (resolved, _cancel) = self.dependencies.environment_run(owner, source_workspace_id)?;
        let result = match self.dependencies.rollback_owned_worktree(
            &resolved.folder_path,
            branch,
            ownership_token,
            base_commit,
        ) {
            Ok(OwnedWorktreeRollback::Absent) => Ok(InterruptedWorktreeOutcome::Absent),
            Ok(OwnedWorktreeRollback::RolledBack) => Ok(InterruptedWorktreeOutcome::RolledBack),
            // A changed or partially provisioned checkout is kept on purpose; a retry cannot
            // remove it.
            Err(error) if error.preserved => Ok(InterruptedWorktreeOutcome::Preserved),
            Err(error) => Err(error),
        };
        self.dependencies.environment_settled(source_workspace_id);
        result
    }

    /// `remove(owner, workspaceId, validateWorkspace, { force })`.
    pub fn remove(
        &mut self,
        owner: &str,
        workspace_id: &str,
        validate_workspace: Option<&mut ValidateWorkspace<'_>>,
        force: bool,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        let (workspace, cancel) = self.dependencies.environment_run_record(owner, workspace_id)?;
        let result = self.remove_record(workspace_id, &workspace, &cancel, validate_workspace, force);
        self.dependencies.environment_settled(workspace_id);
        result
    }

    fn remove_record(
        &mut self,
        workspace_id: &str,
        workspace: &Workspace,
        cancel: &CancelToken,
        validate_workspace: Option<&mut ValidateWorkspace<'_>>,
        force: bool,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        if let Some(validate) = validate_workspace {
            validate(workspace)?;
        }
        let Some(managed) = ManagedWorktreeRecord::from_workspace(workspace) else {
            return Err("This workspace is not an Aiden-managed worktree.".into());
        };
        self.dependencies.begin_workspace_mutation(workspace_id);
        let mut follow_through = false;
        let mut committed = false;
        let outcome =
            self.remove_admitted(workspace_id, workspace, &managed, cancel, force, &mut follow_through, &mut committed);
        let finished = if follow_through {
            self.dependencies.finish_workspace_follow_through(workspace_id, committed)
        } else {
            Ok(())
        };
        self.dependencies.finish_workspace_mutation(workspace_id);
        // Local and Remote deletions both land here.
        self.dependencies.close_workspace_git_watcher(workspace_id);
        let result = outcome?;
        finished?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments, reason = "the TS closure captures these")]
    fn remove_admitted(
        &mut self,
        workspace_id: &str,
        workspace: &Workspace,
        managed: &ManagedWorktreeRecord,
        cancel: &CancelToken,
        force: bool,
        follow_through: &mut bool,
        committed: &mut bool,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        self.dependencies.cancel_workspace_operations(workspace_id, cancel)?;
        // `withWorkspaceScheduleRestoration`: armed before any fallible cancellation or settlement;
        // a successful destructive mutation keeps the workspace paused.
        let mut restore_on_exit = workspace.get("permission").and_then(Value::as_str) != Some("none");
        let result = self.remove_scheduled(workspace_id, workspace, managed, cancel, force, follow_through, committed);
        if *committed {
            restore_on_exit = false;
        }
        if restore_on_exit && let Err(error) = self.dependencies.resume_workspace_schedules(workspace_id) {
            self.dependencies.log_error(
                "schedule",
                "Could not restore scheduled tasks after managed worktree deletion failed.",
                &error.message,
            );
        }
        let result = result?;
        self.dependencies.notify_changed(None);
        Ok(result)
    }

    #[allow(clippy::too_many_arguments, reason = "the TS closure captures these")]
    fn remove_scheduled(
        &mut self,
        workspace_id: &str,
        workspace: &Workspace,
        managed: &ManagedWorktreeRecord,
        cancel: &CancelToken,
        force: bool,
        follow_through: &mut bool,
        committed: &mut bool,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        self.dependencies.close_workspace_terminals(workspace_id)?;
        self.dependencies.cancel_workspace_generation(workspace_id)?;
        *follow_through = self.dependencies.close_workspace_follow_through(workspace_id)?;
        self.dependencies.cancel_workspace_schedules(workspace_id)?;

        // Deletion policy classification. This advisory read happens before any mutation; the Git
        // layer re-verifies everything at the quarantine and authorization boundaries.
        let provisioned_ignored = managed.provisioned_files.clone().unwrap_or_default();
        let dirty = self.dependencies.dirty_state(&managed.repository_path, &managed.worktree_path)?;
        // Status collapses ignored directories to `dir/` records while the allowlist names
        // provisioned files: expand to file granularity. An explicit force skips the advisory scan.
        let mut unknown_ignored = dirty.ignored > dirty.ignored_paths.len();
        if !unknown_ignored && !force {
            let expanded = self.dependencies.expand_ignored_paths(
                &managed.repository_path,
                &managed.worktree_path,
                &dirty.ignored_paths,
            )?;
            unknown_ignored = match expanded {
                None => true,
                Some(entries) => entries.iter().any(|entry| !provisioned_ignored.contains(entry)),
            };
        }
        let needs_snapshot = dirty.uncommitted > 0 || dirty.ignored > 0;

        let lifecycle = if force {
            let mut lifecycle = ManagedWorktreeDeletionLifecycle {
                force: true,
                snapshot: None,
                provisioned_ignored: provisioned_ignored.clone(),
            };
            if needs_snapshot {
                // Force still archives what it can, but a failed snapshot must not block an
                // explicitly confirmed destructive removal.
                match self.snapshot_worktree(workspace_id, workspace, managed, &provisioned_ignored, cancel) {
                    Ok(snapshot) => lifecycle.snapshot = Some(snapshot),
                    Err(error) if error.snapshot_cleanup => return Err(error),
                    Err(error) => self.dependencies.log_error(
                        "git",
                        "A forced managed worktree deletion could not preserve a snapshot.",
                        &error.message,
                    ),
                }
            }
            Some(lifecycle)
        } else {
            if unknown_ignored {
                return Err(
                    "This managed worktree contains ignored files Aiden did not provision. Remove them or confirm a \
                     force deletion."
                        .into(),
                );
            }
            if needs_snapshot {
                let snapshot =
                    self.snapshot_worktree(workspace_id, workspace, managed, &provisioned_ignored, cancel)?;
                Some(ManagedWorktreeDeletionLifecycle {
                    force: false,
                    snapshot: Some(snapshot),
                    provisioned_ignored: provisioned_ignored.clone(),
                })
            } else {
                None
            }
        };

        let mut removal = Removal {
            dependencies: &mut self.dependencies,
            managed,
            cancel,
            lifecycle: lifecycle.as_ref(),
            workspace_id,
            folder_path: text_field(workspace, "folderPath").map(PathBuf::from),
            delete_error: None,
            committed: false,
        };
        let deletion = remove_managed_workspace(&mut removal);
        *committed = removal.committed;
        let delete_error = removal.delete_error.take();
        let deletion = match deletion {
            Ok(result) => result,
            Err(RemoveError::Failed { error, .. }) => {
                return Err(delete_error.unwrap_or_else(|| WorktreeServiceError::new(error)));
            }
            Err(RemoveError::Record { source }) => return Err(WorktreeServiceError::new(source.to_string())),
        };
        if managed.worktree_git_dir.is_some() && managed.ownership_token.is_some() {
            self.dependencies.finalize_managed_worktree_deletion(managed)?;
        }
        Ok(deletion)
    }

    fn snapshot_worktree(
        &mut self,
        workspace_id: &str,
        workspace: &Workspace,
        managed: &ManagedWorktreeRecord,
        provisioned_ignored: &[String],
        cancel: &CancelToken,
    ) -> ServiceResult<DeletionSnapshot> {
        let snapshot_root = self.dependencies.ensure_snapshot_root()?;
        let snapshot_id = self.dependencies.random_uuid();
        let snapshot_dir = snapshot_root.join(&snapshot_id);
        let mut blob_bytes: u64 = 64 * 1024;
        for relative in provisioned_ignored {
            // A provisioned file the user already removed needs no blob.
            if let Ok(metadata) = std::fs::symlink_metadata(managed.worktree_path.join(relative)) {
                blob_bytes += metadata.len();
            }
        }
        // The snapshot writes to three filesystems: blobs in the snapshot dir, loose objects in the
        // repository's common directory (which can sit on another volume than the checkout), and an
        // isolated index in the OS temp dir. Admit only when each volume can hold its share.
        let (_, common_dir) = self.dependencies.repository_paths(&managed.repository_path)?;
        let object_bytes =
            self.dependencies.snapshot_content_bytes(&managed.repository_path, &managed.worktree_path)?;
        let index_bytes = managed
            .worktree_git_dir
            .as_ref()
            .and_then(|dir| std::fs::symlink_metadata(dir.join("index")).ok())
            .map_or(64 * 1024, |metadata| metadata.len());
        self.dependencies.check_snapshot_capacity(&snapshot_root, blob_bytes)?;
        self.dependencies.check_snapshot_capacity(&common_dir, object_bytes)?;
        let temp = self.dependencies.temp_dir();
        self.dependencies.check_snapshot_capacity(&temp, index_bytes + 64 * 1024)?;
        create_private_dir(&snapshot_dir.join("files"))?;
        let identity = ManagedWorktreeRootIdentity {
            path: managed.worktree_path.clone(),
            device: managed.worktree_device.map(|device| device.to_string()).unwrap_or_default(),
            inode: managed.worktree_inode.map(|inode| inode.to_string()).unwrap_or_default(),
        };
        let mut provisioned = Vec::new();
        for relative in provisioned_ignored {
            if std::fs::symlink_metadata(managed.worktree_path.join(relative)).is_err() {
                continue;
            }
            provisioned.push(
                capture_provisioned_file(&snapshot_dir, &identity, relative)
                    .map_err(|error| WorktreeServiceError::with_code(error.code.as_str(), error.message))?,
            );
        }
        let capture = self.dependencies.capture_worktree_snapshot(
            &managed.repository_path,
            &managed.worktree_path,
            &snapshot_id,
            cancel,
        )?;
        let relative_workspace = text_field(workspace, "folderPath")
            .map(|folder| relative_path(&managed.worktree_path, Path::new(folder)))
            .unwrap_or_default();
        let workspace_subpath = if relative_workspace == ".."
            || relative_workspace.starts_with("../")
            || Path::new(&relative_workspace).is_absolute()
        {
            String::new()
        } else {
            relative_workspace
        };
        let published = self.dependencies.now().and_then(|created_at| {
            persist_managed_worktree_snapshot(
                &snapshot_root,
                &ManagedWorktreeSnapshot {
                    id: snapshot_id.clone(),
                    workspace_id: workspace_id.to_owned(),
                    repository_path: managed.repository_path.to_string_lossy().into_owned(),
                    worktree_path: managed.worktree_path.to_string_lossy().into_owned(),
                    workspace_subpath,
                    branch: managed.branch.clone(),
                    original_head: capture.head.clone(),
                    snapshot_ref: capture.snapshot_ref.clone(),
                    snapshot_commit: capture.commit.clone(),
                    snapshot_tree: capture.tree.clone(),
                    created_at,
                    provisioned_files: provisioned,
                    state: "ready".to_owned(),
                },
            )
            .map_err(|error| WorktreeServiceError::with_code(error.code.as_str(), error.message))
        });
        if let Err(error) = published {
            // A snapshot without its manifest is unusable, so a failed publication must not leak the
            // synthetic ref and private blobs this attempt already wrote.
            let deleted = self
                .dependencies
                .delete_snapshot_ref(&managed.repository_path, &snapshot_id, &capture.commit)
                .map_err(WorktreeServiceError::snapshot_cleanup)?;
            if !deleted {
                return Err(WorktreeServiceError::snapshot_cleanup(error));
            }
            std::fs::remove_dir_all(&snapshot_dir)
                .map_err(|cleanup| WorktreeServiceError::snapshot_cleanup(cleanup.to_string().into()))?;
            return Err(error);
        }
        Ok(DeletionSnapshot {
            id: snapshot_id,
            snapshot_ref: capture.snapshot_ref,
            commit: capture.commit,
            tree: capture.tree,
        })
    }

    /// `restoreDeleted`: put a managed worktree whose folder was deleted outside Aiden back at the
    /// same path on its branch, then copy the `.worktreeinclude` files in again. The workspace keeps
    /// its id, so its chats carry on where they were.
    pub fn restore_deleted(&mut self, owner: &str, workspace_id: &str) -> ServiceResult<Workspace> {
        if !self.dependencies.supports_restore_deleted_checkout() {
            return Err("Restoring a deleted worktree is unavailable.".into());
        }
        let (workspace, cancel) = self.dependencies.environment_run_record(owner, workspace_id)?;
        // Taken before anything else: the admission has just checked that no other change holds it.
        self.dependencies.begin_workspace_mutation(workspace_id);
        let result = self.restore_admitted(&workspace, &cancel);
        self.dependencies.finish_workspace_mutation(workspace_id);
        self.dependencies.environment_settled(workspace_id);
        result
    }

    fn restore_admitted(&mut self, workspace: &Workspace, cancel: &CancelToken) -> ServiceResult<Workspace> {
        let not_restorable = || WorktreeServiceError::new("This workspace is not a worktree Aiden can restore.");
        let managed = ManagedWorktreeRecord::from_workspace(workspace).ok_or_else(not_restorable)?;
        let folder = text_field(workspace, "folderPath").map(PathBuf::from);
        let (Some(folder), true, true) =
            (folder, managed.worktree_git_dir.is_some(), managed.ownership_token.is_some())
        else {
            return Err(not_restorable());
        };
        if workspace.get("permission").and_then(Value::as_str) == Some("none") {
            return Err("This workspace has no folder access, so Aiden can't restore its worktree.".into());
        }
        if self.dependencies.workspace_path_exists(&managed.worktree_path)? {
            return Err("The worktree folder is already there.".into());
        }
        let subpath = relative_path(&managed.worktree_path, &folder);
        if subpath.starts_with("..") || Path::new(&subpath).is_absolute() {
            return Err(not_restorable());
        }
        let root = self.dependencies.ensure_worktree_root()?;
        let record = |dependencies: &mut D, worktree: &GitCreatedWorktree, provisioned: Vec<String>| {
            let mut next = workspace.as_object().cloned().unwrap_or_default();
            next.insert("folderPath", path_value(&worktree.workspace_path));
            let restored = ManagedWorktreeRecord {
                worktree_path: worktree.path.clone(),
                worktree_git_dir: Some(worktree.worktree_git_dir.clone()),
                ownership_token: Some(worktree.ownership_token.clone()),
                worktree_device: Some(worktree.worktree_device),
                worktree_inode: Some(worktree.worktree_inode),
                provisioned_files: Some(provisioned),
                ..managed.clone()
            };
            next.insert("managedWorktree", merge_managed(workspace, &restored));
            let now = dependencies.now()?;
            next.insert("updatedAt", Value::Number(now as f64));
            Ok::<Value, WorktreeServiceError>(Value::Object(next))
        };
        // Saved inside Git's lock: if the save fails, the new checkout is removed again and the
        // record still matches the missing folder.
        let mut saved: Option<Workspace> = None;
        let worktree = self.dependencies.restore_deleted_checkout(
            &managed,
            &root,
            &subpath,
            &mut |dependencies, restored| {
                let next = record(dependencies, restored, Vec::new())?;
                saved = Some(dependencies.save_workspace(next)?);
                Ok(())
            },
            cancel,
        )?;
        let mut provisioned: Vec<String> = Vec::new();
        let reserve = self.dependencies.provisioned_files_reserve();
        // The same room check creation makes before copying: on a nearly full disk the checkout
        // still comes back, without the copies.
        let copied = self.dependencies.check_create_capacity(&worktree.path, reserve).and_then(|()| {
            let (top_level, _) = self.dependencies.repository_paths(&managed.repository_path)?;
            self.dependencies
                .provision_included_files(&top_level, &worktree.path, cancel, &mut |relative| {
                    provisioned.push(relative.to_owned());
                })
                .map(|_| ())
        });
        if let Err(error) = copied {
            // The checkout is back either way; a missing local file is easier to notice and fix than
            // a worktree that stays gone.
            self.dependencies.log_error(
                "git",
                "Aiden could not copy every .worktreeinclude file into a restored worktree.",
                &error.message,
            );
        }
        if !provisioned.is_empty() {
            let next = record(&mut self.dependencies, &worktree, provisioned);
            match next.and_then(|next| self.dependencies.save_workspace(next)) {
                Ok(next) => saved = Some(next),
                // Unrecorded copies only make a later Remove ask before deleting them.
                Err(error) => self.dependencies.log_error(
                    "git",
                    "Aiden could not record the files copied into a restored worktree.",
                    &error.message,
                ),
            }
        }
        self.dependencies.notify_changed(None);
        saved.ok_or_else(|| WorktreeServiceError::new("Aiden could not record the restored worktree."))
    }
}

/// `{ ...managed, <restored fields> }`: keep every stored field the record does not model.
fn merge_managed(workspace: &Workspace, restored: &ManagedWorktreeRecord) -> Value {
    let mut merged = workspace.get("managedWorktree").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Value::Object(fields) = restored.to_value() {
        for (key, value) in fields.iter() {
            merged.insert(key.clone(), value.clone());
        }
    }
    Value::Object(merged)
}

fn create_private_dir(path: &Path) -> ServiceResult<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|error| WorktreeServiceError::new(error.to_string()))
}

/// `getWorkspace` for the first-message coordinator (TS `configStore.getWorkspace`).
pub trait WorkspaceLookup {
    /// The persisted workspace record, when it exists.
    fn get_workspace(&mut self, workspace_id: &str) -> Option<Workspace>;
}

/// The first-message coordinator's dependencies over the real service
/// (`first-message-worktree-main.ts`): `createFromBase` and `discardInterruptedWorktree` go through
/// [`WorkspaceWorktreeApplicationService`], `getWorkspace` through the workspace store.
pub struct ServiceFirstMessageWorktrees<'a, D: WorkspaceWorktreeDependencies + WorkspaceLookup> {
    /// The service.
    pub service: &'a mut WorkspaceWorktreeApplicationService<D>,
    /// The renderer document (or Remote client) that owns the send.
    pub owner: String,
}

impl<D: WorkspaceWorktreeDependencies + WorkspaceLookup> crate::first_message::FirstMessageWorktreeDependencies
    for ServiceFirstMessageWorktrees<'_, D>
{
    fn create_from_base(
        &mut self,
        source_workspace_id: &str,
        request: &crate::first_message::FirstMessageWorktreeRequest,
        seed: &str,
        on_branch_resolved: &mut dyn FnMut(crate::first_message::WorktreeFromBaseResolved) -> Result<(), String>,
        on_progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>),
    ) -> Result<crate::first_message::WorktreeFromBaseResult, (String, String)> {
        self.create_from_base_attempt(
            source_workspace_id,
            request,
            seed,
            &mut |attempt| {
                on_branch_resolved(crate::first_message::WorktreeFromBaseResolved {
                    branch: attempt.branch,
                    workspace_id: attempt.workspace_id,
                    ownership_token: attempt.ownership_token,
                    base_commit: attempt.base_commit,
                })
            },
            on_progress,
        )
    }

    fn create_from_base_attempt(
        &mut self,
        source_workspace_id: &str,
        request: &crate::first_message::FirstMessageWorktreeRequest,
        seed: &str,
        on_attempt: &mut dyn FnMut(WorktreeFromBaseAttempt) -> Result<(), String>,
        on_progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>),
    ) -> Result<crate::first_message::WorktreeFromBaseResult, (String, String)> {
        let mut resolved =
            |attempt: &WorktreeFromBaseAttempt| on_attempt(attempt.clone()).map_err(WorktreeServiceError::new);
        let mut progress = |event: WorktreeFromBaseProgress| {
            on_progress(event.phase, event.branch.as_deref(), event.start_point.as_deref());
        };
        let mut from_base = WorktreeFromBaseRequest::new(request.base_ref.clone(), request.from_origin);
        match &request.branch_name {
            Some(branch) => from_base.branch_name = Some(branch.clone()),
            None => from_base.auto_name_seed = Some(seed.to_owned()),
        }
        from_base.on_branch_resolved = Some(&mut resolved);
        from_base.on_progress = Some(&mut progress);
        let owner = self.owner.clone();
        // The coordinator tracks the phase from progress; an empty phase keeps it.
        let outcome = self
            .service
            .create_from_base(&owner, source_workspace_id, from_base)
            .map_err(|error| (error.message, String::new()))?;
        Ok(crate::first_message::WorktreeFromBaseResult {
            branch: outcome.branch,
            workspace_id: text_field(&outcome.workspace, "id").unwrap_or_default().to_owned(),
            start_point: outcome.start_point,
            base_commit: outcome.base_commit,
            base_source: outcome.base_source,
        })
    }

    fn discard_interrupted_worktree(
        &mut self,
        source_workspace_id: &str,
        record: &crate::first_message::FirstMessageWorktreeRecord,
    ) -> Result<String, String> {
        let owner = self.owner.clone();
        self.service
            .discard_interrupted_worktree(
                &owner,
                source_workspace_id,
                &record.branch,
                &record.ownership_token,
                &record.base_commit,
            )
            .map(|outcome| outcome.as_str().to_owned())
            .map_err(|error| error.message)
    }

    fn saved_workspace(&mut self, workspace_id: &str) -> Option<(String, String)> {
        let workspace = self.service.dependencies.get_workspace(workspace_id)?;
        let managed = ManagedWorktreeRecord::from_workspace(&workspace)?;
        Some((managed.branch, managed.ownership_token.unwrap_or_default()))
    }

    fn workspace_exists(&mut self, workspace_id: &str) -> bool {
        self.service.dependencies.get_workspace(workspace_id).is_some()
    }

    fn log_error(&mut self, message: &str, error: &str) {
        self.service.dependencies.log_error("git", message, error);
    }
}

#[cfg(test)]
mod tests {
    use super::relative_path;
    use std::path::Path;

    #[test]
    fn relative_path_matches_node() {
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/b")), "");
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/b/c/d")), "c/d");
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/x")), "../x");
    }
}
