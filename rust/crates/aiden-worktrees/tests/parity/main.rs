//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod aiden_remote_new_worktree;
mod aiden_remote_workspace_git_cache;
mod draft_worktree_send;
mod first_message_worktree;
mod git_native_remover_recovery;
mod git_query_sync;
mod git_repo_watcher;
mod managed_worktree_admission;
mod managed_worktree_creation_core;
mod managed_worktree_deletion_recovery;
mod managed_worktree_lifecycle;
mod managed_worktree_removal_core;
mod managed_worktree_remover;
mod workspace_worktree_application_service;
mod worktree_create_params;
mod worktree_file_io;
mod worktree_on_send;
mod worktree_remover;
