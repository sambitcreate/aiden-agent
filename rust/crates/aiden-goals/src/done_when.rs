//! "Done when" checks, the check of a keep-going goal (`main/services/follow-through/done-when.ts`):
//! `/until npm test` sets a goal whose check is that command. The goal loop decides when a check
//! runs; this module runs one check at a time per chat, turns its result into what the next round
//! reads, and moves checks saved by older releases into goals.
//!
//! A check cut off by a quit is never rerun on launch: its goal comes back paused like every other.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_shared::follow_through::{fence_as_data, tail_text};
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::loop_engine::GoalCheckResult;
use crate::types::{
    GOAL_CHECK_MAX_ROUNDS, GOAL_VERSION, GoalCause, GoalRecordV1, GoalSource, GoalStatus, until_goal_objective,
    validate_goal_check,
};

/// `DONE_WHEN_TIMEOUT_MS`.
pub const DONE_WHEN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// `DONE_WHEN_OUTPUT_CHARS`: the end of a check's output the next round reads.
pub const DONE_WHEN_OUTPUT_CHARS: usize = 3_000;

/// `DoneWhenRunResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoneWhenRunResult {
    /// `None` when the command was signalled or its output passed the limit.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub aborted: bool,
    pub output: String,
}

/// Why a check never came to a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRunError {
    /// `CheckInterruptedError`: a process ownership or recovery issue, independent of the command.
    Interrupted(String),
    /// Anything else that went wrong.
    Failed(String),
}

/// A run as the goal reads it: passed or not, one line, and the end of its output fenced as data.
pub fn goal_check_result(command: &str, result: &DoneWhenRunResult) -> GoalCheckResult {
    if result.aborted {
        return GoalCheckResult::Stopped { summary: format!("The check `{command}` was stopped before it finished") };
    }
    let passed = result.exit_code == Some(0) && !result.timed_out;
    let tail = tail_text(result.output.trim_end(), DONE_WHEN_OUTPUT_CHARS);
    let details = if tail.text.trim().is_empty() {
        "The check printed nothing.".to_owned()
    } else {
        fence_as_data(if tail.truncated { "End of the check's output" } else { "The check's output" }, &tail.text)
    };
    let summary = if passed {
        format!("`{command}` passed")
    } else if result.timed_out {
        format!("`{command}` failed (it ran for 10 minutes without finishing)")
    } else {
        let code = result.exit_code.map_or_else(|| "unknown".to_owned(), |code| code.to_string());
        format!("`{command}` failed (exit code {code})")
    };
    GoalCheckResult::Finished { passed, summary, details }
}

/// `GoalCheckInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCheckInput {
    pub chat_id: String,
    pub workspace_id: String,
    pub command: String,
}

/// `GoalCheckRunnerDeps`.
#[async_trait]
pub trait GoalCheckRunnerDeps: Send + Sync {
    /// Runs the command in the workspace folder, ending it when `signal` is cancelled.
    async fn run(&self, input: &GoalCheckInput, signal: CancellationToken) -> Result<DoneWhenRunResult, CheckRunError>;
    /// The chat's check started or ended.
    fn on_change(&self, _chat_id: &str) {}
}

#[derive(Clone)]
struct RunningCheck {
    id: u64,
    chat_id: String,
    workspace_id: String,
    controller: CancellationToken,
    /// Cancelled once the check has ended (a latch).
    settled: CancellationToken,
}

#[derive(Default)]
struct State {
    closed: bool,
    next: u64,
    running: Vec<RunningCheck>,
}

/// Runs goal checks, one per chat at a time. A new check stops the chat's running one first.
/// Workspace changes, a deleted chat and quitting stop running checks; their goals hear `stopped`.
pub struct GoalCheckRunner {
    deps: Arc<dyn GoalCheckRunnerDeps>,
    state: Mutex<State>,
}

impl std::fmt::Debug for GoalCheckRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalCheckRunner").field("running", &self.lock().running.len()).finish_non_exhaustive()
    }
}

/// Forgets a check and wakes whoever waits for it, however its future ends.
struct Ending<'a> {
    runner: &'a GoalCheckRunner,
    check: RunningCheck,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.runner.lock().running.retain(|check| check.id != self.check.id);
        self.check.controller.cancel();
        self.check.settled.cancel();
        self.runner.deps.on_change(&self.check.chat_id);
    }
}

impl GoalCheckRunner {
    /// Nothing runs yet.
    pub fn new(deps: Arc<dyn GoalCheckRunnerDeps>) -> Self {
        Self { deps, state: Mutex::default() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn for_chat(&self, chat_id: &str) -> Option<RunningCheck> {
        self.lock().running.iter().find(|check| check.chat_id == chat_id).cloned()
    }

    /// Chats whose check command is running now (for keep-awake).
    pub fn list(&self) -> Vec<String> {
        self.lock().running.iter().map(|check| check.chat_id.clone()).collect()
    }

    /// Whether the chat's check command is running now.
    pub fn is_running(&self, chat_id: &str) -> bool {
        self.for_chat(chat_id).is_some()
    }

    /// Runs the check, after stopping the chat's running one.
    pub async fn run(&self, input: GoalCheckInput, signal: CancellationToken) -> GoalCheckResult {
        let closing = || GoalCheckResult::Stopped { summary: "Aiden is closing".to_owned() };
        let check = loop {
            let previous = {
                let mut state = self.lock();
                if state.closed {
                    return closing();
                }
                match state.running.iter().find(|check| check.chat_id == input.chat_id) {
                    Some(previous) => previous.clone(),
                    None => {
                        state.next += 1;
                        let check = RunningCheck {
                            id: state.next,
                            chat_id: input.chat_id.clone(),
                            workspace_id: input.workspace_id.clone(),
                            controller: signal.child_token(),
                            settled: CancellationToken::new(),
                        };
                        state.running.push(check.clone());
                        break check;
                    }
                }
            };
            previous.controller.cancel();
            previous.settled.cancelled().await;
        };
        let controller = check.controller.clone();
        let _ending = Ending { runner: self, check };
        self.deps.on_change(&input.chat_id);
        let outcome = self.deps.run(&input, controller.clone()).await;
        let aborted = controller.is_cancelled();
        match outcome {
            Ok(result) => {
                goal_check_result(&input.command, &DoneWhenRunResult { aborted: aborted || result.aborted, ..result })
            }
            Err(CheckRunError::Interrupted(summary)) => GoalCheckResult::Stopped { summary },
            Err(CheckRunError::Failed(_)) if aborted => {
                goal_check_result(&input.command, &DoneWhenRunResult { aborted, ..DoneWhenRunResult::default() })
            }
            Err(CheckRunError::Failed(summary)) => GoalCheckResult::Stopped { summary },
        }
    }

    /// Stops the chat's running check and waits for it.
    pub async fn stop_chat(&self, chat_id: &str) {
        if let Some(check) = self.for_chat(chat_id) {
            check.controller.cancel();
            check.settled.cancelled().await;
        }
    }

    /// Stops every check running in the workspace folder and waits for them.
    pub async fn interrupt_workspace(&self, workspace_id: &str) {
        let checks: Vec<RunningCheck> =
            self.lock().running.iter().filter(|check| check.workspace_id == workspace_id).cloned().collect();
        stop_all(&checks).await;
    }

    /// Refuses new checks and tells the running ones to stop, without waiting.
    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        for check in &state.running {
            check.controller.cancel();
        }
    }

    /// Stops every running check, for quit.
    pub async fn shutdown(&self) {
        self.close();
        let checks = self.lock().running.clone();
        stop_all(&checks).await;
    }
}

async fn stop_all(checks: &[RunningCheck]) {
    for check in checks {
        check.controller.cancel();
    }
    for check in checks {
        check.settled.cancelled().await;
    }
}

/// What [`migrate_done_when_records`] needs from its caller.
pub struct MigrateDoneWhen<'a> {
    pub now: i64,
    pub new_id: &'a mut dyn FnMut() -> String,
    /// Whether the chat can have a goal; `None` when it couldn't be read.
    pub eligible: &'a dyn Fn(&str) -> Option<bool>,
}

/// Checks saved by a release before `/until` became a goal, as goals, and the records to keep. A
/// check still waiting or running becomes a paused goal (nothing restarts by itself after an
/// update), keeping the checks it had used. Finished checks are dropped, as is a check whose chat
/// already has a goal, a command a new `/until` would refuse, and a chat that can't have a goal. A
/// check whose chat couldn't be read is kept as it was, for the next launch to try again.
pub fn migrate_done_when_records(
    records: &[Value],
    goals: &[GoalRecordV1],
    make: &mut MigrateDoneWhen<'_>,
) -> (Vec<GoalRecordV1>, Vec<Value>) {
    let mut taken: HashSet<String> = goals.iter().map(|goal| goal.chat_id.clone()).collect();
    let (mut migrated, mut kept) = (Vec::new(), Vec::new());
    for entry in records {
        let text = |key: &str| entry.get(key).and_then(Value::as_str);
        let (Some(1.0), Some(chat_id), Some(command)) =
            (entry.get("version").and_then(Value::as_f64), text("chatId"), text("command"))
        else {
            continue;
        };
        let running = match text("state") {
            Some("waiting") => false,
            Some("running") => true,
            _ => continue,
        };
        let Some(check) = validate_goal_check(command) else { continue };
        if taken.contains(chat_id) {
            continue;
        }
        match (make.eligible)(chat_id) {
            None => {
                kept.push(entry.clone());
                continue;
            }
            Some(false) => continue,
            Some(true) => {}
        }
        taken.insert(chat_id.to_owned());
        let used = entry.get("checksRun").and_then(safe_integer).unwrap_or(0);
        // A check cut off while running had not used its attempt.
        let used = (if running { used - 1 } else { used }).max(0);
        let set_at = entry.get("setAt").and_then(Value::as_f64).map_or(make.now, |at| at as i64);
        let rounds = u32::try_from(used + 1).unwrap_or(GOAL_CHECK_MAX_ROUNDS).min(GOAL_CHECK_MAX_ROUNDS);
        migrated.push(GoalRecordV1 {
            version: GOAL_VERSION,
            id: (make.new_id)(),
            chat_id: chat_id.to_owned(),
            objective: until_goal_objective(&check.command),
            status: GoalStatus::Paused,
            rounds,
            max_rounds: GOAL_CHECK_MAX_ROUNDS,
            stalls: 0,
            reason: Some("Aiden updated; press Keep going to run the check again".to_owned()),
            cause: Some(GoalCause::Restart),
            source: GoalSource::Until,
            set_at,
            updated_at: make.now,
            revision: 1,
            boot: "migrated".to_owned(),
            check: Some(check),
            last_continue_reason: None,
            unusable_reviews: 0,
            waiting_since: None,
            window_wanted: None,
        });
    }
    (migrated, kept)
}

/// `Number.isSafeInteger`.
fn safe_integer(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0).then_some(number as i64)
}
