//! `main/services/keep-awake/keep-awake-inputs.ts`: the inputs that hold the computer awake in
//! C1 and C3 of `docs/plans/proactive-aiden-plan.md`. Each is a pure adapter from a service's
//! current state to keep-awake reasons, so it is tested without the host.

use std::sync::Arc;

use crate::controller::{KeepAwakeInput, KeepAwakeReading, KeepAwakeReason, KeepAwakeReasonKind as Kind};

/// A usage-limit wait that ends this soon holds the computer awake.
pub const KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS: i64 = 10 * 60_000;

/// A check-back or Bot wake-up due this soon holds the computer awake, on AC power only.
pub const KEEP_AWAKE_DUE_SOON_WINDOW_MS: i64 = 60 * 60_000;
/// While something is due soon the power source is read again this often, so plugging in or
/// unplugging is noticed on a host that sends no power events (Linux).
pub const KEEP_AWAKE_POWER_RECHECK_MS: i64 = 5 * 60_000;

/// The parts of a host run this input reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeRun {
    /// The owning chat.
    pub chat_id: String,
    /// `host-runs` state spelling (`working`, `needs_approval`, …).
    pub state: String,
}

/// The parts of a usage-limit wait the inputs read (`owner.kind`, `owner.id`).
#[derive(Debug, Clone, PartialEq)]
pub struct KeepAwakeUsageLimitWait {
    /// `chat` or `bot`.
    pub owner_kind: String,
    /// The chat's or Bot's id.
    pub owner_id: String,
    /// When the next try goes (epoch ms).
    pub next_try_at: f64,
}

/// The parts of a background job this input reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeJob {
    /// `job_<8 hex>`.
    pub id: String,
    /// `running`, `exited`, ….
    pub state: String,
    /// Listening ports the job opened.
    pub ports: Vec<u32>,
    /// `command` for a process a `run_command` call left running.
    pub origin: Option<String>,
}

/// The parts of a running goal check this input reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeCheck {
    /// The owning chat.
    pub chat_id: String,
    /// `running`, `waiting`, `passed`, ….
    pub state: String,
}

/// The parts of a pending check-back or Bot wake-up this input reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeDue {
    /// The record's id.
    pub id: String,
    /// When it fires (epoch ms).
    pub fire_at: i64,
}

/// A read-only source of values.
pub type Source<T> = Arc<dyn Fn() -> Vec<T> + Send + Sync>;

/// A chat answering right now. A run waiting for approval or an answer from the person doesn't
/// hold, and neither does one waiting on a usage limit that ends more than 10 minutes from now
/// (the usage-limit input takes over then).
pub struct HostRunKeepAwakeInput {
    runs: Source<KeepAwakeRun>,
    waits: Source<KeepAwakeUsageLimitWait>,
}

impl KeepAwakeInput for HostRunKeepAwakeInput {
    fn read(&self, now: i64) -> KeepAwakeReading {
        let mut far_waits: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        for wait in (self.waits)() {
            if wait.owner_kind != "chat" || wait.next_try_at - now as f64 <= KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS as f64 {
                continue;
            }
            far_waits
                .entry(wait.owner_id.clone())
                .and_modify(|soonest| *soonest = soonest.min(wait.next_try_at))
                .or_insert(wait.next_try_at);
        }
        let mut reasons = Vec::new();
        let mut recheck_at: Option<i64> = None;
        for run in (self.runs)() {
            if run.state != "working" {
                continue;
            }
            if let Some(wait_until) = far_waits.get(&run.chat_id) {
                let due = (*wait_until - KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS as f64) as i64;
                recheck_at = Some(recheck_at.map_or(due, |current| current.min(due)));
                continue;
            }
            reasons.push(KeepAwakeReason::new(Kind::Chat, run.chat_id));
        }
        KeepAwakeReading { reasons, recheck_at }
    }
}

/// A working run holds; a run waiting on an approval or a question doesn't.
pub fn host_run_keep_awake_input(
    runs: Source<KeepAwakeRun>,
    waits: Source<KeepAwakeUsageLimitWait>,
) -> HostRunKeepAwakeInput {
    HostRunKeepAwakeInput { runs, waits }
}

/// A provider usage-limit wait (chat or Bot) that ends within 10 minutes.
pub struct UsageLimitKeepAwakeInput {
    waits: Source<KeepAwakeUsageLimitWait>,
}

impl KeepAwakeInput for UsageLimitKeepAwakeInput {
    fn read(&self, now: i64) -> KeepAwakeReading {
        let mut reasons = Vec::new();
        let mut recheck_at: Option<i64> = None;
        for wait in (self.waits)() {
            let id = format!("{}:{}", wait.owner_kind, wait.owner_id);
            if wait.next_try_at - now as f64 <= KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS as f64 {
                reasons.push(KeepAwakeReason::new(Kind::UsageLimit, id));
            } else {
                let due = (wait.next_try_at - KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS as f64) as i64;
                recheck_at = Some(recheck_at.map_or(due, |current| current.min(due)));
            }
        }
        KeepAwakeReading { reasons, recheck_at }
    }
}

/// A provider usage-limit wait ending within 10 minutes holds.
pub fn usage_limit_keep_awake_input(waits: Source<KeepAwakeUsageLimitWait>) -> UsageLimitKeepAwakeInput {
    UsageLimitKeepAwakeInput { waits }
}

/// A running background job with no listening port: builds and tests hold, servers don't.
/// Processes a `run_command` call left running in the background (`origin: "command"`) are
/// servers and watchers, so they don't hold either.
pub struct BackgroundJobKeepAwakeInput {
    jobs: Source<KeepAwakeJob>,
}

impl KeepAwakeInput for BackgroundJobKeepAwakeInput {
    fn read(&self, _now: i64) -> KeepAwakeReading {
        KeepAwakeReading::reasons(
            (self.jobs)()
                .into_iter()
                .filter(|job| {
                    job.state == "running" && job.origin.as_deref() != Some("command") && job.ports.is_empty()
                })
                .map(|job| KeepAwakeReason::new(Kind::Job, job.id))
                .collect(),
        )
    }
}

/// A build job holds; a server, a finished job and a leftover background process don't.
pub fn background_job_keep_awake_input(jobs: Source<KeepAwakeJob>) -> BackgroundJobKeepAwakeInput {
    BackgroundJobKeepAwakeInput { jobs }
}

/// A goal check (`/until`) whose command is running now.
pub struct DoneWhenKeepAwakeInput {
    checks: Source<KeepAwakeCheck>,
}

impl KeepAwakeInput for DoneWhenKeepAwakeInput {
    fn read(&self, _now: i64) -> KeepAwakeReading {
        KeepAwakeReading::reasons(
            (self.checks)()
                .into_iter()
                .filter(|check| check.state == "running")
                .map(|check| KeepAwakeReason::new(Kind::Check, check.chat_id))
                .collect(),
        )
    }
}

/// A done-when check holds only while its command runs.
pub fn done_when_keep_awake_input(checks: Source<KeepAwakeCheck>) -> DoneWhenKeepAwakeInput {
    DoneWhenKeepAwakeInput { checks }
}

/// A keep-going goal the loop is checking between rounds: its review (a model call that can take
/// minutes), its command check, or its next round starting. Without it the computer could
/// idle-sleep after one round's grace.
pub struct GoalLookKeepAwakeInput {
    looking: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
}

impl KeepAwakeInput for GoalLookKeepAwakeInput {
    fn read(&self, _now: i64) -> KeepAwakeReading {
        KeepAwakeReading::reasons(
            (self.looking)().into_iter().map(|chat_id| KeepAwakeReason::new(Kind::Goal, chat_id)).collect(),
        )
    }
}

/// A goal the loop is checking between rounds holds.
pub fn goal_look_keep_awake_input(looking: Arc<dyn Fn() -> Vec<String> + Send + Sync>) -> GoalLookKeepAwakeInput {
    GoalLookKeepAwakeInput { looking }
}

/// A pending check-back or Bot wake-up due within the hour, so the computer is still awake when it
/// fires. Only on AC power: on battery nothing holds in advance. One that is already more than
/// the window overdue no longer holds, so a stuck record can't keep the computer awake for good.
/// Recurring schedules, triggers and watches never hold in advance.
pub struct DueSoonKeepAwakeInput {
    check_backs: Source<KeepAwakeDue>,
    wake_ups: Source<KeepAwakeDue>,
    on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl KeepAwakeInput for DueSoonKeepAwakeInput {
    fn read(&self, now: i64) -> KeepAwakeReading {
        let mut reasons = Vec::new();
        let mut recheck_times: Vec<i64> = Vec::new();
        let due: [(&str, Vec<KeepAwakeDue>); 2] =
            [("check-back", (self.check_backs)()), ("wake-up", (self.wake_ups)())];
        for (kind, items) in due {
            let kind = if kind == "check-back" { Kind::CheckBack } else { Kind::WakeUp };
            for item in items {
                let until = item.fire_at - now;
                if until > KEEP_AWAKE_DUE_SOON_WINDOW_MS {
                    recheck_times.push(item.fire_at - KEEP_AWAKE_DUE_SOON_WINDOW_MS);
                } else if until > -KEEP_AWAKE_DUE_SOON_WINDOW_MS {
                    reasons.push(KeepAwakeReason::new(kind, item.id));
                    recheck_times.push(item.fire_at + KEEP_AWAKE_DUE_SOON_WINDOW_MS);
                }
            }
        }
        if !reasons.is_empty() {
            recheck_times.push(now + KEEP_AWAKE_POWER_RECHECK_MS);
        }
        let recheck_at = recheck_times.into_iter().min();
        let reasons = if !reasons.is_empty() && (self.on_battery)() { Vec::new() } else { reasons };
        KeepAwakeReading { reasons, recheck_at }
    }
}

/// A check-back or Bot wake-up due within the hour holds on AC power.
pub fn due_soon_keep_awake_input(
    check_backs: Source<KeepAwakeDue>,
    wake_ups: Source<KeepAwakeDue>,
    on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
) -> DueSoonKeepAwakeInput {
    DueSoonKeepAwakeInput { check_backs, wake_ups, on_battery }
}
