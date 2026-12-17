//! Port of `main/services/peer-run-subscriptions.ts` and
//! `main/services/run-transcript-checkpoint.ts`: ref-counted shared run streams with bounded
//! event buffers, evicted attention/transcript checkpoints, and idle eviction timers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value, json};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::types::{PeerRunEvent, PeerRunStreamState, PeerRunSubscription, PeerRunTarget};

/// Idle stream retention before eviction (5 min).
pub const PEER_RUN_EVICT_MS: u64 = 300_000;
/// Live run streams per host; the host feed is the 17th stream slot.
pub const PEER_LIVE_RUNS_PER_HOST: usize = 16;
/// Live run streams + host feeds across all hosts.
pub const PEER_LIVE_STREAMS_TOTAL: usize = 64;
/// Maximum buffered events per stream.
pub const PEER_RUN_BUFFER_EVENTS: usize = 512;
/// Maximum buffered bytes per stream.
pub const PEER_RUN_BUFFER_BYTES: usize = 1_048_576;

const MAX_PREFIX_LENGTH: usize = 32_768;
const MAX_TIMELINE_BYTES: usize = 128 * 1024;

/// Error returned when per-host or global live stream slots are full (`PeerRunLimitError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Too many live conversations are open on other devices.")]
pub struct PeerRunLimitError;

fn is_run_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_chat_id(s: &str) -> bool {
    (1..=160).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Validates a renderer-supplied run target (`peerRunTarget`).
pub fn peer_run_target(value: &Value) -> Result<PeerRunTarget, String> {
    let record = value.as_object().ok_or_else(|| "Invalid run target.".to_owned())?;
    if record.len() != 1 {
        return Err("Invalid run target.".to_owned());
    }
    if let Some(chat_id) = record.get("chatId").and_then(Value::as_str)
        && is_chat_id(chat_id)
    {
        return Ok(PeerRunTarget::Chat { chat_id: chat_id.to_owned() });
    }
    if let Some(run_id) = record.get("runId").and_then(Value::as_str)
        && is_run_id(run_id)
    {
        return Ok(PeerRunTarget::Run { run_id: run_id.to_owned() });
    }
    Err("Invalid run target.".to_owned())
}

/// Stream key (`chat:<chatId>` or `run:<runId>`).
pub fn peer_run_key(target: &PeerRunTarget) -> String {
    match target {
        PeerRunTarget::Chat { chat_id } => format!("chat:{chat_id}"),
        PeerRunTarget::Run { run_id } => format!("run:{run_id}"),
    }
}

/// Public reply content retained through the last evicted event (`RunTranscriptCheckpoint`).
#[derive(Debug, Clone)]
pub struct RunTranscriptCheckpoint {
    pub text: Option<String>,
    pub reasoning: Option<String>,
    pub timeline: Option<Value>,
}

impl RunTranscriptCheckpoint {
    /// Creates a checkpoint (`complete = true` starts with empty strings; `false` starts unknown).
    pub fn new(complete: bool) -> Self {
        if complete {
            Self { text: Some(String::new()), reasoning: Some(String::new()), timeline: None }
        } else {
            Self { text: None, reasoning: None, timeline: None }
        }
    }

    /// Folds one evicted event into the checkpoint.
    pub fn apply(&mut self, event_type: &str, payload: &Object) {
        match event_type {
            "text_delta" => {
                if let (Some(prefix), Some(delta)) = (&mut self.text, payload.get("text").and_then(Value::as_str)) {
                    if prefix.len() + delta.len() <= MAX_PREFIX_LENGTH {
                        prefix.push_str(delta);
                    } else {
                        self.text = None;
                    }
                }
            }
            "reasoning_delta" => {
                if let (Some(prefix), Some(delta)) = (&mut self.reasoning, payload.get("text").and_then(Value::as_str))
                {
                    if prefix.len() + delta.len() <= MAX_PREFIX_LENGTH {
                        prefix.push_str(delta);
                    } else {
                        self.reasoning = None;
                    }
                }
            }
            "timeline" => {
                self.set_timeline(payload.get("timeline"));
            }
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
        let Some(val) = value else {
            self.timeline = None;
            return;
        };
        if !val.is_array() {
            self.timeline = None;
            return;
        }
        let serialized = aiden_json::to_string(val);
        self.timeline = (serialized.len() <= MAX_TIMELINE_BYTES).then(|| val.clone());
    }

    /// Inserts checkpoint fields into `out`.
    pub fn write_into(&self, out: &mut Object) {
        if let Some(text) = &self.text {
            out.insert("replyText", text.as_str().into());
        }
        if let Some(reasoning) = &self.reasoning {
            out.insert("replyReasoning", reasoning.as_str().into());
        }
        if let Some(timeline) = &self.timeline {
            out.insert("timeline", timeline.clone());
        }
    }
}

fn bounded_prefix(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    (s.len() <= MAX_PREFIX_LENGTH).then(|| s.to_owned())
}

#[derive(Default)]
struct EvictedAttention {
    approvals: IndexMap<String, Object>,
    questions: IndexMap<String, Object>,
    last: Option<PeerRunEvent>,
    settled: bool,
}

fn prompt_entries(value: Option<&Value>, id_key: &str) -> IndexMap<String, Object> {
    let mut out = IndexMap::new();
    let Some(arr) = value.and_then(Value::as_array) else {
        return out;
    };
    for entry in arr {
        if let Some(obj) = entry.as_object()
            && let Some(id) = obj.get(id_key).and_then(Value::as_str)
            && !id.is_empty()
        {
            out.insert(id.to_owned(), obj.clone());
        }
    }
    out
}

fn fold_attention(attention: &mut EvictedAttention, event: &PeerRunEvent) {
    attention.last = Some(event.clone());
    let payload = &event.payload;
    match event.event_type.as_str() {
        "approval_required" => {
            if let Some(id) = payload.get("approvalId").and_then(Value::as_str)
                && !id.is_empty()
            {
                attention.approvals.insert(id.to_owned(), payload.clone());
            }
        }
        "approval_resolved" => {
            if let Some(id) = payload.get("approvalId").and_then(Value::as_str) {
                attention.approvals.shift_remove(id);
            }
        }
        "question_required" => {
            if let Some(id) = payload.get("promptId").and_then(Value::as_str)
                && !id.is_empty()
            {
                attention.questions.insert(id.to_owned(), payload.clone());
            }
        }
        "question_resolved" => {
            if let Some(id) = payload.get("promptId").and_then(Value::as_str) {
                attention.questions.shift_remove(id);
            }
        }
        "snapshot" => {
            if payload.get("reason").and_then(Value::as_str) == Some("gap") {
                attention.approvals = prompt_entries(payload.get("approvals"), "approvalId");
                attention.questions = prompt_entries(payload.get("questions"), "promptId");
            }
        }
        _ => {
            if event.terminal || event.event_type == "run.ended" {
                attention.approvals.clear();
                attention.questions.clear();
                attention.settled = true;
            }
        }
    }
}

/// Pluggable timer interface for deterministic eviction tests (`PeerRunTimers`).
pub trait PeerRunTimers: Send + Sync {
    /// Schedules `callback` after `ms`, returning an opaque timer handle.
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64;
    /// Cancels a previously scheduled timer handle.
    fn clear(&self, handle: u64);
}

/// Real tokio-backed [`PeerRunTimers`].
pub struct TokioRunTimers {
    next_id: Mutex<u64>,
    handles: Mutex<HashMap<u64, tokio::task::AbortHandle>>,
    runtime: Arc<Mutex<Option<tokio::runtime::Handle>>>,
}

impl Default for TokioRunTimers {
    fn default() -> Self {
        Self::on_runtime(Arc::default())
    }
}

impl TokioRunTimers {
    /// Timers also set from a thread outside tokio (the app's window), which run on `runtime`.
    pub fn on_runtime(runtime: Arc<Mutex<Option<tokio::runtime::Handle>>>) -> Self {
        Self { next_id: Mutex::new(1), handles: Mutex::new(HashMap::new()), runtime }
    }

    fn handle(&self) -> Option<tokio::runtime::Handle> {
        tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
}

impl PeerRunTimers for TokioRunTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> u64 {
        let id = {
            let mut next = self.next_id.lock().unwrap_or_else(PoisonError::into_inner);
            let id = *next;
            *next += 1;
            id
        };
        if let Some(rt) = self.handle() {
            let handle = rt.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                callback();
            });
            self.handles.lock().unwrap_or_else(PoisonError::into_inner).insert(id, handle.abort_handle());
        }
        id
    }

    fn clear(&self, handle: u64) {
        if let Some(abort) = self.handles.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle) {
            abort.abort();
        }
    }
}

struct BufferedEvent {
    event: PeerRunEvent,
    bytes: usize,
}

/// One shared run stream on one host (`PeerRunStream`).
pub struct PeerRunStream {
    pub host_id: String,
    pub key: String,
    pub target: PeerRunTarget,
    pub run_id: Option<String>,
    pub chat_id: Option<String>,
    pub state: PeerRunStreamState,
    pub cursor: u64,
    pub ended: bool,
    floor: u64,
    buffer: VecDeque<BufferedEvent>,
    bytes: usize,
    transcript: RunTranscriptCheckpoint,
    evicted: EvictedAttention,
    pub subscribers: HashSet<String>,
    pub evict_timer: Option<u64>,
    pub controller: Option<CancellationToken>,
    pub loop_gen: u64,
}

impl PeerRunStream {
    /// Creates a new stream starting after `open_after`.
    pub fn new(host_id: String, key: String, target: PeerRunTarget, open_after: u64) -> Self {
        let (run_id, chat_id) = match &target {
            PeerRunTarget::Chat { chat_id } => (None, Some(chat_id.clone())),
            PeerRunTarget::Run { run_id } => (Some(run_id.clone()), None),
        };
        Self {
            host_id,
            key,
            target,
            run_id,
            chat_id,
            state: PeerRunStreamState::Waiting,
            cursor: open_after,
            ended: false,
            floor: open_after,
            buffer: VecDeque::new(),
            bytes: 0,
            transcript: RunTranscriptCheckpoint::new(open_after == 0),
            evicted: EvictedAttention::default(),
            subscribers: HashSet::new(),
            evict_timer: None,
            controller: None,
            loop_gen: 0,
        }
    }

    /// Resets the buffer when a chat target moves to a newer run.
    pub fn switch_run(&mut self, run_id: &str) {
        if self.run_id.as_deref() == Some(run_id) {
            return;
        }
        self.run_id = Some(run_id.to_owned());
        self.cursor = 0;
        self.floor = 0;
        self.transcript = RunTranscriptCheckpoint::new(true);
        self.ended = false;
        self.buffer.clear();
        self.bytes = 0;
        self.evicted = EvictedAttention::default();
    }

    /// Accepts an event into the ring buffer, returning true iff it is new.
    pub fn accept(&mut self, event: PeerRunEvent) -> bool {
        if let Some(run_id) = &self.run_id
            && &event.stream_id != run_id
        {
            return false;
        }
        if self.run_id.is_none() {
            self.run_id = Some(event.stream_id.clone());
        }
        if self.chat_id.is_none()
            && let Some(cid) = event.payload.get("chatId").and_then(Value::as_str)
            && is_chat_id(cid)
        {
            self.chat_id = Some(cid.to_owned());
        }
        if event.event_type == "run.ended" {
            if self.ended || event.sequence < self.cursor {
                return false;
            }
            self.ended = true;
        } else if event.event_type == "snapshot" {
            if event.sequence < self.cursor {
                return false;
            }
            if event.payload.get("reason").and_then(Value::as_str) == Some("gap") {
                self.buffer.clear();
                self.bytes = 0;
                self.floor = event.sequence.saturating_sub(1);
                self.evicted = EvictedAttention::default();
                self.transcript = RunTranscriptCheckpoint::new(false);
            }
        } else if event.sequence <= self.cursor {
            return false;
        }
        self.cursor = event.sequence;
        let bytes = serde_json::to_string(&event).map_or(256, |s| s.len());
        self.buffer.push_back(BufferedEvent { event, bytes });
        self.bytes += bytes;
        while self.buffer.len() > PEER_RUN_BUFFER_EVENTS
            || (self.bytes > PEER_RUN_BUFFER_BYTES && self.buffer.len() > 1)
        {
            if let Some(dropped) = self.buffer.pop_front() {
                self.bytes = self.bytes.saturating_sub(dropped.bytes);
                self.floor = self.floor.max(dropped.event.sequence);
                fold_attention(&mut self.evicted, &dropped.event);
                self.transcript.apply(&dropped.event.event_type, &dropped.event.payload);
            }
        }
        true
    }

    fn evicted_snapshot(&self) -> Option<PeerRunEvent> {
        let last = self.evicted.last.as_ref()?;
        if self.evicted.settled {
            return None;
        }
        let mut payload = Object::new();
        payload.insert("reason", "gap".into());
        self.transcript.write_into(&mut payload);
        let state = if !self.evicted.approvals.is_empty() {
            "needs_approval"
        } else if !self.evicted.questions.is_empty() {
            "needs_input"
        } else {
            "working"
        };
        payload.insert("state", state.into());
        payload
            .insert("approvals", Value::Array(self.evicted.approvals.values().cloned().map(Value::Object).collect()));
        payload
            .insert("questions", Value::Array(self.evicted.questions.values().cloned().map(Value::Object).collect()));
        payload.insert("nextSequence", json!(self.floor + 1));
        Some(PeerRunEvent {
            protocol_version: last.protocol_version,
            stream_id: last.stream_id.clone(),
            sequence: self.floor,
            timestamp: last.timestamp.clone(),
            event_type: "snapshot".to_owned(),
            terminal: false,
            payload,
        })
    }

    /// Projects the stream for a subscriber resuming after `after_sequence`.
    pub fn view(&self, subscription_id: String, after_sequence: u64) -> PeerRunSubscription {
        let mut events: Vec<PeerRunEvent> = self
            .buffer
            .iter()
            .map(|entry| entry.event.clone())
            .filter(|event| {
                event.sequence > after_sequence || (event.event_type == "run.ended" && event.sequence == after_sequence)
            })
            .collect();
        let truncated = after_sequence < self.floor;
        if truncated && let Some(summary) = self.evicted_snapshot() {
            events.insert(0, summary);
        }
        PeerRunSubscription {
            subscription_id,
            key: self.key.clone(),
            run_id: self.run_id.clone(),
            chat_id: self.chat_id.clone(),
            state: self.state,
            events,
            truncated,
        }
    }
}

/// Shared ref-counted run stream registry (`PeerRunSubscriptions`).
pub struct PeerRunSubscriptions {
    inner: Arc<Mutex<SubscriptionsInner>>,
    timers: Arc<dyn PeerRunTimers>,
    on_drop: Arc<dyn Fn(Arc<Mutex<PeerRunStream>>) + Send + Sync>,
    feeds: Arc<dyn Fn() -> usize + Send + Sync>,
    evict_after_ms: u64,
}

struct SubscriptionEntry {
    stream: Arc<Mutex<PeerRunStream>>,
    owner: String,
}

#[derive(Default)]
struct SubscriptionsInner {
    streams: IndexMap<String, IndexMap<String, Arc<Mutex<PeerRunStream>>>>,
    subscriptions: HashMap<String, SubscriptionEntry>,
}

/// Result of [`PeerRunSubscriptions::acquire`].
pub struct AcquiredRunStream {
    pub subscription_id: String,
    pub stream: Arc<Mutex<PeerRunStream>>,
    pub created: bool,
}

impl PeerRunSubscriptions {
    /// Creates a new subscription registry.
    pub fn new(
        timers: Arc<dyn PeerRunTimers>,
        on_drop: Arc<dyn Fn(Arc<Mutex<PeerRunStream>>) + Send + Sync>,
        feeds: Arc<dyn Fn() -> usize + Send + Sync>,
        evict_after_ms: Option<u64>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SubscriptionsInner::default())),
            timers,
            on_drop,
            feeds,
            evict_after_ms: evict_after_ms.unwrap_or(PEER_RUN_EVICT_MS),
        }
    }

    /// Total open streams across all hosts.
    pub fn size(&self) -> usize {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).streams.values().map(IndexMap::len).sum()
    }

    /// All open streams for `host_id`.
    pub fn for_host(&self, host_id: &str) -> Vec<Arc<Mutex<PeerRunStream>>> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .streams
            .get(host_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// All open streams across all hosts.
    pub fn all(&self) -> Vec<Arc<Mutex<PeerRunStream>>> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .streams
            .values()
            .flat_map(|m| m.values().cloned())
            .collect()
    }

    /// Acquires (or attaches to) a stream for `(host_id, target)`.
    pub fn acquire(
        &self,
        host_id: &str,
        target: PeerRunTarget,
        owner: &str,
        after_sequence: u64,
    ) -> Result<AcquiredRunStream, PeerRunLimitError> {
        let key = peer_run_key(&target);
        let (stream, created, subscription_id, evicted) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let existing = inner.streams.get(host_id).and_then(|m| m.get(&key)).cloned();
            let mut evicted_stream: Option<Arc<Mutex<PeerRunStream>>> = None;
            let (stream, created) = if let Some(s) = existing {
                (s, false)
            } else {
                let host_len = inner.streams.get(host_id).map_or(0, IndexMap::len);
                let total_len: usize = inner.streams.values().map(IndexMap::len).sum();
                let host_full = host_len >= PEER_LIVE_RUNS_PER_HOST;
                let total_full = total_len + (self.feeds)() >= PEER_LIVE_STREAMS_TOTAL;
                if host_full || total_full {
                    let candidate = if host_full {
                        inner.streams.get(host_id).and_then(|m| {
                            m.values()
                                .find(|s| s.lock().unwrap_or_else(PoisonError::into_inner).subscribers.is_empty())
                                .cloned()
                        })
                    } else {
                        inner
                            .streams
                            .values()
                            .flat_map(|m| m.values())
                            .find(|s| s.lock().unwrap_or_else(PoisonError::into_inner).subscribers.is_empty())
                            .cloned()
                    };
                    let Some(victim) = candidate else {
                        return Err(PeerRunLimitError);
                    };
                    remove_stream_locked(&mut inner, &victim, self.timers.as_ref());
                    evicted_stream = Some(victim);
                }
                let s =
                    Arc::new(Mutex::new(PeerRunStream::new(host_id.to_owned(), key.clone(), target, after_sequence)));
                inner.streams.entry(host_id.to_owned()).or_default().insert(key, Arc::clone(&s));
                (s, true)
            };

            let subscription_id = uuid::Uuid::new_v4().to_string();
            {
                let mut guard = stream.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(timer) = guard.evict_timer.take() {
                    self.timers.clear(timer);
                }
                guard.subscribers.insert(subscription_id.clone());
            }
            inner.subscriptions.insert(
                subscription_id.clone(),
                SubscriptionEntry { stream: Arc::clone(&stream), owner: owner.to_owned() },
            );
            (stream, created, subscription_id, evicted_stream)
        };
        if let Some(victim) = evicted {
            (self.on_drop)(victim);
        }
        Ok(AcquiredRunStream { subscription_id, stream, created })
    }

    /// Releases one subscription (only its owning document may release it).
    pub fn release(&self, subscription_id: &str, owner: &str) -> bool {
        let stream = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(entry) = inner.subscriptions.get(subscription_id) else {
                return false;
            };
            if entry.owner != owner {
                return false;
            }
            let entry = inner.subscriptions.remove(subscription_id);
            entry.map(|e| e.stream)
        };
        let Some(stream) = stream else {
            return false;
        };
        let mut guard = stream.lock().unwrap_or_else(PoisonError::into_inner);
        guard.subscribers.remove(subscription_id);
        if guard.subscribers.is_empty() && guard.evict_timer.is_none() {
            let inner_ref = Arc::clone(&self.inner);
            let stream_ref = Arc::clone(&stream);
            let timers = Arc::clone(&self.timers);
            let on_drop = Arc::clone(&self.on_drop);
            let handle = self.timers.set(
                Box::new(move || {
                    let should_drop = {
                        let mut s = stream_ref.lock().unwrap_or_else(PoisonError::into_inner);
                        s.evict_timer = None;
                        s.subscribers.is_empty()
                    };
                    if should_drop {
                        let removed = {
                            let mut inner = inner_ref.lock().unwrap_or_else(PoisonError::into_inner);
                            remove_stream_locked(&mut inner, &stream_ref, timers.as_ref())
                        };
                        if removed {
                            on_drop(stream_ref);
                        }
                    }
                }),
                self.evict_after_ms,
            );
            guard.evict_timer = Some(handle);
        }
        true
    }

    /// Releases every subscription owned by `owner`.
    pub fn release_owner(&self, owner: &str) {
        let ids: Vec<String> = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .subscriptions
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.release(&id, owner);
        }
    }

    /// Drops every stream for `host_id`.
    pub fn drop_host(&self, host_id: &str) {
        for stream in self.for_host(host_id) {
            self.drop_stream(&stream);
        }
    }

    /// Drops every open stream.
    pub fn close(&self) {
        for stream in self.all() {
            self.drop_stream(&stream);
        }
    }

    /// Drops a single stream immediately.
    pub fn drop_stream(&self, stream: &Arc<Mutex<PeerRunStream>>) {
        let removed = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            remove_stream_locked(&mut inner, stream, self.timers.as_ref())
        };
        if removed {
            (self.on_drop)(Arc::clone(stream));
        }
    }
}

fn remove_stream_locked(
    inner: &mut SubscriptionsInner,
    stream: &Arc<Mutex<PeerRunStream>>,
    timers: &dyn PeerRunTimers,
) -> bool {
    let (host_id, key, timer, sub_ids) = {
        let mut guard = stream.lock().unwrap_or_else(PoisonError::into_inner);
        let subs: Vec<String> = guard.subscribers.drain().collect();
        (guard.host_id.clone(), guard.key.clone(), guard.evict_timer.take(), subs)
    };
    let is_same =
        inner.streams.get(&host_id).and_then(|m| m.get(&key)).is_some_and(|existing| Arc::ptr_eq(existing, stream));
    if !is_same {
        return false;
    }
    if let Some(host_map) = inner.streams.get_mut(&host_id) {
        host_map.shift_remove(&key);
        if host_map.is_empty() {
            inner.streams.shift_remove(&host_id);
        }
    }
    if let Some(handle) = timer {
        timers.clear(handle);
    }
    for id in sub_ids {
        inner.subscriptions.remove(&id);
    }
    true
}
