//! port-of: main/services/aiden-remote-operation-contract.test.ts

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::operations::{
    ActionError, ContractCode, DurableOperationRegistry, IdempotencyLedger, LedgerError, LedgerOptions, MAX_ENTRIES,
    MAX_JSON_ARRAY_LENGTH, MAX_JSON_DEPTH, MAX_JSON_KEYS, MAX_JSON_NODES, MAX_JSON_STRING_LENGTH, MAX_RESULT_BYTES,
    MAX_SNAPSHOT_BYTES, OperationScope, assert_revision,
};
use aiden_remote_proto::ErrorCode;
use tokio::sync::oneshot;

/// The TS ledger's clock; operation ids are unique across every ledger a test builds, like
/// `randomUUID`.
struct Clock(Arc<AtomicI64>, Arc<AtomicUsize>);

impl Clock {
    fn new(now: i64) -> Self {
        Self(Arc::new(AtomicI64::new(now)), Arc::default())
    }

    fn set(&self, now: i64) {
        self.0.store(now, Ordering::SeqCst);
    }

    fn options(&self, max_entries: usize, ttl_ms: Option<i64>) -> LedgerOptions {
        let now = self.0.clone();
        let counter = self.1.clone();
        let mut options = LedgerOptions::new(
            Arc::new(move || now.load(Ordering::SeqCst)),
            Arc::new(move || format!("operation-{}", counter.fetch_add(1, Ordering::SeqCst))),
        );
        options.max_entries = max_entries;
        if let Some(ttl) = ttl_ms {
            options.ttl_ms = ttl;
        }
        options
    }
}

fn scope(route: &str, resource: &str, key: &str) -> OperationScope {
    OperationScope::new("device-1", route, resource, key)
}

fn contract(error: LedgerError) -> ContractCode {
    error.contract_code().expect("a contract error")
}

async fn ok(value: Value) -> Result<Value, ActionError> {
    Ok(value)
}

fn states(snapshot: &Value) -> Vec<(Value, Value)> {
    snapshot
        .get("entries")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e.get("state").cloned().unwrap_or(Value::Null), e.get("errorCode").cloned().unwrap_or(Value::Null)))
        .collect()
}

fn round_trip(value: &Value) -> Value {
    aiden_json::parse(&aiden_json::to_string(value)).unwrap()
}

/// ts: idempotency is scoped and replays the original result while rejecting key reuse
#[tokio::test]
async fn idempotency_is_scoped_and_replays_the_original_result_while_rejecting_key_reuse() {
    let clock = Clock::new(1_000);
    let ledger = IdempotencyLedger::new(None, clock.options(MAX_ENTRIES, None)).unwrap();
    let scope = scope("/git/push", "workspace-1", "key-0123456789abcdef");
    let calls = AtomicUsize::new(0);
    let run = || async {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(json!({ "operationId": format!("op-{n}") }))
    };
    let (left, right) = (
        json!({ "branch": "main", "nested": { "a": 1, "b": 2 } }),
        json!({ "nested": { "b": 2, "a": 1 }, "branch": "main" }),
    );
    let (first, replay) = tokio::join!(ledger.execute(&scope, &left, run()), ledger.execute(&scope, &right, run()));
    assert_eq!(first.unwrap(), json!({ "operationId": "op-1" }));
    assert_eq!(replay.unwrap(), json!({ "operationId": "op-1" }));
    let conflict = ledger.execute(&scope, &json!({ "branch": "other" }), ok(json!({}))).await.unwrap_err();
    assert_eq!(contract(conflict), ContractCode::IdempotencyConflict);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: an explicitly unknown external outcome remains in-flight indefinitely
#[tokio::test]
async fn an_explicitly_unknown_external_outcome_remains_in_flight_indefinitely() {
    let clock = Clock::new(1_000);
    let scope = scope("/chats/chat-1/turns", "chat-1", "unknown-turn-key-001");
    let ledger = IdempotencyLedger::new(None, clock.options(MAX_ENTRIES, Some(10))).unwrap();
    let error = ledger
        .execute(&scope, &json!({ "text": "hello" }), async { Err(ActionError::UnknownOutcome) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    assert_eq!(states(&ledger.snapshot().unwrap())[0].0, Value::from("in_flight"));
    clock.set(1_000_000);
    let restarted =
        IdempotencyLedger::new(Some(&ledger.snapshot().unwrap()), clock.options(MAX_ENTRIES, None)).unwrap();
    let error =
        restarted.execute(&scope, &json!({ "text": "hello" }), ok(json!({ "duplicated": true }))).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
}

/// ts: idempotency snapshots survive restart without retaining raw keys and stay TTL/capacity bounded
#[tokio::test]
async fn idempotency_snapshots_survive_restart_without_retaining_raw_keys_and_stay_ttl_capacity_bounded() {
    let clock = Clock::new(1_000);
    let base = scope("/scheduled-tasks/task-1/run", "task-1", "secret-idempotency-key");
    let ledger = IdempotencyLedger::new(None, clock.options(2, Some(100))).unwrap();
    ledger.execute(&base, &json!({ "action": "run" }), ok(json!({ "runId": "run-1" }))).await.unwrap();
    let snapshot = ledger.snapshot().unwrap();
    assert!(!aiden_json::to_string(&snapshot).contains(&base.key));

    let restarted = IdempotencyLedger::new(Some(&snapshot), clock.options(2, Some(100))).unwrap();
    let replay_calls = AtomicUsize::new(0);
    let replay = restarted
        .execute(&base, &json!({ "action": "run" }), async {
            replay_calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "runId": "run-2" }))
        })
        .await
        .unwrap();
    assert_eq!(replay, json!({ "runId": "run-1" }));
    assert_eq!(replay_calls.load(Ordering::SeqCst), 0);

    let keyed = |key: &str| OperationScope { key: key.to_owned(), ..base.clone() };
    restarted.execute(&keyed("key-2"), &json!({ "action": "run" }), ok(json!({ "runId": "run-2" }))).await.unwrap();
    let full = restarted
        .execute(&keyed("key-3"), &json!({ "action": "run" }), ok(json!({ "runId": "run-3" })))
        .await
        .unwrap_err();
    assert_eq!(contract(full), ContractCode::IdempotencyCapacity);
    assert_eq!(restarted.len(), 2);
    clock.set(1_101);
    assert_eq!(restarted.len(), 0);
    assert_eq!(
        restarted.execute(&keyed("key-3"), &json!({ "action": "run" }), ok(json!({ "runId": "run-3" }))).await.unwrap(),
        json!({ "runId": "run-3" })
    );
}

/// ts: fulfilled idempotency results replay exactly after a JSON snapshot round trip
#[tokio::test]
async fn fulfilled_idempotency_results_replay_exactly_after_a_json_snapshot_round_trip() {
    let clock = Clock::new(1_000);
    let scope = scope("/git/push", "workspace-1", "key-json-round-trip");
    let original = json!({
        "operationId": "op-1", "accepted": true, "count": 3,
        "nested": { "message": "preserved", "values": [null, false, 0, "text", { "key": "value" }] },
    });
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(100))).unwrap();
    assert_eq!(ledger.execute(&scope, &json!({ "action": "push" }), ok(original.clone())).await.unwrap(), original);
    let snapshot = ledger.snapshot().unwrap();
    let persisted = round_trip(&snapshot);
    assert_eq!(persisted, snapshot);
    let restarted = IdempotencyLedger::new(Some(&persisted), clock.options(1, Some(100))).unwrap();
    let mut replay = restarted
        .execute(&scope, &json!({ "action": "push" }), ok(json!({ "operationId": "must-not-run" })))
        .await
        .unwrap();
    assert_eq!(replay, original);
    replay.as_object_mut().unwrap().insert("mutated", true.into());
    assert_eq!(
        restarted
            .execute(&scope, &json!({ "action": "push" }), ok(json!({ "operationId": "must-not-run" })))
            .await
            .unwrap(),
        original
    );
    assert_eq!(restarted.snapshot().unwrap(), persisted);
}

/// ts: durable replay results enforce depth, node, key, array, and string bounds
#[tokio::test]
async fn durable_replay_results_enforce_depth_node_key_array_and_string_bounds() {
    let mut deep = json!({ "leaf": true });
    for _ in 0..=MAX_JSON_DEPTH {
        deep = json!({ "leaf": true, "child": deep });
    }
    fn tree(depth: u32) -> Value {
        if depth == 0 { Value::Bool(true) } else { Value::Array(vec![tree(depth - 1), tree(depth - 1)]) }
    }
    let nodes = Value::Array(vec![tree(((MAX_JSON_NODES + 1) as f64).log2().ceil() as u32)]);
    let mut keys = aiden_json::Object::new();
    for index in 0..=MAX_JSON_KEYS {
        keys.insert(format!("key-{index}").as_str(), true.into());
    }
    let array = Value::Array(vec![Value::Bool(true); MAX_JSON_ARRAY_LENGTH + 1]);
    let string = Value::from("x".repeat(MAX_JSON_STRING_LENGTH + 1));
    for (index, value) in [deep, nodes, Value::Object(keys), array, string].into_iter().enumerate() {
        let clock = Clock::new(1_000);
        let ledger = IdempotencyLedger::new(None, clock.options(1, None)).unwrap();
        let scope = scope("/git/push", "workspace-1", &format!("key-bounded-result-{index}"));
        let error = ledger.execute(&scope, &json!({ "action": "push" }), ok(value)).await.unwrap_err();
        assert_eq!(contract(error), ContractCode::InternalError);
        assert_eq!(states(&ledger.snapshot().unwrap()), vec![(Value::from("in_flight"), Value::Null)]);
    }
}

/// ts: an oversized replay result stays unknown across TTL and restart until reconciled
#[tokio::test]
async fn an_oversized_replay_result_stays_unknown_across_ttl_and_restart_until_reconciled() {
    let clock = Clock::new(1_000);
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(10))).unwrap();
    let scope = scope("/git/push", "workspace-1", "key-10mb-result");
    let oversized = Value::from("x".repeat((10 * 1_048_576).max(MAX_RESULT_BYTES + 1)));
    let calls = AtomicUsize::new(0);
    let error = ledger
        .execute_with_reference(
            &scope,
            &json!({ "action": "push" }),
            async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(oversized.clone())
            },
            Some("operation-oversized-result"),
        )
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::InternalError);
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(states(&snapshot)[0].0, Value::from("in_flight"));
    clock.set(2_000);
    let restarted = IdempotencyLedger::new(Some(&round_trip(&snapshot)), clock.options(1, Some(10))).unwrap();
    let error = restarted.execute(&scope, &json!({ "action": "push" }), ok("must-not-run".into())).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        restarted.reconcile("operation-oversized-result", Ok(oversized.clone())),
        Err(ContractCode::InternalError)
    );
    assert_eq!(states(&restarted.snapshot().unwrap())[0].0, Value::from("in_flight"));
    let settled = json!({ "operationId": "operation-oversized-result", "state": "done" });
    restarted.reconcile("operation-oversized-result", Ok(settled.clone())).unwrap();
    assert_eq!(
        restarted.execute(&scope, &json!({ "action": "push" }), ok("must-not-run".into())).await.unwrap(),
        settled
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: an aggregate snapshot overflow retains an unknown operation for reconciliation
#[tokio::test]
async fn an_aggregate_snapshot_overflow_retains_an_unknown_operation_for_reconciliation() {
    let clock = Clock::new(1_000);
    let options = || {
        let mut options = clock.options(3, None);
        options.max_snapshot_bytes = 1_500;
        options
    };
    let first = scope("/git/push", "workspace-1", "key-aggregate-1");
    let second = OperationScope { key: "key-aggregate-2".into(), ..first.clone() };
    let result = Value::from("x".repeat(700));
    let ledger = IdempotencyLedger::new(None, options()).unwrap();
    assert_eq!(ledger.execute(&first, &json!({ "action": "push" }), ok(result.clone())).await.unwrap(), result);
    let error = ledger.execute(&second, &json!({ "action": "push" }), ok(result.clone())).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::InternalError);
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(
        states(&snapshot),
        vec![(Value::from("fulfilled"), Value::Null), (Value::from("in_flight"), Value::Null)]
    );
    clock.set(1_001);
    let restarted = IdempotencyLedger::new(Some(&round_trip(&snapshot)), options()).unwrap();
    assert_eq!(
        restarted.execute(&first, &json!({ "action": "push" }), ok("must-not-run".into())).await.unwrap(),
        result
    );
    let error = restarted.execute(&second, &json!({ "action": "push" }), ok("must-not-run".into())).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
}

/// ts: bounded replay snapshots survive an exact JSON round trip
#[tokio::test]
async fn bounded_replay_snapshots_survive_an_exact_json_round_trip() {
    const { assert!(MAX_SNAPSHOT_BYTES > MAX_RESULT_BYTES) };
    let clock = Clock::new(1_000);
    let ledger = IdempotencyLedger::new(None, clock.options(1, None)).unwrap();
    let scope = scope("/git/push", "workspace-1", "key-bounded-round-trip");
    let result = json!({ "unicode": "😀é", "values": [null, false, 0, "text"], "nested": { "accepted": true } });
    assert_eq!(ledger.execute(&scope, &json!({ "action": "push" }), ok(result.clone())).await.unwrap(), result);
    let snapshot = ledger.snapshot().unwrap();
    let persisted = round_trip(&snapshot);
    assert_eq!(persisted, snapshot);
    let restarted = IdempotencyLedger::new(Some(&persisted), clock.options(1, None)).unwrap();
    assert_eq!(
        restarted.execute(&scope, &json!({ "action": "push" }), ok(json!({ "changed": true }))).await.unwrap(),
        result
    );
}

/// ts: persisted high-water time prevents a pruned key from reopening after clock rollback
#[tokio::test]
async fn persisted_high_water_time_prevents_a_pruned_key_from_reopening_after_clock_rollback() {
    let clock = Clock::new(1_000);
    let scope = scope("/scheduled-tasks/task-1/run", "task-1", "key-clock-rollback");
    let calls = AtomicUsize::new(0);
    let run = || async {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(json!({ "runId": format!("run-{n}") }))
    };
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(100))).unwrap();
    assert_eq!(ledger.execute(&scope, &json!({ "action": "run" }), run()).await.unwrap(), json!({ "runId": "run-1" }));
    clock.set(1_101);
    let pruned = ledger.snapshot().unwrap();
    assert_eq!(pruned.get("entries"), Some(&Value::Array(vec![])));
    assert_eq!(pruned.get("lastObservedAt"), Some(&Value::from(1_101)));
    let persisted = round_trip(&pruned);
    clock.set(1_050);
    let restarted = IdempotencyLedger::new(Some(&persisted), clock.options(1, Some(100))).unwrap();
    assert_eq!(restarted.len(), 0);
    let error = restarted.execute(&scope, &json!({ "action": "run" }), run()).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    clock.set(1_101);
    let error = restarted.execute(&scope, &json!({ "action": "run" }), run()).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    clock.set(1_102);
    assert_eq!(
        restarted.execute(&scope, &json!({ "action": "run" }), run()).await.unwrap(),
        json!({ "runId": "run-2" })
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// ts: legacy array snapshots are rejected while an omitted snapshot remains fresh initialization
#[tokio::test]
async fn legacy_array_snapshots_are_rejected_while_an_omitted_snapshot_remains_fresh_initialization() {
    let clock = Clock::new(1_000);
    let scope = scope("/scheduled-tasks/task-1/run", "task-1", "key-legacy-array");
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(100))).unwrap();
    ledger.execute(&scope, &json!({ "action": "run" }), ok(json!({ "runId": "run-1" }))).await.unwrap();
    clock.set(1_101);
    let legacy = ledger.snapshot().unwrap().get("entries").cloned().unwrap();
    assert_eq!(legacy, Value::Array(vec![]));
    assert_eq!(
        IdempotencyLedger::new(Some(&legacy), clock.options(1, Some(100))).err(),
        Some(ContractCode::InternalError)
    );
    let fresh = IdempotencyLedger::new(None, clock.options(1, Some(100))).unwrap();
    assert_eq!(
        fresh.execute(&scope, &json!({ "action": "run" }), ok(json!({ "runId": "fresh-run" }))).await.unwrap(),
        json!({ "runId": "fresh-run" })
    );
}

/// ts: rejected idempotent actions persist a bounded safe failure instead of remaining in flight
#[tokio::test]
async fn rejected_idempotent_actions_persist_a_bounded_safe_failure_instead_of_remaining_in_flight() {
    let clock = Clock::new(1_000);
    let scope = scope("/workspaces", "registry", "key-rejected");
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(100))).unwrap();
    let error = ledger
        .execute(&scope, &json!({ "mode": "scratch" }), async {
            Err(ActionError::Contract(ContractCode::RevisionConflict))
        })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::RevisionConflict);
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(states(&snapshot), vec![(Value::from("rejected"), Value::from("revision_conflict"))]);
    let restarted = IdempotencyLedger::new(Some(&snapshot), clock.options(1, Some(100))).unwrap();
    let replayed = restarted
        .execute(&scope, &json!({ "mode": "scratch" }), ok(json!({ "workspaceId": "duplicate" })))
        .await
        .unwrap_err();
    assert_eq!(contract(replayed), ContractCode::RevisionConflict);
    let other = OperationScope { key: "other-key".into(), ..scope.clone() };
    let full = restarted
        .execute(&other, &json!({ "mode": "scratch" }), ok(json!({ "workspaceId": "other" })))
        .await
        .unwrap_err();
    assert_eq!(contract(full), ContractCode::IdempotencyCapacity);
    clock.set(1_101);
    assert_eq!(
        restarted.execute(&other, &json!({ "mode": "scratch" }), ok(json!({ "workspaceId": "other" }))).await.unwrap(),
        json!({ "workspaceId": "other" })
    );
}

/// ts: revision checks fail closed
/// rust-only: a case main had until v0.75.0, "revision checks and durable operation ownership fail closed"
#[test]
fn revision_checks_and_durable_operation_ownership_fail_closed() {
    assert_eq!(assert_revision("revision-2", "revision-2"), Ok(()));
    assert_eq!(assert_revision("revision-1", "revision-2"), Err(ContractCode::RevisionConflict));
    let mut operations = DurableOperationRegistry::new(&[]).unwrap();
    operations.start("operation-1", "device-1").unwrap();
    operations.start("operation-1", "device-1").unwrap();
    assert_eq!(operations.start("operation-1", "device-2"), Err(ContractCode::CapabilityDenied));
    operations.assert_owner("operation-1", "device-1").unwrap();
    assert_eq!(operations.assert_owner("operation-1", "device-2"), Err(ContractCode::CapabilityDenied));
    let restarted = DurableOperationRegistry::new(&operations.snapshot()).unwrap();
    restarted.assert_owner("operation-1", "device-1").unwrap();
    assert_eq!(restarted.assert_owner("operation-1", "device-2"), Err(ContractCode::CapabilityDenied));
}

/// rust-only: a case main had until v0.75.0, "durable operation starts enforce the live 10,000-entry bound and owner completion frees capacity"
#[test]
fn durable_operation_starts_enforce_the_live_10_000_entry_bound_and_owner_completion_frees_capacity() {
    let mut operations = DurableOperationRegistry::new(&[]).unwrap();
    for index in 0..MAX_ENTRIES {
        operations.start(&format!("operation-{index}"), &format!("device-{index}")).unwrap();
    }
    operations.start("operation-0", "device-0").unwrap();
    assert_eq!(
        operations.start("operation-over-capacity", "device-over-capacity"),
        Err(ContractCode::IdempotencyCapacity)
    );
    assert_eq!(operations.complete("operation-0", "wrong-device"), Err(ContractCode::CapabilityDenied));
    operations.assert_owner("operation-0", "device-0").unwrap();
    operations.complete("operation-0", "device-0").unwrap();
    assert_eq!(operations.assert_owner("operation-0", "device-0"), Err(ContractCode::CapabilityDenied));
    operations.start("operation-after-completion", "device-after-completion").unwrap();
    assert_eq!(operations.snapshot().len(), MAX_ENTRIES);
}

/// rust-only: a case main had until v0.75.0, "a full durable operation snapshot remains JSON-round-trip restorable"
#[test]
fn a_full_durable_operation_snapshot_remains_json_round_trip_restorable() {
    let entries: Vec<(String, String)> =
        (0..MAX_ENTRIES).map(|i| (format!("operation-{i}"), format!("device-{i}"))).collect();
    let operations = DurableOperationRegistry::new(&entries).unwrap();
    let restarted = DurableOperationRegistry::new(&operations.snapshot()).unwrap();
    restarted.assert_owner("operation-0", "device-0").unwrap();
    let last = MAX_ENTRIES - 1;
    restarted.assert_owner(&format!("operation-{last}"), &format!("device-{last}")).unwrap();
    assert_eq!(restarted.snapshot().len(), MAX_ENTRIES);
}

fn entry_snapshot(entry: Value) -> Value {
    json!({ "version": 1, "lastObservedAt": 1, "entries": [entry] })
}

fn in_flight_entry(scope_digest: &str, created_at: f64, expires_at: Value) -> Value {
    json!({
        "scopeDigest": scope_digest,
        "requestDigest": "request-1",
        "operationId": format!("op-{scope_digest}"),
        "state": "in_flight",
        "createdAt": created_at,
        "expiresAt": expires_at,
    })
}

/// ts: non-durable fulfilled results retain an unknown operation instead of becoming retryable
#[tokio::test]
async fn non_durable_fulfilled_results_retain_an_unknown_operation_instead_of_becoming_retryable() {
    // TS also builds accessors, cycles, Dates, Maps, Symbols and Proxies; none of them exist in
    // the JSON value model, whose only unrepresentable results are non-finite numbers and -0.
    let mut nested = aiden_json::Object::new();
    nested.insert("nested", Value::from(f64::NAN));
    let unsafe_results = [
        Value::from(f64::NAN),
        Value::from(f64::INFINITY),
        Value::from(f64::NEG_INFINITY),
        Value::from(-0.0),
        Value::Object(nested),
    ];
    for (index, value) in unsafe_results.into_iter().enumerate() {
        let clock = Clock::new(1_000);
        let ledger = IdempotencyLedger::new(None, clock.options(1, None)).unwrap();
        let scope = scope("/git/push", "workspace-1", &format!("key-unsafe-{index}"));
        let error = ledger.execute(&scope, &json!({ "action": "push" }), async move { Ok(value) }).await.unwrap_err();
        assert_eq!(contract(error), ContractCode::InternalError);
        let snapshot = ledger.snapshot().unwrap();
        assert_eq!(states(&snapshot)[0].0, Value::from("in_flight"));
        assert!(!snapshot.get("entries").unwrap().as_array().unwrap()[0].as_object().unwrap().contains_key("result"));
        let error = ledger
            .execute(&scope, &json!({ "action": "push" }), async { Ok(Value::from("must-not-run")) })
            .await
            .unwrap_err();
        assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    }
}

/// ts: a rejection that cannot fit the snapshot budget remains durably in flight
#[tokio::test]
async fn a_rejection_that_cannot_fit_the_snapshot_budget_remains_durably_in_flight() {
    let scope = scope("/workspaces", "registry", "key-tight-rejection-budget");
    let input = json!({ "mode": "scratch" });
    let probe = IdempotencyLedger::new(None, Clock::new(1_000).options(1, None)).unwrap();
    let (started_tx, started) = oneshot::channel();
    let (release_tx, release) = oneshot::channel::<bool>();
    let pending = tokio::spawn({
        let probe = probe.clone();
        let scope = scope.clone();
        let input = input.clone();
        async move {
            probe
                .execute_with_reference(
                    &scope,
                    &input,
                    async move {
                        started_tx.send(()).unwrap();
                        Ok(Value::from(release.await.unwrap_or(false)))
                    },
                    Some("operation-tight-budget"),
                )
                .await
        }
    });
    started.await.unwrap();
    let in_flight = probe.snapshot().unwrap();
    let in_flight_bytes = aiden_json::to_string(&in_flight).len();
    release_tx.send(true).unwrap();
    pending.await.unwrap().unwrap();

    let mut options = Clock::new(1_000).options(1, None);
    options.max_snapshot_bytes = in_flight_bytes;
    let ledger = IdempotencyLedger::new(None, options).unwrap();
    let error = ledger
        .execute_with_reference(
            &scope,
            &input,
            async { Err(ActionError::Contract(ContractCode::RevisionConflict)) },
            Some("operation-tight-budget"),
        )
        .await
        .unwrap_err();
    // It stays unknown below, so reporting a settled rejection here would be untrue.
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(aiden_json::to_string(&snapshot).len(), in_flight_bytes);
    assert_eq!(states(&snapshot), vec![(Value::from("in_flight"), Value::Null)]);
    assert_eq!(
        ledger.reconcile("operation-tight-budget", Err(ContractCode::RevisionConflict)),
        Err(ContractCode::InternalError)
    );
    assert_eq!(states(&ledger.snapshot().unwrap())[0].0, Value::from("in_flight"));
    let error = ledger.execute(&scope, &input, async { Ok(Value::from("must-not-run")) }).await.unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
}

/// ts: invalid runtime error codes are canonicalized before durable rejection storage
#[tokio::test]
async fn invalid_runtime_error_codes_are_canonicalized_before_durable_rejection_storage() {
    // TS gives an `AidenOperationContractError` a bogus `code`; Rust's contract codes are typed,
    // so the untyped path is a plain host failure, which must canonicalize the same way.
    let clock = Clock::new(1_000);
    let ledger = IdempotencyLedger::new(None, clock.options(1, None)).unwrap();
    let scope = scope("/workspaces", "registry", "key-invalid-error-code");
    let malformed = HostError::msg("not a contract failure");
    let error = ledger
        .execute(&scope, &json!({ "mode": "scratch" }), async move { Err(ActionError::Failed(malformed)) })
        .await
        .unwrap_err();
    assert!(matches!(&error, LedgerError::Action(error) if error.to_string() == "not a contract failure"));
    assert_eq!(states(&ledger.snapshot().unwrap()), vec![(Value::from("rejected"), Value::from("internal_error"))]);
}

/// ts: idempotency rejects overflow while every bounded entry is still in flight
#[tokio::test]
async fn idempotency_rejects_overflow_while_every_bounded_entry_is_still_in_flight() {
    let clock = Clock::new(1_000);
    let ledger = IdempotencyLedger::new(None, clock.options(1, Some(10))).unwrap();
    let first_scope = scope("/git/push", "workspace-1", "key-1");
    let (started_tx, started) = oneshot::channel();
    let (release_tx, release) = oneshot::channel::<Value>();
    let first = tokio::spawn({
        let ledger = ledger.clone();
        let first_scope = first_scope.clone();
        async move {
            ledger
                .execute(&first_scope, &json!({ "branch": "main" }), async move {
                    started_tx.send(()).unwrap();
                    Ok(release.await.unwrap_or(Value::Null))
                })
                .await
        }
    });
    started.await.unwrap();
    clock.set(1_100);
    let duplicates = Arc::new(AtomicUsize::new(0));
    let joined = tokio::spawn({
        let ledger = ledger.clone();
        let first_scope = first_scope.clone();
        let duplicates = duplicates.clone();
        async move {
            ledger
                .execute(&first_scope, &json!({ "branch": "main" }), async move {
                    duplicates.fetch_add(1, Ordering::SeqCst);
                    Ok(Value::from("duplicate"))
                })
                .await
        }
    });
    tokio::task::yield_now().await;
    let restarted = IdempotencyLedger::new(Some(&ledger.snapshot().unwrap()), clock.options(1, Some(10))).unwrap();
    let error = restarted
        .execute(&first_scope, &json!({ "branch": "main" }), async { Ok(Value::from("duplicate-after-restart")) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    let error = restarted
        .execute(&first_scope, &json!({ "branch": "other" }), async { Ok(Value::from("conflict-after-restart")) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyConflict);
    let second_scope = scope("/git/push", "workspace-1", "key-2");
    let error = ledger
        .execute(&second_scope, &json!({ "branch": "main" }), async { Ok(Value::from("second")) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyCapacity);
    release_tx.send(Value::from("first")).unwrap();
    assert_eq!(first.await.unwrap().unwrap(), Value::from("first"));
    assert_eq!(joined.await.unwrap().unwrap(), Value::from("first"));
    assert_eq!(duplicates.load(Ordering::SeqCst), 0);
    assert_eq!(ledger.len(), 1);
    clock.set(1_111);
    assert_eq!(ledger.len(), 0);
}

/// ts: restarted in-flight entries retain a safe operation reference until authoritative reconciliation
#[tokio::test]
async fn restarted_in_flight_entries_retain_a_safe_operation_reference_until_authoritative_reconciliation() {
    let clock = Clock::new(1_000);
    let options = || clock.options(1, Some(100));
    let scope = scope("/scheduled-tasks/task-1/run", "task-1", "raw-idempotency-secret");
    let ledger = IdempotencyLedger::new(None, options()).unwrap();
    let (started_tx, started) = oneshot::channel();
    let (release_tx, release) = oneshot::channel::<Value>();
    let pending = tokio::spawn({
        let ledger = ledger.clone();
        let scope = scope.clone();
        async move {
            ledger
                .execute_with_reference(
                    &scope,
                    &json!({ "action": "run" }),
                    async move {
                        started_tx.send(()).unwrap();
                        Ok(release.await.unwrap_or(Value::Null))
                    },
                    Some("op_run_authoritative_1"),
                )
                .await
        }
    });
    started.await.unwrap();
    let snapshot = ledger.snapshot().unwrap();
    let entry = &snapshot.get("entries").unwrap().as_array().unwrap()[0];
    assert_eq!(entry.get("operationId"), Some(&Value::from("op_run_authoritative_1")));
    assert_eq!(entry.get("expiresAt"), Some(&Value::Null));
    assert!(!aiden_json::to_string(&snapshot).contains(&scope.key));
    assert_eq!(
        ledger.reconcile("op_run_authoritative_1", Ok(json!({ "runId": "must-not-race-live-promise" }))),
        Err(ContractCode::IdempotencyInFlight)
    );

    clock.set(10_000);
    let restarted = IdempotencyLedger::new(Some(&snapshot), options()).unwrap();
    assert_eq!(restarted.len(), 1);
    let error = restarted
        .execute(&scope, &json!({ "action": "run" }), async { Ok(json!({ "runId": "duplicate" })) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    let other = OperationScope { key: "other-key".into(), ..scope.clone() };
    let error = restarted
        .execute(&other, &json!({ "action": "run" }), async { Ok(json!({ "runId": "duplicate" })) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyCapacity);

    restarted.reconcile("op_run_authoritative_1", Ok(json!({ "runId": "run-authoritative" }))).unwrap();
    assert_eq!(
        restarted
            .execute(&scope, &json!({ "action": "run" }), async { Ok(json!({ "runId": "duplicate-after-reconcile" })) })
            .await
            .unwrap(),
        json!({ "runId": "run-authoritative" })
    );
    restarted.reconcile("op_run_authoritative_1", Ok(json!({ "runId": "run-authoritative" }))).unwrap();
    assert_eq!(
        restarted.reconcile("op_run_authoritative_1", Ok(json!({ "runId": "different" }))),
        Err(ContractCode::IdempotencyConflict)
    );
    release_tx.send(json!({ "runId": "run-original" })).unwrap();
    assert_eq!(pending.await.unwrap().unwrap(), json!({ "runId": "run-original" }));
}

/// ts: restarted in-flight entries survive a clock rollback when created in the future
#[tokio::test]
async fn restarted_in_flight_entries_survive_a_clock_rollback_when_created_in_the_future() {
    let clock = Clock::new(1_000);
    let options = || clock.options(1, Some(100));
    let scope = scope("/scheduled-tasks/task-1/run", "task-1", "raw-idempotency-secret");
    let ledger = IdempotencyLedger::new(None, options()).unwrap();
    let (started_tx, started) = oneshot::channel();
    let (release_tx, release) = oneshot::channel::<Value>();
    let pending = tokio::spawn({
        let ledger = ledger.clone();
        let scope = scope.clone();
        async move {
            ledger
                .execute_with_reference(
                    &scope,
                    &json!({ "action": "run" }),
                    async move {
                        started_tx.send(()).unwrap();
                        Ok(release.await.unwrap_or(Value::Null))
                    },
                    Some("op_run_clock_rollback_1"),
                )
                .await
        }
    });
    started.await.unwrap();
    let snapshot = ledger.snapshot().unwrap();
    clock.set(500);
    let restarted = IdempotencyLedger::new(Some(&snapshot), options()).unwrap();
    assert_eq!(restarted.len(), 1);
    let error = restarted
        .execute(&scope, &json!({ "action": "run" }), async { Ok(json!({ "runId": "duplicate" })) })
        .await
        .unwrap_err();
    assert_eq!(contract(error), ContractCode::IdempotencyInFlight);
    restarted.reconcile("op_run_clock_rollback_1", Ok(json!({ "runId": "authoritative" }))).unwrap();
    assert_eq!(
        restarted
            .execute(&scope, &json!({ "action": "run" }), async { Ok(json!({ "runId": "duplicate-after-reconcile" })) })
            .await
            .unwrap(),
        json!({ "runId": "authoritative" })
    );
    release_tx.send(json!({ "runId": "run-original" })).unwrap();
    assert_eq!(pending.await.unwrap().unwrap(), json!({ "runId": "run-original" }));
}

/// ts: restart rejects malformed timestamps instead of silently reopening idempotency scopes
#[tokio::test]
async fn restart_rejects_malformed_timestamps_instead_of_silently_reopening_idempotency_scopes() {
    let clock = Clock::new(1);
    let snapshots = [
        entry_snapshot(in_flight_entry("scope-1", f64::NAN, Value::Null)),
        entry_snapshot(in_flight_entry("scope-1", f64::INFINITY, Value::Null)),
        entry_snapshot(json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "state": "fulfilled", "createdAt": 2, "expiresAt": f64::NAN, "result": "result",
        })),
        entry_snapshot(json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "state": "fulfilled", "createdAt": 2, "expiresAt": 1, "result": "result",
        })),
        json!({ "version": 1, "lastObservedAt": f64::NAN, "entries": [] }),
        json!({ "version": 1, "lastObservedAt": 1, "entries": {} }),
        json!({ "version": 2, "lastObservedAt": 1, "entries": [] }),
        entry_snapshot(json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "state": "invalid", "createdAt": 1, "expiresAt": Value::Null,
        })),
    ];
    for snapshot in snapshots {
        assert_eq!(
            IdempotencyLedger::new(Some(&snapshot), clock.options(MAX_ENTRIES, None)).err(),
            Some(ContractCode::InternalError)
        );
    }
}

/// ts: restart rejects idempotency entries with state-incompatible or non-durable terminal fields
#[tokio::test]
async fn restart_rejects_idempotency_entries_with_state_incompatible_or_non_durable_terminal_fields() {
    let clock = Clock::new(1);
    let common = |state: &str| {
        json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "createdAt": 1, "expiresAt": 2, "state": state,
        })
    };
    let with = |state: &str, extra: Value| {
        let mut entry = common(state);
        if let (Some(record), Some(extra)) = (entry.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                record.insert(key, value.clone());
            }
        }
        entry_snapshot(entry)
    };
    let malformed = [
        with("fulfilled", json!({})),
        with("fulfilled", json!({ "errorCode": "internal_error" })),
        with("rejected", json!({})),
        with("rejected", json!({ "errorCode": "internal_error", "result": "incompatible" })),
        with("in_flight", json!({ "expiresAt": Value::Null, "result": "incompatible" })),
        with("in_flight", json!({ "expiresAt": Value::Null, "errorCode": "internal_error" })),
        with("in_flight", json!({ "expiresAt": 2 })),
    ];
    for snapshot in malformed {
        assert_eq!(
            IdempotencyLedger::new(Some(&snapshot), clock.options(MAX_ENTRIES, None)).err(),
            Some(ContractCode::InternalError)
        );
    }
    for result in [Value::Null, Value::Bool(false), Value::from(0), Value::from("")] {
        let snapshot = with("fulfilled", json!({ "result": result }));
        assert!(IdempotencyLedger::new(Some(&snapshot), clock.options(MAX_ENTRIES, None)).is_ok());
    }
}

/// ts: restart enforces exact snapshot and state-specific entry allowlists
#[test]
fn restart_enforces_exact_snapshot_and_state_specific_entry_allowlists() {
    let clock = Clock::new(1);
    let valid_entry = json!({
        "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
        "createdAt": 1, "expiresAt": Value::Null, "state": "in_flight",
    });
    let mut extra_envelope = json!({ "version": 1, "lastObservedAt": 1, "entries": [] });
    extra_envelope.as_object_mut().unwrap().insert("extra", true.into());
    let mut extra_entry = valid_entry.clone();
    extra_entry.as_object_mut().unwrap().insert("extra", true.into());
    for snapshot in [extra_envelope, entry_snapshot(extra_entry)] {
        assert_eq!(
            IdempotencyLedger::new(Some(&snapshot), clock.options(MAX_ENTRIES, None)).err(),
            Some(ContractCode::InternalError)
        );
    }
    assert!(IdempotencyLedger::new(Some(&entry_snapshot(valid_entry)), clock.options(MAX_ENTRIES, None)).is_ok());
    for entry in [
        json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "createdAt": 1, "expiresAt": 2, "state": "fulfilled", "result": Value::Null,
        }),
        json!({
            "scopeDigest": "scope-1", "requestDigest": "request-1", "operationId": "op-1",
            "createdAt": 1, "expiresAt": 2, "state": "rejected", "errorCode": "internal_error",
        }),
    ] {
        assert!(IdempotencyLedger::new(Some(&entry_snapshot(entry)), clock.options(MAX_ENTRIES, None)).is_ok());
    }
}

/// ts: restart refuses to evict active idempotency entries when a snapshot exceeds capacity
#[test]
fn restart_refuses_to_evict_active_idempotency_entries_when_a_snapshot_exceeds_capacity() {
    let snapshot = json!({
        "version": 1,
        "lastObservedAt": 1_000,
        "entries": [
            in_flight_entry("scope-1", 1.0, Value::Null),
            in_flight_entry("scope-2", 1.0, Value::Null),
        ],
    });
    assert_eq!(
        IdempotencyLedger::new(Some(&snapshot), Clock::new(1_000).options(1, None)).err(),
        Some(ContractCode::IdempotencyCapacity)
    );
}

/// rust-only: a case main had until v0.75.0, "durable operation registry restores only exact bounded identities and rejects duplicate IDs"
#[test]
fn durable_operation_registry_restores_only_exact_bounded_identities_and_rejects_duplicate_ids() {
    let malformed = [
        (String::new(), "device-1".to_owned()),
        ("operation-1".to_owned(), String::new()),
        ("o".repeat(129), "device-1".to_owned()),
        ("operation-1".to_owned(), "d".repeat(129)),
    ];
    for entry in malformed {
        assert_eq!(DurableOperationRegistry::new(&[entry]).err(), Some(ContractCode::InternalError));
    }
    for duplicate in [
        [("operation-1".to_owned(), "device-1".to_owned()), ("operation-1".to_owned(), "device-1".to_owned())],
        [("operation-1".to_owned(), "device-1".to_owned()), ("operation-1".to_owned(), "device-2".to_owned())],
    ] {
        assert_eq!(DurableOperationRegistry::new(&duplicate).err(), Some(ContractCode::InternalError));
    }
    let mut valid = DurableOperationRegistry::new(&[
        ("operation-1".to_owned(), "device-1".to_owned()),
        ("operation-2".to_owned(), "device-1".to_owned()),
    ])
    .unwrap();
    valid.assert_owner("operation-1", "device-1").unwrap();
    valid.assert_owner("operation-2", "device-1").unwrap();
    assert_eq!(valid.start("", "device-1"), Err(ContractCode::InternalError));
    assert_eq!(valid.start("operation-3", ""), Err(ContractCode::InternalError));
}

/// ts: replay-safe failures reconcile their durable receipt after ledger reconstruction without another effect
#[tokio::test]
async fn replay_safe_failures_reconcile_their_durable_receipt_after_ledger_reconstruction_without_another_effect() {
    let clock = Clock::new(1_000);
    let scope = scope("/access/answer", "attempt-1", "receipt-retry-key-001");
    let receipts = Arc::new(Mutex::new(std::collections::HashMap::<String, bool>::new()));
    let publications = Arc::new(AtomicUsize::new(0));
    let readable = Arc::new(AtomicBool::new(false));
    let action = || {
        let receipts = receipts.clone();
        let publications = publications.clone();
        let readable = readable.clone();
        let resource = scope.resource_id.clone();
        async move {
            if !receipts.lock().unwrap().contains_key(&resource) {
                publications.fetch_add(1, Ordering::SeqCst);
                receipts.lock().unwrap().insert(resource.clone(), true);
            }
            if !readable.load(Ordering::SeqCst) {
                return Err(ActionError::ReplaySafeRetry(HostError::msg("receipt storage temporarily unavailable")));
            }
            Ok(json!({ "recorded": true }))
        }
    };
    let first = IdempotencyLedger::new(None, clock.options(MAX_ENTRIES, None)).unwrap();
    let error = first.execute(&scope, &json!({ "choice": "always" }), action()).await.unwrap_err();
    assert!(
        matches!(&error, LedgerError::Action(error) if error.to_string() == "receipt storage temporarily unavailable")
    );
    assert_eq!(publications.load(Ordering::SeqCst), 1);
    readable.store(true, Ordering::SeqCst);
    let restarted = IdempotencyLedger::new(Some(&first.snapshot().unwrap()), clock.options(MAX_ENTRIES, None)).unwrap();
    assert_eq!(
        restarted.execute(&scope, &json!({ "choice": "always" }), action()).await.unwrap(),
        json!({ "recorded": true })
    );
    assert_eq!(publications.load(Ordering::SeqCst), 1);
}

/// ts: plan_expired pre-effect refusals leave no rejected receipt across ledger reconstruction
#[tokio::test]
async fn plan_expired_pre_effect_refusals_leave_no_rejected_receipt_across_ledger_reconstruction() {
    let clock = Clock::new(1_000);
    let scope = scope(
        "POST /bots/{id}/plans/{planId}/respond",
        "bot:00000000-0000-4000-8000-000000000056:plan-56",
        "plan-expired-retry-56",
    );
    let input = json!({ "planId": "plan-56", "decision": "approve" });
    let first = IdempotencyLedger::new(None, clock.options(MAX_ENTRIES, None)).unwrap();
    let error = first
        .execute(&scope, &input, async {
            Err(ActionError::NotExecuted(HostError::service(
                ErrorCode::PlanExpired,
                "This plan is no longer waiting.",
                409,
            )))
        })
        .await
        .unwrap_err();
    assert!(matches!(&error, LedgerError::Action(error) if error.code() == Some(ErrorCode::PlanExpired)));
    assert_eq!(first.snapshot().unwrap().get("entries").unwrap().as_array().unwrap().len(), 0);
    let restored = IdempotencyLedger::new(Some(&first.snapshot().unwrap()), clock.options(MAX_ENTRIES, None)).unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let approve = || {
        let effects = effects.clone();
        async move {
            effects.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "planId": "plan-56", "status": "active" }))
        }
    };
    assert_eq!(
        restored.execute(&scope, &input, approve()).await.unwrap(),
        json!({ "planId": "plan-56", "status": "active" })
    );
    restored.execute(&scope, &input, approve()).await.unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert_eq!(states(&restored.snapshot().unwrap())[0].0, Value::from("fulfilled"));
}
