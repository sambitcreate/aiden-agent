//! Read-only Git for the Rust port (`main/services/git.ts`, `git-executable.ts`,
//! `generation-git-context.ts`): a hardened subprocess runner, NUL-safe parsers, and the
//! repository metadata the workspace chrome shows (branch, upstream, default branch, remotes,
//! workspace summary). Nothing here mutates a repository; commit, push, review and managed
//! worktrees port at v0.3.
//!
//! Git resolves only from absolute `PATH` entries, never from the workspace, and on macOS never
//! through Apple's install-on-demand shim. Every command runs with an environment built from an
//! injected [`aiden_core::EnvSnapshot`] with repository-routing variables removed, prompts off,
//! a C locale, a time limit, per-stream output caps, and its process group killed on cancel or
//! timeout. Failure messages are redacted before they leave the crate.

#![forbid(unsafe_code)]

pub mod cancel;
pub mod env;
pub mod error;
pub mod executable;
pub mod generation;
pub mod parse;
pub mod redact;
pub mod runner;
pub mod service;
pub mod worktrees;

pub use crate::cancel::CancelToken;
pub use crate::error::{GitError, GitErrorCode};
pub use crate::executable::{ExecPlatform, GitExecutableResolver, resolve_git_executable};
pub use crate::generation::generation_git_context;
pub use crate::parse::{
    ParsedStatus, RemoteRefs, ReviewFile, ReviewFileStatus, parse_git_name_status, parse_git_numstat,
    parse_git_review_status, parse_git_status, parse_remote_refs,
};
pub use crate::service::{GitBranches, GitInfo, GitService, GitServiceOptions, WorkspaceSummary};
pub use crate::worktrees::{
    AUTO_WORKTREE_BRANCH_PREFIX, AUTO_WORKTREE_FALLBACK_SLUG, AUTO_WORKTREE_SLUG_MAX_LENGTH, CreatedWorktree,
    WORKTREE_FOLDER_ALREADY_EXISTS, WorktreeListEntry, auto_worktree_branch_name, is_valid_branch_name,
    parse_worktree_list_porcelain, unique_branch_name, worktree_branch_slug,
};
