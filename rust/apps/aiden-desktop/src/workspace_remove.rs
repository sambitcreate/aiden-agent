//! "Remove “name”" in a workspace's sidebar ••• menu: the `chat-sidebar.tsx` confirmation, then
//! `workspaces:remove` through the shared [`aiden_remote_host::workspace_service::WorkspaceService`].
//! Managed worktrees offer "Delete worktree…" instead ([`crate::worktree_delete`]).

use std::sync::Arc;

use aiden_kernel::{Feature, KernelBuilder, KernelError, OverlayRegistration, Slot};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog_small_description, dialog_footer,
};
use rune::{El, Tx};

use crate::app::{App, ToastKind};
use crate::kernel_features::{self, DIALOG_LAYER, slots};

/// The confirmation's key (`AlertDialog`) and its overlay id.
pub const REMOVE_WORKSPACE_DIALOG_KEY: &str = "remove-workspace";
/// The confirmation's title.
pub const REMOVE_WORKSPACE_TITLE: &str = "Remove this workspace?";

/// The workspace the confirmation is open for (`removingWorkspace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveTarget {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
    /// It was confirmed: what works there is being stopped.
    pub removing: bool,
}

/// `removingWorkspace`.
pub static REMOVE_TARGET: Slot<Option<RemoveTarget>> = Slot::new();

/// The confirmation's slot and overlay.
pub struct WorkspaceRemove;

impl Feature<App> for WorkspaceRemove {
    fn id(&self) -> &'static str {
        "workspace-remove"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&REMOVE_TARGET)?;
        // The alert dialog element hears its own Escape.
        builder
            .register_overlay(OverlayRegistration::new(REMOVE_WORKSPACE_DIALOG_KEY, DIALOG_LAYER).ignore_escape())?;
        Ok(())
    }
}

/// `setRemovingWorkspace(workspace)`.
pub fn open(s: &mut App, workspace_id: &str, tx: &mut Tx) {
    let Some(w) = s.workspaces.iter().find(|w| w.id == workspace_id && !w.managed_worktree) else { return };
    let target =
        RemoveTarget { id: w.id.clone(), name: w.name.clone(), folder: w.folder_path.clone(), removing: false };
    kernel_features::open(s, REMOVE_WORKSPACE_DIALOG_KEY, &REMOVE_TARGET, target);
    tx.focus_when_shown(format!("{REMOVE_WORKSPACE_DIALOG_KEY}-cancel"), tx.focus_visible());
    s.sync();
}

fn close(s: &mut App) {
    drop(kernel_features::close(s, REMOVE_WORKSPACE_DIALOG_KEY, &REMOVE_TARGET));
}

fn dismiss(s: &mut App) {
    if !slots(s).peek(&REMOVE_TARGET).is_some_and(|target| target.as_ref().is_some_and(|target| target.removing)) {
        close(s);
        s.sync();
    }
}

fn is_active(s: &App, workspace_id: &str) -> bool {
    s.composer_snap.active_workspace_id.as_deref() == Some(workspace_id)
}

/// The confirmation's description: which folder goes, and the unsaved work that goes with it.
pub fn description(s: &App, target: &RemoveTarget) -> String {
    let mut text = format!(
        "“{}” will be removed. Its chats stay on disk but won’t be listed. The folder itself is not touched. \
         Target: {}.",
        target.name,
        target.folder.as_deref().unwrap_or(&target.name)
    );
    if let Some(file) = target.folder.as_deref().and_then(|folder| s.environment_ui.unsaved_file_in(folder.as_ref())) {
        text.push_str(&format!(" The unsaved edit to {file} will be discarded."));
    }
    if s.design_pane.has_refused_canvas(&target.id) {
        text.push(' ');
        text.push_str(crate::workspaces::REFUSED_DESIGN_NOTE);
    }
    text
}

/// The open confirmation, if any.
pub fn dialog(s: &App) -> Option<El> {
    let target = slots(s).get(&REMOVE_TARGET)?.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = DialogState::new();
    state.open = true;
    state.busy = target.removing;
    let footer = dialog_footer(
        DialogActions::<App> {
            key: REMOVE_WORKSPACE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if target.removing { "Removing…" } else { "Remove" }),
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
    let description = description(s, target);
    Some(alert_dialog_small_description(
        AlertFrame {
            key: REMOVE_WORKSPACE_DIALOG_KEY,
            title: REMOVE_WORKSPACE_TITLE,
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

/// `commitRemoveWorkspace`: leave the workspace first when it is the active one, then remove it.
/// The last workspace stays. Its replies, jobs and scheduled work stop first, for seconds at worst:
/// that happens away from the window, with the question still open.
fn commit(s: &mut App, tx: &mut Tx) {
    let Some(target) = slots(s).peek(&REMOVE_TARGET).cloned().flatten() else { return };
    if target.removing {
        return;
    }
    if s.environment_ui.git_busy {
        s.toast_now(
            ToastKind::Info,
            "Wait for the current Git operation to finish before removing this workspace.",
            None,
        );
        return;
    }
    let Some(remaining) = s.workspaces.iter().find(|w| w.id != target.id && !w.no_workspace).map(|w| w.id.clone())
    else {
        return;
    };
    if is_active(s, &target.id) {
        // `enterWorkspace(remaining[0].id, true)`: the dialog already named the unsaved edit.
        s.new_chat(Some(&remaining));
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        if is_active(s, &target.id) {
            return;
        }
    }
    let service = Arc::clone(&s.workspace_changes.service);
    let id = target.id.clone();
    let removed = move |s: &mut App, removed: Result<(), String>| finish(s, &target, removed);
    match s.run_apart(move || service.remove(&id, Default::default()), removed) {
        Ok(()) => set_removing(s, true),
        Err(error) => s.toast_error_now(&error, None),
    }
    s.sync();
}

fn set_removing(s: &mut App, removing: bool) {
    if let Some(Some(target)) = s.kernel.slots.get_mut(&REMOVE_TARGET) {
        target.removing = removing;
    }
}

/// The workspace is gone, or stays with the reason.
fn finish(s: &mut App, target: &RemoveTarget, removed: Result<(), String>) {
    match removed {
        Ok(()) => {
            s.design_pane.discard_refused_canvas(&target.id);
            if let Some(folder) = &target.folder {
                s.forget_files_of(folder.as_ref());
            }
            close(s);
        }
        Err(error) => {
            set_removing(s, false);
            let message = if error.is_empty() { "Couldn't remove that workspace." } else { error.as_str() };
            s.toast_error_now(message, None);
        }
    }
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
}
