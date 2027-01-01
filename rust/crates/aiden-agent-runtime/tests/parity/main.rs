//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

mod browser_discovery;
mod effect_journal_storage;
mod media_harness;
mod media_limits;
mod pdf_harness;
mod pi_agent_runtime_harness;
mod pi_agent_runtime_harness_browser;
mod pi_agent_runtime_harness_codemode;
mod pi_agent_runtime_harness_context;
mod pi_agent_runtime_harness_effects;
mod pi_agent_runtime_harness_extensions;
mod pi_agent_runtime_harness_failures;
mod pi_agent_runtime_harness_finish_turn;
mod pi_agent_runtime_harness_observers;
mod pi_agent_runtime_harness_queue;
mod pi_cache_telemetry;
mod pi_cache_warming;
mod pi_codemode;
mod pi_runtime_effect_store;
mod pi_session_port;
mod pi_tool_discovery;
mod pi_verification_store;
mod prompt_cache_lifetimes;
mod sections_after_compaction;
mod side_call_prefix;
mod support;
mod workflow_evidence_store;
