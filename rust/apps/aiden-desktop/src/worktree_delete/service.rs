//! The managed-worktree transaction ([`aiden_worktrees::WorkspaceWorktreeApplicationService`]) of this
//! computer. Git, the copied files and everything a removal waits for (terminals, replies, scheduled
//! tasks) run on the caller's thread, which is never the window's; only the terminal panes are closed
//! on the window.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::source_workspace::{WorktreeSource, resolve_worktree_source};
use aiden_chats::application::{OwnedWorkspaceOperation, admit_owned_workspace_operation};
use aiden_git::{CancelToken, GitService};
use aiden_hooks::ClosedFolder;
use aiden_json::Value;
use aiden_remote_host::files::WorkspaceOwner;
use aiden_remote_host::workspace_service::{FinishFollowThrough, WorkspaceHost as _};
use aiden_skills::workspace_gate::{WORKSPACE_CHANGING, WorkspaceMutation};
use aiden_terminal::pty::close_from_elsewhere;
use aiden_worktrees::application_service::ValidateWorkspace;
use aiden_worktrees::{
    CreateWorktreeOptions, GitCreatedWorktree, GitDeleteWorktreeResult, GitWorktreeBase, GitWorktreeBaseUpstream,
    ManagedWorktreeCreatedEvent, ManagedWorktreeDeletionLifecycle, ManagedWorktreeDirtyState, ManagedWorktreeGit,
    ManagedWorktreeRecord, ManagedWorktreeSnapshotCapture, ResolvedWorkspace, ServiceResult,
    WorkspaceWorktreeApplicationService, WorkspaceWorktreeDependencies, WorktreeFromBaseRequest,
    WorktreeProvisionerDependencies, WorktreeServiceError, create_workspace_worktree_application_service,
};

use super::setup::{NewWorktree, SetupRun, WorktreeSetup};
use super::{delete_error, delete_with_git, folder_of, forget_removed_worktree, git_error};
use crate::app::App;
use crate::app_proposals::Window;
use crate::workspace_host::DesktopWorkspaceHost;

/// `workspaceOwner(event)` for the desktop window.
const OWNER: &str = "desktop";
const CHANGED_BEFORE_START: &str = "The workspace changed before the operation could start.";
/// The code of an error that came before anything changed, because the window did not answer.
pub(crate) const WINDOW_UNAVAILABLE: &str = "window_unavailable";

/// `workspaceWorktreeApplicationService`, for any thread but the window's: a removal waits for the
/// window to close its terminals.
#[derive(Clone)]
pub struct ManagedWorktrees {
    host: Arc<DesktopWorkspaceHost>,
    git: Arc<GitService>,
    window: Arc<WorkspaceOwner>,
    /// The person's hooks, which set up a new worktree and stop before one goes.
    setup: WorktreeSetup,
}

impl ManagedWorktrees {
    /// Those of this window's profile.
    pub fn of(s: &App) -> Self {
        Self {
            host: Arc::clone(&s.workspace_changes.host),
            git: crate::workspace_folder::shared_git_service(s),
            window: Arc::default(),
            setup: s.services.worktree_setup.clone(),
        }
    }

    fn service<'a>(
        &'a self,
        phone: Option<&'a WorkspaceOwner>,
    ) -> WorkspaceWorktreeApplicationService<DesktopWorktrees<'a>> {
        create_workspace_worktree_application_service(DesktopWorktrees {
            parts: self,
            owner: phone.unwrap_or(&self.window),
            admitted: BTreeMap::new(),
            mutations: BTreeMap::new(),
            closed: BTreeMap::new(),
            follow_through: None,
            planned: None,
            edits_go_too: false,
        })
    }

    /// Makes a worktree, then waits for the person's hooks that set it up. The window lists it
    /// meanwhile, so it can be deleted, which stops them.
    fn created<'a>(
        &'a self,
        phone: Option<&'a WorkspaceOwner>,
        create: impl FnOnce(&mut WorkspaceWorktreeApplicationService<DesktopWorktrees<'a>>) -> ServiceResult<Value>,
    ) -> ServiceResult<Value> {
        let mut service = self.service(phone);
        let workspace = create(&mut service)?;
        let planned = service.dependencies.planned.take();
        drop(service);
        if let Some(setup) = planned {
            setup.run();
        }
        Ok(workspace)
    }

    /// `create(owner, source, branch, name)` (`git:createWorktree`), set up and ready.
    ///
    /// # Errors
    /// The application service's refusal (bad branch, dirty source, capacity, …).
    pub fn create(
        &self,
        phone: Option<&WorkspaceOwner>,
        source_workspace_id: &str,
        branch: &str,
        name: Option<&str>,
    ) -> ServiceResult<Value> {
        self.created(phone, |service| service.create(OWNER, source_workspace_id, branch, name))
    }

    /// `createFromBase`: a managed worktree that starts from a chosen branch.
    ///
    /// # Errors
    /// The application service's refusal (unknown base, bad branch, capacity, …).
    pub(crate) fn create_from_base(
        &self,
        source_workspace_id: &str,
        request: WorktreeFromBaseRequest<'_>,
    ) -> ServiceResult<Value> {
        self.created(None, |service| {
            service.create_from_base(OWNER, source_workspace_id, request).map(|created| created.workspace)
        })
    }

    /// `remove(owner, id, validate, { force: false })` (`git:deleteManagedWorktree`). A worktree with
    /// changes stays.
    ///
    /// # Errors
    /// The refusal of `validate` or of the application service.
    pub fn remove(
        &self,
        phone: Option<&WorkspaceOwner>,
        workspace_id: &str,
        validate: Option<&mut ValidateWorkspace<'_>>,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        // `trackDesignOperation`: the design canvas stays open for the whole transaction.
        let _design = self.host.track_design_operation();
        self.service(phone).remove(OWNER, workspace_id, validate, false)
    }

    /// [`Self::remove`] once the person confirmed it in the window: the question named the unsaved
    /// edit of the Files panel, so that goes too, without another word.
    ///
    /// # Errors
    /// The refusal of the application service.
    pub fn remove_with_unsaved_edits(&self, workspace_id: &str) -> ServiceResult<GitDeleteWorktreeResult> {
        let _design = self.host.track_design_operation();
        let mut service = self.service(None);
        service.dependencies.edits_go_too = true;
        service.remove(OWNER, workspace_id, None, false)
    }

    /// `restoreDeleted(owner, id)` (`workspaces:restoreDeletedWorktree`).
    ///
    /// # Errors
    /// The application service's refusal.
    pub fn restore_deleted(&self, workspace_id: &str) -> ServiceResult<Value> {
        self.service(None).restore_deleted(OWNER, workspace_id)
    }
}

/// `closeForWorkspaceAndWait(id)`: the window closes the panes, this thread waits for the shells.
fn close_terminals_and_wait(window: &Window, workspace_id: &str) -> ServiceResult<()> {
    let mut answered = true;
    let closed = close_from_elsewhere(|| {
        let id = workspace_id.to_owned();
        let closing = window.call(move |s| Ok(s.terminal.close_workspace_to_wait(&id)));
        answered = closing.is_ok();
        closing
    });
    closed.map_err(|message| match answered {
        true => message.into(),
        false => WorktreeServiceError::with_code(WINDOW_UNAVAILABLE, message),
    })
}

/// The desktop host steps of the managed-worktree application service (TS
/// `workspace-worktree-application-service-main.ts`): one transaction.
struct DesktopWorktrees<'a> {
    parts: &'a ManagedWorktrees,
    /// The phone or window that asked. Removing the phone stops the transaction.
    owner: &'a WorkspaceOwner,
    admitted: BTreeMap<String, OwnedWorkspaceOperation>,
    /// The workspaces this transaction holds closed to new work.
    mutations: BTreeMap<String, WorkspaceMutation>,
    /// Their folders, in which no background hook starts.
    closed: BTreeMap<String, ClosedFolder>,
    follow_through: Option<FinishFollowThrough>,
    /// The hooks of the worktree this transaction made.
    planned: Option<SetupRun>,
    /// The person was asked about the unsaved edit in the worktree. Otherwise its loss is said.
    edits_go_too: bool,
}

impl DesktopWorktrees<'_> {
    fn host(&self) -> &DesktopWorkspaceHost {
        &self.parts.host
    }

    fn managed_git(&self) -> ManagedWorktreeGit<'_> {
        ManagedWorktreeGit::new(&self.parts.git)
    }

    fn record(&self, workspace_id: &str) -> ServiceResult<Value> {
        let workspace = self.host().get_workspace(workspace_id)?;
        workspace
            .map(Value::Object)
            .ok_or_else(|| WorktreeServiceError::new(format!("Workspace {workspace_id} was not found.")))
    }

    fn resolve_record(&self, workspace_id: &str) -> ServiceResult<ResolvedWorkspace> {
        let workspace = self.record(workspace_id)?;
        if workspace.get("permission").and_then(Value::as_str) == Some("none") {
            return Err("This workspace does not allow local file access.".into());
        }
        if let Some(record) = workspace.as_object() {
            crate::worktree_send::assert_workspace_admission(record)?;
        }
        let folder = workspace.get("folderPath").and_then(Value::as_str).unwrap_or_default();
        let folder_path = std::fs::canonicalize(folder).map_err(|error| error.to_string())?;
        Ok(ResolvedWorkspace { folder_path, workspace })
    }

    fn user_data_dir(&self, name: &str) -> ServiceResult<PathBuf> {
        let root = self.host().user_data().join(name);
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        Ok(root)
    }

    /// Runs `find` with the workspace admitted; the admission ends with a refusal.
    fn admitted<T>(
        &mut self,
        workspace_id: &str,
        find: impl FnOnce(&Self) -> ServiceResult<T>,
    ) -> ServiceResult<(T, CancelToken)> {
        let changing = |this: &Self| this.host().mutations().is_changing(Some(workspace_id));
        if changing(self) {
            return Err(WORKSPACE_CHANGING.into());
        }
        let admission = admit_owned_workspace_operation(self.host().operations(), self.owner, workspace_id);
        let cancel = CancelToken::new();
        let stopped = cancel.clone();
        admission.on_abort(move || stopped.cancel());
        let found = find(self)?;
        if admission.aborted() || changing(self) {
            return Err(CHANGED_BEFORE_START.into());
        }
        self.admitted.insert(workspace_id.to_owned(), admission);
        Ok((found, cancel))
    }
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

impl WorkspaceWorktreeDependencies for DesktopWorktrees<'_> {
    fn resolve(&mut self, workspace_id: &str, _for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>> {
        self.resolve_record(workspace_id).map(Some)
    }
    fn environment_run(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)> {
        self.admitted(workspace_id, |this| this.resolve_record(workspace_id))
    }
    fn environment_run_record(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(Value, CancelToken)> {
        self.admitted(workspace_id, |this| this.record(workspace_id))
    }
    fn environment_settled(&mut self, workspace_id: &str) {
        self.admitted.remove(workspace_id);
    }
    fn root_source_workspace_id(&mut self, workspace_id: &str, _workspace: &Value) -> Option<String> {
        let workspaces = self.host().stores().list_workspaces().ok()?;
        match resolve_worktree_source(workspace_id, &workspaces) {
            WorktreeSource::Resolved(root) => Some(root),
            WorktreeSource::NotWorktree | WorktreeSource::Unresolved => None,
        }
    }
    fn ensure_worktree_root(&mut self) -> ServiceResult<PathBuf> {
        self.user_data_dir("worktrees")
    }
    fn ensure_snapshot_root(&mut self) -> ServiceResult<PathBuf> {
        self.user_data_dir("worktree-snapshots")
    }
    fn create_worktree(
        &mut self,
        folder_path: &Path,
        root: &Path,
        branch: &str,
        cancel: &CancelToken,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree> {
        self.managed_git().create_worktree(folder_path, root, branch, Some(cancel), options)
    }
    fn supports_create_from_base(&self) -> bool {
        true
    }
    fn resolve_worktree_base(
        &mut self,
        folder_path: &Path,
        base_ref: &str,
        cancel: &CancelToken,
    ) -> ServiceResult<GitWorktreeBase> {
        self.managed_git().resolve_worktree_base(folder_path, base_ref, Some(cancel))
    }
    fn fetch_worktree_base(
        &mut self,
        folder_path: &Path,
        upstream: &GitWorktreeBaseUpstream,
        cancel: &CancelToken,
    ) -> ServiceResult<String> {
        self.managed_git().fetch_worktree_base(folder_path, upstream, Some(cancel))
    }
    fn local_branch_names(&mut self, folder_path: &Path, cancel: &CancelToken) -> ServiceResult<Vec<String>> {
        self.managed_git().local_branch_names(folder_path, Some(cancel))
    }
    fn rollback_worktree(
        &mut self,
        folder_path: &Path,
        created: &GitCreatedWorktree,
        provisioned_ignored: &[String],
    ) -> ServiceResult<()> {
        self.managed_git().rollback_worktree(folder_path, created, provisioned_ignored)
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
        let Some(git_dir) = managed.worktree_git_dir.as_deref() else {
            return delete_with_git(&self.parts.git, managed, Some(cancel));
        };
        self.parts
            .git
            .delete_managed_worktree_with_lifecycle(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                managed.created_from_head.as_deref().unwrap_or_default(),
                Some(git_dir),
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
        self.parts.git.managed_worktree_deletion_pending(&managed.worktree_path, git_dir, token).map_err(git_error)
    }
    fn managed_worktree_registered(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        self.parts
            .git
            .managed_worktree_registered(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                managed.worktree_git_dir.as_deref(),
                managed.ownership_token.as_deref(),
                None,
            )
            .map_err(git_error)
    }
    fn managed_worktree_usable(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<bool> {
        self.parts
            .git
            .managed_worktree_usable(
                &managed.repository_path,
                &managed.worktree_path,
                &managed.branch,
                managed.worktree_git_dir.as_deref(),
                managed.ownership_token.as_deref(),
                managed.worktree_device,
                managed.worktree_inode,
                None,
            )
            .map_err(git_error)
    }
    fn finalize_managed_worktree_deletion(&mut self, managed: &ManagedWorktreeRecord) -> ServiceResult<()> {
        let (Some(git_dir), Some(token)) = (&managed.worktree_git_dir, &managed.ownership_token) else {
            return Ok(());
        };
        self.parts.git.finalize_managed_worktree_deletion(&managed.worktree_path, git_dir, token).map_err(git_error)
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
            .map(|_| ())
            .map_err(|error| WorktreeServiceError::with_code(error.code(), error.to_string()))
    }
    fn check_snapshot_capacity(&mut self, root: &Path, estimated_bytes: u64) -> ServiceResult<()> {
        aiden_worktrees::try_check_snapshot_capacity(root, estimated_bytes)
            .map(|_| ())
            .map_err(|error| WorktreeServiceError::with_code(error.code(), error.to_string()))
    }
    fn provision_included_files(
        &mut self,
        source_root: &Path,
        worktree_path: &Path,
        cancel: &CancelToken,
        on_provisioned: &mut dyn FnMut(&str),
    ) -> ServiceResult<Vec<String>> {
        let mut deps = Provisioner(self.managed_git());
        aiden_worktrees::provision_worktree_included_files(
            &mut deps,
            source_root,
            worktree_path,
            on_provisioned,
            &mut || cancel.is_cancelled(),
        )
        .map(|provisioned| provisioned.provisioned)
        .map_err(|error| WorktreeServiceError::with_code(error.code.as_str(), error.message))
    }
    fn repository_paths(&mut self, folder_path: &Path) -> ServiceResult<(PathBuf, PathBuf)> {
        self.managed_git().repository_paths(folder_path)
    }
    fn dirty_state(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
    ) -> ServiceResult<ManagedWorktreeDirtyState> {
        self.managed_git().managed_worktree_dirty_state(repository_path, worktree_path)
    }
    fn expand_ignored_paths(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        self.managed_git().expand_managed_worktree_ignored(repository_path, worktree_path, ignored_paths)
    }
    fn snapshot_content_bytes(&mut self, repository_path: &Path, worktree_path: &Path) -> ServiceResult<u64> {
        self.managed_git().managed_worktree_dirty_bytes(repository_path, worktree_path)
    }
    fn capture_worktree_snapshot(
        &mut self,
        repository_path: &Path,
        worktree_path: &Path,
        snapshot_id: &str,
        cancel: &CancelToken,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture> {
        self.managed_git().capture_managed_worktree_snapshot(repository_path, worktree_path, snapshot_id, Some(cancel))
    }
    fn delete_snapshot_ref(
        &mut self,
        repository_path: &Path,
        snapshot_id: &str,
        expected_commit: &str,
    ) -> ServiceResult<bool> {
        self.managed_git().delete_managed_worktree_snapshot_ref(repository_path, snapshot_id, expected_commit)
    }
    fn supports_restore_deleted_checkout(&self) -> bool {
        true
    }
    fn restore_deleted_checkout(
        &mut self,
        managed: &ManagedWorktreeRecord,
        root: &Path,
        workspace_subpath: &str,
        commit: &mut dyn FnMut(&mut Self, &GitCreatedWorktree) -> ServiceResult<()>,
        _cancel: &CancelToken,
    ) -> ServiceResult<GitCreatedWorktree> {
        restore_checkout(self, managed, root, workspace_subpath, commit)
    }
    fn save_workspace(&mut self, workspace: Value) -> ServiceResult<Value> {
        self.host().stores().save_workspace(&workspace, None).map_err(|error| error.to_string().into())
    }
    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()> {
        let host = self.host();
        let folder = folder_of(host, workspace_id);
        host.remove_workspace(workspace_id)?;
        // Before the window reads the workspaces again.
        if let Some(window) = host.window().filter(|_| self.edits_go_too) {
            let id = workspace_id.to_owned();
            window.post(move |app| {
                if let Some(folder) = app.workspace_by_id(&id).and_then(|workspace| workspace.folder_path.clone()) {
                    app.forget_files_of(folder.as_ref());
                }
            });
        }
        // `removeWorkspace`: the record goes, then what belongs to it.
        forget_removed_worktree(host, workspace_id, folder.as_deref());
        // The window takes down what still shows it.
        host.close_terminals(workspace_id);
        Ok(())
    }
    fn revoke_design_grants(&mut self, workspace_root: &Path) {
        self.host().revoke_design_grants(&workspace_root.to_string_lossy());
    }
    fn begin_workspace_mutation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        let mutation = self.host().mutations().begin(workspace_id).map_err(|refused| refused.to_string())?;
        self.mutations.insert(workspace_id.to_owned(), mutation);
        Ok(())
    }
    fn finish_workspace_mutation(&mut self, workspace_id: &str) {
        self.closed.remove(workspace_id);
        self.mutations.remove(workspace_id);
    }
    fn workspace_is_changing(&mut self, workspace_id: &str) -> bool {
        self.host().mutations().is_changing(Some(workspace_id))
    }
    fn cancel_workspace_operations(&mut self, workspace_id: &str, _except: &CancelToken) -> ServiceResult<()> {
        let own = self.admitted.get(workspace_id).map(OwnedWorkspaceOperation::admission);
        self.host().operations().cancel_and_settle(workspace_id, own, None)?;
        // Main leaves these running in the folder it deletes: background hooks and design mode's
        // apps (the project's own dev servers). The replies end only after this; what they would
        // still start is refused, a hook by the closed folder and an app by the mutation.
        let Some(workspace) = self.host().get_workspace(workspace_id).ok().flatten() else { return Ok(()) };
        let workspace = Value::Object(workspace);
        let folder = workspace.get("folderPath").and_then(Value::as_str).unwrap_or_default();
        let worktree = ManagedWorktreeRecord::from_workspace(&workspace);
        let worktree = worktree.map_or_else(|| PathBuf::from(folder), |managed| managed.worktree_path);
        if let Some(closed) = self.parts.setup.close(&worktree)? {
            self.closed.insert(workspace_id.to_owned(), closed);
        }
        Ok(self.host().forget_design_apps(workspace_id, folder)?)
    }
    fn close_workspace_git_watcher(&mut self, workspace_id: &str) {
        if let Some(window) = self.host().window() {
            let id = workspace_id.to_owned();
            window.post(move |app| app.close_git_watch(&id));
        }
    }
    fn close_workspace_terminals(&mut self, workspace_id: &str) -> ServiceResult<()> {
        let Some(window) = self.host().window() else { return Ok(()) };
        close_terminals_and_wait(&window, workspace_id)
    }
    fn cancel_workspace_generation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        Ok(self.host().cancel_generations(workspace_id)?)
    }
    fn close_workspace_follow_through(&mut self, workspace_id: &str) -> ServiceResult<bool> {
        self.follow_through = self.host().close_follow_through(workspace_id)?;
        Ok(self.follow_through.is_some())
    }
    fn finish_workspace_follow_through(&mut self, _workspace_id: &str, committed: bool) -> ServiceResult<()> {
        Ok(self.follow_through.take().map_or(Ok(()), |finish| finish(committed))?)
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
    fn notify_changed(&mut self, _created_workspace: Option<&Value>) {
        self.host().changed();
    }
    /// The source workspace's WorktreeSetup hooks; [`ManagedWorktrees::created`] runs them.
    fn on_worktree_created(&mut self, event: &ManagedWorktreeCreatedEvent) -> ServiceResult<()> {
        let id = |workspace: &Value| workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.planned = self.parts.setup.plan(NewWorktree {
            source_workspace_id: &id(&event.source_workspace),
            workspace_id: &id(&event.workspace),
            source_root: &event.source_root,
            worktree_path: &event.worktree_path,
            workspace_path: &event.workspace_path,
            branch: &event.branch,
        });
        Ok(())
    }
    fn log_error(&mut self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message}: {}", aiden_shared::redaction::redact_diagnostic_text(error));
    }
}

/// `restoreDeletedCheckout` over the shared GitService: the branch is checked out again at the
/// same path (Git's stale record set aside first), the new checkout gets a fresh ownership token
/// and identity, and the record is saved before it returns. A failed save keeps the folder: Aiden
/// never deletes a checkout an editor may already have written into.
fn restore_checkout<'a>(
    host: &mut DesktopWorktrees<'a>,
    managed: &ManagedWorktreeRecord,
    root: &Path,
    workspace_subpath: &str,
    commit: &mut dyn FnMut(&mut DesktopWorktrees<'a>, &GitCreatedWorktree) -> ServiceResult<()>,
) -> ServiceResult<GitCreatedWorktree> {
    let (Some(git_dir), Some(token)) = (managed.worktree_git_dir.as_ref(), managed.ownership_token.as_ref()) else {
        return Err(WorktreeServiceError::with_code(
            "command_failed",
            "This workspace is not a worktree Aiden can restore.",
        ));
    };
    let git = Arc::clone(&host.parts.git);
    let mut save = |restored: &aiden_git::GitCreatedWorktree| -> Result<(), aiden_git::GitError> {
        let converted = worktree_record(restored);
        commit(host, &converted)
            .map_err(|error| aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, error.message))
    };
    let restored = git
        .restore_deleted_managed_worktree_checkout(
            &managed.repository_path,
            root,
            &managed.worktree_path,
            &managed.branch,
            git_dir,
            token,
            workspace_subpath,
            &mut save,
            None,
        )
        .map_err(git_error)?;
    Ok(worktree_record(&restored))
}

/// The application-service shape of a Git-created checkout.
fn worktree_record(restored: &aiden_git::GitCreatedWorktree) -> GitCreatedWorktree {
    GitCreatedWorktree {
        path: restored.path.clone(),
        workspace_path: restored.workspace_path.clone(),
        repository_path: restored.repository_path.clone(),
        worktree_git_dir: restored.worktree_git_dir.clone(),
        ownership_token: restored.ownership_token.clone(),
        worktree_device: restored.worktree_device,
        worktree_inode: restored.worktree_inode,
        created_from_head: restored.created_from_head.clone(),
        head: restored.head.clone(),
        branch: restored.branch.clone(),
    }
}
