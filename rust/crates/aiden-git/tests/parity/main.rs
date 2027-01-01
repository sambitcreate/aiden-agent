//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod generation_git_context;
mod git;
mod git_executable;
mod git_managed_worktrees;
mod git_mutation_safety;
mod git_mutations;
mod git_read_cache;
mod repository_identity;
mod review_and_push;
mod support;
mod turn_checkpoints;
mod worktree_states;
