//! port-of: main/services/telegram/telegram-profile-mutation-fence.test.ts

use std::sync::{Arc, Mutex};

use aiden_telegram::profile_mutation_fence::{TELEGRAM_PROFILE_CHANGED_MESSAGE, TelegramProfileMutationFence};
use tokio::sync::oneshot;

/// ts: reset request invalidates an in-flight bind before its commit and runs afterward
#[tokio::test]
async fn reset_request_invalidates_in_flight_bind_before_commit_and_runs_afterward() {
    let fence = Arc::new(TelegramProfileMutationFence::new());
    let (prepared_tx, prepared_rx) = oneshot::channel::<()>();
    let (resume_tx, resume_rx) = oneshot::channel::<()>();
    let events = Arc::new(Mutex::new(Vec::<String>::new()));

    let fence_bind = Arc::clone(&fence);
    let events_bind = Arc::clone(&events);
    let bind = tokio::spawn(async move {
        fence_bind
            .run_binding("work", |admission| async move {
                events_bind.lock().unwrap().push("bind:prepare".to_owned());
                let _ = prepared_tx.send(());
                let _ = resume_rx.await;
                admission.assert_current()?;
                events_bind.lock().unwrap().push("bind:commit".to_owned());
                Ok(())
            })
            .await
    });

    prepared_rx.await.unwrap();

    let events_reset = Arc::clone(&events);
    let reset_fut = fence.run_destructive("work", move || async move {
        events_reset.lock().unwrap().push("reset".to_owned());
    });
    let reset = tokio::spawn(reset_fut);
    let _ = resume_tx.send(());

    let err = bind.await.unwrap().unwrap_err();
    assert!(err.contains(TELEGRAM_PROFILE_CHANGED_MESSAGE), "unexpected error: {err}");
    reset.await.unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["bind:prepare".to_owned(), "reset".to_owned()]);
}

/// ts: a bind queued behind profile deletion observes only post-delete state
#[tokio::test]
async fn bind_queued_behind_profile_deletion_observes_only_post_delete_state() {
    let fence = Arc::new(TelegramProfileMutationFence::new());
    let (deleting_tx, deleting_rx) = oneshot::channel::<()>();
    let (resume_tx, resume_rx) = oneshot::channel::<()>();
    let profile_exists = Arc::new(Mutex::new(true));

    let exists_del = Arc::clone(&profile_exists);
    let deletion_fut = fence.run_destructive("work", move || async move {
        let _ = deleting_tx.send(());
        let _ = resume_rx.await;
        *exists_del.lock().unwrap() = false;
    });
    let deletion = tokio::spawn(deletion_fut);

    deleting_rx.await.unwrap();

    let fence_bind = Arc::clone(&fence);
    let exists_bind = Arc::clone(&profile_exists);
    let bind = tokio::spawn(async move {
        fence_bind
            .run_binding("work", |_admission| async move {
                assert!(!*exists_bind.lock().unwrap());
                Err::<(), String>("Choose a Telegram profile that has a token and paired owner.".to_owned())
            })
            .await
    });

    let _ = resume_tx.send(());
    deletion.await.unwrap();
    let err = bind.await.unwrap().unwrap_err();
    assert!(err.contains("paired owner"), "unexpected error: {err}");
}

/// ts: profile lanes are independent
#[tokio::test]
async fn profile_lanes_are_independent() {
    let fence = Arc::new(TelegramProfileMutationFence::new());
    let (hold_tx, hold_rx) = oneshot::channel::<()>();
    let work_fut = fence.run_destructive("work", || async move {
        let _ = hold_rx.await;
    });
    let work = tokio::spawn(work_fut);

    let mut personal_ran = false;
    fence
        .run_binding("personal", |_| async {
            personal_ran = true;
            Ok(())
        })
        .await
        .unwrap();
    assert!(personal_ran);

    let _ = hold_tx.send(());
    work.await.unwrap();
}
