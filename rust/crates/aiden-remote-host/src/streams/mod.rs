//! Remote run streams: projection, journal and service.

pub mod journal;
pub mod project;
pub mod service;

pub use journal::JournalWrite;
pub use project::{RunContentProjection, RunProjectionContext, RunProjectionState, StreamState, project_event};
pub use service::{
    ApprovalProjection, EventCursor, InputAdmission, PendingApproval, PendingQuestion, Pull, RespondQuestion,
    StreamInput, StreamOptions, StreamOwner, StreamService, StreamStatus, SubmitInput,
};
