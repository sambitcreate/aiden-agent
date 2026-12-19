//! Runs one claimed job against the host that owns its chat (`durable-jobs/service.ts`).

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::contract::{
    DurableJobCheckpoint, DurableJobContinuation, DurableJobInput, DurableJobIntent, DurableJobRecovery,
    DurableJobSnapshot, DurableJobState, JobError, JobErrorCode, RecoveryEvidence,
};
use super::store::{DurableJobStore, JobLease};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobMode {
    Start,
    Resume,
    Retry,
}

/// Checks that a claim still holds before each thing that can't be undone.
#[derive(Clone)]
struct LeaseGuard {
    store: Arc<DurableJobStore>,
    lease: JobLease,
    cancel: CancellationToken,
}

impl LeaseGuard {
    fn check(&self, dispatch: bool) -> Result<(), JobError> {
        if self.cancel.is_cancelled() {
            return Err(JobErrorCode::LostLease.into());
        }
        self.store.assert_lease(&self.lease, dispatch)
    }
}

pub struct JobInputContext {
    pub cancel: CancellationToken,
    guard: LeaseGuard,
}

impl JobInputContext {
    /// Call after any asynchronous preparation, right before the transcript write.
    pub fn before_commit(&self) -> Result<(), JobError> {
        self.guard.check(false)
    }
}

pub struct JobExecutionContext {
    pub cancel: CancellationToken,
    pub mode: JobMode,
    pub job: DurableJobSnapshot,
    guard: LeaseGuard,
}

impl JobExecutionContext {
    /// Call right before every provider request or tool run, after any await.
    pub fn before_effect(&self) -> Result<(), JobError> {
        self.guard.check(true)
    }

    pub fn checkpoint(&self, value: &DurableJobCheckpoint) -> Result<(), JobError> {
        self.guard.check(true)?;
        self.guard.store.checkpoint(&self.guard.lease, value)
    }
}

/// The host's hold on one job's chat.
#[async_trait]
pub trait JobRuntimeSession: Send {
    /// Reads the session, its effects and its children; never starts work.
    async fn evidence(&mut self) -> Result<RecoveryEvidence, JobError>;
    /// Adds the input to the transcript once, by its stable message id. The chat stays reserved
    /// until an admitted write settles, even when the lease is lost meanwhile.
    async fn append_input(&mut self, context: &JobInputContext) -> Result<DurableJobCheckpoint, JobError>;
    async fn execute(&mut self, context: &JobExecutionContext) -> Result<RecoveryEvidence, JobError>;
    /// Settles or quarantines work that can't be stopped, then lets the chat go.
    async fn close(&mut self) -> Result<(), JobError>;
}

#[async_trait]
pub trait DurableJobRuntime: Send + Sync {
    async fn validate_input(&self, input: &DurableJobInput) -> Result<(), JobError>;
    /// Checks the job's authority again and reserves its chat, settling any live predecessor
    /// first. `None` means that predecessor has not settled, so nothing may run.
    async fn acquire(
        &self,
        job: &DurableJobSnapshot,
        cancel: &CancellationToken,
    ) -> Result<Option<Box<dyn JobRuntimeSession>>, JobError>;
}

pub struct DurableJobService {
    pub store: Arc<DurableJobStore>,
    runtime: Arc<dyn DurableJobRuntime>,
}

impl DurableJobService {
    pub fn new(store: Arc<DurableJobStore>, runtime: Arc<dyn DurableJobRuntime>) -> Self {
        Self { store, runtime }
    }

    /// Accepts a request once its input is known to be durable.
    pub async fn enqueue(
        &self,
        input: &DurableJobInput,
        actor: &str,
        key: &str,
    ) -> Result<DurableJobSnapshot, JobError> {
        input.validate()?;
        self.runtime.validate_input(input).await?;
        self.store.enqueue(input, actor, key)
    }

    /// Reconciles the claimed job and, where its evidence allows, runs it once.
    pub async fn run(&self, lease: &JobLease, cancel: &CancellationToken) -> Result<(), JobError> {
        let guard = LeaseGuard { store: Arc::clone(&self.store), lease: lease.clone(), cancel: cancel.clone() };
        let mut session = None;
        let found = self.attempt(&guard, &mut session).await;
        if let Some(mut session) = session {
            // Work that did not settle keeps the lease: ending the job here could let another run
            // into the chat beside it.
            session.close().await?;
        }
        let settled = found.and_then(|evidence| {
            guard.check(false)?;
            self.store.settle(lease, &evidence)
        });
        let Err(error) = settled else { return Ok(()) };
        // A host failure says nothing about the outcome. The evidence stays with the host, where
        // the next owner can read it without repeating the work.
        if cancel.is_cancelled() || error.lost_lease() {
            return Ok(());
        }
        match self.store.settle(lease, &RecoveryEvidence::bare(DurableJobRecovery::Missing)) {
            Err(settle_error) if !settle_error.lost_lease() => Err(settle_error),
            _ => Err(error),
        }
    }

    async fn attempt(
        &self,
        guard: &LeaseGuard,
        session: &mut Option<Box<dyn JobRuntimeSession>>,
    ) -> Result<RecoveryEvidence, JobError> {
        guard.check(false)?;
        let job = self.store.get(&guard.lease.job_id)?;
        *session = self.runtime.acquire(&job, &guard.cancel).await?;
        guard.check(false)?;
        let Some(session) = session else {
            return Ok(RecoveryEvidence::bare(DurableJobRecovery::Unsettled));
        };
        let evidence = session.evidence().await?;
        evidence.validate()?;
        guard.check(false)?;
        if job.intent != DurableJobIntent::None {
            return Ok(evidence);
        }

        let can_start = !job.dispatched && matches!(job.state, DurableJobState::Admitting | DurableJobState::Queued);
        // Both sides must agree on where the session is. A ledger that never recorded a checkpoint
        // does not match just any.
        let same_checkpoint = evidence.checkpoint.is_some() && evidence.checkpoint == job.checkpoint;
        let mode = match (evidence.kind, job.continuation) {
            (DurableJobRecovery::NotStarted, _) if can_start => {
                let context = JobInputContext { cancel: guard.cancel.clone(), guard: guard.clone() };
                let checkpoint = session.append_input(&context).await?;
                guard.check(false)?;
                self.store.admitted(&guard.lease, &checkpoint)?;
                JobMode::Start
            }
            (DurableJobRecovery::Checkpoint, _) if can_start && same_checkpoint => {
                if let Some(checkpoint) = &evidence.checkpoint {
                    self.store.admitted(&guard.lease, checkpoint)?;
                }
                JobMode::Start
            }
            (DurableJobRecovery::Checkpoint, DurableJobContinuation::Resume) if same_checkpoint => JobMode::Resume,
            (DurableJobRecovery::FailedSafe, DurableJobContinuation::Retry) if same_checkpoint => JobMode::Retry,
            (DurableJobRecovery::Checkpoint, _) if can_start => {
                return Ok(RecoveryEvidence::bare(DurableJobRecovery::StaleAuthority));
            }
            (
                DurableJobRecovery::Checkpoint | DurableJobRecovery::FailedSafe,
                DurableJobContinuation::Resume | DurableJobContinuation::Retry,
            ) => return Ok(RecoveryEvidence::bare(DurableJobRecovery::StaleAuthority)),
            _ => return Ok(evidence),
        };
        guard.check(false)?;
        let job = self.store.begin_execution(&guard.lease, mode)?;
        let context = JobExecutionContext { cancel: guard.cancel.clone(), mode, job, guard: guard.clone() };
        let evidence = session.execute(&context).await?;
        evidence.validate()?;
        guard.check(false)?;
        Ok(evidence)
    }
}
