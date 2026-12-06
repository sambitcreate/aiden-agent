//! port-of: main/services/rpiv-todo/diagnostics.test.ts

use aiden_extensions::rpiv_todo::{
    TodoAvailability, TodoSnapshotViewV1, TodoUnavailableReason, todo_snapshot_diagnostic,
};

/// ts: task diagnostics distinguish storage policy from invalid snapshots without content
#[test]
fn task_diagnostics_distinguish_storage_policy_from_invalid_snapshots_without_content() {
    for reason in [TodoUnavailableReason::StorageNotEnabled, TodoUnavailableReason::InvalidSnapshot] {
        let diagnostic = todo_snapshot_diagnostic(&TodoSnapshotViewV1 {
            version: 1,
            chat_id: "private-chat".into(),
            availability: TodoAvailability::Unavailable,
            unavailable_reason: Some(reason),
            tasks: vec![],
        })
        .expect("expected diagnostic");
        assert_eq!(
            diagnostic.event,
            if reason == TodoUnavailableReason::StorageNotEnabled {
                "todo-storage-disabled"
            } else {
                "todo-snapshot-invalid"
            }
        );
        assert_eq!(
            diagnostic.outcome,
            if reason == TodoUnavailableReason::StorageNotEnabled { None } else { Some("failed") }
        );
        let serialized = aiden_json::to_string(&aiden_json::json!({
            "event": diagnostic.event,
            "level": diagnostic.level,
            "area": diagnostic.area,
            "outcome": diagnostic.outcome,
            "code": diagnostic.code,
        }));
        assert!(!serialized.contains("private-chat"));
        assert!(!serialized.contains("tasks"));
        assert!(!serialized.contains("chatId"));
    }

    assert!(
        todo_snapshot_diagnostic(&TodoSnapshotViewV1 {
            version: 1,
            chat_id: "private-chat".into(),
            availability: TodoAvailability::Ready,
            unavailable_reason: None,
            tasks: vec![],
        })
        .is_none()
    );
    assert!(
        todo_snapshot_diagnostic(&TodoSnapshotViewV1 {
            version: 1,
            chat_id: "private-chat".into(),
            availability: TodoAvailability::Unavailable,
            unavailable_reason: None,
            tasks: vec![],
        })
        .is_none()
    );
}
