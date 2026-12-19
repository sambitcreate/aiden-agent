//! port-of: main/services/durable-jobs/service.test.ts

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::durable_jobs::{
    DurableJobAction, DurableJobCheckpoint, DurableJobInput, DurableJobIntent, DurableJobRecovery, DurableJobRuntime,
    DurableJobService, DurableJobSnapshot, DurableJobState, DurableJobStore, DurableJobWorker, JobError, JobErrorCode,
    JobExecutionContext, JobInputContext, JobInterrupt, JobLease, JobMode, JobRuntimeSession, RecoveryEvidence,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::durable_jobs_store::LedgerProcess;
use crate::durable_jobs_support::{Fixture, checkpoint, checkpoint_at, control, evidence, evidence_at, input};

type Execution = Pin<Box<dyn Future<Output = Result<RecoveryEvidence, JobError>> + Send>>;
/// What a test's host does when it runs a job. The context is shared so a future can own it.
type Execute = Box<dyn Fn(Arc<Host>, ExecutionView) -> Execution + Send + Sync>;

/// The parts of a [`JobExecutionContext`] a scripted execution uses.
#[derive(Clone)]
struct ExecutionView {
    cancel: CancellationToken,
    /// Asks the context, through the host, whether an effect may happen.
    effects: Arc<Semaphore>,
    asked: Arc<tokio::sync::Notify>,
    answer: Arc<Mutex<Option<Result<(), JobError>>>>,
}

impl ExecutionView {
    async fn before_effect(&self) -> Result<(), JobError> {
        self.asked.notify_one();
        self.effects.acquire().await.unwrap().forget();
        self.answer.lock().unwrap().take().unwrap()
    }
}

/// Two-sided rendezvous: the code under test arrives, the test lets it go on.
#[derive(Clone)]
struct Gate {
    entered: Arc<Semaphore>,
    released: Arc<Semaphore>,
}

impl Gate {
    fn new() -> Self {
        Self { entered: Arc::new(Semaphore::new(0)), released: Arc::new(Semaphore::new(0)) }
    }

    async fn pass(&self) {
        self.entered.add_permits(1);
        self.released.acquire().await.unwrap().forget();
    }

    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(30), self.entered.acquire()).await.unwrap().unwrap().forget();
    }

    fn release(&self) {
        self.released.add_permits(1);
    }
}

/// How a test bends the host.
#[derive(Default)]
struct Script {
    invalid_input: bool,
    acquire_fails: bool,
    close_fails: bool,
    /// Runs after the input is appended, before its receipt is stored.
    appended: Option<Box<dyn Fn() + Send + Sync>>,
    /// Holds the input between its preparation and its commit.
    append_gate: Option<Gate>,
    execute: Option<Execute>,
}

struct Host {
    found: Mutex<RecoveryEvidence>,
    script: Mutex<Script>,
    chat_held: AtomicBool,
    calls: AtomicUsize,
    append_calls: AtomicUsize,
    close_calls: AtomicUsize,
    messages: Mutex<HashSet<String>>,
    modes: Mutex<Vec<JobMode>>,
    audiences: Mutex<Vec<String>>,
}

impl Host {
    fn find(&self, evidence: RecoveryEvidence) {
        *self.found.lock().unwrap() = evidence;
    }
}

struct Session {
    host: Arc<Host>,
    message: String,
}

#[async_trait]
impl JobRuntimeSession for Session {
    async fn evidence(&mut self) -> Result<RecoveryEvidence, JobError> {
        Ok(self.host.found.lock().unwrap().clone())
    }

    async fn append_input(&mut self, context: &JobInputContext) -> Result<DurableJobCheckpoint, JobError> {
        let gate = self.host.script.lock().unwrap().append_gate.clone();
        if let Some(gate) = gate {
            gate.pass().await;
        }
        context.before_commit()?;
        self.host.append_calls.fetch_add(1, Ordering::SeqCst);
        self.host.messages.lock().unwrap().insert(self.message.clone());
        if let Some(appended) = &self.host.script.lock().unwrap().appended {
            appended();
        }
        Ok(DurableJobCheckpoint { input_message_id: self.message.clone(), ..checkpoint() })
    }

    async fn execute(&mut self, context: &JobExecutionContext) -> Result<RecoveryEvidence, JobError> {
        let view = ExecutionView {
            cancel: context.cancel.clone(),
            effects: Arc::new(Semaphore::new(0)),
            asked: Arc::default(),
            answer: Arc::default(),
        };
        let scripted = {
            let script = self.host.script.lock().unwrap();
            script.execute.as_ref().map(|execute| execute(Arc::clone(&self.host), view.clone()))
        };
        if let Some(mut scripted) = scripted {
            return loop {
                tokio::select! {
                    result = &mut scripted => break result,
                    () = view.asked.notified() => {
                        *view.answer.lock().unwrap() = Some(context.before_effect());
                        view.effects.add_permits(1);
                    }
                }
            };
        }
        context.before_effect()?;
        self.host.calls.fetch_add(1, Ordering::SeqCst);
        self.host.modes.lock().unwrap().push(context.mode);
        self.host.find(evidence(DurableJobRecovery::Completed));
        Ok(evidence(DurableJobRecovery::Completed))
    }

    async fn close(&mut self) -> Result<(), JobError> {
        self.host.close_calls.fetch_add(1, Ordering::SeqCst);
        if self.host.script.lock().unwrap().close_fails {
            return Err(JobError::runtime("unsettled journal writer"));
        }
        self.host.chat_held.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct Runtime(Arc<Host>);

#[async_trait]
impl DurableJobRuntime for Runtime {
    async fn validate_input(&self, value: &DurableJobInput) -> Result<(), JobError> {
        assert_eq!(value.input_digest, input().input_digest);
        if self.0.script.lock().unwrap().invalid_input {
            return Err(JobError::runtime("missing staged input"));
        }
        Ok(())
    }

    async fn acquire(
        &self,
        job: &DurableJobSnapshot,
        _cancel: &CancellationToken,
    ) -> Result<Option<Box<dyn JobRuntimeSession>>, JobError> {
        self.0.audiences.lock().unwrap().push(job.input.audience_id.clone());
        if self.0.script.lock().unwrap().acquire_fails {
            return Err(JobErrorCode::Unsafe.into());
        }
        if self.0.chat_held.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some(Box::new(Session { host: Arc::clone(&self.0), message: job.input.message_id.clone() })))
    }
}

struct Setup {
    f: Fixture,
    host: Arc<Host>,
    service: DurableJobService,
    worker: DurableJobWorker,
    errors: Arc<Mutex<Vec<JobError>>>,
}

impl Setup {
    fn new() -> Self {
        let f = Fixture::new();
        let host = Arc::new(Host {
            found: Mutex::new(evidence(DurableJobRecovery::NotStarted)),
            script: Mutex::default(),
            chat_held: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            append_calls: AtomicUsize::new(0),
            close_calls: AtomicUsize::new(0),
            messages: Mutex::default(),
            modes: Mutex::default(),
            audiences: Mutex::default(),
        });
        let errors: Arc<Mutex<Vec<JobError>>> = Arc::default();
        let sink = Arc::clone(&errors);
        Self {
            service: service(&f.store, &host),
            worker: DurableJobWorker::new(service(&f.store, &host), move |error| sink.lock().unwrap().push(error)),
            f,
            host,
            errors,
        }
    }

    async fn enqueue(&self) -> DurableJobSnapshot {
        self.service.enqueue(&input(), "actor", "key").await.unwrap()
    }

    /// A worker of a restarted app, over its own connection.
    fn restarted(&self) -> DurableJobWorker {
        DurableJobWorker::new(service(&self.f.open(), &self.host), |error| panic!("{error}"))
    }

    /// The job claimed and started by an owner that then died.
    fn dispatched(&self) -> JobLease {
        let lease = self.admitted();
        self.f.store.begin_execution(&lease, JobMode::Start).unwrap();
        lease
    }

    /// The job claimed and its input recorded, but not started.
    fn admitted(&self) -> JobLease {
        let lease = self.f.store.claim("dead-process").unwrap().unwrap().lease;
        self.f.store.admitted(&lease, &checkpoint()).unwrap();
        lease
    }

    fn control(&self, job: &DurableJobSnapshot, action: DurableJobAction) -> Result<DurableJobSnapshot, JobError> {
        self.f.store.control(&control(&self.f.get(job), &format!("{action:?}"), action))
    }

    fn script(&self, change: impl FnOnce(&mut Script)) {
        change(&mut self.host.script.lock().unwrap());
    }

    fn execute<F: Future<Output = Result<RecoveryEvidence, JobError>> + Send + 'static>(
        &self,
        execute: impl Fn(Arc<Host>, ExecutionView) -> F + Send + Sync + 'static,
    ) {
        self.script(|script| script.execute = Some(Box::new(move |host, view| Box::pin(execute(host, view)))));
    }

    /// (executions, transcript writes)
    fn counts(&self) -> (usize, usize) {
        (self.host.calls.load(Ordering::SeqCst), self.host.append_calls.load(Ordering::SeqCst))
    }

    fn modes(&self) -> Vec<JobMode> {
        self.host.modes.lock().unwrap().clone()
    }

    fn messages(&self) -> usize {
        self.host.messages.lock().unwrap().len()
    }

    fn errors(&self) -> usize {
        self.errors.lock().unwrap().len()
    }
}

fn service(store: &Arc<DurableJobStore>, host: &Arc<Host>) -> DurableJobService {
    DurableJobService::new(Arc::clone(store), Arc::new(Runtime(Arc::clone(host))))
}

/// ts: accepted request completes with one input and no duplicate after reopen
#[tokio::test]
async fn accepted_request_completes_with_one_input_and_no_duplicate_after_reopen() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
    assert_eq!((s.counts(), s.messages()), ((1, 1), 1));
    s.restarted().tick().await;
    assert_eq!(s.counts().0, 1);
}

/// ts: input appended before lost receipt is reconciled by stable message ID
#[tokio::test]
async fn input_appended_before_lost_receipt_is_reconciled_by_stable_message_id() {
    let s = Setup::new();
    let job = s.enqueue().await;
    // The chat kept the message, but the process died before the ledger heard of it.
    s.host.messages.lock().unwrap().insert(input().message_id);
    s.f.store.claim("dead-process").unwrap();
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
    assert_eq!((s.messages(), s.counts().0), (1, 1));
}

/// ts: final transcript before missing terminal receipt recovers without generation
#[tokio::test]
async fn final_transcript_before_missing_terminal_receipt_recovers_without_generation() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.dispatched();
    s.host.find(evidence(DurableJobRecovery::Completed));
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
    assert_eq!(s.counts(), (0, 0));
}

/// ts: recovery ${kind} never repeats a previously dispatched request
#[tokio::test]
async fn recovery_never_repeats_a_previously_dispatched_request() {
    use DurableJobRecovery as Kind;
    for kind in [
        Kind::Unknown,
        Kind::Missing,
        Kind::Unsettled,
        Kind::StaleAuthority,
        Kind::Interrupted,
        Kind::WaitingApproval,
        Kind::WaitingInput,
    ] {
        let s = Setup::new();
        let job = s.enqueue().await;
        s.dispatched();
        s.host.find(evidence(kind));
        s.f.clock.set_now_ms(100_000);
        s.worker.tick().await;
        s.worker.tick().await;
        assert_eq!(s.counts().0, 0, "{kind:?}");
        assert_eq!(s.f.get(&job).recovery, kind);
    }
}

/// ts: external mutation with lost response cannot run again under lease expiry or new keys
#[tokio::test]
async fn external_mutation_with_lost_response_cannot_run_again_under_lease_expiry_or_new_keys() {
    let s = Setup::new();
    let mutations = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&mutations);
    s.execute(move |host, view| {
        let counter = Arc::clone(&counter);
        async move {
            view.before_effect().await?;
            counter.fetch_add(1, Ordering::SeqCst);
            host.find(evidence(DurableJobRecovery::Unknown));
            Err(JobError::runtime("provider accepted mutation then dropped connection"))
        }
    });
    let job = s.enqueue().await;
    s.worker.tick().await;
    assert_eq!(mutations.load(Ordering::SeqCst), 1);
    s.control(&job, DurableJobAction::Cancel).unwrap();
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).recovery, DurableJobRecovery::Unknown);
    assert!(s.control(&job, DurableJobAction::Resume).is_err());
    assert!(s.control(&job, DurableJobAction::Retry).is_err());
    s.worker.tick().await;
    assert_eq!(mutations.load(Ordering::SeqCst), 1);
}

/// ts: queued pause, safe resume and interrupt preserve request identity
#[tokio::test]
async fn queued_pause_safe_resume_and_interrupt_preserve_request_identity() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.control(&job, DurableJobAction::Pause).unwrap();
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Paused);
    assert_eq!(s.counts().0, 0);
    s.control(&job, DurableJobAction::Resume).unwrap();
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
    assert_eq!(s.messages(), 1);
}

/// ts: safe checkpoint requires explicit resume and does not append the input again
#[tokio::test]
async fn safe_checkpoint_requires_explicit_resume_and_does_not_append_the_input_again() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.dispatched();
    s.host.find(evidence(DurableJobRecovery::Checkpoint));
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Interrupted);
    assert_eq!(s.counts().0, 0);
    s.control(&job, DurableJobAction::Resume).unwrap();
    s.worker.tick().await;
    assert_eq!(s.modes(), [JobMode::Resume]);
    assert_eq!(s.counts().1, 0);
    assert_eq!(s.f.get(&job).execution_count, 2);
}

/// ts: changed session head between Resume admission and execution does not dispatch
#[tokio::test]
async fn changed_session_head_between_resume_admission_and_execution_does_not_dispatch() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let lease = s.dispatched();
    s.f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    s.control(&job, DurableJobAction::Resume).unwrap();
    s.host.find(evidence_at("changed"));
    s.worker.tick().await;
    assert_eq!(s.counts().0, 0);
    assert_eq!(s.f.get(&job).state, DurableJobState::NeedsAttention);
}

/// ts: explicit retry requires safe failure evidence and consumes one new attempt
#[tokio::test]
async fn explicit_retry_requires_safe_failure_evidence_and_consumes_one_new_attempt() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let lease = s.dispatched();
    s.f.store.settle(&lease, &evidence(DurableJobRecovery::FailedSafe)).unwrap();
    s.host.find(evidence(DurableJobRecovery::FailedSafe));
    s.control(&job, DurableJobAction::Retry).unwrap();
    s.worker.tick().await;
    assert_eq!(s.modes(), [JobMode::Retry]);
    assert_eq!(s.f.store.attempts(&job.id).unwrap().len(), 2);
}

/// ts: Stop after dispatch never automatically restarts its turn, even at a safe checkpoint
#[tokio::test]
async fn stop_after_dispatch_never_automatically_restarts_its_turn_even_at_a_safe_checkpoint() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.dispatched();
    s.f.store
        .interrupt(&JobInterrupt {
            actor: "actor".to_owned(),
            key: "stop".to_owned(),
            job_id: job.id.clone(),
            expected_revision: s.f.get(&job).revision,
            turn_id: input().turn_id,
        })
        .unwrap();
    s.host.find(evidence(DurableJobRecovery::Checkpoint));
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    s.worker.tick().await;
    let stopped = s.f.get(&job);
    assert_eq!((stopped.state, stopped.intent), (DurableJobState::Interrupted, DurableJobIntent::Stop));
    assert_eq!(s.counts().0, 0);
}

/// Runs until `gate` lets go, then asks for an effect and counts it.
fn held_effect(s: &Setup, gate: &Gate) -> Arc<AtomicUsize> {
    let effects = Arc::new(AtomicUsize::new(0));
    let (gate, counter) = (gate.clone(), Arc::clone(&effects));
    s.execute(move |_, view| {
        let (gate, counter) = (gate.clone(), Arc::clone(&counter));
        async move {
            gate.pass().await;
            view.before_effect().await?;
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(evidence(DurableJobRecovery::Completed))
        }
    });
    effects
}

/// ts: in-flight control fences callback before its external effect and next owner waits for settlement
#[tokio::test]
async fn in_flight_control_fences_callback_before_its_external_effect_and_next_owner_waits_for_settlement() {
    let s = Setup::new();
    let gate = Gate::new();
    let mutations = held_effect(&s, &gate);
    let job = s.enqueue().await;
    let running = s.worker.tick();
    gate.entered().await;
    s.control(&job, DurableJobAction::Cancel).unwrap();
    s.restarted().tick().await;
    let waiting = s.f.get(&job);
    assert_eq!((waiting.state, waiting.recovery), (DurableJobState::NeedsAttention, DurableJobRecovery::Unsettled));
    gate.release();
    running.await;
    assert_eq!(mutations.load(Ordering::SeqCst), 0);
}

/// ts: lease expiry while the old handler is alive cannot admit overlapping execution
#[tokio::test]
async fn lease_expiry_while_the_old_handler_is_alive_cannot_admit_overlapping_execution() {
    let s = Setup::new();
    let gate = Gate::new();
    let effects = held_effect(&s, &gate);
    let job = s.enqueue().await;
    let first = s.worker.tick();
    gate.entered().await;
    s.f.clock.set_now_ms(100_000);
    s.restarted().tick().await;
    assert_eq!(s.f.get(&job).recovery, DurableJobRecovery::Unsettled);
    gate.release();
    first.await;
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(s.f.get(&job).state, DurableJobState::NeedsAttention);
}

/// ts: failed dispatch commit makes zero provider calls
#[tokio::test]
async fn failed_dispatch_commit_makes_zero_provider_calls() {
    let s = Arc::new(Setup::new());
    let job = s.enqueue().await;
    let failing = Arc::downgrade(&s);
    s.script(|script| {
        script.appended = Some(Box::new(move || failing.upgrade().unwrap().f.fail_writes(true)));
    });
    s.worker.tick().await;
    s.f.fail_writes(false);
    assert_eq!(s.counts(), (0, 1));
    assert!(!s.f.get(&job).dispatched);
    assert!(s.errors() > 0);
}

/// ts: invalid durable input is never acknowledged
#[tokio::test]
async fn invalid_durable_input_is_never_acknowledged() {
    let s = Setup::new();
    s.script(|script| script.invalid_input = true);
    let refused = s.service.enqueue(&input(), "actor", "key").await;
    assert!(refused.err().unwrap().message.contains("missing staged"));
    assert_eq!(s.f.store.claim("one").unwrap(), None);
}

/// ts: heartbeat loss aborts the runtime and stale completion cannot publish
#[tokio::test(start_paused = true)]
async fn heartbeat_loss_aborts_the_runtime_and_stale_completion_cannot_publish() {
    let s = Setup::new();
    let gate = Gate::new();
    let aborted = Arc::new(AtomicBool::new(false));
    let (arrived, observed) = (gate.clone(), Arc::clone(&aborted));
    s.execute(move |_, view| {
        let (arrived, observed) = (arrived.clone(), Arc::clone(&observed));
        async move {
            arrived.entered.add_permits(1);
            view.cancel.cancelled().await;
            observed.store(true, Ordering::SeqCst);
            view.before_effect().await?;
            Ok(evidence(DurableJobRecovery::Completed))
        }
    });
    let job = s.enqueue().await;
    let run = s.worker.tick();
    gate.entered().await;
    s.f.clock.set_now_ms(100_000);
    // The paused clock jumps to the next heartbeat, which finds the lease gone.
    run.await;
    assert!(aborted.load(Ordering::SeqCst));
    assert_ne!(s.f.get(&job).state, DurableJobState::Succeeded);
}

/// ts: bounded shutdown preserves reservation while non-abortable work settles
#[tokio::test]
async fn bounded_shutdown_preserves_reservation_while_non_abortable_work_settles() {
    let s = Setup::new();
    let gate = Gate::new();
    let held = gate.clone();
    s.execute(move |_, _| {
        let held = held.clone();
        async move {
            held.pass().await;
            Ok(evidence(DurableJobRecovery::Checkpoint))
        }
    });
    s.enqueue().await;
    let run = s.worker.tick();
    gate.entered().await;
    assert!(!s.worker.stop(0).await.unwrap());
    assert!(s.host.chat_held.load(Ordering::SeqCst), "the chat stays reserved");
    gate.release();
    run.await;
    assert!(s.worker.stop(0).await.unwrap());
    assert!(s.worker.stop(30_001).await.is_err(), "a shutdown wait is bounded");
}

/// ts: worker errors are reported without restarting the same failed operation
#[tokio::test]
async fn worker_errors_are_reported_without_restarting_the_same_failed_operation() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.script(|script| script.acquire_fails = true);
    s.worker.tick().await;
    s.worker.tick().await;
    assert_eq!(s.errors(), 1);
    assert_eq!(s.f.get(&job).state, DurableJobState::NeedsAttention);
}

/// ts: host reconciliation after a held predecessor settles does not implicitly resume
#[tokio::test]
async fn host_reconciliation_after_a_held_predecessor_settles_does_not_implicitly_resume() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let lease = s.dispatched();
    s.f.store.settle(&lease, &evidence(DurableJobRecovery::Unsettled)).unwrap();
    s.host.find(evidence(DurableJobRecovery::Checkpoint));
    s.f.store.reconcile(&job.id, s.f.get(&job).revision).unwrap();
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Interrupted);
    assert_eq!(s.counts().0, 0);
}

/// ts: failed runtime settlement retains its lease and never publishes a completed run
#[tokio::test]
async fn failed_runtime_settlement_retains_its_lease_and_never_publishes_a_completed_run() {
    let s = Setup::new();
    s.script(|script| script.close_fails = true);
    let job = s.enqueue().await;
    s.worker.tick().await;
    assert_eq!(s.host.close_calls.load(Ordering::SeqCst), 1);
    assert_eq!(s.f.get(&job).state, DurableJobState::Running);
    assert_eq!(s.f.store.claim("other").unwrap(), None);
    assert_eq!(s.errors(), 1);
}

/// ts: unknown child effects block safe-looking parent continuation
#[tokio::test]
async fn unknown_child_effects_block_safe_looking_parent_continuation() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.dispatched();
    s.host.find(RecoveryEvidence {
        checkpoint: Some(DurableJobCheckpoint { child_run_ids: vec!["unsettled-child".to_owned()], ..checkpoint() }),
        ..evidence(DurableJobRecovery::Unknown)
    });
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    assert_eq!(s.f.get(&job).state, DurableJobState::NeedsAttention);
    assert!(s.control(&job, DurableJobAction::Resume).is_err());
    assert_eq!(s.counts().0, 0);
}

/// ts: SIGKILL after durable dispatch marker preserves recovery without repeating execution
#[tokio::test]
async fn sigkill_after_durable_dispatch_marker_preserves_recovery_without_repeating_execution() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let mut process = LedgerProcess::spawn(s.f.root.path(), "dispatch");
    assert_eq!(process.reply(), "dispatched");
    process.kill();
    s.host.find(evidence(DurableJobRecovery::Unknown));
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    let recovered = s.f.get(&job);
    assert_eq!((recovered.state, recovered.execution_count), (DurableJobState::NeedsAttention, 1));
    assert_eq!(s.counts().0, 0);
}

/// ts: original audience survives restart and revoked authority cannot resume
#[tokio::test]
async fn original_audience_survives_restart_and_revoked_authority_cannot_resume() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let lease = s.dispatched();
    s.f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    s.control(&job, DurableJobAction::Resume).unwrap();
    s.host.find(evidence(DurableJobRecovery::StaleAuthority));
    s.restarted().tick().await;
    assert_eq!(*s.host.audiences.lock().unwrap(), [input().audience_id]);
    assert_eq!(s.f.get(&job).state, DurableJobState::NeedsAttention);
    assert_eq!(s.counts(), (0, 0));
}

/// ts: shutdown preserves a resumable durable checkpoint for restart reconciliation
#[tokio::test]
async fn shutdown_preserves_a_resumable_durable_checkpoint_for_restart_reconciliation() {
    let s = Setup::new();
    let gate = Gate::new();
    let held = gate.clone();
    s.execute(move |host, _| {
        let held = held.clone();
        async move {
            held.pass().await;
            host.find(evidence(DurableJobRecovery::Checkpoint));
            Ok(evidence(DurableJobRecovery::Checkpoint))
        }
    });
    let job = s.enqueue().await;
    let running = s.worker.tick();
    gate.entered().await;
    assert!(!s.worker.stop(0).await.unwrap());
    gate.release();
    running.await;
    assert_eq!(s.f.get(&job).state, DurableJobState::Running);
    s.f.clock.set_now_ms(100_000);
    s.restarted().tick().await;
    let found = s.f.get(&job);
    assert_eq!((found.recovery, found.state), (DurableJobRecovery::Checkpoint, DurableJobState::Interrupted));
    s.control(&job, DurableJobAction::Resume).unwrap();
}

/// ts: equivalent checkpoint property order cannot reject safe Resume
#[tokio::test]
async fn equivalent_checkpoint_property_order_cannot_reject_safe_resume() {
    let s = Setup::new();
    let job = s.enqueue().await;
    let lease = s.dispatched();
    s.f.store.settle(&lease, &evidence(DurableJobRecovery::Checkpoint)).unwrap();
    s.control(&job, DurableJobAction::Resume).unwrap();
    // The host reads its checkpoint from a record whose keys are in another order.
    let reordered: DurableJobCheckpoint = serde_json::from_str(
        r#"{"childRunIds":[],"operationIds":[],"inputMessageId":"message","headId":"head","sessionId":"session"}"#,
    )
    .unwrap();
    s.host.find(RecoveryEvidence { checkpoint: Some(reordered), ..evidence(DurableJobRecovery::Checkpoint) });
    s.worker.tick().await;
    assert_eq!(s.modes(), [JobMode::Resume]);
    assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
}

/// ts: control during asynchronous input preparation fences the transcript commit
#[tokio::test]
async fn control_during_asynchronous_input_preparation_fences_the_transcript_commit() {
    let s = Setup::new();
    let gate = Gate::new();
    s.script(|script| script.append_gate = Some(gate.clone()));
    let job = s.enqueue().await;
    let running = s.worker.tick();
    gate.entered().await;
    s.control(&job, DurableJobAction::Cancel).unwrap();
    s.restarted().tick().await;
    assert_eq!(s.f.get(&job).recovery, DurableJobRecovery::Unsettled);
    gate.release();
    running.await;
    assert_eq!((s.messages(), s.counts().0), (0, 0));
}

/// ts: pre-dispatch checkpoint starts once after ${scenario}
#[tokio::test]
async fn pre_dispatch_checkpoint_starts_once_after_a_restart_or_a_resume() {
    for resumed in [false, true] {
        let s = Setup::new();
        let job = s.enqueue().await;
        s.admitted();
        s.host.find(evidence(DurableJobRecovery::Checkpoint));
        if resumed {
            s.control(&job, DurableJobAction::Pause).unwrap();
            s.worker.tick().await;
            assert_eq!(s.f.get(&job).state, DurableJobState::Paused);
            s.control(&job, DurableJobAction::Resume).unwrap();
        } else {
            s.f.clock.set_now_ms(100_000);
        }
        s.worker.tick().await;
        assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
        assert_eq!((s.counts(), s.modes()), ((1, 0), vec![JobMode::Start]));
    }
}

/// ts: pre-dispatch recovery rejects a changed stored checkpoint
#[tokio::test]
async fn pre_dispatch_recovery_rejects_a_changed_stored_checkpoint() {
    let s = Setup::new();
    let job = s.enqueue().await;
    s.admitted();
    s.host.find(evidence_at("changed"));
    s.f.clock.set_now_ms(100_000);
    s.worker.tick().await;
    let found = s.f.get(&job);
    assert_eq!((found.recovery, found.state), (DurableJobRecovery::StaleAuthority, DurableJobState::NeedsAttention));
    assert_eq!(s.counts().0, 0);
}

/// ts: missing admission checkpoint rejects unbound ${changed}
#[tokio::test]
async fn missing_admission_checkpoint_rejects_an_unbound_session_or_head() {
    let moved = DurableJobCheckpoint { session_id: "changed".to_owned(), ..checkpoint() };
    for found in [moved, checkpoint_at("changed")] {
        let s = Setup::new();
        let job = s.enqueue().await;
        s.f.store.claim("old").unwrap();
        s.host.find(RecoveryEvidence { checkpoint: Some(found), ..evidence(DurableJobRecovery::Checkpoint) });
        s.f.clock.set_now_ms(100_000);
        s.worker.tick().await;
        let found = s.f.get(&job);
        assert_eq!(
            (found.recovery, found.state),
            (DurableJobRecovery::StaleAuthority, DurableJobState::NeedsAttention)
        );
        assert_eq!(s.counts(), (0, 0));
    }
}

/// ts: host reconciliation of pre-dispatch blocked work does not start from ${recovered}
#[tokio::test]
async fn host_reconciliation_of_pre_dispatch_blocked_work_does_not_start_by_itself() {
    for recovered in [DurableJobRecovery::Checkpoint, DurableJobRecovery::NotStarted] {
        let s = Setup::new();
        let job = s.enqueue().await;
        s.admitted();
        s.host.find(evidence_at("changed"));
        s.f.clock.set_now_ms(100_000);
        s.worker.tick().await;
        assert_eq!(s.f.get(&job).recovery, DurableJobRecovery::StaleAuthority);
        s.host.find(evidence(recovered));
        s.f.store.reconcile(&job.id, s.f.get(&job).revision).unwrap();
        s.worker.tick().await;
        assert_eq!(s.f.get(&job).state, DurableJobState::Interrupted);
        assert_eq!(s.counts(), (0, 0));
        s.control(&job, DurableJobAction::Resume).unwrap();
        s.worker.tick().await;
        assert_eq!(s.f.get(&job).state, DurableJobState::Succeeded);
    }
}
