//! Commit the workspace record for an already-created managed worktree
//! (`main/services/managed-worktree-creation-core.ts`).
//!
//! A failed post-save authority check normally removes the record and rolls Git back. If record
//! removal fails, the record may still be renderer-visible, so preserving the checkout is the only
//! consistent and recoverable outcome.

use std::error::Error;
use std::fmt;

use thiserror::Error;

/// A creation failure that carries its own recovery-preserving message.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct ManagedWorktreeCreationError {
    /// The user-facing message.
    pub message: String,
    /// The message for the log.
    pub log_message: String,
    /// The underlying errors, in order.
    pub errors: Vec<Box<dyn Error + Send + Sync>>,
}

/// The steps a creation commit needs; each one may fail.
pub trait CreationDependencies {
    /// The saved workspace value.
    type Workspace;

    /// Re-validate the source workspace before anything is written.
    fn validate_before_save(&mut self) -> Result<(), String>;
    /// Persist the workspace record and return it.
    fn save_workspace(&mut self) -> Result<Self::Workspace, String>;
    /// Authority check after the record exists.
    fn validate_after_save(&mut self, workspace: &Self::Workspace) -> Result<(), String>;
    /// Remove a record whose authority check failed.
    fn remove_workspace_record(&mut self, workspace: &Self::Workspace) -> Result<(), String>;
    /// Roll the created worktree back after the record could not be established.
    fn rollback_worktree(&mut self) -> Result<(), String>;
}

/// `commitManagedWorktreeCreation(dependencies)`.
///
/// A plain failure carries the original error as its message (TS rethrows it unchanged); only
/// the two recovery-preserving outcomes carry their own message and log message.
pub fn commit_managed_worktree_creation<D: CreationDependencies>(
    dependencies: &mut D,
) -> Result<D::Workspace, ManagedWorktreeCreationError> {
    let saved = match dependencies.validate_before_save().and_then(|()| dependencies.save_workspace()) {
        Ok(saved) => saved,
        Err(error) => return Err(roll_back(dependencies, error)),
    };
    if let Err(validation_error) = dependencies.validate_after_save(&saved) {
        if let Err(cleanup_error) = dependencies.remove_workspace_record(&saved) {
            // The record may still be renderer-visible: preserving the checkout is the only
            // consistent and recoverable outcome, so Git is never rolled back here.
            return Err(ManagedWorktreeCreationError {
                message: "Aiden saved the managed workspace but could not finish validation. The worktree was \
                          preserved so the workspace record remains usable."
                    .to_owned(),
                log_message: "Could not remove a managed workspace record after its source workspace changed; \
                              preserved the worktree."
                    .to_owned(),
                errors: vec![
                    Box::new(std::io::Error::other(validation_error)),
                    Box::new(std::io::Error::other(cleanup_error)),
                ],
            });
        }
        return Err(roll_back(dependencies, validation_error));
    }
    Ok(saved)
}

/// Roll the created worktree back after `error`; a rollback failure is itself a preserving error.
fn roll_back<D: CreationDependencies>(dependencies: &mut D, error: String) -> ManagedWorktreeCreationError {
    match dependencies.rollback_worktree() {
        Ok(()) => ManagedWorktreeCreationError {
            message: error.clone(),
            log_message: String::new(),
            errors: vec![Box::new(std::io::Error::other(error))],
        },
        Err(rollback_error) => ManagedWorktreeCreationError {
            message: "Aiden could not save or fully roll back the worktree. Inspect `git worktree list` before \
                      retrying."
                .to_owned(),
            log_message: "Could not roll back a managed worktree after workspace persistence failed.".to_owned(),
            errors: vec![Box::new(std::io::Error::other(error)), Box::new(std::io::Error::other(rollback_error))],
        },
    }
}

impl fmt::Display for CreationOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// A creation outcome without a typed error (`Display` parity for callers that log it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationOutcome {
    /// The message.
    pub message: String,
}
