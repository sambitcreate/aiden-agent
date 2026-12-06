//! port-of: main/services/rpiv-todo/llm-integration.test.ts

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_extensions::rpiv_todo::{
    TodoAvailability, TodoExtensionScope, TodoReplaySession, TodoState, TodoUnavailableReason,
    create_todo_extension_runtime, load_durable_todo_snapshot, should_enable_todo_extension,
    todo_snapshot_for_renderer,
};
use aiden_json::{Object, Value, json};

/// A durable journal branch.
struct Branch(Vec<Value>);

#[async_trait::async_trait]
impl TodoReplaySession for Branch {
    async fn get_branch(&self) -> Result<Vec<Value>, String> {
        Ok(self.0.clone())
    }
}

/// ts: llm todo admission fails closed without an explicit chat usage source
#[test]
fn llm_todo_admission_fails_closed_without_an_explicit_chat_usage_source() {
    let without_usage_source = TodoExtensionScope {
        usage_source: None,
        interaction_surface: Some("desktop".into()),
        assistant_mode: false,
        bot_bound: false,
        bot_task_tracking_allowed: false,
        renderer_owner: true,
        remote_owner: false,
        excluded: false,
    };
    assert!(!should_enable_todo_extension(&without_usage_source));

    let with_chat_source = TodoExtensionScope { usage_source: Some("chat".into()), ..without_usage_source };
    assert!(should_enable_todo_extension(&with_chat_source));
}

/// ts: todo generation uses only durable sessions and publishes the same snapshot as chat-open
#[tokio::test]
async fn todo_generation_uses_only_durable_sessions_and_publishes_the_same_snapshot_as_chat_open() {
    // Journalless (in-memory) sessions pass `None` and produce an unavailable snapshot with no state.
    let (journalless_snap, journalless_state) = load_durable_todo_snapshot("chat-1", None).await.unwrap();
    assert!(journalless_state.is_none());
    assert_eq!(journalless_snap.availability, TodoAvailability::Unavailable);
    assert_eq!(journalless_snap.unavailable_reason, Some(TodoUnavailableReason::StorageNotEnabled));
    // Repeated chat-open / generation loads produce identical snapshots.
    let (chat_open_snap, _) = load_durable_todo_snapshot("chat-1", None).await.unwrap();
    assert_eq!(journalless_snap, chat_open_snap);

    // A durable session replays the tool's own journaled result: generation and chat-open see the
    // same state and the same renderer snapshot.
    let runtime = create_todo_extension_runtime(TodoState::default(), None).unwrap();
    let tool = runtime.extension.tools().into_iter().next().expect("todo tool");
    let mut args = Object::new();
    args.insert("action", Value::from("create"));
    args.insert("subject", Value::from("Ship it"));
    let result = tool.execute("call-1", args, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    let branch = Branch(vec![json!({
        "type": "message",
        "message": {
            "role": "toolResult",
            "toolCallId": "call-1",
            "toolName": "todo",
            "content": [],
            "details": result.details.clone().expect("todo details"),
            "isError": false,
            "timestamp": 1
        }
    })]);
    let (generation_snap, generation_state) = load_durable_todo_snapshot("chat-1", Some(&branch)).await.unwrap();
    let state = generation_state.expect("durable state");
    assert_eq!(state.tasks.iter().map(|t| t.subject.as_str()).collect::<Vec<_>>(), ["Ship it"]);
    assert_eq!(generation_snap.availability, TodoAvailability::Ready);
    let (chat_open_snap, _) = load_durable_todo_snapshot("chat-1", Some(&branch)).await.unwrap();
    assert_eq!(generation_snap, chat_open_snap);
    assert_eq!(generation_snap, todo_snapshot_for_renderer("chat-1", &state));
}
