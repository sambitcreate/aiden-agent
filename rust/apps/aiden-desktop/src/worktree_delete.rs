//! Managed worktree Delete and Restore, and the launch reconciliation of interrupted deletions.
//!
//! - "Delete worktree…" in a managed worktree's sidebar ••• menu opens the `chat-sidebar.tsx`
//!   confirmation; Delete runs `git:deleteManagedWorktree` →
//!   `workspaceWorktreeApplicationService.remove(owner, id, undefined, { force: false })`.
//! - "Restore worktree" in the missing-folder notice runs `workspaces:restoreDeletedWorktree` →
//!   `workspaceWorktreeApplicationService.restoreDeleted(owner, id)`.
//! - At launch, before scheduled work starts, `reconcilePendingManagedWorktreeDeletions` finishes
//!   journaled deletions and finalizes orphaned journals (`main/index.ts`).
//!
//! The application service is [`aiden_worktrees::WorkspaceWorktreeApplicationService`]; the Git
//! side is the one shared [`aiden_git::GitService`] (`Services.git`), whose journaled quarantine
//! machine performs every deletion.

pub mod setup;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::approval_rules::ApprovalRuleOwner;
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_approvals::rules_page::{ApprovalRuleBook, file_approval_rule_store};
use aiden_approvals::source_workspace::{WorktreeSource, resolve_worktree_source, worktree_source_to_record};
use aiden_chat_orchestration::rules_file::open_rules_store;
use aiden_chats::application::WorkspaceOperationAdmission;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_git::{CancelToken, GitService};
use aiden_json::{Object, Value};
use aiden_remote_host::workspace_service::{FinishFollowThrough, WorkspaceHost as _};
use aiden_skills::workspace_gate::WORKSPACE_CHANGING;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog_small_description, dialog_footer,
};
use aiden_worktrees::deletion_recovery::{
    ManagedWorktreeDeletionRecovery, RecoveryWorkspace, reconcile_pending_managed_worktree_deletions,
};
use aiden_worktrees::{
    CreateWorktreeOptions, GitCreatedWorktree, GitDeleteWorktreeResult, GitWorktreeBase, GitWorktreeBaseUpstream,
    ManagedWorktreeCreatedEvent, ManagedWorktreeDeletionLifecycle, ManagedWorktreeDirtyState, ManagedWorktreeGit,
    ManagedWorktreeRecord, ManagedWorktreeSnapshotCapture, ResolvedWorkspace, ServiceResult,
    WorkspaceWorktreeApplicationService, WorkspaceWorktreeDependencies, WorktreeFromBaseRequest,
    WorktreeProvisionerDependencies, WorktreeServiceError, create_workspace_worktree_application_service,
};
use rune::{El, Tx};

use crate::app::App;
use crate::app_proposals::Window;
use crate::workspace_host::{DesktopWorkspaceHost, DesktopWorkspaces};

use setup::{NewWorktree, SetupRun, WorktreeSetup};

/// The confirmation's key (`AlertDialog`).
pub const DELETE_WORKTREE_DIALOG_KEY: &str = "delete-worktree";
/// The confirmation's title.
pub const DELETE_WORKTREE_TITLE: &str = "Delete this worktree?";
/// `workspaceOwner(event)` for the desktop window.
const OWNER: &str = "desktop";

/// The workspace the confirmation is open for (`deletingWorktree`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteTarget {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
}

/// `deletingWorktree` / `deletingWorktreeBusy`.
#[derive(Debug, Default)]
pub struct WorktreeDeleteState {
    pub target: Option<DeleteTarget>,
    pub busy: bool,
}

/// Whether `workspace_id` is an Aiden-managed worktree.
pub fn is_managed_worktree(s: &App, workspace_id: &str) -> bool {
    s.is_managed_worktree_id(workspace_id)
}

/// "Delete worktree…": `setDeletingWorktree(workspace)`.
pub fn open(s: &mut App, workspace_id: &str, tx: &mut Tx) {
    let Some(w) = s.workspace_by_id(workspace_id).filter(|w| w.managed_worktree) else { return };
    s.worktree_delete.target =
        Some(DeleteTarget { id: w.id.clone(), name: w.name.clone(), folder: w.folder_path.clone() });
    tx.focus_when_shown(format!("{DELETE_WORKTREE_DIALOG_KEY}-cancel"), tx.focus_visible());
    s.sync();
}

fn dismiss(s: &mut App) {
    if !s.worktree_delete.busy {
        s.worktree_delete.target = None;
        s.sync();
    }
}

/// The confirmation's description (`chat-sidebar.tsx`).
pub fn description(target: &DeleteTarget) -> String {
    format!(
        "The clean checkout for “{}” will be removed. Its branch is deleted only if it has no commits beyond where \
         Aiden created it. Chats stay on disk. Dirty worktrees are refused. Target: {}.",
        target.name,
        target.folder.as_deref().unwrap_or(&target.name)
    )
}

/// The open confirmation, if any.
pub fn dialog(s: &App) -> Option<El> {
    let target = s.worktree_delete.target.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = DialogState::new();
    state.open = true;
    state.busy = s.worktree_delete.busy;
    let footer = dialog_footer(
        DialogActions::<App> {
            key: DELETE_WORKTREE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if s.worktree_delete.busy { "Deleting…" } else { "Delete worktree" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|s: &mut App, _tx: &mut Tx| dismiss(s)),
            on_confirm: Box::new(|s: &mut App, tx: &mut Tx| commit(s, tx)),
        },
        &state,
        &p,
        &t,
    );
    let mut description = description(target);
    if let Some(file) = target.folder.as_deref().and_then(|folder| s.environment_ui.unsaved_file_in(folder.as_ref())) {
        description.push_str(&format!(" The unsaved edit to {file} will be discarded."));
    }
    if s.design_pane.has_refused_canvas(&target.id) {
        description.push(' ');
        description.push_str(crate::workspaces::REFUSED_DESIGN_NOTE);
    }
    Some(alert_dialog_small_description(
        AlertFrame {
            key: DELETE_WORKTREE_DIALOG_KEY,
            title: DELETE_WORKTREE_TITLE,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        None,
        footer,
        |s: &mut App, _tx: &mut Tx| dismiss(s),
        &m,
        &p,
        &t,
    ))
}

/// `commitDeleteWorktree`: leave the workspace first when it is the active one, then delete.
pub fn commit(s: &mut App, tx: &mut Tx) {
    let Some(target) = s.worktree_delete.target.clone() else { return };
    if s.worktree_delete.busy {
        return;
    }
    let Some(remaining) = s.workspaces.iter().find(|w| w.id != target.id && !w.no_workspace).map(|w| w.id.clone())
    else {
        return;
    };
    s.worktree_delete.busy = true;
    if s.composer_snap.active_workspace_id.as_deref() == Some(target.id.as_str()) {
        // `enterWorkspace(remaining[0].id, true)`: the dialog already named the unsaved edit.
        s.new_chat(Some(&remaining));
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
    let result = remove(s, &target.id, false);
    s.worktree_delete.busy = false;
    match result {
        Ok(result) => {
            s.design_pane.discard_refused_canvas(&target.id);
            s.worktree_delete.target = None;
            s.toast_now(
                aiden_ui::toast::ToastKind::Success,
                if result.branch_deleted {
                    "Worktree and unchanged branch deleted."
                } else {
                    "Worktree deleted; branch kept."
                },
                None,
            );
        }
        Err(error) => {
            let message =
                if error.message.is_empty() { "Couldn't delete that worktree.".to_owned() } else { error.message };
            s.toast_error_now(&message, None);
        }
    }
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
}

/// `git:deleteManagedWorktree`: everything that works in the worktree stops first.
///
/// # Errors
/// Why the worktree stays: it is not one of Aiden's, something in it did not stop, or it holds
/// files Aiden did not put there and `force` is off.
pub fn remove(s: &mut App, workspace_id: &str, force: bool) -> ServiceResult<GitDeleteWorktreeResult> {
    ManagedWorktrees::of(s).remove(s, workspace_id, force)
}

/// `git:createWorktree`: `workspaceWorktreeApplicationService.create(owner, source, branch)`.
///
/// # Errors
/// The application service's refusal (bad branch, dirty source, capacity, …).
pub fn create_managed_worktree(s: &mut App, workspace_id: &str, branch: &str) -> ServiceResult<CreatedWorktree> {
    ManagedWorktrees::of(s).create(s, workspace_id, branch, None)
}

/// `workspaces:restoreDeletedWorktree`.
pub fn restore_deleted(s: &mut App, workspace_id: &str) -> ServiceResult<Value> {
    ManagedWorktrees::of(s).service(s).restore_deleted(OWNER, workspace_id)
}

/// `reconcilePendingManagedWorktreeDeletions` at launch, before scheduled work starts.
pub fn reconcile_at_launch(s: &mut App) {
    let git = crate::workspace_folder::shared_git_service(s);
    let mut recovery = Recovery { app: s, git, records: std::collections::HashMap::new() };
    if let Err(error) = reconcile_pending_managed_worktree_deletions(&mut recovery) {
        eprintln!("aiden: git: Could not reconcile interrupted managed worktree deletions: {error}");
    }
}

/// A deleted worktree's own rules and remembered approvals go with its record. The worktree is gone
/// by now, so a failure is logged rather than reported as a failed deletion.
pub(crate) fn forget_worktree_rules(host: &DesktopWorkspaceHost, workspace_id: &str) {
    log_purge(host.forget_approval_rules(workspace_id), host.forget_tool_approvals(workspace_id));
}

/// [`forget_worktree_rules`] for a worktree made and dropped off the UI thread, where the window's
/// books aren't at hand. The files are written only when they hold something for this worktree.
pub(crate) fn forget_saved_worktree_rules(stores: &PortableConfigStores, workspace_id: &str) {
    let root = stores.roots().user_data.clone();
    let tools = ToolApprovalRuleBook::new(open_rules_store(root.clone()), None, None, None);
    let page = ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || root.clone(), || 0)));
    let owner = ApprovalRuleOwner::Workspace { workspace_id: workspace_id.to_owned() };
    let page = page.list().and_then(|rules| match rules.iter().any(|rule| rule.owner == owner) {
        true => page.forget_owner(&owner).map(drop),
        false => Ok(()),
    });
    let tools = tools.list().and_then(|rules| match rules.iter().any(|rule| rule.workspace_id == workspace_id) {
        true => tools.forget_workspace(workspace_id).map(drop),
        false => Ok(()),
    });
    log_purge(page.map_err(|error| error.to_string()), tools.map_err(|error| error.to_string()));
}

fn log_purge(page: Result<(), String>, tools: Result<(), String>) {
    if let Err(error) = page {
        eprintln!("aiden: workspace: Could not remove the worktree's approval rules: {error}");
    }
    if let Err(error) = tools {
        eprintln!("aiden: workspace: Could not remove the worktree's remembered tool approval rules: {error}");
    }
}

/// Records the root project of a worktree made from `source_workspace_id` in its new
/// `managedWorktree` record, so the project's Block and Ask rules find it.
pub(crate) fn record_root_source(stores: &PortableConfigStores, source_workspace_id: &str, managed: &mut Object) {
    // Unreadable workspaces record nothing; the project is then found by its folder.
    let Ok(workspaces) = stores.list_workspaces() else { return };
    if let Some(root) = worktree_source_to_record(source_workspace_id, &workspaces) {
        managed.insert("sourceWorkspaceId", Value::from(root));
    }
}

/// `workspaceWorktreeApplicationService.remove(..., { force: false })` for a worktree its chat never
/// moved into: it and its workspace go, and a worktree that gained changes stays where it is.
pub(crate) fn discard_unused_worktree(
    stores: &PortableConfigStores,
    git: &GitService,
    workspace_id: &str,
) -> Result<(), String> {
    let workspace = stores.get_workspace(workspace_id).map_err(|error| error.to_string())?;
    let Some(managed) = workspace.as_ref().and_then(|workspace| workspace.get("managedWorktree")) else {
        return Ok(());
    };
    let field = |key: &str| managed.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let (repository, worktree) = (field("repositoryPath"), field("worktreePath"));
    let removed = git
        .run(Path::new(&repository), &["worktree", "remove", "--", &worktree], &Default::default())
        .map_err(|error| error.message)?;
    if removed.exit_code != 0 {
        return Err("The unused worktree has changes, so Aiden left it in place.".to_owned());
    }
    stores.remove_workspace(workspace_id).map_err(|error| error.to_string())?;
    // `removeWorkspace`: the workspace's saved artifacts and rules go with its record.
    if let Some(user_data) = stores.local.path().ok().and_then(|path| path.parent().map(Path::to_path_buf)) {
        crate::artifacts_ui::remove_workspace_artifacts(&user_data, workspace_id);
    }
    forget_saved_worktree_rules(stores, workspace_id);
    Ok(())
}

/// `removeWorkspace`: the deleted worktree's record goes, then its artifacts, its rules, its design
/// canvas and its pages. The worktree is gone by now, so only a record that stays is a failure.
fn remove_record(
    stores: &PortableConfigStores,
    host: &DesktopWorkspaceHost,
    user_data: &Path,
    workspace_id: &str,
) -> Result<(), String> {
    let folder = folder_of(stores, workspace_id);
    stores.remove_workspace(workspace_id).map_err(|error| error.to_string())?;
    crate::artifacts_ui::remove_workspace_artifacts(user_data, workspace_id);
    forget_worktree_rules(host, workspace_id);
    if let Err(error) = host.remove_design_canvas(workspace_id, folder.as_deref()) {
        eprintln!("aiden: design: Could not remove the deleted worktree's design canvas: {error}");
    }
    host.close_browser(workspace_id);
    Ok(())
}

fn folder_of(stores: &PortableConfigStores, workspace_id: &str) -> Option<String> {
    let workspace = stores.get_workspace(workspace_id).ok().flatten()?;
    workspace.get("folderPath").and_then(Value::as_str).map(str::to_owned)
}

fn record_of(s: &App, workspace_id: &str) -> Option<Value> {
    s.services.stores.get_workspace(workspace_id).ok().flatten()
}

fn managed_of(s: &App, workspace_id: &str) -> Result<ManagedWorktreeRecord, String> {
    record_of(s, workspace_id)
        .as_ref()
        .and_then(ManagedWorktreeRecord::from_workspace)
        .ok_or_else(|| "This workspace is not an Aiden-managed worktree.".to_owned())
}

fn git_error(error: aiden_git::GitError) -> WorktreeServiceError {
    WorktreeServiceError::from(error)
}

/// `GitManagedWorktreeDeleteError` with its `GitServiceError` cause.
fn delete_error(error: aiden_git::ManagedDeleteError) -> WorktreeServiceError {
    let cause = WorktreeServiceError::with_code(error.code().as_str(), error.message());
    WorktreeServiceError::managed_delete(error.message(), error.destructive_mutation_attempted, Some(cause))
}

fn delete_with_git(
    git: &GitService,
    managed: &ManagedWorktreeRecord,
    cancel: Option<&CancelToken>,
) -> ServiceResult<GitDeleteWorktreeResult> {
    git.delete_managed_worktree(
        &managed.repository_path,
        &managed.worktree_path,
        &managed.branch,
        managed.created_from_head.as_deref().unwrap_or_default(),
        managed.worktree_git_dir.as_deref(),
        managed.ownership_token.as_deref(),
        managed.worktree_device,
        managed.worktree_inode,
        true,
        cancel,
    )
    .map(|result| GitDeleteWorktreeResult { branch_deleted: result.branch_deleted })
    .map_err(delete_error)
}

/// A created worktree and the hooks that set it up. Its maker runs them, off the window's thread, and
/// waits for them before the worktree is used.
#[derive(Debug)]
pub struct CreatedWorktree {
    pub workspace: Value,
    pub setup: Option<SetupRun>,
}

impl CreatedWorktree {
    /// Runs the hooks here, on a worker, and gives the workspace.
    pub fn set_up(self) -> Value {
        if let Some(setup) = self.setup {
            setup.run();
        }
        self.workspace
    }
}

impl App {
    /// Closes what the window itself shows of a workspace whose access or record is changing: its
    /// terminals, its Git watch, and its pages once the browser closed them.
    pub(crate) fn close_workspace_panes(&mut self, workspace_id: &str) {
        self.terminal.close_workspace(workspace_id);
        self.close_git_watch(workspace_id);
        if self.active_browser_workspace_id() == workspace_id {
            let state = self.services.browser.get_state(workspace_id);
            self.browser_hide_native_pages();
            self.accept_browser_snapshot(state);
        }
        self.sync();
    }

    /// `workspaceGitWatcher.close(workspaceId)`.
    pub(crate) fn close_git_watch(&mut self, workspace_id: &str) {
        if self.git_watch.watching() == Some(workspace_id) {
            self.git_watch.clear();
        }
    }
}

/// What only the window can do in a managed-worktree change.
pub(crate) trait WorktreeWindow {
    /// Ends the workspace's shells and waits for them.
    fn close_terminals(&mut self, workspace_id: &str) -> Result<(), String>;
    /// `workspaceGitWatcher.close(workspaceId)`.
    fn close_git_watch(&mut self, workspace_id: &str);
    /// Takes down what still shows a workspace whose record is gone.
    fn close_panes(&mut self, workspace_id: &str);
    /// The record is gone; the window still lists the workspace.
    fn workspace_removed(&mut self, _workspace_id: &str) {}
    /// Reads the workspaces again.
    fn workspaces_changed(&mut self);
}

impl WorktreeWindow for &mut App {
    fn close_terminals(&mut self, workspace_id: &str) -> Result<(), String> {
        self.terminal.close_workspace_and_wait(workspace_id)
    }
    fn close_git_watch(&mut self, workspace_id: &str) {
        App::close_git_watch(self, workspace_id);
    }
    fn close_panes(&mut self, workspace_id: &str) {
        self.close_workspace_panes(workspace_id);
    }
    fn workspace_removed(&mut self, workspace_id: &str) {
        // The question named the unsaved edit, so it goes without another word.
        if let Some(folder) = self.workspace_by_id(workspace_id).and_then(|w| w.folder_path.clone()) {
            self.forget_files_of(folder.as_ref());
        }
    }
    fn workspaces_changed(&mut self) {
        self.reload_workspaces();
        self.sync();
    }
}

/// From a worker, so the window stays usable while Git runs.
impl WorktreeWindow for Window {
    fn close_terminals(&mut self, workspace_id: &str) -> Result<(), String> {
        aiden_terminal::pty::close_from_elsewhere(|| {
            let id = workspace_id.to_owned();
            self.call(move |s| Ok(s.terminal.close_workspace_to_wait(&id)))
        })
    }
    fn close_git_watch(&mut self, workspace_id: &str) {
        let id = workspace_id.to_owned();
        self.post(move |s| App::close_git_watch(s, &id));
    }
    fn close_panes(&mut self, workspace_id: &str) {
        let id = workspace_id.to_owned();
        self.post(move |s| s.close_workspace_panes(&id));
    }
    fn workspaces_changed(&mut self) {
        self.post(|s| {
            s.reload_workspaces();
            s.sync();
        });
    }
}

/// Creates, deletes and restores managed worktrees from any thread.
#[derive(Clone)]
pub(crate) struct ManagedWorktrees {
    stores: Arc<PortableConfigStores>,
    changes: Arc<DesktopWorkspaces>,
    git: Arc<GitService>,
    setup: WorktreeSetup,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    user_data: PathBuf,
}

impl ManagedWorktrees {
    /// Over the running app.
    pub fn of(s: &App) -> Self {
        Self {
            stores: Arc::clone(&s.services.stores),
            changes: Arc::clone(&s.workspace_changes),
            git: crate::workspace_folder::shared_git_service(s),
            setup: s.services.worktree_setup.clone(),
            ids: Arc::clone(&s.env.ids),
            clock: Arc::clone(&s.env.clock),
            user_data: s.paths.user_data.clone(),
        }
    }

    fn service<W: WorktreeWindow>(self, window: W) -> WorkspaceWorktreeApplicationService<DesktopWorktrees<W>> {
        create_workspace_worktree_application_service(DesktopWorktrees {
            parts: self,
            window,
            operation: None,
            mutations: BTreeMap::new(),
            follow_through: BTreeMap::new(),
            setup: None,
        })
    }

    /// Creates a worktree and hands its hooks to the caller.
    fn created<W: WorktreeWindow>(
        self,
        window: W,
        create: impl FnOnce(&mut WorkspaceWorktreeApplicationService<DesktopWorktrees<W>>) -> ServiceResult<Value>,
    ) -> ServiceResult<CreatedWorktree> {
        let mut service = self.service(window);
        let workspace = create(&mut service)?;
        Ok(CreatedWorktree { workspace, setup: service.dependencies.setup.take() })
    }

    /// `create`: a worktree on a new branch.
    pub fn create(
        self,
        window: impl WorktreeWindow,
        workspace_id: &str,
        branch: &str,
        name: Option<&str>,
    ) -> ServiceResult<CreatedWorktree> {
        self.created(window, |service| service.create(OWNER, workspace_id, branch, name))
    }

    /// `createFromBase`: a worktree that starts from a chosen branch.
    pub fn create_from_base(
        self,
        window: impl WorktreeWindow,
        workspace_id: &str,
        request: WorktreeFromBaseRequest<'_>,
    ) -> ServiceResult<CreatedWorktree> {
        self.created(window, |service| {
            service.create_from_base(OWNER, workspace_id, request).map(|created| created.workspace)
        })
    }

    /// `remove`: the checkout, its record and, when it is unchanged, its branch.
    pub fn remove(
        self,
        window: impl WorktreeWindow,
        workspace_id: &str,
        force: bool,
    ) -> ServiceResult<GitDeleteWorktreeResult> {
        // `trackDesignOperation`: the design canvas stays open for the whole transaction.
        let changes = Arc::clone(&self.changes);
        let _design = changes.host.track_design_operation();
        self.service(window).remove(OWNER, workspace_id, None, force)
    }
}

/// The desktop host steps of the managed-worktree application service (TS
/// `workspace-worktree-application-service-main.ts`).
struct DesktopWorktrees<W> {
    parts: ManagedWorktrees,
    window: W,
    /// This transaction as work in its workspace, so another change there stops it first.
    operation: Option<WorkspaceOperationAdmission>,
    /// The workspaces this transaction holds closed to new work.
    mutations: BTreeMap<String, aiden_skills::workspace_gate::WorkspaceMutation>,
    /// What each workspace whose checks and background jobs were stopped still has to finish.
    follow_through: BTreeMap<String, FinishFollowThrough>,
    /// The hooks of the worktree this transaction made.
    setup: Option<SetupRun>,
}

impl<W> DesktopWorktrees<W> {
    fn managed_git(&self) -> ManagedWorktreeGit<'_> {
        ManagedWorktreeGit::new(&self.parts.git)
    }

    /// `workspaceMutationGate.isChanging`: a card's worker or the window may be changing it now.
    fn assert_settled(&self, workspace_id: &str) -> ServiceResult<()> {
        if self.parts.changes.mutations.is_changing(Some(workspace_id)) {
            return Err(WORKSPACE_CHANGING.into());
        }
        Ok(())
    }

    fn record(&self, workspace_id: &str) -> ServiceResult<Value> {
        let record = self.parts.stores.get_workspace(workspace_id).ok().flatten();
        record.ok_or_else(|| WorktreeServiceError::new(format!("Workspace {workspace_id} was not found.")))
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

    /// `workspaceEnvironmentApplicationService.run`'s admission: `read` gives the workspace, and the
    /// work it admits is cancelled when a change of that workspace begins.
    fn admit<T>(
        &mut self,
        workspace_id: &str,
        read: impl FnOnce(&Self) -> ServiceResult<T>,
    ) -> ServiceResult<(T, CancelToken)> {
        self.assert_settled(workspace_id)?;
        let operation = self.parts.changes.operations.admit(workspace_id);
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        operation.on_abort(move || stop.cancel());
        let workspace = read(self)?;
        if operation.aborted() || self.parts.changes.mutations.is_changing(Some(workspace_id)) {
            return Err("The workspace changed before the operation could start.".into());
        }
        self.operation = Some(operation);
        Ok((workspace, cancel))
    }

    fn user_data_dir(&self, name: &str) -> ServiceResult<PathBuf> {
        let root = self.parts.user_data.join(name);
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        Ok(root)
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

impl<W: WorktreeWindow> WorkspaceWorktreeDependencies for DesktopWorktrees<W> {
    fn resolve(&mut self, workspace_id: &str, _for_mutation: bool) -> ServiceResult<Option<ResolvedWorkspace>> {
        self.resolve_record(workspace_id).map(Some)
    }
    fn environment_run(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(ResolvedWorkspace, CancelToken)> {
        self.admit(workspace_id, |this| this.resolve_record(workspace_id))
    }
    fn environment_run_record(&mut self, _owner: &str, workspace_id: &str) -> ServiceResult<(Value, CancelToken)> {
        self.admit(workspace_id, |this| this.record(workspace_id))
    }
    fn environment_settled(&mut self, _workspace_id: &str) {
        self.operation = None;
    }
    fn root_source_workspace_id(&mut self, workspace_id: &str, _workspace: &Value) -> Option<String> {
        let workspaces = self.parts.stores.list_workspaces().ok()?;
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
    fn close_workspace_follow_through(&mut self, workspace_id: &str) -> ServiceResult<bool> {
        let finish = self.parts.changes.host.close_follow_through(workspace_id).map_err(WorktreeServiceError::from)?;
        Ok(match finish {
            Some(finish) => self.follow_through.insert(workspace_id.to_owned(), finish).is_none(),
            None => false,
        })
    }
    fn finish_workspace_follow_through(&mut self, workspace_id: &str, committed: bool) -> ServiceResult<()> {
        match self.follow_through.remove(workspace_id) {
            Some(finish) => finish(committed).map_err(WorktreeServiceError::from),
            None => Ok(()),
        }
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
        self.parts.stores.save_workspace(&workspace, None).map_err(|error| error.to_string().into())
    }
    fn remove_workspace(&mut self, workspace_id: &str) -> ServiceResult<()> {
        remove_record(&self.parts.stores, &self.parts.changes.host, &self.parts.user_data, workspace_id)
            .map_err(WorktreeServiceError::from)?;
        self.window.workspace_removed(workspace_id);
        self.window.close_panes(workspace_id);
        Ok(())
    }
    fn revoke_design_grants(&mut self, workspace_root: &Path) {
        self.parts.changes.host.revoke_design_grants(&workspace_root.to_string_lossy());
    }
    fn on_worktree_created(&mut self, event: &ManagedWorktreeCreatedEvent) -> ServiceResult<()> {
        let id = |workspace: &Value| workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.setup = self.parts.setup.plan(NewWorktree {
            source_workspace_id: &id(&event.source_workspace),
            workspace_id: &id(&event.workspace),
            source_root: &event.source_root,
            worktree_path: &event.worktree_path,
            workspace_path: &event.workspace_path,
            branch: &event.branch,
        });
        Ok(())
    }
    fn begin_workspace_mutation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        let mutation = self.parts.changes.mutations.begin(workspace_id).map_err(|refused| refused.to_string())?;
        self.mutations.insert(workspace_id.to_owned(), mutation);
        Ok(())
    }
    fn finish_workspace_mutation(&mut self, workspace_id: &str) {
        self.mutations.remove(workspace_id);
    }
    fn workspace_is_changing(&mut self, workspace_id: &str) -> bool {
        self.parts.changes.mutations.is_changing(Some(workspace_id))
    }
    fn cancel_workspace_operations(&mut self, workspace_id: &str, _except: &CancelToken) -> ServiceResult<()> {
        let changes = &self.parts.changes;
        changes
            .operations
            .cancel_and_settle(workspace_id, self.operation.as_ref(), None)
            .map_err(WorktreeServiceError::from)?;
        // Main leaves these running in the folder it deletes: background hooks and design mode's
        // apps (the project's own dev servers).
        let Some(folder) = folder_of(&self.parts.stores, workspace_id) else { return Ok(()) };
        self.parts.setup.stop_in(Path::new(&folder)).map_err(WorktreeServiceError::from)?;
        changes.host.forget_design_apps(workspace_id, &folder).map_err(WorktreeServiceError::from)
    }
    fn close_workspace_git_watcher(&mut self, workspace_id: &str) {
        self.window.close_git_watch(workspace_id);
    }
    fn close_workspace_terminals(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.window.close_terminals(workspace_id).map_err(WorktreeServiceError::from)
    }
    fn cancel_workspace_generation(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.parts.changes.host.cancel_generations(workspace_id).map_err(WorktreeServiceError::from)
    }
    fn cancel_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.parts.changes.host.cancel_schedules(workspace_id).map_err(WorktreeServiceError::from)
    }
    fn resume_workspace_schedules(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.parts.changes.host.resume_schedules(workspace_id).map_err(WorktreeServiceError::from)
    }
    fn create_workspace_id(&mut self) -> String {
        self.parts.ids.uuid()
    }
    fn now(&mut self) -> ServiceResult<i64> {
        Ok(self.parts.clock.now_ms())
    }
    fn notify_changed(&mut self, _created_workspace: Option<&Value>) {
        self.window.workspaces_changed();
    }
    fn log_error(&mut self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message}: {error}");
    }
}

/// `restoreDeletedCheckout` over the shared GitService: the branch is checked out again at the
/// same path (Git's stale record set aside first), the new checkout gets a fresh ownership token
/// and identity, and the record is saved before it returns. A failed save keeps the folder: Aiden
/// never deletes a checkout an editor may already have written into.
fn restore_checkout<W>(
    host: &mut DesktopWorktrees<W>,
    managed: &ManagedWorktreeRecord,
    root: &Path,
    workspace_subpath: &str,
    commit: &mut dyn FnMut(&mut DesktopWorktrees<W>, &GitCreatedWorktree) -> ServiceResult<()>,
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

/// The launch reconciliation's host steps (`main/index.ts`).
struct Recovery<'a> {
    app: &'a mut App,
    git: Arc<GitService>,
    /// Each pending workspace's record, captured before its record is removed.
    records: std::collections::HashMap<String, ManagedWorktreeRecord>,
}

impl ManagedWorktreeDeletionRecovery for Recovery<'_> {
    fn list_workspaces(&mut self) -> Result<Vec<RecoveryWorkspace>, String> {
        let records = self.app.services.stores.list_workspaces().map_err(|error| error.to_string())?;
        Ok(records
            .iter()
            .filter_map(|record| {
                let id = record.get("id")?.as_str()?.to_owned();
                let ownership_token = record.get("managedWorktree").and_then(Value::as_object).map(|managed| {
                    managed.get("ownershipToken").and_then(Value::as_str).unwrap_or_default().to_owned()
                });
                Some(RecoveryWorkspace { id, ownership_token })
            })
            .collect())
    }
    fn deletion_pending(&mut self, workspace: &RecoveryWorkspace) -> Result<bool, String> {
        let managed = managed_of(self.app, &workspace.id)?;
        let (Some(git_dir), Some(token)) = (&managed.worktree_git_dir, &managed.ownership_token) else {
            return Ok(false);
        };
        self.git
            .managed_worktree_deletion_pending(&managed.worktree_path, git_dir, token)
            .map_err(|error| error.message)
    }
    fn block_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
        let id = workspace_id.to_owned();
        crate::schedule_runtime::with_core(self.app, move |core| {
            Box::pin(async move { core.cancel_workspace(&id).await })
        })
        .unwrap_or(Ok(()))
    }
    fn delete_worktree(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
        let managed = managed_of(self.app, &workspace.id)?;
        self.records.insert(workspace.id.clone(), managed.clone());
        delete_with_git(&self.git, &managed, None).map(|_| ()).map_err(|error| error.message)
    }
    fn remove_workspace_record(&mut self, workspace_id: &str) -> Result<(), String> {
        let host = &self.app.workspace_changes.host;
        remove_record(&self.app.services.stores, host, &self.app.paths.user_data, workspace_id)
    }
    fn finalize_deletion(&mut self, workspace: &RecoveryWorkspace) -> Result<(), String> {
        // The record is removed by now: finalize with the record captured before the deletion.
        let Some(managed) = self.records.get(&workspace.id) else { return Ok(()) };
        let (Some(git_dir), Some(token)) = (&managed.worktree_git_dir, &managed.ownership_token) else {
            return Ok(());
        };
        self.git
            .finalize_managed_worktree_deletion(&managed.worktree_path, git_dir, token)
            .map_err(|error| error.message)
    }
    fn finalize_orphaned_deletions(&mut self, referenced_ownership_tokens: &BTreeSet<String>) -> Result<(), String> {
        let root = self.app.paths.user_data.join("worktrees");
        if !root.is_dir() {
            return Ok(());
        }
        let referenced: Vec<String> = referenced_ownership_tokens.iter().cloned().collect();
        if let Err(error) = self.git.finalize_orphaned_managed_worktree_deletion_journals(&root, &referenced) {
            eprintln!(
                "aiden: git: Could not finalize an orphaned managed worktree deletion journal; it was preserved: {}",
                error.message
            );
        }
        Ok(())
    }
    fn on_error(&mut self, _workspace_id: &str, error: &str) {
        eprintln!(
            "aiden: git: Could not reconcile an interrupted managed worktree deletion; its scheduled work remains \
             blocked: {error}"
        );
    }
}
