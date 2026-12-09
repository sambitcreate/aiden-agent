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

use aiden_json::{Object, Value};
use aiden_remote_proto::progress::parse_task_progress;
use aiden_remote_proto::{Capability, ErrorCode};
use indexmap::IndexMap;
use tokio::sync::watch;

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
}

/// `AidenRemoteChatProgressService` (task and app-controls projections).
pub struct ChatProgressService {
    ports: ChatProgressPorts,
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
    /// A service over `ports`; `epoch` names this process (`randomUUID()`).
    pub fn new(ports: ChatProgressPorts, epoch: impl Into<String>) -> Self {
        Self {
            ports,
            epoch: epoch.into(),
            revision: Mutex::new(0),
            versions: Mutex::new(IndexMap::new()),
            sequence: AtomicU64::new(0),
            cursors: Mutex::new(IndexMap::new()),
            streams: Mutex::new(Vec::new()),
        }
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

    /// `openEvents(deviceId, chatId, grants, after, epoch?)`.
    pub async fn open_events(
        self: &Arc<Self>,
        device_id: &str,
        chat_id: &str,
        grants: &[Capability],
        after: u64,
        epoch: Option<&str>,
    ) -> HostResult<ProgressStream> {
        let observes_controls =
            grants.contains(&Capability::AppControlsRead) && self.ports.app_controls_enabled.is_some();
        if observes_controls {
            match (self.ports.authorize)(device_id.to_owned(), chat_id.to_owned(), Capability::AppControlsRead).await {
                Ok(_) => {}
                Err(error)
                    if matches!(error.code(), Some(ErrorCode::NotFound | ErrorCode::CapabilityDenied))
                        && (grants.contains(&Capability::TasksRead) || grants.contains(&Capability::AgentsRead)) => {}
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
            // The roster projection needs the v0.4 subagent-run model; only a host that serves it
            // advertises `agents:read`, and it never reaches this port.
            tasks: grants.contains(&Capability::TasksRead),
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
