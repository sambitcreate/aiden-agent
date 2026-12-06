//! port-of: main/services/rpiv-todo/harness-integration.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentMessage, NoHooks, ToolExecution};
use aiden_agent_runtime::ports::{CompactionCheck, CompactionPort};
use aiden_agent_runtime::{
    AppendMessages, Durability, HarnessExtras, HarnessOptions, HostFaultKind, OutcomeKind, RunInput, RunOptions,
    RuntimeHarness, SessionPort,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, text_reply, tool_reply, user};
use aiden_json::json;
use aiden_pi_ai::AssistantMessage;
use async_trait::async_trait;
use tokio::sync::Notify;

use aiden_extensions::rpiv_todo::{
    TodoSnapshotViewV1, TodoState, create_todo_extension_runtime, todo_snapshot_for_renderer,
};

struct NoopCompaction;

#[async_trait]
impl CompactionPort for NoopCompaction {
    fn begin_prompt(&self) {}
    async fn prepare_for_prompt(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    async fn check(
        &self,
        _assistant: &AssistantMessage,
        _live: &[AgentMessage],
    ) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    async fn check_context_pressure(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
}

struct GatedAppend {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl AppendMessages for GatedAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        if messages.iter().any(|m| matches!(m, AgentMessage::ToolResult(_))) {
            self.started.notify_one();
            self.release.notified().await;
        }
        for msg in messages {
            session.append_message(msg).await.map_err(|e| AgentError(e.to_string()))?;
        }
        Ok(())
    }
}

struct FailingToolResultAppend;

#[async_trait]
impl AppendMessages for FailingToolResultAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        if messages.iter().any(|m| matches!(m, AgentMessage::ToolResult(_))) {
            return Err(AgentError("PRIVATE_TODO_APPEND_FAILURE".into()));
        }
        for msg in messages {
            session.append_message(msg).await.map_err(|e| AgentError(e.to_string()))?;
        }
        Ok(())
    }
}

fn build_todo_harness(
    append: Arc<dyn AppendMessages>,
    published: Arc<Mutex<Vec<TodoSnapshotViewV1>>>,
) -> RuntimeHarness {
    let model = FauxModel::new(vec![
        FauxStep::Reply(tool_reply(&[("call-1", "todo", json!({ "action": "create", "subject": "Durable task" }))])),
        FauxStep::Reply(text_reply("done")),
    ]);
    let session = memory_session("todo-session");
    let published_cb = published;
    let runtime = create_todo_extension_runtime(
        TodoState::default(),
        Some(Arc::new(move |state| {
            let published_cb = published_cb.clone();
            Box::pin(async move {
                published_cb.lock().unwrap().push(todo_snapshot_for_renderer("chat-todo", &state));
            })
        })),
    )
    .unwrap();

    RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.model(),
            thinking_level: "off".into(),
            tools: vec![],
            messages: vec![],
            stream: Arc::new(model),
            host: Arc::new(NoHooks),
            extensions: vec![runtime.extension],
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session,
                append_messages: append,
                compaction: Arc::new(NoopCompaction),
                effects: None,
            }),
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras::default(),
    )
}

/// ts: harness publishes todo only after the tool result append resolves
#[tokio::test]
async fn harness_publishes_todo_only_after_the_tool_result_append_resolves() {
    let published = Arc::new(Mutex::new(Vec::<TodoSnapshotViewV1>::new()));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let harness = build_todo_harness(
        Arc::new(GatedAppend { started: started.clone(), release: release.clone() }),
        published.clone(),
    );

    let started_wait = started.notified();
    let run_fut = harness.run_managed(
        RunInput::AppendAndRun { message: user("track the work"), following: vec![] },
        RunOptions::default(),
    );
    tokio::pin!(run_fut);

    let outcome = tokio::select! {
        _ = started_wait => {
            assert_eq!(published.lock().unwrap().len(), 0);
            release.notify_one();
            run_fut.await.unwrap()
        }
        out = &mut run_fut => {
            panic!("run completed before tool result append started: {out:?}");
        }
    };
    harness.settle_runtime_observers().await;
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let subjects: Vec<String> =
        published.lock().unwrap().iter().filter_map(|s| s.tasks.first().map(|t| t.subject.clone())).collect();
    assert_eq!(subjects, vec!["Durable task"]);
}

/// ts: harness never publishes todo when the tool result append fails
#[tokio::test]
async fn harness_never_publishes_todo_when_the_tool_result_append_fails() {
    let published = Arc::new(Mutex::new(Vec::<TodoSnapshotViewV1>::new()));
    let harness = build_todo_harness(Arc::new(FailingToolResultAppend), published.clone());

    let outcome = harness
        .run_managed(
            RunInput::AppendAndRun { message: user("track the work"), following: vec![] },
            RunOptions::default(),
        )
        .await
        .unwrap();
    harness.settle_runtime_observers().await;

    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert!(published.lock().unwrap().is_empty());
    let debug = format!("{outcome:?}");
    assert!(!debug.contains("PRIVATE_TODO_APPEND_FAILURE"));
}
