//! `GitService.checkout` / `createBranch`: ref-validated branch switches that never pass a
//! branch name through a shell.

use std::path::Path;

use crate::cancel::CancelToken;
use crate::error::{GitError, GitErrorCode};
use crate::service::{GitService, RepositoryPaths, RunOptions};

impl GitService {
    fn validate_branch_name(&self, repo: &RepositoryPaths, name: &str) -> Result<(), GitError> {
        let result = self.run(
            &repo.cwd,
            &["check-ref-format", "--branch", name],
            &RunOptions { allow_exit_codes: &[1, 128], ..RunOptions::default() },
        )?;
        if result.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        Ok(())
    }

    fn require_head(&self, repo: &RepositoryPaths) -> Result<String, GitError> {
        let head = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", "HEAD"],
            &RunOptions { allow_exit_codes: &[128], ..RunOptions::default() },
        )?;
        if head.exit_code != 0 {
            return Err(GitError::new(
                GitErrorCode::Unborn,
                "Create the repository's first commit before creating another branch or worktree.",
            ));
        }
        Ok(head.stdout.trim().to_owned())
    }

    /// `localBranchNames`.
    pub fn local_branch_names(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<Vec<String>, GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        let result = self.run(
            &repo.cwd,
            &["for-each-ref", "--format=%(refname:strip=2)%00", "refs/heads"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        Ok(result.stdout.split('\0').map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned).collect())
    }

    /// `checkout`: switch to an existing local branch.
    pub fn checkout(&self, cwd: &Path, name: &str, cancel: Option<&CancelToken>) -> Result<(), GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        self.validate_branch_name(&repo, name)?;
        self.enqueue_mutation(&repo.common_dir, || {
            let exists = self.run(
                &repo.cwd,
                &["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")],
                &RunOptions { allow_exit_codes: &[1], ..RunOptions::default() },
            )?;
            if exists.exit_code != 0 {
                return Err(GitError::new(
                    GitErrorCode::InvalidRef,
                    format!("Local branch \u{201c}{name}\u{201d} no longer exists."),
                ));
            }
            self.run(
                &repo.cwd,
                &["switch", "--no-guess", "--", name],
                &RunOptions { mutation: true, cancel, ..RunOptions::default() },
            )?;
            Ok(())
        })
    }

    /// `createBranch`: create and switch to a branch at HEAD.
    pub fn create_branch(&self, cwd: &Path, name: &str, cancel: Option<&CancelToken>) -> Result<(), GitError> {
        let Some(repo) = self.repository_paths(cwd, cancel)? else {
            return Err(GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository."));
        };
        self.validate_branch_name(&repo, name)?;
        self.enqueue_mutation(&repo.common_dir, || {
            self.require_head(&repo)?;
            self.run(
                &repo.cwd,
                &["switch", "-c", name, "--"],
                &RunOptions { mutation: true, cancel, ..RunOptions::default() },
            )?;
            Ok(())
        })
    }
}
