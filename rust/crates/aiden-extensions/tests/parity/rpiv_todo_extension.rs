//! port-of: main/services/rpiv-todo/extension.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_extensions::rpiv_todo::{
    TodoExtensionScope, TodoState, TodoStatus, TodoTask, create_todo_extension_runtime, should_enable_todo_extension,
};
use aiden_generation_core::runtime_events::{
    PiRuntimeAgentEvent, PiRuntimeEventEnvelope, PiRuntimeEventPayload, PiRuntimeIdentity, PiRuntimeLane, TurnRef,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_tools::seam::ReplayPolicy;

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

/// ts: todo requires an attended desktop or authenticated Remote origin and explicit Bot capability
#[test]
fn todo_requires_an_attended_desktop_or_authenticated_remote_origin_and_explicit_bot_capability() {
    let base = TodoExtensionScope {
        usage_source: Some("chat".into()),
        interaction_surface: Some("desktop".into()),
        assistant_mode: false,
        bot_bound: false,
        bot_task_tracking_allowed: false,
        renderer_owner: true,
        remote_owner: false,
        excluded: false,
    };
    assert!(should_enable_todo_extension(&base));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { renderer_owner: false, ..base.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope {
        interaction_surface: Some("telegram".into()),
        ..base.clone()
    }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { assistant_mode: true, ..base.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { bot_bound: true, ..base.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { excluded: true, ..base.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope {
        usage_source: Some("scheduled".into()),
        ..base.clone()
    }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { usage_source: None, ..base.clone() }));
    assert!(should_enable_todo_extension(&TodoExtensionScope {
        renderer_owner: false,
        remote_owner: true,
        ..base.clone()
    }));
    assert!(should_enable_todo_extension(&TodoExtensionScope {
        bot_bound: true,
        bot_task_tracking_allowed: true,
        ..base.clone()
    }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope {
        bot_bound: true,
        bot_task_tracking_allowed: false,
        remote_owner: true,
        ..base.clone()
    }));
    assert!(should_enable_todo_extension(&TodoExtensionScope {
        renderer_owner: false,
        remote_owner: true,
        bot_bound: true,
        bot_task_tracking_allowed: true,
        ..base.clone()
    }));

    let remote_bot = TodoExtensionScope {
        renderer_owner: false,
        remote_owner: true,
        bot_bound: true,
        bot_task_tracking_allowed: true,
        ..base
    };
    assert!(!should_enable_todo_extension(&TodoExtensionScope {
        interaction_surface: Some("telegram".into()),
        ..remote_bot.clone()
    }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { assistant_mode: true, ..remote_bot.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope { excluded: true, ..remote_bot.clone() }));
    assert!(!should_enable_todo_extension(&TodoExtensionScope {
        usage_source: Some("scheduled".into()),
        ..remote_bot
    }));
}

/// ts: extension contributes a replay-safe native tool and durable snapshots
#[tokio::test]
async fn extension_contributes_a_replay_safe_native_tool_and_durable_snapshots() {
    let runtime = create_todo_extension_runtime(TodoState::default(), None).unwrap();
    let tool = runtime.extension.tools()[0].clone();
    assert_eq!(tool.name(), "todo");
    assert_eq!(tool.replay(), Some(ReplayPolicy::Safe));
    let prompt = runtime.extension.system_prompt().unwrap_or_default();
    assert!(prompt.contains("at least three distinct, verifiable checkpoints"));
    assert!(prompt.contains("explicit request") && prompt.contains("meets this same threshold"));
    assert!(!prompt.contains("or when the user explicitly"));
    assert!(prompt.contains("Normally skip todo for questions"));
    assert!(prompt.contains("Request type or file count alone does not decide eligibility"));
    assert!(prompt.contains("research or a single-file change qualifies only when"));
    assert!(prompt.contains("individual tool calls"));
    assert!(prompt.contains("at most one task in_progress"));
    assert!(tool.description().contains("longer-running work"));
    assert!(tool.description().contains("at least three distinct verifiable checkpoints"));

    let created = tool
        .execute(
            "create",
            obj(json!({ "action": "create", "subject": "Write tests" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let details_tasks = created.details.as_ref().and_then(|v| v.get("tasks")).and_then(Value::as_array).unwrap();
    assert_eq!(details_tasks[0].get("subject").and_then(Value::as_str), Some("Write tests"));
    assert_eq!(runtime.snapshot().next_id, 2);

    let listed =
        tool.execute("list", obj(json!({ "action": "list" })), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    let text = match listed.content.first() {
        Some(Content::Text(t)) => t.text.as_str(),
        _ => "",
    };
    assert!(text.contains("Write tests"));
}

/// ts: per-generation factories never share mutable task state
#[tokio::test]
async fn per_generation_factories_never_share_mutable_task_state() {
    let first = create_todo_extension_runtime(TodoState::default(), None).unwrap();
    let second = create_todo_extension_runtime(TodoState::default(), None).unwrap();
    first.extension.tools()[0]
        .execute(
            "create",
            obj(json!({ "action": "create", "subject": "Only first" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(first.snapshot().tasks.len(), 1);
    assert_eq!(second.snapshot(), TodoState { tasks: vec![], next_id: 1 });
}

/// ts: cancellation happens before generation-local mutation
#[tokio::test]
async fn cancellation_happens_before_generation_local_mutation() {
    let runtime = create_todo_extension_runtime(TodoState::default(), None).unwrap();
    let tool = runtime.extension.tools()[0].clone();
    let signal = CancelSignal::new();
    signal.cancel();
    let err = tool
        .execute("cancel", obj(json!({ "action": "create", "subject": "Never stored" })), signal, ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.contains("cancelled"));
    assert_eq!(runtime.snapshot(), TodoState { tasks: vec![], next_id: 1 });
}

/// ts: renderer publication waits for a durable tool-result journal event
#[tokio::test]
async fn renderer_publication_waits_for_a_durable_tool_result_journal_event() {
    let published = Arc::new(Mutex::new(Vec::<TodoState>::new()));
    let published_cb = published.clone();
    let runtime = create_todo_extension_runtime(
        TodoState::default(),
        Some(Arc::new(move |snap| {
            let published_cb = published_cb.clone();
            Box::pin(async move {
                published_cb.lock().unwrap().push(snap);
            })
        })),
    )
    .unwrap();
    let tool = runtime.extension.tools()[0].clone();
    tool.execute(
        "create",
        obj(json!({ "action": "create", "subject": "Durable only" })),
        CancelSignal::new(),
        ToolUpdates::new(),
    )
    .await
    .unwrap();

    let envelope = |durable: bool, role: &str| PiRuntimeEventEnvelope {
        version: 1,
        identity: PiRuntimeIdentity {
            run_id: "run-1".into(),
            session_id: "session-1".into(),
            lane: PiRuntimeLane::Foreground,
            parent_run_id: None,
        },
        sequence: 1,
        attempt: 1,
        turn: Some(TurnRef { id: "turn-1".into(), index: 0 }),
        timestamp: 1.0,
        payload: PiRuntimeEventPayload::AgentEvent {
            durable,
            event: PiRuntimeAgentEvent::MessageEnd { message_role: role.to_owned(), stop_reason: None },
        },
    };

    runtime.extension.on_runtime_event(envelope(false, "toolResult"), CancelSignal::new()).await.unwrap();
    runtime.extension.on_runtime_event(envelope(true, "assistant"), CancelSignal::new()).await.unwrap();
    assert!(published.lock().unwrap().is_empty());

    runtime.extension.on_runtime_event(envelope(true, "toolResult"), CancelSignal::new()).await.unwrap();
    assert_eq!(
        *published.lock().unwrap(),
        vec![TodoState {
            tasks: vec![TodoTask {
                id: 1,
                subject: "Durable only".into(),
                status: TodoStatus::Pending,
                ..Default::default()
            }],
            next_id: 2,
        }]
    );
}
