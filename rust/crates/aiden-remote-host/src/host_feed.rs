//! port-of: main/services/aiden-remote-host-feed.test.ts
//! source: main/services/aiden-remote-host-feed.ts
//!
//! The host-wide change feed paired desktops read (`GET /host/events`): one transcript-free read
//! of chat summaries, workspaces and Bots diffed against the previous read, plus run states from
//! the host run registry. The journal is the only queue. A reader that falls behind retention,
//! presents a cursor from another epoch, or kept a cursor across a `bot:handoffs` switch gets a
//! fresh snapshot (chunked when the host is larger than one frame) instead of a replay.

use std::collections::{HashMap, HashSet, VecDeque};

use indexmap::IndexMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Object, Value};
use tokio::sync::Notify;

use crate::error::{HostError, HostResult};
use crate::host_runs::HostRunSummary;
use crate::util::BoxFut;

/// `AIDEN_REMOTE_HOST_FEED_MAX_EVENTS`.
pub const HOST_FEED_MAX_EVENTS: usize = 1_000;
/// `AIDEN_REMOTE_HOST_FEED_MAX_BYTES`.
pub const HOST_FEED_MAX_BYTES: usize = 8 * 1_048_576;
/// `AIDEN_REMOTE_HOST_FEED_SNAPSHOT_CHUNK_BYTES`.
pub const HOST_FEED_SNAPSHOT_CHUNK_BYTES: usize = 256 * 1_024;
/// `AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX`.
pub const HOST_FEED_BOT_PREVIEW_MAX: usize = 140;
/// `AIDEN_REMOTE_ATTENTION_SUMMARY_MAX`.
pub const ATTENTION_SUMMARY_MAX: usize = 200;
/// Frames one pull may return.
const MAX_FRAMES_PER_PULL: usize = 64;
/// `DEFAULT_DEBOUNCE_MS`.
const DEFAULT_DEBOUNCE_MS: u64 = 50;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The excerpt of a Bot's live summary the row signals need (`BotLiveSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct BotLiveSignals {
    /// The session state kind (`idle`, `interrupted`, `model_error`, …).
    pub state_kind: String,
    /// An approval, a question, a hand-off or an open issue waits on the person.
    pub needs_you: bool,
    /// When the newest reply with visible text arrived, epoch milliseconds.
    pub last_reply_at: Option<f64>,
    /// The line the host's own Bots list shows under the name.
    pub preview: Option<String>,
}

/// `isFailedBotSession(state)`.
pub fn is_failed_bot_session(state_kind: &str) -> bool {
    matches!(state_kind, "interrupted" | "model_error")
}

/// The emoji tag characters `\p{Cf}` covers (a subdivision flag keeps them inside its sequence).
fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD
        | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// `stripFormatCharacters`: a subdivision flag keeps its tag characters; joiners shape scripts and
/// emoji, so they stay; every other control or invisible formatting character goes.
fn strip_format_characters(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\u{1F3F4}' {
            let mut end = index + 1;
            while end < chars.len() && ('\u{E0020}'..='\u{E007E}').contains(&chars[end]) {
                end += 1;
            }
            if end > index + 1 && end < chars.len() && chars[end] == '\u{E007F}' {
                out.extend(&chars[index..=end]);
                index = end + 1;
                continue;
            }
        }
        let character = chars[index];
        let keep_joiner = matches!(character, '\u{200C}' | '\u{200D}');
        if keep_joiner || (!character.is_control() && !is_format_char(character)) {
            out.push(character);
        }
        index += 1;
    }
    out
}

/// `clipPendingAttentionSummary(text, max)`: one line, at most `max` characters.
pub fn clip_attention_summary(text: Option<&str>, max: usize) -> String {
    let Some(text) = text else { return String::new() };
    let mut spaced = String::with_capacity(text.len());
    let mut gap = false;
    for character in text.chars() {
        if aiden_shared::js::is_js_whitespace(character) {
            gap = true;
        } else {
            if gap && !spaced.is_empty() {
                spaced.push(' ');
            }
            gap = false;
            spaced.push(character);
        }
    }
    let stripped = strip_format_characters(&spaced);
    let mut collapsed = String::with_capacity(stripped.len());
    let mut spaces = 0;
    for character in stripped.chars() {
        if character == ' ' {
            spaces += 1;
            continue;
        }
        if spaces > 0 && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        spaces = 0;
        collapsed.push(character);
    }
    let one_line = collapsed.trim_matches(' ');
    let characters: Vec<char> = one_line.chars().collect();
    if characters.len() <= max {
        return characters.into_iter().collect();
    }
    let mut cut: String = characters[..max.saturating_sub(1)].iter().collect();
    cut = strip_format_characters(&cut);
    cut.push('\u{2026}');
    cut
}

/// `hostFeedBotSignals(live)`: revision-50 Inbox signals and the revision-66 preview.
pub fn host_feed_bot_signals(live: Option<&BotLiveSignals>) -> Object {
    let mut out = Object::new();
    let Some(live) = live else { return out };
    let failed = is_failed_bot_session(&live.state_kind);
    let replied = live.last_reply_at.filter(|value| {
        value.is_finite() && value.fract() == 0.0 && *value >= 0.0 && *value <= 9_007_199_254_740_991.0
    });
    let preview = clip_attention_summary(live.preview.as_deref(), HOST_FEED_BOT_PREVIEW_MAX);
    if live.needs_you {
        out.insert("needsYou", true.into());
    }
    if failed {
        out.insert("failed", true.into());
    }
    if let Some(replied) = replied
        && let Some(iso) = aiden_remote_proto::time::iso_millis(replied as i64)
    {
        out.insert("lastReplyAt", iso.as_str().into());
    }
    if !preview.is_empty() {
        out.insert("preview", preview.as_str().into());
    }
    out.insert("summarized", true.into());
    out
}

/// One read of each Bot's live summary.
pub type BotSummarySource =
    Arc<dyn Fn(&str) -> BoxFut<'static, Result<Option<BotLiveSignals>, HostError>> + Send + Sync>;

/// `HostFeedBotSignalsCache`: each Bot's signals kept until that Bot itself changes.
pub struct HostFeedBotSignalsCache {
    summary: BotSummarySource,
    concurrency: usize,
    kept: Mutex<HashMap<String, Object>>,
    generations: Mutex<HashMap<String, u64>>,
    changes: Mutex<u64>,
    every_bot: Mutex<u64>,
}

impl HostFeedBotSignalsCache {
    /// A cache over `summary`; `concurrency` caps parallel reads (default 4).
    pub fn new(summary: BotSummarySource, concurrency: Option<usize>) -> Self {
        Self {
            summary,
            concurrency: concurrency.unwrap_or(4).max(1),
            kept: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            changes: Mutex::new(0),
            every_bot: Mutex::new(0),
        }
    }

    fn generation_of(&self, bot_id: &str) -> (u64, u64) {
        (*lock(&self.every_bot), lock(&self.generations).get(bot_id).copied().unwrap_or(0))
    }

    async fn read(&self, bot_id: &str) -> Object {
        if let Some(hit) = lock(&self.kept).get(bot_id) {
            return hit.clone();
        }
        let generation = self.generation_of(bot_id);
        let live = match (self.summary)(bot_id).await {
            Ok(live) => live,
            Err(_) => return Object::new(),
        };
        let signals = host_feed_bot_signals(live.as_ref());
        if self.generation_of(bot_id) == generation {
            lock(&self.kept).insert(bot_id.to_owned(), signals.clone());
        }
        signals
    }

    /// Each listed Bot's signals: kept ones as they are, the rest read again.
    pub async fn signals(&self, bot_ids: &[String]) -> HashMap<String, Object> {
        let listed: HashSet<String> = bot_ids.iter().cloned().collect();
        lock(&self.kept).retain(|id, _| listed.contains(id));
        lock(&self.generations).retain(|id, _| listed.contains(id));
        let ids: Vec<String> = listed.into_iter().collect();
        let next = Arc::new(Mutex::new(0_usize));
        let mut tasks = Vec::new();
        for _ in 0..self.concurrency.min(ids.len()) {
            let ids = ids.clone();
            let next = Arc::clone(&next);
            tasks.push(async move {
                let mut out = Vec::new();
                loop {
                    let index = {
                        let mut cursor = lock(&next);
                        if *cursor >= ids.len() {
                            break;
                        }
                        *cursor += 1;
                        *cursor - 1
                    };
                    out.push((ids[index].clone(), self.read(&ids[index]).await));
                }
                out
            });
        }
        let mut results = HashMap::new();
        for worker in futures_util::future::join_all(tasks).await {
            for (id, value) in worker {
                results.insert(id, value);
            }
        }
        results
    }

    /// That Bot changed; with no Bot, every Bot did.
    pub fn invalidate(&self, bot_id: Option<&str>) {
        let mut changes = lock(&self.changes);
        *changes += 1;
        let changes = *changes;
        match bot_id {
            None => {
                *lock(&self.every_bot) = changes;
                lock(&self.kept).clear();
            }
            Some(bot_id) => {
                lock(&self.generations).insert(bot_id.to_owned(), changes);
                lock(&self.kept).remove(bot_id);
            }
        }
    }
}

/// One read of everything the feed projects (`AidenRemoteHostFeedState`).
#[derive(Debug, Clone, Default)]
pub struct HostFeedState {
    /// Non-Bot chat summaries.
    pub summaries: Vec<Value>,
    /// Bot-owned chats; their run states reach `bot:read` desktops only.
    pub bot_chat_ids: HashSet<String>,
    /// Workspaces.
    pub workspaces: Vec<Value>,
    /// Bot rows as a desktop without `bot:handoffs` reads them.
    pub bots: Vec<Value>,
    /// The same Bots as a `bot:handoffs` desktop reads them.
    pub handoff_bots: Option<Vec<Value>>,
}

/// Where the feed's refreshes read from.
pub trait HostFeedSource: Send + Sync {
    /// The current state.
    fn read(&self) -> BoxFut<'_, HostResult<HostFeedState>>;
}

/// A device reading the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFeedDevice {
    /// Device id.
    pub id: String,
    /// Holds `bot:read`.
    pub bot_visible: bool,
    /// Holds `runs:observe`.
    pub observer: bool,
    /// The host serves this device revision-37 Bot rows (`bot:handoffs`).
    pub bot_handoffs: bool,
}

/// A run as `liveRuns()` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedLiveRun {
    /// Chat.
    pub chat_id: String,
    /// Run.
    pub run_id: String,
    /// Its state (`needs_approval`, `working`, …).
    pub state: String,
}

/// `AidenRemoteHostFeedOptions`.
pub struct HostFeedOptions {
    /// The read source.
    pub source: Arc<dyn HostFeedSource>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Heartbeat interval.
    pub heartbeat_ms: Option<u64>,
    /// Blocked-client drain timeout (the server pump owns it; kept for parity).
    pub drain_timeout_ms: Option<u64>,
    /// Coalescing window for change signals while subscribers are attached.
    pub debounce_ms: Option<u64>,
    /// Journal event cap.
    pub max_events: Option<usize>,
    /// Journal byte cap.
    pub max_bytes: Option<usize>,
    /// Item budget of one snapshot frame.
    pub snapshot_chunk_bytes: Option<usize>,
    /// Fixed epoch (`None`: random per process).
    pub epoch: Option<String>,
    /// The bounded summary of what a waiting run asks.
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub attention_summary: Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    /// The host's runs as they are now.
    pub live_runs: Option<Arc<dyn Fn() -> Vec<FeedLiveRun> + Send + Sync>>,
}

/// Where an opened feed writes its frames (`ServerResponse` in TS).
pub trait HostFeedSink: Send + Sync {
    /// `writeHead(status, headers)`.
    fn write_head(&self, status: u16, headers: &[(String, String)]);
    /// `response.write(chunk)`; `false` when the socket is blocked.
    fn write(&self, frame: &str) -> bool;
    /// `response.end()`.
    fn end(&self);
    /// `response.destroy()`.
    fn destroy(&self);
    /// `response.destroyed`.
    fn is_destroyed(&self) -> bool;
}

/// The `GET /host/events` response headers.
pub fn host_feed_headers() -> Vec<(String, String)> {
    vec![
        ("aiden-protocol-version".into(), aiden_remote_proto::PROTOCOL_VERSION.to_string()),
        ("cache-control".into(), "no-store".into()),
        ("connection".into(), "keep-alive".into()),
        ("content-type".into(), "text/event-stream; charset=utf-8".into()),
        ("x-accel-buffering".into(), "no".into()),
        ("x-content-type-options".into(), "nosniff".into()),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audience {
    All,
    Legacy,
    Handoffs,
}

#[derive(Debug, Clone)]
struct JournalEntry {
    sequence: u64,
    frame: String,
    observer_frame: Option<String>,
    bytes: usize,
    bot_only: bool,
    audience: Audience,
    device_id: Option<String>,
}

#[derive(Debug, Clone)]
struct RunStateChange {
    chat_id: String,
    run_id: String,
    state: String,
}

#[derive(Debug, Clone, PartialEq)]
struct AudienceRecord {
    audience: Audience,
    since: u64,
}

struct PullState {
    position: Option<u64>,
    snapshot: VecDeque<String>,
}

struct Subscription {
    device: HostFeedDevice,
    sink: Arc<dyn HostFeedSink>,
    pull: Arc<Mutex<PullState>>,
    closed: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

struct Inner {
    journal: VecDeque<JournalEntry>,
    journal_bytes: usize,
    head: u64,
    floor: u64,
    state: Option<HostFeedState>,
    dirty: bool,
    pending_runs: IndexMap<String, RunStateChange>,
    subscriptions: HashMap<String, Vec<Arc<Subscription>>>,
    audiences: HashMap<String, AudienceRecord>,
    closed: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            journal: VecDeque::new(),
            journal_bytes: 0,
            head: 0,
            floor: 0,
            state: None,
            dirty: true,
            pending_runs: IndexMap::new(),
            subscriptions: HashMap::new(),
            audiences: HashMap::new(),
            closed: false,
        }
    }
}

/// `AidenRemoteHostFeedService`.
pub struct HostFeedService {
    options: HostFeedOptions,
    epoch: String,
    max_events: usize,
    max_bytes: usize,
    inner: Mutex<Inner>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl HostFeedService {
    /// A feed over `options.source`.
    pub fn new(options: HostFeedOptions) -> Self {
        let epoch = options.epoch.clone().unwrap_or_else(|| {
            use aiden_remote_crypto::RandomSource as _;
            let mut bytes = [0_u8; 9];
            if aiden_remote_crypto::OsRandom.fill(&mut bytes).is_ok() {
                crate::util::b64url(&bytes)
            } else {
                "epoch_feed".to_owned()
            }
        });
        let max_events = options.max_events.unwrap_or(HOST_FEED_MAX_EVENTS);
        let max_bytes = options.max_bytes.unwrap_or(HOST_FEED_MAX_BYTES);
        Self {
            options,
            epoch,
            max_events,
            max_bytes,
            inner: Mutex::new(Inner::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// The fixed epoch of this process's feed.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The current journal head.
    pub fn sequence(&self) -> u64 {
        lock(&self.inner).head
    }

    /// Chats, workspaces or Bots may have changed.
    pub fn invalidate(&self) {
        let subscriptions = {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return;
            }
            inner.dirty = true;
            inner.subscriptions.values().flatten().cloned().collect::<Vec<_>>()
        };
        for subscription in subscriptions {
            subscription.notify.notify_one();
        }
    }

    /// A `HostRunRegistry` change. Retired runs add nothing new.
    pub fn note_run(&self, summary: &HostRunSummary, removed: bool) {
        if removed {
            return;
        }
        let subscriptions = {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return;
            }
            inner.pending_runs.insert(
                summary.run_id.clone(),
                RunStateChange {
                    chat_id: summary.chat_id.clone(),
                    run_id: summary.run_id.clone(),
                    state: summary.state.as_str().to_owned(),
                },
            );
            if inner.pending_runs.len() > self.max_events {
                // Nobody drained the queue for a long time: every cursor moves to a snapshot.
                inner.pending_runs.clear();
                inner.head += 1;
                inner.floor = inner.head;
                inner.journal.clear();
                inner.journal_bytes = 0;
            }
            inner.dirty = true;
            inner.subscriptions.values().flatten().cloned().collect::<Vec<_>>()
        };
        for subscription in subscriptions {
            subscription.notify.notify_one();
        }
    }

    /// Open `GET /host/events`: refresh, admit, write the first frames and register.
    pub fn open<'a>(
        self: &'a Arc<Self>,
        device: &'a HostFeedDevice,
        cursor: Option<&'a str>,
        sink: Arc<dyn HostFeedSink>,
        admit: Box<dyn FnOnce() -> HostResult<()> + Send + 'a>,
    ) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async move {
            self.refresh().await?;
            admit()?;
            if lock(&self.inner).closed || sink.is_destroyed() {
                return Ok(());
            }
            let audience = if device.bot_handoffs { Audience::Handoffs } else { Audience::Legacy };
            let mut inner = lock(&self.inner);
            // A device that gained or lost `bot:handoffs` since its cursor read other Bot rows.
            let mut record = inner.audiences.get(&device.id).cloned().unwrap_or(AudienceRecord { audience, since: 0 });
            if record.audience != audience {
                self.append_marker(&mut inner);
                record = AudienceRecord { audience, since: inner.head };
            }
            inner.audiences.insert(device.id.clone(), record.clone());
            let mut position = self.resume_position(&inner, cursor);
            if position.is_some_and(|position| position < record.since) {
                position = None;
            }
            let pull = Arc::new(Mutex::new(PullState { position, snapshot: VecDeque::new() }));
            drop(inner);
            sink.write_head(200, &host_feed_headers());
            self.write_available(device, audience, &pull, sink.as_ref());
            if sink.is_destroyed() {
                return Ok(());
            }
            let subscription = Arc::new(Subscription {
                device: device.clone(),
                sink: Arc::clone(&sink),
                pull,
                closed: Arc::new(AtomicBool::new(false)),
                notify: Arc::new(Notify::new()),
            });
            {
                let mut inner = lock(&self.inner);
                inner.subscriptions.entry(device.id.clone()).or_default().push(Arc::clone(&subscription));
            }
            HostFeedService::spawn_subscription(Arc::clone(self), subscription);
            // A change signalled while the opening refresh awaited its source is delivered now.
            if lock(&self.inner).dirty {
                self.invalidate();
            }
            Ok(())
        })
    }

    fn spawn_subscription(self: Arc<Self>, subscription: Arc<Subscription>) {
        let heartbeat = self.options.heartbeat_ms;
        let debounce = self.options.debounce_ms.unwrap_or(DEFAULT_DEBOUNCE_MS);
        tokio::spawn(async move {
            let mut interval = heartbeat.map(|ms| {
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(ms.max(1)));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker
            });
            loop {
                if subscription.closed.load(Ordering::SeqCst) {
                    return;
                }
                let notified = subscription.notify.notified();
                tokio::pin!(notified);
                tokio::select! {
                    () = &mut notified => {}
                    () = async {
                        match interval.as_mut() {
                            Some(ticker) => { ticker.tick().await; }
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        if subscription.closed.load(Ordering::SeqCst) {
                            return;
                        }
                        subscription.sink.write(": heartbeat\n\n");
                        continue;
                    }
                }
                if subscription.closed.load(Ordering::SeqCst) {
                    return;
                }
                if debounce > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(debounce)).await;
                }
                self.refresh().await.ok();
            }
        });
    }

    /// Close every feed a revoked device holds.
    pub fn revoke_device(&self, device_id: &str) {
        let owned = {
            let mut inner = lock(&self.inner);
            inner.audiences.remove(device_id);
            inner.subscriptions.remove(device_id).unwrap_or_default()
        };
        for subscription in owned {
            subscription.closed.store(true, Ordering::SeqCst);
            subscription.sink.destroy();
            subscription.notify.notify_waiters();
        }
    }

    /// Close the feed and every subscriber.
    pub fn close(&self) {
        let subscriptions = {
            let mut inner = lock(&self.inner);
            inner.closed = true;
            inner.subscriptions.drain().flat_map(|(_, owned)| owned).collect::<Vec<_>>()
        };
        for subscription in subscriptions {
            subscription.closed.store(true, Ordering::SeqCst);
            subscription.sink.destroy();
            subscription.notify.notify_waiters();
        }
    }

    /// Serialized, coalesced refresh.
    pub async fn refresh(&self) -> HostResult<()> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh_now().await
    }

    async fn refresh_now(&self) -> HostResult<()> {
        let should_read = {
            let inner = lock(&self.inner);
            !inner.closed && (inner.dirty || inner.state.is_none())
        };
        if !should_read {
            return Ok(());
        }
        lock(&self.inner).dirty = false;
        let next = match self.options.source.read().await {
            Ok(next) => next,
            Err(error) => {
                lock(&self.inner).dirty = true;
                return Err(error);
            }
        };
        let subscriptions = {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return Ok(());
            }
            let previous = inner.state.replace(next.clone());
            if let Some(previous) = previous.as_ref() {
                self.diff(&mut inner, "chat", &previous.summaries, &next.summaries, false);
                self.diff(&mut inner, "workspace", &previous.workspaces, &next.workspaces, false);
                self.diff_bots(&mut inner, previous, &next);
            }
            let runs: Vec<RunStateChange> = inner.pending_runs.drain(..).map(|(_, run)| run).collect();
            let summaries: HashMap<String, Value> = next
                .summaries
                .iter()
                .filter_map(|summary| {
                    summary.get("id").and_then(Value::as_str).map(|id| (id.to_owned(), summary.clone()))
                })
                .collect();
            for run in runs {
                if let Some(event) = self.run_state_event(&run, &summaries, &next.bot_chat_ids) {
                    self.append(
                        &mut inner,
                        "run.state",
                        &event.payload,
                        event.bot_only,
                        Audience::All,
                        event.observer_payload.as_ref(),
                        None,
                    );
                }
            }
            inner.subscriptions.values().flatten().cloned().collect::<Vec<_>>()
        };
        for subscription in subscriptions {
            if subscription.closed.load(Ordering::SeqCst) {
                continue;
            }
            let audience = if subscription.device.bot_handoffs { Audience::Handoffs } else { Audience::Legacy };
            self.write_available(&subscription.device, audience, &subscription.pull, subscription.sink.as_ref());
        }
        Ok(())
    }

    /// Pulls and writes until the journal yields nothing (snapshot chunks and an observer's
    /// post-snapshot run announcements arrive one frame per pull).
    fn write_available(
        &self,
        device: &HostFeedDevice,
        audience: Audience,
        pull: &Mutex<PullState>,
        sink: &dyn HostFeedSink,
    ) {
        for _ in 0..MAX_FRAMES_PER_PULL {
            let frames = self.pull_frames(&self.inner, device, audience, pull);
            if frames.is_empty() {
                return;
            }
            for frame in frames {
                if sink.is_destroyed() || !sink.write(&frame) {
                    return;
                }
            }
        }
    }

    fn resume_position(&self, inner: &Inner, cursor: Option<&str>) -> Option<u64> {
        let cursor = cursor?;
        let (epoch, sequence) = cursor.rsplit_once(':')?;
        if epoch.is_empty()
            || epoch.len() > 64
            || !epoch.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        if epoch != self.epoch {
            return None;
        }
        if sequence.is_empty() || sequence.len() > 15 || (sequence.starts_with('0') && sequence.len() > 1) {
            return None;
        }
        let sequence: u64 = sequence.parse().ok()?;
        if sequence > inner.head || sequence < inner.floor {
            return None;
        }
        Some(sequence)
    }

    fn index_after(inner: &Inner, position: u64) -> usize {
        let Some(first) = inner.journal.front() else { return 0 };
        let index = i128::from(position) - i128::from(first.sequence) + 1;
        usize::try_from(index.max(0)).unwrap_or(0)
    }

    fn pull_frames(
        &self,
        shared: &Mutex<Inner>,
        device: &HostFeedDevice,
        audience: Audience,
        pull: &Mutex<PullState>,
    ) -> Vec<String> {
        let mut state = lock(pull);
        if let Some(frame) = state.snapshot.pop_front() {
            return vec![frame];
        }
        let mut inner = lock(shared);
        if state.position.is_none_or(|position| position < inner.floor) {
            state.position = Some(inner.head);
            let frames = self.snapshot_frames(&mut inner, device.bot_visible, audience);
            state.snapshot = frames.into();
            if device.observer {
                self.announce_waiting_runs(&mut inner, &device.id, device.bot_visible);
                // Only these re-announcements can have been trimmed past the snapshot.
                let floor = inner.floor;
                if state.position.is_some_and(|position| position < floor) {
                    state.position = Some(floor);
                }
            }
            return state.snapshot.pop_front().into_iter().collect();
        }
        let mut frames = Vec::new();
        let mut index = Self::index_after(&inner, state.position.unwrap_or_default());
        while index < inner.journal.len() && frames.len() < MAX_FRAMES_PER_PULL {
            let entry = &inner.journal[index];
            state.position = Some(entry.sequence);
            index += 1;
            if entry.frame.is_empty() {
                continue;
            }
            if entry.bot_only && !device.bot_visible {
                continue;
            }
            if entry.audience != Audience::All && entry.audience != audience {
                continue;
            }
            if let Some(device_id) = &entry.device_id
                && (device_id != &device.id || !device.observer)
            {
                continue;
            }
            frames.push(if device.observer {
                entry.observer_frame.clone().unwrap_or_else(|| entry.frame.clone())
            } else {
                entry.frame.clone()
            });
        }
        frames
    }

    fn run_state_event(
        &self,
        run: &RunStateChange,
        summaries: &HashMap<String, Value>,
        bot_chat_ids: &HashSet<String>,
    ) -> Option<RunStateEvent> {
        let summary = summaries.get(&run.chat_id);
        let bot_only = summary.is_none() && bot_chat_ids.contains(&run.chat_id);
        if summary.is_none() && !bot_only {
            return None;
        }
        let mut payload = Object::new();
        payload.insert("chatId", run.chat_id.as_str().into());
        payload.insert("runId", run.run_id.as_str().into());
        payload.insert("state", run.state.as_str().into());
        payload.insert(
            "unread",
            (summary.and_then(|summary| summary.get("unread")).and_then(Value::as_bool) == Some(true)).into(),
        );
        let attention = if is_waiting(&run.state) {
            self.options
                .attention_summary
                .as_ref()
                .and_then(|summary| summary(&run.run_id))
                .map(|text| clip_attention_summary(Some(&text), ATTENTION_SUMMARY_MAX))
                .filter(|text| !text.is_empty())
        } else {
            None
        };
        let observer_payload = attention.map(|attention| {
            let mut observer = payload.clone();
            observer.insert("attentionSummary", attention.as_str().into());
            observer
        });
        Some(RunStateEvent {
            payload: Value::Object(payload),
            observer_payload: observer_payload.map(Value::Object),
            bot_only,
        })
    }

    /// Revision 52: a snapshot carries no runs, so an observer is sent each waiting run after it.
    fn announce_waiting_runs(&self, inner: &mut Inner, device_id: &str, bot_visible: bool) {
        let Some(live) = self.options.live_runs.as_ref().map(|live| live()) else { return };
        if live.is_empty() {
            return;
        }
        let Some(state) = inner.state.clone() else { return };
        let summaries: HashMap<String, Value> = state
            .summaries
            .iter()
            .filter_map(|summary| summary.get("id").and_then(Value::as_str).map(|id| (id.to_owned(), summary.clone())))
            .collect();
        let mut budget = self.max_events / 2;
        let mut byte_budget = self.max_bytes / 2;
        for run in live {
            if budget == 0 {
                break;
            }
            if !is_waiting(&run.state) {
                continue;
            }
            let change = RunStateChange { chat_id: run.chat_id, run_id: run.run_id, state: run.state };
            let Some(event) = self.run_state_event(&change, &summaries, &state.bot_chat_ids) else { continue };
            if event.bot_only && !bot_visible {
                continue;
            }
            let payload = event.observer_payload.clone().unwrap_or_else(|| event.payload.clone());
            let bytes = self.frame_text(inner.head + 1, "run.state", &payload, true).len();
            if bytes > byte_budget {
                break;
            }
            self.append(inner, "run.state", &payload, event.bot_only, Audience::All, None, Some(device_id.to_owned()));
            budget -= 1;
            byte_budget = byte_budget.saturating_sub(bytes);
        }
    }

    fn diff(&self, inner: &mut Inner, kind: &str, previous: &[Value], next: &[Value], bot_only: bool) {
        let before: HashMap<String, String> = previous
            .iter()
            .filter_map(|item| {
                item.get("id").and_then(Value::as_str).map(|id| (id.to_owned(), aiden_json::to_string(item)))
            })
            .collect();
        let mut seen = HashSet::new();
        for item in next {
            let Some(id) = item.get("id").and_then(Value::as_str) else { continue };
            seen.insert(id.to_owned());
            if before.get(id).map(String::as_str) != Some(aiden_json::to_string(item).as_str()) {
                self.append(inner, &format!("{kind}.upsert"), item, bot_only, Audience::All, None, None);
            }
        }
        for id in before.keys() {
            if !seen.contains(id) {
                let mut payload = Object::new();
                payload.insert("id", id.as_str().into());
                self.append(
                    inner,
                    &format!("{kind}.remove"),
                    &Value::Object(payload),
                    bot_only,
                    Audience::All,
                    None,
                    None,
                );
            }
        }
    }

    fn diff_bots(&self, inner: &mut Inner, previous: &HostFeedState, next: &HostFeedState) {
        type Rows = HashMap<String, (Value, String)>;
        let rows = |bots: &[Value]| -> Rows {
            bots.iter()
                .filter_map(|bot| {
                    bot.get("id")
                        .and_then(Value::as_str)
                        .map(|id| (id.to_owned(), (bot.clone(), aiden_json::to_string(bot))))
                })
                .collect()
        };
        let before = {
            let legacy = rows(&previous.bots);
            let handoffs = previous.handoff_bots.as_deref().map(rows).unwrap_or_else(|| legacy.clone());
            (legacy, handoffs)
        };
        let after = {
            let legacy = rows(&next.bots);
            let handoffs = next.handoff_bots.as_deref().map(rows).unwrap_or_else(|| legacy.clone());
            (legacy, handoffs)
        };
        let ids: HashSet<String> =
            after.0.keys().chain(after.1.keys()).chain(before.0.keys()).chain(before.1.keys()).cloned().collect();
        for id in ids {
            let mut changes: Vec<(Audience, Option<(Value, String)>)> = Vec::new();
            for (audience, was, now) in [
                (Audience::Legacy, before.0.get(&id), after.0.get(&id)),
                (Audience::Handoffs, before.1.get(&id), after.1.get(&id)),
            ] {
                if was.map(|row| &row.1) == now.map(|row| &row.1) {
                    continue;
                }
                changes.push((audience, now.cloned()));
            }
            let Some((first, rest)) = changes.split_first() else { continue };
            if let Some((_, second_row)) = rest.first()
                && first.1.as_ref().map(|row| &row.1) == second_row.as_ref().map(|row| &row.1)
            {
                self.append_bot(inner, &id, first.1.as_ref().map(|row| &row.0), Audience::All);
                continue;
            }
            for (audience, row) in changes {
                self.append_bot(inner, &id, row.as_ref().map(|row| &row.0), audience);
            }
        }
    }

    fn append_bot(&self, inner: &mut Inner, id: &str, bot: Option<&Value>, audience: Audience) {
        match bot {
            Some(bot) => self.append(inner, "bot.upsert", bot, true, audience, None, None),
            None => {
                let mut payload = Object::new();
                payload.insert("id", id.into());
                self.append(inner, "bot.remove", &Value::Object(payload), true, audience, None, None);
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the TS method signature")]
    fn append(
        &self,
        inner: &mut Inner,
        event_type: &str,
        payload: &Value,
        bot_only: bool,
        audience: Audience,
        observer_payload: Option<&Value>,
        device_id: Option<String>,
    ) {
        let frame = self.frame_text(inner.head + 1, event_type, payload, true);
        let observer_frame = observer_payload.map(|payload| self.frame_text(inner.head + 1, event_type, payload, true));
        let bytes = frame.len() + observer_frame.as_ref().map_or(0, String::len);
        inner.head += 1;
        inner.journal.push_back(JournalEntry {
            sequence: inner.head,
            frame,
            observer_frame,
            bytes,
            bot_only,
            audience,
            device_id,
        });
        inner.journal_bytes += bytes;
        self.trim_journal(inner);
    }

    fn trim_journal(&self, inner: &mut Inner) {
        while inner.journal.len() > self.max_events
            || (inner.journal_bytes > self.max_bytes && !inner.journal.is_empty())
        {
            if let Some(dropped) = inner.journal.pop_front() {
                inner.journal_bytes = inner.journal_bytes.saturating_sub(dropped.bytes);
                inner.floor = dropped.sequence;
            }
        }
    }

    fn append_marker(&self, inner: &mut Inner) {
        inner.head += 1;
        inner.journal.push_back(JournalEntry {
            sequence: inner.head,
            frame: String::new(),
            observer_frame: None,
            bytes: 0,
            bot_only: false,
            audience: Audience::All,
            device_id: None,
        });
        self.trim_journal(inner);
    }

    fn snapshot_frames(&self, inner: &mut Inner, bot_visible: bool, audience: Audience) -> Vec<String> {
        let Some(state) = inner.state.clone() else {
            let mut payload = Object::new();
            payload.insert("epoch", self.epoch.as_str().into());
            payload.insert("sequence", (inner.head as f64).into());
            payload.insert("summaries", Value::Array(Vec::new()));
            payload.insert("workspaces", Value::Array(Vec::new()));
            payload.insert("bots", Value::Array(Vec::new()));
            return vec![self.frame_text(inner.head, "snapshot", &Value::Object(payload), true)];
        };
        let bots: &[Value] = if audience == Audience::Handoffs {
            state.handoff_bots.as_deref().unwrap_or(&state.bots)
        } else {
            &state.bots
        };
        let budget = self.options.snapshot_chunk_bytes.unwrap_or(HOST_FEED_SNAPSHOT_CHUNK_BYTES);
        let mut chunks: Vec<(Vec<Value>, Vec<Value>, Vec<Value>)> = Vec::new();
        let mut current: (Vec<Value>, Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new(), Vec::new());
        let mut bytes = 0_usize;
        let sections: [&[Value]; 3] = [&state.summaries, &state.workspaces, if bot_visible { bots } else { &[] }];
        for (index, section) in sections.iter().enumerate() {
            for item in *section {
                let size = aiden_json::to_string(item).len() + 1;
                if bytes > 0 && bytes + size > budget {
                    chunks.push(current);
                    current = (Vec::new(), Vec::new(), Vec::new());
                    bytes = 0;
                }
                match index {
                    0 => current.0.push(item.clone()),
                    1 => current.1.push(item.clone()),
                    _ => current.2.push(item.clone()),
                }
                bytes += size;
            }
        }
        chunks.push(current);
        let last = chunks.len().saturating_sub(1);
        chunks
            .into_iter()
            .enumerate()
            .map(|(index, (summaries, workspaces, bots))| {
                let final_frame = index == last;
                let mut payload = Object::new();
                payload.insert("epoch", self.epoch.as_str().into());
                payload.insert("sequence", (inner.head as f64).into());
                payload.insert("summaries", Value::Array(summaries));
                payload.insert("workspaces", Value::Array(workspaces));
                payload.insert("bots", Value::Array(bots));
                if !final_frame {
                    payload.insert("partial", true.into());
                }
                self.frame_text(inner.head, "snapshot", &Value::Object(payload), final_frame)
            })
            .collect()
    }

    fn frame_text(&self, sequence: u64, event_type: &str, payload: &Value, with_id: bool) -> String {
        let mut wire = Object::new();
        wire.insert("protocolVersion", (aiden_remote_proto::PROTOCOL_VERSION as f64).into());
        wire.insert("streamId", "host".into());
        wire.insert("sequence", (sequence as f64).into());
        wire.insert("timestamp", aiden_remote_proto::time::iso_millis((self.options.now)()).unwrap_or_default().into());
        wire.insert("type", event_type.into());
        wire.insert("terminal", false.into());
        wire.insert("payload", payload.clone());
        let mut out = String::new();
        if with_id {
            out.push_str(&format!("id: {}:{sequence}\n", self.epoch));
        }
        out.push_str(&format!("event: {event_type}\ndata: {}\n\n", aiden_json::to_string(&Value::Object(wire))));
        out
    }
}

struct RunStateEvent {
    payload: Value,
    observer_payload: Option<Value>,
    bot_only: bool,
}

fn is_waiting(state: &str) -> bool {
    matches!(state, "needs_approval" | "needs_input")
}
