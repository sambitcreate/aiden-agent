//! Moving a Bot's conversation over from a `session.sqlite` the Electron app wrote
//! (`tests/fixtures/electron-session.sql`, dumped from a real one).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::durable_harness::{
    DurableError, DurableExtension, DurableHarness, DurableHarnessOptions, DurableModelProvider, DurableModelRequest,
    DurableRegistry, DurableTool, SqliteDurableStorage, ToolExecutionResult, ToolReplay, USER_ENTRY_KIND,
    is_electron_session_sqlite, migrate_electron_session_sqlite,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_pi_ai::types::AssistantMessage;
use rusqlite::Connection;
use serde_json::json;

use crate::support::{faux_config, faux_text, wait_until};

const ELECTRON: &str = include_str!("../fixtures/electron-session.sql");

/// The session as a killed Electron app leaves it: everything is still in the write-ahead log.
fn killed_session(folder: &Path, changes: &str) -> PathBuf {
    let live = folder.join("live.sqlite");
    let conn = Connection::open(&live).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;").unwrap();
    conn.execute_batch(ELECTRON).unwrap();
    conn.execute_batch(changes).unwrap();
    let path = folder.join("session.sqlite");
    for suffix in ["", "-wal", "-shm"] {
        std::fs::copy(format!("{}{suffix}", live.display()), format!("{}{suffix}", path.display())).unwrap();
    }
    path
}

fn count(path: &Path, table: &str) -> i64 {
    let conn = Connection::open(path).unwrap();
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
}

/// rust-only: an Electron session is never opened as is, and the migrating open carries it over
#[test]
fn electron_session_sqlite_is_refused_by_open_file_and_migrated_by_open_file_migrating() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(folder.path(), "");
    assert!(is_electron_session_sqlite(&path).unwrap());
    assert!(matches!(SqliteDurableStorage::open_file(&path), Err(DurableError::ForeignSession)));

    let storage = SqliteDurableStorage::open_file_migrating(&path).unwrap();
    assert!(!is_electron_session_sqlite(&path).unwrap());
    let entries = storage.active_context("root", None).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.id).collect::<Vec<_>>(), [7, 10, 11, 12, 15]);
    assert_eq!(entries[0].kind, USER_ENTRY_KIND);
    assert_eq!(entries[0].model[0]["content"], "hello");
    assert_eq!(entries[0].created_at, 1_797_379_101_246, "a message keeps the time it was sent");

    // Request ids still recognise a redelivered message.
    let done = storage.submission_by_request("root", "desk-1").unwrap().unwrap();
    assert_eq!((done.status.as_str(), done.entry, done.answer), ("done", Some(7), Some(11)));
    let cut_off = storage.submission_by_request("root", "desk-2").unwrap().unwrap();
    assert_eq!((cut_off.status.as_str(), cut_off.entry, cut_off.tools_started), ("placed", Some(12), true));

    // Waiting messages keep their words, their order and how they wait.
    let follow_up = storage.submission_input(17).unwrap().unwrap();
    assert_eq!((follow_up.content, follow_up.when_busy.as_deref()), (json!("waiting one"), Some("followUp")));
    let steer = storage.submission_input(18).unwrap().unwrap();
    assert_eq!(steer.content, json!([{ "type": "text", "text": "steer me" }]));
    assert_eq!(steer.when_busy.as_deref(), Some("steer"));
    assert_eq!((steer.entry_kind.as_deref(), steer.entry_data), (Some("aiden.person-input"), Some(json!({ "a": 1 }))));
}

/// rust-only: the original is kept whole, also what was only in its write-ahead log
#[test]
fn the_backup_holds_everything_the_electron_app_had_saved() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(folder.path(), "");
    std::fs::write(folder.path().join("session.sqlite.electron.bak"), "an earlier backup").unwrap();
    let moved = migrate_electron_session_sqlite(&path).unwrap();
    assert_eq!((moved.conversations, moved.entries, moved.submissions), (1, 5, 4));
    assert!(is_electron_session_sqlite(&moved.backup_path).unwrap());
    assert_eq!(count(&moved.backup_path, "document_revisions"), 9);
    assert_eq!(count(&moved.backup_path, "entries"), 5);
    let earlier = std::fs::read_to_string(folder.path().join("session.sqlite.electron.bak")).unwrap();
    assert_eq!(earlier, "an earlier backup");
    assert!(!folder.path().join("session.sqlite-wal").exists(), "an old log would be replayed into the new file");
    assert_eq!(count(&path, "entries"), 5);
}

/// rust-only: a session that cannot be read whole stays as it was
#[test]
fn a_session_that_cannot_be_carried_over_whole_is_left_alone() {
    for changes in [
        // A newer app wrote it.
        "UPDATE durable_schema SET version = 3;",
        // A waiting message whose words are gone.
        "DELETE FROM document_revisions WHERE document_id = 3 AND kind = 'delta';",
        // A change that does not fit what it changes.
        "UPDATE document_revisions SET content = '[[\"p\",[\"nowhere\"],0,0,[]]]' WHERE document_id = 3 AND seq = 13;",
    ] {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(folder.path(), changes);
        assert!(migrate_electron_session_sqlite(&path).is_err(), "{changes}");
        assert!(is_electron_session_sqlite(&path).unwrap());
        assert_eq!(count(&path, "entries"), 5);
        assert!(!folder.path().join("session.sqlite.electron.bak").exists());
    }
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(folder.path(), "");
    let electron = Connection::open(&path).unwrap();
    assert_eq!(electron.query_row("SELECT count(*) FROM entries", [], |row| row.get::<_, i64>(0)).unwrap(), 5);
    assert!(migrate_electron_session_sqlite(&path).is_err(), "the Electron app still has it open");
}

struct Says(Mutex<VecDeque<&'static str>>);
impl DurableModelProvider for Says {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let next = self.0.lock().unwrap().pop_front();
        Box::pin(async move { next.map(faux_text).ok_or_else(|| "No more faux responses queued".to_owned()) })
    }
}

/// rust-only: Resume after the move never sends the mail again, then answers what was waiting
#[tokio::test]
async fn a_resumed_turn_never_repeats_an_unsafe_call_the_electron_app_started() {
    let folder = tempfile::tempdir().unwrap();
    let storage = SqliteDurableStorage::open_file_migrating(&killed_session(folder.path(), "")).unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let sends = Arc::clone(&sent);
    let registry = DurableRegistry::new();
    let send_mail = DurableTool {
        name: "send_mail".to_owned(),
        description: "Send".to_owned(),
        parameters: json!({ "type": "object", "properties": { "to": { "type": "string" } } }),
        replay: ToolReplay::Unsafe,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_, _, _| {
            sends.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(ToolExecutionResult::default()) })
        }),
    };
    registry.install(DurableExtension { name: "mail".to_owned(), tools: vec![send_mail] });
    let models = Arc::new(Says(Mutex::new(VecDeque::from(["I stopped there", "first", "second"]))));
    let harness = DurableHarness::open(storage, DurableHarnessOptions::new(models, registry));
    let root = harness.root(faux_config()).unwrap();
    let resumed = root.resume(13).await.unwrap().unwrap();
    assert_eq!(resumed.wait().await.unwrap().status, "done");
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    for waiting in [17, 18] {
        wait_until(|| root.submission_by_id(waiting).unwrap().unwrap().status == "done").await;
    }
    harness.close().await.unwrap();
}

/// rust-only: task-scoped `aiden.execution-binding` documents migrate intact (including delta updates)
/// and corrupt or orphaned bindings fail closed leaving the original session untouched.
#[test]
fn electron_session_migration_carries_over_task_execution_bindings_and_fails_closed_on_corrupt_ones() {
    use aiden_bot_runtime::bot_execution::{BOT_EXECUTION_DOC_KIND, BotExecutionDoc};

    let folder = tempfile::tempdir().unwrap();
    // Add a live task-scoped `aiden.execution-binding` document for task 14 (conversation 1) with a delta revision,
    // plus a retired older document for the same task that must be ignored.
    let binding_sql = r#"
INSERT INTO record_ids VALUES(19,'document');
INSERT INTO record_ids VALUES(20,'document');
INSERT INTO documents VALUES(19,'"aiden.execution-binding"',0,'""','task',14,10,11,'{"id":19,"kind":"aiden.execution-binding","scope":{"kind":"task","taskId":14},"history":"latest","fork":"initial","createdAt":10}');
INSERT INTO document_revisions VALUES(19,15,'base',1,'{"claimId":"stale-retired"}');
INSERT INTO documents VALUES(20,'"aiden.execution-binding"',0,'""','task',14,12,NULL,'{"id":20,"kind":"aiden.execution-binding","scope":{"kind":"task","taskId":14},"history":"latest","fork":"initial","createdAt":12}');
INSERT INTO document_revisions VALUES(20,16,'base',1,'{"claimId":"claim-1","requestId":"desk-2","sourceInputs":[13],"dispatchGeneration":2,"dispatchIds":["disp-1"],"operations":[],"costConsent":{"version":1,"requestId":"desk-2","submissionId":"13","dispatchId":"disp-1","costReceiptId":"cost_0000000000000000000000000000000000000000000000000000000000000001","sourceClaimId":"claim-1","sourceRequestId":"desk-2","scopeId":"scope-1","approvalId":"appr-1","fromGeneration":1,"toGeneration":2}}');
INSERT INTO document_revisions VALUES(20,17,'delta',1,'[["s",["blocked"],{"kind":"access_changed","message":"Review access"}]]');
"#;
    let path = killed_session(folder.path(), binding_sql);
    let storage = SqliteDurableStorage::open_file_migrating(&path).unwrap();
    let docs = storage.docs("root").unwrap();
    let key = format!("{BOT_EXECUTION_DOC_KIND}:14");
    let raw = docs.get(&key).expect("migrated aiden.execution-binding doc for task 14");
    let parsed: BotExecutionDoc = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(parsed.claim_id.as_deref(), Some("claim-1"));
    assert_eq!(parsed.request_id.as_deref(), Some("desk-2"));
    assert_eq!(parsed.source_inputs, vec![13]);
    assert_eq!(parsed.dispatch_generation, 2);
    assert_eq!(parsed.dispatch_ids, vec!["disp-1"]);
    assert_eq!(parsed.blocked.as_ref().map(|b| b.kind.as_str()), Some("access_changed"));
    assert!(parsed.cost_consent.is_some());

    // An orphaned execution-binding (referencing a task id that does not exist) or corrupt JSON must fail closed.
    for broken in [
        r#"
INSERT INTO record_ids VALUES(19,'document');
INSERT INTO documents VALUES(19,'"aiden.execution-binding"',0,'""','task',999,12,NULL,'{"id":19,"kind":"aiden.execution-binding","scope":{"kind":"task","taskId":999}}');
INSERT INTO document_revisions VALUES(19,16,'base',1,'{"claimId":"orphan"}');
"#,
        r#"
INSERT INTO record_ids VALUES(19,'document');
INSERT INTO documents VALUES(19,'"aiden.execution-binding"',0,'""','task',14,12,NULL,'{"id":19,"kind":"aiden.execution-binding","scope":{"kind":"task","taskId":14}}');
INSERT INTO document_revisions VALUES(19,16,'base',1,'["not-an-object"]');
"#,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let bad_path = killed_session(dir.path(), broken);
        assert!(migrate_electron_session_sqlite(&bad_path).is_err(), "{broken}");
        assert!(is_electron_session_sqlite(&bad_path).unwrap());
        assert!(!dir.path().join("session.sqlite.electron.bak").exists());
    }
}
