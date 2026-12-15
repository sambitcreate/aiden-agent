//! `AidenRemoteStreamService`: per-device run streams, their approvals, replay cursors and the
//! durable journal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_approvals::card_model::{ApprovalCard, approval_card_allows, build_approval_card};
use aiden_composer_core::ask_user_question::{
    ASK_USER_QUESTION_VERSION, AskUserQuestion, AskUserQuestionPrompt, AskUserQuestionResponse,
    parse_ask_user_question_response, parse_ask_user_questions,
};
use aiden_generation_core::contracts::GenerationEvent;
use aiden_json::{Object, Value};
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope, RunInputMode, StreamInputQueue, StreamInputRejection};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_schedule::remote_approval::{AidenRemoteApprovalSchedule, approval_schedule_card};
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
/// `QUESTION_LIFETIME_MS`.
pub const QUESTION_LIFETIME_MS: i64 = 5 * 60 * 1_000;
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
/// `respondQuestion(promptId, response, ownerDocumentId)`: the host-owned questionnaire settlement.
pub type RespondQuestion = Arc<dyn Fn(&str, &AskUserQuestionResponse, &str) -> bool + Send + Sync>;
/// `notifyChatChanged` / `notifyApprovalChanged`.
pub type Notify = Arc<dyn Fn(&str) + Send + Sync>;
/// Replaces the host's `canAllow` rule for a published approval: `(toolName,
/// claimsStructuredDetails) -> canAllow`. Only router contract tests set it, mirroring TS's fake
/// stream service (`approvalCanAllow`); production keeps the TS rule.
pub type ApprovalCanAllow = Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

/// A phone's steer or queued follow-up for a live stream (`POST /streams/{id}/inputs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInput {
    /// Stream.
    pub stream_id: String,
    /// Chat the stream belongs to.
    pub chat_id: String,
    /// Steer or queue.
    pub mode: RunInputMode,
    /// The message text.
    pub text: String,
    /// The run's owner, so the app can find the live turn.
    pub owner_document_id: String,
    /// A lead chat's message to a chat it started is not the person writing.
    pub from_lead_chat: bool,
}

/// What the app's chat orchestration admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputAdmission {
    /// Admitted to the run.
    pub admitted: bool,
    /// `steer` or `follow-up` on an admitted input.
    pub queue: Option<StreamInputQueue>,
    /// Why a refused input was rejected.
    pub reason: Option<StreamInputRejection>,
    /// The user message is durable in the transcript.
    pub committed: bool,
    /// The committed message.
    pub message_id: Option<String>,
}

/// `submitInput(input)`: the app's chat orchestration admits a steer or queued follow-up.
pub type SubmitInput = Arc<dyn Fn(StreamInput) -> BoxFut<'static, HostResult<InputAdmission>> + Send + Sync>;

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
    /// The app's steer/follow-up admission (`None`: the route answers not-available).
    pub submit_input: Option<SubmitInput>,
    /// Host-owned questionnaire settlement (`None`: `/questions/{id}/respond` is unadvertised and
    /// answers not-found).
    pub respond_question: Option<RespondQuestion>,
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
            submit_input: None,
            respond_question: None,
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

/// `MAX_ACTIVITY_PROJECTION_CHATS`.
const MAX_ACTIVITY_PROJECTION_CHATS: usize = 200;

fn is_activity_chat_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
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
    /// Host-only structured facts (`projectApprovalDetails`), never on the mobile wire.
    details: Option<Value>,
    /// Host-only plain words for the host's own card (revision 69).
    reading: Option<Value>,
    expires_at: i64,
}

#[derive(Clone)]
struct Question {
    stream_id: String,
    device_id: String,
    owner_document_id: String,
    chat_id: String,
    tool_call_id: String,
    questions: Vec<AskUserQuestion>,
    expires_at: i64,
}

#[derive(Default)]
struct State {
    streams: IndexMap<String, Stream>,
    turn_index: IndexMap<String, (String, String)>,
    approvals: IndexMap<String, Approval>,
    questions: IndexMap<String, Question>,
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

/// `AidenRemotePendingApproval`.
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
    /// Whether this device may allow.
    pub can_allow: bool,
    /// Rememberable scopes (only when allowable).
    pub scopes: Option<Vec<ApprovalScope>>,
    /// Display-only scheduled-task card for a `schedule:cards` holder (revision 39).
    pub schedule: Option<AidenRemoteApprovalSchedule>,
    /// The typed card for an `approval:cards` holder (revision 61).
    pub card: Option<ApprovalCard>,
    /// Host-only structured facts; the phone projection never carries them.
    pub details: Option<Value>,
    /// Host-only plain words (`reading`); the phone reads them inside its card.
    pub reading: Option<Value>,
}

/// `pendingApproval(deviceId, streamId, options)`: what a device asks to see.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApprovalProjection {
    /// The device holds `schedule:cards` and `schedule:read`.
    pub schedule_card: bool,
    /// The device holds `approval:cards`.
    pub card: bool,
    /// The device holds `approval:plain-words` as well.
    pub plain_words: bool,
}

impl ApprovalProjection {
    /// `{ scheduleCard: true }`.
    #[must_use]
    pub fn schedule_cards() -> Self {
        Self { schedule_card: true, ..Self::default() }
    }

    /// `{ card: true }`.
    #[must_use]
    pub fn cards() -> Self {
        Self { card: true, ..Self::default() }
    }

    /// `{ card: true, plainWords: true }`.
    #[must_use]
    pub fn cards_with_plain_words() -> Self {
        Self { card: true, plain_words: true, ..Self::default() }
    }
}

/// `approvalIsHostOnly`: every structured kind but a scheduled task is Mac-only.
fn approval_is_host_only(details: Option<&Value>) -> bool {
    details
        .and_then(Value::as_object)
        .and_then(|d| d.get("kind"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "scheduled-task")
}

/// `streamApprovalCard`: the typed card for a phone's own stream approval (revision 61).
fn stream_approval_card(approval: &PendingApproval, plain_words: bool) -> ApprovalCard {
    approval_card_of(
        &approval.tool_name,
        &approval.summary,
        approval.can_allow,
        approval.scopes.as_deref(),
        approval.details.as_ref(),
        approval.reading.as_ref(),
        plain_words,
    )
}

/// The same card, from the stored record the stream holds.
fn stored_approval_card(approval: &Approval, plain_words: bool) -> ApprovalCard {
    approval_card_of(
        &approval.tool_name,
        &approval.summary,
        approval.can_allow,
        approval.scopes.as_deref(),
        approval.details.as_ref(),
        approval.reading.as_ref(),
        plain_words,
    )
}

fn approval_card_of(
    tool_name: &str,
    summary: &str,
    can_allow: bool,
    scopes: Option<&[ApprovalScope]>,
    details: Option<&Value>,
    reading: Option<&Value>,
    plain_words: bool,
) -> ApprovalCard {
    let mut input = aiden_approvals::card_model::ApprovalCardInput::new(tool_name, summary, can_allow);
    input.scopes = scopes.map(|scopes| scopes.iter().map(|s| scope_str(*s).to_owned()).collect()).unwrap_or_default();
    if let Some(details) = details {
        input.details = Some(details.clone());
    }
    if plain_words && let Some(reading) = reading {
        input.reading = Some(reading.clone());
        input.plain_words = true;
    }
    build_approval_card(&input)
}

impl PendingApproval {
    /// `projectPhoneStreamApproval`: host-only details dropped, and for a card holder the typed
    /// card decides `canAllow` and the scopes offered.
    #[must_use]
    pub fn project(&self, options: ApprovalProjection) -> Self {
        let mut projected = self.clone();
        projected.details = None;
        projected.reading = None;
        let card = options.card.then(|| stream_approval_card(self, options.plain_words));
        let can_allow = match &card {
            Some(card) => approval_card_allows(card, None),
            None => !approval_is_host_only(self.details.as_ref()) && self.can_allow,
        };
        let offered = match (&card, &self.scopes) {
            (Some(card), Some(scopes)) => Some(
                scopes
                    .iter()
                    .copied()
                    .filter(|scope| approval_card_allows(card, Some(scope_str(*scope))))
                    .collect::<Vec<_>>(),
            ),
            (None, scopes) => scopes.clone(),
            (Some(_), None) => None,
        };
        projected.can_allow = can_allow;
        projected.scopes = Some(offered.unwrap_or_default()).filter(|scopes| can_allow && !scopes.is_empty());
        projected.schedule = options
            .schedule_card
            .then(|| self.details.as_ref().and_then(|d| approval_schedule_card(&serde_value(d))))
            .flatten();
        projected.card = card;
        projected
    }

    /// The wire object (`streamApproval.approval` order). Never carries `details` or `reading`.
    pub fn to_value(&self) -> Value {
        let can_allow = match &self.card {
            Some(card) => approval_card_allows(card, None),
            None => !approval_is_host_only(self.details.as_ref()) && self.can_allow,
        };
        let mut o = Object::new();
        o.insert("approvalId", self.approval_id.as_str().into());
        o.insert("streamId", self.stream_id.as_str().into());
        o.insert("chatId", self.chat_id.as_str().into());
        o.insert("summary", self.summary.as_str().into());
        o.insert("toolCallId", self.tool_call_id.as_str().into());
        o.insert("toolName", self.tool_name.as_str().into());
        o.insert("expiresAt", self.expires_at.as_str().into());
        o.insert("canAllow", can_allow.into());
        if let Some(scopes) = self.scopes.as_ref().filter(|_| can_allow).filter(|s| !s.is_empty()) {
            o.insert("scopes", Value::Array(scopes.iter().map(|s| Value::from(scope_str(*s))).collect()));
        }
        if let Some(schedule) = &self.schedule
            && let Ok(value) = serde_json::to_value(schedule)
        {
            o.insert("schedule", aiden_json::Value::from(value));
        }
        if let Some(card) = &self.card {
            o.insert("card", crate::host_runs::card_value(card));
        }
        Value::Object(o)
    }

    /// The host's own view: the facts a phone never sees, for the desktop card and journal.
    #[must_use]
    pub fn to_host_value(&self) -> Value {
        let mut o = match self.to_value() {
            Value::Object(o) => o,
            other => return other,
        };
        if let Some(details) = &self.details {
            o.insert("details", details.clone());
        }
        if let Some(reading) = &self.reading {
            o.insert("reading", reading.clone());
        }
        o.insert("canAllow", self.can_allow.into());
        Value::Object(o)
    }
}

/// The serde view of a `aiden_json` value, for the crates that take `serde_json::Value`.
fn serde_value(value: &Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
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

/// `AidenRemotePendingQuestion`.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingQuestion {
    /// Prompt id.
    pub prompt_id: String,
    /// Stream id.
    pub stream_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// The questions.
    pub questions: Vec<AskUserQuestion>,
    /// ISO expiry.
    pub expires_at: String,
}

impl PendingQuestion {
    /// The wire object (`AidenRemotePendingQuestion` order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("promptId", self.prompt_id.as_str().into());
        o.insert("streamId", self.stream_id.as_str().into());
        o.insert("chatId", self.chat_id.as_str().into());
        o.insert("toolCallId", self.tool_call_id.as_str().into());
        o.insert("questions", questions_value(&self.questions));
        o.insert("expiresAt", self.expires_at.as_str().into());
        Value::Object(o)
    }
}

/// `AskUserQuestionV1[]` on the wire (`parseAskUserQuestions` key order).
pub fn questions_value(questions: &[AskUserQuestion]) -> Value {
    Value::Array(
        questions
            .iter()
            .map(|q| {
                let mut o = Object::new();
                o.insert("question", q.question.as_str().into());
                o.insert("header", q.header.as_str().into());
                o.insert("multiSelect", q.multi_select.into());
                o.insert(
                    "options",
                    Value::Array(
                        q.options
                            .iter()
                            .map(|option| {
                                let mut item = Object::new();
                                item.insert("label", option.label.as_str().into());
                                item.insert("description", option.description.as_str().into());
                                Value::Object(item)
                            })
                            .collect(),
                    ),
                );
                Value::Object(o)
            })
            .collect(),
    )
}

fn cancelled_question(prompt_id: &str) -> AskUserQuestionResponse {
    AskUserQuestionResponse { prompt_id: prompt_id.to_owned(), cancelled: true, answers: Vec::new(), timed_out: false }
}

fn question_expired() -> HostError {
    HostError::service(ErrorCode::QuestionExpired, "This question is no longer available.", 409)
}

fn question_prompt(prompt_id: &str, question: &Question) -> AskUserQuestionPrompt {
    AskUserQuestionPrompt {
        prompt_id: prompt_id.to_owned(),
        stream_id: question.stream_id.clone(),
        tool_call_id: question.tool_call_id.clone(),
        questions: question.questions.clone(),
        expires_at: None,
    }
}

fn question_payload(pending: &PendingQuestion) -> Object {
    let mut payload = Object::new();
    payload.insert("promptId", pending.prompt_id.as_str().into());
    payload.insert("questions", questions_value(&pending.questions));
    payload.insert("expiresAt", pending.expires_at.as_str().into());
    payload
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
        self.pending_approval_with(device_id, stream_id, ApprovalProjection::default())
    }

    /// `pendingApproval(deviceId, streamId, options)`: the phone projection with the cards the
    /// device asked for (`schedule:cards`, `approval:cards`, `approval:plain-words`).
    pub fn pending_approval_with(
        &self,
        device_id: &str,
        stream_id: &str,
        options: ApprovalProjection,
    ) -> HostResult<Option<PendingApproval>> {
        self.require(device_id, stream_id)?;
        Ok(pending_for_stream(&lock(&self.shared), stream_id).map(|approval| approval.project(options)))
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

    /// `supportsQuestionPrompts()`: whether a host responder is wired (`chat-question-prompts-v1`).
    pub fn supports_question_prompts(&self) -> bool {
        self.shared.options.respond_question.is_some()
    }

    /// `pendingQuestion(deviceId, streamId)`.
    pub fn pending_question(&self, device_id: &str, stream_id: &str) -> HostResult<Option<PendingQuestion>> {
        self.require(device_id, stream_id)?;
        Ok(pending_question_for_stream(&lock(&self.shared), stream_id))
    }

    /// `GET /streams/{id}/question`: `{ question }`.
    pub fn question_view(&self, device_id: &str, stream_id: &str) -> HostResult<Value> {
        let question = self.pending_question(device_id, stream_id)?;
        let mut o = Object::new();
        o.insert("question", question.map_or(Value::Null, |q| q.to_value()));
        Ok(Value::Object(o))
    }

    /// `questionChatId(deviceId, promptId)`: the live question's chat, or `question_expired`.
    pub fn question_chat_id(&self, device_id: &str, prompt_id: &str) -> HostResult<String> {
        Shared::require_question(&self.shared, device_id, prompt_id).map(|q| q.chat_id)
    }

    /// `pendingQuestionForChat(chatId)`: the first live stream's question in the chat.
    pub fn pending_question_for_chat(&self, chat_id: &str) -> Option<PendingQuestion> {
        Shared::prune(&self.shared);
        let state = lock(&self.shared);
        state
            .streams
            .values()
            .filter(|s| s.chat_id == chat_id && !s.state.is_terminal())
            .find_map(|s| pending_question_for_stream(&state, &s.stream_id))
    }

    /// `projectChatActivities(deviceId, chatIds)`: one bounded inbox batch over a single scan of
    /// the streams. It never exposes stream ids, turn ids, event payloads, or another device's
    /// approval authority.
    pub fn project_chat_activities(&self, device_id: &str, chat_ids: &[&str]) -> HostResult<Vec<Value>> {
        Shared::prune(&self.shared);
        let mut latest: HashMap<&str, Option<&Stream>> = HashMap::new();
        let valid = (1..=128).contains(&device_id.encode_utf16().count())
            && chat_ids.len() <= MAX_ACTIVITY_PROJECTION_CHATS
            && chat_ids.iter().all(|id| is_activity_chat_id(id) && latest.insert(id, None).is_none());
        if !valid {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                "The Bot inbox activity request is invalid.",
                400,
            ));
        }
        let now = (self.shared.options.now)();
        let state = lock(&self.shared);
        for stream in state.streams.values().filter(|stream| !stream.state.is_terminal()) {
            if let Some(newest) = latest.get_mut(stream.chat_id.as_str())
                && newest.is_none_or(|newest| {
                    (stream.updated_at, &stream.stream_id) > (newest.updated_at, &newest.stream_id)
                })
            {
                *newest = Some(stream);
            }
        }
        let rows = chat_ids.iter().map(|&chat_id| {
            let stream = latest.get(chat_id).copied().flatten();
            let can_respond = stream.is_some_and(|stream| {
                stream.state == StreamState::WaitingForApproval
                    && stream.device_id == device_id
                    && state
                        .approvals
                        .values()
                        .find(|approval| approval.stream_id == stream.stream_id)
                        .is_some_and(|approval| approval.expires_at > now)
            });
            let mut row = Object::new();
            row.insert("chatId", chat_id.into());
            row.insert("activityState", stream.map_or("idle", |stream| stream.state.as_str()).into());
            row.insert("canRespondToApproval", can_respond.into());
            Value::Object(row)
        });
        Ok(rows.collect())
    }

    /// `respondQuestionFromHost(chatId, promptId, value)`: the desktop answers a device's question;
    /// only an answer the stored prompt advertises settles it, and only once.
    pub fn respond_question_from_host(&self, chat_id: &str, prompt_id: &str, value: &Value) -> bool {
        Shared::prune(&self.shared);
        let now = (self.shared.options.now)();
        let question = lock(&self.shared).questions.get(prompt_id).cloned();
        let Some(question) = question.filter(|q| q.chat_id == chat_id && q.expires_at > now) else {
            return false;
        };
        match parse_ask_user_question_response(value, &question_prompt(prompt_id, &question)) {
            Some(response) => Shared::resolve_question(&self.shared, prompt_id, Some(response)),
            None => false,
        }
    }

    /// `retireQuestionSettledByHost(promptId)`: a controller already settled this device-owned
    /// question through host authority; advance the stream without settling it twice.
    pub fn retire_question_settled_by_host(&self, prompt_id: &str) {
        Shared::resolve_question(&self.shared, prompt_id, None);
    }

    /// `respondQuestion(deviceId, promptId, input, key)`. The server checks chat access through
    /// [`Self::question_chat_id`] before calling, while the question is live.
    pub async fn respond_question(
        &self,
        device_id: &str,
        prompt_id: &str,
        input: &Value,
        key: &str,
    ) -> HostResult<Value> {
        if !is_idempotency_key(key) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let invalid = || HostError::service(ErrorCode::InvalidRequest, "The question response is invalid.", 400);
        let body = input.as_object().ok_or_else(invalid)?;
        let cancelled = body.get("cancelled").and_then(Value::as_bool).ok_or_else(invalid)?;
        let answers = body.get("answers").filter(|a| a.is_array()).cloned().ok_or_else(invalid)?;
        let route = OperationScope::new(device_id, "POST /questions/{id}/respond", prompt_id, key);
        let mut operation = Object::new();
        operation.insert("promptId", prompt_id.into());
        operation.insert("cancelled", cancelled.into());
        operation.insert("answers", answers.clone());
        let shared = Arc::clone(&self.shared);
        execute_durable(&self.shared.durable, &route, &Value::Object(operation), async move {
            let question = Shared::require_question(&shared, device_id, prompt_id).map_err(ActionError::Failed)?;
            let mut candidate = Object::new();
            candidate.insert("version", f64::from(ASK_USER_QUESTION_VERSION).into());
            candidate.insert("promptId", prompt_id.into());
            candidate.insert("cancelled", cancelled.into());
            candidate.insert("answers", answers);
            let response =
                parse_ask_user_question_response(&Value::Object(candidate), &question_prompt(prompt_id, &question))
                    .ok_or_else(|| ActionError::Failed(invalid()))?;
            if !Shared::resolve_question(&shared, prompt_id, Some(response)) {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::QuestionAlreadyResolved,
                    "This question was already resolved.",
                    409,
                )));
            }
            let mut out = Object::new();
            out.insert("promptId", prompt_id.into());
            out.insert("resolvedAt", iso((shared.options.now)()).into());
            Ok(Value::Object(out))
        })
        .await
        .map_err(status_error)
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

    /// `supportsRunInput()`: whether a steer/follow-up submitter is wired (`chat-run-input-v1`).
    pub fn supports_run_input(&self) -> bool {
        self.shared.options.submit_input.is_some()
    }

    /// `submitInput(deviceId, streamId, rawInput, key)`: steer or queue a follow-up. The server
    /// checks chat access before calling.
    pub async fn submit_input(
        &self,
        device_id: &str,
        stream_id: &str,
        raw_input: &Value,
        key: &str,
    ) -> HostResult<Value> {
        let parsed = aiden_remote_proto::dto::parse_stream_input_request(raw_input)
            .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The stream input request is invalid.", 400))?;
        if !is_idempotency_key(key) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        if self.shared.options.submit_input.is_none() {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        }
        let scope = OperationScope::new(device_id, "POST /streams/{id}/inputs", stream_id, key);
        let mut input = Object::new();
        input.insert("streamId", stream_id.into());
        input.insert("mode", parsed.mode.as_str().into());
        input.insert("text", parsed.text.as_str().into());
        let this = self.clone();
        let shared = Arc::clone(&self.shared);
        let result = execute_durable(&self.shared.durable, &scope, &Value::Object(input), async move {
            this.require(device_id, stream_id).map_err(ActionError::Failed)?;
            let (chat_id, turn_id, document_id, terminal, cancelled) = {
                let state = lock(&shared);
                let stream = state.streams.get(stream_id).ok_or_else(|| ActionError::Failed(not_found()))?;
                (
                    stream.chat_id.clone(),
                    stream.turn_id.clone(),
                    stream.document_id.clone(),
                    stream.state.is_terminal(),
                    stream.cancel_requested,
                )
            };
            let base = || {
                let mut out = Object::new();
                out.insert("streamId", stream_id.into());
                out.insert("chatId", chat_id.as_str().into());
                out.insert("turnId", turn_id.as_str().into());
                out.insert("mode", parsed.mode.as_str().into());
                out
            };
            if terminal {
                let mut out = base();
                out.insert("status", "rejected".into());
                out.insert("reason", "run_not_active".into());
                out.insert("committed", false.into());
                return Ok(Value::Object(out));
            }
            if cancelled {
                let mut out = base();
                out.insert("status", "rejected".into());
                out.insert("reason", "cancelled".into());
                out.insert("committed", false.into());
                return Ok(Value::Object(out));
            }
            let Some(submit) = shared.options.submit_input.clone() else {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::NotFound,
                    "This endpoint is unavailable.",
                    404,
                )));
            };
            let admission = submit(StreamInput {
                stream_id: stream_id.to_owned(),
                chat_id: chat_id.clone(),
                mode: parsed.mode,
                text: parsed.text.clone(),
                owner_document_id: document_id,
                from_lead_chat: (shared.options.is_chat_audience)(device_id),
            })
            .await
            .map_err(ActionError::Failed)?;
            if admission.admitted {
                let has_prompt = {
                    let state = lock(&shared);
                    pending_for_stream(&state, stream_id).is_some()
                        || pending_question_for_stream(&state, stream_id).is_some()
                };
                if !has_prompt {
                    Shared::append(
                        &shared,
                        stream_id,
                        "status",
                        obj_state("running"),
                        false,
                        Some(StreamState::Running),
                    );
                }
            }
            if admission.committed
                && let Some(notify) = &shared.options.notify_chat_changed
            {
                notify(&chat_id);
            }
            let mut out = base();
            out.insert("status", if admission.admitted { "admitted" } else { "rejected" }.into());
            if let Some(queue) = admission.queue {
                let queue = match queue {
                    StreamInputQueue::Steer => "steer",
                    StreamInputQueue::FollowUp => "follow-up",
                };
                out.insert("queue", queue.into());
            }
            if let Some(reason) = admission.reason {
                let reason = match reason {
                    StreamInputRejection::RunNotActive => "run_not_active",
                    StreamInputRejection::Cancelled => "cancelled",
                    StreamInputRejection::Capacity => "capacity",
                    StreamInputRejection::Invalid => "invalid",
                };
                out.insert("reason", reason.into());
            }
            out.insert("committed", admission.committed.into());
            if let Some(message_id) = admission.message_id {
                out.insert("messageId", message_id.into());
            }
            Ok(Value::Object(out))
        })
        .await
        .map_err(status_error)?;
        aiden_remote_proto::dto::parse_stream_input_result(&result)
            .map_err(|_| HostError::msg("The stream input outcome is unknown."))?;
        Ok(result)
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
        self.respond_approval_with(device_id, approval_id, decision, key, scope, ApprovalProjection::default()).await
    }

    /// `respondApproval(…, options)`: a device holding `approval:cards` may allow exactly what its
    /// card offers (revision 61); every other device keeps the summary rule.
    pub async fn respond_approval_with(
        &self,
        device_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        key: &str,
        scope: Option<ApprovalScope>,
        options: ApprovalProjection,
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
            let host_view = {
                let state = lock(&shared);
                pending_for_stream(&state, &approval.stream_id)
            };
            let card = options.card.then(|| {
                host_view
                    .as_ref()
                    .map(|pending| stream_approval_card(pending, options.plain_words))
                    .unwrap_or_else(|| stored_approval_card(&approval, options.plain_words))
            });
            if decision == ApprovalDecision::Allow
                && let Some(card) = &card
                && !approval_card_allows(card, scope.map(scope_str))
            {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "This approval can only be allowed from the Aiden desktop app.",
                    403,
                )));
            }
            if decision == ApprovalDecision::Allow
                && card.is_none()
                && (approval_is_host_only(approval.details.as_ref()) || !approval.can_allow)
            {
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
        let revoked_questions: Vec<(String, Question)> = {
            let mut state = lock(&self.shared);
            let ids: Vec<String> =
                state.questions.iter().filter(|(_, q)| q.device_id == device_id).map(|(id, _)| id.clone()).collect();
            ids.into_iter().filter_map(|id| state.questions.shift_remove(&id).map(|q| (id, q))).collect()
        };
        for (id, question) in revoked_questions {
            if let Some(respond) = &self.shared.options.respond_question {
                respond(&id, &cancelled_question(&id), &question.owner_document_id);
            }
            if let Some(notify) = &self.shared.options.notify_approval_changed {
                notify(&question.chat_id);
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
        schedule: None,
        card: None,
        details: approval.details.clone(),
        reading: approval.reading.clone(),
    })
}

fn pending_question_for_stream(state: &State, stream_id: &str) -> Option<PendingQuestion> {
    let (id, question) = state.questions.iter().find(|(_, q)| q.stream_id == stream_id)?;
    Some(PendingQuestion {
        prompt_id: id.clone(),
        stream_id: question.stream_id.clone(),
        chat_id: question.chat_id.clone(),
        tool_call_id: question.tool_call_id.clone(),
        questions: question.questions.clone(),
        expires_at: iso(question.expires_at),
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
        let expired_questions: Vec<String> =
            lock(this).questions.iter().filter(|(_, q)| q.expires_at <= now).map(|(id, _)| id.clone()).collect();
        for id in expired_questions {
            let response = cancelled_question(&id);
            Self::resolve_question(this, &id, Some(response));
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
            let question_ids: Vec<String> =
                state.questions.iter().filter(|(_, q)| q.stream_id == stream_id).map(|(id, _)| id.clone()).collect();
            let questions: Vec<(String, Question)> =
                question_ids.into_iter().filter_map(|id| state.questions.shift_remove(&id).map(|q| (id, q))).collect();
            (document, (denials, questions))
        };
        let (denials, questions) = denials;
        for (id, approval) in denials {
            (this.options.approve)(&id, ApprovalDecision::Deny, &approval.owner_document_id, None);
            if let Some(notify) = &this.options.notify_approval_changed {
                notify(&approval.chat_id);
            }
        }
        for (id, question) in questions {
            if let Some(respond) = &this.options.respond_question {
                respond(&id, &cancelled_question(&id), &question.owner_document_id);
            }
            if let Some(notify) = &this.options.notify_approval_changed {
                notify(&question.chat_id);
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
        let (live, next, next_question) = {
            let state = lock(this);
            let live = state.streams.get(&approval.stream_id).is_some_and(|s| !s.state.is_terminal());
            let next = pending_for_stream(&state, &approval.stream_id);
            let next_question =
                if next.is_none() { pending_question_for_stream(&state, &approval.stream_id) } else { None };
            (live, next, next_question)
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
            } else if let Some(next_question) = next_question {
                // A question may share the stream's waiting_for_approval state; resolving the
                // approval must not drop the surviving prompt.
                Self::append(
                    this,
                    &approval.stream_id,
                    "question_required",
                    question_payload(&next_question),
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

    fn require_question(this: &Arc<Self>, device_id: &str, prompt_id: &str) -> HostResult<Question> {
        Self::prune(this);
        let now = (this.options.now)();
        match lock(this).questions.get(prompt_id) {
            Some(q) if q.device_id == device_id && q.expires_at > now => Ok(q.clone()),
            _ => Err(question_expired()),
        }
    }

    /// `resolveQuestion(promptId, response | "settled_by_host")`: `None` is the host's own
    /// settlement, which never calls the responder again.
    fn resolve_question(this: &Arc<Self>, prompt_id: &str, response: Option<AskUserQuestionResponse>) -> bool {
        let Some(question) = lock(this).questions.get(prompt_id).cloned() else { return false };
        let resolved = match &response {
            None => true,
            Some(response) => this
                .options
                .respond_question
                .as_ref()
                .is_some_and(|respond| respond(prompt_id, response, &question.owner_document_id)),
        };
        let (live, next_question, next_approval) = {
            let mut state = lock(this);
            state.questions.shift_remove(prompt_id);
            let live = state.streams.get(&question.stream_id).is_some_and(|s| !s.state.is_terminal());
            let next_question = pending_question_for_stream(&state, &question.stream_id);
            let next_approval =
                if next_question.is_none() { pending_for_stream(&state, &question.stream_id) } else { None };
            (live, next_question, next_approval)
        };
        if live {
            if !resolved {
                Self::append(
                    this,
                    &question.stream_id,
                    "status",
                    obj_state("reconciling"),
                    false,
                    Some(StreamState::Reconciling),
                );
            } else if let Some(next) = next_question {
                Self::append(
                    this,
                    &question.stream_id,
                    "question_required",
                    question_payload(&next),
                    false,
                    Some(StreamState::WaitingForApproval),
                );
            } else if let Some(next) = next_approval {
                // An approval may share the stream's waiting_for_approval state; resolving the
                // question must not drop the surviving prompt.
                let mut payload = Object::new();
                payload.insert("approvalId", next.approval_id.as_str().into());
                payload.insert("summary", next.summary.as_str().into());
                payload.insert("expiresAt", next.expires_at.as_str().into());
                Self::append(
                    this,
                    &question.stream_id,
                    "approval_required",
                    payload,
                    false,
                    Some(StreamState::WaitingForApproval),
                );
            } else {
                Self::append(
                    this,
                    &question.stream_id,
                    "status",
                    obj_state("running"),
                    false,
                    Some(StreamState::Running),
                );
            }
        }
        if let Some(notify) = &this.options.notify_approval_changed {
            notify(&question.chat_id);
        }
        resolved
    }

    /// The `chat:questionnaire` publish: binds the main-owned prompt to this stream and
    /// re-validates the bounded question grammar (the full prompt parser needs the renderer's
    /// `s-` stream ids).
    fn publish_question(this: &Arc<Self>, stream_id: &str, document_id: &str, payload: &Object) -> HostResult<()> {
        let unbound = || HostError::msg("The questionnaire prompt is not bound to this stream.");
        let prompt_id = bounded_text(payload.get("promptId"), 128);
        let questions = payload.get("questions").and_then(parse_ask_user_questions);
        let tool_call_id = bounded_text(payload.get("toolCallId"), 128);
        let bound = payload.get("streamId").and_then(Value::as_str) == Some(stream_id);
        let (Some(questions), false, true, false) = (questions, prompt_id.is_empty(), bound, tool_call_id.is_empty())
        else {
            return Err(unbound());
        };
        let now = (this.options.now)();
        let (device_id, chat_id) = {
            let state = lock(this);
            if state.questions.contains_key(&prompt_id) || pending_question_for_stream(&state, stream_id).is_some() {
                return Err(HostError::msg("A questionnaire is already pending on this stream."));
            }
            let s = state.streams.get(stream_id).ok_or_else(inactive)?;
            (s.device_id.clone(), s.chat_id.clone())
        };
        // The coordinator stamps the agent-facing deadline on the prompt: the phone card expires
        // when the agent stops waiting, never past the Remote question lifetime.
        let lifetime = if (this.options.is_chat_audience)(&device_id) {
            CHAT_AUDIENCE_PROMPT_LIFETIME_MS
        } else {
            QUESTION_LIFETIME_MS
        };
        let agent_deadline = payload
            .get("expiresAt")
            .and_then(Value::as_str)
            .and_then(|value| aiden_remote_proto::time::parse_rfc3339(value, "Question expiry").ok());
        let expires_at = agent_deadline.map_or(now + lifetime, |deadline| deadline.max(now).min(now + lifetime));
        let question = Question {
            stream_id: stream_id.into(),
            device_id,
            owner_document_id: document_id.into(),
            chat_id: chat_id.clone(),
            tool_call_id,
            questions,
            expires_at,
        };
        let pending = PendingQuestion {
            prompt_id: prompt_id.clone(),
            stream_id: stream_id.into(),
            chat_id: chat_id.clone(),
            tool_call_id: question.tool_call_id.clone(),
            questions: question.questions.clone(),
            expires_at: iso(expires_at),
        };
        lock(this).questions.insert(prompt_id.clone(), question);
        Self::schedule_question_expiry(this, &prompt_id, expires_at, expires_at - now);
        Self::append(
            this,
            stream_id,
            "question_required",
            question_payload(&pending),
            false,
            Some(StreamState::WaitingForApproval),
        );
        if let Some(notify) = &this.options.notify_approval_changed {
            notify(&chat_id);
        }
        Ok(())
    }

    fn schedule_question_expiry(this: &Arc<Self>, prompt_id: &str, expires_at: i64, delay: i64) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let weak = Arc::downgrade(this);
        let id = prompt_id.to_owned();
        handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(u64::try_from(delay).unwrap_or(0))).await;
            if let Some(shared) = weak.upgrade() {
                let current = lock(&shared).questions.get(&id).map(|q| q.expires_at);
                if current == Some(expires_at) {
                    // The host settles a past-deadline prompt as timed out, not closed.
                    let response = cancelled_question(&id);
                    Self::resolve_question(&shared, &id, Some(response));
                }
            }
        });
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
        if channel == "chat:questionnaire" {
            return Self::publish_question(this, stream_id, document_id, payload);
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
            // The single allowlist: only recognized kinds and declared fields survive.
            let details = crate::approval_details::project_approval_details(payload.get("details"));
            let claims_details =
                payload.get("details").and_then(Value::as_object).is_some_and(|d| d.contains_key("kind"));
            // Only the plain words cross from the host's prompt, never its preview.
            let reading = payload.get("reading").and_then(|value| {
                aiden_approvals::card_model::parse_command_reading(Some(value))
                    .map(|reading| crate::host_runs::reading_value(&reading))
            });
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
                None => {
                    tool_name != "classify" && tool_name != "generate_image" && (!claims_details || details.is_some())
                }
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
                details,
                reading,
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
                let mut removed = removed;
                removed
                    .extend(state.questions.values().filter(|q| q.stream_id == stream_id).map(|q| q.chat_id.clone()));
                state.questions.retain(|_, q| q.stream_id != stream_id);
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
