//! The supervisors of one app's replies and the grants they mint from. They belong to the app's
//! [`DesktopSubagentRuntime`](super::super::DesktopSubagentRuntime): chat, generation and run ids
//! say nothing about which app they come from, and an address is given out again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_subagent_tools::abort::CancellationReasonExt;
use aiden_subagents::foreground_persistence::ForegroundSubagentPersistenceV2;
use aiden_subagents::supervisor::SubagentSupervisor;
use tokio_util::sync::CancellationToken;

use super::OWNER_STOP_REASON;

/// Supervisors are per parent generation (tree/launch budgets); keep the most recent ones.
const MAX_LIVE: usize = 32;

/// One value per generation of a chat, the last used one at the end.
struct PerGeneration<T> {
    entries: Mutex<Vec<(String, String, Arc<T>)>>,
}

impl<T> Default for PerGeneration<T> {
    fn default() -> Self {
        Self { entries: Mutex::default() }
    }
}

impl<T> PerGeneration<T> {
    fn lock(&self) -> MutexGuard<'_, Vec<(String, String, Arc<T>)>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, chat_id: &str, generation_id: &str) -> Option<Arc<T>> {
        let mut entries = self.lock();
        let at = entries.iter().position(|(chat, run, _)| chat == chat_id && run == generation_id)?;
        let entry = entries.remove(at);
        let found = Arc::clone(&entry.2);
        entries.push(entry);
        Some(found)
    }

    /// Keeps `value`, and lets go of the one unused for longest when there are too many. One that
    /// something still works with stays: its reply would go on without its grants.
    fn keep(&self, chat_id: &str, generation_id: &str, value: &Arc<T>) {
        let mut entries = self.lock();
        entries.push((chat_id.to_owned(), generation_id.to_owned(), Arc::clone(value)));
        if entries.len() > MAX_LIVE
            && let Some(unused) = entries.iter().position(|(_, _, value)| Arc::strong_count(value) == 1)
        {
            entries.remove(unused);
        }
    }
}

/// What one app keeps for the replies that started helpers.
#[derive(Default)]
pub(crate) struct LiveSupervisors {
    supervisors: PerGeneration<SubagentSupervisor>,
    grants: PerGeneration<ForegroundSubagentPersistenceV2>,
    /// Run id -> the supervisor's live run signal, so an owner Stop can abort it with its reason.
    run_signals: Mutex<HashMap<String, CancellationToken>>,
    /// Two calls of one reply share its supervisor, so only one of them may make it.
    making: Mutex<Closed>,
}

/// The app let go of its supervisors; one made later is not kept, because it holds the app.
#[derive(Default)]
struct Closed(bool);

impl LiveSupervisors {
    /// The supervisor of this generation, made with `make` for its first helper.
    pub(crate) fn supervisor_or(
        &self,
        chat_id: &str,
        generation_id: &str,
        make: impl FnOnce() -> Arc<SubagentSupervisor>,
    ) -> Arc<SubagentSupervisor> {
        let closed = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = self.supervisors.get(chat_id, generation_id) {
            return found;
        }
        let made = make();
        if !closed.0 {
            self.supervisors.keep(chat_id, generation_id, &made);
        }
        made
    }

    /// The grants of this generation, once its supervisor exists.
    pub(crate) fn grants(&self, chat_id: &str, generation_id: &str) -> Option<Arc<ForegroundSubagentPersistenceV2>> {
        self.grants.get(chat_id, generation_id)
    }

    pub(crate) fn keep_grants(
        &self,
        chat_id: &str,
        generation_id: &str,
        grants: &Arc<ForegroundSubagentPersistenceV2>,
    ) {
        self.grants.keep(chat_id, generation_id, grants);
    }

    /// The supervisor of the run `generation_id`, if that run has started any helper.
    pub(crate) fn of_generation(&self, generation_id: &str) -> Option<Arc<SubagentSupervisor>> {
        self.supervisors.lock().iter().find(|(_, run, _)| run == generation_id).map(|(_, _, found)| Arc::clone(found))
    }

    /// The supervisors of `chat_id`, the last used one at the end.
    pub(crate) fn of_chat(&self, chat_id: &str) -> Vec<Arc<SubagentSupervisor>> {
        let entries = self.supervisors.lock();
        entries.iter().filter(|(chat, _, _)| chat == chat_id).map(|(_, _, found)| Arc::clone(found)).collect()
    }

    pub(crate) fn run_started(&self, run_id: &str, signal: CancellationToken) {
        self.run_signals.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.to_owned(), signal);
    }

    pub(crate) fn run_ended(&self, run_id: &str) {
        self.run_signals.lock().unwrap_or_else(PoisonError::into_inner).remove(run_id);
    }

    /// Stops the supervised live run `run_id`. `false` when no supervisor here has it.
    pub(crate) async fn stop_run(self: Arc<Self>, run_id: String) -> bool {
        if let Some(signal) = self.run_signals.lock().unwrap_or_else(PoisonError::into_inner).get(&run_id).cloned() {
            signal.cancel_with_reason(OWNER_STOP_REASON);
        }
        let all: Vec<_> = self.supervisors.lock().iter().map(|(_, _, found)| Arc::clone(found)).collect();
        for supervisor in all {
            if supervisor.stop_run(&run_id).await {
                return true;
            }
        }
        false
    }

    /// Quit: lets go of the supervisors and their run records, which hold the app's services.
    pub(crate) fn release(&self) {
        self.making.lock().unwrap_or_else(PoisonError::into_inner).0 = true;
        // Dropped after the locks: a supervisor may be the last to hold what it lets go of.
        let supervisors = std::mem::take(&mut *self.supervisors.lock());
        let grants = std::mem::take(&mut *self.grants.lock());
        drop((supervisors, grants));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_in_use_outlasts_newer_ones_and_the_oldest_unused_one_goes() {
        let kept = PerGeneration::<u32>::default();
        let in_use = Arc::new(0);
        kept.keep("chat", "gen-0", &in_use);
        for n in 1..=40 {
            kept.keep("chat", &format!("gen-{n}"), &Arc::new(n));
            // `gen-1` is asked for again and again, so it is never the one unused for longest.
            assert_eq!(kept.get("chat", "gen-1").as_deref(), Some(&1));
        }
        assert_eq!(kept.lock().len(), MAX_LIVE);
        assert!(kept.get("chat", "gen-0").is_some(), "its reply still works with it");
        assert!(kept.get("chat", "gen-2").is_none());
        assert!(kept.get("chat", "gen-40").is_some());
        assert!(kept.get("another chat", "gen-40").is_none());
    }
}
