//! `main/services/aiden-remote-chat-progress.ts`: the task-progress projection and its SSE
//! channel for paired devices.
//!
//! Dedicated full-snapshot observation; never grants access to a turn-owner stream. Task state is
//! the durable todo journal's, not the live generation's in-memory copy, so an idle read replays
//! what the callback published and a running generation may only publish through it.
//!
//! The roster half (`agentRoster` and the `agents:*` opt-ins) needs the v0.4 subagent-run model
//! (`renderer/shared/subagent-runs.ts`); this module ports the task and app-controls halves, which
//! are independent of it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_core::{IdSource as _, RandomIds};
use aiden_json::{Object, Value};
use aiden_remote_proto::progress::parse_task_progress;
use aiden_remote_proto::{Capability, ErrorCode};
use indexmap::IndexMap;
use tokio::sync::watch;

use crate::chat_progress_agents::{
    AgentProgressPorts, AgentRosterProjectionOptions, ParsedRunSnapshot, build_roster_value, decode_agent_list,
    mint_public_id, project_pending_questions, validate_roster,
};
use crate::chat_progress_authorize::AuthorizedProgressChat;
use crate::error::{HostError, HostResult, ServiceError};
use crate::host_runs::iso;
use crate::progress_events::ChatProgressEvents;
use crate::util::BoxFut;

/// `PROGRESS_STREAMS_TOTAL`.
pub const PROGRESS_STREAMS_TOTAL: usize = 64;
/// `PROGRESS_STREAMS_PER_DEVICE`.
pub const PROGRESS_STREAMS_PER_DEVICE: usize = 8;
/// `PROGRESS_RETRY_AFTER_SECONDS`.
pub const PROGRESS_RETRY_AFTER_SECONDS: u64 = 5;
/// `AIDEN_REMOTE_SSE_HEARTBEAT_MS`.
pub const PROGRESS_HEARTBEAT_MS: u64 = 15_000;

const TASK_UPDATE: &str = "task_update";
const AGENTS_UPDATE: &str = "agents_update";
const APP_CONTROLS_CHANGED: &str = "app_controls_changed";

type AuthorizeFn =
    Arc<dyn Fn(String, String, Capability) -> BoxFut<'static, HostResult<AuthorizedProgressChat>> + Send + Sync>;
type EnabledFn = Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync>;
type TodoFn = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Value>> + Send + Sync>;
type NowFn = Arc<dyn Fn() -> f64 + Send + Sync>;
type Unsubscribe = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// The services the progress projection reads through (`ProgressPorts`).
#[derive(Clone)]
pub struct ChatProgressPorts {
    /// `instanceId`: public identities are scoped to this Mac.
    pub instance_id: String,
    /// The progress capability's per-read authorizer.
    pub authorize: AuthorizeFn,
    /// `appControlsEnabled()`: whether paired-device controls are allowed right now.
    pub app_controls_enabled: Option<EnabledFn>,
    /// `readTodo(chatId)`: the durable todo journal for an idle chat.
    pub read_todo: TodoFn,
    /// The chat invalidations.
    pub events: Arc<ChatProgressEvents>,
    /// Wall clock, epoch ms.
    pub now: NowFn,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One stream's revision metadata (`versions`).
#[derive(Debug, Clone)]
struct Version {
    digest: [u8; 32],
    revision: u64,
    updated_at: String,
}

/// A cursor a reconnect may present (`cursors`).
#[derive(Debug, Clone)]
struct Cursor {
    device_id: String,
    chat_id: String,
    sent: HashMap<String, u64>,
}

/// One live subscriber.
struct StreamEntry {
    device_id: String,
    state: Arc<StreamState>,
}

/// The shared state of one open progress stream.
pub struct StreamState {
    device_id: String,
    chat_id: String,
    tasks: bool,
    agents: bool,
    agent_options: AgentRosterProjectionOptions,
    controls: bool,
    /// Snapshot revisions this stream delivered, per event type.
    sent: Mutex<HashMap<String, u64>>,
    /// At most one full snapshot per type waits while the socket drains.
    pending: Mutex<IndexMap<String, Value>>,
    /// Bumped after every refresh; the SSE pump waits on it.
    wake: watch::Sender<u64>,
    /// `true` once the stream was closed (revocation, replacement, cap or an error).
    closed: Arc<AtomicBool>,
    /// Cancels the refresher.
    stop: watch::Sender<bool>,
}

impl StreamState {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.stop.send_replace(true);
    }
}

/// What a pull found (`CursorSsePull`).
#[derive(Debug, Clone, PartialEq)]
pub enum ProgressPull {
    /// SSE frames to write.
    Frames(Vec<String>),
    /// Nothing new; wait for [`ProgressStream::changed`].
    Wait,
    /// The stream is closed.
    Abort,
}

/// A live progress subscription (`CursorSseHandle`).
pub struct ProgressStream {
    service: Arc<ChatProgressService>,
    state: Arc<StreamState>,
    wake: watch::Receiver<u64>,
    stop: watch::Receiver<bool>,
    closed: bool,
    resumed: bool,
}

impl std::fmt::Debug for ProgressStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressStream").field("chat_id", &self.state.chat_id).finish_non_exhaustive()
    }
}

impl ProgressStream {
    /// Whether the connection resumed a warm cursor (`aiden-progress-resumed`).
    pub fn resumed(&self) -> bool {
        self.resumed
    }

    /// The chat the stream observes.
    pub fn chat_id(&self) -> &str {
        &self.state.chat_id
    }

    /// Whether the stream was closed (revocation, replacement or its cap).
    pub fn is_closed(&self) -> bool {
        self.closed || self.state.closed.load(Ordering::SeqCst)
    }

    /// Next frames (`pull`).
    pub fn pull(&mut self) -> ProgressPull {
        if self.is_closed() {
            self.closed = true;
            return ProgressPull::Abort;
        }
        let mut frames = Vec::new();
        let pending = std::mem::take(&mut *lock(&self.state.pending));
        for (event_type, snapshot) in pending {
            let revision = revision_of(&snapshot);
            let sent_snapshot = {
                let mut sent = lock(&self.state.sent);
                if sent.get(&event_type).copied() == Some(revision) {
                    continue;
                }
                sent.insert(event_type.clone(), revision);
                sent.clone()
            };
            let sequence = self.service.next_sequence();
            let mut event = Object::new();
            event.insert("protocolVersion", 1.into());
            event.insert("streamId", self.state.chat_id.as_str().into());
            event.insert("sequence", Value::from(sequence as f64));
            event.insert("timestamp", iso((self.service.ports.now)()).into());
            event.insert("type", event_type.as_str().into());
            event.insert("terminal", false.into());
            event.insert("payload", snapshot);
            frames.push(format!(
                "id: {sequence}\nevent: {event_type}\ndata: {}\n\n",
                aiden_json::to_string(&Value::Object(event))
            ));
            self.service.record_cursor(sequence, &self.state.device_id, &self.state.chat_id, &sent_snapshot);
        }
        if frames.is_empty() { ProgressPull::Wait } else { ProgressPull::Frames(frames) }
    }

    /// Waits for the next refresh or for the stream to close.
    pub async fn changed(&mut self) -> bool {
        if self.is_closed() {
            return false;
        }
        tokio::select! {
            result = self.wake.changed() => result.is_ok(),
            // A close is a wake too: the pump must pull once to observe the abort.
            result = self.stop.changed() => result.is_ok(),
        }
    }

    /// Closes the stream, releasing its slot.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.state.close();
        self.service.forget(&self.state);
    }
}

impl Drop for ProgressStream {
    fn drop(&mut self) {
        self.close();
    }
}

fn revision_of(snapshot: &Value) -> u64 {
    snapshot.get("revision").and_then(Value::as_f64).map_or(0, |revision| revision as u64)
}

/// A live progress cursor an HTTP SSE pump can drive (`CursorSseHandle`).
pub trait ProgressCursor: Send {
    /// Next frames.
    fn pull(&mut self) -> ProgressPull;
    /// Waits for the next refresh or for the stream to close.
    fn changed(&mut self) -> BoxFut<'_, bool>;
    /// Closes the stream, releasing its slot.
    fn close(&mut self);
    /// Whether the connection resumed a warm cursor.
    fn resumed(&self) -> bool;
    /// Whether the stream has already been closed (revocation, replacement, cap or service close).
    fn is_closed(&self) -> bool {
        false
    }
}

impl ProgressCursor for ProgressStream {
    fn pull(&mut self) -> ProgressPull {
        ProgressStream::pull(self)
    }

    fn changed(&mut self) -> BoxFut<'_, bool> {
        Box::pin(ProgressStream::changed(self))
    }

    fn close(&mut self) {
        ProgressStream::close(self);
    }

    fn resumed(&self) -> bool {
        ProgressStream::resumed(self)
    }

    fn is_closed(&self) -> bool {
        ProgressStream::is_closed(self)
    }
}

/// `AidenRemoteChatProgressService` (task, agent roster and app-controls projections).
pub struct ChatProgressService {
    ports: ChatProgressPorts,
    agent_ports: AgentProgressPorts,
    epoch: String,
    revision: Mutex<u64>,
    versions: Mutex<IndexMap<String, Version>>,
    sequence: AtomicU64,
    cursors: Mutex<IndexMap<u64, Cursor>>,
    streams: Mutex<Vec<StreamEntry>>,
}

impl std::fmt::Debug for ChatProgressService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatProgressService").field("epoch", &self.epoch).finish_non_exhaustive()
    }
}

impl ChatProgressService {
    /// A service over `ports` that mints its own fresh random UUID v4 process epoch (`randomUUID()`).
    pub fn from_ports(ports: ChatProgressPorts) -> Self {
        Self::new(ports, None)
    }

    /// A service over `ports`; when `epoch` is `None` or empty, mints a fresh random UUID v4
    /// process epoch (`randomUUID()`).
    pub fn new(ports: ChatProgressPorts, epoch: impl Into<Option<String>>) -> Self {
        let epoch = epoch.into().filter(|value| !value.trim().is_empty()).unwrap_or_else(|| RandomIds.uuid());
        Self {
            ports,
            agent_ports: AgentProgressPorts::default(),
            epoch,
            revision: Mutex::new(0),
            versions: Mutex::new(IndexMap::new()),
            sequence: AtomicU64::new(0),
            cursors: Mutex::new(IndexMap::new()),
            streams: Mutex::new(Vec::new()),
        }
    }

    /// Attach optional delegated-agent roster/control/question/workflow ports.
    pub fn with_agent_ports(mut self, agent_ports: AgentProgressPorts) -> Self {
        self.agent_ports = agent_ports;
        self
    }

    /// Deterministic Mac-scoped public identifier (`publicId`).
    pub fn public_id(&self, kind: &str, chat_id: &str, private_id: &str) -> String {
        mint_public_id(&self.ports.instance_id, kind, chat_id, private_id)
    }

    /// Whether the host reads its delegated runs (`agentRoster` is wired).
    pub fn supports_agent_roster(&self) -> bool {
        self.agent_ports.read_agents.is_some()
    }

    /// `supportsAgentInterrupt`.
    pub fn supports_agent_interrupt(&self) -> bool {
        self.agent_ports.stop_agent.is_some()
    }

    /// `supportsAgentControl`.
    pub fn supports_agent_control(&self) -> bool {
        self.agent_ports.steer_agent.is_some()
            || self.agent_ports.retry_agent.is_some()
            || self.agent_ports.detach_agent.is_some()
            || self.agent_ports.discard_agent_worktree.is_some()
    }

    /// `supportsAgentQuestions`.
    pub fn supports_agent_questions(&self) -> bool {
        self.agent_ports.read_agent_questions.is_some() && self.agent_ports.answer_agent_question.is_some()
    }

    /// `supportsWorkflowResume`.
    pub fn supports_workflow_resume(&self) -> bool {
        self.agent_ports.resume_workflow.is_some()
    }

    /// This process's epoch (`epoch`).
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The chat invalidations.
    pub fn events(&self) -> &Arc<ChatProgressEvents> {
        &self.ports.events
    }

    fn next_sequence(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// `version(key, value)`: a new process-wide revision only when the bytes changed.
    fn version(&self, key: &str, value: &Value) -> Object {
        let digest: [u8; 32] = sha2::Sha256::digest(aiden_json::to_string(value).as_bytes()).into();
        let mut versions = lock(&self.versions);
        if let Some(cached) = versions.get(key)
            && cached.digest == digest
        {
            let mut out = Object::new();
            out.insert("epoch", self.epoch.as_str().into());
            out.insert("revision", Value::from(cached.revision as f64));
            out.insert("updatedAt", cached.updated_at.as_str().into());
            return out;
        }
        let revision = {
            let mut revision = lock(&self.revision);
            *revision += 1;
            *revision
        };
        let next = Version { digest, revision, updated_at: iso((self.ports.now)()) };
        if versions.len() >= 512
            && let Some(first) = versions.keys().next().cloned()
        {
            versions.shift_remove(&first);
        }
        versions.insert(key.to_owned(), next.clone());
        let mut out = Object::new();
        out.insert("epoch", self.epoch.as_str().into());
        out.insert("revision", Value::from(next.revision as f64));
        out.insert("updatedAt", next.updated_at.as_str().into());
        out
    }

    /// `taskSnapshot(deviceId, chatId)`.
    pub async fn task_snapshot(&self, device_id: &str, chat_id: &str) -> HostResult<Value> {
        loop {
            (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::TasksRead).await?;
            let ticket = self.ports.events.revision(chat_id);
            let active = self.ports.events.current(chat_id);
            // A running session can contain uncommitted tool results. Only its durable callback is
            // allowed to publish task state; idle reads replay the journal.
            let todo = if active.is_some() {
                active.and_then(|active| active.todo).unwrap_or_else(|| unavailable_todo(chat_id, "unsupported"))
            } else {
                (self.ports.read_todo)(chat_id.to_owned()).await?
            };
            (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::TasksRead).await?;
            if ticket != self.ports.events.revision(chat_id) {
                continue;
            }
            let todo = normalize_todo(&todo);
            let mut value = Object::new();
            value.insert("version", 1.into());
            value.insert("chatId", chat_id.into());
            value.insert("availability", todo.availability.clone().into());
            if todo.availability == "unavailable" {
                value.insert(
                    "unavailableReason",
                    todo.unavailable_reason.unwrap_or_else(|| "invalid_snapshot".to_owned()).into(),
                );
            }
            value.insert("tasks", Value::Array(todo.tasks));
            let mut wire = Value::Object(value);
            // Individually bounded labels/dependencies can still exceed the native 1 MiB
            // response/frame budget after JSON escaping. Keep room for metadata and the SSE
            // envelope; never send a snapshot that clients cannot decode.
            if aiden_json::to_string(&wire).len() > 1_000_000 {
                let mut fallback = Object::new();
                fallback.insert("version", 1.into());
                fallback.insert("chatId", chat_id.into());
                fallback.insert("availability", "unavailable".into());
                fallback.insert("unavailableReason", "invalid_snapshot".into());
                fallback.insert("tasks", Value::Array(Vec::new()));
                wire = Value::Object(fallback);
            }
            let version = self.version(&format!("tasks:{chat_id}"), &wire);
            if let Some(object) = wire.as_object_mut() {
                for (key, value) in version {
                    object.insert(key, value);
                }
            }
            parse_task_progress(Some(&wire), "Chat task progress").map_err(|error| HostError::msg(error.message()))?;
            return Ok(wire);
        }
    }

    /// `agentRoster(deviceId, chatId, turnId?, options?)`.
    pub async fn agent_roster(
        &self,
        device_id: &str,
        chat_id: &str,
        turn_id: Option<&str>,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let version_key = format!("agents:{chat_id}:{}{}", turn_id.unwrap_or("current"), options.version_suffix());
        loop {
            let ticket = self.ports.events.revision(chat_id);
            let chat = (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsRead).await?;
            let raw_runs = if let Some(ref read_agents) = self.agent_ports.read_agents {
                read_agents(chat_id.to_owned()).await?
            } else {
                crate::chat_progress_agents::AgentSnapshotList::Untrusted(Vec::new())
            };
            let raw_questions = if options.include_questions
                && let Some(ref read_q) = self.agent_ports.read_agent_questions
            {
                read_q(chat_id.to_owned()).await?
            } else {
                Vec::new()
            };
            let pending_questions = project_pending_questions(&self.ports.instance_id, chat_id, &raw_questions);
            let decoded = decode_agent_list(&raw_runs);
            let invalid = decoded.iter().any(|opt| match opt {
                None => true,
                Some(run) => run.chat_id != chat_id,
            });
            if invalid {
                let mut value = Object::new();
                value.insert("version", 1.into());
                value.insert("chatId", chat_id.into());
                value.insert("availability", "unavailable".into());
                value.insert("unavailableReason", "invalid_snapshot".into());
                value.insert("agents", Value::Array(Vec::new()));
                (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsRead).await?;
                if ticket != self.ports.events.revision(chat_id) {
                    continue;
                }
                let mut wire = Value::Object(value);
                let version = self.version(&version_key, &wire);
                if let Some(obj) = wire.as_object_mut() {
                    for (k, v) in version {
                        obj.insert(k, v);
                    }
                }
                validate_roster(&wire)?;
                return Ok(wire);
            }
            let snapshots: Vec<ParsedRunSnapshot> = decoded.into_iter().flatten().collect();
            let active = self.ports.events.current(chat_id);
            let mut wire = build_roster_value(
                &self.ports.instance_id,
                chat_id,
                turn_id,
                active.as_ref().map(|a| a.generation_id.as_str()),
                chat.latest_generation_id.as_deref(),
                self.agent_ports.public_turn_id.as_ref(),
                &snapshots,
                &pending_questions,
                options,
            )?;
            (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsRead).await?;
            if ticket != self.ports.events.revision(chat_id) {
                continue;
            }
            let version = self.version(&version_key, &wire);
            if let Some(obj) = wire.as_object_mut() {
                for (k, v) in version {
                    obj.insert(k, v);
                }
            }
            validate_roster(&wire)?;
            return Ok(wire);
        }
    }

    async fn resolve_owned_target_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<ParsedRunSnapshot> {
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsRead).await?;
        let raw_runs = if let Some(ref read_agents) = self.agent_ports.read_agents {
            read_agents(chat_id.to_owned()).await?
        } else {
            crate::chat_progress_agents::AgentSnapshotList::Untrusted(Vec::new())
        };
        let decoded = decode_agent_list(&raw_runs);
        let target = decoded
            .into_iter()
            .flatten()
            .find(|run| run.chat_id == chat_id && self.public_id("agent", chat_id, &run.run_id) == agent_id);
        let Some(target) = target else {
            return Err(HostError::service(ErrorCode::NotFound, "This agent is unavailable.", 404));
        };
        let is_bg = target.version == 2 && target.execution == "background";
        if is_bg && !options.include_background {
            return Err(HostError::service(ErrorCode::NotFound, "This agent is unavailable.", 404));
        }
        Ok(target)
    }

    /// `interruptAgent(deviceId, chatId, agentId, options?)`.
    pub async fn interrupt_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref stop_agent) = self.agent_ports.stop_agent else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        let is_bg = target.version == 2 && target.execution == "background";
        let active = self.ports.events.current(chat_id);
        let live = !aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
            && (active.as_ref().is_some_and(|a| a.generation_id == target.generation_id) || is_bg);
        if live {
            if target.version != 2 {
                return Err(HostError::service(
                    ErrorCode::OperationStale,
                    "This agent cannot be stopped from this device.",
                    409,
                ));
            }
            (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsRead).await?;
            let handled = stop_agent(chat_id.to_owned(), target.run_id.clone()).await.unwrap_or(false);
            if !handled {
                return Err(HostError::service(
                    ErrorCode::OperationStale,
                    "This agent is no longer controllable. Refresh and try again.",
                    409,
                ));
            }
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `steerAgent(deviceId, chatId, agentId, instruction, options?)`.
    pub async fn steer_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        instruction: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref steer_agent) = self.agent_ports.steer_agent else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        let is_bg = target.version == 2 && target.execution == "background";
        let active = self.ports.events.current(chat_id);
        let live = !aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
            && (active.as_ref().is_some_and(|a| a.generation_id == target.generation_id) || is_bg);
        if !live || target.version != 2 {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This agent is no longer active to steer. Refresh and try again.",
                409,
            ));
        }
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsControlV1).await?;
        let handled =
            steer_agent(chat_id.to_owned(), target.run_id.clone(), instruction.to_owned()).await.unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This agent could not be steered. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `retryAgent(deviceId, chatId, agentId, options?)`.
    pub async fn retry_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref retry_agent) = self.agent_ports.retry_agent else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        if target.version != 2
            || !aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
        {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "Only finished agents can be run again. Refresh and try again.",
                409,
            ));
        }
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsControlV1).await?;
        let handled = retry_agent(chat_id.to_owned(), target.run_id.clone()).await.unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This agent could not be run again. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `detachAgent(deviceId, chatId, agentId, options?)`.
    pub async fn detach_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref detach_agent) = self.agent_ports.detach_agent else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        if !options.include_background {
            return Err(HostError::service(
                ErrorCode::CapabilityDenied,
                "Detaching an agent to the background requires agents:background-v1.",
                403,
            ));
        }
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        let active = self.ports.events.current(chat_id);
        let detachable = target.version == 2
            && target.execution == "foreground"
            && target.depth == 1
            && target.parent_run_id.is_none()
            && target.context == "fresh"
            && !aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
            && active.as_ref().is_some_and(|a| a.generation_id == target.generation_id);
        if !detachable {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "Only active foreground helpers can be detached to the background.",
                409,
            ));
        }
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsControlV1).await?;
        let handled = detach_agent(chat_id.to_owned(), target.run_id.clone()).await.unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This agent could not be detached to the background. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `discardAgentWorktree(deviceId, chatId, agentId, confirmed, options?)`.
    pub async fn discard_agent_worktree(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        confirmed: bool,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref discard) = self.agent_ports.discard_agent_worktree else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        if !options.include_worktrees {
            return Err(HostError::service(
                ErrorCode::CapabilityDenied,
                "Discarding a worktree requires agents:worktrees.",
                403,
            ));
        }
        if !confirmed {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                "Discarding a worktree requires explicit confirmation.",
                400,
            ));
        }
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        let disposition = target.worktree_summary.as_ref().map(|w| w.disposition.as_str());
        if target.version != 2
            || !aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
            || !matches!(disposition, Some("retained_dirty" | "retained_commits"))
        {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This agent does not have a retained worktree to discard.",
                409,
            ));
        }
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsControlV1).await?;
        let handled = discard(chat_id.to_owned(), target.run_id.clone(), true).await.unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This worktree could not be discarded. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `answerAgentQuestion(deviceId, chatId, agentId, questionId, reply, options?)`.
    pub async fn answer_agent_question(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        question_id: &str,
        reply: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let (Some(read_q), Some(answer_q)) =
            (&self.agent_ports.read_agent_questions, &self.agent_ports.answer_agent_question)
        else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsQuestionsV1).await?;
        let target = self.resolve_owned_target_agent(device_id, chat_id, agent_id, options).await?;
        if target.version != 2
            || aiden_remote_proto::agent_roster::CHAT_AGENT_TERMINAL_STATES.contains(&target.state.as_str())
        {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This question is no longer waiting for an answer. Refresh and try again.",
                409,
            ));
        }
        let pending_questions = read_q(chat_id.to_owned()).await?;
        let pending = pending_questions.into_iter().find(|entry| {
            entry.chat_id == chat_id
                && entry.workspace_id == target.workspace_id
                && entry.run_id == target.run_id
                && self.public_id("question", chat_id, &entry.escalation_id) == question_id
        });
        let Some(pending) = pending else {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This question is no longer waiting for an answer. Refresh and try again.",
                409,
            ));
        };
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsQuestionsV1).await?;
        let handled =
            answer_q(chat_id.to_owned(), target.run_id.clone(), pending.escalation_id.clone(), reply.to_owned())
                .await
                .unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This question has already been answered or expired. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `resumeWorkflow(deviceId, chatId, publicWorkflowId, options?)`.
    pub async fn resume_workflow(
        &self,
        device_id: &str,
        chat_id: &str,
        public_workflow_id: &str,
        options: AgentRosterProjectionOptions,
    ) -> HostResult<Value> {
        let Some(ref resume_wf) = self.agent_ports.resume_workflow else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsWorkflowResumeV1).await?;
        let raw_runs = if let Some(ref read_agents) = self.agent_ports.read_agents {
            read_agents(chat_id.to_owned()).await?
        } else {
            crate::chat_progress_agents::AgentSnapshotList::Untrusted(Vec::new())
        };
        let decoded = decode_agent_list(&raw_runs);
        let matched_wf_id = decoded.into_iter().flatten().find_map(|run| {
            if run.version == 2
                && run.chat_id == chat_id
                && let Some(ref wf) = run.workflow
                && self.public_id("workflow", chat_id, &wf.workflow_id) == public_workflow_id
            {
                Some(wf.workflow_id.clone())
            } else {
                None
            }
        });
        let Some(real_workflow_id) = matched_wf_id else {
            return Err(HostError::service(ErrorCode::NotFound, "This workflow is unavailable in this chat.", 404));
        };
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AgentsWorkflowResumeV1).await?;
        let handled = resume_wf(chat_id.to_owned(), real_workflow_id).await.unwrap_or(false);
        if !handled {
            return Err(HostError::service(
                ErrorCode::OperationStale,
                "This workflow could not be resumed. Refresh and try again.",
                409,
            ));
        }
        self.agent_roster(device_id, chat_id, None, options).await
    }

    /// `openEvents(deviceId, chatId, grants, after, epoch?)`.
    pub async fn open_events(
        self: &Arc<Self>,
        device_id: &str,
        chat_id: &str,
        grants: &[Capability],
        after: u64,
        epoch: Option<&str>,
    ) -> HostResult<ProgressStream> {
        let mut observes_controls =
            grants.contains(&Capability::AppControlsRead) && self.ports.app_controls_enabled.is_some();
        if observes_controls {
            match (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AppControlsRead).await {
                Ok(_) => {}
                Err(error)
                    if matches!(error.code(), Some(ErrorCode::NotFound | ErrorCode::CapabilityDenied))
                        && (grants.contains(&Capability::TasksRead) || grants.contains(&Capability::AgentsRead)) =>
                {
                    observes_controls = false;
                }
                Err(error) => return Err(error),
            }
        }
        if !grants.contains(&Capability::TasksRead) && !grants.contains(&Capability::AgentsRead) && !observes_controls {
            return Err(HostError::service(ErrorCode::CapabilityDenied, "Progress access is unavailable.", 403));
        }
        // A phone that changed networks can leave half-open streams behind until the socket
        // times out. Its newest stream replaces its oldest one, so a reconnecting device is never
        // locked out by its own stale connections.
        let own: Vec<Arc<StreamState>> = lock(&self.streams)
            .iter()
            .filter(|entry| entry.device_id == device_id)
            .map(|entry| Arc::clone(&entry.state))
            .collect();
        if own.len() >= PROGRESS_STREAMS_PER_DEVICE
            && let Some(first) = own.first()
        {
            first.close();
            self.forget(first);
        }
        if lock(&self.streams).len() >= PROGRESS_STREAMS_TOTAL {
            return Err(HostError::Service(
                ServiceError::new(ErrorCode::RateLimited, "Too many progress connections. Try again shortly.", 429)
                    .retryable()
                    .detail("retryAfterSeconds", Value::from(PROGRESS_RETRY_AFTER_SECONDS as f64)),
            ));
        }
        let resumed = if after > 0 && epoch.is_none_or(|epoch| epoch == self.epoch) {
            lock(&self.cursors).get(&after).cloned()
        } else {
            None
        };
        let is_resumed =
            resumed.as_ref().is_some_and(|cursor| cursor.device_id == device_id && cursor.chat_id == chat_id);
        // Native clients drop live control snapshots when a stream disconnects, so every
        // successful subscription re-announces the controls revision even when a warm resume
        // suppresses unchanged task snapshots.
        let sent: HashMap<String, u64> = if is_resumed {
            resumed
                .as_ref()
                .map(|cursor| {
                    cursor
                        .sent
                        .iter()
                        .filter(|(kind, _)| kind.as_str() != APP_CONTROLS_CHANGED)
                        .map(|(kind, revision)| (kind.clone(), *revision))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let (invalidate, invalidate_rx) = watch::channel(0u64);
        let (wake, _wake_rx) = watch::channel(0u64);
        let (stop, stop_rx) = watch::channel(false);
        let state = Arc::new(StreamState {
            device_id: device_id.to_owned(),
            chat_id: chat_id.to_owned(),
            tasks: grants.contains(&Capability::TasksRead),
            agents: grants.contains(&Capability::AgentsRead),
            agent_options: AgentRosterProjectionOptions::from_grants(grants),
            controls: observes_controls,
            sent: Mutex::new(sent),
            pending: Mutex::new(IndexMap::new()),
            wake: wake.clone(),
            closed: Arc::new(AtomicBool::new(false)),
            stop,
        });
        lock(&self.streams).push(StreamEntry { device_id: device_id.to_owned(), state: Arc::clone(&state) });
        // Subscribe before the asynchronous read so updates during hydration cannot be lost.
        let unsubscribe: Unsubscribe = Arc::new(Mutex::new(Some(self.ports.events.subscribe(chat_id, {
            let invalidate = invalidate.clone();
            Arc::new(move || invalidate.send_modify(|tick| *tick += 1))
        }))));
        // Hydrate inline: the first pull has the current snapshot of each granted projection.
        if let Err(error) = self.refresh(&state).await {
            state.close();
            self.forget(&state);
            if let Some(unsubscribe) = lock(&unsubscribe).take() {
                unsubscribe();
            }
            return Err(error);
        }
        // Later invalidations refresh off the pump's thread; the SSE pump waits on `wake`.
        let weak: Weak<ChatProgressService> = Arc::downgrade(self);
        let task_state = Arc::clone(&state);
        let stop_for_handle = stop_rx.clone();
        tokio::spawn(async move {
            let mut ticks = invalidate_rx;
            let mut stop = stop_rx;
            let mut revalidate = tokio::time::interval(std::time::Duration::from_millis(PROGRESS_HEARTBEAT_MS));
            revalidate.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    result = stop.changed() => {
                        if result.is_err() || *stop.borrow() { break; }
                    }
                    result = ticks.changed() => {
                        if result.is_err() { break; }
                        // Coalesce a burst of invalidations into one snapshot rebuild.
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        if task_state.closed.load(Ordering::SeqCst) { break; }
                        let Some(service) = weak.upgrade() else { break };
                        if service.refresh(&task_state).await.is_err() {
                            task_state.close();
                            task_state.wake.send_modify(|tick| *tick += 1);
                            break;
                        }
                    }
                    _ = revalidate.tick() => {
                        if task_state.closed.load(Ordering::SeqCst) { break; }
                        let Some(service) = weak.upgrade() else { break };
                        if service.revalidate(&task_state).await.is_err() {
                            task_state.close();
                            task_state.wake.send_modify(|tick| *tick += 1);
                            break;
                        }
                    }
                }
            }
            if let Some(unsubscribe) = lock(&unsubscribe).take() {
                unsubscribe();
            }
            task_state.close();
            if let Some(service) = weak.upgrade() {
                service.forget(&task_state);
            }
        });
        Ok(ProgressStream {
            service: Arc::clone(self),
            state,
            wake: wake.subscribe(),
            stop: stop_for_handle,
            closed: false,
            resumed: is_resumed,
        })
    }

    fn record_cursor(&self, sequence: u64, device_id: &str, chat_id: &str, sent: &HashMap<String, u64>) {
        let mut cursors = lock(&self.cursors);
        if cursors.len() >= 1024
            && let Some(first) = cursors.keys().next().copied()
        {
            cursors.shift_remove(&first);
        }
        cursors.insert(
            sequence,
            Cursor { device_id: device_id.to_owned(), chat_id: chat_id.to_owned(), sent: sent.clone() },
        );
    }

    fn forget(&self, state: &Arc<StreamState>) {
        lock(&self.streams).retain(|entry| !Arc::ptr_eq(&entry.state, state));
    }

    async fn refresh(&self, state: &StreamState) -> HostResult<()> {
        if state.tasks {
            let snapshot = self.task_snapshot(&state.device_id, &state.chat_id).await?;
            offer(state, TASK_UPDATE, snapshot);
        }
        if state.agents {
            let roster = self.agent_roster(&state.device_id, &state.chat_id, None, state.agent_options).await?;
            offer(state, AGENTS_UPDATE, roster);
        }
        if state.controls {
            self.authorize_controls(&state.device_id, &state.chat_id).await?;
            let mut snapshot = Object::new();
            snapshot.insert("revision", Value::from(self.ports.events.app_controls_revision() as f64));
            offer(state, APP_CONTROLS_CHANGED, Value::Object(snapshot));
        }
        state.wake.send_modify(|tick| *tick += 1);
        Ok(())
    }

    async fn revalidate(&self, state: &StreamState) -> HostResult<()> {
        if state.tasks {
            (self.ports.authorize)(state.device_id.clone(), state.chat_id.clone(), Capability::TasksRead).await?;
        }
        if state.agents {
            (self.ports.authorize)(state.device_id.clone(), state.chat_id.clone(), Capability::AgentsRead).await?;
        }
        if state.controls {
            self.authorize_controls(&state.device_id, &state.chat_id).await?;
        }
        Ok(())
    }

    async fn authorize_controls(&self, device_id: &str, chat_id: &str) -> HostResult<()> {
        (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AppControlsRead).await?;
        if let Some(enabled) = &self.ports.app_controls_enabled
            && !enabled().await
        {
            return Err(HostError::msg("App controls were revoked."));
        }
        Ok(())
    }

    /// `revokeDevice`: close every stream the device holds; the chat's work goes on.
    pub fn revoke_device(&self, device_id: &str) {
        let states: Vec<Arc<StreamState>> = lock(&self.streams)
            .iter()
            .filter(|entry| entry.device_id == device_id)
            .map(|entry| Arc::clone(&entry.state))
            .collect();
        for state in states {
            state.close();
            self.forget(&state);
        }
        lock(&self.cursors).retain(|_, cursor| cursor.device_id != device_id);
    }

    /// `close()`: close every stream and drop the revision and cursor caches.
    pub fn close(&self) {
        let states: Vec<Arc<StreamState>> = lock(&self.streams).iter().map(|entry| Arc::clone(&entry.state)).collect();
        for state in states {
            state.close();
        }
        lock(&self.streams).clear();
        lock(&self.versions).clear();
        lock(&self.cursors).clear();
    }
}

fn offer(state: &StreamState, event_type: &str, snapshot: Value) {
    let revision = revision_of(&snapshot);
    if lock(&state.sent).get(event_type).copied() == Some(revision) {
        lock(&state.pending).shift_remove(event_type);
    } else {
        lock(&state.pending).insert(event_type.to_owned(), snapshot);
    }
}

struct Todo {
    availability: String,
    unavailable_reason: Option<String>,
    tasks: Vec<Value>,
}

fn unavailable_todo(chat_id: &str, reason: &str) -> Value {
    let mut todo = Object::new();
    todo.insert("version", 1.into());
    todo.insert("chatId", chat_id.into());
    todo.insert("availability", "unavailable".into());
    todo.insert("unavailableReason", reason.into());
    todo.insert("tasks", Value::Array(Vec::new()));
    Value::Object(todo)
}

/// The bounded projection of a todo snapshot (`todo.tasks.map(...)`).
fn normalize_todo(todo: &Value) -> Todo {
    let availability = todo
        .get("availability")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "ready" | "unavailable"))
        .unwrap_or("unavailable");
    let unavailable_reason = todo.get("unavailableReason").and_then(Value::as_str).map(str::to_owned);
    let tasks = if availability == "ready" {
        todo.get("tasks")
            .and_then(Value::as_array)
            .map(|tasks| {
                tasks
                    .iter()
                    .filter_map(|task| {
                        let record = task.as_object()?;
                        let mut out = Object::new();
                        out.insert("id", record.get("id")?.clone());
                        out.insert("subject", record.get("subject")?.clone());
                        out.insert("status", record.get("status")?.clone());
                        if let Some(active_form) =
                            record.get("activeForm").filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
                        {
                            out.insert("activeForm", active_form.clone());
                        }
                        if let Some(blocked_by) = record
                            .get("blockedBy")
                            .filter(|value| value.as_array().is_some_and(|items| !items.is_empty()))
                        {
                            out.insert("blockedBy", blocked_by.clone());
                        }
                        Some(Value::Object(out))
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Todo { availability: availability.to_owned(), unavailable_reason, tasks }
}

use sha2::Digest as _;
