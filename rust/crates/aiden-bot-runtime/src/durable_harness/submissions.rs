//! Reading what a Bot's conversation was asked.

use std::collections::HashSet;

use super::{DurableConversation, DurableError, SubmissionRecord};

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

    /// The entries of messages that failed and were sent again since.
    pub fn resent_entries(&self) -> Result<HashSet<u64>, DurableError> {
        self.inner.storage.resent_entries(&self.inner.id)
    }
}
