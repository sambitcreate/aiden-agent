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
//! machine performs every deletion. It runs off the window ([`service`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use aiden_approvals::approval_rules::ApprovalRuleOwner;
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_approvals::rules_page::{ApprovalRuleBook, file_approval_rule_store};
use aiden_approvals::source_workspace::worktree_source_to_record;
use aiden_chat_orchestration::rules_file::open_rules_store;
use aiden_config::PortableConfigStores;
use aiden_git::{CancelToken, GitService};
use aiden_json::{Object, Value};
use aiden_remote_host::workspace_service::WorkspaceHost as _;
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog_small_description, dialog_footer,
};
use aiden_worktrees::deletion_recovery::{
    ManagedWorktreeDeletionRecovery, RecoveryWorkspace, reconcile_pending_managed_worktree_deletions,
};
use aiden_worktrees::{GitDeleteWorktreeResult, ManagedWorktreeRecord, ServiceResult, WorktreeServiceError};
use rune::{El, Tx};

mod service;
pub mod setup;

pub use service::ManagedWorktrees;
pub(crate) use service::WINDOW_UNAVAILABLE;

use crate::app::{App, UiSender};
use crate::app_proposals::Window;
use crate::workspace_host::DesktopWorkspaceHost;

/// The confirmation's key (`AlertDialog`).
pub const DELETE_WORKTREE_DIALOG_KEY: &str = "delete-worktree";
/// The confirmation's title.
pub const DELETE_WORKTREE_TITLE: &str = "Delete this worktree?";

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
    // `environmentWorkBlockedReason(state, "deleting this worktree")`.
    if s.environment_ui.git_busy {
        let wait = "Wait for the current Git operation to finish before deleting this worktree.";
        s.toast_now(aiden_ui::toast::ToastKind::Info, wait, None);
        return;
    }
    let Some(remaining) = s.workspaces.iter().find(|w| w.id != target.id && !w.no_workspace).map(|w| w.id.clone())
    else {
        return;
    };
    if s.composer_snap.active_workspace_id.as_deref() == Some(target.id.as_str()) {
        // `enterWorkspace(remaining[0].id, true)`: the dialog already named the unsaved edit.
        s.new_chat(Some(&remaining));
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
    let worktrees = ManagedWorktrees::of(s);
    let started = s.run_apart(
        move || {
            worktrees.remove_with_unsaved_edits(&target.id).map(|removed| (target.id, removed)).map_err(|e| e.message)
        },
        finish_delete,
    );
    match started {
        Ok(()) => {
            s.worktree_delete.busy = true;
            s.environment_ui.git_busy = true;
        }
        Err(error) => s.toast_error_now(&error, None),
    }
    s.sync();
}

/// The checkout is gone, or stays with the reason.
fn finish_delete(s: &mut App, removed: Result<(String, GitDeleteWorktreeResult), String>) {
    s.environment_ui.git_busy = false;
    s.worktree_delete.busy = false;
    match removed {
        Ok((id, removed)) => {
            s.design_pane.discard_refused_canvas(&id);
            s.worktree_delete.target = None;
            let done = if removed.branch_deleted {
                "Worktree and unchanged branch deleted."
            } else {
                "Worktree deleted; branch kept."
            };
            s.toast_now(aiden_ui::toast::ToastKind::Success, done, None);
        }
        Err(error) => {
            let message = if error.is_empty() { "Couldn't delete that worktree." } else { &error };
            s.toast_error_now(message, None);
        }
    }
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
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
/// moved into (`child-chats-main.ts:97-101`, `aiden-remote-service-main.ts:758-763`): the same
/// deletion as the person's, so whatever still works there is stopped first. Never call it from the
/// window's own thread.
pub(crate) fn discard_unused_worktree(ui: &UiSender, workspace_id: &str) -> Result<(), String> {
    let worktrees = Window::new(ui.clone()).call(|s| Ok(ManagedWorktrees::of(s)))?;
    worktrees.remove(None, workspace_id, None).map(drop).map_err(|error| error.message)
}

/// What goes with a deleted worktree's record: its artifacts, its rules, its design canvas and its
/// pages. The worktree is gone by now, so none of it is reported as a failed deletion.
fn forget_removed_worktree(host: &DesktopWorkspaceHost, workspace_id: &str, folder: Option<&str>) {
    crate::artifacts_ui::remove_workspace_artifacts(host.user_data(), workspace_id);
    forget_worktree_rules(host, workspace_id);
    if let Err(error) = host.remove_design_canvas(workspace_id, folder) {
        eprintln!("aiden: design: Could not remove the deleted worktree's design canvas: {error}");
    }
    host.close_browser(workspace_id);
}

/// The folder a saved workspace names.
fn folder_of(host: &DesktopWorkspaceHost, workspace_id: &str) -> Option<String> {
    let workspace = host.get_workspace(workspace_id).ok().flatten()?;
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
        let folder = folder_of(host, workspace_id);
        host.remove_workspace(workspace_id)?;
        forget_removed_worktree(host, workspace_id, folder.as_deref());
        Ok(())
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
