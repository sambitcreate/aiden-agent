//! Cases of `main/services/pi-cache-warming.test.ts` that main added in #1161; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.
//!
//! Which Stop gives an unanswered prompt back, over real turns: the TS case reads the host's
//! `takeBackOnEmpty` flag, this one reads the terminal event the flag decides.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{
    FakeLimits, FakeTool, FauxModel, FauxStep, clock, ids, llm_text, memory_session, text_reply, tool_reply,
};
use aiden_chat_orchestration::admission::{ChatRunInputAdmissionRequest, ChatRunInputMode};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::reply::should_save_reply;
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog, PromptSource,
    ServiceDeps, SessionFactory, ToolCatalog,
};
use aiden_chats::TakeBackOptions;
use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, CancelOrigin, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner,
    GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::Model;
use aiden_protocol::GenerationCancellationOrigin;
use tokio::sync::{Notify, mpsc, oneshot};

struct Models(Model);
impl ModelCatalog for Models {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.0.clone(), Deployment::Hosted))
    }
}

struct Tools(Vec<Arc<dyn AgentTool>>);
impl ToolCatalog for Tools {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        self.0.clone()
    }
}

struct Prompt;
impl PromptSource for Prompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden.".to_owned()
    }
}

struct AllowAll;
impl ApprovalPolicy for AllowAll {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}

#[derive(Default)]
struct Sessions(Mutex<HashMap<String, Arc<MemorySession>>>);
impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let session =
            self.0.lock().unwrap().entry(chat_id.to_owned()).or_insert_with(|| memory_session(chat_id)).clone();
        Ok(session)
    }
}

struct Sink(mpsc::UnboundedSender<GenerationEvent>);
impl GenerationSink for Sink {
    fn emit(&self, event: GenerationEvent) {
        self.0.send(event).ok();
    }
}

struct Rig {
    model: FauxModel,
    service: GenerationService,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    chats: Arc<ChatStore>,
}

const CHAT: &str = "chat-stop";

fn rig(dir: &Path, steps: Vec<FauxStep>, tools: Vec<Arc<dyn AgentTool>>) -> Rig {
    let model = FauxModel::new(steps);
    let chats = Arc::new(ChatStore::new(dir, ChatStoreOptions::default()));
    let named = |value: &str| Some(value.to_owned());
    chats
        .create(NewChat { id: named(CHAT), provider_id: named("faux"), model: named("faux"), ..NewChat::default() })
        .unwrap();
    let (tx, events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(tools)),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAll),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_chat_store(chats.clone());
    let commands = service.start();
    Rig { model, service, commands, events, chats }
}

/// A model that has the prompt and has not answered.
fn unanswered() -> FauxStep {
    FauxStep::Gated(Arc::new(Notify::new()), text_reply("too late"))
}

fn owner(kind: GenerationOwnerKind) -> GenerationOwner {
    GenerationOwner { kind, id: "doc-1".to_owned() }
}

fn window() -> GenerationOwner {
    owner(GenerationOwnerKind::Renderer)
}

impl Rig {
    /// Saves a prompt and starts its turn; returns once the model has it.
    async fn send(&self, stream_id: &str, owner: GenerationOwner, prompt: &str, text: &str) {
        let message = json!({ "id": prompt, "role": "user", "content": text });
        self.chats.append_message(CHAT, &message, AppendMeta::default()).unwrap();
        let asked = self.model.requests().len();
        let (tx, rx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner,
            params: Box::new(StartTurnParams {
                chat_id: CHAT.to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from(text),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: Some(prompt.to_owned()),
                extra: Object::new(),
            }),
            reply: Box::new(move |result| drop(tx.send(result))),
        }));
        rx.await.unwrap().unwrap();
        while self.model.requests().len() == asked {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    async fn stop(&mut self, stream_id: &str, owner: GenerationOwner, origin: CancelOrigin) -> GenerationEnd {
        assert!(self.commands.send(AgentCommand::Cancel { stream_id: stream_id.to_owned(), owner, origin }));
        self.end().await
    }

    async fn end(&mut self) -> GenerationEnd {
        loop {
            match self.events.recv().await.expect("the service keeps its sink").body {
                GenerationEventBody::Done(end) | GenerationEventBody::Error { end, .. } => return end,
                _ => {}
            }
        }
    }
}

/// rust-only: #1161: host cancel honors takeBackOnEmpty only for live non-remote renderer user_stop
#[tokio::test]
async fn only_the_owning_windows_opted_in_stop_gives_the_prompt_back() {
    use CancelOrigin::{Lifecycle, UserStop, UserStopTakeBack};
    use GenerationOwnerKind::{Headless, Remote, Renderer};
    let shutdown = Lifecycle(GenerationCancellationOrigin::ApplicationShutdown);
    for (kind, origin, given_back) in [
        (Renderer, UserStopTakeBack, true),
        (Renderer, UserStop, false),
        (Remote, UserStopTakeBack, false),
        (Headless, UserStopTakeBack, false),
        (Renderer, shutdown, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = rig(dir.path(), vec![unanswered()], Vec::new());
        rig.send("s1", owner(kind), "u1", "hello").await;
        let end = rig.stop("s1", owner(kind), origin).await;
        assert!(end.cancelled, "{kind:?} {origin:?}");
        assert_eq!(end.cancellation_origin, Some(origin.recorded()));
        assert_eq!(end.empty_output, given_back, "{kind:?} {origin:?}");
        assert_eq!(should_save_reply(&end), !given_back, "a Stop that keeps the prompt keeps its cancelled reply");
    }
}

/// rust-only: what the reply already showed keeps the prompt where it is.
#[tokio::test]
async fn a_reply_that_showed_text_or_a_tool_keeps_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut texted = rig(dir.path(), vec![FauxStep::Hang("Partial".to_owned())], Vec::new());
    texted.send("s1", window(), "u1", "hello").await;
    while !matches!(texted.events.recv().await.unwrap().body, GenerationEventBody::Delta { .. }) {}
    let end = texted.stop("s1", window(), CancelOrigin::UserStopTakeBack).await;
    assert!(!end.empty_output);
    assert!(should_save_reply(&end));

    let dir = tempfile::tempdir().unwrap();
    let tool = Arc::new(FakeTool::text("run_command", "stopped").until_cancelled());
    let started = tool.started();
    let call = FauxStep::Reply(tool_reply(&[("c1", "run_command", json!({}))]));
    let mut acted = rig(dir.path(), vec![call], vec![tool]);
    acted.send("s1", window(), "u1", "hello").await;
    started.notified().await;
    let end = acted.stop("s1", window(), CancelOrigin::UserStopTakeBack).await;
    assert!(!end.empty_output);
    assert!(should_save_reply(&end));
}

/// rust-only: guidance saved during the run sits after the prompt, so neither can go back.
#[tokio::test]
async fn input_saved_during_the_run_keeps_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(dir.path(), vec![unanswered()], Vec::new());
    rig.send("s1", window(), "u1", "hello").await;
    let steer = ChatRunInputAdmissionRequest {
        chat_id: Some(CHAT.to_owned()),
        owner_document_id: Some("doc-1".to_owned()),
        ..ChatRunInputAdmissionRequest::new("s1", ChatRunInputMode::Steer, "and be brief")
    };
    assert!(rig.service.admit_run_input(steer).await.unwrap().committed);
    let end = rig.stop("s1", window(), CancelOrigin::UserStopTakeBack).await;
    assert!(!end.empty_output);
    assert!(should_save_reply(&end));
}

/// rust-only: a prompt taken out of the chat is not in the next request either, though the
/// journal recorded it when its turn started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_taken_back_is_not_in_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(dir.path(), vec![unanswered(), FauxStep::Reply(text_reply("answer"))], Vec::new());
    rig.send("s1", window(), "u1", "the wrong question").await;
    let end = rig.stop("s1", window(), CancelOrigin::UserStopTakeBack).await;
    assert!(end.empty_output);
    rig.service.rollback_visible_turn("s1", false);
    assert!(rig.chats.remove_trailing_user_message(CHAT, "u1", TakeBackOptions::default()).unwrap().is_some());

    rig.send("s2", window(), "u2", "the right question").await;
    rig.end().await;
    let request: Vec<String> = rig.model.requests()[1].iter().map(llm_text).collect();
    assert!(request.iter().any(|text| text.contains("the right question")), "{request:?}");
    assert!(!request.iter().any(|text| text.contains("the wrong question")), "{request:?}");
    let saved = rig.chats.get(CHAT).unwrap().unwrap();
    assert_eq!(saved.get("messages").and_then(Value::as_array).map(Vec::len), Some(1));
}

/// rust-only: a window that was offered its prompt may keep it in the chat; the model then still
/// reads it, once, before the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_offered_prompt_the_window_keeps_is_in_the_next_request_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(dir.path(), vec![unanswered(), FauxStep::Reply(text_reply("answer"))], Vec::new());
    rig.send("s1", window(), "u1", "the first question").await;
    assert!(rig.stop("s1", window(), CancelOrigin::UserStopTakeBack).await.empty_output);
    rig.service.rollback_visible_turn("s1", false);

    rig.send("s2", window(), "u2", "the second question").await;
    rig.end().await;
    let request: Vec<String> = rig.model.requests()[1].iter().map(llm_text).collect();
    let asked: Vec<&str> = request.iter().map(String::as_str).filter(|text| text.contains("question")).collect();
    assert_eq!(asked, ["the first question", "the second question"]);
}
