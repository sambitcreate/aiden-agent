//! Cache-first component board snapshot client (`renderer/design/design-board-client.ts`).
//!
//! Reuses `DesignBoardSnapshot` and `DesignBoardStatus` directly from
//! `aiden_design_canvas::components::common`.

use std::collections::HashMap;

pub use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};

/// Pure revision merge when a fresh read returns after a broadcast arrived for the same workspace
/// (`mergeBoardSnapshotRead`): keeps the broadcast's board list and takes whichever status has the
/// higher `revision` per `app_root`.
pub fn merge_board_snapshot_read(
    read: &DesignBoardSnapshot,
    known: Option<&DesignBoardSnapshot>,
    broadcast_arrived_during_read: bool,
) -> DesignBoardSnapshot {
    let Some(known) = known.filter(|_| broadcast_arrived_during_read) else {
        return read.clone();
    };
    let read_by_root: HashMap<&str, &DesignBoardStatus> =
        read.boards.iter().map(|b| (b.app_root.as_str(), b)).collect();
    DesignBoardSnapshot {
        workspace_id: known.workspace_id.clone(),
        boards: known
            .boards
            .iter()
            .map(|board| {
                if let Some(&other) = read_by_root.get(board.app_root.as_str())
                    && other.revision > board.revision
                {
                    other.clone()
                } else {
                    board.clone()
                }
            })
            .collect(),
    }
}

/// Looks up one app root's component board status from a workspace snapshot (`boardStatusFor`).
///
/// Defaults `app_root` to `"."` when `None`.
pub fn board_status_for<'a>(
    snapshot: Option<&'a DesignBoardSnapshot>,
    app_root: Option<&str>,
) -> Option<&'a DesignBoardStatus> {
    let snapshot = snapshot?;
    let target = app_root.unwrap_or(".");
    snapshot.boards.iter().find(|board| board.app_root == target)
}

/// In-memory cache tracking per-workspace board snapshots, chat->workspace bindings, and
/// broadcast generations (`design-board-client.ts`).
#[derive(Debug, Default)]
pub struct DesignBoardClientCache {
    snapshots: HashMap<String, DesignBoardSnapshot>,
    chat_workspaces: HashMap<String, String>,
    broadcasts: u64,
    broadcast_at: HashMap<String, u64>,
}

impl DesignBoardClientCache {
    /// Creates an empty board client cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every cached board snapshot (`resetDesignBoardClientForTests`).
    pub fn reset(&mut self) {
        self.snapshots.clear();
        self.chat_workspaces.clear();
        self.broadcast_at.clear();
        self.broadcasts = 0;
    }

    /// Returns the last cached snapshot for `chat_id`, if its workspace is known.
    pub fn cached_for(&self, chat_id: &str) -> Option<&DesignBoardSnapshot> {
        let workspace_id = self.chat_workspaces.get(chat_id)?;
        self.snapshots.get(workspace_id)
    }

    /// Snapshot sequence token recorded before starting an async `boardStatus` read.
    pub fn begin_read(&self) -> u64 {
        self.broadcasts
    }

    /// Records a live `designApp:boardStatus` broadcast.
    pub fn on_broadcast(&mut self, next: DesignBoardSnapshot) {
        self.broadcasts += 1;
        let workspace_id = next.workspace_id.clone();
        self.snapshots.insert(workspace_id.clone(), next);
        self.broadcast_at.insert(workspace_id, self.broadcasts);
    }

    /// Settles a completed `boardStatus` read for `chat_id`, merging with any broadcast that
    /// arrived after `asked`.
    pub fn finish_read(&mut self, chat_id: &str, read: DesignBoardSnapshot, asked: u64) -> DesignBoardSnapshot {
        let arrived = self.broadcast_at.get(&read.workspace_id).copied().unwrap_or(0) > asked;
        let settled = merge_board_snapshot_read(&read, self.snapshots.get(&read.workspace_id), arrived);
        self.chat_workspaces.insert(chat_id.to_owned(), settled.workspace_id.clone());
        self.snapshots.insert(settled.workspace_id.clone(), settled.clone());
        settled
    }
}
