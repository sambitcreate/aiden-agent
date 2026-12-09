//! Workspace worktree application service (`main/services/workspace-worktree-application-service.ts`).
//!
//! Shared orchestration for Aiden-owned Git worktrees: resolve the base, create the worktree with
//! its ownership token, provision `.worktreeinclude` files, save the workspace record, and roll the
//! checkout back when persistence fails. Desktop and the Remote host both go through this service.

use std::path::{Path, PathBuf};

use aiden_git::GitService;

use crate::admission::ManagedWorktree;
use crate::admission::WORKTREE_OWNER_MARKER;
use crate::creation::{CreationDependencies, commit_managed_worktree_creation};
use crate::first_message::FirstMessageWorktreeBaseSource;
use crate::provisioner::{
    ManagedWorktreeProvisionerError, WorktreeProvisionerDependencies, provision_worktree_included_files,
};

/// A request to start a worktree from a base ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateFromBaseRequest {
    /// Local branch, remote-tracking branch, or `HEAD`.
    pub base_ref: String,
    /// Fetch the base branch from its upstream remote first.
    pub from_origin: bool,
    /// Explicit branch name, or `None` for Auto.
    pub branch_name: Option<String>,
    /// The seed for an Auto name (the first message).
    pub seed: String,
}

/// A created worktree plus its saved workspace id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFromBase {
    /// The branch.
    pub branch: String,
    /// The saved workspace id.
    pub workspace_id: String,
    /// The ref the checkout started from.
    pub start_point: String,
    /// The resolved commit.
    pub base_commit: String,
    /// How the base was chosen.
    pub base_source: FirstMessageWorktreeBaseSource,
}

/// The host steps the service needs (workspace storage, ids, tokens, rollback).
pub trait WorktreeApplicationDependencies {
    /// `<userData>/worktrees`.
    fn ensure_worktree_root(&mut self) -> Result<PathBuf, String>;
    /// Existing local branch names (for a unique Auto name).
    fn branch_names(&mut self, repository: &Path) -> Result<Vec<String>, String>;
    /// A fresh workspace id.
    fn create_workspace_id(&mut self) -> String;
    /// A fresh ownership token (lowercase UUID).
    fn create_ownership_token(&mut self) -> String;
    /// Persist the workspace for a managed worktree and return its id.
    fn save_workspace(&mut self, managed: &ManagedWorktree, name: &str) -> Result<String, String>;
    /// Remove a saved workspace record.
    fn remove_workspace(&mut self, workspace_id: &str) -> Result<(), String>;
    /// Delete the checkout and its Git registration after a failed save.
    fn rollback_worktree(&mut self, managed: &ManagedWorktree) -> Result<(), String>;
    /// `<source>/<branch>` display name.
    fn display_name(&mut self, source_name: &str, branch: &str, requested: Option<&str>) -> String;
    /// The source workspace's display name (for the worktree's name).
    fn source_name(&mut self, workspace_id: &str) -> Result<String, String>;
    /// Whether the source workspace changed since creation started.
    fn source_changed(&mut self, workspace_id: &str) -> bool;
    /// Progress callback.
    fn progress(&mut self, phase: &str, branch: Option<&str>, start_point: Option<&str>);
    /// Log a non-fatal problem.
    fn log_error(&mut self, scope: &str, message: &str, error: &str);
}

/// Create (or, for a retry, reuse) the managed worktree for `source_workspace_id`.
pub fn create_from_base<D: WorktreeApplicationDependencies>(
    dependencies: &mut D,
    git: &GitService,
    provisioner: &mut dyn WorktreeProvisionerDependencies,
    source_workspace_id: &str,
    repository: &Path,
    request: &CreateFromBaseRequest,
) -> Result<CreatedFromBase, String> {
    let branch = match &request.branch_name {
        Some(name) => {
            if !crate::params::is_valid_branch_name(name) {
                return Err("Enter a valid Git branch name.".to_owned());
            }
            name.clone()
        }
        None => {
            let existing = dependencies.branch_names(repository)?;
            let auto = crate::params::auto_worktree_branch_name(&request.seed);
            crate::params::unique_branch_name(&auto, &existing, 100)
                .ok_or_else(|| format!("Aiden could not find a free branch name near {auto}."))?
        }
    };
    if !crate::params::is_valid_branch_name(&branch) {
        return Err("Enter a valid Git branch name.".to_owned());
    }

    // From origin: fetch only the base branch, and start at `<remote>/<branch>` when it has an
    // upstream; without one the local base is used and the result says so.
    let mut start_point = request.base_ref.clone();
    let mut base_source = FirstMessageWorktreeBaseSource::Local;
    if request.from_origin && request.base_ref != "HEAD" {
        dependencies.progress("fetching", Some(&branch), Some(&request.base_ref));
        if let Some((remote, remote_branch)) = upstream_of(git, repository, &request.base_ref)? {
            let refspec = format!("+refs/heads/{remote_branch}:refs/remotes/{remote}/{remote_branch}");
            let fetched = git.run(repository, &["fetch", "--no-tags", &remote, &refspec], &Default::default());
            match fetched {
                Ok(out) if out.exit_code == 0 => {
                    start_point = format!("{remote}/{remote_branch}");
                    base_source = FirstMessageWorktreeBaseSource::Fetched;
                }
                Ok(_) | Err(_) => {
                    // Fetching the named base is best effort here: Git itself refuses an unborn
                    // start point, and the caller shows that message.
                    base_source = FirstMessageWorktreeBaseSource::Local;
                }
            }
        } else {
            base_source = FirstMessageWorktreeBaseSource::NoUpstream;
        }
    }

    let worktree_root = dependencies.ensure_worktree_root()?;
    let slug = aiden_git::worktree_branch_slug(&branch, aiden_git::AUTO_WORKTREE_SLUG_MAX_LENGTH);
    let mut worktree_path = worktree_root.join(&slug);
    let mut counter = 1;
    while std::fs::symlink_metadata(&worktree_path).is_ok() {
        counter += 1;
        worktree_path = worktree_root.join(format!("{slug}-{counter}"));
    }
    dependencies.progress("creating", Some(&branch), Some(&start_point));
    let created =
        git.create_worktree(repository, &worktree_path, &branch, &start_point).map_err(|error| error.message)?;
    let ownership_token = dependencies.create_ownership_token();
    let git_dir = worktree_git_dir(&created);
    if let Err(error) = write_owner_marker(&git_dir, &ownership_token) {
        remove_worktree(git, repository, &created.worktree_path, &branch).ok();
        return Err(error);
    }
    let (worktree_device, worktree_inode) = capture_checkout_identity(&created.worktree_path);
    let managed = ManagedWorktree {
        repository_path: created.repository_path.clone(),
        worktree_path: created.worktree_path.clone(),
        branch: created.branch.clone(),
        worktree_git_dir: git_dir,
        ownership_token: ownership_token.clone(),
        worktree_device,
        worktree_inode,
        created_from_head: created.created_from_head.clone(),
    };

    let mut provisioned: Vec<String> = Vec::new();
    if let Err(error) = provision_worktree_included_files(
        provisioner,
        &created.repository_path,
        &created.worktree_path,
        |name| provisioned.push(name.to_owned()),
        &mut || false,
    ) {
        dependencies.rollback_worktree(&managed).ok();
        remove_worktree(git, repository, &created.worktree_path, &branch).ok();
        return Err(provision_error_message(&error));
    }

    let source_name = dependencies.source_name(source_workspace_id).unwrap_or_else(|_| "Aiden".to_owned());
    let name = dependencies.display_name(&source_name, &branch, request.branch_name.as_deref());
    // TS parity: a source workspace that is changing invalidates the save before it happens.
    if dependencies.source_changed(source_workspace_id) {
        remove_worktree(git, repository, &created.worktree_path, &branch).ok();
        return Err("The source workspace changed while Aiden was creating the worktree.".to_owned());
    }
    let mut save = SaveWorkspace { dependencies, managed: &managed, name: &name, source_workspace_id, saved: false };
    let saved = match commit_managed_worktree_creation(&mut save) {
        Ok(saved) => saved,
        Err(error) => {
            dependencies.log_error("git", "Could not save a managed worktree.", &error.message);
            return Err(error.message);
        }
    };
    dependencies.progress("ready", Some(&branch), Some(&start_point));
    Ok(CreatedFromBase {
        branch,
        workspace_id: saved,
        start_point,
        base_commit: created.created_from_head,
        base_source,
    })
}

fn provision_error_message(error: &ManagedWorktreeProvisionerError) -> String {
    error.message.clone()
}

struct SaveWorkspace<'a, D: WorktreeApplicationDependencies> {
    dependencies: &'a mut D,
    managed: &'a ManagedWorktree,
    name: &'a str,
    source_workspace_id: &'a str,
    saved: bool,
}

impl<D: WorktreeApplicationDependencies> CreationDependencies for SaveWorkspace<'_, D> {
    type Workspace = String;

    fn validate_before_save(&mut self) -> Result<(), String> {
        if self.dependencies.source_changed(self.source_workspace_id) {
            return Err("The source workspace changed while Aiden was creating the worktree.".to_owned());
        }
        Ok(())
    }

    fn save_workspace(&mut self) -> Result<Self::Workspace, String> {
        let saved = self.dependencies.save_workspace(self.managed, self.name)?;
        self.saved = true;
        Ok(saved)
    }

    fn validate_after_save(&mut self, _workspace: &Self::Workspace) -> Result<(), String> {
        if self.dependencies.source_changed(self.source_workspace_id) {
            return Err("The source workspace changed while Aiden was saving the worktree.".to_owned());
        }
        Ok(())
    }

    fn remove_workspace_record(&mut self, workspace: &Self::Workspace) -> Result<(), String> {
        self.dependencies.remove_workspace(workspace)
    }

    fn rollback_worktree(&mut self) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        self.dependencies.rollback_worktree(self.managed)
    }
}

fn write_owner_marker(git_dir: &Path, token: &str) -> Result<(), String> {
    std::fs::create_dir_all(git_dir).map_err(|error| error.to_string())?;
    std::fs::write(git_dir.join(WORKTREE_OWNER_MARKER), format!("{token}\n")).map_err(|error| error.to_string())
}

/// `git rev-parse --abbrev-ref <branch>@{upstream}` → `(remote, branch)`.
fn upstream_of(git: &GitService, repository: &Path, branch: &str) -> Result<Option<(String, String)>, String> {
    let spec = format!("{branch}@{{upstream}}");
    let out = git
        .run(repository, &["rev-parse", "--abbrev-ref", &spec], &Default::default())
        .map_err(|error| error.message)?;
    if out.exit_code != 0 {
        return Ok(None);
    }
    let upstream = out.stdout.trim();
    Ok(upstream.split_once('/').map(|(remote, branch)| (remote.to_owned(), branch.to_owned())))
}

/// The checkout's administrative directory, read from its `.git` pointer (authoritative, and
/// works when the directory name had to be uniquified).
pub fn worktree_git_dir(created: &aiden_git::CreatedWorktree) -> PathBuf {
    let dot_git = created.worktree_path.join(".git");
    if dot_git.is_dir() {
        return dot_git;
    }
    if let Ok(text) = std::fs::read_to_string(&dot_git)
        && let Some(target) = text.lines().find_map(|line| line.strip_prefix("gitdir:").map(str::trim))
    {
        let path = PathBuf::from(target);
        return if path.is_absolute() { path } else { dot_git.parent().unwrap_or(Path::new("")).join(path) };
    }
    created
        .repository_path
        .join(".git")
        .join("worktrees")
        .join(created.worktree_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
}

/// Roll back a just-created registration: remove the checkout and the branch Aiden made.
pub fn remove_worktree(git: &GitService, repository: &Path, worktree_path: &Path, branch: &str) -> Result<(), String> {
    let path = worktree_path.to_string_lossy().into_owned();
    git.run(repository, &["worktree", "remove", "--force", "--", &path], &Default::default()).ok();
    if crate::params::is_valid_branch_name(branch) && branch.starts_with(crate::params::AUTO_WORKTREE_BRANCH_PREFIX) {
        git.run(repository, &["branch", "-D", "--", branch], &Default::default()).ok();
    }
    Ok(())
}

/// Fills the captured device/inode of a created worktree (the `CreatedWorktree` itself does not).
pub fn capture_checkout_identity(path: &Path) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => (metadata.dev() as i64, metadata.ino() as i64),
            Err(_) => (-1, -1),
        }
    }
    #[cfg(not(unix))]
    {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => (metadata.len() as i64, 0),
            Err(_) => (-1, -1),
        }
    }
}
