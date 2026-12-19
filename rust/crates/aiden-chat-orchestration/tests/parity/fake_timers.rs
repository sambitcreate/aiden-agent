//! A hand-driven clock and `setTimeout` (`mock.timers`) for the follow-through services.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::answering_runs::Schedule;

type Pending = (u64, f64, Box<dyn FnOnce() + Send>);

#[derive(Default)]
struct Inner {
    now: f64,
    next: u64,
    pending: Vec<Pending>,
}

#[derive(Clone, Default)]
pub struct FakeTimers(Arc<Mutex<Inner>>);

impl FakeTimers {
    pub fn at(now: f64) -> Self {
        Self(Arc::new(Mutex::new(Inner { now, ..Inner::default() })))
    }

    pub fn now(&self) -> f64 {
        self.0.lock().unwrap().now
    }

    pub fn clock(&self) -> Arc<dyn Fn() -> f64 + Send + Sync> {
        let me = self.clone();
        Arc::new(move || me.now())
    }

    pub fn schedule(&self) -> Schedule {
        let me = self.clone();
        Arc::new(move |delay: Duration, run| {
            let id = {
                let mut inner = me.0.lock().unwrap();
                inner.next += 1;
                let due = inner.now + delay.as_secs_f64() * 1_000.0;
                let id = inner.next;
                inner.pending.push((id, due, run));
                id
            };
            let me = me.clone();
            Box::new(move || me.0.lock().unwrap().pending.retain(|(pending, _, _)| *pending != id))
        })
    }

    /// Moves time forward, running each timer at the moment it is due.
    pub fn tick(&self, ms: f64) {
        let end = self.now() + ms;
        loop {
            let run = {
                let mut inner = self.0.lock().unwrap();
                let due = inner
                    .pending
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, due, _))| *due <= end)
                    .min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
                    .map(|(index, _)| index);
                let Some(index) = due else {
                    inner.now = end;
                    return;
                };
                let (_, due, run) = inner.pending.remove(index);
                inner.now = due;
                run
            };
            run();
        }
    }
}
