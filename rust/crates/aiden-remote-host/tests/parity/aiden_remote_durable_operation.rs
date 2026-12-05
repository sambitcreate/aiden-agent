//! port-of: main/services/aiden-remote-durable-operation.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_fs::store::DataStore;
use aiden_json::{Value, json};
use aiden_remote_host::operations::store::open_operation_ledger;
use aiden_remote_host::operations::{
    ActionError, DurableOwner, IdempotencyLedger, LedgerError, LedgerOptions, OperationScope, PersistLedger,
    execute_durable,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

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
