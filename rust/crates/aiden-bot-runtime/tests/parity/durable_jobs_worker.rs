//! port-of: main/services/durable-jobs/worker.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::durable_jobs::{
    DurableJobAction, DurableJobCheckpoint, DurableJobInput, DurableJobRecovery, DurableJobRuntime, DurableJobService,
    DurableJobSnapshot, DurableJobState, DurableJobWorker, JobError, JobExecutionContext, JobInputContext,
    JobRuntimeSession, RecoveryEvidence,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use crate::durable_jobs_support::{Fixture, checkpoint, control, evidence, input, input_for};

const LONG: &str = "chat-long";

/// A host whose runs in [`LONG`] last until `release`, whatever cancels them.
#[derive(Default)]
struct Host {
    started: Mutex<Vec<String>>,
    release: CancellationToken,
    reserved: Mutex<Vec<String>>,
    closed: AtomicBool,
    executions: AtomicUsize,
}

struct Session {
    host: Arc<Host>,
    chat: String,
    message: String,
}

#[async_trait]
impl JobRuntimeSession for Session {
    async fn evidence(&mut self) -> Result<RecoveryEvidence, JobError> {
        Ok(evidence(DurableJobRecovery::NotStarted))
    }

    async fn append_input(&mut self, context: &JobInputContext) -> Result<DurableJobCheckpoint, JobError> {
        context.before_commit()?;
        Ok(DurableJobCheckpoint { input_message_id: self.message.clone(), ..checkpoint() })
    }

    async fn execute(&mut self, context: &JobExecutionContext) -> Result<RecoveryEvidence, JobError> {
        context.before_effect()?;
        self.host.executions.fetch_add(1, Ordering::SeqCst);
        self.host.started.lock().unwrap().push(self.chat.clone());
        if self.chat == LONG {
            self.host.release.cancelled().await;
        }
        Ok(evidence(DurableJobRecovery::Completed))
    }

    async fn close(&mut self) -> Result<(), JobError> {
        self.host.reserved.lock().unwrap().retain(|chat| *chat != self.chat);
        self.host.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct Runtime(Arc<Host>);

#[async_trait]
impl DurableJobRuntime for Runtime {
    async fn validate_input(&self, _: &DurableJobInput) -> Result<(), JobError> {
        Ok(())
    }

    async fn acquire(
        &self,
        job: &DurableJobSnapshot,
        _: &CancellationToken,
    ) -> Result<Option<Box<dyn JobRuntimeSession>>, JobError> {
        let chat = job.input.chat_id.clone();
        let mut reserved = self.0.reserved.lock().unwrap();
        // The chat stays reserved until its first run settles, so a reclaim can't run it again.
        if reserved.contains(&chat) {
            return Ok(None);
        }
        reserved.push(chat.clone());
        Ok(Some(Box::new(Session { host: Arc::clone(&self.0), chat, message: job.input.message_id.clone() })))
    }
}

fn workers(f: &Fixture) -> (Arc<Host>, DurableJobWorker, Arc<Mutex<Vec<JobError>>>) {
    let host = Arc::new(Host::default());
    let errors: Arc<Mutex<Vec<JobError>>> = Arc::default();
    let sink = Arc::clone(&errors);
    let service = DurableJobService::new(Arc::clone(&f.store), Arc::new(Runtime(Arc::clone(&host))));
    let worker = DurableJobWorker::new(service, move |error| sink.lock().unwrap().push(error));
    (host, worker, errors)
}

async fn until(what: &str, ready: impl Fn() -> bool) {
    let waited = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(30), waited).await.is_ok(), "timed out waiting for {what}");
}

/// ts: a long-running job does not stop the worker from claiming a later job
#[tokio::test]
async fn a_long_running_job_does_not_stop_the_worker_from_claiming_a_later_job() {
    let f = Fixture::new();
    let (host, worker, errors) = workers(&f);
    let long = f.store.enqueue(&input_for(LONG, "message", "turn"), "actor", "long").unwrap();
    let first_tick = worker.tick();
    until("the long job to start", || host.executions.load(Ordering::SeqCst) == 1).await;
    let short = f.store.enqueue(&input_for("chat-short", "message-short", "turn-short"), "actor", "short").unwrap();
    let second_tick = worker.tick();
    until("the later job to finish", || f.get(&short).state == DurableJobState::Succeeded).await;

    assert_eq!(*host.started.lock().unwrap(), [LONG, "chat-short"]);
    assert_eq!(f.get(&long).state, DurableJobState::Running, "the long job is still running");
    host.release.cancel();
    first_tick.await;
    second_tick.await;
    assert_eq!(f.get(&long).state, DurableJobState::Succeeded);
    assert!(errors.lock().unwrap().is_empty());
}

/// ts: shutdown still waits for a cancelled attempt after the same job is reclaimed
#[tokio::test]
async fn shutdown_still_waits_for_a_cancelled_attempt_after_the_same_job_is_reclaimed() {
    let f = Fixture::new();
    let (host, worker, _) = workers(&f);
    let job = f.store.enqueue(&input_for(LONG, "message", "turn"), "actor", "job").unwrap();
    let first = worker.tick();
    until("the first attempt to run", || host.executions.load(Ordering::SeqCst) == 1).await;
    f.store.control(&control(&f.get(&job), "cancel", DurableJobAction::Cancel)).unwrap();
    worker.notify_control(&job.id);
    // The cancel released the lease, so a later tick claims the job again to reconcile it.
    worker.tick().await;
    assert_eq!(host.executions.load(Ordering::SeqCst), 1, "the reclaim never runs the job again");

    assert!(!worker.stop(0).await.unwrap(), "the first attempt still holds the chat");
    host.release.cancel();
    first.await;
    assert!(host.closed.load(Ordering::SeqCst) && host.reserved.lock().unwrap().is_empty());
}

/// rust-only: a started worker picks up work by itself, and a stopped one claims nothing more.
#[tokio::test(start_paused = true)]
async fn a_started_worker_polls_until_it_is_stopped() {
    let f = Fixture::new();
    let (host, worker, errors) = workers(&f);
    worker.start();
    worker.start();
    tokio::time::sleep(Duration::from_millis(10)).await;
    let job = f.store.enqueue(&input(), "actor", "key").unwrap();
    until("the next poll", || f.get(&job).state == DurableJobState::Succeeded).await;
    assert!(worker.stop(1_000).await.unwrap());
    let late = f.store.enqueue(&input_for("late", "late-message", "late-turn"), "actor", "late").unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    worker.tick().await;
    assert_eq!(f.get(&late).state, DurableJobState::Admitting);
    assert_eq!(host.executions.load(Ordering::SeqCst), 1);
    assert!(errors.lock().unwrap().is_empty());
}
