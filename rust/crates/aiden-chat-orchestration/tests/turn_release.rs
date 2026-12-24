//! A finished turn lets go of its tools. The code-mode tools reach the turn's harness, and the
//! harness owns the turn's tools, so a strong link back would keep every turn's tool list, and all
//! the services those tools hold, until the process ends.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::SessionPort;
use aiden_agent_testkit::{FakeLimits, FakeTool, FauxModel, FauxStep, clock, ids, memory_session, text_reply};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::service::TurnToolContext;
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, GenerationService, GenerationSink, ModelCatalog, PromptSource, ServiceDeps,
    SessionFactory, ToolCatalog,
};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object};
use aiden_pi_ai::Model;
use tokio::sync::{mpsc, oneshot};

struct Models(Model);
impl ModelCatalog for Models {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.0.clone(), Deployment::Hosted))
    }
}

/// A workspace chat's catalog: one tool per turn, which only that turn owns.
#[derive(Default)]
struct WorkspaceTools(Mutex<Vec<Weak<FakeTool>>>);
impl ToolCatalog for WorkspaceTools {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        let tool = Arc::new(FakeTool::text("read_file", "contents"));
        self.0.lock().unwrap().push(Arc::downgrade(&tool));
        vec![tool]
    }

    fn codemode_lane(&self, _chat_id: &str, _turn: &TurnToolContext<'_>) -> bool {
        true
    }
}

struct Prompt;
impl PromptSource for Prompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden.".to_owned()
    }
}

struct Sessions;
impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        Ok(memory_session(chat_id))
    }
}

struct Sink(mpsc::UnboundedSender<GenerationEvent>);
impl GenerationSink for Sink {
    fn emit(&self, event: GenerationEvent) {
        self.0.send(event).ok();
    }
}

struct AllowAll;
impl ApprovalPolicy for AllowAll {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_code_mode_turn_frees_its_tools() {
    let model = FauxModel::new(vec![FauxStep::Reply(text_reply("Done."))]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let tools = Arc::new(WorkspaceTools::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::clone(&tools) as Arc<dyn ToolCatalog>,
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAll),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (started, receipt) = oneshot::channel();
    assert!(commands.send(AgentCommand::StartTurn {
        stream_id: "s1".to_owned(),
        owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-1".to_owned() },
        params: Box::new(StartTurnParams {
            chat_id: "chat-1".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("hello"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |result| {
            started.send(result.is_ok()).ok();
        }),
    }));
    assert!(receipt.await.unwrap());
    while !matches!(events.recv().await.expect("the service keeps its sink").body, GenerationEventBody::Done(_)) {}

    // The host saves the reply; until then the settled turn waits for it.
    assert!(service.commit_visible_turn("s1", "assistant-1", false));
    // The turn's task and the model request it made end just after the reply does.
    drop(model);
    for _ in 0..100 {
        if tools.0.lock().unwrap().iter().all(|tool| tool.strong_count() == 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let held: Vec<usize> = tools.0.lock().unwrap().iter().map(Weak::strong_count).collect();
    assert!(!held.is_empty(), "the turn asked for its tools");
    assert!(held.iter().all(|count| *count == 0), "the finished turn still holds its tools: {held:?}");
}
