//! The window's one read of its active workspace's repository (`useGitInfo`, `useGitBranches`): the
//! Git chip, Quick View, the branch menus and the composer's branch all show what it answers.
//!
//! Git can take its time (a large checkout, a slow filter), so it runs on a thread of its own. One
//! read runs at a time, the window shows what it last knew until the answer comes, and an answer for
//! a folder that is no longer open is dropped.

use std::path::{Path, PathBuf};

use aiden_git::{CancelToken, GitBranches, GitService};

use crate::app::App;
use crate::environment_ui::WorkspaceGitProbe;

/// What Git said about a folder.
#[derive(Debug, Clone)]
pub(super) struct GitAnswer {
    pub(super) branches: GitBranches,
    /// Its page on GitHub, when `origin` is there.
    github_url: Option<String>,
}

/// Asks Git about `folder`; not for the window's thread.
pub(super) fn ask(
    git: &GitService,
    folder: &Path,
    known: Option<&GitAnswer>,
    cancel: &CancelToken,
) -> Result<GitAnswer, String> {
    let branches = git.branches(folder, Some(cancel)).map_err(|error| error.message)?;
    let github_url = match known.and_then(|known| known.github_url.clone()) {
        _ if !branches.info.has_remote => None,
        Some(url) => Some(url),
        None => crate::environment_ui::github_url_of_origin(folder),
    };
    Ok(GitAnswer { branches, github_url })
}

/// The read that runs now.
#[derive(Debug)]
pub(super) struct Reading {
    number: u64,
    workspace_id: String,
    folder: PathBuf,
    /// Quick View's own regular look, which counts no lines while nothing changed.
    regular: bool,
    cancel: CancelToken,
}

/// Why the window asks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Something may have changed: a fresh answer is enough.
    Now,
    /// Quick View looks regularly while it is open.
    Regular,
}

impl Reading {
    pub(super) fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }
}

impl super::GitQueries {
    /// The number of the read that runs now, if one does.
    pub fn reading(&self) -> Option<u64> {
        self.reading.as_ref().map(|reading| reading.number)
    }
}

impl App {
    /// Reads the active workspace's repository again, unless a fresh answer is known. What is known
    /// shows at once.
    pub fn refresh_workspace_git_probe(&mut self) {
        self.look_at_workspace_git(Look::Now);
    }

    /// Quick View's look at the repository, however fresh the last answer is.
    pub(crate) fn watch_workspace_git(&mut self) {
        self.look_at_workspace_git(Look::Regular);
    }

    /// When the open workspace's repository last answered.
    pub(crate) fn workspace_git_read_at(&self) -> Option<i64> {
        let (id, _) = self.git_workspace()?;
        self.git_queries.entries.get(&id).map(|entry| entry.fetched_at)
    }

    /// The workspace on screen and its folder, when the window may read it.
    fn git_workspace(&self) -> Option<(String, String)> {
        let workspace = self.top_bar_workspace_entry().filter(|workspace| !workspace.no_workspace)?;
        let folder = workspace.folder_path.clone().filter(|folder| !folder.is_empty())?;
        (self.workspace_permission_for(&workspace.id) != "none").then(|| (workspace.id.clone(), folder))
    }

    fn look_at_workspace_git(&mut self, look: Look) {
        let Some((workspace_id, folder)) = self.git_workspace() else {
            self.environment_ui.git_probe = WorkspaceGitProbe::default();
            return;
        };
        let now = self.now();
        match self.git_queries.known(&workspace_id, Path::new(&folder)).cloned() {
            Some(answer) => {
                self.show_workspace_git(&workspace_id, &folder, &answer);
                if look == Look::Now {
                    self.refresh_workspace_line_counts();
                }
            }
            None if self.environment_ui.git_probe.folder.as_deref() != Some(&folder) => {
                self.environment_ui.git_probe =
                    WorkspaceGitProbe { folder: Some(folder.clone()), ..Default::default() };
            }
            None => {}
        }
        if look == Look::Regular || !self.git_queries.is_fresh(&workspace_id, now) {
            self.read_workspace_git(workspace_id, PathBuf::from(folder), look);
        }
    }

    fn read_workspace_git(&mut self, workspace_id: String, folder: PathBuf, look: Look) {
        if let Some(reading) = &mut self.git_queries.reading {
            if reading.workspace_id == workspace_id && reading.folder == folder {
                // An event that came meanwhile marked it stale: its answer has it read again.
                reading.regular &= look == Look::Regular;
            } else {
                // Nobody waits for it any more; the open folder is read as soon as it ends.
                reading.cancel.cancel();
            }
            return;
        }
        let known = self.git_queries.known(&workspace_id, &folder).cloned();
        let git = crate::workspace_folder::shared_git_service(self);
        if known.is_none() || self.git_queries.is_stale(&workspace_id) {
            // The service may still hold what the repository said before the event.
            git.note_outside_change();
        }
        let cancel = CancelToken::new();
        let reading = Reading {
            number: self.git_queries.reads + 1,
            workspace_id: workspace_id.clone(),
            folder: folder.clone(),
            regular: look == Look::Regular,
            cancel: cancel.clone(),
        };
        let started = self.run_apart(move || ask(&git, &folder, known.as_ref(), &cancel), App::workspace_git_answered);
        // A thread that cannot start leaves what is known, as a read that failed does.
        if started.is_ok() {
            let now = self.now();
            self.git_queries.begin(reading, now);
        } else {
            let now = self.now();
            self.git_queries.failed(&reading.workspace_id, &reading.folder, now);
        }
    }

    fn workspace_git_answered(&mut self, answer: Result<GitAnswer, String>) {
        let Some(reading) = self.git_queries.reading.take() else { return };
        let open = self.git_workspace();
        if open.as_ref().is_none_or(|(id, folder)| *id != reading.workspace_id || Path::new(folder) != reading.folder) {
            self.git_queries.unanswered(&reading.workspace_id);
            self.refresh_workspace_git_probe();
            return;
        }
        let now = self.now();
        let again = self.git_queries.is_stale(&reading.workspace_id) || reading.cancel.is_cancelled();
        // A read that failed keeps what was known (`useGitInfo` keeps its data) and is tried again.
        if let Ok(answer) = answer {
            let folder = reading.folder.to_string_lossy().into_owned();
            self.git_queries.publish(&reading.workspace_id, answer.clone(), now);
            let changed = self.show_workspace_git(&reading.workspace_id, &folder, &answer);
            if changed || !reading.regular {
                self.refresh_workspace_line_counts();
            }
            if changed {
                self.sync();
            }
        } else if again {
            self.git_queries.unanswered(&reading.workspace_id);
        } else {
            self.git_queries.failed(&reading.workspace_id, &reading.folder, now);
        }
        if again {
            self.refresh_workspace_git_probe();
        }
    }

    /// Puts `answer` on screen; whether it says something new.
    fn show_workspace_git(&mut self, workspace_id: &str, folder: &str, answer: &GitAnswer) -> bool {
        let GitAnswer { branches, github_url } = answer;
        let info = &branches.info;
        let previous = &self.environment_ui.git_probe;
        let mut probe = WorkspaceGitProbe {
            folder: Some(folder.to_owned()),
            is_repo: info.is_repo,
            branch: info.branch.clone(),
            detached: info.detached,
            unborn: info.unborn,
            github_url: github_url.clone(),
            branches: branches.branches.clone(),
            changed_files: usize::try_from(info.uncommitted).unwrap_or(usize::MAX),
            ahead: usize::try_from(info.ahead).unwrap_or(usize::MAX),
            behind: usize::try_from(info.behind).unwrap_or(usize::MAX),
            upstream: info.upstream.clone(),
            default_branch: info.default_branch.clone(),
            remote_branches: branches.remote_branches.clone(),
            additions: 0,
            deletions: 0,
        };
        if probe.folder == previous.folder && probe.changed_files > 0 {
            // Keep the last known totals until their own background read answers.
            probe.additions = previous.additions;
            probe.deletions = previous.deletions;
        }
        let mut changed = probe != *previous;
        self.environment_ui.git_probe = probe;
        // The composer shares the read: its branch, and the base of a New worktree draft
        // (`useGitBranches(workspaceId, open || draftNewWorktree)`).
        let branch = Some((workspace_id.to_owned(), info.branch.clone().filter(|_| info.is_repo)));
        changed |= self.workspace_folder.cached_branch != branch;
        self.workspace_folder.cached_branch = branch;
        crate::worktree_send::branches_read(self, workspace_id, branches);
        crate::quick_view::git_answered(self);
        changed
    }
}
