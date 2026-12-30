//! Delivers follow-up notices to a chat (`main/services/follow-through/notice-delivery.ts`).
//!
//! A running turn takes the notice as a queued follow-up, so the agent reads it before it
//! finishes. An idle chat is woken with a main-owned turn that nobody is watching, within an
//! hourly budget; otherwise the notice is only recorded and the agent reads it with the person's
//! next message. A run another feature owns (a scheduled task's) never takes a notice: delivery
//! waits for it to settle, for at most `wait_for_run_to_settle`'s bound, then joins or wakes the
//! chat's own turn. A run that still holds the chat after that keeps the notice waiting longer,
//! for at most `wait_for_run_to_end`'s bound (a day), and then the notice is only recorded, never
//! woken; a chat still held then drops it, and says so through `on_error`. Later notices that
//! find that same run still holding the chat don't wait again: they are only recorded, or dropped
//! without another report. While the chat has an active keep-going goal, a waking notice starts a
//! goal round instead, which the person attends and which uses no wake budget. Notices for one
//! chat are delivered in order. Delivery lives in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;

use crate::child_chats::completion_delivery::{ChildCompletionNoticePost, CompletionNoticeOutcome};

/// `AgentNoticePost`: the chat, its notice card, the model-facing text and whether it may wake.
pub type AgentNoticePost = ChildCompletionNoticePost;

/// Unattended turns one chat may start in an hour; more notices are only recorded.
pub const MAX_WAKES_PER_CHAT_PER_HOUR: usize = 6;
const WAKE_WINDOW_MS: u64 = 60 * 60 * 1000;
const MAX_ATTEMPTS: usize = 4;

/// Why a notice was only recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordReason {
    NotWaking,
    WakeBudget,
    WakeUnavailable,
}

impl RecordReason {
    /// The TS string (`"not-waking"` …).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotWaking => "not-waking",
            Self::WakeBudget => "wake-budget",
            Self::WakeUnavailable => "wake-unavailable",
        }
    }

    fn of(post: &AgentNoticePost) -> Self {
        if post.wake { Self::WakeUnavailable } else { Self::NotWaking }
    }
}

/// `AgentNoticeOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentNoticeOutcome {
    Queued {
        message_id: String,
    },
    Woke {
        message_id: String,
        stream_id: String,
    },
    Recorded {
        message_id: String,
        reason: RecordReason,
    },
    /// Not delivered. `gone`: the chat itself no longer exists, so a retry never could be.
    Dropped {
        reason: String,
        gone: bool,
    },
}

impl From<AgentNoticeOutcome> for CompletionNoticeOutcome {
    fn from(outcome: AgentNoticeOutcome) -> Self {
        match outcome {
            AgentNoticeOutcome::Queued { message_id } => Self::Queued { message_id },
            AgentNoticeOutcome::Woke { message_id, .. } => Self::Delivered { message_id },
            AgentNoticeOutcome::Recorded { message_id, reason } => {
                Self::Recorded { message_id, reason: reason.as_str().to_owned() }
            }
            AgentNoticeOutcome::Dropped { reason, gone } => Self::Dropped { reason, gone },
        }
    }
}

/// `QueueIntoRunResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueIntoRunResult {
    /// Nothing is running in the chat that takes input.
    NoRun,
    /// A run another feature owns holds the chat; `holder` names it.
    Busy {
        holder: Option<String>,
    },
    /// `stream_id` names the run that took it, when the caller tracks that run.
    Queued {
        message_id: String,
        stream_id: Option<String>,
    },
    /// The run ended after the message was saved: it is in the transcript, unread.
    Saved {
        message_id: String,
    },
    Rejected,
}

/// `StartTurnResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartTurnResult {
    Started {
        stream_id: String,
        message_id: Option<String>,
    },
    /// Another turn holds the chat right now.
    Busy,
    /// The chat cannot take a follow-up turn; `message_id` when the notice was saved first.
    Unavailable {
        reason: String,
        message_id: Option<String>,
    },
}

/// `AppendResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppendResult {
    Appended {
        message_id: String,
    },
    Busy,
    /// The chat no longer exists.
    Gone {
        reason: String,
    },
    /// The chat is there but the notice could not be saved.
    Failed {
        reason: String,
    },
}

/// `NoticeDeliveryDeps`. An `Err` is a thrown error: the post is dropped with its text.
#[async_trait]
pub trait NoticeDeliveryDeps: Send + Sync {
    async fn queue_into_run(&self, post: &AgentNoticePost) -> Result<QueueIntoRunResult, String>;
    /// Start an unattended turn. With `post`, its notice is appended first; without, the newest
    /// saved message is already the notice to answer.
    async fn start_turn(&self, chat_id: &str, post: Option<&AgentNoticePost>) -> Result<StartTurnResult, String>;
    /// While the chat has an active keep-going goal, a waking notice starts a goal round instead.
    /// `None` when the chat has no active goal.
    async fn start_goal_round(
        &self,
        _chat_id: &str,
        _post: Option<&AgentNoticePost>,
    ) -> Result<Option<StartTurnResult>, String> {
        Ok(None)
    }
    async fn append(&self, post: &AgentNoticePost) -> Result<AppendResult, String>;
    async fn wait_for_idle(&self, chat_id: &str);
    /// Waits, for as long as a whole run may take, until a run that holds the chat settles.
    async fn wait_for_run_to_settle(&self, chat_id: &str);
    /// Waits, for at most a day, until a run that still holds the chat settles; false when it
    /// still holds the chat then.
    async fn wait_for_run_to_end(&self, chat_id: &str) -> bool;
    fn now(&self) -> u64;
    fn on_error(&self, _message: &str) {}
}

type NoticeListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Notices from the moment something ended until their delivery is over, per chat (`hasPending`
/// and `onChange` for who waits for a chat's work). [`NoticeDelivery::has_pending`] starts only
/// once the delivery took the notice; one that still has to reach it counts here too.
#[derive(Default)]
pub struct NoticesOnTheWay {
    chats: Mutex<HashMap<String, usize>>,
    listeners: Mutex<Vec<NoticeListener>>,
}

impl std::fmt::Debug for NoticesOnTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoticesOnTheWay").finish_non_exhaustive()
    }
}

/// One notice on its way, until dropped.
#[derive(Debug)]
pub struct NoticeOnTheWay {
    notices: Arc<NoticesOnTheWay>,
    chat_id: String,
}

impl NoticesOnTheWay {
    pub fn begin(self: &Arc<Self>, chat_id: &str) -> NoticeOnTheWay {
        *self.chats.lock().unwrap_or_else(PoisonError::into_inner).entry(chat_id.to_owned()).or_default() += 1;
        NoticeOnTheWay { notices: Arc::clone(self), chat_id: chat_id.to_owned() }
    }

    pub fn has_pending(&self, chat_id: &str) -> bool {
        self.chats.lock().unwrap_or_else(PoisonError::into_inner).contains_key(chat_id)
    }

    /// `listener` hears the chat's id when its last notice is over.
    pub fn on_change(&self, listener: NoticeListener) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }
}

impl Drop for NoticeOnTheWay {
    fn drop(&mut self) {
        {
            let mut chats = self.notices.chats.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(count) = chats.get_mut(&self.chat_id).filter(|count| **count > 1) {
                *count -= 1;
                return;
            }
            chats.remove(&self.chat_id);
        }
        let listeners = self.notices.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(&self.chat_id);
        }
    }
}

#[derive(Default)]
struct State {
    /// Posts (and `in_order` work) still on their way, per chat.
    pending: HashMap<String, usize>,
    wakes: HashMap<String, Vec<u64>>,
    /// Chats whose notice is waiting out a run another feature owns, and how many such waits.
    waiting_on_run: HashMap<String, usize>,
    /// Per chat, the run that outlasted a notice's day-long wait and still holds the chat.
    outlasted: HashMap<String, String>,
    /// One FIFO lock per chat keeps its notices in order.
    chains: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

/// `NoticeDelivery`.
pub struct NoticeDelivery {
    deps: Arc<dyn NoticeDeliveryDeps>,
    state: Mutex<State>,
}

struct PendingGuard<'a> {
    delivery: &'a NoticeDelivery,
    chat_id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.delivery.lock();
        let left = state.pending.get(&self.chat_id).copied().unwrap_or(1).saturating_sub(1);
        if left == 0 {
            state.pending.remove(&self.chat_id);
            state.chains.remove(&self.chat_id);
        } else {
            state.pending.insert(self.chat_id.clone(), left);
        }
    }
}

struct WaitGuard<'a> {
    delivery: &'a NoticeDelivery,
    chat_id: String,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.delivery.lock();
        let left = state.waiting_on_run.get(&self.chat_id).copied().unwrap_or(1).saturating_sub(1);
        if left == 0 {
            state.waiting_on_run.remove(&self.chat_id);
        } else {
            state.waiting_on_run.insert(self.chat_id.clone(), left);
        }
    }
}

impl NoticeDelivery {
    pub fn new(deps: Arc<dyn NoticeDeliveryDeps>) -> Self {
        Self { deps, state: Mutex::new(State::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Joins `chat_id`'s chain: the returned guards hold its place until dropped.
    fn enter(&self, chat_id: &str) -> (PendingGuard<'_>, Arc<tokio::sync::Mutex<()>>) {
        let mut state = self.lock();
        *state.pending.entry(chat_id.to_owned()).or_default() += 1;
        let chain = Arc::clone(state.chains.entry(chat_id.to_owned()).or_default());
        (PendingGuard { delivery: self, chat_id: chat_id.to_owned() }, chain)
    }

    /// Delivers after any earlier notice for the same chat. Never fails.
    pub async fn post(&self, post: AgentNoticePost) -> AgentNoticeOutcome {
        let (_pending, chain) = self.enter(&post.chat_id);
        let _turn = chain.lock().await;
        match self.deliver(&post).await {
            Ok(outcome) => outcome,
            Err(error) => {
                self.deps.on_error(&error);
                AgentNoticeOutcome::Dropped { reason: error, gone: false }
            }
        }
    }

    /// Runs `work` after any earlier notice for the chat, so a scheduled task run's prompt keeps
    /// its place among notices.
    pub async fn in_order<T, F: std::future::Future<Output = T>>(&self, chat_id: &str, work: F) -> T {
        let (_pending, chain) = self.enter(chat_id);
        let _turn = chain.lock().await;
        work.await
    }

    /// A notice for the chat is on its way. Not while it waits out a run another feature owns.
    pub fn has_pending(&self, chat_id: &str) -> bool {
        let state = self.lock();
        state.pending.contains_key(chat_id) && !state.waiting_on_run.contains_key(chat_id)
    }

    /// Wakes left in the current hour for a chat.
    pub fn wakes_left(&self, chat_id: &str) -> usize {
        MAX_WAKES_PER_CHAT_PER_HOUR.saturating_sub(self.recent_wakes(chat_id).len())
    }

    fn recent_wakes(&self, chat_id: &str) -> Vec<u64> {
        let since = self.deps.now().saturating_sub(WAKE_WINDOW_MS);
        let mut state = self.lock();
        let recent: Vec<u64> =
            state.wakes.get(chat_id).map(|w| w.iter().copied().filter(|at| *at > since).collect()).unwrap_or_default();
        if recent.is_empty() {
            state.wakes.remove(chat_id);
        } else {
            state.wakes.insert(chat_id.to_owned(), recent.clone());
        }
        recent
    }

    fn record_wake(&self, chat_id: &str) {
        let mut recent = self.recent_wakes(chat_id);
        recent.push(self.deps.now());
        self.lock().wakes.insert(chat_id.to_owned(), recent);
    }

    fn wait_guard(&self, chat_id: &str) -> WaitGuard<'_> {
        *self.lock().waiting_on_run.entry(chat_id.to_owned()).or_default() += 1;
        WaitGuard { delivery: self, chat_id: chat_id.to_owned() }
    }

    async fn deliver(&self, post: &AgentNoticePost) -> Result<AgentNoticeOutcome, String> {
        let chat_id = post.chat_id.as_str();
        let mut waited_on_run = false;
        for _ in 0..MAX_ATTEMPTS {
            let queued = self.deps.queue_into_run(post).await?;
            {
                let mut state = self.lock();
                if let Some(outlasted) = state.outlasted.get(chat_id) {
                    let same = matches!(&queued, QueueIntoRunResult::Busy { holder: Some(h) } if h == outlasted);
                    if !same {
                        state.outlasted.remove(chat_id);
                    }
                }
            }
            match queued {
                QueueIntoRunResult::Queued { message_id, .. } => return Ok(AgentNoticeOutcome::Queued { message_id }),
                // Saved but the run had just ended: answer it with a turn of its own.
                QueueIntoRunResult::Saved { message_id } => return self.wake_saved(post, message_id).await,
                QueueIntoRunResult::Rejected => {
                    self.deps.wait_for_idle(chat_id).await;
                    continue;
                }
                QueueIntoRunResult::Busy { holder } => {
                    let outlasted = self.lock().outlasted.get(chat_id).cloned();
                    if holder.is_some() && holder == outlasted {
                        // That run already outlasted an earlier notice's day-long wait.
                        return self.record(post, RecordReason::of(post)).await;
                    }
                    if !waited_on_run {
                        waited_on_run = true;
                        let _wait = self.wait_guard(chat_id);
                        self.deps.wait_for_run_to_settle(chat_id).await;
                        continue;
                    }
                    // Still held after the long wait: wait for that run to settle, for at most a
                    // day, then only record; the news is too old to wake for.
                    let settled = {
                        let _wait = self.wait_guard(chat_id);
                        self.deps.wait_for_run_to_end(chat_id).await
                    };
                    if !settled && let Some(holder) = holder {
                        self.lock().outlasted.insert(chat_id.to_owned(), holder);
                    }
                    let recorded = self.record(post, RecordReason::of(post)).await?;
                    if let AgentNoticeOutcome::Dropped { reason, gone: false } = &recorded {
                        self.deps.on_error(&if settled {
                            format!(
                                "A notice waited for another run in its chat to end, then could not be saved: {reason}"
                            )
                        } else {
                            "A notice waited a day for another run in its chat to end, and was dropped.".to_owned()
                        });
                    }
                    return Ok(recorded);
                }
                QueueIntoRunResult::NoRun => {}
            }
            let round = if post.wake { self.deps.start_goal_round(chat_id, Some(post)).await? } else { None };
            if let Some(round) = round {
                match round {
                    StartTurnResult::Started { stream_id, message_id } => {
                        return Ok(AgentNoticeOutcome::Woke { message_id: message_id.unwrap_or_default(), stream_id });
                    }
                    StartTurnResult::Busy => {
                        self.deps.wait_for_idle(chat_id).await;
                        continue;
                    }
                    StartTurnResult::Unavailable { message_id: Some(message_id), .. } => {
                        return Ok(AgentNoticeOutcome::Recorded { message_id, reason: RecordReason::WakeUnavailable });
                    }
                    StartTurnResult::Unavailable { message_id: None, .. } => {
                        return self.record(post, RecordReason::WakeUnavailable).await;
                    }
                }
            }
            if post.wake && self.wakes_left(chat_id) > 0 {
                match self.deps.start_turn(chat_id, Some(post)).await? {
                    StartTurnResult::Started { stream_id, message_id } => {
                        self.record_wake(chat_id);
                        return Ok(AgentNoticeOutcome::Woke { message_id: message_id.unwrap_or_default(), stream_id });
                    }
                    StartTurnResult::Busy => {
                        self.deps.wait_for_idle(chat_id).await;
                        continue;
                    }
                    StartTurnResult::Unavailable { message_id: Some(message_id), .. } => {
                        return Ok(AgentNoticeOutcome::Recorded { message_id, reason: RecordReason::WakeUnavailable });
                    }
                    StartTurnResult::Unavailable { message_id: None, .. } => {
                        return self.record(post, RecordReason::WakeUnavailable).await;
                    }
                }
            }
            return self.record(post, if post.wake { RecordReason::WakeBudget } else { RecordReason::NotWaking }).await;
        }
        self.record(post, RecordReason::of(post)).await
    }

    async fn wake_saved(&self, post: &AgentNoticePost, message_id: String) -> Result<AgentNoticeOutcome, String> {
        let chat_id = post.chat_id.as_str();
        let round = if post.wake { self.deps.start_goal_round(chat_id, None).await? } else { None };
        if let Some(round) = round {
            return Ok(match round {
                StartTurnResult::Started { stream_id, .. } => AgentNoticeOutcome::Woke { message_id, stream_id },
                _ => AgentNoticeOutcome::Recorded { message_id, reason: RecordReason::WakeUnavailable },
            });
        }
        if !post.wake || self.wakes_left(chat_id) == 0 {
            let reason = if post.wake { RecordReason::WakeBudget } else { RecordReason::NotWaking };
            return Ok(AgentNoticeOutcome::Recorded { message_id, reason });
        }
        if let StartTurnResult::Started { stream_id, .. } = self.deps.start_turn(chat_id, None).await? {
            self.record_wake(chat_id);
            return Ok(AgentNoticeOutcome::Woke { message_id, stream_id });
        }
        // Busy means someone else's turn now reads the saved notice anyway.
        Ok(AgentNoticeOutcome::Recorded { message_id, reason: RecordReason::WakeUnavailable })
    }

    async fn record(&self, post: &AgentNoticePost, reason: RecordReason) -> Result<AgentNoticeOutcome, String> {
        for _ in 0..MAX_ATTEMPTS {
            match self.deps.append(post).await? {
                AppendResult::Appended { message_id } => {
                    return Ok(AgentNoticeOutcome::Recorded { message_id, reason });
                }
                AppendResult::Gone { reason } => return Ok(AgentNoticeOutcome::Dropped { reason, gone: true }),
                AppendResult::Failed { reason } => return Ok(AgentNoticeOutcome::Dropped { reason, gone: false }),
                AppendResult::Busy => {}
            }
            // A turn started meanwhile: hand the notice to it instead.
            match self.deps.queue_into_run(post).await? {
                QueueIntoRunResult::Queued { message_id, .. } => return Ok(AgentNoticeOutcome::Queued { message_id }),
                QueueIntoRunResult::Saved { message_id } => {
                    return Ok(AgentNoticeOutcome::Recorded { message_id, reason });
                }
                _ => {}
            }
            // Recording never waits out another feature's run: a short wait, then it gives up.
            self.deps.wait_for_idle(&post.chat_id).await;
        }
        Ok(AgentNoticeOutcome::Dropped { reason: "The chat stayed busy.".to_owned(), gone: false })
    }
}

/// A running generation, as far as notice routing cares (`NoticeRunCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeRunCandidate {
    pub chat_id: String,
    pub cancel_requested: bool,
    /// The chat's own turn: the person's, an owed turn, a follow-up or a goal round.
    pub chat_turn: bool,
}

/// Where a notice for a chat goes now (`agentNoticeRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeRunTarget {
    /// The chat's own running turn.
    Stream(String),
    /// A run another feature owns holds the chat.
    BusyWith(String),
}

/// `agentNoticeRun(runs, chatId)`.
pub fn agent_notice_run<'a>(
    runs: impl IntoIterator<Item = (&'a str, &'a NoticeRunCandidate)>,
    chat_id: &str,
) -> Option<NoticeRunTarget> {
    let mut busy_with = None;
    for (stream_id, run) in runs {
        if run.chat_id != chat_id || run.cancel_requested {
            continue;
        }
        if run.chat_turn {
            return Some(NoticeRunTarget::Stream(stream_id.to_owned()));
        }
        busy_with.get_or_insert_with(|| stream_id.to_owned());
    }
    busy_with.map(NoticeRunTarget::BusyWith)
}
