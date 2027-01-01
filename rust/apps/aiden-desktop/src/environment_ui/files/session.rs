//! What Files remembers for each workspace folder (`EditorSession`, `sessionCacheRef` in
//! `files-panel.tsx`): leaving a folder puts its search, open folders and open file aside, with the
//! file's unsaved edits, and coming back brings them all back.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

use aiden_feature_models::ModelsHost as _;
use aiden_remote_host::workspace_files::WorkspaceFileDocument;
use aiden_shell::host::TopBarToolTab;
use aiden_shell_core::close_guard_prompt::UnsavedFile;
use rune::TextEdit;

use super::comments::FileComments;
use super::index::{FileIndex, FileRows};
use super::markdown_preview::MarkdownPreview;
use super::preview::CodePreview;
use super::save::SavingFile;
use crate::app::{App, ToastKind};
use crate::environment_ui::{EnvironmentUi, FileSaveError};

/// Files' own state beside the open file.
#[derive(Clone, Debug, Default)]
pub struct FilesUi {
    /// The search field.
    pub query: TextEdit,
    pub query_focused: bool,
    /// Long lines wrap instead of scrolling (`wrap`).
    pub wrap: bool,
    /// Every listed folder.
    pub indexes: HashMap<PathBuf, FileIndex>,
    /// The tree's rows.
    pub rows: FileRows,
    /// A link to this path waits for a listing that may have it.
    pub(in crate::environment_ui) awaited: Option<String>,
    /// The person was held here by the open file: the next frame shows it.
    pub(in crate::environment_ui) reveal: bool,
    /// The panel was on screen and free to list at the last frame.
    pub(in crate::environment_ui) shown: bool,
    /// When "Saved" leaves the editor's header.
    pub(in crate::environment_ui) saved_until: Option<i64>,
    /// The saves on their way, at most one in a folder.
    pub(in crate::environment_ui) saving: Vec<SavingFile>,
    pub(in crate::environment_ui) gutter: Gutter,
    /// The comment being written, and the lines commented on.
    pub(super) comments: FileComments,
    /// The coloured preview of one file.
    pub code_preview: CodePreview,
    /// How Markdown files show.
    pub(super) markdown: MarkdownPreview,
    /// What the other folders left behind.
    sessions: HashMap<PathBuf, FilesSession>,
}

/// The unsaved file of each workspace folder, as last seen on screen: what runs beside the window
/// (a paired phone's requests) checks here before it takes a workspace away.
#[derive(Debug, Default)]
pub struct UnsavedFiles(Mutex<HashMap<PathBuf, String>>);

impl UnsavedFiles {
    pub fn file_in(&self, folder: &Path) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(folder).cloned()
    }

    fn publish(&self, files: HashMap<PathBuf, String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = files;
    }
}

/// One folder's Files, put aside.
#[derive(Clone, Debug, Default)]
struct FilesSession {
    query: TextEdit,
    expanded: BTreeSet<String>,
    open_file: Option<String>,
    wrap: bool,
    comments: FileComments,
    /// Unsaved edits. Without any, the file is read again when its folder comes back.
    draft: Option<FileDraft>,
}

/// An open file's unsaved edits, with the version they were made on.
#[derive(Clone, Debug)]
struct FileDraft {
    editor: TextEdit,
    saved_content: String,
    version: String,
    save_error: Option<FileSaveError>,
}

impl FilesUi {
    fn put_aside(&mut self, folder: &Path, path: &str) -> Option<&mut Option<FileDraft>> {
        let session = self.sessions.get_mut(folder)?;
        (session.open_file.as_deref() == Some(path)).then_some(&mut session.draft)
    }

    /// A file saved after its folder was put aside: only what was typed since is still unsaved.
    pub(super) fn put_aside_saved(&mut self, folder: &Path, path: &str, document: &WorkspaceFileDocument) {
        let Some(draft) = self.put_aside(folder, path) else { return };
        draft.take_if(|draft| draft.editor.text == document.content);
        if let Some(draft) = draft {
            draft.saved_content.clone_from(&document.content);
            draft.version.clone_from(&document.version);
            draft.save_error = None;
        }
    }

    pub(super) fn put_aside_save_failed(&mut self, folder: &Path, path: &str, error: FileSaveError) {
        if let Some(draft) = self.put_aside(folder, path).and_then(Option::as_mut) {
            draft.save_error = Some(error);
        }
    }
}

/// The line-number column (`formatLineNumbers`), kept until the line count changes.
#[derive(Clone, Debug)]
pub(in crate::environment_ui) struct Gutter {
    lines: usize,
    text: Rc<str>,
}

impl Default for Gutter {
    fn default() -> Self {
        Self { lines: 1, text: format_line_numbers(1).into() }
    }
}

impl Gutter {
    pub(in crate::environment_ui) fn lines(&self) -> usize {
        self.lines
    }

    pub(in crate::environment_ui) fn text(&self) -> Rc<str> {
        Rc::clone(&self.text)
    }

    fn count(&mut self, content: &str) {
        let lines = count_text_lines(content);
        if lines != self.lines {
            *self = Self { lines, text: format_line_numbers(lines).into() };
        }
    }
}

/// `countTextLines`: one more than the line breaks.
pub fn count_text_lines(text: &str) -> usize {
    1 + text.bytes().filter(|byte| *byte == b'\n').count()
}

/// `formatLineNumbers`: `1` to `lines`, one a line.
pub fn format_line_numbers(lines: usize) -> String {
    let mut out = String::new();
    for line in 1..=lines.max(1) {
        if line > 1 {
            out.push('\n');
        }
        out.push_str(&line.to_string());
    }
    out
}

impl EnvironmentUi {
    /// The file with unsaved edits in `folder`, whether Files shows it or put it aside.
    pub fn unsaved_file_in(&self, folder: &Path) -> Option<&str> {
        if self.files_workspace_folder.as_deref() == Some(folder) {
            return self.file_dirty.then_some(self.open_file.as_deref().unwrap_or("the open file"));
        }
        let session = self.files.sessions.get(folder)?;
        session.draft.as_ref().and(session.open_file.as_deref())
    }

    /// Every folder that holds an unsaved edit, with the file.
    fn unsaved_by_folder(&self) -> HashMap<PathBuf, String> {
        let folders = self.files_workspace_folder.iter().chain(self.files.sessions.keys());
        folders.filter_map(|folder| Some((folder.clone(), self.unsaved_file_in(folder)?.to_owned()))).collect()
    }

    /// The editor holds other text now: its unsaved state and line numbers follow.
    pub(in crate::environment_ui) fn measure_editor(&mut self) {
        self.file_dirty = self.open_file.is_some() && self.file_editor.text != self.file_saved_content;
        self.files.gutter.count(&self.file_editor.text);
    }

    /// An editor with nothing in it.
    pub(in crate::environment_ui) fn clear_editor(&mut self) {
        self.file_editor = TextEdit::new("");
        self.file_saved_content.clear();
        self.file_version.clear();
        (self.file_load_error, self.file_save_error) = (None, None);
        self.file_saved_notice = false;
        self.measure_editor();
    }

    fn park_files(&mut self) {
        self.measure_editor();
        let editor = std::mem::take(&mut self.file_editor);
        let draft = self.file_dirty.then(|| FileDraft {
            editor,
            saved_content: std::mem::take(&mut self.file_saved_content),
            version: std::mem::take(&mut self.file_version),
            save_error: self.file_save_error.take(),
        });
        let session = FilesSession {
            query: std::mem::take(&mut self.files.query),
            expanded: std::mem::take(&mut self.files_expanded),
            open_file: self.open_file.take(),
            wrap: std::mem::take(&mut self.files.wrap),
            comments: std::mem::take(&mut self.files.comments),
            draft,
        };
        if let Some(folder) = self.files_workspace_folder.take() {
            self.files.sessions.insert(folder, session);
        }
    }
}

impl App {
    /// Every file with unsaved edits, the one Files shows first: closing the window loses the ones
    /// put aside too.
    pub fn unsaved_files(&self) -> Vec<UnsavedFile> {
        let ui = &self.environment_ui;
        let open = ui.files_workspace_folder.as_deref().and_then(|folder| ui.unsaved_file_in(folder));
        let mut aside: Vec<_> = ui
            .files
            .sessions
            .keys()
            .filter_map(|folder| {
                let path = ui.unsaved_file_in(folder)?.to_owned();
                Some(UnsavedFile { path, workspace: Some(self.workspace_name_of(folder)) })
            })
            .collect();
        aside.sort_by(|a, b| (&a.workspace, &a.path).cmp(&(&b.workspace, &b.path)));
        open.map(|path| UnsavedFile { path: path.to_owned(), workspace: None }).into_iter().chain(aside).collect()
    }

    /// The name of the workspace that `folder` belongs to, or the folder's own.
    fn workspace_name_of(&self, folder: &Path) -> String {
        self.workspaces
            .iter()
            .find(|workspace| workspace.folder_path.as_deref().map(Path::new) == Some(folder))
            .map_or_else(|| folder.display().to_string(), |workspace| workspace.name.clone())
    }

    /// Files follows the workspace on screen: the folder it showed is put aside with its unsaved
    /// edits, and the new one comes back as it was left. True when the folder changed.
    pub(crate) fn sync_files_folder(&mut self) -> bool {
        let folder = self.active_environment_folder().filter(|_| {
            self.top_bar_workspace_entry().is_none_or(|ws| self.workspace_permission_for(&ws.id) != "none")
        });
        if self.environment_ui.files_workspace_folder == folder {
            return false;
        }
        self.dismiss_file_question();
        let ui = &mut self.environment_ui;
        ui.park_files();
        ui.clear_editor();
        ui.files.awaited = None;
        ui.files.shown = false;
        // `previewPath` is about a file of the folder that was left.
        ui.files.code_preview = CodePreview::default();
        let session = folder.as_ref().and_then(|folder| ui.files.sessions.remove(folder)).unwrap_or_default();
        ui.files_workspace_folder = folder;
        ui.files.query = session.query;
        ui.files.wrap = session.wrap;
        ui.files.comments = session.comments;
        ui.files_expanded = session.expanded;
        ui.open_file = session.open_file;
        if let Some(draft) = session.draft {
            ui.file_editor = draft.editor;
            ui.file_saved_content = draft.saved_content;
            ui.file_version = draft.version;
            ui.file_save_error = draft.save_error;
            ui.measure_editor();
        } else {
            self.read_open_file();
        }
        self.sync_file_rows();
        true
    }

    /// Every unsaved edit is given up, those put aside too: the editor holds what is saved again.
    pub(crate) fn drop_file_edits(&mut self) {
        self.dismiss_file_question();
        let ui = &mut self.environment_ui;
        for session in ui.files.sessions.values_mut() {
            session.draft = None;
        }
        for save in &mut ui.files.saving {
            save.edits_given_up = true;
        }
        ui.file_save_error = None;
        if ui.file_dirty {
            ui.file_editor = TextEdit::new(&ui.file_saved_content);
            ui.measure_editor();
        }
        self.workspace_changes.unsaved.publish(HashMap::new());
    }

    /// A removed workspace or worktree takes what Files kept for its folder with it.
    pub(crate) fn forget_files_of(&mut self, folder: &Path) {
        let ui = &mut self.environment_ui;
        ui.files.sessions.remove(folder);
        ui.files.indexes.remove(folder);
        if ui.files_workspace_folder.as_deref() == Some(folder) {
            ui.open_file = None;
            ui.clear_editor();
        }
    }

    /// A workspace can go without its window asking: a paired computer or an approved proposal
    /// removed it, or its folder was replaced. What Files kept for a folder no workspace has any
    /// more can't be reached again, so it goes too, and an edit lost that way is named.
    pub(crate) fn forget_files_of_removed_workspaces(&mut self) {
        let ui = &self.environment_ui;
        let kept = ui.files.sessions.keys().chain(ui.files.indexes.keys()).chain(&ui.files_workspace_folder);
        let gone: BTreeSet<PathBuf> = kept
            .filter(|folder| {
                !self.workspaces.iter().any(|w| w.folder_path.as_deref().map(Path::new) == Some(folder.as_path()))
            })
            .cloned()
            .collect();
        for folder in gone {
            if let Some(file) = self.environment_ui.unsaved_file_in(&folder) {
                let note = format!("The unsaved edit to {file} went with its workspace");
                self.toast_now(ToastKind::Warning, &note, Some(&folder.display().to_string()));
            }
            self.forget_files_of(&folder);
        }
    }

    /// Once a frame: Files lists its folder when it comes on screen, "Saved" leaves after a moment,
    /// and the open file's unsaved state follows its text.
    pub(crate) fn files_tick(&mut self, tx: &mut rune::Tx) -> bool {
        if std::mem::take(&mut self.environment_ui.files.reveal) {
            self.show_environment_tools(TopBarToolTab::Files, None, None, tx);
        }
        let shown = self.files_on_screen() && !self.environment_ui.git_busy;
        if shown && !self.environment_ui.files.shown {
            self.list_folder_if_stale();
        }
        self.environment_ui.files.shown = shown;
        let searched = self.environment_ui.files.rows.searching();
        let mut changed = self.sync_file_rows();
        if changed && (searched || self.environment_ui.files.rows.searching()) {
            // Another search starts at the top of its results.
            tx.scroll_to_instant(super::tree::FILES_LIST_KEY, 0.0, 0.0);
        }
        if self.environment_ui.open_file.is_some() {
            let was = self.environment_ui.file_dirty;
            let dirty = self.environment_ui.file_editor.text != self.environment_ui.file_saved_content;
            if was != dirty {
                self.environment_ui.measure_editor();
                changed = true;
            }
        }
        let colours = self.environment_ui.step_colours(self.files_on_screen());
        changed |= colours.redraw;
        if let Some(soon) = colours.again {
            self.periodic_wakes.ask(tx, "file-colours", soon);
        }
        self.workspace_changes.unsaved.publish(self.environment_ui.unsaved_by_folder());
        let blocked = self.settings_blocked_reason();
        if self.sidebar.settings_blocked != blocked {
            self.sidebar.settings_blocked = blocked;
            changed = true;
        }
        if let Some(until) = self.environment_ui.files.saved_until {
            let left = until - self.now();
            if left <= 0 {
                self.environment_ui.files.saved_until = None;
                changed |= std::mem::take(&mut self.environment_ui.file_saved_notice);
            } else {
                let left = std::time::Duration::from_millis(left.unsigned_abs());
                self.periodic_wakes.ask(tx, "file-saved-notice", left);
            }
        }
        changed
    }
}
