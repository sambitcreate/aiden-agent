//! What a journal's file said when it was last read, for as long as the file stays the same
//! (`dirCache`, `main/services/pi-compaction-session-store.ts`).
//!
//! Finding the journals of one chat means knowing who owns every file under the root. Without this
//! each chat deleted, forked or checked for history reads every other chat's journal in full.
//! Electron writes its cache into `aiden-journal-index.json`; this one lives with the store.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::session_store::{JournalInspection, StoreError, inspect_journal_history};

/// Device, inode, size and the two times a write moves.
type Stamp = (u64, u64, u64, (i64, i64), (i64, i64));

fn stamp(path: &Path) -> Option<Stamp> {
    let file = fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file)?;
    let modified = (file.mtime(), file.mtime_nsec());
    Some((file.dev(), file.ino(), file.size(), modified, (file.ctime(), file.ctime_nsec())))
}

/// The journals read so far, by path.
#[derive(Default)]
pub(crate) struct InspectedJournals(Mutex<HashMap<PathBuf, (Stamp, JournalInspection)>>);

impl InspectedJournals {
    /// [`inspect_journal_history`], reading the file only when it changed.
    pub(crate) fn inspect(&self, path: &Path) -> Result<JournalInspection, StoreError> {
        // Taken before the read: a write landing in between leaves an older stamp, which the next
        // call reads again.
        let before = stamp(path);
        if let Some((kept, inspection)) = self.lock().get(path)
            && Some(*kept) == before
        {
            return Ok(inspection.clone());
        }
        let inspection = inspect_journal_history(path)?;
        if let Some(before) = before {
            self.lock().insert(path.to_path_buf(), (before, inspection.clone()));
        }
        Ok(inspection)
    }

    /// The chat that owns the journal at `path`, when it can be read.
    pub(crate) fn owner(&self, path: &Path) -> Option<String> {
        self.inspect(path).ok().map(|inspection| inspection.chat_id)
    }

    /// Forgets the journals that are not among `files`, every one there is.
    pub(crate) fn keep_only(&self, files: &[PathBuf]) {
        let live: HashSet<&PathBuf> = files.iter().collect();
        self.lock().retain(|path, _| live.contains(path));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, (Stamp, JournalInspection)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"{"type":"session","id":"chat-1"}"#;

    #[test]
    fn a_journal_is_read_again_only_after_it_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        fs::write(&path, HEADER).unwrap();
        let journals = InspectedJournals::default();
        assert!(!journals.inspect(&path).unwrap().has_body);
        // What is kept answers for the unchanged file.
        journals.lock().get_mut(&path).unwrap().1.chat_id = "kept".to_owned();
        assert_eq!(journals.owner(&path).as_deref(), Some("kept"));

        fs::write(&path, format!("{HEADER}\n{{\"type\":\"message\"}}\n")).unwrap();
        let read = journals.inspect(&path).unwrap();
        assert_eq!((read.chat_id.as_str(), read.has_body), ("chat-1", true));

        fs::remove_file(&path).unwrap();
        assert!(journals.owner(&path).is_none(), "a deleted journal has no owner");
        journals.keep_only(&[]);
        assert!(journals.lock().is_empty());
    }
}
