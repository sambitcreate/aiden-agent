//! port-of: main/services/aiden-remote-operation-contract.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use aiden_json::{Value, json};
use aiden_remote_host::operations::{
    ActionError, ContractCode, DurableOperationRegistry, IdempotencyLedger, LedgerError, LedgerOptions, MAX_ENTRIES,
    MAX_JSON_ARRAY_LENGTH, MAX_JSON_DEPTH, MAX_JSON_KEYS, MAX_JSON_NODES, MAX_JSON_STRING_LENGTH, MAX_RESULT_BYTES,
    MAX_SNAPSHOT_BYTES, OperationScope, assert_revision,
};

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

/// ts: revision checks and durable operation ownership fail closed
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

/// ts: durable operation starts enforce the live 10,000-entry bound and owner completion frees capacity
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

/// ts: a full durable operation snapshot remains JSON-round-trip restorable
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
