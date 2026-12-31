//! Ports the storage half of `main/services/pi-runtime-effect-store.test.ts` (SQLite journal), and
//! covers the rows and evidence files earlier Rust builds kept under `rust-runs/`.
//!
//! port-of: main/services/pi-runtime-effect-store.test.ts

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use aiden_agent_runtime::effects::{
    EFFECTS_DB_FILE, Effect, EffectDatabase, EffectError, EffectOwner, EffectState, EffectStore, LEGACY_EFFECTS_FILE,
    Lane, Operation, OperationState, PrepareEffect, RUST_RUNS_DIR, Replay, StartOperation, digest_arguments,
    snapshot_arguments, terminal_digest,
};
use aiden_agent_runtime::interrupted::latest_interrupted_run;
use aiden_agent_runtime::verification::verification_run_scope;
use aiden_core::FakeClock;
use aiden_json::{Value, json};
use rusqlite::Connection;

const RECEIPTS: &str = "pi-verification-receipts.json";

fn opened(root: &Path, now: i64) -> EffectStore {
    let store = EffectStore::open(root, Arc::new(FakeClock::new(now)));
    store.initialize().unwrap();
    store
}

fn refusal(root: &Path) -> String {
    let store = EffectStore::open(root, Arc::new(FakeClock::new(1_000)));
    store.initialize().unwrap_err().to_string()
}

fn run(operation_id: &str, chat_id: &str) -> StartOperation {
    StartOperation {
        operation_id: operation_id.to_owned(),
        run_id: format!("run-{operation_id}"),
        session_id: format!("session-{chat_id}"),
        chat_id: chat_id.to_owned(),
        lane: Lane::Foreground,
        contribution_revision: 0,
    }
}

fn call(run: &StartOperation, effect_id: &str, replay: Replay) -> PrepareEffect {
    PrepareEffect {
        operation: run.clone(),
        effect_id: effect_id.to_owned(),
        turn_id: format!("turn-{effect_id}"),
        tool_call_id: format!("call-{effect_id}"),
        tool_name: "write_file".to_owned(),
        replay,
        arguments: json!({ "path": format!("/tmp/{effect_id}") }),
    }
}

fn owner(call: &PrepareEffect) -> EffectOwner {
    EffectOwner {
        effect_id: call.effect_id.clone(),
        operation_id: call.operation.operation_id.clone(),
        run_id: call.operation.run_id.clone(),
        chat_id: call.operation.chat_id.clone(),
    }
}

/// A finished call of a finished run.
fn finished_call(store: &EffectStore, run: &StartOperation, effect_id: &str) -> EffectOwner {
    let call = call(run, effect_id, Replay::Never);
    store.start_operation(run).unwrap();
    store.prepare_effect(&call).unwrap();
    store.mark_dispatch_started(&owner(&call)).unwrap();
    store.finish_effect(&owner(&call), EffectState::Completed, &terminal_digest(effect_id)).unwrap();
    owner(&call)
}

/// rust-only: a backup holds the journal for a moment, and the tool call is still written down.
#[test]
fn a_short_lock_of_another_program_only_delays_a_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = &opened(dir.path(), 1_000);
    let other = Connection::open(dir.path().join(EFFECTS_DB_FILE)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        let (done, answer) = std::sync::mpsc::channel();
        scope.spawn(move || done.send(store.start_operation(&run("operation", "chat")).map(|_| ())));
        let early = answer.recv_timeout(std::time::Duration::from_millis(400));
        assert!(early.is_err(), "it waits for the lock: {early:?}");
        other.execute_batch("ROLLBACK").unwrap();
        answer.recv().unwrap().unwrap();
    });
}

fn old_operation(operation_id: &str, chat_id: &str, state: OperationState) -> Operation {
    Operation {
        version: 1,
        operation_id: operation_id.to_owned(),
        run_id: format!("run-{operation_id}"),
        session_id: format!("session-{chat_id}"),
        chat_id: chat_id.to_owned(),
        lane: Lane::Foreground,
        contribution_revision: 2,
        state,
        started_at: 100.0,
        updated_at: 110.0,
    }
}

fn old_effect(operation: &Operation, effect_id: &str, replay: Replay, state: EffectState) -> Effect {
    let arguments = json!({ "path": "/tmp/UNIQUE_ARGUMENT", "flags": [1, true] });
    Effect {
        version: 1,
        effect_id: effect_id.to_owned(),
        operation_id: operation.operation_id.clone(),
        run_id: operation.run_id.clone(),
        session_id: operation.session_id.clone(),
        chat_id: operation.chat_id.clone(),
        lane: operation.lane,
        turn_id: "turn-1".to_owned(),
        tool_call_id: format!("call-{effect_id}"),
        tool_name: "tool".to_owned(),
        replay,
        state,
        argument_digest: match replay {
            Replay::Safe => snapshot_arguments(&arguments).unwrap().2,
            Replay::Never => digest_arguments(&arguments).unwrap(),
        },
        arguments: (replay == Replay::Safe).then(|| snapshot_arguments(&arguments).unwrap().0),
        prepared_at: 101.0,
        updated_at: 102.0,
        terminal_digest: state.is_terminal().then(|| terminal_digest(effect_id)),
        recovery_recorded_at: None,
    }
}

/// An older JSON journal: one run a crash cut off, with a call in each unsettled state, and one
/// finished run.
fn old_journal(chat_id: &str) -> EffectDatabase {
    let cut_off = old_operation(&format!("cut-off-{chat_id}"), chat_id, OperationState::Running);
    let done = old_operation(&format!("done-{chat_id}"), chat_id, OperationState::Completed);
    let id = |name: &str| format!("{name}-{chat_id}");
    let effects = vec![
        old_effect(&cut_off, &id("prepared"), Replay::Never, EffectState::Prepared),
        old_effect(&cut_off, &id("never"), Replay::Never, EffectState::DispatchStarted),
        old_effect(&cut_off, &id("safe"), Replay::Safe, EffectState::DispatchStarted),
        old_effect(&done, &id("kept"), Replay::Safe, EffectState::Completed),
    ];
    EffectDatabase { version: 1, revision: 7, operations: vec![cut_off, done], effects }
}

fn write_journal(path: &Path, database: &EffectDatabase) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, aiden_json::to_string(&aiden_json::to_value(database).unwrap())).unwrap();
}

fn states(store: &EffectStore, chat_id: &str) -> Vec<(String, EffectState)> {
    let strip = format!("-{chat_id}");
    let effects = store.effects_by_chat(chat_id).unwrap();
    effects.into_iter().map(|effect| (effect.effect_id.replace(&strip, ""), effect.state)).collect()
}

fn recovered_states() -> Vec<(String, EffectState)> {
    [
        ("prepared", EffectState::CancelledBeforeDispatch),
        ("never", EffectState::Unknown),
        ("safe", EffectState::Interrupted),
        ("kept", EffectState::Completed),
    ]
    .map(|(name, state)| (name.to_owned(), state))
    .to_vec()
}

fn revision(root: &Path) -> i64 {
    let reader = Connection::open(root.join(EFFECTS_DB_FILE)).unwrap();
    reader.query_row("SELECT revision FROM metadata WHERE id = 1", [], |row| row.get(0)).unwrap()
}

fn files_under(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files.extend(files_under(&path)) } else { files.push(path) }
    }
    files
}

/// ts: legacy JSON store migrates atomically into SQLite once and preserves crash recovery
#[test]
fn the_profiles_json_journal_moves_into_sqlite_once_and_keeps_crash_recovery() {
    let profile = tempfile::tempdir().unwrap();
    let legacy = profile.path().join(LEGACY_EFFECTS_FILE);
    write_journal(&legacy, &old_journal("chat"));

    let store = opened(profile.path(), 5_000);
    assert!(!legacy.exists());
    assert_eq!(fs::metadata(profile.path().join(EFFECTS_DB_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(states(&store, "chat"), recovered_states());
    let runs: Vec<_> = store.operations_by_chat("chat").unwrap().into_iter().map(|run| run.state).collect();
    assert_eq!(runs, [OperationState::Interrupted, OperationState::Completed]);
    let safe = &store.effects_by_chat("chat").unwrap()[2];
    assert_eq!(safe.arguments, Some(json!({ "flags": [1, true], "path": "/tmp/UNIQUE_ARGUMENT" })));
    drop(store);

    // One-way: a file a downgraded build writes beside SQLite is removed unread.
    fs::write(&legacy, "{corrupt-after-migration").unwrap();
    let reopened = opened(profile.path(), 6_000);
    assert_eq!(reopened.operations_by_chat("chat").unwrap().len(), 2);
    assert!(!legacy.exists());
}

#[test]
fn the_rust_runs_journal_joins_the_shared_one_and_its_cut_off_run_is_offered_for_resume() {
    let profile = tempfile::tempdir().unwrap();
    let interim = profile.path().join(RUST_RUNS_DIR).join(LEGACY_EFFECTS_FILE);
    write_journal(&profile.path().join(LEGACY_EFFECTS_FILE), &old_journal("electron"));
    write_journal(&interim, &old_journal("rust"));

    let store = opened(profile.path(), 5_000);
    for chat_id in ["electron", "rust"] {
        assert_eq!(states(&store, chat_id), recovered_states());
        let cut_off = latest_interrupted_run(&store, chat_id);
        assert_eq!(cut_off.map(|run| run.operation_id), None, "the finished run started last");
    }
    assert!(!interim.exists());
    drop(store);

    // Beside an existing database it still holds this app's own evidence, so it is taken over;
    // rows the journal already has keep their recovered state.
    let mut later = old_journal("rust");
    later.operations.push(old_operation("quit", "other-chat", OperationState::Running));
    write_journal(&interim, &later);
    let store = opened(profile.path(), 6_000);
    assert_eq!(states(&store, "rust"), recovered_states());
    let resumable = latest_interrupted_run(&store, "other-chat").unwrap();
    assert_eq!((resumable.operation_id.as_str(), resumable.updated_at), ("quit", 6_000.0));
    assert!(!interim.exists());
}

#[test]
fn a_damaged_rust_runs_journal_keeps_the_store_closed_and_stays_on_disk() {
    let profile = tempfile::tempdir().unwrap();
    drop(opened(profile.path(), 1_000));
    let interim = profile.path().join(RUST_RUNS_DIR).join(LEGACY_EFFECTS_FILE);
    fs::create_dir_all(interim.parent().unwrap()).unwrap();
    fs::write(&interim, "{not-json").unwrap();
    assert!(refusal(profile.path()).contains("unreadable"));
    assert_eq!(fs::read_to_string(&interim).unwrap(), "{not-json");
}

#[test]
fn rust_runs_evidence_moves_beside_the_journal_and_follows_chat_deletion_either_way() {
    let profile = tempfile::tempdir().unwrap();
    let interim = profile.path().join(RUST_RUNS_DIR);
    let publish = |root: &Path, operation_id: &str| {
        let store = EffectStore::new(root, Arc::new(FakeClock::new(1_000)));
        store.initialize().unwrap();
        store.start_operation(&run(operation_id, "chat")).unwrap();
        store.finish_operation(operation_id, OperationState::Completed).unwrap();
    };
    let receipts = |store: &EffectStore, operation_id: &str| {
        let run = run(operation_id, "chat");
        store.verification().list("chat", &verification_run_scope(&run.run_id, &run.session_id)).unwrap().len()
    };
    publish(&interim, "first");
    let moved = opened(profile.path(), 2_000);
    assert_eq!(receipts(&moved, "first"), 1);
    assert!(!interim.join(RECEIPTS).exists());
    drop(moved);

    // The profile has its own receipts now, so these stay put until their chat goes.
    publish(&interim, "second");
    let kept = opened(profile.path(), 3_000);
    kept.settle_verification_receipts();
    assert_eq!((receipts(&kept, "first"), receipts(&kept, "second")), (1, 0));
    assert_ne!(fs::read_to_string(interim.join(RECEIPTS)).unwrap(), "[]");
    kept.delete_chat("chat").unwrap();
    assert_eq!(receipts(&kept, "first"), 0);
    assert_eq!(fs::read_to_string(interim.join(RECEIPTS)).unwrap(), "[]");
}

/// ts: migrated legacy journal is removed and chat deletion scrubs effect evidence
#[test]
fn chat_deletion_scrubs_effect_evidence_from_every_file() {
    let profile = tempfile::tempdir().unwrap();
    write_journal(&profile.path().join(LEGACY_EFFECTS_FILE), &old_journal("chat"));
    let store = opened(profile.path(), 5_000);
    store.start_operation(&run("other", "other-chat")).unwrap();
    store.delete_chat("chat").unwrap();
    // The store is still open: nothing waits for a quit.
    for file in files_under(profile.path()) {
        let bytes = fs::read(&file).unwrap();
        for private in ["UNIQUE_ARGUMENT", "cut-off-chat", "never-chat"] {
            let found = bytes.windows(private.len()).any(|window| window == private.as_bytes());
            assert!(!found, "{private} survived in {}", file.display());
        }
    }
    assert_eq!(store.operations_by_chat("other-chat").unwrap().len(), 1);
}

/// ts: an owned symlinked profile root is accepted
#[test]
fn an_owned_symlinked_profile_root_is_accepted() {
    let folder = tempfile::tempdir().unwrap();
    let (target, root) = (folder.path().join("real-profile"), folder.path().join("profile-link"));
    fs::create_dir(&target).unwrap();
    symlink(&target, &root).unwrap();
    let store = opened(&root, 1_000);
    store.start_operation(&run("run", "chat")).unwrap();
    assert!(fs::symlink_metadata(&root).unwrap().is_symlink());
    assert!(target.join(EFFECTS_DB_FILE).exists());
}

/// ts: concurrent migration on a fresh root publishes one database for both stores
#[test]
fn two_stores_starting_together_publish_one_migrated_database() {
    let profile = tempfile::tempdir().unwrap();
    write_journal(&profile.path().join(LEGACY_EFFECTS_FILE), &old_journal("chat"));
    let start = std::sync::Barrier::new(2);
    let open = || {
        start.wait();
        let store = EffectStore::open(profile.path(), Arc::new(FakeClock::new(5_000)));
        // The loser of a race may find the JSON gone or the database busy, and tries again.
        while let Err(error) = store.initialize() {
            assert!(!matches!(error, EffectError::Quarantined(_)), "{error}");
        }
        store
    };
    let stores = std::thread::scope(|scope| [scope.spawn(open), scope.spawn(open)].map(|store| store.join().unwrap()));
    for store in &stores {
        assert_eq!(states(store, "chat"), recovered_states());
    }
    stores[0].start_operation(&run("shared", "other")).unwrap();
    assert_eq!(stores[1].operations_by_chat("other").unwrap().len(), 1);
    let staging = |file: &PathBuf| file.to_string_lossy().contains(".migrating-");
    assert!(!files_under(profile.path()).iter().any(staging));
}

/// ts: startup removes stale SQLite sidecars and sweeps old migration temp files
#[test]
fn startup_removes_stale_sidecars_and_old_staging_files() {
    let profile = tempfile::tempdir().unwrap();
    let staged = |name: &str| profile.path().join(format!(".{EFFECTS_DB_FILE}.migrating-{name}"));
    for (path, text) in [
        (profile.path().join(format!("{EFFECTS_DB_FILE}-wal")), "stale-wal"),
        (profile.path().join(format!("{EFFECTS_DB_FILE}-shm")), "stale-shm"),
        (staged("old"), "stale-staging"),
        (staged("new"), "another writer's"),
    ] {
        fs::write(path, text).unwrap();
    }
    fs::File::options().write(true).open(staged("old")).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    let store = opened(profile.path(), 1_000);
    store.start_operation(&run("run", "chat")).unwrap();
    assert!(!staged("old").exists() && staged("new").exists());
    for file in files_under(profile.path()) {
        assert!(!fs::read(&file).unwrap().starts_with(b"stale-"), "{}", file.display());
    }
}

/// ts: corrupt, unsupported, and unsafe legacy JSON or SQLite files fail closed without modification
#[test]
fn storage_that_cannot_be_trusted_is_refused_and_left_as_it_was() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    let (database, legacy) = (root.join(EFFECTS_DB_FILE), root.join(LEGACY_EFFECTS_FILE));
    let outside = root.join("outside.json");
    write_journal(&outside, &EffectDatabase::default());

    symlink(&outside, &legacy).unwrap();
    assert!(refusal(root).contains("unreadable"));
    assert!(!database.exists());
    fs::remove_file(&legacy).unwrap();

    // A recovery marker on a call that has not ended.
    let mut marked = old_journal("chat");
    marked.effects[0].recovery_recorded_at = Some(200.0);
    write_journal(&legacy, &marked);
    let bytes = fs::read(&legacy).unwrap();
    assert!(refusal(root).contains("unsupported shape"));
    assert_eq!(fs::read(&legacy).unwrap(), bytes);
    assert!(!database.exists());
    fs::remove_file(&legacy).unwrap();

    fs::write(&database, "not a sqlite database").unwrap();
    assert!(refusal(root).contains("unreadable"));
    assert_eq!(fs::read_to_string(&database).unwrap(), "not a sqlite database");
    fs::remove_file(&database).unwrap();

    for shape in [
        "CREATE TABLE operations (id INTEGER); PRAGMA user_version = 2;",
        "CREATE TABLE unversioned (id INTEGER);",
        "CREATE TABLE operations (id INTEGER); PRAGMA user_version = 1;",
    ] {
        let other = Connection::open(&database).unwrap();
        other.execute_batch(shape).unwrap();
        other.close().unwrap();
        let bytes = fs::read(&database).unwrap();
        assert!(refusal(root).contains("unsupported shape"), "{shape}");
        if !shape.ends_with("= 1;") {
            assert_eq!(fs::read(&database).unwrap(), bytes, "{shape}");
        }
        fs::remove_file(&database).unwrap();
    }

    symlink(&outside, &database).unwrap();
    assert!(refusal(root).contains("unreadable"));
    fs::remove_file(&database).unwrap();

    drop(opened(root, 1_000));
    let second_name = root.join("second-name.sqlite");
    fs::hard_link(&database, &second_name).unwrap();
    assert!(refusal(root).contains("unreadable"));
    fs::remove_file(&second_name).unwrap();
    drop(opened(root, 1_000));
}

/// ts: a read-only database file fails with a classified availability error
#[test]
fn a_read_only_database_may_be_tried_again_once_it_is_writable() {
    let profile = tempfile::tempdir().unwrap();
    drop(opened(profile.path(), 1_000));
    let database = profile.path().join(EFFECTS_DB_FILE);
    fs::set_permissions(&database, fs::Permissions::from_mode(0o400)).unwrap();
    if fs::File::options().write(true).open(&database).is_ok() {
        return; // root ignores file modes
    }
    let store = EffectStore::open(profile.path(), Arc::new(FakeClock::new(2_000)));
    let error = store.initialize().unwrap_err();
    assert!(matches!(&error, EffectError::Unavailable(text) if text.contains("storage is unavailable")), "{error}");
    fs::set_permissions(&database, fs::Permissions::from_mode(0o600)).unwrap();
    store.initialize().unwrap();
}

/// ts: writes fail closed when the SQLite file is replaced while open
#[test]
fn a_write_is_refused_when_the_database_was_replaced_while_open() {
    let profile = tempfile::tempdir().unwrap();
    let store = opened(profile.path(), 1_000);
    let database = profile.path().join(EFFECTS_DB_FILE);
    fs::rename(&database, profile.path().join("moved.sqlite")).unwrap();
    fs::write(&database, "").unwrap();
    let error = store.start_operation(&run("run", "chat")).unwrap_err();
    assert!(error.to_string().contains("changed while open"));
    assert_eq!(fs::read(&database).unwrap(), b"");
}

/// ts: startup recovery preserves an existing recovery marker on an active effect
#[test]
fn recovery_keeps_a_marker_already_on_a_live_effect() {
    let profile = tempfile::tempdir().unwrap();
    let store = opened(profile.path(), 10);
    let (run, live) = (run("run", "chat"), call(&run("run", "chat"), "live", Replay::Never));
    store.start_operation(&run).unwrap();
    store.prepare_effect(&live).unwrap();
    drop(store);
    let other = Connection::open(profile.path().join(EFFECTS_DB_FILE)).unwrap();
    other.execute("UPDATE effects SET recovery_recorded_at = 50", []).unwrap();
    other.close().unwrap();

    let effect = opened(profile.path(), 1_000).effect_for_owner(&owner(&live)).unwrap().unwrap();
    assert_eq!(effect.state, EffectState::CancelledBeforeDispatch);
    assert_eq!((effect.updated_at, effect.recovery_recorded_at), (1_000.0, Some(1_000.0)));
}

/// ts: damaged stored effect arguments fail closed on read
#[test]
fn kept_arguments_that_no_longer_match_their_digest_are_never_read() {
    let profile = tempfile::tempdir().unwrap();
    let store = opened(profile.path(), 10);
    let run = run("run", "chat");
    store.start_operation(&run).unwrap();
    let calls = ["{not-json", r#"{"tampered":true}"#].map(|text| (call(&run, &text[2..6], Replay::Safe), text));
    for (call, _) in &calls {
        store.prepare_effect(call).unwrap();
    }
    drop(store);
    let other = Connection::open(profile.path().join(EFFECTS_DB_FILE)).unwrap();
    for (call, text) in &calls {
        other
            .execute("UPDATE effects SET arguments_json = ? WHERE effect_id = ?", [*text, call.effect_id.as_str()])
            .unwrap();
    }
    other.close().unwrap();
    let store = opened(profile.path(), 20);
    for (call, _) in &calls {
        assert!(store.effect_for_owner(&owner(call)).unwrap_err().to_string().contains("unreadable"));
    }
    assert!(store.effects_by_chat("chat").unwrap_err().to_string().contains("unreadable"));
}

/// ts: markRecoveryRecordedBatch commits multiple effects atomically in one transaction and rolls back on mismatch
#[test]
fn a_batch_of_recovery_markers_is_recorded_whole_or_not_at_all() {
    let profile = tempfile::tempdir().unwrap();
    let store = opened(profile.path(), 10);
    let run = run("run", "chat");
    let calls = ["one", "two"].map(|id| finished_call(&store, &run, id));
    assert!(store.mark_recovery_recorded(&[]).unwrap().is_empty());
    let wrong = EffectOwner { run_id: "wrong-run".to_owned(), ..calls[1].clone() };
    let error = store.mark_recovery_recorded(&[calls[0].clone(), wrong]).unwrap_err();
    assert!(error.to_string().contains("ownership mismatch"));
    assert_eq!(store.effects_needing_recovery("chat").unwrap().len(), 2);

    let before = revision(profile.path());
    for _ in 0..2 {
        let recorded = store.mark_recovery_recorded(&calls).unwrap();
        assert!(recorded.iter().all(|effect| effect.recovery_recorded_at.is_some()));
        assert_eq!(revision(profile.path()), before + 1, "recording again changes nothing");
    }
    assert!(store.effects_needing_recovery("chat").unwrap().is_empty());
}

/// ts: turn-scoped acknowledgeChatEffectsDurable(chatId, runId) never pre-acknowledges a later turn's effects
#[test]
fn acknowledging_one_turn_leaves_a_later_turns_effects_pending() {
    let profile = tempfile::tempdir().unwrap();
    let store = opened(profile.path(), 1_000);
    let turns = [run("turn-1", "chat"), run("turn-2", "chat")];
    for turn in &turns {
        finished_call(&store, turn, &format!("effect-{}", turn.operation_id));
        store.finish_operation(&turn.operation_id, OperationState::Completed).unwrap();
    }
    let pending = || -> Vec<String> {
        store.effects_needing_recovery("chat").unwrap().into_iter().map(|effect| effect.operation_id).collect()
    };
    store.acknowledge_chat_effects_durable("chat", Some(&turns[0].run_id)).unwrap();
    assert_eq!(pending(), ["turn-2"]);
    assert!(store.acknowledge_chat_effects_durable("chat", Some("")).is_err());
    store.acknowledge_chat_effects_durable("chat", Some(&turns[1].run_id)).unwrap();
    assert!(pending().is_empty());
}

#[test]
fn reconciling_chats_also_cleans_the_rust_runs_evidence_left_behind() {
    let profile = tempfile::tempdir().unwrap();
    let interim = profile.path().join(RUST_RUNS_DIR);
    for (root, chat_id) in [(profile.path(), "kept"), (interim.as_path(), "orphan"), (interim.as_path(), "kept")] {
        let store = EffectStore::new(root, Arc::new(FakeClock::new(1_000)));
        store.initialize().unwrap();
        store.start_operation(&run(&format!("run-{chat_id}"), chat_id)).unwrap();
        store.finish_operation(&format!("run-{chat_id}"), OperationState::Completed).unwrap();
    }
    let store = opened(profile.path(), 2_000);
    store.reconcile_chats(&BTreeSet::from(["kept".to_owned()])).unwrap();
    let left: Value = aiden_json::parse(&fs::read_to_string(interim.join(RECEIPTS)).unwrap()).unwrap();
    assert_eq!(left.as_array().unwrap().len(), 1);
}

#[test]
fn a_new_journal_can_be_opened_from_several_places_at_once() {
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let start = std::sync::Barrier::new(6);
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    start.wait();
                    // Busy is fine and may be tried again; a new journal is never called damaged.
                    let store = EffectStore::open(dir.path(), Arc::new(FakeClock::new(1_000)));
                    while let Err(error) = store.initialize() {
                        assert!(matches!(error, EffectError::Unavailable(_)), "{error:?}");
                    }
                });
            }
        });
        assert_eq!(opened(dir.path(), 2_000).database().unwrap(), EffectDatabase::default());
    }
}

/// `close()` (`pi-runtime-effect-store.ts:1021`): the SQLite files close even while another part of
/// the app still holds the store, later writes are refused, and the journal opens again whole.
#[test]
fn closing_the_store_releases_its_files_and_keeps_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(opened(dir.path(), 1_000));
    let still_held = Arc::clone(&store);
    let first = run("one", "chat-1");
    finished_call(&store, &first, "effect-1");
    let sidecars = ["-wal", "-shm"].map(|end| dir.path().join(format!("{EFFECTS_DB_FILE}{end}")));
    assert!(sidecars.iter().all(|file| file.exists()), "an open journal keeps its write-ahead log");

    store.close();
    // SQLite deletes both when the last connection closes.
    assert!(!sidecars.iter().any(|file| file.exists()), "the journal is closed");
    assert!(
        still_held.start_operation(&run("two", "chat-1")).unwrap_err().to_string().contains("not initialized"),
        "a closed store takes no work"
    );
    store.close();

    store.initialize().unwrap();
    let kept = store.database().unwrap().effects;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(
        (kept[0].effect_id.as_str(), kept[0].state),
        ("effect-1", EffectState::Completed),
        "the finished call is still recorded"
    );
}
