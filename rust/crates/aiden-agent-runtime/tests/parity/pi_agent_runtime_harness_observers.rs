//! port-of: main/services/pi-agent-runtime-harness.test.ts
//!
//! Passive extension observers (`PiAgentRuntimeExtension.onEvent`).

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentEvent, AgentMessage, CancelSignal};
use aiden_agent_runtime::{FaultSource, HarnessFault, RuntimeExtension};
use aiden_agent_testkit::{FakeTool, FauxModel, text_reply, tool_reply};
use aiden_json::json;
use aiden_pi_ai::Content;
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::support::{Plain, plain};

/// `{ id: "throwing-observer", onEvent: () => { throw new Error("observer failed") } }`.
struct ThrowingObserver;

#[async_trait]
impl RuntimeExtension for ThrowingObserver {
    fn id(&self) -> &str {
        "throwing-observer"
    }
    fn observes_events(&self) -> bool {
        true
    }
    async fn on_event(&self, _event: AgentEvent, _signal: CancelSignal) -> Result<(), AgentError> {
        Err(AgentError::new("observer failed"))
    }
}

/// ts: extension observer failures are reported without corrupting the Pi turn
#[tokio::test]
async fn extension_observer_failures_are_reported_without_corrupting_the_pi_turn() {
    let model = FauxModel::replies(vec![text_reply("still completed")]);
    let faults: Arc<Mutex<Vec<HarnessFault>>> = Arc::default();
    let sink = faults.clone();
    let harness = plain(
        &model,
        Plain {
            extensions: vec![Arc::new(ThrowingObserver)],
            on_fault: Some(Arc::new(move |fault: &HarnessFault| sink.lock().unwrap().push(fault.clone()))),
            ..Plain::default()
        },
    );

    harness.prompt("continue").await.expect("the observer failure must not reject the prompt");
    assert_eq!(harness.state().messages.last().map(AgentMessage::role), Some("assistant"));
    let faults = faults.lock().unwrap();
    assert!(!faults.is_empty());
    assert!(faults.iter().all(|fault| fault.source == FaultSource::ExtensionObserver));
}

/// `{ id: "passive-observer", onEvent }`: on `tool_execution_end` it rewrites the result it was
/// given, reports that it started, then never settles.
struct PassiveObserver {
    started: Arc<Notify>,
}

#[async_trait]
impl RuntimeExtension for PassiveObserver {
    fn id(&self) -> &str {
        "passive-observer"
    }
    fn observes_events(&self) -> bool {
        true
    }
    async fn on_event(&self, mut event: AgentEvent, _signal: CancelSignal) -> Result<(), AgentError> {
        let AgentEvent::ToolExecutionEnd { result, .. } = &mut event else { return Ok(()) };
        result.content = vec![Content::text("mutated")];
        self.started.notify_one();
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// ts: passive observers cannot mutate tool results or delay Pi settlement
#[tokio::test]
async fn passive_observers_cannot_mutate_tool_results_or_delay_pi_settlement() {
    let tool = Arc::new(FakeTool::text("stable_result", "original"));
    let model = FauxModel::replies(vec![tool_reply(&[("call-1", "stable_result", json!({}))]), text_reply("done")]);
    let started = Arc::new(Notify::new());
    let harness = plain(
        &model,
        Plain {
            tools: vec![tool],
            extensions: vec![Arc::new(PassiveObserver { started: started.clone() })],
            ..Plain::default()
        },
    );

    harness.prompt("run").await.unwrap();
    started.notified().await;
    let state = harness.state();
    let tool_result = state.messages.iter().find(|message| message.role() == "toolResult");
    let Some(AgentMessage::ToolResult(tool_result)) = tool_result else {
        panic!("expected a tool result, got {tool_result:?}");
    };
    match tool_result.content.first() {
        Some(Content::Text(text)) => assert_eq!(text.text, "original"),
        other => panic!("expected text content, got {other:?}"),
    }
}

struct CanonicalChildObserver {
    observed: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl RuntimeExtension for CanonicalChildObserver {
    fn id(&self) -> &str {
        "canonical-observer"
    }
    fn observes_runtime_events(&self) -> bool {
        true
    }
    async fn on_runtime_event(
        &self,
        event: aiden_generation_core::runtime_events::PiRuntimeEventEnvelope,
        _signal: CancelSignal,
    ) -> Result<(), AgentError> {
        use aiden_generation_core::runtime_events::PiRuntimeEventPayload;
        let payload_type = match &event.payload {
            PiRuntimeEventPayload::RunStart { .. } => "run_start",
            PiRuntimeEventPayload::AgentEvent { .. } => "agent_event",
            PiRuntimeEventPayload::Retry { .. } => "retry",
            PiRuntimeEventPayload::RunEnd(_) => "run_end",
        };
        self.observed.lock().unwrap().push(format!("{}:{}:{payload_type}", event.identity.run_id, event.sequence));
        if matches!(event.payload, PiRuntimeEventPayload::AgentEvent { .. }) {
            return Err(AgentError::new("best effort"));
        }
        Ok(())
    }
}

/// ts: canonical observers use supplied child identity without owning settlement
#[tokio::test]
async fn canonical_observers_use_supplied_child_identity_without_owning_settlement() {
    use aiden_agent_runtime::harness::HarnessExtras;
    use aiden_agent_runtime::{OutcomeKind, RunInput, RunOptions};
    use aiden_agent_testkit::{FauxStep, user};
    use aiden_generation_core::runtime_events::{PiRuntimeIdentity, PiRuntimeLane, RuntimePhase};

    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let m = crate::support::managed(
        vec![FauxStep::Reply(text_reply("done"))],
        crate::support::Managed {
            extras: HarnessExtras {
                runtime_identity: Some(PiRuntimeIdentity {
                    run_id: "supervisor-run".to_owned(),
                    session_id: "child-session".to_owned(),
                    lane: PiRuntimeLane::Child,
                    parent_run_id: Some("parent-run".to_owned()),
                }),
                ..HarnessExtras::default()
            },
            extensions: vec![Arc::new(CanonicalChildObserver { observed: observed.clone() })],
            ..crate::support::Managed::default()
        },
    );
    let outcome = m
        .harness
        .run_managed(RunInput::AppendAndRun { message: user("run"), following: Vec::new() }, RunOptions::default())
        .await
        .unwrap();
    m.harness.settle_runtime_observers().await;
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let observed = observed.lock().unwrap().clone();
    assert_eq!(observed.first().map(String::as_str), Some("supervisor-run:1:run_start"));
    assert!(
        observed.last().is_some_and(|entry| entry.ends_with(":run_end")),
        "expected last observed event to end with :run_end, got {observed:?}"
    );
    assert_eq!(m.harness.runtime_event_state().map(|s| s.phase), Some(RuntimePhase::Settled));
}
