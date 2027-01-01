//! Rust-only: the window goes on while work outside it is held up. main leaves all of this to its
//! main process and draws what is under way. Each fake here holds its answer until the test lets
//! it go; one that is never let go gives up by itself, which is what a window waiting for it sees.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use aiden_e2e::{AppHarness, Stopwatch};

mod background_jobs;
#[cfg(target_os = "macos")]
mod computer_use;
mod dictation;
mod git_remote;
mod remote_access;
mod steer;
mod workspaces;

/// How long a held answer waits to be let go.
const GIVES_UP_AFTER: Duration = Duration::from_secs(6);

/// Something outside the window that answers when the test says so.
#[derive(Default)]
pub struct Held {
    holding: AtomicBool,
    waiting: AtomicUsize,
    gave_up: AtomicBool,
}

impl Held {
    pub fn hold(&self) {
        self.holding.store(true, Ordering::SeqCst);
    }

    pub fn let_go(&self) {
        self.holding.store(false, Ordering::SeqCst);
    }

    /// Someone waits for the answer now.
    pub fn asked(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }

    /// Nobody let the answer go: the window waited for it.
    pub fn gave_up(&self) -> bool {
        self.gave_up.load(Ordering::SeqCst)
    }

    /// Waits to be let go, on the thread that asks.
    pub fn answer(&self) {
        let since = Stopwatch::start();
        self.waiting.fetch_add(1, Ordering::SeqCst);
        while self.holding.load(Ordering::SeqCst) {
            if since.passed(GIVES_UP_AFTER) {
                self.gave_up.store(true, Ordering::SeqCst);
                self.let_go();
            }
            aiden_e2e::pause(Duration::from_millis(5));
        }
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }

    /// [`Self::answer`] for a task.
    pub async fn answer_later(&self) {
        let since = Stopwatch::start();
        self.waiting.fetch_add(1, Ordering::SeqCst);
        while self.holding.load(Ordering::SeqCst) {
            if since.passed(GIVES_UP_AFTER) {
                self.gave_up.store(true, Ordering::SeqCst);
                self.let_go();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }

    /// `step` on the window is over while the answer is still held.
    #[track_caller]
    pub fn window_goes_on(&self, app: &mut AppHarness, what: &str, step: impl FnOnce(&mut AppHarness)) {
        let took = timed(app, what, step);
        assert!(!self.gave_up.load(Ordering::SeqCst), "the window stood still for {took:?}: {what}");
    }
}

/// How long the window took for `step`.
pub fn timed(app: &mut AppHarness, what: &str, step: impl FnOnce(&mut AppHarness)) -> Duration {
    let since = Stopwatch::start();
    step(app);
    let took = since.elapsed();
    eprintln!("window: {what}: {} ms", took.as_millis());
    took
}
