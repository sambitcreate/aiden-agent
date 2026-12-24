//! In-memory directory index cache for `PiCompactionSessionStore` (`#1110`,
//! `main/services/pi-compaction-session-store.ts`).
//!
//! Caches per-file ownership and history-body inspection results keyed by
//! `(file_name, FileStamp { size, modified_nanos, ino })`, validated against live
//! `fs::read_dir` + `symlink_metadata` so any external creation, edit, truncation,
//! or deletion invalidates immediately without changing `aiden-journal-index.json`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JournalFileStamp {
    size: u64,
    modified_secs: u64,
    modified_nanos: u32,
    #[cfg(unix)]
    ino: u64,
}

impl JournalFileStamp {
    pub(crate) fn from_metadata(meta: &fs::Metadata) -> Self {
        let (modified_secs, modified_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
        Self {
            size: meta.len(),
            modified_secs,
            modified_nanos,
            #[cfg(unix)]
            ino: {
                use std::os::unix::fs::MetadataExt as _;
                meta.ino()
            },
        }
    }

    pub(crate) fn of_path(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(Self::from_metadata(&meta))
    }
}

/// Cached inspection outcome for one journal, backup, or migration receipt file.
#[derive(Debug, Clone)]
pub(crate) struct CachedJournalFile {
    pub(crate) stamp: JournalFileStamp,
    /// Owning chat id when the file header (or receipt JSON) cleanly identified one.
    pub(crate) owner_id: Option<String>,
    /// Whether the file has body records beyond empty-session scaffolding (`has_chat_history`).
    pub(crate) has_body: Option<bool>,
}

/// Thread-safe per-root cache of inspected journal file metadata.
#[derive(Debug, Default)]
pub(crate) struct JournalDirIndexCache {
    roots: Mutex<HashMap<PathBuf, HashMap<String, CachedJournalFile>>>,
}

impl JournalDirIndexCache {
    /// Looks up a cached inspection record for `(root, file_name)` only if its live
    /// [`JournalFileStamp`] still matches.
    pub(crate) fn get(&self, root: &Path, file_name: &str, live_stamp: JournalFileStamp) -> Option<CachedJournalFile> {
        let map = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(root).and_then(|files| files.get(file_name)).filter(|entry| entry.stamp == live_stamp).cloned()
    }

    /// Inserts or updates a cached inspection record for `(root, file_name)`.
    pub(crate) fn put(&self, root: &Path, file_name: String, entry: CachedJournalFile) {
        let mut map = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        map.entry(root.to_path_buf()).or_default().insert(file_name, entry);
    }

    /// Drops entries in `root` whose names are no longer present in `live_names`.
    pub(crate) fn retain_live(&self, root: &Path, live_names: &std::collections::HashSet<String>) {
        let mut map = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(files) = map.get_mut(root) {
            files.retain(|name, _| live_names.contains(name));
        }
    }

    /// Removes one file from the cache (e.g. after deletion or quarantine).
    pub(crate) fn evict_file(&self, root: &Path, file_name: &str) {
        let mut map = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(files) = map.get_mut(root) {
            files.remove(file_name);
        }
    }

    /// Clears all cached entries for `root`.
    pub(crate) fn clear_root(&self, root: &Path) {
        self.roots.lock().unwrap_or_else(PoisonError::into_inner).remove(root);
    }
}
