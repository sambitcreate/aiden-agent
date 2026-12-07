//! port-of: main/services/fork-summary-service.test.ts
//!
//! The TS faux provider is a scripted [`SummaryRuntimePort`]: each request's payload is recorded
//! as JSON (`JSON.stringify(context)`) and answered by the next scripted reply. The journal case
//! uses the real `PiCompactionSessionStore` in a temporary folder.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentMessage};
use aiden_agent_runtime::session::{SessionEntry, SessionPort};
use aiden_agent_runtime::{CompletionRequest, MemorySession};
use aiden_agent_testkit::{clock, ids};
use aiden_chat_orchestration::fork_summary::{
    ForkSummaryDeps, ForkSummaryOptions, ForkSummaryRuntime, ForkSummaryService,
};
use aiden_chats::contracts::fork_summary_holds_send;
use aiden_chats::store::ForkSummaryUpdate;
use aiden_compaction::SummaryRequestMeta;
use aiden_compaction::SummaryRuntimePort;
use aiden_compaction::chat_sync::{append_pi_messages, begin_pi_visible_turn_lease, sync_chat_messages_to_pi_session};
use aiden_compaction::fork_summary_journal::{ensure_pi_fork_summary, journal_entries_after};
use aiden_compaction::session_store::PiCompactionSessionStore;
use aiden_compaction::visible_projection::project_visible_history_without_skills_with_fork_summary;
use aiden_generation_core::messages::PiModelRef;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{AssistantMessage, Content, Model, StopReason};
use aiden_protocol::ChatMessage;
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use tokio::sync::oneshot;

const PROVIDER: &str = "fork-summary";
const MODEL: &str = "fork-summary-model";

fn model() -> Model {
    Model {
        id: MODEL.to_owned(),
        name: MODEL.to_owned(),
        api: "openai-completions".to_owned(),
        provider: PROVIDER.to_owned(),
        base_url: "https://fork-summary.invalid/v1".to_owned(),
        context_window: 100_000.0,
        max_tokens: 1_000.0,
        ..Model::default()
    }
}

fn model_ref() -> PiModelRef {
    PiModelRef { id: MODEL.to_owned(), api: "openai-completions".to_owned(), provider: PROVIDER.to_owned() }
}

/// `fauxAssistantMessage(content, { stopReason, errorMessage })`.
fn reply(content: Vec<Content>, stop_reason: StopReason, error_message: Option<&str>) -> AssistantMessage {
    let mut message = AssistantMessage::pending(&model(), 1.0);
    message.content = content;
    message.stop_reason = stop_reason;
    message.error_message = error_message.map(str::to_owned);
    message.usage.input = 10.0;
    message.usage.output = 5.0;
    message.usage.total_tokens = 15.0;
    message
}

fn text_reply(text: &str) -> AssistantMessage {
    reply(vec![Content::text(text)], StopReason::Stop, None)
}

type Response = Box<dyn FnOnce(String) -> BoxFuture<'static, AssistantMessage> + Send>;

/// The faux provider: scripted replies, recorded payloads.
#[derive(Default)]
struct Faux {
    responses: Mutex<VecDeque<Response>>,
    payloads: Mutex<Vec<String>>,
}

impl Faux {
    fn set_responses(&self, responses: Vec<Response>) {
        *self.responses.lock().unwrap() = responses.into();
    }

    fn payloads(&self) -> Vec<String> {
        self.payloads.lock().unwrap().clone()
    }
}

fn respond(message: AssistantMessage) -> Response {
    Box::new(move |_| Box::pin(async move { message }))
}

/// `JSON.stringify(context)`.
fn payload_text(request: &CompletionRequest) -> String {
    let messages: Vec<Value> = request.messages.iter().map(|message| aiden_json::to_value(message).unwrap()).collect();
    aiden_json::to_string(&json!({ "systemPrompt": request.system_prompt, "messages": messages }))
}

#[async_trait]
impl SummaryRuntimePort for Faux {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        _meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        let payload = payload_text(&request);
        self.payloads.lock().unwrap().push(payload.clone());
        let next = self.responses.lock().unwrap().pop_front();
        match next {
            Some(response) => Ok(response(payload).await),
            None => Err(AgentError::new("No faux response is queued.")),
        }
    }
}

fn visible(id: &str, role: &str, content: &str) -> Value {
    json!({ "id": id, "role": role, "content": content, "createdAt": 1 })
}

fn source_messages() -> Vec<Value> {
    vec![
        visible("u1", "user", "PRE_CUT_PROMPT"),
        visible("a1", "assistant", "PRE_CUT_ANSWER"),
        visible("u2", "user", "POST_CUT_PROMPT"),
        visible("a2", "assistant", "POST_CUT_ANSWER"),
    ]
}

fn chat_messages(values: &[Value]) -> Vec<ChatMessage> {
    values.iter().map(|value| aiden_json::from_value_ref(value).unwrap()).collect()
}

type Chats = Arc<Mutex<HashMap<String, Object>>>;

/// A source chat and its fork after `a1`, with a pending summary.
fn chats_fixture(instructions: Option<&str>) -> Chats {
    let source = json!({
        "id": "source", "title": "Source", "providerId": PROVIDER, "model": MODEL,
        "messages": source_messages(), "createdAt": 1, "updatedAt": 1,
    });
    let mut summary = json!({ "state": "pending", "afterMessageId": "f-a1" });
    if let Some(instructions) = instructions {
        summary.as_object_mut().unwrap().insert("instructions", instructions.into());
    }
    let fork = json!({
        "id": "fork", "title": "Source (fork)", "providerId": PROVIDER, "model": MODEL,
        "messages": [visible("f-u1", "user", "PRE_CUT_PROMPT"), visible("f-a1", "assistant", "PRE_CUT_ANSWER")],
        "forkedFrom": { "chatId": "source", "messageId": "a1", "position": "after", "at": 2, "summary": summary },
        "createdAt": 2, "updatedAt": 2,
    });
    let mut chats = HashMap::new();
    chats.insert("source".to_owned(), source.as_object().unwrap().clone());
    chats.insert("fork".to_owned(), fork.as_object().unwrap().clone());
    Arc::new(Mutex::new(chats))
}

struct Deps {
    chats: Chats,
    faux: Arc<Faux>,
    skills: bool,
    journals: Option<Arc<PiCompactionSessionStore>>,
    runtime_fails: bool,
    published: Mutex<Vec<Option<Value>>>,
    usage: Mutex<Vec<AssistantMessage>>,
}

#[async_trait]
impl ForkSummaryDeps for Deps {
    fn get_chat(&self, chat_id: &str) -> Option<Object> {
        self.chats.lock().unwrap().get(chat_id).cloned()
    }

    fn update_fork_summary(
        &self,
        chat_id: &str,
        next: &dyn Fn(Option<&Value>, &Object) -> ForkSummaryUpdate,
    ) -> Result<Option<Object>, String> {
        let mut chats = self.chats.lock().unwrap();
        let Some(chat) = chats.get_mut(chat_id) else { return Ok(None) };
        let Some(mut lineage) = chat.get("forkedFrom").and_then(Value::as_object).cloned() else { return Ok(None) };
        let snapshot = chat.clone();
        match next(lineage.get("summary"), &snapshot) {
            ForkSummaryUpdate::Refuse => return Ok(None),
            ForkSummaryUpdate::Clear => {
                lineage.remove("summary");
            }
            ForkSummaryUpdate::Set(summary) => {
                lineage.insert("summary", summary);
            }
        }
        chat.insert("forkedFrom", Value::Object(lineage));
        Ok(Some(chat.clone()))
    }

    async fn journal_entries_after(
        &self,
        chat_id: &str,
        message_id: &str,
    ) -> Result<Option<Vec<SessionEntry>>, String> {
        match &self.journals {
            Some(store) => journal_entries_after(store, chat_id, message_id).await,
            None => Ok(None),
        }
    }

    fn skills_enabled(&self) -> bool {
        self.skills
    }

    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model: &str,
        _conversation_id: &str,
    ) -> Result<ForkSummaryRuntime, String> {
        if self.runtime_fails {
            return Err("missing credential".to_owned());
        }
        Ok(ForkSummaryRuntime { model: model(), transport: self.faux.clone(), local: false })
    }

    fn record_usage(&self, message: &AssistantMessage, _runtime: &ForkSummaryRuntime) {
        self.usage.lock().unwrap().push(message.clone());
    }

    fn published(&self, chat: &Object) {
        let summary = chat.get("forkedFrom").and_then(|lineage| lineage.get("summary")).cloned();
        self.published.lock().unwrap().push(summary);
    }
}

struct Fixture {
    service: ForkSummaryService,
    deps: Arc<Deps>,
}

impl Fixture {
    fn summary(&self) -> Option<Value> {
        self.deps.chats.lock().unwrap().get("fork")?.get("forkedFrom")?.get("summary").cloned()
    }

    fn published_states(&self) -> Vec<Option<String>> {
        self.deps
            .published
            .lock()
            .unwrap()
            .iter()
            .map(|summary| summary.as_ref().and_then(|s| s.get("state")).and_then(Value::as_str).map(str::to_owned))
            .collect()
    }
}

#[derive(Default)]
struct Overrides {
    skills: bool,
    journals: Option<Arc<PiCompactionSessionStore>>,
    runtime_fails: bool,
}

fn service_fixture(chats: Chats, faux: Arc<Faux>, overrides: Overrides) -> Fixture {
    let deps = Arc::new(Deps {
        chats,
        faux,
        skills: overrides.skills,
        journals: overrides.journals,
        runtime_fails: overrides.runtime_fails,
        published: Mutex::default(),
        usage: Mutex::default(),
    });
    let service = ForkSummaryService::new(ForkSummaryOptions {
        deps: deps.clone(),
        runtime: tokio::runtime::Handle::current(),
        clock: clock(),
        ids: ids(),
    });
    Fixture { service, deps }
}

fn lineage(chats: &Chats, id: &str) -> Option<Value> {
    chats.lock().unwrap().get(id)?.get("forkedFrom").cloned()
}

fn state(summary: Option<&Value>) -> Option<&str> {
    summary?.get("state").and_then(Value::as_str)
}

fn context_texts(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| match message {
            AgentMessage::BranchSummary(summary) => vec![format!("branch:{}", summary.summary)],
            AgentMessage::User(user) => match &user.content {
                aiden_pi_ai::MessageContent::Text(text) => vec![text.to_string()],
                aiden_pi_ai::MessageContent::Blocks(blocks) => blocks
                    .iter()
                    .filter_map(|block| match block {
                        Content::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect(),
            },
            AgentMessage::Assistant(assistant) => assistant
                .content
                .iter()
                .filter_map(|block| match block {
                    Content::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn memory_session(id: &str) -> Arc<MemorySession> {
    Arc::new(MemorySession::new(id, clock(), ids()))
}

/// ts: a fork summary covers only what the source did after the fork point
#[tokio::test]
async fn a_fork_summary_covers_only_what_the_source_did_after_the_fork_point() {
    let faux = Arc::new(Faux::default());
    faux.set_responses(vec![respond(text_reply("The user asked a follow-up and got POST_CUT_ANSWER."))]);
    let chats = chats_fixture(Some("the follow-up"));
    let fixture = service_fixture(chats.clone(), faux.clone(), Overrides::default());

    assert!(fork_summary_holds_send(lineage(&chats, "fork").as_ref()));
    fixture.service.run("fork").await;

    let payloads = faux.payloads();
    assert_eq!(payloads.len(), 1);
    assert!(payloads[0].contains("POST_CUT_PROMPT"));
    assert!(payloads[0].contains("POST_CUT_ANSWER"));
    assert!(!payloads[0].contains("PRE_CUT_PROMPT"));
    assert!(payloads[0].contains("the follow-up"), "the user's focus reaches the summarizer");

    let ready = fixture.summary().unwrap();
    assert_eq!(state(Some(&ready)), Some("ready"));
    assert_eq!(ready.get("text").and_then(Value::as_str), Some("The user asked a follow-up and got POST_CUT_ANSWER."));
    assert_eq!(ready.get("instructions").and_then(Value::as_str), Some("the follow-up"));
    assert!(!fork_summary_holds_send(lineage(&chats, "fork").as_ref()));
    assert_eq!(fixture.published_states(), vec![Some("ready".to_owned())]);
    assert_eq!(fixture.deps.usage.lock().unwrap().len(), 1, "the summary's model usage is recorded");

    // The fork's next turn sees the summary right after its last copied
    // message and before the new prompt, once.
    let fork_messages =
        chat_messages(chats.lock().unwrap().get("fork").unwrap().get("messages").unwrap().as_array().unwrap());
    let session = memory_session("fork");
    assert!(ensure_pi_fork_summary(session.as_ref(), &fork_messages, Some(&ready), &model_ref()).await.unwrap());
    assert!(!ensure_pi_fork_summary(session.as_ref(), &fork_messages, Some(&ready), &model_ref()).await.unwrap());
    let mut next = fork_messages.clone();
    next.extend(chat_messages(&[visible("f-u2", "user", "A different follow-up")]));
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &next,
        &model_ref(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await
    .unwrap();
    let texts = context_texts(&session.build_context().await.unwrap().messages);
    assert_eq!(texts.len(), 4);
    assert_eq!(texts[..2], ["PRE_CUT_PROMPT", "PRE_CUT_ANSWER"]);
    assert!(texts[2].starts_with("branch:This chat was forked from another chat."));
    assert!(texts[2].contains("got POST_CUT_ANSWER"));
    assert_eq!(texts[3], "A different follow-up");

    // With Skills off, the projected context still carries it in place.
    let projected = project_visible_history_without_skills_with_fork_summary(
        memory_session("fork-skill-free"),
        &fork_messages,
        &model_ref(),
        Some(&ready),
    )
    .await
    .unwrap();
    let projected_texts = context_texts(&projected.build_context().await.unwrap().messages);
    assert_eq!(projected_texts[..2], ["PRE_CUT_PROMPT", "PRE_CUT_ANSWER"]);
    assert!(projected_texts[2].contains("got POST_CUT_ANSWER"));
}

/// ts: with Skills on, the summary reads the source journal after the cut
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_skills_on_the_summary_reads_the_source_journal_after_the_cut() {
    let root = aiden_testkit::TempRoot::new();
    let store = Arc::new(PiCompactionSessionStore::new(root.path(), clock(), ids()));
    let faux = Arc::new(Faux::default());
    let tool_reply =
        |content: Vec<Content>, stop_reason: StopReason| AgentMessage::Assistant(reply(content, stop_reason, None));

    // The source's second turn ran a tool; only the journal records the call.
    let journal = store.open_chat("source").await.unwrap();
    let source = chat_messages(&source_messages());
    let settle = async |history: &[ChatMessage], generated: Vec<AgentMessage>, assistant_id: &str| {
        sync_chat_messages_to_pi_session(
            journal.as_ref(),
            history,
            &model_ref(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        let mut lease = begin_pi_visible_turn_lease(journal.as_ref(), None).await;
        append_pi_messages(journal.as_ref(), &generated, None).await.unwrap();
        lease.commit(assistant_id, false).await.unwrap();
    };
    settle(&source[..1], vec![tool_reply(vec![Content::text("PRE_CUT_ANSWER")], StopReason::Stop)], "a1").await;
    let call: Content = aiden_json::from_value(json!({
        "type": "toolCall", "id": "call-1", "name": "read", "arguments": { "path": "notes.md" },
    }))
    .unwrap();
    let result: AgentMessage = aiden_json::from_value(json!({
        "role": "toolResult", "toolCallId": "call-1", "toolName": "read",
        "content": [{ "type": "text", "text": "POST_CUT_TOOL_OUTPUT" }], "isError": false, "timestamp": 2,
    }))
    .unwrap();
    settle(
        &source[..3],
        vec![
            tool_reply(vec![call], StopReason::ToolUse),
            result,
            tool_reply(vec![Content::text("POST_CUT_ANSWER")], StopReason::Stop),
        ],
        "a2",
    )
    .await;

    faux.set_responses(vec![respond(text_reply("Read notes.md."))]);
    let chats = chats_fixture(None);
    let fixture = service_fixture(
        chats,
        faux.clone(),
        Overrides { skills: true, journals: Some(store.clone()), ..Overrides::default() },
    );
    fixture.service.run("fork").await;

    assert_eq!(state(fixture.summary().as_ref()), Some("ready"));
    let payloads = faux.payloads();
    assert!(payloads[0].contains(r#"read(path=\"notes.md\")"#), "{}", payloads[0]);
    assert!(!payloads[0].contains("PRE_CUT_PROMPT"));
    assert_eq!(fixture.summary().unwrap().get("files"), Some(&json!({ "read": ["notes.md"], "modified": [] })));
}

/// ts: a failed summary holds sends until it is retried or skipped
#[tokio::test]
async fn a_failed_summary_holds_sends_until_it_is_retried_or_skipped() {
    let faux = Arc::new(Faux::default());
    faux.set_responses(vec![
        respond(reply(Vec::new(), StopReason::Error, Some("provider is down"))),
        respond(text_reply("Recovered summary.")),
    ]);
    let chats = chats_fixture(None);
    let fixture = service_fixture(chats.clone(), faux.clone(), Overrides::default());

    fixture.service.run("fork").await;
    assert_eq!(state(fixture.summary().as_ref()), Some("failed"));
    assert!(fixture.summary().unwrap().get("error").and_then(Value::as_str).is_some_and(|e| !e.is_empty()));
    assert!(fork_summary_holds_send(lineage(&chats, "fork").as_ref()));
    let missing = fixture.service.skip("missing").unwrap_err();
    assert!(missing.to_string().contains("no unfinished summary"));

    fixture.service.retry("fork").unwrap();
    assert_eq!(state(fixture.summary().as_ref()), Some("pending"));
    fixture.service.run("fork").await;
    assert_eq!(state(fixture.summary().as_ref()), Some("ready"));
    assert_eq!(fixture.summary().unwrap().get("text").and_then(Value::as_str), Some("Recovered summary."));
    let again = fixture.service.retry("fork").unwrap_err();
    assert!(again.to_string().contains("no failed summary"));

    // Continue without summary turns a failed fork into a plain fork.
    let skipped = chats_fixture(None);
    let skipping =
        service_fixture(skipped.clone(), faux.clone(), Overrides { runtime_fails: true, ..Overrides::default() });
    skipping.service.run("fork").await;
    assert_eq!(
        skipping.summary().unwrap().get("error").and_then(Value::as_str),
        Some("The original chat's model is unavailable.")
    );
    skipping.service.skip("fork").unwrap();
    assert_eq!(skipping.summary(), None);
    assert!(!fork_summary_holds_send(lineage(&skipped, "fork").as_ref()));
    assert_eq!(
        lineage(&skipped, "fork").unwrap().get("chatId").and_then(Value::as_str),
        Some("source"),
        "the lineage itself stays"
    );
}

/// ts: cancelling a running summary leaves it failed, and an interrupted one fails at startup
#[tokio::test]
async fn cancelling_a_running_summary_leaves_it_failed_and_an_interrupted_one_fails_at_startup() {
    let faux = Arc::new(Faux::default());
    let (release, released) = oneshot::channel::<()>();
    let (started, provider_started) = oneshot::channel::<()>();
    let response: Response = Box::new(move |_| {
        Box::pin(async move {
            let _ = started.send(());
            let _ = released.await;
            text_reply("Too late.")
        })
    });
    faux.set_responses(vec![response]);
    let chats = chats_fixture(None);
    let fixture = service_fixture(chats, faux.clone(), Overrides::default());
    let running = fixture.service.run("fork");
    provider_started.await.unwrap();
    assert!(fixture.service.is_running("fork"));
    let refused = fixture.service.skip("fork").unwrap_err();
    assert!(refused.to_string().contains("Cancel the summary"));
    assert!(fixture.service.cancel("fork"));
    release.send(()).unwrap();
    running.await;
    let summary = fixture.summary().unwrap();
    assert_eq!(
        (summary.get("state").and_then(Value::as_str), summary.get("error").and_then(Value::as_str)),
        (Some("failed"), Some("Summary cancelled."))
    );
    assert!(!fixture.service.cancel("fork"));

    let interrupted = chats_fixture(None);
    let recovery = service_fixture(interrupted, faux, Overrides::default());
    recovery.service.settle_interrupted("fork").unwrap();
    assert_eq!(state(recovery.summary().as_ref()), Some("failed"));
    assert_eq!(recovery.published_states(), vec![Some("failed".to_owned())]);
}
