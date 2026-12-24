//! port-of: main/services/pi-runtime-effect-store.test.ts

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::effects::{
    CommitHook, EFFECTS_DB_FILE, Effect, EffectDatabase, EffectError, EffectOwner, EffectState, EffectStore,
    EffectStoreOptions, LEGACY_EFFECTS_FILE, Lane, MAX_STORE_BYTES, Operation, OperationState, PrepareEffect, Replay,
    StartOperation, StartupHook, digest_arguments, parse_database, parse_effect, parse_owner, snapshot_arguments,
    terminal_digest,
};
use aiden_agent_runtime::session::{SessionPort, record_effect_recovery_boundary};
use aiden_agent_testkit::{memory_session, message_text};
use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_pi_ai::{AssistantMessage, Content, StopReason, Usage};

fn operation(operation_id: &str, chat_id: &str) -> StartOperation {
    StartOperation {
        operation_id: operation_id.to_owned(),
        run_id: format!("run-{operation_id}"),
        session_id: format!("session-{chat_id}"),
        chat_id: chat_id.to_owned(),
        lane: Lane::Foreground,
        contribution_revision: 0,
    }
}

fn effect(owner: &StartOperation, effect_id: &str) -> PrepareEffect {
    PrepareEffect {
        operation: owner.clone(),
        effect_id: effect_id.to_owned(),
        turn_id: format!("turn-{effect_id}"),
        tool_call_id: format!("call-{effect_id}"),
        tool_name: "read".to_owned(),
        replay: Replay::Never,
        arguments: json!({ "path": "/tmp/example", "nested": [true, 2] }),
    }
}

fn effect_owner(input: &PrepareEffect) -> EffectOwner {
    EffectOwner {
        effect_id: input.effect_id.clone(),
        operation_id: input.operation.operation_id.clone(),
        run_id: input.operation.run_id.clone(),
        chat_id: input.operation.chat_id.clone(),
    }
}

fn record(owner: &PrepareEffect) -> EffectOwner {
    effect_owner(owner)
}

fn make_store(directory: &Path) -> EffectStore {
    EffectStore::new(directory, Arc::new(FakeClock::new(1_000)))
}

fn make_store_at(directory: &Path, start_at: i64) -> EffectStore {
    EffectStore::new(directory, Arc::new(FakeClock::new(start_at)))
}

fn store_failing_commits(directory: &Path, start_at: i64, before_commit: CommitHook) -> EffectStore {
    let options = EffectStoreOptions { before_commit: Some(before_commit), ..EffectStoreOptions::default() };
    EffectStore::with_options(directory, Arc::new(FakeClock::new(start_at)), options)
}

/// A commit hook that fails with `text` while the returned flag is set.
fn failing_while_set(text: &'static str) -> (Arc<AtomicBool>, CommitHook) {
    let fail = Arc::new(AtomicBool::new(false));
    let armed = fail.clone();
    let hook: CommitHook =
        Arc::new(move |_| if armed.load(Ordering::SeqCst) { Err(EffectError::Store(text.to_owned())) } else { Ok(()) });
    (fail, hook)
}

/// The document the older JSON journal holds.
fn document(database: &EffectDatabase) -> String {
    format!("{}\n", aiden_json::to_string_pretty(&aiden_json::to_value(database).unwrap()))
}

fn message(error: EffectError) -> String {
    error.to_string()
}

fn with_key(value: &Value, key: &str, next: Value) -> Value {
    let mut object = value.as_object().cloned().expect("object");
    object.insert(key, next);
    Value::Object(object)
}

fn without_key(value: &Value, key: &str) -> Value {
    let mut object = value.as_object().cloned().expect("object");
    object.remove(key);
    Value::Object(object)
}

fn assistant(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![Content::text(text)],
        api: "openai-completions".to_owned(),
        provider: "test".to_owned(),
        model: "test".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    })
}

fn texts(messages: &[AgentMessage]) -> Vec<String> {
    messages.iter().map(message_text).collect()
}

/// ts: replay metadata is closed and defaults every non-safe declaration to never
#[test]
fn replay_metadata_is_closed_and_defaults_every_non_safe_declaration_to_never() {
    assert_eq!(Replay::from_declaration(None), Replay::Never);
    assert_eq!(Replay::from_declaration(Some("never")), Replay::Never);
    assert_eq!(Replay::from_declaration(Some("later")), Replay::Never);
    assert_eq!(Replay::from_declaration(Some("safe")), Replay::Safe);
}

/// ts: argument snapshots are canonical, bounded, and reject hostile non-JSON input
#[test]
fn argument_snapshots_are_canonical_bounded_and_reject_hostile_non_json_input() {
    let (_, left_canonical, left_digest) = snapshot_arguments(&json!({ "z": 1, "a": { "y": 2, "x": 3 } })).unwrap();
    let (_, _, right_digest) = snapshot_arguments(&json!({ "a": { "x": 3, "y": 2 }, "z": 1 })).unwrap();
    assert_eq!(left_canonical, r#"{"a":{"x":3,"y":2},"z":1}"#);
    assert_eq!(left_digest, right_digest);

    let reserved: Value = aiden_json::parse(r#"{"__proto__":{"sentinel":"retained"}}"#).unwrap();
    let (_, reserved_canonical, reserved_digest) = snapshot_arguments(&reserved).unwrap();
    assert_eq!(reserved_canonical, r#"{"__proto__":{"sentinel":"retained"}}"#);
    assert_ne!(reserved_digest, snapshot_arguments(&json!({})).unwrap().2);
    assert_ne!(digest_arguments(&reserved).unwrap(), digest_arguments(&json!({})).unwrap());
    // Accessors, proxies, cycles, sparse arrays, lone surrogates and non-finite numbers cannot
    // be represented in a parsed JSON value; the remaining bound is the durable size limit.
    let error = snapshot_arguments(&json!("x".repeat(65 * 1024))).unwrap_err();
    assert!(error.0.contains("durable replay limit"));
}

/// ts: strict parsers enforce exact schemas and replay argument invariants
#[test]
fn strict_parsers_enforce_exact_schemas_and_replay_argument_invariants() {
    let argument = snapshot_arguments(&json!({ "value": 1 })).unwrap();
    let base = json!({
        "version": 1,
        "effectId": "effect",
        "operationId": "operation",
        "runId": "run",
        "sessionId": "session",
        "chatId": "chat",
        "lane": "child",
        "turnId": "turn",
        "toolCallId": "call",
        "toolName": "read",
        "replay": "safe",
        "state": "prepared",
        "argumentDigest": argument.2,
        "arguments": argument.0,
        "preparedAt": 1,
        "updatedAt": 1,
    });
    let parsed = parse_effect(&base).expect("the base effect parses");
    assert_eq!(aiden_json::to_value(&parsed).unwrap(), base);
    assert_eq!(parse_effect(&with_key(&base, "extra", Value::Bool(true))), None);
    assert_eq!(parse_effect(&without_key(&base, "arguments")), None);
    assert_eq!(parse_effect(&with_key(&base, "argumentDigest", json!("0".repeat(64)))), None);
    assert_eq!(parse_effect(&with_key(&base, "replay", json!("never"))), None);
    assert_eq!(parse_effect(&with_key(&base, "state", json!("completed"))), None);
    assert_eq!(
        parse_owner(&json!({
            "effectId": "effect",
            "operationId": "operation",
            "runId": "run",
            "chatId": "chat",
            "extra": true,
        })),
        None
    );
}

/// ts: restart recovery installs one durable no-repeat boundary before releasing evidence
#[tokio::test(start_paused = true)]
async fn restart_recovery_installs_one_durable_no_repeat_boundary_before_releasing_evidence() {
    let directory = tempfile::tempdir().unwrap();
    let effect_root = directory.path().join("effects");
    let first = make_store(&effect_root);
    first.initialize().unwrap();
    let never_operation = operation("operation-never", "chat-recovery");
    first.start_operation(&never_operation).unwrap();
    let never_effect = PrepareEffect {
        tool_name: "write_file".to_owned(),
        replay: Replay::Never,
        arguments: json!({ "path": "/private/workspace/file", "content": "PRIVATE_ARGUMENT" }),
        ..effect(&never_operation, "effect-never")
    };
    first.prepare_effect(&never_effect).unwrap();
    first.mark_dispatch_started(&record(&never_effect)).unwrap();

    let safe_operation = operation("operation-safe", "chat-recovery");
    first.start_operation(&safe_operation).unwrap();
    let safe_effect = PrepareEffect {
        tool_name: "read_file".to_owned(),
        replay: Replay::Safe,
        ..effect(&safe_operation, "effect-safe")
    };
    first.prepare_effect(&safe_effect).unwrap();
    first.mark_dispatch_started(&record(&safe_effect)).unwrap();
    first.finish_effect(&record(&safe_effect), EffectState::Completed, &terminal_digest("read complete")).unwrap();
    first.finish_operation(&safe_operation.operation_id, OperationState::Completed).unwrap();

    let restarted = make_store_at(&effect_root, 2_000);
    restarted.initialize().unwrap();
    let pending = restarted.effects_needing_recovery("chat-recovery").unwrap();
    let mut pending_ids: Vec<&str> = pending.iter().map(|effect| effect.effect_id.as_str()).collect();
    pending_ids.sort_unstable();
    assert_eq!(pending_ids, ["effect-never", "effect-safe"]);

    let session = memory_session("chat-recovery");
    session.append_message(&AgentMessage::user_text("older request", 1.0)).await.unwrap();
    session.append_message(&assistant("older answer", 2.0)).await.unwrap();
    record_effect_recovery_boundary(session.as_ref(), &pending, None, 3.0).await.unwrap();
    let owners: Vec<EffectOwner> = pending.iter().map(EffectOwner::from).collect();
    restarted.mark_recovery_recorded(&owners).unwrap();
    record_effect_recovery_boundary(session.as_ref(), &pending, None, 4.0).await.unwrap();
    session.append_message(&AgentMessage::user_text("current request", 3.0)).await.unwrap();

    let context = session.build_context().await.unwrap();
    assert_eq!(context.messages.len(), 4);
    let roles: Vec<&str> = context.messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, ["user", "assistant", "assistant", "user"]);
    let boundary = &context.messages[2];
    assert_eq!(boundary.role(), "assistant");
    let serialized = aiden_json::to_string(&boundary.to_json());
    assert!(serialized.contains("Do not repeat"));
    assert!(!serialized.contains("PRIVATE_ARGUMENT"));
    assert!(!serialized.contains("private/workspace"));
    assert_eq!(restarted.effects_needing_recovery("chat-recovery").unwrap().len(), 0);
    let recovered_effects = restarted.effects_by_chat("chat-recovery").unwrap();
    assert!(recovered_effects.iter().all(|effect| effect.recovery_recorded_at.is_some()));

    let committed_operation = operation("operation-committed", "chat-recovery");
    restarted.start_operation(&committed_operation).unwrap();
    let committed_effect = PrepareEffect {
        tool_name: "write_file".to_owned(),
        replay: Replay::Never,
        ..effect(&committed_operation, "effect-committed")
    };
    restarted.prepare_effect(&committed_effect).unwrap();
    restarted.mark_dispatch_started(&record(&committed_effect)).unwrap();
    restarted
        .finish_effect(&record(&committed_effect), EffectState::Completed, &terminal_digest("write complete"))
        .unwrap();
    restarted.finish_operation(&committed_operation.operation_id, OperationState::Completed).unwrap();
    restarted.acknowledge_chat_effects_durable("chat-recovery", None).unwrap();
    assert_eq!(restarted.effects_needing_recovery("chat-recovery").unwrap().len(), 0);

    let child_operation = StartOperation { lane: Lane::Child, ..operation("operation-child", "chat-recovery") };
    restarted.start_operation(&child_operation).unwrap();
    let child_effect = PrepareEffect {
        tool_name: "write_file".to_owned(),
        replay: Replay::Never,
        ..effect(&child_operation, "effect-child")
    };
    restarted.prepare_effect(&child_effect).unwrap();
    restarted.mark_dispatch_started(&record(&child_effect)).unwrap();
    restarted
        .finish_effect(&record(&child_effect), EffectState::Completed, &terminal_digest("child write complete"))
        .unwrap();
    restarted.finish_operation(&child_operation.operation_id, OperationState::Completed).unwrap();
    restarted.acknowledge_chat_effects_durable("chat-recovery", None).unwrap();
    let child_pending: Vec<String> = restarted
        .effects_needing_recovery("chat-recovery")
        .unwrap()
        .into_iter()
        .map(|effect| effect.effect_id)
        .collect();
    assert_eq!(child_pending, ["effect-child"]);

    let child_restart = make_store_at(&effect_root, 3_000);
    child_restart.initialize().unwrap();
    let child_pending = child_restart.effects_needing_recovery("chat-recovery").unwrap();
    assert_eq!(child_pending.iter().map(|effect| effect.effect_id.as_str()).collect::<Vec<_>>(), ["effect-child"]);
    record_effect_recovery_boundary(session.as_ref(), &child_pending, None, 5.0).await.unwrap();
    let owners: Vec<EffectOwner> = child_pending.iter().map(EffectOwner::from).collect();
    child_restart.mark_recovery_recorded(&owners).unwrap();
    let recovered_context = session.build_context().await.unwrap();
    let child_boundary = recovered_context.messages.last().unwrap();
    assert_eq!(child_boundary.role(), "assistant");
    assert!(texts(std::slice::from_ref(child_boundary))[0].contains("write_file"));
    assert_eq!(child_restart.effects_needing_recovery("chat-recovery").unwrap().len(), 0);
}

/// ts: prepare, dispatch, and terminal writes are durable, minimal, and idempotent
#[test]
fn prepare_dispatch_and_terminal_writes_are_durable_minimal_and_idempotent() {
    let directory = tempfile::tempdir().unwrap();
    let store = make_store(directory.path());
    assert!(
        message(store.start_operation(&operation("operation-1", "chat-1")).unwrap_err()).contains("not initialized")
    );
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    let started = store.start_operation(&operation_input).unwrap();
    assert_eq!(store.start_operation(&operation_input).unwrap(), started);

    let input = effect(&operation_input, "effect-1");
    let prepared = store.prepare_effect(&input).unwrap();
    assert_eq!(prepared.replay, Replay::Never);
    assert_eq!(prepared.arguments, None);
    assert!(aiden_agent_runtime::effects::is_hex_digest(&prepared.argument_digest));
    assert_eq!(store.prepare_effect(&input).unwrap(), prepared);

    let dispatching = store.mark_dispatch_started(&effect_owner(&input)).unwrap();
    assert_eq!(dispatching.state, EffectState::DispatchStarted);
    assert_eq!(store.mark_dispatch_started(&effect_owner(&input)).unwrap(), dispatching);
    assert_eq!(store.prepare_effect(&input).unwrap(), dispatching);

    let digest = terminal_digest("tool-result");
    // `Promise.all` of two identical terminal writes: both settle to the same record.
    let (completed, concurrent_duplicate) = std::thread::scope(|scope| {
        let one = scope.spawn(|| store.finish_effect(&effect_owner(&input), EffectState::Completed, &digest));
        let two = scope.spawn(|| store.finish_effect(&effect_owner(&input), EffectState::Completed, &digest));
        (one.join().unwrap().unwrap(), two.join().unwrap().unwrap())
    });
    assert_eq!(completed.state, EffectState::Completed);
    assert_eq!(concurrent_duplicate, completed);
    let duplicate = store.finish_effect(&effect_owner(&input), EffectState::Completed, &digest).unwrap();
    assert_eq!(duplicate, completed);
    let conflict =
        store.finish_effect(&effect_owner(&input), EffectState::RemoteError, &terminal_digest("conflict")).unwrap_err();
    assert!(message(conflict).contains("not dispatch-started"));
    assert_eq!(
        store.effect_for_owner(&effect_owner(&input)).unwrap().map(|effect| effect.state),
        Some(EffectState::Completed)
    );
    let finished = store.finish_operation(&operation_input.operation_id, OperationState::Completed).unwrap();
    assert_eq!(finished.state, OperationState::Completed);
    // Verification receipts (`store.verification`) are a later milestone; the lifecycle is not.
    assert_eq!(store.finish_operation(&operation_input.operation_id, OperationState::Completed).unwrap(), finished);

    let path = directory.path().join(EFFECTS_DB_FILE);
    let disk = rusqlite::Connection::open(&path).unwrap();
    let kept: Option<String> = disk
        .query_row("SELECT arguments_json FROM effects WHERE effect_id = 'effect-1'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // Profile compatibility: every record of the TS store's own older document is taken over.
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/agent/runtime/effects/store.json");
    let fixture: Value = aiden_json::parse(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    let store_file = fixture.get("storeFile").and_then(Value::as_str).expect("storeFile");
    let ts_document: Value = aiden_json::parse(store_file).unwrap();
    let expected = parse_database(&ts_document).expect("the TS document parses");
    let ts_directory = tempfile::tempdir().unwrap();
    std::fs::write(ts_directory.path().join(LEGACY_EFFECTS_FILE), store_file).unwrap();
    let ts_store = make_store(ts_directory.path());
    ts_store.initialize().unwrap();
    assert_eq!(ts_store.database().unwrap(), expected);
}

/// ts: never-replay effects accept large arguments without retaining them
#[test]
fn never_replay_effects_accept_large_arguments_without_retaining_them() {
    let directory = tempfile::tempdir().unwrap();
    let store = make_store(directory.path());
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    store.start_operation(&operation_input).unwrap();
    let input = PrepareEffect {
        replay: Replay::Never,
        tool_name: "write_file".to_owned(),
        arguments: json!({ "path": "large.txt", "content": "x".repeat(70 * 1024) }),
        ..effect(&operation_input, "large-never")
    };
    let prepared = store.prepare_effect(&input).unwrap();
    assert_eq!(prepared.arguments, None);
    assert!(aiden_agent_runtime::effects::is_hex_digest(&prepared.argument_digest));
}

/// ts: identity reuse, ownership mismatch, and invalid transitions fail closed
#[test]
fn identity_reuse_ownership_mismatch_and_invalid_transitions_fail_closed() {
    let directory = tempfile::tempdir().unwrap();
    let store = make_store(directory.path());
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    store.start_operation(&operation_input).unwrap();
    let reused = StartOperation { run_id: "different".to_owned(), ..operation_input.clone() };
    assert!(message(store.start_operation(&reused).unwrap_err()).contains("identity was reused"));
    let input = effect(&operation_input, "effect-1");
    store.prepare_effect(&input).unwrap();
    let changed = PrepareEffect { arguments: json!({ "different": true }), ..input.clone() };
    assert!(message(store.prepare_effect(&changed).unwrap_err()).contains("identity was reused"));
    store
        .prepare_effect(&PrepareEffect {
            effect_id: "different-effect".to_owned(),
            turn_id: "later-turn".to_owned(),
            ..input.clone()
        })
        .unwrap();
    let same_turn = PrepareEffect { effect_id: "same-turn-effect".to_owned(), ..input.clone() };
    assert!(message(store.prepare_effect(&same_turn).unwrap_err()).contains("tool-call identity was reused"));
    let wrong_run = EffectOwner { run_id: "wrong-run".to_owned(), ..effect_owner(&input) };
    assert!(message(store.mark_dispatch_started(&wrong_run).unwrap_err()).contains("ownership mismatch"));
    assert!(
        message(store.finish_operation(&operation_input.operation_id, OperationState::Completed).unwrap_err())
            .contains("unsettled effect")
    );
    let cancelled = store.cancel_before_dispatch(&effect_owner(&input)).unwrap();
    assert_eq!(cancelled.state, EffectState::CancelledBeforeDispatch);
    assert_eq!(store.cancel_before_dispatch(&effect_owner(&input)).unwrap(), cancelled);
    let impossible =
        store.finish_effect(&effect_owner(&input), EffectState::Completed, &terminal_digest("impossible")).unwrap_err();
    assert!(message(impossible).contains("not dispatch-started"));
}

/// ts: byte pressure prunes terminal history before it can block a new run
#[test]
fn byte_pressure_prunes_terminal_history_before_it_can_block_a_new_run() {
    let directory = tempfile::tempdir().unwrap();
    let mut operations: Vec<Operation> = Vec::new();
    let mut effects: Vec<Effect> = Vec::new();
    let mut index: i64 = 0;
    loop {
        let operation_id = format!("operation-{index}");
        let run_id = format!("run-{index}");
        let chat_id = format!("chat-{index}");
        let argument = snapshot_arguments(&json!({ "value": "x".repeat(60 * 1024) })).unwrap();
        operations.push(Operation {
            version: 1,
            operation_id,
            run_id,
            session_id: format!("session-{index}"),
            chat_id,
            lane: Lane::Foreground,
            contribution_revision: 0,
            state: OperationState::Completed,
            started_at: index as f64 + 1.0,
            updated_at: index as f64 + 1.0,
        });
        effects.push(Effect {
            version: 1,
            effect_id: format!("effect-{index}"),
            operation_id: format!("operation-{index}"),
            run_id: format!("run-{index}"),
            session_id: format!("session-{index}"),
            chat_id: format!("chat-{index}"),
            lane: Lane::Foreground,
            turn_id: format!("turn-{index}"),
            tool_call_id: format!("call-{index}"),
            tool_name: "read_file".to_owned(),
            replay: Replay::Safe,
            state: EffectState::Completed,
            argument_digest: argument.2.clone(),
            arguments: Some(argument.0.clone()),
            prepared_at: index as f64 + 1.0,
            updated_at: index as f64 + 1.0,
            terminal_digest: Some(terminal_digest("completed")),
            recovery_recorded_at: Some(index as f64 + 1.0),
        });
        let candidate =
            EffectDatabase { version: 1, revision: 1, operations: operations.clone(), effects: effects.clone() };
        if document(&candidate).len() > MAX_STORE_BYTES as usize - 32 * 1024 {
            operations.pop();
            effects.pop();
            break;
        }
        index += 1;
    }
    let seeded = EffectDatabase { version: 1, revision: 1, operations, effects };
    assert!(parse_database(&aiden_json::to_value(&seeded).unwrap()).is_some());
    std::fs::write(directory.path().join(LEGACY_EFFECTS_FILE), document(&seeded)).unwrap();
    let first_chat = seeded.operations[0].chat_id.clone();

    let store = make_store_at(directory.path(), 10_000);
    store.initialize().unwrap();
    store.start_operation(&operation("new-operation", "new-chat")).unwrap();
    assert_eq!(store.operations_by_chat("new-chat").unwrap().len(), 1);
    assert_eq!(
        store.operations_by_chat(&first_chat).unwrap().len(),
        0,
        "oldest terminal history should be pruned under byte pressure"
    );
}

/// ts: startup reconciliation distinguishes prepared, never-replay, and safe effects
#[test]
fn startup_reconciliation_distinguishes_prepared_never_replay_and_safe_effects() {
    let directory = tempfile::tempdir().unwrap();
    let first = make_store_at(directory.path(), 10);
    first.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    first.start_operation(&operation_input).unwrap();

    let prepared_input = effect(&operation_input, "prepared");
    first.prepare_effect(&prepared_input).unwrap();
    let never_input = effect(&operation_input, "never");
    first.prepare_effect(&never_input).unwrap();
    first.mark_dispatch_started(&effect_owner(&never_input)).unwrap();
    let safe_input = PrepareEffect {
        replay: Replay::Safe,
        arguments: json!({ "exact": ["bounded", 1] }),
        ..effect(&operation_input, "safe")
    };
    first.prepare_effect(&safe_input).unwrap();
    first.mark_dispatch_started(&effect_owner(&safe_input)).unwrap();

    let restarted = make_store_at(directory.path(), 1_000);
    restarted.initialize().unwrap();
    let effects: std::collections::BTreeMap<String, Effect> =
        restarted.effects_by_chat("chat-1").unwrap().into_iter().map(|e| (e.effect_id.clone(), e)).collect();
    assert_eq!(effects["prepared"].state, EffectState::CancelledBeforeDispatch);
    assert_eq!(effects["never"].state, EffectState::Unknown);
    assert_eq!(effects["never"].arguments, None);
    assert_eq!(effects["safe"].state, EffectState::Interrupted);
    assert_eq!(effects["safe"].arguments, Some(json!({ "exact": ["bounded", 1] })));
    assert_eq!(restarted.operations_by_chat("chat-1").unwrap()[0].state, OperationState::Interrupted);
}

/// ts: a terminal persistence failure exposes local unknown evidence and restart preserves uncertainty
#[test]
fn a_terminal_persistence_failure_exposes_local_unknown_evidence_and_restart_preserves_uncertainty() {
    let directory = tempfile::tempdir().unwrap();
    let (fail_writes, hook) = failing_while_set("simulated terminal write failure");
    let store = store_failing_commits(directory.path(), 1, hook);
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    store.start_operation(&operation_input).unwrap();
    let input = effect(&operation_input, "effect-1");
    store.prepare_effect(&input).unwrap();
    store.mark_dispatch_started(&effect_owner(&input)).unwrap();
    fail_writes.store(true, Ordering::SeqCst);
    let error =
        store.finish_effect(&effect_owner(&input), EffectState::Completed, &terminal_digest("result")).unwrap_err();
    assert!(message(error).contains("simulated terminal write failure"));
    assert_eq!(store.effect_for_owner(&effect_owner(&input)).unwrap().unwrap().state, EffectState::Unknown);
    let states: Vec<EffectState> =
        store.effects_needing_recovery("chat-1").unwrap().iter().map(|effect| effect.state).collect();
    assert_eq!(states, [EffectState::Unknown]);

    fail_writes.store(false, Ordering::SeqCst);
    let recovered = store.mark_recovery_recorded(&[effect_owner(&input)]).unwrap().remove(0);
    assert_eq!(recovered.state, EffectState::Unknown);
    assert!(recovered.recovery_recorded_at.is_some());

    let restarted = make_store_at(directory.path(), 100);
    restarted.initialize().unwrap();
    let restored = restarted.effect_for_owner(&effect_owner(&input)).unwrap().unwrap();
    assert_eq!(restored.state, EffectState::Unknown);
    assert!(restored.recovery_recorded_at.is_some());
}

/// ts: same-process local unknown evidence does not block explicit chat deletion
#[test]
fn same_process_local_unknown_evidence_does_not_block_explicit_chat_deletion() {
    let directory = tempfile::tempdir().unwrap();
    let (fail_writes, hook) = failing_while_set("simulated terminal write failure");
    let store = store_failing_commits(directory.path(), 1_000, hook);
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    let input = effect(&operation_input, "effect-1");
    store.start_operation(&operation_input).unwrap();
    store.prepare_effect(&input).unwrap();
    store.mark_dispatch_started(&effect_owner(&input)).unwrap();
    fail_writes.store(true, Ordering::SeqCst);
    let error =
        store.finish_effect(&effect_owner(&input), EffectState::Completed, &terminal_digest("result")).unwrap_err();
    assert!(message(error).contains("simulated terminal write failure"));
    fail_writes.store(false, Ordering::SeqCst);
    store.delete_chat("chat-1").unwrap();
    assert!(store.effects_by_chat("chat-1").unwrap().is_empty());
    assert!(store.operations_by_chat("chat-1").unwrap().is_empty());
}

/// ts: unknown effects are never evicted under pressure but explicit chat deletion removes them
#[test]
fn unknown_effects_are_never_evicted_under_pressure_but_explicit_chat_deletion_removes_them() {
    let directory = tempfile::tempdir().unwrap();
    let argument_digest = snapshot_arguments(&json!({ "value": 1 })).unwrap().2;
    let mut operations = Vec::new();
    let mut effects = Vec::new();
    for index in 0..aiden_agent_runtime::effects::MAX_OPERATIONS {
        let operation_id = format!("operation-{index}");
        let run_id = format!("run-{index}");
        let chat_id = format!("chat-{index}");
        operations.push(Operation {
            version: 1,
            operation_id: operation_id.clone(),
            run_id: run_id.clone(),
            session_id: format!("session-{index}"),
            chat_id: chat_id.clone(),
            lane: Lane::Child,
            contribution_revision: index as u64,
            state: OperationState::Interrupted,
            started_at: 1.0,
            updated_at: 2.0,
        });
        effects.push(Effect {
            version: 1,
            effect_id: format!("effect-{index}"),
            operation_id,
            run_id,
            session_id: format!("session-{index}"),
            chat_id,
            lane: Lane::Child,
            turn_id: format!("turn-{index}"),
            tool_call_id: format!("call-{index}"),
            tool_name: "write".to_owned(),
            replay: Replay::Never,
            state: EffectState::Unknown,
            argument_digest: argument_digest.clone(),
            arguments: None,
            prepared_at: 1.0,
            updated_at: 2.0,
            terminal_digest: Some(terminal_digest(&format!("unknown-{index}"))),
            recovery_recorded_at: None,
        });
    }
    let database = EffectDatabase { version: 1, revision: 1, operations, effects };
    assert!(parse_database(&aiden_json::to_value(&database).unwrap()).is_some());
    std::fs::write(
        directory.path().join(LEGACY_EFFECTS_FILE),
        aiden_json::to_string(&aiden_json::to_value(&database).unwrap()),
    )
    .unwrap();

    let store = make_store_at(directory.path(), 10);
    store.initialize().unwrap();
    let error = store.start_operation(&operation("overflow", "overflow-chat")).unwrap_err();
    assert!(message(error).contains("history is at capacity"));
    assert_eq!(store.effects_by_chat("chat-0").unwrap()[0].state, EffectState::Unknown);
    store.delete_chat("chat-0").unwrap();
    assert!(store.effects_by_chat("chat-0").unwrap().is_empty());
    assert!(store.operations_by_chat("chat-0").unwrap().is_empty());
    store.start_operation(&operation("replacement", "replacement-chat")).unwrap();
}

/// ts: chat deletion rejects live work and then explicitly deletes terminal unknown records
#[test]
fn chat_deletion_rejects_live_work_and_then_explicitly_deletes_terminal_unknown_records() {
    let directory = tempfile::tempdir().unwrap();
    let store = make_store(directory.path());
    store.initialize().unwrap();
    let operation_input = operation("operation-1", "chat-1");
    store.start_operation(&operation_input).unwrap();
    let input = effect(&operation_input, "effect-1");
    store.prepare_effect(&input).unwrap();
    store.mark_dispatch_started(&effect_owner(&input)).unwrap();
    let error = store.delete_chat("chat-1").unwrap_err();
    assert!(message(error).contains("active durable effects"));
    store.finish_effect(&effect_owner(&input), EffectState::Unknown, &terminal_digest("host-lost-result")).unwrap();
    store.finish_operation(&operation_input.operation_id, OperationState::Interrupted).unwrap();
    store.delete_chat("chat-1").unwrap();
    assert!(store.effects_by_chat("chat-1").unwrap().is_empty());
    assert!(store.operations_by_chat("chat-1").unwrap().is_empty());
}

/// ts: startup reconciliation removes orphan effect history but retains visible chats
#[test]
fn startup_reconciliation_removes_orphan_effect_history_but_retains_visible_chats() {
    let directory = tempfile::tempdir().unwrap();
    let store = make_store(directory.path());
    store.initialize().unwrap();
    for (operation_id, chat_id) in [("kept-operation", "kept-chat"), ("orphan-operation", "orphan-chat")] {
        let input = operation(operation_id, chat_id);
        store.start_operation(&input).unwrap();
        store.finish_operation(operation_id, OperationState::Completed).unwrap();
    }
    let mut valid = BTreeSet::new();
    valid.insert("kept-chat".to_owned());
    store.reconcile_chats(&valid).unwrap();
    assert_eq!(store.operations_by_chat("kept-chat").unwrap().len(), 1);
    assert!(store.operations_by_chat("orphan-chat").unwrap().is_empty());
}

/// ts: corrupt and unsupported stores are rejected without overwriting their bytes
#[test]
fn corrupt_and_unsupported_stores_are_rejected_without_overwriting_their_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let filename = directory.path().join(LEGACY_EFFECTS_FILE);
    let corrupt = "{not-json";
    std::fs::write(&filename, corrupt).unwrap();
    let error = make_store(directory.path()).initialize().unwrap_err();
    assert!(message(error).contains("unreadable"));
    assert_eq!(std::fs::read_to_string(&filename).unwrap(), corrupt);

    std::fs::remove_file(&filename).unwrap();
    let unsupported = aiden_json::to_string(&json!({
        "version": 2,
        "revision": 0,
        "operations": [],
        "effects": [],
    }));
    std::fs::write(&filename, &unsupported).unwrap();
    let error = make_store(directory.path()).initialize().unwrap_err();
    assert!(message(error).contains("unsupported shape"));
    assert_eq!(std::fs::read_to_string(&filename).unwrap(), unsupported);
}

/// A channel-free gate: one side enters and blocks, the other releases it.
struct Gate {
    state: Mutex<(bool, bool)>,
    wake: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self { state: Mutex::new((false, false)), wake: Condvar::new() }
    }

    fn enter(&self) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 = true;
        self.wake.notify_all();
        while !state.1 {
            state = self.wake.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn wait_entered(&self) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.0 {
            state = self.wake.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.1 = true;
        self.wake.notify_all();
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    // Yield instead of sleeping: tests never wait on wall-clock time (clippy disallowed_methods).
    for _ in 0..200_000 {
        if condition() {
            return;
        }
        std::thread::yield_now();
    }
    panic!("condition was not reached");
}

/// ts: concurrent startup callers share recovery and cannot interrupt newly admitted work
#[test]
fn concurrent_startup_callers_share_recovery_and_cannot_interrupt_newly_admitted_work() {
    let directory = tempfile::tempdir().unwrap();
    let first = make_store(directory.path());
    first.initialize().unwrap();
    let old = operation("old", "chat-old");
    first.start_operation(&old).unwrap();
    let sent = PrepareEffect { tool_name: "write_file".to_owned(), replay: Replay::Never, ..effect(&old, "sent") };
    first.prepare_effect(&sent).unwrap();
    first.mark_dispatch_started(&effect_owner(&sent)).unwrap();

    let gate = Arc::new(Gate::new());
    let hook: CommitHook = {
        let gate = gate.clone();
        let first_write = AtomicBool::new(true);
        Arc::new(move |_| {
            if first_write.swap(false, Ordering::SeqCst) {
                gate.enter();
            }
            Ok(())
        })
    };
    let restarted = Arc::new(store_failing_commits(directory.path(), 1_000, hook));
    let initial = {
        let restarted = restarted.clone();
        std::thread::spawn(move || restarted.initialize())
    };
    gate.wait_entered();
    let concurrent = {
        let restarted = restarted.clone();
        std::thread::spawn(move || restarted.initialize())
    };
    wait_until(|| restarted.waiting_startup_callers() == 1);
    gate.release();
    initial.join().unwrap().unwrap();
    let fresh = operation("fresh", "chat-fresh");
    restarted.start_operation(&fresh).unwrap();
    let fresh_effect = effect(&fresh, "fresh-effect");
    restarted.prepare_effect(&fresh_effect).unwrap();
    restarted.mark_dispatch_started(&effect_owner(&fresh_effect)).unwrap();
    concurrent.join().unwrap().unwrap();
    // A third caller after recovery must not sweep admitted work either.
    restarted.initialize().unwrap();
    // TS `loadCalls === 1`: the concurrent caller shared the first caller's recovery attempt.
    assert_eq!(restarted.startup_attempts(), 1);
    assert_eq!(restarted.startup_sweeps(), 1);
    assert_eq!(restarted.effect_for_owner(&effect_owner(&sent)).unwrap().unwrap().state, EffectState::Unknown);
    assert_eq!(
        restarted.effect_for_owner(&effect_owner(&fresh_effect)).unwrap().unwrap().state,
        EffectState::DispatchStarted
    );
    assert_eq!(
        restarted
            .operations_by_chat("chat-fresh")
            .unwrap()
            .into_iter()
            .find(|operation| operation.operation_id == fresh.operation_id)
            .unwrap()
            .state,
        OperationState::Running
    );
}

/// ts: failed shared startup stays closed and can retry recovery
#[test]
fn failed_shared_startup_stays_closed_and_can_retry_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let gate = Arc::new(Gate::new());
    let before_initialize: StartupHook = {
        let gate = gate.clone();
        let first_access = AtomicBool::new(true);
        Arc::new(move || {
            if first_access.swap(false, Ordering::SeqCst) {
                gate.enter();
                Err(EffectError::Store("startup unavailable".to_owned()))
            } else {
                Ok(())
            }
        })
    };
    let options = EffectStoreOptions { before_initialize: Some(before_initialize), ..EffectStoreOptions::default() };
    let store = Arc::new(EffectStore::with_options(directory.path(), Arc::new(FakeClock::new(1_000)), options));
    let initial = {
        let store = store.clone();
        std::thread::spawn(move || store.initialize())
    };
    gate.wait_entered();
    let concurrent = {
        let store = store.clone();
        std::thread::spawn(move || store.initialize())
    };
    wait_until(|| store.waiting_startup_callers() == 1);
    gate.release();
    assert!(initial.join().unwrap().is_err());
    assert!(concurrent.join().unwrap().is_err());
    assert!(
        message(store.start_operation(&operation("operation-1", "chat-1")).unwrap_err()).contains("not initialized")
    );
    store.initialize().unwrap();
    store.start_operation(&operation("operation-1", "chat-1")).unwrap();
    // TS `calls === 2`: one shared failed attempt, then one retry.
    assert_eq!(store.startup_attempts(), 2);
    assert_eq!(store.startup_sweeps(), 1);
}

/// ts: startup quarantine requires a fresh store after repairing ${invalidSnapshot}
#[test]
fn startup_quarantine_requires_a_fresh_store_after_repairing_the_snapshot() {
    for invalid_snapshot in ["{not-json", "{\"version\":999}"] {
        let directory = tempfile::tempdir().unwrap();
        let filename = directory.path().join(LEGACY_EFFECTS_FILE);
        std::fs::write(&filename, invalid_snapshot).unwrap();
        let store = make_store(directory.path());
        let text = message(store.initialize().unwrap_err());
        assert!(text.contains("unreadable") || text.contains("unsupported"));
        let repaired = document(&EffectDatabase::default());
        std::fs::write(&filename, &repaired).unwrap();
        // A cached unsafe read is never converted to authority by resetting only the
        // single-flight promise. An explicit new owner must reread the file.
        let text = message(store.initialize().unwrap_err());
        assert!(text.contains("unreadable") || text.contains("unsupported"));
        assert!(
            message(store.start_operation(&operation("operation-1", "chat-1")).unwrap_err())
                .contains("not initialized")
        );
        assert_eq!(std::fs::read_to_string(&filename).unwrap(), repaired);
        let fresh = make_store(directory.path());
        fresh.initialize().unwrap();
        fresh.start_operation(&operation("operation-1", "chat-1")).unwrap();
        assert_eq!(fresh.operations_by_chat("chat-1").unwrap()[0].state, OperationState::Running);
    }
}

/// ts: a failed durable recovery write can retry without repeating external effects
#[test]
fn a_failed_durable_recovery_write_can_retry_without_repeating_external_effects() {
    let directory = tempfile::tempdir().unwrap();
    let first = make_store(directory.path());
    first.initialize().unwrap();
    let owner = operation("operation-1", "chat-1");
    first.start_operation(&owner).unwrap();
    let sent = PrepareEffect { replay: Replay::Never, tool_name: "write_file".to_owned(), ..effect(&owner, "sent") };
    first.prepare_effect(&sent).unwrap();
    first.mark_dispatch_started(&effect_owner(&sent)).unwrap();
    let (fail_recovery, hook) = failing_while_set("recovery write unavailable");
    fail_recovery.store(true, Ordering::SeqCst);
    let restarted = Arc::new(store_failing_commits(directory.path(), 1_000, hook));
    let one = {
        let restarted = restarted.clone();
        std::thread::spawn(move || restarted.initialize())
    };
    let two = {
        let restarted = restarted.clone();
        std::thread::spawn(move || restarted.initialize())
    };
    assert!(one.join().unwrap().is_err());
    assert!(two.join().unwrap().is_err());
    let stored: String = rusqlite::Connection::open(directory.path().join(EFFECTS_DB_FILE))
        .unwrap()
        .query_row("SELECT state FROM effects WHERE effect_id = 'sent'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored, "dispatch_started");
    assert!(message(restarted.start_operation(&operation("new", "chat-new")).unwrap_err()).contains("not initialized"));
    fail_recovery.store(false, Ordering::SeqCst);
    restarted.initialize().unwrap();
    assert_eq!(restarted.effect_for_owner(&effect_owner(&sent)).unwrap().unwrap().state, EffectState::Unknown);
    let reopened = make_store(directory.path());
    reopened.initialize().unwrap();
    let restored = reopened.effect_for_owner(&effect_owner(&sent)).unwrap().unwrap();
    assert_eq!(restored.state, EffectState::Unknown);
    assert_eq!(restored.arguments, None);
}

/// ts: startup chat reconciliation completes with unreadable private evidence files
#[test]
fn startup_chat_reconciliation_completes_with_unreadable_private_evidence_files() {
    let directory = tempfile::tempdir().unwrap();
    let first = make_store(directory.path());
    first.initialize().unwrap();
    let orphan = operation("orphan", "deleted-chat");
    first.start_operation(&orphan).unwrap();
    std::fs::write(directory.path().join("pi-verification-receipts.json"), "{not json").unwrap();
    std::fs::write(directory.path().join("workflow-evidence.json"), aiden_json::to_string(&json!({ "version": 99 })))
        .unwrap();
    let restarted = make_store(directory.path());
    restarted.initialize().unwrap();
    restarted.reconcile_chats(&BTreeSet::new()).unwrap();
    assert!(restarted.operations_by_chat(&orphan.chat_id).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(directory.path().join("pi-verification-receipts.json")).unwrap(), "{not json");
}

/// ts: a recovery boundary carries what the caller knows a cut-off call already did, once
#[tokio::test(start_paused = true)]
async fn a_recovery_boundary_carries_what_the_caller_knows_a_cut_off_call_already_did_once() {
    let directory = tempfile::tempdir().unwrap();
    let effect_root = directory.path().join("effects");
    let first = make_store(&effect_root);
    first.initialize().unwrap();
    let start_operation = operation("operation-start", "chat-lead");
    first.start_operation(&start_operation).unwrap();
    let start_effect = PrepareEffect {
        tool_name: "child_chats".to_owned(),
        replay: Replay::Never,
        ..effect(&start_operation, "effect-start")
    };
    first.prepare_effect(&start_effect).unwrap();
    first.mark_dispatch_started(&effect_owner(&start_effect)).unwrap();

    let restarted = make_store_at(&effect_root, 2_000);
    restarted.initialize().unwrap();
    let pending = restarted.effects_needing_recovery("chat-lead").unwrap();
    let session = memory_session("chat-lead");
    session.append_message(&AgentMessage::user_text("start two chats", 1.0)).await.unwrap();
    let described: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = described.clone();
    let describe = move |pending: &[Effect]| -> Option<String> {
        recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(pending.iter().map(|effect| effect.tool_call_id.clone()).collect());
        Some(format!("Your start call {} had already started \"Docs\" (chat_id chat-9).", pending[0].tool_call_id))
    };
    record_effect_recovery_boundary(session.as_ref(), &pending, Some(&describe), 2.0).await.unwrap();
    // Recorded once: a second pass finds the marker and adds nothing.
    record_effect_recovery_boundary(session.as_ref(), &pending, Some(&describe), 3.0).await.unwrap();

    let context = session.build_context().await.unwrap();
    let boundaries: Vec<&AgentMessage> =
        context.messages.iter().filter(|message| message.role() == "assistant").collect();
    assert_eq!(boundaries.len(), 1);
    let text = aiden_json::to_string(&boundaries[0].to_json());
    assert!(text.contains("Do not repeat these operations automatically"));
    assert!(text.contains("Your start call call-effect-start had already started \\\"Docs\\\" (chat_id chat-9)."));
    assert_eq!(
        described.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_slice(),
        &[vec!["call-effect-start".to_owned()]]
    );
}

/// ts: restart retries lifecycle receipt publication after effect recovery already committed
#[test]
fn restart_retries_lifecycle_receipt_publication_after_effect_recovery_already_committed() {
    let dir = tempfile::tempdir().unwrap();
    let first = make_store_at(dir.path(), 1_000);
    first.initialize().unwrap();
    let input = operation("interrupted-receipt", "chat-1");
    first.start_operation(&input).unwrap();

    let restarted = make_store_at(dir.path(), 2_000);
    restarted.verification().set_interceptor(Some(Arc::new(|_, _, _| Err("transient receipt failure".into()))));
    restarted.initialize().unwrap();
    restarted.settle_verification_receipts();
    let scope = aiden_agent_runtime::verification::verification_run_scope(&input.run_id, &input.session_id);
    assert!(restarted.verification().list(&input.chat_id, &scope).unwrap().is_empty());

    let third = make_store_at(dir.path(), 3_000);
    third.initialize().unwrap();
    third.settle_verification_receipts();
    let receipts = third.verification().list(&input.chat_id, &scope).unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].kind, aiden_agent_runtime::verification::VerificationKind::ResponseEnded);
    assert_eq!(receipts[0].result, aiden_agent_runtime::verification::VerificationResult::Inconclusive);
}

/// ts: reconciliation fences receipt catch-up items that have not been published yet
#[test]
fn reconciliation_fences_receipt_catch_up_items_that_have_not_been_published_yet() {
    let dir = tempfile::tempdir().unwrap();
    let first = make_store_at(dir.path(), 1_000);
    first.initialize().unwrap();
    first.verification().set_interceptor(Some(Arc::new(|_, _, _| Err("receipt publication failed".into()))));
    let kept = operation("kept-op", "kept-chat");
    let deleted = operation("deleted-op", "deleted-chat");
    for input in [&kept, &deleted] {
        first.start_operation(input).unwrap();
        first.finish_operation(&input.operation_id, OperationState::Completed).unwrap();
    }

    let restarted = make_store_at(dir.path(), 2_000);
    let gate = Arc::new(Gate::new());
    let gate_hook = Arc::clone(&gate);
    let first_call = Arc::new(AtomicBool::new(true));
    restarted.verification().set_interceptor(Some(Arc::new(move |_, _, _| {
        if first_call.swap(false, Ordering::SeqCst) {
            gate_hook.enter();
        }
        Ok(())
    })));
    restarted.initialize().unwrap();
    gate.wait_entered();
    restarted.reconcile_chats(&BTreeSet::from(["kept-chat".to_owned()])).unwrap();
    gate.release();
    restarted.settle_verification_receipts();

    let kept_scope = aiden_agent_runtime::verification::verification_run_scope(&kept.run_id, &kept.session_id);
    let deleted_scope = aiden_agent_runtime::verification::verification_run_scope(&deleted.run_id, &deleted.session_id);
    assert_eq!(restarted.verification().list(&kept.chat_id, &kept_scope).unwrap().len(), 1);
    assert_eq!(restarted.verification().list(&deleted.chat_id, &deleted_scope).unwrap().len(), 0);
}

/// rust-only: quitting right after opening Aiden used to wait for every receipt of the last week.
#[test]
fn closing_the_store_does_not_wait_for_receipt_catch_up_and_ends_it_before_its_next_operation() {
    let dir = tempfile::tempdir().unwrap();
    let first = make_store_at(dir.path(), 1_000);
    first.initialize().unwrap();
    first.verification().set_interceptor(Some(Arc::new(|_, _, _| Err("receipt publication failed".into()))));
    for id in ["one", "two", "three"] {
        first.start_operation(&operation(id, "chat-1")).unwrap();
        first.finish_operation(id, OperationState::Completed).unwrap();
    }
    drop(first);

    let store = make_store_at(dir.path(), 2_000);
    let gate = Arc::new(Gate::new());
    let checks = Arc::new(AtomicUsize::new(0));
    let (held, checked) = (Arc::clone(&gate), Arc::clone(&checks));
    store.verification().set_interceptor(Some(Arc::new(move |_, _, _| {
        checked.fetch_add(1, Ordering::SeqCst);
        held.enter();
        Ok(())
    })));
    store.initialize().unwrap();
    gate.wait_entered();
    let (closed, wait) = std::sync::mpsc::channel();
    let closing = std::thread::spawn(move || {
        store.close();
        closed.send(()).unwrap();
        drop(store);
    });
    let returned = wait.recv_timeout(std::time::Duration::from_secs(20));
    gate.release();
    closing.join().unwrap();
    assert!(returned.is_ok(), "close() waited for the receipt catch-up");
    // `checks` is shared with the check alone, which the thread keeps until it ends.
    wait_until(|| Arc::strong_count(&checks) == 1);
    assert_eq!(checks.load(Ordering::SeqCst), 1, "it published nothing after the close");

    // The next launch publishes the rest.
    let next = make_store_at(dir.path(), 3_000);
    next.initialize().unwrap();
    next.settle_verification_receipts();
    for id in ["one", "two", "three"] {
        let input = operation(id, "chat-1");
        let scope = aiden_agent_runtime::verification::verification_run_scope(&input.run_id, &input.session_id);
        assert!(!next.verification().list(&input.chat_id, &scope).unwrap().is_empty(), "{id}");
    }
}

/// ts: unreadable verification receipts never block startup or fail a finished run
#[test]
fn unreadable_verification_receipts_never_block_startup_or_fail_a_finished_run() {
    let dir = tempfile::tempdir().unwrap();
    let first = make_store_at(dir.path(), 1_000);
    first.initialize().unwrap();
    let interrupted = operation("before-corruption", "chat-1");
    first.start_operation(&interrupted).unwrap();
    let receipts_file = dir.path().join("pi-verification-receipts.json");
    std::fs::write(&receipts_file, "{not json").unwrap();

    let restarted = make_store_at(dir.path(), 2_000);
    restarted.initialize().unwrap();
    restarted.settle_verification_receipts();
    assert_eq!(restarted.operations_by_chat(&interrupted.chat_id).unwrap()[0].state, OperationState::Interrupted);

    let next = operation("after-corruption", "chat-1");
    restarted.start_operation(&next).unwrap();
    assert_eq!(
        restarted.finish_operation(&next.operation_id, OperationState::Completed).unwrap().state,
        OperationState::Completed
    );
    assert_eq!(std::fs::read_to_string(&receipts_file).unwrap(), "{not json");
}

/// ts: legacy printable runtime identities remain usable with private receipt identities
#[test]
fn legacy_printable_runtime_identities_remain_usable_with_private_receipt_identities() {
    let dir = tempfile::tempdir().unwrap();
    let store = make_store_at(dir.path(), 1_000);
    store.initialize().unwrap();
    let mut input = operation("operation.valid", "chat-1");
    input.run_id = "run.valid".to_owned();
    input.session_id = "session.valid".to_owned();
    store.start_operation(&input).unwrap();
    assert_eq!(
        store.finish_operation(&input.operation_id, OperationState::Completed).unwrap().state,
        OperationState::Completed
    );

    let reopened = make_store_at(dir.path(), 2_000);
    reopened.initialize().unwrap();
    let scope = aiden_agent_runtime::verification::verification_run_scope(&input.run_id, &input.session_id);
    let receipts = reopened.verification().list(&input.chat_id, &scope).unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].result, aiden_agent_runtime::verification::VerificationResult::Passed);
    let serialized = serde_json::to_string(&receipts).unwrap();
    assert!(!serialized.contains("run.valid"), "private receipt must not leak raw runtime id: {serialized}");
}
