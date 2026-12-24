//! Behavioral tests for B-35 `PostTurnSettlementQueue`
//! (`main/services/post-turn-settlement-queue.test.ts`, origin/main `#1165`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::{
    PostTurnSettlementQueue, PostTurnSettlementQueueOptions, PostTurnSettlementTaskOptions, post_turn_retry_delay_ms,
};
use tokio::sync::Notify;

#[test]
fn retry_delay_backs_off_exponentially_and_caps() {
    assert_eq!(post_turn_retry_delay_ms(1, 100, 5_000), 100);
    assert_eq!(post_turn_retry_delay_ms(2, 100, 5_000), 200);
    assert_eq!(post_turn_retry_delay_ms(3, 100, 5_000), 400);
    assert_eq!(post_turn_retry_delay_ms(4, 100, 5_000), 800);
    assert_eq!(post_turn_retry_delay_ms(5, 100, 5_000), 1_600);
    assert_eq!(post_turn_retry_delay_ms(10, 100, 5_000), 5_000);
}

#[tokio::test]
async fn serializes_tasks_per_chat_in_fifo_order_while_different_chats_run_concurrently() {
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions::default());
    let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let gate = Arc::new(Notify::new());
    let chat_b_done = Arc::new(Notify::new());

    let log_a1 = Arc::clone(&log);
    let gate_a1 = Arc::clone(&gate);
    queue.enqueue(
        "chat_a",
        "a1",
        Arc::new(move || {
            let log = Arc::clone(&log_a1);
            let gate = Arc::clone(&gate_a1);
            Box::pin(async move {
                log.lock().unwrap().push("a1-start");
                gate.notified().await;
                log.lock().unwrap().push("a1-end");
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );

    let log_a2 = Arc::clone(&log);
    queue.enqueue_sync(
        "chat_a",
        "a2",
        move || {
            log_a2.lock().unwrap().push("a2");
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );

    // Chat B must complete even while Chat A's first task is blocked.
    let log_b = Arc::clone(&log);
    let b_done = Arc::clone(&chat_b_done);
    queue.enqueue_sync(
        "chat_b",
        "b1",
        move || {
            log_b.lock().unwrap().push("b1");
            b_done.notify_one();
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );

    tokio::time::timeout(Duration::from_secs(2), chat_b_done.notified())
        .await
        .expect("chat_b must not wait behind chat_a");
    assert!(queue.pending_count(Some("chat_a")) >= 2);

    gate.notify_one();
    assert!(queue.drain_chat("chat_a", Some(2_000)).await);
    assert_eq!(queue.pending_count(None), 0);

    let events = log.lock().unwrap().clone();
    let a1_start = events.iter().position(|e| *e == "a1-start").unwrap();
    let a1_end = events.iter().position(|e| *e == "a1-end").unwrap();
    let a2 = events.iter().position(|e| *e == "a2").unwrap();
    assert!(a1_start < a1_end && a1_end < a2, "chat_a tasks must execute strictly FIFO: {events:?}");
}

#[tokio::test]
async fn retries_with_backoff_reports_exhaustion_and_continues_subsequent_tasks() {
    let retries = Arc::new(Mutex::new(Vec::<(usize, u64)>::new()));
    let exhausted = Arc::new(Mutex::new(Vec::<(String, usize)>::new()));
    let r_cb = Arc::clone(&retries);
    let e_cb = Arc::clone(&exhausted);

    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        max_retries: 2,
        base_delay_ms: 50,
        max_delay_ms: 500,
        sleep: Some(Arc::new(|_, _| Box::pin(async {}))),
        on_retry: Some(Arc::new(move |info| {
            r_cb.lock().unwrap().push((info.attempt, info.delay_ms));
        })),
        on_exhausted: Some(Arc::new(move |info| {
            e_cb.lock().unwrap().push((info.label, info.attempts));
        })),
    });

    let flaky_attempts = Arc::new(AtomicUsize::new(0));
    let fa = Arc::clone(&flaky_attempts);
    queue.enqueue_sync(
        "c1",
        "flaky",
        move || {
            if fa.fetch_add(1, Ordering::SeqCst) == 0 { Err("transient".to_owned()) } else { Ok(()) }
        },
        PostTurnSettlementTaskOptions::default(),
    );

    queue.enqueue_sync("c1", "always-fails", || Err("permanent".to_owned()), PostTurnSettlementTaskOptions::default());

    let ran_after = Arc::new(AtomicUsize::new(0));
    let ra = Arc::clone(&ran_after);
    queue.enqueue_sync(
        "c1",
        "after-exhausted",
        move || {
            ra.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );

    assert!(queue.drain_chat("c1", Some(2_000)).await);
    assert_eq!(flaky_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(ran_after.load(Ordering::SeqCst), 1, "exhausted task must not stall later tasks");
    assert_eq!(exhausted.lock().unwrap().clone(), vec![("always-fails".to_owned(), 3)]);
    assert!(!retries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn drain_chat_expedites_backoff_and_cancel_chat_drops_queued_tasks() {
    let started_sleep = Arc::new(Notify::new());
    let ss = Arc::clone(&started_sleep);
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        max_retries: 3,
        base_delay_ms: 60_000,
        max_delay_ms: 60_000,
        sleep: Some(Arc::new(move |ms, cancel| {
            let ss = Arc::clone(&ss);
            Box::pin(async move {
                ss.notify_one();
                tokio::select! {
                    () = cancel.cancelled() => {}
                    () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                }
            })
        })),
        ..PostTurnSettlementQueueOptions::default()
    });

    let attempts = Arc::new(AtomicUsize::new(0));
    let a = Arc::clone(&attempts);
    queue.enqueue_sync(
        "c_drain",
        "backoff-task",
        move || {
            if a.fetch_add(1, Ordering::SeqCst) == 0 { Err("retry me".to_owned()) } else { Ok(()) }
        },
        PostTurnSettlementTaskOptions::default(),
    );

    tokio::time::timeout(Duration::from_secs(2), started_sleep.notified())
        .await
        .expect("task should enter retry sleep");

    // drain_chat cancels the 60s sleep immediately and resolves in milliseconds.
    let drained = tokio::time::timeout(Duration::from_secs(1), queue.drain_chat("c_drain", Some(1_000)))
        .await
        .expect("drain_chat must expedite retry backoff");
    assert!(drained);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    // cancel_chat drops queued tasks so take-back / deletion does not run stale side effects.
    let blocker = Arc::new(Notify::new());
    let blk = Arc::clone(&blocker);
    let skipped = Arc::new(AtomicUsize::new(0));
    let sk = Arc::clone(&skipped);
    queue.enqueue(
        "c_cancel",
        "in-flight",
        Arc::new(move || {
            let blk = Arc::clone(&blk);
            Box::pin(async move {
                blk.notified().await;
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    queue.enqueue_sync(
        "c_cancel",
        "should-drop",
        move || {
            sk.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );
    queue.cancel_chat("c_cancel");
    blocker.notify_one();
    assert!(queue.flush_all(Some(2_000)).await);
    assert_eq!(skipped.load(Ordering::SeqCst), 0, "cancelled queued tasks must not run");
}

#[tokio::test]
async fn flush_all_drains_chats_concurrently_so_stuck_chat_does_not_starve_fast_chat() {
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions::default());
    let release_stuck = Arc::new(Notify::new());
    let rs = Arc::clone(&release_stuck);
    let fast_ran = Arc::new(AtomicUsize::new(0));
    let fr = Arc::clone(&fast_ran);

    queue.enqueue(
        "c_stuck",
        "stuck-task",
        Arc::new(move || {
            let rs = Arc::clone(&rs);
            Box::pin(async move {
                rs.notified().await;
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    queue.enqueue(
        "c_fast",
        "fast-task",
        Arc::new(move || {
            let fr = Arc::clone(&fr);
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                fr.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );

    let all_settled = queue.flush_all(Some(120)).await;
    assert!(!all_settled, "stuck chat must time out");
    assert_eq!(
        fast_ran.load(Ordering::SeqCst),
        1,
        "fast chat must finish concurrently instead of being starved behind stuck chat"
    );

    release_stuck.notify_one();
    assert!(queue.flush_all(Some(1_000)).await);
}
