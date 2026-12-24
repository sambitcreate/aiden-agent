//! `main/services/aiden-remote-inbox-hints.ts`: the phone-only invalidation hint feed
//! (`GET /inbox/events`, contract revision 74).
//!
//! A hint names the domains that may have changed and nothing else, so it never carries a title,
//! an id or any content. Each phone hears only the domains its own grants can read. The feed is
//! separate from the desktop [`crate::host_feed`]: phones never pay for its snapshots or journal.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use aiden_json::Value;
use aiden_remote_proto::seamless_sync::{InboxHintDomain, InboxHintEvent};
use aiden_remote_proto::{Capability, ErrorCode};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::error::{HostError, HostResult, ServiceError};
use crate::streams::service::Pull;
use crate::util::{BoxFut, sha256};

/// `AIDEN_REMOTE_INBOX_HINT_HEARTBEAT_MS`: the keep-alive comment cadence.
pub const INBOX_HINT_HEARTBEAT: Duration = Duration::from_millis(25_000);
/// `AIDEN_REMOTE_INBOX_HINT_DEBOUNCE_MS`: how long one subscriber's hints coalesce.
pub const INBOX_HINT_DEBOUNCE: Duration = Duration::from_millis(150);
/// `AIDEN_REMOTE_INBOX_HINT_MAX_PENDING_FRAMES`: a subscriber this far behind is dropped.
pub const INBOX_HINT_MAX_PENDING_FRAMES: usize = 32;
/// `AIDEN_REMOTE_INBOX_HINT_TRACKER_DEBOUNCE_MS`: how long chat and run changes coalesce before
/// the tracker reads the chat list.
pub const INBOX_HINT_TRACKER_DEBOUNCE: Duration = Duration::from_millis(50);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `canReceiveInboxHintDomain`: a phone never hears of a domain its own grants cannot read.
pub fn can_receive_inbox_hint_domain(capabilities: &[Capability], domain: InboxHintDomain) -> bool {
    let has = |capability| capabilities.contains(&capability);
    match domain {
        InboxHintDomain::Chats | InboxHintDomain::Models => has(Capability::ChatRead),
        InboxHintDomain::Bots | InboxHintDomain::RoutineFeed => has(Capability::BotRead),
        InboxHintDomain::Workspaces => has(Capability::WorkspaceRead),
        InboxHintDomain::Runs => has(Capability::RunsObserve) && has(Capability::ChatRead),
        InboxHintDomain::Schedules | InboxHintDomain::KeepAwake => has(Capability::ScheduleRead),
    }
}

/// `AidenRemoteInboxHintServiceOptions`.
#[derive(Debug, Clone, Copy)]
pub struct InboxHintOptions {
    /// Keep-alive cadence.
    pub heartbeat: Duration,
    /// Per-subscriber coalescing window.
    pub debounce: Duration,
    /// Frames a slow subscriber may leave unread.
    pub max_pending_frames: usize,
}

impl Default for InboxHintOptions {
    fn default() -> Self {
        Self {
            heartbeat: INBOX_HINT_HEARTBEAT,
            debounce: INBOX_HINT_DEBOUNCE,
            max_pending_frames: INBOX_HINT_MAX_PENDING_FRAMES,
        }
    }
}

/// Drops one subscriber's connection (`response.destroy()`).
pub type Disconnect = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct SubscriberState {
    frames: VecDeque<String>,
    dirty: BTreeSet<InboxHintDomain>,
    flush_scheduled: bool,
}

struct Subscriber {
    id: u64,
    device_id: String,
    capabilities: Vec<Capability>,
    state: Mutex<SubscriberState>,
    closed: AtomicBool,
    wake: Notify,
    disconnect: Disconnect,
    // Changes are announced from any thread; the debounce always runs on the stream's runtime.
    runtime: Handle,
}

impl Subscriber {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        lock(&self.state).dirty.clear();
        self.wake.notify_one();
        (self.disconnect)();
    }

    /// `flushSubscriber`: one hint frame for everything that changed in the window.
    fn flush(&self, max_pending_frames: usize) {
        {
            let mut state = lock(&self.state);
            state.flush_scheduled = false;
            if self.is_closed() || state.dirty.is_empty() {
                return;
            }
            // The set iterates in wire order.
            let domains: Vec<InboxHintDomain> = std::mem::take(&mut state.dirty).into_iter().collect();
            if state.frames.len() < max_pending_frames {
                state.frames.push_back(hint_frame(&InboxHintEvent::Hint(domains)));
                drop(state);
                self.wake.notify_one();
                return;
            }
        }
        self.close();
    }
}

fn hint_frame(event: &InboxHintEvent) -> String {
    // Hints carry no id: there is nothing to resume, a reconnecting phone refreshes on `ready`.
    format!("event: {}\ndata: {}\n\n", event.event_type(), aiden_json::to_string(&event.to_value()))
}

/// `AidenRemoteInboxHintService`.
pub struct InboxHintService {
    options: InboxHintOptions,
    subscribers: Mutex<HashMap<String, Vec<Arc<Subscriber>>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    on_subscribe: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for InboxHintService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboxHintService").field("options", &self.options).finish_non_exhaustive()
    }
}

impl InboxHintService {
    /// A feed with no subscribers.
    pub fn new(options: InboxHintOptions) -> Self {
        Self {
            options,
            subscribers: Mutex::default(),
            next_id: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            on_subscribe: OnceLock::new(),
        }
    }

    /// The keep-alive cadence its streams use.
    pub fn heartbeat(&self) -> Duration {
        self.options.heartbeat
    }

    /// Runs `listener` whenever a subscriber registers. Only the first listener is kept.
    pub fn on_subscribe(&self, listener: impl Fn() + Send + Sync + 'static) {
        self.on_subscribe.set(Box::new(listener)).ok();
    }

    /// `hasSubscribersFor`: at least one open stream may hear of `domain`.
    pub fn has_subscribers_for(&self, domain: InboxHintDomain) -> bool {
        lock(&self.subscribers).values().flatten().any(|subscriber| {
            !subscriber.is_closed() && can_receive_inbox_hint_domain(&subscriber.capabilities, domain)
        })
    }

    /// `open(device, response, admit)`: registers a subscriber whose first frame is `ready`.
    /// `admit` is the caller's revocation fence; nothing is registered when it refuses.
    /// `disconnect` drops the connection when the subscriber is revoked, replaced or too slow.
    ///
    /// Must be called on a Tokio runtime, which then drives the subscriber's debounce.
    pub fn open(
        self: &Arc<Self>,
        device_id: &str,
        capabilities: &[Capability],
        admit: impl FnOnce() -> HostResult<()>,
        disconnect: Disconnect,
    ) -> HostResult<InboxHintCursor> {
        admit()?;
        let subscriber = Arc::new(Subscriber {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            device_id: device_id.to_owned(),
            capabilities: capabilities.to_vec(),
            state: Mutex::new(SubscriberState {
                frames: VecDeque::from([hint_frame(&InboxHintEvent::Ready)]),
                ..SubscriberState::default()
            }),
            closed: AtomicBool::new(false),
            wake: Notify::new(),
            disconnect,
            runtime: Handle::current(),
        });
        {
            let mut subscribers = lock(&self.subscribers);
            // Read under the lock `close` drains, so no stream registers after shutdown.
            if self.closed.load(Ordering::SeqCst) {
                return Err(shutting_down());
            }
            subscribers.entry(device_id.to_owned()).or_default().push(Arc::clone(&subscriber));
        }
        if let Some(listener) = self.on_subscribe.get() {
            listener();
        }
        Ok(InboxHintCursor { service: Arc::downgrade(self), subscriber })
    }

    /// `notify(domain)`: `domain` may have changed. Debounced per subscriber and filtered by its
    /// grants. Callable from any thread.
    pub fn notify(&self, domain: InboxHintDomain) {
        let subscribers = lock(&self.subscribers);
        for subscriber in subscribers.values().flatten() {
            if subscriber.is_closed() || !can_receive_inbox_hint_domain(&subscriber.capabilities, domain) {
                continue;
            }
            let mut state = lock(&subscriber.state);
            state.dirty.insert(domain);
            if std::mem::replace(&mut state.flush_scheduled, true) {
                continue;
            }
            let (weak, debounce, limit) =
                (Arc::downgrade(subscriber), self.options.debounce, self.options.max_pending_frames.max(1));
            subscriber.runtime.spawn(async move {
                tokio::time::sleep(debounce).await;
                if let Some(subscriber) = weak.upgrade() {
                    subscriber.flush(limit);
                }
            });
        }
    }

    /// `revokeDevice`: closes every hint stream the device holds.
    pub fn revoke_device(&self, device_id: &str) {
        let owned = lock(&self.subscribers).remove(device_id).unwrap_or_default();
        for subscriber in owned {
            subscriber.close();
        }
    }

    /// `disconnectAll`: drops every stream; phones may reconnect.
    pub fn disconnect_all(&self) {
        let all: Vec<_> = lock(&self.subscribers).drain().flat_map(|(_, owned)| owned).collect();
        for subscriber in all {
            subscriber.close();
        }
    }

    /// `close`: drops every stream and refuses new ones.
    pub fn close(&self) {
        {
            let _subscribers = lock(&self.subscribers);
            self.closed.store(true, Ordering::SeqCst);
        }
        self.disconnect_all();
    }

    fn release(&self, subscriber: &Subscriber) {
        let mut subscribers = lock(&self.subscribers);
        if let Some(owned) = subscribers.get_mut(&subscriber.device_id) {
            owned.retain(|candidate| candidate.id != subscriber.id);
            if owned.is_empty() {
                subscribers.remove(&subscriber.device_id);
            }
        }
    }
}

fn shutting_down() -> HostError {
    HostError::Service(
        ServiceError::new(
            ErrorCode::ServerInterrupted,
            "Inbox hints are shutting down on this Aiden installation.",
            503,
        )
        .retryable(),
    )
}

/// One open hint stream. Dropping it unsubscribes.
pub struct InboxHintCursor {
    service: Weak<InboxHintService>,
    subscriber: Arc<Subscriber>,
}

impl InboxHintCursor {
    /// The next frame, one per pull, so an unread stream is counted by its pending frames.
    pub fn pull(&mut self) -> Pull {
        if self.subscriber.is_closed() {
            return Pull::Abort;
        }
        lock(&self.subscriber.state).frames.pop_front().map_or(Pull::Wait, |frame| Pull::Frames(vec![frame]))
    }

    /// Waits for a frame or the close; `false` once closed.
    pub async fn changed(&mut self) -> bool {
        self.subscriber.wake.notified().await;
        !self.subscriber.is_closed()
    }

    /// Whether the service closed this stream.
    pub fn is_closed(&self) -> bool {
        self.subscriber.is_closed()
    }
}

impl Drop for InboxHintCursor {
    fn drop(&mut self) {
        self.subscriber.closed.store(true, Ordering::SeqCst);
        if let Some(service) = self.service.upgrade() {
            service.release(&self.subscriber);
        }
    }
}

/// Where the tracker sends hints (`Pick<AidenRemoteInboxHintService, "notify" | "hasSubscribersFor">`).
pub trait InboxHintTarget: Send + Sync {
    /// `notify(domain)`.
    fn notify(&self, domain: InboxHintDomain);
    /// `hasSubscribersFor(domain)`.
    fn has_subscribers_for(&self, domain: InboxHintDomain) -> bool;
}

impl InboxHintTarget for InboxHintService {
    fn notify(&self, domain: InboxHintDomain) {
        Self::notify(self, domain);
    }

    fn has_subscribers_for(&self, domain: InboxHintDomain) -> bool {
        Self::has_subscribers_for(self, domain)
    }
}

/// `hostFeedChats()`: the visible non-Bot summaries and the ids of the Bots' chats.
pub type InboxHintChats = (Vec<Value>, HashSet<String>);

/// `AidenRemoteInboxHintChatSource`.
pub trait InboxHintChatSource: Send + Sync {
    /// The current chats.
    fn host_feed_chats(&self) -> BoxFut<'_, HostResult<InboxHintChats>>;
}

#[derive(Default)]
struct TrackerState {
    signature: Option<[u8; 32]>,
    chat_changes: u64,
    seed: bool,
    chats: bool,
    runs: HashSet<String>,
    running: bool,
}

impl TrackerState {
    fn has_work(&self) -> bool {
        self.seed || self.chats || !self.runs.is_empty()
    }
}

/// `createAidenRemoteInboxHintTracker`: filters chat and run changes against the visible chats, so
/// a change only a Bot's chat saw never reaches a phone without `bot:read`.
///
/// A burst coalesces behind the debounce into at most one read in flight and one follow-up.
pub struct InboxHintTracker {
    hints: Arc<dyn InboxHintTarget>,
    chats: Arc<dyn InboxHintChatSource>,
    debounce: Duration,
    runtime: Handle,
    state: Mutex<TrackerState>,
    seeded: Notify,
    idle: Notify,
}

impl std::fmt::Debug for InboxHintTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboxHintTracker").field("debounce", &self.debounce).finish_non_exhaustive()
    }
}

impl InboxHintTracker {
    /// A tracker whose reads run on `runtime`; its notes are callable from any thread.
    pub fn new(
        hints: Arc<dyn InboxHintTarget>,
        chats: Arc<dyn InboxHintChatSource>,
        debounce: Duration,
        runtime: Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            hints,
            chats,
            debounce,
            runtime,
            state: Mutex::default(),
            seeded: Notify::new(),
            idle: Notify::new(),
        })
    }

    /// `seedBaseline`: records the visible chats without a hint (called on subscribe).
    pub fn seed_baseline(self: &Arc<Self>) {
        if self.hints.has_subscribers_for(InboxHintDomain::Chats) {
            self.schedule(|state| state.seed = true);
            self.seeded.notify_one();
        }
    }

    /// `noteChatsChanged`: hints `chats` when a visible non-Bot summary really changed.
    pub fn note_chats_changed(self: &Arc<Self>) {
        if self.hints.has_subscribers_for(InboxHintDomain::Chats) {
            self.schedule(|state| {
                state.chat_changes += 1;
                state.chats = true;
            });
        }
    }

    /// `noteRunChanged`: hints `runs` when `chat_id` is a visible non-Bot chat. A removed run was
    /// already announced as finished.
    pub fn note_run_changed(self: &Arc<Self>, chat_id: &str, removed: bool) {
        if !removed && self.hints.has_subscribers_for(InboxHintDomain::Runs) {
            self.schedule(|state| {
                state.runs.insert(chat_id.to_owned());
            });
        }
    }

    /// Waits until every noted change was read and hinted.
    pub async fn settled(&self) {
        loop {
            let idle = self.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if !lock(&self.state).running {
                return;
            }
            idle.await;
        }
    }

    fn schedule(self: &Arc<Self>, note: impl FnOnce(&mut TrackerState)) {
        let mut state = lock(&self.state);
        note(&mut state);
        if !std::mem::replace(&mut state.running, true) {
            let tracker = Arc::clone(self);
            self.runtime.spawn(async move { tracker.run().await });
        }
    }

    async fn run(self: Arc<Self>) {
        loop {
            // A seed does not wait: until it is read, the first change has nothing to compare with.
            let debounce = tokio::time::sleep(self.debounce);
            tokio::pin!(debounce);
            while !lock(&self.state).seed {
                tokio::select! {
                    () = &mut debounce => break,
                    () = self.seeded.notified() => {}
                }
            }
            self.flush().await;
            let mut state = lock(&self.state);
            if !state.has_work() {
                state.running = false;
                self.idle.notify_waiters();
                return;
            }
        }
    }

    async fn flush(&self) {
        let (seed, chats, runs, changes_before) = {
            let mut state = lock(&self.state);
            (
                std::mem::take(&mut state.seed),
                std::mem::take(&mut state.chats),
                std::mem::take(&mut state.runs),
                state.chat_changes,
            )
        };
        let need_chats = (seed || chats) && self.hints.has_subscribers_for(InboxHintDomain::Chats);
        let need_runs = !runs.is_empty() && self.hints.has_subscribers_for(InboxHintDomain::Runs);
        if !need_chats && !need_runs {
            return;
        }
        // A failed read is transient: the next change, or the phone's own safety poll, recovers.
        let Ok((summaries, bot_chat_ids)) = self.chats.host_feed_chats().await else { return };
        if need_chats {
            let signature = sha256(aiden_json::to_string(&Value::Array(summaries.clone())).as_bytes());
            let changed = {
                let mut state = lock(&self.state);
                let raced = chats || state.chat_changes != changes_before;
                state.signature.replace(signature).map_or(raced, |previous| previous != signature)
            };
            if changed {
                self.hints.notify(InboxHintDomain::Chats);
            }
        }
        if need_runs
            && summaries
                .iter()
                .filter_map(|summary| summary.get("id").and_then(Value::as_str))
                .any(|id| runs.contains(id) && !bot_chat_ids.contains(id))
        {
            self.hints.notify(InboxHintDomain::Runs);
        }
    }
}

/// A host's hint service and tracker together: what `/inbox/events` serves, and where the host
/// reports its changes.
#[derive(Debug, Clone)]
pub struct InboxHints {
    service: Arc<InboxHintService>,
    tracker: Arc<InboxHintTracker>,
}

impl InboxHints {
    /// The hints over `chats`, seeding the chat baseline when a phone subscribes.
    pub fn start(chats: Arc<dyn InboxHintChatSource>, runtime: Handle) -> Self {
        let service = Arc::new(InboxHintService::new(InboxHintOptions::default()));
        let target: Arc<dyn InboxHintTarget> = Arc::clone(&service) as _;
        let tracker = InboxHintTracker::new(target, chats, INBOX_HINT_TRACKER_DEBOUNCE, runtime);
        let seeded = Arc::downgrade(&tracker);
        service.on_subscribe(move || {
            if let Some(tracker) = seeded.upgrade() {
                tracker.seed_baseline();
            }
        });
        Self { service, tracker }
    }

    /// What the router serves.
    pub fn service(&self) -> &Arc<InboxHintService> {
        &self.service
    }

    /// `domain` changed.
    pub fn notify(&self, domain: InboxHintDomain) {
        self.service.notify(domain);
    }

    /// A Bot or its routines changed.
    pub fn notify_bots(&self) {
        self.service.notify(InboxHintDomain::Bots);
        self.service.notify(InboxHintDomain::RoutineFeed);
    }

    /// Something a chat summary is made from may have changed.
    pub fn note_chats_changed(&self) {
        self.tracker.note_chats_changed();
    }

    /// A chat's run changed.
    pub fn note_run_changed(&self, chat_id: &str, removed: bool) {
        self.tracker.note_run_changed(chat_id, removed);
    }
}
