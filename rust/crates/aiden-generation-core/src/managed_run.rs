//! `main/services/pi-managed-run-state.ts`: the pure run gate of the Pi runtime harness:
//! whether a managed run is live, whether it takes queued input, and whether a Stop applies.

/// Whether queued input may enter the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueGate {
    /// Opens at `agent_start`. Pi does not drain its queues after any terminal turn.
    Closed,
    /// Takes queued input.
    Open,
}

/// Whether a Stop applies to the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopState {
    /// No Stop.
    None,
    /// A Stop was requested.
    Requested,
}

/// `PiManagedRunState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PiManagedRunState {
    /// A run is live.
    pub running: bool,
    /// Queue gate.
    pub queue: QueueGate,
    /// Stop state.
    pub stop: StopState,
    /// A Stop that arrived with no run live; the next run honours it.
    pub stop_before_run: bool,
    /// The Stop came from quitting, so the run is recorded as interrupted.
    pub shutdown_interrupted: bool,
}

/// `INITIAL_PI_MANAGED_RUN_STATE`.
pub const INITIAL_PI_MANAGED_RUN_STATE: PiManagedRunState = PiManagedRunState {
    running: false,
    queue: QueueGate::Closed,
    stop: StopState::None,
    stop_before_run: false,
    shutdown_interrupted: false,
};

impl Default for PiManagedRunState {
    fn default() -> Self {
        INITIAL_PI_MANAGED_RUN_STATE
    }
}

/// `PiManagedRunEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PiManagedRunEvent {
    /// `run-started`.
    RunStarted,
    /// `agent-started`.
    AgentStarted,
    /// `queue-closed`.
    QueueClosed,
    /// `stop-requested`.
    StopRequested,
    /// `shutdown-requested`.
    ShutdownRequested,
    /// `parent-aborted`.
    ParentAborted,
    /// `shutdown-recorded`.
    ShutdownRecorded,
    /// `run-settled`.
    RunSettled,
    /// `reset`.
    Reset,
}

/// `transitionPiManagedRun`.
pub fn transition_pi_managed_run(state: PiManagedRunState, event: PiManagedRunEvent) -> PiManagedRunState {
    match event {
        PiManagedRunEvent::RunStarted => PiManagedRunState {
            running: true,
            queue: QueueGate::Closed,
            stop: if state.stop_before_run { StopState::Requested } else { StopState::None },
            stop_before_run: false,
            ..state
        },
        PiManagedRunEvent::AgentStarted => {
            if state.running && state.stop == StopState::None {
                PiManagedRunState { queue: QueueGate::Open, ..state }
            } else {
                state
            }
        }
        PiManagedRunEvent::QueueClosed => PiManagedRunState { queue: QueueGate::Closed, ..state },
        PiManagedRunEvent::StopRequested => PiManagedRunState {
            stop: StopState::Requested,
            queue: QueueGate::Closed,
            stop_before_run: if state.running { state.stop_before_run } else { true },
            ..state
        },
        PiManagedRunEvent::ShutdownRequested => PiManagedRunState { shutdown_interrupted: true, ..state },
        PiManagedRunEvent::ParentAborted => PiManagedRunState { stop: StopState::Requested, ..state },
        PiManagedRunEvent::ShutdownRecorded => PiManagedRunState { shutdown_interrupted: false, ..state },
        PiManagedRunEvent::RunSettled => PiManagedRunState { running: false, queue: QueueGate::Closed, ..state },
        PiManagedRunEvent::Reset => {
            PiManagedRunState { stop: StopState::None, stop_before_run: false, queue: QueueGate::Closed, ..state }
        }
    }
}

/// Why queued input cannot enter the run right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueBlock {
    /// `not-active`.
    NotActive,
    /// `cancelled`.
    Cancelled,
}

/// `piManagedQueueBlock`: why queued input cannot enter this run, before capacity is read.
pub fn pi_managed_queue_block(state: &PiManagedRunState, disposed: bool) -> Option<QueueBlock> {
    if disposed || !state.running || state.queue == QueueGate::Closed {
        return Some(QueueBlock::NotActive);
    }
    (state.stop == StopState::Requested).then_some(QueueBlock::Cancelled)
}
