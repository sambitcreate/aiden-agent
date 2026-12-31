//! What a calendar watch compared with, in a book Electron wrote.

use super::*;

fn calendar_book(baseline: serde_json::Value) -> (ScheduledTask, serde_json::Value) {
    let mut task = mail_task();
    let Some(ScheduledTaskTrigger::Connector { condition, .. }) = &mut task.trigger else { panic!("a connector") };
    *condition = ConnectorWatchCondition::Calendar { look_ahead_minutes: 60, timezone: "UTC".to_owned() };
    let mut binding = mail_binding();
    binding.adapter = "composio-calendar-v1".to_owned();
    (binding.mailbox, binding.account) = (None, None);
    (binding.account_id, binding.calendar_id) = (Some("ca_1".to_owned()), Some("team@example.test".to_owned()));
    binding.tools.truncate(1);
    binding.contract = Some(json!({ "toolkitVersion": "1" }));
    let source = TaskConnectorSource { binding, server_fingerprint: "d".repeat(64) };
    let book = json!({
        "fingerprint": aiden_schedule::trigger_book::fingerprint_of(&task),
        "revision": 1,
        "watch": { "failures": 0, "nextCheckAt": 1_800_000_900_000u64, "connectorBaseline": baseline },
        "connector": source,
    });
    (task, book)
}

/// rust-only: main keeps a calendar's remembered events in the book (`parseConnectorBaseline`,
/// scheduled-task-triggers-store.ts). Without them the next check starts over and says nothing about
/// an event that moved in between.
#[tokio::test]
async fn a_calendar_book_electron_wrote_keeps_its_remembered_events_through_a_rewrite() {
    let kept = json!({
        "version": 1,
        "accountId": "ca_1",
        "calendarId": "team@example.test",
        "items": [{
            "id": "one", "eventId": "e1", "title": "Standup", "signature": "s", "startsAt": 1_800_000_000_000u64,
            "recurringEventId": "series", "originalStartsAt": 1_800_000_000_000u64
        }],
    });
    let newer = json!({ "version": 2, "accountId": "ca_1", "calendarId": "team@example.test", "items": [] });
    for (baseline, remembered) in [(kept.clone(), Some(kept)), (newer, None)] {
        let tmp = TempDir::new().unwrap();
        let (task, book) = calendar_book(baseline);
        let deps = Arc::new(MockTriggerDeps::new(vec![task], vec![], tmp.path().to_path_buf()));
        let saved = json!({ "version": 1, "tasks": { "task-1": book } });
        let persistence = Arc::new(MemoryTriggerBookPersistence::new(saved));
        let tasks = Arc::new(MockBookTasks(Arc::clone(&deps)));
        let store = ScheduledTaskTriggerStore::new(persistence.clone(), tasks, store_now(&deps));

        let routine = store.list("task-1").await.expect("the book is read");
        assert!(routine.connector_source.is_some(), "the calendar stays chosen");
        store.count_check_run("task-1").await;

        let saved = persistence.snapshot();
        assert_eq!(saved["tasks"]["task-1"]["checkRuns"], json!(1), "the book was written again");
        assert_eq!(saved["tasks"]["task-1"]["watch"].get("connectorBaseline"), remembered.as_ref());
    }
}
