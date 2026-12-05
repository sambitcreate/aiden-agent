//! port-of: renderer/shared/todo.test.ts

use aiden_composer_core::todo::{
    TodoSnapshotReadFence, TodoStateTask, TodoTaskView, TodoUnavailableReason, TodoViewStatus,
    parse_todo_snapshot_view, todo_snapshot_for_renderer, unavailable_todo_snapshot,
};
use aiden_json::{Value, json};

/// ts: renderer projection allowlists task display fields
#[test]
fn renderer_projection_allowlists_task_display_fields() {
    let expected = TodoTaskView {
        id: 1,
        subject: "Implement".into(),
        status: TodoViewStatus::Pending,
        active_form: Some("Implementing".into()),
        blocked_by: Some(Vec::new()),
    };
    let projected = todo_snapshot_for_renderer(
        "chat-1",
        &[TodoStateTask {
            id: 1,
            subject: "Implement".into(),
            status: TodoViewStatus::Pending,
            active_form: Some("Implementing".into()),
            blocked_by: Some(Vec::new()),
        }],
    )
    .unwrap();
    assert_eq!(projected.tasks[0], expected);
    // Stored task records carry private fields; only display fields cross.
    let private_task = json!({
        "id": 1,
        "subject": "Implement",
        "status": "pending",
        "activeForm": "Implementing",
        "blockedBy": [],
        "description": "private detail",
        "owner": "private owner",
        "metadata": {"secret": "never cross"}
    });
    let parsed = parse_todo_snapshot_view(&json!({
        "version": 1, "chatId": "chat-1", "availability": "ready", "tasks": [private_task]
    }))
    .unwrap();
    assert_eq!(parsed.tasks[0], expected);
    for snapshot in [projected, parsed] {
        let wire = aiden_json::to_string(&snapshot.to_value());
        for word in ["private", "secret", "owner", "metadata"] {
            assert!(!wire.contains(word), "{wire}");
        }
    }
}

/// ts: renderer parser rejects dangling dependencies and malformed unavailable state
#[test]
fn renderer_parser_rejects_dangling_dependencies_and_malformed_unavailable_state() {
    assert_eq!(
        parse_todo_snapshot_view(&json!({
            "version": 1,
            "chatId": "chat-1",
            "availability": "ready",
            "tasks": [{"id": 1, "subject": "x", "status": "pending", "blockedBy": [2]}]
        })),
        None
    );
    assert_eq!(
        parse_todo_snapshot_view(&json!({
            "version": 1,
            "chatId": "chat-1",
            "availability": "unavailable",
            "tasks": [{"id": 1, "subject": "x", "status": "pending"}]
        })),
        None
    );
}

/// ts: unavailable reasons are closed, content-free and backward compatible
#[test]
fn unavailable_reasons_are_closed_content_free_and_backward_compatible() {
    for reason in [None, Some(TodoUnavailableReason::StorageNotEnabled), Some(TodoUnavailableReason::InvalidSnapshot)] {
        let snapshot = unavailable_todo_snapshot("chat", reason);
        assert_eq!(parse_todo_snapshot_view(&snapshot.to_value()), Some(snapshot));
    }
    for reason in [json!("private error text"), Value::Null, json!(42)] {
        let mut wire = unavailable_todo_snapshot("chat", None).to_value();
        wire.as_object_mut().unwrap().insert("unavailableReason", reason);
        assert_eq!(parse_todo_snapshot_view(&wire), None);
    }
    assert_eq!(
        parse_todo_snapshot_view(&json!({
            "version": 1, "chatId": "chat", "availability": "ready", "tasks": [],
            "unavailableReason": "storage_not_enabled"
        })),
        None
    );
}

/// ts: a slow initial read cannot overwrite a newer live snapshot
#[test]
fn a_slow_initial_read_cannot_overwrite_a_newer_live_snapshot() {
    let mut fence = TodoSnapshotReadFence::new();
    fence.reset("chat-1");
    let ticket = fence.begin_initial_read("chat-1");
    let mut applied = Vec::new();

    assert!(fence.mark_live("chat-1"));
    // The slow read resolves now.
    let stale = parse_todo_snapshot_view(&json!({
        "version": 1,
        "chatId": "chat-1",
        "availability": "ready",
        "tasks": [{"id": 1, "subject": "Stale initial state", "status": "pending"}]
    }))
    .unwrap();
    if fence.can_apply_initial(&ticket) {
        applied.push(stale);
    }

    assert!(applied.is_empty());
    assert!(!fence.mark_live("another-chat"));
}
