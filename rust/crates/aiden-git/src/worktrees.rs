//! Managed worktrees (`renderer/shared/worktree-on-send.ts` and `main/services/git.ts`):
//! branch slug generation, porcelain worktree parsing, creation, presence check, and restore.

use std::path::{Path, PathBuf};

use crate::error::{GitError, GitErrorCode};
use crate::service::{GitService, RunOptions};

/// Prefix of every branch name Aiden picks automatically (`AUTO_WORKTREE_BRANCH_PREFIX`).
pub const AUTO_WORKTREE_BRANCH_PREFIX: &str = "aiden/";
/// Slug used when the first message has no usable words (`AUTO_WORKTREE_FALLBACK_SLUG`).
pub const AUTO_WORKTREE_FALLBACK_SLUG: &str = "new-chat";
/// Longest slug taken from the first message, before any `-2` suffix (`AUTO_WORKTREE_SLUG_MAX_LENGTH`).
pub const AUTO_WORKTREE_SLUG_MAX_LENGTH: usize = 40;
/// Maximum length of a Git ref name (`WORKTREE_REF_MAX_LENGTH`).
pub const WORKTREE_REF_MAX_LENGTH: usize = 200;

/// Error message when restoring a worktree whose checkout directory already exists on disk.
pub const WORKTREE_FOLDER_ALREADY_EXISTS: &str = "The worktree folder is already there.";

/// One entry from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeListEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Short branch name (with `refs/heads/` stripped), when attached.
    pub branch: Option<String>,
    pub detached: bool,
    pub prunable: bool,
}

/// Metadata returned when a managed worktree is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub created_from_head: String,
}

/// `isValidBranchName` (`worktree-on-send.ts`).
pub fn is_valid_branch_name(name: &str) -> bool {
    if name.is_empty() || name.len() > WORKTREE_REF_MAX_LENGTH {
        return false;
    }
    if name == "@" || name.starts_with('-') {
        return false;
    }
    for ch in name.chars() {
        let code = ch as u32;
        if code <= 0x20 || code == 0x7f || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\') {
            return false;
        }
    }
    if name.contains("..") || name.contains("@{") || name.contains("//") {
        return false;
    }
    if name.starts_with('/') || name.ends_with('/') || name.ends_with('.') {
        return false;
    }
    for component in name.split('/') {
        if component.is_empty() || component.starts_with('.') || component.ends_with(".lock") {
            return false;
        }
    }
    true
}

/// `worktreeBranchSlug` (`worktree-on-send.ts`): `"Fix the Login bug!"` → `"fix-the-login-bug"`.
pub fn worktree_branch_slug(seed: &str, max_length: usize) -> String {
    let mut slug = String::new();
    for word in seed.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        let needed = if slug.is_empty() { word.len() } else { slug.len() + 1 + word.len() };
        if needed <= max_length {
            if !slug.is_empty() {
                slug.push('-');
            }
            slug.push_str(word);
            continue;
        }
        if slug.is_empty() {
            slug.push_str(&word[..word.len().min(max_length)]);
        }
        break;
    }
    if slug.is_empty() { AUTO_WORKTREE_FALLBACK_SLUG.to_owned() } else { slug }
}

/// `autoWorktreeBranchName` (`worktree-on-send.ts`).
pub fn auto_worktree_branch_name(seed: &str) -> String {
    format!("{AUTO_WORKTREE_BRANCH_PREFIX}{}", worktree_branch_slug(seed, AUTO_WORKTREE_SLUG_MAX_LENGTH))
}

fn branch_names_collide(left: &str, right: &str) -> bool {
    let a = left.to_ascii_lowercase();
    let b = right.to_ascii_lowercase();
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// `uniqueBranchName` (`worktree-on-send.ts`).
pub fn unique_branch_name(name: &str, existing: &[String], max_attempts: usize) -> Option<String> {
    for attempt in 1..=max_attempts {
        let candidate = if attempt == 1 { name.to_owned() } else { format!("{name}-{attempt}") };
        if !is_valid_branch_name(&candidate) {
            return None;
        }
        if !existing.iter().any(|other| branch_names_collide(&candidate, other)) {
            return Some(candidate);
        }
    }
    None
}

/// Parses `git worktree list --porcelain`.
pub fn parse_worktree_list_porcelain(stdout: &str) -> Vec<WorktreeListEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeListEntry> = None;
    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(WorktreeListEntry {
                path: PathBuf::from(path),
                head: None,
                branch: None,
                detached: false,
                prunable: false,
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                entry.head = Some(head.to_owned());
            } else if let Some(branch_ref) = line.strip_prefix("branch ") {
                entry.branch = Some(branch_ref.strip_prefix("refs/heads/").unwrap_or(branch_ref).to_owned());
            } else if line == "detached" {
                entry.detached = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                entry.prunable = true;
            }
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries
}

impl GitService {
    /// Lists registered worktrees for `repo_path`.
    pub fn list_worktrees(
        &self,
        repo_path: &Path,
        cancel: Option<&crate::CancelToken>,
    ) -> Result<Vec<WorktreeListEntry>, GitError> {
        let options = RunOptions { cancel, ..RunOptions::default() };
        let out = self.run(repo_path, &["worktree", "list", "--porcelain"], &options)?;
        if out.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::CommandFailed, out.stderr.trim()));
        }
        Ok(parse_worktree_list_porcelain(&out.stdout))
    }

    /// Returns whether local branch `refs/heads/<branch>` exists in `repo_path`.
    pub fn branch_exists(&self, repo_path: &Path, branch: &str) -> Result<bool, GitError> {
        let full_ref = format!("refs/heads/{branch}");
        let out = self.run(repo_path, &["show-ref", "--verify", "--quiet", &full_ref], &RunOptions::default())?;
        Ok(out.exit_code == 0)
    }

    /// Whether a deleted managed worktree can be restored from `branch` at `worktree_path`:
    /// the branch exists locally and no other live worktree currently holds it.
    pub fn worktree_restorable(&self, repo_path: &Path, worktree_path: &Path, branch: &str) -> bool {
        if !self.branch_exists(repo_path, branch).unwrap_or(false) {
            return false;
        }
        let Ok(worktrees) = self.list_worktrees(repo_path, None) else {
            return false;
        };
        let target_canonical = std::fs::canonicalize(worktree_path).unwrap_or_else(|_| worktree_path.to_path_buf());
        !worktrees.iter().any(|entry| {
            entry.branch.as_deref() == Some(branch)
                && entry.path.exists()
                && std::fs::canonicalize(&entry.path).unwrap_or_else(|_| entry.path.clone()) != target_canonical
        })
    }

    /// Creates a new worktree at `worktree_path` on a new branch `branch` starting at `start_point`.
    pub fn create_worktree(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        branch: &str,
        start_point: &str,
    ) -> Result<CreatedWorktree, GitError> {
        if !is_valid_branch_name(branch) {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        // Arguments go to git directly (no shell), but a leading `-` would still read as an option.
        if start_point.is_empty() || start_point.starts_with('-') {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                format!("Could not resolve start point {start_point}."),
            ));
        }
        if std::fs::symlink_metadata(worktree_path).is_ok() {
            return Err(GitError::new(GitErrorCode::CommandFailed, WORKTREE_FOLDER_ALREADY_EXISTS));
        }
        if let Some(parent) = worktree_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| GitError::new(GitErrorCode::CommandFailed, err.to_string()))?;
        }
        let rev = self.run(repo_path, &["rev-parse", "--verify", start_point], &RunOptions::default())?;
        if rev.exit_code != 0 {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                format!("Could not resolve start point {start_point}."),
            ));
        }
        let created_from_head = rev.stdout.trim().to_owned();
        let path_arg = worktree_path.to_string_lossy().into_owned();
        let add = self.run(
            repo_path,
            &["worktree", "add", "-b", branch, "--", &path_arg, start_point],
            &RunOptions::default(),
        )?;
        if add.exit_code != 0 {
            let msg = if add.stderr.trim().is_empty() {
                "Could not create the git worktree.".to_owned()
            } else {
                add.stderr.trim().to_owned()
            };
            return Err(GitError::new(GitErrorCode::CommandFailed, msg));
        }
        let canonical_repo = std::fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
        let canonical_wt = std::fs::canonicalize(worktree_path).unwrap_or_else(|_| worktree_path.to_path_buf());
        Ok(CreatedWorktree {
            repository_path: canonical_repo,
            worktree_path: canonical_wt,
            branch: branch.to_owned(),
            created_from_head,
        })
    }

    /// Restores a deleted managed worktree at `worktree_path` on its existing `branch`.
    /// Refuses with [`WORKTREE_FOLDER_ALREADY_EXISTS`] if `worktree_path` already exists on disk.
    ///
    /// Only this worktree's stale Git record is cleared (set aside, then dropped once the new
    /// checkout exists, or put back if it fails), never with `git worktree prune` or `remove`:
    /// those would also drop other worktrees' records or delete a folder that came back.
    pub fn restore_worktree(&self, repo_path: &Path, worktree_path: &Path, branch: &str) -> Result<(), GitError> {
        if !is_valid_branch_name(branch) {
            return Err(GitError::new(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        if std::fs::symlink_metadata(worktree_path).is_ok() {
            return Err(GitError::new(GitErrorCode::CommandFailed, WORKTREE_FOLDER_ALREADY_EXISTS));
        }
        if !self.branch_exists(repo_path, branch)? {
            return Err(GitError::new(
                GitErrorCode::InvalidRef,
                format!("The branch “{branch}” no longer exists, so the worktree can't be restored."),
            ));
        }
        if let Some(parent) = worktree_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| GitError::new(GitErrorCode::CommandFailed, err.to_string()))?;
        }
        let set_aside = self.set_aside_stale_worktree_record(repo_path, worktree_path)?;
        // Checked again after the record moved: a folder put back meanwhile holds work.
        if std::fs::symlink_metadata(worktree_path).is_ok() {
            put_back_worktree_record(set_aside.as_ref());
            return Err(GitError::new(GitErrorCode::CommandFailed, WORKTREE_FOLDER_ALREADY_EXISTS));
        }
        let path_arg = worktree_path.to_string_lossy().into_owned();
        let add = match self.run(repo_path, &["worktree", "add", "--", &path_arg, branch], &RunOptions::default()) {
            Ok(add) => add,
            Err(err) => {
                put_back_worktree_record(set_aside.as_ref());
                return Err(err);
            }
        };
        if add.exit_code != 0 {
            put_back_worktree_record(set_aside.as_ref());
            let msg = if add.stderr.trim().is_empty() {
                "Could not restore the git worktree.".to_owned()
            } else {
                add.stderr.trim().to_owned()
            };
            return Err(GitError::new(GitErrorCode::CommandFailed, msg));
        }
        if let Some((aside, _)) = &set_aside {
            drop(std::fs::remove_dir_all(aside));
        }
        Ok(())
    }

    /// Moves the admin directory (`<common-dir>/worktrees/<name>`) whose `gitdir` points at
    /// `worktree_path/.git` out of `worktrees/`, returning `(set_aside, original)`.
    fn set_aside_stale_worktree_record(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
    ) -> Result<Option<(PathBuf, PathBuf)>, GitError> {
        let out = self.run(repo_path, &["rev-parse", "--git-common-dir"], &RunOptions::default())?;
        if out.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::CommandFailed, out.stderr.trim()));
        }
        let common = PathBuf::from(out.stdout.trim());
        let common = if common.is_absolute() { common } else { repo_path.join(common) };
        let records = common.join("worktrees");
        let Ok(entries) = std::fs::read_dir(&records) else {
            return Ok(None);
        };
        let wanted = comparable(&worktree_path.join(".git"));
        for entry in entries.flatten() {
            let record = entry.path();
            let Ok(gitdir) = std::fs::read_to_string(record.join("gitdir")) else {
                continue;
            };
            if comparable(Path::new(gitdir.trim())) != wanted {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let aside = common.join(format!("aiden-restore-{name}-{}", std::process::id()));
            std::fs::rename(&record, &aside)
                .map_err(|err| GitError::new(GitErrorCode::CommandFailed, err.to_string()))?;
            return Ok(Some((aside, record)));
        }
        Ok(None)
    }
}

/// A path with its existing parent canonicalized (the checkout itself is gone), so
/// `/var/…` and `/private/var/…` compare equal on macOS.
fn comparable(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(cursor) {
            return missing.iter().rev().fold(real, |acc: PathBuf, part| acc.join(part));
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn put_back_worktree_record(set_aside: Option<&(PathBuf, PathBuf)>) {
    if let Some((aside, original)) = set_aside {
        drop(std::fs::rename(aside, original));
    }
}

impl GitService {
    /// `managedWorktreeUnpushedCommits`: commits on `branch` that no remote holds. A failed
    /// count is an error, never zero, because zero lets a worktree be removed.
    pub fn managed_worktree_unpushed_commits(
        &self,
        cwd: &Path,
        branch: &str,
        cancel: Option<&crate::CancelToken>,
    ) -> Result<u64, GitError> {
        if self.repository_paths(cwd, cancel)?.is_none() {
            return Err(not_a_repository());
        }
        let branch_ref = format!("refs/heads/{branch}");
        let upstream = self.run(
            cwd,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", &format!("{branch}@{{upstream}}")],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        );
        if let Ok(upstream) = upstream
            && upstream.exit_code == 0
        {
            let tracking = upstream.stdout.trim().to_owned();
            if !tracking.is_empty() {
                let counts = self.run(
                    cwd,
                    &["rev-list", "--count", &format!("{tracking}..{branch_ref}")],
                    &RunOptions { cancel, ..RunOptions::default() },
                )?;
                return commit_count(&counts.stdout);
            }
        }
        let remotes = self.run(
            cwd,
            &["for-each-ref", "--format=%(refname)", "refs/remotes"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let remote_refs: Vec<String> = remotes
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.ends_with("/HEAD"))
            .map(str::to_owned)
            .collect();
        let mut args = vec!["rev-list".to_owned(), "--count".to_owned(), branch_ref.clone()];
        if !remote_refs.is_empty() {
            args.push("--not".to_owned());
            args.extend(remote_refs);
        }
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let count = self.run(cwd, &borrowed, &RunOptions { cancel, ..RunOptions::default() })?;
        commit_count(&count.stdout)
    }
}

pub(crate) fn not_a_repository() -> GitError {
    GitError::new(GitErrorCode::NotRepo, "This workspace is not a Git repository.")
}

/// What `rev-list --count` said. Anything but a number is a failed read, never "none".
pub(crate) fn commit_count(stdout: &str) -> Result<u64, GitError> {
    stdout
        .trim()
        .parse()
        .map_err(|_| GitError::new(GitErrorCode::CommandFailed, "Git did not count the branch's commits."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_and_branch_names_match_ts_rules() {
        assert_eq!(auto_worktree_branch_name("Fix the Login bug!"), "aiden/fix-the-login-bug");
        assert_eq!(auto_worktree_branch_name("   !!!  "), "aiden/new-chat");
        assert_eq!(
            unique_branch_name("aiden/fix", &["aiden/fix".to_owned(), "AIDEN/FIX-2".to_owned()], 10),
            Some("aiden/fix-3".to_owned())
        );
    }

    #[test]
    fn parses_porcelain_worktree_list() {
        let raw = "\
worktree /tmp/repo
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /tmp/repo-wt
HEAD 2222222222222222222222222222222222222222
branch refs/heads/aiden/fix-the-login-bug
prunable gitdir file points to non-existent location
";
        let entries = parse_worktree_list_porcelain(raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].prunable);
        assert_eq!(entries[1].branch.as_deref(), Some("aiden/fix-the-login-bug"));
        assert!(entries[1].prunable);
    }

    #[test]
    fn create_delete_and_restore_worktree_lifecycle() {
        use std::process::Command;
        use std::sync::Arc;

        use aiden_core::{EnvSnapshot, SystemClock};

        use crate::executable::{ExecPlatform, GitExecutableResolver};
        use crate::service::GitServiceOptions;

        let dir = tempfile::TempDir::new().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir repo");
        let run = |args: &[&str]| {
            let out = Command::new("git").args(args).output().expect("run git");
            assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        };
        let repo_s = repo.to_string_lossy().into_owned();
        run(&["init", "-b", "main", &repo_s]);
        run(&[
            "-C",
            &repo_s,
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ]);

        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        let git = GitService::new(GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: EnvSnapshot::capture(["PATH", "HOME", "TMPDIR"]),
            platform: ExecPlatform::current(),
            clock: Arc::clone(&clock),
            resolver: Arc::new(GitExecutableResolver::system(clock)),
        });

        let wt_path = dir.path().join("wt-fix");
        let branch = auto_worktree_branch_name("Fix the login bug");
        let created = git.create_worktree(&repo, &wt_path, &branch, "main").expect("create worktree");
        assert_eq!(created.branch, "aiden/fix-the-login-bug");
        assert!(created.worktree_path.is_dir());
        assert!(git.branch_exists(&repo, &branch).unwrap());

        // Delete checkout outside Aiden; branch stays, so worktree is restorable.
        std::fs::remove_dir_all(&created.worktree_path).expect("delete wt");
        assert!(git.worktree_restorable(&repo, &created.worktree_path, &branch));

        // Recreating an empty folder refuses restore with exact TS error copy.
        std::fs::create_dir_all(&created.worktree_path).expect("recreate empty");
        let err = git.restore_worktree(&repo, &created.worktree_path, &branch).unwrap_err();
        assert_eq!(err.message, WORKTREE_FOLDER_ALREADY_EXISTS);

        // Another worktree whose folder is also gone keeps its record (no repo-wide prune).
        let other = git.create_worktree(&repo, &dir.path().join("wt-other"), "aiden/other", "main").expect("other");
        std::fs::remove_dir_all(&other.worktree_path).expect("delete other wt");

        // Removing it again lets restore put the checkout back on the branch.
        std::fs::remove_dir_all(&created.worktree_path).expect("remove empty");
        git.restore_worktree(&repo, &created.worktree_path, &branch).expect("restore worktree");
        assert!(created.worktree_path.is_dir());
        let info = git.info(&created.worktree_path, None).expect("git info");
        assert_eq!(info.branch.as_deref(), Some("aiden/fix-the-login-bug"));
        let listed = git.list_worktrees(&repo, None).expect("list");
        assert!(listed.iter().any(|w| w.branch.as_deref() == Some("aiden/other") && w.prunable));
        assert_eq!(listed.iter().filter(|w| w.branch.as_deref() == Some("aiden/fix-the-login-bug")).count(), 1);

        // Options never reach git through a branch or start point.
        assert!(git.restore_worktree(&repo, &dir.path().join("wt-x"), "--force").is_err());
        assert!(git.create_worktree(&repo, &dir.path().join("wt-y"), "aiden/y", "--detach").is_err());
        assert!(!dir.path().join("wt-y").exists());
    }
}
