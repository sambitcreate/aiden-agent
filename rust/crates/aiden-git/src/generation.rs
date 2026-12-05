//! `generationGitContext`: optional prompt enrichment. Any Git failure becomes
//! `{ isRepo: false }`, but cancellation always propagates.

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::service::GitInfo;

/// The lookup `generation_git_context` enriches with (`GitService::info` in the app).
pub type GitInfoLookup<'a> = &'a dyn Fn(&str, &CancelToken) -> Result<GitInfo, GitError>;

/// Git metadata for a generation prompt; never a replacement for managed-worktree admission.
pub fn generation_git_context(
    folder_path: Option<&str>,
    cancel: &CancelToken,
    lookup: GitInfoLookup<'_>,
) -> Result<GitInfo, GitError> {
    if cancel.is_cancelled() {
        return Err(GitError::aborted());
    }
    let Some(folder) = folder_path.filter(|f| !f.is_empty()) else { return Ok(GitInfo::not_repo()) };
    match lookup(folder, cancel) {
        Ok(info) => {
            if cancel.is_cancelled() {
                return Err(GitError::aborted());
            }
            Ok(info)
        }
        Err(error) => {
            if cancel.is_cancelled() || error.is_aborted() {
                return Err(if error.is_aborted() { error } else { GitError::aborted() });
            }
            Ok(GitInfo::not_repo())
        }
    }
}
