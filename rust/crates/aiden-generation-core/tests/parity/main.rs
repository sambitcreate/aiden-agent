//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

mod support;

mod chat_thinking_level_reconcile;
mod chat_workspace_authority;
mod command_output_hub;
mod compaction;
mod generation_delta_coalescer;
mod generation_messages;
mod generation_settlement;
mod generation_timeline;
mod pi_managed_run_state;
mod pi_runtime_events;
mod prompt_cache_breakpoints;
