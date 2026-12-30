//! The managed Pi runtime (`pi-agent-runtime-harness.ts` and its stores): the run gate,
//! journaling of input and assistant tool plans before effects, provider retries with exact
//! waits, cut-off and Stop continuations, Stop and quit, the bounded queue, effect evidence,
//! terminal outcomes and per-turn/per-response accounting (D18). Defines `ModelRuntimePort`
//! (the apps implement it), `SessionPort` and `CompactionPort`.
//!
//! # Host wiring (what the app must pass)
//!
//! `RuntimeHarness::new` gives the bare managed run. Queued-input durability, steering receipts,
//! compaction-trigger events, emergency checkpoints and effect evidence need
//! [`RuntimeHarness::with_extras`] and a [`Durability`] with `effects: Some(EffectBinding)`;
//! until the desktop and server pass them, those behaviours are unreachable from the app.
//!
//! - **Queued input** (D9 Steer and Queue): admit with `queue_steer_with_options` /
//!   `queue_follow_up_with_options` and `QueueOptions::visible_chat_message_id` when the host
//!   already saved the visible message; otherwise `HarnessExtras::before_queued_user` projects it
//!   when Pi reads it. After the run, `take_undelivered_queued()` returns accepted-but-unread
//!   input (`messages`), saved ids the run ended without reading (`committed`, owed as the next
//!   turn) and `late` projections interrupted by Stop.
//! - **Steering receipts**: every queue call returns a [`QueueReceipt`] and, with
//!   `HarnessExtras::on_steering_receipt`, emits a [`SteeringReceiptEvent`]:
//!   `Accepted(Steer | FollowUp)` or `Rejected(NotActive | Cancelled | InvalidMessage |
//!   Capacity)`. `queue_admission_blocked()` predicts the rejection without using capacity. The
//!   third UI receipt of `chat-message-queue.spec.ts`, *unknown* ("couldn't confirm the
//!   guidance"), is not a harness receipt: the run-input admission in aiden-chat-orchestration
//!   reports it (`RunInputAdmissionError::UnknownOutcome`) when a store or queue outcome is
//!   ambiguous.
//! - **Compaction triggers**: `HarnessExtras::on_compaction_trigger` receives a
//!   [`CompactionTriggerEvent`] per check: `Preflight` (before provider I/O), `BetweenTurns`
//!   (between tool steps), `Overflow` or `Terminal` (after a response) and `Emergency` (the
//!   durable checkpoint after a context projection removed history), with `compacted` and a
//!   user-facing `error_message`.
//! - **Context**: `HarnessExtras::context_transform` (emergency projection, read back with
//!   `last_emergency_projection()`), `context_projection_options` and `on_context_projection`
//!   (the context meter).
//! - **Faults**: `last_host_fault()` is the typed host fault of the last run or prompt;
//!   `HarnessExtras::on_provider_diagnostic` receives classified, redacted provider diagnostics.
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod cache_telemetry;
pub mod cache_warming;
pub mod codemode;
mod codemode_vm;
pub mod context_reduction;
pub mod cut_off;
pub mod design_notes;
pub mod effects;
pub mod harness;
pub mod harness_context;
pub mod harness_contributions;
pub mod interrupted;
pub mod journal;
pub mod media;
pub mod ports;
pub mod prompt_cache;
pub mod retry;
pub mod scheduled_codemode;
pub mod session;
pub mod side_by_side;
pub mod side_call_prefix;
pub mod tool_discovery;
pub mod tool_loop_guard;
pub mod verification;
pub mod workflow_evidence;

pub use design_notes::{
    CANVAS_STATUS_SECTION, DESIGN_INSPECT_PAGE_DATA_LINE, DESIGN_PAGE_INSPECT_NOTE_MAX_PAGES,
    DESIGN_PAGE_INSPECT_SECTION, DESIGN_PAGE_INSPECT_WAIT_MS, WrittenPageReport, canvas_status_note_if_changed,
    canvas_status_note_text, canvas_status_notes_in, design_inspect_note_text, design_inspect_notes_in,
    with_canvas_status_note, with_design_inspect_note, with_journaled_canvas_status_note,
};
pub use harness::{
    Accounting, AppendEach, AppendMessages, BeforeDurableTurn, BeforeQueuedUser, CompactionTriggerEvent,
    CompactionTriggerKind, CompactionTriggerObserver, ContextProjectionObserver, ContinueEvent, DiagnosticObserver,
    Durability, EffectBinding, FailureReason, FaultReporter, FaultSource, HarnessExtras, HarnessFault, HarnessOptions,
    HostFaultKind, JournalErrorCallback, NoCallbacks, OutcomeKind, QueueKind, QueueOptions, QueueReceipt,
    QueueRejection, RetryEvent, RunCallbacks, RunExtras, RunInput, RunOptions, RuntimeHarness, SteeringReceiptEvent,
    SteeringReceiptObserver, StopEvent, TerminalOutcome, UndeliveredQueuedMessages, WeakRuntimeHarness,
    explicit_host_fault_error,
};
pub use harness_contributions::{
    ExtensionContribution, PiAgentRuntimeExtensionRegistry, PromptTemplateResource, RegistryDisposer,
    RuntimeContributionSnapshot, RuntimeResourceSnapshot, SkillResource, apply_custom_model_tool_policy,
    apply_provider_request_patch, compose_entry_projectors, compose_system_prompt, extension_contribution,
    is_private_provider_header, public_provider_response_headers, resolve_extension_contribution_snapshot,
    resolve_runtime_contribution_snapshot, snapshot_extension, snapshot_tool, without_system_prompt,
};
pub use ports::{
    CompactionCheck, CompactionFailure, CompactionPort, CompletionRequest, ContinuationRequest, ModelRuntimePort,
    ProviderHookStream, ProviderPayloadCallback, ProviderPayloadContext, ProviderRequestContext,
    ProviderRequestOptions, ProviderRequestPatch, ProviderResponseCallback, ProviderResponseContext,
    ProviderResponseSnapshot, RuntimeExtension,
};
pub use session::{
    BranchSummaryAppend, CompactionAppend, ContextEntryProjector, ContextEntryProjectors, EFFECT_RECOVERY_MARKER,
    EffectRecoveryDescriber, EntryKind, MemorySession, ProjectedSession, SessionContext, SessionEntry, SessionError,
    SessionPort, record_effect_recovery_boundary,
};
pub use session::{PI_TRANSACTION_MARKER, append_transaction, recover_uncommitted_transaction};
