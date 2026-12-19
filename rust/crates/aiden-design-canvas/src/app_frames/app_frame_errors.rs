//! In-memory store of live app frames' errors for `canvas_read`
//! (`main/services/design-canvas/app-frames/app-frame-errors.ts`).

use std::collections::{HashMap, HashSet};

use aiden_design_core::app_frame_errors::{AppFrameErrorLimits, AppFrameErrorReportOrigin};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppStatus};
use indexmap::IndexMap;

use crate::app_frames::support::DesignBoardStatus;

/// Which server kind owns an error entry (`"app"` or `"board"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameErrorServerKind {
    /// App dev server.
    App,
    /// Component board server.
    Board,
}

/// Stored frame error entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFrameError {
    /// Page-reported or load error.
    pub origin: AppFrameErrorReportOrigin,
    /// Single-line error message.
    pub message: String,
    /// Main's resolution of the page's `at`: `path` or `path:line`.
    pub source: Option<String>,
    /// Additional collapsed errors count.
    pub more: Option<i64>,
    /// Store-only: the app root whose runs clear it.
    pub app_root: String,
}

/// Report payload passed to [`DesignAppFrameErrors::report`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameErrorReportInput {
    /// Frame route.
    pub route: String,
    /// Server kind (`app` or `board`).
    pub server: FrameErrorServerKind,
    /// Error payload, or `None` to clear.
    pub error: Option<StoredFrameError>,
}

struct StoredEntry {
    route: String,
    server: FrameErrorServerKind,
    error: StoredFrameError,
}

/// Main's in-memory store of live app frames' errors, bounded per workspace.
#[derive(Default)]
pub struct DesignAppFrameErrors {
    entries: HashMap<String, IndexMap<String, StoredEntry>>,
    /// Current run id of each running app, keyed by `(workspace_id, app_root)`.
    runs: HashMap<(String, String), u64>,
    /// Current run id of each running component board, keyed by `(workspace_id, app_root)`.
    board_runs: HashMap<(String, String), u64>,
    run_count: u64,
}

impl DesignAppFrameErrors {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record or clear a frame's error. Reports for a non-running app/board root are dropped.
    pub fn report(&mut self, workspace_id: &str, frame_id: &str, entry: FrameErrorReportInput) {
        let Some(error) = entry.error else {
            if let Some(frames) = self.entries.get_mut(workspace_id) {
                frames.shift_remove(frame_id);
            }
            return;
        };
        let run = match entry.server {
            FrameErrorServerKind::Board => self.board_run_of(workspace_id, &error.app_root),
            FrameErrorServerKind::App => self.run_of(workspace_id, &error.app_root),
        };
        if run.is_none() {
            return;
        }
        let kept = self.entries.entry(workspace_id.to_owned()).or_default();
        kept.shift_remove(frame_id);
        kept.insert(frame_id.to_owned(), StoredEntry { route: entry.route, server: entry.server, error });
        while kept.len() > AppFrameErrorLimits::PER_WORKSPACE {
            kept.shift_remove_index(0);
        }
    }

    /// Read back a frame's error; if the frame's route changed, drops the entry and returns `None`.
    pub fn error_for(&mut self, workspace_id: &str, frame_id: &str, route: Option<&str>) -> Option<StoredFrameError> {
        let frames = self.entries.get_mut(workspace_id)?;
        let expected_route = route.unwrap_or("/");
        if frames.get(frame_id).is_some_and(|e| e.route != expected_route) {
            frames.shift_remove(frame_id);
            return None;
        }
        frames.get(frame_id).map(|e| e.error.clone())
    }

    /// Drop entries for frames no longer on the workspace's canvas.
    pub fn retain(&mut self, workspace_id: &str, frame_ids: &HashSet<String>) {
        if let Some(frames) = self.entries.get_mut(workspace_id) {
            frames.retain(|id, _| frame_ids.contains(id));
        }
    }

    /// Sync running app server edges; entering or leaving `running` drops that app root's app entries.
    pub fn sync_status(&mut self, workspace_id: &str, apps: &[DesignAppStatus]) {
        let running_now: HashSet<&str> =
            apps.iter().filter(|app| app.phase == DesignAppPhase::Running).map(|app| app.app_root.as_str()).collect();
        let ended: Vec<(String, String)> = self
            .runs
            .keys()
            .filter(|(owner, root)| owner == workspace_id && !running_now.contains(root.as_str()))
            .cloned()
            .collect();
        for key in ended {
            self.runs.remove(&key);
            self.drop_root(workspace_id, &key.1, Some(FrameErrorServerKind::App));
        }
        for app_root in running_now {
            let key = (workspace_id.to_owned(), app_root.to_owned());
            if self.runs.contains_key(&key) {
                continue;
            }
            self.run_count += 1;
            self.runs.insert(key, self.run_count);
            self.drop_root(workspace_id, app_root, Some(FrameErrorServerKind::App));
        }
    }

    /// Sync running component board edges; entering or leaving `running` drops that root's board entries.
    pub fn sync_board_status(&mut self, workspace_id: &str, boards: &[DesignBoardStatus]) {
        let running_now: HashSet<&str> = boards
            .iter()
            .filter(|board| board.phase == DesignAppPhase::Running)
            .map(|board| board.app_root.as_str())
            .collect();
        let ended: Vec<(String, String)> = self
            .board_runs
            .keys()
            .filter(|(owner, root)| owner == workspace_id && !running_now.contains(root.as_str()))
            .cloned()
            .collect();
        for key in ended {
            self.board_runs.remove(&key);
            self.drop_root(workspace_id, &key.1, Some(FrameErrorServerKind::Board));
        }
        for app_root in running_now {
            let key = (workspace_id.to_owned(), app_root.to_owned());
            if self.board_runs.contains_key(&key) {
                continue;
            }
            self.run_count += 1;
            self.board_runs.insert(key, self.run_count);
            self.drop_root(workspace_id, app_root, Some(FrameErrorServerKind::Board));
        }
    }

    /// Current run id of a running app root, or `None` while not running.
    pub fn run_of(&self, workspace_id: &str, app_root: &str) -> Option<u64> {
        self.runs.get(&(workspace_id.to_owned(), app_root.to_owned())).copied()
    }

    /// Current run id of a running component board root, or `None` while not running.
    pub fn board_run_of(&self, workspace_id: &str, app_root: &str) -> Option<u64> {
        self.board_runs.get(&(workspace_id.to_owned(), app_root.to_owned())).copied()
    }

    /// Drop all entries and runs for a workspace.
    pub fn forget_workspace(&mut self, workspace_id: &str) {
        self.entries.remove(workspace_id);
        self.runs.retain(|(owner, _), _| owner != workspace_id);
        self.board_runs.retain(|(owner, _), _| owner != workspace_id);
    }

    fn drop_root(&mut self, workspace_id: &str, app_root: &str, server: Option<FrameErrorServerKind>) {
        if let Some(frames) = self.entries.get_mut(workspace_id) {
            frames.retain(|_, entry| {
                if entry.error.app_root != app_root {
                    return true;
                }
                if let Some(kind) = server
                    && entry.server != kind
                {
                    return true;
                }
                false
            });
        }
    }
}
