//! Managed worktrees a paired phone makes and removes (`worktrees: workspaceWorktreeApplicationService`
//! in `aiden-remote-service-main.ts`): the window's own application service, run on the window.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_host::files::WorkspaceOwner;
use aiden_remote_host::git::{RemoteWorktreesPort, ValidateWorktree};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_worktrees::WorktreeServiceError;

use super::DesktopRemoteDeps;
use crate::app::App;
use crate::app_proposals::Window;

struct WindowWorktrees {
    window: Window,
}

impl WindowWorktrees {
    /// Runs `task` on the window. The window may itself wait for the async runtime, so the thread
    /// that waits here must not hold up the runtime's other work.
    fn on_window<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut App) -> HostResult<T> + Send + 'static,
    ) -> HostResult<T> {
        let call = || self.window.call(move |app| Ok(task(app)));
        let shared = tokio::runtime::Handle::try_current()
            .is_ok_and(|runtime| runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
        let answer = if shared { tokio::task::block_in_place(call) } else { call() };
        answer.map_err(HostError::msg)?
    }
}

impl RemoteWorktreesPort for WindowWorktrees {
    fn create(
        &self,
        _owner: &WorkspaceOwner,
        source_workspace_id: &str,
        branch: &str,
        name: &str,
    ) -> HostResult<Value> {
        let [source, branch, name] = [source_workspace_id, branch, name].map(str::to_owned);
        self.on_window(move |app| {
            let name = Some(name.as_str());
            crate::worktree_delete::create_named_worktree(app, &source, &branch, name).map_err(|error| refusal(&error))
        })
    }

    fn remove(&self, _owner: &WorkspaceOwner, workspace_id: &str, validate: ValidateWorktree) -> HostResult<Value> {
        let workspace_id = workspace_id.to_owned();
        self.on_window(move |app| {
            let removed = crate::worktree_delete::remove_checked(app, &workspace_id, validate)?;
            Ok(aiden_json::json!({ "branchDeleted": removed.branch_deleted }))
        })
    }
}

/// `mapGitError` over what the worktree service reports.
pub(crate) fn refusal(error: &WorktreeServiceError) -> HostError {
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
            aiden_remote_host::ServiceError::new(ErrorCode::OperationStale, "The Git operation was cancelled.", 409)
                .retryable(),
        ),
        Some("not_repo") => git("This workspace is not a Git repository."),
        Some(_) => git("This Git operation is not available for the current workspace state."),
        None => {
            eprintln!("aiden remote: a managed worktree change failed: {}", error.message);
            HostError::service(ErrorCode::InternalError, "Aiden could not complete this Git operation.", 500)
        }
    }
}

/// Keeps the refusal of `validate` through the worktree service, whose own errors carry no wire code.
pub(crate) struct Checked {
    validate: ValidateWorktree,
    refused: Mutex<Option<HostError>>,
}

impl Checked {
    pub(crate) fn new(validate: ValidateWorktree) -> Self {
        Self { validate, refused: Mutex::default() }
    }

    pub(crate) fn check(&self, workspace: &Object) -> Result<(), WorktreeServiceError> {
        (self.validate)(workspace).map_err(|error| {
            let message = error.to_string();
            *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            WorktreeServiceError::new(message)
        })
    }

    /// What the phone is told about `error`.
    pub(crate) fn refusal(self, error: &WorktreeServiceError) -> HostError {
        let refused = self.refused.into_inner().unwrap_or_else(PoisonError::into_inner);
        refused.unwrap_or_else(|| refusal(error))
    }
}

/// `options.worktrees`.
pub(super) fn managed_worktrees(deps: &DesktopRemoteDeps) -> Arc<dyn RemoteWorktreesPort> {
    Arc::new(WindowWorktrees { window: Window::new(deps.ui.clone()) })
}
