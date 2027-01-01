//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod agent_command_environment;
mod app_tool_summaries;
mod automation_runtime_contract;
mod bounded_shell_command;
mod coding_tools;
mod coding_tools_subagent;
mod foreground_reads;
mod process_group;
mod read_pdf;
mod run_command_output;
mod search_reach;
mod side_by_side_tools;
mod tool_output_blobs;
mod tool_output_store;
mod web_extract;
mod web_extract_core;
mod web_fetch;
mod workspace_edits;
