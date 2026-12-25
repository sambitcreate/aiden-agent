//! What the workflow supervisor's methods fail with.

use crate::workflow::reuse_core::WorkflowResumeError;

/// The workflow methods' errors: a plain message, or a typed `WorkflowResumeError` (TS
/// `instanceof WorkflowResumeError` with its `code`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowSupervisorError {
    Message(String),
    Resume(WorkflowResumeError),
}

impl WorkflowSupervisorError {
    pub(super) fn message(text: &str) -> Self {
        Self::Message(text.to_owned())
    }

    pub(super) fn resume(e: WorkflowResumeError) -> Self {
        Self::Resume(e)
    }

    /// The `WorkflowResumeError` code, when there is one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Resume(e) => Some(e.code),
            Self::Message(_) => None,
        }
    }
}

impl std::fmt::Display for WorkflowSupervisorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(m) => f.write_str(m),
            Self::Resume(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for WorkflowSupervisorError {}
