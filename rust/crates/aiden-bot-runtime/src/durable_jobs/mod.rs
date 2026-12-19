//! The durable job ledger (`main/services/durable-jobs/`, `renderer/shared/durable-jobs.ts`).
//!
//! One SQLite ledger per profile records what work was admitted, who holds it and how it ended, so
//! a crash, a lost reply or a second process can never run the same request twice. As in the
//! Electron app nothing constructs a ledger yet and nothing here is advertised over the Remote
//! API: this is the foundation a later run host builds on.

mod contract;
mod service;
mod store;
mod worker;

pub use contract::{
    DurableJobAction, DurableJobCheckpoint, DurableJobContinuation, DurableJobInput, DurableJobIntent,
    DurableJobRecovery, DurableJobSnapshot, DurableJobState, HEARTBEAT_MS, JOB_LIMITS, JobError, JobErrorCode,
    JobLimits, LEASE_MS, RecoveryEvidence,
};
pub use service::{
    DurableJobRuntime, DurableJobService, JobExecutionContext, JobInputContext, JobMode, JobRuntimeSession,
};
pub use store::{
    BeforeCommit, ClaimedJob, DurableJobStore, DurableJobStoreOptions, JobAttempt, JobControl, JobEvent, JobInterrupt,
    JobLease,
};
pub use worker::{DurableJobWorker, MAX_SHUTDOWN_MS};
