//! port-of: main/services/pi-managed-run-state.test.ts

use aiden_generation_core::managed_run::{
    INITIAL_PI_MANAGED_RUN_STATE, PiManagedRunEvent, PiManagedRunState, QueueBlock, QueueGate, StopState,
    pi_managed_queue_block, transition_pi_managed_run,
};

use PiManagedRunEvent::*;

fn run_from(events: &[PiManagedRunEvent], from: PiManagedRunState) -> PiManagedRunState {
    events.iter().fold(from, |state, event| transition_pi_managed_run(state, *event))
}

fn run(events: &[PiManagedRunEvent]) -> PiManagedRunState {
    run_from(events, INITIAL_PI_MANAGED_RUN_STATE)
}

/// ts: queued input is accepted only between agent start and a closing event
#[test]
fn queued_input_is_accepted_only_between_agent_start_and_a_closing_event() {
    let block = |events: &[PiManagedRunEvent]| pi_managed_queue_block(&run(events), false);
    assert_eq!(block(&[]), Some(QueueBlock::NotActive));
    assert_eq!(block(&[RunStarted]), Some(QueueBlock::NotActive));
    assert_eq!(block(&[RunStarted, AgentStarted]), None);
    assert_eq!(block(&[RunStarted, AgentStarted, QueueClosed]), Some(QueueBlock::NotActive));
    assert_eq!(block(&[RunStarted, AgentStarted, RunSettled]), Some(QueueBlock::NotActive));
}

/// ts: a disposed harness takes no input from a live run
#[test]
fn a_disposed_harness_takes_no_input_from_a_live_run() {
    assert_eq!(pi_managed_queue_block(&run(&[RunStarted, AgentStarted]), true), Some(QueueBlock::NotActive));
}

/// ts: a Stop before the run starts cancels that run once, not the one after
#[test]
fn a_stop_before_the_run_starts_cancels_that_run_once_not_the_one_after() {
    let stopped = run(&[StopRequested, RunStarted, AgentStarted]);
    assert_eq!(stopped.stop, StopState::Requested);
    assert_eq!(stopped.queue, QueueGate::Closed, "A stopped run never opens its queue");
    let next = run_from(&[RunSettled, RunStarted, AgentStarted], stopped);
    assert_eq!(next.stop, StopState::None);
    assert_eq!(pi_managed_queue_block(&next, false), None);
}

/// ts: a Stop during a run does not carry into the next one
#[test]
fn a_stop_during_a_run_does_not_carry_into_the_next_one() {
    let state = run(&[RunStarted, AgentStarted, StopRequested, RunSettled, RunStarted]);
    assert_eq!(state.stop, StopState::None);
}

/// ts: a parent abort reports cancelled while the queue is still open
#[test]
fn a_parent_abort_reports_cancelled_while_the_queue_is_still_open() {
    let state = run(&[RunStarted, AgentStarted, ParentAborted]);
    assert_eq!(pi_managed_queue_block(&state, false), Some(QueueBlock::Cancelled));
}

/// ts: reset forgets a Stop that never reached a run
#[test]
fn reset_forgets_a_stop_that_never_reached_a_run() {
    let state = run(&[StopRequested, Reset, RunStarted]);
    assert_eq!(state.stop, StopState::None);
}

/// ts: a shutdown is recorded for one finish only
#[test]
fn a_shutdown_is_recorded_for_one_finish_only() {
    let stopping = run(&[RunStarted, ShutdownRequested, StopRequested]);
    assert!(stopping.shutdown_interrupted);
    assert!(!run_from(&[ShutdownRecorded], stopping).shutdown_interrupted);
}

/// ts: generated event orders never admit input after a Stop in the same run
#[test]
fn generated_event_orders_never_admit_input_after_a_stop_in_the_same_run() {
    let types = [
        RunStarted,
        AgentStarted,
        QueueClosed,
        StopRequested,
        ShutdownRequested,
        ParentAborted,
        ShutdownRecorded,
        RunSettled,
        Reset,
    ];
    let mut seed: u32 = 20_261_104;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed
    };
    for _ in 0..500 {
        let mut state = INITIAL_PI_MANAGED_RUN_STATE;
        let mut stopped_this_run = false;
        let mut trace: Vec<PiManagedRunEvent> = Vec::new();
        for _ in 0..40 {
            let event = types[next() as usize % types.len()];
            // The harness refuses both of these while a run is live.
            if matches!(event, Reset | RunStarted) && state.running {
                continue;
            }
            trace.push(event);
            let before = state;
            state = transition_pi_managed_run(state, event);
            if event == RunStarted {
                stopped_this_run = before.stop_before_run;
            }
            if event == Reset {
                stopped_this_run = false;
            }
            if state.running && matches!(event, StopRequested | ParentAborted) {
                stopped_this_run = true;
            }
            if state.running && stopped_this_run {
                assert!(pi_managed_queue_block(&state, false).is_some(), "{trace:?}");
            }
            if !state.running {
                assert!(pi_managed_queue_block(&state, false).is_some(), "{trace:?}");
            }
        }
    }
}
