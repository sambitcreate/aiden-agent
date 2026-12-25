//! The watchdog's side of one child run: committed edits, mid-run reviews and the paused deadline.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::{SubagentChildSession, SubagentChildTelemetrySink};

/// `watchdogFailure` of `runSubagentChild`.
#[derive(Clone)]
pub(super) struct ChildWatchdogFailure {
    pub(super) status: crate::wire::SubagentWatchdogStatus,
    pub(super) reason: String,
    pub(super) blockers: Vec<String>,
}

/// The runner-side watchdog state of one child run (TS `committedMutatingToolCalls`,
/// `recentToolEvents`, `lastWatchdogStatus`, `watchdogFailure`, paused deadline).
#[derive(Default)]
pub(super) struct ChildWatchdogState {
    pub(super) committed: u32,
    pub(super) recent_tool_events: std::collections::VecDeque<(String, Value)>,
    pub(super) last_status: Option<crate::wire::SubagentWatchdogStatus>,
    pub(super) failure: Option<ChildWatchdogFailure>,
    /// Real milliseconds the deadline was paused for (mid-run reviews and supervisor
    /// questions), capped at `MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS` (TS `totalDeadlinePausedMs`).
    pub(super) paused_ms: u64,
    pub(super) pause_active: bool,
    /// TS `deadlinePauseDepth` / `deadlinePausedAt`.
    pub(super) pause_depth: u32,
    pub(super) paused_at: Option<i64>,
}

impl ChildWatchdogState {
    /// TS `pauseDeadline()`: the first pause stops the deadline clock.
    pub(super) fn pause_deadline(&mut self, now: i64) {
        if self.pause_depth == 0 {
            self.paused_at = Some(now);
            self.pause_active = true;
        }
        self.pause_depth += 1;
    }

    /// TS `resumeDeadline()`: the last resume extends the deadline by the paused time, within
    /// the run's remaining pause allowance.
    pub(super) fn resume_deadline(&mut self, now: i64) {
        if self.pause_depth == 0 {
            return;
        }
        self.pause_depth -= 1;
        if self.pause_depth == 0 {
            if let Some(at) = self.paused_at.take()
                && now > at
            {
                let cap = u64::try_from(crate::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS).unwrap_or(0);
                let allowance = cap.saturating_sub(self.paused_ms);
                let paused = u64::try_from(now - at).unwrap_or(0);
                self.paused_ms += paused.min(allowance);
            }
            self.pause_active = false;
        }
    }
}

pub(super) type SharedWatchdogState = Arc<std::sync::Mutex<ChildWatchdogState>>;

/// TS `recordCommittedMutation(toolName, args)`.
#[derive(Clone)]
pub(super) struct ChildWatchdogRecorder {
    pub(super) hook: Option<Arc<dyn crate::acceptance::SubagentChildWatchdogHook>>,
    pub(super) state: SharedWatchdogState,
    pub(super) changed_files: Arc<std::sync::Mutex<Vec<String>>>,
    pub(super) recent_work: Arc<std::sync::Mutex<Vec<String>>>,
    pub(super) signal: Option<tokio_util::sync::CancellationToken>,
    pub(super) session: Arc<std::sync::Mutex<Option<Arc<dyn SubagentChildSession>>>>,
    pub(super) cancel_called: Arc<AtomicBool>,
    pub(super) telemetry: Option<Arc<dyn SubagentChildTelemetrySink>>,
    /// The session's injected wall clock (`input.now_ms`), which also drives the deadline.
    pub(super) now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl ChildWatchdogRecorder {
    pub(super) async fn record(&self, tool_name: &str, args: &Value) {
        use crate::acceptance::{SubagentChildWatchdogAction as A, SubagentChildWatchdogMidRunInput};
        let lock = || self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let committed = {
            let mut st = lock();
            st.committed += 1;
            st.recent_tool_events.push_back((tool_name.to_owned(), args.clone()));
            if st.recent_tool_events.len() > 12 {
                st.recent_tool_events.pop_front();
            }
            st.committed
        };
        let Some(hook) = self.hook.as_ref() else { return };
        hook.note_committed_mutation(committed);
        let every = hook.mid_run_every_tool_calls();
        if !hook.mid_run_cadence()
            || lock().failure.is_some()
            || self.signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
            || every == 0
            || committed % every != 0
        {
            return;
        }
        // `pauseDeadline()` .. `resumeDeadline()` around the review.
        lock().pause_deadline((self.now_ms)());
        let input = SubagentChildWatchdogMidRunInput {
            changed_files: self.changed_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
            recent_work: self.recent_work.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
            recent_tool_events: lock().recent_tool_events.iter().cloned().collect(),
            committed_mutating_tool_calls: committed,
            signal: self.signal.clone(),
        };
        let outcome = hook.review_mid_run(input).await;
        let session = self.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut st = lock();
        st.resume_deadline((self.now_ms)());
        if st.failure.is_some() {
            return;
        }
        if let Some(status) = outcome.watchdog_status {
            st.last_status = Some(status);
            if let Some(t) = self.telemetry.as_ref() {
                t.watchdog_status(status);
            }
        }
        let aborted = self.signal.as_ref().is_some_and(tokio_util::sync::CancellationToken::is_cancelled);
        match outcome.action {
            A::Steer if !aborted => {
                if let (Some(guidance), Some(child)) = (outcome.steer_guidance, session) {
                    drop(st);
                    child.steer(guidance);
                }
            }
            A::HaltStalemate => {
                let reason = outcome.warning.unwrap_or_else(|| {
                    "Subagent watchdog reached 2 consecutive blockers and halted steering.".to_owned()
                });
                st.failure = Some(ChildWatchdogFailure {
                    status: crate::wire::SubagentWatchdogStatus::Blocked,
                    reason,
                    blockers: outcome.blockers,
                });
                drop(st);
                self.cancel_child(session);
            }
            A::UnavailableFail => {
                let reason =
                    outcome.warning.unwrap_or_else(|| "Subagent watchdog is unavailable (fail-closed).".to_owned());
                st.failure = Some(ChildWatchdogFailure {
                    status: crate::wire::SubagentWatchdogStatus::Unavailable,
                    reason,
                    blockers: Vec::new(),
                });
                drop(st);
                self.cancel_child(session);
            }
            _ => {}
        }
    }

    /// `input.transcript?.cancelling(); child?.cancel(new Error(reason))`.
    fn cancel_child(&self, session: Option<Arc<dyn SubagentChildSession>>) {
        if !self.cancel_called.swap(true, Ordering::AcqRel)
            && let Some(child) = session
        {
            child.cancel();
        }
    }
}
