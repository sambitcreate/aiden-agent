//! Shared fixtures: the TS router fixture (`fixture(options)` in `aiden-remote-router.test.ts`)
//! over the real router, chat service, stream service and chat store, with a recording device
//! registry and turn runner in place of the TS fakes.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_json::{Object, Value, json};
use aiden_remote_crypto::{CryptoError, RandomSource};
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::state::{
    AuthenticatedDevice, BotsSupported, DeviceType, IssueDeviceInput, IssuedCredential, StateDependencies,
    StateRegistry, StateStorage, create_default_state,
};
use aiden_remote_host::streams::{StreamOptions, StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::Capability;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{ChatService, ChatServiceDeps, TurnRefusal, TurnRunner, TurnStart};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::http::Reply;
use aiden_remote_server::router::{Request, RequestLog, Router, RouterDeps, UsageSource};
use aiden_remote_server::sse::SseTiming;
use sha2::Digest;
use tokio_util::sync::CancellationToken;

/// The fixture's credential.
pub fn token() -> String {
    "a".repeat(43)
}

/// `Bearer aaaa…`.
pub fn bearer() -> String {
    format!("Bearer {}", token())
}

/// A pin that passes `isSpkiPin` (router tests that never handshake).
pub fn fake_pin() -> String {
    format!("sha256/{}=", "A".repeat(43))
}

/// Recorded side effects, as the TS fixture's `calls`.
pub type Calls = Arc<Mutex<Vec<String>>>;

/// Recorded calls with a prefix.
pub fn calls_with(calls: &Calls, prefix: &str) -> Vec<String> {
    calls.lock().unwrap().iter().filter(|c| c.starts_with(prefix)).cloned().collect()
}

/// `options.authenticate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// A live device.
    Valid,
    /// A revoked credential.
    Revoked,
    /// A device with no grants.
    Denied,
    /// An unknown credential.
    Invalid,
}

/// Deterministic randomness (a counter fill).
pub struct CountingRandom(AtomicU64);

impl Default for CountingRandom {
    fn default() -> Self {
        Self(AtomicU64::new(1))
    }
}

impl RandomSource for CountingRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        for (index, byte) in buf.iter_mut().enumerate() {
            *byte = (seed as u8).wrapping_mul(31).wrapping_add(index as u8);
        }
        Ok(())
    }
}

/// The TS fixture's `devices`.
pub struct FakeDevices {
    pub auth: Auth,
    pub device_id: String,
    pub device_type: DeviceType,
    pub capabilities: Vec<Capability>,
    pub accepts_bot: bool,
    pub accepts_progress: bool,
    pub blocked: AtomicBool,
    pub calls: Calls,
}

impl Devices for FakeDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        Box::pin(async move {
            if credential != token() || self.auth == Auth::Invalid {
                return Ok(None);
            }
            Ok(Some(AuthenticatedDevice {
                id: self.device_id.clone(),
                name: "iPhone".to_owned(),
                device_type: self.device_type,
                capabilities: if self.auth == Auth::Denied { Vec::new() } else { self.capabilities.clone() },
                accepts_bot_capabilities: self.accepts_bot,
                accepts_progress_capabilities: self.accepts_progress,
                revoked: self.auth == Auth::Revoked,
            }))
        })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if self.blocked.load(Ordering::SeqCst) {
            return Err(HostError::service(
                aiden_remote_proto::ErrorCode::CredentialRevoked,
                "This device was revoked in Aiden Settings.",
                403,
            ));
        }
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, device_id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!("device-identity:{device_id}:{name}"));
            Ok(Some(name.to_owned()))
        })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        device_id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!("device-capabilities:{device_id}:{}", accepts.join(",")));
            if self.auth == Auth::Revoked {
                return Ok(None);
            }
            let mut out = self.capabilities.clone();
            out.extend(accepts.iter().filter_map(|a| Capability::parse(a)));
            Ok(Some(out))
        })
    }
}

/// The TS fixture's model catalog: one provider with `model-1`.
pub struct FakeModels;

impl ModelsPort for FakeModels {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [{
                "id": "provider-1",
                "label": "Provider",
                "models": [{"id": "model-1", "label": "Model 1", "supportsImages": false}],
            }],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

/// One projected workspace, `workspace-1`.
pub struct FakeWorkspaces;

impl WorkspacesPort for FakeWorkspaces {
    fn list(&self) -> HostResult<Vec<Value>> {
        Ok(vec![json!({
            "id": "workspace-1",
            "name": "Aiden Agent",
            "permission": "ask",
            "memoryEnabled": true,
            "hasFolder": true,
            "isManagedWorktree": false,
            "createdAt": "1970-01-01T00:00:01.000Z",
            "updatedAt": "1970-01-01T00:00:01.000Z",
            "revision": format!("rev_{}", "w".repeat(43)).as_str(),
        })])
    }
}

/// The TS fixture's usage summary (`totals.requests` 12).
pub struct FakeUsage(pub Calls);

impl UsageSource for FakeUsage {
    fn summary(&self, range: &str) -> HostResult<Value> {
        self.0.lock().unwrap().push(format!("usage:{range}"));
        Ok(json!({
            "range": range,
            "generatedAt": "1970-01-01T00:00:05.000Z",
            "totals": {"requests": 12, "inputTokens": 100, "outputTokens": 50, "cachedTokens": 0},
            "providers": [],
            "daily": [],
        }))
    }
}

/// The TS fixture's turn runner: records each call and keeps each stream's owner so a test can
/// publish run events through it. Cancel and approval calls record the owner document the
/// stream service routes them through ([`owner_document`]), which names the device and stream.
#[derive(Default)]
pub struct FakeTurns {
    pub calls: Calls,
    pub owners: Mutex<HashMap<String, StreamOwner>>,
    pub busy: AtomicBool,
    pub refuse: AtomicBool,
    /// Milliseconds `start` waits before it records the call (a slow runner start).
    pub start_delay_ms: AtomicU64,
}

impl FakeTurns {
    /// The owner of `stream_id`.
    pub fn owner(&self, stream_id: &str) -> StreamOwner {
        self.owners.lock().unwrap().get(stream_id).cloned().expect("a started stream")
    }

    /// The only started stream.
    pub fn only_stream(&self) -> String {
        let owners = self.owners.lock().unwrap();
        assert_eq!(owners.len(), 1, "one started stream");
        owners.keys().next().cloned().unwrap_or_default()
    }
}

impl TurnRunner for FakeTurns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let delay = self.start_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            self.calls.lock().unwrap().push(format!("turn:{}:{}", start.chat_id, start.text));
            if self.refuse.load(Ordering::SeqCst) {
                return Err(TurnRefusal::Failed("Aiden could not start this turn.".to_owned()));
            }
            self.owners.lock().unwrap().insert(start.stream_id.clone(), start.owner);
            Ok(())
        })
    }

    fn cancel(&self, stream_id: &str, owner: &str) -> bool {
        self.calls.lock().unwrap().push(format!("cancel:{owner}:{stream_id}"));
        true
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner: &str,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let decision = match decision {
            ApprovalDecision::Allow => "allow",
            ApprovalDecision::Deny => "deny",
        };
        let scope = match scope {
            Some(ApprovalScope::Once) => ":once",
            Some(ApprovalScope::Chat) => ":chat",
            Some(ApprovalScope::Always) => ":always",
            None => "",
        };
        self.calls.lock().unwrap().push(format!("approval:{owner}:{approval_id}:{decision}{scope}"));
        true
    }
}

/// `fixture(options)`.
pub struct Options {
    pub auth: Auth,
    pub capabilities: Vec<&'static str>,
    pub device_id: String,
    pub device_type: DeviceType,
    pub accepts_bot: bool,
    pub accepts_progress: bool,
    /// `false` leaves the chat surface (chats, streams, workspaces, models) unwired.
    pub chats: bool,
    /// Transcript messages to seed in `chat-1` beyond the first exchange.
    pub extra_messages: usize,
    /// `/server` `host.platform`.
    pub host_platform: &'static str,
    /// `/server` `host.kind`.
    pub host_kind: &'static str,
    /// Replaces the fixture's stream service (`streamsOverride`).
    pub streams: Option<StreamService>,
    /// Approval expiry lifetime override (TS fake uses 60 s).
    pub approval_lifetime_ms: Option<i64>,
    /// Approval `canAllow` override (TS fake defaults to `false`).
    pub approval_can_allow: Option<bool>,
    /// Wires the shared read-marker store (`chat-read-state-v1`).
    pub read_markers: bool,
    /// Wires stream input admission (`POST /streams/{id}/inputs`).
    pub submit_input: bool,
    /// Wires a shared Inbox triage store (`chat-triage-v1`, `POST /chats/{id}/triage`).
    pub triage: Option<Arc<aiden_chats::ChatTriageStore>>,
    /// Puts the chat store behind a [`ClassificationGate`] the test can make fail (TS
    /// `chatClassification`).
    pub classification_gate: bool,
    /// Wires chat forks (TS `forks: "plain" | "summary"`).
    pub forks: Option<ForkMode>,
    /// Wires the host question responder (TS fixture default; `questionsAvailable: false` unwires
    /// it). Records `question:{ownerDocument}:{promptId}:{cancelled}`.
    pub questions: bool,
}

/// The TS fixture's `forks` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkMode {
    /// `chat-fork-v1` only.
    Plain,
    /// `chat-fork-v1` and `chat-fork-summary-v1`; the seeded chat carries a failed fork summary.
    Summary,
}

/// The real store-backed fork service behind a recorder (`chat-fork:` calls), optionally
/// claiming summary support.
pub struct RecordingForks {
    pub inner: aiden_remote_server::chats::StoreForks,
    pub summaries: bool,
    pub calls: Calls,
}

impl aiden_remote_server::chats::ChatForks for RecordingForks {
    fn supports_summaries(&self) -> bool {
        self.summaries
    }

    fn fork(
        &self,
        request: &aiden_remote_server::chats::ForkRequest,
        caller: &dyn aiden_remote_server::chats::ForkCaller,
    ) -> Result<Object, aiden_remote_server::chats::ForkFailure> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("chat-fork:{}:{}:{}", request.chat_id, request.message_id, request.position));
        self.inner.fork(request, caller)
    }
}

/// Fork-summary actions that record `fork-summary-<action>:<chat>` and return the chat.
pub struct RecordingSummaries {
    pub store: Arc<dyn aiden_remote_server::chats::ChatBackend>,
    pub calls: Calls,
}

impl RecordingSummaries {
    fn settle(&self, action: &str, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.calls.lock().unwrap().push(format!("fork-summary-{action}:{chat_id}"));
        self.store
            .get(chat_id)
            .map_err(aiden_remote_server::chats::ForkSummaryFailure::Other)?
            .ok_or_else(|| aiden_remote_server::chats::ForkSummaryFailure::State("The summary moved on.".to_owned()))
    }
}

impl aiden_remote_server::chats::ForkSummaryActions for RecordingSummaries {
    fn retry(&self, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.settle("retry", chat_id)
    }

    fn skip(&self, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.settle("skip", chat_id)
    }

    fn cancel(&self, chat_id: &str) -> bool {
        self.calls.lock().unwrap().push(format!("fork-summary-cancel:{chat_id}"));
        true
    }
}

/// A chat store whose reads show the listed chats as forks with a failed summary (the TS
/// fixture's summarized chat), delegating everything else.
pub struct SummarizedForkStore {
    pub inner: Arc<dyn aiden_remote_server::chats::ChatBackend>,
    pub summarized: String,
}

impl aiden_remote_server::chats::ChatBackend for SummarizedForkStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.inner.list_summary_metadata()
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.inner.list_all()
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        self.inner.list_regular(workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        let mut chat = self.inner.get(chat_id)?;
        if chat_id == self.summarized
            && let Some(chat) = chat.as_mut()
        {
            chat.insert(
                "forkedFrom",
                json!({
                    "chatId": "chat-source",
                    "messageId": "message-source-1",
                    "position": "after",
                    "at": 1_000.0,
                    "summary": {"state": "failed", "afterMessageId": "message-assistant-1"},
                }),
            );
        }
        Ok(chat)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        self.inner.create(workspace_id, provider_id, model)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        self.inner.append(chat_id, message, provider_id, model)
    }
}

/// How [`ClassifyingStore`] answers chat classification (`list_all`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classification {
    /// The real store answers.
    Store,
    /// The chat is not in the index.
    Missing,
    /// The index cannot be read.
    Error,
}

/// The switch a test flips; it also records transcript reads (`chat-get:`).
pub struct ClassificationGate {
    pub mode: Mutex<Classification>,
    pub calls: Calls,
}

/// A chat store whose classification can be made to miss or fail, delegating everything else.
pub struct ClassifyingStore {
    pub inner: Arc<ChatStore>,
    pub gate: Arc<ClassificationGate>,
}

impl aiden_remote_server::chats::ChatBackend for ClassifyingStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        aiden_remote_server::chats::ChatBackend::list_summary_metadata(self.inner.as_ref())
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        match *self.gate.mode.lock().unwrap() {
            Classification::Store => aiden_remote_server::chats::ChatBackend::list_all(self.inner.as_ref()),
            Classification::Missing => Ok(Vec::new()),
            Classification::Error => Err(HostError::msg("chat index unavailable")),
        }
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        aiden_remote_server::chats::ChatBackend::list_regular(self.inner.as_ref(), workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        if *self.gate.mode.lock().unwrap() != Classification::Store {
            self.gate.calls.lock().unwrap().push(format!("chat-get:{chat_id}"));
        }
        aiden_remote_server::chats::ChatBackend::get(self.inner.as_ref(), chat_id)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        aiden_remote_server::chats::ChatBackend::create(self.inner.as_ref(), workspace_id, provider_id, model)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        aiden_remote_server::chats::ChatBackend::append(self.inner.as_ref(), chat_id, message, provider_id, model)
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            auth: Auth::Valid,
            capabilities: vec!["server:read"],
            device_id: "device-authorized-12345678".to_owned(),
            device_type: DeviceType::Iphone,
            accepts_bot: false,
            accepts_progress: false,
            chats: true,
            extra_messages: 0,
            host_platform: "darwin",
            host_kind: "desktop",
            streams: None,
            approval_lifetime_ms: None,
            approval_can_allow: None,
            read_markers: false,
            submit_input: false,
            triage: None,
            classification_gate: false,
            forks: None,
            questions: false,
        }
    }
}

impl Options {
    /// A fixture whose device holds `capabilities`.
    pub fn with(capabilities: &[&'static str]) -> Self {
        Self { capabilities: capabilities.to_vec(), ..Self::default() }
    }
}

/// The running fixture.
pub struct App {
    pub router: Arc<Router>,
    pub devices: Arc<FakeDevices>,
    pub calls: Calls,
    pub logs: Arc<Mutex<Vec<RequestLog>>>,
    pub store: Arc<ChatStore>,
    pub chat_id: String,
    pub streams: Option<StreamService>,
    pub turns: Arc<FakeTurns>,
    pub pairing: Arc<PairingService>,
    pub now: Arc<AtomicI64>,
    /// Set by `Options::classification_gate`.
    pub classification: Option<Arc<ClassificationGate>>,
    pub _dir: tempfile::TempDir,
}

/// Seeds `chat-1`'s transcript: one exchange plus `extra` filler messages.
pub fn seed_chat(store: &ChatStore, workspace: &str, extra: usize) -> String {
    let chat = store
        .create(NewChat {
            workspace_id: Some(workspace.to_owned()),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let meta = || AppendMeta { auto_title: false, ..Default::default() };
    store
        .append_message(
            &id,
            &json!({"id": "message-user-1", "role": "user", "content": "Hello", "createdAt": 1_000.0}),
            meta(),
        )
        .unwrap();
    store
        .append_message(
            &id,
            &json!({"id": "message-assistant-1", "role": "assistant", "content": "Hi there.", "createdAt": 2_000.0}),
            meta(),
        )
        .unwrap();
    for index in 0..extra {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        let text = format!("Message {index}: {}", "The Remote transcript repeats this sentence. ".repeat(4));
        store
            .append_message(
                &id,
                &json!({"id": format!("message-fill-{index}").as_str(), "role": role, "content": text.as_str(), "createdAt": 3_000.0 + index as f64}),
                meta(),
            )
            .unwrap();
    }
    id
}

/// A state registry over memory (pairing needs one).
pub fn memory_registry(now: Arc<AtomicI64>) -> Arc<StateRegistry> {
    let storage = Arc::new(MemStorage::default());
    *storage.stored.lock().unwrap() =
        create_default_state(&mut |size| vec![7; size], Some("Studio Mac"), Some(49_220)).unwrap().to_value();
    Arc::new(StateRegistry::new(
        storage,
        Arc::new(TestDeps { now, counter: AtomicU64::new(1) }),
        Arc::new(BotsSupported),
    ))
}

impl App {
    /// `await fixture(options)`.
    pub async fn new(options: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("chats")).unwrap();
        let now = Arc::new(AtomicI64::new(5_000));
        let calls: Calls = Arc::default();
        let logs: Arc<Mutex<Vec<RequestLog>>> = Arc::default();
        let clock = Arc::new(aiden_core::FakeClock::new(5_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let store = Arc::new(ChatStore::new(
            dir.path().join("chats"),
            ChatStoreOptions { clock: Some(clock), ids: Some(ids), ..ChatStoreOptions::default() },
        ));
        let chat_id = seed_chat(&store, "workspace-1", options.extra_messages);
        let devices = Arc::new(FakeDevices {
            auth: options.auth,
            device_id: options.device_id.clone(),
            device_type: options.device_type,
            capabilities: options.capabilities.iter().map(|c| Capability::parse(c).unwrap()).collect(),
            accepts_bot: options.accepts_bot,
            accepts_progress: options.accepts_progress,
            blocked: AtomicBool::new(false),
            calls: calls.clone(),
        });
        let now_fn = {
            let now = now.clone();
            Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
        };
        let random: Arc<dyn RandomSource> = Arc::new(CountingRandom::default());
        let turns = Arc::new(FakeTurns { calls: calls.clone(), ..FakeTurns::default() });
        let (cancel_turns, approve_turns) = (turns.clone(), turns.clone());
        let streams = options.streams.clone().unwrap_or_else(|| {
            let mut stream_options = StreamOptions::new(
                now_fn.clone(),
                Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
                Arc::new(move |approval, decision, owner, scope| {
                    approve_turns.approve(approval, decision, owner, scope)
                }),
            );
            stream_options.approval_lifetime_ms = options.approval_lifetime_ms;
            if options.submit_input {
                let calls = calls.clone();
                stream_options.submit_input = Some(Arc::new(move |input| {
                    let calls = calls.clone();
                    Box::pin(async move {
                        calls.lock().unwrap().push(format!(
                            "input:{}:{}:{}",
                            input.owner_document_id,
                            input.stream_id,
                            input.mode.as_str()
                        ));
                        Ok(aiden_remote_host::streams::InputAdmission {
                            admitted: true,
                            queue: Some(aiden_remote_proto::dto::StreamInputQueue::Steer),
                            reason: None,
                            committed: true,
                            message_id: Some(format!("message-input-{}", input.stream_id)),
                        })
                    })
                }));
            }
            if options.questions {
                let calls = calls.clone();
                stream_options.respond_question = Some(Arc::new(move |prompt_id, response, owner| {
                    calls.lock().unwrap().push(format!("question:{owner}:{prompt_id}:{}", response.cancelled));
                    true
                }));
            }
            if let Some(can_allow) = options.approval_can_allow {
                stream_options.approval_can_allow = Some(Arc::new(move |_, _| can_allow));
            }
            StreamService::new(stream_options).unwrap()
        });
        let uuid_counter = Arc::new(AtomicU64::new(0));
        let classification = options
            .classification_gate
            .then(|| Arc::new(ClassificationGate { mode: Mutex::new(Classification::Store), calls: calls.clone() }));
        let backend: Arc<dyn aiden_remote_server::chats::ChatBackend> = match &classification {
            Some(gate) => Arc::new(ClassifyingStore { inner: store.clone(), gate: gate.clone() }),
            None => store.clone(),
        };
        let backend: Arc<dyn aiden_remote_server::chats::ChatBackend> = if options.forks == Some(ForkMode::Summary) {
            Arc::new(SummarizedForkStore { inner: backend, summarized: chat_id.clone() })
        } else {
            backend
        };
        let chats = options.chats.then(|| {
            let service = ChatService::new(ChatServiceDeps {
                store: backend.clone(),
                streams: streams.clone(),
                models: Arc::new(FakeModels),
                turns: turns.clone(),
                now: now_fn.clone(),
                random: random.clone(),
                uuid: Arc::new(move || format!("{:08}", uuid_counter.fetch_add(1, Ordering::SeqCst) + 1)),
            })
            .unwrap();
            let service = match options.forks {
                None => service,
                Some(mode) => service.with_forks(aiden_remote_server::chats::ForkDeps {
                    service: Arc::new(RecordingForks {
                        inner: aiden_remote_server::chats::StoreForks::new(
                            store.clone(),
                            Arc::new(|_| true),
                            Arc::new(|_| true),
                        ),
                        summaries: mode == ForkMode::Summary,
                        calls: calls.clone(),
                    }),
                    admit_workspace: Arc::new(|_| aiden_remote_server::chats::WorkspaceAdmission {
                        is_aborted: Box::new(|| false),
                        release: Box::new(|| {}),
                    }),
                    summaries: (mode == ForkMode::Summary).then(|| {
                        Arc::new(RecordingSummaries { store: backend.clone(), calls: calls.clone() })
                            as Arc<dyn aiden_remote_server::chats::ForkSummaryActions>
                    }),
                }),
            };
            if options.read_markers || options.triage.is_some() {
                let markers = options.read_markers.then(|| {
                    Arc::new(aiden_chats::ChatReadMarkerStore::new(
                        dir.path(),
                        Some(Arc::new(aiden_core::FakeClock::new(5_000))),
                        None,
                    )) as Arc<dyn aiden_remote_server::chats::SummaryMarkers>
                });
                Arc::new(service.with_summary_sources(aiden_remote_server::chats::SummarySources {
                    title_pending: Arc::new(|_| false),
                    active: Arc::new(std::collections::HashSet::new),
                    approvals: Arc::new(std::collections::HashSet::new),
                    inputs: Arc::new(std::collections::HashSet::new),
                    run_times: Arc::new(|_| None),
                    markers,
                    triage:
                        options.triage.clone().map(|store| store as Arc<dyn aiden_remote_server::chats::SummaryTriage>),
                }))
            } else {
                Arc::new(service)
            }
        });
        let registry = memory_registry(now.clone());
        let pairing = Arc::new(PairingService::new(
            "instance-1",
            registry,
            PairingDependencies { now: now_fn.clone(), random: random.clone() },
            aiden_remote_server::devices::pairing_hooks(
                aiden_remote_server::devices::HostSupport {
                    stream_replay: options.chats,
                    bots: false,
                    skills: false,
                    questions: options.chats && options.questions,
                },
                Arc::new(|| "Studio Mac".to_owned()),
            ),
        ));
        let log_sink = logs.clone();
        let router = Arc::new(Router::new(RouterDeps {
            instance_id: "instance-1".to_owned(),
            display_name: Arc::new(|| "Studio Mac".to_owned()),
            app_version: "0.30.0".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: options.host_platform,
            host_kind: options.host_kind,
            connection_mode: Arc::new(|| "lan".to_owned()),
            devices: devices.clone(),
            pairing: Some(pairing.clone()),
            chats,
            streams: options.chats.then(|| streams.clone()),
            workspaces: options.chats.then(|| Arc::new(FakeWorkspaces) as Arc<dyn WorkspacesPort>),
            models: options.chats.then(|| Arc::new(FakeModels) as Arc<dyn ModelsPort>),
            usage: Some(Arc::new(FakeUsage(calls.clone()))),
            now: now_fn,
            random,
            log: Arc::new(move |entry: &RequestLog| log_sink.lock().unwrap().push(entry.clone())),
            sse: SseTiming::default(),
            shutdown: CancellationToken::new(),
        }));
        Self {
            router,
            devices,
            calls,
            logs,
            store,
            chat_id,
            streams: options.chats.then_some(streams),
            turns,
            pairing,
            now,
            classification,
            _dir: dir,
        }
    }

    /// An authenticated request.
    pub fn authed(method: &str, target: &str) -> Request {
        Request::new(method, &format!("/api/aiden/v1{target}"))
            .header("authorization", &bearer())
            .header("aiden-protocol-version", "1")
    }

    /// An anonymous request.
    pub fn anon(method: &str, target: &str) -> Request {
        Request::new(method, &format!("/api/aiden/v1{target}"))
    }

    /// Handles `request`.
    pub async fn send(&self, request: Request) -> Reply {
        self.router.handle(request).await
    }

    /// An authenticated GET.
    pub async fn get(&self, target: &str) -> Reply {
        self.send(Self::authed("GET", target)).await
    }

    /// The last request log.
    pub fn last_log(&self) -> RequestLog {
        self.logs.lock().unwrap().last().cloned().expect("a request log")
    }

    /// Opens a pairing window with a sealed manual payload.
    pub fn open_pairing(&self) -> aiden_remote_host::pairing::DesktopPairing {
        let pairing = self
            .pairing
            .begin("https://aiden-test.local:49220/api/aiden/v1", &fake_pin(), PairingTransport::Lan)
            .unwrap();
        let payload =
            aiden_json::to_string(&json!({"kind": "aiden-pairing-v1", "bootstrap": pairing.bootstrap.clone()}));
        self.pairing.seal_manual_payload(&pairing.session_id, &payload).unwrap();
        pairing
    }

    /// Starts a turn on the seeded chat and returns its stream id.
    pub async fn start_turn(&self, key: &str) -> String {
        let reply = self
            .send(
                Self::authed("POST", &format!("/chats/{}/turns", self.chat_id))
                    .header("idempotency-key", key)
                    .json(&json!({"text": "Hello"})),
            )
            .await;
        assert_eq!(reply.status, 202, "{:?}", reply.json());
        reply.json().unwrap().get("streamId").and_then(Value::as_str).unwrap().to_owned()
    }
}

/// The owner document id the stream service passes for `device`'s `stream` (TS records the
/// device id; the Rust runner receives the device-and-stream document that resolves to it).
pub fn owner_document(device: &str, stream: &str) -> String {
    aiden_remote_host::streams::service::remote_owner_document_id(device, stream)
}

/// The fixture's device id.
pub const DEVICE: &str = "device-authorized-12345678";

/// The error code of an error reply.
pub fn error_code(reply: &Reply) -> String {
    reply
        .json()
        .and_then(|v| v.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

/// A string field.
pub fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Object keys in order.
pub fn keys(value: &Value) -> Vec<String> {
    value.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

/// Memory state storage.
#[derive(Default)]
pub struct MemStorage {
    pub stored: Mutex<Value>,
}

impl StateStorage for MemStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { Ok(self.stored.lock().unwrap().clone()) })
    }

    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            *self.stored.lock().unwrap() = document;
            Ok(())
        })
    }
}

/// State dependencies with a fast digest (the TS tests' sha256 stand-in for scrypt).
pub struct TestDeps {
    pub now: Arc<AtomicI64>,
    pub counter: AtomicU64,
}

impl StateDependencies for TestDeps {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let seed = self.counter.fetch_add(1, Ordering::SeqCst);
        Ok((0..size).map(|i| (seed as u8).wrapping_mul(17).wrapping_add(i as u8)).collect())
    }

    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut hasher = sha2::Sha256::new();
            hasher.update(credential.as_bytes());
            hasher.update(&salt);
            Ok(hasher.finalize().to_vec())
        })
    }
}

/// `{ name, type, clientVersion }`.
pub fn issue_input(name: &str, device_type: DeviceType) -> IssueDeviceInput {
    IssueDeviceInput {
        name: name.to_owned(),
        device_type: Some(device_type),
        client_version: "1.0".to_owned(),
        ..IssueDeviceInput::default()
    }
}

/// Issues a device straight into the registry.
pub async fn issue(registry: &StateRegistry, name: &str) -> IssuedCredential {
    registry.issue_device(issue_input(name, DeviceType::Iphone)).await.unwrap()
}

/// An object from a value.
pub fn obj(value: &Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}
