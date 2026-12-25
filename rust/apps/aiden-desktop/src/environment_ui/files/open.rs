//! Opening a workspace file in Environment → Files (`FilesPanel` `chooseFile`, `files-panel.tsx`):
//! the tree, Review's Open file, a chat's file link and a terminal link all come through
//! [`App::open_workspace_file`], which never drops unsaved edits without asking.

use std::path::Path;

use aiden_kernel::{Feature, KernelBuilder, KernelError, OverlayRegistration, Slot};
use aiden_remote_host::workspace_files::{
    WorkspaceFileErrorCode, WorkspaceFileKind, read_workspace_file, write_workspace_file_installing,
};
use aiden_shell_core::route::Route;
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use rune::{El, TextEdit, Tx};

use super::tree::{FILES_SEARCH_INPUT_KEY, file_row_key};
use crate::app::{App, ToastKind};
use crate::environment_ui::{FILE_BACK_KEY, FILE_EDITOR_KEY, FileSaveError, expand_file_ancestors};
use crate::kernel_features::{self, DIALOG_LAYER, slots};
use aiden_feature_models::ModelsHost as _;

/// Why Files holds still while Git works (`interactionBlockedReason`).
pub(in crate::environment_ui) const GIT_BUSY_REASON: &str = "Wait for the current Git operation to finish.";
/// How long "Saved" stays in the header.
const SAVED_NOTICE_MS: i64 = 1_600;

/// The overlay id of both questions, and the discard question's key (`AlertDialog`).
pub const DISCARD_FILE_EDITS_KEY: &str = "discard-file-edits";
/// The key of "Reload from disk?".
pub const RELOAD_FILE_KEY: &str = "reload-open-file";

/// What is asked before unsaved edits go, and where focus returns when they stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileQuestion {
    asks: Asks,
    return_to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Asks {
    /// `pendingPath`: open this file instead, or with `None` go back to the tree.
    Discard(Option<String>),
    /// `reloadConfirmOpen`.
    Reload,
}

/// The open question.
static FILE_QUESTION: Slot<Option<FileQuestion>> = Slot::new();

/// The question's slot and overlay.
pub struct DiscardFileEdits;

impl Feature<App> for DiscardFileEdits {
    fn id(&self) -> &'static str {
        "discard-file-edits"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&FILE_QUESTION)?;
        // The alert dialog element hears its own Escape.
        builder.register_overlay(OverlayRegistration::new(DISCARD_FILE_EDITS_KEY, DIALOG_LAYER).ignore_escape())?;
        Ok(())
    }
}

impl App {
    /// `FilesPanel` `requestedPath`: a folder is revealed (ancestors and itself expanded, its row
    /// focused); anything else opens in the editor. A path the index doesn't list may be newer than
    /// the index: the folder is listed once more first.
    pub fn reveal_workspace_path(&mut self, path: &str, tx: &mut Tx) {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            return;
        }
        self.sync_files_folder();
        self.environment_ui.files.awaited = None;
        let listed = self.file_index().is_some_and(|index| index.kind_of(path).is_some());
        if !listed
            && !self.environment_ui.git_busy
            && let Some(folder) = self.environment_ui.files_workspace_folder.clone()
        {
            self.environment_ui.files.awaited = Some(path.to_owned());
            self.list_folder(&folder);
            return;
        }
        self.reveal_listed_path(path, tx);
    }

    /// `requestedPath` once the index had its say.
    pub(in crate::environment_ui) fn reveal_listed_path(&mut self, path: &str, tx: &mut Tx) {
        if self.file_index().and_then(|index| index.kind_of(path)) != Some(WorkspaceFileKind::Directory) {
            self.open_workspace_file(path, tx);
            return;
        }
        let compact = self.files_compact();
        let ui = &mut self.environment_ui;
        ui.files.query.clear();
        expand_file_ancestors(path, &mut ui.files_expanded);
        ui.files_expanded.insert(path.to_owned());
        if compact && ui.open_file.is_some() && !ui.file_dirty {
            ui.open_file = None;
            ui.clear_editor();
        }
        self.focus_file_row(path, tx);
    }

    /// Shows and focuses the row of `path`, which may be far off screen; the search when the tree
    /// has no such row.
    pub(in crate::environment_ui) fn focus_file_row(&mut self, path: &str, tx: &mut Tx) {
        self.sync_file_rows();
        if self.environment_ui.files.rows.position(path).is_some() {
            tx.scroll_into_view(file_row_key(path));
            tx.focus_when_shown(file_row_key(path), true);
        } else {
            tx.focus_when_shown(FILES_SEARCH_INPUT_KEY, true);
        }
    }

    /// `chooseFile`: the open file is only read again, and only without edits. Another file waits
    /// for a running Git operation, and asks before it takes the place of unsaved edits.
    pub fn open_workspace_file(&mut self, path: &str, tx: &mut Tx) {
        self.sync_files_folder();
        let ui = &self.environment_ui;
        if ui.open_file.as_deref() == Some(path) {
            if let Some(folder) = ui.files_workspace_folder.clone() {
                self.refresh_open_workspace_file(&folder);
            }
            tx.focus(FILE_EDITOR_KEY, false);
            return;
        }
        if ui.git_busy {
            self.toast_now(ToastKind::Info, GIT_BUSY_REASON, None);
            return;
        }
        if ui.file_dirty {
            // The control that asked may leave with its panel (Review's Open file).
            let row = tx.focused().filter(|key| key.starts_with("file-row-"));
            let return_to = row.unwrap_or(FILE_EDITOR_KEY).to_owned();
            self.ask_about_file(Asks::Discard(Some(path.to_owned())), return_to, tx);
            return;
        }
        self.load_workspace_file(path, tx);
    }

    /// "Back to files" in a narrow panel: the tree comes back, after the question when there are
    /// unsaved edits.
    pub(in crate::environment_ui) fn back_to_files(&mut self, tx: &mut Tx) {
        if self.environment_ui.file_dirty {
            self.ask_about_file(Asks::Discard(None), FILE_BACK_KEY.to_owned(), tx);
        } else {
            self.leave_open_file(tx);
        }
    }

    /// `onBackToTree`: focus lands on the row of the file that was open.
    fn leave_open_file(&mut self, tx: &mut Tx) {
        let left = self.environment_ui.open_file.take();
        self.environment_ui.clear_editor();
        self.focus_file_row(left.as_deref().unwrap_or_default(), tx);
    }

    /// Reload after a save that found another version on disk asks before it drops the edits.
    pub(in crate::environment_ui) fn ask_to_reload(&mut self, return_to: &str, tx: &mut Tx) {
        self.ask_about_file(Asks::Reload, return_to.to_owned(), tx);
    }

    fn ask_about_file(&mut self, asks: Asks, return_to: String, tx: &mut Tx) {
        let key = asks.key();
        let question = FileQuestion { asks, return_to };
        kernel_features::open(self, DISCARD_FILE_EDITS_KEY, &FILE_QUESTION, question);
        tx.focus_when_shown(format!("{key}-cancel"), tx.focus_visible());
    }

    /// The question is about a file that is no longer on screen.
    pub(in crate::environment_ui) fn dismiss_file_question(&mut self) {
        if slots(self).get(&FILE_QUESTION).is_some_and(Option::is_some) {
            close(self);
        }
    }

    /// `loadFile`: reads `path` from disk into the editor, over whatever it held.
    pub(crate) fn load_workspace_file(&mut self, path: &str, tx: &mut Tx) {
        self.sync_files_folder();
        if self.environment_ui.files_workspace_folder.is_none() {
            return;
        }
        let ui = &mut self.environment_ui;
        expand_file_ancestors(path, &mut ui.files_expanded);
        ui.open_file = Some(path.to_owned());
        self.read_open_file();
        self.sync_file_rows();
        if self.files_compact() {
            tx.focus_when_shown(FILE_BACK_KEY, tx.focus_visible());
        } else if self.environment_ui.file_load_error.is_none() {
            tx.focus(FILE_EDITOR_KEY, false);
        }
    }

    /// The open file as it is on disk. Nothing of the last file stays behind an error, or it would
    /// count as an edit.
    pub(in crate::environment_ui) fn read_open_file(&mut self) {
        let ui = &mut self.environment_ui;
        ui.clear_editor();
        let (Some(folder), Some(path)) = (&ui.files_workspace_folder, &ui.open_file) else { return };
        match read_workspace_file(folder, path, None, None) {
            Ok(document) => {
                ui.file_editor = TextEdit::new(&document.content);
                ui.file_saved_content = document.content;
                ui.file_version = document.version;
            }
            Err(error) => ui.file_load_error = Some(error.to_string()),
        }
        ui.measure_editor();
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
        ui.measure_editor();
    }

    /// `saveFile`: writes the editor over the version it was opened on, in the folder it was opened
    /// in.
    pub fn save_open_workspace_file(&mut self) {
        let ui = &self.environment_ui;
        if ui.git_busy {
            self.toast_now(ToastKind::Info, GIT_BUSY_REASON, None);
            return;
        }
        if ui.file_load_error.is_some() || ui.file_editor.text == ui.file_saved_content {
            return;
        }
        let (Some(folder), Some(name)) = (ui.files_workspace_folder.clone(), ui.open_file.clone()) else { return };
        let written =
            write_workspace_file_installing(&folder, &name, &ui.file_editor.text, &ui.file_version, None, None);
        match written {
            Ok((document, _)) => {
                let until = self.now() + SAVED_NOTICE_MS;
                let ui = &mut self.environment_ui;
                ui.file_saved_content = document.content;
                ui.file_version = document.version;
                ui.file_save_error = None;
                ui.file_saved_notice = true;
                ui.files.saved_until = Some(until);
                ui.measure_editor();
                self.toast_now(ToastKind::Success, &format!("Saved {name}"), None);
                if let Some(warning) = document.warning {
                    self.toast_now(ToastKind::Warning, &warning, None);
                }
                // The tree, Review and the branch chip read the folder again.
                if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
                    self.workspace_files_touched(&workspace_id);
                }
            }
            Err(error) => {
                self.environment_ui.file_saved_notice = false;
                self.environment_ui.file_save_error = Some(FileSaveError {
                    changed_on_disk: error.code == WorkspaceFileErrorCode::ChangedOnDisk,
                    message: error.message,
                });
            }
        }
    }

    /// Whether ⌘S has an open file to write (`useCommandHandler("file.save", …)`).
    pub(crate) fn can_save_open_file(&self) -> bool {
        let ui = &self.environment_ui;
        ui.open_file.is_some() && ui.file_load_error.is_none() && !ui.git_busy
    }

    /// Whether the open file's edits keep the person where they are: only where the editor, with its
    /// Save, can be on screen. Elsewhere the edits wait for their chat.
    pub(crate) fn file_holds(&self) -> bool {
        self.environment_ui.file_dirty && matches!(self.route(), Route::Home | Route::Chat { .. })
    }

    /// Why the person can't leave this chat now (`navigationBlockedReason`, root-view.tsx). An
    /// unsaved file comes on screen, so that what the notice asks for is at hand.
    pub(crate) fn held_reason(&mut self) -> Option<String> {
        let reason = self.settings_blocked_reason()?;
        self.environment_ui.files.reveal = self.file_holds() && !self.files_on_screen();
        Some(reason)
    }

    /// Whether the open file's edits or running Git work keep the person in this chat. Says why.
    pub(crate) fn held_by_open_work(&mut self) -> bool {
        let Some(reason) = self.held_reason() else { return false };
        self.toast_now(ToastKind::Info, &reason, None);
        true
    }

    /// [`App::navigate`] as the person asks for it: unfinished work holds them here. Every way out
    /// of a chat that a person takes goes through this or asks [`App::held_by_open_work`] itself.
    pub(crate) fn go_to(&mut self, route: Route) {
        if !self.held_by_open_work() {
            self.navigate(route);
        }
    }

    /// The person typed in the editor: a failed write may be tried again, but a file that changed
    /// on disk still has to be reloaded.
    pub(in crate::environment_ui) fn file_edited(&mut self) {
        let ui = &mut self.environment_ui;
        ui.file_save_error.take_if(|error| !error.changed_on_disk);
        ui.file_saved_notice = false;
        ui.measure_editor();
    }
}

impl Asks {
    const fn key(&self) -> &'static str {
        match self {
            Self::Discard(_) => DISCARD_FILE_EDITS_KEY,
            Self::Reload => RELOAD_FILE_KEY,
        }
    }
}

fn close(s: &mut App) -> Option<FileQuestion> {
    kernel_features::close(s, DISCARD_FILE_EDITS_KEY, &FILE_QUESTION)
}

fn keep_edits(s: &mut App, tx: &mut Tx) {
    if let Some(question) = close(s) {
        tx.focus(question.return_to, tx.focus_visible());
    }
}

fn drop_edits(s: &mut App, tx: &mut Tx) {
    match close(s).map(|question| question.asks) {
        Some(Asks::Discard(Some(path))) => s.load_workspace_file(&path, tx),
        Some(Asks::Discard(None)) => s.leave_open_file(tx),
        Some(Asks::Reload) => {
            if let Some(path) = s.environment_ui.open_file.clone() {
                s.load_workspace_file(&path, tx);
            }
        }
        None => {}
    }
}

/// The open question, if any.
pub fn dialog(s: &App) -> Option<El> {
    let question = slots(s).get(&FILE_QUESTION)?.as_ref()?;
    let (p, t, m) = crate::hosts::kit(s);
    let (title, description, confirm) = match question.asks {
        Asks::Discard(_) => (
            "Discard unsaved edits?",
            "This file has changes that have not been saved. Discard them before opening another file?",
            "Discard edits",
        ),
        Asks::Reload => (
            "Reload from disk?",
            "Reloading replaces the unsaved editor contents with the current file on disk.",
            "Reload file",
        ),
    };
    let key = question.asks.key();
    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(question.return_to.clone());
    let footer = dialog_footer(
        DialogActions::<App> {
            key,
            cancel_label: None,
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(keep_edits),
            on_confirm: Box::new(drop_edits),
        },
        &state,
        &p,
        &t,
    );
    let frame =
        AlertFrame { key, title, description: Some(description), layer: DialogLayer::Modal, viewport: s.viewport() };
    Some(alert_dialog(frame, &state, None, footer, keep_edits, &m, &p, &t))
}
