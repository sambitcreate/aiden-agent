//! Checks that fail or are refused.

use super::*;

/// rust-only: a watch Aiden proposed that names a private address pauses at once without a fetch.
#[tokio::test]
async fn an_agent_proposed_private_watch_pauses_without_fetching() {
    let tmp = TempDir::new().unwrap();
    let task = watch_task("task-3", watch_url_trigger("http://127.0.0.1:8080/internal", 15, Some(true)));
    let deps = Arc::new(MockTriggerDeps::new(vec![task], vec![], tmp.path().to_path_buf()));
    let triggers = ScheduledTaskTriggers::new(deps.clone());
    assert_eq!(check(&triggers, "task-3").await, WatchCheckOutcome::Paused);
    assert!(deps.fetched.lock().unwrap().is_empty());
    assert!(!deps.tasks.lock().unwrap()[0].enabled);
}

/// rust-only: main cuts a failed check's stderr and stores it as it came (scheduled-task-triggers.ts).
/// The task's book, the task and the card that the model reads get the masked text, also when the cut
/// falls inside the credential.
#[tokio::test]
async fn a_failed_check_scripts_credentials_reach_neither_the_book_nor_the_card() {
    let secret = "zq7Wm-invented-41xK";
    for pad in [0, 170, 182, 190] {
        let tmp = TempDir::new().unwrap();
        let script = format!("#!/bin/bash\necho '{} --password={secret} refused' >&2\nexit 3\n", "x".repeat(pad));
        std::fs::write(tmp.path().join("check.sh"), script).unwrap();
        let source = ScheduledTaskWatchSource::Script { script: "check.sh".into() };
        let trigger =
            ScheduledTaskTrigger::Watch { source, every_minutes: 5, every_seconds: None, agent_proposed: None };
        let mut task = watch_task("task-1", trigger);
        task.permission = ScheduledTaskPermission::Full;
        let (deps, triggers, book) = store_harness(vec![task], vec![], tmp.path().to_path_buf());
        for expected in [WatchCheckOutcome::Error, WatchCheckOutcome::Error, WatchCheckOutcome::Paused] {
            assert_eq!(check(&triggers, "task-1").await, expected);
        }
        let cards = format!("{:?}", deps.cards.lock().unwrap());
        let saved = format!("{:?}{:?}", book.load(), deps.task(0).last_error);
        for shown in [&cards, &saved] {
            assert!(!shown.contains("zq7") && shown.contains("--passwor"), "{pad}: {shown}");
        }
    }
}
