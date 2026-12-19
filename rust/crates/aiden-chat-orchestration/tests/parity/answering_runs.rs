//! port-of: main/services/follow-through/answering-runs.test.ts
//!
//! When a chat counts as answering, which decides whether the viewer's own pull request comment
//! is the agent's echo. Runs come from a real, small host run registry; time and timers are faked.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::answering_runs::AnsweringRuns;
use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunRegistry};

use crate::fake_timers::FakeTimers;

const MINUTE: f64 = 60_000.0;
/// `Date.UTC(2026, 10, 11, 12, 0, 0)`.
const START: f64 = 1_794_398_400_000.0;

struct Harness {
    timers: FakeTimers,
    busy: Arc<Mutex<HashSet<String>>>,
    answering: Arc<AnsweringRuns>,
    registry: HostRunRegistry,
}

fn harness(max_runs: usize) -> Harness {
    let timers = FakeTimers::at(START);
    let busy = Arc::new(Mutex::new(HashSet::new()));
    let is_busy = Arc::clone(&busy);
    let answering = AnsweringRuns::new(
        Arc::new(move |chat_id: &str| is_busy.lock().unwrap().contains(chat_id)),
        timers.clock(),
        timers.schedule(),
    );
    let registry = HostRunRegistry::new(timers.clock()).with_max_runs(max_runs);
    let listener = Arc::clone(&answering);
    // The returned closure unsubscribes only when called.
    drop(registry.on_change(Arc::new(move |run, removed| listener.host_run_changed(run, removed))));
    Harness { timers, busy, answering, registry }
}

impl Harness {
    fn begin(&self, run_id: &str, chat_id: &str) {
        self.registry.begin(run_id, chat_id, HostRunOrigin::Renderer);
        self.timers.tick(1.0);
    }

    fn now(&self) -> f64 {
        self.timers.now()
    }
}

/// ts: an answer evicted while running keeps the agent's comments its own until the chat goes idle
#[test]
fn an_evicted_answer_stays_its_own_until_the_chat_goes_idle() {
    let h = harness(2);
    h.busy.lock().unwrap().insert("chat-1".to_owned());
    h.begin("run-1", "chat-1");
    h.begin("run-2", "chat-2");
    h.begin("run-3", "chat-3");
    assert!(h.registry.summary("run-1").is_none(), "the registry evicted chat-1's running answer");

    h.timers.tick(30.0 * MINUTE);
    assert!(h.answering.was_answering("chat-1", h.now()), "a comment the answer posts now is its own");

    // The answer ends; the registry no longer knows the run and reports nothing.
    h.busy.lock().unwrap().remove("chat-1");
    let ended_at = h.now();
    h.timers.tick(MINUTE);
    assert!(h.answering.was_answering("chat-1", ended_at), "comments posted while it ran stay its own");
    h.timers.tick(10.0 * MINUTE);
    assert!(
        !h.answering.was_answering("chat-1", h.now()),
        "once the chat is idle, a later comment is the person's again"
    );
}

/// ts: a finished answer counts from its start to its end, with a minute's slack
#[test]
fn a_finished_answer_counts_from_start_to_end_with_slack() {
    let h = harness(4);
    let started_at = h.now();
    h.begin("run-1", "chat-1");
    h.timers.tick(5.0 * MINUTE);
    h.registry.settle("run-1");
    let ended_at = h.now();
    h.timers.tick(10.0 * MINUTE);
    assert!(h.answering.was_answering("chat-1", started_at + 2.0 * MINUTE));
    assert!(h.answering.was_answering("chat-1", ended_at + MINUTE / 2.0));
    assert!(!h.answering.was_answering("chat-1", ended_at + 2.0 * MINUTE));
    assert!(!h.answering.was_answering("chat-2", started_at + 2.0 * MINUTE), "other chats were not answering");
}

/// ts: deleting a chat forgets an evicted answer that was still running
#[test]
fn deleting_a_chat_forgets_an_evicted_answer() {
    let h = harness(1);
    h.busy.lock().unwrap().insert("chat-1".to_owned());
    h.begin("run-1", "chat-1");
    h.begin("run-2", "chat-2");
    h.answering.delete_chat("chat-1");
    h.timers.tick(5.0 * MINUTE);
    assert!(!h.answering.was_answering("chat-1", h.now()));
}
