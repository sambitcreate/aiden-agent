//! Saving the open file (`saveFile`, `files-panel.tsx`). The write and the look for other programs
//! that hold the old file run beside the window; its answer lands on the file it was asked for,
//! wherever the person went meanwhile.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_remote_host::workspace_files::{
    WorkspaceFileDocument, WorkspaceFileError, WorkspaceFileErrorCode, write_workspace_file_installing,
};
use rune::TextEdit;

use super::open::GIT_BUSY_REASON;
use crate::app::{App, ToastKind};
use crate::environment_ui::{EnvironmentUi, FileSaveError};

/// How long "Saved" stays in the header.
const SAVED_NOTICE_MS: i64 = 1_600;
/// How long quitting waits for a save: the open-files probe's two seconds and the write.
pub(crate) const SAVE_WAIT: Duration = Duration::from_secs(4);

/// A save on its way.
#[derive(Clone, Debug)]
pub(in crate::environment_ui) struct SavingFile {
    folder: PathBuf,
    path: String,
    /// The person gave up every edit while it was being written.
    pub(super) edits_given_up: bool,
    workspace_id: Option<String>,
    /// Closed once the file is written.
    written: Arc<Mutex<Receiver<()>>>,
}

type Saved = Result<WorkspaceFileDocument, WorkspaceFileError>;

impl EnvironmentUi {
    /// `saving`: the open file is being written.
    pub fn file_saving(&self) -> bool {
        let folder = self.files_workspace_folder.as_deref();
        self.files.saving.iter().any(|save| Some(save.folder.as_path()) == folder)
    }

    fn file_shown(&self, folder: &Path, path: &str) -> bool {
        self.files_workspace_folder.as_deref() == Some(folder) && self.open_file.as_deref() == Some(path)
    }
}

impl App {
    /// `saveFile`: writes the editor over the version it was opened on, in the folder it was opened
    /// in. The person may type on: what they add stays unsaved.
    pub fn save_open_workspace_file(&mut self) {
        let ui = &self.environment_ui;
        if ui.git_busy {
            self.toast_now(ToastKind::Info, GIT_BUSY_REASON, None);
            return;
        }
        if ui.file_load_error.is_some() || ui.file_editor.text == ui.file_saved_content || ui.file_saving() {
            return;
        }
        let (Some(folder), Some(path)) = (ui.files_workspace_folder.clone(), ui.open_file.clone()) else { return };
        let (submitted, version) = (ui.file_editor.text.clone(), ui.file_version.clone());
        let (writing, written) = channel::<()>();
        let saving = SavingFile {
            folder: folder.clone(),
            path: path.clone(),
            edits_given_up: false,
            workspace_id: self.top_bar_workspace_entry().map(|workspace| workspace.id.clone()),
            written: Arc::new(Mutex::new(written)),
        };
        let ui = &mut self.environment_ui;
        ui.file_save_error = None;
        ui.file_saved_notice = false;
        ui.files.saving.push(saving);
        let (landing, lost) = (folder.clone(), folder.clone());
        let started = self.run_apart(
            move || {
                let _writing = writing;
                Ok(write_workspace_file_installing(&folder, &path, &submitted, &version, None, None))
            },
            move |app, answer| {
                app.workspace_file_saved(&landing, answer.unwrap_or_else(not_saved).map(|(document, _)| document));
            },
        );
        if let Err(message) = started {
            self.workspace_file_saved(&lost, not_saved(message));
        }
    }

    /// The save in `folder` ended.
    fn workspace_file_saved(&mut self, folder: &Path, saved: Saved) {
        let ui = &mut self.environment_ui;
        let Some(at) = ui.files.saving.iter().position(|save| save.folder == folder) else { return };
        let SavingFile { path, edits_given_up, workspace_id, .. } = ui.files.saving.remove(at);
        let shown = ui.file_shown(folder, &path);
        let document = match saved {
            Ok(document) => document,
            Err(_) if edits_given_up => return,
            Err(error) => {
                let error = FileSaveError {
                    changed_on_disk: error.code == WorkspaceFileErrorCode::ChangedOnDisk,
                    message: error.message,
                };
                if shown {
                    ui.file_save_error = Some(error);
                } else {
                    ui.files.put_aside_save_failed(folder, &path, error);
                }
                return;
            }
        };
        if shown {
            if edits_given_up {
                // The editor went back to what was on disk before this save.
                ui.file_editor = TextEdit::new(&document.content);
            }
            ui.file_saved_content = document.content;
            ui.file_version = document.version;
            (ui.file_load_error, ui.file_save_error) = (None, None);
            ui.measure_editor();
            // What was typed since the save began is still unsaved.
            ui.file_saved_notice = !ui.file_dirty;
            let until = self.now() + SAVED_NOTICE_MS;
            self.environment_ui.files.saved_until = Some(until);
        } else {
            ui.files.put_aside_saved(folder, &path, &document);
        }
        self.toast_now(ToastKind::Success, &format!("Saved {path}"), None);
        if let Some(warning) = document.warning {
            self.toast_now(ToastKind::Warning, &warning, None);
        }
        // The tree, Review and the branch chip read the folder again.
        if let Some(workspace_id) = workspace_id {
            self.workspace_files_touched(&workspace_id);
        }
    }

    /// Before the process ends: a file stays unwritten for no longer than its save needs.
    pub(crate) fn file_saves_on_their_way(&self) -> Option<impl FnOnce() + Send + 'static> {
        let saves: Vec<_> = self.environment_ui.files.saving.iter().map(|save| Arc::clone(&save.written)).collect();
        (!saves.is_empty()).then_some(move || {
            for save in saves {
                // It ends as the writer lets go.
                _ = save.lock().unwrap_or_else(PoisonError::into_inner).recv_timeout(SAVE_WAIT);
            }
        })
    }
}

fn not_saved<T>(message: String) -> Result<T, WorkspaceFileError> {
    Err(WorkspaceFileError { code: WorkspaceFileErrorCode::IoError, message })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The old file is moved aside before the new one takes its place, and is removed at the end.
    #[test]
    fn quitting_waits_for_the_file_being_saved() {
        let provider = aiden_fake_provider::FakeProvider::start().unwrap();
        let (mut app, dir) = crate::turns::tests::test_app_prepared(&provider, |_| {});
        let folder = dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("notes.md"), "first\n").unwrap();
        let ui = &mut app.environment_ui;
        ui.files_workspace_folder = Some(folder.clone());
        ui.open_file = Some("notes.md".to_owned());
        app.read_open_file();
        app.environment_ui.file_editor = TextEdit::new("second\n");
        app.save_open_workspace_file();
        assert!(app.environment_ui.file_saving(), "the window goes on while it is written");

        drop(app);
        assert_eq!(std::fs::read_to_string(folder.join("notes.md")).unwrap(), "second\n");
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["notes.md"]);
    }
}
