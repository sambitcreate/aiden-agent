//! The Bot message courier: `main/services/bot-messages/courier.ts`.
//!
//! Accepts messages durably, then drives each delivery through the target's session, the reply
//! turn and publication as outbox effects. TS awaits promises; this port registers completion
//! callbacks and drains a synchronous action queue, so the same observable order holds without an
//! async runtime. Every external dependency is an injected port.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_json::{Object, Value};

use crate::messages::framing::{bot_message_input_text, bot_reply_input_text};
use crate::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageParentFallbackOutcome, BotMessageReplayInput, BotMessageReserve, BotMessageWaiting,
    bot_message_replay_hash,
};
use crate::messages::roster::{BotRosterEntry, BotRosterUnavailable};
use crate::messages::sessions::{
    BotMessageInputKind, BotMessageInputMetadata, BotMessageSessions, BotReplyOutcome, BotSendInput, BotSessionState,
};
use crate::messages::shared::{
    BOT_MESSAGE_LIMITS, BOT_MESSAGE_STATUS_ENTRY_KIND, BotMessageCancel, BotMessageChain, BotMessageOutcome,
    BotMessageStatusEntryData, BotMessageStatusOutcome, BotMessageTurnKind, bot_message_chain_of,
    bot_message_request_id, bot_message_status_line, bot_message_turn_of, bot_reply_request_id, utf16_slice,
};

pub use crate::messages::approvals::BotApprovals;

/// `BotMessageRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotMessageRefusal {
    /// The person's switch or one Bot's setting is off.
    SwitchedOff,
    /// No roster row matches the target.
    UnknownBot,
    /// Several roster rows match the target's name.
    AmbiguousBot,
    /// The sender chose itself.
    SelfTarget,
    /// The target is already in this exchange.
    InChain,
    /// This turn may not message other Bots.
    ChainTooDeep,
    /// A quota refused admission.
    LimitReached,
    /// The sending or receiving Bot is paused.
    BotPaused,
    /// The sending or receiving Bot has no model.
    NeedsModel,
    /// The sending or receiving Bot is over its spending limit.
    SpendingLimit,
    /// The Bot or bookkeeping is unavailable.
    Unavailable,
    /// The message or delivery id is invalid.
    InvalidMessage,
}

impl BotMessageRefusal {
    /// The TS wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SwitchedOff => "switched_off",
            Self::UnknownBot => "unknown_bot",
            Self::AmbiguousBot => "ambiguous_bot",
            Self::SelfTarget => "self",
            Self::InChain => "in_chain",
            Self::ChainTooDeep => "chain_too_deep",
            Self::LimitReached => "limit_reached",
            Self::BotPaused => "bot_paused",
            Self::NeedsModel => "needs_model",
            Self::SpendingLimit => "spending_limit",
            Self::Unavailable => "unavailable",
            Self::InvalidMessage => "invalid_message",
        }
    }

    /// The roster availability refusal for `unavailable`.
    pub fn from_roster(unavailable: BotRosterUnavailable) -> Self {
        match unavailable {
            BotRosterUnavailable::BotPaused => Self::BotPaused,
            BotRosterUnavailable::NeedsModel => Self::NeedsModel,
            BotRosterUnavailable::SpendingLimit => Self::SpendingLimit,
            BotRosterUnavailable::Unavailable => Self::Unavailable,
        }
    }
}

/// `BotMessagePost`.
#[derive(Debug, Clone)]
pub struct BotMessagePost {
    /// The sending Bot.
    pub from_bot_id: String,
    /// The target's id or name.
    pub target: String,
    /// The message.
    pub message: String,
    /// The delivery id (a UUID).
    pub delivery_id: String,
    /// The durable tool task, when the send came from one.
    pub task_id: Option<String>,
    /// Request ids of the inputs the calling run serves.
    pub run_request_ids: Vec<Option<String>>,
    /// Caller cancellation; accepted deliveries are never erased by it.
    pub signal: Option<BotMessageCancel>,
}

impl BotMessagePost {
    /// A plain post input.
    pub fn new(
        from_bot_id: impl Into<String>,
        target: impl Into<String>,
        message: impl Into<String>,
        delivery_id: impl Into<String>,
    ) -> Self {
        Self {
            from_bot_id: from_bot_id.into(),
            target: target.into(),
            message: message.into(),
            delivery_id: delivery_id.into(),
            task_id: None,
            run_request_ids: vec![None],
            signal: None,
        }
    }
}

/// The destination of an accepted message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMessageTarget {
    /// Target id.
    pub id: String,
    /// Target name.
    pub name: String,
}

/// `BotMessagePostResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "the public post result mirrors the TS discriminated union")]
pub enum BotMessagePostResult {
    /// Accepted.
    Sent {
        /// The delivery id.
        delivery_id: String,
        /// The target.
        to: BotMessageTarget,
    },
    /// Refused before acceptance.
    Refused {
        /// Why.
        code: BotMessageRefusal,
        /// The person-facing message.
        message: String,
        /// Milliseconds until retry, for a burst refusal.
        retry_after: Option<i64>,
        /// Roster names, for an unknown or ambiguous target.
        bots: Option<Vec<String>>,
    },
}

impl BotMessagePostResult {
    /// The TS `status`.
    pub fn status(&self) -> &'static str {
        match self {
            Self::Sent { .. } => "sent",
            Self::Refused { .. } => "refused",
        }
    }

    /// The delivery id of an accepted post.
    pub fn delivery_id(&self) -> Option<&str> {
        match self {
            Self::Sent { delivery_id, .. } => Some(delivery_id),
            Self::Refused { .. } => None,
        }
    }

    /// The refusal code.
    pub fn code(&self) -> Option<BotMessageRefusal> {
        match self {
            Self::Sent { .. } => None,
            Self::Refused { code, .. } => Some(*code),
        }
    }

    /// The refusal message.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Sent { .. } => None,
            Self::Refused { message, .. } => Some(message),
        }
    }
}

/// The delivery funnel input the courier publishes through (`BotDeliveryInput` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMessageDeliveryInput {
    /// The Bot the notification belongs to.
    pub bot_id: String,
    /// Always `bot_message`.
    pub class: &'static str,
    /// Stable dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// `failed` or `info`.
    pub status: &'static str,
}

/// The timer handle `set_timer` returns; calling it cancels the timer.
pub type BotMessageTimer = Box<dyn Fn() + Send + Sync>;

/// A one-shot callback (`Box<dyn FnOnce() + Send>`).
pub type BotMessageCallback = Box<dyn FnOnce() + Send>;
/// The current roster.
pub type BotMessageRosterFn = Arc<dyn Fn() -> Result<Vec<BotRosterEntry>, String> + Send + Sync>;
/// Identity-only Bot existence read.
pub type BotMessageBotExistsFn = Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>;
/// The person's Bot messaging switch.
pub type BotMessageEnabledFn = Arc<dyn Fn() -> bool + Send + Sync>;
/// A session state-change listener.
pub type BotMessageStateListener = Arc<dyn Fn(&str) + Send + Sync>;
/// Subscribes to session state changes.
pub type BotMessageStateSubscribeFn = Arc<dyn Fn(BotMessageStateListener) -> BotMessageCallback + Send + Sync>;
/// The delivery funnel publication port.
pub type BotMessageDeliverFn = Arc<dyn Fn(BotMessageDeliveryInput) -> Result<(), String> + Send + Sync>;
/// The time source.
pub type BotMessageNowFn = Arc<dyn Fn() -> i64 + Send + Sync>;
/// The timer seam.
pub type BotMessageSetTimerFn = Arc<dyn Fn(BotMessageCallback, i64) -> BotMessageTimer + Send + Sync>;
/// The error reporter.
pub type BotMessageReportFn = Arc<dyn Fn(&str) + Send + Sync>;

/// What one call to [`BotMessageCourier::announce_waiting`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotMessageWaitWindow {
    /// The earliest delivery deadline (`i64::MAX` when unbounded).
    pub deadline: i64,
    /// Whether every claim already expired.
    pub expired: bool,
}

/// `BotMessageCourierDeps`.
pub struct BotMessageCourierDeps {
    /// Durable bookkeeping.
    pub ledger: Arc<dyn BotMessageLedger>,
    /// Session service ports.
    pub sessions: Arc<dyn BotMessageSessions>,
    /// Current roster (availability included).
    pub roster: BotMessageRosterFn,
    /// Identity-only read for accepted relays; falls back to the roster.
    pub bot_exists: Option<BotMessageBotExistsFn>,
    /// The person's Bot messaging switch.
    pub enabled: BotMessageEnabledFn,
    /// Approval waits observed by the courier.
    pub approvals: Arc<dyn BotApprovals>,
    /// Session state-change subscription.
    pub on_state_change: BotMessageStateSubscribeFn,
    /// Delivery funnel publication.
    pub deliver: Option<BotMessageDeliverFn>,
    /// Time source (`Date.now`).
    pub now: BotMessageNowFn,
    /// Timer seam (`setTimeout` returning `clearTimeout`).
    pub set_timer: BotMessageSetTimerFn,
    /// Error report (`logger.warn`).
    pub report: Option<BotMessageReportFn>,
}

impl BotMessageCourierDeps {
    /// Minimal deps with no delivery funnel, identity read or reporter.
    #[allow(clippy::too_many_arguments, reason = "mirrors the courier's dependency bundle")]
    pub fn new(
        ledger: Arc<dyn BotMessageLedger>,
        sessions: Arc<dyn BotMessageSessions>,
        roster: BotMessageRosterFn,
        enabled: BotMessageEnabledFn,
        approvals: Arc<dyn BotApprovals>,
        on_state_change: BotMessageStateSubscribeFn,
        now: BotMessageNowFn,
        set_timer: BotMessageSetTimerFn,
    ) -> Self {
        Self {
            ledger,
            sessions,
            roster,
            bot_exists: None,
            enabled,
            approvals,
            on_state_change,
            deliver: None,
            now,
            set_timer,
            report: None,
        }
    }
}

/// The Bot message courier's public surface (`BotMessageCourier`).
pub trait BotMessageCourierApi: Send + Sync {
    /// Accept one message.
    fn post(&self, input: BotMessagePost) -> BotMessagePostResult;
    /// Subscribe and recover open work.
    fn start(&self) -> Result<(), String>;
    /// Forget one deleted Bot.
    fn forget_bot(&self, bot_id: &str) -> Result<(), String>;
    /// Announce approval waits for a Bot's request ids.
    fn announce_waiting(
        &self,
        bot_id: &str,
        ids: &[Option<String>],
        summary: &str,
        wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String>;
    /// Shut the courier down.
    fn dispose(&self);
}

/// What a worker does when it stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkState {
    /// Finished; its finally block runs now.
    Done,
    /// Waiting for a callback; its finally block runs on resume.
    Parked,
}

/// The reply wait's saved context.
struct ParkedReply {
    effect: BotMessageEffect,
    row: BotMessageDelivery,
    submission_id: String,
}

/// Where a worker is waiting.
enum ParkedKind {
    /// The reply turn's answer.
    Reply(Box<ParkedReply>),
    /// The target turn's answer.
    Answer,
    /// Another submission that keeps the target busy.
    BusyObserve,
}

struct WorkerEntry {
    cancel: BotMessageCancel,
    lane: Lane,
    parked: Option<ParkedKind>,
}

struct SharedWait {
    users: Vec<String>,
    cancel: Option<Box<dyn FnOnce() + Send>>,
}

/// What waits for its turn; TS runs these as promise callbacks.
enum Action {
    /// Dispatch one delivery to its worker (a zero-delay timer).
    Launch(String, Lane),
    /// A delivery deadline passed.
    Deadline(String),
    /// Resume a parked worker.
    Resume { delivery_id: String, outcome: Option<BotReplyOutcome> },
    /// A session state change; wake the Bot's open rows.
    Wake(Option<String>),
    /// An approval prompt changed.
    ApprovalChange(String),
    /// A receipt watch settled.
    TaskSettled { receipt_id: String, task_id: String, settled: bool },
    /// Publish waiting notices for a delivery (a zero-delay timer).
    PublishWaiting(String),
}

/// Actions of one lane run one after the other. Lanes don't wait for each other, so a Bot that takes
/// long holds back only the deliveries it gets itself, and none of the deadlines.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Lane {
    /// The deliveries this Bot has to take next, in the order they were queued.
    Bot(String),
    /// A delivery whose Bot isn't known.
    Delivery(String),
    Deadline(String),
    Notices(String),
    Receipt(String),
    Approvals(String),
    Wake,
}

struct CourierState {
    disposed: bool,
    started: bool,
    workers: HashMap<String, WorkerEntry>,
    dirty: HashSet<String>,
    /// Deliveries waiting for a worker, and the timers that each start the first of them.
    ready: VecDeque<String>,
    starts: HashMap<u64, Option<BotMessageTimer>>,
    next_start: u64,
    /// A timer is empty while it is being set.
    notices: HashMap<String, Option<BotMessageTimer>>,
    timers: HashMap<String, Option<BotMessageTimer>>,
    deleted: HashSet<String>,
    waits: HashMap<String, SharedWait>,
    receipt_watches: HashSet<String>,
    receipt_watch_cancels: HashMap<String, Box<dyn FnOnce() + Send>>,
    publications: HashSet<String>,
    /// The lanes something runs in now, with what waits there.
    lanes: HashMap<Lane, VecDeque<Action>>,
    remove_state: Option<Box<dyn FnOnce() + Send>>,
    remove_approvals: Option<Box<dyn FnOnce() + Send>>,
}

struct CourierCore {
    weak: Weak<CourierCore>,
    deps: BotMessageCourierDeps,
    state: Mutex<CourierState>,
    /// Held while a delivery moves from `ready` to its lane, so that none overtakes another.
    order: Mutex<()>,
}

/// The Bot that has to take `row` next.
fn next_bot(row: &BotMessageDelivery) -> &str {
    let replies =
        row.effects.iter().any(|effect| effect.kind == BotMessageEffectKind::Reply && effect.acknowledged_at.is_none());
    if row.is_unfinished() && !replies { &row.to_bot_id } else { &row.from_bot_id }
}

fn notice(
    row: &BotMessageDelivery,
    outcome: BotMessageStatusOutcome,
    text: Option<&str>,
    wait_id: Option<&str>,
    summary: Option<&str>,
    owner_bot_id: &str,
) -> Vec<BotMessageEffect> {
    let data = BotMessageStatusEntryData {
        delivery_id: row.id.clone(),
        bot_id: owner_bot_id.to_owned(),
        bot_name: if owner_bot_id == row.from_bot_id { row.from_name.clone() } else { row.to_name.clone() },
        outcome,
        wait_id: wait_id.map(str::to_owned),
        summary: summary.map(str::to_owned),
        text: text.map(str::to_owned),
    };
    let key = format!("{}:{}:{}", row.id, outcome.as_str(), wait_id.unwrap_or("final"));
    vec![
        BotMessageEffect {
            id: format!("{key}:notice"),
            kind: BotMessageEffectKind::Notice,
            bot_id: row.from_bot_id.clone(),
            request_id: None,
            text: None,
            data: Some(data.clone()),
            submission_id: None,
            acknowledged_at: None,
        },
        BotMessageEffect {
            id: format!("{key}:notification"),
            kind: BotMessageEffectKind::Notification,
            bot_id: row.from_bot_id.clone(),
            request_id: None,
            text: None,
            data: Some(data),
            submission_id: None,
            acknowledged_at: None,
        },
    ]
}

fn silent(text: &str) -> bool {
    text.trim() == "[SILENT]" || text.trim().is_empty()
}

fn acknowledge(effect: &BotMessageEffect, now: i64) -> BotMessageEffect {
    let mut next = effect.clone();
    if next.acknowledged_at.is_none() {
        next.acknowledged_at = Some(now);
    }
    next
}

fn push_missing_effects(target: &mut Vec<BotMessageEffect>, effects: Vec<BotMessageEffect>) {
    for effect in effects {
        if !target.iter().any(|saved| saved.id == effect.id) {
            target.push(effect);
        }
    }
}

impl CourierCore {
    fn lock(&self) -> MutexGuard<'_, CourierState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn handle(&self) -> Option<Arc<CourierCore>> {
        self.weak.upgrade()
    }

    fn report(&self, error: &str) {
        if let Some(report) = &self.deps.report {
            report(error);
        }
    }

    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn is_disposed(&self) -> bool {
        self.lock().disposed
    }

    fn is_deleted(&self, bot_id: &str) -> bool {
        self.lock().deleted.contains(bot_id)
    }

    /// Runs `action` after those before it in `lane`: here, or on the thread that runs that lane now.
    fn act(&self, lane: Lane, action: Action) {
        if let Some(action) = self.line_up(&lane, action) {
            self.run(&lane, action);
        }
    }

    /// Puts `action` behind the others in `lane`, or gives it back when nothing runs there. The caller
    /// then has the lane, and must [`Self::run`] it.
    fn line_up(&self, lane: &Lane, action: Action) -> Option<Action> {
        let mut state = self.lock();
        if let Some(waiting) = state.lanes.get_mut(lane) {
            waiting.push_back(action);
            return None;
        }
        state.lanes.insert(lane.clone(), VecDeque::new());
        Some(action)
    }

    fn run(&self, lane: &Lane, first: Action) {
        let mut next = Some(first);
        while let Some(action) = next {
            self.run_action(action);
            let mut state = self.lock();
            next = state.lanes.get_mut(lane).and_then(VecDeque::pop_front);
            if next.is_none() {
                // With the lock held: the next action finds the lane free, and runs.
                state.lanes.remove(lane);
            }
        }
    }

    fn run_action(&self, action: Action) {
        if self.is_disposed() {
            return;
        }
        match action {
            Action::Launch(id, lane) => self.launch(&id, lane),
            Action::Deadline(id) => self.on_deadline(&id),
            Action::Resume { delivery_id, outcome } => self.resume(&delivery_id, outcome),
            Action::Wake(bot_id) => match self.wake(bot_id.as_deref()) {
                Ok(()) => {}
                Err(error) => self.report(&error),
            },
            Action::ApprovalChange(bot_id) => match self.on_approval_change(&bot_id) {
                Ok(()) => {}
                Err(error) => self.report(&error),
            },
            Action::TaskSettled { receipt_id, task_id, settled } => {
                if settled
                    && !self.is_disposed()
                    && let Err(error) = self.deps.ledger.collect_receipt(&receipt_id, &task_id)
                {
                    self.report(&error.to_string());
                }
                let mut state = self.lock();
                state.receipt_watches.remove(&receipt_id);
                state.receipt_watch_cancels.remove(&receipt_id);
            }
            Action::PublishWaiting(id) => {
                if let Err(error) = self.publish_waiting_rows(&id) {
                    self.report(&error);
                }
            }
        }
    }

    fn queue(&self, id: &str) {
        let start = {
            let mut state = self.lock();
            if state.disposed {
                return;
            }
            if state.workers.contains_key(id) {
                state.dirty.insert(id.to_owned());
                return;
            }
            if state.ready.iter().any(|waiting| waiting == id) {
                return;
            }
            state.ready.push_back(id.to_owned());
            state.next_start += 1;
            let start = state.next_start;
            state.starts.insert(start, None);
            start
        };
        let core = self.weak.clone();
        let callback = Box::new(move || {
            if let Some(core) = core.upgrade() {
                core.start_next(start);
            }
        });
        let timer = (self.deps.set_timer)(callback, 0);
        self.keep_timer(timer, |state| state.starts.get_mut(&start));
    }

    /// Keeps `timer` in its slot. Without one it has fired or was cancelled while it was being set.
    fn keep_timer(
        &self,
        timer: BotMessageTimer,
        slot: impl FnOnce(&mut CourierState) -> Option<&mut Option<BotMessageTimer>>,
    ) {
        let mut state = self.lock();
        let Some(slot) = slot(&mut state) else {
            drop(state);
            return timer();
        };
        *slot = Some(timer);
    }

    /// Hands the delivery that waits longest to its worker.
    fn start_next(&self, start: u64) {
        let order = self.order.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = {
            let mut state = self.lock();
            state.starts.remove(&start);
            state.ready.pop_front()
        };
        let Some(id) = next else { return };
        let lane = match self.deps.ledger.get(&id) {
            Ok(Some(row)) => Lane::Bot(next_bot(&row).to_owned()),
            // The worker reports it.
            Ok(None) | Err(_) => Lane::Delivery(id.clone()),
        };
        let first = self.line_up(&lane, Action::Launch(id, lane.clone()));
        drop(order);
        if let Some(action) = first {
            self.run(&lane, action);
        }
    }

    fn live_deadline(&self, row: &BotMessageDelivery) -> bool {
        row.is_unfinished()
            || row
                .effects
                .iter()
                .any(|effect| effect.kind == BotMessageEffectKind::Reply && effect.acknowledged_at.is_none())
            || self.deps.approvals.pending(None).iter().any(|prompt| prompt.covers_delivery(&row.id))
    }

    fn arm(&self, row: &BotMessageDelivery) {
        let now = self.now();
        let live = self.live_deadline(row) && row.deadline > now;
        {
            let mut state = self.lock();
            if state.disposed {
                return;
            }
            if !live {
                let timer = state.timers.remove(&row.id).flatten();
                drop(state);
                if let Some(cancel) = timer {
                    cancel();
                }
                return;
            }
            if state.timers.contains_key(&row.id) {
                return;
            }
            state.timers.insert(row.id.clone(), None);
        }
        let (core, id) = (self.weak.clone(), row.id.clone());
        let callback = Box::new(move || {
            if let Some(core) = core.upgrade() {
                core.on_deadline_timer(&id);
            }
        });
        let timer = (self.deps.set_timer)(callback, row.deadline.saturating_sub(now));
        self.keep_timer(timer, |state| state.timers.get_mut(&row.id));
    }

    fn on_deadline_timer(&self, id: &str) {
        let worker_cancel = {
            let mut state = self.lock();
            state.timers.remove(id);
            if state.disposed {
                return;
            }
            state.workers.get(id).map(|worker| worker.cancel.clone())
        };
        if let Some(cancel) = worker_cancel {
            cancel.cancel();
        }
        self.act(Lane::Deadline(id.to_owned()), Action::Deadline(id.to_owned()));
    }

    fn on_deadline(&self, id: &str) {
        if let Err(error) = self.expire(id) {
            self.report(&error);
        }
        self.queue(id);
    }

    fn exists(&self, bot_id: &str, id: &str) -> Result<bool, String> {
        let row = self.deps.ledger.get(id).map_err(|error| error.to_string())?;
        if row.is_none() || self.is_disposed() || self.is_deleted(bot_id) {
            return Ok(false);
        }
        let known = match &self.deps.bot_exists {
            Some(bot_exists) => bot_exists(bot_id)?,
            None => (self.deps.roster)().map_err(|error| error.to_string())?.iter().any(|bot| bot.id == bot_id),
        };
        Ok(!self.is_disposed() && !self.is_deleted(bot_id) && known)
    }

    fn launch(&self, id: &str, lane: Lane) {
        // Whoever has the Bots answers them. `start` looks at every open delivery again.
        if !self.deps.sessions.ready() {
            return;
        }
        let cancel = BotMessageCancel::new();
        {
            let mut state = self.lock();
            if state.disposed {
                return;
            }
            if state.workers.contains_key(id) {
                state.dirty.insert(id.to_owned());
                return;
            }
            state.workers.insert(id.to_owned(), WorkerEntry { cancel: cancel.clone(), lane, parked: None });
        }
        match self.work(id, &cancel) {
            Ok(WorkState::Done) => self.finish_worker(id),
            Ok(WorkState::Parked) => {}
            Err(error) => {
                self.report(&error);
                self.finish_worker(id);
            }
        }
    }

    fn finish_worker(&self, id: &str) {
        let disposed = {
            let mut state = self.lock();
            state.workers.remove(id);
            state.disposed
        };
        if !disposed {
            match self.deps.ledger.get(id) {
                Ok(Some(row)) => self.arm(&row),
                Ok(None) => {}
                Err(error) => self.report(&error.to_string()),
            }
        }
        let dirty = {
            let mut state = self.lock();
            state.dirty.remove(id)
        };
        if dirty {
            self.queue(id);
        }
    }

    fn set_parked(&self, id: &str, kind: ParkedKind) {
        let mut state = self.lock();
        if let Some(worker) = state.workers.get_mut(id) {
            worker.parked = Some(kind);
        }
    }

    fn worker_cancelled(&self, id: &str) -> bool {
        let state = self.lock();
        state.workers.get(id).map(|worker| worker.cancel.is_cancelled()).unwrap_or(false)
    }

    /// The lane of the worker `id` has, if it has one.
    fn lane_of(&self, id: &str) -> Option<Lane> {
        self.lock().workers.get(id).map(|worker| worker.lane.clone())
    }

    fn enqueue_resume(&self, delivery_id: &str, outcome: Option<BotReplyOutcome>) {
        if let Some(lane) = self.lane_of(delivery_id) {
            self.act(lane, Action::Resume { delivery_id: delivery_id.to_owned(), outcome });
        }
    }

    fn wait_key(bot_id: &str, submission_id: &str) -> String {
        format!("{bot_id}\u{0}{submission_id}")
    }

    fn begin_wait(&self, delivery_id: &str, bot_id: &str, submission_id: &str, signal: &BotMessageCancel) {
        if signal.is_cancelled() || self.is_disposed() {
            self.enqueue_resume(delivery_id, None);
            return;
        }
        let key = Self::wait_key(bot_id, submission_id);
        let first = {
            let mut state = self.lock();
            let known = state.waits.contains_key(&key);
            let wait = state.waits.entry(key.clone()).or_insert_with(|| SharedWait { users: Vec::new(), cancel: None });
            if !wait.users.iter().any(|user| user == delivery_id) {
                wait.users.push(delivery_id.to_owned());
            }
            !known
        };
        if first {
            let (core, callback_key) = (self.weak.clone(), key.clone());
            let done = Box::new(move |outcome: BotReplyOutcome| {
                if let Some(core) = core.upgrade() {
                    core.complete_wait(&callback_key, outcome);
                }
            });
            let cancel = self.deps.sessions.await_reply(bot_id, submission_id, done);
            let unwanted = {
                let mut state = self.lock();
                match state.waits.get_mut(&key) {
                    Some(wait) if !wait.users.is_empty() => {
                        wait.cancel = Some(cancel);
                        None
                    }
                    // Everybody left while the wait began.
                    Some(_) => {
                        state.waits.remove(&key);
                        Some(cancel)
                    }
                    // It is answered already.
                    None => None,
                }
            };
            if let Some(cancel) = unwanted {
                cancel();
            }
        }
        let (core, cancel_key, cancel_delivery) = (self.weak.clone(), key, delivery_id.to_owned());
        signal.on_cancel(move || {
            if let Some(core) = core.upgrade() {
                core.leave_wait(&cancel_key, &cancel_delivery);
                core.enqueue_resume(&cancel_delivery, None);
            }
        });
    }

    fn complete_wait(&self, key: &str, outcome: BotReplyOutcome) {
        let mut free = Vec::new();
        let users = self.lock().waits.remove(key).map(|wait| wait.users).unwrap_or_default();
        for user in users {
            let Some(lane) = self.lane_of(&user) else { continue };
            let resume = Action::Resume { delivery_id: user, outcome: Some(outcome.clone()) };
            if let Some(resume) = self.line_up(&lane, resume) {
                free.push((lane, resume));
            }
        }
        for (lane, resume) in free {
            self.run(&lane, resume);
        }
    }

    fn leave_wait(&self, key: &str, delivery_id: &str) {
        let cancel = {
            let mut state = self.lock();
            let Some(wait) = state.waits.get_mut(key) else { return };
            wait.users.retain(|user| user != delivery_id);
            // One that is just beginning is stopped by whoever began it.
            if wait.users.is_empty() && wait.cancel.is_some() {
                state.waits.remove(key).and_then(|wait| wait.cancel)
            } else {
                None
            }
        };
        if let Some(cancel) = cancel {
            cancel();
        }
    }

    fn resume(&self, delivery_id: &str, outcome: Option<BotReplyOutcome>) {
        let parked = {
            let mut state = self.lock();
            state.workers.get_mut(delivery_id).and_then(|worker| worker.parked.take())
        };
        let Some(parked) = parked else { return };
        let cancelled = self.worker_cancelled(delivery_id);
        let result = match parked {
            ParkedKind::Reply(reply) => self.resume_reply(
                &reply.row,
                &reply.effect,
                &reply.submission_id,
                if cancelled { None } else { outcome },
            ),
            ParkedKind::Answer => self.resume_answer(delivery_id, if cancelled { None } else { outcome }),
            ParkedKind::BusyObserve => {
                if !self.is_disposed() && !cancelled {
                    self.queue(delivery_id);
                }
                Ok(())
            }
        };
        match result {
            Ok(()) => self.finish_worker(delivery_id),
            Err(error) => {
                self.report(&error);
                self.finish_worker(delivery_id);
            }
        }
    }

    fn resume_reply(
        &self,
        row: &BotMessageDelivery,
        effect: &BotMessageEffect,
        submission_id: &str,
        outcome: Option<BotReplyOutcome>,
    ) -> Result<(), String> {
        let Some(result) = outcome else { return Ok(()) };
        match &result {
            BotReplyOutcome::Interrupted { settled } if !settled => return Ok(()),
            _ => {}
        }
        if let BotReplyOutcome::Completed { text } = &result
            && silent(text)
        {
            self.deps.sessions.mark_silent(&effect.bot_id, submission_id);
        }
        let completed_text = match &result {
            BotReplyOutcome::Completed { text } => Some(text.clone()),
            _ => None,
        };
        if let Some(parent_id) = &row.parent_delivery_id {
            if let Some(text) = &completed_text
                && !silent(text)
                && self.now() < row.deadline
            {
                if let Some(parent) = self.deps.ledger.get(parent_id).map_err(|error| error.to_string())?
                    && parent.is_unfinished()
                {
                    let bounded = utf16_slice(text.trim(), BOT_MESSAGE_LIMITS.reply_chars);
                    self.final_answer(parent_id, &bounded, true)?;
                }
            } else {
                let outcome = if completed_text.is_some() {
                    BotMessageStatusOutcome::Silent
                } else {
                    BotMessageStatusOutcome::Failed
                };
                self.quiet(parent_id, outcome)?;
            }
            let now = self.now();
            let effect_id = effect.id.clone();
            self.deps
                .ledger
                .update(&row.id, &mut |current| {
                    let mut next = current.clone();
                    next.status = BotMessageDeliveryStatus::Answered;
                    next.outcome = Some(BotMessageOutcome::Replied);
                    next.settled_at = Some(now);
                    next.effects = current
                        .effects
                        .iter()
                        .map(|saved| if saved.id == effect_id { acknowledge(saved, now) } else { saved.clone() })
                        .collect();
                    next
                })
                .map_err(|error| error.to_string())?;
        } else {
            let Some(text) = completed_text else {
                self.display_reply(row, effect, BotMessageParentFallbackOutcome::Failed)?;
                return Ok(());
            };
            let now = self.now();
            let effect_id = effect.id.clone();
            let is_silent = silent(&text);
            let bounded = utf16_slice(text.trim(), BOT_MESSAGE_LIMITS.reply_chars);
            self.deps
                .ledger
                .update(&row.id, &mut |current| {
                    let mut next = current.clone();
                    next.effects = current
                        .effects
                        .iter()
                        .map(|saved| if saved.id == effect_id { acknowledge(saved, now) } else { saved.clone() })
                        .collect();
                    if !is_silent {
                        let id = format!("row:{}:final", current.id);
                        if !next.effects.iter().any(|saved| saved.id == id) {
                            next.effects.push(BotMessageEffect {
                                id,
                                kind: BotMessageEffectKind::Notification,
                                bot_id: current.from_bot_id.clone(),
                                request_id: None,
                                text: Some(bounded.clone()),
                                data: None,
                                submission_id: None,
                                acknowledged_at: None,
                            });
                        }
                    }
                    next
                })
                .map_err(|error| error.to_string())?;
        }
        self.queue(&row.id);
        Ok(())
    }

    fn resume_answer(&self, id: &str, outcome: Option<BotReplyOutcome>) -> Result<(), String> {
        let Some(result) = outcome else { return Ok(()) };
        match result {
            BotReplyOutcome::Completed { text } => self.answer(id, &text),
            BotReplyOutcome::Failed { .. } | BotReplyOutcome::Interrupted { settled: true } => {
                self.quiet(id, BotMessageStatusOutcome::Failed)
            }
            BotReplyOutcome::Interrupted { settled: false } => Ok(()),
        }
    }

    fn quiet(&self, id: &str, outcome: BotMessageStatusOutcome) -> Result<(), String> {
        self.quiet_after(id, outcome, None)
    }

    /// `asked` is what the delivery waited for the person with: a prompt decided just now may be gone
    /// from the saved delivery already.
    fn quiet_after(
        &self,
        id: &str,
        outcome: BotMessageStatusOutcome,
        asked: Option<&BotMessageWaiting>,
    ) -> Result<(), String> {
        let now = self.now();
        let row = self
            .deps
            .ledger
            .update(id, &mut |current| {
                if !current.is_unfinished() {
                    return current.clone();
                }
                let status = match outcome {
                    BotMessageStatusOutcome::Expired | BotMessageStatusOutcome::GaveUp => {
                        BotMessageDeliveryStatus::Expired
                    }
                    BotMessageStatusOutcome::Silent => BotMessageDeliveryStatus::Answered,
                    _ => BotMessageDeliveryStatus::Failed,
                };
                let mut next = current.clone();
                next.status = status;
                next.outcome = Some(outcome.into());
                next.settled_at = Some(now);
                next.effects = current
                    .effects
                    .iter()
                    .map(|effect| match effect.kind {
                        BotMessageEffectKind::Target | BotMessageEffectKind::Reply => acknowledge(effect, now),
                        _ => effect.clone(),
                    })
                    .collect();
                let summary = current.waiting.last().or(asked).map(|wait| wait.summary.clone());
                push_missing_effects(
                    &mut next.effects,
                    notice(current, outcome, None, None, summary.as_deref(), &current.to_bot_id),
                );
                next
            })
            .map_err(|error| error.to_string())?;
        if let Some(row) = &row
            && let Some(parent_id) = &row.parent_delivery_id
            && row.outcome == Some(outcome.into())
        {
            self.deps
                .ledger
                .update(parent_id, &mut |current| {
                    let mut next = current.clone();
                    if current.is_unfinished() {
                        next.child_outcome = Some(outcome);
                    }
                    next
                })
                .map_err(|error| error.to_string())?;
            self.queue(parent_id);
        }
        if let Some(row) = &row
            && let Some(child_id) = &row.child_delivery_id
        {
            self.queue(child_id);
        }
        self.queue(id);
        Ok(())
    }

    fn expire(&self, id: &str) -> Result<(), String> {
        let Some(row) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        let prompts: Vec<_> =
            self.deps.approvals.pending(None).into_iter().filter(|prompt| prompt.covers_delivery(id)).collect();
        for prompt in &prompts {
            self.deps.approvals.decide(
                &prompt.wait_id,
                crate::messages::approvals::BotApprovalAnswer::Deny,
                None,
                "expiry",
            );
        }
        if row.is_unfinished()
            && let Some(parent_id) = &row.parent_delivery_id
        {
            let parent = self.deps.ledger.get(parent_id).map_err(|error| error.to_string())?;
            if let Some(parent) = &parent
                && parent.status == BotMessageDeliveryStatus::Answered
                && matches!(parent.outcome, Some(BotMessageOutcome::Replied | BotMessageOutcome::Silent))
            {
                self.queue(id);
                return Ok(());
            }
            if row.initial_answer.is_some() {
                return self.settle_saved_child(&row, None);
            }
            if parent.as_ref().is_none_or(|parent| !parent.is_unfinished()) {
                if !prompts.is_empty() {
                    return self.quiet_after(id, BotMessageStatusOutcome::GaveUp, row.waiting.last());
                }
                self.queue(id);
                return Ok(());
            }
        }
        if row.is_unfinished() {
            let outcome =
                if prompts.is_empty() { BotMessageStatusOutcome::Expired } else { BotMessageStatusOutcome::GaveUp };
            self.quiet_after(id, outcome, row.waiting.last())
        } else {
            self.queue(id);
            Ok(())
        }
    }

    fn ack(&self, id: &str, effect_id: &str) -> Result<(), String> {
        let now = self.now();
        self.deps
            .ledger
            .update(id, &mut |current| {
                let mut next = current.clone();
                next.effects = current
                    .effects
                    .iter()
                    .map(|effect| if effect.id == effect_id { acknowledge(effect, now) } else { effect.clone() })
                    .collect();
                next
            })
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn answer(&self, id: &str, text: &str) -> Result<(), String> {
        let Some(row) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        if !row.is_unfinished() {
            return Ok(());
        }
        if self.now() >= row.deadline {
            return self.expire(id);
        }
        let bounded = utf16_slice(text.trim(), BOT_MESSAGE_LIMITS.reply_chars);
        if silent(&bounded) && row.child_delivery_id.is_none() && row.child_outcome.is_none() {
            return self.quiet(id, BotMessageStatusOutcome::Silent);
        }
        if row.parent_delivery_id.is_some() {
            self.save_initial_answer(id, &bounded)?;
            self.queue(id);
            return Ok(());
        }
        if let Some(child_id) = &row.child_delivery_id {
            self.save_initial_answer(id, &bounded)?;
            self.queue(child_id);
            self.queue(id);
            return Ok(());
        }
        if row.child_outcome.is_some() {
            self.save_initial_answer(id, &bounded)?;
            self.queue(id);
            return Ok(());
        }
        self.final_answer(id, &bounded, false)
    }

    fn save_initial_answer(&self, id: &str, text: &str) -> Result<(), String> {
        self.deps
            .ledger
            .update(id, &mut |current| {
                let mut next = current.clone();
                if current.is_unfinished() {
                    next.initial_answer = Some(text.to_owned());
                }
                next
            })
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn final_answer(&self, id: &str, text: &str, from_child: bool) -> Result<(), String> {
        let now = self.now();
        let saved = self
            .deps
            .ledger
            .update(id, &mut |current| {
                if !current.is_unfinished() || now >= current.deadline {
                    return current.clone();
                }
                if current.child_delivery_id.is_some() && !from_child {
                    let mut next = current.clone();
                    next.initial_answer = Some(text.to_owned());
                    return next;
                }
                let mut next = current.clone();
                next.status = BotMessageDeliveryStatus::Answered;
                next.outcome = Some(BotMessageOutcome::Replied);
                next.settled_at = Some(now);
                next.initial_answer = Some(text.to_owned());
                let id = format!("{}:reply", current.id);
                if !next.effects.iter().any(|effect| effect.id == id) {
                    next.effects.push(BotMessageEffect {
                        id,
                        kind: BotMessageEffectKind::Reply,
                        bot_id: current.from_bot_id.clone(),
                        request_id: Some(bot_reply_request_id(&current.id)),
                        text: Some(text.to_owned()),
                        data: None,
                        submission_id: None,
                        acknowledged_at: None,
                    });
                }
                next
            })
            .map_err(|error| error.to_string())?;
        if let Some(saved) = &saved
            && saved.is_unfinished()
            && now >= saved.deadline
        {
            return self.expire(id);
        }
        if let Some(saved) = &saved
            && let Some(child_id) = &saved.child_delivery_id
            && !from_child
        {
            self.queue(child_id);
        }
        self.queue(id);
        Ok(())
    }

    fn display_reply(
        &self,
        row: &BotMessageDelivery,
        effect: &BotMessageEffect,
        parent_outcome: BotMessageParentFallbackOutcome,
    ) -> Result<(), String> {
        if !self.exists(&effect.bot_id, &row.id)? {
            return Ok(());
        }
        if let Some(parent_id) = &row.parent_delivery_id {
            self.settle_saved_child(row, Some(parent_outcome))?;
            let outcome = match parent_outcome {
                BotMessageParentFallbackOutcome::Failed => BotMessageStatusOutcome::Failed,
                BotMessageParentFallbackOutcome::Expired => BotMessageStatusOutcome::Expired,
            };
            self.quiet(parent_id, outcome)?;
            return Ok(());
        }
        let now = self.now();
        let effect_id = effect.id.clone();
        let effect_text = effect.text.clone();
        self.deps
            .ledger
            .update(&row.id, &mut |current| {
                if current
                    .effects
                    .iter()
                    .find(|saved| saved.id == effect_id)
                    .and_then(|saved| saved.acknowledged_at)
                    .is_some()
                {
                    return current.clone();
                }
                let mut next = current.clone();
                next.effects = current
                    .effects
                    .iter()
                    .map(|saved| if saved.id == effect_id { acknowledge(saved, now) } else { saved.clone() })
                    .collect();
                push_missing_effects(
                    &mut next.effects,
                    notice(
                        current,
                        BotMessageStatusOutcome::RepliedWhilePaused,
                        effect_text.as_deref(),
                        None,
                        None,
                        &current.to_bot_id,
                    ),
                );
                next
            })
            .map_err(|error| error.to_string())?;
        self.queue(&row.id);
        Ok(())
    }

    fn settle_saved_child(
        &self,
        row: &BotMessageDelivery,
        parent_fallback_outcome: Option<BotMessageParentFallbackOutcome>,
    ) -> Result<(), String> {
        if self.now() >= row.deadline {
            for prompt in self.deps.approvals.pending(None) {
                if prompt.covers_delivery(&row.id) {
                    self.deps.approvals.decide(
                        &prompt.wait_id,
                        crate::messages::approvals::BotApprovalAnswer::Deny,
                        None,
                        "expiry",
                    );
                }
            }
        }
        let now = self.now();
        self.deps
            .ledger
            .update(&row.id, &mut |current| {
                if !current.is_unfinished() || current.initial_answer.is_none() {
                    return current.clone();
                }
                let mut next = current.clone();
                next.status = BotMessageDeliveryStatus::Answered;
                next.outcome = Some(BotMessageOutcome::RepliedWhilePaused);
                next.settled_at = Some(now);
                next.parent_fallback_outcome = parent_fallback_outcome;
                next.effects = current
                    .effects
                    .iter()
                    .map(|effect| match effect.kind {
                        BotMessageEffectKind::Target | BotMessageEffectKind::Reply => acknowledge(effect, now),
                        _ => effect.clone(),
                    })
                    .collect();
                let text = current.initial_answer.clone();
                let effects: Vec<_> = notice(
                    current,
                    BotMessageStatusOutcome::RepliedWhilePaused,
                    text.as_deref(),
                    None,
                    None,
                    &current.to_bot_id,
                )
                .into_iter()
                .filter(|effect| effect.kind == BotMessageEffectKind::Notice)
                .collect();
                push_missing_effects(&mut next.effects, effects);
                next
            })
            .map_err(|error| error.to_string())?;
        self.queue(&row.id);
        Ok(())
    }

    fn reply(
        &self,
        row: &BotMessageDelivery,
        effect: &BotMessageEffect,
        signal: &BotMessageCancel,
    ) -> Result<WorkState, String> {
        if !self.exists(&effect.bot_id, &row.id)? {
            if !self.is_disposed() {
                self.ack(&row.id, &effect.id)?;
            }
            return Ok(WorkState::Done);
        }
        let now = self.now();
        if now >= row.deadline {
            self.display_reply(row, effect, BotMessageParentFallbackOutcome::Expired)?;
            return Ok(WorkState::Done);
        }
        let mut submission = effect.submission_id.clone().or_else(|| {
            self.deps.sessions.submission_for_request(&effect.bot_id, effect.request_id.as_deref().unwrap_or(""))
        });
        if submission.is_none() {
            let state = self.deps.sessions.state(&effect.bot_id);
            if (!matches!(state, BotSessionState::Idle | BotSessionState::Running { .. })) || self.now() >= row.deadline
            {
                self.display_reply(row, effect, BotMessageParentFallbackOutcome::Failed)?;
                return Ok(WorkState::Done);
            }
            if matches!(state, BotSessionState::Running { .. }) {
                return self.observe_busy(&row.id, &effect.bot_id, signal, Some((row.clone(), effect.clone())));
            }
            if !self.exists(&effect.bot_id, &row.id)? {
                return Ok(WorkState::Done);
            }
            let request_id = effect.request_id.clone().unwrap_or_default();
            let text = bot_reply_input_text(&row.to_name, effect.text.as_deref().unwrap_or(""));
            let input = BotSendInput {
                text,
                request_id: request_id.clone(),
                if_idle: true,
                if_not_interrupted: true,
                bot_message: Some(BotMessageInputMetadata {
                    kind: BotMessageInputKind::Reply,
                    delivery_id: row.id.clone(),
                    bot_id: row.to_bot_id.clone(),
                    bot_name: row.to_name.clone(),
                    text: effect.text.clone().unwrap_or_default(),
                    deadline: row.deadline,
                }),
            };
            match self.deps.sessions.send(&effect.bot_id, &input) {
                Ok(result) => submission = Some(result.submission_id),
                Err(error) => {
                    if self.is_disposed() || signal.is_cancelled() {
                        return Ok(WorkState::Done);
                    }
                    return match error.reason_code() {
                        "bot_busy" => {
                            self.observe_busy(&row.id, &effect.bot_id, signal, Some((row.clone(), effect.clone())))
                        }
                        "bot_paused" | "paused_by_person" | "spending_limit" | "needs_model" | "model_error"
                        | "unavailable" => {
                            self.display_reply(row, effect, BotMessageParentFallbackOutcome::Failed)?;
                            Ok(WorkState::Done)
                        }
                        _ => Err(error.message),
                    };
                }
            }
            let submission_id = submission.clone().unwrap_or_default();
            if !self.is_disposed() && !signal.is_cancelled() {
                let effect_id = effect.id.clone();
                self.deps
                    .ledger
                    .update(&row.id, &mut |current| {
                        let mut next = current.clone();
                        next.effects = current
                            .effects
                            .iter()
                            .map(|saved| {
                                if saved.id == effect_id {
                                    let mut updated = saved.clone();
                                    updated.submission_id = Some(submission_id.clone());
                                    updated
                                } else {
                                    saved.clone()
                                }
                            })
                            .collect();
                        next
                    })
                    .map_err(|error| error.to_string())?;
            }
        }
        let submission_id = submission.unwrap_or_default();
        self.set_parked(
            &row.id,
            ParkedKind::Reply(Box::new(ParkedReply {
                effect: effect.clone(),
                row: row.clone(),
                submission_id: submission_id.clone(),
            })),
        );
        self.begin_wait(&row.id, &effect.bot_id, &submission_id, signal);
        Ok(WorkState::Parked)
    }

    /// `observeBusy`: wait for the submission that holds the Bot, then retry the delivery.
    fn observe_busy(
        &self,
        id: &str,
        bot_id: &str,
        signal: &BotMessageCancel,
        display: Option<(BotMessageDelivery, BotMessageEffect)>,
    ) -> Result<WorkState, String> {
        match self.deps.sessions.state(bot_id) {
            BotSessionState::Running { submission_id } => {
                self.set_parked(id, ParkedKind::BusyObserve);
                self.begin_wait(id, bot_id, &submission_id, signal);
                Ok(WorkState::Parked)
            }
            BotSessionState::Idle => {
                if !self.is_disposed() && !signal.is_cancelled() {
                    self.queue(id);
                }
                Ok(WorkState::Done)
            }
            _ => {
                if !self.is_disposed() && !signal.is_cancelled() {
                    if let Some((row, effect)) = &display {
                        self.display_reply(row, effect, BotMessageParentFallbackOutcome::Failed)?;
                    } else {
                        self.quiet(id, BotMessageStatusOutcome::Failed)?;
                    }
                }
                Ok(WorkState::Done)
            }
        }
    }

    fn publish(&self, row: &BotMessageDelivery, effect: &BotMessageEffect) -> Result<(), String> {
        {
            let mut state = self.lock();
            if !state.publications.insert(effect.id.clone()) {
                return Ok(());
            }
        }
        let result = (|| -> Result<(), String> {
            if !self.exists(&effect.bot_id, &row.id)? {
                return Ok(());
            }
            if row.parent_delivery_id.is_some()
                && effect.kind == BotMessageEffectKind::Notification
                && effect.data.as_ref().map(|data| data.outcome) == Some(BotMessageStatusOutcome::RepliedWhilePaused)
            {
                self.ack(&row.id, &effect.id)?;
                return Ok(());
            }
            if effect.kind == BotMessageEffectKind::Notice {
                let data = effect.data.clone().unwrap_or(BotMessageStatusEntryData {
                    delivery_id: row.id.clone(),
                    bot_id: effect.bot_id.clone(),
                    bot_name: row.to_name.clone(),
                    outcome: BotMessageStatusOutcome::Failed,
                    wait_id: None,
                    summary: None,
                    text: None,
                });
                let mut object = Object::new();
                object.insert("deliveryId", Value::from(data.delivery_id.as_str()));
                object.insert("botId", Value::from(data.bot_id.as_str()));
                object.insert("botName", Value::from(data.bot_name.as_str()));
                object.insert("outcome", Value::from(data.outcome.as_str()));
                if let Some(wait_id) = &data.wait_id {
                    object.insert("waitId", Value::from(wait_id.as_str()));
                }
                if let Some(summary) = &data.summary {
                    object.insert("summary", Value::from(summary.as_str()));
                }
                if let Some(text) = &data.text {
                    object.insert("text", Value::from(text.as_str()));
                }
                object.insert("effectId", Value::from(effect.id.as_str()));
                self.deps.sessions.append_entry(
                    &effect.bot_id,
                    BOT_MESSAGE_STATUS_ENTRY_KIND,
                    Value::Object(object),
                )?;
            } else if let Some(deliver) = &self.deps.deliver {
                let title = match &effect.data {
                    Some(data) => bot_message_status_line(data),
                    None => format!("{} replied", row.to_name),
                };
                let body = effect
                    .text
                    .clone()
                    .or_else(|| effect.data.as_ref().and_then(|data| data.text.clone()))
                    .or_else(|| effect.data.as_ref().map(bot_message_status_line))
                    .unwrap_or_default();
                let status = if effect.data.as_ref().map(|data| data.outcome) == Some(BotMessageStatusOutcome::Failed) {
                    "failed"
                } else {
                    "info"
                };
                deliver(BotMessageDeliveryInput {
                    bot_id: effect.bot_id.clone(),
                    class: "bot_message",
                    dedupe_key: effect.id.clone(),
                    title,
                    body,
                    status,
                })?;
            }
            self.ack(&row.id, &effect.id)?;
            Ok(())
        })();
        self.lock().publications.remove(&effect.id);
        result
    }

    fn publish_waiting(&self, id: &str) {
        {
            let mut state = self.lock();
            if state.disposed || state.notices.contains_key(id) {
                return;
            }
            state.notices.insert(id.to_owned(), None);
        }
        let (core, callback_id) = (self.weak.clone(), id.to_owned());
        let callback = Box::new(move || {
            if let Some(core) = core.upgrade() {
                core.on_scheduled_notice(&callback_id);
            }
        });
        let timer = (self.deps.set_timer)(callback, 0);
        self.keep_timer(timer, |state| state.notices.get_mut(id));
    }

    fn on_scheduled_notice(&self, id: &str) {
        self.lock().notices.remove(id);
        self.act(Lane::Notices(id.to_owned()), Action::PublishWaiting(id.to_owned()));
    }

    fn publish_waiting_rows(&self, id: &str) -> Result<(), String> {
        let Some(row) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        for effect in &row.effects {
            if effect.acknowledged_at.is_none()
                && matches!(effect.kind, BotMessageEffectKind::Notice | BotMessageEffectKind::Notification)
            {
                self.publish(&row, effect)?;
            }
        }
        Ok(())
    }

    fn collect_receipts(&self) -> Result<(), String> {
        if self.is_disposed() {
            return Ok(());
        }
        for receipt in self.deps.ledger.receipts().map_err(|error| error.to_string())? {
            let Some(task_id) = receipt.task_id.clone() else { continue };
            {
                let mut state = self.lock();
                if state.deleted.contains(&receipt.from_bot_id) || !state.receipt_watches.insert(receipt.id.clone()) {
                    continue;
                }
            }
            let (core, receipt_id, callback_task) = (self.weak.clone(), receipt.id.clone(), task_id.clone());
            let done = Box::new(move |settled: bool| {
                if let Some(core) = core.upgrade() {
                    let lane = Lane::Receipt(receipt_id.clone());
                    core.act(lane, Action::TaskSettled { receipt_id, task_id: callback_task, settled });
                }
            });
            let cancel = self.deps.sessions.await_message_task_settlement(&receipt.from_bot_id, &task_id, done);
            let mut state = self.lock();
            match cancel {
                // Unless it settled already.
                Some(cancel) if state.receipt_watches.contains(&receipt.id) => {
                    state.receipt_watch_cancels.insert(receipt.id.clone(), cancel);
                }
                Some(_) => {}
                None => {
                    state.receipt_watches.remove(&receipt.id);
                }
            }
        }
        Ok(())
    }

    fn wake(&self, bot_id: Option<&str>) -> Result<(), String> {
        for row in self.deps.ledger.open().map_err(|error| error.to_string())? {
            if bot_id.is_none_or(|bot| row.from_bot_id == bot || row.to_bot_id == bot) {
                self.queue(&row.id);
            }
        }
        Ok(())
    }

    fn on_approval_change(&self, bot_id: &str) -> Result<(), String> {
        for row in self.deps.ledger.open().map_err(|error| error.to_string())? {
            if row.from_bot_id != bot_id && row.to_bot_id != bot_id {
                continue;
            }
            let active: HashSet<String> = self
                .deps
                .approvals
                .pending(None)
                .into_iter()
                .filter(|prompt| prompt.covers_delivery(&row.id))
                .map(|prompt| prompt.wait_id)
                .collect();
            let saved = self
                .deps
                .ledger
                .update(&row.id, &mut |current| {
                    let mut next = current.clone();
                    next.waiting.retain(|waiting| active.contains(&waiting.wait_id));
                    next
                })
                .map_err(|error| error.to_string())?;
            if let Some(saved) = saved {
                self.arm(&saved);
            }
        }
        let prompts = self.deps.approvals.pending(Some(bot_id));
        for prompt in prompts {
            if !self.deps.approvals.pending(Some(bot_id)).iter().any(|candidate| candidate.wait_id == prompt.wait_id) {
                continue;
            }
            let ids: Vec<Option<String>> = prompt
                .owner
                .as_ref()
                .map(|owner| owner.inputs.iter().map(|input| input.request_id.clone()).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                continue;
            }
            if let Err(error) = self.announce_waiting_inner(bot_id, &ids, &prompt.summary, &prompt.wait_id) {
                self.deps.approvals.decide(
                    &prompt.wait_id,
                    crate::messages::approvals::BotApprovalAnswer::Deny,
                    None,
                    "expiry",
                );
                self.report(&error);
            }
        }
        Ok(())
    }

    fn work(&self, id: &str, signal: &BotMessageCancel) -> Result<WorkState, String> {
        let Some(mut row) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
            return Ok(WorkState::Done);
        };
        if self.is_disposed() {
            return Ok(WorkState::Done);
        }
        self.arm(&row);
        self.collect_receipts()?;
        if let Some(parent_id) = row.parent_delivery_id.clone()
            && row.is_unfinished()
        {
            let parent = self.deps.ledger.get(&parent_id).map_err(|error| error.to_string())?;
            if parent.as_ref().is_none_or(|parent| !parent.is_unfinished()) {
                if let Some(parent) = &parent
                    && parent.status == BotMessageDeliveryStatus::Answered
                    && matches!(parent.outcome, Some(BotMessageOutcome::Replied | BotMessageOutcome::Silent))
                {
                    let now = self.now();
                    self.deps
                        .ledger
                        .update(id, &mut |current| {
                            let mut next = current.clone();
                            next.status = BotMessageDeliveryStatus::Answered;
                            next.outcome = Some(BotMessageOutcome::Replied);
                            next.settled_at = Some(now);
                            next.effects = current
                                .effects
                                .iter()
                                .map(|effect| match effect.kind {
                                    BotMessageEffectKind::Target | BotMessageEffectKind::Reply => {
                                        acknowledge(effect, now)
                                    }
                                    _ => effect.clone(),
                                })
                                .collect();
                            next
                        })
                        .map_err(|error| error.to_string())?;
                    self.queue(id);
                    return Ok(WorkState::Done);
                }
                if row.initial_answer.is_some() {
                    return self.settle_saved_child(&row, None).map(|()| WorkState::Done);
                }
                let mut outcome = parent
                    .as_ref()
                    .and_then(|parent| parent.outcome)
                    .filter(|outcome| *outcome != BotMessageOutcome::Replied)
                    .map(|outcome| outcome.status().unwrap_or(BotMessageStatusOutcome::Failed))
                    .unwrap_or(BotMessageStatusOutcome::Failed);
                let pending: Vec<_> =
                    self.deps.approvals.pending(None).into_iter().filter(|prompt| prompt.covers_delivery(id)).collect();
                if self.now() >= row.deadline {
                    for prompt in &pending {
                        self.deps.approvals.decide(
                            &prompt.wait_id,
                            crate::messages::approvals::BotApprovalAnswer::Deny,
                            None,
                            "expiry",
                        );
                    }
                    if !pending.is_empty() {
                        outcome = BotMessageStatusOutcome::GaveUp;
                    } else if outcome == BotMessageStatusOutcome::GaveUp {
                        outcome = BotMessageStatusOutcome::Expired;
                    }
                } else if outcome == BotMessageStatusOutcome::GaveUp {
                    outcome = BotMessageStatusOutcome::Failed;
                }
                self.quiet_after(id, outcome, row.waiting.last())?;
                return Ok(WorkState::Done);
            }
        }
        if let Some(child_id) = row.child_delivery_id.clone()
            && row.is_unfinished()
            && row.child_outcome.is_none()
        {
            let child = self.deps.ledger.get(&child_id).map_err(|error| error.to_string())?;
            let outcome = child.as_ref().and_then(|child| {
                if child.parent_fallback_outcome.is_some() {
                    return child.parent_fallback_outcome.map(|fallback| match fallback {
                        BotMessageParentFallbackOutcome::Failed => BotMessageStatusOutcome::Failed,
                        BotMessageParentFallbackOutcome::Expired => BotMessageStatusOutcome::Expired,
                    });
                }
                match child.outcome {
                    Some(BotMessageOutcome::Replied | BotMessageOutcome::RepliedWhilePaused) | None => None,
                    Some(outcome) => outcome.status(),
                }
            });
            if let Some(child) = &child
                && !child.is_unfinished()
                && let Some(outcome) = outcome
            {
                let updated = self
                    .deps
                    .ledger
                    .update(id, &mut |current| {
                        let mut next = current.clone();
                        if current.is_unfinished() {
                            next.child_outcome = Some(outcome);
                        }
                        next
                    })
                    .map_err(|error| error.to_string())?;
                row = match updated {
                    Some(row) => row,
                    None => return Ok(WorkState::Done),
                };
                if self.is_disposed() || signal.is_cancelled() {
                    return Ok(WorkState::Done);
                }
            }
        }
        if row.is_unfinished() && self.now() >= row.deadline {
            self.expire(id)?;
            let Some(current) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
                return Ok(WorkState::Done);
            };
            row = current;
        }
        for effect in row.effects.clone() {
            if signal.is_cancelled() || self.is_disposed() {
                return Ok(WorkState::Done);
            }
            if effect.acknowledged_at.is_some() {
                continue;
            }
            match effect.kind {
                BotMessageEffectKind::Target => {
                    if !row.is_unfinished() {
                        self.ack(id, &effect.id)?;
                        continue;
                    }
                    if !self.exists(&effect.bot_id, id)? {
                        if !self.is_disposed() && !signal.is_cancelled() {
                            self.quiet(id, BotMessageStatusOutcome::Failed)?;
                        }
                        return Ok(WorkState::Done);
                    }
                    let mut submission = row.submission_id.clone().or_else(|| {
                        self.deps
                            .sessions
                            .submission_for_request(&effect.bot_id, effect.request_id.as_deref().unwrap_or(""))
                    });
                    if submission.is_none() {
                        let state = self.deps.sessions.state(&effect.bot_id);
                        if self.is_disposed() || signal.is_cancelled() {
                            return Ok(WorkState::Done);
                        }
                        if !matches!(state, BotSessionState::Idle | BotSessionState::Running { .. }) {
                            eprintln!("DEBUGX state {state:?}");
                            self.quiet(id, BotMessageStatusOutcome::Failed)?;
                            return Ok(WorkState::Done);
                        }
                        if self.now() >= row.deadline {
                            return self.expire(id).map(|()| WorkState::Done);
                        }
                        if matches!(state, BotSessionState::Running { .. }) {
                            return self.observe_busy(id, &effect.bot_id, signal, None);
                        }
                        if !self.exists(&effect.bot_id, id)? {
                            return Ok(WorkState::Done);
                        }
                        let request_id = effect.request_id.clone().unwrap_or_default();
                        let text = bot_message_input_text(&row.from_name, row.hop, &row.message);
                        let input = BotSendInput {
                            text,
                            request_id: request_id.clone(),
                            if_idle: true,
                            if_not_interrupted: true,
                            bot_message: Some(BotMessageInputMetadata {
                                kind: BotMessageInputKind::Request,
                                delivery_id: id.to_owned(),
                                bot_id: row.from_bot_id.clone(),
                                bot_name: row.from_name.clone(),
                                text: row.message.clone(),
                                deadline: row.deadline,
                            }),
                        };
                        match self.deps.sessions.send(&effect.bot_id, &input) {
                            Ok(result) => submission = Some(result.submission_id),
                            Err(error) => {
                                if self.is_disposed() || signal.is_cancelled() {
                                    return Ok(WorkState::Done);
                                }
                                if error.reason_code() == "bot_busy" {
                                    return self.observe_busy(id, &effect.bot_id, signal, None);
                                }
                                eprintln!("DEBUGX send {error:?}");
                                self.quiet(id, BotMessageStatusOutcome::Failed)?;
                                return Ok(WorkState::Done);
                            }
                        }
                    }
                    if self.is_disposed() || signal.is_cancelled() {
                        return Ok(WorkState::Done);
                    }
                    let submission_id = submission.unwrap_or_default();
                    let effect_id = effect.id.clone();
                    let now = self.now();
                    self.deps
                        .ledger
                        .update(id, &mut |current| {
                            let mut next = current.clone();
                            if next.submission_id.is_none() {
                                next.submission_id = Some(submission_id.clone());
                            }
                            next.effects = current
                                .effects
                                .iter()
                                .map(|saved| {
                                    if saved.id == effect_id {
                                        let mut updated = saved.clone();
                                        updated.submission_id = Some(submission_id.clone());
                                        updated.acknowledged_at = Some(now);
                                        updated
                                    } else {
                                        saved.clone()
                                    }
                                })
                                .collect();
                            next
                        })
                        .map_err(|error| error.to_string())?;
                }
                BotMessageEffectKind::Reply => {
                    return self.reply(&row, &effect, signal);
                }
                _ => {
                    if !self.exists(&effect.bot_id, id)? {
                        if !self.is_disposed() {
                            self.ack(id, &effect.id)?;
                        }
                        continue;
                    }
                    self.publish(&row, &effect)?;
                }
            }
        }
        let Some(current) = self.deps.ledger.get(id).map_err(|error| error.to_string())? else {
            return Ok(WorkState::Done);
        };
        row = current;
        if !row.is_unfinished() || signal.is_cancelled() {
            return Ok(WorkState::Done);
        }
        if row.initial_answer.is_some() {
            if row.child_outcome.is_some() {
                self.quiet(id, row.child_outcome.unwrap_or(BotMessageStatusOutcome::Failed))?;
                return Ok(WorkState::Done);
            }
            if let Some(parent_id) = row.parent_delivery_id.clone() {
                let parent = self.deps.ledger.get(&parent_id).map_err(|error| error.to_string())?;
                if parent.as_ref().is_none_or(|parent| !parent.is_unfinished()) {
                    self.queue(id);
                    return Ok(WorkState::Done);
                }
                if parent.as_ref().is_some_and(|parent| parent.initial_answer.is_none()) {
                    return Ok(WorkState::Done);
                }
                let reply_effect =
                    row.effects.iter().find(|effect| effect.kind == BotMessageEffectKind::Reply).cloned();
                match reply_effect {
                    Some(effect) if effect.acknowledged_at.is_some() => {
                        self.quiet(&parent_id, BotMessageStatusOutcome::Failed)?;
                        return Ok(WorkState::Done);
                    }
                    Some(_) => {}
                    None => {
                        let text = row.initial_answer.clone().unwrap_or_default();
                        let reply_id = format!("{id}:reply");
                        self.deps
                            .ledger
                            .update(id, &mut |current| {
                                let mut next = current.clone();
                                if !next.effects.iter().any(|effect| effect.id == reply_id) {
                                    next.effects.push(BotMessageEffect {
                                        id: reply_id.clone(),
                                        kind: BotMessageEffectKind::Reply,
                                        bot_id: current.from_bot_id.clone(),
                                        request_id: Some(bot_reply_request_id(&current.id)),
                                        text: Some(text.clone()),
                                        data: None,
                                        submission_id: None,
                                        acknowledged_at: None,
                                    });
                                }
                                next
                            })
                            .map_err(|error| error.to_string())?;
                    }
                }
                self.queue(id);
            }
            return Ok(WorkState::Done);
        }
        let Some(submission_id) = row.submission_id.clone() else {
            return Ok(WorkState::Done);
        };
        self.set_parked(id, ParkedKind::Answer);
        self.begin_wait(id, &row.to_bot_id, &submission_id, signal);
        Ok(WorkState::Parked)
    }

    fn post_inner(&self, input: &BotMessagePost) -> Result<BotMessagePostResult, String> {
        let refuse = |code: BotMessageRefusal, message: &str| BotMessagePostResult::Refused {
            code,
            message: message.to_owned(),
            retry_after: None,
            bots: None,
        };
        if self.is_disposed() || self.is_deleted(&input.from_bot_id) || !self.deps.sessions.ready() {
            return Ok(refuse(BotMessageRefusal::Unavailable, "Bot messaging is unavailable."));
        }
        let chain = bot_message_chain_of(&input.run_request_ids);
        let BotMessageChain::CanSend { hop, parent_delivery_id, chain: chain_ids } = chain else {
            return Ok(refuse(BotMessageRefusal::ChainTooDeep, "Messaging other Bots is off for this turn."));
        };
        let message = input.message.trim().to_owned();
        if message.is_empty()
            || message.encode_utf16().count() > BOT_MESSAGE_LIMITS.message_chars
            || !matches!(
                bot_message_turn_of(Some(&bot_reply_request_id(&input.delivery_id))),
                BotMessageTurnKind::Reply { .. }
            )
        {
            return Ok(refuse(BotMessageRefusal::InvalidMessage, "Write a message of up to 4,000 characters."));
        }
        if let Some(receipt) = self.deps.ledger.receipt(&input.delivery_id).map_err(|error| error.to_string())? {
            let input_hash = bot_message_replay_hash(&BotMessageReplayInput {
                from_bot_id: input.from_bot_id.clone(),
                target: input.target.clone(),
                message: message.clone(),
                hop,
                parent_delivery_id: parent_delivery_id.clone(),
            });
            if receipt.from_bot_id != input.from_bot_id
                || receipt.input_hash != input_hash
                || receipt.task_id != input.task_id
                || self.is_deleted(&receipt.to_bot_id)
            {
                return Ok(refuse(BotMessageRefusal::Unavailable, "This replay does not match the accepted message."));
            }
            self.queue(&receipt.id);
            return Ok(BotMessagePostResult::Sent {
                delivery_id: receipt.id,
                to: BotMessageTarget { id: receipt.to_bot_id, name: receipt.to_name },
            });
        }
        let roster = (self.deps.roster)()?;
        let sender = roster.iter().find(|bot| bot.id == input.from_bot_id).cloned();
        let target = input.target.trim().to_owned();
        let exact = roster.iter().find(|bot| bot.id == target).cloned();
        let matches: Vec<BotRosterEntry> = match exact {
            Some(exact) => vec![exact],
            None => roster.iter().filter(|bot| bot.name.to_lowercase() == target.to_lowercase()).cloned().collect(),
        };
        if matches.len() != 1 {
            let mut refused = refuse(
                if matches.is_empty() { BotMessageRefusal::UnknownBot } else { BotMessageRefusal::AmbiguousBot },
                if matches.is_empty() {
                    "That Bot is not available."
                } else {
                    "More than one Bot has that name. Use its id."
                },
            );
            if let BotMessagePostResult::Refused { bots, .. } = &mut refused {
                *bots = Some(roster.iter().map(|bot| bot.name.clone()).collect());
            }
            return Ok(refused);
        }
        let to = matches[0].clone();
        let Some(sender) = sender else {
            return Ok(refuse(BotMessageRefusal::Unavailable, "The sending Bot no longer exists."));
        };
        if to.id == sender.id {
            return Ok(refuse(BotMessageRefusal::SelfTarget, "Choose another Bot."));
        }
        if chain_ids.contains(&to.id) {
            return Ok(refuse(BotMessageRefusal::InChain, "That Bot is already in this exchange."));
        }
        if !(self.deps.enabled)() || !sender.sends_messages || !to.accepts_messages {
            return Ok(refuse(BotMessageRefusal::SwitchedOff, "Messaging is turned off for these Bots."));
        }
        if let Some(unavailable) = sender.unavailable.or(to.unavailable) {
            return Ok(refuse(BotMessageRefusal::from_roster(unavailable), "This Bot is not available for messaging."));
        }
        let parent = match &parent_delivery_id {
            Some(parent_id) => self.deps.ledger.get(parent_id).map_err(|error| error.to_string())?,
            None => None,
        };
        if parent_delivery_id.is_some()
            && (parent.as_ref().is_none_or(|parent| {
                parent.to_bot_id != sender.id
                    || Some(parent.from_bot_id.as_str()) != chain_ids.first().map(String::as_str)
                    || parent.deadline <= self.now()
            }))
        {
            return Ok(refuse(BotMessageRefusal::Unavailable, "The parent message is no longer available."));
        }
        if input.signal.as_ref().is_some_and(BotMessageCancel::is_cancelled) || self.is_disposed() {
            return Ok(refuse(BotMessageRefusal::Unavailable, "The message was canceled before acceptance."));
        }
        let now = self.now();
        let request_id = bot_message_request_id(&sender.id, hop, &input.delivery_id);
        let deadline = now
            .saturating_add(BOT_MESSAGE_LIMITS.window_ms)
            .min(parent.as_ref().map_or(i64::MAX, |parent| parent.deadline));
        let row = BotMessageDelivery {
            id: input.delivery_id.clone(),
            from_bot_id: sender.id.clone(),
            to_bot_id: to.id.clone(),
            hop,
            parent_delivery_id: parent_delivery_id.clone(),
            child_delivery_id: None,
            target_request_id: request_id.clone(),
            submission_id: None,
            created_at: now,
            deadline,
            settled_at: None,
            status: BotMessageDeliveryStatus::Delivered,
            outcome: None,
            message: message.clone(),
            from_name: sender.name.clone(),
            to_name: to.name.clone(),
            initial_answer: None,
            child_outcome: None,
            parent_fallback_outcome: None,
            child_reserved: None,
            replay_target: Some(input.target.trim().to_owned()),
            task_id: input.task_id.clone(),
            waiting: Vec::new(),
            effects: vec![BotMessageEffect {
                id: format!("{}:target", input.delivery_id),
                kind: BotMessageEffectKind::Target,
                bot_id: to.id.clone(),
                request_id: Some(request_id),
                text: Some(message),
                data: None,
                submission_id: None,
                acknowledged_at: None,
            }],
        };
        match self.deps.ledger.reserve(row).map_err(|error| error.to_string())? {
            BotMessageReserve::Refused(hit) => Ok(BotMessagePostResult::Refused {
                code: BotMessageRefusal::LimitReached,
                message: "This Bot has reached its messaging limit.".to_owned(),
                retry_after: hit.retry_after,
                bots: None,
            }),
            BotMessageReserve::Row { .. } => {
                self.queue(&input.delivery_id);
                Ok(BotMessagePostResult::Sent {
                    delivery_id: input.delivery_id.clone(),
                    to: BotMessageTarget { id: to.id, name: to.name },
                })
            }
        }
    }

    fn announce_waiting_inner(
        &self,
        bot_id: &str,
        ids: &[Option<String>],
        summary: &str,
        wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String> {
        let claimed: Vec<BotMessageTurnKind> = ids
            .iter()
            .map(|id| bot_message_turn_of(id.as_deref()))
            .filter(|turn| matches!(turn, BotMessageTurnKind::Message { .. } | BotMessageTurnKind::Reply { .. }))
            .collect();
        if claimed.is_empty() {
            if ids.iter().any(|id| crate::messages::shared::is_bot_message_request_id(id.as_deref())) {
                return Err("Authoritative Bot message delivery is unavailable.".to_owned());
            }
            return Ok(None);
        }
        let mut deadline = i64::MAX;
        let mut expired = false;
        for turn in claimed {
            let delivery_id = match &turn {
                BotMessageTurnKind::Message { delivery_id, .. } | BotMessageTurnKind::Reply { delivery_id } => {
                    delivery_id.clone()
                }
                _ => continue,
            };
            let Some(row) = self.deps.ledger.get(&delivery_id).map_err(|error| error.to_string())? else {
                return Err("Authoritative Bot message delivery is unavailable.".to_owned());
            };
            let owner_matches = match &turn {
                BotMessageTurnKind::Message { .. } => row.to_bot_id == bot_id,
                _ => row.from_bot_id == bot_id,
            };
            if !owner_matches {
                return Err("Authoritative Bot message delivery is unavailable.".to_owned());
            }
            deadline = deadline.min(row.deadline);
            if self.now() >= row.deadline
                || (row.status != BotMessageDeliveryStatus::Delivered
                    && matches!(turn, BotMessageTurnKind::Message { .. }))
            {
                expired = true;
                self.deps.approvals.decide(
                    wait_id,
                    crate::messages::approvals::BotApprovalAnswer::Deny,
                    None,
                    "expiry",
                );
                continue;
            }
            let now = self.now();
            let trimmed = utf16_slice(summary, 160);
            let wait = BotMessageWaiting { wait_id: wait_id.to_owned(), summary: trimmed.clone(), at: now };
            self.deps
                .ledger
                .update(&row.id, &mut |current| {
                    let mut next = current.clone();
                    if !next.waiting.iter().any(|saved| saved.wait_id == wait.wait_id) {
                        next.waiting.push(wait.clone());
                        push_missing_effects(
                            &mut next.effects,
                            notice(
                                current,
                                BotMessageStatusOutcome::WaitingApproval,
                                None,
                                Some(wait_id),
                                Some(&trimmed),
                                bot_id,
                            ),
                        );
                    }
                    next
                })
                .map_err(|error| error.to_string())?;
            self.publish_waiting(&row.id);
            if let Some(saved) = self.deps.ledger.get(&row.id).map_err(|error| error.to_string())? {
                self.arm(&saved);
            }
            self.queue(&row.id);
        }
        Ok(Some(BotMessageWaitWindow { deadline, expired: expired || deadline <= self.now() }))
    }
}

/// The Bot message courier (`createBotMessageCourier`).
pub struct BotMessageCourier {
    core: Arc<CourierCore>,
}

impl BotMessageCourier {
    /// Create the courier from injected ports.
    pub fn new(deps: BotMessageCourierDeps) -> Self {
        let core = Arc::new_cyclic(|weak| CourierCore {
            weak: weak.clone(),
            deps,
            state: Mutex::new(CourierState {
                disposed: false,
                started: false,
                workers: HashMap::new(),
                dirty: HashSet::new(),
                ready: VecDeque::new(),
                starts: HashMap::new(),
                next_start: 0,
                notices: HashMap::new(),
                timers: HashMap::new(),
                deleted: HashSet::new(),
                waits: HashMap::new(),
                receipt_watches: HashSet::new(),
                receipt_watch_cancels: HashMap::new(),
                publications: HashSet::new(),
                lanes: HashMap::new(),
                remove_state: None,
                remove_approvals: None,
            }),
            order: Mutex::default(),
        });
        Self { core }
    }

    /// Accepts one message. Its delivery begins after this returned.
    pub fn post(&self, input: BotMessagePost) -> BotMessagePostResult {
        match self.core.post_inner(&input) {
            Ok(result) => result,
            Err(error) => {
                self.core.report(&error);
                BotMessagePostResult::Refused {
                    code: BotMessageRefusal::Unavailable,
                    message: error,
                    retry_after: None,
                    bots: None,
                }
            }
        }
    }

    /// Subscribe to state and approval changes, then recover open work. Refused, with nothing changed,
    /// until the sessions are this process's: another one that has them delivers the same messages, and
    /// every Bot would look as if it couldn't answer (bot-session-lifecycle-core.ts:93-98).
    pub fn start(&self) -> Result<(), String> {
        if self.core.is_disposed() {
            return Ok(());
        }
        if !self.core.deps.sessions.ready() {
            return Err("Bot messages wait until this Aiden has the Bots.".to_owned());
        }
        let first = {
            let mut state = self.core.lock();
            if state.started {
                false
            } else {
                state.started = true;
                true
            }
        };
        if first {
            let Some(core) = self.core.handle() else { return Ok(()) };
            let state_listener: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |bot_id: &str| {
                if let Some(core) = core.handle() {
                    core.act(Lane::Wake, Action::Wake(Some(bot_id.to_owned())));
                }
            });
            let remove_state = (self.core.deps.on_state_change)(state_listener);
            let Some(core) = self.core.handle() else { return Ok(()) };
            let approval_listener: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |bot_id: &str| {
                if let Some(core) = core.handle() {
                    core.act(Lane::Approvals(bot_id.to_owned()), Action::ApprovalChange(bot_id.to_owned()));
                }
            });
            let remove_approvals = self.core.deps.approvals.on_change(approval_listener);
            let mut state = self.core.lock();
            state.remove_state = Some(remove_state);
            state.remove_approvals = Some(remove_approvals);
        }
        self.core.collect_receipts()?;
        self.core.wake(None)
    }

    /// Deny a deleted Bot's waits, purge its rows and stop observing them.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        {
            let mut state = self.core.lock();
            state.deleted.insert(bot_id.to_owned());
        }
        for prompt in self.core.deps.approvals.pending(None) {
            let affected = prompt.bot_id == bot_id
                || prompt.owner.as_ref().is_some_and(|owner| {
                    owner.inputs.iter().any(|input| {
                        input
                            .bot_message
                            .as_ref()
                            .is_some_and(|message| message.bot_id == bot_id || self.core.is_deleted(&message.bot_id))
                    })
                });
            if affected {
                self.core.deps.approvals.decide(
                    &prompt.wait_id,
                    crate::messages::approvals::BotApprovalAnswer::Deny,
                    None,
                    "expiry",
                );
            }
        }
        let removed = self.core.deps.ledger.forget_bot(bot_id).map_err(|error| error.to_string())?;
        let removed_ids: HashSet<String> = removed.iter().map(|row| row.id.clone()).collect();
        for prompt in self.core.deps.approvals.pending(None) {
            if prompt.owner.as_ref().is_some_and(|owner| {
                owner.inputs.iter().any(|input| {
                    input.bot_message.as_ref().is_some_and(|message| removed_ids.contains(&message.delivery_id))
                })
            }) {
                self.core.deps.approvals.decide(
                    &prompt.wait_id,
                    crate::messages::approvals::BotApprovalAnswer::Deny,
                    None,
                    "expiry",
                );
            }
        }
        let live = match self.core.deps.ledger.open() {
            Ok(live) => live,
            Err(error) => {
                self.core.report(&error.to_string());
                let (workers, timers): (Vec<_>, Vec<_>) = {
                    let mut state = self.core.lock();
                    let workers = state.workers.values().map(|worker| worker.cancel.clone()).collect();
                    (workers, state.timers.drain().filter_map(|(_, timer)| timer).collect())
                };
                for worker in workers {
                    worker.cancel();
                }
                for cancel in timers {
                    cancel();
                }
                return Ok(());
            }
        };
        let mut stop: Vec<BotMessageCancel> = Vec::new();
        let mut stop_timers: Vec<BotMessageTimer> = Vec::new();
        let mut stop_watches: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
        {
            let mut state = self.core.lock();
            for row in &removed {
                if let Some(worker) = state.workers.get(&row.id) {
                    stop.push(worker.cancel.clone());
                }
                stop_timers.extend(state.timers.remove(&row.id).flatten());
                state.ready.retain(|waiting| *waiting != row.id);
                if let Some(watch) = state.receipt_watch_cancels.remove(&row.id) {
                    stop_watches.push(watch);
                }
                state.receipt_watches.remove(&row.id);
            }
        }
        for cancel in stop_timers {
            cancel();
        }
        for watch in stop_watches {
            watch();
        }
        for cancel in stop {
            cancel.cancel();
        }
        for row in live {
            self.core.queue(&row.id);
        }
        Ok(())
    }

    /// Announce approval waits for this Bot's request ids.
    pub fn announce_waiting(
        &self,
        bot_id: &str,
        ids: &[Option<String>],
        summary: &str,
        wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String> {
        self.core.announce_waiting_inner(bot_id, ids, summary, wait_id)
    }

    /// Shut the courier down. Late posts are refused; accepted deliveries stay durable.
    pub fn dispose(&self) {
        let (remove_state, remove_approvals) = {
            let mut state = self.core.lock();
            state.disposed = true;
            (state.remove_state.take(), state.remove_approvals.take())
        };
        if let Some(remove) = remove_state {
            remove();
        }
        if let Some(remove) = remove_approvals {
            remove();
        }
        let (timers, workers, watches): (Vec<BotMessageTimer>, Vec<BotMessageCancel>, Vec<BotMessageCallback>) = {
            let mut state = self.core.lock();
            state.ready.clear();
            let mut handles: Vec<_> = state.timers.drain().filter_map(|(_, timer)| timer).collect();
            handles.extend(state.starts.drain().filter_map(|(_, timer)| timer));
            handles.extend(state.notices.drain().filter_map(|(_, timer)| timer));
            let workers: Vec<_> = state.workers.values().map(|worker| worker.cancel.clone()).collect();
            let watches: Vec<_> = state.receipt_watch_cancels.drain().map(|(_, cancel)| cancel).collect();
            (handles, workers, watches)
        };
        for cancel in timers {
            cancel();
        }
        for watch in watches {
            watch();
        }
        for cancel in workers {
            cancel.cancel();
        }
        let waits: Vec<Box<dyn FnOnce() + Send>> = {
            let mut state = self.core.lock();
            let waits: Vec<_> = state.waits.drain().filter_map(|(_, wait)| wait.cancel).collect();
            state.receipt_watches.clear();
            for waiting in state.lanes.values_mut() {
                waiting.clear();
            }
            waits
        };
        for cancel in waits {
            cancel();
        }
    }
}

impl BotMessageCourierApi for BotMessageCourier {
    fn post(&self, input: BotMessagePost) -> BotMessagePostResult {
        BotMessageCourier::post(self, input)
    }

    fn start(&self) -> Result<(), String> {
        BotMessageCourier::start(self)
    }

    fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        BotMessageCourier::forget_bot(self, bot_id)
    }

    fn announce_waiting(
        &self,
        bot_id: &str,
        ids: &[Option<String>],
        summary: &str,
        wait_id: &str,
    ) -> Result<Option<BotMessageWaitWindow>, String> {
        BotMessageCourier::announce_waiting(self, bot_id, ids, summary, wait_id)
    }

    fn dispose(&self) {
        BotMessageCourier::dispose(self)
    }
}
