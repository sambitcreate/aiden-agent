//! port-of: main/shared/concurrency.test.ts

use std::cell::{Cell, RefCell};
use std::time::Duration;

use aiden_schedule::server_requests::ask_servers;
use tokio::time::{Instant, sleep};

/// Ask servers that take this long: what was asked, how many at most at once, the answers and the time.
async fn ask(millis: &[u64]) -> (Vec<usize>, usize, Vec<usize>, u128) {
    let (asked, now, most) = (RefCell::new(Vec::new()), Cell::new(0), Cell::new(0));
    let began = Instant::now();
    let answers = ask_servers(millis.iter().enumerate(), async |(index, millis)| {
        asked.borrow_mut().push(index);
        now.set(now.get() + 1);
        most.set(most.get().max(now.get()));
        sleep(Duration::from_millis(*millis)).await;
        now.set(now.get() - 1);
        index
    })
    .await;
    (asked.into_inner(), most.get(), answers, began.elapsed().as_millis())
}

/// ts: mapWithConcurrency enforces concurrency cap and preserves input index order
#[tokio::test(start_paused = true)]
async fn four_servers_take_one_servers_time_and_answer_in_order() {
    assert_eq!(ask(&[100; 4]).await, (vec![0, 1, 2, 3], 4, vec![0, 1, 2, 3], 100));
    let (asked, most, answers, took) = ask(&[400, 200, 300, 100, 100, 100, 100]).await;
    assert_eq!((asked, most, took), (vec![0, 1, 2, 3, 4, 5, 6], 4, 400));
    assert_eq!(answers, [0, 1, 2, 3, 4, 5, 6]);
}

/// ts: mapWithConcurrency returns empty array for empty input
#[tokio::test]
async fn no_servers_are_no_question() {
    assert_eq!(ask(&[]).await, (vec![], 0, vec![], 0));
}

/// A place is taken again as soon as it is free, so a silent server holds up only itself.
#[tokio::test(start_paused = true)]
async fn a_silent_server_does_not_hold_up_the_others() {
    let answered = RefCell::new(Vec::new());
    let all = ask_servers(0..20, async |index| {
        if index == 0 {
            std::future::pending::<()>().await;
        }
        sleep(Duration::from_millis(100)).await;
        answered.borrow_mut().push(index);
    });
    assert!(tokio::time::timeout(Duration::from_millis(701), all).await.is_err());
    assert_eq!(answered.into_inner(), (1..20).collect::<Vec<_>>());
}
