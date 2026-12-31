//! Shared fixtures for `aiden_remote_bot_session*.rs`: the real `AidenRemoteBotSessionService`,
//! the real Bot registry and idempotency ledger, the real `BotQuestions` / `BotApprovals` /
//! `BotHandoffs` / `BotAccessRequests` bridges, and the same injected runtime ports the
//! TypeScript suite passes.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_bot_runtime::bot_access_requests::{BotAccessRequests, create_bot_access_requests};
use aiden_bot_runtime::bot_approvals::{BotApprovals, BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_handoffs::{BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::bot_questions::{BotQuestionRequest, BotQuestions, create_bot_questions};
use aiden_bots::issues::{BotIssue, BotIssueService};
use aiden_bots::memory::types::BotMemoryView;
use aiden_bots::pause_store::BotPauseOrigin;
use aiden_bots::plans::plans::create_bot_plans;
use aiden_bots::scheduled_routines::BotRoutineService;
use aiden_bots::types::{BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotDefinition};
use aiden_json::{Object, Value, json};
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::operations::{IdempotencyLedger, LedgerOptions, PersistLedger};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::session::parse_bot_session_event;
use aiden_remote_proto::{ErrorCode, limits};
use aiden_remote_server::bots::handoffs::LEGACY_AUDIENCE;
use aiden_remote_server::bots::service::{
    AidenRemoteBotService, BotApplicationPort, BotServiceError, BotServiceOptions, BotTextBatch,
};
use aiden_remote_server::bots::session::{
    AccessAnswerFailure, AccessAnswerReceipt, AidenRemoteBotSessionOptions, AidenRemoteBotSessionRuntime,
    AidenRemoteBotSessionService, AnswerAccessRequestFn, ApprovalsPort, AudienceOptions, BotSessionBots,
    BotSessionError, BotSessionServiceRuntime, BotSessionState, BotTurnIntent, BotTurnIntents, ConversationView,
    HandoffsPort, PresetCreateOutcome, PresetData, PresetsPort, QuestionsPort, RuntimeConversation,
    RuntimeConversationWatch, RuntimeResumeOptions, RuntimeSendInput, RuntimeSendResult, SessionBotRegistry,
};
use aiden_schedule::types::BotRoutineSchedule;
use base64::Engine as _;
use serde_json::{Map, Value as SjValue, json as sjson};

pub const BOT_ID: &str = "bot_session_1";
pub const DEVICE_ID: &str = "device_1";
pub const WAIT_ID: &str = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
pub const HANDOFF_WAIT_ID: &str = "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f";
pub const COST_RECEIPT_PREFIX: &str = "cost_";

/// `serde_json::Value` from an `aiden_json::Value`.
pub fn sj(value: &Value) -> SjValue {
    serde_json::to_value(value).unwrap_or(SjValue::Null)
}

/// `aiden_json::Value` from a `serde_json::Value`.
pub fn aj(value: &SjValue) -> Value {
    Value::from(value.clone())
}

pub fn cost_receipt() -> String {
    format!("cost_{}", "a".repeat(64))
}

pub fn resume_key() -> &'static str {
    "resume-request-0001"
}

/// `bot(id, name)`.
pub fn bot_with(id: &str, name: &str) -> BotDefinition {
    BotDefinition {
        id: id.to_owned(),
        revision: "bot_revision_1".to_owned(),
        name: name.to_owned(),
        description: None,
        instructions: "Plan carefully.".to_owned(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Orb, color: BotAvatarColor::Sky },
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
        created_at: 1_000,
        updated_at: 2_000,
    }
}

pub fn bot() -> BotDefinition {
    bot_with(BOT_ID, "Planner")
}

// ---------------------------------------------------------------------------
// Bot registry with real AidenRemoteBotService + real durable ledger
// ---------------------------------------------------------------------------

pub struct StubApplication {
    bots: Mutex<HashMap<String, BotDefinition>>,
    hidden: Mutex<HashSet<String>>,
}

impl StubApplication {
    fn new(bots: Vec<BotDefinition>) -> Self {
        Self {
            bots: Mutex::new(bots.into_iter().map(|b| (b.id.clone(), b)).collect()),
            hidden: Mutex::new(HashSet::new()),
        }
    }
    pub fn set_exists(&self, id: &str, exists: bool) {
        let mut hidden = self.hidden.lock().unwrap_or_else(|e| e.into_inner());
        if exists {
            hidden.remove(id);
        } else {
            hidden.insert(id.to_owned());
        }
    }
    fn store(&self, bot: BotDefinition) {
        self.bots.lock().unwrap_or_else(|e| e.into_inner()).insert(bot.id.clone(), bot);
    }
}

impl BotApplicationPort for StubApplication {
    fn list(&self) -> BoxFut<'_, Result<Vec<BotDefinition>, BotServiceError>> {
        Box::pin(async move {
            let hidden = self.hidden.lock().unwrap_or_else(|e| e.into_inner()).clone();
            Ok(self
                .bots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|b| !hidden.contains(&b.id))
                .cloned()
                .collect())
        })
    }
    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<BotDefinition>, BotServiceError>> {
        Box::pin(async move {
            if self.hidden.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
                return Ok(None);
            }
            Ok(self.bots.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned())
        })
    }
    fn create_bot<'a>(
        &'a self,
        _audience_id: &'a str,
        _bot: aiden_bots::types::BotCreateInput,
        _access: Option<Value>,
    ) -> BoxFut<'a, Result<BotDefinition, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
    fn update_bot(
        &self,
        _input: aiden_bots::types::BotUpdateInput,
    ) -> BoxFut<'_, Result<BotDefinition, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
    fn create_chat(
        &self,
        _input: aiden_remote_server::bots::service::BotChatCreate,
    ) -> BoxFut<'_, Result<Object, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
    fn canonical_chat<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, Result<Option<Object>, BotServiceError>> {
        Box::pin(async { Ok(None) })
    }
    fn capability_catalog<'a>(
        &'a self,
        _audience_id: &'a str,
        _bot_id: Option<&'a str>,
    ) -> BoxFut<'a, Result<Value, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
    fn bot_access<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, Result<Value, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
    fn update_bot_access(
        &self,
        _change: aiden_remote_server::bots::service::BotAccessChange,
    ) -> BoxFut<'_, Result<Value, BotServiceError>> {
        Box::pin(async { Err(BotServiceError::Unavailable) })
    }
}

pub struct BotsHarness {
    pub service: Arc<AidenRemoteBotService>,
    pub bots: Arc<dyn BotSessionBots>,
    pub application: Arc<StubApplication>,
    pub persisted: Arc<Mutex<Option<SjValue>>>,
    pub supports_chat_activity: bool,
}

fn ledger_now() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    Arc::new(move || clock.load(Ordering::SeqCst))
}

fn ledger_op_id() -> Arc<dyn Fn() -> String + Send + Sync> {
    let counter = Arc::new(AtomicU64::new(1));
    Arc::new(move || format!("op_{}", counter.fetch_add(1, Ordering::SeqCst)))
}

pub fn fresh_ledger() -> IdempotencyLedger {
    IdempotencyLedger::new(None, LedgerOptions::new(ledger_now(), ledger_op_id())).expect("ledger")
}

/// `botService()`: real registry over a stub Bot store with one live Bot.
pub fn bots_harness(name: Option<&str>, chat_activity: bool) -> BotsHarness {
    bots_harness_with(
        vec![bot_with(BOT_ID, name.unwrap_or("Planner"))],
        chat_activity,
        Arc::new(|_| Box::pin(async { Ok(HashMap::new()) })),
        Arc::new(|_| 0),
        None,
        None,
    )
}

pub fn bots_harness_with(
    bots: Vec<BotDefinition>,
    chat_activity: bool,
    session_states: BotTextBatch,
    issue_count: Arc<dyn Fn(String) -> u32 + Send + Sync>,
    ledger: Option<IdempotencyLedger>,
    persist_writer: Option<Arc<dyn Fn(SjValue) + Send + Sync>>,
) -> BotsHarness {
    let application = Arc::new(StubApplication::new(bots));
    let ledger = ledger.unwrap_or_else(fresh_ledger);
    let persisted = Arc::new(Mutex::new(None));
    let persist: Option<PersistLedger> = persist_writer.map(|writer| {
        let persisted = Arc::clone(&persisted);
        Arc::new(move |snapshot: Value| -> BoxFut<'static, HostResult<()>> {
            let snapshot_sj = sj(&snapshot);
            *persisted.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot_sj.clone());
            writer(snapshot_sj);
            Box::pin(async { Ok(()) })
        }) as PersistLedger
    });
    let mut options = BotServiceOptions::new(Arc::clone(&application) as Arc<dyn BotApplicationPort>);
    options.chat_activity = chat_activity;
    options.session_states = Some(session_states);
    options.issues = Some(Arc::new(move |id: String| {
        let count = issue_count(id);
        Box::pin(async move { Ok(count) }) as BoxFut<'_, HostResult<u32>>
    }));
    options.idempotency = Some(ledger.clone());
    options.persist_idempotency = persist.clone();
    let service = Arc::new(AidenRemoteBotService::new(options));
    let registry = SessionBotRegistry::new(Arc::clone(&service), ledger, persist, chat_activity);
    BotsHarness { service, bots: Arc::new(registry), application, persisted, supports_chat_activity: chat_activity }
}

/// A `BotSessionBots` implementation with a real durable ledger, as the TS tests pass an
/// object literal with a small in-memory ledger.
pub struct SimpleLedgerBots {
    pub bots: Mutex<HashMap<String, BotDefinition>>,
    ledger: IdempotencyLedger,
    durable: aiden_remote_host::operations::DurableOwner,
    pub failed: Mutex<Vec<(String, HostError)>>,
    pub supports_chat_activity: bool,
}

impl SimpleLedgerBots {
    pub fn new(bots: Vec<BotDefinition>, chat_activity: bool) -> Arc<Self> {
        Arc::new(Self {
            bots: Mutex::new(bots.into_iter().map(|b| (b.id.clone(), b)).collect()),
            ledger: fresh_ledger(),
            durable: {
                let ledger = fresh_ledger();
                aiden_remote_host::operations::DurableOwner::new(ledger.clone(), None, "not prepared", "not recorded")
            },
            failed: Mutex::new(Vec::new()),
            supports_chat_activity: chat_activity,
        })
    }
}

impl BotSessionBots for SimpleLedgerBots {
    fn supports_chat_activity(&self) -> bool {
        self.supports_chat_activity
    }
    fn bot(&self, bot_id: String) -> BoxFut<'static, HostResult<BotDefinition>> {
        let found = self.bots.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
        Box::pin(async move {
            found.ok_or_else(|| HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404))
        })
    }
    fn summary_of(&self, bot_id: String) -> BoxFut<'static, HostResult<Value>> {
        Box::pin(async move { Err(HostError::msg(format!("summary not used for {bot_id}"))) })
    }
    fn execute_idempotent(
        &self,
        scope: aiden_remote_host::operations::OperationScope,
        input: Value,
        action: BoxFut<'static, Result<Value, aiden_remote_server::bots::session::BotsActionError>>,
    ) -> BoxFut<'static, HostResult<Value>> {
        let durable = self.durable.clone();
        Box::pin(async move {
            aiden_remote_host::operations::execute_durable(&durable, &scope, &input, async {
                match action.await {
                    Ok(value) => Ok(value),
                    Err(aiden_remote_server::bots::session::BotsActionError::Failed(error)) => {
                        Err(aiden_remote_host::operations::ActionError::Failed(
                            aiden_remote_server::bots::service::map_bot_mutation_error(error),
                        ))
                    }
                    Err(aiden_remote_server::bots::session::BotsActionError::NotExecuted(error)) => {
                        Err(aiden_remote_host::operations::ActionError::NotExecuted(error))
                    }
                    Err(aiden_remote_server::bots::session::BotsActionError::ReplaySafeRetry(error)) => {
                        Err(aiden_remote_host::operations::ActionError::ReplaySafeRetry(error))
                    }
                    Err(aiden_remote_server::bots::session::BotsActionError::Contract(code)) => {
                        Err(aiden_remote_host::operations::ActionError::Contract(code))
                    }
                }
            })
            .await
            .map_err(|error| match error {
                aiden_remote_host::operations::LedgerError::Action(error) => error,
                aiden_remote_host::operations::LedgerError::Contract(code)
                | aiden_remote_host::operations::LedgerError::Replayed(code) => {
                    HostError::service(code.error_code(), "This Bot request cannot be safely repeated.", 409)
                }
            })
        })
    }
}

pub fn service_error(code: ErrorCode, message: &str, status: u16) -> HostError {
    HostError::Service(ServiceError::new(code, message, status))
}

pub fn is_code(status: u16) -> impl Fn(&HostError) -> bool {
    move |error: &HostError| {
        error.as_service_error().status == status || error.code() == Some(ErrorCode::NotFound) && status == 0
    }
}

pub fn expect_code(error: &HostError, code: ErrorCode, status: u16) -> bool {
    let service = error.as_service_error();
    service.code == code && service.status == status
}

// ---------------------------------------------------------------------------
// Driven conversation + fake runtime
// ---------------------------------------------------------------------------

struct ConversationState {
    view: ConversationView,
    listener: Option<Arc<dyn Fn(ConversationView) -> BoxFut<'static, ()> + Send + Sync>>,
    closed: bool,
    /// The conversation has gone on, and its frame is not here yet.
    behind: bool,
}

struct TestConversationInner {
    state: Mutex<ConversationState>,
    closed_notify: Arc<tokio::sync::Notify>,
}

/// A conversation whose watch the test drives frame by frame.
#[derive(Clone)]
pub struct TestConversation {
    inner: Arc<TestConversationInner>,
}

pub struct TestWatch {
    inner: Arc<TestConversationInner>,
}

impl TestConversation {
    pub fn new(entries: Vec<SjValue>, docs: HashMap<String, SjValue>) -> Self {
        Self {
            inner: Arc::new(TestConversationInner {
                state: Mutex::new(ConversationState {
                    view: ConversationView { entries, docs },
                    listener: None,
                    closed: false,
                    behind: false,
                }),
                closed_notify: Arc::new(tokio::sync::Notify::new()),
            }),
        }
    }

    pub fn from_entries(entries: Vec<SjValue>) -> Self {
        Self::new(entries, HashMap::new())
    }

    /// The conversation goes on. [`Self::emit_view`] brings the frame of it.
    pub fn go_on(&self) {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).behind = true;
    }

    pub async fn emit_view(&self, entries: Vec<SjValue>, docs: HashMap<String, SjValue>) {
        let listener = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.view = ConversationView { entries: entries.clone(), docs: docs.clone() };
            state.listener.clone()
        };
        if let Some(listener) = listener {
            listener(ConversationView { entries, docs }).await;
        }
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).behind = false;
    }

    pub async fn emit(&self, entries: Vec<SjValue>) {
        self.emit_view(entries, HashMap::new()).await;
    }

    pub async fn emit_partial(&self, entries: Vec<SjValue>, partial: Option<&str>) {
        let docs = live_docs(partial, None, None);
        self.emit_view(entries, docs).await;
    }

    /// What a harness close (idle close, delete, quit) does to every watch.
    pub fn end(&self) {
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
        }
        self.inner.closed_notify.notify_waiters();
    }
}

impl RuntimeConversation for TestConversation {
    fn watch(&self) -> BoxFut<'static, Result<Arc<dyn RuntimeConversationWatch>, String>> {
        let watch = TestWatch { inner: Arc::clone(&self.inner) };
        Box::pin(async move { Ok(Arc::new(watch) as Arc<dyn RuntimeConversationWatch>) })
    }
}

impl RuntimeConversationWatch for TestWatch {
    fn value(&self) -> ConversationView {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).view.clone()
    }

    fn is_behind(&self) -> bool {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).behind
    }

    fn start(&self, listener: Arc<dyn Fn(ConversationView) -> BoxFut<'static, ()> + Send + Sync>) {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).listener = Some(listener);
    }

    fn stop(&self) -> BoxFut<'static, ()> {
        Box::pin(async {})
    }

    fn closed(&self) -> BoxFut<'static, ()> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            loop {
                let notified = inner.closed_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if inner.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
                    return;
                }
                notified.await;
            }
        })
    }
}

pub fn docs(pairs: &[(&str, SjValue)]) -> HashMap<String, SjValue> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

pub fn live_docs(partial: Option<&str>, live: Option<SjValue>, inbox: Option<SjValue>) -> HashMap<String, SjValue> {
    let mut out = HashMap::new();
    if let Some(live) = live {
        out.insert("pi.live".to_owned(), live);
    } else if let Some(partial) = partial {
        out.insert(
            "pi.live".to_owned(),
            sjson!({ "generation": { "message": { "content": [{ "type": "text", "text": partial }] } } }),
        );
    }
    if let Some(inbox) = inbox {
        out.insert("pi.inbox".to_owned(), inbox);
    }
    out
}

/// Raw transcript entry helpers.
pub fn user(id: u64, text: &str) -> SjValue {
    sjson!({
        "id": id,
        "kind": "pi.user",
        "model": [{ "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 1_700_000_000_000u64 }],
    })
}

pub fn assistant(id: u64, text: &str) -> SjValue {
    assistant_with(id, text, "stop", None, None)
}

pub fn assistant_with(
    id: u64,
    text: &str,
    stop_reason: &str,
    content: Option<SjValue>,
    error_message: Option<&str>,
) -> SjValue {
    let content = content.unwrap_or_else(|| sjson!([{ "type": "text", "text": text }]));
    let mut model = sjson!({
        "role": "assistant",
        "content": content,
        "stopReason": stop_reason,
        "timestamp": 1_700_000_001_000u64,
    });
    if let Some(error) = error_message {
        model.as_object_mut().unwrap().insert("errorMessage".into(), sjson!(error));
    }
    sjson!({ "id": id, "kind": "pi.assistant", "model": [model] })
}

pub fn notice(id: u64, data: SjValue) -> SjValue {
    sjson!({ "id": id, "kind": "aiden.bot-notice", "data": data })
}

pub fn connect_card(id: u64, plugin_id: &str, status: &str) -> SjValue {
    sjson!({
        "id": id,
        "kind": "aiden.connect-card",
        "data": { "type": "connect_card", "pluginId": plugin_id, "reason": "I can read your mail.", "status": status },
    })
}

pub fn memory_review(id: u64) -> SjValue {
    sjson!({ "id": id, "kind": "aiden.memory-review", "data": { "source": "review", "added": 1, "targets": ["user"] } })
}

pub fn proposal_entry(id: u64, proposal_id: &str, name: &str, prompt: &str, label: &str) -> SjValue {
    sjson!({
        "id": id,
        "kind": "aiden.routine-proposal",
        "data": { "proposalId": proposal_id, "name": name, "prompt": prompt, "schedule": { "kind": "daily", "time": "09:00" }, "timezone": "UTC", "label": label },
    })
}

pub fn proposal_status_entry(id: u64, proposal_id: &str, status: &str, routine_id: Option<&str>) -> SjValue {
    let mut data = sjson!({ "proposalId": proposal_id, "status": status });
    if let Some(routine_id) = routine_id {
        data.as_object_mut().unwrap().insert("routineId".into(), sjson!(routine_id));
    }
    sjson!({ "id": id, "kind": "aiden.routine-proposal-status", "data": data })
}

pub const PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

pub fn shared_image_entry(id: u64, name: &str, data: &str, mime: &str) -> SjValue {
    let size = base64::engine::general_purpose::STANDARD.decode(data).map(|b| b.len()).unwrap_or(0);
    sjson!({
        "id": id,
        "kind": "aiden.bot-shared-image",
        "data": { "id": format!("img-{id}"), "name": name, "mimeType": mime, "size": size, "data": data },
    })
}

// Placeholder types; the real test support lives below after the conversation layout.

// ---------------------------------------------------------------------------
// Fake runtime (the TS suite's `fakeRuntime`) and its hooks
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct RuntimeCalls {
    pub resume: AtomicUsize,
    pub abort: AtomicUsize,
    pub dismiss: AtomicUsize,
    pub unpause: AtomicUsize,
    pub pause: Mutex<Vec<String>>,
}

impl RuntimeCalls {
    pub fn resume(&self) -> usize {
        self.resume.load(Ordering::SeqCst)
    }
    pub fn abort(&self) -> usize {
        self.abort.load(Ordering::SeqCst)
    }
    pub fn dismiss(&self) -> usize {
        self.dismiss.load(Ordering::SeqCst)
    }
    pub fn unpause(&self) -> usize {
        self.unpause.load(Ordering::SeqCst)
    }
    pub fn pause(&self) -> Vec<String> {
        self.pause.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Clone)]
pub struct RuntimeHandle {
    pub state: Arc<Mutex<BotSessionState>>,
    pub calls: Arc<RuntimeCalls>,
    pub conversation: TestConversation,
}

impl RuntimeHandle {
    pub fn state(&self) -> BotSessionState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set_state(&self, next: BotSessionState) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

pub type SendHook = Arc<
    dyn Fn(RuntimeHandle, String, RuntimeSendInput) -> BoxFut<'static, Result<RuntimeSendResult, BotSessionError>>
        + Send
        + Sync,
>;
pub type ResumeHook = Arc<
    dyn Fn(
            RuntimeHandle,
            String,
            String,
            RuntimeResumeOptions,
        ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>
        + Send
        + Sync,
>;
pub type DismissHook = Arc<
    dyn Fn(RuntimeHandle, String, String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> + Send + Sync,
>;
pub type StopHook =
    Arc<dyn Fn(RuntimeHandle, String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> + Send + Sync>;
pub type PauseHook = Arc<
    dyn Fn(RuntimeHandle, String, String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> + Send + Sync,
>;
pub type UnpauseHook =
    Arc<dyn Fn(RuntimeHandle, String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> + Send + Sync>;
pub type StateHook =
    Arc<dyn Fn(RuntimeHandle, String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> + Send + Sync>;
pub type QuietInputsHook = Arc<
    dyn Fn(RuntimeHandle, String, Vec<String>) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>>
        + Send
        + Sync,
>;
pub type PlacedHook = Arc<
    dyn Fn(RuntimeHandle, String) -> BoxFut<'static, Result<HashMap<String, String>, BotSessionError>> + Send + Sync,
>;
pub type WithdrawHook =
    Arc<dyn Fn(RuntimeHandle, String, String, bool) -> BoxFut<'static, Result<String, BotSessionError>> + Send + Sync>;
pub type ConversationHook = Arc<
    dyn Fn(RuntimeHandle, String) -> BoxFut<'static, Result<Arc<dyn RuntimeConversation>, BotSessionError>>
        + Send
        + Sync,
>;

#[derive(Clone, Default)]
pub struct RuntimeHooks {
    pub send: Option<SendHook>,
    pub resume: Option<ResumeHook>,
    pub dismiss: Option<DismissHook>,
    pub stop: Option<StopHook>,
    pub pause: Option<PauseHook>,
    pub unpause: Option<UnpauseHook>,
    pub state: Option<StateHook>,
    pub quiet_inputs: Option<QuietInputsHook>,
    pub placed: Option<PlacedHook>,
    pub withdraw: Option<WithdrawHook>,
    pub conversation: Option<ConversationHook>,
}

/// The TS suite's `fakeRuntime`: one interrupted turn a Resume continues.
pub struct TestRuntime {
    pub state: Arc<Mutex<BotSessionState>>,
    pub calls: Arc<RuntimeCalls>,
    pub conversation: TestConversation,
    pub hooks: Arc<Mutex<RuntimeHooks>>,
}

pub fn fake_runtime(initial: BotSessionState) -> Arc<TestRuntime> {
    Arc::new(TestRuntime {
        state: Arc::new(Mutex::new(initial)),
        calls: Arc::new(RuntimeCalls::default()),
        conversation: TestConversation::new(Vec::new(), HashMap::new()),
        hooks: Arc::new(Mutex::new(RuntimeHooks::default())),
    })
}

pub fn fake_runtime_with_conversation(initial: BotSessionState, conversation: TestConversation) -> Arc<TestRuntime> {
    Arc::new(TestRuntime {
        state: Arc::new(Mutex::new(initial)),
        calls: Arc::new(RuntimeCalls::default()),
        conversation,
        hooks: Arc::new(Mutex::new(RuntimeHooks::default())),
    })
}

impl TestRuntime {
    pub fn handle(&self) -> RuntimeHandle {
        RuntimeHandle {
            state: Arc::clone(&self.state),
            calls: Arc::clone(&self.calls),
            conversation: self.conversation.clone(),
        }
    }
    pub fn state_now(&self) -> BotSessionState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set_state(&self, next: BotSessionState) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
    pub fn close_watch(&self) {
        self.conversation.end();
    }
    pub fn patch(&self, f: impl FnOnce(&mut RuntimeHooks)) {
        f(&mut self.hooks.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// A copy of `fake` sharing its state and calls, with its own hooks/conversation overrides.
pub fn runtime_variant(
    fake: &TestRuntime,
    conversation: Option<TestConversation>,
    patch: impl FnOnce(&mut RuntimeHooks),
) -> Arc<TestRuntime> {
    let mut hooks = fake.hooks.lock().unwrap_or_else(|e| e.into_inner()).clone();
    patch(&mut hooks);
    Arc::new(TestRuntime {
        state: Arc::clone(&fake.state),
        calls: Arc::clone(&fake.calls),
        conversation: conversation.unwrap_or_else(|| fake.conversation.clone()),
        hooks: Arc::new(Mutex::new(hooks)),
    })
}

pub fn runtime_fn(
    runtime: Arc<TestRuntime>,
) -> Arc<dyn Fn() -> BoxFut<'static, HostResult<Arc<dyn AidenRemoteBotSessionRuntime>>> + Send + Sync> {
    Arc::new(move || {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move { Ok(runtime as Arc<dyn AidenRemoteBotSessionRuntime>) })
    })
}

impl AidenRemoteBotSessionRuntime for TestRuntime {
    fn send(
        &self,
        bot_id: String,
        input: RuntimeSendInput,
    ) -> BoxFut<'static, Result<RuntimeSendResult, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).send.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, input);
        }
        Box::pin(async move {
            if matches!(handle.state(), BotSessionState::Paused { .. }) {
                return Err(BotSessionError::new("paused_by_person"));
            }
            Ok(RuntimeSendResult { submission_id: "sub_1".to_owned(), deduped: false })
        })
    }

    fn resume(
        &self,
        bot_id: String,
        request_id: String,
        options: RuntimeResumeOptions,
    ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).resume.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, request_id, options);
        }
        Box::pin(async move {
            handle.calls.resume.fetch_add(1, Ordering::SeqCst);
            let current = handle.state();
            if let BotSessionState::Interrupted { submission_id, .. } = current {
                let next = BotSessionState::Running { submission_id };
                handle.set_state(next.clone());
                return Ok(next);
            }
            Ok(current)
        })
    }

    fn dismiss(&self, bot_id: String, request_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).dismiss.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, request_id);
        }
        Box::pin(async move {
            handle.calls.dismiss.fetch_add(1, Ordering::SeqCst);
            let next = BotSessionState::Idle;
            handle.set_state(next.clone());
            Ok(next)
        })
    }

    fn stop(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).stop.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id);
        }
        Box::pin(async move {
            let current = handle.state();
            if matches!(current, BotSessionState::Running { .. }) {
                handle.calls.abort.fetch_add(1, Ordering::SeqCst);
                handle.set_state(BotSessionState::Idle);
                return Ok(BotSessionState::Idle);
            }
            Ok(current)
        })
    }

    fn pause(&self, bot_id: String, by: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).pause.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, by);
        }
        Box::pin(async move {
            handle.calls.pause.lock().unwrap_or_else(|e| e.into_inner()).push(by.clone());
            let current = handle.state();
            if !matches!(current, BotSessionState::Paused { .. }) {
                let next = BotSessionState::Paused { since: 5_000, by, interrupted: None };
                handle.set_state(next.clone());
                return Ok(next);
            }
            Ok(current)
        })
    }

    fn unpause(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).unpause.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id);
        }
        Box::pin(async move {
            handle.calls.unpause.fetch_add(1, Ordering::SeqCst);
            let current = handle.state();
            if matches!(current, BotSessionState::Paused { .. }) {
                handle.set_state(BotSessionState::Idle);
                return Ok(BotSessionState::Idle);
            }
            Ok(current)
        })
    }

    fn state(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).state.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id);
        }
        Box::pin(async move { Ok(handle.state()) })
    }

    fn conversation(&self, bot_id: String) -> BoxFut<'static, Result<Arc<dyn RuntimeConversation>, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).conversation.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id);
        }
        Box::pin(async move { Ok(Arc::new(handle.conversation.clone()) as Arc<dyn RuntimeConversation>) })
    }

    fn quiet_inputs(
        &self,
        bot_id: String,
        submission_ids: Vec<String>,
    ) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).quiet_inputs.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, submission_ids);
        }
        Box::pin(async move { Ok(submission_ids.into_iter().map(|id| (id, false)).collect()) })
    }

    fn placed_submissions(&self, bot_id: String) -> BoxFut<'static, Result<HashMap<String, String>, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).placed.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id);
        }
        Box::pin(async move { Ok(HashMap::new()) })
    }

    fn withdraw(
        &self,
        bot_id: String,
        submission_id: String,
        person_only: bool,
    ) -> BoxFut<'static, Result<String, BotSessionError>> {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).withdraw.clone();
        let handle = self.handle();
        if let Some(hook) = hook {
            return hook(handle, bot_id, submission_id, person_only);
        }
        Box::pin(async move { Ok("gone".to_owned()) })
    }
}

// ---------------------------------------------------------------------------
// Presets + default services
// ---------------------------------------------------------------------------

struct EmptyPresets;

impl PresetsPort for EmptyPresets {
    fn list(&self) -> Vec<PresetData> {
        Vec::new()
    }
    fn create(
        &self,
        _preset_id: String,
        _audience_id: String,
        _version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>> {
        Box::pin(async move { Ok(PresetCreateOutcome { bot_id: BOT_ID.to_owned(), created: true }) })
    }
}

pub fn empty_presets() -> Arc<dyn PresetsPort> {
    Arc::new(EmptyPresets)
}

/// `sessionService(runtime, bots)` from the TS suite.
pub fn session_service(runtime: Arc<TestRuntime>) -> AidenRemoteBotSessionService {
    session_service_with(runtime, bots_harness(None, false))
}

pub fn session_service_with(runtime: Arc<TestRuntime>, harness: BotsHarness) -> AidenRemoteBotSessionService {
    let options = AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
        .with_presets(empty_presets())
        .with_notify_bots_changed(Arc::new(|_| {}))
        .with_projector_idle_ms(60_000);
    AidenRemoteBotSessionService::new(options)
}

pub fn service_with_options(
    runtime: Arc<TestRuntime>,
    bots: Arc<dyn BotSessionBots>,
    patch: impl FnOnce(AidenRemoteBotSessionOptions) -> AidenRemoteBotSessionOptions,
) -> AidenRemoteBotSessionService {
    let options = patch(AidenRemoteBotSessionOptions::new(bots, runtime_fn(runtime)));
    AidenRemoteBotSessionService::new(options)
}

// ---------------------------------------------------------------------------
// SSE stream test harness (`openStream` / `openAudienceStream`)
// ---------------------------------------------------------------------------

pub struct TestStream {
    cursor: Box<dyn aiden_remote_server::sse::SseCursor>,
    pub frames: Vec<Value>,
    pub raw: Vec<String>,
    pub blocks: Vec<String>,
    pub ended: bool,
}

/// Open one Bot's SSE cursor for a device with these opt-ins (default: no opt-ins).
pub async fn open_audience_stream(
    service: &AidenRemoteBotSessionService,
    options: AudienceOptions,
    bot_id: &str,
) -> TestStream {
    open_resumed_stream(service, DEVICE_ID, options, bot_id, None).await
}

/// `openResumableStream`: one device's stream, reopened with its `Last-Event-ID`.
pub async fn open_resumed_stream(
    service: &AidenRemoteBotSessionService,
    device_id: &str,
    options: AudienceOptions,
    bot_id: &str,
    last_event_id: Option<&str>,
) -> TestStream {
    let admit = || Ok(());
    let cursor =
        service.open_events_cursor(device_id, bot_id, options, last_event_id, &admit).await.expect("open events");
    TestStream { cursor, frames: Vec::new(), raw: Vec::new(), blocks: Vec::new(), ended: false }
}

pub async fn open_stream(service: &AidenRemoteBotSessionService, bot_id: &str) -> TestStream {
    open_audience_stream(service, AudienceOptions::default(), bot_id).await
}

pub async fn open_card_stream(service: &AidenRemoteBotSessionService, cards: bool) -> TestStream {
    open_audience_stream(service, AudienceOptions { cards, ..AudienceOptions::default() }, BOT_ID).await
}

impl TestStream {
    async fn pump_once(&mut self, wait: Duration) {
        loop {
            match self.cursor.pull() {
                Pull::Frames(frames) => {
                    for frame in frames {
                        let block = frame.trim_end_matches("\n\n").to_owned();
                        let Some(data) = block.lines().find_map(|line| line.strip_prefix("data: ")).map(str::to_owned)
                        else {
                            continue;
                        };
                        let json: SjValue = serde_json::from_str(&data).expect("frame JSON");
                        let parsed = parse_bot_session_event(&aj(&json)).expect("every frame parses");
                        self.blocks.push(block);
                        self.raw.push(data);
                        self.frames.push(parsed);
                    }
                    continue;
                }
                Pull::Wait => {
                    if wait.is_zero() {
                        break;
                    }
                    let _ = tokio::time::timeout(wait, self.cursor.changed()).await;
                    return;
                }
                Pull::End | Pull::Abort => {
                    self.ended = true;
                    return;
                }
            }
        }
    }

    pub async fn until(&mut self, predicate: impl Fn(&TestStream) -> bool, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump_once(Duration::from_millis(5)).await;
            if predicate(self) {
                return;
            }
            if Instant::now() > deadline {
                panic!("Timed out waiting for {what}");
            }
            tokio::task::yield_now().await;
        }
    }

    pub async fn close(&mut self) {
        self.cursor.close(true);
    }

    pub fn ending(&self) -> bool {
        self.ended
    }
}

/// Frames folded by the TS helper `withoutCursor`.
pub fn without_cursor(session: &Value) -> Value {
    let mut out = session.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("botId");
        obj.remove("epoch");
        obj.remove("seq");
    }
    out
}

/// `gapless(frames)`.
pub fn gapless(frames: &[Value]) -> bool {
    let seqs: Vec<u64> =
        frames.iter().filter_map(|frame| frame.get("seq").and_then(Value::as_f64).map(|n| n as u64)).collect();
    !seqs.is_empty() && seqs.iter().enumerate().all(|(index, seq)| *seq == seqs[0] + index as u64)
}

pub fn frame_type(frame: &Value) -> &str {
    frame.get("type").and_then(Value::as_str).unwrap_or("")
}

pub fn frame_seq(frame: &Value) -> u64 {
    frame.get("seq").and_then(Value::as_f64).unwrap_or(0.0) as u64
}

pub fn frame_epoch(frame: &Value) -> &str {
    frame.get("epoch").and_then(Value::as_str).unwrap_or("")
}

pub fn snapshot_session(frame: &Value) -> Value {
    frame.get("payload").and_then(|p| p.get("session")).cloned().unwrap_or(Value::Null)
}

pub fn contract_fixture() -> SjValue {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let text = std::fs::read_to_string(root.join("protocol/aiden-remote/v1/fixtures/contract.json"))
        .expect("contract fixture");
    serde_json::from_str(&text).expect("valid fixture JSON")
}

pub fn preset_list() -> Vec<PresetData> {
    aiden_remote_server::bots::session::builtin_presets()
}

/// Build the maximal questions array (`AskUserQuestionV1`).
pub fn primary_questions() -> SjValue {
    sjson!([{
        "question": "Which colour should the banner use?",
        "header": "Colour",
        "multiSelect": false,
        "options": [
            { "label": "Blue", "description": "Calm and cool." },
            { "label": "Red", "description": "Loud and warm." }
        ]
    }])
}

pub fn ask_questions(questions: &BotQuestions, wait_id: &str, questions_json: SjValue) {
    let parsed = aiden_composer_core::ask_user_question::parse_ask_user_questions(&aj(&questions_json))
        .expect("valid questions");
    let future = questions.request(BotQuestionRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: "call_1".to_owned(),
        questions: parsed,
        signal: None,
    });
    tokio::spawn(async move {
        let _ = future.await;
    });
}

pub fn option_answer(answer: &str) -> Value {
    json!({
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": answer }],
    })
}

pub fn real_questions() -> BotQuestions {
    create_bot_questions()
}

pub fn real_approvals() -> BotApprovals {
    create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))
}

pub fn real_handoffs() -> BotHandoffs {
    create_bot_handoffs()
}

pub fn real_access_requests() -> BotAccessRequests {
    create_bot_access_requests()
}

pub fn real_attachments(random_seed: Option<Arc<AtomicUsize>>) -> Arc<AttachmentStore> {
    let mut options = AttachmentStoreOptions::default();
    if let Some(seed) = random_seed {
        options.random_id = Some(Arc::new(move || {
            let n = seed.fetch_add(1, Ordering::SeqCst) + 1;
            format!("att_{:0>43}", n)
        }));
    }
    Arc::new(AttachmentStore::new(options))
}

pub fn access_requests_harness(
    bridge: BotAccessRequests,
) -> (Arc<dyn aiden_remote_server::bots::session::AccessRequestsPort>, AnswerAccessRequestFn) {
    let port = Arc::new(bridge.clone()) as Arc<dyn aiden_remote_server::bots::session::AccessRequestsPort>;
    let answer_bridge = bridge.clone();
    let answer: AnswerAccessRequestFn = Arc::new(move |bot_id, wait_id, choice| {
        let bridge = answer_bridge.clone();
        Box::pin(async move {
            let parsed = match choice.as_str() {
                "once" => aiden_bot_runtime::contracts::BotAccessChoice::Once,
                "always" => aiden_bot_runtime::contracts::BotAccessChoice::Always,
                _ => aiden_bot_runtime::contracts::BotAccessChoice::NotNow,
            };
            let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                Arc::new(|_, _| Box::pin(async { Ok(None) }));
            match bridge.answer(&bot_id, &wait_id, parsed, authorize, None).await {
                Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::Answered) => {
                    Ok(AccessAnswerReceipt { answered: true, saved_for_future: false })
                }
                Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::SavedForFuture) => {
                    Ok(AccessAnswerReceipt { answered: true, saved_for_future: true })
                }
                Ok(_) => Ok(AccessAnswerReceipt { answered: false, saved_for_future: false }),
                Err(error) if error.is_stale() => Err(AccessAnswerFailure::Stale(error.message().to_owned())),
                Err(error) => Err(AccessAnswerFailure::Other(HostError::msg(error.message()))),
            }
        })
    });
    (port, answer)
}

pub fn questions_port(questions: &BotQuestions) -> Arc<dyn QuestionsPort> {
    Arc::new(questions.clone())
}

pub fn approvals_port(approvals: &BotApprovals) -> Arc<dyn ApprovalsPort> {
    Arc::new(approvals.clone())
}

pub fn handoffs_port(handoffs: &BotHandoffs) -> Arc<dyn HandoffsPort> {
    Arc::new(handoffs.clone())
}

pub fn ask_question_future(
    questions: &BotQuestions,
    wait_id: &str,
    questions_json: SjValue,
    signal: Option<aiden_bot_runtime::error::BotSignal>,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<
                    aiden_composer_core::ask_user_question::AskUserQuestionResponse,
                    aiden_bot_runtime::error::BotError,
                >,
            > + Send,
    >,
> {
    let parsed = aiden_composer_core::ask_user_question::parse_ask_user_questions(&aj(&questions_json))
        .expect("valid questions");
    questions.request(BotQuestionRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: "call_1".to_owned(),
        questions: parsed,
        signal,
    })
}

pub fn bot_service_harness(name: Option<&str>) -> BotsHarness {
    bots_harness(name, false)
}

pub fn body(text: &str) -> Value {
    json!({ "text": text })
}

pub fn series(entries: Vec<SjValue>) -> Vec<SjValue> {
    entries
}

pub fn expect_error(result: HostResult<Value>, code: ErrorCode, status: u16) -> HostError {
    match result {
        Ok(value) => panic!("expected {code:?} {status}, got {value:?}"),
        Err(error) => {
            let service = error.as_service_error();
            assert_eq!(service.code, code, "code mismatch for {error}");
            assert_eq!(service.status, status, "status mismatch for {error}");
            error
        }
    }
}

pub fn phone_plan_fixture_read_only() -> Value {
    let item = aiden_bots::plans::model::bot_plan_item_view(
        &aiden_bots::plans::model::BotPlanItem::Files {
            id: "i1".to_owned(),
            path: "/Volumes/Archive/Tax Records".to_owned(),
            access: aiden_bots::plans::model::PlanFileAccess::Read,
            grant: true,
        },
        0,
    );
    let view = aiden_bots::plans::model::BotPlanView {
        plan_id: "plan-read".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: aiden_bots::plans::model::BotPlanStatus::Pending,
        title: "Read".to_owned(),
        why: "Review".to_owned(),
        steps: Vec::new(),
        items: vec![item],
        expires_at: None,
        revision: 1,
        from: None,
    };
    aiden_remote_server::bots::session::project_aiden_remote_bot_plan(&view)
        .expect("dto")
        .get("items")
        .cloned()
        .unwrap_or(Value::Null)
}
