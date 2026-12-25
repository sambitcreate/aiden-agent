//! The Git steps of managed worktrees (`main/services/git.ts`: `createWorktree`,
//! `rollbackWorktree`, `rollbackOwnedWorktree`, `resolveWorktreeBase`, `fetchWorktreeBase`,
//! `localBranchNames`, `managedWorktreeBranchHead`, `checkIgnoredPaths`, `listFiles`,
//! `managedWorktreeCheckoutBytes`, `managedWorktreeDirtyState`, `expandManagedWorktreeIgnored`,
//! `managedWorktreeDirtyBytes`, `captureManagedWorktreeSnapshot`,
//! `deleteManagedWorktreeSnapshotRef`, `repositoryPaths`).
//!
//! Every mutating command runs with repository hooks disabled (`core.hooksPath=/dev/null`) and a
//! checkout is admitted only when no filter, `ident` expansion or working-tree encoding would
//! transform it. Rollback removes only a registration carrying this attempt's ownership token,
//! still at its start commit and clean; anything else is preserved.

use std::path::{Path, PathBuf};

use aiden_git::service::RunOptions;
use aiden_git::{CancelToken, GitError, GitErrorCode, GitService, RepositoryPaths};
use sha2::{Digest, Sha256};

use crate::admission::WORKTREE_OWNER_MARKER;
use crate::application_service::{
    CreateWorktreeOptions, GitCreatedWorktree, GitWorktreeBase, GitWorktreeBaseUpstream, ManagedWorktreeDirtyState,
    ManagedWorktreeSnapshotCapture, OwnedWorktreeRollback, ServiceResult, WorktreeServiceError,
};

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

const UNSUPPORTED_TRANSFORMATION: &str = "Managed worktrees cannot safely estimate checkout filters, ident expansion \
                                          or working-tree encodings. Use a checkout without these transformations.";

/// Attribute paths per `check-attr` call: each answer stays far below the output cap.
const CHECK_ATTR_BATCH: usize = 16;
/// Paths per `check-ignore` call.
const CHECK_IGNORE_BATCH: usize = 256;

fn git_error(code: GitErrorCode, message: impl Into<String>) -> WorktreeServiceError {
    WorktreeServiceError::from(GitError::new(code, message))
}

fn is_object_id(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `WORKTREE_OWNER_TOKEN`: a lowercase v4 UUID.
pub fn is_worktree_owner_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn validated_token(value: &str) -> ServiceResult<String> {
    if !is_worktree_owner_token(value) {
        return Err(git_error(GitErrorCode::CommandFailed, "The managed worktree ownership is invalid."));
    }
    Ok(value.to_owned())
}

/// The identity a rollback proves before it removes anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackIdentity {
    /// The administrative directory.
    pub worktree_git_dir: PathBuf,
    /// The ownership token.
    pub ownership_token: String,
    /// Device at creation.
    pub worktree_device: u64,
    /// Inode at creation.
    pub worktree_inode: u64,
}

/// Removes a verified, clean managed checkout and its registration (TS
/// `quarantineAndRemoveManagedWorktree` / `worktreeDirectoryRemover`).
pub type WorktreeDirectoryRemover = Box<dyn Fn(&GitService, &Path, &Path) -> ServiceResult<()> + Send + Sync>;

/// The production remover: `git worktree remove --force` with hooks disabled.
pub fn default_worktree_directory_remover() -> WorktreeDirectoryRemover {
    Box::new(|git, repository, worktree| {
        let path = worktree.to_string_lossy().into_owned();
        let config = hooks_disabled();
        git.run(
            repository,
            &["worktree", "remove", "--force", "--", &path],
            &RunOptions { mutation: true, extra_config: &config, ..RunOptions::default() },
        )?;
        Ok(())
    })
}

fn hooks_disabled() -> Vec<(String, String)> {
    vec![("core.hooksPath".to_owned(), "/dev/null".to_owned())]
}

fn parallel_checkout_config() -> Vec<(String, String)> {
    let workers = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 4);
    vec![
        ("core.hooksPath".to_owned(), "/dev/null".to_owned()),
        ("checkout.workers".to_owned(), workers.to_string()),
        ("checkout.thresholdForParallelism".to_owned(), "50".to_owned()),
    ]
}

/// The Git side of managed worktrees over one [`GitService`].
pub struct ManagedWorktreeGit<'a> {
    git: &'a GitService,
    remover: WorktreeDirectoryRemover,
}

impl std::fmt::Debug for ManagedWorktreeGit<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedWorktreeGit").finish_non_exhaustive()
    }
}

/// One `git worktree list --porcelain` record.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegisteredWorktree {
    path: PathBuf,
    head: String,
    branch: Option<String>,
    bare: bool,
}

impl<'a> ManagedWorktreeGit<'a> {
    /// The managed-worktree Git steps over `git`.
    pub fn new(git: &'a GitService) -> Self {
        Self { git, remover: default_worktree_directory_remover() }
    }

    /// Replace the checkout remover (TS `GitServiceOptions.worktreeDirectoryRemover`).
    pub fn with_worktree_directory_remover(mut self, remover: WorktreeDirectoryRemover) -> Self {
        self.remover = remover;
        self
    }

    fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        options: &RunOptions<'_>,
    ) -> ServiceResult<aiden_git::service::GitCommandResult> {
        Ok(self.git.run(cwd, args, options)?)
    }

    fn repository(&self, cwd: &Path, cancel: Option<&CancelToken>) -> ServiceResult<RepositoryPaths> {
        self.git
            .repository_paths(cwd, cancel)?
            .ok_or_else(|| git_error(GitErrorCode::NotRepo, "This workspace is not a Git repository."))
    }

    fn validate_branch_name(&self, repo: &RepositoryPaths, name: &str) -> ServiceResult<()> {
        if name.is_empty() || name.starts_with('-') {
            return Err(git_error(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        let result = self.run(
            &repo.cwd,
            &["check-ref-format", "--branch", name],
            &RunOptions { allow_exit_codes: &[1, 128], ..RunOptions::default() },
        )?;
        if result.exit_code != 0 {
            return Err(git_error(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        Ok(())
    }

    fn require_head(&self, repo: &RepositoryPaths) -> ServiceResult<String> {
        let head = self.run(
            &repo.cwd,
            &["rev-parse", "--verify", "HEAD"],
            &RunOptions { allow_exit_codes: &[128], ..RunOptions::default() },
        )?;
        if head.exit_code != 0 {
            return Err(git_error(
                GitErrorCode::Unborn,
                "Create the repository's first commit before creating another branch or worktree.",
            ));
        }
        Ok(head.stdout.trim().to_owned())
    }

    fn optional_commit(&self, repo: &RepositoryPaths, reference: &str, cancel: Option<&CancelToken>) -> Option<String> {
        let spec = format!("{reference}^{{commit}}");
        let result = self
            .run(
                &repo.cwd,
                &["rev-parse", "--verify", "--quiet", &spec],
                &RunOptions { allow_exit_codes: &[1, 128], cancel, ..RunOptions::default() },
            )
            .ok()?;
        let commit = result.stdout.trim();
        (result.exit_code == 0 && !commit.is_empty()).then(|| commit.to_owned())
    }

    fn require_start_commit(
        &self,
        repo: &RepositoryPaths,
        start_point: &str,
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<String> {
        if start_point == "HEAD" {
            return self.require_head(repo);
        }
        let named = (start_point.starts_with("refs/heads/") || start_point.starts_with("refs/remotes/"))
            && start_point.len() > "refs/heads/".len()
            && !start_point.chars().any(char::is_whitespace);
        if !named && !is_object_id(start_point) {
            return Err(git_error(GitErrorCode::InvalidRef, "The worktree base is not a branch or commit."));
        }
        match self.optional_commit(repo, start_point, cancel) {
            Some(commit) if is_object_id(&commit) => Ok(commit),
            _ => Err(git_error(GitErrorCode::InvalidRef, "The worktree base no longer exists.")),
        }
    }

    fn configured_remotes(&self, repo: &RepositoryPaths, cancel: Option<&CancelToken>) -> ServiceResult<Vec<String>> {
        let result = self.run(&repo.cwd, &["remote"], &RunOptions { cancel, ..RunOptions::default() })?;
        Ok(result.stdout.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect())
    }

    /// `repositoryPaths`: `(topLevel, commonDir)`.
    pub fn repository_paths(&self, cwd: &Path) -> ServiceResult<(PathBuf, PathBuf)> {
        let repo = self.repository(cwd, None)?;
        Ok((repo.top_level, repo.common_dir))
    }

    /// `listFiles`: raw `git` output for narrow primitives (`ls-files`).
    pub fn list_files(&self, cwd: &Path, args: &[String]) -> ServiceResult<String> {
        self.repository(cwd, None)?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(self.run(cwd, &args, &RunOptions::default())?.stdout)
    }

    /// `localBranchNames`.
    pub fn local_branch_names(&self, cwd: &Path, cancel: Option<&CancelToken>) -> ServiceResult<Vec<String>> {
        let repo = self.repository(cwd, cancel)?;
        let result = self.run(
            &repo.cwd,
            &["for-each-ref", "--format=%(refname:strip=2)%00", "refs/heads"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        Ok(result.stdout.split('\0').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect())
    }

    /// `managedWorktreeBranchHead`: an exact `refs/heads/<branch>` lookup, never a nested prefix.
    pub fn managed_worktree_branch_head(&self, cwd: &Path, branch: &str) -> ServiceResult<Option<String>> {
        let repo = self.repository(cwd, None)?;
        self.validate_branch_name(&repo, branch)?;
        Ok(self.optional_commit(&repo, &format!("refs/heads/{branch}"), None).filter(|head| is_object_id(head)))
    }

    /// One exact ref's `(commit, objecttype, upstream remote, upstream remote ref, upstream)`.
    ///
    /// `for-each-ref` matches path-component prefixes, so the exact ref (which sorts before every
    /// `<ref>/…`) is read alone with `--count=1` instead of buffering every prefix match.
    fn exact_ref(
        &self,
        repo: &RepositoryPaths,
        full_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<Option<[String; 5]>> {
        let result = self.run(
            &repo.cwd,
            &[
                "for-each-ref",
                "--count=1",
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
                full_ref,
            ],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let line = result.stdout.trim_end_matches(['\n', '\r']);
        let mut fields = line.split('\0');
        if fields.next() != Some(full_ref) {
            return Ok(None);
        }
        let mut next = || fields.next().unwrap_or_default().to_owned();
        Ok(Some([next(), next(), next(), next(), next()]))
    }

    /// `resolveWorktreeBase`: a local branch, a remote-tracking branch (`origin/main`) or `HEAD`,
    /// plus the remote branch it can be fetched from.
    pub fn resolve_worktree_base(
        &self,
        cwd: &Path,
        base_ref: &str,
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<GitWorktreeBase> {
        let repo = self.repository(cwd, cancel)?;
        if base_ref == "HEAD" {
            return Ok(GitWorktreeBase {
                full_ref: "HEAD".to_owned(),
                name: "HEAD".to_owned(),
                commit: self.require_head(&repo)?,
                upstream: None,
            });
        }
        // Always preserve `invalid_ref` precedence from the branch-name validation.
        self.validate_branch_name(&repo, base_ref)?;
        let has_control_or_glob = base_ref.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f)
            || base_ref.contains(['*', '?', '[', ']', '\\']);
        if base_ref.is_empty() || base_ref.ends_with('/') || has_control_or_glob {
            return Err(git_error(GitErrorCode::InvalidRef, "Enter a valid Git branch name."));
        }
        let remotes = self.configured_remotes(&repo, cancel)?;
        let local_ref = format!("refs/heads/{base_ref}");
        let remote_ref = format!("refs/remotes/{base_ref}");
        let origin_ref = format!("refs/remotes/origin/{base_ref}");
        let resolve_commit = |entry: &Option<[String; 5]>, reference: &str| -> Option<String> {
            let entry = entry.as_ref()?;
            if entry[1] == "commit" && is_object_id(&entry[0]) {
                return Some(entry[0].clone());
            }
            self.optional_commit(&repo, reference, cancel)
        };
        let local_entry = self.exact_ref(&repo, &local_ref, cancel)?;
        if let Some(local_commit) = resolve_commit(&local_entry, &local_ref) {
            let mut upstream = None;
            if let Some([_, _, remote, upstream_ref, tracking]) = &local_entry
                && remotes.contains(remote)
                && upstream_ref.starts_with("refs/heads/")
                && tracking.starts_with("refs/remotes/")
            {
                upstream = Some(GitWorktreeBaseUpstream {
                    remote: remote.clone(),
                    branch: upstream_ref["refs/heads/".len()..].to_owned(),
                    tracking_ref: tracking.clone(),
                });
            } else if remotes.iter().any(|remote| remote == "origin") {
                let origin_entry = self.exact_ref(&repo, &origin_ref, cancel)?;
                if resolve_commit(&origin_entry, &origin_ref).is_some() {
                    upstream = Some(GitWorktreeBaseUpstream {
                        remote: "origin".to_owned(),
                        branch: base_ref.to_owned(),
                        tracking_ref: origin_ref.clone(),
                    });
                }
            }
            return Ok(GitWorktreeBase {
                full_ref: local_ref,
                name: base_ref.to_owned(),
                commit: local_commit,
                upstream,
            });
        }
        let remote_entry = self.exact_ref(&repo, &remote_ref, cancel)?;
        let Some(remote_commit) = resolve_commit(&remote_entry, &remote_ref) else {
            return Err(git_error(GitErrorCode::InvalidRef, format!("Branch “{base_ref}” does not exist.")));
        };
        let remote = remotes
            .iter()
            .filter(|name| base_ref.starts_with(&format!("{name}/")) && base_ref.len() > name.len() + 1)
            .max_by_key(|name| name.len());
        Ok(GitWorktreeBase {
            full_ref: remote_ref.clone(),
            name: base_ref.to_owned(),
            commit: remote_commit,
            upstream: remote.map(|remote| GitWorktreeBaseUpstream {
                remote: remote.clone(),
                branch: base_ref[remote.len() + 1..].to_owned(),
                tracking_ref: remote_ref,
            }),
        })
    }

    /// `fetchWorktreeBase`: fetch one branch (no tags, submodules, hooks or maintenance) and return
    /// the updated tracking commit. Run only for an explicit "from origin" send.
    pub fn fetch_worktree_base(
        &self,
        cwd: &Path,
        upstream: &GitWorktreeBaseUpstream,
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<String> {
        let repo = self.repository(cwd, cancel)?;
        let remotes = self.configured_remotes(&repo, cancel)?;
        self.validate_branch_name(&repo, &upstream.branch)?;
        if !remotes.contains(&upstream.remote) {
            return Err(git_error(
                GitErrorCode::InvalidRef,
                format!("Remote “{}” is not configured.", upstream.remote),
            ));
        }
        if !upstream.tracking_ref.starts_with("refs/remotes/") {
            return Err(git_error(GitErrorCode::InvalidRef, "The remote-tracking branch is invalid."));
        }
        let source = format!("refs/heads/{}", upstream.branch);
        let config = vec![
            ("core.hooksPath".to_owned(), "/dev/null".to_owned()),
            ("protocol.ext.allow".to_owned(), "never".to_owned()),
            ("maintenance.auto".to_owned(), "false".to_owned()),
            ("gc.auto".to_owned(), "0".to_owned()),
        ];
        self.run(
            &repo.cwd,
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--",
                &upstream.remote,
                &source,
            ],
            &RunOptions { mutation: true, cancel, extra_config: &config, ..RunOptions::default() },
        )?;
        self.optional_commit(&repo, &upstream.tracking_ref, cancel).ok_or_else(|| {
            git_error(
                GitErrorCode::InvalidRef,
                format!("Fetched {}/{}, but its remote-tracking branch is missing.", upstream.remote, upstream.branch),
            )
        })
    }

    /// `checkIgnoredPaths`: filter repository-root-relative `paths` to those Git's standard ignore
    /// rules ignore. Every path is prefixed with `./` so a leading `:` is never pathspec magic.
    pub fn check_ignored_paths(
        &self,
        cwd: &Path,
        paths: &[String],
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let repo = self.repository(cwd, cancel)?;
        let mut originals: Vec<(String, String)> = Vec::new();
        for entry in paths {
            if entry.contains('\0') {
                return Err(git_error(GitErrorCode::InvalidInput, "Ignored path contains an invalid character."));
            }
            let literal = format!("./{entry}");
            if !originals.iter().any(|(prefixed, _)| *prefixed == literal) {
                originals.push((literal, entry.clone()));
            }
        }
        let mut matched = Vec::new();
        // `-z` needs `--stdin`, which `GitService::run` cannot feed, so paths go as arguments and
        // the output is line-based with `core.quotePath=false`. A path Git still quotes (one with a
        // control character, quote or backslash) matches no candidate and is treated as not
        // ignored, so it is never provisioned.
        let config = vec![("core.quotePath".to_owned(), "false".to_owned())];
        for batch in originals.chunks(CHECK_IGNORE_BATCH) {
            let mut args = vec!["check-ignore", "--"];
            args.extend(batch.iter().map(|(prefixed, _)| prefixed.as_str()));
            // `git check-ignore` exits with 1 when none of the candidate paths are ignored.
            let result = self.run(
                &repo.top_level,
                &args,
                &RunOptions { allow_exit_codes: &[1], cancel, extra_config: &config, ..RunOptions::default() },
            )?;
            for record in result.stdout.split('\n').filter(|record| !record.is_empty()) {
                if let Some((_, original)) = batch.iter().find(|(prefixed, _)| prefixed == record) {
                    matched.push(original.clone());
                }
            }
        }
        Ok(matched)
    }

    /// `managedWorktreeCheckoutBytes`: bound a complete immutable checkout, refusing filters,
    /// `ident` expansion and working-tree encodings. Attribute inspection uses an isolated index.
    pub fn managed_worktree_checkout_bytes(&self, cwd: &Path, commit: Option<&str>) -> ServiceResult<i64> {
        let repo = self.repository(cwd, None)?;
        self.checkout_bytes_for_repo(&repo, commit)
    }

    fn checkout_bytes_for_repo(&self, repo: &RepositoryPaths, commit: Option<&str>) -> ServiceResult<i64> {
        let head = match commit {
            Some(commit) => commit.to_owned(),
            None => self.require_head(repo)?,
        };
        if !is_object_id(&head) {
            return Err(git_error(GitErrorCode::InvalidInput, "The checkout estimate requires a commit identity."));
        }
        let listing =
            self.run(&repo.top_level, &["ls-tree", "--full-tree", "-rlz", &head, "--"], &RunOptions::default())?;
        let mut bytes: i64 = 0;
        let mut paths: Vec<String> = Vec::new();
        for record in listing.stdout.split('\0').filter(|record| !record.is_empty()) {
            let parsed = parse_ls_tree_record(record).ok_or_else(|| {
                git_error(GitErrorCode::UnsupportedScope, "The checkout size could not be determined safely.")
            })?;
            // Submodules are not recursively initialized by worktree add.
            bytes = bytes.saturating_add(match parsed.0 {
                Some(size) => size.saturating_mul(2).saturating_add(4096),
                None => 4096,
            });
            if bytes > MAX_SAFE_INTEGER {
                return Err(git_error(GitErrorCode::UnsupportedScope, "The checkout is too large to estimate safely."));
            }
            paths.push(parsed.1);
        }
        if paths.is_empty() {
            return Ok(bytes);
        }
        let temporary = tempdir("aiden-checkout-estimate-")?;
        let index = temporary.join("index");
        let index_text = index.to_string_lossy().into_owned();
        let outcome = (|| -> ServiceResult<()> {
            let config = hooks_disabled();
            self.run(
                &repo.top_level,
                &["read-tree", &head],
                &RunOptions { git_index_file: Some(&index_text), extra_config: &config, ..RunOptions::default() },
            )?;
            for batch in paths.chunks(CHECK_ATTR_BATCH) {
                let mut args = vec!["check-attr", "--cached", "-z", "--all", "--"];
                args.extend(batch.iter().map(String::as_str));
                let result = self.run(
                    &repo.top_level,
                    &args,
                    &RunOptions { git_index_file: Some(&index_text), ..RunOptions::default() },
                )?;
                let fields: Vec<&str> = result.stdout.split('\0').collect();
                // NUL-delimited (path, attribute, value) triples plus the trailing empty field.
                if fields.last() != Some(&"") || !(fields.len() - 1).is_multiple_of(3) {
                    return Err(git_error(
                        GitErrorCode::UnsupportedScope,
                        "The checkout attributes could not be verified safely.",
                    ));
                }
                for triple in fields[..fields.len() - 1].chunks(3) {
                    let (attribute, value) = (triple[1], triple[2]);
                    // Git cannot distinguish -filter from filter=unset here, and a driver can
                    // activate only in the new worktree via includeIf. Disabled ident is safe.
                    if attribute == "filter"
                        || attribute == "working-tree-encoding"
                        || (attribute == "ident" && value != "unset" && value != "unspecified")
                    {
                        return Err(git_error(GitErrorCode::UnsupportedScope, UNSUPPORTED_TRANSFORMATION));
                    }
                }
            }
            Ok(())
        })();
        drop(std::fs::remove_dir_all(&temporary));
        outcome?;
        Ok(bytes)
    }

    /// `createWorktree`: a new branch at HEAD (or `start_point`) in
    /// `<root>/<repository>-<id>/<branch>-<random>`, hooks disabled, admitted against the
    /// combined checkout + reserve allocation before any directory or ref exists. The ownership
    /// token is written into the registration's administrative directory.
    pub fn create_worktree(
        &self,
        cwd: &Path,
        root: &Path,
        branch: &str,
        cancel: Option<&CancelToken>,
        options: Option<&CreateWorktreeOptions>,
    ) -> ServiceResult<GitCreatedWorktree> {
        let repo = self.repository(cwd, cancel)?;
        self.validate_branch_name(&repo, branch)?;
        let requested_token = match options.and_then(|options| options.ownership_token.as_deref()) {
            Some(token) => Some(validated_token(token)?),
            None => None,
        };
        let additional = options.and_then(|options| options.additional_allocation_bytes).unwrap_or(0);
        if !(0..=MAX_SAFE_INTEGER).contains(&additional) {
            return Err(git_error(GitErrorCode::InvalidInput, "The worktree capacity reserve is invalid."));
        }
        let created_from_head = match options.and_then(|options| options.start_point.as_deref()) {
            None => self.require_head(&repo)?,
            Some(start) => self.require_start_commit(&repo, start, cancel)?,
        };
        let exists = self.run(
            &repo.cwd,
            &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        if exists.exit_code == 0 {
            return Err(git_error(GitErrorCode::InvalidRef, format!("Branch “{branch}” already exists.")));
        }
        let checkout_bytes = self.checkout_bytes_for_repo(&repo, Some(&created_from_head))?;
        let total =
            checkout_bytes.checked_add(additional).filter(|total| *total <= MAX_SAFE_INTEGER).ok_or_else(|| {
                git_error(GitErrorCode::UnsupportedScope, "The checkout is too large to estimate safely.")
            })?;
        crate::capacity::check_worktree_allocation(root, &repo.common_dir, total as u64)
            .map_err(|error| WorktreeServiceError::with_code("insufficient_disk_space", error.to_string()))?;

        let repository_id: String = hex(&Sha256::digest(repo.common_dir.to_string_lossy().as_bytes()))[..12].to_owned();
        let repository_name = sanitize_component(
            &repo.top_level.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            false,
        );
        let repository_name = if repository_name.is_empty() { "repository".to_owned() } else { repository_name };
        let branch_slug = sanitize_component(branch, true);
        let branch_slug = if branch_slug.is_empty() { "branch".to_owned() } else { branch_slug };
        create_private_dir_all(root)?;
        let managed_root = std::fs::canonicalize(root).map_err(|error| WorktreeServiceError::new(error.to_string()))?;
        let repository_root = managed_root.join(format!("{repository_name}-{repository_id}"));
        create_private_dir_all(&repository_root)?;
        let random = uuid::Uuid::new_v4().to_string();
        let worktree_path = repository_root.join(format!("{branch_slug}-{}", &random[..8]));
        let path_text = worktree_path.to_string_lossy().into_owned();

        let mut created_by_command = false;
        let mut rollback_identity: Option<RollbackIdentity> = None;
        let attempt = (|| -> ServiceResult<GitCreatedWorktree> {
            // Use the captured commit so the checkout and its rollback identity cannot diverge when
            // the source HEAD moves while creation is in progress.
            let config = parallel_checkout_config();
            self.run(
                &repo.cwd,
                &["worktree", "add", "-b", branch, "--", &path_text, &created_from_head],
                &RunOptions { mutation: true, cancel, extra_config: &config, ..RunOptions::default() },
            )?;
            created_by_command = true;
            let canonical = std::fs::canonicalize(&worktree_path).map_err(|_| {
                git_error(GitErrorCode::CommandFailed, "Git created the worktree but Aiden could not inspect it.")
            })?;
            let worktree_git_dir = self.worktree_git_dir(&repo, &canonical)?;
            let ownership_token = requested_token.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            persist_worktree_ownership(&worktree_git_dir, &ownership_token)?;
            let (device, inode) = directory_identity(&canonical).ok_or_else(|| {
                git_error(GitErrorCode::CommandFailed, "The managed worktree checkout identity could not be verified.")
            })?;
            rollback_identity = Some(RollbackIdentity {
                worktree_git_dir: worktree_git_dir.clone(),
                ownership_token: ownership_token.clone(),
                worktree_device: device,
                worktree_inode: inode,
            });
            let relative = repo.cwd.strip_prefix(&repo.top_level).map(Path::to_path_buf).unwrap_or_default();
            // `path.join`: joining nothing adds no slash, which would make it another folder by its text.
            let workspace_path: PathBuf = canonical.join(relative).components().collect();
            if !workspace_path.is_dir() {
                return Err(git_error(
                    GitErrorCode::CommandFailed,
                    "The workspace subfolder is not present in HEAD, so Aiden did not widen access to the repository root.",
                ));
            }
            Ok(GitCreatedWorktree {
                path: canonical,
                workspace_path,
                repository_path: repo.top_level.clone(),
                worktree_git_dir,
                ownership_token,
                worktree_device: device,
                worktree_inode: inode,
                created_from_head: created_from_head.clone(),
                head: created_from_head.clone(),
                branch: branch.to_owned(),
            })
        })();
        match attempt {
            Ok(created) => Ok(created),
            Err(error) => {
                let rollback = self.rollback_created_worktree(
                    &repo,
                    &worktree_path,
                    branch,
                    &created_from_head,
                    created_by_command,
                    rollback_identity.as_ref(),
                    &[],
                );
                if rollback.is_err() {
                    return Err(git_error(
                        GitErrorCode::CommandFailed,
                        "Git worktree creation failed, and Aiden could not fully roll it back. Inspect `git worktree list` before retrying.",
                    ));
                }
                Err(error)
            }
        }
    }

    fn worktree_git_dir(&self, repo: &RepositoryPaths, checkout: &Path) -> ServiceResult<PathBuf> {
        let result =
            self.run(checkout, &["rev-parse", "--path-format=absolute", "--git-dir"], &RunOptions::default())?;
        let dir = std::fs::canonicalize(result.stdout.trim())
            .map_err(|error| WorktreeServiceError::new(error.to_string()))?;
        let common = std::fs::canonicalize(&repo.common_dir).unwrap_or_else(|_| repo.common_dir.clone());
        if dir.parent() != Some(common.join("worktrees").as_path()) {
            return Err(git_error(
                GitErrorCode::CommandFailed,
                "The managed worktree registration could not be verified.",
            ));
        }
        Ok(dir)
    }

    fn inspect_worktrees(&self, repo: &RepositoryPaths) -> ServiceResult<Vec<RegisteredWorktree>> {
        let result = self.run(&repo.cwd, &["worktree", "list", "--porcelain", "-z"], &RunOptions::default())?;
        let mut worktrees = Vec::new();
        let mut current: Option<RegisteredWorktree> = None;
        for field in result.stdout.split('\0') {
            if field.is_empty() {
                if let Some(worktree) = current.take() {
                    worktrees.push(worktree);
                }
                continue;
            }
            if let Some(path) = field.strip_prefix("worktree ") {
                if let Some(worktree) = current.take() {
                    worktrees.push(worktree);
                }
                current = Some(RegisteredWorktree {
                    path: PathBuf::from(path),
                    head: String::new(),
                    branch: None,
                    bare: false,
                });
            } else if let Some(worktree) = current.as_mut() {
                if let Some(head) = field.strip_prefix("HEAD ") {
                    worktree.head = head.to_owned();
                } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                    worktree.branch = Some(branch.to_owned());
                } else if field == "bare" {
                    worktree.bare = true;
                }
            }
        }
        if let Some(worktree) = current.take() {
            worktrees.push(worktree);
        }
        Ok(worktrees)
    }

    fn delete_branch_ref_if_matches(
        &self,
        repo: &RepositoryPaths,
        branch: &str,
        expected: &str,
    ) -> ServiceResult<bool> {
        let reference = format!("refs/heads/{branch}");
        let result = self.run(
            &repo.cwd,
            &["update-ref", "-d", &reference, expected],
            &RunOptions { mutation: true, allow_exit_codes: &[1, 128], ..RunOptions::default() },
        )?;
        Ok(result.exit_code == 0)
    }

    fn checkout_matches(&self, path: &Path, identity: &RollbackIdentity) -> bool {
        let marker = std::fs::read_to_string(identity.worktree_git_dir.join(WORKTREE_OWNER_MARKER)).unwrap_or_default();
        marker.trim() == identity.ownership_token
            && directory_identity(path) == Some((identity.worktree_device, identity.worktree_inode))
    }

    /// `rollbackCreatedWorktree`: `Ok` when nothing of this attempt remains; a preserved error when
    /// the checkout changed, gained files, or could not be proven to be this attempt's.
    #[allow(clippy::too_many_arguments, reason = "mirrors the TS private method")]
    fn rollback_created_worktree(
        &self,
        repo: &RepositoryPaths,
        worktree_path: &Path,
        branch: &str,
        created_from_head: &str,
        created_by_command: bool,
        identity: Option<&RollbackIdentity>,
        provisioned_ignored: &[String],
    ) -> ServiceResult<()> {
        let worktrees = self.inspect_worktrees(repo)?;
        let same_path = |candidate: &Path| comparable(candidate) == comparable(worktree_path);
        let Some(registration) =
            worktrees.iter().find(|worktree| worktree.branch.as_deref() == Some(branch) && same_path(&worktree.path))
        else {
            // With no exact Git registration, Aiden has no filesystem deletion authority. A command
            // that definitely succeeded still owns its unchanged branch ref.
            if created_by_command {
                self.delete_branch_ref_if_matches(repo, branch, created_from_head)?;
            }
            return Ok(());
        };
        let Some(identity) = identity else {
            return Err(WorktreeServiceError::preserved(
                "command_failed",
                "The partially created worktree has no stable ownership identity and was preserved.",
            ));
        };
        let registered_dir = self.worktree_git_dir(repo, &registration.path).ok();
        let marker = std::fs::read_to_string(identity.worktree_git_dir.join(WORKTREE_OWNER_MARKER)).unwrap_or_default();
        if registered_dir.as_deref() != Some(identity.worktree_git_dir.as_path())
            || marker.trim() != identity.ownership_token
        {
            return Err(WorktreeServiceError::preserved(
                "command_failed",
                "The partially created worktree changed ownership before rollback.",
            ));
        }
        if registration.head != created_from_head {
            return Err(WorktreeServiceError::preserved(
                "command_failed",
                "The partially created worktree changed identity before rollback.",
            ));
        }
        if !self.checkout_matches(&registration.path, identity) {
            return Err(WorktreeServiceError::preserved(
                "command_failed",
                "The partially created worktree checkout identity could not be verified.",
            ));
        }
        let status = self.dirty_status(&registration.path)?;
        let mut unknown_ignored = status.ignored > status.ignored_paths.len() as u64;
        if !unknown_ignored {
            unknown_ignored = match self.expand_ignored_status_paths(&registration.path, &status.ignored_paths)? {
                None => true,
                Some(entries) => entries.iter().any(|entry| !provisioned_ignored.contains(entry)),
            };
        }
        if status.uncommitted > 0 || unknown_ignored {
            return Err(WorktreeServiceError::preserved(
                "dirty_worktree",
                "The partially created worktree contains uncommitted, untracked, or ignored files and was preserved for inspection.",
            ));
        }
        if !self.checkout_matches(&registration.path, identity) {
            return Err(WorktreeServiceError::preserved(
                "command_failed",
                "The partially created worktree changed identity at the rollback boundary.",
            ));
        }
        (self.remover)(self.git, &repo.cwd, &registration.path)?;
        let remaining = self.inspect_worktrees(repo)?;
        let registration_remains =
            remaining.iter().any(|worktree| worktree.branch.as_deref() == Some(branch) && same_path(&worktree.path));
        let branch_in_use = remaining.iter().any(|worktree| worktree.branch.as_deref() == Some(branch));
        if registration_remains || branch_in_use {
            return Err(git_error(
                GitErrorCode::CommandFailed,
                "The partially created worktree remained registered after rollback.",
            ));
        }
        self.delete_branch_ref_if_matches(repo, branch, created_from_head)?;
        Ok(())
    }

    /// `rollbackWorktree`: undo a creation whose workspace was never established.
    pub fn rollback_worktree(
        &self,
        cwd: &Path,
        created: &GitCreatedWorktree,
        provisioned_ignored: &[String],
    ) -> ServiceResult<()> {
        let repo = self.repository(cwd, None)?;
        let identity = RollbackIdentity {
            worktree_git_dir: created.worktree_git_dir.clone(),
            ownership_token: created.ownership_token.clone(),
            worktree_device: created.worktree_device,
            worktree_inode: created.worktree_inode,
        };
        self.rollback_created_worktree(
            &repo,
            &created.path,
            &created.branch,
            &created.created_from_head,
            true,
            Some(&identity),
            provisioned_ignored,
        )
        .map_err(|error| WorktreeServiceError {
            cause: Some(Box::new(error)),
            ..git_error(GitErrorCode::CommandFailed, "Aiden could not fully roll back the managed worktree.")
        })
    }

    /// `rollbackOwnedWorktree`: remove a registration an interrupted creation left behind, only when
    /// it is on `branch`, carries `ownership_token`, is still at `created_from_head` and is clean.
    pub fn rollback_owned_worktree(
        &self,
        cwd: &Path,
        branch: &str,
        ownership_token: &str,
        created_from_head: &str,
    ) -> ServiceResult<OwnedWorktreeRollback> {
        let repo = self.repository(cwd, None)?;
        self.validate_branch_name(&repo, branch)?;
        let token = validated_token(ownership_token)?;
        let candidates: Vec<RegisteredWorktree> = self
            .inspect_worktrees(&repo)?
            .into_iter()
            .filter(|worktree| worktree.branch.as_deref() == Some(branch) && !worktree.bare)
            .collect();
        for candidate in candidates {
            let Ok(worktree_git_dir) = self.worktree_git_dir(&repo, &candidate.path) else { continue };
            let marker = std::fs::read_to_string(worktree_git_dir.join(WORKTREE_OWNER_MARKER)).unwrap_or_default();
            if marker.trim() != token {
                continue;
            }
            let Some((device, inode)) = directory_identity(&candidate.path) else { continue };
            let identity = RollbackIdentity {
                worktree_git_dir,
                ownership_token: token.clone(),
                worktree_device: device,
                worktree_inode: inode,
            };
            return match self.rollback_created_worktree(
                &repo,
                &candidate.path,
                branch,
                created_from_head,
                true,
                Some(&identity),
                &[],
            ) {
                Ok(()) => Ok(OwnedWorktreeRollback::RolledBack),
                Err(error) if error.preserved => Err(error),
                Err(error) => Err(WorktreeServiceError {
                    cause: Some(Box::new(error)),
                    ..git_error(
                        GitErrorCode::CommandFailed,
                        "An interrupted worktree from an earlier attempt could not be rolled back.",
                    )
                }),
            };
        }
        Ok(OwnedWorktreeRollback::Absent)
    }

    fn dirty_status(&self, worktree_path: &Path) -> ServiceResult<aiden_git::ParsedStatus> {
        let status = self.run(
            worktree_path,
            &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"],
            &RunOptions::default(),
        )?;
        Ok(aiden_git::parse_git_status(&status.stdout))
    }

    /// `managedWorktreeDirtyState`.
    pub fn managed_worktree_dirty_state(
        &self,
        cwd: &Path,
        worktree_path: &Path,
    ) -> ServiceResult<ManagedWorktreeDirtyState> {
        self.repository(cwd, None)?;
        let head = self.run(worktree_path, &["rev-parse", "--verify", "HEAD"], &RunOptions::default())?;
        let parsed = self.dirty_status(worktree_path)?;
        Ok(ManagedWorktreeDirtyState {
            head: head.stdout.trim().to_owned(),
            uncommitted: parsed.uncommitted as usize,
            ignored: parsed.ignored as usize,
            ignored_paths: parsed.ignored_paths,
        })
    }

    fn expand_ignored_status_paths(
        &self,
        worktree_path: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        let mut expanded: Vec<String> = Vec::new();
        for entry in ignored_paths {
            if !entry.ends_with('/') {
                expanded.push(entry.clone());
                continue;
            }
            let result = self.run(
                worktree_path,
                &["ls-files", "-z", "-o", "-i", "--exclude-standard", "--", entry],
                &RunOptions::default(),
            )?;
            let files: Vec<String> =
                result.stdout.split('\0').filter(|file| !file.is_empty()).map(str::to_owned).collect();
            if files.len() + expanded.len() > aiden_git::parse::MANAGED_STATUS_PATH_LIMIT {
                return Ok(None);
            }
            expanded.extend(files);
        }
        Ok(Some(expanded))
    }

    /// `expandManagedWorktreeIgnored`: expand `--ignored=matching` records to file granularity, or
    /// `None` past the status path cap.
    pub fn expand_managed_worktree_ignored(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        ignored_paths: &[String],
    ) -> ServiceResult<Option<Vec<String>>> {
        self.repository(cwd, None)?;
        self.expand_ignored_status_paths(worktree_path, ignored_paths)
    }

    /// `managedWorktreeDirtyBytes`: content of modified and non-ignored untracked files.
    pub fn managed_worktree_dirty_bytes(&self, cwd: &Path, worktree_path: &Path) -> ServiceResult<u64> {
        self.repository(cwd, None)?;
        let result =
            self.run(worktree_path, &["ls-files", "-z", "-m", "-o", "--exclude-standard"], &RunOptions::default())?;
        Ok(result
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .filter_map(|entry| std::fs::symlink_metadata(worktree_path.join(entry)).ok())
            .filter(std::fs::Metadata::is_file)
            .map(|metadata| metadata.len())
            .sum())
    }

    /// `captureManagedWorktreeSnapshot`: publish the worktree's complete non-ignored state as a
    /// synthetic commit at `refs/aiden/snapshots/<id>` that parents the worktree HEAD, through an
    /// isolated index, never placed on a user branch.
    pub fn capture_managed_worktree_snapshot(
        &self,
        cwd: &Path,
        worktree_path: &Path,
        snapshot_id: &str,
        cancel: Option<&CancelToken>,
    ) -> ServiceResult<ManagedWorktreeSnapshotCapture> {
        if !crate::params::is_draft_chat_id(snapshot_id) {
            return Err(git_error(GitErrorCode::InvalidInput, "The snapshot id is invalid."));
        }
        let snapshot_ref = format!("refs/aiden/snapshots/{snapshot_id}");
        let repo = self.repository(cwd, cancel)?;
        let head = self
            .run(worktree_path, &["rev-parse", "--verify", "HEAD"], &RunOptions { cancel, ..RunOptions::default() })?
            .stdout
            .trim()
            .to_owned();
        let index = std::env::temp_dir().join(format!("aiden-wt-index-{}", uuid::Uuid::new_v4()));
        let index_text = index.to_string_lossy().into_owned();
        let tree = (|| -> ServiceResult<String> {
            let options =
                RunOptions { git_index_file: Some(&index_text), mutation: true, cancel, ..RunOptions::default() };
            self.run(worktree_path, &["read-tree", &head], &options)?;
            self.run(worktree_path, &["add", "-A", "--", "."], &options)?;
            Ok(self.run(worktree_path, &["write-tree"], &options)?.stdout.trim().to_owned())
        })();
        drop(std::fs::remove_file(&index));
        let tree = tree?;
        let identity = vec![
            ("user.name".to_owned(), "Aiden".to_owned()),
            ("user.email".to_owned(), "aiden@localhost.invalid".to_owned()),
        ];
        let message = format!("aiden snapshot {snapshot_id}");
        let commit = self
            .run(
                &repo.cwd,
                &["commit-tree", &tree, "-p", &head, "-m", &message],
                &RunOptions { mutation: true, cancel, extra_config: &identity, ..RunOptions::default() },
            )?
            .stdout
            .trim()
            .to_owned();
        // CAS against the zero object id so a snapshot ref is created exactly once.
        let zero = "0".repeat(40);
        self.run(
            &repo.cwd,
            &["update-ref", &snapshot_ref, &commit, &zero],
            &RunOptions { mutation: true, cancel, ..RunOptions::default() },
        )?;
        Ok(ManagedWorktreeSnapshotCapture { snapshot_ref, commit, tree, head })
    }

    /// `deleteManagedWorktreeSnapshotRef`: CAS-delete a snapshot ref; a mismatch fails closed.
    pub fn delete_managed_worktree_snapshot_ref(
        &self,
        cwd: &Path,
        snapshot_id: &str,
        expected_commit: &str,
    ) -> ServiceResult<bool> {
        let repo = self.repository(cwd, None)?;
        let reference = format!("refs/aiden/snapshots/{snapshot_id}");
        Ok(self
            .run(
                &repo.cwd,
                &["update-ref", "-d", &reference, expected_commit],
                &RunOptions { mutation: true, ..RunOptions::default() },
            )
            .is_ok())
    }
}

/// `(size, path)` of one `ls-tree -rl` record; `size` is `None` for a submodule commit.
fn parse_ls_tree_record(record: &str) -> Option<(Option<i64>, String)> {
    let (meta, path) = record.split_once('\t')?;
    let mut parts = meta.split_whitespace();
    let mode = parts.next()?;
    let kind = parts.next()?;
    let object = parts.next()?;
    let size = parts.next()?;
    if parts.next().is_some() || mode.len() != 6 || !mode.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if object.len() != 40 || !object.bytes().all(|b| b.is_ascii_hexdigit()) || path.is_empty() {
        return None;
    }
    match kind {
        "blob" => Some((Some(size.parse().ok()?), path.to_owned())),
        "commit" if size == "-" || size.bytes().all(|b| b.is_ascii_digit()) => Some((None, path.to_owned())),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `replace(/[^a-zA-Z0-9._-]+/g, "-")`, optionally trimming leading/trailing `-`.
fn sanitize_component(value: &str, trim_dashes: bool) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    if trim_dashes { out.trim_matches('-').to_owned() } else { out }
}

fn create_private_dir_all(path: &Path) -> ServiceResult<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|error| WorktreeServiceError::new(error.to_string()))
}

fn tempdir(prefix: &str) -> ServiceResult<PathBuf> {
    let dir = std::env::temp_dir().join(format!("{prefix}{}", uuid::Uuid::new_v4()));
    create_private_dir_all(&dir)?;
    Ok(dir)
}

fn persist_worktree_ownership(worktree_git_dir: &Path, token: &str) -> ServiceResult<()> {
    use std::io::Write;
    let token = validated_token(token)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(worktree_git_dir.join(WORKTREE_OWNER_MARKER))
        .map_err(|error| WorktreeServiceError::new(error.to_string()))?;
    file.write_all(format!("{token}\n").as_bytes()).map_err(|error| WorktreeServiceError::new(error.to_string()))?;
    file.sync_all().map_err(|error| WorktreeServiceError::new(error.to_string()))
}

/// `(dev, ino)` of a real directory (never through a symlink).
pub fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        Some((0, 0))
    }
}

/// A path with its existing ancestors canonicalized, so `/var/…` and `/private/var/…` compare equal.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_tokens_are_lowercase_v4_uuids() {
        assert!(is_worktree_owner_token("11111111-1111-4111-8111-111111111111"));
        assert!(!is_worktree_owner_token(&"a".repeat(64)));
        assert!(!is_worktree_owner_token("11111111-1111-1111-8111-111111111111"));
    }

    #[test]
    fn components_are_sanitized_like_the_ts_regex() {
        assert_eq!(sanitize_component("feature/x y", true), "feature-x-y");
        assert_eq!(sanitize_component("/lead/", true), "lead");
        assert_eq!(sanitize_component("a b", false), "a-b");
    }
}
