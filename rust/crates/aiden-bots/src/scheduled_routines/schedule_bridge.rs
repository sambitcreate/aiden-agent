//! The way from the synchronous routine service into the asynchronous `aiden-schedule`.

use std::sync::OnceLock;

/// Runs `fut`, a call into the schedule store or service, to its end from synchronous code.
#[allow(clippy::expect_used, reason = "initializing the sync-to-async schedule bridge runtime")]
pub(super) fn run_schedule_future<F: std::future::Future + Send>(fut: F) -> F::Output
where
    F::Output: Send,
{
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("aiden-bots schedule bridge runtime")
    });
    crate::blocking::blocking_here(|| rt.block_on(fut))
}

#[cfg(test)]
mod tests {
    use std::future::{Future as _, poll_fn};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::task::Poll;
    use std::time::Duration;

    use tokio::sync::{Mutex, oneshot};

    /// rust-only: the call into the schedule waits behind a task that this very worker woke, as when it
    /// just let go of the store and the next in line got it. That task has to run for the call to end.
    #[test]
    fn a_schedule_call_ends_when_the_worker_it_blocks_had_just_woken_who_is_before_it() {
        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let work = runtime.spawn(async {
                let store = Arc::new(Mutex::new(()));
                let held = Arc::clone(&store).lock_owned().await;
                let (queued, in_line) = oneshot::channel();
                let next = Arc::clone(&store);
                let next = tokio::spawn(async move {
                    let mut turn = std::pin::pin!(next.lock());
                    let first = poll_fn(|cx| Poll::Ready(turn.as_mut().poll(cx).is_pending())).await;
                    queued.send(first).unwrap();
                    drop(turn.await);
                });
                assert!(in_line.await.unwrap());
                drop(held);
                super::run_schedule_future(async { drop(store.lock().await) });
                next.await.unwrap();
            });
            runtime.block_on(work).unwrap();
            done.send(()).unwrap();
        });
        ended.recv_timeout(Duration::from_secs(20)).expect("the call into the schedule never ended");
    }
}
