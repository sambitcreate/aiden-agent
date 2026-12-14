#![forbid(unsafe_code)]
//! Subagent tools, watchdog + LSP prepass, and workflow scripts/lanes/resume/sandbox — Wave G (v0.4).

pub mod abort;
pub mod background;
pub mod child_harness;
pub mod file_mutation;
pub mod hybrid_grants;
pub mod mcp;
pub mod shell;
pub mod watchdog;
pub mod web_proxy;
pub mod workflow;
pub mod worktree_manager;
