//! Pure goal state machine (`main/services/goal/goal-core.ts`).

use crate::types::{
    GOAL_CHECK_MAX_ROUNDS, GOAL_MAX_ROUNDS, GOAL_MAX_STALLS, GOAL_MAX_UNUSABLE_REVIEWS, GOAL_SUBSTANTIAL_TEXT_CHARS,
    GOAL_VERSION, GOAL_WAIT_LIMIT_MS, GoalCause, GoalCheck, GoalRecordV1, GoalSource, GoalStatus,
    validate_goal_objective,
};
use crate::verdict::{GoalVerdict, GoalVerdictKind};

pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalChatInfo {
    pub bot_id: Option<String>,
    pub owner: Option<String>,
    pub workspace_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub ephemeral: Option<bool>,
}

pub fn goal_chat_refusal(chat: Option<&GoalChatInfo>) -> Option<&'static str> {
    let Some(chat) = chat else {
        return Some("This chat no longer exists.");
    };
    if chat.bot_id.as_deref().is_some_and(|s| !s.is_empty()) {
        return Some("Bots can't have a keep-going goal.");
    }
    if chat.owner.is_some() {
        return Some("This chat runs its own way, so it can't have a goal.");
    }
    if chat.ephemeral == Some(true) {
        return Some("Save this Temporary chat or attach it to a workspace first, then give it a goal.");
    }
    if chat.workspace_id.as_deref() == Some(ASSISTANT_WORKSPACE_ID) {
        return Some("The Assistant can't have a keep-going goal.");
    }
    let provider = chat.provider_id.as_deref().filter(|s| !s.is_empty());
    let model = chat.model.as_deref().filter(|s| !s.is_empty());
    let (Some(provider_id), Some(_)) = (provider, model) else {
        return Some("Choose a model for this chat first.");
    };
    if is_acp_harness_provider(provider_id) {
        return Some("Chats with an agent harness can't have a keep-going goal.");
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRef {
    pub id: String,
    pub revision: u64,
}

#[derive(Debug, Clone)]
pub struct CreateGoalInput {
    pub id: String,
    pub chat_id: String,
    pub objective: String,
    pub source: GoalSource,
    pub boot: String,
    pub now: i64,
    pub check: Option<GoalCheck>,
}

pub fn create_goal(input: CreateGoalInput) -> Result<GoalRecordV1, String> {
    let objective = validate_goal_objective(&input.objective)?;
    let max_rounds = if input.check.is_some() { GOAL_CHECK_MAX_ROUNDS } else { GOAL_MAX_ROUNDS };
    Ok(GoalRecordV1 {
        version: GOAL_VERSION,
        id: input.id,
        chat_id: input.chat_id,
        objective,
        status: GoalStatus::Active,
        rounds: 1,
        max_rounds,
        stalls: 0,
        reason: None,
        cause: None,
        source: input.source,
        set_at: input.now,
        updated_at: input.now,
        revision: 1,
        boot: input.boot,
        check: input.check,
        last_continue_reason: None,
        unusable_reviews: 0,
        waiting_since: None,
        window_wanted: None,
    })
}

pub fn goal_cause_text(cause: GoalCause, max_rounds: u32, has_check: bool) -> String {
    match cause {
        GoalCause::Person => "Paused".to_owned(),
        GoalCause::Asked => "You asked to stop".to_owned(),
        GoalCause::Stopped => "You pressed Stop".to_owned(),
        GoalCause::Restart => "Aiden restarted".to_owned(),
        GoalCause::Failed => "The last answer failed".to_owned(),
        GoalCause::RoundLimit => {
            if has_check {
                format!("Check still failing after {max_rounds} checks")
            } else {
                format!("Reached the limit of {max_rounds} rounds")
            }
        }
        GoalCause::Stalled => "Not making progress".to_owned(),
        GoalCause::Reviewer => "Couldn't tell whether the goal is done".to_owned(),
        GoalCause::WaitLimit => "Waited 30 minutes for background work".to_owned(),
        GoalCause::Spending => "Reached this chat's spending limit".to_owned(),
        GoalCause::AccessChanged => "This chat's folder access changed".to_owned(),
        GoalCause::ChatClosed => "The chat was closed".to_owned(),
        GoalCause::Done => "Done".to_owned(),
        GoalCause::Blocked => "Needs you".to_owned(),
        GoalCause::Unanswered => "An approval waited 30 minutes with no answer".to_owned(),
    }
}

fn write_bump(goal: &GoalRecordV1, now: i64) -> GoalRecordV1 {
    let mut next = goal.clone();
    next.updated_at = now;
    next.revision += 1;
    next
}

fn is_window_wanted_cause(cause: GoalCause) -> bool {
    matches!(cause, GoalCause::Blocked | GoalCause::Stalled)
}

fn stop_goal(
    goal: &GoalRecordV1,
    now: i64,
    status: GoalStatus,
    cause: GoalCause,
    reason: Option<String>,
) -> GoalRecordV1 {
    let mut next = write_bump(goal, now);
    next.status = status;
    next.cause = Some(cause);
    next.reason = Some(reason.unwrap_or_else(|| goal_cause_text(cause, goal.max_rounds, goal.check.is_some())));
    next.waiting_since = None;
    if !is_window_wanted_cause(cause) {
        next.window_wanted = None;
    }
    next
}

fn next_round(goal: &GoalRecordV1, now: i64) -> GoalRecordV1 {
    let mut next = write_bump(goal, now);
    next.waiting_since = None;
    next.window_wanted = None;
    next
}

pub fn pause_goal(goal: &GoalRecordV1, now: i64, cause: GoalCause, reason: Option<String>) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active {
        return goal.clone();
    }
    stop_goal(goal, now, GoalStatus::Paused, cause, reason)
}

pub fn goal_prompt_unanswered(goal: &GoalRecordV1, now: i64) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active {
        return goal.clone();
    }
    stop_goal(goal, now, GoalStatus::NeedsYou, GoalCause::Unanswered, None)
}

pub fn resume_goal(goal: &GoalRecordV1, now: i64, boot: &str) -> GoalRecordV1 {
    if goal.status == GoalStatus::Active {
        return goal.clone();
    }
    let mut next = write_bump(goal, now);
    next.status = GoalStatus::Active;
    next.rounds = 1;
    next.stalls = 0;
    next.unusable_reviews = 0;
    next.boot = boot.to_owned();
    next.cause = None;
    next.reason = None;
    next.last_continue_reason = None;
    next.waiting_since = None;
    next.window_wanted = None;
    next
}

pub fn goal_window_wanted(goal: &GoalRecordV1, wanted: bool, now: i64) -> GoalRecordV1 {
    if (goal.window_wanted == Some(true)) == wanted {
        return goal.clone();
    }
    let mut next = write_bump(goal, now);
    next.window_wanted = if wanted { Some(true) } else { None };
    next
}

pub fn goal_notice_round(goal: &GoalRecordV1, now: i64) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active {
        return goal.clone();
    }
    if goal.check.is_some() {
        return next_round(goal, now);
    }
    if goal.rounds >= goal.max_rounds {
        return stop_goal(goal, now, GoalStatus::Paused, GoalCause::RoundLimit, None);
    }
    let mut next = next_round(goal, now);
    next.rounds = goal.rounds + 1;
    next
}

pub fn goal_round_not_started(goal: &GoalRecordV1, rounds: u32, now: i64) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active || goal.rounds == rounds {
        return goal.clone();
    }
    let mut next = write_bump(goal, now);
    next.rounds = rounds;
    next
}

pub fn restore_goal(goal: &GoalRecordV1, now: i64, boot: &str) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active || goal.boot == boot {
        return goal.clone();
    }
    stop_goal(goal, now, GoalStatus::Paused, GoalCause::Restart, None)
}

pub fn compare_and_set_goal<F>(current: Option<&GoalRecordV1>, expected: &GoalRef, update: F) -> Option<GoalRecordV1>
where
    F: FnOnce(&GoalRecordV1) -> GoalRecordV1,
{
    let cur = current?;
    if cur.id != expected.id || cur.revision != expected.revision {
        return None;
    }
    Some(update(cur))
}

#[derive(Debug, Clone)]
pub struct GoalSettleInput<'a> {
    pub now: i64,
    pub boot: &'a str,
    pub stopped: bool,
    pub last_run_failed: bool,
    pub helper_running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalSettleStep {
    Idle,
    Paused { goal: GoalRecordV1 },
    Skip { goal: GoalRecordV1 },
    Review,
    Check { command: String },
}

pub fn goal_after_settle(goal: &GoalRecordV1, input: GoalSettleInput<'_>) -> GoalSettleStep {
    if goal.status != GoalStatus::Active {
        return GoalSettleStep::Idle;
    }
    if goal.boot != input.boot {
        return GoalSettleStep::Paused {
            goal: stop_goal(goal, input.now, GoalStatus::Paused, GoalCause::Restart, None),
        };
    }
    if input.stopped {
        return GoalSettleStep::Paused {
            goal: stop_goal(goal, input.now, GoalStatus::Paused, GoalCause::Stopped, None),
        };
    }
    if input.last_run_failed {
        return GoalSettleStep::Paused {
            goal: stop_goal(goal, input.now, GoalStatus::Paused, GoalCause::Failed, None),
        };
    }
    if goal.rounds > goal.max_rounds {
        return GoalSettleStep::Paused {
            goal: stop_goal(goal, input.now, GoalStatus::Paused, GoalCause::RoundLimit, None),
        };
    }
    if input.helper_running {
        match goal.waiting_since {
            None => {
                let mut next = write_bump(goal, input.now);
                next.waiting_since = Some(input.now);
                return GoalSettleStep::Skip { goal: next };
            }
            Some(since) if input.now - since >= GOAL_WAIT_LIMIT_MS => {
                return GoalSettleStep::Paused {
                    goal: stop_goal(goal, input.now, GoalStatus::Paused, GoalCause::WaitLimit, None),
                };
            }
            Some(_) => return GoalSettleStep::Skip { goal: goal.clone() },
        }
    }
    if let Some(check) = &goal.check {
        GoalSettleStep::Check { command: check.command.clone() }
    } else {
        GoalSettleStep::Review
    }
}

pub fn goal_wait_expired(goal: &GoalRecordV1, now: i64) -> Option<GoalRecordV1> {
    if goal.status != GoalStatus::Active {
        return None;
    }
    let since = goal.waiting_since?;
    if now - since >= GOAL_WAIT_LIMIT_MS {
        Some(stop_goal(goal, now, GoalStatus::Paused, GoalCause::WaitLimit, None))
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GoalRoundActivity {
    pub tool_calls: usize,
    pub new_text_chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalNext {
    Round,
    RetryReview,
    Wait,
    Settled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalStep {
    pub goal: GoalRecordV1,
    pub next: GoalNext,
}

pub fn apply_goal_verdict(
    goal: &GoalRecordV1,
    verdict: Option<&GoalVerdict>,
    round: GoalRoundActivity,
    now: i64,
) -> GoalStep {
    if goal.status != GoalStatus::Active {
        return GoalStep { goal: goal.clone(), next: GoalNext::Settled };
    }
    let Some(verdict) = verdict else {
        let unusable_reviews = goal.unusable_reviews + 1;
        let mut updated = goal.clone();
        updated.unusable_reviews = unusable_reviews;
        if unusable_reviews >= GOAL_MAX_UNUSABLE_REVIEWS {
            return GoalStep {
                goal: stop_goal(&updated, now, GoalStatus::Paused, GoalCause::Reviewer, None),
                next: GoalNext::Settled,
            };
        }
        let mut next = write_bump(goal, now);
        next.unusable_reviews = unusable_reviews;
        return GoalStep { goal: next, next: GoalNext::RetryReview };
    };

    let mut reviewed = goal.clone();
    reviewed.unusable_reviews = 0;

    match verdict.verdict {
        GoalVerdictKind::Done => GoalStep {
            goal: stop_goal(&reviewed, now, GoalStatus::Done, GoalCause::Done, Some(verdict.reason.clone())),
            next: GoalNext::Settled,
        },
        GoalVerdictKind::Blocked => GoalStep {
            goal: stop_goal(&reviewed, now, GoalStatus::NeedsYou, GoalCause::Blocked, Some(verdict.reason.clone())),
            next: GoalNext::Settled,
        },
        GoalVerdictKind::Paused => GoalStep {
            goal: stop_goal(&reviewed, now, GoalStatus::Paused, GoalCause::Asked, Some(verdict.reason.clone())),
            next: GoalNext::Settled,
        },
        GoalVerdictKind::Wait => {
            let waiting_since = goal.waiting_since.unwrap_or(now);
            if now - waiting_since >= GOAL_WAIT_LIMIT_MS {
                return GoalStep {
                    goal: stop_goal(&reviewed, now, GoalStatus::Paused, GoalCause::WaitLimit, None),
                    next: GoalNext::Settled,
                };
            }
            let mut next = write_bump(&reviewed, now);
            next.waiting_since = Some(waiting_since);
            next.reason = Some(verdict.reason.clone());
            GoalStep { goal: next, next: GoalNext::Wait }
        }
        GoalVerdictKind::Continue => continue_goal(&reviewed, &verdict.reason, round, now),
    }
}

fn continue_goal(goal: &GoalRecordV1, reason: &str, round: GoalRoundActivity, now: i64) -> GoalStep {
    let repeated = goal.last_continue_reason.as_deref().is_some_and(|prev| same_reason(prev, reason));
    let quiet = round.tool_calls == 0 && round.new_text_chars < GOAL_SUBSTANTIAL_TEXT_CHARS;
    let stalls = if repeated || quiet { goal.stalls + 1 } else { 0 };
    let mut base = goal.clone();
    base.stalls = stalls;
    base.last_continue_reason = Some(reason.to_owned());
    if stalls >= GOAL_MAX_STALLS {
        return GoalStep {
            goal: stop_goal(&base, now, GoalStatus::Paused, GoalCause::Stalled, None),
            next: GoalNext::Settled,
        };
    }
    if goal.rounds >= goal.max_rounds {
        return GoalStep {
            goal: stop_goal(&base, now, GoalStatus::Paused, GoalCause::RoundLimit, None),
            next: GoalNext::Settled,
        };
    }
    let mut next = next_round(&base, now);
    next.rounds = goal.rounds + 1;
    next.reason = Some(reason.to_owned());
    GoalStep { goal: next, next: GoalNext::Round }
}

pub fn apply_goal_check(goal: &GoalRecordV1, passed: bool, summary: &str, now: i64) -> GoalStep {
    if goal.status != GoalStatus::Active || goal.check.is_none() {
        return GoalStep { goal: goal.clone(), next: GoalNext::Settled };
    }
    if passed {
        return GoalStep {
            goal: stop_goal(goal, now, GoalStatus::Done, GoalCause::Done, Some(summary.to_owned())),
            next: GoalNext::Settled,
        };
    }
    if goal.rounds >= goal.max_rounds {
        return GoalStep {
            goal: stop_goal(goal, now, GoalStatus::Paused, GoalCause::RoundLimit, None),
            next: GoalNext::Settled,
        };
    }
    let mut next = next_round(goal, now);
    next.rounds = goal.rounds + 1;
    next.reason = Some(summary.to_owned());
    GoalStep { goal: next, next: GoalNext::Round }
}

fn same_reason(left: &str, right: &str) -> bool {
    normalize_reason(left) == normalize_reason(right)
}

fn normalize_reason(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_sep = false;
    for ch in value.to_lowercase().chars() {
        if ch.is_whitespace() || matches!(ch, '.' | '!' | ',' | ';' | ':') {
            if !out.is_empty() && !in_sep {
                out.push(' ');
                in_sep = true;
            }
        } else {
            out.push(ch);
            in_sep = false;
        }
    }
    out.trim().to_owned()
}
