//! Bot plan lifecycle callbacks: `main/services/bot-plans/lifecycle.ts`.
//!
//! Lifecycle callbacks stay synchronous so no session queue awaits a plan serial.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::runtime::{PlanError, lock_or_recover};

/// `BotSessionState.kind` (the slice plan lifecycle reads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotSessionKind {
    /// No run.
    Idle,
    /// A run is active.
    Running,
    /// The Bot needs a model chosen.
    NeedsModel,
    /// The model failed.
    ModelError,
    /// The run was paused.
    Paused,
    /// The run was interrupted.
    Interrupted,
}

/// `Pick<BotSessionState, "kind">`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BotSessionState {
    /// State kind.
    pub kind: BotSessionKind,
}

impl BotSessionState {
    /// State with `kind`.
    pub fn new(kind: BotSessionKind) -> Self {
        Self { kind }
    }
}

/// Why a run's active plan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPlanEndReason {
    /// The run stopped.
    Stopped,
    /// The run finished.
    Finished,
}

impl BotPlanEndReason {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Finished => "finished",
        }
    }
}

/// `Pick<BotPlans, "endRuns">`.
pub trait BotPlanRunEndPort: Send + Sync {
    /// End active plans and any waiting card for `bot_id`.
    fn end_runs(&self, bot_id: &str, reason: BotPlanEndReason) -> Result<(), PlanError>;
}

/// Settles a plan request waiting on a card.
pub type LifecycleErrorFn = Arc<dyn Fn(&str, PlanError) + Send + Sync>;

/// `createBotPlanLifecycle` deps.
#[derive(Clone)]
pub struct BotPlanLifecycleDeps {
    /// The plans service.
    pub plans: Arc<dyn BotPlanRunEndPort>,
    /// Error observer.
    pub on_error: Option<LifecycleErrorFn>,
}

/// `createBotPlanLifecycle`.
pub struct BotPlanLifecycle {
    plans: Arc<dyn BotPlanRunEndPort>,
    on_error: Option<LifecycleErrorFn>,
    running: Mutex<HashSet<String>>,
}

impl BotPlanLifecycle {
    /// Build the lifecycle callbacks.
    pub fn new(deps: BotPlanLifecycleDeps) -> Self {
        Self { plans: deps.plans, on_error: deps.on_error, running: Mutex::new(HashSet::new()) }
    }

    fn completed(state: BotSessionState) -> bool {
        matches!(state.kind, BotSessionKind::Idle | BotSessionKind::NeedsModel | BotSessionKind::ModelError)
    }

    fn end(&self, bot_id: &str, reason: BotPlanEndReason) {
        {
            let mut running = lock_or_recover(&self.running);
            running.remove(bot_id);
        }
        if let Err(error) = self.plans.end_runs(bot_id, reason)
            && let Some(on_error) = &self.on_error
        {
            on_error(bot_id, error);
        }
    }

    /// `stateChanged`: an observed running state transitioning to a completed state ends the plan.
    pub fn state_changed(&self, bot_id: &str, state: BotSessionState) {
        if state.kind == BotSessionKind::Running {
            lock_or_recover(&self.running).insert(bot_id.to_owned());
        } else if Self::completed(state) {
            let observed = lock_or_recover(&self.running).contains(bot_id);
            if observed {
                // Before recovery, unopened sessions can look idle or lack a model.
                // Only end an observed run; paused/interrupted states remain recoverable.
                self.end(bot_id, BotPlanEndReason::Finished);
            }
        }
    }

    /// `settled`: projection settlement represents an actual run, unlike an idle read.
    pub fn settled(&self, bot_id: &str, state: BotSessionState) {
        if Self::completed(state) {
            self.end(bot_id, BotPlanEndReason::Finished);
        }
    }

    /// `stopped`: a person or run stopped the Bot.
    pub fn stopped(&self, bot_id: &str) {
        self.end(bot_id, BotPlanEndReason::Stopped);
    }

    /// `forget`: the Bot was deleted; stop observing without ending persisted approvals.
    pub fn forget(&self, bot_id: &str) {
        lock_or_recover(&self.running).remove(bot_id);
    }

    /// `clear`: shutdown; clear observed runs without ending persisted approvals.
    pub fn clear(&self) {
        lock_or_recover(&self.running).clear();
    }
}

/// `createBotPlanLifecycle`.
pub fn create_bot_plan_lifecycle(deps: BotPlanLifecycleDeps) -> BotPlanLifecycle {
    BotPlanLifecycle::new(deps)
}
