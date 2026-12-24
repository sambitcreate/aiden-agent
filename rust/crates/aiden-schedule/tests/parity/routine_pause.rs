//! What turning a Bot routine off does to its queued retries (`changeEnabled`, schedule-store-core.ts:1311-1321).

use std::sync::Arc;

use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{BotRoutineSchedule, PendingRoutineFire, ScheduledTaskInput, ScheduledTaskMode};

const NOW: i64 = 1_760_000_000_000;

/// A routine that owes its fire's answer and has one retry queued for each id in `failed`.
async fn routine_with_retries(failed: &[&str]) -> (ScheduleStore, String) {
    let store = ScheduleStore::in_memory(Some(Arc::new(|| NOW)));
    let task = store
        .save(&ScheduledTaskInput {
            bot_id: Some("bot-chef".into()),
            name: "Daily check".into(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".into(),
            timezone: Some("UTC".into()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".into() }),
            prompt: Some("Check the inbox.".into()),
            ..ScheduledTaskInput::default()
        })
        .await
        .unwrap();
    let due = task.next_run_at.expect("a next run");
    store.claim_routine_fire(&task.id, due, Some(due + 86_400_000)).await.unwrap();
    for (index, run) in failed.iter().enumerate() {
        let at = NOW + 300_000 + index as i64;
        assert!(store.add_routine_retry(&task.id, run, 1, at, None, None).await.unwrap());
    }
    (store, task.id)
}

fn fires(task: &aiden_schedule::types::ScheduledTask) -> Vec<(bool, bool)> {
    let describe = |fire: &PendingRoutineFire| (fire.retry.is_some(), fire.observe_only == Some(true));
    task.pending_routine_fires.iter().flatten().map(describe).collect()
}

#[tokio::test]
async fn pausing_a_routine_leaves_its_queued_retry_only_looking_for_an_answer() {
    let (store, id) = routine_with_retries(&["routine:r:1"]).await;
    assert_eq!(fires(&store.get(&id).await.unwrap()), [(false, false), (true, false)]);

    let paused = store.set_enabled(&id, false).await.unwrap();
    assert_eq!(fires(&paused), [(false, false), (true, true)], "the fire itself still runs its course");

    // Turning it on again does not revive the retry.
    let resumed = store.set_enabled(&id, true).await.unwrap();
    assert_eq!(fires(&resumed), [(false, false), (true, true)]);
}

#[tokio::test]
async fn a_routine_paused_by_its_own_failing_run_keeps_only_that_run() {
    let (store, id) = routine_with_retries(&["routine:r:1", "routine:r:2"]).await;
    let retries: Vec<String> = store
        .get(&id)
        .await
        .unwrap()
        .pending_routine_fires
        .into_iter()
        .flatten()
        .filter(|fire| fire.retry.is_some())
        .map(|fire| fire.request_id)
        .collect();
    let active = retries.last().expect("a queued retry").clone();

    let paused = store.pause_after_failed_run(&id, &active).await.unwrap();
    assert!(!paused.enabled);
    let left: Vec<PendingRoutineFire> = paused.pending_routine_fires.into_iter().flatten().collect();
    let kept: Vec<&PendingRoutineFire> = left.iter().filter(|fire| fire.retry.is_some()).collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].request_id, active);
    assert_eq!(kept[0].observe_only, None, "the running retry still has to report");
}
