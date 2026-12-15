//! port-of: main/services/aiden-live-thread-store.test.ts

use std::collections::VecDeque;
use std::fs;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_live::live_thread_store::AidenLiveThreadStore;

/// ts: Aiden Live stores one metadata-only thread per session
#[test]
fn aiden_live_stores_one_metadata_only_thread_per_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let times = Arc::new(Mutex::new(VecDeque::from([
        "2026-09-16T12:00:00.000Z".to_owned(),
        "2026-09-16T12:03:00.000Z".to_owned(),
    ])));
    let root_fn = root.clone();
    let times_fn = Arc::clone(&times);
    let mut store =
        AidenLiveThreadStore::new(move || root_fn.clone(), move || times_fn.lock().unwrap().pop_front().unwrap());
    store.begin("session-1", "gemini-3.8-live", true).unwrap();
    store.finish("session-1", "stopped").unwrap();
    let raw = fs::read_to_string(root.join("threads").join("session-1").join("thread.json")).unwrap();
    let record = aiden_json::parse(&raw).unwrap();
    assert_eq!(
        record,
        Value::from(json!({
            "schemaVersion": 1,
            "id": "session-1",
            "startedAt": "2026-09-16T12:00:00.000Z",
            "endedAt": "2026-09-16T12:03:00.000Z",
            "outcome": "stopped",
            "model": "gemini-3.8-live",
            "computerUseEnabled": true,
        }))
    );
    let obj = record.as_object().unwrap();
    for forbidden in ["audio", "caption", "transcript", "prompt", "screenshot", "tool"] {
        assert!(!obj.contains_key(forbidden));
    }
}

/// ts: Aiden Live rejects path-like thread ids
#[test]
fn aiden_live_rejects_path_like_thread_ids() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut store = AidenLiveThreadStore::new(move || root.clone(), || "2026-09-16T12:00:00.000Z".to_owned());
    let err = store.begin("../escape", "gemini-3.8-live", false).unwrap_err();
    assert!(err.contains("Invalid Aiden Live thread id"));
}

/// ts: Aiden Live never creates a phantom record while finishing an unknown id
#[test]
fn aiden_live_never_creates_a_phantom_record_while_finishing_an_unknown_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let root_fn = root.clone();
    let mut store = AidenLiveThreadStore::new(move || root_fn.clone(), || "2026-09-16T12:00:00.000Z".to_owned());
    store.finish("unknown-session", "failed").unwrap();
    assert!(!root.join("threads").join("unknown-session").join("thread.json").exists());
}

/// ts: Aiden Live reconciles active crash remnants without touching corrupt records
#[test]
fn aiden_live_reconciles_active_crash_remnants_without_touching_corrupt_records() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let active_dir = root.join("threads").join("active-session");
    let corrupt_dir = root.join("threads").join("corrupt-session");
    fs::create_dir_all(&active_dir).unwrap();
    fs::create_dir_all(&corrupt_dir).unwrap();
    fs::write(
        active_dir.join("thread.json"),
        aiden_json::to_string(&Value::from(json!({
            "schemaVersion": 1,
            "id": "active-session",
            "startedAt": "2026-09-16T12:00:00.000Z",
            "outcome": "active",
            "model": "gemini-3.8-live",
            "computerUseEnabled": false,
        }))),
    )
    .unwrap();
    fs::write(corrupt_dir.join("thread.json"), "not-json").unwrap();
    let root_fn = root.clone();
    let mut store = AidenLiveThreadStore::new(move || root_fn.clone(), || "2026-09-16T12:05:00.000Z".to_owned());
    assert_eq!(store.reconcile_active().unwrap(), 1);
    let record = aiden_json::parse(&fs::read_to_string(active_dir.join("thread.json")).unwrap()).unwrap();
    assert_eq!(record.get("outcome").and_then(Value::as_str), Some("disconnected"));
    assert_eq!(record.get("endedAt").and_then(Value::as_str), Some("2026-09-16T12:05:00.000Z"));
    assert_eq!(fs::read_to_string(corrupt_dir.join("thread.json")).unwrap(), "not-json");
}

/// ts: Aiden Live prunes terminal thread stores from process memory
#[test]
fn aiden_live_prunes_terminal_thread_stores_from_process_memory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut store = AidenLiveThreadStore::new(move || root.clone(), || "2026-09-16T12:00:00.000Z".to_owned());
    for index in 0..25 {
        let id = format!("session-{index}");
        store.begin(&id, "gemini-3.8-live", false).unwrap();
        store.finish(&id, "stopped").unwrap();
    }
    assert_eq!(store.cached_count(), 0);
    assert_eq!(store.begun_count(), 0);
}

/// ts: Aiden Live recovery processes more than one thousand active records
#[test]
fn aiden_live_recovery_processes_more_than_one_thousand_active_records() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let threads_root = root.join("threads");
    for index in 0..1_001 {
        let id = format!("session-{index:04}");
        let directory = threads_root.join(&id);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("thread.json"),
            aiden_json::to_string(&Value::from(json!({
                "schemaVersion": 1,
                "id": id,
                "startedAt": "2026-09-16T12:00:00.000Z",
                "outcome": "active",
                "model": "gemini-3.8-live",
                "computerUseEnabled": false,
            }))),
        )
        .unwrap();
    }
    let mut store = AidenLiveThreadStore::new(move || root.clone(), || "2026-09-16T12:00:00.000Z".to_owned());
    assert_eq!(store.reconcile_active().unwrap(), 1_001);
}

/// Rust only: a record is only ever on disk complete and readable by its owner.
#[cfg(unix)]
#[test]
fn a_record_is_replaced_whole_and_stays_private() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut store = AidenLiveThreadStore::new(move || root.clone(), || "2026-09-16T12:00:00.000Z".to_owned());
    let folder = dir.path().join("threads").join("session-1");
    store.begin("session-1", "gemini-4-live", false).unwrap();
    let first = fs::metadata(folder.join("thread.json")).unwrap();
    store.finish("session-1", "stopped").unwrap();
    let last = fs::metadata(folder.join("thread.json")).unwrap();
    assert_ne!(first.ino(), last.ino(), "the record is swapped in, never rewritten in place");
    assert_eq!(last.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "no temporary file is left behind");
}

/// Rust only: one record that cannot be closed does not keep the others open.
#[cfg(unix)]
#[test]
fn recovery_skips_a_record_it_cannot_write() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let open = || {
        let root = root.clone();
        AidenLiveThreadStore::new(move || root.clone(), || "2026-09-16T12:00:00.000Z".to_owned())
    };
    let ids = ["a", "b", "c", "d"];
    let mut store = open();
    for id in ids {
        store.begin(id, "gemini-4-live", false).unwrap();
    }
    let locked = dir.path().join("threads").join("b");
    fs::set_permissions(locked.join("thread.json"), fs::Permissions::from_mode(0o400)).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    let closed = open().reconcile_active();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(closed, Ok(3));
}
