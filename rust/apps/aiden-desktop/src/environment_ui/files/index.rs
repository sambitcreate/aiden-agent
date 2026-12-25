//! The Files tree's index (`useWorkspaceFileIndex`, `useFileIndex` in `files-panel.tsx`): a folder is
//! listed on its own thread, and the last listing stays up while a newer one loads or fails.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_remote_host::workspace_files::{
    WorkspaceFileEntry, WorkspaceFileIndex, WorkspaceFileKind, list_workspace_files,
};

use crate::app::{App, AppEvent, UiEvent};

/// `staleTime` of the index query: a listing younger than this is shown again without another read.
const STALE_AFTER_MS: i64 = 30_000;

/// What is known of one folder's files.
#[derive(Clone, Debug, Default)]
pub struct FileIndex {
    /// The last listing, sorted like the panel; `None` until one succeeded.
    pub entries: Option<Arc<Vec<WorkspaceFileEntry>>>,
    /// The listing stopped at 4,000 entries.
    pub truncated: bool,
    /// Why the last listing failed; a listing before it stays in `entries`.
    pub error: Option<String>,
    pub loading: bool,
    /// Files changed while a listing was running: list once more when it ends.
    again: bool,
    /// When the last listing ended, or `None` when the next look at the panel lists again.
    read_at: Option<i64>,
    /// Counts the listings that landed.
    revision: u64,
}

impl FileIndex {
    /// The entry at `path`, if the last listing had it.
    pub fn kind_of(&self, path: &str) -> Option<WorkspaceFileKind> {
        self.entries.as_ref()?.iter().find(|entry| entry.path == path).map(|entry| entry.kind)
    }

    /// The next look at the panel lists the folder again.
    pub(in crate::environment_ui) fn invalidate(&mut self) {
        self.read_at = None;
    }

    fn land(&mut self, result: Result<WorkspaceFileIndex, String>, now: i64) {
        self.loading = false;
        self.read_at = Some(now);
        match result {
            Ok(index) => {
                self.entries = Some(Arc::new(index.entries));
                self.truncated = index.truncated;
                self.error = None;
                self.revision += 1;
            }
            Err(message) => self.error = Some(message),
        }
    }
}

/// The rows the tree shows (`visibleEntries`), kept until the index, the search or an open folder
/// changes: typing in the editor never walks 4,000 entries again.
#[derive(Clone, Debug, Default)]
pub struct FileRows {
    folder: Option<PathBuf>,
    revision: u64,
    query: String,
    expanded: BTreeSet<String>,
    entries: Arc<Vec<WorkspaceFileEntry>>,
    /// The listed entries, as positions in the index; replaced only by another walk.
    pub shown: Arc<Vec<usize>>,
}

impl FileRows {
    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// The listed row at `index`.
    pub fn get(&self, index: usize) -> Option<&WorkspaceFileEntry> {
        self.shown.get(index).and_then(|entry| self.entries.get(*entry))
    }

    /// Whether a search narrows the tree to a flat list of files.
    pub fn searching(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn position(&self, path: &str) -> Option<usize> {
        self.shown.iter().position(|entry| self.entries.get(*entry).is_some_and(|entry| entry.path == path))
    }
}

/// `visibleEntries`: with a search every file whose path holds it, else each entry whose ancestors
/// are all expanded.
fn visible_rows(entries: &[WorkspaceFileEntry], query: &str, expanded: &BTreeSet<String>) -> Vec<usize> {
    let shown = |entry: &WorkspaceFileEntry| {
        if !query.is_empty() {
            return entry.kind == WorkspaceFileKind::File && entry.path.to_lowercase().contains(query);
        }
        let parent = entry.parent_path.as_str();
        parent.is_empty()
            || (expanded.contains(parent)
                && parent.match_indices('/').all(|(end, _)| parent.get(..end).is_some_and(|up| expanded.contains(up))))
    };
    entries.iter().enumerate().filter(|(_, entry)| shown(entry)).map(|(index, _)| index).collect()
}

impl App {
    /// The index of the folder Files shows.
    pub fn file_index(&self) -> Option<&FileIndex> {
        let folder = self.environment_ui.files_workspace_folder.as_deref()?;
        self.environment_ui.files.indexes.get(folder)
    }

    /// Lists `folder` on its own thread; asked while a listing runs, it lists once more after it.
    pub(in crate::environment_ui) fn list_folder(&mut self, folder: &Path) {
        let index = self.environment_ui.files.indexes.entry(folder.to_path_buf()).or_default();
        if index.loading {
            index.again = true;
            return;
        }
        (index.loading, index.again) = (true, false);
        let (folder, ui) = (folder.to_path_buf(), self.services.ui.clone());
        std::thread::spawn(move || {
            let result = list_workspace_files(&folder).map_err(|error| {
                if error.message.is_empty() {
                    "Aiden could not index this workspace.".to_owned()
                } else {
                    error.message
                }
            });
            ui.send(UiEvent::App(AppEvent::WorkspaceFilesListed { folder, result }));
        });
    }

    /// Lists the folder on screen unless its last listing is fresh (`refetchOnMount` with `staleTime`).
    pub(in crate::environment_ui) fn list_folder_if_stale(&mut self) {
        let Some(folder) = self.environment_ui.files_workspace_folder.clone() else { return };
        let now = self.now();
        let index = self.environment_ui.files.indexes.entry(folder.clone()).or_default();
        let fresh = index.read_at.is_some_and(|at| now - at < STALE_AFTER_MS);
        if !index.loading && !fresh {
            self.list_folder(&folder);
        }
    }

    /// A listing ended. A link that waited for it opens now.
    pub(crate) fn workspace_files_listed(
        &mut self,
        folder: PathBuf,
        result: Result<WorkspaceFileIndex, String>,
        tx: &mut rune::Tx,
    ) {
        let now = self.now();
        let index = self.environment_ui.files.indexes.entry(folder.clone()).or_default();
        index.land(result, now);
        if std::mem::take(&mut index.again) {
            self.list_folder(&folder);
            // The listing that was asked for is still to come; this one may predate the change.
            self.sync_file_rows();
            return;
        }
        self.sync_file_rows();
        if self.environment_ui.files_workspace_folder.as_deref() == Some(folder.as_path())
            && let Some(path) = self.environment_ui.files.awaited.take()
        {
            self.reveal_listed_path(&path, tx);
        }
    }

    /// Brings the tree's rows up to date; true when they changed.
    pub(crate) fn sync_file_rows(&mut self) -> bool {
        let ui = &mut self.environment_ui;
        let query = ui.files.query.text.trim().to_lowercase();
        let folder = ui.files_workspace_folder.as_ref();
        let index = folder.and_then(|folder| ui.files.indexes.get(folder));
        let revision = index.map_or(0, |index| index.revision);
        let rows = &ui.files.rows;
        if rows.folder.as_ref() == folder
            && rows.revision == revision
            && rows.query == query
            && rows.expanded == ui.files_expanded
        {
            return false;
        }
        let entries = index.and_then(|index| index.entries.clone()).unwrap_or_default();
        let shown = Arc::new(visible_rows(&entries, &query, &ui.files_expanded));
        ui.files.rows =
            FileRows { folder: folder.cloned(), revision, query, expanded: ui.files_expanded.clone(), entries, shown };
        true
    }
}
