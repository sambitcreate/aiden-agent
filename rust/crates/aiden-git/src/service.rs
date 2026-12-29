//! `GitService`'s read-only surface: repository discovery, `info`, `branches` and
//! `workspaceSummary`. Every command goes through [`GitService::run`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, EnvSnapshot};
use aiden_json::{Object, Value};

use crate::cancel::{CancelToken, cancelled};
use crate::env::{git_command_config_environment, git_environment};
use crate::error::{GitError, GitErrorCode};
use crate::executable::{ExecPlatform, GIT_UNAVAILABLE, GitExecutableResolver, ResolveError};
use crate::parse::{parse_git_status, parse_remote_refs};
use crate::redact::public_git_message;
use crate::runner::{ProcessEnd, ProcessLimits, run_process_detailed, signal_name};

/// `DEFAULT_READ_TIMEOUT_MS`.
pub const DEFAULT_READ_TIMEOUT_MS: u64 = 4_000;
/// `DEFAULT_MAX_BUFFER_BYTES`.
pub const DEFAULT_MAX_BUFFER_BYTES: usize = 1024 * 1024;
/// `DEFAULT_MUTATION_TIMEOUT_MS`.
pub const DEFAULT_MUTATION_TIMEOUT_MS: u64 = 20_000;
/// `DEFAULT_PUSH_TIMEOUT_MS`.
pub const DEFAULT_PUSH_TIMEOUT_MS: u64 = 120_000;
/// `DEFAULT_PRE_PUSH_HOOK_TIMEOUT_MS`.
pub const DEFAULT_PRE_PUSH_HOOK_TIMEOUT_MS: u64 = 300_000;
/// `DEFAULT_SNAPSHOT_MAX_BYTES`.
pub const DEFAULT_SNAPSHOT_MAX_BYTES: usize = 64 * 1024 * 1024;
/// `DEFAULT_REVIEW_STATS_MAX_BYTES`.
pub const DEFAULT_REVIEW_STATS_MAX_BYTES: usize = 8 * 1024 * 1024;
/// The workspace summary reader's longer read limit (`createGitWorkspaceSummaryReader`).
pub const WORKSPACE_SUMMARY_READ_TIMEOUT_MS: u64 = 15_000;

/// `GitService` limits with their own defaults; applied with [`GitService::with_tuning`].
#[derive(Debug, Clone, Default)]
pub struct GitServiceTuning {
    /// Bound of the authoritative review snapshot (`snapshotMaxBytes`).
    pub snapshot_max_bytes: Option<usize>,
    /// Bound of the review's working-copy statistics (`reviewStatsMaxBytes`).
    pub review_stats_max_bytes: Option<usize>,
    /// Time limit of a mutating command (`mutationTimeoutMs`).
    pub mutation_timeout_ms: Option<u64>,
    /// Time limit of a push (`pushTimeoutMs`).
    pub push_timeout_ms: Option<u64>,
    /// Time limit of the reviewed pre-push hook (`prePushHookTimeoutMs`).
    pub pre_push_hook_timeout_ms: Option<u64>,
    /// Display-cache freshness (`cacheTtlMs`).
    pub cache_ttl_ms: Option<i64>,
}

/// `GitRepository`: the workspace folder, repository root and common directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryPaths {
    /// The canonical workspace folder.
    pub cwd: PathBuf,
    /// The repository's top level.
    pub top_level: PathBuf,
    /// The common directory shared by linked worktrees.
    pub common_dir: PathBuf,
}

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
    /// The output cap ended the command and `stdout` is the part that fit.
    pub truncated: bool,
}

/// Per-command options (`GitRunOptions`).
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
    /// A mutation: optional locks and the mutation time limit (`GitRunOptions.mutation`).
    pub mutation: bool,
    /// Runs against this index instead of the repository's (`GIT_INDEX_FILE`).
    pub git_index_file: Option<&'a str>,
    /// Sets `GIT_EDITOR=:` so a hook cannot open an editor (`nonInteractiveCommit`).
    pub non_interactive_commit: bool,
    /// Extra environment for this command only.
    pub extra_env: &'a [(String, String)],
    /// A pre-push proxy completion file: the hook budget applies until it exists.
    pub hook_completed_path: Option<&'a Path>,
    /// The hook budget; defaults to `prePushHookTimeoutMs`.
    pub hook_timeout_ms: Option<u64>,
    /// Keep the output that fit instead of failing on the cap (`allowTruncatedOutput`).
    pub allow_truncated_output: bool,
}

/// One review-statistics cache entry: file signature, additions, deletions, binary.
type ReviewStatsEntry = (String, Option<u64>, Option<u64>, bool);
/// One snapshot-digest cache entry: file signature and SHA-256 digest.
type SnapshotCacheEntry = (String, String);

/// The read-only Git service.
pub struct GitService {
    git_binary: String,
    max_buffer_bytes: usize,
    read_timeout_ms: u64,
    snapshot_max_bytes: usize,
    review_stats_max_bytes: usize,
    mutation_timeout_ms: u64,
    push_timeout_ms: u64,
    pre_push_hook_timeout_ms: u64,
    env: EnvSnapshot,
    platform: ExecPlatform,
    clock: Arc<dyn Clock>,
    resolver: Arc<GitExecutableResolver>,
    /// The shared display-read caches and flights.
    read: Arc<crate::read_cache::ReadState>,
    /// The immutable read configuration shared with read flights.
    runner: Arc<crate::read_cache::ReadRunner>,
    snapshot_file_cache: Mutex<HashMap<String, SnapshotCacheEntry>>,
    review_stats_cache: Mutex<HashMap<String, ReviewStatsEntry>>,
    /// The injectable quarantine remover (`worktreeDirectoryRemover`).
    pub(crate) worktree_directory_remover: crate::managed::WorktreeDirectoryRemover,
    /// The injectable removal-manifest finalizer (`worktreeRemovalManifestFinalizer`).
    pub(crate) worktree_manifest_finalizer: crate::managed::WorktreeManifestFinalizer,
    /// The injectable removal-manifest inspector (`worktreeRemovalManifestInspector`).
    pub(crate) worktree_manifest_inspector: crate::managed::WorktreeManifestInspector,
    /// Restore observation seams (test-only; the app installs none).
    pub(crate) managed_restore_hooks: crate::managed::ManagedRestoreHooks,
    /// Proven pure-FS admission identities, keyed by canonical workspace folder.
    pub(crate) verified_repo_identities: Mutex<HashMap<std::path::PathBuf, crate::managed::VerifiedRepoIdentityProof>>,
    /// Called after each bounded chunk the review's line inspection reads (test seam).
    pub(crate) stats_read_observer: Option<StatsReadObserver>,
    /// Filesystem seams for the review's identity and statistics reads (test seam).
    pub(crate) review_fs: ReviewFsHooks,
}

/// Sees each chunk the review's untracked-line inspection reads: the file and the bytes read.
pub type StatsReadObserver = Arc<dyn Fn(&Path, usize) + Send + Sync>;

/// Filesystem seams for the review's reads, the equivalent of the TS suite's `fs` mocks.
///
/// Production services install none: every field then uses `std::fs`. A test replaces exactly the
/// call it needs to race (a link replaced after its read, a file swapped between path resolution
/// and open, a snapshot-completion boundary).
#[derive(Clone, Default)]
pub struct ReviewFsHooks {
    /// `fs.realpath` in the review's statistics loop.
    pub canonicalize: Option<ReviewPathRead>,
    /// `fs.lstat` in the review and its snapshot.
    pub symlink_metadata: Option<ReviewMetadataRead>,
    /// `fs.readlink` in the review's snapshot.
    pub read_link: Option<ReviewPathRead>,
    /// Called once the authoritative snapshot has been captured.
    pub after_snapshot: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// One review path read (`fs.realpath` / `fs.readlink`).
pub type ReviewPathRead = Arc<dyn Fn(&Path) -> std::io::Result<std::path::PathBuf> + Send + Sync>;
/// One review metadata read (`fs.lstat`).
pub type ReviewMetadataRead = Arc<dyn Fn(&Path) -> std::io::Result<std::fs::Metadata> + Send + Sync>;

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
        let GitServiceOptions { git_binary, max_buffer_bytes, read_timeout_ms, env, platform, clock, resolver } =
            options;
        let git_binary = git_binary.unwrap_or_else(|| "git".to_owned());
        let max_buffer_bytes = max_buffer_bytes.unwrap_or(DEFAULT_MAX_BUFFER_BYTES);
        let read_timeout_ms = read_timeout_ms.unwrap_or(DEFAULT_READ_TIMEOUT_MS);
        let runner = Arc::new(crate::read_cache::ReadRunner::new(
            git_binary.clone(),
            max_buffer_bytes,
            read_timeout_ms,
            env.clone(),
            platform,
            Arc::clone(&clock),
            Arc::clone(&resolver),
        ));
        Self {
            git_binary,
            max_buffer_bytes,
            read_timeout_ms,
            snapshot_max_bytes: DEFAULT_SNAPSHOT_MAX_BYTES,
            review_stats_max_bytes: DEFAULT_REVIEW_STATS_MAX_BYTES,
            mutation_timeout_ms: DEFAULT_MUTATION_TIMEOUT_MS,
            push_timeout_ms: DEFAULT_PUSH_TIMEOUT_MS,
            pre_push_hook_timeout_ms: DEFAULT_PRE_PUSH_HOOK_TIMEOUT_MS,
            env,
            platform,
            clock,
            resolver,
            read: Arc::new(crate::read_cache::ReadState::new(crate::read_cache::DEFAULT_CACHE_TTL_MS)),
            runner,
            snapshot_file_cache: Mutex::new(HashMap::new()),
            review_stats_cache: Mutex::new(HashMap::new()),
            worktree_directory_remover: std::sync::Arc::new(crate::managed::remove_managed_worktree_directory),
            worktree_manifest_finalizer: std::sync::Arc::new(crate::managed::finalize_removal_manifest),
            worktree_manifest_inspector: std::sync::Arc::new(crate::managed::removal_manifest_present),
            managed_restore_hooks: crate::managed::ManagedRestoreHooks::default(),
            verified_repo_identities: Mutex::new(HashMap::new()),
            stats_read_observer: None,
            review_fs: ReviewFsHooks::default(),
        }
    }

    /// The launch environment snapshot (read-only).
    pub(crate) fn env_snapshot(&self) -> &EnvSnapshot {
        &self.env
    }

    /// The host family.
    pub(crate) fn exec_platform(&self) -> ExecPlatform {
        self.platform
    }

    /// Resolve the configured Git binary for `cwd`.
    pub(crate) fn resolved_git_binary(&self, cwd: &str, cancel: Option<&CancelToken>) -> Result<String, GitError> {
        let env = git_environment(&self.env, self.platform, false);
        let snapshot = EnvSnapshot::from_pairs(env.iter().map(|(key, value)| (key.clone(), value.clone())));
        match self.resolver.resolve(&self.git_binary, cwd, &snapshot, cancel) {
            Ok(binary) => Ok(binary),
            Err(ResolveError::Aborted) => Err(GitError::aborted()),
            Err(ResolveError::Unavailable) => {
                Err(GitError::new(GitErrorCode::CommandFailed, public_git_message(GIT_UNAVAILABLE, cwd, self.home())))
            }
        }
    }

    /// Replace the quarantine remover (TS `GitServiceOptions.worktreeDirectoryRemover`).
    pub fn with_worktree_directory_remover(mut self, remover: crate::managed::WorktreeDirectoryRemover) -> Self {
        self.worktree_directory_remover = remover;
        self
    }

    /// Replace the removal-manifest finalizer (TS `worktreeRemovalManifestFinalizer`).
    pub fn with_worktree_manifest_finalizer(mut self, finalizer: crate::managed::WorktreeManifestFinalizer) -> Self {
        self.worktree_manifest_finalizer = finalizer;
        self
    }

    /// Replace the removal-manifest inspector (TS `worktreeRemovalManifestInspector`).
    pub fn with_worktree_manifest_inspector(mut self, inspector: crate::managed::WorktreeManifestInspector) -> Self {
        self.worktree_manifest_inspector = inspector;
        self
    }

    /// Install restore observation seams (TS tests replace private Restore methods). Test seam;
    /// production services install none.
    pub fn with_managed_restore_hooks(mut self, hooks: crate::managed::ManagedRestoreHooks) -> Self {
        self.managed_restore_hooks = hooks;
        self
    }

    /// Apply non-default limits.
    pub fn with_tuning(mut self, tuning: GitServiceTuning) -> Self {
        if let Some(value) = tuning.snapshot_max_bytes {
            self.snapshot_max_bytes = value;
        }
        if let Some(value) = tuning.review_stats_max_bytes {
            self.review_stats_max_bytes = value;
        }
        if let Some(value) = tuning.mutation_timeout_ms {
            // `prePushHookTimeoutMs ?? pushTimeoutMs ?? 300s`: the mutation limit never applies.
            self.mutation_timeout_ms = value;
        }
        if let Some(value) = tuning.push_timeout_ms {
            self.push_timeout_ms = value;
            self.pre_push_hook_timeout_ms = value;
        }
        if let Some(value) = tuning.pre_push_hook_timeout_ms {
            self.pre_push_hook_timeout_ms = value;
        }
        if let Some(value) = tuning.cache_ttl_ms {
            self.read.set_ttl(value);
        }
        self
    }

    /// Install a command observer (tests count and gate Git spawns).
    pub fn with_command_observer(self, observer: crate::read_cache::CommandObserver) -> Self {
        self.runner.set_observer(observer);
        self
    }

    /// Install a display-read command interceptor (TS tests replace `runner.run` to make one
    /// finished command fail). Test seam; production services never install one.
    pub fn with_command_interceptor(self, interceptor: crate::read_cache::CommandInterceptor) -> Self {
        self.runner.set_interceptor(interceptor);
        self
    }

    /// Install a shared-read observer (TS tests wrap the private `sharedRead` to see which flight
    /// keys a display read joins). Test seam; production services never install one.
    pub fn with_flight_observer(self, observer: crate::read_cache::FlightObserver) -> Self {
        self.runner.set_flight_observer(observer);
        self
    }

    /// Install a line-inspection read observer (TS tests wrap `FileHandle.read`). Test seam;
    /// production services never install one.
    pub fn with_stats_read_observer(mut self, observer: StatsReadObserver) -> Self {
        self.stats_read_observer = Some(observer);
        self
    }

    /// Install the review's filesystem seams (TS tests replace `fs` methods). Test seam;
    /// production services never install one.
    pub fn with_review_fs_hooks(mut self, hooks: ReviewFsHooks) -> Self {
        self.review_fs = hooks;
        self
    }

    /// Install a repository-signature observer (TS tests wrap the private `repositorySignature`).
    /// Test seam; production services never install one.
    pub fn with_signature_observer(self, observer: crate::read_cache::SignatureObserver) -> Self {
        self.read.set_signature_observer(observer);
        self
    }

    /// Install a cache-publication observer (TS tests wrap the private `setCached`). Test seam;
    /// production services never install one.
    pub fn with_publication_observer(self, observer: crate::read_cache::PublicationObserver) -> Self {
        self.read.set_publication_observer(observer);
        self
    }

    /// `maxBufferBytes`.
    pub(crate) fn max_buffer_bytes(&self) -> usize {
        self.max_buffer_bytes
    }

    /// `snapshotMaxBytes`.
    pub(crate) fn snapshot_max_bytes(&self) -> usize {
        self.snapshot_max_bytes
    }

    /// `reviewStatsMaxBytes`.
    pub(crate) fn review_stats_max_bytes(&self) -> usize {
        self.review_stats_max_bytes
    }

    /// `pushTimeoutMs`.
    pub(crate) fn push_timeout_ms(&self) -> u64 {
        self.push_timeout_ms
    }

    /// The injected clock (id/temp-name uniqueness).
    pub(crate) fn clock(&self) -> &dyn Clock {
        &*self.clock
    }

    /// `prePushHookTimeoutMs`.
    pub(crate) fn pre_push_hook_timeout_ms(&self) -> u64 {
        self.pre_push_hook_timeout_ms
    }

    pub(crate) fn snapshot_file_cache_get(&self, key: &str) -> Option<SnapshotCacheEntry> {
        self.snapshot_file_cache.lock().unwrap_or_else(|error| error.into_inner()).get(key).cloned()
    }

    pub(crate) fn snapshot_file_cache_put(&self, key: String, signature: String, digest: String) {
        let mut cache = self.snapshot_file_cache.lock().unwrap_or_else(|error| error.into_inner());
        cache.insert(key, (signature, digest));
        if cache.len() > 4_096
            && let Some(first) = cache.keys().next().cloned()
        {
            cache.remove(&first);
        }
    }

    pub(crate) fn review_stats_cache_get(&self, key: &str) -> Option<ReviewStatsEntry> {
        self.review_stats_cache.lock().unwrap_or_else(|error| error.into_inner()).get(key).cloned()
    }

    pub(crate) fn review_stats_cache_put(
        &self,
        key: String,
        signature: String,
        additions: Option<u64>,
        deletions: Option<u64>,
        binary: bool,
    ) {
        let mut cache = self.review_stats_cache.lock().unwrap_or_else(|error| error.into_inner());
        cache.insert(key, (signature, additions, deletions, binary));
        if cache.len() > 4_096
            && let Some(first) = cache.keys().next().cloned()
        {
            cache.remove(&first);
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
        let timeout_ms = options.timeout_ms.unwrap_or(if options.mutation {
            self.mutation_timeout_ms
        } else {
            self.read_timeout_ms
        });
        let mut env = git_environment(&self.env, self.platform, options.mutation);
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
        if let Some(index_file) = options.git_index_file {
            env.insert("GIT_INDEX_FILE".to_owned(), index_file.to_owned());
        }
        if options.non_interactive_commit {
            env.insert("GIT_EDITOR".to_owned(), ":".to_owned());
        }
        for (name, value) in options.extra_env {
            env.insert(name.clone(), value.clone());
        }
        let limits = ProcessLimits {
            timeout_ms,
            max_buffer_bytes: self.max_buffer_bytes,
            hook_completed_path: options.hook_completed_path.map(Path::to_path_buf),
            hook_timeout_ms: options.hook_timeout_ms.unwrap_or(self.pre_push_hook_timeout_ms),
        };
        let outcome = run_process_detailed(&binary, args, cwd, &env, limits, options.cancel, &*self.clock);
        match outcome.end {
            ProcessEnd::Aborted => Err(GitError::aborted()),
            // `activeTimeoutMs`: the hook budget while a reviewed pre-push hook runs.
            ProcessEnd::TimedOut => Err(GitError::new(
                GitErrorCode::Timeout,
                format!("Git did not finish within {} seconds.", outcome.active_timeout_ms.div_ceil(1_000)),
            )),
            ProcessEnd::OutputLimit { stdout, stderr } => {
                if options.allow_truncated_output {
                    let stdout = String::from_utf8_lossy(&stdout).into_owned();
                    let stderr = String::from_utf8_lossy(&stderr).into_owned();
                    return Ok(GitCommandResult { stdout, stderr, exit_code: 0, truncated: true });
                }
                Err(GitError::new(GitErrorCode::OutputLimit, "Git produced more output than Aiden can safely process."))
            }
            ProcessEnd::SpawnFailed(message) => {
                Err(GitError::new(GitErrorCode::CommandFailed, public_git_message(&message, &cwd_text, self.home())))
            }
            ProcessEnd::Exited { code, stdout, stderr } => {
                let stdout = String::from_utf8_lossy(&stdout).into_owned();
                let stderr = String::from_utf8_lossy(&stderr).into_owned();
                // A signal-ended Git is always a failure here, even when its `code ?? 1` would be
                // an allowed answer: a killed `config --get` or `show-ref` proves nothing.
                if let Some(exit_code) = code
                    && (exit_code == 0 || options.allow_exit_codes.contains(&exit_code))
                {
                    return Ok(GitCommandResult { stdout, stderr, exit_code, truncated: false });
                }
                let detail = if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    let signal = outcome.signal.map(|signal| format!(" ({})", signal_name(signal))).unwrap_or_default();
                    format!("Git exited with code {}{signal}.", code.unwrap_or(1))
                };
                Err(GitError::new(GitErrorCode::CommandFailed, public_git_message(&detail, &cwd_text, self.home())))
            }
        }
    }

    /// `repository`: the canonical workspace folder, repository root and common directory.
    pub fn repository_paths(
        &self,
        cwd: &Path,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<RepositoryPaths>, GitError> {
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
        let lines: Vec<&str> = raw.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
        if lines.len() == 3 && lines[0].trim() == "true" {
            let top_level = PathBuf::from(lines[1]);
            let common_dir = Path::new(lines[2]);
            let common_dir =
                if common_dir.is_absolute() { common_dir.to_path_buf() } else { canonical.join(common_dir) };
            if cancelled(cancel) {
                return Err(GitError::aborted());
            }
            return Ok(Some(RepositoryPaths { cwd: canonical, top_level, common_dir }));
        }
        // Fallback for unusual paths containing embedded newlines.
        let inside = self.run(
            &canonical,
            &["rev-parse", "--is-inside-work-tree"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        if inside.exit_code != 0 || inside.stdout.trim() != "true" {
            return Ok(None);
        }
        let top =
            self.run(&canonical, &["rev-parse", "--show-toplevel"], &RunOptions { cancel, ..RunOptions::default() })?;
        let common =
            self.run(&canonical, &["rev-parse", "--git-common-dir"], &RunOptions { cancel, ..RunOptions::default() })?;
        let top_level = PathBuf::from(strip_one_newline(&top.stdout));
        let common_dir = PathBuf::from(strip_one_newline(&common.stdout));
        let common_dir = if common_dir.is_absolute() { common_dir } else { canonical.join(common_dir) };
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        Ok(Some(RepositoryPaths { cwd: canonical, top_level, common_dir }))
    }

    /// `coreFileMode`: whether Git records the executable bit (`true` when unset).
    pub(crate) fn core_file_mode(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, GitError> {
        let result = self.run(
            &repo.cwd,
            &["config", "--bool", "--get", "core.fileMode"],
            &RunOptions { allow_exit_codes: &[1], cancel, ..RunOptions::default() },
        )?;
        Ok(result.exit_code != 0 || result.stdout.trim() != "false")
    }

    /// `repositoryGitPath`: an absolute path inside the repository's Git directory.
    pub(crate) fn repository_git_path(
        &self,
        repo: &RepositoryPaths,
        name: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<PathBuf, GitError> {
        let result =
            self.run(&repo.cwd, &["rev-parse", "--git-path", name], &RunOptions { cancel, ..RunOptions::default() })?;
        let value = result.stdout.trim_end().to_owned();
        if value.is_empty() {
            return Err(GitError::new(GitErrorCode::CommandFailed, format!("Git did not return its {name} path.")));
        }
        let path = PathBuf::from(value);
        Ok(if path.is_absolute() { path } else { repo.cwd.join(path) })
    }

    /// `inProgressOperation`: an operation that must finish before committing or pushing.
    pub(crate) fn in_progress_operation(
        &self,
        repo: &RepositoryPaths,
        action: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        for (git_path, operation) in [
            ("MERGE_HEAD", "merge"),
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
            ("rebase-merge", "rebase"),
            ("rebase-apply", "rebase"),
        ] {
            let resolved = self.repository_git_path(repo, git_path, cancel)?;
            match std::fs::metadata(&resolved) {
                Ok(_) => return Ok(Some(format!("Finish or abort the {operation} before {action} from Aiden."))),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    return Ok(Some("Aiden could not verify whether another Git operation is in progress.".to_owned()));
                }
            }
        }
        Ok(None)
    }

    /// `commitStateBlocker`: an unfinished operation or split-index mode.
    pub(crate) fn commit_state_blocker(
        &self,
        repo: &RepositoryPaths,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, GitError> {
        if let Some(blocker) = self.in_progress_operation(repo, "committing", cancel)? {
            return Ok(Some(blocker));
        }
        let shared_index = self.run(
            &repo.cwd,
            &["rev-parse", "--shared-index-path"],
            &RunOptions { allow_exit_codes: &[128], cancel, ..RunOptions::default() },
        )?;
        if shared_index.exit_code == 0 && !shared_index.stdout.trim().is_empty() {
            return Ok(Some("Disable Git split-index mode before committing from Aiden.".to_owned()));
        }
        Ok(None)
    }

    /// `enqueueMutation`: mutations of one common directory run one at a time, and their epoch
    /// invalidates reads that crossed them.
    pub(crate) fn enqueue_mutation<T>(&self, common_dir: &Path, operation: impl FnOnce() -> T) -> T {
        self.read.enqueue_mutation(common_dir, operation)
    }

    /// `stableRead`: a read that retries when a mutation finished while it ran.
    pub(crate) fn stable_read<T>(
        &self,
        common_dir: &Path,
        cancel: Option<&CancelToken>,
        operation: impl Fn() -> Result<T, GitError>,
    ) -> Result<T, GitError> {
        self.read.stable_read(common_dir, cancel, operation)
    }

    /// `info`: the folder's repository status, `{ isRepo: false }` outside a repository.
    pub fn info(&self, cwd: &Path, cancel: Option<&CancelToken>) -> Result<GitInfo, GitError> {
        crate::read_cache::info(&self.read, &self.runner, cwd, cancel)
    }

    /// `cachedRepositoryIdentity`: the repository identity of a folder whose status was read
    /// earlier. Never runs Git and never walks the filesystem: an unread folder has none yet.
    #[must_use]
    pub fn cached_repository_identity(&self, folder: &Path) -> Option<crate::repository_identity::RepositoryIdentity> {
        self.read.cached_repository_identity(folder)
    }

    /// `invalidateWorktreeDisplayCache`: the next status read of `worktree` runs Git, for files
    /// something else changed there (a WorktreeSetup hook).
    pub fn invalidate_worktree_display_cache(&self, worktree: &Path) {
        self.read.invalidate_folder(worktree);
    }

    /// Something outside Aiden changed a repository: a display read asked for from now on is not
    /// answered from before this moment. Runs no Git and touches no file.
    pub fn note_outside_change(&self) {
        self.read.note_outside_change();
    }

    /// A raw (uncached) status read for callers already inside a mutation.
    pub(crate) fn raw_status(&self, repo: &RepositoryPaths, cancel: Option<&CancelToken>) -> Result<GitInfo, GitError> {
        let raw = self.run(
            &repo.cwd,
            &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let remotes = self.run(&repo.cwd, &["remote", "-v"], &RunOptions { cancel, ..RunOptions::default() })?;
        let remote = self.run(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(symref)%00", "refs/remotes"],
            &RunOptions { cancel, ..RunOptions::default() },
        )?;
        let parsed = parse_git_status(&raw.stdout);
        let remote_refs = parse_remote_refs(&remote.stdout);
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
        crate::read_cache::branches(&self.read, &self.runner, cwd, cancel)
    }
}
