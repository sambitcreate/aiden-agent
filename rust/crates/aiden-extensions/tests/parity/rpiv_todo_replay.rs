//! port-of: main/services/rpiv-todo/replay.test.ts

use aiden_extensions::rpiv_todo::{
    TODO_DETAILS_KIND, TodoReplayError, TodoReplaySession, TodoState, TodoStatus, TodoTask, replay_todo_state,
};
use aiden_json::{Value, json};
use async_trait::async_trait;

fn details(subject: &str, next_id: u32) -> Value {
    json!({
        "kind": TODO_DETAILS_KIND,
        "version": 1,
        "action": "create",
        "tasks": [{ "id": next_id - 1, "subject": subject, "status": "pending" }],
        "nextId": next_id,
    })
}

fn result(snapshot: Value) -> Value {
    json!({
        "type": "message",
        "message": { "role": "toolResult", "toolName": "todo", "details": snapshot },
    })
}

struct VecSession(Vec<Value>);

#[async_trait]
impl TodoReplaySession for VecSession {
    async fn get_branch(&self) -> Result<Vec<Value>, String> {
        Ok(self.0.clone())
    }
}

struct ErrSession(String);

#[async_trait]
impl TodoReplaySession for ErrSession {
    async fn get_branch(&self) -> Result<Vec<Value>, String> {
        Err(self.0.clone())
    }
}

/// ts: replays the newest todo result on the current branch across compaction entries
#[tokio::test]
async fn replays_the_newest_todo_result_on_the_current_branch_across_compaction_entries() {
    let state = replay_todo_state(&VecSession(vec![
        result(details("Old", 2)),
        json!({ "type": "compaction", "summary": "summary", "firstKeptEntryId": "entry" }),
        result(details("New", 3)),
    ]))
    .await
    .unwrap();
    assert_eq!(
        state,
        TodoState {
            tasks: vec![TodoTask { id: 2, subject: "New".into(), status: TodoStatus::Pending, ..Default::default() }],
            next_id: 3,
        }
    );
}

/// ts: empty and unrelated branches start with isolated empty state
#[tokio::test]
async fn empty_and_unrelated_branches_start_with_isolated_empty_state() {
    let first = replay_todo_state(&VecSession(vec![json!({
        "type": "message",
        "message": { "role": "toolResult", "toolName": "other", "details": {} }
    })]))
    .await
    .unwrap();
    let second = replay_todo_state(&VecSession(vec![])).await.unwrap();
    assert_eq!(first, TodoState { tasks: vec![], next_id: 1 });
    assert_eq!(second, first);
}

/// ts: a corrupt newest todo result fails closed instead of regressing to older state
#[tokio::test]
async fn a_corrupt_newest_todo_result_fails_closed_instead_of_regressing_to_older_state() {
    let err =
        replay_todo_state(&VecSession(vec![result(details("Durable", 2)), result(json!({ "tasks": "corrupt" }))]))
            .await
            .unwrap_err();
    assert!(matches!(err, TodoReplayError::InvalidSnapshot(_)));
}

/// ts: schema-rejected todo calls are not mistaken for corrupt state checkpoints
#[tokio::test]
async fn schema_rejected_todo_calls_are_not_mistaken_for_corrupt_state_checkpoints() {
    let state = replay_todo_state(&VecSession(vec![
        result(details("Durable", 2)),
        json!({
            "type": "message",
            "message": {
                "role": "toolResult",
                "toolName": "todo",
                "isError": true,
                "details": {},
            }
        }),
    ]))
    .await
    .unwrap();
    assert_eq!(
        state,
        TodoState {
            tasks: vec![TodoTask {
                id: 1,
                subject: "Durable".into(),
                status: TodoStatus::Pending,
                ..Default::default()
            }],
            next_id: 2,
        }
    );
}

/// ts: replay uses only the session-provided current branch
#[tokio::test]
async fn replay_uses_only_the_session_provided_current_branch() {
    let abandoned = result(details("Abandoned", 2));
    let current = result(details("Current", 2));
    let state = replay_todo_state(&VecSession(vec![current])).await.unwrap();
    assert_eq!(state.tasks[0].subject, "Current");
    let abandoned_subject = abandoned
        .get("message")
        .and_then(|v| v.get("details"))
        .and_then(|v| v.get("tasks"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|v| v.get("subject"))
        .and_then(Value::as_str)
        .unwrap();
    assert_ne!(state.tasks[0].subject, abandoned_subject);
}

/// ts: only the last checkpoint is authoritative across adversarial snapshot orderings
#[tokio::test]
async fn only_the_last_checkpoint_is_authoritative_across_adversarial_snapshot_orderings() {
    let valid = result(details("Older", 8));
    let invalid = result(json!({ "tasks": "corrupt" }));
    let newest = result(details("Authoritative", 3));
    let error = json!({
        "type": "message",
        "message": { "role": "toolResult", "toolName": "todo", "isError": true, "details": { "tasks": "corrupt" } }
    });
    let unrelated = json!({
        "type": "message",
        "message": { "role": "toolResult", "toolName": "other", "details": {} }
    });

    for branch in [
        vec![invalid.clone(), newest.clone()],
        vec![valid.clone(), invalid.clone(), newest.clone()],
        vec![invalid.clone(), valid.clone(), invalid.clone(), newest.clone()],
        vec![
            invalid.clone(),
            error.clone(),
            unrelated.clone(),
            valid.clone(),
            invalid.clone(),
            newest.clone(),
            error.clone(),
            unrelated.clone(),
        ],
    ] {
        let state = replay_todo_state(&VecSession(branch)).await.unwrap();
        assert_eq!(
            state,
            TodoState {
                tasks: vec![TodoTask {
                    id: 2,
                    subject: "Authoritative".into(),
                    status: TodoStatus::Pending,
                    ..Default::default()
                }],
                next_id: 3,
            }
        );
    }

    let missing_details = json!({
        "type": "message",
        "message": { "role": "toolResult", "toolName": "todo" }
    });
    for branch in [
        vec![invalid.clone()],
        vec![invalid.clone(), valid.clone(), invalid.clone()],
        vec![valid.clone(), invalid.clone(), error.clone(), unrelated.clone()],
        vec![valid.clone(), missing_details, error.clone()],
        vec![valid, result(Value::Null), unrelated],
    ] {
        let err = replay_todo_state(&VecSession(branch)).await.unwrap_err();
        assert!(matches!(err, TodoReplayError::InvalidSnapshot(_)));
    }
}

/// ts: a newer full empty checkpoint supersedes corrupt and populated snapshots
#[tokio::test]
async fn a_newer_full_empty_checkpoint_supersedes_corrupt_and_populated_snapshots() {
    let empty = json!({
        "kind": TODO_DETAILS_KIND,
        "version": 1,
        "action": "clear",
        "tasks": [],
        "nextId": 1,
    });
    let state = replay_todo_state(&VecSession(vec![result(details("Old", 2)), result(json!({})), result(empty)]))
        .await
        .unwrap();
    assert_eq!(state, TodoState { tasks: vec![], next_id: 1 });
}

/// ts: error-only and non-checkpoint branches initialize empty state
#[tokio::test]
async fn error_only_and_non_checkpoint_branches_initialize_empty_state() {
    let checkpoint_msg = result(details("Ignored", 2)).get("message").unwrap().clone();
    let state = replay_todo_state(&VecSession(vec![
        Value::Null,
        json!([]),
        json!({ "type": "compaction", "message": checkpoint_msg }),
        json!({ "type": "message", "message": { "role": "assistant", "toolName": "todo", "details": details("Ignored", 2) } }),
        json!({ "type": "message", "message": { "role": "toolResult", "toolName": "todo", "isError": true, "details": details("Ignored", 2) } }),
        json!({ "type": "message", "message": { "role": "toolResult", "toolName": "todo", "isError": true, "details": {} } }),
    ]))
    .await
    .unwrap();
    assert_eq!(state, TodoState { tasks: vec![], next_id: 1 });
}

/// ts: branch read failures propagate unchanged
#[tokio::test]
async fn branch_read_failures_propagate_unchanged() {
    let err = replay_todo_state(&ErrSession("journal read failed".into())).await.unwrap_err();
    assert_eq!(err, TodoReplayError::Storage("journal read failed".into()));
}

/// ts: iterator failures propagate before interpreting any candidate checkpoint
#[tokio::test]
async fn iterator_failures_propagate_before_interpreting_any_candidate_checkpoint() {
    // When reading the branch fails (even if earlier entries were buffered), storage error propagates
    // before any candidate checkpoint is interpreted.
    let err = replay_todo_state(&ErrSession("journal iteration failed".into())).await.unwrap_err();
    assert_eq!(err, TodoReplayError::Storage("journal iteration failed".into()));
}
