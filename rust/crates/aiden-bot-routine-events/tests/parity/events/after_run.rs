//! The cards of a routine that events start, after a run.

use aiden_bot_routine_events::after_run::{EventRoutineAfterRunPorts, event_routine_after_run};
use aiden_bots::scheduled_routines::ScheduledRun;

use super::*;

/// rust-only: the card of a run that was stopped before its model was asked goes with the next good run
#[tokio::test]
async fn a_good_run_answers_the_card_of_a_blocked_one() {
    const BOT: &str = "bot-blocked";
    let root = profile();
    let store = open(root.path());
    let routine = create(&store, BOT, "Sort the receipts.", webhook()).await;
    let resolved: Arc<Mutex<Vec<String>>> = Arc::default();
    let resolving = Arc::clone(&resolved);
    let ports = EventRoutineAfterRunPorts {
        store: store.clone(),
        runs: Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
        raise_issue: Arc::new(|issue| panic!("a card for a good run: {}", issue.dedupe_key)),
        resolve_issue: Arc::new(move |_, key, how| {
            resolving.lock().unwrap().push(format!("{how} {key}"));
            Box::pin(async { Ok(()) })
        }),
        changed: Arc::new(|_| ()),
    };
    let good = serde_json::from_value::<ScheduledRun>(json!({
        "id": "run-1", "taskId": routine.id, "startedAt": 1, "finishedAt": 2, "result": "success", "output": "Done",
    }));
    let good = good.unwrap();
    event_routine_after_run(&event_routine_task(&routine), &good, &ports).await.unwrap();
    let id = &routine.id;
    assert_eq!(
        *resolved.lock().unwrap(),
        [format!("fixed event_failed:{id}"), format!("fixed execution:routine:{id}")]
    );
}
