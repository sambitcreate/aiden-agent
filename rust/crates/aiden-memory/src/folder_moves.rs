//! Durable workspace folder memory moves (`main/services/folder-memory-moves.ts` and
//! `main/services/folder-memory-moves-main.ts`).
//!
//! Workspace memory is scoped by a hash of the workspace's folder, so pointing a workspace at a
//! new folder must move its memory to the new folder's scope. The workspace record and the memory
//! database are separate stores, so the move is written down first as an intent and cleared only
//! once the memory has moved. A move that failed (a busy database) or never ran (a crash after the
//! record was saved) is finished on the next launch.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::shared::shared_workspace_scope_id;
use crate::writer::{MemoryScope, MemoryStore};

/// Filename inside `<userData>` for pending workspace memory moves (`folder-memory-moves-main.ts`).
pub const FOLDER_MEMORY_MOVES_FILE_NAME: &str = "memory-folder-moves.json";

/// One pending workspace folder memory move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderMemoryMove {
    pub workspace_id: String,
    /// Memory scope id of the folder the workspace left.
    pub from: String,
    /// Memory scope id of the folder the workspace now uses.
    pub to: String,
}

/// Dependencies for [`FolderMemoryMoves`] (`FolderMemoryMovesDeps`).
pub trait FolderMemoryMovesDeps: Send + Sync {
    /// Pending moves, oldest first; empty when nothing is pending.
    fn read(&self) -> Result<Vec<FolderMemoryMove>, String>;
    /// Durably replace the pending moves.
    fn write(&self, moves: &[FolderMemoryMove]) -> Result<(), String>;
    /// Move every fact and indexed document from one scope to another.
    fn move_scope(&self, from: &str, to: &str) -> Result<(), String>;
    /// The memory scope id of the workspace's folder now, or `None` when the workspace no longer
    /// exists or has no folder.
    fn current_scope(&self, workspace_id: &str) -> Result<Option<String>, String>;
    /// Log a non-fatal error (move failure, settle failure).
    fn log_error(&self, message: &str, error: &str);
}

/// Handle returned by [`FolderMemoryMoves::begin`] (`FolderMemoryMoveIntent`).
pub struct FolderMemoryMoveIntent<D: FolderMemoryMovesDeps> {
    moves: FolderMemoryMoves<D>,
    entry: FolderMemoryMove,
    finished: AtomicBool,
}

impl<D: FolderMemoryMovesDeps> FolderMemoryMoveIntent<D> {
    /// Call once the workspace record is (or is not) saved. A saved change moves the memory now;
    /// an unsaved one forgets the intent. Never returns an error: a move that fails stays pending
    /// for the next launch.
    pub fn finish(&self, saved: bool) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut guard = self.moves.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pos) = guard.in_flight.iter().position(|entry| entry == &self.entry) {
            guard.in_flight.remove(pos);
        }
        let result = if !saved {
            self.moves.deps.read().and_then(|pending| {
                let mut next = pending;
                if let Some(index) = next.iter().position(|entry| entry == &self.entry) {
                    next.remove(index);
                    self.moves.deps.write(&next)?;
                }
                Ok(())
            })
        } else {
            self.moves.settle_locked(&guard.in_flight)
        };
        if let Err(error) = result {
            self.moves
                .deps
                .log_error("Could not finish moving a workspace's memory; will retry on next launch.", &error);
        }
    }
}

struct State {
    /// Intents whose record save is still in progress in this process. A settle must not judge
    /// them by the record yet.
    in_flight: Vec<FolderMemoryMove>,
}

/// Serialized coordinator for durable workspace folder memory moves (`createFolderMemoryMoves`).
pub struct FolderMemoryMoves<D: FolderMemoryMovesDeps> {
    deps: Arc<D>,
    inner: Arc<Mutex<State>>,
}

impl<D: FolderMemoryMovesDeps> Clone for FolderMemoryMoves<D> {
    fn clone(&self) -> Self {
        Self { deps: Arc::clone(&self.deps), inner: Arc::clone(&self.inner) }
    }
}

impl<D: FolderMemoryMovesDeps> FolderMemoryMoves<D> {
    #[must_use]
    pub fn new(deps: D) -> Self {
        Self { deps: Arc::new(deps), inner: Arc::new(Mutex::new(State { in_flight: Vec::new() })) }
    }

    /// Record that a workspace is about to change folders, before its record is saved. Returns an
    /// error when the intent cannot be written, so the folder change stops rather than leave
    /// memory behind with no record of it.
    pub fn begin(&self, entry: FolderMemoryMove) -> Result<FolderMemoryMoveIntent<D>, String> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut pending = self.deps.read()?;
        pending.push(entry.clone());
        self.deps.write(&pending)?;
        guard.in_flight.push(entry.clone());
        drop(guard);
        Ok(FolderMemoryMoveIntent { moves: self.clone(), entry, finished: AtomicBool::new(false) })
    }

    /// Finish moves left pending by a failure or a crash. Never returns an error.
    pub fn settle(&self) {
        let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = self.settle_locked(&guard.in_flight) {
            self.deps.log_error("Could not finish pending workspace memory moves.", &error);
        }
    }

    fn settle_locked(&self, in_flight: &[FolderMemoryMove]) -> Result<(), String> {
        let pending = self.deps.read()?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut remaining = Vec::new();
        let mut blocked = std::collections::HashSet::new();
        for (index, entry) in pending.iter().enumerate() {
            if in_flight.contains(entry) || blocked.contains(&entry.workspace_id) {
                remaining.push(entry.clone());
                continue;
            }
            let Some(current) = self.deps.current_scope(&entry.workspace_id)? else {
                // The workspace is gone.
                continue;
            };
            // The save landed if the record points at the new folder now, or if a later change of
            // this workspace started from it (a change begins only from the folder the record
            // holds). A later change that started anywhere else proves this one never landed.
            let landed = current == entry.to
                || pending[index + 1..]
                    .iter()
                    .any(|later| later.workspace_id == entry.workspace_id && later.from == entry.to);
            if !landed {
                continue;
            }
            if let Err(error) = self.deps.move_scope(&entry.from, &entry.to) {
                self.deps.log_error(
                    "Could not move a workspace's memory to its new folder; will retry on next launch.",
                    &error,
                );
                remaining.push(entry.clone());
                // Later moves of this workspace depend on this one landing first.
                blocked.insert(entry.workspace_id.clone());
            }
        }
        if remaining.len() != pending.len() {
            self.deps.write(&remaining)?;
        }
        Ok(())
    }
}

/// Validates the pending-moves file; anything malformed is dropped (`parseFolderMemoryMoves`).
#[must_use]
pub fn parse_folder_memory_moves(value: &Value) -> Vec<FolderMemoryMove> {
    let Some(moves) = value.get("moves").and_then(Value::as_array) else {
        return Vec::new();
    };
    moves
        .iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let workspace_id = obj.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let from = obj.get("from").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let to = obj.get("to").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            if from == to {
                return None;
            }
            Some(FolderMemoryMove { workspace_id: workspace_id.to_owned(), from: from.to_owned(), to: to.to_owned() })
        })
        .collect()
}

type CurrentFolderFn = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;
type LogErrorFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// File-backed [`FolderMemoryMovesDeps`] matching `main/services/folder-memory-moves-main.ts`.
pub struct FileFolderMemoryMovesDeps {
    file: PathBuf,
    memory: Arc<MemoryStore>,
    current_folder: CurrentFolderFn,
    log_error: LogErrorFn,
}

impl FileFolderMemoryMovesDeps {
    #[must_use]
    pub fn new(
        user_data_dir: &Path,
        memory: Arc<MemoryStore>,
        current_folder: impl Fn(&str) -> Option<PathBuf> + Send + Sync + 'static,
        log_error: impl Fn(&str, &str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            file: user_data_dir.join(FOLDER_MEMORY_MOVES_FILE_NAME),
            memory,
            current_folder: Arc::new(current_folder),
            log_error: Arc::new(log_error),
        }
    }
}

impl FolderMemoryMovesDeps for FileFolderMemoryMovesDeps {
    fn read(&self) -> Result<Vec<FolderMemoryMove>, String> {
        match std::fs::read_to_string(&self.file) {
            Ok(text) => Ok(serde_json::from_str::<Value>(&text)
                .map(|value| parse_folder_memory_moves(&value))
                .unwrap_or_default()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn write(&self, moves: &[FolderMemoryMove]) -> Result<(), String> {
        if moves.is_empty() {
            match std::fs::remove_file(&self.file) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err.to_string()),
            }
        }
        let payload = json!({ "version": 1, "moves": moves });
        let value = aiden_json::parse(&payload.to_string()).map_err(|err| err.to_string())?;
        write_json_atomic(
            &self.file,
            &value,
            WriteJson { space: Some(2), trailing_newline: true, write: WriteAtomic::default() },
        )
        .map_err(|err| err.to_string())
    }

    fn move_scope(&self, from: &str, to: &str) -> Result<(), String> {
        self.memory
            .move_scope(&MemoryScope::workspace(from), &MemoryScope::workspace(to))
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn current_scope(&self, workspace_id: &str) -> Result<Option<String>, String> {
        Ok((self.current_folder)(workspace_id).map(|folder| shared_workspace_scope_id(&folder)))
    }

    fn log_error(&self, message: &str, error: &str) {
        (self.log_error)(message, error);
    }
}

/// Helper matching `beginFolderMemoryMove` in `main/services/folder-memory-moves-main.ts`.
pub fn begin_folder_memory_move<D: FolderMemoryMovesDeps>(
    moves: &FolderMemoryMoves<D>,
    workspace_id: &str,
    previous_folder: &Path,
    next_folder: &Path,
) -> Result<FolderMemoryMoveIntent<D>, String> {
    moves.begin(FolderMemoryMove {
        workspace_id: workspace_id.to_owned(),
        from: shared_workspace_scope_id(previous_folder),
        to: shared_workspace_scope_id(next_folder),
    })
}
