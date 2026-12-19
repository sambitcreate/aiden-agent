//! "Remove “name”" in a workspace's sidebar ••• menu: the `chat-sidebar.tsx` confirmation, then
//! `workspaces:remove` through the shared [`aiden_remote_host::workspace_service::WorkspaceService`].
//! Managed worktrees offer "Delete worktree…" instead ([`crate::worktree_delete`]).

use std::sync::Arc;

use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog_small_description, dialog_footer,
};
use rune::{El, Tx};

use crate::app::{App, ToastKind};

/// The confirmation's key (`AlertDialog`).
pub const REMOVE_WORKSPACE_DIALOG_KEY: &str = "remove-workspace";
/// The confirmation's title.
pub const REMOVE_WORKSPACE_TITLE: &str = "Remove this workspace?";

/// The workspace the confirmation is open for (`removingWorkspace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveTarget {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
}

/// `removingWorkspace`.
#[derive(Debug, Default)]
pub struct WorkspaceRemoveState {
    pub target: Option<RemoveTarget>,
}

/// `setRemovingWorkspace(workspace)`.
pub fn open(s: &mut App, workspace_id: &str, tx: &mut Tx) {
    let Some(w) = s.workspaces.iter().find(|w| w.id == workspace_id && !w.managed_worktree) else { return };
    s.workspace_remove.target =
        Some(RemoveTarget { id: w.id.clone(), name: w.name.clone(), folder: w.folder_path.clone() });
    tx.focus_when_shown(format!("{REMOVE_WORKSPACE_DIALOG_KEY}-cancel"), tx.focus_visible());
    s.sync();
}

fn dismiss(s: &mut App) {
    s.workspace_remove.target = None;
    s.sync();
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
    let open_folder = s.environment_ui.files_workspace_folder.as_deref();
    if s.environment_ui.file_dirty
        && open_folder.is_some()
        && open_folder == target.folder.as_deref().map(AsRef::as_ref)
    {
        let file = s.environment_ui.open_file.as_deref().unwrap_or("the open file");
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
    let target = s.workspace_remove.target.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = DialogState::new();
    state.open = true;
    let footer = dialog_footer(
        DialogActions::<App> {
            key: REMOVE_WORKSPACE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Remove"),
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
/// The last workspace stays.
fn commit(s: &mut App, tx: &mut Tx) {
    let Some(target) = s.workspace_remove.target.clone() else { return };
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
        // `enterWorkspace(remaining[0].id, true)`.
        aiden_shell::host::SidebarHost::new_chat(s, Some(&remaining), tx);
        if is_active(s, &target.id) {
            return;
        }
    }
    let service = Arc::clone(&s.workspace_changes.service);
    match service.remove(&target.id, Default::default()) {
        Ok(()) => {
            s.design_pane.discard_refused_canvas(&target.id);
            s.workspace_remove.target = None;
        }
        Err(error) => {
            let message = if error.is_empty() { "Couldn't remove that workspace." } else { error.as_str() };
            s.toast_error_now(message, None);
        }
    }
    s.reload_workspaces();
    s.reload_chats();
    s.sync();
}
