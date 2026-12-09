//! Managed-worktree removal journal (`main/services/managed-worktree-removal-core.ts`).
//!
//! Distinguish a reversible pre-delete failure from a failure after Git removed the worktree. Once
//! that boundary is crossed, callers must never restore workspace-scoped background work, even if
//! metadata cleanup also fails.

use thiserror::Error;

/// One durable step of a managed-worktree deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ManagedWorktreeRemovalPhase {
    /// The journal exists.
    Prepared,
    /// The checkout was moved aside.
    Quarantined,
    /// Removing the quarantined checkout started.
    CheckoutCleanupStarted,
    /// The checkout is gone.
    CheckoutComplete,
    /// Removing its Git registration started.
    AdminCleanupStarted,
    /// Deletion finished.
    FilesystemComplete,
    /// A person has to look at what was preserved.
    NeedsReview,
}

impl ManagedWorktreeRemovalPhase {
    /// The phase name as persisted.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Quarantined => "quarantined",
            Self::CheckoutCleanupStarted => "checkout_cleanup_started",
            Self::CheckoutComplete => "checkout_complete",
            Self::AdminCleanupStarted => "admin_cleanup_started",
            Self::FilesystemComplete => "filesystem_complete",
            Self::NeedsReview => "needs_review",
        }
    }

    /// Parse a persisted phase name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "prepared" => Self::Prepared,
            "quarantined" => Self::Quarantined,
            "checkout_cleanup_started" => Self::CheckoutCleanupStarted,
            "checkout_complete" => Self::CheckoutComplete,
            "admin_cleanup_started" => Self::AdminCleanupStarted,
            "filesystem_complete" => Self::FilesystemComplete,
            "needs_review" => Self::NeedsReview,
            _ => return None,
        })
    }
}

const REMOVAL_PHASE_ORDER: [ManagedWorktreeRemovalPhase; 6] = [
    ManagedWorktreeRemovalPhase::Prepared,
    ManagedWorktreeRemovalPhase::Quarantined,
    ManagedWorktreeRemovalPhase::CheckoutCleanupStarted,
    ManagedWorktreeRemovalPhase::CheckoutComplete,
    ManagedWorktreeRemovalPhase::AdminCleanupStarted,
    ManagedWorktreeRemovalPhase::FilesystemComplete,
];

/// The deletion journal moves one step forward, or to `needs_review` from any phase. A write may
/// repeat its phase to record a manifest digest. Nothing leaves `needs_review`: a person has to
/// look at what it preserved, so no recovery path may walk it back into deletion.
pub fn managed_worktree_removal_phase_allowed(
    from: ManagedWorktreeRemovalPhase,
    to: ManagedWorktreeRemovalPhase,
) -> bool {
    if from == to || to == ManagedWorktreeRemovalPhase::NeedsReview {
        return true;
    }
    if from == ManagedWorktreeRemovalPhase::NeedsReview {
        return false;
    }
    let index = |phase: ManagedWorktreeRemovalPhase| REMOVAL_PHASE_ORDER.iter().position(|entry| *entry == phase);
    match (index(from), index(to)) {
        (Some(from), Some(to)) => to == from + 1,
        _ => false,
    }
}

/// Git removed the worktree, but Aiden could not remove its workspace record.
#[derive(Debug, Error)]
#[error("Git removed the managed worktree, but Aiden could not remove its workspace record.")]
pub struct ManagedWorktreeRemovalError {
    /// The metadata cleanup error.
    pub errors: Vec<String>,
}

/// The steps of a managed-workspace removal.
pub trait RemovalDependencies {
    /// The deletion result.
    type Result;

    /// Delete the worktree (filesystem + Git registration).
    fn delete_worktree(&mut self) -> Result<Self::Result, String>;
    /// Whether the deletion attempt may already have mutated the filesystem or Git registration.
    fn destructive_mutation_attempted(&self, _error: &str) -> Option<bool> {
        None
    }
    /// Whether a durable deletion journal is pending.
    fn deletion_pending(&mut self) -> Option<Result<bool, String>> {
        None
    }
    /// The workspace path probe (kept for parity; probes never decide metadata deletion).
    fn workspace_path_exists(&mut self) -> Result<bool, String>;
    /// The Git registration probe.
    fn worktree_registered(&mut self) -> Result<bool, String>;
    /// The worktree usability probe.
    fn worktree_usable(&mut self) -> Option<Result<bool, String>> {
        None
    }
    /// Remove the persisted workspace record.
    fn remove_workspace_record(&mut self) -> Result<(), String>;
    /// The irreversible boundary was crossed: workspace-scoped background work must stay paused.
    fn on_destructive_boundary(&mut self);
    /// A reconciled deletion result after a failure the caller can settle.
    fn reconciled_result(&mut self, _error: &str) -> Option<Self::Result> {
        None
    }
}

/// `removeManagedWorkspace(dependencies)`.
pub fn remove_managed_workspace<D: RemovalDependencies>(
    dependencies: &mut D,
) -> Result<D::Result, RemoveError<D::Result>> {
    // Only a resolved deletion transaction may discard its durable workspace ownership record.
    // Git deregistration is an intermediate observation, not proof that descriptor-bound
    // quarantine cleanup and its journal finished, so the failing path never probes.
    let result = match dependencies.delete_worktree() {
        Ok(result) => result,
        Err(error) => {
            let attempted = dependencies.destructive_mutation_attempted(&error);
            if attempted != Some(false) {
                dependencies.on_destructive_boundary();
            }
            return Err(RemoveError::Failed { error, reconciled: None });
        }
    };
    dependencies.on_destructive_boundary();
    dependencies.remove_workspace_record().map_err(|cleanup_error| RemoveError::Record {
        source: ManagedWorktreeRemovalError { errors: vec![cleanup_error] },
    })?;
    Ok(result)
}

/// Why a removal did not complete.
#[derive(Debug)]
pub enum RemoveError<T> {
    /// The deletion itself failed.
    Failed {
        /// The deletion error.
        error: String,
        /// A result the caller's probe reconciled after the failure.
        reconciled: Option<T>,
    },
    /// Git removed the worktree but metadata cleanup failed.
    Record {
        /// The cleanup error.
        source: ManagedWorktreeRemovalError,
    },
}

impl<T> std::fmt::Display for RemoveError<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { error, .. } => f.write_str(error),
            Self::Record { source } => write!(f, "{source}"),
        }
    }
}

impl<T: std::fmt::Debug> std::error::Error for RemoveError<T> {}
