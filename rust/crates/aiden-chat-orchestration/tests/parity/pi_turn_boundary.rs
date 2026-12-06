//! port-of: main/services/pi-compaction-core.test.ts
//!
//! The chat↔journal turn boundary every host shares: `GenerationService` runs TS
//! `syncChatMessagesToPiSession` over the saved prior messages before a prompt, opens the
//! `PiVisibleTurnLease` through the harness's `beforeDurableTurn`, and commits it after the host
//! saved the visible assistant (or rolls it back). Covers a crash between the journal write and
//! the chat save, a stopped turn, a failed chat save, a relaunch, and a journal batch failure.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{
    FakeLimits, FakeTool, FauxModel, FauxStep, TEST_EPOCH_MS, clock, ids, llm_text, memory_session, text_reply,
    tool_reply,
};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog, PromptSource,
    ServiceDeps, SessionFactory, ToolCatalog,
};
use aiden_chats::store::{ChatStore, ChatStoreOptions, NewChat};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    StartTurnParams,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::Model;
use tokio::sync::{mpsc, oneshot};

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

struct AskForCommands;
impl ApprovalPolicy for AskForCommands {
    fn review(&self, _chat_id: &str, tool_name: &str, _args: &Object) -> ApprovalNeed {
        if tool_name == "run_command" {
            ApprovalNeed::Ask(Box::new(aiden_chat_orchestration::ApprovalAsk {
                summary: "Run a command".to_owned(),
                details: None,
                scopes: None,
                rule_target: None,
            }))
        } else {
            ApprovalNeed::Allow
        }
    }
}

fn owner(id: &str) -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: id.to_owned() }
}

fn content(end: &GenerationEnd) -> String {
    end.content.clone().map(String::from).unwrap_or_default()
}

/// A process-local journal per chat (the factory shape the hosts use).
#[derive(Default)]
struct Sessions(Mutex<HashMap<String, Arc<MemorySession>>>);
impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let session =
            self.0.lock().unwrap().entry(chat_id.to_owned()).or_insert_with(|| memory_session(chat_id)).clone();
        Ok(session)
    }
}

/// A plain recording sink (no host save): the turn's lease stays unclaimed, like a process that
/// dies before its chat write.
struct Sink(mpsc::UnboundedSender<GenerationEvent>);
impl GenerationSink for Sink {
    fn emit(&self, event: GenerationEvent) {
        self.0.send(event).ok();
    }
}

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_chats::store::AppendMeta;
use aiden_generation_core::contracts::CancelOrigin;

/// A host sink that saves the settled reply to the chat, like the desktop and `aiden serve`
/// sinks, and then commits the turn's visible-turn lease. `fail_next_save` makes the next save
/// fail and roll the lease back with evidence reconciliation.
struct LeaseHostSink {
    events: mpsc::UnboundedSender<GenerationEvent>,
    chats: Arc<ChatStore>,
    routes: Mutex<HashMap<String, String>>,
    service: std::sync::OnceLock<GenerationService>,
    fail_next_save: Arc<AtomicBool>,
}

impl LeaseHostSink {
    fn route(&self, stream_id: &str, chat_id: &str) {
        self.routes.lock().unwrap().insert(stream_id.to_owned(), chat_id.to_owned());
    }
}

impl GenerationSink for LeaseHostSink {
    fn emit(&self, mut event: GenerationEvent) {
        let stream_id = event.stream_id.clone();
        if matches!(event.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. }) {
            let chat_id = self.routes.lock().unwrap().get(&stream_id).cloned();
            let fail = self.fail_next_save.swap(false, Ordering::SeqCst);
            let mut rollback = None;
            if let GenerationEventBody::Done(end) | GenerationEventBody::Error { end, .. } = &mut event.body
                && end.chat.is_none()
            {
                if fail {
                    rollback = Some(true);
                } else if aiden_chat_orchestration::reply::should_save_reply(end) {
                    let message_id = format!("saved-{stream_id}");
                    let message = aiden_chat_orchestration::reply::assistant_reply(
                        &message_id,
                        end,
                        Some("faux"),
                        TEST_EPOCH_MS as f64,
                    );
                    let chat = chat_id
                        .as_ref()
                        .and_then(|chat_id| self.chats.append_message(chat_id, &message, AppendMeta::default()).ok());
                    if let Some(chat) = chat {
                        if let Some(service) = self.service.get() {
                            service.commit_visible_turn(&stream_id, &message_id, false);
                        }
                        end.chat = Some(Value::Object(chat));
                    } else {
                        rollback = Some(true);
                    }
                } else {
                    rollback = Some(false);
                }
            }
            if let Some(reconcile) = rollback
                && let Some(service) = self.service.get()
            {
                service.rollback_visible_turn(&stream_id, reconcile);
            }
        }
        self.events.send(event).ok();
    }
}

struct SyncRig {
    model: FauxModel,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    sink: Arc<LeaseHostSink>,
    chats: Arc<ChatStore>,
}

/// A service over `factory`, a real chat store under a temp dir, and [`LeaseHostSink`]. Runs on a
/// multi-thread runtime: the sink's commit blocks on the journal like the real hosts.
fn sync_rig(
    steps: Vec<FauxStep>,
    tools: Vec<Arc<dyn AgentTool>>,
    dir: &Path,
    factory: Arc<dyn SessionFactory>,
    fail_next_save: Arc<AtomicBool>,
) -> SyncRig {
    let model = FauxModel::new(steps);
    std::fs::create_dir_all(dir.join("chats")).unwrap();
    let chats = Arc::new(ChatStore::new(dir.join("chats"), ChatStoreOptions::default()));
    chats
        .create(NewChat {
            id: Some("chat-sync".to_owned()),
            provider_id: Some("faux".to_owned()),
            model: Some("faux".to_owned()),
            ..NewChat::default()
        })
        .unwrap();
    let (tx, events) = mpsc::unbounded_channel();
    let sink = Arc::new(LeaseHostSink {
        events: tx,
        chats: chats.clone(),
        routes: Mutex::new(HashMap::new()),
        service: std::sync::OnceLock::new(),
        fail_next_save,
    });
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(tools)),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: factory,
        sink: sink.clone(),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_chat_store(chats.clone());
    sink.service.set(service.clone()).ok();
    let commands = service.start();
    SyncRig { model, commands, events, sink, chats }
}

fn save_chat_message(chats: &ChatStore, id: &str, role: &str, content: &str, at: f64) {
    chats
        .append_message(
            "chat-sync",
            &json!({ "id": id, "role": role, "content": content, "createdAt": at }),
            AppendMeta::default(),
        )
        .unwrap();
}

impl SyncRig {
    async fn start(&self, stream_id: &str, chat_id: &str, text: &str, visible_id: &str) {
        self.sink.route(stream_id, chat_id);
        let (tx, rx) = oneshot::channel();
        let params = StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from(text),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: Some(visible_id.to_owned()),
            extra: Object::new(),
        };
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(params),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx.await.unwrap().unwrap();
    }

    async fn stop(&self, stream_id: &str) {
        assert!(self.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            origin: CancelOrigin::UserStop,
        }));
    }

    async fn until_end(&mut self) -> GenerationEnd {
        loop {
            let event = self.events.recv().await.expect("the service keeps its sink");
            match event.body {
                GenerationEventBody::Done(end) => return end,
                GenerationEventBody::Error { end, .. } => return end,
                _ => {}
            }
        }
    }

    /// The user/system text of one request, in order.
    fn request_text(&self, index: usize) -> Vec<String> {
        self.model.requests()[index].iter().map(llm_text).filter(|text| !text.is_empty()).collect()
    }
}

/// Every open transaction id on the branch, for envelope assertions.
async fn open_transactions(session: &dyn SessionPort) -> Vec<String> {
    let branch = session.branch().await.unwrap();
    let mut open = std::collections::BTreeSet::new();
    for entry in branch {
        if let aiden_agent_runtime::EntryKind::Custom { custom_type, data } = entry.kind
            && custom_type == aiden_agent_runtime::PI_TRANSACTION_MARKER
            && let Some(transaction) = data.get("transactionId").and_then(Value::as_str)
        {
            match data.get("phase").and_then(Value::as_str) {
                Some("begin") => {
                    open.insert(transaction.to_owned());
                }
                Some("commit") => {
                    open.remove(transaction);
                }
                _ => {}
            }
        }
    }
    open.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_journaled_reply_the_chat_never_saved_is_not_in_the_next_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(Sessions(Mutex::new(HashMap::new())));
    let rig = sync_rig(
        vec![FauxStep::Reply(text_reply("next answer"))],
        Vec::new(),
        dir.path(),
        sessions.clone(),
        Arc::default(),
    );
    // The previous turn is durable on both sides.
    let session = sessions.open("chat-sync").unwrap();
    aiden_compaction::chat_sync::sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[aiden_json::from_value(json!({
            "id": "u1", "role": "user", "content": "first prompt", "createdAt": 1.0
        }))
        .unwrap()],
        &aiden_generation_core::messages::PiModelRef {
            id: "faux".to_owned(),
            api: "openai-completions".to_owned(),
            provider: "faux".to_owned(),
        },
        &std::collections::BTreeMap::new(),
        &std::collections::BTreeMap::new(),
        &std::collections::BTreeMap::new(),
    )
    .await
    .unwrap();
    // A crash between the journal write and the chat save left this reply behind, inside the
    // turn's uncommitted visible-turn envelope; the chat never shows it.
    let crashed = aiden_compaction::chat_sync::begin_pi_visible_turn_lease(session.as_ref(), None).await;
    assert!(crashed.started());
    session.append_message(&aiden_agent_core::AgentMessage::Assistant(text_reply("orphan answer"))).await.unwrap();
    drop(crashed);
    // The next process open rolls the open envelope back (TS `reopen`), keeping the committed
    // prompt before it.
    aiden_agent_runtime::recover_uncommitted_transaction(session.as_ref()).await.unwrap();
    save_chat_message(&rig.chats, "u1", "user", "first prompt", 1.0);
    save_chat_message(&rig.chats, "a1", "assistant", "saved answer", 2.0);
    save_chat_message(&rig.chats, "u2", "user", "second prompt", 3.0);

    let mut rig = rig;
    rig.start("s1", "chat-sync", "second prompt", "u2").await;
    let end = rig.until_end().await;
    assert_eq!(content(&end), "next answer");
    let sent = rig.request_text(0);
    assert!(sent.iter().any(|text| text == "first prompt"), "the saved history is journaled: {sent:?}");
    assert!(sent.iter().any(|text| text == "saved answer"), "the saved reply is journaled: {sent:?}");
    assert_eq!(sent.iter().filter(|text| *text == "second prompt").count(), 1, "the prompt once: {sent:?}");
    assert!(!sent.iter().any(|text| text.contains("orphan answer")), "the orphan reply is not: {sent:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_turn_keeps_the_persons_prompt_in_the_next_context() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(Sessions(Mutex::new(HashMap::new())));
    let mut rig = sync_rig(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "run_command", json!({ "command": "npm test" }))])),
            FauxStep::Reply(text_reply("after the stop")),
        ],
        vec![Arc::new(FakeTool::text("run_command", "tests passed"))],
        dir.path(),
        sessions.clone(),
        Arc::default(),
    );
    save_chat_message(&rig.chats, "u1", "user", "first prompt", 1.0);
    rig.start("s1", "chat-sync", "first prompt", "u1").await;
    // Wait for the approval card (the run is live and the durable turn already opened).
    loop {
        if let GenerationEventBody::Approval(_) = rig.events.recv().await.unwrap().body {
            break;
        }
    }
    rig.stop("s1").await;
    let end = rig.until_end().await;
    assert!(end.cancelled);

    save_chat_message(&rig.chats, "u2", "user", "second prompt", 3.0);
    rig.start("s2", "chat-sync", "second prompt", "u2").await;
    rig.until_end().await;
    let sent = rig.request_text(1);
    assert_eq!(sent.iter().filter(|text| *text == "first prompt").count(), 1, "the stopped prompt stays: {sent:?}");
    assert_eq!(sent.iter().filter(|text| *text == "second prompt").count(), 1, "{sent:?}");
    assert!(!sent.iter().any(|text| text.contains("after the stop")), "the unstarted reply is never made up");
    // The kept tool evidence follows the prompt that caused it (TS `finalizePiTurnPersistence`:
    // history through the prompt, then `reconcileDurableEvidenceAfterRollback`, then the reply).
    let prompt_at = sent.iter().position(|text| text == "first prompt").unwrap();
    let evidence_at = sent.iter().position(|text| text == "Operation aborted").expect("the stopped call's evidence");
    assert!(evidence_at > prompt_at, "evidence after its prompt: {sent:?}");
}

/// A queued input the person sent while a turn ran is saved to the chat before the run settles
/// (run-input admission); when that turn is stopped, the input runs as its own owed turn. The
/// stopped turn's rollback must not journal it early, or the owed turn's own prompt append
/// would put it in the model's context twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_turn_never_journals_the_queued_input_its_owed_turn_sends() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(Sessions(Mutex::new(HashMap::new())));
    let mut rig = sync_rig(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "run_command", json!({ "command": "npm test" }))])),
            FauxStep::Reply(text_reply("owed answer")),
        ],
        vec![Arc::new(FakeTool::text("run_command", "tests passed"))],
        dir.path(),
        sessions.clone(),
        Arc::default(),
    );
    save_chat_message(&rig.chats, "u1", "user", "first prompt", 1.0);
    rig.start("s1", "chat-sync", "first prompt", "u1").await;
    loop {
        if let GenerationEventBody::Approval(_) = rig.events.recv().await.unwrap().body {
            break;
        }
    }
    // The queued input is admitted (saved) while the turn waits, then the person stops the turn.
    save_chat_message(&rig.chats, "u2", "user", "queued prompt", 2.0);
    rig.stop("s1").await;
    assert!(rig.until_end().await.cancelled);

    rig.start("s2", "chat-sync", "queued prompt", "u2").await;
    rig.until_end().await;
    let sent = rig.request_text(1);
    assert_eq!(sent.iter().filter(|text| *text == "first prompt").count(), 1, "{sent:?}");
    assert_eq!(sent.iter().filter(|text| *text == "queued prompt").count(), 1, "the owed prompt once: {sent:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_chat_save_rolls_the_turn_back_and_keeps_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(Sessions(Mutex::new(HashMap::new())));
    let fail = Arc::new(AtomicBool::new(true));
    let mut rig = sync_rig(
        vec![FauxStep::Reply(text_reply("unsaved answer")), FauxStep::Reply(text_reply("next answer"))],
        Vec::new(),
        dir.path(),
        sessions.clone(),
        fail,
    );
    save_chat_message(&rig.chats, "u1", "user", "first prompt", 1.0);
    rig.start("s1", "chat-sync", "first prompt", "u1").await;
    let end = rig.until_end().await;
    assert_eq!(content(&end), "unsaved answer");
    assert!(end.chat.is_none(), "the host reported the failed save");
    let session = sessions.open("chat-sync").unwrap();
    assert!(open_transactions(session.as_ref()).await.is_empty(), "the failed save's envelope is closed");

    save_chat_message(&rig.chats, "u2", "user", "second prompt", 3.0);
    rig.start("s2", "chat-sync", "second prompt", "u2").await;
    rig.until_end().await;
    let sent = rig.request_text(1);
    assert_eq!(sent.iter().filter(|text| *text == "first prompt").count(), 1, "{sent:?}");
    assert!(!sent.iter().any(|text| text.contains("unsaved answer")), "the unsaved reply is gone: {sent:?}");
}

/// The persistent factory both hosts use (`PersistentSessions`), without seeds: the prompt-time
/// sync is the only writer of saved history.
struct PersistentFactory(aiden_compaction::PersistentSessions);

impl SessionFactory for PersistentFactory {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        self.0.open(chat_id, Vec::new())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relaunch_rolls_back_a_crashed_turn_and_resyncs_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let user_data = dir.path().join("profile");
    let clock = clock();
    let ids = ids();
    // First process: the reply is journaled inside the open turn, then the process dies before
    // the chat save (the sink is a plain recorder that never commits).
    let sessions = Arc::new(PersistentFactory(aiden_compaction::PersistentSessions::new(
        user_data.clone(),
        clock.clone(),
        ids.clone(),
    )));
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let chats = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
    chats
        .create(NewChat {
            id: Some("chat-sync".to_owned()),
            provider_id: Some("faux".to_owned()),
            model: Some("faux".to_owned()),
            ..NewChat::default()
        })
        .unwrap();
    save_chat_message(&chats, "u1", "user", "first prompt", 1.0);
    let model =
        FauxModel::new(vec![FauxStep::Reply(text_reply("crashed answer")), FauxStep::Reply(text_reply("next answer"))]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: sessions.clone(),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock.clone(),
        ids: ids.clone(),
    })
    .with_chat_store(chats.clone());
    let commands = service.start();
    let (reply_tx, reply_rx) = oneshot::channel();
    assert!(commands.send(AgentCommand::StartTurn {
        stream_id: "s1".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-sync".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("first prompt"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: Some("u1".to_owned()),
            extra: Object::new(),
        }),
        reply: Box::new(move |result| {
            reply_tx.send(result).ok();
        }),
    }));
    reply_rx.await.unwrap().unwrap();
    loop {
        if matches!(events.recv().await.unwrap().body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. })
        {
            break;
        }
    }
    drop(commands);
    drop(service);
    drop(sessions);

    // Relaunch: the open envelope is rolled back on open, and the next prompt heals the journal
    // from the chat (which never held the crashed answer).
    let sessions =
        Arc::new(PersistentFactory(aiden_compaction::PersistentSessions::new(user_data, clock.clone(), ids.clone())));
    let journal = sessions.open("chat-sync").unwrap();
    assert!(
        journal.build_context().await.unwrap().messages.iter().all(|message| {
            !aiden_json::to_string(&aiden_json::to_value(message).unwrap()).contains("crashed answer")
        }),
        "the crashed turn rolls back on open"
    );
    save_chat_message(&chats, "u2", "user", "second prompt", 3.0);
    let (tx, mut events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: None,
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: sessions.clone(),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock,
        ids,
    })
    .with_chat_store(chats.clone());
    let commands = service.start();
    let (reply_tx, reply_rx) = oneshot::channel();
    assert!(commands.send(AgentCommand::StartTurn {
        stream_id: "s2".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-sync".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("second prompt"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: Some("u2".to_owned()),
            extra: Object::new(),
        }),
        reply: Box::new(move |result| {
            reply_tx.send(result).ok();
        }),
    }));
    reply_rx.await.unwrap().unwrap();
    loop {
        if matches!(events.recv().await.unwrap().body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. })
        {
            break;
        }
    }
    let requests = model.requests();
    let sent: Vec<String> = requests[1].iter().map(llm_text).filter(|text| !text.is_empty()).collect();
    assert_eq!(sent.iter().filter(|text| *text == "first prompt").count(), 1, "{sent:?}");
    assert_eq!(sent.iter().filter(|text| *text == "second prompt").count(), 1, "{sent:?}");
    assert!(!sent.iter().any(|text| text.contains("crashed answer")), "the orphan reply stays out: {sent:?}");
}

/// One assistant journal append fails once (a durable batch failure mid-turn); every other write
/// reaches the session.
struct FailOneAssistantAppend {
    inner: Arc<MemorySession>,
    fail: AtomicBool,
}

#[async_trait::async_trait]
impl SessionPort for FailOneAssistantAppend {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }

    async fn append_message(
        &self,
        message: &aiden_agent_core::AgentMessage,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        if matches!(message, aiden_agent_core::AgentMessage::Assistant(_)) && self.fail.swap(false, Ordering::SeqCst) {
            return Err(aiden_agent_runtime::SessionError("injected batch failure".to_owned()));
        }
        self.inner.append_message(message).await
    }

    async fn append_compaction(
        &self,
        compaction: aiden_agent_runtime::CompactionAppend,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.inner.append_compaction(compaction).await
    }

    async fn append_branch_summary(
        &self,
        from_id: &str,
        summary: &str,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }

    async fn append_custom_entry(
        &self,
        custom_type: &str,
        data: Value,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }

    async fn build_context(&self) -> Result<aiden_agent_runtime::SessionContext, aiden_agent_runtime::SessionError> {
        self.inner.build_context().await
    }

    async fn branch(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, aiden_agent_runtime::SessionError> {
        self.inner.branch().await
    }

    async fn entries(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, aiden_agent_runtime::SessionError> {
        self.inner.entries().await
    }

    async fn leaf_id(&self) -> Result<Option<String>, aiden_agent_runtime::SessionError> {
        self.inner.leaf_id().await
    }

    async fn move_to(&self, id: Option<&str>) -> Result<(), aiden_agent_runtime::SessionError> {
        self.inner.move_to(id).await
    }
}

struct FailingSessions(Arc<FailOneAssistantAppend>);

impl SessionFactory for FailingSessions {
    fn open(&self, _chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        Ok(self.0.clone())
    }
}

/// ts: primary generation reconciles a visible assistant after a journal batch failure
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primary_generation_reconciles_a_visible_assistant_after_a_journal_batch_failure() {
    let dir = tempfile::tempdir().unwrap();
    let session = Arc::new(FailOneAssistantAppend { inner: memory_session("chat-sync"), fail: AtomicBool::new(true) });
    let factory = Arc::new(FailingSessions(session.clone()));
    let mut rig =
        sync_rig(vec![FauxStep::Reply(text_reply("visible partial"))], Vec::new(), dir.path(), factory, Arc::default());
    save_chat_message(&rig.chats, "u1", "user", "first prompt", 1.0);
    rig.start("s1", "chat-sync", "first prompt", "u1").await;
    let end = rig.until_end().await;
    assert_eq!(content(&end), "visible partial", "the visible reply was saved from the run's text");
    assert!(open_transactions(session.as_ref()).await.is_empty(), "the reconciled turn leaves no open envelope");
    let context = session.build_context().await.unwrap().messages;
    let texts: Vec<String> =
        context.iter().map(|message| aiden_json::to_string(&aiden_json::to_value(message).unwrap())).collect();
    assert_eq!(texts.iter().filter(|text| text.contains("first prompt")).count(), 1, "{texts:?}");
    assert_eq!(texts.iter().filter(|text| text.contains("visible partial")).count(), 1, "{texts:?}");
}
