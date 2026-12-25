//! Reading what a Bot's conversation was asked.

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
}
