//! Which claimed routine fires are looked at again, and when (`queuePendingRecovery`,
//! schedule-service-core.ts:1099-1175, and the recovery branch of `processDue`, :1246-1270).

use aiden_bots::scheduled_routines::PendingFireReplays;
use aiden_schedule::types::{PendingRoutineFire, RoutineRetry, ScheduledTask};
use serde_json::json;

const NOW: i64 = 1_760_000_000_000;
const MINUTE: i64 = 60_000;

fn fire(request_id: &str, fire_time: i64, retry: bool) -> PendingRoutineFire {
    PendingRoutineFire {
        fire_time,
        routine_timing: None,
        observe_only: None,
        request_id: request_id.to_owned(),
        prompt: "Check the inbox.".to_owned(),
        name: "Daily check".to_owned(),
        retry: retry.then(|| RoutineRetry {
            failed_run_id: "routine:r:0".to_owned(),
            attempt: 1,
            verified_tool_free: None,
        }),
    }
}

fn task(fires: Vec<PendingRoutineFire>) -> ScheduledTask {
    let mut task: ScheduledTask = serde_json::from_value(json!({
        "id": "r", "name": "Daily check", "enabled": true, "mode": "llm", "cron": "0 9 * * *",
        "timezone": "UTC", "prompt": "Check the inbox.", "permission": "read-only", "notify": true,
        "botId": "bot-chef", "routineSchedule": { "kind": "daily", "time": "09:00" },
        "createdAt": 1, "updatedAt": 1,
    }))
    .unwrap();
    task.pending_routine_fires = Some(fires);
    task
}

#[test]
fn a_fire_left_unsettled_is_looked_at_again_after_a_growing_wait() {
    let mut replays = PendingFireReplays::default();
    let left = task(vec![fire("routine:r:1", NOW - 1, false)]);
    let owed = replays.due(&left, NOW).expect("a fire left by the last run of the app");
    let mut at = NOW;
    for wait in [1, 2, 4, 8, 8] {
        replays.replayed("r", &owed, Some(&left), at);
        assert!(replays.due(&left, at + wait * MINUTE - 1).is_none(), "{wait} min");
        at += wait * MINUTE;
        assert!(replays.due(&left, at).is_some(), "{wait} min");
    }
    // Once the Bot's answer settled it, the next fire starts with no wait.
    replays.replayed("r", &owed, Some(&task(vec![])), at);
    assert!(replays.due(&task(vec![fire("routine:r:2", at, false)]), at).is_some());
}

#[test]
fn a_queued_retry_waits_for_its_own_time() {
    let mut replays = PendingFireReplays::default();
    let queued = task(vec![fire("retry", NOW + 5 * MINUTE, true)]);
    assert!(replays.due(&queued, NOW).is_none());
    replays.replayed("r", &fire("routine:r:1", NOW, false), Some(&queued), NOW);
    assert!(replays.due(&queued, NOW + 5 * MINUTE - 1).is_none());
    assert!(replays.due(&queued, NOW + 5 * MINUTE).is_some());
}

#[test]
fn a_running_routines_fire_is_left_to_its_run_for_a_minute() {
    let mut replays = PendingFireReplays::default();
    let running = task(vec![fire("routine:r:1", NOW, false)]);
    replays.running("r", NOW);
    replays.running("r", NOW + MINUTE / 2);
    assert!(replays.due(&running, NOW + MINUTE - 1).is_none());
    assert!(replays.due(&running, NOW + MINUTE).is_some());
    replays.keep(&[task(vec![])]);
    assert!(replays.due(&running, NOW).is_some(), "a routine that owes nothing is forgotten");
}
