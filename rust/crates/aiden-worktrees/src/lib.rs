//! Managed worktrees (`main/services/managed-worktree-*.ts`, `first-message-worktree.ts`,
//! `workspace-worktree-application-service.ts`, `renderer/shared/worktree-on-send.ts` and
//! `renderer/lib/draft-worktree-send.ts`).
//!
//! An Aiden-managed worktree is a Git worktree created for a chat, registered as a workspace, and
//! owned through three durable facts: the branch, the administrative directory
//! (`<common-dir>/worktrees/<name>`) and an ownership token written into that directory's
//! `aiden-owner` file. Everything that grants workspace authority re-checks those facts
//! ([`admission`]); removal writes a journal so a crash never loses the workspace it was deleting
//! ([`removal`], [`deletion_recovery`]); and the checkout itself is only mutated through
//! confinement-safe file operations ([`file_io`]).
//!
//! The native helpers the TS app spawned (`aiden-worktree-file-io`, `aiden-worktree-remover`) are
//! replaced here by Rust modules with the same contracts, so tests call them directly instead of
//! spawning a helper with checkpoint pipes.

#![forbid(unsafe_code)]

pub mod admission;
pub mod application_service;
pub mod capacity;
pub mod creation;
pub mod deletion_recovery;
pub mod draft_send;
pub mod file_io;
pub mod first_message;
pub mod first_message_commit;
pub mod git_query_sync;
pub mod git_remover;
pub mod managed_git;
pub mod managed_record;
pub mod params;
pub mod peer_project_file_io;
pub mod provisioner;
pub mod remote_git_cache;
pub mod remote_new_worktree;
pub mod removal;
pub mod remover;
pub mod remover_process;
pub mod repo_watcher;
pub mod snapshot;
pub mod workspace_application;

pub use admission::{
    AdmissionError, EnvProvider, FsWorktreeVerifier, ManagedWorktree, NOT_A_REPOSITORY, UNAVAILABLE,
    WORKTREE_OWNER_MARKER, assert_managed_worktree_admission,
};
pub use capacity::{
    CREATE_CAPACITY_POLICY, DiskCapacityPolicy, DiskCapacityReport, InsufficientDiskSpaceError,
    SNAPSHOT_CAPACITY_POLICY, WORKTREE_GIT_METADATA_BYTES, WorktreeAllocationSizeUnverifiedError,
    WorktreeCapacityError, WorktreeCapacityUnavailableError, check_create_capacity, check_snapshot_capacity,
    check_worktree_allocation, check_worktree_allocation_with, inspect_filesystem_capacity, statfs_available_bytes,
    try_check_create_capacity, try_check_create_capacity_with, try_check_snapshot_capacity,
    try_check_snapshot_capacity_with,
};
pub use creation::{
    CreationDependencies, ManagedWorktreeCreationError, ManagedWorktreeCreationError as CreationError,
    commit_managed_worktree_creation,
};
pub use deletion_recovery::{
    ManagedWorktreeDeletionRecovery, RecoveryWorkspace, reconcile_pending_managed_worktree_deletions,
};
pub use draft_send::{
    ActiveWorktreeSend, ContinuedWorktreeTurn, RunWorktreeSendError, WorktreeCreateResult, WorktreeFirstSendOutcome,
    WorktreeFirstSendResult, WorktreeSendApi, WorktreeSendCancelledError, WorktreeSendContinuationId,
    WorktreeSendDecision, WorktreeSendId, WorktreeSendMessage, WorktreeSendProgress, WorktreeSendStep,
    WorktreeSendView, WorktreeSends,
};
pub use file_io::{
    ConfinedEdit, ConfinedEntry, ConfinedRead, ManagedWorktreeFileIoCode, ManagedWorktreeFileIoError,
    ManagedWorktreeFileIoOperation, ManagedWorktreeRootIdentity, ProvisionedFile,
    capture_managed_worktree_root_identity, create_confined_file, create_private_confined_file, edit_confined_file,
    list_confined_directory, normalize_relative_path, provision_files, provision_files_until, read_confined_file,
    save_confined_file, transfer_copy,
};
pub use first_message::{
    FileFirstMessageWorktreeLedger, FirstMessageWorktreeBaseSource, FirstMessageWorktreeCoordinator,
    FirstMessageWorktreeDependencies, FirstMessageWorktreeError, FirstMessageWorktreeFailure, FirstMessageWorktreeInfo,
    FirstMessageWorktreeLedger, FirstMessageWorktreeProgress, FirstMessageWorktreeRecord, FirstMessageWorktreeRequest,
    FirstMessageWorktreeSettingsChangedError, WorktreeFromBaseResolved, WorktreeFromBaseResult,
    create_file_first_message_worktree_ledger, create_first_message_worktree_coordinator,
};
pub use first_message_commit::{
    ExistingWorktree, WORKTREE_FAILURE_REASONS, WorktreeCommitError, WorktreeFirstMessageDependencies,
    WorktreeFirstMessageResult, worktree_commit_error, worktree_failure_reason, worktree_first_message_commit,
};
pub use git_query_sync::{
    GIT_SAFETY_POLL_MS, GIT_STALE_MS, GitQueryCache, GitQueryClient, GitQueryPredicate, GitQueryRef, GitQuerySync,
    PULL_REQUEST_POLL_MS, PULL_REQUEST_ROOT, PULL_REQUEST_STALE_MS, REPOSITORY_ROOTS, TOOL_RESULT_REFRESH_MS,
    WORKING_TREE_ROOTS, git_safety_poll, github_paused_until, keep_pull_request_while_paused, paused_poll_interval,
    pull_request_poll_interval,
};
pub use params::{
    DraftWorktreeRepositoryState, MAX_WORKTREE_BRANCH_BYTES, MAX_WORKTREE_BRANCH_CHARS,
    ParsedFirstMessageWorktreeRequest, WorktreeCreateParams, WorktreeDefaults, is_draft_chat_id,
    parse_first_message_worktree_request, parse_worktree_create_params, parse_worktree_create_params_value,
    resolve_worktree_defaults,
};
// The params versions are the faithful `worktree-on-send.ts` rules (NFKD slug, UTF-16 lengths).
pub use application_service::{
    CreateWorktreeOptions, DeletionSnapshot, GitCreatedWorktree, GitDeleteWorktreeResult, GitWorktreeBase,
    GitWorktreeBaseUpstream, InterruptedWorktreeOutcome, ManagedWorktreeCreatedEvent, ManagedWorktreeDeletionLifecycle,
    ManagedWorktreeDirtyState, ManagedWorktreeRecord, ManagedWorktreeSnapshotCapture, OwnedWorktreeRollback,
    ResolvedWorkspace, ServiceFirstMessageWorktrees, ServiceResult, WorkspaceLookup,
    WorkspaceWorktreeApplicationService, WorkspaceWorktreeDependencies, WorktreeFromBaseAttempt,
    WorktreeFromBaseOutcome, WorktreeFromBaseProgress, WorktreeFromBaseRequest, WorktreeServiceError,
    create_workspace_worktree_application_service,
};
pub use managed_git::{
    ManagedWorktreeGit, WorktreeDirectoryRemover, default_worktree_directory_remover, directory_identity,
    is_worktree_owner_token,
};
pub use params::{
    AUTO_WORKTREE_BRANCH_PREFIX, AUTO_WORKTREE_FALLBACK_SLUG, AUTO_WORKTREE_SLUG_MAX_LENGTH, auto_worktree_branch_name,
    is_valid_branch_name, js_length, unique_branch_name, worktree_branch_slug,
};
pub use provisioner::{
    MAX_PROVISIONED_BYTES, ManagedWorktreeProvisionerError, ManagedWorktreeProvisionerErrorCode, ProvisionedWorktree,
    WorktreeInclude, WorktreeProvisionerDependencies, provision_worktree_included_files, read_worktree_include,
};
pub use remote_git_cache::{
    GitReadCompletion, RemoteWorkspaceGitCache, RemoteWorkspaceGitCacheOptions, RemoteWorkspaceGitInfo,
    RemoteWorkspaceGitRead, RemoteWorkspaceGitSummary, git_service_workspace_reader, project_remote_workspace_git,
};
pub use remote_new_worktree::{
    RemoteNewWorktree, RemoteNewWorktreeDependencies, RemoteNewWorktreeEnsureError, RemoteNewWorktreeError,
    RemoteNewWorktreeErrorCode, RemoteNewWorktreeOptions, RemoteNewWorktrees, RemoteWorktreeManaged,
    RemoteWorktreeWorkspace, WorktreeCapacityCause, create_remote_new_worktrees, phone_chat_worktree_key,
};
pub use removal::{
    ManagedWorktreeRemovalError, ManagedWorktreeRemovalPhase, RemovalDependencies, RemoveError,
    managed_worktree_removal_phase_allowed, remove_managed_workspace,
};
pub use remover::{
    HelperRemove, InProcessHelper, ManagedWorktreeDirectoryIdentity, ManagedWorktreeHelper,
    ManagedWorktreeRemovalFailure, ManagedWorktreeRemoverError, finalize_managed_worktree_removal_manifest,
    finalize_managed_worktree_removal_manifest_with_helper, managed_worktree_removal_manifest_present,
    managed_worktree_session_has_members, remove_managed_worktree_directory,
    remove_managed_worktree_directory_with_helper,
};
pub use remover_process::{ExternalHelper, ManagedWorktreeRemoverTestControls, TEST_HELPER_NAME, remover_environment};
pub use repo_watcher::{
    GitRepoWatcher, GitWatchTargets, NoHandle, Notify, PolledWatchEvent, PolledWatchHandle, PollingWatchSource,
    WatchFilter, WatchHandle, WatchSource, resolve_git_watch_targets,
};
pub use snapshot::{
    MAX_PROVISIONED_FILES, ManagedWorktreeSnapshot, ManagedWorktreeSnapshotError, ManagedWorktreeSnapshotErrorCode,
    ProvisionedFileSnapshot, capture_provisioned_file, persist_managed_worktree_snapshot, validate_snapshot,
};
pub use workspace_application::{
    CreateFromBaseRequest, CreatedFromBase, WorktreeApplicationDependencies, capture_checkout_identity,
    create_from_base, remove_worktree, worktree_git_dir,
};
