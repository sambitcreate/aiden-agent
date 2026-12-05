//! LLM compaction (`pi-compaction-core.ts` and the frozen legacy harness engine): threshold,
//! overflow-retry and manual `/compact` with byte-identical prompts, token estimation and
//! budgets, plus pi-ai's overflow and retry classifiers. The VCC engine is v0.3.
//!
//! Tier 3 headless crate.

#![forbid(unsafe_code)]

pub mod classify;
pub mod coordinator;
pub mod engine;
pub mod prompts;

pub use classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error};
pub use coordinator::{
    CompactionEvent, CompactionListener, CompactionReason, Coordinator, CoordinatorOptions, INSUFFICIENT_RESERVE,
    ProviderRetry, feasible_settings,
};
pub use engine::{CompactionSettings, DEFAULT_COMPACTION_SETTINGS};
