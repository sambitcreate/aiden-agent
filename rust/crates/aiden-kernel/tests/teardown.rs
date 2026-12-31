//! Rust-only file: the behaviours of main's `main/teardown-registry.test.ts`.
//!
//! port-of: main/teardown-registry.test.ts

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier, Mutex, PoisonError};
use std::time::Duration;

use aiden_kernel::{Kernel, KernelError, KernelHost, TeardownEvent, TeardownOutcome, TeardownStep};
use aiden_keymap::CommandSurface;

/// Never reached in a passing test.
const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(20);

struct App {
    kernel: Kernel<App>,
    log: Arc<Mutex<Vec<&'static str>>>,
    /// Opens a step a test holds shut.
    gate: Option<Receiver<()>>,
    pair: Arc<Barrier>,
}

impl KernelHost for App {
    fn kernel(&self) -> &Kernel<Self> {
        &self.kernel
    }
    fn kernel_mut(&mut self) -> &mut Kernel<Self> {
        &mut self.kernel
    }
}

impl App {
    fn note(&self, what: &'static str) {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).push(what);
    }
    fn log(&self) -> Vec<&'static str> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    fn quit(&mut self) -> Vec<(&'static str, TeardownOutcome)> {
        let mut ended = Vec::new();
        assert!(self.run_teardown(&mut |event| {
            if let TeardownEvent::Finished(label, outcome) = event {
                ended.push((label, outcome));
            }
        }));
        ended
    }
}

fn app(steps: Vec<TeardownStep<App>>) -> (App, Sender<()>) {
    let mut builder = Kernel::builder(CommandSurface::full());
    for step in steps {
        builder.add_teardown_step(step).unwrap_or_else(|error| panic!("add the step: {error}"));
    }
    let (open, gate) = channel();
    let app = App {
        kernel: builder.build().unwrap_or_else(|error| panic!("build the kernel: {error}")),
        log: Arc::default(),
        gate: Some(gate),
        pair: Arc::new(Barrier::new(2)),
    };
    (app, open)
}

/// Work that waits for the test's gate, then notes that it finished.
fn gated(app: &mut App) -> Option<aiden_kernel::TeardownWork> {
    let (gate, log) = (app.gate.take()?, Arc::clone(&app.log));
    Some(Box::new(move || {
        gate.recv_timeout(LONG).ok();
        log.lock().unwrap_or_else(PoisonError::into_inner).push("gated work ended");
    }))
}

/// ts: TeardownRegistry runs steps in ascending numeric order and preserves FIFO within a phase
#[test]
fn steps_run_in_ascending_order_and_first_registered_first_within_one() {
    let (mut app, _open) = app(vec![
        TeardownStep::on_host("final", 100, LONG, |app: &mut App| app.note("final")),
        TeardownStep::on_host("generations-1", 20, LONG, |app: &mut App| app.note("generations-1")),
        TeardownStep::on_worker("listeners", 0, LONG, |app: &mut App| {
            let log = Arc::clone(&app.log);
            Some(Box::new(move || log.lock().unwrap().push("listeners")))
        }),
        TeardownStep::on_host("generations-2", 20, LONG, |app: &mut App| app.note("generations-2")),
    ]);
    let order = ["listeners", "generations-1", "generations-2", "final"];
    assert_eq!(app.kernel.teardown.pending(), order);
    assert_eq!(app.quit(), order.map(|label| (label, TeardownOutcome::Done)));
    assert_eq!(app.log(), order);
}

/// ts: TeardownRegistry runs parallelGroup steps concurrently within a phase
#[test]
fn a_group_runs_at_the_same_time() {
    // Each half passes the barrier only while the other is running too.
    let meet = |app: &mut App| -> Option<aiden_kernel::TeardownWork> {
        let pair = Arc::clone(&app.pair);
        Some(Box::new(move || {
            pair.wait();
        }))
    };
    let (mut app, _open) = app(vec![
        TeardownStep::on_worker("browser", 90, LONG, meet).in_group("subsystems"),
        TeardownStep::on_host("images", 90, LONG, |app: &mut App| app.note("images")),
        TeardownStep::on_worker("devices", 90, LONG, meet).in_group("subsystems"),
    ]);
    assert_eq!(
        app.quit(),
        [("browser", TeardownOutcome::Done), ("devices", TeardownOutcome::Done), ("images", TeardownOutcome::Done)]
    );
}

// rust-only: main's step deadline cases: a hung or failing step never stops the ones after it.
/// ts: TeardownRegistry enforces per-step deadlines and reports hooks and outcomes
#[test]
fn a_hung_or_panicking_step_does_not_stop_the_rest() {
    let (mut app, open) = app(vec![
        TeardownStep::on_worker("hung", 0, SHORT, gated),
        TeardownStep::on_worker("worker panics", 10, LONG, |_| Some(Box::new(|| panic!("the service broke")))),
        TeardownStep::on_host("host panics", 20, LONG, |_| panic!("the window broke")),
        TeardownStep::on_worker("never started", 30, LONG, |_| None),
        TeardownStep::on_host("flush", 100, LONG, |app: &mut App| app.note("flush")),
    ]);
    assert_eq!(
        app.quit(),
        [
            ("hung", TeardownOutcome::TimedOut),
            ("worker panics", TeardownOutcome::Failed),
            ("host panics", TeardownOutcome::Failed),
            ("never started", TeardownOutcome::Skipped),
            ("flush", TeardownOutcome::Done),
        ]
    );
    assert_eq!(app.log(), ["flush"]);
    drop(open);
}

// rust-only: main's final flush waits for abandoned steps, up to its cap.
/// ts: TeardownRegistry afterAbandonedSteps waits for timed-out steps to settle before final flush
#[test]
fn the_final_flush_lets_a_late_step_finish_first() {
    let (mut late, open) = app(vec![
        TeardownStep::on_worker("slow", 0, SHORT, gated),
        TeardownStep::on_host("flush", 100, LONG, |app: &mut App| app.note("flush")).after_abandoned(),
    ]);
    // The slow step ends once it has run out of time, before the flush gives up on it.
    let mut opened = Some(open);
    late.run_teardown(&mut |event| {
        if event == TeardownEvent::Finished("slow", TeardownOutcome::TimedOut) {
            opened.take().unwrap().send(()).unwrap();
        }
    });
    assert_eq!(late.log(), ["gated work ended", "flush"]);

    let (mut stuck, open) = app(vec![
        TeardownStep::on_worker("stuck", 0, SHORT, gated),
        TeardownStep::on_host("flush", 100, LONG, |app: &mut App| app.note("flush")).after_abandoned(),
    ]);
    stuck.quit();
    assert_eq!(stuck.log(), ["flush"], "a step that never ends cannot hold the flush");
    drop(open);
}

// rust-only: main's late registrations run in their order's place among the steps that are left.
/// ts: TeardownRegistry absorbs late registrations during and after runAll()
#[test]
fn a_step_registered_during_the_teardown_still_runs_in_order() {
    let (mut app, _open) = app(vec![
        TeardownStep::on_host("first", 10, LONG, |app: &mut App| {
            for step in [
                TeardownStep::on_host("late", 50, LONG, |app: &mut App| app.note("late")),
                TeardownStep::on_host("overdue", 0, LONG, |app: &mut App| app.note("overdue")),
            ] {
                app.kernel.teardown.register(step).unwrap();
            }
        }),
        TeardownStep::on_host("last", 100, LONG, |app: &mut App| app.note("last")),
    ]);
    app.quit();
    assert_eq!(app.log(), ["overdue", "late", "last"]);
}

// rust-only: main's "runAll is single-flight" case.
#[test]
fn a_second_quit_runs_nothing() {
    let (mut app, _open) = app(vec![TeardownStep::on_host("flush", 0, LONG, |app: &mut App| {
        app.note("flush");
        // A quit asked for again while quitting.
        assert!(!app.run_teardown(&mut |_| {}));
    })]);
    assert!(!app.kernel.teardown.has_begun());
    assert_eq!(app.quit(), [("flush", TeardownOutcome::Done)]);
    assert!(app.kernel.teardown.has_begun());
    assert!(!app.run_teardown(&mut |_| panic!("nothing runs again")));
    assert_eq!(app.log(), ["flush"]);
}

#[test]
fn a_label_names_one_step() {
    let mut builder = Kernel::<App>::builder(CommandSurface::full());
    builder.add_teardown_step(TeardownStep::on_host("analytics", 50, LONG, |_| {})).unwrap();
    let again = builder.add_teardown_step(TeardownStep::on_host("analytics", 60, LONG, |_| {}));
    assert_eq!(again.err(), Some(KernelError::DuplicateTeardownStep("analytics")));
}

// rust-only: main's "SHUTDOWN_HARD_CEILING_MS" derivation.
/// ts: SHUTDOWN_HARD_CEILING_MS is derived above the worst-case sum of registered step budgets
#[test]
fn the_worst_case_adds_serial_steps_and_only_the_slowest_of_a_group() {
    let secs = Duration::from_secs;
    let (app, _open) = app(vec![
        TeardownStep::on_host("generations", 20, secs(7), |_| {}),
        TeardownStep::on_worker("browser", 90, secs(3), |_| None).in_group("subsystems"),
        TeardownStep::on_worker("devices", 90, secs(8), |_| None).in_group("subsystems"),
        TeardownStep::on_host("flush", 100, secs(3), |_| {}).after_abandoned(),
    ]);
    assert_eq!(app.kernel.teardown.worst_case(), secs(7 + 8 + 3) + Duration::from_millis(500));
}
