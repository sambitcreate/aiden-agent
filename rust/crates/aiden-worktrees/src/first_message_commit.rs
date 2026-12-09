//! First send in New worktree (`main/services/chat-first-message-commit.ts` worktree path).
//!
//! The managed worktree is created (or reused) for the draft, then the chat is saved in it. A
//! worktree failure saves nothing and returns a recoverable `worktree-failed` result; chat-save
//! failures are ordinary errors and leave the worktree recorded for the retry.

use thiserror::Error;

use crate::first_message::{
    FirstMessageWorktreeFailure, FirstMessageWorktreeInfo, FirstMessageWorktreeProgress, FirstMessageWorktreeRequest,
    FirstMessageWorktreeSettingsChangedError,
};

/// A failed conversation-first worktree send reason (TS `WORKTREE_FAILURE_REASONS`).
pub const WORKTREE_FAILURE_REASONS: [(&str, &str); 4] = [
    ("preparing", "Aiden couldn't prepare the new worktree."),
    ("fetching", "Aiden couldn't fetch the base branch."),
    ("creating", "Aiden couldn't create the new worktree."),
    ("ready", "Aiden couldn't create the new worktree."),
];

/// The short user-facing sentence for a failure phase (`None` when the phase is unknown).
pub fn worktree_failure_reason(phase: &str) -> Option<&'static str> {
    WORKTREE_FAILURE_REASONS.iter().find(|(name, _)| *name == phase).map(|(_, reason)| *reason)
}

/// A worktree first-message failure: nothing was saved, and the draft can Retry, use the existing
/// worktree, or run in this checkout.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorktreeCommitError {
    /// The worktree could not be made.
    #[error("worktree-failed")]
    Failed {
        /// The short sentence.
        reason: String,
        /// Git's message (at most 500 characters).
        detail: Option<String>,
    },
    /// This draft already has a worktree with other settings.
    #[error("worktree-settings-changed")]
    SettingsChanged {
        /// The short sentence.
        reason: String,
        /// The existing worktree.
        worktree: ExistingWorktree,
    },
}

/// The existing worktree a settings-changed result offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingWorktree {
    /// The workspace it was saved under.
    pub workspace_id: String,
    /// Its branch.
    pub branch: String,
    /// The base ref it was sent with.
    pub base_ref: String,
    /// The origin choice it was sent with.
    pub from_origin: bool,
    /// The explicit name it was sent with.
    pub branch_name: Option<String>,
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// `worktreeFailure(error)`.
pub fn worktree_commit_error(error: &FirstMessageWorktreeFailure) -> WorktreeCommitError {
    match error {
        FirstMessageWorktreeFailure::SettingsChanged(FirstMessageWorktreeSettingsChangedError {
            workspace_id,
            branch,
            base_ref,
            from_origin,
            requested_branch_name,
            start_point: _,
        }) => WorktreeCommitError::SettingsChanged {
            reason: error.to_string(),
            worktree: ExistingWorktree {
                workspace_id: workspace_id.clone(),
                branch: branch.clone(),
                base_ref: base_ref.clone(),
                from_origin: *from_origin,
                branch_name: requested_branch_name.clone(),
            },
        },
        FirstMessageWorktreeFailure::Failed(failure) => {
            let detail = failure.message.trim();
            WorktreeCommitError::Failed {
                reason: worktree_failure_reason(&failure.phase)
                    .unwrap_or("Aiden couldn't create the new worktree.")
                    .to_owned(),
                detail: (!detail.is_empty()).then(|| truncate_chars(detail, 500)),
            }
        }
    }
}

/// The two steps a worktree first send needs.
pub trait WorktreeFirstMessageDependencies {
    /// The saved chat's id.
    type Chat;

    /// Create or reuse the draft's worktree.
    #[allow(clippy::result_large_err, reason = "the public failure type is part of the existing coordinator API")]
    fn ensure_worktree(
        &mut self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
    ) -> Result<FirstMessageWorktreeInfo, FirstMessageWorktreeFailure>;
    /// The ordinary first-message commit, run against the new worktree workspace.
    fn commit(&mut self, workspace_id: &str) -> Result<Self::Chat, String>;
    /// Resolve a skill selection in the workspace it was chosen in (throws when stale).
    fn resolve_skill(&mut self, workspace_id: &str, invocation_id: &str) -> Result<(), String>;
}

/// A worktree first send result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeFirstMessageResult<C> {
    /// The chat was saved in the new worktree.
    Ok {
        /// The saved chat.
        chat: C,
        /// The worktree.
        worktree: FirstMessageWorktreeInfo,
    },
    /// The chat was not saved.
    Failed(WorktreeCommitError),
}

/// `createWorktreeFirstMessageCommitter(deps)` for one send.
pub fn worktree_first_message_commit<D: WorktreeFirstMessageDependencies>(
    dependencies: &mut D,
    request: &FirstMessageWorktreeRequest,
    skill: Option<(&str, &str)>,
    seed: &str,
    on_progress: &mut dyn FnMut(FirstMessageWorktreeProgress),
) -> WorktreeFirstMessageResult<D::Chat> {
    if let Some((workspace_id, invocation_id)) = skill
        && let Err(error) = dependencies.resolve_skill(workspace_id, invocation_id)
    {
        return WorktreeFirstMessageResult::Failed(WorktreeCommitError::Failed {
            reason: "Aiden couldn't prepare the new worktree.".to_owned(),
            detail: Some(truncate_chars(&error, 500)),
        });
    }
    let worktree = match dependencies.ensure_worktree(request, seed, on_progress) {
        Ok(worktree) => worktree,
        Err(error) => return WorktreeFirstMessageResult::Failed(worktree_commit_error(&error)),
    };
    match dependencies.commit(&worktree.workspace_id) {
        Ok(chat) => WorktreeFirstMessageResult::Ok { chat, worktree },
        Err(error) => WorktreeFirstMessageResult::Failed(WorktreeCommitError::Failed {
            reason: "Aiden couldn't create the new worktree.".to_owned(),
            detail: Some(truncate_chars(&error, 500)),
        }),
    }
}
