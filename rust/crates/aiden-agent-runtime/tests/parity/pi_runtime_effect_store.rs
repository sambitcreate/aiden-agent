//! port-of: main/services/pi-runtime-effect-store.test.ts

use std::sync::Arc;

use aiden_agent_runtime::effects::{
    EFFECTS_FILE, EffectError, EffectOwner, EffectState, EffectStore, Lane, OperationState, PrepareEffect, Replay,
    StartOperation, digest_arguments, snapshot_arguments, terminal_digest,
};
use aiden_core::FakeClock;
use aiden_json::{Value, json};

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

fn make_store(directory: &std::path::Path) -> EffectStore {
    EffectStore::new(directory, Arc::new(FakeClock::new(1_000)))
}

fn message(error: EffectError) -> String {
    error.to_string()
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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
    assert!(is_hex_digest(&prepared.argument_digest));
    assert_eq!(store.prepare_effect(&input).unwrap(), prepared);

    let dispatching = store.mark_dispatch_started(&effect_owner(&input)).unwrap();
    assert_eq!(dispatching.state, EffectState::DispatchStarted);
    assert_eq!(store.mark_dispatch_started(&effect_owner(&input)).unwrap(), dispatching);
    assert_eq!(store.prepare_effect(&input).unwrap(), dispatching);

    let digest = terminal_digest("tool-result");
    let completed = store.finish_effect(&effect_owner(&input), EffectState::Completed, &digest).unwrap();
    assert_eq!(completed.state, EffectState::Completed);
    let duplicate = store.finish_effect(&effect_owner(&input), EffectState::Completed, &digest).unwrap();
    assert_eq!(duplicate, completed);
    let conflict =
        store.finish_effect(&effect_owner(&input), EffectState::RemoteError, &terminal_digest("conflict")).unwrap_err();
    assert!(message(conflict).contains("not dispatch-started"));
    assert_eq!(store.effect(&input.effect_id).unwrap().map(|e| e.state), Some(EffectState::Completed));
    let finished = store.finish_operation(&operation_input.operation_id, OperationState::Completed).unwrap();
    assert_eq!(finished.state, OperationState::Completed);
    // Verification receipts (`store.verification`) are a later milestone; the lifecycle is not.
    assert_eq!(store.finish_operation(&operation_input.operation_id, OperationState::Completed).unwrap(), finished);

    let path = directory.path().join(EFFECTS_FILE);
    let disk: Value = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let first = disk.get("effects").and_then(Value::as_array).and_then(|e| e.first()).unwrap();
    assert!(first.get("arguments").is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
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
    assert!(is_hex_digest(&prepared.argument_digest));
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
