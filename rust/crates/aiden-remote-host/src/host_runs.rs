//! `main/services/host-run-registry.ts` (the journal half) and
//! `main/services/aiden-remote-host-runs.ts`: every generation run the host started, its bounded
//! event journal, and the host-authority run routes paired desktops read (`contract revision 19`).
//!
//! The desktop's attention view of the same runs (which chat is waiting on what, for the Inbox and
//! Dock badge) is `aiden_chat_orchestration::host_runs`; the desktop publishes every notification
//! to both so a phone's run is journaled here and shows there.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_approvals::card_model::{ApprovalCard, ApprovalCardInput, approval_card_allows, build_approval_card};
use aiden_json::{Object, Value};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_schedule::remote_approval::approval_schedule_card;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use indexmap::IndexMap;
use tokio::sync::watch;

use crate::error::{HostError, HostResult, ServiceError};
use crate::streams::project::{
    RunContentProjection, RunProjectionContext, RunProjectionState, is_coalescible_delta, merge_delta_payload,
    project_run_content_notification,
};
use crate::util::{BoxFut, sha256};

/// `AIDEN_REMOTE_RUN_EPOCH_HEADER`.
pub const RUN_EPOCH_HEADER: &str = "aiden-run-epoch";
/// `AIDEN_REMOTE_MAX_SSE_FRAME_BYTES`.
pub const MAX_SSE_FRAME_BYTES: usize = 1_024 * 1_024;
/// `MAX_EVENTS_PER_PULL`.
pub const MAX_EVENTS_PER_PULL: usize = 64;
/// `MAX_PROMPT_ID_LENGTH`.
pub const MAX_PROMPT_ID_LENGTH: usize = 128;
/// `MAX_APPROVAL_SUMMARY_LENGTH`.
pub const MAX_APPROVAL_SUMMARY_LENGTH: usize = 2_000;
/// `MAX_APPROVAL_PAYLOAD_BYTES`.
pub const MAX_APPROVAL_PAYLOAD_BYTES: usize = 64 * 1_024;
/// `DEFAULT_MAX_EVENTS_PER_RUN`.
pub const DEFAULT_MAX_EVENTS_PER_RUN: usize = 4_096;
/// `DEFAULT_MAX_EVENT_BYTES_PER_RUN`.
pub const DEFAULT_MAX_EVENT_BYTES_PER_RUN: usize = 4 * 1_024 * 1_024;
/// `DEFAULT_MAX_TOTAL_EVENT_BYTES`.
pub const DEFAULT_MAX_TOTAL_EVENT_BYTES: usize = 32 * 1_024 * 1_024;
/// `DEFAULT_MAX_RUNS`.
pub const DEFAULT_MAX_RUNS: usize = 128;
/// `DEFAULT_TERMINAL_RETENTION_MS`.
pub const DEFAULT_TERMINAL_RETENTION_MS: f64 = 10.0 * 60_000.0;
/// `DEFAULT_MAX_RESOLUTIONS`.
pub const DEFAULT_MAX_RESOLUTIONS: usize = 512;
/// `DEFAULT_RESOLUTION_RETENTION_MS`.
pub const DEFAULT_RESOLUTION_RETENTION_MS: f64 = 10.0 * 60_000.0;
/// `DEFAULT_DELTA_COALESCE_MS`.
pub const DEFAULT_DELTA_COALESCE_MS: f64 = 250.0;

/// `HostRunOrigin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunOrigin {
    /// The desktop window's composer.
    Renderer,
    /// A paired device.
    Remote,
    /// A headless run.
    Headless,
}

impl HostRunOrigin {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Renderer => "renderer",
            Self::Remote => "remote",
            Self::Headless => "headless",
        }
    }
}

/// `HostRunState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunState {
    /// Running.
    Working,
    /// Waiting on an approval.
    NeedsApproval,
    /// Waiting on an answer.
    NeedsInput,
    /// Finished.
    Done,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

impl HostRunState {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::NeedsApproval => "needs_approval",
            Self::NeedsInput => "needs_input",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the run is over.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// `HostRunEvent`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunEvent {
    /// Run.
    pub run_id: String,
    /// 1-based, contiguous.
    pub sequence: f64,
    /// ISO timestamp (milliseconds).
    pub timestamp: String,
    /// Event type.
    pub r#type: String,
    /// Terminal.
    pub terminal: bool,
    /// Projected payload.
    pub payload: Object,
}

impl HostRunEvent {
    /// The wire object (`runId`, `sequence`, `timestamp`, `type`, `terminal`, `payload`).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("runId", self.run_id.as_str().into());
        out.insert("sequence", self.sequence.into());
        out.insert("timestamp", self.timestamp.as_str().into());
        out.insert("type", self.r#type.as_str().into());
        out.insert("terminal", self.terminal.into());
        out.insert("payload", Value::Object(self.payload.clone()));
        Value::Object(out)
    }

    fn serialized_bytes(&self) -> usize {
        aiden_json::to_string(&self.to_value()).len()
    }
}

/// `HostRunSummary` (the wire form: ISO timestamps).
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunSummary {
    /// Run.
    pub run_id: String,
    /// Chat.
    pub chat_id: String,
    /// Who started it.
    pub origin: HostRunOrigin,
    /// Its state.
    pub state: HostRunState,
    /// ISO start.
    pub started_at: String,
    /// ISO update.
    pub updated_at: String,
    /// Newest sequence.
    pub last_sequence: f64,
    /// Pending approval ids.
    pub pending_approval_ids: Vec<String>,
    /// Pending question ids.
    pub pending_question_ids: Vec<String>,
}

impl HostRunSummary {
    /// The wire object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("runId", self.run_id.as_str().into());
        out.insert("chatId", self.chat_id.as_str().into());
        out.insert("origin", self.origin.as_str().into());
        out.insert("state", self.state.as_str().into());
        out.insert("startedAt", self.started_at.as_str().into());
        out.insert("updatedAt", self.updated_at.as_str().into());
        out.insert("lastSequence", self.last_sequence.into());
        out.insert(
            "pendingApprovalIds",
            Value::Array(self.pending_approval_ids.iter().map(|id| id.as_str().into()).collect()),
        );
        out.insert(
            "pendingQuestionIds",
            Value::Array(self.pending_question_ids.iter().map(|id| id.as_str().into()).collect()),
        );
        Value::Object(out)
    }
}

/// A prompt waiting for an answer, as journaled (`HostRunPendingPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunPendingPrompt {
    /// `approval_required` or `question_required`.
    pub r#type: String,
    /// Its payload.
    pub payload: Object,
}

/// How a prompt settled (`HostRunPromptResolution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunPromptResolution {
    /// An approval.
    Approval {
        /// `allow`, `deny`, `expired` or `cancelled`.
        decision: &'static str,
    },
    /// A question.
    Question {
        /// `answered`, `expired` or `cancelled`.
        outcome: &'static str,
    },
}

/// A remembered settlement (`HostRunResolvedPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunResolvedPrompt {
    /// Run.
    pub run_id: String,
    /// Prompt.
    pub prompt_id: String,
    /// How it settled.
    pub resolution: HostRunPromptResolution,
    /// ISO when.
    pub resolved_at: String,
}

/// `HostRunRead`.
#[derive(Debug, Clone, PartialEq)]
pub enum HostRunRead {
    /// Events after the cursor.
    Events {
        /// Epoch.
        epoch: String,
        /// The events.
        events: Vec<HostRunEvent>,
        /// The run.
        summary: HostRunSummary,
    },
    /// The cursor fell behind retention.
    SnapshotRequired {
        /// Epoch.
        epoch: String,
        /// The run.
        summary: HostRunSummary,
        /// The oldest retained sequence (`nextSequence - 1` resumes).
        next_sequence: f64,
        /// Every pending prompt, arrival order.
        prompts: Vec<HostRunPendingPrompt>,
        /// The bounded transcript head, for a checkpoint join.
        transcript: Option<Object>,
    },
}

/// Registry options (`HostRunRegistryOptions`).
#[derive(Clone)]
pub struct HostRunOptions {
    /// Wall clock, epoch ms.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// The process-lifetime epoch.
    pub epoch: Option<String>,
    /// Events per run.
    pub max_events_per_run: usize,
    /// Bytes per run.
    pub max_event_bytes_per_run: usize,
    /// Bytes across runs.
    pub max_total_event_bytes: usize,
    /// Runs retained.
    pub max_runs: usize,
    /// Terminal retention.
    pub terminal_retention_ms: f64,
    /// Resolutions remembered.
    pub max_resolutions: usize,
    /// Resolution retention.
    pub resolution_retention_ms: f64,
    /// Delta folding window; `0` disables it.
    pub delta_coalesce_ms: f64,
}

impl HostRunOptions {
    /// The TS defaults.
    pub fn new(now: Arc<dyn Fn() -> f64 + Send + Sync>) -> Self {
        Self {
            now,
            epoch: None,
            max_events_per_run: DEFAULT_MAX_EVENTS_PER_RUN,
            max_event_bytes_per_run: DEFAULT_MAX_EVENT_BYTES_PER_RUN,
            max_total_event_bytes: DEFAULT_MAX_TOTAL_EVENT_BYTES,
            max_runs: DEFAULT_MAX_RUNS,
            terminal_retention_ms: DEFAULT_TERMINAL_RETENTION_MS,
            max_resolutions: DEFAULT_MAX_RESOLUTIONS,
            resolution_retention_ms: DEFAULT_RESOLUTION_RETENTION_MS,
            delta_coalesce_ms: DEFAULT_DELTA_COALESCE_MS,
        }
    }
}

struct PendingEvent {
    r#type: String,
    payload: Object,
    terminal: bool,
    outcome: Option<HostRunState>,
}

/// `RunTranscriptCheckpoint`: content that already passed the public projection.
#[derive(Debug, Clone)]
struct TranscriptCheckpoint {
    text: Option<String>,
    reasoning: Option<String>,
    timeline: Option<Value>,
}

impl TranscriptCheckpoint {
    fn new() -> Self {
        Self { text: Some(String::new()), reasoning: Some(String::new()), timeline: None }
    }

    fn apply(&mut self, r#type: &str, payload: &Object) {
        match r#type {
            "text_delta" | "reasoning_delta" => {
                let key = if r#type == "text_delta" { &mut self.text } else { &mut self.reasoning };
                if let Some(prefix) = key.clone()
                    && let Some(text) = payload.get("text").and_then(Value::as_str)
                {
                    let length = utf16_len(&prefix) + utf16_len(text);
                    *key = (length <= 32_768).then(|| format!("{prefix}{text}"));
                }
            }
            "timeline" => self.set_timeline(payload.get("timeline")),
            "snapshot" => {
                if payload.get("reason").and_then(Value::as_str) == Some("gap") {
                    self.text = bounded_prefix(payload.get("replyText"));
                    self.reasoning = bounded_prefix(payload.get("replyReasoning"));
                    self.set_timeline(payload.get("timeline"));
                } else {
                    self.text = Some(String::new());
                    self.reasoning = Some(String::new());
                    self.timeline = None;
                }
            }
            _ => {}
        }
    }

    fn set_timeline(&mut self, value: Option<&Value>) {
        self.timeline = value
            .and_then(|value| {
                aiden_generation_core::timeline::parse_generation_timeline_value(
                    value,
                    None,
                    None,
                    &crate::recaps::HostRecaps,
                )
            })
            .filter(|timeline| aiden_json::to_string(timeline).len() <= 128 * 1_024);
    }

    fn payload(&self) -> Object {
        let mut out = Object::new();
        if let Some(text) = &self.text {
            out.insert("replyText", text.as_str().into());
        }
        if let Some(reasoning) = &self.reasoning {
            out.insert("replyReasoning", reasoning.as_str().into());
        }
        if let Some(timeline) = &self.timeline {
            out.insert("timeline", timeline.clone());
        }
        out
    }
}

fn bounded_prefix(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| utf16_len(text) <= 32_768).map(str::to_owned)
}

/// JavaScript `String.prototype.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

struct RunRecord {
    run_id: String,
    chat_id: String,
    origin: HostRunOrigin,
    state: HostRunState,
    started_at: f64,
    updated_at: f64,
    last_sequence: f64,
    events: VecDeque<HostRunEvent>,
    event_bytes: usize,
    pending_approval_ids: Vec<String>,
    pending_question_ids: Vec<String>,
    prompts: IndexMap<String, HostRunPendingPrompt>,
    prompt_raised_at: HashMap<String, f64>,
    projection: RunProjectionState,
    transcript: TranscriptCheckpoint,
    recording_ids: Option<HashSet<String>>,
    open_delta: Option<(f64, f64)>,
}

struct State {
    runs: IndexMap<String, RunRecord>,
    prompt_runs: HashMap<String, String>,
    resolutions: IndexMap<String, (HostRunResolvedPrompt, f64)>,
    total_event_bytes: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

static NEXT_EPOCH_ID: AtomicU64 = AtomicU64::new(0);

type RunWakeSubscriber = (u64, String, Arc<dyn Fn() + Send + Sync>);

/// `hostRunRegistry`: the bounded journal of every run.
pub struct HostRunRegistry {
    options: HostRunOptions,
    state: Mutex<State>,
    epoch: String,
    version: watch::Sender<u64>,
    listeners: Arc<Mutex<Vec<(u64, RunChangeListener)>>>,
    subscribers: Arc<Mutex<Vec<RunWakeSubscriber>>>,
    next_listener: AtomicU64,
}

impl std::fmt::Debug for HostRunRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRunRegistry").field("runs", &lock(&self.state).runs.len()).finish_non_exhaustive()
    }
}

/// `runProjectionForDevice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunProjection {
    /// A desktop controller: full details.
    Full,
    /// A desktop observer: the summary.
    Observer,
    /// A phone.
    Phone,
    /// A phone with schedule cards.
    PhoneSchedule,
    /// A phone with typed cards.
    PhoneCards,
    /// A phone with schedule cards and typed cards.
    PhoneScheduleCards,
    /// A phone with cards and plain words.
    PhoneCardsWords,
    /// A phone with schedule cards, cards and plain words.
    PhoneScheduleCardsWords,
}

impl RunProjection {
    /// Whether the projection carries a typed card.
    fn cards(self) -> bool {
        matches!(
            self,
            Self::PhoneCards | Self::PhoneScheduleCards | Self::PhoneCardsWords | Self::PhoneScheduleCardsWords
        )
    }

    /// Whether the projection carries the command's plain words.
    fn words(self) -> bool {
        matches!(self, Self::PhoneCardsWords | Self::PhoneScheduleCardsWords)
    }

    /// Whether the projection carries the schedule card.
    fn schedule(self) -> bool {
        matches!(self, Self::PhoneSchedule | Self::PhoneScheduleCards | Self::PhoneScheduleCardsWords)
    }
}

/// A reader of run streams.
#[derive(Debug, Clone)]
pub struct RunDevice {
    /// Device id.
    pub id: String,
    /// Its grants.
    pub capabilities: Vec<Capability>,
    /// Its paired type (`None` when unknown, which is a desktop).
    pub device_type: Option<String>,
}

impl RunDevice {
    fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// `isPhoneRunDevice`.
pub fn is_phone_run_device(device: &RunDevice) -> bool {
    device.device_type.as_deref().is_some_and(|kind| kind != "mac" && kind != "linux")
}

/// `runProjectionForDevice`.
pub fn run_projection_for_device(device: &RunDevice) -> RunProjection {
    if is_phone_run_device(device) {
        let schedule = device.has(Capability::ScheduleCards) && device.has(Capability::ScheduleRead);
        let cards = device.has(Capability::ApprovalCards);
        let words = cards && device.has(Capability::ApprovalPlainWords);
        return if schedule {
            if words {
                RunProjection::PhoneScheduleCardsWords
            } else if cards {
                RunProjection::PhoneScheduleCards
            } else {
                RunProjection::PhoneSchedule
            }
        } else if words {
            RunProjection::PhoneCardsWords
        } else if cards {
            RunProjection::PhoneCards
        } else {
            RunProjection::Phone
        };
    }
    if device.has(Capability::RunsControl) { RunProjection::Full } else { RunProjection::Observer }
}

/// The ISO timestamp for `ms` (`Date.prototype.toISOString`).
pub fn iso(ms: f64) -> String {
    #[allow(clippy::cast_possible_truncation, reason = "epoch millis fit i64 for every real clock")]
    let ms = ms as i64;
    aiden_remote_proto::time::iso_millis(ms).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned())
}

fn prompt_id(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.encode_utf16().count() <= MAX_PROMPT_ID_LENGTH)
        .map(str::to_owned)
}

fn known_scopes(value: Option<&Value>) -> Option<Vec<String>> {
    let values = value?.as_array()?;
    let mut scopes: Vec<String> = Vec::new();
    for value in values {
        let Some(scope) = aiden_shared::tool_approval_scope::parse_tool_approval_scope(value) else { continue };
        let name = scope.as_str().to_owned();
        if !scopes.contains(&name) {
            scopes.push(name);
        }
    }
    (!scopes.is_empty()).then_some(scopes)
}

fn bounded(value: Option<&Value>, maximum: usize) -> String {
    value.and_then(Value::as_str).map_or_else(String::new, |text| bounded_js_text(text, maximum))
}

/// `boundedText`: truncate to `maximum` UTF-16 units without splitting a pair.
pub fn bounded_js_text(text: &str, maximum: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for character in text.chars() {
        let units = character.len_utf16();
        if count + units > maximum {
            break;
        }
        out.push(character);
        count += units;
    }
    out
}

/// `reading` on the wire (`{ explanation?, tags? }`).
pub fn reading_value(reading: &aiden_approvals::card_model::CommandReading) -> Value {
    let mut out = Object::new();
    if let Some(explanation) = &reading.explanation {
        out.insert("explanation", explanation.as_str().into());
    }
    out.insert("tags", tags_value(&reading.tags));
    Value::Object(out)
}

/// `tags` on the wire (`[{ label, tone }]`).
pub fn tags_value(tags: &[aiden_approvals::card_model::CommandTag]) -> Value {
    Value::Array(
        tags.iter()
            .map(|tag| {
                let mut entry = Object::new();
                entry.insert("label", tag.label.as_str().into());
                entry.insert("tone", tag.tone.into());
                Value::Object(entry)
            })
            .collect(),
    )
}

/// `projectApprovalDetails`: only recognized kinds and declared fields are journaled.
pub fn project_approval_details(value: Option<&Value>) -> Option<Value> {
    crate::approval_details::project_approval_details(value)
}

impl HostRunRegistry {
    /// A new registry.
    pub fn new(options: HostRunOptions) -> Self {
        let now = (options.now)();
        let epoch = options.epoch.clone().unwrap_or_else(|| {
            let seq = NEXT_EPOCH_ID.fetch_add(1, Ordering::SeqCst) + 1;
            format!("epoch-{seq}-{}", iso(now))
        });
        Self {
            options,
            state: Mutex::new(State {
                runs: IndexMap::new(),
                prompt_runs: HashMap::new(),
                resolutions: IndexMap::new(),
                total_event_bytes: 0,
            }),
            epoch,
            version: watch::channel(0).0,
            listeners: Arc::default(),
            subscribers: Arc::default(),
            next_listener: AtomicU64::new(0),
        }
    }

    /// `epoch`.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    fn now(&self) -> f64 {
        (self.options.now)()
    }

    fn max_approval_payload_bytes(&self) -> usize {
        usize::min(MAX_APPROVAL_PAYLOAD_BYTES, self.options.max_event_bytes_per_run / 2)
            .min(self.options.max_total_event_bytes / (2 * self.options.max_runs.max(1)))
    }

    /// `begin({ runId, chatId, origin })`.
    pub fn begin(&self, run_id: &str, chat_id: &str, origin: HostRunOrigin) {
        self.prune_expired();
        {
            let state = lock(&self.state);
            if state.runs.contains_key(run_id) {
                return;
            }
        }
        loop {
            let victim = {
                let state = lock(&self.state);
                if state.runs.len() < self.options.max_runs { None } else { state.oldest_evictable() }
            };
            match victim {
                Some(victim) => self.remove(&victim),
                None => break,
            }
        }
        let now = self.now();
        let mut run = RunRecord {
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            origin,
            state: HostRunState::Working,
            started_at: now,
            updated_at: now,
            last_sequence: 0.0,
            events: VecDeque::new(),
            event_bytes: 0,
            pending_approval_ids: Vec::new(),
            pending_question_ids: Vec::new(),
            prompts: IndexMap::new(),
            prompt_raised_at: HashMap::new(),
            projection: RunProjectionState::default(),
            transcript: TranscriptCheckpoint::new(),
            recording_ids: None,
            open_delta: None,
        };
        let mut pending = Object::new();
        pending.insert("chatId", chat_id.into());
        pending.insert("origin", origin.as_str().into());
        let pending =
            PendingEvent { r#type: "run_started".to_owned(), payload: pending, terminal: false, outcome: None };
        let mut state = lock(&self.state);
        let evicted = self.append(&mut state, &mut run, &pending, now);
        state.runs.insert(run_id.to_owned(), run);
        drop(state);
        for summary in evicted {
            self.wake_run(&summary.run_id);
            self.notify_summary(&summary, true);
        }
        self.notify_change(run_id, false);
        self.wake_run(run_id);
    }

    /// `publish(runId, channel, rawPayload)`.
    pub fn publish(&self, run_id: &str, channel: &str, raw_payload: &Value) {
        self.prune_expired();
        let payload = raw_payload.as_object().cloned().unwrap_or_default();
        let mut state = lock(&self.state);
        let Some(mut run) = state.runs.shift_remove(run_id) else { return };
        if run.state.is_terminal() {
            state.runs.insert(run_id.to_owned(), run);
            return;
        }
        let mut approval_id: Option<String> = None;
        let mut question_id: Option<String> = None;
        let pending = if channel == "chat:approval" {
            let Some(id) = prompt_id(payload.get("approvalId")) else {
                state.runs.insert(run_id.to_owned(), run);
                return;
            };
            if state.prompt_runs.contains_key(&id) {
                state.runs.insert(run_id.to_owned(), run);
                return;
            }
            approval_id = Some(id.clone());
            Some(self.approval_event(&payload, &id))
        } else if channel == "chat:questionnaire" {
            let Some(id) = prompt_id(payload.get("promptId")) else {
                state.runs.insert(run_id.to_owned(), run);
                return;
            };
            if state.prompt_runs.contains_key(&id) {
                state.runs.insert(run_id.to_owned(), run);
                return;
            }
            question_id = Some(id.clone());
            question_event(&payload, &id)
        } else {
            let context = RunProjectionContext {
                chat_id: &run.chat_id,
                turn_id: &run.run_id,
                last_sequence: run.last_sequence.max(0.0) as u64,
                cancel_requested: false,
                cancellation_source: "server",
            };
            match project_run_content_notification(&mut run.projection, channel, &payload, &context) {
                RunContentProjection::Event(projected) => Some(PendingEvent {
                    r#type: projected.event_type.to_owned(),
                    payload: projected.payload,
                    terminal: projected.terminal,
                    outcome: projected.terminal.then(|| outcome_for(projected.state)).flatten(),
                }),
                _ => None,
            }
        };
        let Some(pending) = pending else {
            state.runs.insert(run_id.to_owned(), run);
            return;
        };
        let now = self.now();
        if let Some(id) = &approval_id {
            run.pending_approval_ids.push(id.clone());
            state.prompt_runs.insert(id.clone(), run.run_id.clone());
            run.prompts.insert(
                id.clone(),
                HostRunPendingPrompt { r#type: "approval_required".to_owned(), payload: pending.payload.clone() },
            );
            run.prompt_raised_at.insert(id.clone(), now);
        }
        if let Some(id) = &question_id {
            run.pending_question_ids.push(id.clone());
            state.prompt_runs.insert(id.clone(), run.run_id.clone());
            run.prompts.insert(
                id.clone(),
                HostRunPendingPrompt { r#type: "question_required".to_owned(), payload: pending.payload.clone() },
            );
            run.prompt_raised_at.insert(id.clone(), now);
        }
        let attention = approval_id.is_some() || question_id.is_some();
        let (changed, evicted) = self.commit(&mut state, &mut run, &pending, attention, now);
        state.runs.insert(run_id.to_owned(), run);
        drop(state);
        for summary in evicted {
            self.wake_run(&summary.run_id);
            self.notify_summary(&summary, true);
        }
        if changed {
            self.notify_change(run_id, false);
        }
        self.wake_run(run_id);
    }

    fn approval_event(&self, payload: &Object, approval_id: &str) -> PendingEvent {
        let scopes = known_scopes(payload.get("scopes"));
        let summary = bounded(payload.get("summary"), MAX_APPROVAL_SUMMARY_LENGTH);
        let mut prompt = Object::new();
        prompt.insert("approvalId", approval_id.into());
        prompt.insert(
            "summary",
            if summary.is_empty() { "Aiden needs approval.".to_owned() } else { summary.clone() }.into(),
        );
        let tool_call_id = bounded(payload.get("toolCallId"), 128);
        prompt.insert("toolCallId", tool_call_id.into());
        let tool_name = bounded(payload.get("toolName"), 120);
        prompt.insert("toolName", if tool_name.is_empty() { "Tool".to_owned() } else { tool_name }.into());
        if let Some(scopes) = &scopes {
            prompt.insert("scopes", Value::Array(scopes.iter().map(|scope| scope.as_str().into()).collect()));
        }
        if let Some(reading) = aiden_approvals::card_model::parse_command_reading(payload.get("reading")) {
            prompt.insert("reading", reading_value(&reading));
        }
        // A shortened summary hides part of what would be allowed: withhold it.
        let shortened = payload
            .get("summary")
            .and_then(Value::as_str)
            .is_some_and(|original| utf16_len(&summary) < utf16_len(original));
        if shortened {
            prompt.insert("detailsOmitted", true.into());
            return PendingEvent {
                r#type: "approval_required".into(),
                payload: prompt,
                terminal: false,
                outcome: None,
            };
        }
        let supplied = payload.get("details").is_some_and(Value::is_object);
        let Some(details) = project_approval_details(payload.get("details")) else {
            if supplied {
                prompt.insert("detailsOmitted", true.into());
            }
            return PendingEvent {
                r#type: "approval_required".into(),
                payload: prompt,
                terminal: false,
                outcome: None,
            };
        };
        prompt.insert("details", details);
        let fits = aiden_json::to_string(&Value::Object(prompt.clone())).len() <= self.max_approval_payload_bytes();
        if !fits {
            prompt.remove("details");
            prompt.insert("detailsOmitted", true.into());
        }
        PendingEvent { r#type: "approval_required".into(), payload: prompt, terminal: false, outcome: None }
    }

    /// `resolveAttention(id, resolution)`.
    pub fn resolve_attention(&self, id: &str, resolution: Option<HostRunPromptResolution>) {
        let mut state = lock(&self.state);
        let Some(run_id) = state.prompt_runs.remove(id) else { return };
        let now = self.now();
        let Some(mut run) = state.runs.shift_remove(&run_id) else { return };
        run.prompts.shift_remove(id);
        run.prompt_raised_at.remove(id);
        if let Some(index) = run.pending_approval_ids.iter().position(|pending| pending == id) {
            run.pending_approval_ids.remove(index);
            let decision = match resolution {
                Some(HostRunPromptResolution::Approval { decision }) => Some(decision),
                _ => None,
            };
            if let Some(resolution) = resolution {
                remember(&mut state, id, &run_id, Some(resolution), now);
            } else {
                remember(&mut state, id, &run_id, None, now);
            }
            let mut payload = Object::new();
            payload.insert("approvalId", id.into());
            if let Some(decision) = decision {
                payload.insert("decision", decision.into());
            }
            let pending = PendingEvent { r#type: "approval_resolved".into(), payload, terminal: false, outcome: None };
            let (changed, evicted) = commit_locked(self, &mut state, &mut run, &pending, true, now);
            state.runs.insert(run_id.clone(), run);
            drop(state);
            for summary in evicted {
                self.wake_run(&summary.run_id);
                self.notify_summary(&summary, true);
            }
            if changed {
                self.notify_change(&run_id, false);
            }
            self.wake_run(&run_id);
            return;
        }
        let Some(index) = run.pending_question_ids.iter().position(|pending| pending == id) else {
            state.runs.insert(run_id, run);
            return;
        };
        run.pending_question_ids.remove(index);
        let outcome = match resolution {
            Some(HostRunPromptResolution::Question { outcome }) => Some(outcome),
            _ => None,
        };
        remember(&mut state, id, &run_id, resolution, now);
        let mut payload = Object::new();
        payload.insert("promptId", id.into());
        if let Some(outcome) = outcome {
            payload.insert("outcome", outcome.into());
        }
        let pending = PendingEvent { r#type: "question_resolved".into(), payload, terminal: false, outcome: None };
        let (changed, evicted) = commit_locked(self, &mut state, &mut run, &pending, true, now);
        state.runs.insert(run_id.clone(), run);
        drop(state);
        for summary in evicted {
            self.wake_run(&summary.run_id);
            self.notify_summary(&summary, true);
        }
        if changed {
            self.notify_change(&run_id, false);
        }
        self.wake_run(&run_id);
    }

    /// `runForPrompt(id)`.
    pub fn run_for_prompt(&self, id: &str) -> Option<String> {
        self.prune_resolutions();
        let state = lock(&self.state);
        if let Some(run_id) = state.prompt_runs.get(id) {
            return Some(run_id.clone());
        }
        state.resolutions.get(id).map(|(entry, _)| entry.run_id.clone())
    }

    /// `pendingPrompt(id)`.
    pub fn pending_prompt(&self, id: &str) -> Option<HostRunPendingPrompt> {
        let state = lock(&self.state);
        let run_id = state.prompt_runs.get(id)?;
        state.runs.get(run_id)?.prompts.get(id).cloned()
    }

    /// `promptRaisedAt(id)`.
    pub fn prompt_raised_at(&self, id: &str) -> Option<f64> {
        let state = lock(&self.state);
        let run_id = state.prompt_runs.get(id)?;
        state.runs.get(run_id)?.prompt_raised_at.get(id).copied()
    }

    /// `resolution(id)`.
    pub fn resolution(&self, id: &str) -> Option<HostRunResolvedPrompt> {
        self.prune_resolutions();
        lock(&self.state).resolutions.get(id).map(|(entry, _)| entry.clone())
    }

    /// `settle(runId)`.
    pub fn settle(&self, run_id: &str) {
        self.prune_expired();
        let mut state = lock(&self.state);
        let now = self.now();
        let Some(mut run) = state.runs.shift_remove(run_id) else { return };
        if run.state.is_terminal() {
            state.runs.insert(run_id.to_owned(), run);
            return;
        }
        let mut payload = Object::new();
        payload.insert("code", "run_ended_without_outcome".into());
        payload.insert("message", "The run ended without reporting an outcome.".into());
        let pending =
            PendingEvent { r#type: "error".into(), payload, terminal: true, outcome: Some(HostRunState::Failed) };
        let (_, evicted) = commit_locked(self, &mut state, &mut run, &pending, true, now);
        state.runs.insert(run_id.to_owned(), run);
        drop(state);
        for summary in evicted {
            self.wake_run(&summary.run_id);
            self.notify_summary(&summary, true);
        }
        self.notify_change(run_id, false);
        self.wake_run(run_id);
    }

    /// `summary(runId)`.
    pub fn summary(&self, run_id: &str) -> Option<HostRunSummary> {
        self.prune_expired();
        lock(&self.state).runs.get(run_id).map(summarize)
    }

    /// `currentRunForChat(chatId)`.
    pub fn current_run_for_chat(&self, chat_id: &str) -> Option<HostRunSummary> {
        self.prune_expired();
        let state = lock(&self.state);
        let mut newest: Option<&RunRecord> = None;
        for run in state.runs.values() {
            if run.chat_id != chat_id {
                continue;
            }
            let replace = newest.is_none_or(|previous| {
                run.started_at > previous.started_at
                    || (run.started_at == previous.started_at && run.run_id > previous.run_id)
            });
            if replace {
                newest = Some(run);
            }
        }
        newest.map(summarize)
    }

    /// `list()`.
    pub fn list(&self) -> Vec<HostRunSummary> {
        self.prune_expired();
        lock(&self.state).runs.values().map(summarize).collect()
    }

    /// `chatRunNamesRecording(chatId, recordingId)`.
    pub fn chat_run_names_recording(&self, chat_id: &str, recording_id: &str) -> bool {
        self.prune_expired();
        lock(&self.state).runs.values().any(|run| {
            run.chat_id == chat_id && run.recording_ids.as_ref().is_some_and(|ids| ids.contains(recording_id))
        })
    }

    /// `read(runId, afterSequence, limit, checkpoint)`.
    pub fn read(
        &self,
        run_id: &str,
        after_sequence: f64,
        limit: Option<usize>,
        checkpoint: bool,
    ) -> HostResult<HostRunRead> {
        self.prune_expired();
        let mut state = lock(&self.state);
        let Some(run) = state.runs.get_mut(run_id) else {
            return Err(HostError::msg("Unknown host run."));
        };
        if !after_sequence.is_finite()
            || after_sequence < 0.0
            || after_sequence.fract() != 0.0
            || after_sequence > run.last_sequence
        {
            return Err(HostError::msg("The run cursor is outside its journal."));
        }
        let summary = summarize(run);
        let first_retained = run.events.front().map_or(run.last_sequence + 1.0, |event| event.sequence);
        let missed = after_sequence < first_retained - 1.0;
        let long_run = after_sequence == 0.0
            && run.last_sequence >= 64.0
            && run.transcript.timeline.is_some()
            && run.transcript.text.is_some()
            && run.transcript.reasoning.is_some();
        let at_head = checkpoint && !run.state.is_terminal() && (missed || long_run);
        if missed || at_head {
            if at_head {
                run.open_delta = None;
            }
            let next_sequence = if at_head { run.last_sequence + 1.0 } else { first_retained };
            return Ok(HostRunRead::SnapshotRequired {
                epoch: self.epoch.clone(),
                summary,
                next_sequence,
                prompts: run.prompts.values().cloned().collect(),
                transcript: at_head.then(|| run.transcript.payload()),
            });
        }
        let start = (after_sequence - (first_retained - 1.0)) as usize;
        let end = match limit {
            Some(limit) => start + limit.max(1),
            None => run.events.len(),
        };
        let events: Vec<HostRunEvent> =
            run.events.iter().skip(start).take(end.saturating_sub(start)).cloned().collect();
        if !events.is_empty() {
            run.open_delta = None;
        }
        Ok(HostRunRead::Events { epoch: self.epoch.clone(), events, summary })
    }

    /// A receiver woken on every journal change.
    pub fn subscribe_version(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    /// `subscribe(runId, wake)`: returns the unsubscribe. Wakes synchronously per append for `run_id`.
    pub fn subscribe(&self, run_id: &str, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.subscribers).push((id, run_id.to_owned(), wake));
        let subscribers = Arc::clone(&self.subscribers);
        Box::new(move || {
            lock(&subscribers).retain(|(sub_id, _, _)| *sub_id != id);
        })
    }

    /// `onChange(listener)`: returns the unsubscribe.
    pub fn on_change(&self, listener: RunChangeListener) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.listeners).push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            lock(&listeners).retain(|(listener_id, _)| *listener_id != id);
        })
    }

    fn wake(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    fn wake_run(&self, run_id: &str) {
        self.wake();
        let subs: Vec<Arc<dyn Fn() + Send + Sync>> = lock(&self.subscribers)
            .iter()
            .filter(|(_, target, _)| target == run_id)
            .map(|(_, _, wake)| Arc::clone(wake))
            .collect();
        for wake in subs {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake())));
        }
    }

    fn notify_summary(&self, summary: &HostRunSummary, removed: bool) {
        let listeners: Vec<_> = lock(&self.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(summary, removed))));
        }
    }

    fn notify_change(&self, run_id: &str, removed: bool) {
        let summary = lock(&self.state).runs.get(run_id).map(summarize);
        let Some(summary) = summary else { return };
        self.notify_summary(&summary, removed);
    }

    /// `remove(runId)`.
    pub fn remove(&self, run_id: &str) {
        let mut state = lock(&self.state);
        let Some(run) = state.runs.shift_remove(run_id) else { return };
        for id in run.pending_approval_ids.iter().chain(run.pending_question_ids.iter()) {
            state.prompt_runs.remove(id);
        }
        state.total_event_bytes = state.total_event_bytes.saturating_sub(run.event_bytes);
        let summary = summarize(&run);
        drop(state);
        self.wake_run(run_id);
        self.notify_summary(&summary, true);
    }

    fn prune_resolutions(&self) {
        let mut state = lock(&self.state);
        prune_resolutions_locked(
            &mut state,
            self.options.max_resolutions,
            self.now() - self.options.resolution_retention_ms,
        );
    }

    fn prune_expired(&self) {
        let cutoff = self.now() - self.options.terminal_retention_ms;
        let expired: Vec<String> = lock(&self.state)
            .runs
            .values()
            .filter(|run| run.state.is_terminal() && run.updated_at < cutoff)
            .map(|run| run.run_id.clone())
            .collect();
        for run_id in expired {
            self.remove(&run_id);
        }
        self.prune_resolutions();
    }

    /// Append, settle the state, then announce any change. Returns `(changed, evicted_summaries)`.
    fn commit(
        &self,
        state: &mut State,
        run: &mut RunRecord,
        pending: &PendingEvent,
        attention_changed: bool,
        now: f64,
    ) -> (bool, Vec<HostRunSummary>) {
        commit_locked(self, state, run, pending, attention_changed, now)
    }

    /// `append`: journal the event, folding an unread delta tail. Returns evicted terminal summaries.
    fn append(&self, state: &mut State, run: &mut RunRecord, pending: &PendingEvent, now: f64) -> Vec<HostRunSummary> {
        run.transcript.apply(&pending.r#type, &pending.payload);
        if !pending.terminal
            && let Some(evicted) = self.extend_open_delta(state, run, pending, now)
        {
            return evicted;
        }
        let event = HostRunEvent {
            run_id: run.run_id.clone(),
            sequence: run.last_sequence + 1.0,
            timestamp: iso(now),
            r#type: pending.r#type.clone(),
            terminal: pending.terminal,
            payload: pending.payload.clone(),
        };
        run.last_sequence = event.sequence;
        run.updated_at = now;
        run.open_delta = is_coalescible_delta(&event.r#type).then_some((event.sequence, now));
        let bytes = event.serialized_bytes();
        add_bytes(state, run, bytes as isize);
        run.events.push_back(event);
        self.trim_run(state, run)
    }

    fn extend_open_delta(
        &self,
        state: &mut State,
        run: &mut RunRecord,
        pending: &PendingEvent,
        now: f64,
    ) -> Option<Vec<HostRunSummary>> {
        let (sequence, opened_at) = run.open_delta?;
        let tail = run.events.back()?;
        if tail.sequence != sequence || tail.r#type != pending.r#type {
            return None;
        }
        if now - opened_at >= self.options.delta_coalesce_ms {
            return None;
        }
        let merged = merge_delta_payload(&pending.r#type, &tail.payload, &pending.payload)?;
        let mut event = tail.clone();
        event.payload = merged;
        let bytes = event.serialized_bytes();
        if bytes > crate::streams::project::MAX_COALESCED_DELTA_EVENT_BYTES {
            return None;
        }
        let previous = tail.serialized_bytes();
        run.updated_at = now;
        add_bytes(state, run, bytes as isize - previous as isize);
        run.events.pop_back();
        run.events.push_back(event);
        Some(self.trim_run(state, run))
    }

    fn trim_run(&self, state: &mut State, run: &mut RunRecord) -> Vec<HostRunSummary> {
        while run.events.len() > self.options.max_events_per_run
            || (run.event_bytes > self.options.max_event_bytes_per_run && run.events.len() > 1)
        {
            drop_oldest(state, run);
        }
        self.enforce_total_budget(state, run)
    }

    fn enforce_total_budget(&self, state: &mut State, current: &mut RunRecord) -> Vec<HostRunSummary> {
        let mut evicted = Vec::new();
        if state.total_event_bytes <= self.options.max_total_event_bytes {
            return evicted;
        }
        let mut terminal: Vec<String> = state
            .runs
            .values()
            .filter(|run| run.run_id != current.run_id && run.state.is_terminal())
            .map(|run| run.run_id.clone())
            .collect();
        terminal.sort_by(|left, right| {
            let left = state.runs.get(left).map_or(0.0, |run| run.updated_at);
            let right = state.runs.get(right).map_or(0.0, |run| run.updated_at);
            left.partial_cmp(&right).unwrap_or(std::cmp::Ordering::Equal)
        });
        for run_id in terminal {
            let Some(run) = state.runs.shift_remove(&run_id) else { continue };
            for id in run.pending_approval_ids.iter().chain(run.pending_question_ids.iter()) {
                state.prompt_runs.remove(id);
            }
            state.total_event_bytes = state.total_event_bytes.saturating_sub(run.event_bytes);
            evicted.push(summarize(&run));
            if state.total_event_bytes <= self.options.max_total_event_bytes {
                return evicted;
            }
        }
        loop {
            if state.total_event_bytes <= self.options.max_total_event_bytes {
                return evicted;
            }
            let other = state
                .runs
                .values()
                .filter(|run| run.events.len() > 1)
                .max_by(|left, right| {
                    let live = |run: &RunRecord| !run.state.is_terminal();
                    live(left).cmp(&live(right)).then(left.event_bytes.cmp(&right.event_bytes))
                })
                .map(|run| (run.run_id.clone(), !run.state.is_terminal(), run.event_bytes));
            let current_eligible = current.events.len() > 1;
            let trim_current = match (&other, current_eligible) {
                (None, false) => return evicted,
                (None, true) => true,
                (Some(_), false) => false,
                (Some((_, other_live, other_bytes)), true) => {
                    let cur_live = !current.state.is_terminal();
                    (cur_live, current.event_bytes) >= (*other_live, *other_bytes)
                }
            };
            if trim_current {
                drop_oldest(state, current);
            } else if let Some((candidate, _, _)) = other
                && let Some(mut run) = state.runs.shift_remove(&candidate)
            {
                drop_oldest(state, &mut run);
                state.runs.insert(candidate, run);
            }
        }
    }
}

fn prune_resolutions_locked(state: &mut State, maximum: usize, cutoff: f64) {
    state.resolutions.retain(|_, (_, at)| *at >= cutoff);
    while state.resolutions.len() > maximum {
        state.resolutions.shift_remove_index(0);
    }
}

fn remember(state: &mut State, prompt_id: &str, run_id: &str, resolution: Option<HostRunPromptResolution>, now: f64) {
    let Some(resolution) = resolution else { return };
    state.resolutions.shift_remove(prompt_id);
    let entry = HostRunResolvedPrompt {
        run_id: run_id.to_owned(),
        prompt_id: prompt_id.to_owned(),
        resolution,
        resolved_at: iso(now),
    };
    state.resolutions.insert(prompt_id.to_owned(), (entry, now));
}

fn outcome_for(state: crate::streams::project::StreamState) -> Option<HostRunState> {
    use crate::streams::project::StreamState;
    match state {
        StreamState::Done => Some(HostRunState::Done),
        StreamState::Cancelled => Some(HostRunState::Cancelled),
        StreamState::Error | StreamState::Interrupted => Some(HostRunState::Failed),
        _ => None,
    }
}

fn commit_locked(
    registry: &HostRunRegistry,
    state: &mut State,
    run: &mut RunRecord,
    pending: &PendingEvent,
    attention_changed: bool,
    now: f64,
) -> (bool, Vec<HostRunSummary>) {
    let previous = run.state;
    let mut attention_changed = attention_changed;
    if pending.terminal {
        let mut ids: Vec<String> = run.pending_approval_ids.clone();
        ids.extend(run.pending_question_ids.iter().cloned());
        run.prompts.clear();
        run.prompt_raised_at.clear();
        attention_changed |= !ids.is_empty();
        run.pending_approval_ids.clear();
        run.pending_question_ids.clear();
        run.state = pending.outcome.unwrap_or(HostRunState::Failed);
        // The prompt index lives in the registry state; drop the terminal run's prompts there.
        for id in ids {
            state.prompt_runs.remove(&id);
        }
    } else if !run.pending_approval_ids.is_empty() {
        run.state = HostRunState::NeedsApproval;
    } else if !run.pending_question_ids.is_empty() {
        run.state = HostRunState::NeedsInput;
    } else {
        run.state = HostRunState::Working;
    }
    if pending.r#type == "timeline"
        && let Some(timeline) = pending.payload.get("timeline")
        && let Some(parsed) = aiden_generation_core::timeline::parse_generation_timeline_value(
            timeline,
            None,
            None,
            &crate::recaps::HostRecaps,
        )
        && let Some(steps) = parsed.get("steps").and_then(Value::as_array)
    {
        for step in steps {
            if let Some(id) = step.get("recording").and_then(|recording| recording.get("id")).and_then(Value::as_str) {
                run.recording_ids.get_or_insert_with(HashSet::new).insert(id.to_owned());
            }
        }
    }
    let evicted = registry.append(state, run, pending, now);
    (attention_changed || run.state != previous, evicted)
}

fn add_bytes(state: &mut State, run: &mut RunRecord, delta: isize) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "journal sizes are bounded")]
    {
        run.event_bytes = (run.event_bytes as isize + delta).max(0) as usize;
        state.total_event_bytes = (state.total_event_bytes as isize + delta).max(0) as usize;
    }
}

fn drop_oldest(state: &mut State, run: &mut RunRecord) {
    if let Some(removed) = run.events.pop_front() {
        let bytes = removed.serialized_bytes();
        run.event_bytes = run.event_bytes.saturating_sub(bytes);
        state.total_event_bytes = state.total_event_bytes.saturating_sub(bytes);
    }
}

impl State {
    fn oldest_evictable(&self) -> Option<String> {
        let terminal = self.runs.values().filter(|run| run.state.is_terminal());
        let pool: Vec<&RunRecord> =
            if terminal.clone().next().is_some() { terminal.collect() } else { self.runs.values().collect() };
        pool.into_iter()
            .min_by(|left, right| left.updated_at.partial_cmp(&right.updated_at).unwrap_or(std::cmp::Ordering::Equal))
            .map(|run| run.run_id.clone())
    }
}

fn summarize(run: &RunRecord) -> HostRunSummary {
    HostRunSummary {
        run_id: run.run_id.clone(),
        chat_id: run.chat_id.clone(),
        origin: run.origin,
        state: run.state,
        started_at: iso(run.started_at),
        updated_at: iso(run.updated_at),
        last_sequence: run.last_sequence,
        pending_approval_ids: run.pending_approval_ids.clone(),
        pending_question_ids: run.pending_question_ids.clone(),
    }
}

fn question_event(payload: &Object, id: &str) -> Option<PendingEvent> {
    let questions = aiden_composer_core::ask_user_question::parse_ask_user_questions(payload.get("questions")?)?;
    let tool_call_id = bounded(payload.get("toolCallId"), 128);
    if tool_call_id.is_empty() {
        return None;
    }
    let mut journaled = Object::new();
    journaled.insert("promptId", id.into());
    journaled.insert(
        "questions",
        Value::Array(
            questions
                .iter()
                .map(|question| {
                    let mut entry = Object::new();
                    entry.insert("question", question.question.clone().into());
                    entry.insert("header", question.header.clone().into());
                    entry.insert("multiSelect", question.multi_select.into());
                    entry.insert(
                        "options",
                        Value::Array(
                            question
                                .options
                                .iter()
                                .map(|option| {
                                    let mut option_value = Object::new();
                                    option_value.insert("label", option.label.clone().into());
                                    option_value.insert("description", option.description.clone().into());
                                    Value::Object(option_value)
                                })
                                .collect(),
                        ),
                    );
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    journaled.insert("toolCallId", tool_call_id.into());
    if let Some(expires_at) = payload.get("expiresAt").and_then(Value::as_str) {
        journaled.insert("expiresAt", expires_at.into());
    }
    Some(PendingEvent { r#type: "question_required".into(), payload: journaled, terminal: false, outcome: None })
}

/// The `aiden-run-epoch` header value for a registry (`AIDEN_REMOTE_RUN_EPOCH_HEADER`).
pub fn run_epoch_header(registry: &HostRunRegistry) -> (String, String) {
    (RUN_EPOCH_HEADER.to_owned(), registry.epoch().to_owned())
}

/// What the app's question coordinator said (`AskUserQuestionRespondOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskOutcome {
    /// The answer settled the prompt.
    Answered,
    /// The prompt expired while the answer was in flight.
    Expired,
    /// The body did not match the prompt.
    Rejected,
}

/// `AidenRemoteRunInputMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunInputMode {
    /// Steer the live run.
    Steer,
    /// Queue a follow-up.
    Queue,
}

impl RunInputMode {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}

/// What the app's chat orchestration admitted (`ChatRunInputAdmissionResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputAdmission {
    /// Admitted.
    pub admitted: bool,
    /// `steer` or `follow-up`.
    pub queue: Option<String>,
    /// Why it was rejected.
    pub reason: Option<String>,
    /// Durable in the transcript.
    pub committed: bool,
    /// The committed message.
    pub message_id: Option<String>,
}

/// `onChange`'s listener.
pub type RunChangeListener = Arc<dyn Fn(&HostRunSummary, bool) + Send + Sync>;
/// `controls.cancel(runId)`.
pub type RunCancel = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// `controls.approve({ runId, chatId, approvalId, decision, scope })`.
pub type RunApprove = Arc<dyn Fn(&str, &str, &str, bool, Option<ToolApprovalScope>) -> bool + Send + Sync>;
/// `controls.answer({ runId, chatId, promptId, response })`.
pub type RunAnswer = Arc<dyn Fn(&str, &str, &str, &Value) -> AskOutcome + Send + Sync>;
/// `controls.admitInput({ streamId, chatId, mode, text })`.
pub type RunAdmitInput =
    Arc<dyn Fn(&str, &str, RunInputMode, &str) -> BoxFut<'static, HostResult<InputAdmission>> + Send + Sync>;

/// `AidenRemoteHostRunControls`: host-authority effects, first responder wins.
#[derive(Clone)]
pub struct HostRunControls {
    /// Stop a run whoever started it.
    pub cancel: RunCancel,
    /// Settle an approval (`allow`, `scope`).
    pub approve: RunApprove,
    /// Answer a question.
    pub answer: RunAnswer,
    /// Admit a steer or queued follow-up.
    pub admit_input: RunAdmitInput,
}

/// `AidenRemoteRunChatAccess`: the router's chat-access check, run inside the control.
pub type RunChatAccess = Arc<dyn Fn(&str) -> BoxFut<'static, HostResult<()>> + Send + Sync>;

/// Service options.
#[derive(Clone)]
pub struct HostRunServiceOptions {
    /// The journal.
    pub registry: Arc<HostRunRegistry>,
    /// Host-authority effects.
    pub controls: HostRunControls,
    /// Wall clock, epoch ms.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Run-control replay ledger lifetime.
    pub idempotency_ttl_ms: f64,
}

struct LedgerEntry {
    digest: [u8; 32],
    outcome: Result<Value, ServiceError>,
    at: f64,
}

/// `AidenRemoteHostRunService`: run streams and controls for paired desktops.
pub struct HostRunService {
    options: HostRunServiceOptions,
    ledger: Mutex<IndexMap<String, LedgerEntry>>,
    subscriptions: Arc<Subscriptions>,
}

fn run_gone() -> ServiceError {
    ServiceError::new(ErrorCode::RunGone, "This run is no longer available on this computer.", 404)
}

fn stale_run() -> ServiceError {
    ServiceError::new(ErrorCode::OperationStale, "This run has already finished.", 409)
}

/// `^[\x21-\x7e]{16,128}$`.
pub fn is_idempotency_key(key: &str) -> bool {
    (16..=128).contains(&key.len()) && key.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

impl HostRunService {
    /// A new service.
    pub fn new(options: HostRunServiceOptions) -> Self {
        Self { options, ledger: Mutex::default(), subscriptions: Arc::default() }
    }

    /// The journal.
    pub fn registry(&self) -> &Arc<HostRunRegistry> {
        &self.options.registry
    }

    /// `chatIdForRun`.
    pub fn chat_id_for_run(&self, run_id: &str) -> HostResult<String> {
        self.options
            .registry
            .summary(run_id)
            .map(|summary| summary.chat_id)
            .ok_or_else(|| HostError::Service(run_gone()))
    }

    /// `currentRunId`.
    pub fn current_run_id(&self, chat_id: &str) -> HostResult<String> {
        self.options
            .registry
            .current_run_for_chat(chat_id)
            .map(|summary| summary.run_id)
            .ok_or_else(|| HostError::Service(run_gone()))
    }

    /// `openRunEvents`: a resumable cursor over the run's journal.
    pub fn open_run_events(
        &self,
        device: &RunDevice,
        run_id: &str,
        after: f64,
        admit: Option<&dyn Fn() -> HostResult<()>>,
        checkpoint: bool,
    ) -> HostResult<HostRunCursor> {
        if let Some(admit) = admit {
            admit()?;
        }
        let registry = &self.options.registry;
        let initial = registry.summary(run_id).ok_or_else(|| HostError::Service(run_gone()))?;
        if after > initial.last_sequence {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The run cursor is ahead of Aiden.", 400));
        }
        let projection = run_projection_for_device(device);
        let (subscription, close) = self.subscriptions.open(&device.id);
        Ok(HostRunCursor {
            registry: Arc::clone(registry),
            run_id: run_id.to_owned(),
            after,
            projection,
            checkpoint,
            ended_sent: false,
            closed: false,
            subscription,
            device_id: device.id.clone(),
            subscriptions: Arc::clone(&self.subscriptions),
            version: registry.subscribe_version(),
            close,
        })
    }

    /// `revokeDevice`: close every run stream a revoked device holds; runs are never cancelled.
    pub fn revoke_device(&self, device_id: &str) {
        self.subscriptions.revoke(device_id);
    }

    /// How many run streams the device holds (subscription slots).
    pub fn stream_count(&self, device_id: &str) -> usize {
        lock(&self.subscriptions.by_device).get(device_id).map_or(0, Vec::len)
    }

    /// `cancel(deviceId, runId, key, access)`.
    pub async fn cancel(&self, device_id: &str, run_id: &str, key: &str, access: RunChatAccess) -> HostResult<Value> {
        let mut input = Object::new();
        input.insert("runId", run_id.into());
        self.control(device_id, "POST /runs/{id}/cancel", run_id, key, Value::Object(input), async move {
            let summary = self.live_run(run_id)?;
            access(&summary.chat_id).await?;
            let cancel_requested = (self.options.controls.cancel)(run_id);
            let current = self.options.registry.summary(run_id).unwrap_or(summary.clone());
            let mut out = Object::new();
            out.insert("runId", run_id.into());
            out.insert("chatId", summary.chat_id.as_str().into());
            out.insert("state", current.state.as_str().into());
            out.insert("cancelRequested", cancel_requested.into());
            Ok(Value::Object(out))
        })
        .await
    }

    /// `respondApproval(deviceId, runId, approvalId, body, key, access, options)`.
    #[allow(clippy::too_many_arguments, reason = "mirrors the TS method's device/run/prompt/body/key/access shape")]
    pub async fn respond_approval(
        &self,
        device: &RunDevice,
        run_id: &str,
        approval_id: &str,
        body: &Value,
        key: &str,
        access: RunChatAccess,
        phone_scoped: bool,
    ) -> HostResult<Value> {
        let (allow, scope) = parse_run_approval(body)?;
        let mut input = Object::new();
        input.insert("runId", run_id.into());
        input.insert("approvalId", approval_id.into());
        input.insert("decision", if allow { "allow" } else { "deny" }.into());
        if let Some(scope) = scope {
            input.insert("scope", scope.as_str().into());
        }
        let capabilities = device.capabilities.clone();
        self.control(
            &device.id,
            "POST /runs/{id}/approvals/{approvalId}/respond",
            &format!("{run_id}/{approval_id}"),
            key,
            Value::Object(input),
            async move {
                let summary = self.prompt_run(run_id, approval_id)?;
                access(&summary.chat_id).await?;
                let prompt = self.options.registry.pending_prompt(approval_id);
                if let Some(prompt) = &prompt
                    && allow
                {
                    // A phone holding `approval:cards` may allow exactly what its card offers.
                    let card = (phone_scoped && capabilities.contains(&Capability::ApprovalCards))
                        .then(|| run_approval_card(&prompt.payload, false));
                    let allowed = match &card {
                        Some(card) => approval_card_allows(card, scope.map(|scope| scope.as_str())),
                        None => !phone_scoped || phone_may_allow(&prompt.payload),
                    };
                    if !allowed {
                        return Err(HostError::service(
                            ErrorCode::CapabilityDenied,
                            "Allow this in Aiden Agent on your computer.",
                            403,
                        ));
                    }
                    let needed = approval_allow_capability(&prompt.payload);
                    if phone_scoped && needed.is_some_and(|needed| !capabilities.contains(&needed)) {
                        return Err(HostError::service(
                            ErrorCode::CapabilityDenied,
                            "This device does not have access to that Aiden capability.",
                            403,
                        ));
                    }
                    require_informed_allow(&prompt.payload, scope)?;
                }
                if summary.pending_approval_ids.iter().any(|pending| pending == approval_id)
                    && (self.options.controls.approve)(run_id, &summary.chat_id, approval_id, allow, scope)
                {
                    let mut out = Object::new();
                    out.insert("runId", run_id.into());
                    out.insert("approvalId", approval_id.into());
                    out.insert("decision", if allow { "allow" } else { "deny" }.into());
                    if let Some(scope) = scope {
                        out.insert("scope", scope.as_str().into());
                    }
                    let resolved_at = self
                        .options
                        .registry
                        .resolution(approval_id)
                        .map(|resolution| resolution.resolved_at)
                        .unwrap_or_else(|| iso((self.options.now)()));
                    out.insert("resolvedAt", resolved_at.into());
                    return Ok(Value::Object(out));
                }
                Err(HostError::Service(self.approval_lost(run_id, approval_id)))
            },
        )
        .await
    }

    /// `respondQuestion(deviceId, runId, promptId, body, key, access)`.
    pub async fn respond_question(
        &self,
        device_id: &str,
        run_id: &str,
        prompt_id: &str,
        body: &Value,
        key: &str,
        access: RunChatAccess,
    ) -> HostResult<Value> {
        let record = body.as_object();
        let valid = record.is_some_and(|record| {
            record.keys().all(|name| name == "cancelled" || name == "answers")
                && record.get("cancelled").and_then(Value::as_bool).is_some()
                && record.get("answers").is_some_and(Value::is_array)
        });
        if !valid {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The question response is invalid.", 400));
        }
        let record = record.cloned().unwrap_or_default();
        let cancelled = record.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
        let answers = record.get("answers").cloned().unwrap_or(Value::Null);
        let mut input = Object::new();
        input.insert("runId", run_id.into());
        input.insert("promptId", prompt_id.into());
        input.insert("cancelled", cancelled.into());
        input.insert("answers", answers.clone());
        self.control(
            device_id,
            "POST /runs/{id}/questions/{promptId}/respond",
            &format!("{run_id}/{prompt_id}"),
            key,
            Value::Object(input),
            async move {
                let summary = self.prompt_run(run_id, prompt_id)?;
                access(&summary.chat_id).await?;
                if summary.pending_question_ids.iter().any(|pending| pending == prompt_id) {
                    let mut response = Object::new();
                    response.insert("version", 1.into());
                    response.insert("promptId", prompt_id.into());
                    response.insert("cancelled", cancelled.into());
                    response.insert("answers", answers);
                    let outcome =
                        (self.options.controls.answer)(run_id, &summary.chat_id, prompt_id, &Value::Object(response));
                    if matches!(outcome, AskOutcome::Answered | AskOutcome::Expired) {
                        let mut out = Object::new();
                        out.insert("runId", run_id.into());
                        out.insert("promptId", prompt_id.into());
                        out.insert(
                            "outcome",
                            if outcome == AskOutcome::Answered { "answered" } else { "expired" }.into(),
                        );
                        let resolved_at = self
                            .options
                            .registry
                            .resolution(prompt_id)
                            .map(|resolution| resolution.resolved_at)
                            .unwrap_or_else(|| iso((self.options.now)()));
                        out.insert("resolvedAt", resolved_at.into());
                        return Ok(Value::Object(out));
                    }
                    if self
                        .options
                        .registry
                        .summary(run_id)
                        .is_some_and(|summary| summary.pending_question_ids.iter().any(|pending| pending == prompt_id))
                    {
                        return Err(HostError::service(
                            ErrorCode::InvalidRequest,
                            "The question response is invalid.",
                            400,
                        ));
                    }
                }
                Err(HostError::Service(self.question_lost(run_id, prompt_id)))
            },
        )
        .await
    }

    /// `submitInput(deviceId, runId, body, key, access)`.
    pub async fn submit_input(
        &self,
        device_id: &str,
        run_id: &str,
        body: &Value,
        key: &str,
        access: RunChatAccess,
    ) -> HostResult<Value> {
        let (mode, text) = parse_run_input(body)?;
        let mut input = Object::new();
        input.insert("runId", run_id.into());
        input.insert("mode", mode.as_str().into());
        input.insert("text", text.as_str().into());
        self.control(device_id, "POST /runs/{id}/inputs", run_id, key, Value::Object(input), async move {
            let summary = self.live_run(run_id)?;
            access(&summary.chat_id).await?;
            let admission = (self.options.controls.admit_input)(run_id, &summary.chat_id, mode, &text).await?;
            let mut out = Object::new();
            out.insert("runId", run_id.into());
            out.insert("chatId", summary.chat_id.as_str().into());
            out.insert("mode", mode.as_str().into());
            out.insert("status", if admission.admitted { "admitted" } else { "rejected" }.into());
            if let Some(queue) = &admission.queue {
                out.insert("queue", queue.as_str().into());
            }
            if let Some(reason) = &admission.reason {
                out.insert("reason", reason.as_str().into());
            }
            out.insert("committed", admission.committed.into());
            if let Some(message_id) = &admission.message_id {
                out.insert("messageId", message_id.as_str().into());
            }
            Ok(Value::Object(out))
        })
        .await
    }

    fn live_run(&self, run_id: &str) -> HostResult<HostRunSummary> {
        let summary = self.options.registry.summary(run_id).ok_or_else(|| HostError::Service(run_gone()))?;
        if summary.state.is_terminal() {
            return Err(HostError::Service(stale_run()));
        }
        Ok(summary)
    }

    fn prompt_run(&self, run_id: &str, prompt_id: &str) -> HostResult<HostRunSummary> {
        let summary = self.options.registry.summary(run_id).ok_or_else(|| HostError::Service(run_gone()))?;
        if self.options.registry.run_for_prompt(prompt_id).as_deref() != Some(run_id) {
            return Err(HostError::service(ErrorCode::NotFound, "This prompt does not belong to that run.", 404));
        }
        Ok(summary)
    }

    fn approval_lost(&self, run_id: &str, approval_id: &str) -> ServiceError {
        if let Some(resolution) = self.options.registry.resolution(approval_id)
            && resolution.run_id == run_id
            && let HostRunPromptResolution::Approval { decision } = resolution.resolution
        {
            return ServiceError::new(
                ErrorCode::ApprovalResolved,
                "Another responder already resolved this approval.",
                409,
            )
            .detail("decision", decision)
            .detail("resolvedAt", resolution.resolved_at);
        }
        let state = self.options.registry.summary(run_id).map(|summary| summary.state);
        if state.is_none_or(HostRunState::is_terminal) {
            return stale_run();
        }
        ServiceError::new(ErrorCode::ApprovalExpired, "This approval is no longer available.", 409)
    }

    fn question_lost(&self, run_id: &str, prompt_id: &str) -> ServiceError {
        if let Some(resolution) = self.options.registry.resolution(prompt_id)
            && resolution.run_id == run_id
            && let HostRunPromptResolution::Question { outcome } = resolution.resolution
        {
            return ServiceError::new(
                ErrorCode::QuestionAlreadyResolved,
                "Another responder already resolved this question.",
                409,
            )
            .detail("outcome", outcome)
            .detail("resolvedAt", resolution.resolved_at);
        }
        let state = self.options.registry.summary(run_id).map(|summary| summary.state);
        if state.is_none_or(HostRunState::is_terminal) {
            return stale_run();
        }
        ServiceError::new(ErrorCode::QuestionExpired, "This question is no longer available.", 409)
    }

    /// Execute once per Idempotency-Key; a replay returns the recorded outcome.
    async fn control<F>(
        &self,
        device_id: &str,
        route: &str,
        resource: &str,
        key: &str,
        input: Value,
        action: F,
    ) -> HostResult<Value>
    where
        F: std::future::Future<Output = HostResult<Value>>,
    {
        if !is_idempotency_key(key) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
        }
        let scope = format!("{device_id}\u{1f}{route}\u{1f}{resource}\u{1f}{key}");
        let digest = sha256(aiden_json::to_string(&input).as_bytes());
        let now = (self.options.now)();
        let replay = {
            let mut ledger = lock(&self.ledger);
            ledger.retain(|_, entry| now - entry.at < self.options.idempotency_ttl_ms);
            ledger.get(&scope).map(|entry| (entry.digest, entry.outcome.clone()))
        };
        if let Some((recorded, outcome)) = replay {
            if recorded != digest {
                return Err(HostError::service(
                    ErrorCode::IdempotencyConflict,
                    "This run request cannot be safely repeated.",
                    409,
                ));
            }
            return outcome.map_err(HostError::Service);
        }
        let outcome = match action.await {
            Ok(value) => Ok(value),
            Err(HostError::Service(error)) => Err(error),
            Err(other) => return Err(other),
        };
        {
            let mut ledger = lock(&self.ledger);
            if ledger.len() >= 4_096 {
                ledger.shift_remove_index(0);
            }
            ledger.insert(scope, LedgerEntry { digest, outcome: outcome.clone(), at: now });
        }
        outcome.map_err(HostError::Service)
    }
}

fn parse_run_approval(body: &Value) -> HostResult<(bool, Option<ToolApprovalScope>)> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The approval response is invalid.", 400);
    let record = body.as_object().ok_or_else(invalid)?;
    if record.keys().any(|key| key != "decision" && key != "scope") {
        return Err(invalid());
    }
    let decision = match record.get("decision").and_then(Value::as_str) {
        Some("allow") => true,
        Some("deny") => false,
        _ => return Err(invalid()),
    };
    let scope = match record.get("scope") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(aiden_shared::tool_approval_scope::parse_remote_tool_approval_scope(value).ok_or_else(invalid)?)
        }
    };
    if scope.is_some() && !decision {
        return Err(invalid());
    }
    Ok((decision, scope))
}

fn parse_run_input(body: &Value) -> HostResult<(RunInputMode, String)> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The run input request is invalid.", 400);
    let record = body.as_object().ok_or_else(invalid)?;
    if record.keys().any(|key| key != "mode" && key != "text") {
        return Err(invalid());
    }
    let mode = match record.get("mode").and_then(Value::as_str) {
        Some("steer") => RunInputMode::Steer,
        Some("queue") => RunInputMode::Queue,
        _ => return Err(invalid()),
    };
    let text = record.get("text").and_then(Value::as_str).ok_or_else(invalid)?;
    if text.trim().is_empty() || utf16_len(text) > 200_000 {
        return Err(invalid());
    }
    Ok((mode, text.to_owned()))
}

pub fn phone_may_allow(payload: &Object) -> bool {
    if payload.get("detailsOmitted").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    match payload.get("details") {
        Some(Value::Object(details)) => {
            details.get("kind").and_then(Value::as_str) == Some("scheduled-task")
                || details.get("kind").and_then(Value::as_str) == Some("computer-use-access")
        }
        Some(_) => false,
        None => true,
    }
}

fn approval_allow_capability(payload: &Object) -> Option<Capability> {
    match payload.get("toolName").and_then(Value::as_str) {
        Some("schedule_task" | "edit_automation") => Some(Capability::ScheduleWrite),
        _ => None,
    }
}

fn require_informed_allow(payload: &Object, scope: Option<ToolApprovalScope>) -> HostResult<()> {
    if payload.get("detailsOmitted").and_then(Value::as_bool) == Some(true) {
        return Err(HostError::service(
            ErrorCode::CapabilityDenied,
            "Review this approval in Aiden Agent on your computer; its details are too large to send.",
            403,
        ));
    }
    if let Some(scope) = scope
        && scope != ToolApprovalScope::Once
    {
        let offered: Vec<String> = payload
            .get("scopes")
            .and_then(Value::as_array)
            .map(|scopes| scopes.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        if !offered.iter().any(|entry| entry == scope.as_str()) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "That approval scope was not offered.", 400));
        }
    }
    Ok(())
}

/// `runApprovalCard` (`contract revision 61`).
pub fn run_approval_card(payload: &Object, plain_words: bool) -> ApprovalCard {
    let source_tool = payload.get("toolName").and_then(Value::as_str).unwrap_or("tool");
    let summary = payload.get("summary").and_then(Value::as_str).unwrap_or_default();
    let mut input =
        ApprovalCardInput::new(source_tool, summary, payload.get("canAllow").and_then(Value::as_bool) != Some(false));
    if let Some(scopes) =
        aiden_shared::tool_approval_scope::remote_offered_scopes(payload.get("scopes").unwrap_or(&Value::Null))
    {
        input.scopes = scopes.into_iter().filter_map(|scope| scope.as_str().map(str::to_owned)).collect();
    }
    if let Some(details) = payload.get("details") {
        input.details = Some(details.clone());
    }
    if payload.get("detailsOmitted").and_then(Value::as_bool) == Some(true) {
        input.details_omitted = true;
    }
    if plain_words {
        input.reading = payload.get("reading").cloned();
        input.plain_words = true;
    }
    build_approval_card(&input)
}

/// The wire object for an approval card.
pub fn card_value(card: &ApprovalCard) -> Value {
    let mut out = Object::new();
    out.insert("kind", card.kind.as_str().into());
    if let Some(mac) = card.mac {
        out.insert("mac", mac.as_str().into());
    }
    out.insert("title", card.title.as_str().into());
    out.insert(
        "arguments",
        Value::Array(
            card.arguments
                .iter()
                .map(|argument| {
                    let mut entry = Object::new();
                    entry.insert("key", argument.key.as_str().into());
                    entry.insert("value", argument.value.as_str().into());
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    if let Some(body) = &card.body {
        let mut entry = Object::new();
        entry.insert("format", body.format.into());
        entry.insert("text", body.text.as_str().into());
        out.insert("body", Value::Object(entry));
    }
    if let Some(explanation) = &card.explanation {
        out.insert("explanation", explanation.as_str().into());
    }
    if let Some(tags) = &card.tags {
        out.insert("tags", tags_value(tags));
    }
    if let Some(previous) = &card.previous {
        let mut entry = Object::new();
        entry.insert("format", previous.format.into());
        entry.insert("text", previous.text.as_str().into());
        out.insert("previous", Value::Object(entry));
    }
    if let Some(rows) = &card.rows {
        out.insert(
            "rows",
            Value::Array(
                rows.iter()
                    .map(|row| {
                        let mut entry = Object::new();
                        entry.insert("label", row.label.as_str().into());
                        entry.insert("value", row.value.as_str().into());
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
    }
    if let Some(notes) = &card.notes {
        out.insert("notes", Value::Array(notes.iter().map(|note| note.as_str().into()).collect()));
    }
    out.insert(
        "buttons",
        Value::Array(
            card.buttons
                .iter()
                .map(|button| {
                    let mut entry = Object::new();
                    entry.insert("label", button.label.as_str().into());
                    entry.insert("decision", button.decision.into());
                    if let Some(scope) = button.scope {
                        entry.insert("scope", scope.into());
                    }
                    entry.insert("answered", button.answered.as_str().into());
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    if let Some(allow_on_mac) = card.allow_on_mac {
        out.insert("allowOnMac", allow_on_mac.into());
    }
    Value::Object(out)
}

/// `HostRunEvent` on the wire (`/runs/{id}/events` and the current-run stream).
pub fn host_run_wire_event(event: &HostRunEvent, chat_id: &str, projection: RunProjection) -> Value {
    let r#type = if event.r#type == "run_started" { "run.started" } else { event.r#type.as_str() };
    let payload = if event.r#type == "run_started" {
        let mut payload = Object::new();
        payload.insert("runId", event.run_id.as_str().into());
        payload.insert("chatId", chat_id.into());
        if let Some(origin) = event.payload.get("origin") {
            payload.insert("origin", origin.clone());
        }
        payload
    } else if event.r#type == "snapshot" {
        let mut payload = Object::new();
        payload.insert("runId", event.run_id.as_str().into());
        payload.insert("chatId", chat_id.into());
        payload.insert("reason", "reset".into());
        payload.insert("nextSequence", (event.sequence + 1.0).into());
        payload
    } else {
        project_payload(&event.r#type, &event.payload, projection)
    };
    wire_event_value(&event.run_id, event.sequence, &event.timestamp, r#type, event.terminal, payload)
}

fn wire_event_value(
    stream_id: &str,
    sequence: f64,
    timestamp: &str,
    r#type: &str,
    terminal: bool,
    payload: Object,
) -> Value {
    let mut out = Object::new();
    out.insert("protocolVersion", 1.into());
    out.insert("streamId", stream_id.into());
    out.insert("sequence", sequence.into());
    out.insert("timestamp", timestamp.into());
    out.insert("type", r#type.into());
    out.insert("terminal", terminal.into());
    out.insert("payload", Value::Object(payload));
    Value::Object(out)
}

/// `projectPayload`: an approval payload takes the reader's projection.
pub fn project_payload(r#type: &str, payload: &Object, projection: RunProjection) -> Object {
    if r#type != "approval_required" {
        return payload.clone();
    }
    let mut rest = Object::new();
    for (key, value) in payload {
        if key == "scopes" || key == "reading" {
            continue;
        }
        rest.insert(key.clone(), value.clone());
    }
    if let Some(offered) =
        aiden_shared::tool_approval_scope::remote_offered_scopes(payload.get("scopes").unwrap_or(&Value::Null))
    {
        rest.insert("scopes", Value::Array(offered));
    }
    if projection == RunProjection::Full {
        return rest;
    }
    let mut summary = Object::new();
    for (key, value) in &rest {
        if key == "details" || key == "detailsOmitted" || key == "scopes" {
            continue;
        }
        summary.insert(key.clone(), value.clone());
    }
    if projection == RunProjection::Observer {
        if let Some(scopes) = rest.get("scopes") {
            summary.insert("scopes", scopes.clone());
        }
        return summary;
    }
    let card = projection.cards().then(|| run_approval_card(payload, projection.words()));
    let can_allow = card.as_ref().map_or_else(|| phone_may_allow(payload), |card| approval_card_allows(card, None));
    let card_scopes = match (&card, rest.get("scopes")) {
        (Some(card), Some(Value::Array(scopes))) => Some(
            scopes
                .iter()
                .filter(|scope| scope.as_str().is_some_and(|scope| approval_card_allows(card, Some(scope))))
                .cloned()
                .collect::<Vec<Value>>(),
        ),
        (_, scopes) => scopes.and_then(Value::as_array).cloned(),
    };
    let schedule = projection.schedule().then(|| {
        payload
            .get("details")
            .and_then(|details| aiden_json::from_value_ref::<aiden_json::__private::serde_json::Value>(details).ok())
            .as_ref()
            .and_then(approval_schedule_card)
            .and_then(|card| aiden_json::to_value(&card).ok())
    });
    let mut out = summary;
    out.insert("canAllow", can_allow.into());
    if can_allow
        && let Some(scopes) = card_scopes
        && !scopes.is_empty()
    {
        out.insert("scopes", Value::Array(scopes));
    }
    if let Some(Some(schedule)) = schedule {
        out.insert("schedule", schedule);
    }
    if let Some(card) = card {
        out.insert("card", card_value(&card));
    }
    out
}

/// `hostRunGapSnapshotEvent`: the `gap` snapshot a reader gets when its cursor fell behind.
pub fn host_run_gap_snapshot_event(read: &HostRunRead, projection: RunProjection) -> Value {
    let HostRunRead::SnapshotRequired { summary, next_sequence, prompts, transcript, epoch } = read else {
        let HostRunRead::Events { summary, .. } = read else { unreachable!() };
        return wire_event_value(
            &summary.run_id,
            summary.last_sequence,
            &summary.updated_at,
            "snapshot",
            false,
            Object::new(),
        );
    };
    let mut payload = Object::new();
    payload.insert("runId", summary.run_id.as_str().into());
    payload.insert("chatId", summary.chat_id.as_str().into());
    payload.insert("reason", "gap".into());
    payload.insert("epoch", epoch.as_str().into());
    if let Some(transcript) = transcript {
        for (key, value) in transcript {
            payload.insert(key.clone(), value.clone());
        }
    }
    payload.insert("state", summary.state.as_str().into());
    payload.insert(
        "pendingApprovalIds",
        Value::Array(summary.pending_approval_ids.iter().map(|id| id.as_str().into()).collect()),
    );
    payload.insert(
        "pendingQuestionIds",
        Value::Array(summary.pending_question_ids.iter().map(|id| id.as_str().into()).collect()),
    );
    payload.insert(
        "approvals",
        Value::Array(
            prompts
                .iter()
                .filter(|prompt| prompt.r#type == "approval_required")
                .map(|prompt| Value::Object(project_payload("approval_required", &prompt.payload, projection)))
                .collect(),
        ),
    );
    payload.insert(
        "questions",
        Value::Array(
            prompts
                .iter()
                .filter(|prompt| prompt.r#type == "question_required")
                .map(|prompt| Value::Object(prompt.payload.clone()))
                .collect(),
        ),
    );
    payload.insert("nextSequence", (*next_sequence).into());
    wire_event_value(&summary.run_id, next_sequence - 1.0, &summary.updated_at, "snapshot", false, payload)
}

/// `hostRunEndedEvent`: the synthesized last event of a terminal run.
pub fn host_run_ended_event(summary: &HostRunSummary) -> Value {
    let mut payload = Object::new();
    payload.insert("runId", summary.run_id.as_str().into());
    payload.insert("chatId", summary.chat_id.as_str().into());
    payload.insert("state", summary.state.as_str().into());
    wire_event_value(&summary.run_id, summary.last_sequence, &summary.updated_at, "run.ended", true, payload)
}

/// One frame of a run stream.
#[derive(Debug, Clone, PartialEq)]
pub enum RunPull {
    /// SSE frames to write.
    Frames(Vec<String>),
    /// Nothing new; wait for [`HostRunCursor::changed`].
    Wait,
    /// The run stream is over.
    End,
    /// Close the connection without an end frame.
    Abort,
}

fn sse_frame(event: &Value) -> String {
    let sequence = event.get("sequence").and_then(Value::as_f64).unwrap_or_default();
    let r#type = event.get("type").and_then(Value::as_str).unwrap_or_default();
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        aiden_json::js_number_to_string(sequence),
        r#type,
        aiden_json::to_string(event)
    )
}

#[derive(Default)]
struct Subscriptions {
    by_device: Mutex<HashMap<String, Vec<u64>>>,
    signals: Mutex<HashMap<u64, watch::Sender<bool>>>,
    next: AtomicU64,
}

impl Subscriptions {
    fn open(&self, device_id: &str) -> (u64, watch::Receiver<bool>) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = watch::channel(false);
        lock(&self.signals).insert(id, sender);
        lock(&self.by_device).entry(device_id.to_owned()).or_default().push(id);
        (id, receiver)
    }

    fn release(&self, device_id: &str, id: u64) {
        let mut by_device = lock(&self.by_device);
        if let Some(entries) = by_device.get_mut(device_id) {
            entries.retain(|entry| *entry != id);
            if entries.is_empty() {
                by_device.remove(device_id);
            }
        }
        lock(&self.signals).remove(&id);
    }

    fn revoke(&self, device_id: &str) {
        let ids = lock(&self.by_device).remove(device_id).unwrap_or_default();
        let signals = lock(&self.signals);
        for id in ids {
            if let Some(signal) = signals.get(&id) {
                signal.send_replace(true);
            }
        }
    }
}

/// One open run stream.
pub struct HostRunCursor {
    registry: Arc<HostRunRegistry>,
    run_id: String,
    after: f64,
    projection: RunProjection,
    checkpoint: bool,
    ended_sent: bool,
    closed: bool,
    subscription: u64,
    device_id: String,
    subscriptions: Arc<Subscriptions>,
    version: watch::Receiver<u64>,
    close: watch::Receiver<bool>,
}

impl HostRunCursor {
    /// Next frames (`pull`).
    pub fn pull(&mut self) -> RunPull {
        if self.closed {
            return RunPull::Abort;
        }
        if *self.close.borrow() {
            self.close_now();
            return RunPull::Abort;
        }
        if self.ended_sent {
            return RunPull::End;
        }
        let mut read = match self.registry.read(&self.run_id, self.after, Some(MAX_EVENTS_PER_PULL), self.checkpoint) {
            Ok(read) => read,
            Err(_) => return RunPull::Abort,
        };
        let mut frames = Vec::new();
        if let HostRunRead::SnapshotRequired { summary, next_sequence, .. } = &read {
            let gap = host_run_gap_snapshot_event(&read, self.projection);
            let frame = sse_frame(&gap);
            if frame.len() <= MAX_SSE_FRAME_BYTES {
                self.after = next_sequence - 1.0;
                let _ = summary;
                return RunPull::Frames(vec![frame]);
            }
            // A large prompt plus optional content can exceed the frame budget: fall back to the
            // original replay cursor so retained events still arrive.
            read = match self.registry.read(&self.run_id, self.after, Some(MAX_EVENTS_PER_PULL), false) {
                Ok(read) => read,
                Err(_) => return RunPull::Abort,
            };
            if let HostRunRead::SnapshotRequired { next_sequence, .. } = &read {
                let legacy = host_run_gap_snapshot_event(&read, self.projection);
                self.after = next_sequence - 1.0;
                return RunPull::Frames(vec![sse_frame(&legacy)]);
            }
        }
        let HostRunRead::Events { summary, events, .. } = &read else { return RunPull::Abort };
        for event in events {
            let wire = host_run_wire_event(event, &summary.chat_id, self.projection);
            frames.push(sse_frame(&wire));
            self.after = event.sequence;
        }
        if summary.state.is_terminal() && self.after == summary.last_sequence {
            self.ended_sent = true;
            frames.push(sse_frame(&host_run_ended_event(summary)));
            return RunPull::Frames(frames);
        }
        if frames.is_empty() { RunPull::Wait } else { RunPull::Frames(frames) }
    }

    /// Waits for a journal change or for the device's revocation.
    pub async fn changed(&mut self) -> bool {
        tokio::select! {
            result = self.version.changed() => result.is_ok(),
            result = self.close.changed() => result.is_ok() && !*self.close.borrow(),
        }
    }

    /// Whether the cursor was closed, or its device was removed.
    pub fn is_closed(&self) -> bool {
        self.closed || *self.close.borrow()
    }

    /// Closes the cursor, releasing its slot.
    pub fn close(&mut self) {
        self.close_now();
    }

    fn close_now(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.subscriptions.release(&self.device_id, self.subscription);
    }
}

impl Drop for HostRunCursor {
    fn drop(&mut self) {
        self.close_now();
    }
}

// ---------------------------------------------------------------------------
// `main/services/host-runs.ts`: owner-origin mapping and fault-isolated recorders
// ---------------------------------------------------------------------------

/// `Pick<ChatGenerationOwner, "kind" | "id">`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRunOwner {
    pub kind: Option<&'static str>,
    pub id: i64,
}

/// `hostRunOriginFor(owner)`.
pub fn host_run_origin_for(owner: HostRunOwner) -> HostRunOrigin {
    if owner.kind == Some("remote") {
        HostRunOrigin::Remote
    } else if owner.id > 0 {
        HostRunOrigin::Renderer
    } else {
        HostRunOrigin::Headless
    }
}

/// Minimal sink trait so fault-isolation tests can inject a throwing journal (`HostRunRegistry`).
pub trait HostRunJournalSink {
    fn begin(&self, run_id: &str, chat_id: &str, origin: HostRunOrigin);
    fn publish(&self, run_id: &str, channel: &str, raw_payload: &Value);
    fn resolve_attention(&self, id: &str, resolution: Option<HostRunPromptResolution>);
    fn settle(&self, run_id: &str);
}

impl HostRunJournalSink for HostRunRegistry {
    fn begin(&self, run_id: &str, chat_id: &str, origin: HostRunOrigin) {
        HostRunRegistry::begin(self, run_id, chat_id, origin);
    }

    fn publish(&self, run_id: &str, channel: &str, raw_payload: &Value) {
        HostRunRegistry::publish(self, run_id, channel, raw_payload);
    }

    fn resolve_attention(&self, id: &str, resolution: Option<HostRunPromptResolution>) {
        HostRunRegistry::resolve_attention(self, id, resolution);
    }

    fn settle(&self, run_id: &str) {
        HostRunRegistry::settle(self, run_id);
    }
}

/// `HostRunWarn`.
pub type HostRunWarn = Arc<dyn Fn(&'static str, String, String) + Send + Sync>;

/// `HostRunRecorders` (`createHostRunRecorders`): the only way generation lifecycle feeds the journal.
/// Any journal fault is reported through `warn` with scope `"remote"` and never breaks generation.
#[derive(Clone)]
pub struct HostRunRecorders {
    warn: HostRunWarn,
}

impl HostRunRecorders {
    /// `createHostRunRecorders(warn)`.
    pub fn new(warn: HostRunWarn) -> Self {
        Self { warn }
    }

    /// `recordRunBegin`.
    pub fn record_run_begin(
        &self,
        registry: &dyn HostRunJournalSink,
        stream_id: &str,
        chat_id: &str,
        owner: HostRunOwner,
    ) {
        if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            registry.begin(stream_id, chat_id, host_run_origin_for(owner));
        })) {
            (self.warn)("remote", format!("Could not journal the start of run {stream_id}."), panic_message(&err));
        }
    }

    /// `recordRunNotification`.
    pub fn record_run_notification(
        &self,
        registry: &dyn HostRunJournalSink,
        stream_id: &str,
        channel: &str,
        payload: &Value,
    ) {
        if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            registry.publish(stream_id, channel, payload);
        })) {
            (self.warn)("remote", format!("Could not journal {channel} for run {stream_id}."), panic_message(&err));
        }
    }

    /// `recordRunAttentionResolved`.
    pub fn record_run_attention_resolved(
        &self,
        registry: &dyn HostRunJournalSink,
        prompt_id: &str,
        resolution: Option<HostRunPromptResolution>,
    ) {
        if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            registry.resolve_attention(prompt_id, resolution);
        })) {
            (self.warn)("remote", "Could not journal a resolved run prompt.".to_owned(), panic_message(&err));
        }
    }

    /// `recordRunSettled`.
    pub fn record_run_settled(&self, registry: &dyn HostRunJournalSink, stream_id: &str) {
        if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            registry.settle(stream_id);
        })) {
            (self.warn)("remote", format!("Could not journal the end of run {stream_id}."), panic_message(&err));
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "journal fault".to_owned()
    }
}
