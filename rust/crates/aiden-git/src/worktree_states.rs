//! What Settings > Storage asks Git about every managed worktree at once (`managedWorktreeStates`):
//! uncommitted changes, and commits no remote holds.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::service::RunOptions;
use crate::{CancelToken, GitError, GitService, parse_git_status};

/// `DEFAULT_WORKTREE_STATE_CONCURRENCY`: Git processes at a time.
const CONCURRENCY: usize = 6;

/// `STORAGE_WORKTREE_STATUS_ARGS`.
const STATUS_ARGS: &[&str] = &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"];

/// One managed worktree to look at (`ManagedWorktreeStateTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeStateTarget {
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
}

/// `ManagedWorktreeState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorktreeState {
    /// Files changed or not tracked.
    pub uncommitted: u64,
    /// Commits no remote holds.
    pub unpushed: u64,
}

/// A repository's branches and remote-tracking refs, read once for all of its worktrees.
struct Refs {
    top_level: PathBuf,
    /// Every ref's commit, by full name.
    commits: HashMap<String, String>,
    /// Each branch's configured upstream, by full name.
    upstreams: HashMap<String, String>,
    /// The remote-tracking refs, without any remote's `HEAD`.
    remotes: Vec<String>,
}

/// Runs `job` over `items`, at most [`CONCURRENCY`] at a time, until `cancel`; keeps their order.
fn each<T: Sync, R: Send>(items: &[T], cancel: &CancelToken, job: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
    let results: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(CONCURRENCY) {
            scope.spawn(|| {
                while !cancel.is_cancelled() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else { return };
                    let result = job(item);
                    results.lock().unwrap_or_else(PoisonError::into_inner)[index] = Some(result);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(PoisonError::into_inner)
}

impl GitService {
    /// The state of each of `targets`, in their order. A worktree that cannot be read, or was not
    /// reached before `cancel`, is `None`: "nothing unpushed" is what lets one be removed.
    ///
    /// A repository's refs are read once for all of its worktrees; a repository whose refs cannot be
    /// listed is asked about each worktree on its own instead.
    pub fn managed_worktree_states(
        &self,
        targets: &[WorktreeStateTarget],
        cancel: &CancelToken,
    ) -> Vec<Option<WorktreeState>> {
        let mut seen = HashSet::new();
        let repositories: Vec<&Path> =
            targets.iter().map(|target| target.repository_path.as_path()).filter(|path| seen.insert(*path)).collect();
        let refs = each(&repositories, cancel, |repository| self.repository_refs(repository, cancel).ok());
        let refs: HashMap<&Path, Refs> =
            repositories.iter().zip(refs).filter_map(|(path, refs)| Some((*path, refs??))).collect();
        let states = each(targets, cancel, |target| {
            let status = self.worktree_uncommitted(&target.worktree_path, cancel);
            let unpushed = match refs.get(target.repository_path.as_path()) {
                Some(refs) => self.unpushed_by_refs(refs, &target.branch, cancel),
                None => self
                    .managed_worktree_unpushed_commits(&target.repository_path, &target.branch, Some(cancel))
                    .map(Some),
            };
            Some(WorktreeState { uncommitted: status.ok()?, unpushed: unpushed.ok()?? })
        });
        states.into_iter().map(Option::flatten).collect()
    }

    fn repository_refs(&self, repository: &Path, cancel: &CancelToken) -> Result<Refs, GitError> {
        let paths = self.repository_paths(repository, Some(cancel))?.ok_or_else(crate::worktrees::not_a_repository)?;
        let format = "--format=%(refname)%09%(upstream)%09%(objectname)";
        let listed = self.run(
            &paths.top_level,
            &["for-each-ref", format, "refs/heads", "refs/remotes"],
            &RunOptions { cancel: Some(cancel), ..RunOptions::default() },
        )?;
        let mut refs = Refs {
            top_level: paths.top_level,
            commits: HashMap::new(),
            upstreams: HashMap::new(),
            remotes: Vec::new(),
        };
        for line in listed.stdout.lines() {
            let mut fields = line.split('\t');
            let (Some(name), Some(upstream), Some(commit)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            refs.commits.insert(name.to_owned(), commit.to_owned());
            if name.starts_with("refs/remotes/") {
                if !name.ends_with("/HEAD") {
                    refs.remotes.push(name.to_owned());
                }
            } else if !upstream.is_empty() {
                refs.upstreams.insert(name.to_owned(), upstream.to_owned());
            }
        }
        Ok(refs)
    }

    /// [`Self::managed_worktree_unpushed_commits`] from refs already listed; `None` when there is no
    /// such branch.
    fn unpushed_by_refs(&self, refs: &Refs, branch: &str, cancel: &CancelToken) -> Result<Option<u64>, GitError> {
        let branch = format!("refs/heads/{branch}");
        let Some(commit) = refs.commits.get(&branch) else { return Ok(None) };
        let upstream = refs.upstreams.get(&branch).filter(|upstream| refs.commits.contains_key(*upstream));
        let held = match upstream {
            Some(upstream) => refs.commits.get(upstream) == Some(commit),
            None => refs.remotes.iter().any(|remote| refs.commits.get(remote) == Some(commit)),
        };
        if held {
            return Ok(Some(0));
        }
        let range = upstream.map(|upstream| format!("{upstream}..{branch}"));
        let mut args = vec!["rev-list", "--count", range.as_deref().unwrap_or(&branch)];
        if range.is_none() && !refs.remotes.is_empty() {
            args.push("--not");
            args.extend(refs.remotes.iter().map(String::as_str));
        }
        let options = RunOptions { cancel: Some(cancel), ..RunOptions::default() };
        let count = self.run(&refs.top_level, &args, &options)?;
        crate::worktrees::commit_count(&count.stdout).map(Some)
    }

    fn worktree_uncommitted(&self, worktree: &Path, cancel: &CancelToken) -> Result<u64, GitError> {
        let options = RunOptions { cancel: Some(cancel), ..RunOptions::default() };
        let status = self.run(worktree, STATUS_ARGS, &options)?;
        Ok(parse_git_status(&status.stdout).uncommitted)
    }
}
