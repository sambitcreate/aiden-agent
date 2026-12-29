//! Managed worktrees a paired phone makes and removes on `aiden serve`
//! (`packages/cli/src/remote-worktrees.ts`): the shared worktree application service over the
//! server's own workspaces, replies and scheduled tasks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chats::application::{
    SETTLEMENT_TIMEOUT_MESSAGE, WorkspaceOperationAdmission, WorkspaceOperationDocumentOwner as _,
};
use aiden_git::{CancelToken, GitService, ManagedDeleteError};
use aiden_hooks::surface::{WorktreeSetupHookInput, run_worktree_setup_hooks_with_result};
use aiden_hooks::{ClosedFolder, HookService};
use aiden_json::{Object, Value};
use aiden_remote_host::files::{WorkspaceEnvironmentService, WorkspaceOwner};
use aiden_remote_host::git::{RemoteWorktreesPort, ValidateWorktree};
use aiden_remote_host::operations::ActionError;
use aiden_remote_host::workspace_service::WorkspaceHost as _;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::ErrorCode;
use aiden_skills::workspace_gate::{WORKSPACE_CHANGING, WorkspaceMutation};
use aiden_worktrees::application_service::ManagedWorktreeCreatedEvent;
use aiden_worktrees::{
    CreateWorktreeOptions, GitCreatedWorktree, GitDeleteWorktreeResult, ManagedWorktreeDeletionLifecycle,
    ManagedWorktreeDirtyState, ManagedWorktreeGit, ManagedWorktreeRecord, ManagedWorktreeSnapshotCapture,
    ResolvedWorkspace, ServiceResult, WorkspaceWorktreeDependencies, WorktreeProvisionerDependencies,
    WorktreeServiceError, create_workspace_worktree_application_service,
};

use super::DaemonChats;
use super::workspaces::{CliWorkspaceHost, run_to_end};

/// How long a stopped background hook may take to end before its folder is deleted.
const HOOK_SETTLEMENT: Duration = Duration::from_secs(5);

const CHANGED_BEFORE_START: &str = "The workspace changed before the operation could start.";

/// `managedWorktreeUsable`: whether the checkout behind `managed` is still the one Aiden made.
pub(super) fn worktree_is_usable(git: &GitService, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
    git.managed_worktree_usable(
        &managed.repository_path,
        &managed.worktree_path,
        &managed.branch,
        managed.worktree_git_dir.as_deref(),
        managed.ownership_token.as_deref(),
        managed.worktree_device,
        managed.worktree_inode,
        None,
    )
    .map_err(WorktreeServiceError::from)
}

/// Ends the background hooks that still work in `worktree`, which is about to be deleted, and starts
/// none there while the answer is held.
pub(crate) fn close_worktree(hooks: &HookService, worktree: &Path) -> Result<ClosedFolder, String> {
    run_to_end(async {
        tokio::time::timeout(HOOK_SETTLEMENT, hooks.dispatcher().close_folder(worktree))
            .await
            .map_err(|_| SETTLEMENT_TIMEOUT_MESSAGE.to_owned())
    })
}

/// `createCliRemoteWorktrees`.
pub(super) struct ServeWorktrees {
    pub(super) workspaces: Arc<CliWorkspaceHost>,
    pub(super) environment: Arc<WorkspaceEnvironmentService>,
    pub(super) git: Arc<GitService>,
    /// Its hook service runs the source workspace's WorktreeSetup hooks.
    pub(super) chats: Arc<DaemonChats>,
}

impl ServeWorktrees {
    fn transaction<'a>(&'a self, owner: &'a WorkspaceOwner) -> Transaction<'a> {
        Transaction {
            parts: self,
            owner,
            admitted: BTreeMap::new(),
            changing: BTreeMap::new(),
            closed: BTreeMap::new(),
        }
    }

    fn refusal(&self, error: &WorktreeServiceError) -> HostError {
        refusal(error, |message| self.workspaces.log("remote", message))
    }
}

impl RemoteWorktreesPort for ServeWorktrees {
    fn create(&self, owner: &WorkspaceOwner, source_workspace_id: &str, branch: &str, name: &str) -> HostResult<Value> {
        create_workspace_worktree_application_service(self.transaction(owner))
            .create("", source_workspace_id, branch, Some(name))
            .map_err(|error| self.refusal(&error))
    }

    fn remove(
        &self,
        owner: &WorkspaceOwner,
        workspace_id: &str,
        validate: ValidateWorktree,
    ) -> Result<Value, ActionError> {
        // The worktree service's own errors carry no wire code, so a refusal of `validate` is kept.
        let refused = Mutex::new(None);
        let mut check = |workspace: &Value| -> ServiceResult<()> {
            let none = Object::new();
            validate(workspace.as_object().unwrap_or(&none)).map_err(|error| {
                let message = error.to_string();
                *refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                WorktreeServiceError::new(message)
            })
        };
        let removed = create_workspace_worktree_application_service(self.transaction(owner)).remove(
            "",
            workspace_id,
            Some(&mut check),
            false,
        );
        match removed {
            Ok(removed) => Ok(aiden_json::json!({ "branchDeleted": removed.branch_deleted })),
            Err(error) => {
                let refused = refused.into_inner().unwrap_or_else(PoisonError::into_inner);
                Err(refused.unwrap_or_else(|| self.refusal(&error)).into())
            }
        }
    }
}

/// `mapGitError` over what the worktree service reports. Why an unexpected failure happened stays
/// on this computer.
fn refusal(error: &WorktreeServiceError, log: impl FnOnce(&str)) -> HostError {
    let git = |message: &str| HostError::service(ErrorCode::GitCapabilityDenied, message, 409);
    match error.code.as_deref() {
        Some("insufficient_disk_space") => git(
            "There is not enough free disk space on your computer for this managed worktree. Free space and try again.",
        ),
        Some("capacity_unavailable") => git(
            "Your computer could not verify disk capacity for this managed worktree. Check its storage and try again.",
        ),
        Some("stale_snapshot" | "dirty_worktree" | "conflicted") => {
            HostError::service(ErrorCode::OperationStale, "The repository changed. Refresh Git and try again.", 409)
        }
        Some("invalid_input" | "invalid_ref") => {
            HostError::service(ErrorCode::InvalidRequest, "The Git request is invalid.", 400)
        }
        Some("aborted") => HostError::Service(
            ServiceError::new(ErrorCode::OperationStale, "The Git operation was cancelled.", 409).retryable(),
        ),
        Some("not_repo") => git("This workspace is not a Git repository."),
        Some(_) => git("This Git operation is not available for the current workspace state."),
        None => {
            log(&format!("A managed worktree change failed: {}", error.message));
            HostError::service(ErrorCode::InternalError, "Aiden could not complete this Git operation.", 500)
        }
    }
}

/// One admitted operation on a workspace, stopped when its phone is removed.
struct Admitted {
    admission: Arc<WorkspaceOperationAdmission>,
    forget_owner: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if let Some(forget) = self.forget_owner.take() {
            forget();
        }
        self.admission.release();
    }
}

/// One creation or removal, and what it holds until it is over.
struct Transaction<'a> {
    parts: &'a ServeWorktrees,
    owner: &'a WorkspaceOwner,
    admitted: BTreeMap<String, Admitted>,
    /// The workspaces this transaction holds closed to new work.
    changing: BTreeMap<String, WorkspaceMutation>,
    /// Their folders, in which no background hook starts.
    closed: BTreeMap<String, ClosedFolder>,
}

impl Transaction<'_> {
    fn host(&self) -> &CliWorkspaceHost {
        &self.parts.workspaces
    }

    fn git(&self) -> ManagedWorktreeGit<'_> {
        ManagedWorktreeGit::new(&self.parts.git)
    }

    fn admit(&mut self, workspace_id: &str) -> ServiceResult<CancelToken> {
        if self.host().mutations.is_changing(Some(workspace_id)) {
            return Err(WORKSPACE_CHANGING.into());
        }
        let admission = Arc::new(self.host().operations.admit(workspace_id));
        let cancel = CancelToken::new();
        let stopped = cancel.clone();
        admission.on_abort(move || stopped.cancel());
        let live = Arc::downgrade(&admission);
        let forget = self.owner.on_invalidated(Box::new(move || {
            if let Some(admission) = live.upgrade() {
                admission.cancel();
            }
        }));
        if self.owner.is_destroyed() {
            admission.cancel();
        }
        self.admitted.insert(workspace_id.to_owned(), Admitted { admission, forget_owner: Some(forget) });
        Ok(cancel)
    }

    /// Runs `find` with the workspace admitted; the admission ends with a refusal.
    fn admitted<T>(
        &mut self,
        workspace_id: &str,
        find: impl FnOnce(&Self) -> ServiceResult<T>,
    ) -> ServiceResult<(T, CancelToken)> {
        let cancel = self.admit(workspace_id)?;
        let found = find(self).and_then(|found| {
            let changing = self.host().mutations.is_changing(Some(workspace_id));
            if cancel.is_cancelled() || changing { Err(CHANGED_BEFORE_START.into()) } else { Ok(found) }
        });
        if found.is_err() {
            self.admitted.remove(workspace_id);
        }
        Ok((found?, cancel))
    }

    fn resolved(&self, workspace_id: &str) -> ServiceResult<ResolvedWorkspace> {
        let found = self.parts.environment.resolve(workspace_id).map_err(|error| error.to_string())?;
        Ok(ResolvedWorkspace { folder_path: found.folder_path.into(), workspace: Value::Object(found.workspace) })
    }
}

/// `GitManagedWorktreeDeleteError` with its `GitServiceError` cause.
fn delete_error(error: ManagedDeleteError) -> WorktreeServiceError {
    let cause = WorktreeServiceError::with_code(error.code().as_str(), error.message());
    WorktreeServiceError::managed_delete(error.message(), error.destructive_mutation_attempted, Some(cause))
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

impl WorkspaceWorktreeDependencies for Transaction<'_> {
    fn resolve(&mut self, workspace_id: &str, _for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>> {
        self.resolved(workspace_id).map(Some)
    }
    fn environment_run(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)> {
        self.admitted(workspace_id, |this| this.resolved(workspace_id))
    }
    fn environment_run_record(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(Value, CancelToken)> {
        self.admitted(workspace_id, |this| {
            let workspace = this.host().get_workspace(workspace_id)?;
            workspace.map(Value::Object).ok_or_else(|| CHANGED_BEFORE_START.into())
        })
    }
    fn environment_settled(&mut self, workspace_id: &str) {
        self.admitted.remove(workspace_id);
    }
    fn ensure_worktree_root(&mut self) -> ServiceResult<PathBuf> {
        Ok(self.host().private_folder("worktrees")?)
    }
    fn ensure_snapshot_root(&mut self) -> ServiceResult<PathBuf> {
        Ok(self.host().private_folder("worktree-snapshots")?)
    }
    fn create_worktree(
        &mut self,
        folder_path: &Path,
        root: &Path,
        branch: &str,
        cancel: &CancelToken,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree> {
        self.git().create_worktree(folder_path, root, branch, Some(cancel), options)
    }
    fn rollback_worktree(
        &mut self,
        folder_path: &Path,
        created: &GitCreatedWorktree,
        provisioned_ignored: &[String],
    ) -> ServiceResult<()> {
        self.git().rollback_worktree(folder_path, created, provisioned_ignored)
    }
    fn delete_managed_worktree(
        &mut self,
        managed: &ManagedWorktreeRecord,
        cancel: &CancelToken,
        lifecycle: Option<&ManagedWorktreeDeletionLifecycle>,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        let lifecycle = lifecycle.map(|lifecycle| aiden_git::ManagedWorktreeDeletionLifecycle {
            force: lifecycle.force,
            snapshot: lifecycle.snapshot.as_ref().map(|snapshot| aiden_git::ManagedWorktreeDeletionSnapshot {
                id: snapshot.id.clone(),
                snapshot_ref: snapshot.snapshot_ref.clone(),
                commit: snapshot.commit.clone(),
                tree: snapshot.tree.clone(),
            }),
            provisioned_ignored: lifecycle.provisioned_ignored.clone(),
        });
        self.parts
            .git
            .delete_managed_worktree_with_lifecycle(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                managed.created_from_head.as_deref().unwrap_or_default(),
                managed.worktree_git_dir.as_deref(),
                managed.ownership_token.as_deref(),
                managed.worktree_device,
                managed.worktree_inode,
                true,
                lifecycle.as_ref(),
                Some(cancel),
            )
            .map(|result| GitDeleteWorktreeResult { branch_deleted: result.branch_deleted })
            .map_err(delete_error)
    }
    fn managed_worktree_deletion_pending(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        let (Some(git_dir), Some(token)) = (&managed.worktree_git_dir, &managed.ownership_token) else {
            return Ok(false);
        };
        Ok(self.parts.git.managed_worktree_deletion_pending(&managed.worktree_path, git_dir, token)?)
    }
    fn managed_worktree_registered(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        Ok(self.parts.git.managed_worktree_registered(
            &managed.repository_path,
            &managed.worktree_path,
            &managed.branch,
            managed.worktree_git_dir.as_deref(),
            managed.ownership_token.as_deref(),
            None,
        )?)
    }
    fn managed_worktree_usable(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        worktree_is_usable(&self.parts.git, managed)
    }
    fn finalize_managed_worktree_deletion(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<()> {
        let (Some(git_dir), Some(token)) = (&managed.worktree_git_dir, &managed.ownership_token) else {
            return Ok(());
        };
        Ok(self.parts.git.finalize_managed_worktree_deletion(&managed.worktree_path, git_dir, token)?)
    }
    fn workspace_path_exists(&mut self, path: &Path) -> ServiceResult<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.to_string().into()),
        }
    }
    fn check_create_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()> {
        aiden_worktrees::try_check_create_capacity(root, estimated_bytes)
            .map(drop)
            .map_err(|error| WorktreeServiceError::with_code(error.code(), error.to_string()))
    }
    fn check_snapshot_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()> {
        aiden_worktrees::try_check_snapshot_capacity(root, estimated_bytes)
            .map(drop)
            .map_err(|error| WorktreeServiceError::with_code(error.code(), error.to_string()))
    }
    fn provision_included_files(
        &mut self,
        source_root: &Path,
        worktree_path: &Path,
        cancel: &CancelToken,
        on_provisioned: &mut dyn FnMut(&str),
    ) -> ServiceResult<Vec<String>> {
        aiden_worktrees::provision_worktree_included_files(
            &mut Provisioner(self.git()),
            source_root,
            worktree_path,
            on_provisioned,
            &mut || cancel.is_cancelled(),
        )
        .map(|provisioned| provisioned.provisioned)
        .map_err(|error| WorktreeServiceError::with_code(error.code.as_str(), error.message))
    }
    fn repository_paths(&mut self, folder_path: &Path) -> ServiceResult<(PathBuf, PathBuf)> {
        self.git().repository_paths(folder_path)
    }
    fn dirty_state(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
    ) -> ServiceResult<ManagedWorktreeDirtyState> {
        self.git().managed_worktree_dirty_state(repository_path, worktree_path)
    }
    fn expand_ignored_paths(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        self.git().expand_managed_worktree_ignored(repository_path, worktree_path, ignored_paths)
    }
    fn snapshot_content_bytes(&mut self, repository_path: &Path, worktree_path: &Path) -> ServiceResult<u64> {
        self.git().managed_worktree_dirty_bytes(repository_path, worktree_path)
    }
    fn capture_worktree_snapshot(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        snapshot_id: &str,
        cancel: &CancelToken,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture> {
        self.git().capture_managed_worktree_snapshot(repository_path, worktree_path, snapshot_id, Some(cancel))
    }
    fn delete_snapshot_ref(
        &mut self,
        repository_path: &Path,
        snapshot_id: &str,
        expected_commit: &str,
    ) -> ServiceResult<bool> {
        self.git().delete_managed_worktree_snapshot_ref(repository_path, snapshot_id, expected_commit)
    }
    fn save_workspace(&mut self, workspace: Value) -> ServiceResult<Value> {
        let workspace = workspace.as_object().ok_or("Invalid workspace.")?;
        Ok(Value::Object(self.host().save_workspace(workspace, None)?))
    }
    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()> {
        Ok(self.host().remove_workspace(workspace_id)?)
    }
    fn begin_workspace_mutation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        let mutation = self.host().mutations.begin(workspace_id).map_err(|refusal| refusal.to_string())?;
        self.changing.insert(workspace_id.to_owned(), mutation);
        Ok(())
    }
    fn finish_workspace_mutation(&mut self, workspace_id: &str) {
        self.closed.remove(workspace_id);
        self.changing.remove(workspace_id);
    }
    fn workspace_is_changing(&mut self, workspace_id: &str) -> bool {
        self.host().mutations.is_changing(Some(workspace_id))
    }
    fn cancel_workspace_operations(&mut self, workspace_id: &str, _except: &CancelToken) -> ServiceResult<()> {
        let own = self.admitted.get(workspace_id).map(|admitted| admitted.admission.as_ref());
        self.host().operations.cancel_and_settle(workspace_id, own, None)?;
        // Main leaves the person's background hooks running in the folder it deletes.
        let workspace = self.host().get_workspace(workspace_id)?.map(Value::Object);
        let managed = workspace.as_ref().and_then(ManagedWorktreeRecord::from_workspace);
        if let (Some(managed), Some(hooks)) = (managed, self.parts.chats.hook_service()) {
            self.closed.insert(workspace_id.to_owned(), close_worktree(&hooks, &managed.worktree_path)?);
        }
        Ok(())
    }
    /// The server owns no terminals.
    fn close_workspace_terminals(&mut self, _workspace_id: &str) -> ServiceResult<()> {
        Ok(())
    }
    fn cancel_workspace_generation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        Ok(self.host().cancel_generations(workspace_id)?)
    }
    fn cancel_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()> {
        Ok(self.host().cancel_schedules(workspace_id)?)
    }
    fn resume_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()> {
        Ok(self.host().resume_schedules(workspace_id)?)
    }
    fn create_workspace_id(&mut self) -> String {
        self.host().create_id()
    }
    fn now(&mut self) -> ServiceResult<i64> {
        Ok(self.host().now())
    }
    /// The saved records tell their listeners themselves.
    fn notify_changed(&mut self, _created_workspace: Option<&Value>) {}
    fn log_error(&mut self, area: &str, message: &str, error: &str) {
        self.host().log(area, &format!("{message} {error}"));
    }
    /// The source workspace's WorktreeSetup hooks, run in the new worktree.
    fn on_worktree_created(&mut self, event: &ManagedWorktreeCreatedEvent) -> ServiceResult<()> {
        let Some(hooks) = self.parts.chats.hook_service() else { return Ok(()) };
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let input = WorktreeSetupHookInput {
            source_folder_path: path(&event.source_folder_path),
            source_root: path(&event.source_root),
            worktree_path: path(&event.worktree_path),
            workspace_path: path(&event.workspace_path),
            workspace_id: event.workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
            branch: event.branch.clone(),
        };
        let result = run_to_end(async move {
            let hooks = hooks.as_ref().clone();
            let dispatcher = Arc::new(move || {
                Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(hooks.clone()))
                    as Arc<dyn aiden_hooks::HookDispatcher>
            });
            Ok(run_worktree_setup_hooks_with_result(&input, dispatcher, None).await)
        })?;
        if !result.ran_hooks.is_empty() {
            self.parts.git.invalidate_worktree_display_cache(&event.worktree_path);
        }
        for notice in aiden_hooks::hook_lines_for_log(&result.notices) {
            self.host().log("hooks", &notice);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use aiden_git::{GitError, GitErrorCode};

    use super::*;

    /// `mapGitError` over a `GitManagedWorktreeDeleteError`.
    #[test]
    fn a_refused_deletion_is_answered_by_gits_own_code() {
        let answer = |code| {
            let error = GitError::new(code, "Why");
            let error = delete_error(ManagedDeleteError { error, destructive_mutation_attempted: false });
            let refusal = refusal(&error, |_| panic!("an expected refusal is not logged"));
            let refusal = refusal.as_service_error();
            (refusal.status, refusal.code, refusal.retryable)
        };
        assert_eq!(answer(GitErrorCode::DirtyWorktree), (409, ErrorCode::OperationStale, false));
        assert_eq!(answer(GitErrorCode::Aborted), (409, ErrorCode::OperationStale, true));
        assert_eq!(answer(GitErrorCode::CommandFailed), (409, ErrorCode::GitCapabilityDenied, false));
    }
}
