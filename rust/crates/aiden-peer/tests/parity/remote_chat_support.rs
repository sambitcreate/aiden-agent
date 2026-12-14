//! Shared test host & IPC harness for the 5 `peer-remote-chat-*` / `peer-remote-new-chat`
//! end-to-end suites (port of `main/services/peer-remote-chat-test-host.ts`).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value, json};
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, Unsubscribe};
use aiden_peer::hosts::remote_chat_session::{FrameScheduler, RemoteChatSession, RemoteChatSessionOptions};
use aiden_peer::hosts::remote_host_adapter::{LiveRemoteAdapterRegistry, PeerHostTransport, RemoteHostAdapter};
use aiden_peer::hosts::remote_stream_translator::{RemoteRunTranscript, remote_run_transcript};
use aiden_peer::{
    PEER_HOST_STATE_CHANNEL, PEER_RUN_FRAME_CHANNEL, PeerClient, PeerDocumentOwner, PeerEventFrames,
    PeerHostLiveHandlers, PeerHostManager, PeerHostManagerOptions, PeerHostRegistry, PeerHostRegistryOptions,
    PeerHostStatus, PeerHostStorage, PeerHostView, PeerOperationOutcome, PeerPlatform, PeerRequest,
    PeerRunFrameMessage, PeerRunSubscription, PeerRunTarget, PeerRunTimers, PeerStreamEnd, PeerTransportError,
    PeerTransportErrorCode, StoredPeerHost, parse_peer_error_envelope,
};
use aiden_remote_host::HostError;
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunPromptResolution, HostRunRegistry,
    HostRunService, HostRunServiceOptions, InputAdmission, RunDevice, RunInputMode, RunPull,
};
use aiden_remote_proto::Capability;
use async_trait::async_trait;
use base64::Engine as _;
use tokio::sync::Notify;

pub const CAPABILITIES: &[&str] = &["chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];
pub const FEATURES: &[&str] = &[
    "host-events-v1",
    "run-streams-v1",
    "run-control-v1",
    "chat-run-input-v1",
    "chat-question-prompts-v1",
    "chat-messages-window-v1",
    "chat-read-state-v1",
];
pub const CREDENTIAL: &str = "ccccccccccccccccccccccccccccccccccccccccccc";
pub const ENDPOINT: &str = "https://server.example/api/aiden/v1";

pub async fn settle() {
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
}

#[derive(Debug, Clone)]
pub struct HostMsg {
    pub id: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
    pub attachments: Option<Vec<Value>>,
}

pub fn numbered(count: usize) -> Vec<HostMsg> {
    (0..count)
        .map(|i| HostMsg {
            id: format!("m{i}"),
            role: if i % 2 == 0 { "user".into() } else { "assistant".into() },
            content: format!("message {i}"),
            created_at: 1_000 + i as i64,
            attachments: None,
        })
        .collect()
}

pub fn iso_ms(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

pub fn project_msg(m: &HostMsg) -> Value {
    let mut obj = Object::new();
    obj.insert("id", m.id.as_str().into());
    obj.insert("role", m.role.as_str().into());
    obj.insert("text", m.content.as_str().into());
    obj.insert("createdAt", iso_ms(m.created_at).into());
    if let Some(atts) = &m.attachments {
        obj.insert("attachments", Value::Array(atts.clone()));
    }
    Value::Object(obj)
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct FakeHostEffects {
    pub cancels: Vec<String>,
    pub approvals: Vec<String>,
    pub answers: Vec<String>,
    pub inputs: Vec<String>,
}

pub fn host_controls(runs: Arc<HostRunRegistry>, effects: Arc<Mutex<FakeHostEffects>>) -> HostRunControls {
    let runs_c = runs.clone();
    let eff_c = effects.clone();
    let runs_a = runs.clone();
    let eff_a = effects.clone();
    let runs_q = runs.clone();
    let eff_q = effects.clone();
    let runs_i = runs.clone();
    let eff_i = effects.clone();
    HostRunControls {
        cancel: Arc::new(move |run_id: &str| {
            let Some(summary) = runs_c.summary(run_id) else { return false };
            if summary.state.is_terminal() {
                return false;
            }
            eff_c.lock().unwrap().cancels.push(run_id.to_owned());
            runs_c.publish(run_id, "chat:done", &json!({ "cancelled": true }));
            true
        }),
        approve: Arc::new(move |_run_id: &str, _chat_id: &str, approval_id: &str, allow: bool, _scope| {
            if runs_a.pending_prompt(approval_id).is_none() {
                return false;
            }
            let decision = if allow { "allow" } else { "deny" };
            eff_a.lock().unwrap().approvals.push(format!("{approval_id}:{decision}"));
            runs_a.resolve_attention(approval_id, Some(HostRunPromptResolution::Approval { decision }));
            true
        }),
        answer: Arc::new(move |_run_id: &str, _chat_id: &str, prompt_id: &str, response: &Value| {
            if runs_q.pending_prompt(prompt_id).is_none() {
                return AskOutcome::Rejected;
            }
            eff_q.lock().unwrap().answers.push(format!("{prompt_id}:{}", aiden_json::to_string(response)));
            runs_q.resolve_attention(prompt_id, Some(HostRunPromptResolution::Question { outcome: "answered" }));
            AskOutcome::Answered
        }),
        admit_input: Arc::new(move |stream_id: &str, _chat_id: &str, mode: RunInputMode, text: &str| {
            let runs_i = runs_i.clone();
            let eff_i = eff_i.clone();
            let stream_id = stream_id.to_owned();
            let text = text.to_owned();
            Box::pin(async move {
                let Some(summary) = runs_i.summary(&stream_id) else {
                    return Ok(InputAdmission {
                        admitted: false,
                        queue: None,
                        reason: Some("run_not_active".into()),
                        committed: false,
                        message_id: None,
                    });
                };
                if summary.state.is_terminal() {
                    return Ok(InputAdmission {
                        admitted: false,
                        queue: None,
                        reason: Some("run_not_active".into()),
                        committed: false,
                        message_id: None,
                    });
                }
                let idx = {
                    let mut e = eff_i.lock().unwrap();
                    e.inputs.push(format!("{stream_id}:{}:{text}", mode.as_str()));
                    e.inputs.len()
                };
                Ok(InputAdmission {
                    admitted: true,
                    queue: Some(if mode == RunInputMode::Steer { "steer".into() } else { "follow-up".into() }),
                    reason: None,
                    committed: true,
                    message_id: Some(format!("input-{idx}")),
                })
            })
        }),
    }
}

pub fn peer_error_from_host(err: HostError) -> PeerTransportError {
    match err {
        HostError::Service(se) => {
            if (se.status == 401 || se.status == 403) && se.code.as_str() != "capability_denied" {
                return PeerTransportError::new(
                    PeerTransportErrorCode::AuthenticationRequired,
                    Some(se.status),
                    None,
                    None,
                    None,
                    None,
                );
            }
            let mut err_obj = Object::new();
            err_obj.insert("code", se.code.as_str().into());
            err_obj.insert("message", se.message.as_str().into());
            err_obj.insert("retryable", se.retryable.into());
            if let Some(d) = se.details {
                err_obj.insert("details", Value::Object(d));
            }
            let mut env_obj = Object::new();
            env_obj.insert("error", Value::Object(err_obj));
            let parsed = parse_peer_error_envelope(&aiden_json::to_string(&Value::Object(env_obj)));
            PeerTransportError::new(PeerTransportErrorCode::RequestFailed, Some(se.status), parsed, None, None, None)
        }
        _ => PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None),
    }
}

pub fn peer_request_error(
    status: u16,
    code: &str,
    message: &str,
    retryable: bool,
    details: Option<Object>,
) -> PeerTransportError {
    let mut err_obj = Object::new();
    err_obj.insert("code", code.into());
    err_obj.insert("message", message.into());
    err_obj.insert("retryable", retryable.into());
    if let Some(d) = details {
        err_obj.insert("details", Value::Object(d));
    }
    let mut env_obj = Object::new();
    env_obj.insert("error", Value::Object(err_obj));
    let parsed = parse_peer_error_envelope(&aiden_json::to_string(&Value::Object(env_obj)));
    PeerTransportError::new(PeerTransportErrorCode::RequestFailed, Some(status), parsed, None, None, None)
}

pub type CustomRouteFn = Arc<
    dyn Fn(PeerRequest, String) -> Pin<Box<dyn Future<Output = Option<Result<Value, PeerTransportError>>> + Send>>
        + Send
        + Sync,
>;

pub struct FakeHostState {
    pub title: String,
    pub updated_at: i64,
    pub messages: Vec<HostMsg>,
    /// The chat's saved provider and model (`host.chat.providerId` / `host.chat.model`).
    pub selection: Option<(String, String)>,
    pub removed: bool,
    /// Chats the host's fork store copied, in creation order (TS `forks`).
    pub forks: Vec<Object>,
    pub calls: Vec<String>,
    pub reads: Vec<Value>,
    pub turns: Vec<String>,
    pub capabilities: Vec<String>,
    pub features: Vec<String>,
    pub drop_acks: usize,
    pub unresolved_turns: usize,
    pub window_gate: Option<Arc<Notify>>,
    pub turn_gate: Option<Arc<Notify>>,
    pub custom_route: Option<CustomRouteFn>,
    devices: Vec<String>,
}

impl FakeHostState {
    /// The host's stored chat (TS `host.chat`), in the store's own shape.
    pub fn chat(&self) -> Object {
        let mut chat = Object::new();
        chat.insert("id", "chat-1".into());
        chat.insert("title", self.title.as_str().into());
        chat.insert("createdAt", 1.into());
        chat.insert("updatedAt", self.updated_at.into());
        chat.insert("workspaceId", "ws".into());
        if let Some((provider, model)) = &self.selection {
            chat.insert("providerId", provider.as_str().into());
            chat.insert("model", model.as_str().into());
        }
        let messages = self
            .messages
            .iter()
            .map(|m| {
                let mut message = Object::new();
                message.insert("id", m.id.as_str().into());
                message.insert("role", m.role.as_str().into());
                message.insert("content", m.content.as_str().into());
                message.insert("createdAt", m.created_at.into());
                if let Some(atts) = &m.attachments {
                    message.insert("attachments", Value::Array(atts.clone()));
                }
                Value::Object(message)
            })
            .collect();
        chat.insert("messages", Value::Array(messages));
        chat
    }

    /// The chat's revision as the host computes it.
    pub fn revision(&self) -> String {
        aiden_remote_host::chats::chat_revision(&self.chat())
    }

    /// `projectAidenRemoteChat(host.chat)`.
    pub fn project_chat(&self) -> Value {
        aiden_remote_host::chats::project_chat(&self.chat()).expect("projectable chat")
    }

    fn find(&self, chat_id: &str) -> Option<Object> {
        if chat_id == "chat-1" {
            return (!self.removed).then(|| self.chat());
        }
        self.forks.iter().find(|f| f.get("id").and_then(Value::as_str) == Some(chat_id)).cloned()
    }

    fn listed(&self) -> Vec<Object> {
        let mut out = Vec::new();
        if !self.removed {
            out.push(self.chat());
        }
        out.extend(self.forks.iter().cloned());
        out
    }
}

/// The host's chat store as the real host chat service reads it: renames and deletes pass the
/// production revision fence (`assert_chat_revision`), as TS's `application` stub runs the
/// service's own `assertCurrent`.
pub struct HostChats(pub Arc<Mutex<FakeHostState>>);

impl aiden_remote_server::chats::ChatBackend for HostChats {
    fn list_summary_metadata(&self) -> aiden_remote_host::HostResult<Vec<Object>> {
        Ok(self.0.lock().unwrap().listed())
    }
    fn list_all(&self) -> aiden_remote_host::HostResult<Vec<Object>> {
        Ok(self.0.lock().unwrap().listed())
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> aiden_remote_host::HostResult<Vec<Object>> {
        Ok(self.0.lock().unwrap().listed())
    }
    fn get(&self, chat_id: &str) -> aiden_remote_host::HostResult<Option<Object>> {
        Ok(self.0.lock().unwrap().find(chat_id))
    }
    fn create(&self, _ws: &str, _p: Option<&str>, _m: Option<&str>) -> aiden_remote_host::HostResult<Object> {
        Err(aiden_remote_host::HostError::msg("not part of this flow"))
    }
    fn append(&self, _id: &str, _m: &Value, _p: &str, _model: &str) -> aiden_remote_host::HostResult<Object> {
        Err(aiden_remote_host::HostError::msg("not part of this flow"))
    }
    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> aiden_remote_host::HostResult<Object> {
        let mut st = self.0.lock().unwrap();
        let chat = st.find(chat_id).ok_or_else(|| aiden_remote_host::HostError::msg("missing"))?;
        aiden_remote_server::chats::assert_chat_revision(revision, &chat)?;
        title.clone_into(&mut st.title);
        st.updated_at += 1;
        Ok(st.chat())
    }
    fn remove(&self, chat_id: &str, revision: &str) -> aiden_remote_host::HostResult<()> {
        let mut st = self.0.lock().unwrap();
        if let Some(chat) = st.find(chat_id) {
            aiden_remote_server::chats::assert_chat_revision(revision, &chat)?;
        }
        st.removed = true;
        Ok(())
    }
}

struct FixedModels(Value);

impl aiden_remote_host::ports::ModelsPort for FixedModels {
    fn list(&self) -> aiden_remote_host::HostResult<Value> {
        Ok(self.0.clone())
    }
}

struct NoTurns;

impl aiden_remote_server::chats::TurnRunner for NoTurns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn start(
        &self,
        _start: aiden_remote_server::chats::TurnStart,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), aiden_remote_server::chats::TurnRefusal>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel(&self, _stream_id: &str, _owner: &str) -> bool {
        false
    }
    fn approve(
        &self,
        _id: &str,
        _d: aiden_remote_proto::dto::ApprovalDecision,
        _o: &str,
        _s: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool {
        false
    }
}

/// How a suite extends the host's real chat service (TS passes its own service options).
#[derive(Default)]
pub struct HostChatsConfig {
    /// The host's configured providers (`models.list()`); none by default.
    pub models: Option<Value>,
    /// Adds the suite's options (`forks`, `contextPressure`, …).
    #[allow(clippy::type_complexity)]
    pub configure: Option<
        Box<
            dyn FnOnce(
                aiden_remote_server::chats::ChatService,
                &Arc<Mutex<FakeHostState>>,
            ) -> aiden_remote_server::chats::ChatService,
        >,
    >,
}

struct FixedFeed;

impl aiden_remote_host::host_feed::HostFeedSource for FixedFeed {
    fn read(
        &self,
    ) -> aiden_remote_host::util::BoxFut<'_, aiden_remote_host::HostResult<aiden_remote_host::host_feed::HostFeedState>>
    {
        Box::pin(async {
            Ok(aiden_remote_host::host_feed::HostFeedState {
                summaries: vec![json!({
                    "id": "chat-1",
                    "workspaceId": "ws",
                    "title": "Release notes",
                    "titlePending": false,
                    "createdAt": iso_ms(1_000),
                    "updatedAt": iso_ms(2_000),
                    "revision": "rev_chat-1",
                    "activity": "idle",
                })],
                ..Default::default()
            })
        })
    }
}

pub struct FakeHost {
    pub id: String,
    pub runs: Arc<HostRunRegistry>,
    pub service: Arc<HostRunService>,
    pub feed: Arc<aiden_remote_host::host_feed::HostFeedService>,
    pub effects: Arc<Mutex<FakeHostEffects>>,
    pub down: AtomicBool,
    pub state: Arc<Mutex<FakeHostState>>,
    /// Renames, deletes, forks and context reads through the real host chat service.
    pub chats: Arc<aiden_remote_server::chats::ChatService>,
    ledger: aiden_remote_host::operations::contract::IdempotencyLedger,
}

impl FakeHost {
    pub fn new(id: &str, messages: Vec<HostMsg>, max_events_per_run: Option<usize>) -> Arc<Self> {
        Self::new_with(id, messages, max_events_per_run, HostChatsConfig::default())
    }

    pub fn new_with(
        id: &str,
        messages: Vec<HostMsg>,
        max_events_per_run: Option<usize>,
        config: HostChatsConfig,
    ) -> Arc<Self> {
        let mut opts = HostRunOptions::new(Arc::new(|| 5_000.0));
        opts.epoch = Some(format!("runs_{id}"));
        opts.delta_coalesce_ms = 0.0;
        if let Some(m) = max_events_per_run {
            opts.max_events_per_run = m;
        }
        let runs = Arc::new(HostRunRegistry::new(opts));
        let effects = Arc::new(Mutex::new(FakeHostEffects::default()));
        let service = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry: runs.clone(),
            controls: host_controls(runs.clone(), effects.clone()),
            now: Arc::new(|| 5_000.0),
            idempotency_ttl_ms: 600_000.0,
        }));
        let state = Arc::new(Mutex::new(FakeHostState {
            title: "Release notes".into(),
            updated_at: 2,
            messages,
            selection: None,
            removed: false,
            forks: Vec::new(),
            calls: Vec::new(),
            reads: Vec::new(),
            turns: Vec::new(),
            capabilities: CAPABILITIES.iter().map(|s| (*s).to_owned()).collect(),
            features: FEATURES.iter().map(|s| (*s).to_owned()).collect(),
            drop_acks: 0,
            unresolved_turns: 0,
            window_gate: None,
            turn_gate: None,
            custom_route: None,
            devices: Vec::new(),
        }));
        let streams = aiden_remote_host::streams::StreamService::new(aiden_remote_host::streams::StreamOptions::new(
            Arc::new(|| 5_000),
            Arc::new(|_, _| false),
            Arc::new(|_, _, _, _| false),
        ))
        .expect("streams");
        let chat_ids = Arc::new(AtomicU64::new(0));
        let mut chats = aiden_remote_server::chats::ChatService::new(aiden_remote_server::chats::ChatServiceDeps {
            store: Arc::new(HostChats(state.clone())),
            streams,
            models: Arc::new(FixedModels(config.models.unwrap_or_else(|| json!({ "providers": [], "defaults": {} })))),
            turns: Arc::new(NoTurns),
            now: Arc::new(|| 5_000),
            random: Arc::new(aiden_remote_crypto::OsRandom),
            uuid: Arc::new(move || format!("{:08}", chat_ids.fetch_add(1, Ordering::SeqCst) + 1)),
        })
        .expect("host chat service");
        if let Some(configure) = config.configure {
            chats = configure(chats, &state);
        }
        let feed = Arc::new(aiden_remote_host::host_feed::HostFeedService::new(
            aiden_remote_host::host_feed::HostFeedOptions {
                source: Arc::new(FixedFeed),
                now: Arc::new(|| 5_000),
                heartbeat_ms: Some(3_600_000),
                drain_timeout_ms: None,
                debounce_ms: Some(3_600_000),
                max_events: None,
                max_bytes: None,
                snapshot_chunk_bytes: None,
                epoch: Some(format!("epoch_{id}")),
                attention_summary: None,
                live_runs: None,
            },
        ));
        let operations = Arc::new(AtomicU64::new(0));
        let mut ledger_options = aiden_remote_host::operations::contract::LedgerOptions::new(
            Arc::new(|| 5_000),
            Arc::new(move || format!("op_turn_{}", operations.fetch_add(1, Ordering::SeqCst) + 1)),
        );
        ledger_options.ttl_ms = 600_000;
        let ledger = aiden_remote_host::operations::contract::IdempotencyLedger::new(None, ledger_options)
            .expect("idempotency ledger");
        Arc::new(Self {
            id: id.to_owned(),
            runs,
            service,
            feed,
            effects,
            down: AtomicBool::new(false),
            state,
            chats: Arc::new(chats),
            ledger,
        })
    }

    /// Persists a turn the way the host does before announcing `done`.
    pub fn append(&self, msg: HostMsg) {
        let mut st = self.state.lock().unwrap();
        st.messages.push(msg);
        st.updated_at += 1;
    }

    /// A run started on the host itself (its own window, not a paired device).
    pub async fn start(&self, run_id: &str) {
        self.runs.begin(run_id, "chat-1", HostRunOrigin::Renderer);
        let summary = self.runs.summary(run_id).expect("begun run");
        self.feed.note_run(&summary, false);
        self.feed.refresh().await.expect("feed refresh");
    }

    /// Runs `action` once per device, route, resource and key, replaying its answer for a
    /// repeated key (the host's real idempotency ledger).
    pub async fn idempotent<F>(
        &self,
        scope: &aiden_remote_host::operations::contract::OperationScope,
        body: &Value,
        action: F,
    ) -> Result<Value, PeerTransportError>
    where
        F: Future<Output = Result<Value, aiden_remote_host::operations::contract::ActionError>>,
    {
        self.ledger.execute(scope, body, action).await.map_err(ledger_error)
    }

    pub fn window_reads(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with("GET /chats/chat-1/messages"))
            .cloned()
            .collect()
    }

    pub fn turn_requests(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.iter().filter(|c| c.as_str() == "POST /chats/chat-1/turns").cloned().collect()
    }

    pub fn client(self: &Arc<Self>, device_id: &str) -> Arc<dyn PeerClient> {
        {
            let mut st = self.state.lock().unwrap();
            if !st.devices.iter().any(|d| d == device_id) {
                st.devices.push(device_id.to_owned());
            }
        }
        Arc::new(FakeHostClient { host: Arc::clone(self), device_id: device_id.to_owned() })
    }

    pub fn close(&self) {
        self.feed.close();
        let devices = self.state.lock().unwrap().devices.clone();
        for id in devices {
            self.service.revoke_device(&id);
        }
    }

    fn run_device(&self, device_id: &str) -> RunDevice {
        let caps = self.state.lock().unwrap().capabilities.iter().filter_map(|c| Capability::parse(c)).collect();
        RunDevice { id: device_id.to_owned(), device_type: Some("mac".to_owned()), capabilities: caps }
    }

    fn feed_device(&self, device_id: &str) -> aiden_remote_host::host_feed::HostFeedDevice {
        let st = self.state.lock().unwrap();
        let has = |c: &str| st.capabilities.iter().any(|g| g == c);
        aiden_remote_host::host_feed::HostFeedDevice {
            id: device_id.to_owned(),
            bot_visible: has("bot:read"),
            observer: has("runs:observe"),
            bot_handoffs: has("bot:handoffs"),
        }
    }
}

fn ledger_error(error: aiden_remote_host::operations::contract::LedgerError) -> PeerTransportError {
    use aiden_remote_host::operations::contract::LedgerError;
    match error {
        LedgerError::Action(error) => peer_error_from_host(error),
        LedgerError::Contract(code) | LedgerError::Replayed(code) => peer_error_from_host(
            aiden_remote_host::ServiceError::new(
                code.error_code(),
                "This chat request cannot be safely repeated.",
                409,
            )
            .into(),
        ),
    }
}

fn unavailable() -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
}

/// What the host's real SSE writers do to the response (`writeHead`/`write`/`end`/`destroy`).
enum WireEvent {
    Chunk(String),
    End,
    Destroy,
}

/// The `ServerResponse` surface the host feed writes to.
struct Wire {
    tx: tokio::sync::mpsc::UnboundedSender<WireEvent>,
    destroyed: AtomicBool,
}

impl aiden_remote_host::host_feed::HostFeedSink for Wire {
    fn write_head(&self, _status: u16, _headers: &[(String, String)]) {}
    fn write(&self, frame: &str) -> bool {
        if !self.destroyed.load(Ordering::SeqCst) {
            let _ignored = self.tx.send(WireEvent::Chunk(frame.to_owned()));
        }
        true
    }
    fn end(&self) {
        let _ignored = self.tx.send(WireEvent::End);
    }
    fn destroy(&self) {
        if !self.destroyed.swap(true, Ordering::SeqCst) {
            let _ignored = self.tx.send(WireEvent::Destroy);
        }
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
}

struct FakeHostClient {
    host: Arc<FakeHost>,
    device_id: String,
}

fn json_result(value: aiden_remote_host::HostResult<Value>) -> Result<Value, PeerTransportError> {
    value.map_err(peer_error_from_host)
}

#[async_trait]
impl PeerClient for FakeHostClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        if self.host.down.load(Ordering::SeqCst) {
            return Err(unavailable());
        }
        let method = input.method.as_deref().unwrap_or("GET").to_owned();
        let (caps, feats, custom) = {
            let mut st = self.host.state.lock().unwrap();
            st.calls.push(format!("{method} {}", input.path));
            (st.capabilities.clone(), st.features.clone(), st.custom_route.clone())
        };
        if input.path == "/server" {
            return Ok(json!({
                "protocolVersion": 1,
                "instanceId": self.host.id,
                "capabilities": caps,
                "features": feats,
            }));
        }
        if input.path == "/device/capabilities" {
            return Ok(json!({ "capabilities": caps }));
        }
        if let Some(route_fn) = custom
            && let Some(res) = route_fn(input.clone(), self.device_id.clone()).await
        {
            return res;
        }

        let url = url::Url::parse(&format!("https://host.invalid{}", input.path)).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
        })?;
        let path = url.path();
        let key = input.idempotency_key.clone().unwrap_or_default();
        let chats = &self.host.chats;

        if path == "/chats/chat-1/messages" && method == "GET" {
            // Projected now, answered after the gate: a read that crosses a reconnect.
            let before = url.query_pairs().find(|(k, _)| k == "before").map(|(_, v)| v.into_owned());
            let limit =
                url.query_pairs().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse::<u32>().ok()).unwrap_or(0);
            let window = chats.messages_window("chat-1", before.as_deref(), limit);
            let gate = self.host.state.lock().unwrap().window_gate.clone();
            if let Some(g) = gate {
                g.notified().await;
            }
            return json_result(window);
        }
        if path == "/chats/chat-1" && method == "PATCH" {
            let body = input.body.clone().unwrap_or(Value::Null);
            return json_result(chats.rename("chat-1", input.revision.as_deref().unwrap_or(""), &body));
        }
        if path == "/chats/chat-1" && method == "DELETE" {
            return chats
                .remove("chat-1", input.revision.as_deref().unwrap_or(""))
                .map(|()| Value::Null)
                .map_err(peer_error_from_host);
        }
        if path == "/chats/chat-1" && method == "GET" {
            return Ok(self.host.state.lock().unwrap().project_chat());
        }
        if path == "/chats/chat-1/read" && method == "POST" {
            self.host.state.lock().unwrap().reads.push(input.body.clone().unwrap_or(Value::Null));
            return Ok(Value::Null);
        }
        if path == "/chats/chat-1/turns" && method == "POST" {
            let text = input.body.as_ref().and_then(|b| b.get("text")).and_then(Value::as_str).unwrap_or("").to_owned();
            {
                let mut st = self.host.state.lock().unwrap();
                if st.unresolved_turns > 0 {
                    st.unresolved_turns -= 1;
                    return Err(peer_request_error(
                        409,
                        "idempotency_in_flight",
                        "This request's outcome is unknown.",
                        false,
                        None,
                    ));
                }
            }
            let scope = aiden_remote_host::operations::contract::OperationScope::new(
                &self.device_id,
                "POST /chats/{id}/turns",
                "chat-1",
                &key,
            );
            let host = Arc::clone(&self.host);
            let turn_text = text.clone();
            let receipt = self
                .host
                .idempotent(&scope, &json!({ "text": text }), async move {
                    let mut st = host.state.lock().unwrap();
                    st.turns.push(turn_text.clone());
                    let turn = st.turns.len();
                    let message = HostMsg {
                        id: format!("sent-{turn}"),
                        role: "user".into(),
                        content: turn_text,
                        created_at: 3_000 + turn as i64,
                        attachments: None,
                    };
                    st.messages.push(message.clone());
                    st.updated_at += 1;
                    let mut only = st.chat();
                    let last = only.get("messages").and_then(Value::as_array).and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
                    only.insert("messages", Value::Array(vec![last]));
                    drop(st);
                    let run_id = format!("run-turn-{turn}");
                    host.runs.begin(&run_id, "chat-1", HostRunOrigin::Remote);
                    if let Some(summary) = host.runs.summary(&run_id) {
                        host.feed.note_run(&summary, false);
                    }
                    let projected = aiden_remote_host::chats::project_chat(&only)
                        .map_err(aiden_remote_host::operations::contract::ActionError::Failed)?;
                    Ok(json!({
                        "turnId": format!("turn_{turn}"),
                        "streamId": format!("stream_{turn}"),
                        "status": "accepted",
                        "message": projected.get("messages").and_then(Value::as_array).and_then(|m| m.first()).cloned().unwrap_or(Value::Null),
                    }))
                })
                .await;
            let gate = self.host.state.lock().unwrap().turn_gate.clone();
            if let Some(g) = gate {
                g.notified().await;
            }
            let drop_ack = {
                let mut st = self.host.state.lock().unwrap();
                if st.drop_acks > 0 {
                    st.drop_acks -= 1;
                    true
                } else {
                    false
                }
            };
            if drop_ack {
                return Err(unavailable());
            }
            return receipt;
        }

        let access: aiden_remote_host::host_runs::RunChatAccess = Arc::new(|_| Box::pin(async { Ok(()) }));
        if let Some(rest) = path.strip_prefix("/runs/")
            && method == "POST"
        {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() == 2 && parts[1] == "cancel" {
                return self
                    .host
                    .service
                    .cancel(&self.device_id, parts[0], &key, access)
                    .await
                    .map_err(peer_error_from_host);
            }
            if parts.len() == 2 && parts[1] == "inputs" {
                let body = input.body.unwrap_or(Value::Null);
                return self
                    .host
                    .service
                    .submit_input(&self.device_id, parts[0], &body, &key, access)
                    .await
                    .map_err(peer_error_from_host);
            }
            if parts.len() == 4 && parts[1] == "approvals" && parts[3] == "respond" {
                let dev = self.host.run_device(&self.device_id);
                let body = input.body.unwrap_or(Value::Null);
                return self
                    .host
                    .service
                    .respond_approval(&dev, parts[0], parts[2], &body, &key, access, false)
                    .await
                    .map_err(peer_error_from_host);
            }
            if parts.len() == 4 && parts[1] == "questions" && parts[3] == "respond" {
                let body = input.body.unwrap_or(Value::Null);
                return self
                    .host
                    .service
                    .respond_question(&self.device_id, parts[0], parts[2], &body, &key, access)
                    .await
                    .map_err(peer_error_from_host);
            }
        }

        Err(peer_request_error(404, "run_gone", "Not found.", false, None))
    }

    async fn events(
        &self,
        input: PeerRequest,
        mut on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        if self.host.down.load(Ordering::SeqCst) {
            return Err(unavailable());
        }
        self.host.state.lock().unwrap().calls.push(format!("EVENTS {}", input.path));
        let cancel = input.signal.clone().unwrap_or_default();

        if input.path == "/host/events" {
            // The host's real feed writes to the response; frames reach this Mac once it opened.
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let wire = Arc::new(Wire { tx, destroyed: AtomicBool::new(false) });
            let device = self.host.feed_device(&self.device_id);
            let opened = tokio::select! {
                () = cancel.cancelled() => {
                    aiden_remote_host::host_feed::HostFeedSink::destroy(wire.as_ref());
                    return Err(unavailable());
                }
                opened = self.host.feed.open(
                    &device,
                    input.last_event_id.as_deref(),
                    wire.clone(),
                    Box::new(|| Ok(())),
                ) => opened,
            };
            opened.map_err(peer_error_from_host)?;
            if let Some(open) = input.on_open {
                open();
            }
            let mut reader = PeerEventFrames::new();
            loop {
                tokio::select! {
                    () = cancel.cancelled() => {
                        aiden_remote_host::host_feed::HostFeedSink::destroy(wire.as_ref());
                        return Err(unavailable());
                    }
                    event = rx.recv() => match event {
                        Some(WireEvent::Chunk(chunk)) => {
                            let _ignored = reader.push(chunk.as_bytes(), &mut |f| on_frame(f), &mut || {});
                        }
                        Some(WireEvent::End) => {
                            return Ok(aiden_peer::PeerStreamEnd { reason: aiden_peer::PeerStreamEndReason::Eof });
                        }
                        Some(WireEvent::Destroy) | None => return Err(unavailable()),
                    },
                }
            }
        }

        let dev = self.host.run_device(&self.device_id);
        let run_id = if let Some(rest) = input.path.strip_prefix("/runs/").and_then(|s| s.strip_suffix("/events")) {
            rest.to_owned()
        } else if let Some(chat_id) =
            input.path.strip_prefix("/chats/").and_then(|s| s.strip_suffix("/runs/current/events"))
        {
            self.host.service.current_run_id(chat_id).map_err(peer_error_from_host)?
        } else {
            return Err(peer_request_error(404, "run_gone", "Not found.", false, None));
        };
        let after = input.last_event_id.as_deref().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let mut cursor = self
            .host
            .service
            .open_run_events(&dev, &run_id, after, None, input.run_checkpoint)
            .map_err(peer_error_from_host)?;
        if let Some(open) = input.on_open {
            open();
        }
        let mut reader = PeerEventFrames::new();
        loop {
            match cursor.pull() {
                RunPull::Frames(frames) => {
                    for f in frames {
                        let _ignored = reader.push(f.as_bytes(), &mut |frame| on_frame(frame), &mut || {});
                    }
                }
                RunPull::End => return Ok(aiden_peer::PeerStreamEnd { reason: aiden_peer::PeerStreamEndReason::Eof }),
                RunPull::Abort => {
                    return Err(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ));
                }
                RunPull::Wait => {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
                        }
                        ok = cursor.changed() => {
                            if !ok || self.host.down.load(Ordering::SeqCst) {
                                return Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
                            }
                        }
                    }
                }
            }
        }
    }
}

struct TimerEntry {
    due: i64,
    cb: Box<dyn FnOnce() + Send + 'static>,
}

pub struct FakeTimers {
    pub now: AtomicI64,
    next_id: AtomicU64,
    entries: Mutex<BTreeMap<u64, TimerEntry>>,
}

impl FakeTimers {
    pub fn new(start: i64) -> Arc<Self> {
        Arc::new(Self { now: AtomicI64::new(start), next_id: AtomicU64::new(1), entries: Mutex::new(BTreeMap::new()) })
    }

    pub fn advance(&self, ms: i64) {
        let target = self.now.load(Ordering::SeqCst) + ms;
        loop {
            let next = {
                let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
                let due =
                    map.iter().filter(|(_, e)| e.due <= target).min_by_key(|(id, e)| (e.due, **id)).map(|(id, _)| *id);
                due.and_then(|id| map.remove(&id))
            };
            let Some(entry) = next else { break };
            self.now.store(entry.due, Ordering::SeqCst);
            (entry.cb)();
        }
        self.now.store(target, Ordering::SeqCst);
    }
}

impl PeerRunTimers for FakeTimers {
    fn set(&self, cb: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let due = self.now.load(Ordering::SeqCst) + ms as i64;
        self.entries.lock().unwrap().insert(id, TimerEntry { due, cb });
        id
    }

    fn clear(&self, handle: u64) {
        self.entries.lock().unwrap().remove(&handle);
    }
}

struct MemHostStorage {
    saved: Mutex<Vec<StoredPeerHost>>,
}

#[async_trait]
impl PeerHostStorage for MemHostStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.saved.lock().unwrap().clone())
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.saved.lock().unwrap() = hosts;
        Ok(())
    }
}

struct FakeOwner {
    key: String,
}

impl PeerDocumentOwner for FakeOwner {
    fn key(&self) -> &str {
        &self.key
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        Box::new(|| {})
    }
}

pub struct IpcTransport {
    handlers: Arc<PeerHostLiveHandlers>,
    owner: Arc<dyn PeerDocumentOwner>,
    frame_listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>)>>>,
    state_listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerHostStatus) + Send + Sync>)>>>,
    next_id: AtomicU64,
}

#[async_trait]
impl PeerHostTransport for IpcTransport {
    async fn call(&self, host_id: &str, operation: Value, saved_intent: bool) -> PeerOperationOutcome {
        self.handlers.peer_call(Some(&self.owner), host_id, &operation, saved_intent).await.unwrap()
    }

    async fn run_subscribe(&self, host_id: &str, target: PeerRunTarget) -> Result<PeerRunSubscription, String> {
        let target_val = match target {
            PeerRunTarget::Run { run_id } => json!({ "runId": run_id }),
            PeerRunTarget::Chat { chat_id } => json!({ "chatId": chat_id }),
        };
        self.handlers.peer_run_subscribe(Some(&self.owner), host_id, &target_val, Some(0)).await
    }

    async fn run_unsubscribe(&self, subscription_id: &str) -> Result<bool, String> {
        self.handlers.peer_run_unsubscribe(Some(&self.owner), subscription_id)
    }

    fn on_run_frame(&self, listener: Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.frame_listeners.lock().unwrap().push((id, listener));
        let map = self.frame_listeners.clone();
        Box::new(move || {
            map.lock().unwrap().retain(|(i, _)| *i != id);
        })
    }

    async fn statuses(&self) -> Result<Vec<PeerHostStatus>, String> {
        self.handlers.peer_host_statuses(Some(&self.owner)).await
    }

    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.state_listeners.lock().unwrap().push((id, listener));
        let map = self.state_listeners.clone();
        Box::new(move || {
            map.lock().unwrap().retain(|(i, _)| *i != id);
        })
    }
}

pub struct RendererIpc {
    pub frame_listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>)>>>,
    pub state_listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerHostStatus) + Send + Sync>)>>>,
    pub delivered: Arc<Mutex<Vec<Value>>>,
}

impl RendererIpc {
    pub fn new() -> Self {
        Self {
            frame_listeners: Arc::new(Mutex::new(Vec::new())),
            state_listeners: Arc::new(Mutex::new(Vec::new())),
            delivered: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn broadcast_fn(&self) -> aiden_peer::PeerBroadcastFn {
        let frames = self.frame_listeners.clone();
        let states = self.state_listeners.clone();
        let delivered = self.delivered.clone();
        Arc::new(move |channel: &str, payload: Value| {
            delivered.lock().unwrap().push(payload.clone());
            let encoded = aiden_json::to_string(&payload);
            if channel == PEER_RUN_FRAME_CHANNEL
                && let Ok(msg) = serde_json::from_str::<PeerRunFrameMessage>(&encoded)
            {
                let listeners: Vec<_> = frames.lock().unwrap().iter().map(|(_, f)| Arc::clone(f)).collect();
                tokio::spawn(async move {
                    for l in listeners {
                        l(msg.clone());
                    }
                });
            }
            if channel == PEER_HOST_STATE_CHANNEL
                && let Ok(st) = serde_json::from_str::<PeerHostStatus>(&encoded)
            {
                let listeners: Vec<_> = states.lock().unwrap().iter().map(|(_, f)| Arc::clone(f)).collect();
                tokio::spawn(async move {
                    for l in listeners {
                        l(st.clone());
                    }
                });
            }
        })
    }

    pub fn attach(&self, manager: PeerHostManager) -> Arc<IpcTransport> {
        let handlers = Arc::new(PeerHostLiveHandlers::new(Arc::new(move || manager.clone()), None));
        let owner: Arc<dyn PeerDocumentOwner> = Arc::new(FakeOwner { key: "window-1".into() });
        Arc::new(IpcTransport {
            handlers,
            owner,
            frame_listeners: self.frame_listeners.clone(),
            state_listeners: self.state_listeners.clone(),
            next_id: AtomicU64::new(1),
        })
    }
}

pub struct SetupHarness {
    pub timers: Arc<FakeTimers>,
    pub manager: PeerHostManager,
    pub view: PeerHostView,
    pub transport: Arc<IpcTransport>,
    pub adapter_registry: Arc<LiveRemoteAdapterRegistry>,
    pub adapter: Arc<RemoteHostAdapter>,
    pub session: Arc<RemoteChatSession>,
    pub delivered: Arc<Mutex<Vec<Value>>>,
    host: Arc<FakeHost>,
    extras: Mutex<Vec<Arc<RemoteHostAdapter>>>,
    closed: AtomicUsize,
}

impl SetupHarness {
    pub async fn open(&self) {
        self.session.start();
        settle().await;
        self.session.idle().await;
    }

    pub fn transcript(&self) -> (aiden_peer::hosts::remote_chat_session::RemoteChatSnapshot, RemoteRunTranscript) {
        let snap = self.session.get_snapshot();
        let row = remote_run_transcript(&snap.run, &snap.transcript.messages);
        (snap, row)
    }

    pub async fn adapter_for(&self) -> Arc<RemoteHostAdapter> {
        let next = RemoteHostAdapter::new(&self.view, self.transport.clone(), Some(self.adapter_registry.clone()));
        self.extras.lock().unwrap().push(next.clone());
        next.ready().await;
        next
    }

    pub async fn open_another(&self) -> (Arc<RemoteHostAdapter>, Arc<RemoteChatSession>) {
        let other = RemoteHostAdapter::new(&self.view, self.transport.clone(), Some(self.adapter_registry.clone()));
        other.ready().await;
        let sess = RemoteChatSession::new(RemoteChatSessionOptions {
            adapter: other.clone(),
            chat_id: "chat-1".into(),
            cache: None,
            frame: None,
        });
        sess.start();
        settle().await;
        sess.idle().await;
        (other, sess)
    }

    pub fn close(&self) {
        if self.closed.swap(1, Ordering::SeqCst) != 0 {
            return;
        }
        self.session.dispose();
        self.adapter.dispose();
        for a in self.extras.lock().unwrap().drain(..) {
            a.dispose();
        }
        self.manager.close();
        self.host.close();
    }
}

pub async fn setup(host: Arc<FakeHost>, device_id: &str, frame: Option<FrameScheduler>) -> SetupHarness {
    let timers = FakeTimers::new(1_000_000);
    let (caps, feats) = {
        let st = host.state.lock().unwrap();
        (st.capabilities.clone(), st.features.clone())
    };
    let spki = format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([7u8; 32]));
    let saved = vec![StoredPeerHost {
        id: host.id.clone(),
        name: "Studio".into(),
        endpoint: ENDPOINT.into(),
        server_spki_sha256: spki,
        ca_certificate_der_base64: None,
        device_id: format!("device_{}", host.id),
        credential: CREDENTIAL.into(),
        enabled: true,
        capabilities: caps,
        features: feats,
        routes: None,
        suppressed_routes: None,
    }];
    let host_c = host.clone();
    let dev_c = device_id.to_owned();
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemHostStorage { saved: Mutex::new(saved) }),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("self".to_owned()) })),
        device_name: "Desktop".into(),
        client_version: "1".into(),
        platform: PeerPlatform::Mac,
        now: None,
        client: Some(Arc::new(move |_| host_c.client(&dev_c))),
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }));

    let ipc = RendererIpc::new();
    let timers_c = timers.clone();
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: registry.clone(),
        broadcast: ipc.broadcast_fn(),
        now: Some(Arc::new(move || timers_c.now.load(Ordering::SeqCst))),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(timers.clone()),
    });
    let transport = ipc.attach(manager.clone());
    manager.when_ready().await;
    settle().await;
    let views = registry.list().await.unwrap();
    let view = views.into_iter().next().unwrap();
    let adapter_registry = LiveRemoteAdapterRegistry::new();
    let adapter = RemoteHostAdapter::new(&view, transport.clone(), Some(adapter_registry.clone()));
    adapter.ready().await;
    let session = RemoteChatSession::new(RemoteChatSessionOptions {
        adapter: adapter.clone(),
        chat_id: "chat-1".into(),
        cache: None,
        frame,
    });
    SetupHarness {
        timers,
        manager,
        view,
        transport,
        adapter_registry,
        adapter,
        session,
        delivered: ipc.delivered,
        host,
        extras: Mutex::new(Vec::new()),
        closed: AtomicUsize::new(0),
    }
}
