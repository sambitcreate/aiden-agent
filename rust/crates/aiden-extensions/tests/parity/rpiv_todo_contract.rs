//! port-of: main/services/rpiv-todo/contract.test.ts

use aiden_extensions::rpiv_todo::{
    TODO_DETAILS_KIND, TodoState, TodoStatus, TodoTask, parse_todo_tool_details, sanitize_todo_text,
    validate_todo_state, validate_todo_state_value,
};
use aiden_json::{Value, json};

/// ts: sanitizes terminal controls, layout controls, and bidi overrides
#[test]
fn sanitizes_terminal_controls_layout_controls_and_bidi_overrides() {
    assert_eq!(sanitize_todo_text("safe\u{001b}[31mred\u{001b}[0m\nnext\u{202e}gfed\u{202c}"), "safered nextgfed",);
}

/// ts: strict state validation accepts tombstoned dependencies but rejects graph corruption
#[test]
fn strict_state_validation_accepts_tombstoned_dependencies_but_rejects_graph_corruption() {
    let valid = validate_todo_state(&TodoState {
        tasks: vec![
            TodoTask { id: 1, subject: "Dependency".into(), status: TodoStatus::Deleted, ..Default::default() },
            TodoTask {
                id: 2,
                subject: "Consumer".into(),
                status: TodoStatus::Pending,
                blocked_by: Some(vec![1]),
                ..Default::default()
            },
        ],
        next_id: 3,
    })
    .unwrap();
    assert_eq!(valid.tasks[1].blocked_by.as_deref(), Some(&[1][..]));

    assert!(
        validate_todo_state(&TodoState {
            tasks: vec![
                TodoTask {
                    id: 1,
                    subject: "A".into(),
                    status: TodoStatus::Pending,
                    blocked_by: Some(vec![2]),
                    ..Default::default()
                },
                TodoTask {
                    id: 2,
                    subject: "B".into(),
                    status: TodoStatus::Pending,
                    blocked_by: Some(vec![1]),
                    ..Default::default()
                },
            ],
            next_id: 3,
        })
        .is_err()
    );

    assert!(
        validate_todo_state(&TodoState {
            tasks: vec![
                TodoTask { id: 1, subject: "A".into(), status: TodoStatus::InProgress, ..Default::default() },
                TodoTask { id: 2, subject: "B".into(), status: TodoStatus::InProgress, ..Default::default() },
            ],
            next_id: 3,
        })
        .is_err()
    );
}

/// ts: snapshot parser rejects unknown versions, unknown fields, accessors, and unsafe next ids
#[test]
fn snapshot_parser_rejects_unknown_versions_unknown_fields_accessors_and_unsafe_next_ids() {
    let base = json!({
        "kind": TODO_DETAILS_KIND,
        "version": 1,
        "action": "list",
        "tasks": [],
        "nextId": 1,
    });
    let parsed = parse_todo_tool_details(&base).unwrap();
    assert_eq!(parsed.kind, TODO_DETAILS_KIND);
    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.tasks.len(), 0);
    assert_eq!(parsed.next_id, 1);

    assert!(
        parse_todo_tool_details(&json!({
            "kind": TODO_DETAILS_KIND,
            "version": 2,
            "action": "list",
            "tasks": [],
            "nextId": 1,
        }))
        .is_err()
    );

    assert!(
        parse_todo_tool_details(&json!({
            "kind": TODO_DETAILS_KIND,
            "version": 1,
            "action": "list",
            "tasks": [],
            "nextId": 1,
            "surprise": true,
        }))
        .is_err()
    );

    assert!(
        parse_todo_tool_details(&json!({
            "kind": TODO_DETAILS_KIND,
            "version": 1,
            "action": "list",
            "tasks": [{ "id": 2, "subject": "x", "status": "pending" }],
            "nextId": 1,
        }))
        .is_err()
    );

    // Non-object / malformed kind also rejected (Rust has no JS getter accessors).
    assert!(parse_todo_tool_details(&json!({ "kind": TODO_DETAILS_KIND })).is_err());
}

/// ts: snapshot parser rejects unsanitized persisted display text and non-JSON metadata
#[test]
fn snapshot_parser_rejects_unsanitized_persisted_display_text_and_non_json_metadata() {
    let details = json!({
        "kind": TODO_DETAILS_KIND,
        "version": 1,
        "action": "create",
        "tasks": [{ "id": 1, "subject": "unsafe\u{001b}[31m", "status": "pending" }],
        "nextId": 2,
    });
    assert!(parse_todo_tool_details(&details).is_err());

    // Non-finite numbers are not valid JSON; verify validate_todo_state_value rejects non-finite f64.
    let mut meta = aiden_json::Object::new();
    meta.insert("value", Value::Number(f64::INFINITY));
    let mut task = aiden_json::Object::new();
    task.insert("id", Value::from(1));
    task.insert("subject", Value::from("x"));
    task.insert("status", Value::from("pending"));
    task.insert("metadata", Value::Object(meta));
    let mut state = aiden_json::Object::new();
    state.insert("tasks", Value::Array(vec![Value::Object(task)]));
    state.insert("nextId", Value::from(2));
    assert!(validate_todo_state_value(&Value::Object(state)).is_err());
}
