//! `main/shared/serial-queue.ts`: a single-lane FIFO for read-modify-write work.
//!
//! The TS queue chains promises, so operations run one at a time in call order and a failed
//! operation never blocks the next. Here callers block on a ticket lock: each call takes the
//! next ticket and runs when its number comes up, so the order is the order of [`SerialQueue::run`]
//! calls, and a panic or error still hands the lane to the next ticket.

use std::sync::{Condvar, Mutex, MutexGuard};

#[derive(Debug, Default)]
struct Tickets {
    next: u64,
    serving: u64,
    running: bool,
}

/// A FIFO lane. Not reentrant: an operation must not call `run` on its own queue.
#[derive(Debug, Default)]
pub struct SerialQueue {
    tickets: Mutex<Tickets>,
    turn: Condvar,
}

fn lock(m: &Mutex<Tickets>) -> MutexGuard<'_, Tickets> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Turn<'a>(&'a SerialQueue);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut t = lock(&self.0.tickets);
        t.serving += 1;
        t.running = false;
        drop(t);
        self.0.turn.notify_all();
    }
}

impl SerialQueue {
    /// An idle queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `operation` after every earlier call has finished (whatever their outcome).
    pub fn run<R>(&self, operation: impl FnOnce() -> R) -> R {
        let mut t = lock(&self.tickets);
        let ticket = t.next;
        t.next += 1;
        while t.serving != ticket {
            t = self.turn.wait(t).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        t.running = true;
        drop(t);
        let _turn = Turn(self);
        operation()
    }

    /// Block until every operation queued so far has finished (`idle()`).
    pub fn idle(&self) {
        let mut t = lock(&self.tickets);
        let target = t.next;
        while t.serving < target {
            t = self.turn.wait(t).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Calls waiting behind the running one (a test seam for ordering checks).
    pub fn waiting(&self) -> u64 {
        let t = lock(&self.tickets);
        (t.next - t.serving).saturating_sub(u64::from(t.running))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::SerialQueue;

    #[test]
    fn runs_in_call_order_and_survives_failures() {
        let queue = Arc::new(SerialQueue::new());
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let first = {
            let (queue, log) = (queue.clone(), log.clone());
            std::thread::spawn(move || {
                queue.run(|| {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    log.lock().unwrap().push(1);
                    Err::<(), _>("boom")
                })
            })
        };
        started_rx.recv().unwrap();
        let second = {
            let (queue, log) = (queue.clone(), log.clone());
            std::thread::spawn(move || queue.run(|| log.lock().unwrap().push(2)))
        };
        while queue.waiting() < 1 {
            std::thread::yield_now();
        }
        release_tx.send(()).unwrap();
        assert!(first.join().unwrap().is_err());
        second.join().unwrap();
        queue.idle();
        assert_eq!(*log.lock().unwrap(), vec![1, 2]);
    }
}
