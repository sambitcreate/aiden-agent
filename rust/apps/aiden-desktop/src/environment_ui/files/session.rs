//! What Files remembers for each workspace folder (`EditorSession`, `sessionCacheRef` in
//! `files-panel.tsx`): leaving a folder puts its search, open folders and open file aside, with the
//! file's unsaved edits, and coming back brings them all back.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_feature_models::ModelsHost as _;
use rune::TextEdit;

use super::index::{FileIndex, FileRows};
use crate::app::App;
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
    /// The panel was on screen and free to list at the last frame.
    pub(in crate::environment_ui) shown: bool,
    /// When "Saved" leaves the editor's header.
    pub(in crate::environment_ui) saved_until: Option<i64>,
    pub(in crate::environment_ui) gutter: Gutter,
    /// What the other folders left behind.
    sessions: HashMap<PathBuf, FilesSession>,
}

/// One folder's Files, put aside.
#[derive(Clone, Debug, Default)]
struct FilesSession {
    query: TextEdit,
    expanded: BTreeSet<String>,
    open_file: Option<String>,
    wrap: bool,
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

    /// Whether any folder holds an unsaved edit: closing the window loses the ones put aside too.
    pub fn any_unsaved_file(&self) -> bool {
        self.file_dirty || self.files.sessions.values().any(|session| session.draft.is_some())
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
            draft,
        };
        if let Some(folder) = self.files_workspace_folder.take() {
            self.files.sessions.insert(folder, session);
        }
    }
}

impl App {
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
        let session = folder.as_ref().and_then(|folder| ui.files.sessions.remove(folder)).unwrap_or_default();
        ui.files_workspace_folder = folder;
        ui.files.query = session.query;
        ui.files.wrap = session.wrap;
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
        self.update_file_nav_blocker(self.environment_ui.file_dirty);
        self.sync_file_rows();
        true
    }

    /// A removed workspace or worktree takes what Files kept for its folder with it.
    pub(crate) fn forget_files_of(&mut self, folder: &Path) {
        let ui = &mut self.environment_ui;
        ui.files.sessions.remove(folder);
        ui.files.indexes.remove(folder);
        if ui.files_workspace_folder.as_deref() == Some(folder) {
            ui.open_file = None;
            ui.clear_editor();
            self.update_file_nav_blocker(false);
        }
    }

    /// Once a frame: Files lists its folder when it comes on screen, "Saved" leaves after a moment,
    /// and the open file's unsaved state follows its text.
    pub(crate) fn files_tick(&mut self, tx: &mut rune::Tx) -> bool {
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
                self.update_file_nav_blocker(dirty);
                changed = true;
            }
        }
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
