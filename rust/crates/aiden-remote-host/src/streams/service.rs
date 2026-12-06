//! `AidenRemoteStreamService`: per-device run streams, their approvals, replay cursors and the
//! durable journal.

use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_generation_core::contracts::GenerationEvent;
use aiden_json::{Object, Value};
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_proto::{Capability, ErrorCode};
use indexmap::IndexMap;
use tokio::sync::watch;

use super::journal::{
    JournalWrite, MAX_EVENTS_PER_STREAM, MAX_SNAPSHOT_BYTES, MAX_STREAM_EVENT_BYTES, MAX_STREAMS, parse_snapshot,
    snapshot_value, stream_value, turn_entry,
};
use super::project::{
    MAX_COALESCED_DELTA_EVENT_BYTES, RunContentProjection, RunProjectionContext, RunProjectionState, StreamState,
    bounded_text, is_coalescible_delta, merge_delta_payload, notification_of, project_run_content_notification,
};
use crate::error::{HostError, HostResult, ServiceError};
use crate::operations::{ActionError, DurableOwner, IdempotencyLedger, LedgerError, OperationScope, execute_durable};
use crate::util::{BoxFut, b64url, sha256};

/// `TERMINAL_RETENTION_MS`.
pub const TERMINAL_RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
/// `DEFAULT_PERSIST_COALESCE_MS`.
pub const DEFAULT_PERSIST_COALESCE_MS: i64 = 1_000;
/// `APPROVAL_LIFETIME_MS`.
pub const APPROVAL_LIFETIME_MS: i64 = 5 * 60 * 1_000;
/// `CHAT_AUDIENCE_PROMPT_LIFETIME_MS`: prompts raised for the in-chat audience.
pub const CHAT_AUDIENCE_PROMPT_LIFETIME_MS: i64 = 30 * 60 * 1_000;
/// `ASSISTANT_AUTOMATION_TOOL_NAME`.
pub const SCHEDULE_TOOL_NAME: &str = "schedule_task";
/// `ASSISTANT_AUTOMATION_EDIT_TOOL_NAME`.
pub const SCHEDULE_EDIT_TOOL_NAME: &str = "edit_automation";
const IMMEDIATE: [&str; 6] =
    ["approval_required", "question_required", "cancelled", "snapshot", "tool_started", "tool_finished"];

/// Persists one journal write (archive first, then live).
pub type PersistJournal = Arc<dyn Fn(JournalWrite) -> BoxFut<'static, HostResult<()>> + Send + Sync>;
/// `cancel(streamId, ownerDocumentId)`.
pub type CancelRun = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;
/// `approve(approvalId, decision, ownerDocumentId, scope?)`.
pub type ApproveRun = Arc<dyn Fn(&str, ApprovalDecision, &str, Option<ApprovalScope>) -> bool + Send + Sync>;
/// `notifyChatChanged` / `notifyApprovalChanged`.
pub type Notify = Arc<dyn Fn(&str) + Send + Sync>;
/// Replaces the host's `canAllow` rule for a published approval: `(toolName,
/// claimsStructuredDetails) -> canAllow`. Only router contract tests set it, mirroring TS's fake
/// stream service (`approvalCanAllow`); production keeps the TS rule.
pub type ApprovalCanAllow = Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

/// Stream service options.
#[derive(Clone)]
pub struct StreamOptions {
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Stops a run.
    pub cancel: CancelRun,
    /// Resolves an approval in the run.
    pub approve: ApproveRun,
    /// Restored snapshot.
    pub snapshot: Option<Value>,
    /// Journal writer.
    pub persist: Option<PersistJournal>,
    /// Coalescing window for non-boundary events.
    pub persist_coalesce_ms: i64,
    /// Idempotency for cancel and approval responses.
    pub idempotency: Option<DurableOwner>,
    /// Chat changed.
    pub notify_chat_changed: Option<Notify>,
    /// Approval set changed.
    pub notify_approval_changed: Option<Notify>,
    /// `chat:…` audiences whose prompts live 30 minutes (`isChatAudience`).
    pub is_chat_audience: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Override for a device approval's lifetime (`None` uses `APPROVAL_LIFETIME_MS`); only router
    /// contract tests set it, to reproduce TS's fake `expiresAt`. Chat audiences keep 30 minutes.
    pub approval_lifetime_ms: Option<i64>,
    /// Override for approval `canAllow` policy (`None` uses the host rule).
    pub approval_can_allow: Option<ApprovalCanAllow>,
}

impl StreamOptions {
    /// Options with no persistence, no chat audiences, and a fresh in-memory ledger.
    pub fn new(now: Arc<dyn Fn() -> i64 + Send + Sync>, cancel: CancelRun, approve: ApproveRun) -> Self {
        Self {
            now,
            cancel,
            approve,
            snapshot: None,
            persist: None,
            persist_coalesce_ms: DEFAULT_PERSIST_COALESCE_MS,
            idempotency: None,
            notify_chat_changed: None,
            notify_approval_changed: None,
            is_chat_audience: Arc::new(|device_id: &str| device_id.starts_with("chat:")),
            approval_lifetime_ms: None,
            approval_can_allow: None,
        }
    }
}

#[derive(Debug, Clone)]
struct Event {
    sequence: u64,
    timestamp: String,
    event_type: String,
    terminal: bool,
    payload: Object,
    bytes: usize,
}

impl Event {
    fn to_value(&self, stream_id: &str) -> Value {
        let mut o = Object::new();
        o.insert("protocolVersion", 1.into());
        o.insert("streamId", stream_id.into());
        o.insert("sequence", Value::from(self.sequence as f64));
        o.insert("timestamp", self.timestamp.as_str().into());
        o.insert("type", self.event_type.as_str().into());
        o.insert("terminal", self.terminal.into());
        o.insert("payload", Value::Object(self.payload.clone()));
        Value::Object(o)
    }

    fn sized(mut self, stream_id: &str) -> Self {
        self.bytes = aiden_json::to_string(&self.to_value(stream_id)).len();
        self
    }

    fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            sequence: value.get("sequence")?.as_f64()? as u64,
            timestamp: value.get("timestamp")?.as_str()?.to_owned(),
            event_type: value.get("type")?.as_str()?.to_owned(),
            terminal: value.get("terminal")?.as_bool()?,
            payload: value.get("payload")?.as_object()?.clone(),
            bytes: aiden_json::to_string(value).len(),
        })
    }
}

struct Stream {
    stream_id: String,
    chat_id: String,
    turn_id: String,
    device_id: String,
    document_id: String,
    state: StreamState,
    updated_at: i64,
    events: std::collections::VecDeque<Event>,
    event_bytes: usize,
    cancel_requested: bool,
    cancellation_source: &'static str,
    projection: RunProjectionState,
    open_delta: Option<(u64, i64)>,
    invalidated: bool,
    revoked: bool,
    replay_subscribers: usize,
    evict_after_delivery: bool,
    version: watch::Sender<u64>,
}

impl Stream {
    fn last_sequence(&self) -> u64 {
        self.events.back().map_or(0, |e| e.sequence)
    }

    fn status(&self) -> StreamStatus {
        StreamStatus {
            stream_id: self.stream_id.clone(),
            chat_id: self.chat_id.clone(),
            turn_id: self.turn_id.clone(),
            state: self.state,
            last_sequence: self.last_sequence(),
            updated_at: iso(self.updated_at),
        }
    }
}

#[derive(Clone)]
struct Approval {
    stream_id: String,
    device_id: String,
    owner_document_id: String,
    chat_id: String,
    summary: String,
    tool_call_id: String,
    tool_name: String,
    can_allow: bool,
    scopes: Option<Vec<ApprovalScope>>,
    expires_at: i64,
}

#[derive(Default)]
struct State {
    streams: IndexMap<String, Stream>,
    turn_index: IndexMap<String, (String, String)>,
    approvals: IndexMap<String, Approval>,
    persist_dirty: bool,
    persist_running: bool,
    persist_timer: bool,
    archive_key: Option<String>,
    persistence_error: Option<HostError>,
}

struct Shared {
    state: Mutex<State>,
    options: StreamOptions,
    durable: DurableOwner,
    idle: watch::Sender<u64>,
}

/// `AidenRemoteStreamStatus`.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamStatus {
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Turn id.
    pub turn_id: String,
    /// State.
    pub state: StreamState,
    /// Last journal sequence.
    pub last_sequence: u64,
    /// ISO time.
    pub updated_at: String,
}

impl StreamStatus {
    /// The wire object (`streamStatus` contract section order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("streamId", self.stream_id.as_str().into());
        o.insert("chatId", self.chat_id.as_str().into());
        o.insert("turnId", self.turn_id.as_str().into());
        o.insert("state", self.state.as_str().into());
        o.insert("lastSequence", Value::from(self.last_sequence as f64));
        o.insert("updatedAt", self.updated_at.as_str().into());
        Value::Object(o)
    }

    fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            stream_id: value.get("streamId")?.as_str()?.to_owned(),
            chat_id: value.get("chatId")?.as_str()?.to_owned(),
            turn_id: value.get("turnId")?.as_str()?.to_owned(),
            state: StreamState::parse(value.get("state")?.as_str()?)?,
            last_sequence: value.get("lastSequence")?.as_f64()? as u64,
            updated_at: value.get("updatedAt")?.as_str()?.to_owned(),
        })
    }
}

/// `AidenRemotePendingApproval` (phone projection: no host-only details).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// Approval id.
    pub approval_id: String,
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Summary.
    pub summary: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// ISO expiry.
    pub expires_at: String,
    /// Whether the phone may allow.
    pub can_allow: bool,
    /// Rememberable scopes (only when allowable).
    pub scopes: Option<Vec<ApprovalScope>>,
}

fn scope_str(scope: ApprovalScope) -> &'static str {
    match scope {
        ApprovalScope::Once => "once",
        ApprovalScope::Chat => "chat",
        ApprovalScope::Always => "always",
    }
}

fn decision_str(decision: ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Allow => "allow",
        ApprovalDecision::Deny => "deny",
    }
}

impl PendingApproval {
    /// The wire object (`streamApproval.approval` order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("approvalId", self.approval_id.as_str().into());
        o.insert("streamId", self.stream_id.as_str().into());
        o.insert("chatId", self.chat_id.as_str().into());
        o.insert("summary", self.summary.as_str().into());
        o.insert("toolCallId", self.tool_call_id.as_str().into());
        o.insert("toolName", self.tool_name.as_str().into());
        o.insert("expiresAt", self.expires_at.as_str().into());
        o.insert("canAllow", self.can_allow.into());
        if let Some(scopes) = self.scopes.as_ref().filter(|s| !s.is_empty()) {
            o.insert("scopes", Value::Array(scopes.iter().map(|s| Value::from(scope_str(*s))).collect()));
        }
        Value::Object(o)
    }
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap_or_default()
}

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn not_found() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden stream is unavailable.", 404)
}

fn approval_expired() -> HostError {
    HostError::service(ErrorCode::ApprovalExpired, "This approval is no longer available.", 409)
}

/// `offeredScopes(value)`: canonical `once, …` only when something broader than once is offered.
fn offered_scopes(value: Option<&Value>) -> Option<Vec<ApprovalScope>> {
    let values = value?.as_array()?;
    let has = |name: &str| values.iter().any(|v| v.as_str() == Some(name));
    let mut scopes = Vec::new();
    if has("chat") {
        scopes.push(ApprovalScope::Chat);
    }
    if has("always") {
        scopes.push(ApprovalScope::Always);
    }
    if scopes.is_empty() {
        return None;
    }
    scopes.insert(0, ApprovalScope::Once);
    Some(scopes)
}

/// `remoteDeviceDocumentPrefix(deviceId) + identityDigest(streamId)`.
pub fn remote_owner_document_id(device_id: &str, stream_id: &str) -> String {
    format!("remote:{}:{}", b64url(&sha256(device_id.as_bytes())), b64url(&sha256(stream_id.as_bytes())))
}

/// `RemoteChatGenerationOwnerController`: the run's handle into its stream.
#[derive(Clone)]
pub struct StreamOwner {
    shared: Weak<Shared>,
    stream_id: String,
    /// The owner's document id.
    pub document_id: String,
}

impl StreamOwner {
    /// `owner.send(channel, payload)`.
    pub fn send(&self, channel: &str, payload: &Value) -> HostResult<()> {
        let shared = self.shared.upgrade().ok_or_else(inactive)?;
        let empty = Object::new();
        let payload = payload.as_object().unwrap_or(&empty);
        Shared::project_notification(&shared, &self.stream_id, &self.document_id, channel, payload)
    }

    /// Publishes a generation event to the stream.
    pub fn publish(&self, event: &GenerationEvent) -> HostResult<()> {
        match notification_of(event) {
            Some((channel, payload)) => self.send(channel, &Value::Object(payload)),
            None => Ok(()),
        }
    }

    /// `owner.isDestroyed()`.
    pub fn is_invalidated(&self) -> bool {
        let Some(shared) = self.shared.upgrade() else { return true };
        let state = lock(&shared);
        state.streams.get(&self.stream_id).is_none_or(|s| s.invalidated || s.document_id != self.document_id)
    }
}

fn inactive() -> HostError {
    HostError::msg("The remote generation owner is no longer active.")
}

/// One pull from an event cursor.
#[derive(Debug, Clone, PartialEq)]
pub enum Pull {
    /// SSE frames to write.
    Frames(Vec<String>),
    /// Nothing new; wait for [`EventCursor::changed`].
    Wait,
    /// The stream is terminal and fully delivered.
    End,
    /// The cursor fell behind retained history; close the connection.
    Abort,
}

/// `openEvents`: a replay cursor over one stream.
pub struct EventCursor {
    shared: Arc<Shared>,
    stream_id: String,
    cursor: u64,
    needs_gap: bool,
    snapshot_reasons: bool,
    version: watch::Receiver<u64>,
    closed: bool,
}

fn sse_frame(event: &Value) -> String {
    let sequence = event.get("sequence").and_then(Value::as_f64).unwrap_or_default();
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        aiden_json::js_number_to_string(sequence),
        event_type,
        aiden_json::to_string(event)
    )
}

impl EventCursor {
    /// Next frames.
    pub fn pull(&mut self) -> Pull {
        let mut state = lock(&self.shared);
        let Some(stream) = state.streams.get_mut(&self.stream_id) else { return Pull::Abort };
        if stream.revoked {
            return Pull::Abort;
        }
        let first = stream.events.front().map_or(1, |e| e.sequence);
        if self.needs_gap {
            self.needs_gap = false;
            let sequence = first - 1;
            self.cursor = sequence;
            let mut payload = Object::new();
            payload.insert("chatId", stream.chat_id.as_str().into());
            payload.insert("turnId", stream.turn_id.as_str().into());
            if self.snapshot_reasons {
                payload.insert("reason", "gap".into());
            }
            payload.insert("nextSequence", Value::from(first as f64));
            let gap = Event {
                sequence,
                timestamp: iso(stream.updated_at),
                event_type: "snapshot".into(),
                terminal: false,
                payload,
                bytes: 0,
            };
            return Pull::Frames(vec![sse_frame(&gap.to_value(&stream.stream_id))]);
        }
        if self.cursor + 1 < first {
            return Pull::Abort;
        }
        let index = usize::try_from(self.cursor + 1 - first).unwrap_or(usize::MAX);
        let Some(event) = stream.events.get(index) else {
            return if stream.state.is_terminal() { Pull::End } else { Pull::Wait };
        };
        self.cursor = event.sequence;
        if stream.open_delta.is_some_and(|(seq, _)| seq == event.sequence) {
            stream.open_delta = None;
        }
        let mut value = event.to_value(&stream.stream_id);
        if event.event_type == "snapshot"
            && !self.snapshot_reasons
            && let Some(payload) =
                value.as_object_mut().and_then(|o| o.get_mut("payload")).and_then(Value::as_object_mut)
        {
            payload.remove("reason");
        }
        Pull::Frames(vec![sse_frame(&value)])
    }

    /// Waits for new events (or stream removal).
    pub async fn changed(&mut self) -> bool {
        self.version.changed().await.is_ok()
    }

    /// Closes the cursor; `finished` evicts an over-budget stream after delivery.
    pub fn close(&mut self, finished: bool) {
        if self.closed {
            return;
        }
        self.closed = true;
        let mut persist = false;
        {
            let mut state = lock(&self.shared);
            if let Some(stream) = state.streams.get_mut(&self.stream_id) {
                stream.replay_subscribers = stream.replay_subscribers.saturating_sub(1);
                if finished && stream.evict_after_delivery && stream.replay_subscribers == 0 {
                    state.streams.shift_remove(&self.stream_id);
                    persist = true;
                }
            }
        }
        if persist {
            Shared::persist(&self.shared);
        }
    }
}

impl Drop for EventCursor {
    fn drop(&mut self) {
        self.close(false);
    }
}

/// The stream service.
#[derive(Clone)]
pub struct StreamService {
    shared: Arc<Shared>,
}

fn status_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(code) | LedgerError::Replayed(code) => HostError::Service(ServiceError::new(
            code.error_code(),
            "This stream request cannot be safely repeated.",
            if code == crate::operations::ContractCode::IdempotencyCapacity { 429 } else { 409 },
        )),
    }
}

/// `^[\x21-\x7e]{16,128}$`.
pub fn is_idempotency_key(key: &str) -> bool {
    (16..=128).contains(&key.len()) && key.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

impl StreamService {
    /// `new AidenRemoteStreamService(options)`.
    pub fn new(options: StreamOptions) -> HostResult<Self> {
        let durable = options.idempotency.clone().unwrap_or_else(|| {
            let now = Arc::clone(&options.now);
            let counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let ids =
                Arc::new(move || format!("op_stream_{}", counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
            let ledger = IdempotencyLedger::new(None, crate::operations::LedgerOptions::new(now, ids))
                .unwrap_or_else(|_| unreachable_ledger());
            DurableOwner::new(
                ledger,
                None,
                "Aiden could not prepare this stream request.",
                "The stream request outcome is unknown.",
            )
        });
        let shared =
            Arc::new(Shared { state: Mutex::new(State::default()), options, durable, idle: watch::channel(0).0 });
        if let Some(snapshot) = shared.options.snapshot.clone() {
            Shared::restore(&shared, &snapshot)?;
        }
        Ok(Self { shared })
    }

    /// `create(deviceId, streamId, chatId, turnId)`.
    pub fn create(&self, device_id: &str, stream_id: &str, chat_id: &str, turn_id: &str) -> HostResult<StreamOwner> {
        Shared::prune(&self.shared);
        let document_id = remote_owner_document_id(device_id, stream_id);
        {
            let mut state = lock(&self.shared);
            if state.streams.contains_key(stream_id) {
                return Err(HostError::service(ErrorCode::AlreadyExists, "That stream already exists.", 409));
            }
            if state.streams.len() >= MAX_STREAMS {
                return Err(ServiceError::new(ErrorCode::RateLimited, "Too many remote streams are retained.", 429)
                    .retryable()
                    .into());
            }
            let now = (self.shared.options.now)();
            state.streams.insert(
                stream_id.to_owned(),
                Stream {
                    stream_id: stream_id.into(),
                    chat_id: chat_id.into(),
                    turn_id: turn_id.into(),
                    device_id: device_id.into(),
                    document_id: document_id.clone(),
                    state: StreamState::Queued,
                    updated_at: now,
                    events: std::collections::VecDeque::new(),
                    event_bytes: 0,
                    cancel_requested: false,
                    cancellation_source: "device",
                    projection: RunProjectionState::default(),
                    open_delta: None,
                    invalidated: false,
                    revoked: false,
                    replay_subscribers: 0,
                    evict_after_delivery: false,
                    version: watch::channel(0).0,
                },
            );
            index_turn(&mut state, stream_id, chat_id, turn_id);
        }
        Shared::append(&self.shared, stream_id, "status", obj_state("queued"), false, Some(StreamState::Queued));
        Ok(StreamOwner { shared: Arc::downgrade(&self.shared), stream_id: stream_id.into(), document_id })
    }

    fn require(&self, device_id: &str, stream_id: &str) -> HostResult<()> {
        Shared::prune(&self.shared);
        let state = lock(&self.shared);
        match state.streams.get(stream_id) {
            Some(stream) if stream.device_id == device_id => Ok(()),
            _ => Err(not_found()),
        }
    }

    /// `markRunning`.
    pub fn mark_running(&self, device_id: &str, stream_id: &str) -> HostResult<()> {
        self.require(device_id, stream_id)?;
        let cancel = {
            let state = lock(&self.shared);
            state
                .streams
                .get(stream_id)
                .and_then(|s| (s.cancel_requested && !s.state.is_terminal()).then(|| s.document_id.clone()))
        };
        if let Some(document_id) = cancel {
            (self.shared.options.cancel)(stream_id, &document_id);
            return Ok(());
        }
        Shared::append(&self.shared, stream_id, "status", obj_state("running"), false, Some(StreamState::Running));
        Ok(())
    }

    /// `markStartError`.
    pub fn mark_start_error(&self, device_id: &str, stream_id: &str) -> HostResult<()> {
        self.require(device_id, stream_id)?;
        let source = {
            let state = lock(&self.shared);
            state.streams.get(stream_id).and_then(|s| s.cancel_requested.then_some(s.cancellation_source))
        };
        if let Some(source) = source {
            let mut payload = Object::new();
            payload.insert("source", source.into());
            Shared::append(&self.shared, stream_id, "cancelled", payload, true, Some(StreamState::Cancelled));
            return Ok(());
        }
        let mut payload = Object::new();
        payload.insert("code", "internal_error".into());
        payload.insert("message", "Aiden could not start this response.".into());
        Shared::append(&self.shared, stream_id, "error", payload, true, Some(StreamState::Error));
        Ok(())
    }

    /// `turnIdFor(chatId, streamId)`.
    pub fn turn_id_for(&self, chat_id: &str, stream_id: &str) -> Option<String> {
        let state = lock(&self.shared);
        if let Some(stream) = state.streams.get(stream_id) {
            return (stream.chat_id == chat_id).then(|| stream.turn_id.clone());
        }
        state.turn_index.get(stream_id).and_then(|(chat, turn)| (chat == chat_id).then(|| turn.clone()))
    }

    /// `status(deviceId, streamId)`.
    pub fn status(&self, device_id: &str, stream_id: &str) -> HostResult<StreamStatus> {
        self.require(device_id, stream_id)?;
        lock(&self.shared).streams.get(stream_id).map(Stream::status).ok_or_else(not_found)
    }

    /// `streamChatId`.
    pub fn stream_chat_id(&self, device_id: &str, stream_id: &str) -> HostResult<String> {
        Ok(self.status(device_id, stream_id)?.chat_id)
    }

    /// `pendingApproval(deviceId, streamId)` projected for phones.
    pub fn pending_approval(&self, device_id: &str, stream_id: &str) -> HostResult<Option<PendingApproval>> {
        self.require(device_id, stream_id)?;
        Ok(pending_for_stream(&lock(&self.shared), stream_id))
    }

    /// `GET /streams/{id}/approval`: `{ approval }`.
    pub fn approval_view(&self, device_id: &str, stream_id: &str) -> HostResult<Value> {
        let approval = self.pending_approval(device_id, stream_id)?;
        let mut o = Object::new();
        o.insert("approval", approval.map_or(Value::Null, |a| a.to_value()));
        Ok(Value::Object(o))
    }

    /// `approvalChatId(deviceId, approvalId)`.
    pub fn approval_chat_id(&self, device_id: &str, approval_id: &str) -> HostResult<String> {
        Shared::prune(&self.shared);
        let now = (self.shared.options.now)();
        let state = lock(&self.shared);
        match state.approvals.get(approval_id) {
            Some(a) if a.device_id == device_id && a.expires_at > now => Ok(a.chat_id.clone()),
            _ => Err(approval_expired()),
        }
    }

    /// `approvalRequiredCapability(deviceId, approvalId)`: schedule tools need `schedule:write`.
    pub fn approval_required_capability(&self, device_id: &str, approval_id: &str) -> HostResult<Option<Capability>> {
        Shared::prune(&self.shared);
        let now = (self.shared.options.now)();
        let state = lock(&self.shared);
        match state.approvals.get(approval_id) {
            Some(a) if a.device_id == device_id && a.expires_at > now => Ok((a.tool_name == SCHEDULE_TOOL_NAME
                || a.tool_name == SCHEDULE_EDIT_TOOL_NAME)
                .then_some(Capability::ScheduleWrite)),
            _ => Err(approval_expired()),
        }
    }

    /// `pendingApprovalForChat(chatId)`: the first live stream's approval in the chat.
    pub fn pending_approval_for_chat(&self, chat_id: &str) -> Option<PendingApproval> {
        Shared::prune(&self.shared);
        let state = lock(&self.shared);
        state
            .streams
            .values()
            .filter(|s| s.chat_id == chat_id && !s.state.is_terminal())
            .find_map(|s| pending_for_stream(&state, &s.stream_id))
    }

    /// `respondApprovalFromHost(chatId, approvalId, decision, scope?)`: a deny never widens and an
    /// unoffered scope degrades to once.
    pub fn respond_approval_from_host(
        &self,
        chat_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        scope: Option<ApprovalScope>,
    ) -> bool {
        Shared::prune(&self.shared);
        let now = (self.shared.options.now)();
        let live =
            lock(&self.shared).approvals.get(approval_id).is_some_and(|a| a.chat_id == chat_id && a.expires_at > now);
        live && Shared::resolve_approval(&self.shared, approval_id, decision, scope)
    }

    /// `cancel(deviceId, streamId, key)`.
    pub async fn cancel(&self, device_id: &str, stream_id: &str, key: &str) -> HostResult<StreamStatus> {
        if !is_idempotency_key(key) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let scope = OperationScope::new(device_id, "POST /streams/{id}/cancel", stream_id, key);
        let input = aiden_json::json!({ "streamId": stream_id });
        let shared = Arc::clone(&self.shared);
        let this = self.clone();
        let result = execute_durable(&self.shared.durable, &scope, &input, async move {
            this.require(device_id, stream_id).map_err(ActionError::Failed)?;
            Shared::cancel_stream(&shared, stream_id, "device");
            this.status(device_id, stream_id).map(|s| s.to_value()).map_err(ActionError::Failed)
        })
        .await
        .map_err(status_error)?;
        StreamStatus::from_value(&result).ok_or_else(|| HostError::msg("The stream request outcome is unknown."))
    }

    /// `respondApproval(deviceId, approvalId, decision, key, scope?)`. The server checks chat
    /// access through [`Self::approval_chat_id`] before calling.
    pub async fn respond_approval(
        &self,
        device_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        key: &str,
        scope: Option<ApprovalScope>,
    ) -> HostResult<Value> {
        if !is_idempotency_key(key) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let route = OperationScope::new(device_id, "POST /approvals/{id}/respond", approval_id, key);
        let mut input = Object::new();
        input.insert("approvalId", approval_id.into());
        input.insert("decision", decision_str(decision).into());
        if let Some(scope) = scope {
            input.insert("scope", scope_str(scope).into());
        }
        let shared = Arc::clone(&self.shared);
        execute_durable(&self.shared.durable, &route, &Value::Object(input), async move {
            Shared::prune(&shared);
            let now = (shared.options.now)();
            let approval = lock(&shared).approvals.get(approval_id).cloned();
            let approval = match approval {
                Some(a) if a.device_id == device_id && a.expires_at > now => a,
                _ => return Err(ActionError::Failed(approval_expired())),
            };
            if decision == ApprovalDecision::Allow && !approval.can_allow {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "Allow this in Aiden Agent on your computer.",
                    403,
                )));
            }
            if let Some(scope) = scope
                && scope != ApprovalScope::Once
                && !approval.scopes.as_ref().is_some_and(|s| s.contains(&scope))
            {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::InvalidRequest,
                    "This approval cannot be remembered with that scope.",
                    400,
                )));
            }
            if !Shared::resolve_approval(&shared, approval_id, decision, scope) {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::ApprovalAlreadyResolved,
                    "This approval was already resolved.",
                    409,
                )));
            }
            let mut out = Object::new();
            out.insert("approvalId", approval_id.into());
            out.insert("decision", decision_str(decision).into());
            if let Some(scope) = scope {
                out.insert("scope", scope_str(scope).into());
            }
            out.insert("resolvedAt", iso((shared.options.now)()).into());
            Ok(Value::Object(out))
        })
        .await
        .map_err(status_error)
    }

    /// `revokeDevice(deviceId)`: denies its approvals, cancels and drops its streams, then persists.
    pub async fn revoke_device(&self, device_id: &str) -> HostResult<()> {
        let mut denials = Vec::new();
        let mut cancels = Vec::new();
        {
            let mut state = lock(&self.shared);
            for (id, approval) in &state.approvals {
                if approval.device_id == device_id {
                    denials.push((id.clone(), approval.owner_document_id.clone(), approval.chat_id.clone()));
                }
            }
            for stream in state.streams.values_mut() {
                if stream.device_id == device_id {
                    stream.revoked = true;
                    stream.invalidated = true;
                    stream.version.send_modify(|v| *v += 1);
                    if !stream.state.is_terminal() {
                        cancels.push(stream.stream_id.clone());
                    }
                }
            }
        }
        for (id, document, chat) in denials {
            (self.shared.options.approve)(&id, ApprovalDecision::Deny, &document, None);
            lock(&self.shared).approvals.shift_remove(&id);
            if let Some(notify) = &self.shared.options.notify_approval_changed {
                notify(&chat);
            }
        }
        for stream_id in cancels {
            let document = {
                let mut state = lock(&self.shared);
                state.streams.get_mut(&stream_id).map(|s| {
                    s.cancel_requested = true;
                    s.cancellation_source = "server";
                    s.document_id.clone()
                })
            };
            if let Some(document) = document {
                (self.shared.options.cancel)(&stream_id, &document);
                let mut payload = Object::new();
                payload.insert("source", "server".into());
                Shared::append(&self.shared, &stream_id, "cancelled", payload, true, Some(StreamState::Cancelled));
            }
        }
        {
            let mut state = lock(&self.shared);
            state.streams.retain(|_, s| {
                if s.device_id == device_id {
                    s.invalidated = true;
                    s.projection.clear();
                    s.version.send_modify(|v| *v += 1);
                    false
                } else {
                    true
                }
            });
        }
        Shared::persist(&self.shared);
        self.settle_persistence().await
    }

    /// `openEvents(deviceId, streamId, after)`.
    pub fn open_events(
        &self,
        device_id: &str,
        stream_id: &str,
        after: u64,
        snapshot_reasons: bool,
    ) -> HostResult<EventCursor> {
        self.require(device_id, stream_id)?;
        let mut state = lock(&self.shared);
        let stream = state.streams.get_mut(stream_id).ok_or_else(not_found)?;
        if stream.revoked {
            return Err(not_found());
        }
        if after > stream.last_sequence() {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The stream cursor is ahead of Aiden.", 400));
        }
        let first = stream.events.front().map_or(1, |e| e.sequence);
        stream.replay_subscribers += 1;
        Ok(EventCursor {
            shared: Arc::clone(&self.shared),
            stream_id: stream_id.into(),
            cursor: after,
            needs_gap: after + 1 < first,
            snapshot_reasons,
            version: stream.version.subscribe(),
            closed: false,
        })
    }

    /// `snapshot()`: every stream with its events.
    pub fn snapshot(&self) -> Value {
        let state = lock(&self.shared);
        let streams = state.streams.values().map(stream_snapshot).collect();
        snapshot_value(streams, turn_index_values(&state))
    }

    /// The journal's exact serialized size (`snapshotBytes()`).
    pub fn snapshot_bytes(&self) -> usize {
        snapshot_bytes(&lock(&self.shared))
    }

    /// `settlePersistence()`: flushes pending writes and surfaces the last persistence error.
    pub async fn settle_persistence(&self) -> HostResult<()> {
        let mut idle = self.shared.idle.subscribe();
        loop {
            let (busy, timer) = {
                let state = lock(&self.shared);
                (state.persist_running || state.persist_dirty, state.persist_timer)
            };
            if timer {
                lock(&self.shared).persist_timer = false;
                Shared::persist(&self.shared);
                continue;
            }
            if !busy {
                break;
            }
            if idle.changed().await.is_err() {
                break;
            }
        }
        match lock(&self.shared).persistence_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn unreachable_ledger() -> IdempotencyLedger {
    // A fresh ledger has no snapshot and cannot fail; this keeps the constructor infallible.
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0);
    let ids: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(|| "op_fallback".to_owned());
    match IdempotencyLedger::new(None, crate::operations::LedgerOptions::new(now, ids)) {
        Ok(ledger) => ledger,
        Err(_) => unreachable_ledger(),
    }
}

fn obj_state(state: &str) -> Object {
    let mut o = Object::new();
    o.insert("state", state.into());
    o
}

fn index_turn(state: &mut State, stream_id: &str, chat_id: &str, turn_id: &str) {
    if state.turn_index.contains_key(stream_id) {
        return;
    }
    if state.turn_index.len() >= MAX_STREAMS * 4 {
        state.turn_index.shift_remove_index(0);
    }
    state.turn_index.insert(stream_id.to_owned(), (chat_id.to_owned(), turn_id.to_owned()));
}

fn turn_index_values(state: &State) -> Vec<Value> {
    state.turn_index.iter().map(|(s, (c, t))| turn_entry(s, c, t)).collect()
}

fn stream_snapshot(stream: &Stream) -> Value {
    stream_value(
        &stream.stream_id,
        &stream.chat_id,
        &stream.turn_id,
        &stream.device_id,
        stream.state,
        stream.updated_at,
        stream.events.iter().map(|e| e.to_value(&stream.stream_id)).collect(),
    )
}

fn pending_for_stream(state: &State, stream_id: &str) -> Option<PendingApproval> {
    let (id, approval) = state.approvals.iter().find(|(_, a)| a.stream_id == stream_id)?;
    Some(PendingApproval {
        approval_id: id.clone(),
        stream_id: approval.stream_id.clone(),
        chat_id: approval.chat_id.clone(),
        summary: approval.summary.clone(),
        tool_call_id: approval.tool_call_id.clone(),
        tool_name: approval.tool_name.clone(),
        expires_at: iso(approval.expires_at),
        can_allow: approval.can_allow,
        scopes: if approval.can_allow { approval.scopes.clone() } else { None },
    })
}

fn stream_bytes(stream: &Stream) -> usize {
    let header = stream_value(
        &stream.stream_id,
        &stream.chat_id,
        &stream.turn_id,
        &stream.device_id,
        stream.state,
        stream.updated_at,
        Vec::new(),
    );
    aiden_json::to_string(&header).len() + stream.event_bytes + stream.events.len().saturating_sub(1)
}

/// Exact UTF-8 length of `JSON.stringify(snapshot())` without serializing every event again.
fn snapshot_bytes(state: &State) -> usize {
    let frame = aiden_json::to_string(&snapshot_value(Vec::new(), turn_index_values(state))).len();
    frame + state.streams.values().map(stream_bytes).sum::<usize>() + state.streams.len().saturating_sub(1)
}

impl Shared {
    fn restore(this: &Arc<Self>, snapshot: &Value) -> HostResult<()> {
        let parsed = parse_snapshot(snapshot)?;
        let mut interrupted = Vec::new();
        {
            let mut state = lock(this);
            for entry in parsed.get("turnIndex").and_then(Value::as_array).into_iter().flatten() {
                let get = |k: &str| entry.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                index_turn(&mut state, &get("streamId"), &get("chatId"), &get("turnId"));
            }
            for saved in parsed.get("streams").and_then(Value::as_array).into_iter().flatten() {
                let get = |k: &str| saved.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                let stream_id = get("streamId");
                let events: std::collections::VecDeque<Event> = saved
                    .get("events")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Event::from_value)
                    .collect();
                let device_id = get("deviceId");
                let state_value = StreamState::parse(&get("state")).unwrap_or(StreamState::Interrupted);
                if !state_value.is_terminal() {
                    interrupted.push(stream_id.clone());
                }
                let stream = Stream {
                    document_id: remote_owner_document_id(&device_id, &stream_id),
                    stream_id: stream_id.clone(),
                    chat_id: get("chatId"),
                    turn_id: get("turnId"),
                    device_id,
                    state: state_value,
                    updated_at: saved.get("updatedAt").and_then(Value::as_i64).unwrap_or_default(),
                    event_bytes: events.iter().map(|e| e.bytes).sum(),
                    events,
                    cancel_requested: false,
                    cancellation_source: "server",
                    projection: RunProjectionState::default(),
                    open_delta: None,
                    invalidated: false,
                    revoked: false,
                    replay_subscribers: 0,
                    evict_after_delivery: false,
                    version: watch::channel(0).0,
                };
                let (chat, turn) = (stream.chat_id.clone(), stream.turn_id.clone());
                state.streams.insert(stream_id.clone(), stream);
                index_turn(&mut state, &stream_id, &chat, &turn);
            }
        }
        for stream_id in interrupted {
            let mut payload = Object::new();
            payload.insert("code", "server_interrupted".into());
            payload.insert("message", "Aiden restarted before this response finished.".into());
            Self::append(this, &stream_id, "error", payload, true, Some(StreamState::Interrupted));
        }
        Ok(())
    }

    fn prune(this: &Arc<Self>) {
        let now = (this.options.now)();
        let expired: Vec<String> =
            lock(this).approvals.iter().filter(|(_, a)| a.expires_at <= now).map(|(id, _)| id.clone()).collect();
        for id in expired {
            Self::resolve_approval(this, &id, ApprovalDecision::Deny, None);
        }
        let mut state = lock(this);
        state.streams.retain(|_, s| {
            let keep = !(s.state.is_terminal() && s.updated_at + TERMINAL_RETENTION_MS <= now);
            if !keep {
                s.invalidated = true;
                s.version.send_modify(|v| *v += 1);
            }
            keep
        });
    }

    fn cancel_stream(this: &Arc<Self>, stream_id: &str, source: &'static str) {
        let (document, denials) = {
            let mut state = lock(this);
            let Some(stream) = state.streams.get_mut(stream_id) else { return };
            if stream.state.is_terminal() || stream.cancel_requested {
                return;
            }
            stream.cancel_requested = true;
            stream.cancellation_source = source;
            let document = stream.document_id.clone();
            let denials: Vec<(String, Approval)> = state
                .approvals
                .iter()
                .filter(|(_, a)| a.stream_id == stream_id)
                .map(|(id, a)| (id.clone(), a.clone()))
                .collect();
            for (id, _) in &denials {
                state.approvals.shift_remove(id);
            }
            (document, denials)
        };
        for (id, approval) in denials {
            (this.options.approve)(&id, ApprovalDecision::Deny, &approval.owner_document_id, None);
            if let Some(notify) = &this.options.notify_approval_changed {
                notify(&approval.chat_id);
            }
        }
        (this.options.cancel)(stream_id, &document);
        Self::append(this, stream_id, "status", obj_state("reconciling"), false, Some(StreamState::Reconciling));
    }

    fn resolve_approval(
        this: &Arc<Self>,
        approval_id: &str,
        decision: ApprovalDecision,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let Some(approval) = lock(this).approvals.shift_remove(approval_id) else { return false };
        let effective = scope.filter(|s| {
            decision == ApprovalDecision::Allow
                && *s != ApprovalScope::Once
                && approval.scopes.as_ref().is_some_and(|o| o.contains(s))
        });
        let resolved = (this.options.approve)(approval_id, decision, &approval.owner_document_id, effective);
        let (live, next) = {
            let state = lock(this);
            let live = state.streams.get(&approval.stream_id).is_some_and(|s| !s.state.is_terminal());
            (live, pending_for_stream(&state, &approval.stream_id))
        };
        if live {
            if !resolved {
                Self::append(
                    this,
                    &approval.stream_id,
                    "status",
                    obj_state("reconciling"),
                    false,
                    Some(StreamState::Reconciling),
                );
            } else if let Some(next) = next {
                let mut payload = Object::new();
                payload.insert("approvalId", next.approval_id.as_str().into());
                payload.insert("summary", next.summary.as_str().into());
                payload.insert("expiresAt", next.expires_at.as_str().into());
                Self::append(
                    this,
                    &approval.stream_id,
                    "approval_required",
                    payload,
                    false,
                    Some(StreamState::WaitingForApproval),
                );
            } else {
                Self::append(
                    this,
                    &approval.stream_id,
                    "status",
                    obj_state("running"),
                    false,
                    Some(StreamState::Running),
                );
            }
        }
        if let Some(notify) = &this.options.notify_approval_changed {
            notify(&approval.chat_id);
        }
        resolved
    }

    fn project_notification(
        this: &Arc<Self>,
        stream_id: &str,
        document_id: &str,
        channel: &str,
        payload: &Object,
    ) -> HostResult<()> {
        {
            let state = lock(this);
            match state.streams.get(stream_id) {
                Some(s) if !s.invalidated && s.document_id == document_id => {}
                _ => return Err(inactive()),
            }
        }
        if channel == "chat:approval" {
            let approval_id = bounded_text(payload.get("approvalId"), 128);
            if approval_id.is_empty() {
                return Ok(());
            }
            let summary = Some(bounded_text(payload.get("summary"), 2_000))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Aiden needs approval.".into());
            let tool_call_id = Some(bounded_text(payload.get("toolCallId"), 128))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "remote-tool".into());
            let tool_name = Some(bounded_text(payload.get("toolName"), 120))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Tool".into());
            // Structured host details (approval cards) arrive in v0.3; until then a claim of
            // structured details keeps the approval desktop-only.
            let claims_details =
                payload.get("details").and_then(Value::as_object).is_some_and(|d| d.contains_key("kind"));
            let now = (this.options.now)();
            let (device_id, chat_id) = {
                let state = lock(this);
                let s = state.streams.get(stream_id).ok_or_else(inactive)?;
                (s.device_id.clone(), s.chat_id.clone())
            };
            let lifetime = if (this.options.is_chat_audience)(&device_id) {
                CHAT_AUDIENCE_PROMPT_LIFETIME_MS
            } else {
                this.options.approval_lifetime_ms.unwrap_or(APPROVAL_LIFETIME_MS)
            };
            let expires_at = now + lifetime;
            let can_allow = match &this.options.approval_can_allow {
                Some(policy) => policy(&tool_name, claims_details),
                None => tool_name != "classify" && tool_name != "generate_image" && !claims_details,
            };
            let approval = Approval {
                stream_id: stream_id.into(),
                device_id,
                owner_document_id: document_id.into(),
                chat_id: chat_id.clone(),
                summary: summary.clone(),
                tool_call_id,
                tool_name: tool_name.clone(),
                can_allow,
                scopes: offered_scopes(payload.get("scopes")),
                expires_at,
            };
            lock(this).approvals.insert(approval_id.clone(), approval);
            Self::schedule_expiry(this, &approval_id, expires_at, lifetime);
            let mut event_payload = Object::new();
            event_payload.insert("approvalId", approval_id.into());
            event_payload.insert("summary", summary.into());
            event_payload.insert("expiresAt", iso(expires_at).into());
            Self::append(
                this,
                stream_id,
                "approval_required",
                event_payload,
                false,
                Some(StreamState::WaitingForApproval),
            );
            if let Some(notify) = &this.options.notify_approval_changed {
                notify(&chat_id);
            }
            return Ok(());
        }
        let projected = {
            let mut state = lock(this);
            let stream = state.streams.get_mut(stream_id).ok_or_else(inactive)?;
            let context = RunProjectionContext {
                chat_id: &stream.chat_id.clone(),
                turn_id: &stream.turn_id.clone(),
                last_sequence: stream.last_sequence(),
                cancel_requested: stream.cancel_requested,
                cancellation_source: stream.cancellation_source,
            };
            let mut projection = std::mem::take(&mut stream.projection);
            let projected = project_run_content_notification(&mut projection, channel, payload, &context);
            stream.projection = projection;
            projected
        };
        if let RunContentProjection::Event(event) = projected {
            Self::append(this, stream_id, event.event_type, event.payload, event.terminal, Some(event.state));
        }
        Ok(())
    }

    fn schedule_expiry(this: &Arc<Self>, approval_id: &str, expires_at: i64, lifetime: i64) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let weak = Arc::downgrade(this);
        let id = approval_id.to_owned();
        handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(u64::try_from(lifetime).unwrap_or(0))).await;
            if let Some(shared) = weak.upgrade() {
                let current = lock(&shared).approvals.get(&id).map(|a| a.expires_at);
                if current == Some(expires_at) {
                    Self::resolve_approval(&shared, &id, ApprovalDecision::Deny, None);
                }
            }
        });
    }

    #[allow(clippy::too_many_lines, reason = "mirrors the TS append, delta folding and budget in one place")]
    fn append(
        this: &Arc<Self>,
        stream_id: &str,
        event_type: &str,
        payload: Object,
        terminal: bool,
        next: Option<StreamState>,
    ) {
        let now = (this.options.now)();
        let mut terminal_cleanup = None;
        let boundary;
        {
            let mut state = lock(this);
            let Some(stream) = state.streams.get_mut(stream_id) else { return };
            if stream.state.is_terminal() {
                return;
            }
            // Delta folding into the open event.
            if !terminal
                && next.is_none_or(|n| n == stream.state)
                && let (Some((open_seq, opened_at)), Some(tail)) = (stream.open_delta, stream.events.back())
                && tail.sequence == open_seq
                && tail.event_type == event_type
                && now - opened_at < this.options.persist_coalesce_ms
                && let Some(merged) = merge_delta_payload(event_type, &tail.payload, &payload)
            {
                let candidate = Event { payload: merged, ..tail.clone() }.sized(stream_id);
                if candidate.bytes <= MAX_COALESCED_DELTA_EVENT_BYTES {
                    let old = tail.bytes;
                    stream.event_bytes = stream.event_bytes + candidate.bytes - old;
                    if let Some(back) = stream.events.back_mut() {
                        *back = candidate;
                    }
                    trim(stream);
                    stream.updated_at = now;
                    stream.version.send_modify(|v| *v += 1);
                    enforce_budget(&mut state, stream_id);
                    drop(state);
                    Self::schedule_persist(this);
                    return;
                }
            }
            boundary = terminal
                || IMMEDIATE.contains(&event_type)
                || stream.events.is_empty()
                || next.is_some_and(|n| n != stream.state);
            let event = Event {
                sequence: stream.last_sequence() + 1,
                timestamp: iso(now),
                event_type: event_type.to_owned(),
                terminal,
                payload,
                bytes: 0,
            }
            .sized(stream_id);
            stream.event_bytes += event.bytes;
            stream.open_delta = is_coalescible_delta(event_type).then_some((event.sequence, now));
            stream.events.push_back(event);
            trim(stream);
            if let Some(next) = next {
                stream.state = next;
            }
            stream.updated_at = now;
            stream.version.send_modify(|v| *v += 1);
            if terminal {
                stream.invalidated = true;
                let chat_id = stream.chat_id.clone();
                let removed: Vec<String> = state
                    .approvals
                    .iter()
                    .filter(|(_, a)| a.stream_id == stream_id)
                    .map(|(_, a)| a.chat_id.clone())
                    .collect();
                state.approvals.retain(|_, a| a.stream_id != stream_id);
                terminal_cleanup = Some((chat_id, removed));
            }
            enforce_budget(&mut state, stream_id);
        }
        if let Some((chat_id, approval_chats)) = terminal_cleanup {
            if let Some(notify) = &this.options.notify_approval_changed {
                for chat in &approval_chats {
                    notify(chat);
                }
            }
            if let Some(notify) = &this.options.notify_chat_changed {
                notify(&chat_id);
            }
        }
        if boundary {
            Self::persist(this);
        } else {
            Self::schedule_persist(this);
        }
    }

    fn journal_write(state: &State) -> (JournalWrite, String) {
        let mut live = Vec::new();
        let mut archive = Vec::new();
        let mut keys = Vec::new();
        for stream in state.streams.values() {
            if stream.state.is_terminal() {
                keys.push(format!(
                    "{}:{}:{}:{}:{}:{}",
                    stream.stream_id,
                    stream.state.as_str(),
                    stream.updated_at,
                    stream.events.len(),
                    stream.events.front().map_or(0, |e| e.sequence),
                    stream.last_sequence()
                ));
                archive.push(stream_snapshot(stream));
            } else {
                live.push(stream_snapshot(stream));
            }
        }
        let key = keys.join("|");
        let archive = (state.archive_key.as_deref() != Some(key.as_str())).then(|| snapshot_value(archive, Vec::new()));
        (JournalWrite { live: snapshot_value(live, turn_index_values(state)), archive }, key)
    }

    fn persist(this: &Arc<Self>) {
        let Some(persist) = this.options.persist.clone() else { return };
        {
            let mut state = lock(this);
            state.persist_timer = false;
            state.persist_dirty = true;
            if state.persist_running {
                return;
            }
            state.persist_running = true;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            lock(this).persist_running = false;
            return;
        };
        let shared = Arc::clone(this);
        handle.spawn(async move {
            loop {
                let (write, key) = {
                    let mut state = lock(&shared);
                    if !state.persist_dirty {
                        state.persist_running = false;
                        break;
                    }
                    state.persist_dirty = false;
                    Self::journal_write(&state)
                };
                match persist(write).await {
                    Ok(()) => {
                        let mut state = lock(&shared);
                        state.archive_key = Some(key);
                        state.persistence_error = None;
                    }
                    Err(error) => {
                        let mut state = lock(&shared);
                        state.persistence_error = Some(error);
                        state.persist_running = false;
                        state.persist_dirty = false;
                        break;
                    }
                }
            }
            shared.idle.send_modify(|v| *v += 1);
        });
    }

    fn schedule_persist(this: &Arc<Self>) {
        if this.options.persist.is_none() {
            return;
        }
        {
            let mut state = lock(this);
            if state.persist_timer {
                return;
            }
            state.persist_timer = true;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let weak = Arc::downgrade(this);
        let delay = u64::try_from(this.options.persist_coalesce_ms).unwrap_or(0);
        handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            if let Some(shared) = weak.upgrade()
                && lock(&shared).persist_timer
            {
                Self::persist(&shared);
            }
        });
    }
}

fn trim(stream: &mut Stream) {
    while stream.events.len() > MAX_EVENTS_PER_STREAM
        || (stream.event_bytes > MAX_STREAM_EVENT_BYTES && stream.events.len() > 1)
    {
        if let Some(removed) = stream.events.pop_front() {
            stream.event_bytes -= removed.bytes;
        }
    }
}

fn enforce_budget(state: &mut State, current: &str) {
    if snapshot_bytes(state) <= MAX_SNAPSHOT_BYTES {
        return;
    }
    let mut terminal: Vec<(i64, String)> = state
        .streams
        .values()
        .filter(|s| s.stream_id != current && s.state.is_terminal())
        .map(|s| (s.updated_at, s.stream_id.clone()))
        .collect();
    terminal.sort();
    for (_, id) in terminal {
        let Some(stream) = state.streams.get_mut(&id) else { continue };
        if stream.replay_subscribers > 0 || stream.evict_after_delivery {
            stream.evict_after_delivery = true;
            continue;
        }
        state.streams.shift_remove(&id);
        if snapshot_bytes(state) <= MAX_SNAPSHOT_BYTES {
            return;
        }
    }
    while snapshot_bytes(state) > MAX_SNAPSHOT_BYTES {
        let Some(id) = state
            .streams
            .values()
            .filter(|s| !s.events.is_empty())
            .max_by_key(|s| s.event_bytes)
            .map(|s| s.stream_id.clone())
        else {
            break;
        };
        let Some(stream) = state.streams.get_mut(&id) else { break };
        if stream.events.len() > 1 {
            if let Some(removed) = stream.events.pop_front() {
                stream.event_bytes -= removed.bytes;
            }
            continue;
        }
        let Some(retained) = stream.events.front().cloned() else { break };
        if retained.terminal || retained.event_type == "snapshot" {
            break;
        }
        let mut payload = Object::new();
        payload.insert("chatId", stream.chat_id.as_str().into());
        payload.insert("turnId", stream.turn_id.as_str().into());
        payload.insert("reason", "gap".into());
        payload.insert("nextSequence", Value::from((retained.sequence + 1) as f64));
        let replacement = Event { event_type: "snapshot".into(), payload, ..retained }.sized(&stream.stream_id);
        stream.event_bytes = replacement.bytes;
        stream.events[0] = replacement;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "contract fixture tests")]
mod contract_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use aiden_json::{Value, json};

    use super::{StreamOptions, StreamService};

    fn contract() -> Value {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../protocol/aiden-remote/v1/fixtures/contract.json");
        aiden_json::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn at(iso: &str) -> i64 {
        aiden_remote_proto::time::parse_rfc3339(iso, "fixture").unwrap()
    }

    fn service(now: &Arc<AtomicI64>) -> StreamService {
        let clock = Arc::clone(now);
        StreamService::new(StreamOptions::new(
            Arc::new(move || clock.load(Ordering::SeqCst)),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap()
    }

    /// The `streamStatus` projection is byte-equal to the canonical contract section.
    #[tokio::test]
    async fn stream_status_matches_the_contract_fixture() {
        let target = at("2026-08-18T19:01:09.000Z");
        let now = Arc::new(AtomicI64::new(target - 60_000));
        let streams = service(&now);
        let owner = streams.create("device-1", "stream_fixture_01", "chat_fixture_01", "turn_fixture_01").unwrap();
        streams.mark_running("device-1", "stream_fixture_01").unwrap();
        for index in 0..8 {
            now.fetch_add(2_000, Ordering::SeqCst);
            owner.send("chat:delta", &json!({ "delta": format!("part {index}") })).unwrap();
        }
        now.store(target, Ordering::SeqCst);
        owner.send("chat:approval", &json!({ "approvalId": "approval-1", "summary": "Write" })).unwrap();
        let status = streams.status("device-1", "stream_fixture_01").unwrap().to_value();
        let expected = contract().get("streamStatus").cloned().unwrap();
        assert_eq!(aiden_json::to_string(&status), aiden_json::to_string(&expected));
    }

    /// The `streamApproval` view is byte-equal to the canonical contract section.
    #[tokio::test]
    async fn stream_approval_matches_the_contract_fixture() {
        let now = Arc::new(AtomicI64::new(at("2026-08-18T19:01:08.000Z")));
        let streams = service(&now);
        let owner = streams.create("device-1", "stream_fixture_01", "chat_fixture_01", "turn_fixture_01").unwrap();
        owner
            .send(
                "chat:approval",
                &json!({
                    "approvalId": "approval_fixture_01", "summary": "Allow a write operation?",
                    "toolCallId": "tool_fixture_01", "toolName": "write", "scopes": ["once", "chat", "always"],
                }),
            )
            .unwrap();
        let view = streams.approval_view("device-1", "stream_fixture_01").unwrap();
        let expected = contract().get("streamApproval").cloned().unwrap();
        assert_eq!(aiden_json::to_string(&view), aiden_json::to_string(&expected));
    }
}
