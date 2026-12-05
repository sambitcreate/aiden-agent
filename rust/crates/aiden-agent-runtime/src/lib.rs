//! The managed Pi runtime (`pi-agent-runtime-harness.ts` and its stores): the run gate,
//! journaling of input and assistant tool plans before effects, provider retries with exact
//! waits, cut-off and Stop continuations, Stop and quit, the bounded queue, effect evidence,
//! terminal outcomes and per-turn/per-response accounting (D18). Defines `ModelRuntimePort`
//! (the apps implement it), `SessionPort` and `CompactionPort`.
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod cut_off;
pub mod effects;
pub mod harness;
pub mod ports;
pub mod retry;
pub mod session;
pub mod side_by_side;

pub use harness::{
    Accounting, AppendEach, AppendMessages, ContinueEvent, Durability, EffectBinding, FailureReason, FaultReporter,
    FaultSource, HarnessFault, HarnessOptions, HostFaultKind, NoCallbacks, OutcomeKind, QueueKind, QueueReceipt,
    QueueRejection, RetryEvent, RunCallbacks, RunInput, RunOptions, RuntimeHarness, StopEvent, TerminalOutcome,
};
pub use ports::{
    CompactionCheck, CompactionFailure, CompactionPort, CompletionRequest, ModelRuntimePort, RuntimeExtension,
};
pub use session::{
    CompactionAppend, EntryKind, MemorySession, SessionContext, SessionEntry, SessionError, SessionPort,
};
