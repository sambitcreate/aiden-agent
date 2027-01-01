//! Events of a routine whose own conversation file can't be read.

use super::*;

/// rust-only: an event that comes in is run though the routine's own file can't be read, as a due fire is:
/// it was never sent. One that an earlier app may have run already is not run again, and the person hears it
#[tokio::test]
async fn a_new_event_runs_though_the_routines_own_file_cannot_be_read() {
    const BOT: &str = "bot-damaged-file";
    for left_by_a_crash in [false, true] {
        let root = profile();
        let store = open(root.path());
        let routine = create(&store, BOT, "Sort the receipts.", webhook()).await;
        if left_by_a_crash {
            let dispatcher = create_bot_routine_event_dispatcher(BotRoutineEventDispatcherDependencies {
                run: run(|_, _| async { Ok(false) }),
                ..deps(&store)
            });
            emit(&dispatcher, &routine, "receipt").await;
            dispatcher.idle().await;
            assert_eq!(running_ids(&saved(&store, BOT).await), ["receipt"]);
        }
        let session = Arc::new(Session { reply: Some("Sorted."), damaged: true, ..Default::default() });
        let delivered: Arc<Mutex<Vec<String>>> = Arc::default();
        let dispatcher = create_bot_routine_event_dispatcher(BotRoutineEventDispatcherDependencies {
            run: run_with(&runner(&ScheduleStore::memory(None), &session, &delivered)),
            ..deps(&store)
        });
        if left_by_a_crash {
            rearm(&dispatcher, &store, BOT).await;
        } else {
            emit(&dispatcher, &routine, "receipt").await;
            dispatcher.idle().await;
        }
        let (sent, told) = (session.sent.lock().unwrap().clone(), delivered.lock().unwrap().clone());
        assert_eq!(sent.len(), usize::from(!left_by_a_crash), "{sent:?}");
        assert_eq!(told.len(), 1);
        let expected = if left_by_a_crash { "could not read what this routine did before" } else { "Sorted." };
        assert!(told[0].contains(expected), "{told:?}");
        assert!(running_ids(&saved(&store, BOT).await).is_empty());
    }
}
