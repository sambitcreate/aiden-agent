//! Work whose concurrent callers share one run: `ps` scans and process-group ledger writes
//! (main #1119).

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// Runs blocking work so that callers arriving together share it.
///
/// A caller only accepts a run that began after it asked: a run already in progress may have
/// looked before the caller's change, so everyone who arrives during it shares the next one.
pub struct Coalesced<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

struct State<T> {
    running: bool,
    started: u64,
    /// The latest finished run, by its number in `started`.
    finished: Option<(u64, T)>,
}

impl<T: Clone> Default for Coalesced<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Coalesced<T> {
    /// No run yet.
    pub const fn new() -> Self {
        Self { state: Mutex::new(State { running: false, started: 0, finished: None }), changed: Condvar::new() }
    }

    /// The result of a run of `work` that began after this call. Blocks the calling thread.
    pub fn run(&self, work: impl FnOnce() -> T) -> T {
        let mut state = self.lock();
        let wanted = state.started + 1;
        loop {
            if let Some((_, result)) = state.finished.as_ref().filter(|(number, _)| *number >= wanted) {
                return result.clone();
            }
            if !state.running {
                break;
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        state.running = true;
        state.started += 1;
        let number = state.started;
        drop(state);
        // Runs even if `work` panics, so a waiting caller takes over instead of hanging.
        let ended = Ended(self);
        let result = work();
        self.lock().finished = Some((number, result.clone()));
        drop(ended);
        result
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Ended<'a, T: Clone>(&'a Coalesced<T>);

impl<T: Clone> Drop for Ended<'_, T> {
    fn drop(&mut self) {
        self.0.lock().running = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn callers_arriving_during_a_run_share_the_next_one() {
        let shared = Coalesced::new();
        let runs = AtomicUsize::new(0);
        let run = || runs.fetch_add(1, Ordering::SeqCst) + 1;
        let (entered, first_is_running) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let asked = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                shared.run(move || {
                    let number = run();
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    number
                })
            });
            first_is_running.recv().unwrap();
            let (shared, runs, asked) = (&shared, &runs, &asked);
            let late: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(move || {
                        asked.fetch_add(1, Ordering::SeqCst);
                        shared.run(|| runs.fetch_add(1, Ordering::SeqCst) + 1)
                    })
                })
                .collect();
            while asked.load(Ordering::SeqCst) < 4 {
                std::thread::yield_now();
            }
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap(), 1);
            for caller in late {
                assert!(caller.join().unwrap() >= 2, "a run that began before the call is never its answer");
            }
        });
        assert!(runs.load(Ordering::SeqCst) < 5, "callers that wait together share a run");
        assert_eq!(shared.run(run), runs.load(Ordering::SeqCst), "a later caller gets a fresh run");
    }

    #[test]
    fn a_panicking_run_does_not_strand_the_next_caller() {
        let shared = Coalesced::new();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            shared.run(|| -> u8 { panic!("the work failed") })
        }));
        assert!(panicked.is_err());
        assert_eq!(shared.run(|| 7), 7);
    }
}
