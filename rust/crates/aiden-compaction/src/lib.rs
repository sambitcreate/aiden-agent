//! LLM compaction (`pi-compaction-core.ts` and the frozen legacy harness engine): threshold,
//! overflow-retry and manual `/compact` with byte-identical prompts, token estimation and
//! budgets, memory-fact exclusion, closed diagnostics, and pi-ai's overflow and retry
//! classifiers, plus the local VCC compiler ([`vcc`]).
//!
//! ## Desktop and server API
//!
//! - **Turn loop (the path the apps use today)**: the agent runtime harness drives a
//!   [`Coordinator`] through [`CompactionPort`](aiden_agent_runtime::CompactionPort): `begin_prompt` and `prepare_for_prompt` before a
//!   prompt, `check` after each reply (overflow compact-and-retry, transient provider retry,
//!   threshold), `check_projected_pressure` for the lifecycle admission check, `abort` on Stop and
//!   `compact_emergency`. `aiden-chat-orchestration` builds one coordinator per run.
//! - **Direct triggers** for hosts that run compaction outside the harness:
//!   [`Coordinator::trigger_automatic`] (same as `CompactionPort::check`),
//!   [`Coordinator::trigger_preflight`] (same as [`Coordinator::check_context_pressure_projected`]:
//!   with a [`ProjectedPressure`] the lifecycle decision is authoritative; without one the journal's
//!   current-model usage anchor decides) and [`Coordinator::compact_now`] (manual `/compact`). Each
//!   returns a `CompactionCheck` (`compacted`, `should_retry`, `messages`, `failure_code`,
//!   `error_message`, retry attempt/delay).
//! - **Progress and result events**: [`CoordinatorOptions::on_event`] receives
//!   [`CompactionEvent::Start`] when a summary request starts and exactly one
//!   [`CompactionEvent::End`] per started run (`reason`, `usage`, `compacted`, `aborted`,
//!   `will_retry`, `error_message`). Show "Compacting" between them.
//! - **Cancellation and rollback**: [`Coordinator::abort`], or an outer [`CancelSignal`](aiden_agent_core::CancelSignal) linked
//!   with [`Coordinator::with_signal`], cancels summary generation and retry backoff and restores
//!   the exact prior branch leaf when publication is interrupted or fails.
//! - **Optional hooks**: [`Coordinator::with_summary_instructions`] (PreCompact text; a failing
//!   source never fails compaction), [`Coordinator::with_approved_memory_facts`] and
//!   [`Coordinator::with_journal_memory_facts`] (fact lines never reach or stay in a summary),
//!   [`Coordinator::with_host_failure_consumer`], [`Coordinator::with_summary_retry`],
//!   [`Coordinator::with_local_compiler`] (shrinks a summary request that does not fit the window),
//!   [`Coordinator::with_media_limits`] (the media limits learned for the chat's route).
//! - **Oversized tails**: [`bound_preparation_retained_tail`] moves a kept tail that would fill the
//!   window into the summary, and [`compact_messages_for_llm_summary`] keeps reasoning and long
//!   tool arguments out of the summary request.
//! - **Transport**: [`Coordinator::with_summary_runtime`] with [`AccountedSummaryRuntime`] awaits
//!   one accounting record per summary request (success, error, abort or transport failure) before
//!   the reply is published. [`apply_summary_cache_breakpoints`] gives a summary payload the chat
//!   turn's split system blocks.
//! - **Persistence (D11)**: [`PersistentSessions`] is the desktop and server session factory. It
//!   opens the profile's [`PiCompactionSessionStore`] under
//!   `<userData>/rust-runs/pi-compaction-sessions/`, promotes a legacy Pi v3 journal with
//!   [`migrate_pi_session_journal`] (owner-only `.v3-backup` plus content-free
//!   `.migration-v1.json` receipt, staged context validation), turns a v0.1
//!   `<userData>/rust-runs/<chat>.json` journal into the chat's empty Pi journal once (kept as
//!   `<chat>.json.migrated-to-pi`), rolls uncommitted transactions back on open, seeds an empty
//!   journal from the chat's saved history, deletes a chat's journals with it, reconciles orphans,
//!   and records a persisted visible assistant's `aiden.chat-message.v1` marker
//!   ([`PersistentSessions::mark_visible_message`]). The legacy [`CompactionSessionStore`] still
//!   deletes v0.1 journals and every sidecar without parsing them.
//! - **Chat synchronization**: [`chat_sync`] appends visible chat messages once against their
//!   markers, holds a generation suffix open until its visible assistant is durable (the
//!   `aiden.pi-transaction.v1` envelope), and records an idempotent marker for a persisted
//!   assistant. `aiden-chat-orchestration`'s `GenerationService` is the single caller for every
//!   host (desktop, `aiden serve`, and a paired phone's turn on either): it runs
//!   [`chat_sync::sync_chat_messages_to_pi_session`] over the saved prior messages before each
//!   prompt, opens [`chat_sync::begin_pi_visible_turn_lease`] through the harness's
//!   `beforeDurableTurn`, and commits the lease after the host saved the visible assistant or
//!   rolls it back when the save failed or the turn left nothing to save. The prompt-time sync is
//!   what re-adds the person's prompt after a rollback.
//!
//! ## Not wired yet (wave 2)
//!
//! - `CompletionRequest` has no request identity or payload hook, so the default transport drops
//!   [`SummaryRequestMeta`] and summary requests carry no prompt-cache breakpoints.
//! - The usage-limit wait wrapper (`withUsageLimitWait`) is not ported, so nothing calls
//!   [`mark_usage_limit_failure`] on a give-up reply yet.
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod branch_summary;
pub mod cached_prefix;
pub mod chat_sync;
pub mod classify;
pub mod coordinator;
pub mod diagnostics;
pub mod engine;
pub mod facts;
pub mod fork_summary_journal;
mod inspected;
pub mod legacy_session;
pub mod migration;
mod openings;
pub mod pi_sessions;
pub mod precompute;
pub mod prompts;
pub mod retained_tail;
pub mod session_migration;
pub mod session_store;
pub mod store;
pub mod summary_input;
pub mod summary_runtime;
pub mod vcc;
pub mod visible_projection;
pub mod workspace_attached;

pub use classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error, mark_usage_limit_failure};
pub use coordinator::{
    CheckOptions, CompactionEvent, CompactionListener, CompactionReason, Coordinator, CoordinatorOptions,
    HostFailureConsumer, INSUFFICIENT_RESERVE, MemoryFactsHook, ProjectedPressure, ProviderRetry,
    SummaryInstructionsHook, feasible_settings, feasible_settings_for_engine,
};
pub use diagnostics::{
    CompactionCause, CompactionSummaryBudgetError, HostFailure, RecoveryStage, budget_diagnostic_fields,
    compaction_failure_diagnostic_fields, summary_request_tokens,
};
pub use engine::{
    CompactionSettings, DEFAULT_COMPACTION_SETTINGS, SummaryRetryCallbacks, SummaryRetryPolicy,
    anchored_estimate_tokens, model_retains_system_updates, retained_system_tokens_after, retained_tail_system_tokens,
    transcript_estimate_tokens,
};
pub use facts::{
    WithoutForgottenFactsSession, memory_fact_lines_in_branch, without_memory_facts, without_memory_facts_branch,
    without_stated_memory_facts,
};
pub use legacy_session::{
    LegacyPiContext, LegacyPiMigrationChanges, LegacyPiMigrationProjection, LegacyPiMigrationVerification,
    LegacyPiSession, LegacySessionHeader, build_legacy_pi_context_state, build_projected_pi_v4_context,
    decode_legacy_pi_session, legacy_pi_active_branch, project_legacy_pi_migration, verify_legacy_pi_migration,
};
pub use migration::{INVALID_RECEIPT, PI_SESSION_MIGRATION_RECEIPT_VERSION, parse_pi_session_migration_receipt};
pub use session_migration::{
    JOURNAL_HEADER_SCAN_BYTES, MIGRATION_RECEIPT_SUFFIX, PI084_BACKUP_SUFFIX, PiSessionMigrationResult,
    V3_BACKUP_SUFFIX, is_completed_empty_migration, is_disposable_pi084_backup, migrate_pi_session_journal,
    rollback_pi_session_migration,
};

pub use pi_sessions::{PI_COMPACTION_SESSIONS_DIR, PersistentSessions, RUST_RUNS_MIGRATED_SUFFIX};
pub use retained_tail::bound_preparation_retained_tail;
pub use session_store::PiCompactionSessionStore;
pub use store::CompactionSessionStore;
pub use summary_input::compact_messages_for_llm_summary;
pub use summary_runtime::{
    AccountedSummaryRuntime, CacheRetention, ModelRuntimeSummary, SharedSummaryCall, SummaryAccounting, SummaryRefusal,
    SummaryRequestMeta, SummaryRuntimePort, apply_summary_cache_breakpoints, summary_payload_hook,
};
