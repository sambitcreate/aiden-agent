//! port-of: main/services/aiden-remote-durable-operation.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use aiden_fs::store::DataStore;
use aiden_json::{Value, json};
use aiden_remote_host::operations::store::open_operation_ledger;
use aiden_remote_host::operations::{
    ActionError, ContractCode, DurableOwner, IdempotencyLedger, LedgerError, LedgerOptions, OperationEvent,
    OperationPhase, OperationScope, PersistLedger, advance_operation, assert_revision, execute_durable,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use tokio::sync::{oneshot, watch};

const NOT_PREPARED: &str = "not prepared";
const UNRECORDED: &str = "outcome unrecorded";

fn scope() -> OperationScope {
    OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0001")
}

fn options(ids: &Arc<AtomicUsize>) -> LedgerOptions {
    let ids = ids.clone();
    LedgerOptions::new(
        Arc::new(|| 1_000),
        Arc::new(move || format!("operation-{}", ids.fetch_add(1, Ordering::SeqCst))),
    )
}

fn code(error: &LedgerError) -> ErrorCode {
    match error {
        LedgerError::Action(error) => error.code().unwrap(),
        LedgerError::Contract(code) | LedgerError::Replayed(code) => code.error_code(),
    }
}

/// The TS `operationStore(t)`: a directory whose ledger can be reopened as after a restart.
struct OperationStore {
    directory: tempfile::TempDir,
    ids: Arc<AtomicUsize>,
}

impl OperationStore {
    fn new() -> Self {
        Self { directory: tempfile::tempdir().unwrap(), ids: Arc::default() }
    }

    fn open(&self) -> (Arc<DataStore<Value>>, IdempotencyLedger) {
        let (store, ledger) = open_operation_ledger(self.directory.path(), options(&self.ids)).unwrap();
        (Arc::new(store), ledger)
    }
}

fn saving(store: &Arc<DataStore<Value>>) -> PersistLedger {
    let store = store.clone();
    Arc::new(move |snapshot| {
        let result = store.save(snapshot, &|| true).map_err(|e| HostError::msg(e.to_string()));
        Box::pin(async move { result })
    })
}

/// A persist that fails on the listed (1-based) calls and otherwise writes to `store`.
fn failing_on(store: &Arc<DataStore<Value>>, failures: &'static [usize], message: &'static str) -> PersistLedger {
    let store = store.clone();
    let saves = Arc::new(AtomicUsize::new(0));
    Arc::new(move |snapshot| {
        let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
        let result: HostResult<()> = if failures.contains(&call) {
            Err(HostError::msg(message))
        } else {
            store.save(snapshot, &|| true).map_err(|e| HostError::msg(e.to_string()))
        };
        Box::pin(async move { result })
    })
}

fn owner(ledger: IdempotencyLedger, persist: PersistLedger) -> DurableOwner {
    DurableOwner::new(ledger, Some(persist), NOT_PREPARED, UNRECORDED)
}

async fn effect(effects: &AtomicUsize) -> Result<Value, ActionError> {
    Ok(Value::from(effects.fetch_add(1, Ordering::SeqCst) as f64 + 1.0))
}

/// ts: a lost response replays the stored result from disk without running the effect again
#[tokio::test]
async fn a_lost_response_replays_the_stored_result_from_disk_without_running_the_effect_again() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let action = || async { Ok(json!({ "effect": effects.fetch_add(1, Ordering::SeqCst) + 1 })) };
    let original =
        execute_durable(&owner(ledger, saving(&store)), &scope(), &json!({ "name": "same" }), action()).await.unwrap();
    let (restarted_store, restarted) = disk.open();
    let replay =
        execute_durable(&owner(restarted, saving(&restarted_store)), &scope(), &json!({ "name": "same" }), action())
            .await
            .unwrap();
    assert_eq!(replay, original);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: the same key with a changed body is refused before and after a restart
#[tokio::test]
async fn the_same_key_with_a_changed_body_is_refused_before_and_after_a_restart() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let durable = owner(ledger, saving(&store));
    execute_durable(&durable, &scope(), &json!({ "name": "a" }), effect(&effects)).await.unwrap();
    let refused = execute_durable(&durable, &scope(), &json!({ "name": "b" }), effect(&effects)).await.unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyConflict);
    let (restarted_store, restarted) = disk.open();
    let refused = execute_durable(
        &owner(restarted, saving(&restarted_store)),
        &scope(),
        &json!({ "name": "b" }),
        effect(&effects),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyConflict);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a crash between the admission write and the outcome write leaves an unknown that never re-runs
#[tokio::test]
async fn a_crash_between_the_admission_write_and_the_outcome_write_leaves_an_unknown_that_never_re_runs() {
    let disk = OperationStore::new();
    let effects = Arc::new(AtomicUsize::new(0));
    let (store, ledger) = disk.open();
    let durable = owner(ledger, saving(&store));
    let (ran, mut effect_ran) = tokio::sync::watch::channel(false);
    let running = {
        let effects = effects.clone();
        async move {
            let _never = execute_durable(&durable, &scope(), &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                ran.send_replace(true);
                std::future::pending::<Result<Value, ActionError>>().await
            })
            .await;
        }
    };
    // The process dies with the action in progress: only the admission reached disk.
    tokio::select! {
        () = running => unreachable!("the action never finishes"),
        _ = effect_ran.wait_for(|ran| *ran) => {}
    }
    let (restarted_store, restarted) = disk.open();
    assert_eq!(
        restarted.snapshot().unwrap().get("entries").unwrap().as_array().unwrap()[0].get("state"),
        Some(&Value::from("in_flight"))
    );
    let refused = execute_durable(&owner(restarted, saving(&restarted_store)), &scope(), &json!({}), effect(&effects))
        .await
        .unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyInFlight);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: an outcome that could not be written reports unknown, and the crash after it stays unknown
#[tokio::test]
async fn an_outcome_that_could_not_be_written_reports_unknown_and_the_crash_after_it_stays_unknown() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let refused =
        execute_durable(&owner(ledger, failing_on(&store, &[2], "disk lost")), &scope(), &json!({}), effect(&effects))
            .await
            .unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyInFlight);
    let (restarted_store, restarted) = disk.open();
    let refused = execute_durable(&owner(restarted, saving(&restarted_store)), &scope(), &json!({}), effect(&effects))
        .await
        .unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyInFlight);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a failed admission write runs nothing, keeps no record, and frees the key
#[tokio::test]
async fn a_failed_admission_write_runs_nothing_keeps_no_record_and_frees_the_key() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let durable = owner(ledger.clone(), failing_on(&store, &[1], "disk full"));
    let refused = execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap_err();
    assert_eq!(code(&refused), ErrorCode::InternalError);
    assert!(matches!(&refused, LedgerError::Action(error) if error.to_string() == NOT_PREPARED));
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(ledger.snapshot().unwrap().get("entries").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap(), Value::from(1));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: requests joined to a refused admission fail with it, and the next one runs once
#[tokio::test]
async fn requests_joined_to_a_refused_admission_fail_with_it_and_the_next_one_runs_once() {
    let ids = Arc::new(AtomicUsize::new(0));
    let ledger = IdempotencyLedger::new(None, options(&ids)).unwrap();
    let effects = AtomicUsize::new(0);
    let (release, gate) = tokio::sync::watch::channel(false);
    let saves = Arc::new(AtomicUsize::new(0));
    let persist: PersistLedger = Arc::new(move |_| {
        let first = saves.fetch_add(1, Ordering::SeqCst) == 0;
        let mut gate = gate.clone();
        Box::pin(async move {
            if first {
                let _released = gate.wait_for(|open| *open).await;
                return Err(HostError::msg("disk full"));
            }
            Ok(())
        })
    });
    let durable = owner(ledger, persist);
    let (scope, input) = (scope(), json!({}));
    let (first, joined, ()) = tokio::join!(
        execute_durable(&durable, &scope, &input, effect(&effects)),
        execute_durable(&durable, &scope, &input, effect(&effects)),
        async {
            tokio::task::yield_now().await;
            release.send_replace(true);
        },
    );
    assert_eq!(code(&first.unwrap_err()), ErrorCode::InternalError);
    assert_eq!(code(&joined.unwrap_err()), ErrorCode::InternalError);
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(execute_durable(&durable, &scope, &input, effect(&effects)).await.unwrap(), Value::from(1));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// A persist that never completes on the listed (1-based) calls and otherwise writes to `store`.
fn hanging_on(store: &Arc<DataStore<Value>>, hangs: &'static [usize]) -> PersistLedger {
    let store = store.clone();
    let saves = Arc::new(AtomicUsize::new(0));
    Arc::new(move |snapshot| {
        let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
        if hangs.contains(&call) {
            return Box::pin(std::future::pending());
        }
        let result = store.save(snapshot, &|| true).map_err(|e| HostError::msg(e.to_string()));
        Box::pin(async move { result })
    })
}

/// Polls `future` a few times, asserting it stays parked, then drops it as an abandoned request
/// handler would be.
async fn abandon<F: std::future::Future>(future: F) {
    let mut future = std::pin::pin!(future);
    for _ in 0..4 {
        let pending = std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await;
        assert!(pending);
    }
}

/// rust-only: TS `settleDurably` cannot be cancelled. A request dropped while its admission write
/// is pending ran nothing, so the key is freed like a refused admission.
#[tokio::test]
async fn a_request_dropped_during_its_admission_write_frees_the_key() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let durable = owner(ledger.clone(), hanging_on(&store, &[1]));
    abandon(execute_durable(&durable, &scope(), &json!({}), effect(&effects))).await;
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(ledger.snapshot().unwrap().get("entries").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap(), Value::from(1));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// rust-only: a request dropped while its action runs leaves an unknown outcome that the owner
/// can reconcile, instead of a key stuck in flight until restart.
#[tokio::test]
async fn a_request_dropped_mid_action_leaves_an_unknown_that_reconciles_and_replays() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let durable = owner(ledger.clone(), saving(&store));
    abandon(execute_durable(&durable, &scope(), &json!({}), async {
        effects.fetch_add(1, Ordering::SeqCst);
        std::future::pending::<Result<Value, ActionError>>().await
    }))
    .await;
    let refused = execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyInFlight);
    ledger.reconcile("operation-0", Ok(json!({ "reconciled": true }))).unwrap();
    assert_eq!(
        execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap(),
        json!({ "reconciled": true })
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// rust-only: a request dropped while its outcome write is pending reports unknown (as a failed
/// outcome write does) rather than replaying a result that never reached disk.
#[tokio::test]
async fn a_request_dropped_during_its_outcome_write_stays_unknown_and_never_reruns() {
    let disk = OperationStore::new();
    let effects = AtomicUsize::new(0);
    let (store, ledger) = disk.open();
    let durable = owner(ledger.clone(), hanging_on(&store, &[2]));
    abandon(execute_durable(&durable, &scope(), &json!({}), effect(&effects))).await;
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    let refused = execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap_err();
    assert_eq!(code(&refused), ErrorCode::IdempotencyInFlight);
    ledger.reconcile("operation-0", Ok(Value::from(1))).unwrap();
    assert_eq!(execute_durable(&durable, &scope(), &json!({}), effect(&effects)).await.unwrap(), Value::from(1));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

fn immediate() -> PersistLedger {
    Arc::new(|_| Box::pin(async { Ok(()) }))
}

fn failing() -> PersistLedger {
    Arc::new(|_| Box::pin(async { Err(HostError::msg("disk full")) }))
}

fn ids() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

/// A disk whose numbered writes can be held open and then released or failed.
#[derive(Clone)]
struct HeldWrites {
    inner: Arc<HeldWritesInner>,
}

struct HeldWritesInner {
    held: HashMap<usize, HeldSlot>,
    saves: AtomicUsize,
    contents: Arc<Mutex<Option<Value>>>,
}

#[derive(Clone)]
struct HeldSlot {
    arrived: watch::Sender<bool>,
    finish: watch::Sender<u8>,
}

impl HeldWrites {
    fn new(numbers: &[usize]) -> Self {
        let held = numbers
            .iter()
            .map(|number| (*number, HeldSlot { arrived: watch::channel(false).0, finish: watch::channel(0).0 }))
            .collect();
        Self { inner: Arc::new(HeldWritesInner { held, saves: AtomicUsize::new(0), contents: Arc::default() }) }
    }

    /// The last snapshot that reached disk.
    fn contents(&self) -> Option<Value> {
        self.inner.contents.lock().unwrap().clone()
    }

    async fn arrived(&self, number: usize) {
        let slot = self.inner.held.get(&number).expect("held write");
        let mut arrived = slot.arrived.subscribe();
        while !*arrived.borrow() {
            arrived.changed().await.expect("held write stays open");
        }
    }

    fn release(&self, number: usize) {
        self.inner.held.get(&number).expect("held write").finish.send_replace(1);
    }

    fn fail(&self, number: usize) {
        self.inner.held.get(&number).expect("held write").finish.send_replace(2);
    }

    fn persist(&self) -> PersistLedger {
        let inner = self.inner.clone();
        Arc::new(move |snapshot| {
            let number = inner.saves.fetch_add(1, Ordering::SeqCst) + 1;
            let slot = inner.held.get(&number).cloned();
            let contents = inner.contents.clone();
            Box::pin(async move {
                if let Some(slot) = slot {
                    slot.arrived.send_replace(true);
                    let mut finish = slot.finish.subscribe();
                    loop {
                        let decision = *finish.borrow();
                        if decision != 0 {
                            if decision == 2 {
                                return Err(HostError::msg("disk lost"));
                            }
                            break;
                        }
                        if finish.changed().await.is_err() {
                            break;
                        }
                    }
                }
                *contents.lock().unwrap() = Some(snapshot);
                Ok(())
            })
        })
    }
}

fn action_code(error: &LedgerError) -> Option<ErrorCode> {
    match error {
        LedgerError::Action(error) => error.code(),
        LedgerError::Contract(code) | LedgerError::Replayed(code) => Some(code.error_code()),
    }
}

/// ts: a request joined to a running action reports that action's result, whatever its own disk does
#[tokio::test]
async fn a_request_joined_to_a_running_action_reports_that_actions_result_whatever_its_own_disk_does() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let (started_tx, started) = oneshot::channel();
    let (finish_tx, finish) = oneshot::channel();
    let running = tokio::spawn({
        let owner = owner(ledger.clone(), immediate());
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&owner, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                started_tx.send(()).unwrap();
                Ok(Value::from(finish.await.unwrap_or_default()))
            })
            .await
        }
    });
    started.await.unwrap();
    let joined = tokio::spawn({
        let owner = owner(ledger, failing());
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&owner, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("must not run"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    finish_tx.send("committed".to_owned()).unwrap();
    assert_eq!(running.await.unwrap().unwrap(), Value::from("committed"));
    assert_eq!(joined.await.unwrap().unwrap(), Value::from("committed"));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a join or replay during the outcome write learns what the owner learns
#[tokio::test]
async fn a_join_or_replay_during_the_outcome_write_learns_what_the_owner_learns() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let disk = HeldWrites::new(&[2]);
    let durable = owner(ledger, disk.persist());
    let effects = Arc::new(AtomicUsize::new(0));
    let (started_tx, started) = oneshot::channel();
    let (finish_tx, finish) = oneshot::channel();
    let first = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                started_tx.send(()).unwrap();
                Ok(Value::from(finish.await.unwrap_or_default()))
            })
            .await
        }
    });
    started.await.unwrap();
    let joined = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("must not run"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    finish_tx.send("committed".to_owned()).unwrap();
    disk.arrived(2).await;
    let replay = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("must not run"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    disk.fail(2);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(action_code(&joined.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(action_code(&replay.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a replay of a rejection waits for the owner to record it
#[tokio::test]
async fn a_replay_of_a_rejection_waits_for_the_owner_to_record_it() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let disk = HeldWrites::new(&[2]);
    let durable = owner(ledger, disk.persist());
    let first = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async {
                Err(ActionError::Failed(HostError::service(ErrorCode::NotFound, "refused", 403)))
            })
            .await
        }
    });
    disk.arrived(2).await;
    let replay = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move { execute_durable(&durable, &scope, &json!({}), async { Ok(Value::from("unused")) }).await }
    });
    tokio::task::yield_now().await;
    disk.fail(2);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(action_code(&replay.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
}

/// ts: a request with other input still conflicts while a rejection is being recorded
#[tokio::test]
async fn a_request_with_other_input_still_conflicts_while_a_rejection_is_being_recorded() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let disk = HeldWrites::new(&[2]);
    let durable = owner(ledger, disk.persist());
    let first = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({ "value": 1 }), async {
                Err(ActionError::Failed(HostError::service(ErrorCode::NotFound, "refused", 403)))
            })
            .await
        }
    });
    disk.arrived(2).await;
    let refused = execute_durable(&durable, &scope(), &json!({ "value": 2 }), async { Ok(Value::from("unused")) })
        .await
        .unwrap_err();
    assert_eq!(action_code(&refused), Some(ErrorCode::IdempotencyConflict));
    disk.release(2);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::NotFound));
}

/// ts: an earlier owner finishing cannot expose a later owner's unrecorded outcome
#[tokio::test]
async fn an_earlier_owner_finishing_cannot_expose_a_later_owners_unrecorded_outcome() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let disk = HeldWrites::new(&[2, 4]);
    let durable = owner(ledger, disk.persist());
    let earlier = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async {
                Err(ActionError::NotExecuted(HostError::service(ErrorCode::NotFound, "not run", 403)))
            })
            .await
        }
    });
    disk.arrived(2).await;
    let effects = Arc::new(AtomicUsize::new(0));
    let later = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    disk.release(2);
    assert_eq!(action_code(&earlier.await.unwrap().unwrap_err()), Some(ErrorCode::NotFound));
    disk.arrived(4).await;
    let replay = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move { execute_durable(&durable, &scope, &json!({}), async { Ok(Value::from("unused")) }).await }
    });
    tokio::task::yield_now().await;
    disk.fail(4);
    assert_eq!(action_code(&later.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(action_code(&replay.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: an outcome still being written does not expire into a second execution
#[tokio::test]
async fn an_outcome_still_being_written_does_not_expire_into_a_second_execution() {
    let now = Arc::new(AtomicI64::new(1_000));
    let clock = now.clone();
    let ids = ids();
    let mut ledger_options = LedgerOptions::new(
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(move || format!("operation-{}", ids.fetch_add(1, Ordering::SeqCst))),
    );
    ledger_options.ttl_ms = 10;
    let ledger = IdempotencyLedger::new(None, ledger_options).unwrap();
    let disk = HeldWrites::new(&[2]);
    let durable = owner(ledger.clone(), disk.persist());
    let effects = Arc::new(AtomicUsize::new(0));
    let first = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    disk.arrived(2).await;
    now.store(2_000, Ordering::SeqCst);
    ledger.snapshot().unwrap();
    let retry = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    disk.fail(2);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(action_code(&retry.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a result that cannot be recorded is unknown to its caller, as it is on disk
#[tokio::test]
async fn a_result_that_cannot_be_recorded_is_unknown_to_its_caller_as_it_is_on_disk() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let durable = owner(ledger, immediate());
    let effects = Arc::new(AtomicUsize::new(0));
    let action = || {
        let effects = effects.clone();
        async move {
            effects.fetch_add(1, Ordering::SeqCst);
            Ok(Value::from(f64::NAN))
        }
    };
    assert_eq!(
        action_code(&execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err()),
        Some(ErrorCode::IdempotencyInFlight)
    );
    assert_eq!(
        action_code(&execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err()),
        Some(ErrorCode::IdempotencyInFlight)
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: an earlier owner's failed write leaves a later owner's recorded outcome alone
#[tokio::test]
async fn an_earlier_owners_failed_write_leaves_a_later_owners_recorded_outcome_alone() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let disk = HeldWrites::new(&[2, 4]);
    let durable = owner(ledger, disk.persist());
    let earlier = tokio::spawn({
        let durable = durable.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async {
                Err(ActionError::NotExecuted(HostError::service(ErrorCode::NotFound, "not run", 404)))
            })
            .await
        }
    });
    disk.arrived(2).await;
    let effects = Arc::new(AtomicUsize::new(0));
    let later = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    tokio::task::yield_now().await;
    disk.arrived(4).await;
    disk.fail(2);
    assert_eq!(action_code(&earlier.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    disk.release(4);
    assert_eq!(later.await.unwrap().unwrap(), Value::from("committed"));
    assert_eq!(
        execute_durable(&durable, &scope(), &json!({}), async { Ok(Value::from("must not run")) }).await.unwrap(),
        Value::from("committed")
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a failed outcome write published by another scope's save restarts as the true outcome
#[tokio::test]
async fn a_failed_outcome_write_published_by_another_scopes_save_restarts_as_the_true_outcome() {
    let disk = HeldWrites::new(&[2, 3]);
    let durable = owner(IdempotencyLedger::new(None, options(&ids())).unwrap(), disk.persist());
    let effects = Arc::new(AtomicUsize::new(0));
    let first = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    disk.arrived(2).await;
    let (other_started_tx, other_started) = oneshot::channel();
    let (other_finish_tx, other_finish) = oneshot::channel();
    let other = tokio::spawn({
        let durable = durable.clone();
        let other_scope = OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0002");
        async move {
            execute_durable(&durable, &other_scope, &json!({}), async move {
                other_started_tx.send(()).unwrap();
                Ok(other_finish.await.unwrap())
            })
            .await
        }
    });
    disk.arrived(3).await;
    disk.fail(2);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::IdempotencyInFlight));
    disk.release(3);
    other_started.await.unwrap();
    let restarted = owner(IdempotencyLedger::new(disk.contents().as_ref(), options(&ids())).unwrap(), immediate());
    assert_eq!(
        execute_durable(&restarted, &scope(), &json!({}), async {
            effects.fetch_add(1, Ordering::SeqCst);
            Ok(Value::from("must not run"))
        })
        .await
        .unwrap(),
        Value::from("committed")
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    other_finish_tx.send(Value::from("other")).unwrap();
    assert_eq!(other.await.unwrap().unwrap(), Value::from("other"));
}

/// ts: a failed admission published by another scope's save restarts unknown and never runs
#[tokio::test]
async fn a_failed_admission_published_by_another_scopes_save_restarts_unknown_and_never_runs() {
    let disk = HeldWrites::new(&[1, 2]);
    let durable = owner(IdempotencyLedger::new(None, options(&ids())).unwrap(), disk.persist());
    let effects = Arc::new(AtomicUsize::new(0));
    let first = tokio::spawn({
        let durable = durable.clone();
        let effects = effects.clone();
        let scope = scope();
        async move {
            execute_durable(&durable, &scope, &json!({}), async move {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("committed"))
            })
            .await
        }
    });
    disk.arrived(1).await;
    let (other_started_tx, other_started) = oneshot::channel();
    let (other_finish_tx, other_finish) = oneshot::channel();
    let other = tokio::spawn({
        let durable = durable.clone();
        let other_scope = OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0002");
        async move {
            execute_durable(&durable, &other_scope, &json!({}), async move {
                other_started_tx.send(()).unwrap();
                Ok(other_finish.await.unwrap())
            })
            .await
        }
    });
    disk.arrived(2).await;
    disk.fail(1);
    assert_eq!(action_code(&first.await.unwrap().unwrap_err()), Some(ErrorCode::InternalError));
    disk.release(2);
    other_started.await.unwrap();
    let restarted = owner(IdempotencyLedger::new(disk.contents().as_ref(), options(&ids())).unwrap(), immediate());
    assert_eq!(
        action_code(
            &execute_durable(&restarted, &scope(), &json!({}), async {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("must not run"))
            })
            .await
            .unwrap_err()
        ),
        Some(ErrorCode::IdempotencyInFlight)
    );
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    other_finish_tx.send(Value::from("other")).unwrap();
    assert_eq!(other.await.unwrap().unwrap(), Value::from("other"));
}

/// ts: a replay reports the settled outcome and writes nothing
#[tokio::test]
async fn a_replay_reports_the_settled_outcome_and_writes_nothing() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let failing = Arc::new(AtomicBool::new(false));
    let saves = Arc::new(AtomicUsize::new(0));
    let persist: PersistLedger = {
        let failing = failing.clone();
        let saves = saves.clone();
        Arc::new(move |_| {
            saves.fetch_add(1, Ordering::SeqCst);
            let failing = failing.clone();
            Box::pin(async move {
                if failing.load(Ordering::SeqCst) {
                    return Err(HostError::msg("disk full"));
                }
                Ok(())
            })
        })
    };
    let durable = owner(ledger, persist);
    let effects = Arc::new(AtomicUsize::new(0));
    let action = || {
        let effects = effects.clone();
        async move { Ok(json!({ "effect": effects.fetch_add(1, Ordering::SeqCst) + 1 })) }
    };
    let original = execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap();
    let written = saves.load(Ordering::SeqCst);
    failing.store(true, Ordering::SeqCst);
    assert_eq!(execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap(), original);
    assert_eq!(saves.load(Ordering::SeqCst), written);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: an outcome that could not be written stays unknown past the replay window in the same process
#[tokio::test]
async fn an_outcome_that_could_not_be_written_stays_unknown_past_the_replay_window_in_the_same_process() {
    let now = Arc::new(AtomicI64::new(1_000));
    let clock = now.clone();
    let ids = ids();
    let mut ledger_options = LedgerOptions::new(
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(move || format!("operation-{}", ids.fetch_add(1, Ordering::SeqCst))),
    );
    ledger_options.ttl_ms = 100;
    let ledger = IdempotencyLedger::new(None, ledger_options).unwrap();
    let saves = Arc::new(AtomicUsize::new(0));
    let persist: PersistLedger = {
        let saves = saves.clone();
        Arc::new(move |_| {
            let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                if call == 2 {
                    return Err(HostError::msg("disk lost"));
                }
                Ok(())
            })
        })
    };
    let durable = owner(ledger, persist);
    let effects = Arc::new(AtomicUsize::new(0));
    let action = || {
        let effects = effects.clone();
        async move { Ok(Value::from(effects.fetch_add(1, Ordering::SeqCst) + 1)) }
    };
    assert_eq!(
        action_code(&execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err()),
        Some(ErrorCode::IdempotencyInFlight)
    );
    assert_eq!(
        action_code(&execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err()),
        Some(ErrorCode::IdempotencyInFlight)
    );
    now.fetch_add(1_000, Ordering::SeqCst);
    assert_eq!(
        action_code(&execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err()),
        Some(ErrorCode::IdempotencyInFlight)
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: a falsy action failure still reaches the caller after its outcome is written
#[tokio::test]
async fn a_falsy_action_failure_still_reaches_the_caller_after_its_outcome_is_written() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let failure = execute_durable(&owner(ledger, immediate()), &scope(), &json!({}), async {
        // TS `throw 0`; Rust actions carry a `HostError`, so the falsy value is its message.
        Err(ActionError::Failed(HostError::msg("0")))
    })
    .await
    .unwrap_err();
    match failure {
        LedgerError::Action(error) => assert_eq!(error.to_string(), "0"),
        other => panic!("expected the action failure, got {other:?}"),
    }
}

/// ts: an action that owns its own receipt frees the key, on disk too, so its retry can reconcile
#[tokio::test]
async fn an_action_that_owns_its_own_receipt_frees_the_key_on_disk_too_so_its_retry_can_reconcile() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let saved = Arc::new(Mutex::new(ledger.snapshot().unwrap()));
    let persist: PersistLedger = {
        let saved = saved.clone();
        Arc::new(move |snapshot| {
            *saved.lock().unwrap() = snapshot;
            Box::pin(async { Ok(()) })
        })
    };
    let durable = owner(ledger, persist);
    let lost = HostError::service(ErrorCode::InternalError, "receipt pending", 500);
    let runs = Arc::new(AtomicUsize::new(0));
    let action = || {
        let runs = runs.clone();
        let lost = lost.clone();
        async move {
            if runs.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(ActionError::ReplaySafeRetry(lost));
            }
            Ok(Value::from("reconciled"))
        }
    };
    match execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap_err() {
        LedgerError::Action(error) => assert_eq!(error, lost),
        other => panic!("expected the same lost receipt error, got {other:?}"),
    }
    let persisted = saved.lock().unwrap().clone();
    assert_eq!(IdempotencyLedger::new(Some(&persisted), options(&ids())).unwrap().len(), 0);
    assert_eq!(execute_durable(&durable, &scope(), &json!({}), action()).await.unwrap(), Value::from("reconciled"));
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// Deterministic Mulberry32: a failing seed reproduces the exact event order.
fn seeded_random(seed: u32) -> impl FnMut() -> f64 {
    let mut state = seed;
    move || {
        state = state.wrapping_add(0x6d2b_79f5);
        let mut mixed = (state ^ (state >> 15)).wrapping_mul(1 | state);
        mixed = mixed.wrapping_add((mixed ^ (mixed >> 7)).wrapping_mul(61 | mixed)) ^ mixed;
        f64::from(mixed ^ (mixed >> 14)) / 4_294_967_296.0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Fulfil,
    Reject,
    Unknown,
    NotExecuted,
}

/// ts: generated request, failure and restart orders never run a key twice or forget an unknown
#[tokio::test]
async fn generated_request_failure_and_restart_orders_never_run_a_key_twice_or_forget_an_unknown() {
    for seed in 1..=300u32 {
        let mut random = seeded_random(seed);
        let mut snapshot_on_disk = IdempotencyLedger::new(None, options(&ids())).unwrap().snapshot().unwrap();
        let mut ledger = IdempotencyLedger::new(Some(&snapshot_on_disk), options(&ids())).unwrap();
        let mut committed_effects = 0usize;
        let mut unknown_seen = false;
        let mut settled: Option<Ending> = None;
        let label = format!("seed {seed}");
        for _ in 0..12 {
            if random() < 0.25 {
                // A restart keeps only what reached the disk.
                ledger = IdempotencyLedger::new(Some(&snapshot_on_disk), options(&ids())).unwrap();
                continue;
            }
            let fail_admission = random() < 0.2;
            let fail_outcome = random() < 0.2;
            let endings = [Ending::Fulfil, Ending::Reject, Ending::Unknown, Ending::NotExecuted];
            let ending = endings[(random() * endings.len() as f64) as usize];
            let saves = Arc::new(AtomicUsize::new(0));
            let disk = Arc::new(Mutex::new(snapshot_on_disk.clone()));
            let persist: PersistLedger = {
                let saves = saves.clone();
                let disk = disk.clone();
                Arc::new(move |snapshot| {
                    let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
                    let fail = (call == 1 && fail_admission) || (call == 2 && fail_outcome);
                    if fail {
                        return Box::pin(async { Err(HostError::msg("disk")) });
                    }
                    *disk.lock().unwrap() = snapshot;
                    Box::pin(async { Ok(()) })
                })
            };
            let durable = owner(ledger.clone(), persist);
            let ran_now = Arc::new(AtomicBool::new(false));
            let effects = Arc::new(AtomicUsize::new(0));
            let outcome = {
                let ran_now = ran_now.clone();
                let effects = effects.clone();
                async move {
                    ran_now.store(true, Ordering::SeqCst);
                    if ending == Ending::NotExecuted {
                        return Err(ActionError::NotExecuted(HostError::msg("refused")));
                    }
                    effects.fetch_add(1, Ordering::SeqCst);
                    match ending {
                        Ending::Reject => Err(ActionError::Contract(ContractCode::RevisionConflict)),
                        Ending::Unknown => Err(ActionError::UnknownOutcome),
                        _ => Ok(Value::from("done")),
                    }
                }
            };
            let failed = execute_durable(&durable, &scope(), &json!({}), outcome).await.is_err();
            let ran = ran_now.load(Ordering::SeqCst);
            committed_effects += effects.load(Ordering::SeqCst);
            if ran {
                assert!(!unknown_seen, "{label}: an unknown outcome was re-executed");
                assert!(settled.is_none(), "{label}: a settled outcome was re-executed");
            }
            if ran && ending != Ending::NotExecuted {
                if ending == Ending::Unknown || fail_outcome {
                    unknown_seen = true;
                } else {
                    settled = Some(ending);
                }
            }
            if settled == Some(Ending::Fulfil) && !unknown_seen && !fail_admission && !fail_outcome {
                assert!(!failed, "{label}: a settled result stopped replaying");
            }
            assert!(committed_effects <= 1, "{label}: the effect ran {committed_effects} times");
            snapshot_on_disk = disk.lock().unwrap().clone();
        }
    }
}

/// ts: only reconciliation leaves unknown, and only a failed write unsettles an outcome
#[tokio::test]
async fn only_reconciliation_leaves_unknown_and_only_a_failed_write_unsettles_an_outcome() {
    let events = || {
        vec![
            OperationEvent::ActionFulfilled { value: Value::from("late"), expires_at: 9 },
            OperationEvent::ActionRejected { code: ContractCode::InternalError, expires_at: 9 },
            OperationEvent::OutcomeLost,
            OperationEvent::ReconciledFulfilled { value: Value::from("late"), expires_at: 9 },
            OperationEvent::ReconciledRejected { code: ContractCode::InternalError, expires_at: 9 },
        ]
    };
    let settled = [
        OperationPhase::Fulfilled { value: Value::from("first"), expires_at: 1 },
        OperationPhase::Rejected { code: ContractCode::RevisionConflict, expires_at: 1 },
    ];
    for phase in settled.clone() {
        for event in events() {
            assert_eq!(advance_operation(phase.clone(), event.clone()), phase, "{event:?}");
        }
    }
    for phase in settled {
        assert_eq!(advance_operation(phase, OperationEvent::OutcomeUnrecorded), OperationPhase::Unknown);
    }
    let unknown = OperationPhase::Unknown;
    let advanced: Vec<OperationPhase> =
        events().into_iter().map(|event| advance_operation(unknown.clone(), event)).collect();
    assert_eq!(
        advanced,
        vec![
            OperationPhase::Unknown,
            OperationPhase::Unknown,
            OperationPhase::Unknown,
            OperationPhase::Fulfilled { value: Value::from("late"), expires_at: 9 },
            OperationPhase::Rejected { code: ContractCode::InternalError, expires_at: 9 },
        ]
    );
    let executing = OperationPhase::Executing;
    let advanced: Vec<OperationPhase> =
        events().into_iter().map(|event| advance_operation(executing.clone(), event)).collect();
    assert_eq!(
        advanced,
        vec![
            OperationPhase::Fulfilled { value: Value::from("late"), expires_at: 9 },
            OperationPhase::Rejected { code: ContractCode::InternalError, expires_at: 9 },
            OperationPhase::Unknown,
            OperationPhase::Executing,
            OperationPhase::Executing,
        ]
    );
}

fn maps_durable_route_error(error: LedgerError) -> (u16, &'static str) {
    match error {
        LedgerError::Action(error) => {
            let service = error.as_service_error();
            (service.status, service.code.as_str())
        }
        LedgerError::Contract(code) | LedgerError::Replayed(code) => {
            (if code == ContractCode::IdempotencyCapacity { 429 } else { 409 }, code.as_str())
        }
    }
}

/// Reference classifier for the two policies encoded in mutation-failure-ambiguity.json.
fn classify_fixture_failure(entry: &Value, policy: &str, recognized: &HashSet<String>) -> bool {
    let kind = entry.get("kind").and_then(Value::as_str).unwrap_or_default();
    if kind == "pre_send_local" {
        return false;
    }
    if kind != "server" {
        return true;
    }
    let status = entry.get("status").and_then(Value::as_f64).expect("server status");
    let transient_status = status < 400.0 || status >= 500.0 || status == 408.0 || status == 429.0;
    if transient_status {
        return true;
    }
    let code = entry.get("code").and_then(Value::as_str).unwrap_or_default();
    if policy == "cachedRejectionLedger" {
        return code == "idempotency_in_flight";
    }
    !recognized.contains(code)
}

struct ScenarioResult {
    status: u16,
    code: &'static str,
    effects: usize,
    replayed: Option<(u16, &'static str)>,
}

async fn run_fixture_scenario(scenario: &str) -> ScenarioResult {
    let base = || IdempotencyLedger::new(None, options(&ids())).unwrap();
    let effect = |effects: &Arc<AtomicUsize>| {
        let effects = effects.clone();
        async move { Ok(Value::from(effects.fetch_add(1, Ordering::SeqCst) + 1)) }
    };
    match scenario {
        "outcome_unrecorded" => {
            let saves = Arc::new(AtomicUsize::new(0));
            let persist: PersistLedger = {
                let saves = saves.clone();
                Arc::new(move |_| {
                    let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
                    Box::pin(async move {
                        if call == 2 {
                            return Err(HostError::msg("disk lost"));
                        }
                        Ok(())
                    })
                })
            };
            let durable = owner(base(), persist);
            let effects = Arc::new(AtomicUsize::new(0));
            let error = execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            let replay = execute_durable(
                &owner(durable.ledger.clone(), immediate()),
                &scope(),
                &json!({ "v": 1 }),
                effect(&effects),
            )
            .await
            .unwrap_err();
            ScenarioResult {
                status,
                code,
                effects: effects.load(Ordering::SeqCst),
                replayed: Some(maps_durable_route_error(replay)),
            }
        }
        "restored_in_flight" => {
            let persisted = Arc::new(Mutex::new(None));
            let persist: PersistLedger = {
                let persisted = persisted.clone();
                Arc::new(move |snapshot| {
                    *persisted.lock().unwrap() = Some(snapshot);
                    Box::pin(async { Ok(()) })
                })
            };
            let effects = Arc::new(AtomicUsize::new(0));
            let (started_tx, started) = oneshot::channel();
            let running = tokio::spawn({
                let durable = owner(base(), persist);
                let effects = effects.clone();
                async move {
                    let _never = execute_durable(&durable, &scope(), &json!({ "v": 1 }), async move {
                        effects.fetch_add(1, Ordering::SeqCst);
                        started_tx.send(()).unwrap();
                        std::future::pending::<Result<Value, ActionError>>().await
                    })
                    .await;
                }
            });
            started.await.unwrap();
            let snapshot = persisted.lock().unwrap().clone();
            let restarted = owner(IdempotencyLedger::new(snapshot.as_ref(), options(&ids())).unwrap(), immediate());
            let error = execute_durable(&restarted, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            drop(running);
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "replayed_revision_conflict" => {
            let durable = owner(base(), immediate());
            let thing = Arc::new(Mutex::new(("r2".to_owned(), 0usize)));
            let effects = Arc::new(AtomicUsize::new(0));
            let write = || {
                let thing = thing.clone();
                let effects = effects.clone();
                async move {
                    effects.fetch_add(1, Ordering::SeqCst);
                    let revision = thing.lock().unwrap().0.clone();
                    assert_revision("r1", &revision).map_err(ActionError::Contract)?;
                    thing.lock().unwrap().1 += 1;
                    Ok(Value::from("written"))
                }
            };
            let first = execute_durable(&durable, &scope(), &json!({ "v": 1 }), write()).await.unwrap_err();
            let (first_status, first_code) = maps_durable_route_error(first);
            assert_eq!((first_status, first_code), (409, "revision_conflict"));
            let replay = execute_durable(&durable, &scope(), &json!({ "v": 1 }), write()).await.unwrap_err();
            let (status, code) = maps_durable_route_error(replay);
            assert_eq!(thing.lock().unwrap().1, 0);
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "replayed_internal_error" => {
            let durable = owner(base(), immediate());
            let effects = Arc::new(AtomicUsize::new(0));
            let failed = execute_durable(&durable, &scope(), &json!({ "v": 1 }), {
                let effects = effects.clone();
                async move {
                    effects.fetch_add(1, Ordering::SeqCst);
                    Err(ActionError::Failed(HostError::service(ErrorCode::InternalError, "action failed", 500)))
                }
            })
            .await;
            assert!(failed.is_err());
            let replay = execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(replay);
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "body_mismatch_conflict" => {
            let durable = owner(base(), immediate());
            let effects = Arc::new(AtomicUsize::new(0));
            execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap();
            let error = execute_durable(&durable, &scope(), &json!({ "v": 2 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "not_executed_invalid_request"
        | "not_executed_capability_denied"
        | "not_executed_not_found"
        | "not_executed_bot_paused"
        | "not_executed_unprocessable" => {
            let (expected_code, expected_status) = match scenario {
                "not_executed_invalid_request" => (ErrorCode::InvalidRequest, 400),
                "not_executed_capability_denied" => (ErrorCode::CapabilityDenied, 403),
                "not_executed_not_found" => (ErrorCode::NotFound, 404),
                "not_executed_bot_paused" => (ErrorCode::BotPaused, 409),
                _ => (ErrorCode::MemoryOverBudget, 422),
            };
            let ledger = base();
            let durable = owner(ledger.clone(), immediate());
            let effects = Arc::new(AtomicUsize::new(0));
            let error = execute_durable(&durable, &scope(), &json!({ "v": 1 }), async move {
                Err(ActionError::NotExecuted(HostError::service(expected_code, "refused", expected_status)))
            })
            .await
            .unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            assert!(!ledger.holds(&scope()));
            assert_eq!(
                execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap(),
                Value::from(1)
            );
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "admission_capacity" => {
            let mut ledger_options = options(&ids());
            ledger_options.max_entries = 1;
            let durable = owner(IdempotencyLedger::new(None, ledger_options).unwrap(), immediate());
            let other_scope = OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0002");
            execute_durable(&durable, &other_scope, &json!({ "v": 1 }), async { Ok(Value::from("filled")) })
                .await
                .unwrap();
            let effects = Arc::new(AtomicUsize::new(0));
            let error = execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "admission_persist_failed" => {
            let saves = Arc::new(AtomicUsize::new(0));
            let persist: PersistLedger = {
                let saves = saves.clone();
                Arc::new(move |_| {
                    let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
                    Box::pin(async move {
                        if call == 1 {
                            return Err(HostError::msg("disk full"));
                        }
                        Ok(())
                    })
                })
            };
            let ledger = base();
            let durable = owner(ledger.clone(), persist);
            let effects = Arc::new(AtomicUsize::new(0));
            let error = execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap_err();
            let (status, code) = maps_durable_route_error(error);
            assert_eq!(effects.load(Ordering::SeqCst), 0);
            assert!(!ledger.holds(&scope()));
            assert_eq!(
                execute_durable(&durable, &scope(), &json!({ "v": 1 }), effect(&effects)).await.unwrap(),
                Value::from(1)
            );
            ScenarioResult { status, code, effects: effects.load(Ordering::SeqCst), replayed: None }
        }
        "unclassified_server_error" => {
            let error = HostError::msg("unexpected host failure").as_service_error();
            ScenarioResult { status: error.status, code: error.code.as_str(), effects: 0, replayed: None }
        }
        other => panic!("unhandled fixture serverScenario: {other}"),
    }
}

/// ts: mutation-failure-ambiguity fixture matches executeAidenDurableOperation, AidenRemoteServiceError, and bot-outbox-delivery
#[tokio::test]
async fn mutation_failure_ambiguity_fixture_matches_execute_aiden_durable_operation() {
    let fixture: Value = aiden_json::parse(&aiden_testkit::repo_file(
        "protocol/aiden-remote/v1/fixtures/mutation-failure-ambiguity.json",
    ))
    .unwrap();
    let outbox: Value =
        aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-outbox-delivery.json"))
            .unwrap();
    assert_eq!(fixture.get("version").and_then(Value::as_f64), Some(1.0));
    assert_eq!(fixture.get("scope").and_then(Value::as_str), Some("host-durable-operation-contract"));
    assert_eq!(fixture.get("enforcedBy"), Some(&json!(["main/services/aiden-remote-durable-operation.test.ts"])));
    let recognized: HashSet<String> = fixture
        .get("recognizedBeforeEffectCodes")
        .and_then(Value::as_array)
        .expect("recognizedBeforeEffectCodes")
        .iter()
        .map(|code| code.as_str().expect("code").to_owned())
        .collect();
    assert_eq!(
        recognized.len(),
        fixture.get("recognizedBeforeEffectCodes").and_then(Value::as_array).unwrap().len(),
        "recognizedBeforeEffectCodes must be unique"
    );
    for code in &recognized {
        assert!(ErrorCode::parse(code).is_some(), "recognized code {code} must exist in AIDEN_REMOTE_ERROR_CODES");
    }
    for forbidden in ["idempotency_in_flight", "operation_in_progress", "internal_error", "server_interrupted"] {
        assert!(!recognized.contains(forbidden), "{forbidden} must never be in recognizedBeforeEffectCodes");
    }

    let cases = fixture.get("cases").and_then(Value::as_array).expect("cases");
    for entry in cases {
        let name = entry.get("name").and_then(Value::as_str).unwrap_or_default();
        assert_eq!(
            classify_fixture_failure(entry, "beforeEffectRefusal", &recognized),
            entry.get("beforeEffectRefusal").and_then(|p| p.get("ambiguous")).and_then(Value::as_bool).unwrap(),
            "beforeEffectRefusal mismatch for \"{name}\""
        );
        assert_eq!(
            classify_fixture_failure(entry, "cachedRejectionLedger", &recognized),
            entry.get("cachedRejectionLedger").and_then(|p| p.get("ambiguous")).and_then(Value::as_bool).unwrap(),
            "cachedRejectionLedger mismatch for \"{name}\""
        );
        if entry.get("kind").and_then(Value::as_str) == Some("server")
            && name.starts_with("unrecognized ")
            && let Some(code) = entry.get("code").and_then(Value::as_str)
        {
            assert!(ErrorCode::parse(code).is_none(), "{code} should be an unknown protocol code");
        }
    }

    // Cross-check every shared server row with bot-outbox-delivery.json.
    for outbox_row in outbox.get("classification").and_then(Value::as_array).expect("classification") {
        let status = outbox_row.get("status").and_then(Value::as_f64).expect("status");
        let code = outbox_row.get("code").and_then(Value::as_str).expect("code");
        let ambiguous = outbox_row.get("ambiguous").and_then(Value::as_bool).expect("ambiguous");
        let matched = cases.iter().find(|entry| {
            entry.get("kind").and_then(Value::as_str) == Some("server")
                && entry.get("status").and_then(Value::as_f64) == Some(status)
                && entry.get("code").and_then(Value::as_str) == Some(code)
        });
        let matched = matched.unwrap_or_else(|| panic!("bot-outbox-delivery row ({status} {code}) must exist"));
        assert_eq!(
            matched.get("cachedRejectionLedger").and_then(|p| p.get("ambiguous")).and_then(Value::as_bool),
            Some(ambiguous),
            "bot-outbox-delivery mismatch for {status} {code}"
        );
    }

    let scenario_rows: Vec<&Value> =
        cases.iter().filter(|entry| entry.get("serverScenario").and_then(Value::as_str).is_some()).collect();
    assert!(scenario_rows.len() >= 11, "expected all durable server scenarios to be exercised");
    for row in scenario_rows {
        let scenario = row.get("serverScenario").and_then(Value::as_str).unwrap();
        let result = run_fixture_scenario(scenario).await;
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        assert_eq!(
            u16::try_from(row.get("status").and_then(Value::as_f64).unwrap() as u32).unwrap(),
            result.status,
            "{name}: HTTP status"
        );
        assert_eq!(row.get("code").and_then(Value::as_str).unwrap(), result.code, "{name}: error code");
        if let Some((status, code)) = result.replayed {
            assert_eq!((status, code), (409, "idempotency_in_flight"));
        }
        if scenario == "outcome_unrecorded" || scenario == "restored_in_flight" {
            assert_eq!(result.effects, 1, "{name}: unknown outcome must never re-run effect");
        }
        if scenario == "replayed_revision_conflict" || scenario == "replayed_internal_error" {
            assert_eq!(result.effects, 1, "{name}: cached rejection replay must not re-run effect");
        }
    }
}

/// ts: a 409 revision_conflict proves nothing was written, so the client drops the key and a fresh one commits
#[tokio::test]
async fn a_409_revision_conflict_proves_nothing_was_written_so_the_client_drops_the_key_and_a_fresh_one_commits() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let durable = owner(ledger, immediate());
    let thing = Arc::new(Mutex::new(("r1".to_owned(), "original".to_owned(), 0usize)));
    let write = |expected: &str, value: &str| {
        let thing = thing.clone();
        let expected = expected.to_owned();
        let value = value.to_owned();
        async move {
            let mut state = thing.lock().unwrap();
            state.2 += 1;
            assert_revision(&expected, &state.0).map_err(ActionError::Contract)?;
            state.0 = format!("r{}", state.0[1..].parse::<u32>().unwrap() + 1);
            state.1 = value;
            Ok(Value::from(state.0.clone()))
        }
    };
    let other_scope = OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0002");
    assert_eq!(
        execute_durable(&durable, &other_scope, &json!({ "value": "theirs" }), write("r1", "theirs")).await.unwrap(),
        Value::from("r2")
    );
    let stale =
        execute_durable(&durable, &scope(), &json!({ "value": "mine" }), write("r1", "mine")).await.unwrap_err();
    let (status, code) = maps_durable_route_error(stale);
    assert_eq!((status, code), (409, "revision_conflict"));
    {
        let state = thing.lock().unwrap();
        assert_eq!(
            (state.0.as_str(), state.1.as_str(), state.2),
            ("r2", "theirs", 2),
            "the refused write changed nothing"
        );
    }
    let replay =
        execute_durable(&durable, &scope(), &json!({ "value": "mine" }), write("r2", "mine")).await.unwrap_err();
    assert!(matches!(replay, LedgerError::Replayed(ContractCode::RevisionConflict)));
    assert_eq!(thing.lock().unwrap().2, 2);
    let fresh = OperationScope::new("device-1", "POST /things", "thing-1", "operation-key-0003");
    assert_eq!(
        execute_durable(&durable, &fresh, &json!({ "value": "mine" }), write("r2", "mine")).await.unwrap(),
        Value::from("r3")
    );
    let state = thing.lock().unwrap();
    assert_eq!((state.0.as_str(), state.1.as_str(), state.2), ("r3", "mine", 3));
}

/// ts: a same-key retry after an unknown outcome stays in flight and never turns into revision_conflict
#[tokio::test]
async fn a_same_key_retry_after_an_unknown_outcome_stays_in_flight_and_never_turns_into_revision_conflict() {
    let ledger = IdempotencyLedger::new(None, options(&ids())).unwrap();
    let saves = Arc::new(AtomicUsize::new(0));
    let persist: PersistLedger = {
        let saves = saves.clone();
        Arc::new(move |_| {
            let call = saves.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                if call == 2 {
                    return Err(HostError::msg("disk lost"));
                }
                Ok(())
            })
        })
    };
    let durable = owner(ledger, persist);
    let thing = Arc::new(Mutex::new(("r1".to_owned(), 0usize)));
    let write = || {
        let thing = thing.clone();
        async move {
            let mut state = thing.lock().unwrap();
            state.1 += 1;
            assert_revision("r1", &state.0).map_err(ActionError::Contract)?;
            state.0 = "r2".to_owned();
            Ok(Value::from(state.0.clone()))
        }
    };
    let unknown = execute_durable(&durable, &scope(), &json!({ "value": "mine" }), write()).await.unwrap_err();
    let (status, code) = maps_durable_route_error(unknown);
    assert_eq!(code, "idempotency_in_flight");
    assert_eq!(status, 409);
    assert_eq!(thing.lock().unwrap().0, "r2");
    let retried = execute_durable(&durable, &scope(), &json!({ "value": "mine" }), write()).await.unwrap_err();
    let (status, code) = maps_durable_route_error(retried);
    assert_eq!((status, code), (409, "idempotency_in_flight"));
    assert_eq!(thing.lock().unwrap().1, 1);
}
