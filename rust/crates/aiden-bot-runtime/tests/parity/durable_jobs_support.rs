//! The ledger fixture shared by the durable-jobs tests (`durable-jobs/test-fixture.ts`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_bot_runtime::durable_jobs::{
    DurableJobCheckpoint, DurableJobInput, DurableJobRecovery, DurableJobSnapshot, DurableJobStore,
    DurableJobStoreOptions, JobControl, JobError, RecoveryEvidence,
};
use aiden_core::FakeClock;
use tempfile::TempDir;

pub fn input() -> DurableJobInput {
    DurableJobInput {
        profile_id: "profile".to_owned(),
        bot_id: "bot".to_owned(),
        workspace_id: "workspace".to_owned(),
        chat_id: "chat".to_owned(),
        message_id: "message".to_owned(),
        turn_id: "turn".to_owned(),
        input_ref: "staged-input".to_owned(),
        input_digest: "0f".repeat(32),
        provider_id: "provider".to_owned(),
        model_id: "model".to_owned(),
        authority_revision: "policy-1".to_owned(),
        audience_id: "desktop-authority".to_owned(),
    }
}

/// Another chat's request.
pub fn input_for(chat: &str, message: &str, turn: &str) -> DurableJobInput {
    DurableJobInput { chat_id: chat.to_owned(), message_id: message.to_owned(), turn_id: turn.to_owned(), ..input() }
}

pub fn checkpoint() -> DurableJobCheckpoint {
    checkpoint_at("head")
}

pub fn checkpoint_at(head: &str) -> DurableJobCheckpoint {
    DurableJobCheckpoint {
        session_id: "session".to_owned(),
        head_id: head.to_owned(),
        input_message_id: "message".to_owned(),
        operation_ids: Vec::new(),
        child_run_ids: Vec::new(),
    }
}

/// What a host would report for `kind`.
pub fn evidence(kind: DurableJobRecovery) -> RecoveryEvidence {
    use DurableJobRecovery as Kind;
    RecoveryEvidence {
        kind,
        checkpoint: matches!(kind, Kind::Checkpoint | Kind::FailedSafe).then(checkpoint),
        result_ref: (kind == Kind::Completed).then(|| "assistant-result".to_owned()),
        wait_id: matches!(kind, Kind::WaitingApproval | Kind::WaitingInput).then(|| "approval-1".to_owned()),
    }
}

/// A host that found the session at `head`.
pub fn evidence_at(head: &str) -> RecoveryEvidence {
    RecoveryEvidence { checkpoint: Some(checkpoint_at(head)), ..evidence(DurableJobRecovery::Checkpoint) }
}

pub fn control(
    job: &DurableJobSnapshot,
    key: &str,
    action: aiden_bot_runtime::durable_jobs::DurableJobAction,
) -> JobControl {
    JobControl {
        actor: "actor".to_owned(),
        key: key.to_owned(),
        job_id: job.id.clone(),
        expected_revision: job.revision,
        action,
    }
}

pub struct Fixture {
    pub root: TempDir,
    pub store: Arc<DurableJobStore>,
    pub clock: FakeClock,
    fail: Arc<AtomicBool>,
    max_concurrent: i64,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_limit(3)
    }

    pub fn with_limit(max_concurrent: i64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (clock, fail) = (FakeClock::new(1_000), Arc::new(AtomicBool::new(false)));
        let store = Arc::new(open(&root, &clock, &fail, max_concurrent).unwrap());
        Self { root, store, clock, fail, max_concurrent }
    }

    /// Another connection to the same ledger.
    pub fn open(&self) -> Arc<DurableJobStore> {
        Arc::new(self.try_open().unwrap())
    }

    pub fn try_open(&self) -> Result<DurableJobStore, JobError> {
        open(&self.root, &self.clock, &self.fail, self.max_concurrent)
    }

    pub fn fail_writes(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }

    /// The database beside the store.
    pub fn raw(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("jobs-v1.sqlite")).unwrap()
    }

    pub fn get(&self, job: &DurableJobSnapshot) -> DurableJobSnapshot {
        self.store.get(&job.id).unwrap()
    }
}

fn open(
    root: &TempDir,
    clock: &FakeClock,
    fail: &Arc<AtomicBool>,
    max_concurrent: i64,
) -> Result<DurableJobStore, JobError> {
    let fail = Arc::clone(fail);
    DurableJobStore::open(DurableJobStoreOptions {
        max_concurrent,
        before_commit: Some(Arc::new(move || {
            if fail.load(Ordering::SeqCst) { Err(JobError::runtime("simulated disk failure")) } else { Ok(()) }
        })),
        ..DurableJobStoreOptions::new(root.path().to_path_buf(), "profile", Arc::new(clock.clone()))
    })
}
