//! Opening a workspace file in Environment → Files (`FilesPanel` `chooseFile`, `files-panel.tsx`):
//! the tree, Review's Open file, a chat's file link and a terminal link all come through
//! [`App::open_workspace_file`], which never drops unsaved edits without asking.

use std::path::Path;

use aiden_kernel::{Feature, KernelBuilder, KernelError, OverlayRegistration, Slot};
use aiden_remote_host::workspace_files::{WorkspaceFileKind, read_workspace_file};
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use rune::{El, TextEdit, Tx};

use crate::app::{App, ToastKind};
use crate::environment_ui::{FILE_EDITOR_KEY, expand_file_ancestors};
use crate::kernel_features::{self, DIALOG_LAYER, slots};

/// The question's key (`AlertDialog`) and its overlay id.
pub const DISCARD_FILE_EDITS_KEY: &str = "discard-file-edits";

/// What the question is about: `pendingPath`, and where focus goes when the edits stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFile {
    path: String,
    return_to: String,
}

/// `pendingPath`.
static PENDING_FILE: Slot<Option<PendingFile>> = Slot::new();

/// The question's slot and overlay.
pub struct DiscardFileEdits;

impl Feature<App> for DiscardFileEdits {
    fn id(&self) -> &'static str {
        "discard-file-edits"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&PENDING_FILE)?;
        // The alert dialog element hears its own Escape.
        builder.register_overlay(OverlayRegistration::new(DISCARD_FILE_EDITS_KEY, DIALOG_LAYER).ignore_escape())?;
        Ok(())
    }
}

impl App {
    /// `FilesPanel` `requestedPath`: a folder is revealed (ancestors and itself expanded, its row
    /// focused); anything else opens in the editor. A path the index doesn't list may be newer than
    /// the index: refresh once first.
    pub fn reveal_workspace_path(&mut self, path: &str, tx: &mut Tx) {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            return;
        }
        let find = |s: &Self| {
            let entry = s.environment_ui.files_index.iter().find(|entry| entry.path == path);
            entry.map(|entry| entry.kind == WorkspaceFileKind::Directory)
        };
        if find(self).is_none() {
            self.refresh_workspace_files();
        }
        if find(self) == Some(true) {
            expand_file_ancestors(path, &mut self.environment_ui.files_expanded);
            self.environment_ui.files_expanded.insert(path.to_owned());
            tx.focus(format!("file-row-{path}"), true);
        } else {
            self.open_workspace_file(path, tx);
        }
    }

    /// `chooseFile`: the open file is only read again, and only without edits. Another file waits
    /// for a running Git operation, and asks before it takes the place of unsaved edits.
    pub fn open_workspace_file(&mut self, path: &str, tx: &mut Tx) {
        let ui = &self.environment_ui;
        if ui.open_file.as_deref() == Some(path) && ui.files_workspace_folder == self.active_environment_folder() {
            if let Some(folder) = self.active_environment_folder() {
                self.refresh_open_workspace_file(&folder);
            }
            tx.focus(FILE_EDITOR_KEY, false);
            return;
        }
        if self.environment_ui.git_busy {
            self.toast_now(ToastKind::Info, "Wait for the current Git operation to finish.", None);
            return;
        }
        if self.environment_ui.file_dirty {
            // The control that asked may leave with its panel (Review's Open file).
            let row = tx.focused().filter(|key| key.starts_with("file-row-"));
            let return_to = row.unwrap_or(FILE_EDITOR_KEY).to_owned();
            let pending = PendingFile { path: path.to_owned(), return_to };
            kernel_features::open(self, DISCARD_FILE_EDITS_KEY, &PENDING_FILE, pending);
            tx.focus_when_shown(format!("{DISCARD_FILE_EDITS_KEY}-cancel"), tx.focus_visible());
            return;
        }
        self.load_workspace_file(path, tx);
    }

    /// `loadFile`: reads `path` from disk into the editor, over whatever it held.
    pub(crate) fn load_workspace_file(&mut self, path: &str, tx: &mut Tx) {
        let Some(folder) = self.active_environment_folder() else { return };
        self.update_file_nav_blocker(false);
        let ui = &mut self.environment_ui;
        expand_file_ancestors(path, &mut ui.files_expanded);
        ui.open_file = Some(path.to_owned());
        (ui.file_dirty, ui.file_saved_notice, ui.unsaved_nav_warning) = (false, false, false);
        ui.file_save_error = None;
        let read = read_workspace_file(&folder, path, None, None);
        ui.files_workspace_folder = Some(folder);
        match read {
            Ok(document) => {
                ui.file_editor = TextEdit::new(&document.content);
                ui.file_saved_content = document.content;
                ui.file_version = document.version;
                ui.file_load_error = None;
                tx.focus(FILE_EDITOR_KEY, false);
            }
            Err(error) => {
                // Nothing of the last file stays behind the error, or it would count as an edit.
                ui.file_editor = TextEdit::new("");
                ui.file_saved_content.clear();
                ui.file_load_error = Some(error.to_string());
            }
        }
    }

    /// The open file's unsaved edits are given up: the editor holds what is saved again.
    pub(crate) fn drop_file_edits(&mut self) {
        self.update_file_nav_blocker(false);
        let ui = &mut self.environment_ui;
        ui.file_editor = TextEdit::new(&ui.file_saved_content);
        (ui.file_dirty, ui.unsaved_nav_warning, ui.file_save_error) = (false, false, None);
    }

    /// `refreshOpenFile`: an agent may have changed the open file, or made the one that could not
    /// be opened. Unsaved edits stay; a read that fails keeps what is shown.
    pub(crate) fn refresh_open_workspace_file(&mut self, folder: &Path) {
        let ui = &mut self.environment_ui;
        if ui.file_dirty {
            return;
        }
        let Some(path) = &ui.open_file else { return };
        let Ok(document) = read_workspace_file(folder, path, None, None) else { return };
        if ui.file_load_error.is_some() || ui.file_editor.text != document.content {
            ui.file_editor = TextEdit::new(&document.content);
            ui.file_load_error = None;
        }
        ui.file_saved_content = document.content;
        ui.file_version = document.version;
        ui.file_save_error = None;
    }
}

fn close(s: &mut App) -> Option<PendingFile> {
    kernel_features::close(s, DISCARD_FILE_EDITS_KEY, &PENDING_FILE)
}

fn keep_edits(s: &mut App, tx: &mut Tx) {
    if let Some(pending) = close(s) {
        tx.focus(pending.return_to, tx.focus_visible());
    }
}

/// The open question, if any.
pub fn dialog(s: &App) -> Option<El> {
    let pending = slots(s).get(&PENDING_FILE)?.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(pending.return_to.clone());
    let footer = dialog_footer(
        DialogActions::<App> {
            key: DISCARD_FILE_EDITS_KEY,
            cancel_label: None,
            confirm_label: Some("Discard edits"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(keep_edits),
            on_confirm: Box::new(|s: &mut App, tx: &mut Tx| {
                if let Some(pending) = close(s) {
                    s.load_workspace_file(&pending.path, tx);
                }
            }),
        },
        &state,
        &p,
        &t,
    );
    Some(alert_dialog(
        AlertFrame {
            key: DISCARD_FILE_EDITS_KEY,
            title: "Discard unsaved edits?",
            description: Some(
                "This file has changes that have not been saved. Discard them before opening another file?",
            ),
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        None,
        footer,
        keep_edits,
        &m,
        &p,
        &t,
    ))
}
