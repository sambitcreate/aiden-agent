//! port-of: main/services/rpiv-todo/reducer.test.ts

use std::collections::BTreeMap;

use aiden_extensions::rpiv_todo::{TodoState, TodoStatus, TodoTask, apply_todo};
use aiden_json::{Value, json};

fn empty() -> TodoState {
    TodoState { tasks: vec![], next_id: 1 }
}

fn obj(v: Value) -> aiden_json::Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

/// ts: create sanitizes display text and returns a complete versioned snapshot
#[test]
fn create_sanitizes_display_text_and_returns_a_complete_versioned_snapshot() {
    let result = apply_todo(
        &empty(),
        &obj(json!({
            "action": "create",
            "subject": "  Write\n tests\u{202e}  ",
            "activeForm": "writing\ttests",
            "metadata": { "lane": "backend" },
        })),
    );
    assert!(result.details.error.is_none());
    assert_eq!(result.state.tasks[0].subject, "Write  tests");
    assert_eq!(result.state.tasks[0].active_form.as_deref(), Some("writing tests"));
    assert_eq!(
        result.details.tasks[0].metadata.as_ref().and_then(|m| m.get("lane")).and_then(Value::as_str),
        Some("backend"),
    );
    assert_eq!(result.details.next_id, 2);
}

/// ts: rejections are in-band, preserve state exactly, and reject a second active task
#[test]
fn rejections_are_in_band_preserve_state_exactly_and_reject_a_second_active_task() {
    let initial = TodoState {
        tasks: vec![
            TodoTask { id: 1, subject: "First".into(), status: TodoStatus::InProgress, ..Default::default() },
            TodoTask { id: 2, subject: "Second".into(), status: TodoStatus::Pending, ..Default::default() },
        ],
        next_id: 3,
    };
    let result = apply_todo(&initial, &obj(json!({ "action": "update", "id": 2, "status": "in_progress" })));
    assert!(result.content.starts_with("Error:"));
    assert!(result.details.error.as_deref().unwrap_or("").contains("already in_progress"));
    assert_eq!(result.state, initial);
    assert_eq!(result.details.tasks, initial.tasks);
}

/// ts: dependency updates reject dangling, deleted, self, and cyclic edges before mutation
#[test]
fn dependency_updates_reject_dangling_deleted_self_and_cyclic_edges_before_mutation() {
    let initial = TodoState {
        tasks: vec![
            TodoTask { id: 1, subject: "One".into(), status: TodoStatus::Pending, ..Default::default() },
            TodoTask {
                id: 2,
                subject: "Two".into(),
                status: TodoStatus::Pending,
                blocked_by: Some(vec![1]),
                ..Default::default()
            },
            TodoTask { id: 3, subject: "Deleted".into(), status: TodoStatus::Deleted, ..Default::default() },
        ],
        next_id: 4,
    };
    for (id, needle) in [(99, "not found"), (3, "deleted"), (2, "itself")] {
        let result = apply_todo(&initial, &obj(json!({ "action": "update", "id": 2, "addBlockedBy": [id] })));
        assert!(
            result.details.error.as_deref().unwrap_or("").contains(needle),
            "expected error containing {needle}, got {:?}",
            result.details.error
        );
        assert_eq!(result.state, initial);
    }
    let cycle = apply_todo(&initial, &obj(json!({ "action": "update", "id": 1, "addBlockedBy": [2] })));
    assert!(cycle.details.error.as_deref().unwrap_or("").contains("cycle"));
    assert_eq!(cycle.state, initial);
}

/// ts: delete preserves tombstone references and clear deliberately resets ids
#[test]
fn delete_preserves_tombstone_references_and_clear_deliberately_resets_ids() {
    let initial = TodoState {
        tasks: vec![
            TodoTask { id: 1, subject: "Dependency".into(), status: TodoStatus::Pending, ..Default::default() },
            TodoTask {
                id: 2,
                subject: "Consumer".into(),
                status: TodoStatus::Pending,
                blocked_by: Some(vec![1]),
                ..Default::default()
            },
        ],
        next_id: 3,
    };
    let deleted = apply_todo(&initial, &obj(json!({ "action": "delete", "id": 1 })));
    assert!(deleted.details.error.is_none());
    assert_eq!(deleted.state.tasks[0].status, TodoStatus::Deleted);
    assert_eq!(deleted.state.tasks[1].blocked_by.as_deref(), Some(&[1][..]));

    let cleared = apply_todo(&deleted.state, &obj(json!({ "action": "clear" })));
    assert_eq!(cleared.state, TodoState { tasks: vec![], next_id: 1 });
}

/// ts: metadata updates merge keys and null deletes an existing key
#[test]
fn metadata_updates_merge_keys_and_null_deletes_an_existing_key() {
    let mut initial_meta = BTreeMap::new();
    initial_meta.insert("a".into(), Value::from(1));
    initial_meta.insert("b".into(), Value::from(true));
    let initial = TodoState {
        tasks: vec![TodoTask {
            id: 1,
            subject: "Task".into(),
            status: TodoStatus::Pending,
            metadata: Some(initial_meta),
            ..Default::default()
        }],
        next_id: 2,
    };
    let result =
        apply_todo(&initial, &obj(json!({ "action": "update", "id": 1, "metadata": { "a": null, "c": "x" } })));
    let mut expected = BTreeMap::new();
    expected.insert("b".into(), Value::from(true));
    expected.insert("c".into(), Value::from("x"));
    assert_eq!(result.state.tasks[0].metadata, Some(expected));
}

/// ts: completed is one-way and identical updates report no change
#[test]
fn completed_is_one_way_and_identical_updates_report_no_change() {
    let initial = TodoState {
        tasks: vec![TodoTask { id: 1, subject: "Done".into(), status: TodoStatus::Completed, ..Default::default() }],
        next_id: 2,
    };
    let illegal = apply_todo(&initial, &obj(json!({ "action": "update", "id": 1, "status": "in_progress" })));
    assert!(illegal.details.error.as_deref().unwrap_or("").contains("illegal transition"));

    let noop = apply_todo(&initial, &obj(json!({ "action": "update", "id": 1, "status": "completed" })));
    assert!(noop.content.contains("No change"));
}
