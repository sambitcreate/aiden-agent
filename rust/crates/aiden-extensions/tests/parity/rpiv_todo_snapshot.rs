//! port-of: main/services/rpiv-todo/snapshot.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_extensions::rpiv_todo::{
    TodoAvailability, TodoReplaySession, TodoSnapshotViewV1, TodoUnavailableReason, create_todo_extension_runtime,
    load_durable_todo_snapshot,
};
use aiden_json::{Object, Value, json};
use async_trait::async_trait;

struct MemBranch(Arc<Mutex<Vec<Value>>>);

#[async_trait]
impl TodoReplaySession for MemBranch {
    async fn get_branch(&self) -> Result<Vec<Value>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
}

struct FailingBranch(String);

#[async_trait]
impl TodoReplaySession for FailingBranch {
    async fn get_branch(&self) -> Result<Vec<Value>, String> {
        Err(self.0.clone())
    }
}

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

/// ts: missing durable storage never supplies state from which to admit the task tool
#[tokio::test]
async fn missing_durable_storage_never_supplies_state_from_which_to_admit_the_task_tool() {
    for _ in 0..2 {
        let (snapshot, state) = load_durable_todo_snapshot("chat", None).await.unwrap();
        assert!(state.is_none());
        assert_eq!(
            snapshot,
            TodoSnapshotViewV1 {
                version: 1,
                chat_id: "chat".into(),
                availability: TodoAvailability::Unavailable,
                unavailable_reason: Some(TodoUnavailableReason::StorageNotEnabled),
                tasks: vec![],
            }
        );
    }
}

/// ts: durable empty storage can admit tasks and replay them on the next turn
#[tokio::test]
async fn durable_empty_storage_can_admit_tasks_and_replay_them_on_the_next_turn() {
    let branch = Arc::new(Mutex::new(Vec::<Value>::new()));
    let session = MemBranch(branch.clone());
    let (initial_snap, initial_state) = load_durable_todo_snapshot("chat", Some(&session)).await.unwrap();
    assert_eq!(initial_snap.availability, TodoAvailability::Ready);
    let initial_state = initial_state.expect("expected initial state");

    let runtime = create_todo_extension_runtime(initial_state, None).unwrap();
    let tool = runtime.extension.tools()[0].clone();
    let res = tool
        .execute(
            "call",
            obj(json!({ "action": "create", "subject": "Persist work" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    branch.lock().unwrap().push(json!({
        "type": "message",
        "message": {
            "role": "toolResult",
            "toolName": "todo",
            "details": res.details,
        }
    }));

    let (resumed_snap, resumed_state) = load_durable_todo_snapshot("chat", Some(&session)).await.unwrap();
    assert_eq!(resumed_snap.tasks[0].subject, "Persist work");
    assert_eq!(resumed_state.unwrap().next_id, 2);
}

/// ts: invalid newest snapshots stay empty and distinct from missing storage
#[tokio::test]
async fn invalid_newest_snapshots_stay_empty_and_distinct_from_missing_storage() {
    let branch = MemBranch(Arc::new(Mutex::new(vec![json!({
        "type": "message",
        "message": {
            "role": "toolResult",
            "toolName": "todo",
            "details": { "private": "never export" },
        }
    })])));
    let (snapshot, state) = load_durable_todo_snapshot("chat", Some(&branch)).await.unwrap();
    assert!(state.is_none());
    assert_eq!(snapshot.unavailable_reason, Some(TodoUnavailableReason::InvalidSnapshot));
    assert!(snapshot.tasks.is_empty());
    let debug = format!("{snapshot:?}");
    assert!(!debug.contains("private"));
    assert!(!debug.contains("never export"));
}

/// ts: storage read errors propagate rather than being reported as snapshot corruption
#[tokio::test]
async fn storage_read_errors_propagate_rather_than_being_reported_as_snapshot_corruption() {
    let session = FailingBranch("read failure".into());
    let err = load_durable_todo_snapshot("chat", Some(&session)).await.unwrap_err();
    assert_eq!(err, "read failure");
}
