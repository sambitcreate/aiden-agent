//! A Bot's `session.sqlite` shared with the Electron app: Pi Durable's own format, read and written by
//! both (`tests/fixtures/electron-session.sql` with Pi Durable 1.6.0 and schema 2,
//! `electron-session-v3.sql` with 1.8.0 and schema 3, and `electron-session-pi110*.sql` with 1.10.0, all
//! dumped from real ones).
//!
//! `pi_durable_reads_and_continues_what_this_app_wrote` runs the other direction with the real library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_runtime::durable_harness::{
    DurableConversation, DurableError, DurableExtension, DurableHarness, DurableHarnessOptions, DurableModelProvider,
    DurableModelRequest, DurableRegistry, DurableTool, SqliteDurableStorage, SubmitInput, ToolExecutionResult,
    ToolReplay, USER_ENTRY_KIND,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{clear_bot_partial_answer_at, record_bot_partial_answer_at};
use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
use aiden_pi_ai::types::AssistantMessage;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::support::{FauxModels, faux_call, faux_config, faux_text, faux_tool_use, wait_until};

mod pi_1_10;

const ELECTRON: &str = include_str!("../fixtures/electron-session.sql");
const ELECTRON_V3: &str = include_str!("../fixtures/electron-session-v3.sql");
const ELECTRON_PI_1_10: &str = include_str!("../fixtures/electron-session-pi110.sql");
/// Pi Durable's own file, left while an answer was being written.
const ANSWERING: &str = include_str!("../fixtures/electron-session-answering.sql");

/// What Pi Durable's move to schema 3 does to a schema 2 database.
const PLAIN_INDEXED_STRINGS: &str = "UPDATE tasks SET kind = json_extract(kind, '$');
    UPDATE submissions SET request_id = json_extract(request_id, '$') WHERE request_id IS NOT NULL;
    UPDATE documents SET kind = json_extract(kind, '$'), key_value = json_extract(key_value, '$');
    UPDATE durable_schema SET version = 3;";
/// Schema 1 has no `sleeping` status; its rows are otherwise schema 2's.
const AS_SCHEMA_1: &str = "UPDATE durable_schema SET version = 1;";

const LIVE_VERSIONS: &str = "SELECT DISTINCT CAST(version AS TEXT) FROM document_revisions WHERE document_id =
    (SELECT id FROM documents WHERE kind = 'pi.live') ORDER BY 1";

/// The session as a killed Electron app leaves it: everything is still in the write-ahead log.
fn killed_session(session: &str, folder: &Path, changes: &str) -> PathBuf {
    let live = folder.join("live.sqlite");
    let conn = Connection::open(&live).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;").unwrap();
    conn.execute_batch(session).unwrap();
    conn.execute_batch(changes).unwrap();
    let path = folder.join("session.sqlite");
    for suffix in ["", "-wal", "-shm"] {
        std::fs::copy(format!("{}{suffix}", live.display()), format!("{}{suffix}", path.display())).unwrap();
    }
    path
}

fn strings(path: &Path, sql: &str) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    let rows = statement.query_map([], |row| row.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

fn records(path: &Path, table: &str) -> BTreeMap<i64, String> {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare(&format!("SELECT id, record FROM {table}")).unwrap();
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

fn schema(path: &Path) -> Vec<String> {
    let sql = "SELECT type || ' ' || name || ' ' || coalesce(sql, '') FROM sqlite_master ORDER BY type, name";
    strings(path, sql).iter().map(|row| row.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

fn mail_registry(sent: &Arc<AtomicUsize>, replay: ToolReplay) -> DurableRegistry {
    let sends = Arc::clone(sent);
    let registry = DurableRegistry::new();
    let send_mail = DurableTool {
        name: "send_mail".to_owned(),
        description: "Send".to_owned(),
        parameters: json!({ "type": "object", "properties": { "to": { "type": "string" } } }),
        replay,
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_, _, _| {
            sends.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                let output = vec![json!({ "type": "text", "text": "sent" })];
                Ok(ToolExecutionResult { output, ..ToolExecutionResult::default() })
            })
        }),
    };
    registry.install(DurableExtension { name: "mail".to_owned(), tools: vec![send_mail] });
    registry
}

fn open(
    path: &Path,
    models: Arc<dyn DurableModelProvider>,
    sent: &Arc<AtomicUsize>,
) -> (DurableHarness, DurableConversation) {
    open_with(path, models, mail_registry(sent, ToolReplay::Unsafe))
}

fn open_with(
    path: &Path,
    models: Arc<dyn DurableModelProvider>,
    registry: DurableRegistry,
) -> (DurableHarness, DurableConversation) {
    let storage = SqliteDurableStorage::open_file(path).unwrap();
    let harness = DurableHarness::open(storage, DurableHarnessOptions::new(models, registry));
    let root = harness.root(faux_config()).unwrap();
    (harness, root)
}

/// The messages of one role a session holds, oldest first.
fn messages(path: &Path, role: &str) -> Vec<Value> {
    let sql = "SELECT record FROM entries ORDER BY id";
    let entries = strings(path, sql).into_iter().map(|entry| serde_json::from_str::<Value>(&entry).unwrap());
    let messages = entries.flat_map(|entry| entry["model"].as_array().cloned().unwrap_or_default());
    messages.filter(|message| message["role"] == role).collect()
}

/// `changes` stored on the running turn's `pi.live`, one revision each, as Pi's progress commits do it.
fn live_changes(changes: &[Value]) -> String {
    let mut sql = "UPDATE durable_metadata SET next_seq = 90;".to_owned();
    for (at, change) in changes.iter().enumerate() {
        sql += &format!("INSERT INTO document_revisions VALUES(2,{},'delta',3,'{change}');", 50 + at);
    }
    sql
}

/// The bytes of a session and of its write-ahead log.
fn bytes_of(path: &Path) -> [Vec<u8>; 2] {
    ["", "-wal"].map(|suffix| std::fs::read(format!("{}{suffix}", path.display())).unwrap())
}

async fn settled(root: &DurableConversation, id: u64) {
    wait_until(|| root.submission_by_id(id).unwrap().unwrap().status == "done").await;
}

/// Everything Pi Durable relies on when it opens a file, checked on the tables themselves.
fn assert_sound(path: &Path) {
    let conn = Connection::open(path).unwrap();
    let bad = |what: &str, sql: &str| {
        let count: i64 = conn.query_row(sql, [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0, "{what}");
    };
    bad(
        "ids are handed out once",
        "SELECT count(*) FROM record_ids WHERE id >= (SELECT CAST(next_id AS INTEGER) FROM durable_metadata)",
    );
    for (table, kind) in
        [("entries", "entry"), ("tasks", "task"), ("submissions", "submission"), ("documents", "document")]
    {
        bad(
            table,
            &format!(
                "SELECT count(*) FROM {table} t LEFT JOIN record_ids r ON r.id = t.id AND r.record_type = '{kind}' WHERE r.id IS NULL"
            ),
        );
        bad(table, &format!("SELECT count(*) FROM {table} WHERE json_extract(record, '$.id') IS NOT id"));
    }
    bad(
        "submission columns",
        "SELECT count(*) FROM submissions WHERE status IS NOT json_extract(record, '$.status') OR request_id IS NOT json_extract(record, '$.requestId')",
    );
    bad(
        "task columns",
        "SELECT count(*) FROM tasks WHERE status IS NOT json_extract(record, '$.state.status') OR kind IS NOT json_extract(record, '$.kind') OR abort_requested IS NOT json_extract(record, '$.abortRequested')",
    );
    bad(
        "revision numbers",
        "SELECT count(*) FROM document_revisions WHERE seq >= (SELECT next_seq FROM durable_metadata)",
    );
    bad("entry numbers", "SELECT count(*) FROM entries WHERE commit_seq >= (SELECT next_seq FROM durable_metadata)");
    bad(
        "first revisions",
        "SELECT count(*) FROM documents d WHERE retired_at IS NULL AND coalesce((SELECT kind FROM document_revisions WHERE document_id = d.id ORDER BY seq LIMIT 1), '') != 'base'",
    );
    bad(
        "open children of ended tasks",
        "SELECT count(*) FROM tasks c JOIN tasks p ON p.id = json_extract(c.record, '$.owner') WHERE c.status != 'terminal' AND p.status = 'terminal'",
    );
    bad(
        "documents of ended tasks",
        "SELECT count(*) FROM documents d JOIN tasks t ON t.id = d.owner_id WHERE d.scope_kind = 'task' AND d.retired_at IS NULL AND t.status = 'terminal'",
    );
}

/// rust-only: the Electron app's file is read as it is, and nothing in it is rewritten
#[test]
fn an_electron_session_opens_in_place_and_keeps_every_record() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(ELECTRON_V3, folder.path(), "");
    let before = (records(&path, "entries"), records(&path, "submissions"), records(&path, "documents"));
    let revisions = "SELECT document_id || ':' || seq || ':' || version || content FROM document_revisions ORDER BY 1";
    let before_revisions = strings(&path, revisions);
    {
        let storage = SqliteDurableStorage::open_file(&path).unwrap();
        let entries = storage.active_context("root", None).unwrap();
        assert_eq!(entries.iter().map(|entry| entry.id).collect::<Vec<_>>(), [7, 10, 11, 14, 17]);
        assert_eq!(entries[0].kind, USER_ENTRY_KIND);
        assert_eq!(entries[0].model[0]["content"], "hello");
        // Pi saves plain text as a string, not as a list of parts; the chat must show it too.
        let shown: Vec<_> = project_bot_transcript(&entries)
            .into_iter()
            .filter_map(|entry| match entry {
                BotTranscriptEntry::User { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(shown, ["hello", "second"]);
        assert_eq!(entries[0].created_at, 1_797_980_660_530, "a message keeps the time it was sent");

        // Request ids recognise a redelivered message.
        let done = storage.submission_by_request("root", "desk-1").unwrap().unwrap();
        assert_eq!((done.status.as_str(), done.entry, done.answer), ("done", Some(7), Some(11)));
        let cut_off = storage.submission_by_request("root", "desk-2").unwrap().unwrap();
        assert_eq!((cut_off.status.as_str(), cut_off.entry, cut_off.tools_started), ("placed", Some(14), true));

        // Waiting messages keep their words, their order and how they wait.
        let follow_up = storage.submission_input(20).unwrap().unwrap();
        assert_eq!((follow_up.content, follow_up.when_busy.as_deref()), (json!("waiting one"), Some("followUp")));
        let steer = storage.submission_input(21).unwrap().unwrap();
        assert_eq!(steer.content, json!([{ "type": "text", "text": "steer me" }]));
        assert_eq!(steer.when_busy.as_deref(), Some("steer"));
        assert_eq!(
            (steer.entry_kind.as_deref(), steer.entry_data),
            (Some("aiden.person-input"), Some(json!({ "a": 1 })))
        );

        // Missing one of these would let a used Resume run a second time.
        let docs = storage.docs("root").unwrap();
        assert_eq!(docs["aiden.resume-operations:root"]["receipts"][0]["id"], "resume-1");
        assert_eq!(docs["aiden.cost-receipt-scope:root"]["nonce"], "8cdaada2-e5e3-46a6-961b-c7f400dda294");
        let binding = &docs["aiden.execution-binding:15"];
        assert_eq!((&binding["claimId"], &binding["dispatchGeneration"]), (&json!("claim-1"), &json!(2)));
    }
    assert!((records(&path, "entries"), records(&path, "submissions"), records(&path, "documents")) == before);
    assert_eq!(strings(&path, revisions), before_revisions);
    assert_sound(&path);
    let files: Vec<_> = std::fs::read_dir(folder.path()).unwrap().map(|file| file.unwrap().file_name()).collect();
    assert!(!files.iter().any(|name| name.to_string_lossy().contains(".bak")), "nothing was moved: {files:?}");
}

/// rust-only: a turn the Electron app was killed in goes on here without sending the mail again, and
/// the file stays one Pi Durable can open
#[tokio::test]
async fn a_resumed_turn_never_repeats_an_unsafe_call_the_electron_app_started() {
    for session in [ELECTRON_PI_1_10, ELECTRON_V3, ELECTRON] {
        let folder = tempfile::tempdir().unwrap();
        // Records of a kind this app does not know, and a field it does not know on one it does.
        let unknown = "UPDATE submissions SET record = json_set(record, '$.later', json('{\"kept\":[1]}')) WHERE id = 8;
            INSERT INTO record_ids VALUES(90, 'document');
            INSERT INTO documents VALUES(90,'aiden.later-doc',0,'','conversation',1,1,NULL,'{\"id\":90,\"kind\":\"aiden.later-doc\",\"scope\":{\"kind\":\"conversation\",\"conversationId\":1}}');
            INSERT INTO document_revisions VALUES(90,1,'base',7,'{\"new\":true}');
            UPDATE durable_metadata SET next_id = '91';";
        let unknown = if session == ELECTRON {
            unknown.replace("'aiden.later-doc',0,''", "'\"aiden.later-doc\"',0,'\"\"'")
        } else {
            unknown.to_owned()
        };
        let path = killed_session(session, folder.path(), &unknown);
        let settled_before = records(&path, "submissions")[&8].clone();
        let entries_before = records(&path, "entries");
        let (cut_off, waiting) = if session == ELECTRON { (13, [17, 18]) } else { (15, [20, 21]) };

        let sent = Arc::new(AtomicUsize::new(0));
        let models = FauxModels::new(vec![faux_text("I stopped there"), faux_text("first"), faux_text("second")]);
        let (harness, root) = open(&path, models, &sent);
        let resumed = root.resume(cut_off).await.unwrap().unwrap();
        assert_eq!(resumed.wait().await.unwrap().status, "done");
        assert_eq!(sent.load(Ordering::SeqCst), 0);
        for id in waiting {
            settled(&root, id).await;
        }
        harness.close().await.unwrap();

        assert_sound(&path);
        assert_eq!(records(&path, "submissions")[&8], settled_before);
        let entries_after = records(&path, "entries");
        assert!(entries_before.iter().all(|(id, entry)| entries_after.get(id) == Some(entry)));
        assert_eq!(
            strings(&path, "SELECT content FROM document_revisions WHERE document_id = 90"),
            [r#"{"new":true}"#]
        );
        assert_eq!(
            strings(&path, "SELECT kind FROM tasks WHERE status != 'terminal'"),
            [""; 0],
            "nothing is left running"
        );
        let live = "SELECT content FROM document_revisions r JOIN documents d ON d.id = r.document_id WHERE d.kind = 'pi.live' ORDER BY seq DESC LIMIT 1";
        assert_eq!(strings(&path, live), ["{}"]);
        // In the version the app that wrote the file still reads.
        let version = if session == ELECTRON_PI_1_10 { "4" } else { "3" };
        assert_eq!(strings(&path, LIVE_VERSIONS), [version]);
    }
}

/// rust-only: what the Electron app had saved of an answer when it was killed is kept, and the turn goes on
#[tokio::test]
async fn an_answer_the_electron_app_was_writing_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(ANSWERING, folder.path(), "");
    let sent = Arc::new(AtomicUsize::new(0));
    let (harness, root) = open(&path, FauxModels::new(vec![faux_text("Hello.")]), &sent);
    let kept = messages(&path, "assistant");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["stopReason"], "aborted");
    assert_eq!(
        kept[0]["content"],
        json!([
            { "type": "thinking", "thinking": "né😀".repeat(8) },
            { "type": "text", "text": "né😀".repeat(9) },
        ])
    );
    assert_eq!(root.resume(8).await.unwrap().unwrap().wait().await.unwrap().status, "done");
    harness.close().await.unwrap();
    assert_eq!(messages(&path, "assistant").len(), 2);
    assert_sound(&path);
}

/// rust-only: a running tool's output is saved as what it grew by and what its window dropped, and the
/// result of a call that was cut off keeps it, as Pi's does
#[tokio::test]
async fn what_a_cut_off_call_had_shown_is_kept() {
    let output = json!(["tools", 0, "output"]);
    let first = json!({ "severity": "info", "code": "note", "message": "first" });
    let second = json!({ "severity": "info", "code": "note", "message": "second" });
    let changes = live_changes(&[
        json!([["s", output, "zero 😀\none é\n"]]),
        json!([["a", output, "two\n"], ["s", ["tools", 0, "diagnostics"], [first]]]),
        // Eight UTF-16 units: the face is two of them.
        json!([["t", output, 8], ["a", "three\n"], ["s", ["tools", 0, "droppedBytes"], 10]]),
        json!([["s", ["tools", 0, "droppedLines"], 1], ["s", ["tools", 0, "diagnostics", 1], second]]),
    ]);
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(ELECTRON_V3, folder.path(), &changes);
    let sent = Arc::new(AtomicUsize::new(0));
    let models = FauxModels::new(vec![faux_text("I stopped there"), faux_text("first"), faux_text("second")]);
    let (harness, root) = open(&path, models, &sent);
    assert_eq!(root.resume(15).await.unwrap().unwrap().wait().await.unwrap().status, "done");
    harness.close().await.unwrap();
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    let results = messages(&path, "toolResult");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["content"][0], json!({ "type": "text", "text": "one é\ntwo\nthree\n" }));
    assert_eq!(results[0]["content"][1]["text"], "The tool call was interrupted before it finished.");
    let told = "SELECT json_extract(record, '$.data.diagnostics') FROM entries WHERE json_extract(record, '$.model[0].role') = 'toolResult'";
    let told: Vec<Value> = serde_json::from_str(&strings(&path, told)[0]).unwrap();
    assert_eq!(told[..2], [first, second]);
    assert_eq!(
        told.iter().map(|diagnostic| diagnostic["code"].as_str().unwrap()).collect::<Vec<_>>(),
        ["note", "note", "interrupted", "truncated"]
    );
    assert_sound(&path);
}

/// rust-only: a call starts over only when it began as `safe` and its tool still is
#[tokio::test]
async fn a_started_call_repeats_only_when_it_was_and_is_safe() {
    let safe = "UPDATE tasks SET record = json_set(record, '$.state.checkpoint.replay', 'safe') WHERE id = 18;";
    // This app keeps the calls a tool makes itself here; having some does not make their caller safe.
    let made_calls = "INSERT INTO record_ids VALUES(90, 'document');
        INSERT INTO documents VALUES(90,'aiden.nested-memos',1,'1','task',18,1,NULL,'{\"id\":90,\"kind\":\"aiden.nested-memos\",\"key\":\"1\",\"scope\":{\"kind\":\"task\",\"taskId\":18},\"history\":\"latest\",\"fork\":\"initial\",\"createdAt\":1}');
        INSERT INTO document_revisions VALUES(90,1,'base',1,'{}');
        UPDATE durable_metadata SET next_id = '91';";
    let interrupted = "The tool call was interrupted before it finished.";
    for (changes, now, runs, result) in [
        (safe, Some(ToolReplay::Safe), 1, "sent"),
        (safe, Some(ToolReplay::Unsafe), 0, interrupted),
        (safe, None, 0, interrupted),
        ("", Some(ToolReplay::Safe), 0, interrupted),
        (made_calls, Some(ToolReplay::Safe), 0, interrupted),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(ELECTRON_V3, folder.path(), changes);
        let sent = Arc::new(AtomicUsize::new(0));
        let registry = now.map_or_else(DurableRegistry::new, |replay| mail_registry(&sent, replay));
        let models = FauxModels::new(vec![faux_text("I stopped there"), faux_text("first"), faux_text("second")]);
        let (harness, root) = open_with(&path, models, registry);
        assert_eq!(root.resume(15).await.unwrap().unwrap().wait().await.unwrap().status, "done");
        harness.close().await.unwrap();
        assert_eq!(sent.load(Ordering::SeqCst), runs, "{now:?} {changes}");
        assert_eq!(messages(&path, "toolResult")[0]["content"][0]["text"], result, "{now:?} {changes}");
        assert_sound(&path);
    }
}

/// rust-only: a file this app creates has exactly the tables Pi Durable's own has
#[tokio::test]
async fn a_new_session_has_pi_durables_tables_and_is_sound_at_every_step() {
    let folder = tempfile::tempdir().unwrap();
    let electron = killed_session(ELECTRON_V3, folder.path(), "");
    let path = folder.path().join("new").join("session.sqlite");
    let sent = Arc::new(AtomicUsize::new(0));
    let call = faux_tool_use(vec![faux_call("call-1", "send_mail", json!({ "to": "a@example.com" }))]);
    let (harness, root) = open(&path, FauxModels::new(vec![call, faux_text("Sent."), faux_text("Again.")]), &sent);
    assert_eq!(schema(&path), schema(&electron));
    assert_sound(&path);
    for (id, words) in [("a", "send it"), ("b", "again")] {
        let submission = root.submit(SubmitInput::input(words).with_request_id(id)).await.unwrap();
        assert_eq!(submission.wait().await.unwrap().status, "done");
        assert_sound(&path);
    }
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    harness.close().await.unwrap();
    assert_sound(&path);
    let kinds = "SELECT json_extract(record, '$.kind') FROM entries ORDER BY id";
    assert_eq!(
        strings(&path, kinds),
        ["pi.user", "pi.assistant", "pi.tool-result", "pi.assistant", "pi.user", "pi.assistant"]
    );
    let model = "SELECT content FROM document_revisions r JOIN documents d ON d.id = r.document_id WHERE d.kind = 'pi.agent' ORDER BY seq DESC LIMIT 1";
    let model: Value = serde_json::from_str(&strings(&path, model)[0]).unwrap();
    assert_eq!(model["model"], json!({ "provider": "faux", "modelId": "faux-1" }), "the other app asks the same model");
}

/// rust-only: older schemas are brought up as Pi Durable does it, whoever got there first
#[test]
fn an_older_schema_is_upgraded_in_place() {
    for changes in [AS_SCHEMA_1, "", PLAIN_INDEXED_STRINGS] {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(ELECTRON, folder.path(), changes);
        let entries = records(&path, "entries");
        let storage = SqliteDurableStorage::open_file(&path).unwrap();
        assert_eq!(storage.submission_input(17).unwrap().unwrap().content, json!("waiting one"), "{changes}");
        let done = storage.submission_by_request("root", "desk-1").unwrap().unwrap();
        assert_eq!((done.status.as_str(), done.answer), ("done", Some(11)), "{changes}");
        drop(storage);
        assert_eq!(strings(&path, "SELECT CAST(version AS TEXT) FROM durable_schema"), ["3"], "{changes}");
        assert!(records(&path, "entries") == entries, "{changes}");
        assert_sound(&path);
    }
}

/// rust-only: what a newer app wrote is refused with every byte of it kept, its log included
#[test]
fn a_session_this_version_cannot_read_whole_is_not_touched() {
    for changes in [
        "UPDATE durable_schema SET version = 4;",
        "UPDATE durable_schema SET version = 0;",
        // Pi's `StoreStorage` layout, which Aiden never writes for a Bot.
        "DROP TABLE durable_schema; DROP TABLE durable_metadata; CREATE TABLE chord_documents (id INTEGER);",
        // A newer document, task or kind of task.
        "UPDATE document_revisions SET version = 5 WHERE document_id = 2;",
        "UPDATE document_revisions SET version = 2 WHERE document_id = 3;",
        "UPDATE document_revisions SET version = 2 WHERE document_id = 19;",
        "UPDATE tasks SET record = json_set(record, '$.version', 4) WHERE id = 16;",
        "UPDATE tasks SET record = json_set(record, '$.version', 6) WHERE id = 18;",
        "UPDATE tasks SET kind = 'pi.later', record = json_set(record, '$.kind', 'pi.later') WHERE id = 18;",
        // An entry that rewrites earlier ones.
        "UPDATE entries SET record = json_set(record, '$.edits', json('[{\"entry\":7}]')) WHERE id = 14;",
        "UPDATE entries SET record = json_set(record, '$.edits', json('[{\"target\":7,\"action\":\"omit\"}]')) WHERE id = 10;",
        "UPDATE entries SET record = json_set(record, '$.edits', json('[{\"target\":10,\"action\":\"replace\",\"messages\":[]}]')) WHERE id = 10;",
    ] {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(ELECTRON_V3, folder.path(), changes);
        let before = bytes_of(&path);
        let refused = SqliteDurableStorage::open_file(&path).err();
        assert!(refused.is_some_and(|error| !error.is_corrupt_database()), "{changes}");
        assert!(bytes_of(&path) == before, "{changes}");
        let message = json!({ "role": "assistant", "content": [] });
        assert!(record_bot_partial_answer_at(&path, &message).is_err(), "{changes}");
        assert!(bytes_of(&path) == before, "{changes}");
    }
}

/// rust-only: a session of an older schema that cannot be brought up to date is left as it is too
#[test]
fn an_older_session_that_cannot_be_upgraded_is_not_touched() {
    for changes in [
        // Names plain text cannot hold.
        r#"UPDATE submissions SET request_id = '"desk\u0000"' WHERE id = 17;"#,
        r#"UPDATE submissions SET request_id = '"desk\ud83d"' WHERE id = 17;"#,
        // A change that does not fit the running turn.
        "UPDATE durable_metadata SET next_seq = 90; INSERT INTO document_revisions
             SELECT id, 50, 'delta', 3, '[[\"a\",[\"nowhere\"],\"x\"]]' FROM documents WHERE kind = '\"pi.live\"';",
    ] {
        for schema in ["", AS_SCHEMA_1] {
            let folder = tempfile::tempdir().unwrap();
            let path = killed_session(ELECTRON, folder.path(), &format!("{changes}{schema}"));
            let before = bytes_of(&path);
            assert!(SqliteDurableStorage::open_file(&path).is_err(), "{changes}");
            assert!(bytes_of(&path) == before, "{changes}");
        }
    }
}

/// rust-only: saving a partial answer never creates a session file
#[test]
fn a_partial_answer_without_a_session_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("session.sqlite");
    assert!(record_bot_partial_answer_at(&path, &json!({ "role": "assistant", "content": [] })).is_err());
    assert!(clear_bot_partial_answer_at(&path).is_err());
    assert!(!path.exists());
}

/// rust-only: documents that do not hold together are refused, not guessed at
#[test]
fn a_session_with_broken_documents_is_refused() {
    let output = json!(["tools", 0, "output"]);
    let shown = json!([["s", output, "a😀"]]);
    let mut broken = vec![
        // A waiting message whose words are gone.
        "DELETE FROM document_revisions WHERE document_id = 3 AND kind = 'base';".to_owned(),
        // A change that does not fit what it changes.
        "UPDATE document_revisions SET content = '[[\"p\",[\"nowhere\"],0,0,[]]]' WHERE document_id = 3 AND seq = 17;"
            .to_owned(),
        // A change of another version than the value it changes.
        "UPDATE document_revisions SET version = 2 WHERE document_id = 2 AND kind = 'delta';".to_owned(),
    ];
    broken.extend(
        [
            // Half of a character is no text.
            json!([["t", output, 2]]),
            json!([["t", output, -1]]),
            json!([["a", output, 1]]),
            json!([["a", ["tools", 0], "x"]]),
            json!([["a", [], "x"]]),
            json!([["s", ["tools", 2], {}]]),
            json!([["d", ["tools", 1]]]),
            json!([["later", output, "x"]]),
        ]
        .map(|change| live_changes(&[shown.clone(), change])),
    );
    for changes in &broken {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(ELECTRON_V3, folder.path(), changes);
        assert!(SqliteDurableStorage::open_file(&path).is_err(), "{changes}");
        assert_eq!(records(&path, "submissions").len(), 4);
    }
}

/// rust-only: a newer version of Aiden is named, and the file is never taken for a damaged one
#[test]
fn a_refused_session_says_to_update() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(ELECTRON_V3, folder.path(), "UPDATE durable_schema SET version = 4;");
    let refused = SqliteDurableStorage::open_file(&path).err().unwrap();
    assert!(matches!(refused, DurableError::ForeignSession));
    assert!(refused.to_string().contains("newer version of Aiden"), "{refused}");
}

/// rust-only: sessions of the unreleased builds that had tables of their own move over once
#[test]
fn a_session_of_an_unreleased_build_moves_over_and_keeps_a_copy() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("session.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("../fixtures/unreleased-session.sql")).unwrap();
    drop(conn);
    let storage = SqliteDurableStorage::open_file(&path).unwrap();
    let texts: Vec<Value> =
        storage.active_context("root", None).unwrap().into_iter().map(|mut e| e.model[0]["content"].take()).collect();
    assert_eq!(texts, [json!("hello"), json!([{ "type": "text", "text": "hi" }]), json!("second")]);
    let done = storage.submission_by_request("root", "a").unwrap().unwrap();
    assert_eq!((done.status.as_str(), done.answer.is_some()), ("done", true));
    let cut_off = storage.submission_by_request("root", "b").unwrap().unwrap();
    assert_eq!(
        (cut_off.status.as_str(), cut_off.reason.as_deref(), cut_off.tools_started),
        ("unanswered", Some("interrupted"), true)
    );
    let waiting = storage.submission_by_request("root", "c").unwrap().unwrap();
    let input = storage.submission_input(waiting.id).unwrap().unwrap();
    assert_eq!((input.content, input.when_busy.as_deref()), (json!("later"), Some("steer")));
    assert_eq!(storage.docs("root").unwrap()["aiden.resume-operations:root"]["receipts"][0]["id"], "r-1");
    drop(storage);
    assert_sound(&path);
    let copy = folder.path().join("session.sqlite.rust.bak");
    assert_eq!(strings(&copy, "SELECT count(*) || '' FROM entries"), ["3"]);
    // Opening it again changes nothing more.
    drop(SqliteDurableStorage::open_file(&path).unwrap());
    assert!(!folder.path().join("session.sqlite.rust-2.bak").exists());
}

/// rust-only: request ids the Electron app's storage refuses are refused here too
#[test]
fn an_empty_or_nul_request_id_is_refused() {
    let storage = SqliteDurableStorage::open_memory().unwrap();
    for request_id in ["", "a\0b"] {
        assert!(storage.submission_by_request("root", request_id).is_err());
        assert!(storage.append_entry_once("root", request_id, "aiden.note", json!({})).is_err());
        let input = SubmitInput::input("hello").with_request_id(request_id);
        assert!(storage.create_submission("root", &input, "queued").is_err());
    }
}

/// Answers nothing until it is stopped.
struct Hangs;
impl DurableModelProvider for Hangs {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        Box::pin(async move {
            signal.cancelled().await;
            Err("aborted".to_owned())
        })
    }
}

/// Run Pi Durable itself on `path`: open it, let it finish what is open, then say `words` to it.
fn pi_durable(path: &Path, words: &str) -> Value {
    run_pi_durable(path, &[words])
}

fn run_pi_durable(path: &Path, words: &[&str]) -> Value {
    let env = aiden_core::EnvSnapshot::capture_all();
    let modules = env.get("AIDEN_PI_NODE_MODULES").expect("AIDEN_PI_NODE_MODULES: a node_modules folder");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pi-durable.mjs");
    let ran = std::process::Command::new("node").arg(script).arg(modules).arg(path).args(words).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    serde_json::from_slice(&ran.stdout).unwrap()
}

fn texts(answer: &Value) -> Vec<&str> {
    answer["texts"].as_array().unwrap().iter().filter_map(Value::as_str).collect()
}

/// rust-only: the real library continues what this app wrote, and this app continues that. Run with
/// `AIDEN_PI_NODE_MODULES=<node_modules with pi-durable 1.8.0 or 1.10.0> cargo test -p aiden-bot-runtime -- --ignored pi_durable`.
#[tokio::test]
#[ignore = "needs node and an installed @earendil-works/pi-durable"]
async fn pi_durable_reads_and_continues_what_this_app_wrote() {
    let folder = tempfile::tempdir().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let mail = || faux_tool_use(vec![faux_call("call-1", "send_mail", json!({ "to": "a@example.com" }))]);

    // A finished conversation goes back and forth.
    let path = folder.path().join("finished.sqlite");
    let (harness, root) = open(&path, FauxModels::new(vec![mail(), faux_text("Sent.")]), &sent);
    root.submit(SubmitInput::input("one").with_request_id("one")).await.unwrap().wait().await.unwrap();
    harness.close().await.unwrap();
    let there = pi_durable(&path, "two");
    assert_eq!((&there["open"], &there["ran"]), (&json!([]), &json!(0)), "{there}");
    assert_eq!(texts(&there), ["one", "", "sent", "Sent.", "two", "pi: two"]);
    assert_sound(&path);
    let models = FauxModels::new(vec![faux_text("Three.")]);
    let (harness, root) = open(&path, Arc::<FauxModels>::clone(&models), &sent);
    let again = root.submit(SubmitInput::input("two").with_request_id("pi-two")).await.unwrap();
    assert_eq!(again.wait().await.unwrap().status, "done", "a request id the other app answered");
    root.submit(SubmitInput::input("three")).await.unwrap().wait().await.unwrap();
    assert_eq!(models.calls(), 1);
    assert!(format!("{:?}", models.messages.lock().unwrap()[0]).contains("pi: two"));
    harness.close().await.unwrap();
    assert_sound(&path);

    // Closed while the model was being asked, with one message waiting: both are answered there.
    let path = folder.path().join("asking.sqlite");
    let (harness, root) = open(&path, Arc::new(Hangs), &sent);
    let _asked = root.submit(SubmitInput::input("one")).await.unwrap();
    let _waits = root.submit(SubmitInput::input("behind")).await.unwrap();
    harness.close().await.unwrap();
    assert_sound(&path);
    let there = pi_durable(&path, "two");
    assert_eq!(there["open"].as_array().unwrap().len(), 2, "{there}");
    assert_eq!(texts(&there), ["one", "pi: one", "behind", "pi: behind", "two", "pi: two"]);
    assert_sound(&path);

    // Closed inside an unsafe tool: Pi Durable ends the call and never runs it again.
    let path = folder.path().join("calling.sqlite");
    let started = Arc::new(AtomicUsize::new(0));
    let runs = Arc::clone(&started);
    let registry = mail_registry(&sent, ToolReplay::Unsafe);
    let mut hanging = registry.tool("send_mail").unwrap();
    hanging.execute = Arc::new(move |_, _, signal| {
        runs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            signal.cancelled().await;
            Err("stopped".into())
        })
    });
    registry.replace_extension(DurableExtension { name: "mail".to_owned(), tools: vec![hanging] });
    let two_calls = faux_tool_use(vec![
        faux_call("call-1", "send_mail", json!({ "to": "a@example.com" })),
        faux_call("call-2", "send_mail", json!({ "to": "b@example.com" })),
    ]);
    let storage = SqliteDurableStorage::open_file(&path).unwrap();
    let harness = DurableHarness::open(storage, DurableHarnessOptions::new(FauxModels::new(vec![two_calls]), registry));
    let root = harness.root(faux_config()).unwrap();
    let _calling = root.submit(SubmitInput::input("mail both")).await.unwrap();
    wait_until(|| started.load(Ordering::SeqCst) == 1).await;
    harness.close().await.unwrap();
    assert_sound(&path);
    let there = pi_durable(&path, "two");
    assert_eq!(there["ran"], json!(1), "only the call that had not begun: {there}");
    assert_eq!(texts(&there).last(), Some(&"pi: two"));
    assert_sound(&path);
}

/// rust-only: a session the real library left in the middle of an answer, or of a tool's output, opens here
/// with what its own reading of the changes gives. Run like the test above.
#[tokio::test]
#[ignore = "needs node and an installed @earendil-works/pi-durable"]
async fn what_pi_durable_was_writing_when_it_stopped_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));

    let path = folder.path().join("answer.sqlite");
    let left = run_pi_durable(&path, &["one", "answer"]);
    assert_eq!(left["verbs"], json!(["s", "a", "p"]));
    let (harness, root) = open(&path, FauxModels::new(vec![faux_text("One.")]), &sent);
    let kept = messages(&path, "assistant");
    assert_eq!(kept[0]["content"], left["live"]["generation"]["message"]["content"]);
    assert_eq!(kept[0]["content"].as_array().unwrap().len(), 2);
    let asked = root.submit(SubmitInput::input("one").with_request_id("pi-one")).await.unwrap();
    assert_eq!(root.resume(asked.record.id).await.unwrap().unwrap().wait().await.unwrap().status, "done");
    harness.close().await.unwrap();
    assert_sound(&path);
    assert_eq!(texts(&pi_durable(&path, "two")).last(), Some(&"pi: two"));

    let path = folder.path().join("tool.sqlite");
    let left = run_pi_durable(&path, &["one", "tool"]);
    assert_eq!(left["verbs"], json!(["s", "a", "t"]));
    let (harness, root) = open(&path, FauxModels::new(vec![faux_text("One.")]), &sent);
    let asked = root.submit(SubmitInput::input("one").with_request_id("pi-one")).await.unwrap();
    assert_eq!(root.resume(asked.record.id).await.unwrap().unwrap().wait().await.unwrap().status, "done");
    harness.close().await.unwrap();
    assert_eq!(sent.load(Ordering::SeqCst), 0, "the mail Pi had begun is not sent again");
    assert_eq!(messages(&path, "toolResult")[0]["content"][0]["text"], left["live"]["tools"][0]["output"]);
    assert_sound(&path);
    assert_eq!(texts(&pi_durable(&path, "two")).last(), Some(&"pi: two"));
}
