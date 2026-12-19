//! The `@` picker's file index (`useWorkspaceFileIndex` in `renderer/lib/queries.ts`).
//!
//! A folder is listed on its own thread the first time a mention is typed in it, and again once the
//! listing is 30 seconds old; the last listing stays up while a newer one loads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use aiden_composer_core::mentions::{MentionCandidate, mention_candidate};
use aiden_feature_composer::MentionFiles;
use aiden_remote_host::workspace_files::{WorkspaceFileKind, list_workspace_files};

use crate::app::{App, AppEvent, UiEvent, UiSender};

const STALE_AFTER_MS: i64 = 30_000;
/// A folder that could not be listed is tried again sooner.
const RETRY_AFTER_MS: i64 = 5_000;

#[derive(Debug, Default)]
struct Listing {
    files: Option<Vec<MentionCandidate>>,
    failed: bool,
    loading: bool,
    read_at: i64,
}

/// Every folder listed so far.
#[derive(Debug, Default)]
pub struct MentionIndex {
    folders: Mutex<HashMap<PathBuf, Listing>>,
}

impl MentionIndex {
    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Listing>> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is known of `root`'s files, asking for a listing when there is none or it is old.
    fn files(&self, root: &Path, now: i64, ui: &UiSender) -> MentionFiles {
        let mut folders = self.lock();
        let listing = folders.entry(root.to_path_buf()).or_default();
        let keep_for = if listing.failed { RETRY_AFTER_MS } else { STALE_AFTER_MS };
        let read = listing.files.is_some() || listing.failed;
        if !listing.loading && (!read || now - listing.read_at >= keep_for) {
            listing.loading = true;
            let (root, ui) = (root.to_path_buf(), ui.clone());
            std::thread::spawn(move || {
                let files = list(&root);
                ui.send(UiEvent::App(AppEvent::MentionFilesListed { root, files }));
            });
        }
        match &listing.files {
            Some(files) => MentionFiles::Ready(files.clone()),
            None if listing.failed && !listing.loading => MentionFiles::Failed,
            None => MentionFiles::Loading,
        }
    }

    /// A listing finished. One that failed keeps the files listed before it.
    fn listed(&self, root: PathBuf, files: Option<Vec<MentionCandidate>>, now: i64) {
        let mut folders = self.lock();
        let listing = folders.entry(root).or_default();
        listing.loading = false;
        listing.read_at = now;
        listing.failed = files.is_none();
        if files.is_some() {
            listing.files = files;
        }
    }
}

fn list(root: &Path) -> Option<Vec<MentionCandidate>> {
    let index = list_workspace_files(root).ok()?;
    let files = index.entries.iter().filter_map(|entry| {
        let kind = match entry.kind {
            WorkspaceFileKind::File => "file",
            WorkspaceFileKind::Directory => "directory",
            WorkspaceFileKind::Symlink => "symlink",
        };
        mention_candidate(&entry.path, kind)
    });
    Some(files.collect())
}

impl App {
    /// The open composer's workspace files, for `@` mentions.
    pub(crate) fn composer_mention_files(&self, root: &Path) -> MentionFiles {
        self.mention_index.files(root, self.now(), &self.services.ui)
    }

    /// Applies a finished background listing.
    pub(crate) fn mention_files_listed(&mut self, root: PathBuf, files: Option<Vec<MentionCandidate>>) {
        self.mention_index.listed(root, files, self.now());
    }
}
