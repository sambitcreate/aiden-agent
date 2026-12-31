//! Behavioral tests for B-35 `PostTurnSettlementQueue`
//! (`main/services/post-turn-settlement-queue.test.ts`, origin/main `#1165`).
//!
//! port-of: main/services/post-turn-settlement-queue.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::{
    PostTurnSettlementQueue, PostTurnSettlementQueueOptions, PostTurnSettlementTaskOptions, PostTurnSleepFn,
    post_turn_retry_delay_ms,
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

/// ts: post-turn settlement queue serializes tasks per chatId while allowing cross-chat concurrency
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

type Slept = Arc<Mutex<Vec<u64>>>;

/// Main's fake sleep: notes how long and returns at once.
fn noted_sleep() -> (Slept, PostTurnSleepFn) {
    let slept = Slept::default();
    let noted = Arc::clone(&slept);
    let sleep: PostTurnSleepFn = Arc::new(move |ms, _| {
        noted.lock().unwrap_or_else(PoisonError::into_inner).push(ms);
        Box::pin(async {})
    });
    (slept, sleep)
}

/// Main's real sleep that counts how often a drain cut it short.
fn abortable_sleep(started: Arc<Notify>) -> (Arc<AtomicUsize>, PostTurnSleepFn) {
    let aborted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&aborted);
    let sleep: PostTurnSleepFn = Arc::new(move |ms, wake| {
        let (started, count) = (Arc::clone(&started), Arc::clone(&count));
        Box::pin(async move {
            started.notify_one();
            tokio::select! {
                biased;
                () = wake.cancelled() => { count.fetch_add(1, Ordering::SeqCst); }
                () = tokio::time::sleep(Duration::from_millis(ms)) => {}
            }
        })
    });
    (aborted, sleep)
}

/// A task that fails `failures` times, and how often it ran.
fn flaky(failures: usize) -> (Arc<AtomicUsize>, impl Fn() -> Result<(), String> + Send + Sync + 'static) {
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&attempts);
    let task = move || {
        let attempt = count.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt <= failures { Err(format!("fail-{attempt}")) } else { Ok(()) }
    };
    (attempts, task)
}

/// ts: post-turn settlement queue retries transient failures with exponential backoff up to maxRetries
#[tokio::test]
async fn retries_transient_failures_with_exponential_backoff() {
    let (slept, sleep) = noted_sleep();
    let retries = Arc::new(Mutex::new(Vec::<(usize, u64, String)>::new()));
    let exhausted = Arc::new(AtomicUsize::new(0));
    let (noted, gave_up) = (Arc::clone(&retries), Arc::clone(&exhausted));
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        sleep: Some(sleep),
        on_retry: Some(Arc::new(move |info| {
            noted.lock().unwrap().push((info.attempt, info.delay_ms, info.label));
        })),
        on_exhausted: Some(Arc::new(move |_| {
            gave_up.fetch_add(1, Ordering::SeqCst);
        })),
        ..PostTurnSettlementQueueOptions::default()
    });
    let (attempts, task) = flaky(3);
    queue.enqueue_sync("c1", "flaky-commit", task, PostTurnSettlementTaskOptions::default());
    assert!(queue.drain_chat("c1", None).await);
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    assert_eq!(*slept.lock().unwrap(), [100, 200, 400]);
    let label = || "flaky-commit".to_owned();
    assert_eq!(*retries.lock().unwrap(), [(1, 100, label()), (2, 200, label()), (3, 400, label())]);
    assert_eq!(exhausted.load(Ordering::SeqCst), 0);
}

/// ts: post-turn settlement queue reports exhaustion after 5 retries and continues subsequent tasks
#[tokio::test]
async fn reports_exhaustion_after_five_retries_and_continues_with_the_next_task() {
    let (slept, sleep) = noted_sleep();
    let exhausted = Arc::new(Mutex::new(Vec::<(String, String, usize)>::new()));
    let gave_up = Arc::clone(&exhausted);
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        sleep: Some(sleep),
        on_exhausted: Some(Arc::new(move |info| {
            gave_up.lock().unwrap().push((info.chat_id, info.label, info.attempts));
        })),
        ..PostTurnSettlementQueueOptions::default()
    });
    let (_, fails) = flaky(usize::MAX);
    let (after, next) = flaky(0);
    queue.enqueue_sync("c1", "always-fails", fails, PostTurnSettlementTaskOptions::default());
    queue.enqueue_sync("c1", "next-task", next, PostTurnSettlementTaskOptions::default());
    assert!(queue.drain_chat("c1", None).await);
    assert_eq!(*slept.lock().unwrap(), [100, 200, 400, 800, 1_600]);
    assert_eq!(*exhausted.lock().unwrap(), [("c1".to_owned(), "always-fails".to_owned(), 6)]);
    assert_eq!(after.load(Ordering::SeqCst), 1);
    assert_eq!(queue.pending_count(Some("c1")), 0);
}

/// ts: drainChat expedites pending retry backoff so deletion/transfer/shutdown does not stall
#[tokio::test]
async fn a_drain_cuts_a_pending_retry_sleep_short() {
    let started = Arc::new(Notify::new());
    let (aborted, sleep) = abortable_sleep(Arc::clone(&started));
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        max_retries: 3,
        base_delay_ms: 30_000,
        max_delay_ms: 30_000,
        sleep: Some(sleep),
        ..PostTurnSettlementQueueOptions::default()
    });
    let (attempts, task) = flaky(1);
    queue.enqueue_sync("c1", "delayed-retry", task, PostTurnSettlementTaskOptions::default());
    tokio::time::timeout(Duration::from_secs(2), started.notified()).await.expect("the task waits to retry");
    assert!(queue.drain_chat("c1", None).await);
    assert_eq!((attempts.load(Ordering::SeqCst), aborted.load(Ordering::SeqCst)), (2, 1));
}

/// ts: drainChat expedites multiple consecutive retry sleeps while actively draining
#[tokio::test]
async fn a_drain_sends_every_later_retry_at_once() {
    let (aborted, sleep) = abortable_sleep(Arc::default());
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        max_retries: 3,
        base_delay_ms: 30_000,
        max_delay_ms: 30_000,
        sleep: Some(sleep),
        ..PostTurnSettlementQueueOptions::default()
    });
    let (attempts, task) = flaky(3);
    queue.enqueue_sync("c1", "flaky", task, PostTurnSettlementTaskOptions::default());
    assert!(queue.drain_chat("c1", Some(1_000)).await);
    assert_eq!((attempts.load(Ordering::SeqCst), aborted.load(Ordering::SeqCst)), (4, 3));
}

/// ts: drainChat enforces a bounded deadline on hung tasks and cleans up waiters cleanly
#[tokio::test]
async fn a_drain_gives_up_on_a_hung_task_and_a_later_one_sees_it_finish() {
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions::default());
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    queue.enqueue(
        "c1",
        "hung-task",
        Arc::new(move || {
            let gate = Arc::clone(&gate);
            Box::pin(async move {
                gate.notified().await;
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    assert!(!queue.drain_chat("c1", Some(25)).await);
    assert_eq!(queue.pending_count(Some("c1")), 1);
    release.notify_one();
    assert!(queue.drain_chat("c1", Some(1_000)).await);
    assert_eq!(queue.pending_count(Some("c1")), 0);
}

/// Main's `while (queues.size > 0)`: work a draining task adds is part of the flush.
#[tokio::test]
async fn flush_all_also_drains_work_that_joins_while_it_waits() {
    let queue = PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions::default());
    let (ran, late) = flaky(0);
    let late = Arc::new(late);
    let lane = Arc::clone(&queue);
    queue.enqueue_sync(
        "c1",
        "first",
        move || {
            let late = Arc::clone(&late);
            lane.enqueue(
                "c2",
                "late",
                Arc::new(move || {
                    let late = Arc::clone(&late);
                    Box::pin(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        late()
                    })
                }),
                PostTurnSettlementTaskOptions::default(),
            );
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );
    assert!(queue.flush_all(Some(2_000)).await);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(queue.pending_count(None), 0);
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
