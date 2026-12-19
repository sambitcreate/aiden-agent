//! port-of: main/services/pi-session-v4-upgrade.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::journal::{JournalSession, convert_old_pi_v4_journal, upgrade_old_pi_v4_file};
use aiden_agent_runtime::session::SessionPort;
use aiden_compaction::PiCompactionSessionStore;
use aiden_core::{RandomIds, SystemClock};
use aiden_json::{Value, json};
use tempfile::TempDir;

fn store(root: &Path) -> PiCompactionSessionStore {
    PiCompactionSessionStore::new(root, Arc::new(SystemClock::new()), Arc::new(RandomIds))
}

fn lines(records: &[Value]) -> String {
    records.iter().map(|record| aiden_json::to_string(record) + "\n").collect()
}

fn write(path: &Path, text: &str, mode: u32) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn backup_of(journal: &Path) -> PathBuf {
    PathBuf::from(format!("{}.pi084-backup", journal.display()))
}

fn parsed(journal: &Path) -> Vec<Value> {
    fs::read_to_string(journal).unwrap().lines().map(|line| aiden_json::parse(line).unwrap()).collect()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn old_header(id: &str, metadata: bool) -> Value {
    let mut header = json!({"kind": "header", "version": 4, "id": id, "createdAt": 1, "cwd": "/tmp"});
    if metadata && let Some(object) = header.as_object_mut() {
        object.insert("metadata", json!({"kind": "aiden-chat-compaction-v1", "chatId": id}));
    }
    header
}

/// `old`'s journal: one saved user message on the main lane, then `rest`.
fn old_journal(content: &str, rest: &[Value]) -> (TempDir, PathBuf, String) {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("--legacy--");
    fs::create_dir(&directory).unwrap();
    let mut records = vec![
        old_header("old", true),
        json!({"kind": "entry", "seq": 1, "id": "first", "parentId": null, "timestamp": 2,
            "type": "message", "message": {"role": "user", "content": content, "timestamp": 2}}),
        json!({"kind": "lane", "seq": 2, "lane": "main", "leafId": "first"}),
    ];
    records.extend_from_slice(rest);
    let original = lines(&records);
    let journal = directory.join("old.jsonl");
    write(&journal, &original, 0o600);
    (root, journal, original)
}

async fn context(session: &JournalSession) -> String {
    format!("{:?}", session.branch().await.unwrap())
}

/// ts: old Pi v4 journals upgrade with an exact backup and retain branch context
#[tokio::test]
async fn old_journals_upgrade_with_an_exact_backup() {
    let (root, journal, original) = old_journal("Keep this", &[]);
    let store = store(root.path());
    let session = store.open_chat("old").await.unwrap();
    assert_eq!(session.path(), journal, "promoted in place");
    assert_eq!(session.branch().await.unwrap().len(), 1);
    assert!(context(&session).await.contains("Keep this"));
    let backup = backup_of(&journal);
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    assert_eq!(mode(&backup), 0o600);
    let header = &parsed(&journal)[0];
    assert_eq!(header.get("v").and_then(Value::as_f64), Some(4.0));
    assert_eq!(header.get("storageVersion").and_then(Value::as_f64), Some(1.0));
    store.delete_chat("old").await.unwrap();
    assert!(!journal.exists());
    assert!(!backup.exists());
}

/// ts: old Pi v4 upgrade preserves an interrupted operation and its transcript
#[tokio::test]
async fn upgrade_preserves_an_interrupted_operation() {
    let started = json!({"kind": "record", "seq": 3, "id": "operation", "lane": "main", "type": "operation_started",
        "timestamp": 3, "sourceLeafId": "first",
        "intent": {"kind": "navigation", "targetId": "first", "summarize": false}});
    let (root, journal, original) = old_journal("Recover this", &[started]);
    let session = store(root.path()).open_chat("old").await.unwrap();
    assert!(context(&session).await.contains("Recover this"));
    assert_eq!(fs::read_to_string(backup_of(&journal)).unwrap(), original);
    let writes = parsed(&journal);
    let legacy: Vec<&Value> = writes
        .iter()
        .filter(|write| text(write, "namespace") == Some("aiden.pi-legacy-record"))
        .filter_map(|write| write.get("value"))
        .collect();
    let types: Vec<_> = legacy.iter().filter_map(|value| text(value, "type")).collect();
    assert_eq!(types, ["operation_started", "operation_finished"], "reconciled, not left open");
    assert_eq!(
        *legacy[1],
        json!({"kind": "record", "id": "pi087-upgrade-recovered-operation", "lane": "main",
            "type": "operation_finished", "timestamp": 3, "runId": "operation", "outcome": "aborted",
            "recoveredBy": "aiden-pi-0.87.1-upgrade"})
    );
    let tip = writes.iter().rfind(|write| text(write, "namespace") == Some("pi.branch.tip")).unwrap();
    assert_eq!((text(tip, "key"), text(tip, "value")), (Some("main"), Some("first")));

    // The recovered chat keeps working: a new turn appends after the recovered tip and survives a
    // fresh process opening the promoted journal.
    session.append_message(&AgentMessage::user_text("After recovery", 4.0)).await.unwrap();
    let reopened = store(root.path()).open_chat("old").await.unwrap();
    assert_eq!(reopened.branch().await.unwrap().len(), 2);
    let saved = context(&reopened).await;
    assert!(saved.find("Recover this").unwrap() < saved.find("After recovery").unwrap());
}

fn operation(id: &str, seq: u32) -> Value {
    json!({"kind": "record", "seq": seq, "id": id, "lane": "main", "type": "operation_started", "timestamp": seq,
        "sourceLeafId": null, "intent": {"kind": "navigation", "targetId": null, "summarize": false}})
}

fn finished(id: &str, run_id: &str, seq: u32) -> Value {
    json!({"kind": "record", "seq": seq, "id": id, "lane": "main", "type": "operation_finished", "timestamp": seq,
        "runId": run_id, "outcome": "completed"})
}

/// The operations a conversion had to close itself.
fn interrupted(records: &[Value]) -> Result<Vec<String>, String> {
    let mut all = vec![old_header("old", false)];
    all.extend_from_slice(records);
    let journal = convert_old_pi_v4_journal(&lines(&all)).map_err(|error| error.0)?;
    Ok(journal
        .lines()
        .filter_map(|line| aiden_json::parse(line).ok()?.get("value").cloned())
        .filter(|value| value.get("recoveredBy").is_some())
        .filter_map(|value| text(&value, "runId").map(str::to_owned))
        .collect())
}

/// ts: legacy operation reconciliation mirrors the 0.84.4 open-operation state
#[test]
fn operation_reconciliation_mirrors_the_old_open_state() {
    let none: [&str; 0] = [];
    assert_eq!(interrupted(&[operation("a", 1), finished("a-done", "a", 2)]).unwrap(), none);
    assert_eq!(interrupted(&[operation("a", 1), finished("a-done", "a", 2), operation("b", 3)]).unwrap(), ["b"]);
    let other = interrupted(&[operation("a", 1), finished("x-done", "unknown", 2)]).unwrap();
    assert_eq!(other, ["a"], "a finish for another operation does not close this one");
    let duplicate = interrupted(&[operation("a", 1), operation("a", 2)]).unwrap_err();
    assert!(duplicate.contains("duplicate record id"));
    let conflict = interrupted(&[operation("a", 1), operation("pi087-upgrade-recovered-a", 2)]).unwrap_err();
    assert!(conflict.contains("conflicting recovery record"));
}

/// ts: an existing identical rollback backup is restricted to the owner before promotion
#[test]
fn an_existing_backup_is_restricted_to_the_owner() {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("old.jsonl");
    let backup = backup_of(&journal);
    let original = lines(&[old_header("old", false)]);
    write(&journal, &original, 0o600);
    write(&backup, &original, 0o644);
    upgrade_old_pi_v4_file(&journal).unwrap();
    assert_eq!(mode(&backup), 0o600);
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);

    write(&journal, &original, 0o600);
    write(&backup, &format!("{original}{{\"different\":true}}\n"), 0o644);
    let error = upgrade_old_pi_v4_file(&journal).unwrap_err();
    assert!(error.0.contains("differs from the source journal"));
    assert_eq!(mode(&backup), 0o600, "a mismatched backup is still not left readable");
    assert_eq!(fs::read_to_string(&journal).unwrap(), original, "a mismatched backup blocks promotion");

    let fresh = root.path().join("fresh.jsonl");
    write(&fresh, &lines(&[old_header("fresh", false)]), 0o644);
    upgrade_old_pi_v4_file(&fresh).unwrap();
    assert_eq!(mode(&backup_of(&fresh)), 0o600, "a new backup never inherits the source mode");
}

/// ts: old Pi v4 header-only journals upgrade without a trailing newline
#[test]
fn header_only_journals_upgrade_without_a_trailing_newline() {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("old.jsonl");
    write(&journal, lines(&[old_header("old", false)]).trim_end(), 0o600);
    upgrade_old_pi_v4_file(&journal).unwrap();
    assert!(fs::read_to_string(&journal).unwrap().contains("\"storageVersion\":1"));
}

/// ts: old Pi v4 usage rows retain native usage totals and adjustment details
#[test]
fn usage_rows_retain_totals_and_details() {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("old.jsonl");
    let usage = json!({"input": 2, "output": 3, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 5,
        "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0, "total": 3}});
    let record = json!({"kind": "record", "seq": 1, "id": "usage-1", "lane": "main", "timestamp": 2, "type": "usage",
        "cause": "adjustment", "usage": usage.clone(), "details": {"reason": "correction"}});
    write(&journal, &lines(&[old_header("old", false), record]), 0o600);
    upgrade_old_pi_v4_file(&journal).unwrap();
    let writes = parsed(&journal);
    let saved = writes.iter().find(|write| text(write, "kind") == Some("usage")).unwrap().as_object().unwrap();
    let fields: BTreeMap<String, Value> = saved.iter().map(|(key, value)| (key.to_string(), value.clone())).collect();
    let expected = [
        ("kind", json!("usage")),
        ("seq", json!(1)),
        ("id", json!("usage-1")),
        ("usage", usage),
        ("adjustment", json!(true)),
        ("details", json!({"reason": "correction"})),
    ];
    assert_eq!(fields, expected.into_iter().map(|(key, value)| (key.to_owned(), value)).collect());
}

/// A current-format journal for `id` that no chat recorded ownership of.
fn unowned(root: &Path, id: &str) -> JournalSession {
    let path = root.join("--native--").join(format!("{id}.jsonl"));
    let (clock, ids) = (Arc::new(SystemClock::new()), Arc::new(RandomIds));
    JournalSession::create(path, id, root.display().to_string(), 1.0, None, clock, ids).unwrap()
}

fn journals(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| fs::read_dir(entry.unwrap().path()).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
        .collect()
}

/// ts: an ownership write whose rollback delete also fails stays retryable
#[tokio::test]
async fn a_journal_left_before_its_ownership_write_stays_retryable() {
    // A process stopped between creating the journal and recording its owner: the header is all
    // there is.
    let root = tempfile::tempdir().unwrap();
    drop(unowned(root.path(), "crashed"));
    let session = store(root.path()).open_chat("crashed").await.unwrap();
    assert_eq!(session.id(), "crashed");
    let owner = json!({"kind": "aiden-chat-compaction-v1", "chatId": "crashed"});
    assert_eq!(session.metadata(), Some(owner.clone()));
    assert_eq!(journals(root.path()).len(), 1, "the orphan was replaced, not duplicated");
    let again = store(root.path()).open_chat("crashed").await.unwrap();
    assert_eq!(again.metadata(), Some(owner), "and the ownership is saved");
}

/// ts: create never reclaims a same-id journal that holds data
#[tokio::test]
async fn a_same_id_journal_that_holds_data_is_never_reclaimed() {
    let root = tempfile::tempdir().unwrap();
    let existing = unowned(root.path(), "taken");
    existing.set_value("private", "note", json!("private")).unwrap();
    let error = store(root.path()).open_chat("taken").await.unwrap_err();
    assert!(error.to_string().contains("Session already exists"), "{error}");
    assert!(fs::read_to_string(existing.path()).unwrap().contains("private"));
    assert_eq!(journals(root.path()), [existing.path()]);
}
