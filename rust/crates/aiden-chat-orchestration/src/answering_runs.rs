//! When each chat was answering (`main/services/follow-through/answering-runs.ts`), so a pull
//! request comment the viewer posted while the chat's own answer ran is read as the agent's echo
//! rather than new work from the person.
//!
//! A running answer counts from its start, with no end yet. Its end closes a window kept for two
//! days. The host run registry is bounded and evicts its oldest run, even a live one, when it is
//! full; an evicted run never reports its end. Its answer may still be running and posting
//! comments, so it keeps counting until the chat is no longer busy (checked every minute), and
//! only then closes at that moment.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use crate::host_runs::HostRunSummary;

const SLACK_MS: f64 = 60_000.0;
const KEEP_MS: f64 = 2.0 * 24.0 * 60.0 * 60_000.0;
const MAX_WINDOWS_PER_CHAT: usize = 50;
const MAX_ENDED_RUNS: usize = 500;
/// `EVICTED_ANSWER_CHECK_MS`: how often a chat whose running answer was evicted checks whether it
/// is still busy.
pub const EVICTED_ANSWER_CHECK: Duration = Duration::from_secs(60);

/// Cancels a timer ([`Schedule`]). Safe to call after it fired.
pub type CancelTimer = Box<dyn FnOnce() + Send>;
/// Runs a callback after a delay (`setTimeout`), off the caller's thread.
pub type Schedule = Arc<dyn Fn(Duration, Box<dyn FnOnce() + Send>) -> CancelTimer + Send + Sync>;
/// Whether the chat is still in use, with or without a run the registry knows.
pub type IsChatBusy = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct Running {
    chat_id: String,
    start: f64,
}

#[derive(Default)]
struct State {
    /// Answers still running (or evicted and not yet idle), by run id.
    running: HashMap<String, Running>,
    windows: HashMap<String, Vec<(f64, f64)>>,
    ended: HashSet<String>,
    ended_order: VecDeque<String>,
    evicted_checks: HashMap<String, CancelTimer>,
}

/// `AnsweringRuns`.
pub struct AnsweringRuns {
    me: Weak<Self>,
    is_chat_busy: IsChatBusy,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    schedule: Schedule,
    state: Mutex<State>,
}

impl std::fmt::Debug for AnsweringRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnsweringRuns").field("running", &self.lock().running.len()).finish_non_exhaustive()
    }
}

impl AnsweringRuns {
    /// An empty record reading epoch milliseconds from `now`.
    pub fn new(is_chat_busy: IsChatBusy, now: Arc<dyn Fn() -> f64 + Send + Sync>, schedule: Schedule) -> Arc<Self> {
        Arc::new_cyclic(|me| Self { me: me.clone(), is_chat_busy, now, schedule, state: Mutex::default() })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A change from the host run registry (`hostRunChanged`).
    pub fn host_run_changed(&self, run: &HostRunSummary, removed: bool) {
        let terminal = run.state.is_terminal();
        if removed {
            if !terminal {
                self.evicted(&run.chat_id, &run.run_id);
            }
            return;
        }
        let mut state = self.lock();
        if !terminal {
            state
                .running
                .entry(run.run_id.clone())
                .or_insert_with(|| Running { chat_id: run.chat_id.clone(), start: run.started_at });
            return;
        }
        if state.ended.contains(&run.run_id) {
            return;
        }
        let start = state.running.get(&run.run_id).map_or(run.started_at, |running| running.start);
        self.close(&mut state, &run.chat_id, &run.run_id, start, run.updated_at);
    }

    /// Whether the chat was answering at `at` (epoch ms), within a minute's slack.
    pub fn was_answering(&self, chat_id: &str, at: f64) -> bool {
        let state = self.lock();
        state.running.values().any(|run| run.chat_id == chat_id && at >= run.start - SLACK_MS)
            || state.windows.get(chat_id).is_some_and(|windows| {
                windows.iter().any(|(start, end)| at >= start - SLACK_MS && at <= end + SLACK_MS)
            })
    }

    /// The chat was deleted: forget it.
    pub fn delete_chat(&self, chat_id: &str) {
        let mut state = self.lock();
        state.windows.remove(chat_id);
        let runs: Vec<String> =
            state.running.iter().filter(|(_, run)| run.chat_id == chat_id).map(|(id, _)| id.clone()).collect();
        for run_id in runs {
            forget(&mut state, &run_id);
        }
    }

    /// Aiden is quitting: no more checks run.
    pub fn shutdown(&self) {
        let mut state = self.lock();
        let runs: Vec<String> = state.evicted_checks.keys().cloned().collect();
        for run_id in runs {
            forget(&mut state, &run_id);
        }
    }

    fn evicted(&self, chat_id: &str, run_id: &str) {
        let mut state = self.lock();
        if state.ended.contains(run_id) || state.evicted_checks.contains_key(run_id) {
            return;
        }
        let now = (self.now)();
        state.running.entry(run_id.to_owned()).or_insert_with(|| Running { chat_id: chat_id.to_owned(), start: now });
        self.schedule_check(&mut state, run_id);
    }

    fn schedule_check(&self, state: &mut State, run_id: &str) {
        let me = self.me.clone();
        let id = run_id.to_owned();
        let cancel = (self.schedule)(
            EVICTED_ANSWER_CHECK,
            Box::new(move || {
                if let Some(me) = me.upgrade() {
                    me.check_evicted(&id);
                }
            }),
        );
        state.evicted_checks.insert(run_id.to_owned(), cancel);
    }

    fn check_evicted(&self, run_id: &str) {
        let Some(chat_id) = ({
            let mut state = self.lock();
            // A cancelled check that had already started finds its entry gone.
            if state.evicted_checks.remove(run_id).is_none() {
                return;
            }
            state.running.get(run_id).map(|run| run.chat_id.clone())
        }) else {
            return;
        };
        let busy = (self.is_chat_busy)(&chat_id);
        let mut state = self.lock();
        let Some(start) = state.running.get(run_id).map(|run| run.start) else { return };
        if busy {
            self.schedule_check(&mut state, run_id);
        } else {
            let now = (self.now)();
            self.close(&mut state, &chat_id, run_id, start, now);
        }
    }

    fn close(&self, state: &mut State, chat_id: &str, run_id: &str, start: f64, end: f64) {
        forget(state, run_id);
        if state.ended.insert(run_id.to_owned()) {
            state.ended_order.push_back(run_id.to_owned());
        }
        if state.ended.len() > MAX_ENDED_RUNS
            && let Some(oldest) = state.ended_order.pop_front()
        {
            state.ended.remove(&oldest);
        }
        let cutoff = (self.now)() - KEEP_MS;
        let windows = state.windows.entry(chat_id.to_owned()).or_default();
        windows.retain(|(_, end)| *end > cutoff);
        windows.push((start, end));
        let over = windows.len().saturating_sub(MAX_WINDOWS_PER_CHAT);
        windows.drain(..over);
    }
}

fn forget(state: &mut State, run_id: &str) {
    state.running.remove(run_id);
    if let Some(cancel) = state.evicted_checks.remove(run_id) {
        cancel();
    }
}
