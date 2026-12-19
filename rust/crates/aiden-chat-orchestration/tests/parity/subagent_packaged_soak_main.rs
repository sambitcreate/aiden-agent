//! port-of: main/services/subagents/subagent-packaged-soak-main.test.ts
//!
//! The TS case reads `llm-client.ts`; here a live turn is really shut down. The desktop passes
//! `SHUTDOWN_GENERATION_GRACE_MS` (`app.rs`), defined as a child's cancellation grace plus a second.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, text_reply, tool_reply};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, GenerationService, GenerationSink, ModelCatalog, PromptSource, ServiceDeps,
    SessionFactory, ToolCatalog,
};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, GenerationEvent, GenerationOwner, GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::Model;
use tokio::sync::{Notify, oneshot};

/// A child's cancellation grace, and the parent's outer bound.
const CHILD_GRACE: Duration = Duration::from_millis(5_000);
const PARENT_GRACE: Duration = Duration::from_millis(6_000);

/// A `subagent` call whose child needs `cleanup` to report after it is stopped.
struct Child {
    parameters: Value,
    cleanup: Duration,
    started: Arc<Notify>,
    reported: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl AgentTool for Child {
    fn name(&self) -> &str {
        "subagent"
    }
    fn description(&self) -> &str {
        "Runs a child."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.started.notify_one();
        signal.cancelled().await;
        tokio::time::sleep(self.cleanup).await;
        self.reported.store(true, Ordering::SeqCst);
        Ok(AgentToolResult::default())
    }
}

struct Host {
    model: Model,
    child: Arc<Child>,
    sessions: Mutex<HashMap<String, Arc<MemorySession>>>,
}

impl ModelCatalog for Host {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.model.clone(), Deployment::Hosted))
    }
}
impl ToolCatalog for Host {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        vec![Arc::clone(&self.child) as Arc<dyn AgentTool>]
    }
}
impl PromptSource for Host {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden.".to_owned()
    }
}
impl SessionFactory for Host {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let mut sessions = self.sessions.lock().unwrap();
        Ok(sessions.entry(chat_id.to_owned()).or_insert_with(|| memory_session(chat_id)).clone())
    }
}
impl ApprovalPolicy for Host {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}
impl GenerationSink for Host {
    fn emit(&self, _event: GenerationEvent) {}
}

/// A service with one live turn waiting on its child.
async fn parent_with_live_child(cleanup: Duration) -> (GenerationService, Arc<AtomicBool>) {
    let model = FauxModel::new(vec![
        FauxStep::Reply(tool_reply(&[("c1", "subagent", json!({}))])),
        FauxStep::Reply(text_reply("Never asked.")),
    ]);
    let child = Arc::new(Child {
        parameters: json!({ "type": "object", "properties": {} }),
        cleanup,
        started: Arc::new(Notify::new()),
        reported: Arc::new(AtomicBool::new(false)),
    });
    let host = Arc::new(Host { model: model.model(), child: Arc::clone(&child), sessions: Mutex::new(HashMap::new()) });
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: host.clone(),
        tools: host.clone(),
        prompts: host.clone(),
        approvals: host.clone(),
        rules: None,
        limits: Arc::new(aiden_agent_testkit::FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: host.clone(),
        sink: host,
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (tx, rx) = oneshot::channel();
    assert!(commands.send(AgentCommand::StartTurn {
        stream_id: "parent".to_owned(),
        owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-1".to_owned() },
        params: Box::new(StartTurnParams {
            chat_id: "chat-1".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("Delegate this."),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |result| {
            tx.send(result).ok();
        }),
    }));
    rx.await.unwrap().expect("the turn starts");
    child.started.notified().await;
    (service, Arc::clone(&child.reported))
}

/// ts: parent shutdown gives a child cleanup drain time to report before its outer deadline
#[tokio::test(start_paused = true)]
async fn parent_shutdown_gives_a_child_time_to_report_before_its_deadline() {
    let (service, reported) = parent_with_live_child(CHILD_GRACE).await;
    assert_eq!(service.live_turns().len(), 1);
    assert!(service.shutdown(PARENT_GRACE).await, "the parent settles inside its bound");
    assert!(reported.load(Ordering::SeqCst), "the child reported first");
    assert!(service.live_turns().is_empty());
}

/// rust-only: a child that never finishes cannot hold up quitting, and the caller hears about it
#[tokio::test(start_paused = true)]
async fn parent_shutdown_is_bounded_and_reports_an_unsettled_run() {
    let (service, reported) = parent_with_live_child(Duration::from_secs(3_600)).await;
    let started = tokio::time::Instant::now();
    assert!(!service.shutdown(PARENT_GRACE).await);
    assert!(started.elapsed() < PARENT_GRACE + Duration::from_millis(100));
    assert!(!reported.load(Ordering::SeqCst));
}
