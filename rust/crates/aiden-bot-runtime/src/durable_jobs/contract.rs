//! Job records and their validation (`durable-jobs/contract.ts`).

use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

/// The ledger's bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobLimits {
    pub unresolved_jobs: i64,
    pub unresolved_controls: i64,
    pub events_per_job: i64,
    pub attempts_per_job: i64,
    pub record_bytes: usize,
}

pub const JOB_LIMITS: JobLimits = JobLimits {
    unresolved_jobs: 1_000,
    unresolved_controls: 4_096,
    events_per_job: 64,
    attempts_per_job: 64,
    record_bytes: 32_768,
};
/// How long a claim holds a job without a heartbeat.
pub const LEASE_MS: i64 = 60_000;
/// How often a running job renews its lease.
pub const HEARTBEAT_MS: u64 = 20_000;

/// `Number.MAX_SAFE_INTEGER`: what the Electron app can read back.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MAX_REFERENCES: usize = 64;

/// Why the ledger refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobErrorCode {
    /// A value is not one the ledger accepts.
    Invalid,
    /// The request no longer matches the job, or reuses another request's identity.
    Conflict,
    /// A bound is reached.
    Capacity,
    /// The caller no longer holds the job.
    LostLease,
    /// Going on could repeat or lose work.
    Unsafe,
    /// The ledger is closed.
    Closed,
    /// SQLite or the disk failed.
    Storage,
    /// The run host failed.
    Runtime,
}

impl JobErrorCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Conflict => "conflict",
            Self::Capacity => "capacity",
            Self::LostLease => "lost_lease",
            Self::Unsafe => "unsafe",
            Self::Closed => "closed",
            Self::Storage => "storage",
            Self::Runtime => "runtime",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct JobError {
    pub code: JobErrorCode,
    pub message: String,
}

impl JobError {
    pub fn new(code: JobErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// A failure of the run host, outside the ledger.
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new(JobErrorCode::Runtime, message)
    }

    pub(super) fn lost_lease(&self) -> bool {
        self.code == JobErrorCode::LostLease
    }
}

impl From<JobErrorCode> for JobError {
    fn from(code: JobErrorCode) -> Self {
        Self::new(code, code.as_str())
    }
}

impl From<rusqlite::Error> for JobError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(JobErrorCode::Storage, error.to_string())
    }
}

impl From<std::io::Error> for JobError {
    fn from(error: std::io::Error) -> Self {
        Self::new(JobErrorCode::Storage, error.to_string())
    }
}

impl From<rustix::io::Errno> for JobError {
    fn from(error: rustix::io::Errno) -> Self {
        std::io::Error::from(error).into()
    }
}

/// `condition`, or the refusal `code`.
pub(super) fn ensure(condition: bool, code: JobErrorCode) -> Result<(), JobError> {
    if condition { Ok(()) } else { Err(code.into()) }
}

pub(super) fn identifier(value: &str) -> Result<(), JobError> {
    ensure(
        !value.is_empty()
            && value.encode_utf16().count() <= 256
            && value.trim() == value
            && !value.chars().any(|c| c.is_ascii_control()),
        JobErrorCode::Invalid,
    )
}

pub(super) fn integer(value: i64) -> Result<(), JobError> {
    ensure((0..=MAX_SAFE_INTEGER).contains(&value), JobErrorCode::Invalid)
}

pub(super) fn digest(value: &impl Serialize) -> Result<String, JobError> {
    Ok(Sha256::digest(json(value)?).iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn json(value: &impl Serialize) -> Result<String, JobError> {
    serde_json::to_string(value).map_err(|_| JobErrorCode::Invalid.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableJobState {
    Admitting,
    Queued,
    Running,
    PauseRequested,
    Paused,
    Interrupted,
    NeedsAttention,
    WaitingApproval,
    WaitingInput,
    Succeeded,
    Failed,
    CancelRequested,
    Cancelled,
}

impl DurableJobState {
    /// Nothing more can happen to the job, so its chat is free again.
    pub fn terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Cancelled)
    }

    /// The name stored in the ledger's `state` columns.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Admitting => "admitting",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::PauseRequested => "pause_requested",
            Self::Paused => "paused",
            Self::Interrupted => "interrupted",
            Self::NeedsAttention => "needs_attention",
            Self::WaitingApproval => "waiting_approval",
            Self::WaitingInput => "waiting_input",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::CancelRequested => "cancel_requested",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableJobAction {
    Pause,
    Resume,
    Cancel,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableJobIntent {
    None,
    Pause,
    Stop,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableJobContinuation {
    None,
    Resume,
    Retry,
}

/// What the run host found when it looked at a job's session, effects and children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableJobRecovery {
    NotStarted,
    Checkpoint,
    Completed,
    FailedSafe,
    WaitingApproval,
    WaitingInput,
    Interrupted,
    Unknown,
    Missing,
    StaleAuthority,
    Unsettled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DurableJobInput {
    pub profile_id: String,
    pub bot_id: String,
    pub workspace_id: String,
    pub chat_id: String,
    pub message_id: String,
    pub turn_id: String,
    /// Reference to already durable, bounded input; never an unsent draft.
    pub input_ref: String,
    pub input_digest: String,
    pub provider_id: String,
    pub model_id: String,
    pub authority_revision: String,
    /// The authority that asked, kept so a restart can check it was not revoked.
    pub audience_id: String,
}

impl DurableJobInput {
    pub(super) fn validate(&self) -> Result<(), JobError> {
        for value in [
            &self.profile_id,
            &self.bot_id,
            &self.workspace_id,
            &self.chat_id,
            &self.message_id,
            &self.turn_id,
            &self.input_ref,
            &self.input_digest,
            &self.provider_id,
            &self.model_id,
            &self.authority_revision,
            &self.audience_id,
        ] {
            identifier(value)?;
        }
        ensure(
            self.input_digest.len() == 64 && self.input_digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            JobErrorCode::Invalid,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DurableJobCheckpoint {
    pub session_id: String,
    pub head_id: String,
    pub input_message_id: String,
    pub operation_ids: Vec<String>,
    pub child_run_ids: Vec<String>,
}

impl DurableJobCheckpoint {
    pub(super) fn validate(&self) -> Result<(), JobError> {
        for value in [&self.session_id, &self.head_id, &self.input_message_id] {
            identifier(value)?;
        }
        for list in [&self.operation_ids, &self.child_run_ids] {
            ensure(
                list.len() <= MAX_REFERENCES && list.iter().collect::<HashSet<_>>().len() == list.len(),
                JobErrorCode::Invalid,
            )?;
            list.iter().try_for_each(|value| identifier(value))?;
        }
        Ok(())
    }
}

/// An optional value whose key must still be there: a record that lost one is damaged.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DurableJobSnapshot {
    pub version: u8,
    pub id: String,
    pub input: DurableJobInput,
    pub state: DurableJobState,
    pub intent: DurableJobIntent,
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub recovery: DurableJobRecovery,
    #[serde(deserialize_with = "present")]
    pub checkpoint: Option<DurableJobCheckpoint>,
    #[serde(deserialize_with = "present")]
    pub result_ref: Option<String>,
    #[serde(deserialize_with = "present")]
    pub wait_id: Option<String>,
    /// Set when execution first starts; neither a reclaim nor a control ever clears it.
    pub dispatched: bool,
    pub execution_count: i64,
    #[serde(deserialize_with = "present")]
    pub attempt_id: Option<String>,
    pub continuation: DurableJobContinuation,
    pub pending_reconciliation: bool,
}

impl DurableJobSnapshot {
    pub(super) fn validate(&self) -> Result<(), JobError> {
        identifier(&self.id)?;
        self.input.validate()?;
        for value in [self.revision, self.created_at, self.updated_at, self.execution_count] {
            integer(value)?;
        }
        for value in [&self.result_ref, &self.wait_id, &self.attempt_id].into_iter().flatten() {
            identifier(value)?;
        }
        if let Some(checkpoint) = &self.checkpoint {
            checkpoint.validate()?;
            ensure(checkpoint.input_message_id == self.input.message_id, JobErrorCode::Invalid)?;
        }
        let waiting = matches!(self.state, DurableJobState::WaitingApproval | DurableJobState::WaitingInput);
        ensure(
            self.version == 1
                && self.created_at <= self.updated_at
                && self.execution_count <= JOB_LIMITS.attempts_per_job
                && self.dispatched == (self.execution_count > 0)
                && self.attempt_id.is_some() == self.dispatched
                && (self.state != DurableJobState::Succeeded || self.result_ref.is_some())
                && (!waiting || self.wait_id.is_some()),
            JobErrorCode::Invalid,
        )
    }

    /// Reads a stored record, refusing one this version did not write.
    pub(super) fn parse(text: &str) -> Result<Self, JobError> {
        ensure(text.len() <= JOB_LIMITS.record_bytes, JobErrorCode::Invalid)?;
        let job: Self = serde_json::from_str(text).map_err(|_| JobError::from(JobErrorCode::Invalid))?;
        job.validate()?;
        Ok(job)
    }
}

/// What the trusted run host read back, never a claim made by a window or a Remote client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryEvidence {
    pub kind: DurableJobRecovery,
    pub checkpoint: Option<DurableJobCheckpoint>,
    pub result_ref: Option<String>,
    pub wait_id: Option<String>,
}

impl RecoveryEvidence {
    /// Evidence that carries nothing but its kind.
    pub fn bare(kind: DurableJobRecovery) -> Self {
        Self { kind, checkpoint: None, result_ref: None, wait_id: None }
    }

    pub(super) fn validate(&self) -> Result<(), JobError> {
        if let Some(checkpoint) = &self.checkpoint {
            checkpoint.validate()?;
        }
        for value in [&self.result_ref, &self.wait_id].into_iter().flatten() {
            identifier(value)?;
        }
        ensure(
            match self.kind {
                DurableJobRecovery::Checkpoint | DurableJobRecovery::FailedSafe => self.checkpoint.is_some(),
                DurableJobRecovery::Completed => self.result_ref.is_some(),
                DurableJobRecovery::WaitingApproval | DurableJobRecovery::WaitingInput => self.wait_id.is_some(),
                _ => true,
            },
            JobErrorCode::Invalid,
        )
    }
}
