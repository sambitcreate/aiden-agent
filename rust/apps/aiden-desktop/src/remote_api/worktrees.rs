//! Managed worktrees a paired phone makes and removes (`worktrees: workspaceWorktreeApplicationService`
//! in `aiden-remote-service-main.ts`): the window's own application service, run on the request's thread.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_host::files::WorkspaceOwner;
use aiden_remote_host::git::{RemoteWorktreesPort, ValidateWorktree};
use aiden_remote_host::operations::ActionError;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::ErrorCode;
use aiden_worktrees::WorktreeServiceError;

use super::DesktopRemoteDeps;
use crate::environment_ui::files::session::UnsavedFiles;
use crate::remote_workspaces::refuse_unsaved_edit;
use crate::worktree_delete::{ManagedWorktrees, WINDOW_UNAVAILABLE};

struct PhoneWorktrees {
    worktrees: ManagedWorktrees,
    unsaved_files: Arc<UnsavedFiles>,
}

/// Runs `work` here. A thread that also drives the runtime's other work hands that on first: Git and
/// the window can both keep this one waiting.
pub(super) fn waiting<T>(work: impl FnOnce() -> T) -> T {
    let shared = tokio::runtime::Handle::try_current()
        .is_ok_and(|runtime| runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if shared { tokio::task::block_in_place(work) } else { work() }
}

impl RemoteWorktreesPort for PhoneWorktrees {
    fn create(&self, owner: &WorkspaceOwner, source_workspace_id: &str, branch: &str, name: &str) -> HostResult<Value> {
        waiting(|| self.worktrees.create(Some(owner), source_workspace_id, branch, Some(name)))
            .map_err(|error| refusal(&error))
    }

    fn remove(
        &self,
        owner: &WorkspaceOwner,
        workspace_id: &str,
        validate: ValidateWorktree,
    ) -> Result<Value, ActionError> {
        let checked = Checked::new(validate);
        let mut unsaved = None;
        let mut check = |workspace: &Value| {
            let Some(workspace) = workspace.as_object() else { return Ok(()) };
            checked.check(workspace)?;
            refuse_unsaved_edit(&self.unsaved_files, workspace).map_err(|error| {
                let message = error.to_string();
                unsaved = Some(error);
                WorktreeServiceError::new(message)
            })
        };
        let removed = waiting(|| self.worktrees.remove(Some(owner), workspace_id, Some(&mut check)));
        // Nothing was removed: the same request works once the edit is saved.
        if let Some(error) = unsaved {
            return Err(ActionError::NotExecuted(error));
        }
        match removed {
            Ok(removed) => Ok(aiden_json::json!({ "branchDeleted": removed.branch_deleted })),
            // Nothing was removed yet: the same request may be sent again.
            Err(error) if error.code.as_deref() == Some(WINDOW_UNAVAILABLE) => Err(ActionError::NotExecuted(
                HostError::Service(ServiceError::new(ErrorCode::WorkspaceChanging, error.message, 409).retryable()),
            )),
            Err(error) => Err(checked.refusal(&error).into()),
        }
    }
}

/// `mapGitError` over what the worktree service reports.
fn refusal(error: &WorktreeServiceError) -> HostError {
    let git = |message: &str| HostError::service(ErrorCode::GitCapabilityDenied, message, 409);
    // `ManagedWorktreeProcessActiveError`: nothing changed yet, and the phone may try again.
    if error.message.contains("terminal process") {
        return git(&error.message);
    }
    match error.code.as_deref() {
        Some("insufficient_disk_space") => git(
            "There is not enough free disk space on your computer for this managed worktree. Free space and try again.",
        ),
        Some("capacity_unavailable") => git(
            "Your computer could not verify disk capacity for this managed worktree. Check its storage and try again.",
        ),
        Some("stale_snapshot" | "dirty_worktree" | "conflicted") => {
            HostError::service(ErrorCode::OperationStale, "The repository changed. Refresh Git and try again.", 409)
        }
        Some("invalid_input" | "invalid_ref") => {
            HostError::service(ErrorCode::InvalidRequest, "The Git request is invalid.", 400)
        }
        Some("aborted") => HostError::Service(
            ServiceError::new(ErrorCode::OperationStale, "The Git operation was cancelled.", 409).retryable(),
        ),
        Some("not_repo") => git("This workspace is not a Git repository."),
        Some(_) => git("This Git operation is not available for the current workspace state."),
        None => {
            let message = aiden_shared::redaction::redact_diagnostic_text(&error.message);
            eprintln!("aiden remote: a managed worktree change failed: {message}");
            HostError::service(ErrorCode::InternalError, "Aiden could not complete this Git operation.", 500)
        }
    }
}

/// Keeps the refusal of `validate` through the worktree service, whose own errors carry no wire code.
struct Checked {
    validate: ValidateWorktree,
    refused: Mutex<Option<HostError>>,
}

impl Checked {
    fn new(validate: ValidateWorktree) -> Self {
        Self { validate, refused: Mutex::default() }
    }

    fn check(&self, workspace: &Object) -> Result<(), WorktreeServiceError> {
        (self.validate)(workspace).map_err(|error| {
            let message = error.to_string();
            *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            WorktreeServiceError::new(message)
        })
    }

    /// What the phone is told about `error`.
    fn refusal(self, error: &WorktreeServiceError) -> HostError {
        let refused = self.refused.into_inner().unwrap_or_else(PoisonError::into_inner);
        refused.unwrap_or_else(|| refusal(error))
    }
}

/// `options.worktrees`.
pub(super) fn managed_worktrees(deps: &DesktopRemoteDeps) -> Arc<dyn RemoteWorktreesPort> {
    Arc::new(PhoneWorktrees { worktrees: deps.worktrees.clone(), unsaved_files: Arc::clone(&deps.unsaved_files) })
}
