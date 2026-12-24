//! On-demand in-memory command output hub (`main/services/command-output-hub.ts`).
//!
//! Buffers credential-redacted, bounded UTF-8 tails in memory keyed by `(stream_id, tool_call_id)`
//! with LRU caps (64 live, 16 recently finished, 256 evicted tombstones) and delivers coalesced
//! frames ONLY to active subscribers. Unsubscribed commands emit zero frames or wakes.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_shared::command_output::{
    CommandOutputFrame, CommandOutputFrameKind, CommandOutputRedactionStep, CommandOutputRedactor,
    CommandOutputSnapshot, CommandOutputStatus, MAX_COMMAND_TAIL_BYTES, trim_command_output_tail,
};

pub use aiden_shared::command_output::MAX_COMMAND_TAIL_BYTES as DEFAULT_MAX_TAIL_BYTES;

/// Maximum concurrently buffered live commands (`MAX_LIVE_COMMANDS`).
pub const MAX_LIVE_COMMANDS: usize = 64;
/// Maximum recently finished commands retained for late inspection (`MAX_FINISHED_COMMANDS`).
pub const MAX_FINISHED_COMMANDS: usize = 16;
/// Maximum evicted `(stream_id, tool_call_id)` tombstones kept (`MAX_EVICTED_KEYS`).
pub const MAX_EVICTED_KEYS: usize = 256;
/// Default append coalescing interval in milliseconds (`COMMAND_OUTPUT_APPEND_INTERVAL_MS`).
pub const COMMAND_OUTPUT_APPEND_INTERVAL_MS: u64 = 100;
/// Pending append byte threshold before switching to a full `Replace` frame (`MAX_PENDING_APPEND_BYTES`).
pub const MAX_PENDING_APPEND_BYTES: usize = 16 * 1024;
/// Coalescing interval after pending append overflow (`COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS`).
pub const COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS: u64 = 500;

/// Configuration for [`CommandOutputHub`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandOutputHubOptions {
    pub max_live_commands: usize,
    pub max_finished_commands: usize,
    pub max_evicted_keys: usize,
    pub max_tail_bytes: usize,
    pub append_interval_ms: u64,
    pub max_pending_append_bytes: usize,
    pub overflow_backoff_ms: u64,
}

impl Default for CommandOutputHubOptions {
    fn default() -> Self {
        Self {
            max_live_commands: MAX_LIVE_COMMANDS,
            max_finished_commands: MAX_FINISHED_COMMANDS,
            max_evicted_keys: MAX_EVICTED_KEYS,
            max_tail_bytes: MAX_COMMAND_TAIL_BYTES,
            append_interval_ms: COMMAND_OUTPUT_APPEND_INTERVAL_MS,
            max_pending_append_bytes: MAX_PENDING_APPEND_BYTES,
            overflow_backoff_ms: COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS,
        }
    }
}

/// Optional callback notified when the hub has a coalesced subscriber flush scheduled `delay_ms`
/// from now (e.g., to wake the desktop UI loop).
pub type ScheduleFlushFn = Arc<dyn Fn(u64) + Send + Sync>;

/// Callback delivering one frame to a subscriber.
pub type FrameSink = Arc<dyn Fn(CommandOutputFrame) + Send + Sync>;

/// One active panel subscription (`CommandOutputSubscriber`).
#[derive(Clone)]
pub struct CommandOutputSubscriber {
    pub id: String,
    pub owner_document_id: String,
    pub subscription_id: Option<String>,
    pub send: FrameSink,
}

/// Options for [`CommandOutputHub::subscribe`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommandOutputSubscribeOptions {
    /// When `true` (active generation stream), subscribing before `begin()` registers a waiting
    /// subscriber and returns `status: Live`. When `false`, unknown non-evicted commands return
    /// `status: Unavailable` without registering a subscriber.
    pub allow_wait: bool,
}

/// Options for [`CommandOutputHub::append`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommandOutputAppendOptions {
    /// Trailing Unicode scalar count to replace when an upstream streaming redactor rewrote an
    /// already-emitted partial-line prefix.
    pub replace_tail_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EntryKey {
    stream_id: String,
    tool_call_id: String,
}

impl EntryKey {
    fn new(stream_id: &str, tool_call_id: &str) -> Self {
        Self { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() }
    }
}

/// Insertion/recency-ordered map with O(1) lookup and bounded eviction.
#[derive(Default)]
struct LruMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + std::hash::Hash + Clone, V> LruMap<K, V> {
    fn len(&self) -> usize {
        self.map.len()
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.map.get_mut(key)
    }

    fn touch(&mut self, key: &K) {
        if self.map.contains_key(key) {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
        }
    }

    fn insert(&mut self, key: K, value: V) {
        if self.map.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        let removed = self.map.remove(key)?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        Some(removed)
    }

    fn pop_oldest(&mut self) -> Option<(K, V)> {
        while let Some(oldest) = self.order.pop_front() {
            if let Some(value) = self.map.remove(&oldest) {
                return Some((oldest, value));
            }
        }
        None
    }

    fn keys_for_stream(&self, stream_id: &str) -> Vec<K>
    where
        K: AsRef<EntryKey>,
    {
        self.order.iter().filter(|k| k.as_ref().stream_id == stream_id).cloned().collect()
    }
}

impl AsRef<EntryKey> for EntryKey {
    fn as_ref(&self) -> &EntryKey {
        self
    }
}

struct CommandEntry {
    stream_id: String,
    tool_call_id: String,
    owner_document_id: Option<String>,
    redactor: CommandOutputRedactor,
    tail: String,
    truncated: bool,
    finished: bool,
}

impl CommandEntry {
    fn snapshot(&self, status: CommandOutputStatus) -> CommandOutputSnapshot {
        CommandOutputSnapshot {
            stream_id: self.stream_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            status,
            text: self.tail.clone(),
            truncated: self.truncated,
            finished: self.finished,
        }
    }
}

struct SubscriberState {
    owner_document_id: String,
    subscription_id: Option<String>,
    send: FrameSink,
    pending_append: String,
    needs_replace: bool,
    overflowed: bool,
    backoff: bool,
    flush_due_at_ms: Option<u64>,
}

impl SubscriberState {
    fn clear_pending(&mut self) {
        self.pending_append.clear();
        self.needs_replace = false;
        self.overflowed = false;
        self.backoff = false;
        self.flush_due_at_ms = None;
    }
}

struct HubInner {
    options: CommandOutputHubOptions,
    live: LruMap<EntryKey, CommandEntry>,
    finished: LruMap<EntryKey, CommandEntry>,
    evicted: LruMap<EntryKey, ()>,
    subscribers: HashMap<EntryKey, HashMap<String, SubscriberState>>,
    schedule_flush: Option<ScheduleFlushFn>,
}

/// Thread-safe, on-demand command output hub.
pub struct CommandOutputHub {
    inner: Mutex<HubInner>,
}

impl std::fmt::Debug for CommandOutputHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        f.debug_struct("CommandOutputHub")
            .field("live", &inner.live.len())
            .field("finished", &inner.finished.len())
            .field("evicted", &inner.evicted.len())
            .field("subscribed_keys", &inner.subscribers.len())
            .finish()
    }
}

impl Default for CommandOutputHub {
    fn default() -> Self {
        Self::new(CommandOutputHubOptions::default())
    }
}

fn truncate_trailing_chars(buf: &mut String, remove_chars: usize) {
    if remove_chars == 0 {
        return;
    }
    let total = buf.chars().count();
    if remove_chars >= total {
        buf.clear();
        return;
    }
    let keep = total - remove_chars;
    if let Some((idx, _)) = buf.char_indices().nth(keep) {
        buf.truncate(idx);
    }
}

impl CommandOutputHub {
    pub fn new(options: CommandOutputHubOptions) -> Self {
        Self {
            inner: Mutex::new(HubInner {
                options,
                live: LruMap::default(),
                finished: LruMap::default(),
                evicted: LruMap::default(),
                subscribers: HashMap::new(),
                schedule_flush: None,
            }),
        }
    }

    pub fn set_schedule_flush(&self, callback: Option<ScheduleFlushFn>) {
        self.lock().schedule_flush = callback;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HubInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Register a live command entry when execution starts (before output arrives).
    pub fn begin(&self, stream_id: &str, tool_call_id: &str, owner_document_id: Option<&str>) {
        let mut evicted_deliveries = Vec::new();
        {
            let mut inner = self.lock();
            let key = EntryKey::new(stream_id, tool_call_id);
            if let Some(existing) = inner.live.get_mut(&key) {
                if let Some(owner) = owner_document_id {
                    existing.owner_document_id = Some(owner.to_owned());
                }
                inner.live.touch(&key);
                return;
            }
            inner.finished.remove(&key);
            inner.evicted.remove(&key);
            inner.live.insert(
                key,
                CommandEntry {
                    stream_id: stream_id.to_owned(),
                    tool_call_id: tool_call_id.to_owned(),
                    owner_document_id: owner_document_id.map(str::to_owned),
                    redactor: CommandOutputRedactor::new(),
                    tail: String::new(),
                    truncated: false,
                    finished: false,
                },
            );
            inner.evict_live_if_needed(&mut evicted_deliveries);
        }
        deliver(evicted_deliveries);
    }

    /// Redact and append decoded text to a live command, coalescing frames only for active
    /// subscribers. Redaction always runs before tail trimming.
    pub fn append(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        text: &str,
        now_ms: u64,
        owner_document_id: Option<&str>,
        options: CommandOutputAppendOptions,
    ) {
        if text.is_empty() {
            return;
        }
        let mut evicted_deliveries = Vec::new();
        let mut wake: Option<(ScheduleFlushFn, u64)> = None;
        {
            let mut inner = self.lock();
            let key = EntryKey::new(stream_id, tool_call_id);
            if !inner.live.map.contains_key(&key) {
                inner.finished.remove(&key);
                inner.evicted.remove(&key);
                inner.live.insert(
                    key.clone(),
                    CommandEntry {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        owner_document_id: owner_document_id.map(str::to_owned),
                        redactor: CommandOutputRedactor::new(),
                        tail: String::new(),
                        truncated: false,
                        finished: false,
                    },
                );
                inner.evict_live_if_needed(&mut evicted_deliveries);
            } else {
                if let Some(owner) = owner_document_id
                    && let Some(entry) = inner.live.get_mut(&key)
                    && entry.owner_document_id.is_none()
                {
                    entry.owner_document_id = Some(owner.to_owned());
                }
                inner.live.touch(&key);
            }

            let max_tail_bytes = inner.options.max_tail_bytes;
            let max_pending_bytes = inner.options.max_pending_append_bytes;
            let append_interval_ms = inner.options.append_interval_ms;
            let overflow_backoff_ms = inner.options.overflow_backoff_ms;

            let Some(entry) = inner.live.get_mut(&key) else {
                return;
            };
            let redaction_step = entry.redactor.push(text);
            let (step_remove, redacted_text) = match redaction_step {
                CommandOutputRedactionStep::Noop => return,
                CommandOutputRedactionStep::Append(t) => (0, t),
                CommandOutputRedactionStep::RewriteSuffix { remove_chars, text: t } => (remove_chars, t),
            };
            let remove_chars = options.replace_tail_chars.saturating_add(step_remove);
            if remove_chars > 0 {
                truncate_trailing_chars(&mut entry.tail, remove_chars);
            }
            entry.tail.push_str(&redacted_text);
            if entry.tail.len() > max_tail_bytes {
                entry.truncated = true;
                let trimmed = trim_command_output_tail(&entry.tail, max_tail_bytes);
                entry.tail = trimmed.text;
            }

            let mut min_delay: Option<u64> = None;
            if let Some(subs) = inner.subscribers.get_mut(&key) {
                for sub in subs.values_mut() {
                    if remove_chars > 0 {
                        if !sub.needs_replace && sub.pending_append.chars().count() >= remove_chars {
                            truncate_trailing_chars(&mut sub.pending_append, remove_chars);
                            sub.pending_append.push_str(&redacted_text);
                            if sub.pending_append.len() > max_pending_bytes {
                                sub.needs_replace = true;
                                sub.overflowed = true;
                                sub.pending_append.clear();
                            }
                        } else {
                            sub.needs_replace = true;
                            sub.pending_append.clear();
                        }
                    } else if !sub.needs_replace {
                        sub.pending_append.push_str(&redacted_text);
                        if sub.pending_append.len() > max_pending_bytes {
                            sub.needs_replace = true;
                            sub.overflowed = true;
                            sub.pending_append.clear();
                        }
                    }
                    if sub.flush_due_at_ms.is_none() {
                        let delay = if sub.backoff { overflow_backoff_ms } else { append_interval_ms };
                        sub.flush_due_at_ms = Some(now_ms.saturating_add(delay));
                        min_delay = Some(min_delay.map_or(delay, |d| d.min(delay)));
                    }
                }
            }
            if let (Some(delay), Some(cb)) = (min_delay, inner.schedule_flush.clone()) {
                wake = Some((cb, delay));
            }
        }
        deliver(evicted_deliveries);
        if let Some((cb, delay)) = wake {
            cb(delay);
        }
    }

    /// Flush every subscriber whose coalescing timer has elapsed at `now_ms`.
    /// Returns the shortest remaining delay (in ms) if any subscriber still waits.
    pub fn flush_due(&self, now_ms: u64) -> Option<u64> {
        let mut deliveries = Vec::new();
        let next_delay;
        {
            let mut inner = self.lock();
            let mut soonest: Option<u64> = None;
            let keys: Vec<EntryKey> = inner.subscribers.keys().cloned().collect();
            for key in keys {
                let Some(entry) = inner.live.get(&key) else {
                    continue;
                };
                let tail = entry.tail.clone();
                let truncated = entry.truncated;
                let stream_id = entry.stream_id.clone();
                let tool_call_id = entry.tool_call_id.clone();
                let Some(subs) = inner.subscribers.get_mut(&key) else {
                    continue;
                };
                for sub in subs.values_mut() {
                    let Some(due) = sub.flush_due_at_ms else {
                        continue;
                    };
                    if due > now_ms {
                        let rem = due.saturating_sub(now_ms);
                        soonest = Some(soonest.map_or(rem, |s| s.min(rem)));
                        continue;
                    }
                    sub.flush_due_at_ms = None;
                    if sub.needs_replace {
                        let overflowed = sub.overflowed;
                        sub.needs_replace = false;
                        sub.overflowed = false;
                        sub.pending_append.clear();
                        sub.backoff = overflowed;
                        deliveries.push((
                            Arc::clone(&sub.send),
                            CommandOutputFrame {
                                stream_id: stream_id.clone(),
                                tool_call_id: tool_call_id.clone(),
                                subscription_id: sub.subscription_id.clone(),
                                kind: CommandOutputFrameKind::Replace,
                                text: tail.clone(),
                                truncated: truncated || overflowed,
                                finished: false,
                            },
                        ));
                    } else if !sub.pending_append.is_empty() {
                        let text = std::mem::take(&mut sub.pending_append);
                        sub.backoff = false;
                        deliveries.push((
                            Arc::clone(&sub.send),
                            CommandOutputFrame {
                                stream_id: stream_id.clone(),
                                tool_call_id: tool_call_id.clone(),
                                subscription_id: sub.subscription_id.clone(),
                                kind: CommandOutputFrameKind::Append,
                                text,
                                truncated,
                                finished: false,
                            },
                        ));
                    }
                }
            }
            next_delay = soonest;
        }
        deliver(deliveries);
        next_delay
    }

    /// Mark one command finished, immediately flush active subscribers, and move the entry to the
    /// bounded recently-finished LRU cache.
    pub fn finish(&self, stream_id: &str, tool_call_id: &str) {
        let mut deliveries = Vec::new();
        {
            let mut inner = self.lock();
            let key = EntryKey::new(stream_id, tool_call_id);
            let Some(mut entry) = inner.live.remove(&key) else {
                if let Some(waiting) = inner.subscribers.remove(&key) {
                    for (_, mut sub) in waiting {
                        sub.clear_pending();
                        deliveries.push((
                            sub.send,
                            CommandOutputFrame {
                                stream_id: stream_id.to_owned(),
                                tool_call_id: tool_call_id.to_owned(),
                                subscription_id: sub.subscription_id,
                                kind: CommandOutputFrameKind::Finished,
                                text: String::new(),
                                truncated: false,
                                finished: true,
                            },
                        ));
                    }
                }
                return;
            };
            entry.finished = true;
            if let Some(subs) = inner.subscribers.remove(&key) {
                for (_, mut sub) in subs {
                    let needs_replace = sub.needs_replace;
                    let overflowed = sub.overflowed;
                    let pending_append = std::mem::take(&mut sub.pending_append);
                    sub.clear_pending();
                    let frame = if needs_replace {
                        CommandOutputFrame {
                            stream_id: stream_id.to_owned(),
                            tool_call_id: tool_call_id.to_owned(),
                            subscription_id: sub.subscription_id,
                            kind: CommandOutputFrameKind::Replace,
                            text: entry.tail.clone(),
                            truncated: entry.truncated || overflowed,
                            finished: true,
                        }
                    } else if !pending_append.is_empty() {
                        CommandOutputFrame {
                            stream_id: stream_id.to_owned(),
                            tool_call_id: tool_call_id.to_owned(),
                            subscription_id: sub.subscription_id,
                            kind: CommandOutputFrameKind::Append,
                            text: pending_append,
                            truncated: entry.truncated,
                            finished: true,
                        }
                    } else {
                        CommandOutputFrame {
                            stream_id: stream_id.to_owned(),
                            tool_call_id: tool_call_id.to_owned(),
                            subscription_id: sub.subscription_id,
                            kind: CommandOutputFrameKind::Finished,
                            text: String::new(),
                            truncated: entry.truncated,
                            finished: true,
                        }
                    };
                    deliveries.push((sub.send, frame));
                }
            }
            inner.finished.insert(key, entry);
            inner.evict_finished_if_needed();
        }
        deliver(deliveries);
    }

    /// Finish every live command belonging to `stream_id` (and settle waiting subscribers).
    pub fn finish_stream(&self, stream_id: &str) {
        let keys: Vec<String> = {
            let inner = self.lock();
            let mut ids: Vec<String> =
                inner.live.keys_for_stream(stream_id).into_iter().map(|k| k.tool_call_id).collect();
            for k in inner.subscribers.keys() {
                if k.stream_id == stream_id && !ids.contains(&k.tool_call_id) {
                    ids.push(k.tool_call_id.clone());
                }
            }
            ids
        };
        for tool_call_id in keys {
            self.finish(stream_id, &tool_call_id);
        }
    }

    /// Subscribe a panel to `(stream_id, tool_call_id)`.
    ///
    /// Returns an explicit snapshot (`Live`, `Finished`, `Evicted`, or `Unavailable`) and pushes
    /// an initial `Replace` frame when buffered output exists.
    pub fn subscribe(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        subscriber: CommandOutputSubscriber,
        options: CommandOutputSubscribeOptions,
    ) -> CommandOutputSnapshot {
        let mut initial_delivery = None;
        let snapshot = {
            let mut inner = self.lock();
            let key = EntryKey::new(stream_id, tool_call_id);
            if inner.finished.map.contains_key(&key) {
                inner.finished.touch(&key);
                if let Some(entry) = inner.finished.get(&key) {
                    initial_delivery = Some((
                        subscriber.send,
                        CommandOutputFrame {
                            stream_id: stream_id.to_owned(),
                            tool_call_id: tool_call_id.to_owned(),
                            subscription_id: subscriber.subscription_id,
                            kind: CommandOutputFrameKind::Replace,
                            text: entry.tail.clone(),
                            truncated: entry.truncated,
                            finished: true,
                        },
                    ));
                    entry.snapshot(CommandOutputStatus::Finished)
                } else {
                    CommandOutputSnapshot {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        status: CommandOutputStatus::Unavailable,
                        text: String::new(),
                        truncated: false,
                        finished: true,
                    }
                }
            } else if !inner.live.map.contains_key(&key) {
                if inner.evicted.map.contains_key(&key) {
                    CommandOutputSnapshot {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        status: CommandOutputStatus::Evicted,
                        text: String::new(),
                        truncated: false,
                        finished: true,
                    }
                } else if !options.allow_wait {
                    CommandOutputSnapshot {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        status: CommandOutputStatus::Unavailable,
                        text: String::new(),
                        truncated: false,
                        finished: true,
                    }
                } else {
                    inner.subscribers.entry(key).or_default().insert(
                        subscriber.id,
                        SubscriberState {
                            owner_document_id: subscriber.owner_document_id,
                            subscription_id: subscriber.subscription_id,
                            send: subscriber.send,
                            pending_append: String::new(),
                            needs_replace: false,
                            overflowed: false,
                            backoff: false,
                            flush_due_at_ms: None,
                        },
                    );
                    CommandOutputSnapshot {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        status: CommandOutputStatus::Live,
                        text: String::new(),
                        truncated: false,
                        finished: false,
                    }
                }
            } else {
                inner.live.touch(&key);
                let snap = inner
                    .live
                    .get(&key)
                    .map(|e| e.snapshot(CommandOutputStatus::Live))
                    .unwrap_or_else(|| CommandOutputSnapshot {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        status: CommandOutputStatus::Live,
                        text: String::new(),
                        truncated: false,
                        finished: false,
                    });
                let send = Arc::clone(&subscriber.send);
                let sub_id = subscriber.subscription_id.clone();
                inner.subscribers.entry(key).or_default().insert(
                    subscriber.id,
                    SubscriberState {
                        owner_document_id: subscriber.owner_document_id,
                        subscription_id: subscriber.subscription_id,
                        send: subscriber.send,
                        pending_append: String::new(),
                        needs_replace: false,
                        overflowed: false,
                        backoff: false,
                        flush_due_at_ms: None,
                    },
                );
                initial_delivery = Some((
                    send,
                    CommandOutputFrame {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        subscription_id: sub_id,
                        kind: CommandOutputFrameKind::Replace,
                        text: snap.text.clone(),
                        truncated: snap.truncated,
                        finished: false,
                    },
                ));
                snap
            }
        };
        if let Some((send, frame)) = initial_delivery {
            send(frame);
        }
        snapshot
    }

    /// Remove one subscriber.
    pub fn unsubscribe(&self, stream_id: &str, tool_call_id: &str, subscriber_id: &str) {
        let mut inner = self.lock();
        let key = EntryKey::new(stream_id, tool_call_id);
        let remove_key = if let Some(subs) = inner.subscribers.get_mut(&key) {
            subs.remove(subscriber_id);
            subs.is_empty()
        } else {
            false
        };
        if remove_key {
            inner.subscribers.remove(&key);
        }
    }

    /// Remove all subscriptions owned by `owner_document_id` (window close / chat switch).
    pub fn unsubscribe_owner(&self, owner_document_id: &str) {
        let mut inner = self.lock();
        inner.subscribers.retain(|_, subs| {
            subs.retain(|_, sub| sub.owner_document_id != owner_document_id);
            !subs.is_empty()
        });
    }

    /// Drop all buffered state and subscribers for `stream_id`.
    pub fn clear_stream(&self, stream_id: &str) {
        let mut inner = self.lock();
        for key in inner.live.keys_for_stream(stream_id) {
            inner.live.remove(&key);
        }
        for key in inner.finished.keys_for_stream(stream_id) {
            inner.finished.remove(&key);
        }
        for key in inner.evicted.keys_for_stream(stream_id) {
            inner.evicted.remove(&key);
        }
        inner.subscribers.retain(|key, _| key.stream_id != stream_id);
    }

    /// Read-only inspection of current counts (for tests).
    pub fn counts(&self) -> (usize, usize, usize) {
        let inner = self.lock();
        let sub_count: usize = inner.subscribers.values().map(HashMap::len).sum();
        (inner.live.len(), inner.finished.len(), sub_count)
    }
}

impl HubInner {
    fn record_evicted(&mut self, key: EntryKey) {
        self.evicted.insert(key, ());
        while self.evicted.len() > self.options.max_evicted_keys {
            self.evicted.pop_oldest();
        }
    }

    fn evict_live_if_needed(&mut self, deliveries: &mut Vec<(FrameSink, CommandOutputFrame)>) {
        while self.live.len() > self.options.max_live_commands {
            let Some((oldest_key, evicted_entry)) = self.live.pop_oldest() else {
                break;
            };
            self.record_evicted(oldest_key.clone());
            if let Some(subs) = self.subscribers.remove(&oldest_key) {
                for (_, mut sub) in subs {
                    sub.clear_pending();
                    deliveries.push((
                        sub.send,
                        CommandOutputFrame {
                            stream_id: evicted_entry.stream_id.clone(),
                            tool_call_id: evicted_entry.tool_call_id.clone(),
                            subscription_id: sub.subscription_id,
                            kind: CommandOutputFrameKind::Evicted,
                            text: String::new(),
                            truncated: evicted_entry.truncated,
                            finished: true,
                        },
                    ));
                }
            }
        }
    }

    fn evict_finished_if_needed(&mut self) {
        while self.finished.len() > self.options.max_finished_commands {
            let Some((oldest_key, _)) = self.finished.pop_oldest() else {
                break;
            };
            self.record_evicted(oldest_key);
        }
    }
}

fn deliver(deliveries: Vec<(FrameSink, CommandOutputFrame)>) {
    for (send, frame) in deliveries {
        send(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collector() -> (Arc<Mutex<Vec<CommandOutputFrame>>>, FrameSink) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink_frames = Arc::clone(&frames);
        let sink: FrameSink = Arc::new(move |frame| {
            sink_frames.lock().unwrap_or_else(PoisonError::into_inner).push(frame);
        });
        (frames, sink)
    }

    #[test]
    fn unsubscribed_commands_emit_no_frames_and_late_subscriber_receives_redacted_tail() {
        let hub = CommandOutputHub::default();
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        hub.set_schedule_flush(Some(Arc::new(move |_| {
            wakes_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })));

        hub.begin("stream-1", "call-1", Some("win-1"));
        hub.append(
            "stream-1",
            "call-1",
            "starting\nOPENAI_API_",
            10,
            Some("win-1"),
            CommandOutputAppendOptions::default(),
        );
        hub.append(
            "stream-1",
            "call-1",
            "KEY=sk-proj-secret123456\n",
            20,
            Some("win-1"),
            CommandOutputAppendOptions::default(),
        );
        assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0);

        let (frames, send) = collector();
        let snap = hub.subscribe(
            "stream-1",
            "call-1",
            CommandOutputSubscriber {
                id: "sub-1".into(),
                owner_document_id: "win-1".into(),
                subscription_id: Some("panel-1".into()),
                send,
            },
            CommandOutputSubscribeOptions::default(),
        );
        assert_eq!(snap.status, CommandOutputStatus::Live);
        assert_eq!(snap.text, "starting\nOPENAI_API_KEY=[REDACTED]\n");
        let received = frames.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].kind, CommandOutputFrameKind::Replace);
        assert_eq!(received[0].text, "starting\nOPENAI_API_KEY=[REDACTED]\n");
    }

    #[test]
    fn huge_output_stays_bounded_to_64kib_tail() {
        let hub = CommandOutputHub::default();
        hub.begin("stream-1", "call-1", None);
        let chunk = "x".repeat(64 * 1024);
        // Simulate 100 MB (1600 x 64 KiB) of output.
        for i in 0..1600 {
            hub.append("stream-1", "call-1", &chunk, i, None, CommandOutputAppendOptions::default());
        }
        hub.append("stream-1", "call-1", "TAIL-END\n", 1601, None, CommandOutputAppendOptions::default());
        hub.finish("stream-1", "call-1");

        let (_frames, send) = collector();
        let snap = hub.subscribe(
            "stream-1",
            "call-1",
            CommandOutputSubscriber {
                id: "sub-1".into(),
                owner_document_id: "win-1".into(),
                subscription_id: None,
                send,
            },
            CommandOutputSubscribeOptions::default(),
        );
        assert_eq!(snap.status, CommandOutputStatus::Finished);
        assert!(snap.truncated);
        assert!(snap.text.len() <= MAX_COMMAND_TAIL_BYTES);
        assert!(snap.text.ends_with("TAIL-END\n"));
    }

    #[test]
    fn lru_eviction_notifies_active_subscriber_and_marks_tombstone() {
        let hub = CommandOutputHub::new(CommandOutputHubOptions {
            max_live_commands: 2,
            max_finished_commands: 1,
            ..CommandOutputHubOptions::default()
        });
        hub.begin("s", "call-1", None);
        let (frames, send) = collector();
        let _ = hub.subscribe(
            "s",
            "call-1",
            CommandOutputSubscriber {
                id: "sub-1".into(),
                owner_document_id: "win-1".into(),
                subscription_id: None,
                send,
            },
            CommandOutputSubscribeOptions::default(),
        );
        hub.begin("s", "call-2", None);
        hub.begin("s", "call-3", None);

        let received = frames.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(received.last().map(|f| f.kind), Some(CommandOutputFrameKind::Evicted));
        drop(received);

        let (_f2, send2) = collector();
        let snap = hub.subscribe(
            "s",
            "call-1",
            CommandOutputSubscriber {
                id: "sub-2".into(),
                owner_document_id: "win-1".into(),
                subscription_id: None,
                send: send2,
            },
            CommandOutputSubscribeOptions::default(),
        );
        assert_eq!(snap.status, CommandOutputStatus::Evicted);
        assert!(snap.finished);
    }

    #[test]
    fn coalesces_appends_at_100ms_and_switches_to_replace_on_16k_overflow() {
        let hub = CommandOutputHub::default();
        hub.begin("s", "call-1", None);
        let (frames, send) = collector();
        let _ = hub.subscribe(
            "s",
            "call-1",
            CommandOutputSubscriber {
                id: "sub-1".into(),
                owner_document_id: "win-1".into(),
                subscription_id: None,
                send,
            },
            CommandOutputSubscribeOptions::default(),
        );
        frames.lock().unwrap_or_else(PoisonError::into_inner).clear();

        hub.append("s", "call-1", "a", 100, None, CommandOutputAppendOptions::default());
        hub.append("s", "call-1", "b", 120, None, CommandOutputAppendOptions::default());
        assert_eq!(hub.flush_due(150), Some(50));
        assert!(frames.lock().unwrap_or_else(PoisonError::into_inner).is_empty());

        assert_eq!(hub.flush_due(200), None);
        {
            let received = frames.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].kind, CommandOutputFrameKind::Append);
            assert_eq!(received[0].text, "ab");
        }
        frames.lock().unwrap_or_else(PoisonError::into_inner).clear();

        // Exceed 16 KiB pending append cap -> Replace + 500ms backoff on next burst.
        let big = "z".repeat(20 * 1024);
        hub.append("s", "call-1", &big, 300, None, CommandOutputAppendOptions::default());
        assert_eq!(hub.flush_due(400), None);
        {
            let received = frames.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].kind, CommandOutputFrameKind::Replace);
            assert!(received[0].truncated);
        }
        frames.lock().unwrap_or_else(PoisonError::into_inner).clear();
        hub.append("s", "call-1", "after", 410, None, CommandOutputAppendOptions::default());
        assert_eq!(hub.flush_due(510), Some(400));
        assert_eq!(hub.flush_due(910), None);
        assert_eq!(frames.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    }
}
