//! LLM compaction (`pi-compaction-core.ts` and the frozen legacy harness engine): threshold,
//! overflow-retry and manual `/compact` with byte-identical prompts, token estimation and
//! budgets, memory-fact exclusion, closed diagnostics, and pi-ai's overflow and retry
//! classifiers. The VCC engine is v0.3.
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
//!   [`Coordinator::with_host_failure_consumer`], [`Coordinator::with_summary_retry`].
//! - **Transport**: [`Coordinator::with_summary_runtime`] with [`AccountedSummaryRuntime`] awaits
//!   one accounting record per summary request (success, error, abort or transport failure) before
//!   the reply is published. [`apply_summary_cache_breakpoints`] gives a summary payload the chat
//!   turn's split system blocks.
//! - **D11 persistence**: [`CompactionSessionStore`] opens `<userData>/rust-runs/<chat>.json`
//!   journals and deletes a chat's journal and every sidecar (rescue, staging, held copies) without
//!   parsing it, so corrupt headers never block deletion.
//!
//! ## Not wired yet (wave 2)
//!
//! - `aiden-chat-orchestration` passes `on_event: None`, so the UI gets no compaction events, and
//!   uses the default transport, so summary usage is not accounted.
//! - `CompletionRequest` has no request identity or payload hook, so the default transport drops
//!   [`SummaryRequestMeta`] and summary requests carry no prompt-cache breakpoints.
//! - The desktop and server session factories use in-memory journals, not
//!   [`CompactionSessionStore`], and chat deletion does not call
//!   [`CompactionSessionStore::delete_chat`].
//! - The usage-limit wait wrapper (`withUsageLimitWait`) is not ported, so nothing calls
//!   [`mark_usage_limit_failure`] on a give-up reply yet.
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod classify;
pub mod coordinator;
pub mod diagnostics;
pub mod engine;
pub mod facts;
pub mod prompts;
pub mod store;
pub mod summary_runtime;

pub use classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error, mark_usage_limit_failure};
pub use coordinator::{
    CheckOptions, CompactionEvent, CompactionListener, CompactionReason, Coordinator, CoordinatorOptions,
    HostFailureConsumer, INSUFFICIENT_RESERVE, MemoryFactsHook, ProjectedPressure, ProviderRetry,
    SummaryInstructionsHook, feasible_settings,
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
pub use store::CompactionSessionStore;
pub use summary_runtime::{
    AccountedSummaryRuntime, CacheRetention, ModelRuntimeSummary, SharedSummaryCall, SummaryAccounting, SummaryRefusal,
    SummaryRequestMeta, SummaryRuntimePort, apply_summary_cache_breakpoints, summary_payload_hook,
};
