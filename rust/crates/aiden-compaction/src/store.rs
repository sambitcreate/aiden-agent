//! D11 `rust-runs/` session store for compaction and run journals: opens `MemorySession`
//! journals under `<userData>/rust-runs/` and deletes a chat's private data even when the file's
//! header or index metadata is corrupt.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_runtime::session::{MemorySession, SessionError};
use aiden_core::{Clock, IdSource};

/// A Rust-owned session store backed by `<root>/rust-runs/` (plan D11).
#[derive(Clone)]
pub struct CompactionSessionStore {
    root: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

fn valid_chat_id(chat_id: &str) -> Result<&str, SessionError> {
    if chat_id.is_empty()
        || chat_id.len() > 200
        || chat_id == "."
        || chat_id == ".."
        || chat_id.contains('/')
        || chat_id.contains('\\')
        || chat_id.chars().any(|ch| ch.is_control())
    {
        return Err(SessionError(format!("Invalid chat id: {chat_id:?}")));
    }
    Ok(chat_id)
}

impl CompactionSessionStore {
    /// A store rooted at `root` (its journals live at `<root>/rust-runs/<chat_id>.json`).
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { root: root.into(), clock, ids }
    }

    /// Root directory passed at construction.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `rust-runs/` directory under [`Self::root`].
    pub fn runs_dir(&self) -> PathBuf {
        self.root.join("rust-runs")
    }

    /// The journal path for `chat_id` inside `rust-runs/`.
    pub fn journal_path(&self, chat_id: &str) -> Result<PathBuf, SessionError> {
        let id = valid_chat_id(chat_id)?;
        Ok(self.runs_dir().join(format!("{id}.json")))
    }

    /// Open (or create) the persistent [`MemorySession`] at `<root>/rust-runs/<chat_id>.json`.
    pub fn open_chat(&self, chat_id: &str) -> Result<MemorySession, SessionError> {
        let id = valid_chat_id(chat_id)?;
        MemorySession::open_file(&self.root, id, self.clock.clone(), self.ids.clone())
    }

    /// Delete the journal and every sidecar the journal's `DataStore` writes for `chat_id` under
    /// `rust-runs/` (`<id>.json`, `<id>.json.invalid-*`, `<id>.json.conflict-*` and the hidden
    /// `.<id>.json.*` staging, held and previous copies). Nothing is parsed, so a corrupt header or
    /// body never blocks deletion, and another chat's files never match.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), SessionError> {
        let id = valid_chat_id(chat_id)?;
        let runs_dir = self.runs_dir();
        let file = format!("{id}.json");
        let sidecar = format!("{file}.");
        let hidden = format!(".{file}.");
        let entries = match fs::read_dir(&runs_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(SessionError(err.to_string())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| SessionError(e.to_string()))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name == file || name.starts_with(&sidecar) || name.starts_with(&hidden)) && entry.path().is_file() {
                remove_if_present(&entry.path())?;
            }
        }
        Ok(())
    }
}

fn remove_if_present(path: &Path) -> Result<(), SessionError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SessionError(err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_chat_removes_its_sidecars_and_never_another_chats_files() {
        let temp = aiden_testkit::TempRoot::new();
        let root = temp.user_data();
        let runs = root.join("rust-runs");
        fs::create_dir_all(&runs).unwrap();
        let mine = [
            "chat.json",
            "chat.json.invalid-1-abc",
            "chat.json.conflict-x",
            ".chat.json.u1.tmp",
            ".chat.json.h.u2.held",
        ];
        let theirs = ["chat.1.json", ".chat.1.json.u3.tmp", "chat.1.json.invalid-2-def", "chatty.json"];
        for name in mine.iter().chain(theirs.iter()) {
            fs::write(runs.join(name), "PRIVATE BODY").unwrap();
        }
        let store = CompactionSessionStore::new(
            &root,
            Arc::new(aiden_core::FakeClock::new(0)),
            Arc::new(aiden_core::SequentialIds::new(1, 1)),
        );
        store.delete_chat("chat").unwrap();
        for name in mine {
            assert!(!runs.join(name).exists(), "{name} should be deleted");
        }
        for name in theirs {
            assert!(runs.join(name).exists(), "{name} belongs to another chat");
        }
    }
}
