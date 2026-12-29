//! What the background runtime remembers about the runs it launched, in memory only.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::safe_text::is_safe_subagent_identifier;

/// TS `MAX_RETAINED_OUTPUT_SCHEMAS`.
pub const MAX_RETAINED_OUTPUT_SCHEMAS: usize = 128;

struct RetainedRunValue<T> {
    run_id: String,
    chat_id: String,
    workspace_id: String,
    value: T,
}

/// TS `outputSchemasByRunId` / `acceptanceSpecsByRunId` with their `remember…` / `get…ForRun`: what
/// launched background runs were asked for that the run store keeps only as a digest, scoped to the
/// launching chat and workspace and capped at [`MAX_RETAINED_OUTPUT_SCHEMAS`], oldest first. A
/// restart forgets them, so retry/resume of such a run then fails closed.
pub struct BackgroundRunMemory<T> {
    entries: Mutex<VecDeque<RetainedRunValue<T>>>,
}

/// The output schemas of launched background runs.
pub type BackgroundOutputSchemaMemory = BackgroundRunMemory<serde_json::Value>;
/// The acceptance policy digests of launched background runs, with the asked spec (none when the
/// policy is the role's own).
pub type BackgroundAcceptanceMemory = BackgroundRunMemory<(String, Option<serde_json::Value>)>;

impl<T> Default for BackgroundRunMemory<T> {
    fn default() -> Self {
        Self { entries: Mutex::default() }
    }
}

impl<T: Clone> BackgroundRunMemory<T> {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<RetainedRunValue<T>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// TS `rememberOutputSchema` (re-remembering moves the run to the newest slot).
    pub fn remember(&self, run_id: &str, chat_id: &str, workspace_id: &str, value: T) {
        let mut entries = self.lock();
        entries.retain(|entry| entry.run_id != run_id);
        entries.push_back(RetainedRunValue {
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            value,
        });
        while entries.len() > MAX_RETAINED_OUTPUT_SCHEMAS {
            entries.pop_front();
        }
    }

    /// TS `outputSchemasByRunId.delete(runId)` (a launch that failed).
    pub fn forget(&self, run_id: &str) {
        self.lock().retain(|entry| entry.run_id != run_id);
    }

    /// TS chat deletion: forgets everything the chat launched.
    pub fn forget_chat(&self, chat_id: &str) {
        self.lock().retain(|entry| entry.chat_id != chat_id);
    }

    /// TS workspace deletion: forgets everything launched in the workspace.
    pub fn forget_workspace(&self, workspace_id: &str) {
        self.lock().retain(|entry| entry.workspace_id != workspace_id);
    }

    /// TS `getOutputSchemaForRun(runId, { chatId, workspaceId })`: only the launching chat and
    /// workspace get the value back.
    pub fn get(&self, run_id: &str, chat_id: &str, workspace_id: &str) -> Option<T> {
        if ![run_id, chat_id, workspace_id].iter().all(|id| is_safe_subagent_identifier(id)) {
            return None;
        }
        self.lock()
            .iter()
            .find(|entry| entry.run_id == run_id && entry.chat_id == chat_id && entry.workspace_id == workspace_id)
            .map(|entry| entry.value.clone())
    }
}
