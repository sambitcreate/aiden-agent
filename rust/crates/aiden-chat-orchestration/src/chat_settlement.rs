//! Stops opted-in background jobs once their chat has gone quiet
//! (`main/services/follow-through/chat-settlement.ts`). The agent marks a job
//! `stop_when_chat_settles` when it starts a dev server or watcher only to check its current
//! work; without this, such jobs run until the chat is deleted or Aiden quits.
//!
//! A chat is settled when no answer is running and nothing is waiting to be answered. Each settle
//! arms one quiet window per chat. A new answer cancels the window (its end arms a fresh one), and
//! the person reading a job's output restarts it. Output the job writes by itself does not count.
//! When the window runs out, only the chat's running opted-in jobs stop, with `chat-settled`.
//! Windows live only in memory: jobs never outlive a launch.
//!
//! The host run registry evicts its oldest run, even a live one, when it is full. An evicted run
//! never reports its end, so the chat checks back every minute until it is no longer busy, and
//! only then starts its full quiet window.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use crate::answering_runs::{CancelTimer, IsChatBusy, Schedule};
use crate::host_runs::HostRunSummary;

/// `CHAT_SETTLE_STOP_MS`: how long a chat must stay quiet before its opted-in jobs stop.
pub const CHAT_SETTLE_STOP: Duration = Duration::from_secs(20 * 60);
/// `CHAT_SETTLE_EVICTED_CHECK_MS`: how often a chat whose running answer was evicted from the run
/// registry checks whether it is still busy.
pub const CHAT_SETTLE_EVICTED_CHECK: Duration = Duration::from_secs(60);

/// Stops the chat's opted-in jobs; may block until they end.
pub type StopSettled = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Told what failed, and how.
pub type SettlementLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// `ChatSettlementOptions`.
pub struct ChatSettlementOptions {
    /// Whether the chat has a running job that asked to stop once the chat settles.
    pub has_stoppable_jobs: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Whether the chat is still in use even with no answer running.
    pub is_chat_busy: IsChatBusy,
    /// Stop the chat's opted-in jobs with `chat-settled`.
    pub stop_settled: StopSettled,
    /// Runs timers off the caller's thread (the stop blocks while processes end).
    pub schedule: Schedule,
    /// Told when a stop failed.
    pub log: Option<SettlementLog>,
}

struct Timer {
    id: u64,
    cancel: CancelTimer,
}

#[derive(Default)]
struct State {
    /// Answers running in each chat, by run id.
    active_runs: HashMap<String, HashSet<String>>,
    /// Chats with an answer the registry dropped while it was running.
    evicted: HashSet<String>,
    timers: HashMap<String, Timer>,
    next_timer: u64,
    closed: bool,
}

/// `ChatSettlement`.
pub struct ChatSettlement {
    me: Weak<Self>,
    options: ChatSettlementOptions,
    state: Mutex<State>,
}

impl std::fmt::Debug for ChatSettlement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatSettlement").field("armed", &self.lock().timers.len()).finish_non_exhaustive()
    }
}

impl ChatSettlement {
    /// No chat has a window yet.
    pub fn new(options: ChatSettlementOptions) -> Arc<Self> {
        Arc::new_cyclic(|me| Self { me: me.clone(), options, state: Mutex::default() })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A change from the host run registry. A dropped run that had ended changes nothing; one
    /// dropped while running was evicted at capacity and will never report its end.
    pub fn host_run_changed(&self, run: &HostRunSummary, removed: bool) {
        match (removed, run.state.is_terminal()) {
            (false, true) => self.run_ended(&run.chat_id, &run.run_id),
            (false, false) => self.run_started(&run.chat_id, &run.run_id),
            (true, false) => self.run_evicted(&run.chat_id, &run.run_id),
            (true, true) => {}
        }
    }

    /// An answer started (or is still running): the chat is not quiet.
    pub fn run_started(&self, chat_id: &str, run_id: &str) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        state.active_runs.entry(chat_id.to_owned()).or_default().insert(run_id.to_owned());
        cancel(&mut state, chat_id);
    }

    /// An answer ended; once the chat's last one has, the quiet window starts.
    pub fn run_ended(&self, chat_id: &str, run_id: &str) {
        end_run(&mut self.lock(), chat_id, run_id);
        self.arm(chat_id);
    }

    /// The run registry dropped a running answer to make room: the chat waits until it is no
    /// longer busy before its quiet window starts.
    pub fn run_evicted(&self, chat_id: &str, run_id: &str) {
        {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            end_run(&mut state, chat_id, run_id);
            state.evicted.insert(chat_id.to_owned());
        }
        self.arm(chat_id);
    }

    /// The chat's jobs changed: a job started outside an answer arms a window, and none left to
    /// stop clears it.
    pub fn jobs_changed(&self, chat_id: &str) {
        if !(self.options.has_stoppable_jobs)(chat_id) {
            cancel(&mut self.lock(), chat_id);
        } else if !self.is_armed(chat_id) {
            self.arm(chat_id);
        }
    }

    /// The person looked at the chat's jobs: a running window starts over.
    pub fn person_active(&self, chat_id: &str) {
        if self.is_armed(chat_id) {
            self.arm(chat_id);
        }
    }

    /// Whether the chat has a window (or an evicted-run check) running.
    pub fn is_armed(&self, chat_id: &str) -> bool {
        self.lock().timers.contains_key(chat_id)
    }

    /// The chat was deleted, or its workspace closed: forget it.
    pub fn clear(&self, chat_id: &str) {
        let mut state = self.lock();
        cancel(&mut state, chat_id);
        state.active_runs.remove(chat_id);
        state.evicted.remove(chat_id);
    }

    /// Aiden is quitting: nothing more is stopped for being quiet.
    pub fn shutdown(&self) {
        let mut state = self.lock();
        state.closed = true;
        for (_, timer) in state.timers.drain() {
            (timer.cancel)();
        }
        state.active_runs.clear();
        state.evicted.clear();
    }

    fn arm(&self, chat_id: &str) {
        // Read before the lock: the jobs registry may call back into this one.
        let stoppable = (self.options.has_stoppable_jobs)(chat_id);
        let mut state = self.lock();
        cancel(&mut state, chat_id);
        if state.closed || state.active_runs.contains_key(chat_id) || !stoppable {
            return;
        }
        state.next_timer += 1;
        let id = state.next_timer;
        let evicted = state.evicted.contains(chat_id);
        let me = self.me.clone();
        let chat = chat_id.to_owned();
        let cancel = (self.options.schedule)(
            if evicted { CHAT_SETTLE_EVICTED_CHECK } else { CHAT_SETTLE_STOP },
            Box::new(move || {
                if let Some(me) = me.upgrade()
                    && me.take_timer(&chat, id)
                {
                    if evicted { me.check_evicted(&chat) } else { me.fire(&chat) }
                }
            }),
        );
        state.timers.insert(chat_id.to_owned(), Timer { id, cancel });
    }

    /// Claims a fired timer; false when it was cancelled or replaced, or the chat is in use.
    fn take_timer(&self, chat_id: &str, id: u64) -> bool {
        let mut state = self.lock();
        if state.timers.get(chat_id).is_none_or(|timer| timer.id != id) {
            return false;
        }
        state.timers.remove(chat_id);
        !state.closed && !state.active_runs.contains_key(chat_id)
    }

    /// An evicted answer may still be running: once the chat is no longer busy, its full quiet
    /// window starts.
    fn check_evicted(&self, chat_id: &str) {
        if !(self.options.is_chat_busy)(chat_id) {
            self.lock().evicted.remove(chat_id);
        }
        self.arm(chat_id);
    }

    fn fire(&self, chat_id: &str) {
        if (self.options.is_chat_busy)(chat_id) {
            // Still in use without an answer showing as running: wait another window.
            self.arm(chat_id);
            return;
        }
        if let Err(error) = (self.options.stop_settled)(chat_id)
            && let Some(log) = &self.options.log
        {
            log("Background jobs could not be stopped after the chat went quiet.", &error);
        }
        // A job whose stop could not be confirmed is still running: try again after another window.
        self.jobs_changed(chat_id);
    }
}

fn cancel(state: &mut State, chat_id: &str) {
    if let Some(timer) = state.timers.remove(chat_id) {
        (timer.cancel)();
    }
}

fn end_run(state: &mut State, chat_id: &str, run_id: &str) {
    if let Some(runs) = state.active_runs.get_mut(chat_id) {
        runs.remove(run_id);
        if runs.is_empty() {
            state.active_runs.remove(chat_id);
        }
    }
}
