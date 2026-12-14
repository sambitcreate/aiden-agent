//! port-of: main/services/side-call-prefix.test.ts
//!
//! Side calls on the parent's cached prefix, end to end: a real chat turn runs through a
//! [`RuntimeHarness`] whose stream records each request on the real side-call prefix ledger
//! ([`SideCallPrefixStream`], TS `withSideCallPrefixLedger`), then a side question (the real
//! [`BtwService`]) or a same-model review (the real advisor tool of [`AdvisorRuntime`]) sends its
//! request, and both are rendered through the real Anthropic Messages adapter offline
//! (`anthropic_messages::build_request`, TS `createPromptRequestRecorder`): its tools, system and
//! messages must extend the parent's last request byte for byte. The ledger, memory-fact and
//! chat prompt-cache cases live in `aiden-agent-runtime`'s `side_call_prefix.rs`.
//!
//! The TS cases also assert `harness.networkCalls === 0`: TS renders through the adapter's real
//! `fetch` path and refuses it. The Rust recorder renders with `build_request`, which builds the
//! HTTP request without a transport, so there is no dispatch to count.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use aiden_agent_core::{
    AgentError, AgentMessage, AgentTool, AgentToolResult, AssistantEventStream, CancelSignal, NoHooks, StreamFn,
    StreamRequest, ToolExecution, ToolFailure, ToolUpdates, tool_declaration,
};
use aiden_agent_runtime::ports::{CompactionCheck, CompactionPort, RuntimeExtension};
use aiden_agent_runtime::side_call_prefix::{
    ApprovedMemoryFacts, SideCallPrefixLedger, SideCallPrefixLedgerSettings, SideCallPrefixStream,
};
use aiden_agent_runtime::{
    AppendEach, Durability, HarnessExtras, HarnessOptions, RunInput, RunOptions, RuntimeHarness,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, text_reply, tool_reply, user};
use aiden_extensions::advisor::{
    ADVISOR_CONTINUATION_INSTRUCTION, AdvisorAttemptFailure, AdvisorAttemptJournal, AdvisorAttemptState,
    AdvisorAttemptV1, AdvisorCandidate, AdvisorExecutor, AdvisorExtensionInput, AdvisorGenerationScope,
    AdvisorProviderInfo, AdvisorResolvedRuntime, AdvisorRuntime, AdvisorRuntimeDependencies, AdvisorStreamOptions,
    snapshot_advisor_runtime_messages,
};
use aiden_extensions::btw_shared::{BtwEventPayload, BtwEventV1, BtwTerminalStatus};
use aiden_extensions::rpiv_btw::{
    BtwChatMessage, BtwChatSnapshot, BtwOperationRegistry, BtwOwner, BtwReplyIdentity, BtwRequest, BtwRequestFn,
    BtwResolvedRuntime, BtwService, BtwServiceDependencies, BtwUsageRecord, InvalidationDisposer,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::api::anthropic_messages;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Content, Context, Message, MessageContent, Model,
    SimpleStreamOptions, StopReason, SystemMessage, TextContent, TranscriptContext, Usage,
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, mpsc};

const CHAT_ID: &str = "chat-a";
/// `HARNESS_CHAT_ID`: the session the recorder renders every request with.
const HARNESS_CHAT_ID: &str = "prompt-prefix-harness";

// ---------------------------------------------------------------------------------------------
// The prompt prefix recorder (TS `createPromptRequestRecorder`, Anthropic Messages wire).
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct WireSegment {
    kind: &'static str,
    hash: String,
}

/// `RecordedPromptRequest`.
struct Recorded {
    wire: Vec<WireSegment>,
    settings: Object,
    cache_markers: Vec<Value>,
    rendered: String,
}

impl Recorded {
    /// `carries(text)`: the rendered payload holds `text`, JSON-escaped.
    fn carries(&self, text: &str) -> bool {
        let quoted = aiden_json::to_string(&json!(text));
        self.rendered.contains(&quoted[1..quoted.len() - 1])
    }
}

fn short_hash(value: &Value) -> String {
    let digest = Sha256::digest(aiden_json::to_string(value).as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Breakpoint markers move to the newest message each request; they are not prompt bytes.
fn without_cache_markers(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(without_cache_markers).collect()),
        Value::Object(object) => {
            let mut out = Object::new();
            for (key, entry) in object.iter() {
                if key.as_str() != "cache_control" {
                    out.insert(key.as_str(), without_cache_markers(entry));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// A string `content` is the same prompt as one text block.
fn with_text_block_content(value: &Value) -> Value {
    let Some(object) = value.as_object() else { return value.clone() };
    if matches!(object.get("role").and_then(Value::as_str), Some("user" | "assistant"))
        && let Some(text) = object.get("content").and_then(Value::as_str)
    {
        let mut out = object.clone();
        out.insert("content", json!([{ "type": "text", "text": text }]));
        return Value::Object(out);
    }
    value.clone()
}

fn segment(kind: &'static str, value: &Value) -> WireSegment {
    WireSegment { kind, hash: short_hash(&without_cache_markers(&with_text_block_content(value))) }
}

/// `promptWireSegments(payload)` for an Anthropic Messages payload: tools, system, messages.
fn wire_segments(payload: &Object) -> Vec<WireSegment> {
    let mut segments = Vec::new();
    if let Some(tools) = payload.get("tools").and_then(Value::as_array)
        && !tools.is_empty()
    {
        segments.push(segment("tools", &Value::Array(tools.clone())));
    }
    match payload.get("system") {
        Some(Value::Array(blocks)) => segments.extend(blocks.iter().map(|block| segment("system", block))),
        Some(system) if system.as_str().is_some() => segments.push(segment("system", system)),
        _ => {}
    }
    for item in payload.get("messages").and_then(Value::as_array).into_iter().flatten() {
        let kind = match item.get("role").and_then(Value::as_str) {
            Some("system" | "developer") => "system",
            _ => "messages",
        };
        segments.push(segment(kind, item));
    }
    segments
}

fn cache_markers_in(value: &Value, into: &mut Vec<Value>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| cache_markers_in(item, into)),
        Value::Object(object) => {
            for (key, entry) in object.iter() {
                if key.as_str() == "cache_control" {
                    into.push(entry.clone());
                } else {
                    cache_markers_in(entry, into);
                }
            }
        }
        _ => {}
    }
}

/// `record(context, at, options)`: render `messages` the way the Anthropic wire sends them. With
/// `options`, the request's own output cap, reasoning, `tool_choice` and retention are rendered
/// (on a reasoning model); without them, short retention and no reasoning.
fn record(model: &Model, messages: &[Message], options: Option<&SimpleStreamOptions>) -> Recorded {
    let mut compat = Object::new();
    compat.insert("supportsMidConvoSystemMessages", Value::Bool(false));
    compat.insert("supportsMidConvoToolChanges", Value::Bool(false));
    let render_model = Model {
        api: aiden_pi_ai::API_ANTHROPIC_MESSAGES.to_owned(),
        base_url: "https://offline.invalid".to_owned(),
        compat: Some(compat),
        reasoning: options.is_some_and(|o| o.reasoning.is_some()) || model.reasoning,
        ..model.clone()
    };
    let picked = options.cloned().unwrap_or_default();
    let render_options = SimpleStreamOptions {
        api_key: Some("offline-noncredential".to_owned()),
        cache_retention: Some(picked.cache_retention.unwrap_or(CacheRetention::Short)),
        session_id: Some(picked.session_id.clone().unwrap_or_else(|| HARNESS_CHAT_ID.to_owned())),
        reasoning: picked.reasoning.clone(),
        thinking_budgets: picked.thinking_budgets.clone(),
        max_tokens: picked.max_tokens,
        tool_choice: picked.tool_choice.clone(),
        temperature: picked.temperature,
        ..SimpleStreamOptions::default()
    };
    let context = Context { system_prompt: None, messages: messages.to_vec(), tools: None };
    let http = anthropic_messages::build_request(&render_model, &context, &render_options).expect("rendered payload");
    let payload = aiden_json::parse(&http.body).expect("payload JSON");
    let object = payload.as_object().expect("payload object").clone();
    let mut settings = Object::new();
    for (key, entry) in object.iter() {
        if !matches!(key.as_str(), "tools" | "system" | "instructions" | "messages" | "input" | "contents") {
            settings.insert(key.as_str(), entry.clone());
        }
    }
    let mut cache_markers = Vec::new();
    cache_markers_in(&payload, &mut cache_markers);
    Recorded { wire: wire_segments(&object), settings, cache_markers, rendered: http.body }
}

/// `comparePromptRequests(previous, current).wire`: where `current` stopped extending `previous`.
fn wire_mismatch(previous: &Recorded, current: &Recorded) -> Option<(usize, &'static str)> {
    for (index, before) in previous.wire.iter().enumerate() {
        let Some(after) = current.wire.get(index) else { break };
        if after != before {
            return Some((index, after.kind));
        }
    }
    None
}

fn assert_extends(parent: &Recorded, side: &Recorded) {
    assert_eq!(side.wire.first().map(|s| s.kind), Some("tools"), "the side call keeps the parent's tools declared");
    assert_eq!(wire_mismatch(parent, side), None, "the side call extends the parent's request");
    assert!(side.wire.len() > parent.wire.len(), "the side call appends after the parent's request");
}

/// `(sent.context.tools ?? [])`: the tools the request declares.
fn declared_tools(messages: &[Message]) -> Vec<aiden_pi_ai::Tool> {
    aiden_pi_ai::transcript::current_tools(messages)
}

fn context_json(messages: &[Message]) -> String {
    aiden_json::to_string(&aiden_json::to_value(&messages.to_vec()).unwrap())
}

// ---------------------------------------------------------------------------------------------
// The prompt prefix harness (TS `createPromptPrefixHarness`): one chat turn on a RuntimeHarness.
// ---------------------------------------------------------------------------------------------

fn harness_model() -> Model {
    Model { provider: HARNESS_CHAT_ID.to_owned(), ..aiden_pi_ai::faux::faux_model() }
}

/// One request the turn's stream was sent: its messages and options.
#[derive(Clone)]
struct ParentRequest {
    messages: Vec<Message>,
    options: SimpleStreamOptions,
}

/// The chat's own settings on every request, as llm-client passes them (`wrapStream`).
#[derive(Clone, Default)]
struct ChatSettings {
    /// Requests go to a thinking model.
    thinking_model: bool,
    reasoning: Option<String>,
    tool_choice: Option<String>,
}

/// The harness's stream: records each request as sent, with the chat's settings applied, then
/// hands it to `inner` (the ledgered faux provider).
struct RecordingStream {
    inner: Arc<dyn StreamFn>,
    settings: ChatSettings,
    sent: Arc<Mutex<Vec<ParentRequest>>>,
}

#[async_trait]
impl StreamFn for RecordingStream {
    async fn stream(&self, mut request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        if self.settings.thinking_model {
            request.model.reasoning = true;
        }
        if self.settings.reasoning.is_some() {
            request.reasoning.clone_from(&self.settings.reasoning);
        }
        if self.settings.tool_choice.is_some() {
            request.tool_choice.clone_from(&self.settings.tool_choice);
        }
        self.sent.lock().unwrap().push(ParentRequest {
            messages: request.messages.clone(),
            options: SimpleStreamOptions {
                reasoning: request.reasoning.clone(),
                tool_choice: request.tool_choice.clone(),
                cache_retention: request.cache_retention,
                ..SimpleStreamOptions::default()
            },
        });
        self.inner.stream(request).await
    }
}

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

/// What one turn leaves behind.
struct TurnRun {
    model: Model,
    requests: Vec<ParentRequest>,
}

struct TurnInput {
    prompt: &'static str,
    system_prompt: String,
    tools: Vec<Arc<dyn AgentTool>>,
    extensions: Vec<Arc<dyn RuntimeExtension>>,
    responses: Vec<AssistantMessage>,
    settings: ChatSettings,
    approved_memory_facts: Option<ApprovedMemoryFacts>,
    /// Filled with the running harness, for the advisor's live transcript (`agentState()`).
    harness_slot: Option<Arc<OnceLock<Weak<RuntimeHarness>>>>,
}

/// `harness.turn(input)`: one chat turn whose requests go on `ledger` under [`CHAT_ID`].
async fn turn(ledger: &SideCallPrefixLedger, input: TurnInput) -> TurnRun {
    let model = harness_model();
    let faux = FauxModel::with_model(model.clone(), input.responses.into_iter().map(FauxStep::Reply).collect());
    let mut ledgered = SideCallPrefixStream::new(Arc::new(faux), ledger.clone(), CHAT_ID);
    if let Some(approved) = input.approved_memory_facts {
        ledgered = ledgered.with_approved_memory_facts(approved);
    }
    let sent: Arc<Mutex<Vec<ParentRequest>>> = Arc::default();
    let stream =
        Arc::new(RecordingStream { inner: Arc::new(ledgered), settings: input.settings.clone(), sent: sent.clone() });
    let mut declared: Vec<aiden_pi_ai::Tool> = input.tools.iter().map(|tool| tool_declaration(tool.as_ref())).collect();
    for extension in &input.extensions {
        declared.extend(extension.tools().iter().map(|tool| tool_declaration(tool.as_ref())));
    }
    let head = AgentMessage::System(SystemMessage {
        content: MessageContent::Text(input.system_prompt),
        sections: None,
        tools_added: (!declared.is_empty()).then_some(declared),
        tools_removed: None,
        timestamp: 0.0,
    });
    let harness = Arc::new(RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.clone(),
            thinking_level: input.settings.reasoning.clone().unwrap_or_else(|| "off".to_owned()),
            tools: input.tools,
            messages: vec![head],
            stream,
            host: Arc::new(NoHooks),
            extensions: input.extensions,
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session: memory_session("prompt-prefix-harness"),
                append_messages: Arc::new(AppendEach),
                compaction: Arc::new(NoopCompaction),
                effects: None,
            }),
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras::default(),
    ));
    if let Some(slot) = &input.harness_slot {
        slot.set(Arc::downgrade(&harness)).ok();
    }
    harness
        .run_managed(RunInput::AppendAndRun { message: user(input.prompt), following: vec![] }, RunOptions::default())
        .await
        .expect("the turn completes");
    let requests = sent.lock().unwrap().clone();
    TurnRun { model, requests }
}

fn live_ledger() -> SideCallPrefixLedger {
    SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        ..SideCallPrefixLedgerSettings::default()
    })
}

/// `listFiles`, counting its runs.
struct ListFiles {
    parameters: Value,
    runs: Arc<AtomicUsize>,
}

impl ListFiles {
    fn tool(runs: Arc<AtomicUsize>) -> Arc<dyn AgentTool> {
        Arc::new(Self { parameters: json!({ "type": "object", "properties": {} }), runs })
    }
}

#[async_trait]
impl AgentTool for ListFiles {
    fn name(&self) -> &str {
        "list_files"
    }
    fn label(&self) -> &str {
        "List files"
    }
    fn description(&self) -> &str {
        "List the files in the workspace."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(AgentToolResult::text("a.ts\nb.ts"))
    }
}

fn list_files() -> Arc<dyn AgentTool> {
    ListFiles::tool(Arc::default())
}

/// A one-reply chat turn: "Which files are there?" answered "Two: a.ts and b.ts.".
async fn simple_turn(ledger: &SideCallPrefixLedger, system_prompt: &str) -> TurnRun {
    turn(
        ledger,
        TurnInput {
            prompt: "Which files are there?",
            system_prompt: system_prompt.to_owned(),
            tools: vec![list_files()],
            extensions: Vec::new(),
            responses: vec![text_reply("Two: a.ts and b.ts.")],
            settings: ChatSettings::default(),
            approved_memory_facts: None,
            harness_slot: None,
        },
    )
    .await
}

// ---------------------------------------------------------------------------------------------
// Scripted provider answers (TS `scriptedStream` / `capturingStream`).
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Text(&'static str),
    Throw,
    Error,
    Empty,
}

fn reply_for(model: &Model, text: &str, stop_reason: StopReason) -> AssistantMessage {
    let content = if text.is_empty() {
        Vec::new()
    } else {
        vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })]
    };
    let mut message = aiden_pi_ai::faux::faux_assistant_message(content, stop_reason, 5.0);
    message.api = model.api.clone();
    message.provider = model.provider.clone();
    message.model = model.id.clone();
    message.usage = Usage { input: 1.0, output: 1.0, total_tokens: 2.0, ..Usage::default() };
    message
}

/// The answer for the `n`th request (1-based), the last answer repeating.
fn answer_at(answers: &[Answer], n: usize) -> Answer {
    answers[n.min(answers.len()) - 1]
}

// ---------------------------------------------------------------------------------------------
// The side question (`BtwService`).
// ---------------------------------------------------------------------------------------------

type SentBtw = Arc<Mutex<Vec<BtwRequest>>>;

/// `scriptedStream(answers, sent)` as the side question's `streamSimple`.
fn scripted_request_fn(answers: Vec<Answer>, sent: SentBtw) -> BtwRequestFn {
    Arc::new(move |model: &Model, request: BtwRequest| {
        let n = {
            let mut sent = sent.lock().unwrap();
            sent.push(request);
            sent.len()
        };
        let (tx, rx) = mpsc::unbounded_channel();
        match answer_at(&answers, n) {
            Answer::Throw => return Err("Provider dispatch failed.".to_owned()),
            Answer::Error => {
                let mut error = reply_for(model, "", StopReason::Error);
                error.error_message = Some("Upstream failed.".to_owned());
                tx.send(AssistantMessageEvent::Error { reason: StopReason::Error, error }).ok();
            }
            Answer::Empty => {
                let message = reply_for(model, "", StopReason::Stop);
                tx.send(AssistantMessageEvent::Done { reason: StopReason::Stop, message }).ok();
            }
            Answer::Text(text) => {
                let message = reply_for(model, text, StopReason::Stop);
                tx.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: text.to_owned() }).ok();
                tx.send(AssistantMessageEvent::Done { reason: StopReason::Stop, message }).ok();
            }
        }
        Ok(rx)
    })
}

struct BtwDeps {
    model: Model,
    ledger: SideCallPrefixLedger,
    parent_reply: Option<AssistantMessage>,
    request_fn: BtwRequestFn,
    registry: Arc<BtwOperationRegistry>,
}

#[async_trait]
impl BtwServiceDependencies for BtwDeps {
    async fn get_chat(&self, chat_id: &str) -> Result<Option<BtwChatSnapshot>, String> {
        Ok(Some(BtwChatSnapshot {
            id: chat_id.to_owned(),
            provider_id: Some(self.model.provider.clone()),
            model: Some(self.model.id.clone()),
            is_regular_surface: true,
            messages: vec![
                BtwChatMessage {
                    role: "user".into(),
                    content: "Which files are there?".into(),
                    stop_reason: None,
                    hook_blocked: false,
                    created_at: 1.0,
                    pi: None,
                },
                BtwChatMessage {
                    role: "assistant".into(),
                    content: "Two: a.ts and b.ts.".into(),
                    stop_reason: self.parent_reply.as_ref().map(|reply| reply.stop_reason),
                    hook_blocked: false,
                    created_at: 2.0,
                    pi: self.parent_reply.as_ref().map(|reply| BtwReplyIdentity {
                        timestamp: reply.timestamp,
                        provider: reply.provider.clone(),
                        model: reply.model.clone(),
                    }),
                },
            ],
        }))
    }

    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<BtwResolvedRuntime, String> {
        Ok(BtwResolvedRuntime {
            provider_id: self.model.provider.clone(),
            model: self.model.clone(),
            stream_fn: Arc::new(|_model: &Model, _context: TranscriptContext, _signal: CancelSignal| {
                panic!("every side-question request carries its stream options")
            }),
            api_key: Some("side-secret".to_owned()),
            headers: Vec::new(),
            request_fn: Some(self.request_fn.clone()),
        })
    }

    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }

    async fn record_usage(&self, _record: BtwUsageRecord) -> Result<(), String> {
        Ok(())
    }

    fn registry(&self) -> &Arc<BtwOperationRegistry> {
        &self.registry
    }

    async fn parent_prefix(&self, chat_id: &str) -> Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix> {
        self.ledger.latest(chat_id).await
    }
}

fn btw_service(
    model: &Model,
    ledger: &SideCallPrefixLedger,
    parent_reply: Option<AssistantMessage>,
    request_fn: BtwRequestFn,
) -> BtwService {
    BtwService::new(Arc::new(BtwDeps {
        model: model.clone(),
        ledger: ledger.clone(),
        parent_reply,
        request_fn,
        registry: BtwOperationRegistry::new(2),
    }))
}

struct Owner {
    events: Mutex<Vec<BtwEventV1>>,
    ended: Notify,
}

impl BtwOwner for Owner {
    fn document_id(&self) -> &str {
        "document-a"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, event: BtwEventV1) -> Result<(), String> {
        let terminal = matches!(event.payload, BtwEventPayload::Terminal { .. });
        self.events.lock().unwrap().push(event);
        if terminal {
            self.ended.notify_one();
        }
        Ok(())
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send + Sync>) -> Result<InvalidationDisposer, String> {
        Ok(Box::new(|| Ok(())))
    }
}

/// `sideQuestion(service, question)`: every event until the terminal one.
async fn side_question(service: &BtwService, question: &str) -> Vec<BtwEventPayload> {
    let owner = Arc::new(Owner { events: Mutex::default(), ended: Notify::new() });
    let ended = owner.ended.notified();
    service.start(CHAT_ID, question, owner.clone()).await.expect("the side question starts");
    tokio::time::timeout(Duration::from_secs(2), ended).await.expect("Side question timed out.");
    owner.events.lock().unwrap().iter().map(|event| event.payload.clone()).collect()
}

fn terminal(events: &[BtwEventPayload]) -> Option<(BtwTerminalStatus, Option<String>)> {
    match events.last() {
        Some(BtwEventPayload::Terminal { status, answer, .. }) => Some((*status, answer.clone())),
        _ => None,
    }
}

/// The ledger's recorded reply for the chat.
async fn parent_reply(ledger: &SideCallPrefixLedger) -> AssistantMessage {
    ledger.latest(CHAT_ID).await.expect("the ledger holds the turn's last request").response
}

// ---------------------------------------------------------------------------------------------
// The advisor (`AdvisorRuntime`).
// ---------------------------------------------------------------------------------------------

/// One review request: its context and options.
#[derive(Clone)]
struct SentReview {
    messages: Vec<Message>,
    options: AdvisorStreamOptions,
}

impl SentReview {
    /// `options.cacheRetention`.
    fn cache_retention(&self) -> Option<CacheRetention> {
        match &self.options.continuation {
            Some(continuation) => continuation.stream.cache_retention,
            None => match self.options.cache_retention.as_deref() {
                Some("none") => Some(CacheRetention::None),
                Some("short") => Some(CacheRetention::Short),
                Some("long") => Some(CacheRetention::Long),
                _ => None,
            },
        }
    }

    /// `options.reasoning`.
    fn reasoning(&self) -> Option<&str> {
        match &self.options.continuation {
            Some(continuation) => continuation.stream.reasoning.as_deref(),
            None => self.options.reasoning.as_deref(),
        }
    }
}

struct NoJournal;

fn attempt(id: &str, state: AdvisorAttemptState, failure: AdvisorAttemptFailure) -> AdvisorAttemptV1 {
    AdvisorAttemptV1 {
        version: 1,
        attempt_id: id.into(),
        provider_id: "p".into(),
        model_id: "m".into(),
        state,
        failure,
        prepared_at: 1.0,
        updated_at: 1.0,
        usage_recorded: false,
    }
}

#[async_trait]
impl AdvisorAttemptJournal for NoJournal {
    async fn initialize(&self) -> Result<(), String> {
        Ok(())
    }
    async fn prepare(&self, attempt_id: &str, _provider_id: &str, _model_id: &str) -> Result<AdvisorAttemptV1, String> {
        Ok(attempt(attempt_id, AdvisorAttemptState::Prepared, AdvisorAttemptFailure::None))
    }
    async fn mark_dispatch_started(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        Ok(attempt(attempt_id, AdvisorAttemptState::DispatchStarted, AdvisorAttemptFailure::None))
    }
    async fn settle(
        &self,
        attempt_id: &str,
        state: AdvisorAttemptState,
        failure: AdvisorAttemptFailure,
    ) -> Result<AdvisorAttemptV1, String> {
        Ok(attempt(attempt_id, state, failure))
    }
    async fn mark_usage_recorded(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        let mut record = attempt(attempt_id, AdvisorAttemptState::Completed, AdvisorAttemptFailure::None);
        record.usage_recorded = true;
        Ok(record)
    }
    async fn list(&self) -> Result<Vec<AdvisorAttemptV1>, String> {
        Ok(Vec::new())
    }
}

struct Reviewer {
    provider: AdvisorProviderInfo,
    model: Model,
    answers: Vec<Answer>,
    sent: Arc<Mutex<Vec<SentReview>>>,
}

#[async_trait]
impl AdvisorResolvedRuntime for Reviewer {
    fn provider(&self) -> &AdvisorProviderInfo {
        &self.provider
    }
    fn model(&self) -> &Model {
        &self.model
    }
    fn api_key(&self) -> Option<&str> {
        Some("side-secret")
    }
    fn headers(&self) -> Option<&std::collections::BTreeMap<String, String>> {
        None
    }
    async fn consult(
        &self,
        context: TranscriptContext,
        options: AdvisorStreamOptions,
        _signal: CancelSignal,
    ) -> Result<AssistantMessage, String> {
        let n = {
            let mut sent = self.sent.lock().unwrap();
            sent.push(SentReview { messages: context.messages, options });
            sent.len()
        };
        match answer_at(&self.answers, n) {
            Answer::Throw => Err("Provider dispatch failed.".to_owned()),
            Answer::Error => {
                let mut error = reply_for(&self.model, "", StopReason::Error);
                error.error_message = Some("Upstream failed.".to_owned());
                Ok(error)
            }
            Answer::Empty => Ok(reply_for(&self.model, "", StopReason::Stop)),
            Answer::Text(text) => Ok(reply_for(&self.model, text, StopReason::Stop)),
        }
    }
}

struct AdvisorDeps {
    attempts: Arc<dyn AdvisorAttemptJournal>,
    candidate: AdvisorCandidate,
    target: Model,
    answers: Vec<Answer>,
    sent: Arc<Mutex<Vec<SentReview>>>,
}

#[async_trait]
impl AdvisorRuntimeDependencies for AdvisorDeps {
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal> {
        &self.attempts
    }
    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String> {
        Ok(vec![self.candidate.clone()])
    }
    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String> {
        Ok(Arc::new(Reviewer {
            provider: AdvisorProviderInfo {
                id: self.target.provider.clone(),
                label: "Provider".to_owned(),
                models: vec![self.target.id.clone()],
                default_model: None,
                model_metadata: std::collections::BTreeMap::new(),
                needs_key: true,
                has_key: true,
                is_builtin: false,
            },
            model: self.target.clone(),
            answers: self.answers.clone(),
            sent: self.sent.clone(),
        }))
    }
    async fn record_usage(
        &self,
        _message: &AssistantMessage,
        _runtime: &dyn AdvisorResolvedRuntime,
        _attempt_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn record_unreported_usage(
        &self,
        _runtime: &dyn AdvisorResolvedRuntime,
        _status: &str,
        _attempt_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum AdvisorToolName {
    Advisor,
    ListFiles,
}

struct AdvisorTurnInput {
    answers: Vec<Answer>,
    order: Vec<AdvisorToolName>,
    effort: Option<&'static str>,
    /// The chat's reasoning on the executor's requests.
    parent_reasoning: Option<&'static str>,
    /// `false`: the advisor sees no live transcript, so an earlier call has no result.
    live_messages: bool,
}

struct AdvisorTurn {
    model: Model,
    /// The executor's first request.
    executor_request: Recorded,
    /// The executor's request after the tools ran: it carries the advisor's result.
    final_request: Recorded,
    list_runs: usize,
    sent: Vec<SentReview>,
}

/// `advisorTurn(input)`: one executor turn whose first reply calls the tools in `order` (the
/// advisor on the executor's own model) and then answers.
async fn advisor_turn(input: AdvisorTurnInput) -> AdvisorTurn {
    let ledger = live_ledger();
    let base = harness_model();
    // A review at an effort needs a thinking model; the chat runs on the same one.
    let target = Model { reasoning: input.effort.is_some() || base.reasoning, ..base.clone() };
    let candidate = AdvisorCandidate {
        provider_id: target.provider.clone(),
        provider_label: "Provider".to_owned(),
        model_id: target.id.clone(),
        model_label: target.name.clone(),
        efforts: input.effort.map(|effort| vec![effort.to_owned()]).unwrap_or_default(),
    };
    let sent: Arc<Mutex<Vec<SentReview>>> = Arc::default();
    let advisor = AdvisorRuntime::new(Arc::new(AdvisorDeps {
        attempts: Arc::new(NoJournal),
        candidate,
        target: target.clone(),
        answers: input.answers.clone(),
        sent: sent.clone(),
    }));
    let list_runs = Arc::new(AtomicUsize::new(0));
    let counted_list = ListFiles::tool(list_runs.clone());
    let slot: Arc<OnceLock<Weak<RuntimeHarness>>> = Arc::default();
    let live_slot = slot.clone();
    let live = input.live_messages;
    let prefix_ledger = ledger.clone();
    let extension = advisor
        .extension_for_generation(AdvisorExtensionInput {
            scope: AdvisorGenerationScope {
                usage_source: Some("chat".to_owned()),
                interaction_surface: Some("desktop".to_owned()),
                mode: None,
                bot: false,
                child: false,
                renderer_owner: true,
                excluded: false,
            },
            executor: AdvisorExecutor {
                provider_id: target.provider.clone(),
                model_id: target.id.clone(),
                effort: None,
            },
            executor_tools: vec![counted_list.clone()],
            get_live_messages: Arc::new(move |tool_call_id: &str| {
                let Some(harness) = live_slot.get().and_then(Weak::upgrade).filter(|_| live) else {
                    return Vec::new();
                };
                let state = harness.state();
                snapshot_advisor_runtime_messages(&state.messages, state.streaming_message.as_ref(), tool_call_id)
            }),
            request_questionnaire: None,
            chooser_by_turn: false,
            side_call_prefix: Some(Arc::new(move || {
                let ledger = prefix_ledger.clone();
                Box::pin(async move { ledger.latest(CHAT_ID).await })
            })),
        })
        .await
        .expect("the advisor extension is admitted");
    let tool_count = extension.tools().len();
    assert!(tool_count > 0);
    let calls: Vec<(String, &str, Value)> = input
        .order
        .iter()
        .enumerate()
        .map(|(index, name)| match name {
            AdvisorToolName::Advisor => {
                let mut args = json!({ "providerId": target.provider.clone(), "modelId": target.id.clone() });
                if let (Some(effort), Some(object)) = (input.effort, args.as_object_mut()) {
                    object.insert("effort", json!(effort));
                }
                (format!("call-{index}"), "advisor", args)
            }
            AdvisorToolName::ListFiles => (format!("call-{index}"), "list_files", json!({})),
        })
        .collect();
    let call_refs: Vec<(&str, &str, Value)> =
        calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.clone())).collect();
    let system_prompt = format!("You are Aiden.\n\n{}", extension.system_prompt().unwrap_or_default());
    let run = turn(
        &ledger,
        TurnInput {
            prompt: "Should we migrate the storage now?",
            system_prompt,
            tools: vec![counted_list],
            extensions: vec![extension],
            responses: vec![tool_reply(&call_refs), text_reply("The advisor says to check the boundary first.")],
            settings: ChatSettings {
                thinking_model: input.effort.is_some(),
                reasoning: input.parent_reasoning.map(str::to_owned),
                tool_choice: None,
            },
            approved_memory_facts: None,
            harness_slot: Some(slot),
        },
    )
    .await;
    let executor = run.requests.first().expect("the executor's first request");
    let last = run.requests.last().expect("the executor's last request");
    AdvisorTurn {
        executor_request: record(&run.model, &executor.messages, None),
        final_request: record(&run.model, &last.messages, None),
        model: run.model,
        list_runs: list_runs.load(Ordering::SeqCst),
        sent: sent.lock().unwrap().clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// describe("side calls on the parent prefix")
// ---------------------------------------------------------------------------------------------

/// ts: a side question continues the parent's last request with its tools, system and messages
#[tokio::test]
async fn a_side_question_continues_the_parents_last_request_with_its_tools_system_and_messages() {
    let ledger = live_ledger();
    let run = turn(
        &ledger,
        TurnInput {
            prompt: "Which files are there?",
            system_prompt: "You are Aiden, working in a small repository.".to_owned(),
            tools: vec![list_files()],
            extensions: Vec::new(),
            responses: vec![tool_reply(&[("call-1", "list_files", json!({}))]), text_reply("Two: a.ts and b.ts.")],
            settings: ChatSettings::default(),
            approved_memory_facts: None,
            harness_slot: None,
        },
    )
    .await;
    let parent = record(&run.model, &run.requests.last().unwrap().messages, None);
    let prefix = ledger.latest(CHAT_ID).await;
    assert!(prefix.is_some(), "the ledger holds the turn's last request");

    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &run.model,
        &ledger,
        Some(prefix.unwrap().response),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    let events = side_question(&service, "What does list_files do?").await;
    assert_eq!(terminal(&events).map(|(status, _)| status), Some(BtwTerminalStatus::Completed));
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let request = &sent[0];
    let side = record(&run.model, &request.messages, None);
    assert_extends(&parent, &side);
    assert!(side.carries("What does list_files do?"));
    assert_eq!(request.options.stream.cache_retention, Some(CacheRetention::Short));
    assert!(request.options.disable_continuation);
    assert_eq!(request.options.stream.api_key.as_deref(), Some("side-secret"));
}

/// ts: a side question without a live parent prefix sends an isolated one-off request
#[tokio::test]
async fn a_side_question_without_a_live_parent_prefix_sends_an_isolated_one_off_request() {
    let ledger = live_ledger();
    let run = simple_turn(&ledger, "You are Aiden.").await;
    let reply = parent_reply(&ledger).await;
    ledger.forget(CHAT_ID);
    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &run.model,
        &ledger,
        Some(reply),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    side_question(&service, "Why?").await;
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].options.stream.cache_retention, Some(CacheRetention::None));
    assert!(declared_tools(&sent[0].messages).is_empty());
}

/// ts: a side question after a newer chat message does not continue a stale prefix
#[tokio::test]
async fn a_side_question_after_a_newer_chat_message_does_not_continue_a_stale_prefix() {
    let ledger = live_ledger();
    let run = simple_turn(&ledger, "You are Aiden.").await;
    // The chat's last reply is not the one the ledger recorded (an edit or a later turn).
    let mut other = reply_for(&run.model, "A different reply.", StopReason::Stop);
    other.timestamp = 123.0;
    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &run.model,
        &ledger,
        Some(other),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    side_question(&service, "Why?").await;
    assert_eq!(sent.lock().unwrap()[0].options.stream.cache_retention, Some(CacheRetention::None));
}

/// ts: a same-model advisor review continues the executor's request and runs no tool
#[tokio::test]
async fn a_same_model_advisor_review_continues_the_executors_request_and_runs_no_tool() {
    let run = advisor_turn(AdvisorTurnInput {
        answers: vec![Answer::Text("Check the boundary first.")],
        order: vec![AdvisorToolName::Advisor, AdvisorToolName::ListFiles],
        effort: None,
        parent_reasoning: None,
        live_messages: true,
    })
    .await;
    assert_eq!(run.sent.len(), 1, "the review sent one request");
    let request = &run.sent[0];
    let review = record(&run.model, &request.messages, None);
    assert_extends(&run.executor_request, &review);
    assert!(review.carries(ADVISOR_CONTINUATION_INSTRUCTION));
    assert!(
        review.carries("Not run: the task is paused for an advisor review."),
        "a call after the advisor has not run"
    );
    assert_eq!(request.cache_retention(), Some(CacheRetention::Short));
    assert!(request.options.continuation.as_ref().is_some_and(|c| c.disable_continuation));
    assert_eq!(request.options.api_key.as_deref(), Some("side-secret"));
    // The executor's turn ran its own list_files call once; the review ran none.
    assert_eq!(run.list_runs, 1);
    assert!(run.final_request.carries("Check the boundary first."));
}

/// ts: an advisor review after a finished tool call carries that call's real result
#[tokio::test]
async fn an_advisor_review_after_a_finished_tool_call_carries_that_calls_real_result() {
    let run = advisor_turn(AdvisorTurnInput {
        answers: vec![Answer::Text("Looks fine.")],
        order: vec![AdvisorToolName::ListFiles, AdvisorToolName::Advisor],
        effort: None,
        parent_reasoning: None,
        live_messages: true,
    })
    .await;
    assert_eq!(run.sent.len(), 1);
    let request = &run.sent[0];
    assert_eq!(request.cache_retention(), Some(CacheRetention::Short));
    let review = record(&run.model, &request.messages, None);
    assert_extends(&run.executor_request, &review);
    assert!(review.carries("a.ts\nb.ts"), "the review sees list_files' output");
    assert!(!review.carries("Not run: the task is paused for an advisor review."));
    assert_eq!(run.list_runs, 1);
}

/// ts: an advisor review whose earlier call has no result yet is a separate request
#[tokio::test]
async fn an_advisor_review_whose_earlier_call_has_no_result_yet_is_a_separate_request() {
    let run = advisor_turn(AdvisorTurnInput {
        answers: vec![Answer::Text("Looks fine.")],
        order: vec![AdvisorToolName::ListFiles, AdvisorToolName::Advisor],
        effort: None,
        parent_reasoning: None,
        live_messages: false,
    })
    .await;
    assert_eq!(run.sent.len(), 1);
    assert_eq!(run.sent[0].cache_retention(), Some(CacheRetention::None));
    assert!(declared_tools(&run.sent[0].messages).is_empty());
    assert!(run.final_request.carries("Looks fine."));
}

/// ts: an advisor review at a different effort is a separate one-off request
#[tokio::test]
async fn an_advisor_review_at_a_different_effort_is_a_separate_one_off_request() {
    let run = advisor_turn(AdvisorTurnInput {
        answers: vec![Answer::Text("Looks fine.")],
        order: vec![AdvisorToolName::Advisor],
        effort: Some("high"),
        parent_reasoning: None,
        live_messages: true,
    })
    .await;
    assert_eq!(run.sent.len(), 1);
    assert_eq!(run.sent[0].cache_retention(), Some(CacheRetention::None));
    assert_eq!(run.sent[0].reasoning(), Some("high"));
    assert!(declared_tools(&run.sent[0].messages).is_empty());
}

/// ts: an advisor review at the executor's effort continues its request
#[tokio::test]
async fn an_advisor_review_at_the_executors_effort_continues_its_request() {
    let run = advisor_turn(AdvisorTurnInput {
        answers: vec![Answer::Text("Looks fine.")],
        order: vec![AdvisorToolName::Advisor],
        effort: Some("high"),
        parent_reasoning: Some("high"),
        live_messages: true,
    })
    .await;
    assert_eq!(run.sent.len(), 1);
    assert_eq!(run.sent[0].cache_retention(), Some(CacheRetention::Short));
    assert_eq!(run.sent[0].reasoning(), Some("high"));
    assert_extends(&run.executor_request, &record(&run.model, &run.sent[0].messages, None));
}

/// `failureLabel`.
const FAILURES: [Answer; 3] = [Answer::Throw, Answer::Error, Answer::Empty];

/// ts: an advisor continuation that ${failureLabel[failure]} falls back to the separate review
#[tokio::test]
async fn an_advisor_continuation_that_fails_falls_back_to_the_separate_review() {
    for failure in FAILURES {
        let run = advisor_turn(AdvisorTurnInput {
            answers: vec![failure, Answer::Text("Check the boundary first.")],
            order: vec![AdvisorToolName::Advisor],
            effort: None,
            parent_reasoning: None,
            live_messages: true,
        })
        .await;
        assert_eq!(run.sent.len(), 2);
        assert_eq!(run.sent[0].cache_retention(), Some(CacheRetention::Short));
        assert_eq!(run.sent[1].cache_retention(), Some(CacheRetention::None));
        assert!(declared_tools(&run.sent[1].messages).is_empty());
        assert!(run.final_request.carries("Advisor guidance"));
        assert!(run.final_request.carries("Check the boundary first."));
    }
}

/// ts: a side question whose continuation ${failureLabel[failure]} falls back to the isolated request
#[tokio::test]
async fn a_side_question_whose_continuation_fails_falls_back_to_the_isolated_request() {
    for failure in FAILURES {
        let ledger = live_ledger();
        let run = simple_turn(&ledger, "You are Aiden.").await;
        let prefix = ledger.latest(CHAT_ID).await;
        assert!(prefix.is_some());
        let sent: SentBtw = Arc::default();
        let service = btw_service(
            &run.model,
            &ledger,
            Some(prefix.unwrap().response),
            scripted_request_fn(vec![failure, Answer::Text("It lists the workspace.")], sent.clone()),
        );
        let events = side_question(&service, "Why?").await;
        let sent = sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].options.stream.cache_retention, Some(CacheRetention::Short));
        assert_eq!(sent[1].options.stream.cache_retention, Some(CacheRetention::None));
        assert!(
            events.iter().any(|event| matches!(event, BtwEventPayload::Reset)),
            "the side panel drops the continuation's partial answer"
        );
        let (status, answer) = terminal(&events).expect("a terminal event");
        assert_eq!(status, BtwTerminalStatus::Completed);
        assert_eq!(answer.as_deref(), Some("It lists the workspace."));
    }
}

/// ts: a side call replays the parent's thinking, tool choice and cache marker; only its output cap differs
#[tokio::test]
async fn a_side_call_replays_the_parents_thinking_tool_choice_and_cache_marker_only_its_output_cap_differs() {
    let ledger = live_ledger();
    // The chat's own settings, as llm-client passes them.
    let run = turn(
        &ledger,
        TurnInput {
            prompt: "Which files are there?",
            system_prompt: "You are Aiden.".to_owned(),
            tools: vec![list_files()],
            extensions: Vec::new(),
            responses: vec![text_reply("Two: a.ts and b.ts.")],
            settings: ChatSettings {
                thinking_model: false,
                reasoning: Some("high".to_owned()),
                tool_choice: Some("auto".to_owned()),
            },
            approved_memory_facts: None,
            harness_slot: None,
        },
    )
    .await;
    let prefix = ledger.latest(CHAT_ID).await;
    let parent = run.requests.last().cloned();
    assert!(prefix.is_some() && parent.is_some());
    let parent = parent.unwrap();
    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &run.model,
        &ledger,
        Some(prefix.unwrap().response),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    side_question(&service, "Why?").await;
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let parent_request = record(&run.model, &parent.messages, Some(&parent.options));
    let side = record(&run.model, &sent[0].messages, Some(&sent[0].options.stream));
    assert_extends(&parent_request, &side);
    assert!(parent_request.settings.get("thinking").is_some(), "the parent request thinks");
    assert!(parent_request.settings.get("tool_choice").is_some(), "the parent request names its tool choice");
    let without_cap = |settings: &Object| {
        let mut out = settings.clone();
        out.remove("max_tokens");
        out
    };
    assert_eq!(
        without_cap(&side.settings),
        without_cap(&parent_request.settings),
        "thinking, tool choice and every cache-keyed setting match"
    );
    assert!(side.settings.get("max_tokens").and_then(Value::as_f64).is_some());
    assert!(!parent_request.cache_markers.is_empty());
    assert_eq!(side.cache_markers, parent_request.cache_markers, "the same retention marks the request");
}

// ---------------------------------------------------------------------------------------------
// describe("memory the parent prefix stated")
// ---------------------------------------------------------------------------------------------

const FACT: &str = "- [memory:fact-1] Prefers tabs over spaces.";

async fn fact_turn(approved: Arc<Mutex<Vec<String>>>) -> (SideCallPrefixLedger, Model, AssistantMessage) {
    let ledger = live_ledger();
    let reader: ApprovedMemoryFacts = Arc::new(move || {
        let lines = approved.lock().unwrap().clone();
        Box::pin(async move { Ok(lines) })
    });
    let run = turn(
        &ledger,
        TurnInput {
            prompt: "Which files are there?",
            system_prompt: format!("You are Aiden.\n\n{FACT}"),
            tools: vec![list_files()],
            extensions: Vec::new(),
            responses: vec![text_reply("Two: a.ts and b.ts.")],
            settings: ChatSettings::default(),
            approved_memory_facts: Some(reader),
            harness_slot: None,
        },
    )
    .await;
    let reply = ledger.latest(CHAT_ID).await.map(|prefix| prefix.response);
    assert!(reply.is_some());
    (ledger, run.model, reply.unwrap())
}

/// ts: a side question while the fact is approved continues the request that states it
#[tokio::test]
async fn a_side_question_while_the_fact_is_approved_continues_the_request_that_states_it() {
    let (ledger, model, reply) = fact_turn(Arc::new(Mutex::new(vec![FACT.to_owned()]))).await;
    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &model,
        &ledger,
        Some(reply),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    side_question(&service, "Why?").await;
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent[0].options.stream.cache_retention, Some(CacheRetention::Short));
    assert!(context_json(&sent[0].messages).contains("Prefers tabs over spaces."));
}

/// ts: a side question after the fact is forgotten sends no fact text
#[tokio::test]
async fn a_side_question_after_the_fact_is_forgotten_sends_no_fact_text() {
    let approved = Arc::new(Mutex::new(vec![FACT.to_owned()]));
    let (ledger, model, reply) = fact_turn(approved.clone()).await;
    approved.lock().unwrap().clear();
    let sent: SentBtw = Arc::default();
    let service = btw_service(
        &model,
        &ledger,
        Some(reply),
        scripted_request_fn(vec![Answer::Text("It lists the workspace.")], sent.clone()),
    );
    side_question(&service, "Why?").await;
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].options.stream.cache_retention, Some(CacheRetention::None));
    assert!(!context_json(&sent[0].messages).contains("Prefers tabs over spaces."));
}
