//! port-of: main/services/follow-through/chat-settlement.test.ts
//!
//! When a quiet chat's opted-in jobs stop. Time is faked; the job registry is a small stand-in
//! that records which chats were asked to stop, since the real stop (process groups and the
//! `chat-settled` reason) is covered with real processes in `background_jobs.rs`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::chat_settlement::{ChatSettlement, ChatSettlementOptions};
use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunRegistry};

use crate::fake_timers::FakeTimers;

const MINUTE: f64 = 60_000.0;

type Chats = Arc<Mutex<HashSet<String>>>;

struct Harness {
    timers: FakeTimers,
    settlement: Arc<ChatSettlement>,
    stoppable: Chats,
    busy: Chats,
    stopped: Arc<Mutex<Vec<String>>>,
}

fn chats(ids: &[&str]) -> Chats {
    Arc::new(Mutex::new(ids.iter().map(|id| (*id).to_owned()).collect()))
}

fn harness(stoppable: &[&str], busy: &[&str]) -> Harness {
    let timers = FakeTimers::default();
    let (stoppable, busy) = (chats(stoppable), chats(busy));
    let stopped = Arc::new(Mutex::new(Vec::new()));
    let settlement = ChatSettlement::new(ChatSettlementOptions {
        has_stoppable_jobs: {
            let stoppable = Arc::clone(&stoppable);
            Arc::new(move |chat_id| stoppable.lock().unwrap().contains(chat_id))
        },
        is_chat_busy: {
            let busy = Arc::clone(&busy);
            Arc::new(move |chat_id| busy.lock().unwrap().contains(chat_id))
        },
        stop_settled: {
            let (stopped, stoppable) = (Arc::clone(&stopped), Arc::clone(&stoppable));
            Arc::new(move |chat_id| {
                stopped.lock().unwrap().push(chat_id.to_owned());
                stoppable.lock().unwrap().remove(chat_id);
                Ok(())
            })
        },
        schedule: timers.schedule(),
        log: None,
    });
    Harness { timers, settlement, stoppable, busy, stopped }
}

impl Harness {
    fn stopped(&self) -> Vec<String> {
        self.stopped.lock().unwrap().clone()
    }

    fn advance(&self, ms: f64) {
        self.timers.tick(ms);
    }

    fn registry(&self, max_runs: usize) -> HostRunRegistry {
        let clock = AtomicUsize::new(0);
        let registry = HostRunRegistry::new(Arc::new(move || (clock.fetch_add(1, Ordering::SeqCst) + 1) as f64))
            .with_max_runs(max_runs);
        let settlement = Arc::clone(&self.settlement);
        // The returned closure unsubscribes only when called.
        drop(registry.on_change(Arc::new(move |run, removed| settlement.host_run_changed(run, removed))));
        registry
    }
}

/// ts: an opted-in job stops twenty minutes after the chat's answer ends, not before
#[test]
fn an_opted_in_job_stops_twenty_minutes_after_the_answer_ends() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_started("chat-1", "run-1");
    h.advance(30.0 * MINUTE);
    assert!(h.stopped().is_empty(), "nothing stops while the answer runs");
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(20.0 * MINUTE - 1.0);
    assert!(h.stopped().is_empty());
    h.advance(1.0);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: a new answer cancels the window, and its end starts a fresh one
#[test]
fn a_new_answer_cancels_the_window_and_its_end_starts_a_fresh_one() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_started("chat-1", "run-1");
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(15.0 * MINUTE);
    h.settlement.run_started("chat-1", "run-2");
    h.advance(30.0 * MINUTE);
    assert!(h.stopped().is_empty(), "a running answer keeps the jobs");
    h.settlement.run_ended("chat-1", "run-2");
    h.advance(19.0 * MINUTE);
    assert!(h.stopped().is_empty(), "the window restarted when the second answer ended");
    h.advance(MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: the chat is quiet only once all of its answers have ended
#[test]
fn the_chat_is_quiet_only_once_all_answers_ended() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_started("chat-1", "run-1");
    h.settlement.run_started("chat-1", "run-2");
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(40.0 * MINUTE);
    assert!(h.stopped().is_empty());
    h.settlement.run_ended("chat-1", "run-2");
    h.advance(20.0 * MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: a chat without opted-in jobs is never stopped
#[test]
fn a_chat_without_opted_in_jobs_is_never_stopped() {
    let h = harness(&[], &[]);
    h.settlement.run_started("chat-1", "run-1");
    h.settlement.run_ended("chat-1", "run-1");
    h.settlement.jobs_changed("chat-1");
    h.advance(5.0 * 60.0 * MINUTE);
    assert!(h.stopped().is_empty());
    assert!(!h.settlement.is_armed("chat-1"));
}

/// ts: the person reading a job's output starts the window over; their absence does not
#[test]
fn reading_a_jobs_output_starts_the_window_over() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(18.0 * MINUTE);
    h.settlement.person_active("chat-1");
    h.advance(18.0 * MINUTE);
    assert!(h.stopped().is_empty(), "reading restarted the window");
    h.advance(2.0 * MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: reading output while an answer runs does not start a window early
#[test]
fn reading_output_while_an_answer_runs_starts_no_window() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_started("chat-1", "run-1");
    h.settlement.person_active("chat-1");
    h.advance(60.0 * MINUTE);
    assert!(h.stopped().is_empty());
    assert!(!h.settlement.is_armed("chat-1"));
}

/// ts: a chat that is still busy without a running answer waits another window
#[test]
fn a_busy_chat_without_a_running_answer_waits_another_window() {
    let h = harness(&["chat-1"], &["chat-1"]);
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(20.0 * MINUTE);
    assert!(h.stopped().is_empty(), "a follow-up waiting to be answered keeps the jobs");
    assert!(h.settlement.is_armed("chat-1"));
    h.busy.lock().unwrap().remove("chat-1");
    h.advance(20.0 * MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: a job started outside an answer arms the window; the last opted-in job ending clears it
#[test]
fn a_job_started_outside_an_answer_arms_the_window() {
    let h = harness(&[], &[]);
    h.stoppable.lock().unwrap().insert("chat-1".to_owned());
    h.settlement.jobs_changed("chat-1");
    assert!(h.settlement.is_armed("chat-1"));
    h.stoppable.lock().unwrap().remove("chat-1");
    h.settlement.jobs_changed("chat-1");
    assert!(!h.settlement.is_armed("chat-1"));
    h.advance(60.0 * MINUTE);
    assert!(h.stopped().is_empty());
}

/// ts: other output from the jobs does not restart a running window
#[test]
fn other_output_does_not_restart_a_running_window() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_ended("chat-1", "run-1");
    h.advance(10.0 * MINUTE);
    h.settlement.jobs_changed("chat-1");
    h.advance(10.0 * MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: deleting a chat clears its window, and other chats keep theirs
#[test]
fn deleting_a_chat_clears_only_its_window() {
    let h = harness(&["chat-1", "chat-2"], &[]);
    h.settlement.run_ended("chat-1", "run-1");
    h.settlement.run_ended("chat-2", "run-2");
    h.settlement.clear("chat-1");
    h.advance(20.0 * MINUTE);
    assert_eq!(h.stopped(), ["chat-2"]);
}

/// ts: a stop that could not be confirmed is tried again after another window
#[test]
fn an_unconfirmed_stop_is_tried_again_after_another_window() {
    let timers = FakeTimers::default();
    let attempts = Arc::new(AtomicUsize::new(0));
    let (has, stop) = (Arc::clone(&attempts), Arc::clone(&attempts));
    let settlement = ChatSettlement::new(ChatSettlementOptions {
        has_stoppable_jobs: Arc::new(move |_| has.load(Ordering::SeqCst) < 2),
        is_chat_busy: Arc::new(|_| false),
        stop_settled: Arc::new(move |_| {
            if stop.fetch_add(1, Ordering::SeqCst) == 0 { Err("could not confirm".to_owned()) } else { Ok(()) }
        }),
        schedule: timers.schedule(),
        log: None,
    });
    settlement.run_ended("chat-1", "run-1");
    timers.tick(20.0 * MINUTE);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert!(settlement.is_armed("chat-1"));
    timers.tick(20.0 * MINUTE);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(!settlement.is_armed("chat-1"));
}

/// ts: after quitting nothing is stopped for being quiet, and a new launch starts with no windows
#[test]
fn quitting_stops_nothing_and_a_new_launch_has_no_windows() {
    let h = harness(&["chat-1"], &[]);
    h.settlement.run_ended("chat-1", "run-1");
    h.settlement.shutdown();
    h.settlement.run_ended("chat-1", "run-2");
    h.settlement.jobs_changed("chat-1");
    h.advance(60.0 * MINUTE);
    assert!(h.stopped().is_empty());
    let relaunched = harness(&["chat-1"], &[]);
    assert!(!relaunched.settlement.is_armed("chat-1"), "windows are not saved across a restart");
    relaunched.advance(60.0 * MINUTE);
    assert!(relaunched.stopped().is_empty());
}

/// ts: an answer evicted from a full run registry still lets the chat settle, a full window after it goes idle
#[test]
fn an_evicted_answer_still_lets_the_chat_settle() {
    let h = harness(&["chat-1"], &["chat-1"]);
    let registry = h.registry(2);
    registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    registry.begin("run-2", "chat-2", HostRunOrigin::Renderer);
    registry.begin("run-3", "chat-3", HostRunOrigin::Renderer);
    assert!(registry.summary("run-1").is_none(), "the registry evicted chat-1's running answer to make room");

    h.advance(60.0 * MINUTE);
    assert!(h.stopped().is_empty(), "nothing stops while the evicted answer is still running");

    // The answer ends, but the registry no longer knows the run and reports nothing.
    h.busy.lock().unwrap().remove("chat-1");
    registry.settle("run-1");
    h.advance(20.0 * MINUTE);
    assert!(h.stopped().is_empty(), "the quiet window is a full twenty minutes from when the chat went idle");
    h.advance(MINUTE);
    assert_eq!(h.stopped(), ["chat-1"]);
}

/// ts: a run that ended before the registry dropped it does not delay its chat's window
#[test]
fn a_run_that_ended_before_it_was_dropped_does_not_delay_the_window() {
    let h = harness(&["chat-1"], &[]);
    let registry = h.registry(1);
    registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
    registry.settle("run-1");
    registry.begin("run-2", "chat-2", HostRunOrigin::Renderer);
    assert!(registry.summary("run-1").is_none(), "the ended run was dropped to make room");
    h.advance(20.0 * MINUTE - 1.0);
    assert!(h.stopped().is_empty());
    h.advance(1.0);
    assert_eq!(h.stopped(), ["chat-1"]);
}
