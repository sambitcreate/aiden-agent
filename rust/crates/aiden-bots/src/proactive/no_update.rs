//! Tool-first silence tracker for unattended Bot routine turns.
//!
//! Port of `main/services/bot-routine-no-update.ts`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Tool name (`BOT_ROUTINE_NO_UPDATE_TOOL_NAME`).
pub const BOT_ROUTINE_NO_UPDATE_TOOL_NAME: &str = "routine_no_update";
/// Durable entry kind recorded when `routine_no_update` fires (`BOT_ROUTINE_NO_UPDATE_ENTRY_KIND`).
pub const BOT_ROUTINE_NO_UPDATE_ENTRY_KIND: &str = "aiden.routine-no-update";
/// Durable entry kind recorded when the executor atomically consumes the quiet marker.
pub const BOT_ROUTINE_NO_UPDATE_CONSUMED_ENTRY_KIND: &str = "aiden.routine-no-update-consumed";

const MAX_TRACKED_KEYS: usize = 512;

/// Bounded in-memory tracker for `routine_no_update` marks (`createRoutineNoUpdateTracker`).
#[derive(Clone, Default)]
pub struct RoutineNoUpdateTracker {
    marked: Arc<Mutex<VecDeque<String>>>,
}

impl RoutineNoUpdateTracker {
    /// Construct a new empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    fn key_of(bot_id: &str, request_id: &str) -> String {
        format!("{bot_id}\0{request_id}")
    }

    /// Record that `bot_id` signaled a quiet turn for `request_id`.
    pub fn mark(&self, bot_id: &str, request_id: &str) {
        if request_id.is_empty() {
            return;
        }
        let key = Self::key_of(bot_id, request_id);
        let mut guard = self.marked.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|existing| existing == &key) {
            guard.remove(pos);
        }
        guard.push_back(key);
        while guard.len() > MAX_TRACKED_KEYS {
            guard.pop_front();
        }
    }

    /// Consume and return whether `(bot_id, request_id)` was marked quiet.
    pub fn consume(&self, bot_id: &str, request_id: &str) -> bool {
        let key = Self::key_of(bot_id, request_id);
        let mut guard = self.marked.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|existing| existing == &key) {
            guard.remove(pos);
            true
        } else {
            false
        }
    }

    /// Clear all pending quiet markers for `bot_id` (e.g. on Bot deletion).
    pub fn clear(&self, bot_id: &str) {
        let prefix = format!("{bot_id}\0");
        let mut guard = self.marked.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|key| !key.starts_with(&prefix));
    }
}
