//! Git for the Rust port (`main/services/git.ts`, `git-executable.ts`,
//! `generation-git-context.ts`): a hardened subprocess runner, NUL-safe parsers, the
//! repository metadata the workspace chrome shows (branch, upstream, default branch, remotes,
//! workspace summary), and the reviewed mutation surface — review/diff over an authoritative
//! content snapshot, commit through an isolated index and compare-and-swap ref, push frozen to
//! the reviewed remote endpoint, branch operations, merge-base comparison, the managed-worktree
//! creation/deletion journal with snapshot-aware recovery, the restore-deleted checkout, the
//! read-identity caches, and the checkpoint of what each turn changed.
//!
//! Git resolves only from absolute `PATH` entries, never from the workspace, and on macOS never
//! through Apple's install-on-demand shim. Every command runs with an environment built from an
//! injected [`aiden_core::EnvSnapshot`] with repository-routing variables removed, prompts off,
//! a C locale, a time limit, per-stream output caps, and its process group killed on cancel or
//! timeout. Failure messages are redacted before they leave the crate.

#![forbid(unsafe_code)]

pub mod branches;
pub mod cancel;
pub mod commit;
pub mod compare;
pub mod env;
pub mod error;
pub mod executable;
pub mod generation;
pub mod managed;
pub mod parse;
pub mod push;
pub mod read_cache;
pub mod redact;
pub mod repository_identity;
pub mod review;
pub mod runner;
pub mod service;
pub mod turn_checkpoints;
mod worktree_capacity;
pub mod worktree_states;
pub mod worktrees;

pub use crate::cancel::CancelToken;
pub use crate::commit::{CommitInput, CommitMode, CommitResult};
pub use crate::compare::{Comparison, ComparisonDiffInput};
pub use crate::error::{GitError, GitErrorCode};
pub use crate::executable::{ExecPlatform, GitExecutableResolver, resolve_git_executable};
pub use crate::generation::generation_git_context;
pub use crate::managed::{
    GitCreatedWorktree, GitDeleteWorktreeResult, GitWorktree, ManagedDeleteError, ManagedRemoverError,
    ManagedRestoreHooks, ManagedWorktreeDeletionLifecycle, ManagedWorktreeDeletionSnapshot, RemovalPaths,
    RemovalRequest, RemoverFailure, VerifiedRepoIdentityProof, WorktreeDirectoryRemover, WorktreeManifestFinalizer,
    WorktreeManifestInspector, WorktreeRemovalJournal, WorktreeRollbackIdentity, is_worktree_ownership_token,
    parse_git_worktrees, random_ownership_token, read_ownership_token, removal_manifest_present,
    remove_managed_worktree_directory, scan_worktree_manifest_digest,
};
pub use crate::parse::{
    ParsedStatus, RemoteRefs, ReviewFile, ReviewFileStatus, parse_git_name_status, parse_git_numstat,
    parse_git_review_status, parse_git_status, parse_remote_refs,
};
pub use crate::push::{PushCapability, PushInput, PushResult, PushTransport};
pub use crate::review::{CommitState, DiffInput, FileDiff, GitReview, ReviewEntry, ReviewSummary};
pub use crate::service::{
    GitBranches, GitInfo, GitService, GitServiceOptions, GitServiceTuning, RepositoryPaths, ReviewFsHooks,
    WorkspaceSummary,
};
pub use crate::turn_checkpoints::{
    ChatTurnCheckpoints, RestoreTurnCheckpoint, TurnCheckpointCapture, TurnCheckpointListItem, TurnDiff, TurnDiffInput,
    TurnStage, turn_checkpoint_chat_ref_prefix, turn_checkpoint_ref,
};
pub use crate::worktree_states::{WorktreeState, WorktreeStateTarget};
pub use crate::worktrees::{
    AUTO_WORKTREE_BRANCH_PREFIX, AUTO_WORKTREE_FALLBACK_SLUG, AUTO_WORKTREE_SLUG_MAX_LENGTH, CreatedWorktree,
    WORKTREE_FOLDER_ALREADY_EXISTS, WorktreeListEntry, auto_worktree_branch_name, is_valid_branch_name,
    parse_worktree_list_porcelain, unique_branch_name, worktree_branch_slug,
};
