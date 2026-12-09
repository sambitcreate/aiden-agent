//! The production `worktreeDirectoryRemover`, `worktreeRemovalManifestFinalizer` and
//! `worktreeRemovalManifestInspector` for [`aiden_git::GitService`].
//!
//! Electron's `GitService` defaults these to `removeManagedWorktreeDirectory`,
//! `finalizeManagedWorktreeRemovalManifest` and `managedWorktreeRemovalManifestPresent`
//! (`main/services/managed-worktree-remover.ts`), which drive the native `aiden-worktree-remover`
//! helper: a per-entry checkpoint manifest, `fresh`/`resume` modes, held directory descriptors and
//! the crash-safe `.finalizing`/`.deleting` sidecar cleanup. That helper is ported in
//! [`crate::remover`]. `aiden-git` cannot depend on this crate, so every app that owns a
//! `GitService` installs these with [`with_native_remover`]; without them a crash mid-deletion
//! leaves a partly removed quarantine that can only be preserved for review, where Electron
//! resumes it.

use std::path::Path;
use std::sync::Arc;

use aiden_git::GitService;
use aiden_git::managed::{
    ManagedRemoverError, RemovalRequest, RemoverFailure, WorktreeDirectoryRemover, WorktreeManifestFinalizer,
    WorktreeManifestInspector,
};

use crate::remover::{
    ManagedWorktreeDirectoryIdentity, ManagedWorktreeRemovalFailure, ManagedWorktreeRemoveDirectoryError,
    ManagedWorktreeRemoverError, finalize_managed_worktree_removal_manifest,
    finalize_managed_worktree_removal_manifest_with_helper, managed_worktree_removal_manifest_present,
    remove_managed_worktree_directory_with, remove_managed_worktree_directory_with_helper,
};

fn failure(failure: ManagedWorktreeRemovalFailure) -> RemoverFailure {
    match failure {
        ManagedWorktreeRemovalFailure::IdentityChanged => RemoverFailure::IdentityChanged,
        ManagedWorktreeRemovalFailure::MutationDetected => RemoverFailure::MutationDetected,
        ManagedWorktreeRemovalFailure::IoFailed => RemoverFailure::IoFailed,
        ManagedWorktreeRemovalFailure::InvalidInput => RemoverFailure::InvalidInput,
    }
}

fn git_error(error: &ManagedWorktreeRemoverError) -> ManagedRemoverError {
    ManagedRemoverError::with_message(failure(error.failure), error.message())
}

/// `removeManagedWorktreeDirectory(identity)` over the ported helper.
pub fn remove_directory(request: &RemovalRequest<'_>) -> Result<(), ManagedRemoverError> {
    let (Ok(device), Ok(inode)) = (i64::try_from(request.expected_device), i64::try_from(request.expected_inode))
    else {
        return Err(ManagedRemoverError::new(RemoverFailure::InvalidInput));
    };
    let identity = ManagedWorktreeDirectoryIdentity {
        path: request.path.to_path_buf(),
        device,
        inode,
        authorized_manifest_digest: request.authorized_manifest_digest.map(str::to_owned),
    };
    let mut authorize = request.authorize.map(|authorize| move |path: &Path, digest: &str| authorize(path, digest));
    let authorize =
        authorize.as_mut().map(|authorize| authorize as &mut dyn FnMut(&Path, &str) -> Result<(), ManagedRemoverError>);
    remove_managed_worktree_directory_with(&identity, authorize).map_err(|error| match error {
        ManagedWorktreeRemoveDirectoryError::Remover(error) => git_error(&error),
        // TS rethrows the journal's own rejection unchanged.
        ManagedWorktreeRemoveDirectoryError::Authorization(error) => error,
    })
}

/// `finalizeManagedWorktreeRemovalManifest(target, digest)` over the ported helper.
pub fn finalize_manifest(target: &Path, digest: &str) -> Result<(), ManagedRemoverError> {
    finalize_managed_worktree_removal_manifest(target, digest).map_err(|error| git_error(&error))
}

/// `managedWorktreeRemovalManifestPresent(target)` over the ported helper.
pub fn manifest_present(target: &Path) -> Result<bool, ManagedRemoverError> {
    managed_worktree_removal_manifest_present(target).map_err(|error| git_error(&error))
}

/// The three helpers as `GitService` seams.
pub fn native_remover() -> (WorktreeDirectoryRemover, WorktreeManifestFinalizer, WorktreeManifestInspector) {
    (Arc::new(remove_directory), Arc::new(finalize_manifest), Arc::new(manifest_present))
}

/// Installs the ported helper as `service`'s remover, finalizer and inspector (Electron's
/// `GitService` defaults).
pub fn with_native_remover(service: GitService) -> GitService {
    let (remover, finalizer, inspector) = native_remover();
    service
        .with_worktree_directory_remover(remover)
        .with_worktree_manifest_finalizer(finalizer)
        .with_worktree_manifest_inspector(inspector)
}

/// The three helpers over a packaged `aiden-worktree-remover` binary: Electron's default when the
/// app ships the native helper. Each call spawns the binary with the sandboxed environment
/// (`remover_environment`).
pub fn external_native_remover(
    binary: &Path,
) -> Result<(WorktreeDirectoryRemover, WorktreeManifestFinalizer, WorktreeManifestInspector), ManagedWorktreeRemoverError>
{
    let remover_binary = binary.to_path_buf();
    let remover: WorktreeDirectoryRemover = Arc::new(move |request| {
        let mut helper =
            crate::remover_process::ExternalHelper::new(remover_binary.clone()).map_err(|error| git_error(&error))?;
        let (Ok(device), Ok(inode)) = (i64::try_from(request.expected_device), i64::try_from(request.expected_inode))
        else {
            return Err(ManagedRemoverError::new(RemoverFailure::InvalidInput));
        };
        let identity = ManagedWorktreeDirectoryIdentity {
            path: request.path.to_path_buf(),
            device,
            inode,
            authorized_manifest_digest: request.authorized_manifest_digest.map(str::to_owned),
        };
        let mut authorize = request.authorize.map(|authorize| move |path: &Path, digest: &str| authorize(path, digest));
        let authorize = authorize
            .as_mut()
            .map(|authorize| authorize as &mut dyn FnMut(&Path, &str) -> Result<(), ManagedRemoverError>);
        remove_managed_worktree_directory_with_helper(&identity, authorize, &mut helper).map_err(|error| match error {
            ManagedWorktreeRemoveDirectoryError::Remover(error) => git_error(&error),
            ManagedWorktreeRemoveDirectoryError::Authorization(error) => error,
        })
    });
    let finalizer_binary = binary.to_path_buf();
    let finalizer: WorktreeManifestFinalizer = Arc::new(move |target, digest| {
        let mut helper =
            crate::remover_process::ExternalHelper::new(finalizer_binary.clone()).map_err(|error| git_error(&error))?;
        finalize_managed_worktree_removal_manifest_with_helper(target, digest, &mut helper)
            .map_err(|error| git_error(&error))
    });
    Ok((remover, finalizer, Arc::new(manifest_present)))
}
