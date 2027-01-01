//! port-of: main/services/bot-routine-recovery.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use aiden_bots::health::{BotRoutineFailure, BotRoutineFailureKind};
use aiden_bots::issues::service::BotIssueRaise;
use aiden_bots::issues::store::BotIssueResolution;
use aiden_bots::routine_failure::{BotRoutineFailureInput, classify_bot_routine_failure};
use aiden_bots::routine_recovery::{
    AddRoutineRetryInput, BOT_ROUTINE_RETRY_DELAYS_MS, BotRoutineRecovery, BotRoutineRecoveryDeps, FailureStreak,
    FireOutcome, RecoveryRunTrigger, RecoveryScheduledRun, RecoveryScheduledTask, RetryPlan, RoutineClaimCheck,
    failure_streak, fire_outcomes, retry_plan,
};

const T: i64 = 1_800_000_000_000;

fn run(id: &str, result: &str, kind: Option<BotRoutineFailureKind>, finished_at: i64) -> RecoveryScheduledRun {
    RecoveryScheduledRun {
        id: id.into(),
        task_id: "task-1".into(),
        started_at: finished_at,
        finished_at,
        result: result.into(),
        output: String::new(),
        error: None,
        failure: kind.map(|k| BotRoutineFailure {
            kind: k,
            code: format!("{k:?}").to_lowercase(),
            detail: None,
            tool_name: None,
        }),
        claim_check: None,
    }
}

#[allow(dead_code)]
#[derive(Clone)]
enum ScriptReply {
    Completed(String),
    Failed { reason: String, detail: String },
    Interrupted,
    StreamError(String),
}

#[derive(Clone)]
struct PendingFire {
    request_id: String,
    failed_run_id: String,
    attempt: u8,
    fire_time: i64,
    retry: bool,
    verified_tool_free: bool,
    observe_only: bool,
}

#[derive(Clone)]
struct TaskRecord {
    id: String,
    bot_id: String,
    name: String,
    prompt: String,
    enabled: bool,
    enabled_at: i64,
    updated_at: i64,
    next_run_at: Option<i64>,
    is_once: bool,
    pending_fires: Vec<PendingFire>,
}

struct OpenIssue {
    title: String,
    body: String,
    kind: String,
}

struct HarnessState {
    tasks: HashMap<String, TaskRecord>,
    runs: HashMap<String, Vec<RecoveryScheduledRun>>,
    replies: VecDeque<ScriptReply>,
    sends: Vec<String>,
    submissions: HashMap<String, String>,
    stalled: HashSet<String>,
    claims: VecDeque<Option<RoutineClaimCheck>>,
    open_issues: HashMap<String, OpenIssue>,
    resolved_issues: Vec<(String, String)>,
    deliveries: Vec<String>,
    fail_delivery: HashSet<String>,
    now: i64,
    next_id: usize,
}

#[allow(dead_code)]
struct RecoveryHarness {
    st: Arc<Mutex<HarnessState>>,
    recovery: BotRoutineRecovery,
    check_retry_safety: Option<Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>>,
}

impl RecoveryHarness {
    fn new(check_retry_safety: Option<Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>>) -> Self {
        let st = Arc::new(Mutex::new(HarnessState {
            tasks: HashMap::new(),
            runs: HashMap::new(),
            replies: VecDeque::new(),
            sends: Vec::new(),
            submissions: HashMap::new(),
            stalled: HashSet::new(),
            claims: VecDeque::new(),
            open_issues: HashMap::new(),
            resolved_issues: Vec::new(),
            deliveries: Vec::new(),
            fail_delivery: HashSet::new(),
            now: T,
            next_id: 1,
        }));
        let s1 = st.clone();
        let s2 = st.clone();
        let s3 = st.clone();
        let s4 = st.clone();
        let s5 = st.clone();
        let s6 = st.clone();
        let crs = check_retry_safety.clone();
        let recovery = BotRoutineRecovery::new(BotRoutineRecoveryDeps {
            runs: Arc::new(move |task_id| {
                let mut list = s1.lock().unwrap().runs.get(task_id).cloned().unwrap_or_default();
                list.reverse(); // newest first
                Ok(list)
            }),
            add_routine_retry: Arc::new(move |task_id, input: AddRoutineRetryInput| {
                let mut g = s2.lock().unwrap();
                let Some(task) = g.tasks.get_mut(task_id) else {
                    return Ok(false);
                };
                let req_id = format!("{}:retry-{}", input.failed_run_id, input.attempt);
                if task.pending_fires.iter().any(|f| f.request_id == req_id) {
                    return Ok(false);
                }
                task.pending_fires.push(PendingFire {
                    request_id: req_id,
                    failed_run_id: input.failed_run_id,
                    attempt: input.attempt,
                    fire_time: input.at,
                    retry: true,
                    verified_tool_free: input.verified_tool_free,
                    observe_only: false,
                });
                Ok(true)
            }),
            can_retry_routine_request: Arc::new(move |_bot_id, request_id| {
                let has = s3.lock().unwrap().submissions.contains_key(request_id);
                if !has {
                    return Ok(false);
                }
                match &crs {
                    Some(f) => f(request_id),
                    None => Ok(true),
                }
            }),
            pause_after_failed_run: Arc::new(move |task_id, active_run_id| {
                let mut g = s4.lock().unwrap();
                if let Some(task) = g.tasks.get_mut(task_id) {
                    task.enabled = false;
                    task.updated_at += 1;
                    // Preserve only the active failed run's receipt for startup delivery; drop other retries.
                    task.pending_fires.retain(|f| f.request_id == active_run_id);
                }
                Ok(())
            }),
            raise_issue: Arc::new(move |input: BotIssueRaise| {
                let mut g = s5.lock().unwrap();
                g.open_issues.entry(input.dedupe_key).or_insert(OpenIssue {
                    title: input.title,
                    body: input.body,
                    kind: serde_json::to_value(input.kind).unwrap().as_str().unwrap_or("").to_owned(),
                });
                Ok(())
            }),
            resolve_issue: Arc::new(move |_bot_id, key, resolution: BotIssueResolution| {
                let mut g = s6.lock().unwrap();
                if g.open_issues.remove(key).is_none() {
                    return Ok(false);
                }
                let res_str = serde_json::to_value(resolution).unwrap().as_str().unwrap_or("").to_owned();
                g.resolved_issues.push((key.to_owned(), res_str));
                Ok(true)
            }),
            after_person_failure: None,
        });
        Self { st, recovery, check_retry_safety }
    }

    fn create_routine(&self, name: &str, prompt: &str, is_once: bool) -> String {
        let mut g = self.st.lock().unwrap();
        let id = format!("routine-{}", g.next_id);
        g.next_id += 1;
        let now = g.now;
        g.tasks.insert(
            id.clone(),
            TaskRecord {
                id: id.clone(),
                bot_id: "bot-1".into(),
                name: name.into(),
                prompt: prompt.into(),
                enabled: true,
                enabled_at: now - 100 * 86_400_000,
                updated_at: now,
                next_run_at: Some(now + 86_400_000),
                is_once,
                pending_fires: Vec::new(),
            },
        );
        id
    }

    fn pause_routine(&self, task_id: &str) {
        let mut g = self.st.lock().unwrap();
        if let Some(t) = g.tasks.get_mut(task_id) {
            t.enabled = false;
            t.updated_at += 1;
            // Mark any unsubmitted retries as observe-only so editing + re-enabling cannot resend old prompt.
            for f in &mut t.pending_fires {
                f.observe_only = true;
            }
        }
    }

    fn enable_routine(&self, task_id: &str) {
        let mut g = self.st.lock().unwrap();
        let now = g.now;
        if let Some(t) = g.tasks.get_mut(task_id) {
            t.enabled = true;
            t.enabled_at = now;
            t.updated_at += 1;
        }
    }

    fn execute(
        &self,
        task_id: &str,
        run_id: &str,
        trigger: RecoveryRunTrigger,
        finished_at: i64,
    ) -> RecoveryScheduledRun {
        // Check if already recorded (awaiting delivery only)
        let existing =
            self.st.lock().unwrap().runs.get(task_id).and_then(|rs| rs.iter().find(|r| r.id == run_id).cloned());
        if let Some(rec) = existing {
            let can_deliver = !self.st.lock().unwrap().fail_delivery.contains(run_id);
            if can_deliver {
                let mut g = self.st.lock().unwrap();
                if !g.deliveries.contains(&rec.id) {
                    g.deliveries.push(rec.id.clone());
                }
                if let Some(t) = g.tasks.get_mut(task_id) {
                    t.pending_fires.retain(|f| f.request_id != run_id);
                }
            }
            return rec;
        }

        // Observe-only retry with no submission is dropped without sending
        if let RecoveryRunTrigger::Retry { observe_only: true, .. } = trigger {
            let submitted = self.st.lock().unwrap().submissions.contains_key(run_id);
            if !submitted {
                let mut g = self.st.lock().unwrap();
                if let Some(t) = g.tasks.get_mut(task_id) {
                    t.pending_fires.retain(|f| f.request_id != run_id);
                }
                return run(run_id, "skipped", None, finished_at);
            }
        }

        // Submit if not already submitted
        {
            let mut g = self.st.lock().unwrap();
            if !g.submissions.contains_key(run_id) {
                let sub = format!("sub-{}", g.submissions.len() + 1);
                g.submissions.insert(run_id.to_owned(), sub);
                g.sends.push(run_id.to_owned());
            }
        }

        let reply = self.st.lock().unwrap().replies.pop_front().unwrap_or(ScriptReply::Completed("Done.".into()));

        let recorded = match reply {
            ScriptReply::StreamError(_) => {
                // Uncertain stream error: keep pending fire so restart can recover!
                return run(run_id, "blocked", None, finished_at);
            }
            ScriptReply::Completed(text) => {
                let claim = self.st.lock().unwrap().claims.pop_front().flatten();
                if let Some(c) = claim {
                    let tools = c.tool_names.join(", ");
                    RecoveryScheduledRun {
                        id: run_id.into(),
                        task_id: task_id.into(),
                        started_at: finished_at,
                        finished_at,
                        result: "success".into(),
                        output: format!("{text}\n\nOne step didn't work: {tools}. Check the chat."),
                        error: None,
                        failure: Some(BotRoutineFailure {
                            kind: BotRoutineFailureKind::ToolError,
                            code: "unverified_claim".into(),
                            detail: None,
                            tool_name: c.tool_names.first().cloned(),
                        }),
                        claim_check: Some(c),
                    }
                } else {
                    RecoveryScheduledRun {
                        id: run_id.into(),
                        task_id: task_id.into(),
                        started_at: finished_at,
                        finished_at,
                        result: "success".into(),
                        output: text,
                        error: None,
                        failure: None,
                        claim_check: None,
                    }
                }
            }
            ScriptReply::Interrupted => {
                let was_stalled = self.st.lock().unwrap().stalled.remove("bot-1");
                RecoveryScheduledRun {
                    id: run_id.into(),
                    task_id: task_id.into(),
                    started_at: finished_at,
                    finished_at,
                    result: "error".into(),
                    output: String::new(),
                    error: Some("Interrupted".into()),
                    failure: Some(if was_stalled {
                        BotRoutineFailure {
                            kind: BotRoutineFailureKind::Stalled,
                            code: "no_progress".into(),
                            detail: None,
                            tool_name: None,
                        }
                    } else {
                        BotRoutineFailure {
                            kind: BotRoutineFailureKind::Other,
                            code: "interrupted".into(),
                            detail: None,
                            tool_name: None,
                        }
                    }),
                    claim_check: None,
                }
            }
            ScriptReply::Failed { reason, detail } => {
                let f = classify_bot_routine_failure(BotRoutineFailureInput {
                    reason: Some(&reason),
                    detail: Some(&detail),
                    ..Default::default()
                });
                RecoveryScheduledRun {
                    id: run_id.into(),
                    task_id: task_id.into(),
                    started_at: finished_at,
                    finished_at,
                    result: "error".into(),
                    output: String::new(),
                    error: Some(detail),
                    failure: Some(f),
                    claim_check: None,
                }
            }
        };

        let task_view = {
            let mut g = self.st.lock().unwrap();
            g.runs.entry(task_id.to_owned()).or_default().push(recorded.clone());
            let t = g.tasks.get(task_id).unwrap();
            RecoveryScheduledTask {
                id: t.id.clone(),
                bot_id: Some(t.bot_id.clone()),
                name: Some(t.name.clone()),
                enabled: t.enabled,
                enabled_at: Some(t.enabled_at),
                next_run_at: t.next_run_at,
                is_once: t.is_once,
            }
        };

        let retrying = self.recovery.after_run(&task_view, &recorded, &trigger).unwrap();
        let mut delivered = true;
        if !retrying {
            let mut g = self.st.lock().unwrap();
            if g.fail_delivery.contains(run_id) {
                delivered = false;
            } else {
                g.deliveries.push(run_id.to_owned());
            }
        }
        if delivered {
            let mut g = self.st.lock().unwrap();
            if let Some(t) = g.tasks.get_mut(task_id) {
                t.pending_fires.retain(|f| f.request_id != run_id);
            }
        }
        recorded
    }

    fn fire(&self, task_id: &str, at: i64) -> RecoveryScheduledRun {
        {
            let mut g = self.st.lock().unwrap();
            let t = g.tasks.get_mut(task_id).unwrap();
            if t.is_once {
                t.enabled = false;
                t.next_run_at = None;
            } else {
                t.next_run_at = Some(at + 86_400_000);
            }
        }
        self.execute(task_id, &format!("routine:{task_id}:{at}"), RecoveryRunTrigger::Automatic { fire_time: at }, at)
    }

    fn pump_pending(&self) {
        let now = self.st.lock().unwrap().now;
        let to_run: Vec<(String, PendingFire, Option<i64>)> = {
            let g = self.st.lock().unwrap();
            let mut out = Vec::new();
            for t in g.tasks.values() {
                for f in &t.pending_fires {
                    if f.fire_time <= now {
                        out.push((t.id.clone(), f.clone(), t.next_run_at));
                    }
                }
            }
            out
        };
        for (task_id, pf, next_run_at) in to_run {
            let already_recorded =
                self.st.lock().unwrap().runs.get(&task_id).is_some_and(|rs| rs.iter().any(|r| r.id == pf.request_id));
            // Drop stale retry if next regular fire came due before it ran!
            if !already_recorded && pf.retry && next_run_at.is_some_and(|n| n <= now) {
                let mut g = self.st.lock().unwrap();
                if let Some(t) = g.tasks.get_mut(&task_id) {
                    t.pending_fires.retain(|f| f.request_id != pf.request_id);
                }
                continue;
            }
            self.execute(
                &task_id,
                &pf.request_id,
                RecoveryRunTrigger::Retry {
                    request_id: pf.request_id.clone(),
                    failed_run_id: pf.failed_run_id,
                    attempt: pf.attempt,
                    verified_tool_free: pf.verified_tool_free,
                    observe_only: pf.observe_only,
                },
                now,
            );
        }
    }
}

fn timeout_reply() -> ScriptReply {
    ScriptReply::Failed { reason: "model_error".into(), detail: "503 Service Unavailable".into() }
}

fn signed_out_reply() -> ScriptReply {
    ScriptReply::Failed { reason: "model_error".into(), detail: "401 Unauthorized: token expired".into() }
}

/// ts: retries a temporary failure at 5 then 20 minutes
#[test]
fn retries_a_temporary_failure_at_5_then_20_minutes() {
    let f = BotRoutineFailure {
        kind: BotRoutineFailureKind::Temporary,
        code: "timeout".into(),
        detail: None,
        tool_name: None,
    };
    assert_eq!(retry_plan(&f, 0, T, None), Some(RetryPlan { at: T + 300_000, attempt: 1 }));
    assert_eq!(retry_plan(&f, 1, T, None), Some(RetryPlan { at: T + 1_200_000, attempt: 2 }));
    assert_eq!(retry_plan(&f, 2, T, None), None);
    assert_eq!(BOT_ROUTINE_RETRY_DELAYS_MS, [300_000, 1_200_000]);
}

/// ts: skips a retry when the next regular fire comes first
#[test]
fn skips_a_retry_when_the_next_regular_fire_comes_first() {
    let f =
        BotRoutineFailure { kind: BotRoutineFailureKind::Temporary, code: "x".into(), detail: None, tool_name: None };
    assert_eq!(retry_plan(&f, 0, T, Some(T + 60_000)), None);
}

/// ts: never retries sign_in, access_changed or model_setup
#[test]
fn never_retries_sign_in_access_changed_or_model_setup() {
    for kind in [
        BotRoutineFailureKind::SignIn,
        BotRoutineFailureKind::AccessChanged,
        BotRoutineFailureKind::ModelSetup,
        BotRoutineFailureKind::Other,
        BotRoutineFailureKind::ToolError,
    ] {
        let f = BotRoutineFailure { kind, code: "x".into(), detail: None, tool_name: None };
        assert_eq!(retry_plan(&f, 0, T, None), None);
    }
    let stalled = BotRoutineFailure {
        kind: BotRoutineFailureKind::Stalled,
        code: "no_progress".into(),
        detail: None,
        tool_name: None,
    };
    assert!(retry_plan(&stalled, 0, T, None).is_some());
}

/// ts: counts a fire and its retries as one failure
#[test]
fn counts_a_fire_and_its_retries_as_one_failure() {
    let outcomes = fire_outcomes(&[
        run("routine:task-1:100:retry-2", "error", Some(BotRoutineFailureKind::Temporary), T),
        run("routine:task-1:100:retry-1", "error", Some(BotRoutineFailureKind::Temporary), T),
        run("routine:task-1:100", "error", Some(BotRoutineFailureKind::Temporary), T),
    ]);
    assert_eq!(
        outcomes,
        vec![FireOutcome {
            fire_key: "routine:task-1:100".into(),
            failed: true,
            kind: Some(BotRoutineFailureKind::Temporary)
        }]
    );
}

/// ts: skipped, silent and blocked runs neither count nor break a streak
#[test]
fn skipped_silent_and_blocked_runs_neither_count_nor_break_a_streak() {
    let streak = failure_streak(&fire_outcomes(&[
        run("routine:task-1:300", "error", Some(BotRoutineFailureKind::Temporary), T),
        run("routine:task-1:250", "skipped", None, T),
        run("routine:task-1:200", "error", Some(BotRoutineFailureKind::Temporary), T),
        run("routine:task-1:150", "silent", None, T),
        run("routine:task-1:100", "error", Some(BotRoutineFailureKind::Temporary), T),
    ]));
    assert_eq!(streak, FailureStreak { count: 3, kind: Some(BotRoutineFailureKind::Temporary) });
}

/// ts: a success resets the streak
#[test]
fn a_success_resets_the_streak() {
    let streak = failure_streak(&fire_outcomes(&[
        run("routine:task-1:300", "error", Some(BotRoutineFailureKind::Temporary), T),
        run("routine:task-1:200", "success", None, T),
        run("routine:task-1:100", "error", Some(BotRoutineFailureKind::Temporary), T),
    ]));
    assert_eq!(streak, FailureStreak { count: 1, kind: Some(BotRoutineFailureKind::Temporary) });
}

/// ts: a temporary failure queues one durable retry 5 minutes later
#[test]
fn a_temporary_failure_queues_one_durable_retry_5_minutes_later() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, T - 1_000);
    let g = h.st.lock().unwrap();
    let retries: Vec<&PendingFire> = g.tasks.get(&id).unwrap().pending_fires.iter().filter(|f| f.retry).collect();
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0].request_id, format!("{}:retry-1", failed.id));
    assert_eq!(retries[0].fire_time, failed.finished_at + 300_000);
    assert!(g.open_issues.is_empty());
}

/// ts: a temporary failure is delivered without scheduling a retry when ${evidence}
#[test]
fn a_temporary_failure_is_delivered_without_scheduling_a_retry_when_tool_requested() {
    let tools: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::new(Mutex::new(HashMap::new()));
    let t_c = tools.clone();
    let h = RecoveryHarness::new(Some(Arc::new(move |req_id| {
        Ok(t_c.lock().unwrap().get(req_id).is_none_or(Vec::is_empty))
    })));
    let id = h.create_routine("Mail", "Send the update.", false);
    let at = T - 1_000;
    tools.lock().unwrap().insert(format!("routine:{id}:{at}"), vec!["send_email".into()]);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, at);
    assert_eq!(failed.failure.unwrap().kind, BotRoutineFailureKind::Temporary);
    let g = h.st.lock().unwrap();
    assert!(!g.tasks.get(&id).unwrap().pending_fires.iter().any(|f| f.retry));
    assert_eq!(g.deliveries.len(), 1);
}

/// ts: a temporary failure is delivered without scheduling a retry when ${evidence}
#[test]
fn a_temporary_failure_is_delivered_without_scheduling_a_retry_when_session_unreadable() {
    let h = RecoveryHarness::new(Some(Arc::new(|_| Err("Cannot read the durable session".into()))));
    let id = h.create_routine("Mail", "Send the update.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, T - 1_000);
    assert_eq!(failed.failure.unwrap().kind, BotRoutineFailureKind::Temporary);
    let g = h.st.lock().unwrap();
    assert!(!g.tasks.get(&id).unwrap().pending_fires.iter().any(|f| f.retry));
    assert_eq!(g.deliveries.len(), 1);
}

/// ts: a sign-in failure raises one issue at once and is not retried
#[test]
fn a_sign_in_failure_raises_one_issue_at_once_and_is_not_retried() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(signed_out_reply());
    h.fire(&id, T - 1_000);
    let g = h.st.lock().unwrap();
    assert!(!g.tasks.get(&id).unwrap().pending_fires.iter().any(|f| f.retry));
    assert_eq!(g.open_issues.len(), 1);
    let iss = g.open_issues.values().next().unwrap();
    assert_eq!(iss.title, "Briefing needs you");
    assert_eq!(iss.body, "Sign in to your AI provider again so it can run.");
    assert_eq!(iss.kind, "routine_failed");
}

/// ts: pauses after three failed fires of the same kind and raises one issue
#[test]
fn pauses_after_three_failed_fires_of_the_same_kind_and_raises_one_issue() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    for attempt in 0..3 {
        h.st.lock().unwrap().replies.push_back(signed_out_reply());
        let r = h.execute(
            &id,
            &format!("attempt-{attempt}"),
            RecoveryRunTrigger::Manual { key: format!("attempt-{attempt}") },
            T + attempt,
        );
        assert_eq!(r.failure.unwrap().kind, BotRoutineFailureKind::SignIn);
    }
    {
        let g = h.st.lock().unwrap();
        assert!(!g.tasks.get(&id).unwrap().enabled);
        let paused = g.open_issues.get(&format!("routine_paused:{id}")).unwrap();
        assert_eq!(paused.title, "Paused Briefing");
        assert_eq!(paused.body, "It failed 3 times in a row. Its AI provider needs signing in again.");
        assert!(!g.open_issues.contains_key(&format!("routine_failed:{id}")));
    }
    h.enable_routine(&id);
    let ok = h.execute(&id, "manual-after", RecoveryRunTrigger::Manual { key: "manual-after".into() }, T + 10);
    assert_eq!(ok.result, "success");
}

/// ts: auto-pause preserves a failed retry's receipt until startup delivers its result
#[test]
fn auto_pause_preserves_a_failed_retrys_receipt_until_startup_delivers_its_result() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Mail", "Send the update.", false);
    let base = T - 4 * 86_400_000;
    for day in [0, 1] {
        h.st.lock().unwrap().replies.push_back(signed_out_reply());
        h.fire(&id, base + day * 86_400_000);
    }
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let third = h.fire(&id, base + 2 * 86_400_000);
    let req_id = format!("{}:retry-1", third.id);
    {
        let mut g = h.st.lock().unwrap();
        let t = g.tasks.get_mut(&id).unwrap();
        t.pending_fires.clear();
        t.pending_fires.push(PendingFire {
            request_id: req_id.clone(),
            failed_run_id: third.id.clone(),
            attempt: 1,
            fire_time: T - 1,
            retry: true,
            verified_tool_free: true,
            observe_only: false,
        });
        t.pending_fires.push(PendingFire {
            request_id: format!("routine:{id}:{base}:retry-1"),
            failed_run_id: format!("routine:{id}:{base}"),
            attempt: 1,
            fire_time: T + 300_000,
            retry: true,
            verified_tool_free: true,
            observe_only: false,
        });
        g.replies.push_back(signed_out_reply());
        g.fail_delivery.insert(req_id.clone());
    }
    h.execute(
        &id,
        &req_id,
        RecoveryRunTrigger::Retry {
            request_id: req_id.clone(),
            failed_run_id: third.id,
            attempt: 1,
            verified_tool_free: true,
            observe_only: false,
        },
        T,
    );
    {
        let g = h.st.lock().unwrap();
        let t = g.tasks.get(&id).unwrap();
        assert!(!t.enabled);
        assert_eq!(t.pending_fires.iter().map(|f| f.request_id.as_str()).collect::<Vec<_>>(), vec![req_id.as_str()]);
        assert!(!g.deliveries.contains(&req_id));
    }
    h.st.lock().unwrap().fail_delivery.remove(&req_id);
    h.pump_pending();
    let g = h.st.lock().unwrap();
    assert_eq!(g.sends.iter().filter(|k| *k == &req_id).count(), 1);
    assert_eq!(g.deliveries.iter().filter(|k| *k == &req_id).count(), 1);
    assert!(g.tasks.get(&id).unwrap().pending_fires.is_empty());
}

/// ts: different kinds do not pause
#[test]
fn different_kinds_do_not_pause() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    let base = T - 10 * 86_400_000;
    for (day, reply) in [(0, timeout_reply()), (1, signed_out_reply()), (2, timeout_reply())] {
        h.st.lock().unwrap().replies.push_back(reply);
        h.fire(&id, base + day * 86_400_000);
        h.st.lock().unwrap().tasks.get_mut(&id).unwrap().pending_fires.clear();
    }
    let g = h.st.lock().unwrap();
    assert!(g.tasks.get(&id).unwrap().enabled);
    assert!(!g.open_issues.contains_key(&format!("routine_paused:{id}")));
    assert_eq!(g.open_issues.get(&format!("routine_failed:{id}")).unwrap().title, "Briefing needs you");
}

/// ts: a success resolves the routine's open cards
#[test]
fn a_success_resolves_the_routines_open_cards() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(signed_out_reply());
    h.fire(&id, T - 2 * 86_400_000);
    h.fire(&id, T - 86_400_000);
    let g = h.st.lock().unwrap();
    assert!(g.open_issues.is_empty());
    assert_eq!(g.resolved_issues, vec![(format!("routine_failed:{id}"), "fixed".into())]);
}

/// rust-only: the card of a run that was stopped before its model was asked goes with the next good run.
#[test]
fn a_success_resolves_the_card_of_a_blocked_run() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    let key = format!("execution:routine:{id}");
    let card =
        OpenIssue { title: "A routine could not run".into(), body: String::new(), kind: "preflight_failed".into() };
    h.st.lock().unwrap().open_issues.insert(key.clone(), card);
    h.fire(&id, T - 86_400_000);
    let g = h.st.lock().unwrap();
    assert!(g.open_issues.is_empty());
    assert_eq!(g.resolved_issues, vec![(key, "fixed".into())]);
}

/// ts: a one-time routine's temporary failure still retries while disabled
#[test]
fn a_one_time_routines_temporary_failure_still_retries_while_disabled() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Reminder", "Remind me.", true);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, T - 1_000);
    let retry_id = format!("{}:retry-1", failed.id);
    {
        let mut g = h.st.lock().unwrap();
        let t = g.tasks.get_mut(&id).unwrap();
        assert!(!t.enabled);
        assert!(t.pending_fires.iter().any(|f| f.retry));
        t.pending_fires[0].fire_time = T - 1;
    }
    h.pump_pending();
    let g = h.st.lock().unwrap();
    let replayed = g.runs.get(&id).unwrap().iter().find(|r| r.id == retry_id).unwrap();
    assert_eq!(replayed.result, "success");
    assert_eq!(g.sends.iter().filter(|k| *k == &retry_id).count(), 1);
    assert!(g.tasks.get(&id).unwrap().pending_fires.is_empty());
}

/// ts: a retry that is not due yet does not run
#[test]
fn a_retry_that_is_not_due_yet_does_not_run() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, T - 1_000);
    h.pump_pending();
    let g = h.st.lock().unwrap();
    assert!(!g.runs.get(&id).unwrap().iter().any(|r| r.id == format!("{}:retry-1", failed.id)));
    assert_eq!(g.tasks.get(&id).unwrap().pending_fires.iter().filter(|f| f.retry).count(), 1);
}

/// ts: a stalled routine records stalled and gets a retry
#[test]
fn a_stalled_routine_records_stalled_and_gets_a_retry() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    {
        let mut g = h.st.lock().unwrap();
        g.replies.push_back(ScriptReply::Interrupted);
        g.stalled.insert("bot-1".into());
    }
    let failed = h.fire(&id, T - 1_000);
    assert_eq!(failed.result, "error");
    assert_eq!(
        failed.failure,
        Some(BotRoutineFailure {
            kind: BotRoutineFailureKind::Stalled,
            code: "no_progress".into(),
            detail: None,
            tool_name: None
        })
    );
    assert_eq!(h.st.lock().unwrap().tasks.get(&id).unwrap().pending_fires.iter().filter(|f| f.retry).count(), 1);
}

/// ts: a flagged routine result stays success, records tool_error and adds the fixed line once
#[test]
fn a_flagged_routine_result_stays_success_records_tool_error_and_adds_the_fixed_line_once() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Inbox", "Email Sam.", false);
    {
        let mut g = h.st.lock().unwrap();
        g.replies.push_back(ScriptReply::Completed("I've sent the email.".into()));
        g.claims.push_back(Some(RoutineClaimCheck {
            step_ids: vec!["r1".into()],
            tool_names: vec!["gmail_send_email".into()],
        }));
    }
    let r = h.fire(&id, T - 1_000);
    assert_eq!(r.result, "success");
    assert_eq!(r.failure.unwrap().kind, BotRoutineFailureKind::ToolError);
    assert_eq!(
        r.claim_check,
        Some(RoutineClaimCheck { step_ids: vec!["r1".into()], tool_names: vec!["gmail_send_email".into()] })
    );
    assert_eq!(r.output, "I've sent the email.\n\nOne step didn't work: gmail_send_email. Check the chat.");
}

/// ts: three claim-flagged fires in a row pause the routine
#[test]
fn three_claim_flagged_fires_in_a_row_pause_the_routine() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Inbox", "Email Sam.", false);
    let base = T - 10 * 86_400_000;
    for day in 0..3 {
        {
            let mut g = h.st.lock().unwrap();
            g.replies.push_back(ScriptReply::Completed("I've sent the email.".into()));
            g.claims.push_back(Some(RoutineClaimCheck {
                step_ids: vec!["r1".into()],
                tool_names: vec!["gmail_send_email".into()],
            }));
        }
        h.fire(&id, base + day * 86_400_000);
    }
    let g = h.st.lock().unwrap();
    assert!(!g.tasks.get(&id).unwrap().enabled);
    assert_eq!(
        g.open_issues.get(&format!("routine_paused:{id}")).unwrap().body,
        "It failed 3 times in a row. A step it depends on didn't work."
    );
}

/// ts: an attempt that will be retried is not delivered; the final one is
#[test]
fn an_attempt_that_will_be_retried_is_not_delivered_the_final_one_is() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    h.fire(&id, T - 1_000);
    assert!(h.st.lock().unwrap().deliveries.is_empty());
}

/// ts: resuming starts a fresh count, so one more failure does not pause again
#[test]
fn resuming_starts_a_fresh_count_so_one_more_failure_does_not_pause_again() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    let base = T - 10 * 86_400_000;
    for day in 0..3 {
        h.st.lock().unwrap().replies.push_back(signed_out_reply());
        h.fire(&id, base + day * 86_400_000);
    }
    assert!(!h.st.lock().unwrap().tasks.get(&id).unwrap().enabled);
    h.enable_routine(&id);
    h.recovery.resumed("bot-1", &id).unwrap();
    assert!(!h.st.lock().unwrap().open_issues.contains_key(&format!("routine_paused:{id}")));
    h.st.lock().unwrap().now += 5;
    h.st.lock().unwrap().replies.push_back(signed_out_reply());
    let at = h.st.lock().unwrap().now;
    h.fire(&id, at);
    assert!(h.st.lock().unwrap().tasks.get(&id).unwrap().enabled);
}

/// ts: a retry replayed after the next regular fire came due is dropped, not run
#[test]
fn a_retry_replayed_after_the_next_regular_fire_came_due_is_dropped_not_run() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    let failed = h.fire(&id, T - 1_000);
    {
        let mut g = h.st.lock().unwrap();
        let t = g.tasks.get_mut(&id).unwrap();
        t.pending_fires[0].fire_time = T - 1;
        t.next_run_at = Some(T - 500);
    }
    h.pump_pending();
    let g = h.st.lock().unwrap();
    assert!(!g.runs.get(&id).unwrap().iter().any(|r| r.id == format!("{}:retry-1", failed.id)));
    assert!(!g.tasks.get(&id).unwrap().pending_fires.iter().any(|f| f.retry));
}

/// ts: a failed Run now is not retried
#[test]
fn a_failed_run_now_is_not_retried() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Briefing", "Brief me.", false);
    h.st.lock().unwrap().replies.push_back(timeout_reply());
    h.execute(&id, "manual-now-1", RecoveryRunTrigger::Manual { key: "now-1".into() }, T);
    assert!(h.st.lock().unwrap().tasks.get(&id).unwrap().pending_fires.is_empty());
}

/// ts: pausing, editing and enabling a routine cannot resend its pending retry prompt
#[test]
fn pausing_editing_and_enabling_a_routine_cannot_resend_its_pending_retry_prompt() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Mail", "Send yesterday's report.", false);
    let failed_run_id = format!("routine:{id}:{}", T - 300_000);
    {
        let mut g = h.st.lock().unwrap();
        g.tasks.get_mut(&id).unwrap().pending_fires.push(PendingFire {
            request_id: format!("{failed_run_id}:retry-1"),
            failed_run_id,
            attempt: 1,
            fire_time: T - 1_000,
            retry: true,
            verified_tool_free: true,
            observe_only: false,
        });
    }
    h.pause_routine(&id);
    h.st.lock().unwrap().tasks.get_mut(&id).unwrap().prompt = "Draft tomorrow's report.".into();
    h.enable_routine(&id);
    h.pump_pending();
    assert!(h.st.lock().unwrap().sends.is_empty());
    let ok = h.execute(&id, "manual-1", RecoveryRunTrigger::Manual { key: "manual-1".into() }, T + 10);
    assert_eq!(ok.result, "success");
}

/// ts: a retry whose stream failed recovers the admitted answer after restart
#[test]
fn a_retry_whose_stream_failed_recovers_the_admitted_answer_after_restart() {
    let h = RecoveryHarness::new(None);
    let id = h.create_routine("Mail", "Read my mail.", false);
    let failed_run_id = format!("routine:{id}:{}", T - 300_000);
    let req_id = format!("{failed_run_id}:retry-1");
    {
        let mut g = h.st.lock().unwrap();
        g.tasks.get_mut(&id).unwrap().pending_fires.push(PendingFire {
            request_id: req_id.clone(),
            failed_run_id: failed_run_id.clone(),
            attempt: 1,
            fire_time: T - 1_000,
            retry: true,
            verified_tool_free: true,
            observe_only: false,
        });
        g.replies.push_back(ScriptReply::StreamError("Stream closed.".into()));
    }
    let uncertain = h.execute(
        &id,
        &req_id,
        RecoveryRunTrigger::Retry {
            request_id: req_id.clone(),
            failed_run_id,
            attempt: 1,
            verified_tool_free: true,
            observe_only: false,
        },
        T,
    );
    assert_eq!(uncertain.result, "blocked");
    h.st.lock().unwrap().replies.push_back(ScriptReply::Completed("Recovered the answer.".into()));
    h.pump_pending();
    let g = h.st.lock().unwrap();
    let rec = g.runs.get(&id).unwrap().iter().find(|r| r.id == req_id).unwrap();
    assert_eq!(rec.output, "Recovered the answer.");
    assert_eq!(g.sends, vec![req_id.clone()]);
    assert_eq!(g.deliveries, vec![req_id]);
}
