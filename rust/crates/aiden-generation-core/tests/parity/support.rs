//! Test support: a tiny single-threaded executor for the async ports (no async runtime in
//! this crate), and small JSON helpers.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use aiden_generation_core::runtime_events::Spawn;

type Task = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Spawned tasks, polled by [`block_on`] and [`Executor::run_until_stalled`].
#[derive(Clone, Default)]
pub struct Executor {
    tasks: Arc<Mutex<Vec<Task>>>,
}

impl Spawn for Executor {
    fn spawn(&self, task: Task) {
        self.tasks.lock().unwrap().push(task);
    }
}

impl Executor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Polls every spawned task once; returns whether any finished.
    fn poll_tasks(&self, cx: &mut Context<'_>) -> bool {
        let tasks: Vec<Task> = std::mem::take(&mut *self.tasks.lock().unwrap());
        let mut progressed = false;
        let mut pending = Vec::new();
        for mut task in tasks {
            match task.as_mut().poll(cx) {
                Poll::Ready(()) => progressed = true,
                Poll::Pending => pending.push(task),
            }
        }
        let mut guard = self.tasks.lock().unwrap();
        pending.append(&mut guard);
        *guard = pending;
        progressed
    }

    /// Polls spawned tasks until none can make progress (`setImmediate` in the TS tests).
    pub fn run_until_stalled(&self) {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..64 {
            self.poll_tasks(&mut cx);
        }
    }

    /// Runs `future` to completion, polling spawned tasks alongside it.
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..100_000 {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
            self.poll_tasks(&mut cx);
        }
        panic!("future never completed");
    }
}

/// Runs a future with no spawned work.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    Executor::new().block_on(future)
}
