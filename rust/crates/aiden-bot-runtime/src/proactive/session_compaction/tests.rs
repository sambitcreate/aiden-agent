//! Which terminal tasks a batch may delete, and that it finds them without reading every record once
//! per candidate (main #1265).

use std::collections::BTreeMap;
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use tempfile::TempDir;

use super::*;

/// A session with nothing to do, in the tables Electron writes.
fn idle_session() -> (TempDir, PathBuf, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("session.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("../../../tests/fixtures/electron-session-pi110.sql")).unwrap();
    conn.execute_batch(
        "DELETE FROM tasks WHERE status != 'terminal';
         DELETE FROM submissions WHERE status IN ('queued', 'placed');",
    )
    .unwrap();
    compact_session_batch(&path, batch(1_000, 1_000)).unwrap();
    (folder, path, conn)
}

fn batch(batch_size: usize, retain_terminal_tasks: usize) -> SessionCompactionBatchOptions {
    SessionCompactionBatchOptions { batch_size, retain_terminal_tasks }
}

fn conversation(conn: &Connection, id: i64, owner_task: Option<i64>) {
    conn.execute(
        "INSERT INTO conversations (id, owner_conversation_id, owner_task_id, record) VALUES (?1, NULL, ?2, '{}')",
        params![id, owner_task],
    )
    .unwrap();
}

fn task(conn: &Connection, id: i64, conversation: i64, status: &str, owner: Option<i64>, pad: &str) {
    let mut record = serde_json::json!({ "id": id, "pad": pad });
    if let Some(owner) = owner {
        record["owner"] = serde_json::json!({ "taskId": owner });
    }
    conn.execute(
        "INSERT INTO tasks (id, conversation_id, kind, status, abort_requested, background, record)
         VALUES (?1, ?2, 'pi.generation', ?3, 0, 0, ?4)",
        params![id, conversation, status, record.to_string()],
    )
    .unwrap();
}

fn tasks_of(conn: &Connection, conversation: i64) -> Vec<i64> {
    let mut statement = conn.prepare("SELECT id FROM tasks WHERE conversation_id = ?1 ORDER BY id").unwrap();
    statement.query_map([conversation], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

/// main: compactSessionBatch prunes terminal tasks per conversation while protecting conversation, document, and child-task owners
#[test]
fn a_batch_prunes_each_conversation_and_keeps_every_task_that_owns_something() {
    let (_folder, path, conn) = idle_session();
    conversation(&conn, 101, None);
    conversation(&conn, 102, Some(5002));
    for id in 5001..=5008 {
        task(&conn, id, 101, "terminal", (id == 5008).then_some(5005), "");
    }
    for id in 6001..=6003 {
        task(&conn, id, 102, "terminal", None, "");
    }
    conn.execute_batch(
        "INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
         VALUES (9501, 'test.task-doc', 0, '', 'task', 5003, 1, NULL, '{\"id\":9501}'),
                (9502, 'test.conv-doc', 0, '', 'conversation', 5004, 1, NULL, '{\"id\":9502}');",
    )
    .unwrap();

    // A task that still runs stops the batch, and its parent is protected like any other.
    task(&conn, 7001, 101, "running", Some(5006), "");
    let blocked = compact_session_batch(&path, batch(100, 2)).unwrap();
    assert_eq!(blocked.skipped_reason, Some(SessionCompactionSkipReason::ActiveWork));
    conn.execute_batch("BEGIN").unwrap();
    conn.execute(PRUNE_TERMINAL_TASKS_SQL, params![2, 100]).unwrap();
    assert!(tasks_of(&conn, 101).contains(&5006));
    conn.execute_batch("ROLLBACK").unwrap();
    conn.execute("DELETE FROM tasks WHERE id = 7001", []).unwrap();

    let done = compact_session_batch(&path, batch(100, 2)).unwrap();
    assert_eq!((done.skipped_reason, done.pruned_terminal_tasks), (None, 4));
    assert_eq!(tasks_of(&conn, 101), [5002, 5003, 5005, 5007, 5008]);
    assert_eq!(tasks_of(&conn, 102), [6002, 6003]);
}

/// main: compactSessionBatch prunes terminal tasks when no task has owner.taskId (empty child_owners CTE)
#[test]
fn a_batch_prunes_when_no_task_has_an_owner() {
    let (_folder, path, conn) = idle_session();
    conn.execute("UPDATE tasks SET record = json_remove(record, '$.owner')", []).unwrap();
    conversation(&conn, 201, None);
    for id in 8001..=8005 {
        task(&conn, id, 201, "terminal", None, "");
    }
    let done = compact_session_batch(&path, batch(100, 2)).unwrap();
    assert_eq!((done.skipped_reason, done.pruned_terminal_tasks), (None, 3));
    assert_eq!(tasks_of(&conn, 201), [8004, 8005]);
}

/// main: compactSessionBatch prunes 1,000+ terminal tasks in sub-second time using a materialized child_owners CTE without a correlated tasks scan
#[test]
fn a_long_chat_is_pruned_without_reading_all_records_for_each_task() {
    let (_folder, path, conn) = idle_session();
    conversation(&conn, 301, None);
    let pad = "p".repeat(512);
    let mut parents = Vec::new();
    conn.execute_batch("BEGIN").unwrap();
    for index in 0..1_200 {
        let id = 10_000 + index;
        let parent = (index > 0 && index % 25 == 0).then_some(id - 1);
        parents.extend(parent);
        task(&conn, id, 301, "terminal", parent, &pad);
    }
    conn.execute_batch("COMMIT").unwrap();

    let mut explain = conn.prepare(&format!("EXPLAIN QUERY PLAN {PRUNE_TERMINAL_TASKS_SQL}")).unwrap();
    let plan: BTreeMap<i64, (i64, String)> = explain
        .query_map(params![50, 100], |row| Ok((row.get(0)?, (row.get(1)?, row.get(3)?))))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(explain);
    assert!(plan.values().any(|(_, detail)| detail.contains("MATERIALIZE child_owners")), "{plan:?}");
    assert!(plan.values().any(|(_, detail)| detail.contains("SCAN child")), "{plan:?}");
    for (parent, detail) in plan.values().filter(|(_, detail)| detail.contains("SCAN child")) {
        let mut above = plan.get(parent);
        while let Some((next, step)) = above {
            assert!(!step.contains("CORRELATED"), "{detail} under {step}: {plan:?}");
            above = plan.get(next);
        }
    }

    let clock = SystemClock::new();
    let started = clock.monotonic();
    let done = compact_session_batch(&path, batch(100, 50)).unwrap();
    let took = clock.monotonic() - started;
    assert_eq!((done.skipped_reason, done.pruned_terminal_tasks, done.has_more), (None, 100, true));
    assert!(took < Duration::from_secs(1), "{took:?}");
    let left = tasks_of(&conn, 301);
    assert!(parents.iter().all(|parent| left.contains(parent)));
}
