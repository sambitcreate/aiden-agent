//! Behavioral tests for the unified wall-clock scheduler (B-14, PR #1154) and
//! post-sleep online-aware wake coordinator (PR #1130).
//!
//! port-of: main/services/schedule-service-core.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_schedule::resume_wake::{
    DEFAULT_RESUME_WAKE_MAX_WAIT_MS, DEFAULT_RESUME_WAKE_ONLINE_READS, DEFAULT_RESUME_WAKE_POLL_MS, ResumeWakeConfig,
    ResumeWakeStateMachine, ResumeWakeStep, ScheduleResumeWake,
};
use aiden_schedule::service::{
    NoopScheduleEvents, ScheduleExecutionPort, ScheduleServiceCore, ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};
use aiden_schedule::wall_clock::{
    DUE_RETRY_INITIAL_MS, DUE_RETRY_MAX_MS, DueQueueTracker, DueRetryTracker, DueScanFilters, EXPIRED_OUTPUT,
    ON_TIME_TOLERANCE_MS, WALL_CLOCK_ERROR_BACKOFF_MS, WALL_CLOCK_MAX_SLICE_MS, WALL_CLOCK_MIN_REFIRE_MS,
    WallClockTimerState, plan_due_scan,
};
use async_trait::async_trait;

const BASE_NOW: i64 = 1_780_000_000_000; // 2026-05-28T13:46:40Z

struct RecordingExec {
    runs: Mutex<Vec<(String, ScheduledRunTrigger)>>,
    result: Mutex<ScheduledRunResult>,
}

impl RecordingExec {
    fn new(result: ScheduledRunResult) -> Arc<Self> {
        Arc::new(Self { runs: Mutex::new(Vec::new()), result: Mutex::new(result) })
    }
}

#[async_trait]
impl ScheduleExecutionPort for RecordingExec {
    async fn run(
        &self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
    ) -> Result<ScheduledRun, String> {
        self.runs.lock().unwrap().push((task.id.clone(), trigger));
        let res = *self.result.lock().unwrap();
        Ok(ScheduledRun {
            id: run_id.unwrap_or_else(|| format!("run-{}", self.runs.lock().unwrap().len())),
            task_id: task.id,
            started_at: BASE_NOW,
            finished_at: BASE_NOW + 10,
            result: res,
            output: "ok".to_owned(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        })
    }

    fn cancel(&self, _task_id: &str) -> bool {
        false
    }

    fn cancel_all(&self) {}
}

fn new_harness(clock: Arc<AtomicI64>, exec: Arc<RecordingExec>) -> (Arc<ScheduleStore>, Arc<ScheduleServiceCore>) {
    let clk = Arc::clone(&clock);
    let store = Arc::new(ScheduleStore::in_memory(Some(Arc::new(move || clk.load(Ordering::SeqCst)))));
    let core = Arc::new(ScheduleServiceCore::new(Arc::clone(&store), exec, Arc::new(NoopScheduleEvents)));
    (store, core)
}

async fn settle_completed(store: &ScheduleStore, id: &str) {
    for _ in 0..100 {
        if store.get(id).await.and_then(|t| t.completed_at).is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn make_cron_task(id: &str, next_run_at: Option<i64>, expires_at: Option<i64>) -> ScheduledTask {
    ScheduledTask {
        id: id.to_owned(),
        name: format!("Task {id}"),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".to_owned(),
        timezone: "UTC".to_owned(),
        next_run_at,
        expires_at,
        prompt: Some("Check status.".to_owned()),
        permission: ScheduledTaskPermission::ReadOnly,
        created_at: BASE_NOW,
        updated_at: BASE_NOW,
        ..ScheduledTask::default()
    }
}

#[test]
fn wall_clock_timer_slices_clamp_between_100ms_and_60s_and_suspend_disarms_slices() {
    let mut timer = WallClockTimerState::new();
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), None);

    // Far future target clamps to WALL_CLOCK_MAX_SLICE_MS (60s).
    timer.arm(Some(BASE_NOW + 3_600_000));
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), Some(WALL_CLOCK_MAX_SLICE_MS as u64));

    // Past / immediate target clamps up to WALL_CLOCK_MIN_REFIRE_MS (100ms).
    timer.arm(Some(BASE_NOW - 5_000));
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), Some(WALL_CLOCK_MIN_REFIRE_MS as u64));

    // Mid-range target returns exact remaining ms.
    timer.arm(Some(BASE_NOW + 12_345));
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), Some(12_345));

    // Suspend suppresses slices until resume().
    timer.suspend();
    assert!(timer.is_suspended());
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), None);
    assert!(timer.resume());
    assert!(!timer.resume());
    assert_eq!(timer.next_slice_delay_ms(BASE_NOW), Some(12_345));
}

/// ts: transient store.list failure re-arms the wall-clock scheduler with exponential backoff instead of disarming permanently
#[test]
fn wall_clock_error_backoff_doubles_from_5s_to_60s_and_resets_on_ok() {
    let mut timer = WallClockTimerState::new();
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + WALL_CLOCK_ERROR_BACKOFF_MS);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + 10_000);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + 20_000);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + 40_000);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + WALL_CLOCK_MAX_SLICE_MS);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + WALL_CLOCK_MAX_SLICE_MS);

    timer.record_scan_ok();
    assert_eq!(timer.consecutive_errors(), 0);
    assert_eq!(timer.record_scan_error(BASE_NOW), BASE_NOW + WALL_CLOCK_ERROR_BACKOFF_MS);
}

#[test]
fn due_retry_tracker_backs_off_60s_to_15m_and_due_queue_dedupes_by_task() {
    let mut retries = DueRetryTracker::default();
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + DUE_RETRY_INITIAL_MS);
    assert!(retries.is_cooling_down("t1", BASE_NOW + 30_000));
    assert!(!retries.is_cooling_down("t1", BASE_NOW + DUE_RETRY_INITIAL_MS));
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + 2 * DUE_RETRY_INITIAL_MS);
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + 4 * DUE_RETRY_INITIAL_MS);
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + 8 * DUE_RETRY_INITIAL_MS);
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + DUE_RETRY_MAX_MS);
    assert_eq!(retries.record_failure("t1", BASE_NOW), BASE_NOW + DUE_RETRY_MAX_MS);
    retries.clear("t1");
    assert_eq!(retries.retry_at("t1"), None);

    let mut queued = DueQueueTracker::default();
    let tok1 = queued.try_enqueue("t1").expect("first enqueue succeeds");
    assert_eq!(queued.try_enqueue("t1"), None, "duplicate enqueue rejected");
    queued.release("t1", tok1 + 999);
    assert!(queued.is_queued("t1"), "wrong token does not release");
    queued.release("t1", tok1);
    assert!(!queued.is_queued("t1"));
    assert!(queued.try_enqueue("t1").is_some());
}

/// ts: overdue catch-up after OS wake stays bounded to CATCH_UP_CONCURRENCY until an in-flight turn completes
#[test]
fn plan_due_scan_partitions_expired_direct_catchup_queued_and_expiry_arming() {
    let expired = make_cron_task("exp", Some(BASE_NOW - 1_000), Some(BASE_NOW - 1));
    let on_time = make_cron_task("ontime", Some(BASE_NOW - ON_TIME_TOLERANCE_MS), None);
    let overdue = make_cron_task("overdue", Some(BASE_NOW - ON_TIME_TOLERANCE_MS - 1), None);
    let queued_task = make_cron_task("queued", Some(BASE_NOW - 5_000), None);
    let future = make_cron_task("future", Some(BASE_NOW + 50_000), None);
    let expiry_only = make_cron_task("exponly", None, Some(BASE_NOW + 10_000));

    let retries = DueRetryTracker::default();
    let mut due_queued = DueQueueTracker::default();
    let _ = due_queued.try_enqueue("queued");
    let running = HashSet::new();
    let blocked = HashSet::new();
    let filters = DueScanFilters {
        retries: &retries,
        due_queued: &due_queued,
        running_ids: &running,
        blocked_workspaces: &blocked,
        catch_up_next_start_at: None,
    };

    let tasks = vec![expired, on_time, overdue, queued_task, future, expiry_only];
    let plan = plan_due_scan(&tasks, BASE_NOW, false, &filters);
    assert_eq!(plan.expired.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["exp"]);
    assert_eq!(plan.direct_due.iter().map(|(t, _)| t.id.as_str()).collect::<Vec<_>>(), vec!["ontime"]);
    assert_eq!(plan.catch_up_due.iter().map(|(t, _)| t.id.as_str()).collect::<Vec<_>>(), vec!["overdue"]);
    // Expiry-only task arms at expiresAt + 1 (BASE_NOW + 10_001), earlier than future (BASE_NOW + 50_000).
    assert_eq!(plan.next_wake_at, Some(BASE_NOW + 10_001));

    // In catch-up mode (e.g. post-sleep), even an on-time fire goes through catch-up.
    let plan_cu = plan_due_scan(&tasks, BASE_NOW, true, &filters);
    assert!(plan_cu.direct_due.is_empty());
    assert_eq!(plan_cu.catch_up_due.len(), 2);
}

/// ts: enabled cron task whose next occurrence is past expiresAt wakes at expiry, disables, and records an expired skip
#[tokio::test]
async fn one_shot_run_at_completes_after_running_and_expires_at_records_expired_skip() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));
    core.start().await.unwrap();

    // 1. One-shot `runAt` task without cron.
    let one_shot = core
        .save(
            ScheduledTaskInput {
                name: "One shot".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Remind me once.".to_owned()),
                run_at: Some(Some(BASE_NOW + 60_000)),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(one_shot.next_run_at, Some(BASE_NOW + 60_000));
    assert!(one_shot.enabled);

    // 2. Expiring cron task (`expiresAt` in 30s).
    let expiring = core
        .save(
            ScheduledTaskInput {
                name: "Short lived".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Daily.".to_owned()),
                expires_at: Some(Some(BASE_NOW + 30_000)),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();

    // Advance past expiresAt (31s) — expiring task should disable with skipped/expired run.
    clock.store(BASE_NOW + 31_000, Ordering::SeqCst);
    let s1 = core.process_due(false).await.unwrap();
    assert_eq!(s1.expired, 1);
    let exp_after = store.get(&expiring.id).await.unwrap();
    assert!(!exp_after.enabled);
    assert_eq!(exp_after.completed_at, Some(BASE_NOW + 31_000));
    assert_eq!(exp_after.last_result, Some(ScheduledRunResult::Skipped));
    let exp_runs = store.runs(&expiring.id, 10).await;
    assert_eq!(exp_runs.len(), 1);
    assert_eq!(exp_runs[0].skip_reason.as_deref(), Some("expired"));
    assert_eq!(exp_runs[0].output, EXPIRED_OUTPUT);

    // Advance to one_shot's runAt (60s) — dispatches directly and auto-completes.
    clock.store(BASE_NOW + 60_000, Ordering::SeqCst);
    let s2 = core.process_due(false).await.unwrap();
    assert_eq!(s2.direct_dispatched, 1);
    settle_completed(&store, &one_shot.id).await;

    let one_shot_after = store.get(&one_shot.id).await.unwrap();
    assert!(!one_shot_after.enabled, "one-shot disables after completion");
    assert_eq!(one_shot_after.next_run_at, None);
    assert_eq!(one_shot_after.completed_at, Some(BASE_NOW + 60_000));
    assert_eq!(exec.runs.lock().unwrap().len(), 1);
}

/// ts: OS suspend pauses timer arming and resume reconciles overdue recurring, one-shot, and pendingRoutineFires without restart
#[tokio::test]
async fn suspend_pauses_wall_clock_and_resume_scheduler_catches_up_overdue_fire() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));

    let one_shot = store
        .save(&ScheduledTaskInput {
            name: "After sleep".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Wake up.".to_owned()),
            run_at: Some(Some(BASE_NOW + 60_000)),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    core.start().await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), Some(BASE_NOW + 60_000));

    core.suspend();
    assert!(core.is_suspended());
    assert_eq!(core.next_wall_clock_wake_at(), None);
    assert_eq!(core.next_wall_clock_delay_ms(BASE_NOW), None);

    // Advance 2 minutes past fire while suspended: process_due is a no-op.
    clock.store(BASE_NOW + 180_000, Ordering::SeqCst);
    let suspended_scan = core.process_due(false).await.unwrap();
    assert_eq!(suspended_scan.direct_dispatched, 0);
    assert_eq!(suspended_scan.catch_up_enqueued, 0);

    // Resuming clears suspension and dispatches missed fire via catch-up.
    let resumed = core.resume_scheduler().await.unwrap();
    assert!(!core.is_suspended());
    assert_eq!(resumed.catch_up_enqueued, 1);
    settle_completed(&store, &one_shot.id).await;

    let done = store.get(&one_shot.id).await.unwrap();
    assert!(!done.enabled);
    assert_eq!(done.completed_at, Some(BASE_NOW + 180_000));
}

#[tokio::test]
async fn sub_minute_codemode_watch_requires_expires_at_within_24h_and_rejects_over_1_year_horizon() {
    let store = ScheduleStore::in_memory(Some(Arc::new(|| BASE_NOW)));
    let code = "return null;".to_owned();

    // Missing expiresAt for sub-minute watch -> error.
    let err = store
        .save(&ScheduledTaskInput {
            name: "Fast poll".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Watch.".to_owned()),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Codemode { code: code.clone(), args: None },
                every_minutes: 1,
                every_seconds: Some(30),
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap_err();
    assert!(err.contains("expiresAt") || err.contains("24"), "{err}");

    // expiresAt > 24h for sub-minute watch -> error.
    let err2 = store
        .save(&ScheduledTaskInput {
            name: "Fast poll too long".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Watch.".to_owned()),
            expires_at: Some(Some(BASE_NOW + 25 * 3_600_000)),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Codemode { code: code.clone(), args: None },
                every_minutes: 1,
                every_seconds: Some(30),
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap_err();
    assert!(err2.contains("24"), "{err2}");

    // expiresAt within 24h -> accepted.
    let ok = store
        .save(&ScheduledTaskInput {
            name: "Fast poll bounded".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Watch.".to_owned()),
            expires_at: Some(Some(BASE_NOW + 2 * 3_600_000)),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Codemode { code, args: None },
                every_minutes: 1,
                every_seconds: Some(30),
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    assert_eq!(ok.expires_at, Some(BASE_NOW + 2 * 3_600_000));

    // runAt > 1 year in the future -> rejected.
    let far_err = store
        .save(&ScheduledTaskInput {
            name: "Far future".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Later.".to_owned()),
            run_at: Some(Some(BASE_NOW + 400 * 86_400_000)),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap_err();
    assert!(far_err.contains("year") || far_err.contains("future"), "{far_err}");
}

#[test]
fn resume_wake_state_machine_requires_two_consecutive_online_reads_resets_on_offline_and_caps_at_120s() {
    let mut sm = ResumeWakeStateMachine::new(ResumeWakeConfig::default());
    assert_eq!(sm.config().poll_ms, DEFAULT_RESUME_WAKE_POLL_MS);
    assert_eq!(sm.config().online_reads, DEFAULT_RESUME_WAKE_ONLINE_READS);
    assert_eq!(sm.config().max_wait_ms, DEFAULT_RESUME_WAKE_MAX_WAIT_MS);

    // Immediate online read counts as 1 -> must wait for 2nd consecutive read.
    assert_eq!(sm.resume(BASE_NOW, true), ResumeWakeStep::Wait { poll_ms: DEFAULT_RESUME_WAKE_POLL_MS });
    let gen1 = sm.generation();
    assert!(sm.is_waiting());

    // Going offline resets consecutive count back to 0.
    assert_eq!(sm.probe(gen1, BASE_NOW + 2_000, false), ResumeWakeStep::Wait { poll_ms: DEFAULT_RESUME_WAKE_POLL_MS });
    assert_eq!(sm.probe(gen1, BASE_NOW + 4_000, true), ResumeWakeStep::Wait { poll_ms: DEFAULT_RESUME_WAKE_POLL_MS });
    // Second consecutive online read triggers Ready!
    assert_eq!(sm.probe(gen1, BASE_NOW + 6_000, true), ResumeWakeStep::Ready);
    assert!(!sm.is_waiting());

    // Offline until 120s deadline still proceeds so local/script tasks aren't starved.
    assert_eq!(sm.resume(BASE_NOW, false), ResumeWakeStep::Wait { poll_ms: DEFAULT_RESUME_WAKE_POLL_MS });
    let gen2 = sm.generation();
    assert_eq!(sm.probe(gen2, BASE_NOW + DEFAULT_RESUME_WAKE_MAX_WAIT_MS, false), ResumeWakeStep::Ready);

    // Suspend cancels an in-flight wait; stale generation probes are ignored.
    assert_eq!(sm.resume(BASE_NOW, false), ResumeWakeStep::Wait { poll_ms: DEFAULT_RESUME_WAKE_POLL_MS });
    let gen3 = sm.generation();
    sm.suspend();
    assert!(!sm.is_waiting());
    assert_eq!(sm.probe(gen3, BASE_NOW + 2_000, true), ResumeWakeStep::Inactive);

    // Dispose permanently silences future resumes.
    sm.dispose();
    assert_eq!(sm.resume(BASE_NOW, true), ResumeWakeStep::Inactive);
}

#[tokio::test]
async fn schedule_resume_wake_async_coordinator_waits_for_online_and_cancels_on_suspend() {
    let online = Arc::new(AtomicBool::new(false));
    let ready_count = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(AtomicI64::new(BASE_NOW));

    let wake = ScheduleResumeWake::new(
        ResumeWakeConfig { poll_ms: 15, online_reads: 2, max_wait_ms: 5_000 },
        {
            let online = Arc::clone(&online);
            Arc::new(move || online.load(Ordering::SeqCst))
        },
        {
            let ready_count = Arc::clone(&ready_count);
            Arc::new(move || {
                ready_count.fetch_add(1, Ordering::SeqCst);
            })
        },
        {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.load(Ordering::SeqCst))
        },
    );

    let handle = tokio::runtime::Handle::current();
    // Start resume while offline, then suspend immediately: on_ready must never fire.
    wake.resume(&handle);
    tokio::time::sleep(Duration::from_millis(25)).await;
    wake.suspend();
    online.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(ready_count.load(Ordering::SeqCst), 0);

    // Now resume while online: after 2 consecutive reads, on_ready fires once.
    wake.resume(&handle);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(ready_count.load(Ordering::SeqCst), 1);

    wake.dispose();
    wake.resume(&handle);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(ready_count.load(Ordering::SeqCst), 1);
}

// ── Migrated from `service.rs::timer_tests` ─────────────────────────────────────────────────────

#[tokio::test]
async fn start_arms_unified_timer_for_enabled_cron_and_stop_clears_it() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), exec);
    let task = store
        .save(&ScheduledTaskInput {
            name: "Daily".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Hi.".to_owned()),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();

    core.start().await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), task.next_run_at);
    assert!(core.next_wall_clock_delay_ms(BASE_NOW).is_some());

    core.stop().await;
    assert_eq!(core.next_wall_clock_wake_at(), None);
}

#[tokio::test]
async fn pausing_and_removing_tasks_rearms_unified_timer() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), exec);
    let task = store
        .save(&ScheduledTaskInput {
            name: "Hourly".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 * * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Ping.".to_owned()),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    core.start().await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), task.next_run_at);

    core.pause(&task.id, ServiceMutationOptions::default()).await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), None);

    core.resume(&task.id, ServiceMutationOptions::default()).await.unwrap();
    assert!(core.next_wall_clock_wake_at().is_some());

    core.remove(&task.id, ServiceMutationOptions::default()).await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), None);
}

#[tokio::test]
async fn trigger_tasks_do_not_arm_wall_clock_cron_timer() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), exec);
    store
        .save(&ScheduledTaskInput {
            name: "Watch".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Check.".to_owned()),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".to_owned() },
                every_minutes: 15,
                every_seconds: None,
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    core.start().await.unwrap();
    assert_eq!(core.next_wall_clock_wake_at(), None);
}

#[tokio::test]
async fn expired_trigger_task_is_refused_and_disabled_by_wall_clock_and_run_event() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));
    let watch = store
        .save(&ScheduledTaskInput {
            name: "Expiring Watch".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Watch it.".to_owned()),
            expires_at: Some(Some(BASE_NOW + 60_000)),
            trigger: Some(Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".to_owned() },
                every_minutes: 15,
                every_seconds: None,
                agent_proposed: None,
            })),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    core.start().await.unwrap();
    // M1: trigger task with expiresAt arms wall-clock expiry wake at `exp + 1`.
    assert_eq!(core.next_wall_clock_wake_at(), Some(BASE_NOW + 60_001));

    // When expiry passes, an incoming trigger event is refused and disables the task without running.
    clock.store(BASE_NOW + 61_000, Ordering::SeqCst);
    let event = aiden_schedule::service::ScheduledRunTrigger::Event {
        event_id: "ev-exp-1".to_owned(),
        source: "https://example.com/status".to_owned(),
        payload: "changed".to_owned(),
    };
    let run = core.run_event(&watch.id, event, "run-exp-1").await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Skipped);
    assert_eq!(run.skip_reason.as_deref(), Some("expired"));
    assert_eq!(run.output, EXPIRED_OUTPUT);
    assert!(exec.runs.lock().unwrap().is_empty(), "expired trigger must never execute");
    let updated = store.get(&watch.id).await.unwrap();
    assert!(!updated.enabled);
    assert_eq!(updated.completed_at, Some(BASE_NOW + 61_000));
}

#[tokio::test]
async fn fire_exactly_at_expires_at_runs_within_five_second_grace() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));
    let exact = BASE_NOW + 60_000;
    let task = store
        .save(&ScheduledTaskInput {
            name: "Exact boundary".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: String::new(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Fire on exact expiry.".to_owned()),
            run_at: Some(Some(exact)),
            expires_at: Some(Some(exact)),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    core.start().await.unwrap();

    // Timer wakes 2 ms after runAt == expiresAt (M5): must execute, not expire.
    clock.store(exact + 2, Ordering::SeqCst);
    let summary = core.process_due(false).await.unwrap();
    assert_eq!(summary.expired, 0);
    assert_eq!(summary.direct_dispatched, 1);
    settle_completed(&store, &task.id).await;
    assert_eq!(exec.runs.lock().unwrap().len(), 1);
    let after = store.get(&task.id).await.unwrap();
    assert!(!after.enabled);
    assert_eq!(after.completed_at, Some(exact + 2));
    assert!(store.runs(&task.id, 10).await.is_empty(), "must not record an expired skip run");
}

/// ts: pre-claim failure backs off exponentially instead of retrying every 3 seconds
#[tokio::test]
async fn pre_claim_refusal_backs_off_and_wake_notifier_fires_on_save_and_completion() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));
    let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let wakes = Arc::clone(&wakes);
        core.set_wake_notifier(Some(Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })));
    }
    core.start().await.unwrap();
    let before_save = wakes.load(Ordering::SeqCst);

    let task = core
        .save(
            ScheduledTaskInput {
                name: "Claim write fails".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: "0 * * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Go.".to_owned()),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();
    // M7: saving a task immediately signals the wake notifier.
    assert!(wakes.load(Ordering::SeqCst) > before_save, "save must wake timer driver");

    // main schedule-service-core.test.ts "pre-claim failure backs off exponentially instead of
    // retrying every 3 seconds": the first two claims can't be written.
    let due = task.next_run_at.unwrap();
    let fail_claims = Arc::new(AtomicUsize::new(2));
    let failing = Arc::clone(&fail_claims);
    let id = task.id.clone();
    store.set_before_commit(Some(Arc::new(move |draft: &[ScheduledTask]| {
        let claim = draft.iter().any(|task| task.id == id && task.next_run_at.is_some_and(|at| at > due));
        if claim && failing.load(Ordering::SeqCst) > 0 {
            failing.fetch_sub(1, Ordering::SeqCst);
            return Err("claim write failed".to_owned());
        }
        Ok(())
    })));
    let scan = async |at: i64| {
        clock.store(at, Ordering::SeqCst);
        core.process_due(false).await.unwrap();
        while core.try_is_running(&task.id) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        store.runs(&task.id, 10).await.len()
    };
    assert_eq!(scan(due).await, 1, "the first failure is recorded once");
    assert_eq!(store.runs(&task.id, 10).await[0].error.as_deref(), Some("claim write failed"));
    assert_eq!(scan(due + 30_000).await, 1, "still inside the first 60 seconds");
    assert_eq!(scan(due + 60_000).await, 2, "the second try fails too");
    assert_eq!(scan(due + 120_000).await, 2, "still inside the next 120 seconds");
    let before_run = wakes.load(Ordering::SeqCst);
    scan(due + 180_000).await;
    assert_eq!(exec.runs.lock().unwrap().len(), 1, "the third try claims the fire and runs it");
    assert!(store.get(&task.id).await.unwrap().next_run_at.unwrap() > due + 180_000);
    assert!(wakes.load(Ordering::SeqCst) > before_run, "a finished run wakes the timer driver");
}

#[tokio::test]
async fn enabling_past_or_expired_task_is_refused_and_enabling_valid_clears_completed_at() {
    let clock = Arc::new(AtomicI64::new(BASE_NOW));
    let exec = RecordingExec::new(ScheduledRunResult::Success);
    let (store, core) = new_harness(Arc::clone(&clock), Arc::clone(&exec));
    core.start().await.unwrap();

    let one_shot = core
        .save(
            ScheduledTaskInput {
                name: "Past one-shot".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Once.".to_owned()),
                run_at: Some(Some(BASE_NOW + 30_000)),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();

    // Let it complete.
    clock.store(BASE_NOW + 30_000, Ordering::SeqCst);
    let _ = core.process_due(false).await.unwrap();
    settle_completed(&store, &one_shot.id).await;
    let done = store.get(&one_shot.id).await.unwrap();
    assert!(!done.enabled);
    assert!(done.completed_at.is_some());

    // M8: attempting to re-enable a past one-shot must fail.
    let err = store.set_enabled(&one_shot.id, true).await.unwrap_err();
    assert_eq!(err, "One-shot run time must be in the future.");

    // M8: attempting to re-enable an expired cron task must fail.
    let expiring = core
        .save(
            ScheduledTaskInput {
                name: "Expired cron".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: "0 * * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Cron.".to_owned()),
                expires_at: Some(Some(BASE_NOW + 60_000)),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();
    clock.store(BASE_NOW + 65_000, Ordering::SeqCst);
    let _ = core.process_due(false).await.unwrap();
    let exp_err = store.set_enabled(&expiring.id, true).await.unwrap_err();
    assert_eq!(exp_err, "Expiry time must be in the future.");

    // M8: enabling a future task clears any stale `completed_at`.
    let future_task = core
        .save(
            ScheduledTaskInput {
                name: "Future one-shot".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Later.".to_owned()),
                enabled: Some(false),
                run_at: Some(Some(BASE_NOW + 300_000)),
                ..ScheduledTaskInput::default()
            },
            ServiceMutationOptions::default(),
        )
        .await
        .unwrap();
    store
        .update_runtime(
            &future_task.id,
            aiden_schedule::store::RuntimePatch { completed_at: Some(Some(BASE_NOW + 10)), ..Default::default() },
        )
        .await
        .unwrap();
    let reenabled = store.set_enabled(&future_task.id, true).await.unwrap();
    assert!(reenabled.enabled);
    assert_eq!(reenabled.completed_at, None);
}
