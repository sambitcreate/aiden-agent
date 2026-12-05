//! `GitService`'s read-only surface: repository discovery, `info`, `branches` and
//! `workspaceSummary`. Every command goes through [`GitService::run`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{Clock, EnvSnapshot};
use aiden_json::{Object, Value};

use crate::cancel::{CancelToken, cancelled};
use crate::env::{git_command_config_environment, git_environment};
use crate::error::{GitError, GitErrorCode};
use crate::executable::{ExecPlatform, GIT_UNAVAILABLE, GitExecutableResolver, ResolveError};
use crate::parse::{parse_git_status, parse_ref_list, parse_remote_refs};
use crate::redact::public_git_message;
use crate::runner::{ProcessEnd, ProcessLimits, run_process};

/// `DEFAULT_READ_TIMEOUT_MS`.
pub const DEFAULT_READ_TIMEOUT_MS: u64 = 4_000;
/// `DEFAULT_MAX_BUFFER_BYTES`.
pub const DEFAULT_MAX_BUFFER_BYTES: usize = 1024 * 1024;
/// The workspace summary reader's longer read limit (`createGitWorkspaceSummaryReader`).
pub const WORKSPACE_SUMMARY_READ_TIMEOUT_MS: u64 = 15_000;

/// `GitServiceOptions`.
pub struct GitServiceOptions {
    /// `gitBinary` (`git` when `None`): a name looked up on `PATH`, or a path.
    pub git_binary: Option<String>,
    /// Per-stream output cap.
    pub max_buffer_bytes: Option<usize>,
    /// Time limit of each read.
    pub read_timeout_ms: Option<u64>,
    /// The environment the app started with; Git's own environment is built from it.
    pub env: EnvSnapshot,
    /// The host family.
    pub platform: ExecPlatform,
    /// Time limits run on this clock.
    pub clock: Arc<dyn Clock>,
    /// The shared memoized binary resolver.
    pub resolver: Arc<GitExecutableResolver>,
}

/// `GitInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitInfo {
    /// Whether the folder is inside a work tree.
    pub is_repo: bool,
    /// The branch, or the short detached commit.
    pub branch: Option<String>,
    /// HEAD is detached.
    pub detached: bool,
    /// The branch has no commit yet.
    pub unborn: bool,
    /// Uncommitted entries.
    pub uncommitted: u64,
    /// The upstream branch.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u64,
    /// Commits behind upstream.
    pub behind: u64,
    /// The remote default branch.
    pub default_branch: Option<String>,
    /// Whether any remote is configured.
    pub has_remote: bool,
}

impl GitInfo {
    /// `{ isRepo: false }`.
    pub fn not_repo() -> Self {
        Self::default()
    }

    /// `remoteState`: `local-ref` when an upstream is set.
    pub fn remote_state(&self) -> Option<&'static str> {
        self.upstream.as_ref().map(|_| "local-ref")
    }

    fn insert_into(&self, o: &mut Object) {
        o.insert("isRepo", self.is_repo.into());
        if !self.is_repo {
            return;
        }
        if let Some(branch) = &self.branch {
            o.insert("branch", branch.as_str().into());
        }
        o.insert("detached", self.detached.into());
        o.insert("unborn", self.unborn.into());
        o.insert("uncommitted", Value::Number(self.uncommitted as f64));
        if let Some(upstream) = &self.upstream {
            o.insert("upstream", upstream.as_str().into());
        }
        o.insert("ahead", Value::Number(self.ahead as f64));
        o.insert("behind", Value::Number(self.behind as f64));
        if let Some(default_branch) = &self.default_branch {
            o.insert("defaultBranch", default_branch.as_str().into());
        }
        o.insert("hasRemote", self.has_remote.into());
        if let Some(state) = self.remote_state() {
            o.insert("remoteState", state.into());
        }
    }

    /// The IPC shape (absent fields left out).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        self.insert_into(&mut o);
        Value::Object(o)
    }
}

/// `GitBranches`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitBranches {
    /// The repository status.
    pub info: GitInfo,
    /// The current branch.
    pub current: Option<String>,
    /// Local branches, most recently committed first (an unborn current branch leads).
    pub branches: Vec<String>,
    /// Remote branches.
    pub remote_branches: Vec<String>,
}

impl GitBranches {
    /// The IPC shape.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        self.info.insert_into(&mut o);
        if let Some(current) = &self.current {
            o.insert("current", current.as_str().into());
        }
        o.insert("branches", Value::Array(self.branches.iter().map(|b| b.as_str().into()).collect()));
        o.insert("remoteBranches", Value::Array(self.remote_branches.iter().map(|b| b.as_str().into()).collect()));
        o.insert("uncommitted", Value::Number(self.info.uncommitted as f64));
        Value::Object(o)
    }
}

/// `{ root, info }` from `workspaceSummary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    /// The repository top level (or the folder itself when it is not in a repository).
    pub root: String,
    /// The folder's status.
    pub info: GitInfo,
}

/// A finished command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommandResult {
    /// Decoded stdout.
    pub stdout: String,
    /// Decoded stderr.
    pub stderr: String,
    /// The exit code.
    pub exit_code: i32,
}

/// Per-command options (`GitRunOptions`, read-only subset).
#[derive(Debug, Clone, Default)]
pub struct RunOptions<'a> {
    /// Exit codes that are answers, not failures.
    pub allow_exit_codes: &'a [i32],
    /// Overrides the read time limit.
    pub timeout_ms: Option<u64>,
    /// Per-command `GIT_CONFIG_*` entries (at most 32).
    pub extra_config: &'a [(String, String)],
    /// Cancels the command.
    pub cancel: Option<&'a CancelToken>,
}

struct Repository {
    cwd: PathBuf,
}

/// The read-only Git service.
pub struct GitService {
    git_binary: String,
    max_buffer_bytes: usize,
    read_timeout_ms: u64,
    env: EnvSnapshot,
    platform: ExecPlatform,
    clock: Arc<dyn Clock>,
    resolver: Arc<GitExecutableResolver>,
}

impl std::fmt::Debug for GitService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitService").field("git_binary", &self.git_binary).finish_non_exhaustive()
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn strip_one_newline(text: &str) -> &str {
    text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text)
}

/// Whether `folder` or any folder above it holds a `.git` entry. An entry that cannot be
/// inspected might be a repository, so it counts.
fn has_git_entry_at_or_above(folder: &Path) -> bool {
    for current in folder.ancestors() {
        match std::fs::symlink_metadata(current.join(".git")) {
            Ok(_) => return true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) if error.raw_os_error() == Some(20) => {}
            Err(_) => return true,
        }
    }
    false
}

impl GitService {
    /// A service over `options`.
    pub fn new(options: GitServiceOptions) -> Self {
        Self {
            git_binary: options.git_binary.unwrap_or_else(|| "git".to_owned()),
            max_buffer_bytes: options.max_buffer_bytes.unwrap_or(DEFAULT_MAX_BUFFER_BYTES),
            read_timeout_ms: options.read_timeout_ms.unwrap_or(DEFAULT_READ_TIMEOUT_MS),
            env: options.env,
            platform: options.platform,
            clock: options.clock,
            resolver: options.resolver,
        }
    }

    /// `createGitWorkspaceSummaryReader`: a service whose reads may take 15 seconds, so a slow
    /// status on a large repository still finishes for the workspace list.
    pub fn workspace_summary_reader(options: GitServiceOptions) -> Self {
        Self::new(GitServiceOptions {
            read_timeout_ms: Some(options.read_timeout_ms.unwrap_or(WORKSPACE_SUMMARY_READ_TIMEOUT_MS)),
            ..options
        })
    }

    fn home(&self) -> Option<&str> {
        self.env.get("HOME")
    }

    /// Run one read-only Git command.
    pub fn run(&self, cwd: &Path, args: &[&str], options: &RunOptions<'_>) -> Result<GitCommandResult, GitError> {
        if cancelled(options.cancel) {
            return Err(GitError::aborted());
        }
        let cwd_text = path_str(cwd);
        let timeout_ms = options.timeout_ms.unwrap_or(self.read_timeout_ms);
        let mut env = git_environment(&self.env, self.platform, false);
        let env_snapshot = EnvSnapshot::from_pairs(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let binary = match self.resolver.resolve(&self.git_binary, &cwd_text, &env_snapshot, options.cancel) {
            Ok(binary) => binary,
            Err(ResolveError::Aborted) => return Err(GitError::aborted()),
            Err(ResolveError::Unavailable) => {
                if cancelled(options.cancel) {
                    return Err(GitError::aborted());
                }
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    public_git_message(GIT_UNAVAILABLE, &cwd_text, self.home()),
                ));
            }
        };
        if cancelled(options.cancel) {
            return Err(GitError::aborted());
        }
        env.extend(git_command_config_environment(options.extra_config)?);
        let limits = ProcessLimits { timeout_ms, max_buffer_bytes: self.max_buffer_bytes };
        match run_process(&binary, args, cwd, &env, limits, options.cancel, &*self.clock) {
            ProcessEnd::Aborted => Err(GitError::aborted()),
            ProcessEnd::TimedOut => Err(GitError::new(
                GitErrorCode::Timeout,
                format!("Git did not finish within {} seconds.", timeout_ms.div_ceil(1_000)),
            )),
            ProcessEnd::OutputLimit => {
                Err(GitError::new(GitErrorCode::OutputLimit, "Git produced more output than Aiden can safely process."))
            }
            ProcessEnd::SpawnFailed(message) => {
                Err(GitError::new(GitErrorCode::CommandFailed, public_git_message(&message, &cwd_text, self.home())))
            }
            ProcessEnd::Exited { code, stdout, stderr } => {
                let stdout = String::from_utf8_lossy(&stdout).into_owned();
                let stderr = String::from_utf8_lossy(&stderr).into_owned();
                let exit_code = code.unwrap_or(-1);
                if exit_code == 0 || options.allow_exit_codes.contains(&exit_code) {
                    return Ok(GitCommandResult { stdout, stderr, exit_code });
                }
                let detail = if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    format!("Git exited with code {}", code.map_or_else(|| "null".to_owned(), |c| c.to_string()))
                };
                Err(GitError::new(GitErrorCode::CommandFailed, public_git_message(&detail, &cwd_text, self.home())))
            }
        }
    }

    fn read(&self, cwd: &Path, args: &[&str], cancel: Option<&CancelToken>) -> Result<GitCommandResult, GitError> {
        self.run(cwd, args, &RunOptions { cancel, ..RunOptions::default() })
    }

    fn repository(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<Option<Repository>, GitError> {
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let Ok(canonical) = std::fs::canonicalize(cwd) else { return Ok(None) };
        let probe = self.run(
            &canonical,
            &["rev-parse", "--is-inside-work-tree", "--show-toplevel", "--git-common-dir"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        if probe.exit_code != 0 {
            return Ok(None);
        }
        let raw = strip_one_newline(&probe.stdout);
        let lines: Vec<&str> = raw.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        if lines.len() == 3 {
            if lines[0].trim() != "true" {
                return Ok(None);
            }
        } else {
            // Fallback for unusual paths containing embedded newlines.
            let inside = self.run(
                &canonical,
                &["rev-parse", "--is-inside-work-tree"],
                &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
            )?;
            if inside.exit_code != 0 || inside.stdout.trim() != "true" {
                return Ok(None);
            }
        }
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        Ok(Some(Repository { cwd: canonical }))
    }

    fn status(&self, repo: &Repository, cancel: Option<&CancelToken>) -> Result<GitInfo, GitError> {
        let raw =
            self.read(&repo.cwd, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"], cancel)?;
        let remotes = self.read(&repo.cwd, &["remote", "-v"], cancel)?;
        let remote_refs = self.read_remote_refs(repo, cancel)?;
        let parsed = parse_git_status(&raw.stdout);
        Ok(GitInfo {
            is_repo: true,
            branch: parsed.branch,
            detached: parsed.detached,
            unborn: parsed.unborn,
            uncommitted: parsed.uncommitted,
            upstream: parsed.upstream,
            ahead: parsed.ahead,
            behind: parsed.behind,
            default_branch: remote_refs.default_branch,
            has_remote: !remotes.stdout.trim().is_empty(),
        })
    }

    fn read_remote_refs(
        &self,
        repo: &Repository,
        cancel: Option<&CancelToken>,
    ) -> Result<crate::parse::RemoteRefs, GitError> {
        let result = self.read(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(symref)%00", "refs/remotes"],
            cancel,
        )?;
        Ok(parse_remote_refs(&result.stdout))
    }

    /// `info`: the folder's repository status, `{ isRepo: false }` outside a repository.
    pub fn info(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<GitInfo, GitError> {
        let info = match self.repository(cwd, cancel)? {
            Some(repo) => self.status(&repo, cancel)?,
            None => GitInfo::not_repo(),
        };
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        Ok(info)
    }

    /// `workspaceSummary`: `isRepo: false` only for a folder Git says is outside any repository
    /// and that has no `.git` entry at or above it; any other failure is an error.
    pub fn workspace_summary(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<WorkspaceSummary, GitError> {
        let unreadable = || GitError::new(GitErrorCode::CommandFailed, "Git could not read this folder.");
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let canonical = std::fs::canonicalize(cwd).map_err(|_| unreadable())?;
        let probe = self.run(
            &canonical,
            &["rev-parse", "--show-toplevel"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        if probe.exit_code != 0 {
            if probe.stderr.to_lowercase().contains("not a git repository") && !has_git_entry_at_or_above(&canonical) {
                return Ok(WorkspaceSummary { root: path_str(&canonical), info: GitInfo::not_repo() });
            }
            return Err(unreadable());
        }
        let root = strip_one_newline(&probe.stdout).to_owned();
        if root.is_empty() {
            return Err(unreadable());
        }
        let info = self.info(&canonical, cancel)?;
        if !info.is_repo {
            return Err(unreadable());
        }
        Ok(WorkspaceSummary { root, info })
    }

    /// `branches`: status plus local and remote branches.
    pub fn branches(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<GitBranches, GitError> {
        let Some(repo) = self.repository(cwd, cancel)? else { return Ok(GitBranches::default()) };
        let info = self.status(&repo, cancel)?;
        let local_result = self.read(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)%00", "refs/heads"],
            cancel,
        )?;
        let remote_refs = self.read_remote_refs(&repo, cancel)?;
        let mut local = parse_ref_list(&local_result.stdout);
        if info.unborn
            && let Some(branch) = &info.branch
            && !local.contains(branch)
        {
            local.insert(0, branch.clone());
        }
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        Ok(GitBranches { current: info.branch.clone(), info, branches: local, remote_branches: remote_refs.branches })
    }
}
