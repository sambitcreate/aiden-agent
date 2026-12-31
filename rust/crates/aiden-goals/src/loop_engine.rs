//! Keep-going goal loop (`main/services/goal/goal-loop.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::core::{
    CreateGoalInput, GoalNext, GoalRef, GoalRoundActivity, GoalSettleInput, GoalSettleStep, GoalStep, apply_goal_check,
    apply_goal_verdict, compare_and_set_goal, create_goal, goal_after_settle, goal_notice_round,
    goal_prompt_unanswered, goal_round_not_started, goal_wait_expired, goal_window_wanted, pause_goal, restore_goal,
    resume_goal,
};
use crate::prompts::{GoalText, goal_continuation_note, goal_kickoff_note, goal_reminder_for, goal_round_title};
use crate::reviewer::GoalReviewOutcome;
use crate::round_start::OwedTurnContext;
use crate::round_starter::{GoalRoundMessage, RoundStillCurrent, StartTurnResult, make_goal_notice};
use crate::turn_hooks::GoalRunSettled;
use crate::types::{
    GOAL_SETTLE_DELAY_MS, GOAL_WAIT_LIMIT_MS, GoalCause, GoalCheck, GoalRecordV1, GoalSource, GoalStatus, GoalView,
    goal_round_bucket, goal_view, validate_goal_check,
};
use crate::window_rounds::TimerCancel;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalAnalyticsEvent {
    GoalStarted { source: GoalSource },
    GoalSettled { outcome: &'static str, rounds: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalRoundStart {
    Started,
    Busy,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCheckResult {
    Finished { passed: bool, summary: String, details: String },
    Stopped { summary: String },
}

#[derive(Debug, Clone)]
pub struct SetGoalInput {
    pub objective: String,
    pub source: GoalSource,
    pub check: Option<String>,
}

#[async_trait]
pub trait GoalLoopDeps: Send + Sync {
    fn enabled(&self) -> bool;
    fn boot(&self) -> &str;
    fn now(&self) -> i64;
    fn new_id(&self) -> String;
    async fn delay(&self, ms: u64, signal: CancellationToken) -> Result<(), String>;
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel;
    fn persist(&self, goals: Vec<GoalRecordV1>);
    fn on_change(&self, chat_id: &str, goal: Option<GoalView>);
    async fn eligibility(&self, chat_id: &str) -> Option<String>;
    fn is_chat_busy(&self, chat_id: &str) -> bool;
    fn helper_running(&self, chat_id: &str) -> bool;
    fn jobs_running(&self, chat_id: &str) -> bool;
    async fn round_activity(&self, chat_id: &str) -> Result<GoalRoundActivity, String>;
    async fn fallback_context(&self, chat_id: &str) -> Result<Option<OwedTurnContext>, String>;
    async fn review(
        &self,
        goal: GoalRecordV1,
        allow_wait: bool,
        signal: CancellationToken,
    ) -> Result<GoalReviewOutcome, String>;
    fn supports_check(&self) -> bool {
        false
    }
    async fn run_check(&self, _goal: GoalRecordV1, _signal: CancellationToken) -> Result<GoalCheckResult, String> {
        Err("Goals checked by a command aren't available yet.".to_owned())
    }
    async fn prepare_check(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn start_round(
        &self,
        chat_id: &str,
        context: OwedTurnContext,
        round: GoalRoundMessage,
        is_current: RoundStillCurrent,
    ) -> Result<GoalRoundStart, String>;
    async fn start_notice_round(
        &self,
        chat_id: &str,
        context: OwedTurnContext,
        notice: Option<GoalRoundMessage>,
        is_current: RoundStillCurrent,
    ) -> Result<StartTurnResult, String>;
    async fn wait_for_idle(&self, chat_id: &str, signal: CancellationToken) -> Result<(), String>;
    fn looking_changed(&self) {}
    fn report(&self, event: GoalAnalyticsEvent);
    fn settled(&self, _goal: &GoalRecordV1) {}
    fn log(&self, _message: &str, _error: Option<&str>) {}
}

struct LookEntry {
    id: u64,
    token: CancellationToken,
    goal_ref: GoalRef,
    uncounted: Option<u32>,
}

struct RelookEntry {
    id: u64,
    token: CancellationToken,
}

struct LoopState {
    goals: BTreeMap<String, GoalRecordV1>,
    contexts: BTreeMap<String, OwedTurnContext>,
    kickoffs: BTreeSet<String>,
    looks: BTreeMap<String, LookEntry>,
    relooks: BTreeMap<String, RelookEntry>,
    watchdogs: BTreeMap<String, TimerCancel>,
    next_seq: u64,
    stopped: bool,
}

pub struct GoalLoop {
    deps: Arc<dyn GoalLoopDeps>,
    state: Mutex<LoopState>,
}

impl GoalLoop {
    pub fn new(deps: Arc<dyn GoalLoopDeps>) -> Arc<Self> {
        Arc::new(Self {
            deps,
            state: Mutex::new(LoopState {
                goals: BTreeMap::new(),
                contexts: BTreeMap::new(),
                kickoffs: BTreeSet::new(),
                looks: BTreeMap::new(),
                relooks: BTreeMap::new(),
                watchdogs: BTreeMap::new(),
                next_seq: 1,
                stopped: false,
            }),
        })
    }

    pub fn restore(&self, records: &[GoalRecordV1]) {
        let now = self.deps.now();
        let boot = self.deps.boot().to_owned();
        let to_persist = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut changed = false;
            for record in records {
                let restored = restore_goal(record, now, &boot);
                if restored != *record {
                    changed = true;
                }
                st.goals.insert(restored.chat_id.clone(), restored);
            }
            if changed { Some(st.goals.values().cloned().collect::<Vec<_>>()) } else { None }
        };
        if let Some(goals) = to_persist {
            self.deps.persist(goals);
        }
    }

    pub fn get(&self, chat_id: &str) -> Option<GoalView> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).goals.get(chat_id).map(goal_view)
    }

    pub async fn set(self: &Arc<Self>, chat_id: &str, input: SetGoalInput) -> Result<GoalView, String> {
        if !self.deps.enabled() {
            return Err("Keep-going goals aren't available yet.".to_owned());
        }
        if let Some(refusal) = self.deps.eligibility(chat_id).await {
            return Err(refusal);
        }
        let check: Option<GoalCheck> = if let Some(cmd) = input.check {
            if !self.deps.supports_check() {
                return Err("Goals checked by a command aren't available yet.".to_owned());
            }
            let valid = validate_goal_check(&cmd)
                .ok_or_else(|| "The check must be one command line of up to 1,000 characters.".to_owned())?;
            self.deps.prepare_check(chat_id).await?;
            Some(valid)
        } else {
            None
        };

        let created = create_goal(CreateGoalInput {
            id: self.deps.new_id(),
            chat_id: chat_id.to_owned(),
            objective: input.objective,
            source: input.source,
            boot: self.deps.boot().to_owned(),
            now: self.deps.now(),
            check: check.clone(),
        })?;

        let (previous, had_look, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let previous = st.goals.get(chat_id).cloned();
            let had_look = Self::stop_review_locked(&mut st, chat_id);
            Self::cancel_watchdog_locked(&mut st, chat_id);
            if check.is_none() {
                st.kickoffs.insert(created.id.clone());
            }
            st.goals.insert(chat_id.to_owned(), created.clone());
            let all_goals: Vec<GoalRecordV1> = st.goals.values().cloned().collect();
            (previous, had_look, all_goals)
        };
        if had_look {
            self.deps.looking_changed();
        }
        if let Some(prev) = previous
            && prev.status == GoalStatus::Active
        {
            self.report_settled(&prev, "cleared");
        }
        self.deps.persist(all_goals);
        let view = goal_view(&created);
        self.deps.on_change(chat_id, Some(view.clone()));
        self.deps.report(GoalAnalyticsEvent::GoalStarted { source: input.source });
        if check.is_some() && !self.deps.is_chat_busy(chat_id) {
            self.look(chat_id, false, false);
        }
        Ok(view)
    }

    pub fn kickoff(&self, chat_id: &str) -> Option<String> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let goal = st.goals.get(chat_id)?.clone();
        if goal.status != GoalStatus::Active || !st.kickoffs.remove(&goal.id) {
            return None;
        }
        Some(goal_kickoff_note(GoalText::from(&goal)))
    }

    pub fn reminder(&self, chat_id: &str) -> Option<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        goal_reminder_for(st.goals.get(chat_id))
    }

    pub fn pause(&self, chat_id: &str) -> Option<GoalView> {
        let now = self.deps.now();
        let (paused, changed, had_look, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let goal = st.goals.get(chat_id)?.clone();
            let had_look = Self::stop_review_locked(&mut st, chat_id);
            let paused = pause_goal(&goal, now, GoalCause::Person, None);
            let changed = paused != goal;
            let all_goals = if changed {
                st.goals.insert(chat_id.to_owned(), paused.clone());
                Self::cancel_watchdog_locked(&mut st, chat_id);
                Some(st.goals.values().cloned().collect::<Vec<_>>())
            } else {
                None
            };
            (paused, changed, had_look, all_goals)
        };
        if had_look {
            self.deps.looking_changed();
        }
        if let Some(goals) = all_goals {
            self.deps.persist(goals);
            self.deps.on_change(chat_id, Some(goal_view(&paused)));
        }
        if changed {
            self.report_settled(&paused, "paused");
        }
        Some(goal_view(&paused))
    }

    pub async fn resume(self: &Arc<Self>, chat_id: &str) -> Result<Option<GoalView>, String> {
        if !self.deps.enabled() {
            return Err("Keep-going goals aren't available yet.".to_owned());
        }
        let now = self.deps.now();
        let boot = self.deps.boot().to_owned();
        let (resumed, changed, has_look, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(goal) = st.goals.get(chat_id).cloned() else {
                return Ok(None);
            };
            let resumed = resume_goal(&goal, now, &boot);
            let changed = resumed != goal;
            let all_goals = if changed {
                st.goals.insert(chat_id.to_owned(), resumed.clone());
                Some(st.goals.values().cloned().collect::<Vec<_>>())
            } else {
                None
            };
            let has_look = st.looks.contains_key(chat_id);
            (resumed, changed, has_look, all_goals)
        };
        if !changed {
            return Ok(Some(goal_view(&resumed)));
        }
        if let Some(goals) = all_goals {
            self.deps.persist(goals);
            self.deps.on_change(chat_id, Some(goal_view(&resumed)));
        }
        if !self.deps.is_chat_busy(chat_id) && !has_look {
            let _ = self.start_round_internal(&resumed, None, None, None).await;
        }
        Ok(self.get(chat_id))
    }

    pub fn clear(&self, chat_id: &str) {
        let (removed, had_look, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(goal) = st.goals.remove(chat_id) else {
                return;
            };
            let had_look = Self::stop_review_locked(&mut st, chat_id);
            Self::cancel_watchdog_locked(&mut st, chat_id);
            st.kickoffs.remove(&goal.id);
            let all_goals: Vec<GoalRecordV1> = st.goals.values().cloned().collect();
            (goal, had_look, all_goals)
        };
        if had_look {
            self.deps.looking_changed();
        }
        self.deps.persist(all_goals);
        self.deps.on_change(chat_id, None);
        if removed.status == GoalStatus::Active {
            self.report_settled(&removed, "cleared");
        }
    }

    pub fn run_settled(self: &Arc<Self>, event: GoalRunSettled) {
        let is_stopped = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                return;
            }
            if let Some(ctx) = event.context {
                st.contexts.insert(event.chat_id.clone(), ctx);
            }
            st.stopped
        };
        if is_stopped {
            return;
        }
        self.drop_look(&event.chat_id);
        self.look(&event.chat_id, event.stopped, event.failed);
    }

    pub fn looking(&self) -> Vec<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).looks.keys().cloned().collect()
    }

    pub async fn notice_round(
        self: &Arc<Self>,
        chat_id: &str,
        notice: Option<GoalRoundMessage>,
    ) -> Option<StartTurnResult> {
        let before_id = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                return None;
            }
            let goal = st.goals.get(chat_id)?;
            if goal.status != GoalStatus::Active {
                return None;
            }
            goal.id.clone()
        };

        self.drop_look(chat_id);

        let (expected, cached_ctx) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                return None;
            }
            let fenced = st.goals.get(chat_id)?;
            if fenced.id != before_id || fenced.status != GoalStatus::Active {
                return None;
            }
            (GoalRef { id: fenced.id.clone(), revision: fenced.revision }, st.contexts.get(chat_id).cloned())
        };

        let context = match cached_ctx {
            Some(c) => Some(c),
            None => match self.deps.fallback_context(chat_id).await {
                Ok(c) => c,
                Err(err) => {
                    self.deps.log("A keep-going notice round could not read the chat.", Some(&err));
                    if !self.is_fenced_active(chat_id, &expected) {
                        return None;
                    }
                    self.relook_when_idle(chat_id, false, false);
                    return Some(StartTurnResult::Unavailable {
                        reason: "The round could not start.".to_owned(),
                        message_id: None,
                    });
                }
            },
        };

        let latest = self.get_if_fenced_active(chat_id, &expected)?;
        let Some(context) = context else {
            self.relook_when_idle(chat_id, false, false);
            return Some(StartTurnResult::Unavailable {
                reason: "The chat has no model yet.".to_owned(),
                message_id: None,
            });
        };

        let counted = goal_notice_round(&latest, self.deps.now());
        if counted.status != GoalStatus::Active {
            self.stop_review(chat_id);
            self.settle(counted);
            return None;
        }
        if !self.write_over(&expected, &counted) {
            return None;
        }

        let this_c = Arc::clone(self);
        let chat_c = chat_id.to_owned();
        let counted_id = counted.id.clone();
        let counted_rev = counted.revision;
        let is_current: RoundStillCurrent = Arc::new(move || {
            let st = this_c.state.lock().unwrap_or_else(|e| e.into_inner());
            !st.stopped
                && st
                    .goals
                    .get(&chat_c)
                    .is_some_and(|g| g.id == counted_id && g.revision == counted_rev && g.status == GoalStatus::Active)
        });

        let result = match self.deps.start_notice_round(chat_id, context, notice, is_current).await {
            Ok(r) => r,
            Err(err) => {
                self.deps.log("A keep-going notice round could not start.", Some(&err));
                StartTurnResult::Unavailable { reason: "The round could not start.".to_owned(), message_id: None }
            }
        };

        if !matches!(result, StartTurnResult::Started { .. }) {
            let counted_ref = GoalRef { id: counted.id.clone(), revision: counted.revision };
            let now = self.deps.now();
            let mut matched = false;
            self.change(chat_id, |goal| {
                let restored =
                    compare_and_set_goal(Some(goal), &counted_ref, |g| goal_round_not_started(g, latest.rounds, now));
                matched = restored.is_some();
                restored
            });
            if matched {
                self.relook_when_idle(chat_id, false, false);
            }
        }
        Some(result)
    }

    pub fn prompt_expired(&self, chat_id: &str) {
        let goal = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match st.goals.get(chat_id) {
                Some(g) if g.status == GoalStatus::Active => g.clone(),
                _ => return,
            }
        };
        self.stop_review(chat_id);
        self.settle(goal_prompt_unanswered(&goal, self.deps.now()));
    }

    pub fn window_closed(&self, chat_id: &str) {
        let goal = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match st.goals.get(chat_id) {
                Some(g) if g.status == GoalStatus::Active => g.clone(),
                _ => return,
            }
        };
        self.stop_review(chat_id);
        self.settle(pause_goal(&goal, self.deps.now(), GoalCause::ChatClosed, None));
    }

    pub fn window_wanted(&self, chat_id: &str) {
        let now = self.deps.now();
        self.change(chat_id, |goal| (goal.status == GoalStatus::Active).then(|| goal_window_wanted(goal, true, now)));
    }

    pub fn window_round_started(&self, chat_id: &str) {
        let now = self.deps.now();
        self.change(chat_id, |goal| Some(goal_window_wanted(goal, false, now)));
    }

    pub fn delete_chat(&self, chat_id: &str) {
        let (had_look, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.contexts.remove(chat_id);
            let Some(goal) = st.goals.remove(chat_id) else {
                return;
            };
            let had_look = Self::stop_review_locked(&mut st, chat_id);
            Self::cancel_watchdog_locked(&mut st, chat_id);
            st.kickoffs.remove(&goal.id);
            (had_look, st.goals.values().cloned().collect::<Vec<_>>())
        };
        if had_look {
            self.deps.looking_changed();
        }
        self.deps.persist(all_goals);
    }

    pub fn access_changed(&self, chat_ids: &[String]) {
        for chat_id in chat_ids {
            let goal = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                match st.goals.get(chat_id) {
                    Some(g) if g.status == GoalStatus::Active => g.clone(),
                    _ => continue,
                }
            };
            self.stop_review(chat_id);
            self.settle(pause_goal(&goal, self.deps.now(), GoalCause::AccessChanged, None));
        }
    }

    pub fn move_refusal(&self, chat_id: &str) -> Option<&'static str> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.goals.get(chat_id).is_some_and(|g| g.status == GoalStatus::Active) {
            Some("Pause or clear this chat's goal before changing workspaces.")
        } else {
            None
        }
    }

    pub fn shutdown(&self) {
        let had_looks = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stopped = true;
            let had_looks = !st.looks.is_empty();
            for (_, entry) in std::mem::take(&mut st.looks) {
                entry.token.cancel();
            }
            for (_, entry) in std::mem::take(&mut st.relooks) {
                entry.token.cancel();
            }
            for (_, cancel) in std::mem::take(&mut st.watchdogs) {
                cancel();
            }
            had_looks
        };
        if had_looks {
            self.deps.looking_changed();
        }
    }

    // ── Internal loop ────────────────────────────────────────────────────────

    fn look(self: &Arc<Self>, chat_id: &str, stopped: bool, failed: bool) {
        let (look_id, token) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped || st.looks.contains_key(chat_id) {
                return;
            }
            let (goal_id, goal_rev) = {
                let Some(goal) = st.goals.get(chat_id) else {
                    return;
                };
                if goal.status != GoalStatus::Active {
                    return;
                }
                (goal.id.clone(), goal.revision)
            };
            let look_id = st.next_seq;
            st.next_seq += 1;
            let token = CancellationToken::new();
            let goal_ref = GoalRef { id: goal_id, revision: goal_rev };
            st.looks
                .insert(chat_id.to_owned(), LookEntry { id: look_id, token: token.clone(), goal_ref, uncounted: None });
            (look_id, token)
        };
        self.deps.looking_changed();

        let this = Arc::clone(self);
        let chat_owned = chat_id.to_owned();
        tokio::spawn(async move {
            let result = this.after_settle(&chat_owned, stopped, failed, look_id, token.clone()).await;
            if let Err(err) = result
                && !token.is_cancelled()
            {
                this.deps.log("The keep-going goal could not continue.", Some(&err));
                let look_ref = {
                    let st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.looks.get(&chat_owned).filter(|l| l.id == look_id).map(|l| l.goal_ref.clone())
                };
                if let Some(expected) = look_ref {
                    let now = this.deps.now();
                    let paused = {
                        let st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                        compare_and_set_goal(st.goals.get(&chat_owned), &expected, |cur| {
                            pause_goal(cur, now, GoalCause::Failed, Some("The goal couldn't continue".to_owned()))
                        })
                    };
                    if let Some(g) = paused
                        && g.status != GoalStatus::Active
                    {
                        this.settle(g);
                    }
                }
            }
            let removed = {
                let mut st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.looks.get(&chat_owned).is_some_and(|l| l.id == look_id) {
                    st.looks.remove(&chat_owned);
                    true
                } else {
                    false
                }
            };
            if removed {
                this.deps.looking_changed();
            }
        });
    }

    async fn after_settle(
        self: &Arc<Self>,
        chat_id: &str,
        stopped: bool,
        failed: bool,
        look_id: u64,
        signal: CancellationToken,
    ) -> Result<(), String> {
        if self.deps.delay(GOAL_SETTLE_DELAY_MS, signal.clone()).await.is_err() {
            return Ok(());
        }
        if signal.is_cancelled() {
            return Ok(());
        }
        if self.deps.is_chat_busy(chat_id) {
            self.relook_when_idle(chat_id, stopped, failed);
            return Ok(());
        }
        let goal = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(g) = st.goals.get(chat_id).cloned() else {
                return Ok(());
            };
            if let Some(l) = st.looks.get_mut(chat_id).filter(|l| l.id == look_id) {
                l.goal_ref = GoalRef { id: g.id.clone(), revision: g.revision };
            }
            g
        };

        let step = goal_after_settle(
            &goal,
            GoalSettleInput {
                now: self.deps.now(),
                boot: self.deps.boot(),
                stopped,
                last_run_failed: failed,
                helper_running: self.deps.helper_running(chat_id),
            },
        );
        match step {
            GoalSettleStep::Idle => return Ok(()),
            GoalSettleStep::Paused { goal: paused } => {
                self.settle(paused);
                return Ok(());
            }
            GoalSettleStep::Skip { goal: skipped } => {
                let seen = GoalRef { id: goal.id.clone(), revision: goal.revision };
                if skipped != goal && !self.write_over(&seen, &skipped) {
                    return Ok(());
                }
                self.update_look_ref(chat_id, look_id, &skipped);
                self.arm_watchdog(&skipped);
                return Ok(());
            }
            GoalSettleStep::Review | GoalSettleStep::Check { .. } => {}
        }

        let ref_before = GoalRef { id: goal.id.clone(), revision: goal.revision };
        let activity = self.deps.round_activity(chat_id).await?;
        if signal.is_cancelled() {
            return Ok(());
        }

        let mut next_step: Option<GoalStep> = None;
        let mut reason: Option<String> = None;
        let mut details: Option<String> = None;

        if matches!(step, GoalSettleStep::Check { .. }) {
            let check_result = self.deps.run_check(goal.clone(), signal.clone()).await?;
            if signal.is_cancelled() {
                return Ok(());
            }
            match check_result {
                GoalCheckResult::Stopped { summary } => {
                    next_step = Some(GoalStep {
                        goal: pause_goal(&goal, self.deps.now(), GoalCause::Failed, Some(summary)),
                        next: GoalNext::Settled,
                    });
                }
                GoalCheckResult::Finished { passed, summary, details: d } => {
                    next_step = Some(apply_goal_check(&goal, passed, &summary, self.deps.now()));
                    reason = Some(summary);
                    details = Some(d);
                }
            }
        } else {
            let mut current = goal.clone();
            for _attempt in 0..2 {
                let allow_wait = self.deps.jobs_running(chat_id);
                let outcome = match self.deps.review(current.clone(), allow_wait, signal.clone()).await {
                    Ok(o) => o,
                    Err(err) => {
                        if signal.is_cancelled() {
                            return Ok(());
                        }
                        self.deps.log("The goal review failed.", Some(&err));
                        GoalReviewOutcome::Unusable {
                            why: crate::reviewer::GoalReviewUnusableWhy::Failed,
                            via: crate::reviewer::GoalReviewPath::Isolated,
                        }
                    }
                };
                if matches!(outcome, GoalReviewOutcome::Cancelled) || signal.is_cancelled() {
                    return Ok(());
                }
                if matches!(outcome, GoalReviewOutcome::Refused { .. }) {
                    next_step = Some(GoalStep {
                        goal: pause_goal(&current, self.deps.now(), GoalCause::Spending, None),
                        next: GoalNext::Settled,
                    });
                    break;
                }
                let verdict = match &outcome {
                    GoalReviewOutcome::Verdict { verdict, .. } => Some(verdict),
                    _ => None,
                };
                let applied = apply_goal_verdict(&current, verdict, activity, self.deps.now());
                reason = verdict.map(|v| v.reason.clone());
                let retry = applied.next == GoalNext::RetryReview;
                current = applied.goal.clone();
                next_step = Some(applied);
                if !retry {
                    break;
                }
            }
        }

        let Some(next) = next_step else {
            return Ok(());
        };
        let cas_ok = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            compare_and_set_goal(st.goals.get(chat_id), &ref_before, |_| next.goal.clone()).is_some()
        };
        if !cas_ok {
            return Ok(());
        }
        if next.goal.status != GoalStatus::Active {
            self.settle(next.goal);
            return Ok(());
        }
        if !self.write_over(&ref_before, &next.goal) {
            return Ok(());
        }
        self.update_look_ref(chat_id, look_id, &next.goal);
        if next.next == GoalNext::Wait {
            self.arm_watchdog(&next.goal);
        }
        if next.next == GoalNext::Round {
            self.cancel_watchdog(chat_id);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(l) = st.looks.get_mut(chat_id).filter(|l| l.id == look_id) {
                    l.uncounted = Some(goal.rounds);
                }
            }
            let started = if self.deps.is_chat_busy(chat_id) {
                RoundOutcome::Busy
            } else {
                self.start_round_internal(&next.goal, reason.as_deref(), details.as_deref(), Some(&signal)).await
            };
            match started {
                RoundOutcome::Busy | RoundOutcome::Stale => {
                    self.restore_uncounted_for_look(chat_id, look_id);
                }
                RoundOutcome::Started | RoundOutcome::Unavailable => {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(l) = st.looks.get_mut(chat_id).filter(|l| l.id == look_id) {
                        l.uncounted = None;
                    }
                }
            }
            if started == RoundOutcome::Busy && !signal.is_cancelled() {
                self.relook_when_idle(chat_id, false, false);
            }
        }
        Ok(())
    }

    async fn start_round_internal(
        self: &Arc<Self>,
        goal: &GoalRecordV1,
        reason: Option<&str>,
        details: Option<&str>,
        signal: Option<&CancellationToken>,
    ) -> RoundOutcome {
        let this_c = Arc::clone(self);
        let chat_c = goal.chat_id.clone();
        let goal_id = goal.id.clone();
        let goal_rev = goal.revision;
        let sig_c = signal.cloned();
        let is_current: RoundStillCurrent = Arc::new(move || {
            if sig_c.as_ref().is_some_and(CancellationToken::is_cancelled) {
                return false;
            }
            let st = this_c.state.lock().unwrap_or_else(|e| e.into_inner());
            !st.stopped
                && st
                    .goals
                    .get(&chat_c)
                    .is_some_and(|g| g.id == goal_id && g.revision == goal_rev && g.status == GoalStatus::Active)
        });

        let cached_ctx = { self.state.lock().unwrap_or_else(|e| e.into_inner()).contexts.get(&goal.chat_id).cloned() };
        let context = match cached_ctx {
            Some(c) => Some(c),
            None => match self.deps.fallback_context(&goal.chat_id).await {
                Ok(c) => c,
                Err(err) => {
                    self.deps.log("The next keep-going round could not start.", Some(&err));
                    return self.finish_unavailable_round(goal, &is_current);
                }
            },
        };
        if !is_current() {
            return RoundOutcome::Stale;
        }
        let Some(context) = context else {
            self.settle(pause_goal(
                goal,
                self.deps.now(),
                GoalCause::Failed,
                Some("The next round could not start".to_owned()),
            ));
            return RoundOutcome::Unavailable;
        };

        let round_msg = GoalRoundMessage {
            text: goal_continuation_note(GoalText::from(goal), reason, details),
            notice: make_goal_notice(&goal_round_title(GoalText::from(goal)), reason.unwrap_or(&goal.objective)),
        };
        let started = match self.deps.start_round(&goal.chat_id, context, round_msg, Arc::clone(&is_current)).await {
            Ok(s) => s,
            Err(err) => {
                self.deps.log("The next keep-going round could not start.", Some(&err));
                GoalRoundStart::Unavailable
            }
        };
        match started {
            GoalRoundStart::Started => RoundOutcome::Started,
            GoalRoundStart::Busy => RoundOutcome::Busy,
            GoalRoundStart::Unavailable => self.finish_unavailable_round(goal, &is_current),
        }
    }

    fn finish_unavailable_round(&self, goal: &GoalRecordV1, is_current: &RoundStillCurrent) -> RoundOutcome {
        if !is_current() {
            return RoundOutcome::Stale;
        }
        let latest = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.goals.get(&goal.chat_id).filter(|g| g.id == goal.id && g.revision == goal.revision).cloned()
        };
        if let Some(latest) = latest {
            self.settle(pause_goal(
                &latest,
                self.deps.now(),
                GoalCause::Failed,
                Some("The next round could not start".to_owned()),
            ));
        }
        RoundOutcome::Unavailable
    }

    fn update_look_ref(&self, chat_id: &str, look_id: u64, goal: &GoalRecordV1) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = st.looks.get_mut(chat_id).filter(|l| l.id == look_id) {
            l.goal_ref = GoalRef { id: goal.id.clone(), revision: goal.revision };
        }
    }

    fn restore_uncounted_for_look(&self, chat_id: &str, look_id: u64) {
        let (goal_ref, uncounted) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(l) = st.looks.get_mut(chat_id).filter(|l| l.id == look_id) else {
                return;
            };
            let Some(rounds) = l.uncounted.take() else {
                return;
            };
            (l.goal_ref.clone(), rounds)
        };
        let now = self.deps.now();
        let restored = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cur = st.goals.get(chat_id);
            compare_and_set_goal(cur, &goal_ref, |g| goal_round_not_started(g, uncounted, now))
                .filter(|r| Some(r) != cur)
        };
        if let Some(r) = restored {
            self.write(r.clone());
            self.update_look_ref(chat_id, look_id, &r);
        }
    }

    fn drop_look(&self, chat_id: &str) {
        let (dropped, had_look) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let dropped = st.looks.remove(chat_id);
            if let Some(ref entry) = dropped {
                entry.token.cancel();
            }
            if let Some(relook) = st.relooks.remove(chat_id) {
                relook.token.cancel();
            }
            let had_look = dropped.is_some();
            (dropped, had_look)
        };
        if had_look {
            self.deps.looking_changed();
        }
        if let Some(entry) = dropped
            && let Some(rounds) = entry.uncounted
        {
            let now = self.deps.now();
            let restored = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let cur = st.goals.get(chat_id);
                compare_and_set_goal(cur, &entry.goal_ref, |g| goal_round_not_started(g, rounds, now))
                    .filter(|r| Some(r) != cur)
            };
            if let Some(r) = restored {
                self.write(r);
            }
        }
    }

    fn stop_review(&self, chat_id: &str) {
        let had_look = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Self::stop_review_locked(&mut st, chat_id)
        };
        if had_look {
            self.deps.looking_changed();
        }
    }

    fn stop_review_locked(st: &mut LoopState, chat_id: &str) -> bool {
        let look = st.looks.remove(chat_id);
        if let Some(ref entry) = look {
            entry.token.cancel();
        }
        if let Some(relook) = st.relooks.remove(chat_id) {
            relook.token.cancel();
        }
        look.is_some()
    }

    fn relook_when_idle(self: &Arc<Self>, chat_id: &str, stopped: bool, failed: bool) {
        let (expected, relook_id, token) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped {
                return;
            }
            let Some(goal) = st.goals.get(chat_id) else {
                return;
            };
            if goal.status != GoalStatus::Active {
                return;
            }
            let expected = GoalRef { id: goal.id.clone(), revision: goal.revision };
            if let Some(prev) = st.relooks.remove(chat_id) {
                prev.token.cancel();
            }
            let relook_id = st.next_seq;
            st.next_seq += 1;
            let token = CancellationToken::new();
            st.relooks.insert(chat_id.to_owned(), RelookEntry { id: relook_id, token: token.clone() });
            (expected, relook_id, token)
        };

        let this = Arc::clone(self);
        let chat_owned = chat_id.to_owned();
        tokio::spawn(async move {
            match this.deps.wait_for_idle(&chat_owned, token.clone()).await {
                Ok(()) => {
                    let proceed = {
                        let mut st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                        if token.is_cancelled() || st.relooks.get(&chat_owned).map(|r| r.id) != Some(relook_id) {
                            return;
                        }
                        st.relooks.remove(&chat_owned);
                        !st.stopped
                            && st.goals.get(&chat_owned).is_some_and(|g| {
                                g.id == expected.id && g.revision == expected.revision && g.status == GoalStatus::Active
                            })
                    };
                    if !proceed {
                        return;
                    }
                    if this.deps.is_chat_busy(&chat_owned) {
                        this.relook_when_idle(&chat_owned, stopped, failed);
                    } else {
                        this.look(&chat_owned, stopped, failed);
                    }
                }
                Err(err) => {
                    if !token.is_cancelled() {
                        this.deps.log("The keep-going goal could not wait for the chat to be idle.", Some(&err));
                    }
                }
            }
        });
    }

    fn arm_watchdog(self: &Arc<Self>, goal: &GoalRecordV1) {
        let Some(waiting_since) = goal.waiting_since else {
            return;
        };
        self.cancel_watchdog(&goal.chat_id);
        let remaining = (waiting_since + GOAL_WAIT_LIMIT_MS - self.deps.now()).max(0) as u64;
        let weak = Arc::downgrade(self);
        let chat_id = goal.chat_id.clone();
        let cancel = self.deps.set_timer(
            Box::new(move || {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let expired = {
                    let mut st = this.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.watchdogs.remove(&chat_id);
                    st.goals.get(&chat_id).and_then(|g| goal_wait_expired(g, this.deps.now()))
                };
                if let Some(exp) = expired {
                    this.stop_review(&chat_id);
                    this.settle(exp);
                }
            }),
            remaining,
        );
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.stopped {
            drop(st);
            cancel();
        } else {
            st.watchdogs.insert(goal.chat_id.clone(), cancel);
        }
    }

    fn cancel_watchdog(&self, chat_id: &str) {
        let cancel = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.watchdogs.remove(chat_id)
        };
        if let Some(c) = cancel {
            c();
        }
    }

    fn cancel_watchdog_locked(st: &mut LoopState, chat_id: &str) {
        if let Some(cancel) = st.watchdogs.remove(chat_id) {
            cancel();
        }
    }

    fn settle(&self, goal: GoalRecordV1) {
        self.write(goal.clone());
        self.cancel_watchdog(&goal.chat_id);
        if goal.status == GoalStatus::Active {
            return;
        }
        let outcome = match goal.status {
            GoalStatus::Done => "done",
            GoalStatus::NeedsYou => "needs_you",
            GoalStatus::Paused | GoalStatus::Active => "paused",
        };
        self.report_settled(&goal, outcome);
        self.deps.settled(&goal);
    }

    fn write(&self, goal: GoalRecordV1) {
        self.write_if(goal, |_| true);
    }

    /// Writes `goal` unless somebody, for example a Pause, changed the one it was made from.
    fn write_over(&self, seen: &GoalRef, goal: &GoalRecordV1) -> bool {
        self.write_if(goal.clone(), |now| now.is_some_and(|now| now.id == seen.id && now.revision == seen.revision))
    }

    /// Looks at a goal and writes what it becomes in one step.
    fn change(&self, chat_id: &str, next: impl FnOnce(&GoalRecordV1) -> Option<GoalRecordV1>) {
        let (goal, all_goals) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(before) = st.goals.get(chat_id) else { return };
            let Some(goal) = next(before).filter(|goal| goal != before) else { return };
            (goal.clone(), Self::put_locked(&mut st, goal))
        };
        self.written(goal, all_goals);
    }

    fn write_if(&self, goal: GoalRecordV1, may: impl FnOnce(Option<&GoalRecordV1>) -> bool) -> bool {
        let all_goals = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !may(st.goals.get(&goal.chat_id)) {
                return false;
            }
            Self::put_locked(&mut st, goal.clone())
        };
        self.written(goal, all_goals);
        true
    }

    fn put_locked(st: &mut LoopState, goal: GoalRecordV1) -> Vec<GoalRecordV1> {
        if goal.status != GoalStatus::Active {
            Self::cancel_watchdog_locked(st, &goal.chat_id);
        }
        st.goals.insert(goal.chat_id.clone(), goal);
        st.goals.values().cloned().collect()
    }

    fn written(&self, goal: GoalRecordV1, all_goals: Vec<GoalRecordV1>) {
        self.deps.persist(all_goals);
        self.deps.on_change(&goal.chat_id, Some(goal_view(&goal)));
    }

    fn report_settled(&self, goal: &GoalRecordV1, outcome: &'static str) {
        self.deps.report(GoalAnalyticsEvent::GoalSettled { outcome, rounds: goal_round_bucket(goal.rounds) });
    }

    fn is_fenced_active(&self, chat_id: &str, expected: &GoalRef) -> bool {
        self.get_if_fenced_active(chat_id, expected).is_some()
    }

    fn get_if_fenced_active(&self, chat_id: &str, expected: &GoalRef) -> Option<GoalRecordV1> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.stopped {
            return None;
        }
        let g = st.goals.get(chat_id)?;
        if g.id == expected.id && g.revision == expected.revision && g.status == GoalStatus::Active {
            Some(g.clone())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundOutcome {
    Started,
    Busy,
    Unavailable,
    Stale,
}
