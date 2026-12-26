//! What a Bot's conversation was asked, and going on with what still waits.

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use serde_json::Value;

use super::{DurableConversation, DurableError, SubmissionRecord, lock};

impl DurableConversation {
    /// Lookup a submission by durable id.
    pub fn submission_by_id(&self, id: u64) -> Result<Option<SubmissionRecord>, DurableError> {
        self.inner.storage.submission_by_id(id)
    }

    /// Its inputs and work with this `status` (`queued`, `placed`, `done` or `unanswered`), oldest first.
    pub fn submissions_with_status(&self, status: &str) -> Result<Vec<SubmissionRecord>, DurableError> {
        self.inner.storage.submissions_with_status(&self.inner.id, status)
    }

    /// Lets the message with `request_id` be sent again under it, when its turn failed. Returns whether it
    /// did: one that was answered, stopped or still waits keeps its id.
    pub fn release_failed_request(&self, request_id: &str) -> Result<bool, DurableError> {
        self.inner.storage.release_failed_request(&self.inner.id, request_id)
    }

    /// Appends an entry the first time it is asked for under `request_id`, also across restarts.
    pub fn append_entry_once(&self, request_id: &str, kind: &str, data: Value) -> Result<(), DurableError> {
        self.inner.storage.append_entry_once(&self.inner.id, request_id, kind, data)?;
        let _ = self.inner.notifier.send(());
        Ok(())
    }

    /// The entries of messages that failed and were sent again since.
    pub fn resent_entries(&self) -> Result<HashSet<u64>, DurableError> {
        self.inner.storage.resent_entries(&self.inner.id)
    }

    /// Starts the first input that waits behind a turn that is over, with the others behind it. `false`
    /// when none waits, or when a turn runs or is interrupted.
    pub async fn run_waiting(&self) -> Result<bool, DurableError> {
        let mut schedule = lock(&self.inner.schedule);
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(DurableError::Closed);
        }
        if lock(&self.inner.active).is_some() || !self.unfinished_inputs("placed")?.is_empty() {
            return Ok(false);
        }
        let waiting = self.unfinished_inputs("queued")?;
        let Some((first, behind)) = waiting.split_first() else { return Ok(false) };
        let behind =
            behind.iter().map(|row| Ok((row.id, self.saved_input(row.id)?))).collect::<Result<_, DurableError>>()?;
        self.start_queued(first)?;
        schedule.queued = behind;
        Ok(true)
    }
}
