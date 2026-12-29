//! The display-read caches (`main/services/git.ts`): one shared flight per repository and raw
//! status read, filesystem-identity validation before any cached value is reused, one-second
//! freshness, per-common-directory invalidation on mutation, and cancellation that never lets one
//! subscriber fail another.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use aiden_core::{Clock, EnvSnapshot};

use crate::cancel::CancelToken;
use crate::env::{git_command_config_environment, git_environment};
use crate::error::{GitError, GitErrorCode};
use crate::executable::{ExecPlatform, GIT_UNAVAILABLE, GitExecutableResolver, ResolveError};
use crate::managed::{RootReadIdentity, root_read_identity, signature_over_paths};
use crate::parse::{parse_git_status, parse_ref_list, parse_remote_refs};
use crate::redact::public_git_message;
use crate::repository_identity::{
    RepositoryIdentity, canonical_repository_key, primary_remote_url, repository_relative_path,
};
use crate::runner::{ProcessEnd, ProcessLimits, run_process};
use crate::service::{GitBranches, GitCommandResult, GitInfo};

/// `DEFAULT_CACHE_TTL_MS`.
pub const DEFAULT_CACHE_TTL_MS: i64 = 1_000;
const MAX_CACHE_ENTRIES: usize = 64;
/// `MAX_REPOSITORY_IDENTITIES`.
const MAX_REPOSITORY_IDENTITIES: usize = 1_000;

/// A command observer used by tests to count or gate Git spawns.
pub type CommandObserver = Arc<dyn Fn(&Path, &[String]) + Send + Sync>;
type ObserverSlot = Arc<Mutex<Option<CommandObserver>>>;
/// A display-read command interceptor (TS tests replace `runner.run`): called after the observer
/// with the finished command; `Some(error)` makes the command fail with that error instead.
pub type CommandInterceptor = Arc<dyn Fn(&Path, &[String]) -> Option<GitError> + Send + Sync>;
type InterceptorSlot = Arc<Mutex<Option<CommandInterceptor>>>;
/// A shared-read observer (TS tests wrap the private `sharedRead`): called with each flight key a
/// display read subscribes to, before it waits.
pub type FlightObserver = Arc<dyn Fn(&str) + Send + Sync>;
type FlightObserverSlot = Arc<Mutex<Option<FlightObserver>>>;
/// A repository-signature observer (TS tests wrap the private `repositorySignature`): called with
/// the routing paths before their signature is taken.
pub type SignatureObserver = Arc<dyn Fn(&[PathBuf]) + Send + Sync>;
type SignatureObserverSlot = Arc<Mutex<Option<SignatureObserver>>>;
/// A cache-publication observer (TS tests wrap the private `setCached`): called with each value a
/// display read publishes.
pub type PublicationObserver = Arc<dyn Fn(Publication<'_>) + Send + Sync>;
type PublicationObserverSlot = Arc<Mutex<Option<PublicationObserver>>>;

/// One published display-read value.
pub enum Publication<'a> {
    /// A repository status read.
    Info(&'a GitInfo),
    /// A branch read.
    Branches(&'a GitBranches),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The immutable read configuration a shared flight owns, so it never borrows a caller.
#[derive(Clone)]
pub(crate) struct ReadRunner {
    git_binary: String,
    max_buffer_bytes: usize,
    read_timeout_ms: u64,
    env: EnvSnapshot,
    platform: ExecPlatform,
    clock: Arc<dyn Clock>,
    resolver: Arc<GitExecutableResolver>,
    observer: ObserverSlot,
    interceptor: InterceptorSlot,
    flight_observer: FlightObserverSlot,
}

impl std::fmt::Debug for ReadRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadRunner").finish_non_exhaustive()
    }
}

impl ReadRunner {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        git_binary: String,
        max_buffer_bytes: usize,
        read_timeout_ms: u64,
        env: EnvSnapshot,
        platform: ExecPlatform,
        clock: Arc<dyn Clock>,
        resolver: Arc<GitExecutableResolver>,
    ) -> Self {
        Self {
            git_binary,
            max_buffer_bytes,
            read_timeout_ms,
            env,
            platform,
            clock,
            resolver,
            observer: Arc::new(Mutex::new(None)),
            interceptor: Arc::new(Mutex::new(None)),
            flight_observer: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn set_observer(&self, observer: CommandObserver) {
        *lock(&self.observer) = Some(observer);
    }

    pub(crate) fn set_interceptor(&self, interceptor: CommandInterceptor) {
        *lock(&self.interceptor) = Some(interceptor);
    }

    pub(crate) fn set_flight_observer(&self, observer: FlightObserver) {
        *lock(&self.flight_observer) = Some(observer);
    }

    fn home(&self) -> Option<&str> {
        self.env.get("HOME")
    }

    pub(crate) fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        cancel: Option<&CancelToken>,
    ) -> Result<GitCommandResult, GitError> {
        let result = self.run_allow(cwd, args, &[], cancel)?;
        if result.exit_code != 0 {
            return Err(GitError::new(GitErrorCode::CommandFailed, "Git exited unexpectedly."));
        }
        Ok(result)
    }

    fn run_allow(
        &self,
        cwd: &Path,
        args: &[&str],
        allow_exit_codes: &[i32],
        cancel: Option<&CancelToken>,
    ) -> Result<GitCommandResult, GitError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(GitError::aborted());
        }
        let cwd_text = cwd.to_string_lossy().into_owned();
        let mut env = git_environment(&self.env, self.platform, false);
        let snapshot = EnvSnapshot::from_pairs(env.iter().map(|(key, value)| (key.clone(), value.clone())));
        let binary = match self.resolver.resolve(&self.git_binary, &cwd_text, &snapshot, cancel) {
            Ok(binary) => binary,
            Err(ResolveError::Aborted) => return Err(GitError::aborted()),
            Err(ResolveError::Unavailable) => {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    public_git_message(GIT_UNAVAILABLE, &cwd_text, self.home()),
                ));
            }
        };
        env.extend(git_command_config_environment(&[])?);
        let limits = ProcessLimits {
            timeout_ms: self.read_timeout_ms,
            max_buffer_bytes: self.max_buffer_bytes,
            hook_completed_path: None,
            hook_timeout_ms: 0,
        };
        let result = match run_process(&binary, args, cwd, &env, limits, cancel, &*self.clock) {
            ProcessEnd::Aborted => return Err(GitError::aborted()),
            ProcessEnd::TimedOut => {
                return Err(GitError::new(
                    GitErrorCode::Timeout,
                    format!("Git did not finish within {} seconds.", self.read_timeout_ms.div_ceil(1_000)),
                ));
            }
            ProcessEnd::OutputLimit { .. } => {
                return Err(GitError::new(
                    GitErrorCode::OutputLimit,
                    "Git produced more output than Aiden can safely process.",
                ));
            }
            ProcessEnd::SpawnFailed(message) => {
                return Err(GitError::new(
                    GitErrorCode::CommandFailed,
                    public_git_message(&message, &cwd_text, self.home()),
                ));
            }
            ProcessEnd::Exited { code, stdout, stderr } => {
                let exit_code = code.unwrap_or(-1);
                if exit_code != 0 && !allow_exit_codes.contains(&exit_code) {
                    let detail = if !stderr.is_empty() {
                        String::from_utf8_lossy(&stderr).into_owned()
                    } else if !stdout.is_empty() {
                        String::from_utf8_lossy(&stdout).into_owned()
                    } else {
                        format!(
                            "Git exited with code {}",
                            code.map_or_else(|| "null".to_owned(), |value| value.to_string())
                        )
                    };
                    return Err(GitError::new(
                        GitErrorCode::CommandFailed,
                        public_git_message(&detail, &cwd_text, self.home()),
                    ));
                }
                GitCommandResult {
                    stdout: String::from_utf8_lossy(&stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                    exit_code,
                    truncated: false,
                }
            }
        };
        let observer = lock(&self.observer).clone();
        let interceptor = lock(&self.interceptor).clone();
        if observer.is_some() || interceptor.is_some() {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            if let Some(observer) = observer {
                observer(cwd, &args);
            }
            if let Some(error) = interceptor.and_then(|interceptor| interceptor(cwd, &args)) {
                return Err(error);
            }
        }
        Ok(result)
    }
}

/// A repository as display reads cache it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DisplayRepository {
    pub(crate) cwd: PathBuf,
    pub(crate) top_level: PathBuf,
    pub(crate) common_dir: PathBuf,
    pub(crate) read_identity: Option<RootReadIdentity>,
}

#[derive(Clone)]
struct CachedRepository {
    repository: DisplayRepository,
    expires_at: i64,
}

#[derive(Clone)]
struct CachedInfo {
    info: GitInfo,
    common_dir: PathBuf,
    identity: String,
    expires_at: i64,
}

#[derive(Clone)]
struct CachedBranches {
    branches: GitBranches,
    common_dir: PathBuf,
    identity: String,
    expires_at: i64,
}

#[derive(Clone)]
enum Shared {
    Repository(DisplayRepository),
    Info(GitInfo),
}

struct Flight {
    result: Mutex<Option<Result<Shared, GitError>>>,
    done: Condvar,
    consumers: AtomicUsize,
    cancel: CancelToken,
}

/// The process-shared read state.
pub(crate) struct ReadState {
    ttl_ms: AtomicI64,
    repositories: Mutex<HashMap<PathBuf, CachedRepository>>,
    info: Mutex<HashMap<PathBuf, CachedInfo>>,
    branches: Mutex<HashMap<PathBuf, CachedBranches>>,
    flights: Mutex<HashMap<String, Arc<Flight>>>,
    mutations: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    epochs: Mutex<HashMap<String, u64>>,
    /// How many times something other than Aiden's own Git was seen to change a repository.
    outside_changes: AtomicU64,
    /// `repositoryIdentities`: folder → (repository root, canonical key), oldest first.
    repository_identities: Mutex<VecDeque<(PathBuf, PathBuf, String)>>,
    signature_observer: SignatureObserverSlot,
    publication_observer: PublicationObserverSlot,
}

impl std::fmt::Debug for ReadState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadState").finish_non_exhaustive()
    }
}

impl Default for ReadState {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_TTL_MS)
    }
}

impl ReadState {
    pub(crate) fn new(ttl_ms: i64) -> Self {
        Self {
            ttl_ms: AtomicI64::new(ttl_ms),
            repositories: Mutex::default(),
            info: Mutex::default(),
            branches: Mutex::default(),
            flights: Mutex::default(),
            mutations: Mutex::default(),
            epochs: Mutex::default(),
            outside_changes: AtomicU64::new(0),
            repository_identities: Mutex::default(),
            signature_observer: Arc::new(Mutex::new(None)),
            publication_observer: Arc::new(Mutex::new(None)),
        }
    }

    /// `rememberRepositoryIdentity`: what `git remote -v` says the repository is, kept for `repo.cwd`.
    fn remember_repository_identity(&self, repo: &DisplayRepository, remote_verbose: &str) {
        let key = primary_remote_url(remote_verbose).and_then(|remote| canonical_repository_key(&remote));
        let mut identities = lock(&self.repository_identities);
        identities.retain(|(folder, _, _)| *folder != repo.cwd);
        let Some(key) = key else { return };
        identities.push_back((repo.cwd.clone(), repo.top_level.clone(), key));
        while identities.len() > MAX_REPOSITORY_IDENTITIES {
            identities.pop_front();
        }
    }

    pub(crate) fn cached_repository_identity(&self, folder: &Path) -> Option<RepositoryIdentity> {
        let identities = lock(&self.repository_identities);
        let (_, top_level, key) = identities.iter().find(|(known, _, _)| known == folder)?;
        let relative_path = repository_relative_path(top_level, folder)?;
        Some(RepositoryIdentity { canonical_key: key.clone(), relative_path })
    }

    pub(crate) fn set_signature_observer(&self, observer: SignatureObserver) {
        *lock(&self.signature_observer) = Some(observer);
    }

    pub(crate) fn set_publication_observer(&self, observer: PublicationObserver) {
        *lock(&self.publication_observer) = Some(observer);
    }

    /// `repositorySignature(paths)`, with the test seam in front of it.
    fn signature(&self, paths: &[PathBuf]) -> String {
        let observer = lock(&self.signature_observer).clone();
        if let Some(observer) = observer {
            observer(paths);
        }
        signature_over_paths(paths)
    }

    pub(crate) fn set_ttl(&self, ttl_ms: i64) {
        self.ttl_ms.store(ttl_ms, Ordering::SeqCst);
    }

    pub(crate) fn ttl(&self) -> i64 {
        self.ttl_ms.load(Ordering::SeqCst)
    }

    fn common_key(common_dir: &Path) -> String {
        common_dir.to_string_lossy().into_owned()
    }

    pub(crate) fn mutation_lock(&self, common_dir: &Path) -> Arc<Mutex<()>> {
        let key = Self::common_key(common_dir);
        let mut locks = lock(&self.mutations);
        Arc::clone(locks.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    pub(crate) fn bump_epoch(&self, common_dir: &Path) {
        let key = Self::common_key(common_dir);
        let mut epochs = lock(&self.epochs);
        let value = epochs.entry(key).or_insert(0);
        *value += 1;
    }

    pub(crate) fn epoch(&self, common_dir: &Path) -> u64 {
        let key = Self::common_key(common_dir);
        lock(&self.epochs).get(&key).copied().unwrap_or(0)
    }

    pub(crate) fn invalidate(&self, common_dir: &Path) {
        lock(&self.info).retain(|_, entry| entry.common_dir != common_dir);
        lock(&self.branches).retain(|_, entry| entry.common_dir != common_dir);
    }

    /// `invalidateWorktreeDisplayCache`: something other than Aiden's own Git changed the files in
    /// `folder`.
    pub(crate) fn invalidate_folder(&self, folder: &Path) {
        let real = std::fs::canonicalize(folder).ok();
        let kept = |path: &PathBuf| path != folder && Some(path) != real.as_ref();
        lock(&self.info).retain(|path, _| kept(path));
        lock(&self.branches).retain(|path, _| kept(path));
    }

    /// Something outside Aiden changed a repository (a checkout in a terminal): a read asked for from
    /// now on neither takes a value read before this moment nor joins a read that began before it.
    pub(crate) fn note_outside_change(&self) {
        self.outside_changes.fetch_add(1, Ordering::SeqCst);
    }

    /// What a value read from now on is kept and shared under. The routing identity does not change
    /// with a checkout, so the outside changes seen until now are part of it.
    fn value_identity(&self, identity: &RootReadIdentity) -> String {
        format!("{}#{}", identity.signature, self.outside_changes.load(Ordering::SeqCst))
    }

    pub(crate) fn enqueue_mutation<T>(&self, common_dir: &Path, operation: impl FnOnce() -> T) -> T {
        self.bump_epoch(common_dir);
        self.invalidate(common_dir);
        let lock = self.mutation_lock(common_dir);
        let result = {
            let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
            operation()
        };
        self.bump_epoch(common_dir);
        self.invalidate(common_dir);
        result
    }

    pub(crate) fn stable_read<T>(
        &self,
        common_dir: &Path,
        cancel: Option<&CancelToken>,
        operation: impl Fn() -> Result<T, GitError>,
    ) -> Result<T, GitError> {
        loop {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(GitError::aborted());
            }
            {
                let lock = self.mutation_lock(common_dir);
                loop {
                    if cancel.is_some_and(CancelToken::is_cancelled) {
                        return Err(GitError::aborted());
                    }
                    match lock.try_lock() {
                        Ok(guard) => {
                            drop(guard);
                            break;
                        }
                        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                            drop(poisoned.into_inner());
                            break;
                        }
                        Err(std::sync::TryLockError::WouldBlock) => {
                            crate::runner::pause(std::time::Duration::from_millis(5));
                        }
                    }
                }
            }
            let epoch = self.epoch(common_dir);
            let value = operation()?;
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(GitError::aborted());
            }
            if epoch == self.epoch(common_dir) {
                return Ok(value);
            }
            self.invalidate(common_dir);
        }
    }

    fn get_repository(&self, canonical: &Path, now: i64) -> Option<DisplayRepository> {
        let mut cache = lock(&self.repositories);
        let entry = cache.get(canonical)?.clone();
        if entry.expires_at <= now {
            cache.remove(canonical);
            return None;
        }
        if entry
            .repository
            .read_identity
            .as_ref()
            .is_some_and(|identity| self.signature(&identity.paths) != identity.signature)
        {
            cache.remove(canonical);
            return None;
        }
        Some(entry.repository)
    }

    fn set_repository(&self, now: i64, canonical: PathBuf, repository: DisplayRepository) {
        if self.ttl() <= 0 {
            return;
        }
        let mut cache = lock(&self.repositories);
        cache.insert(canonical, CachedRepository { repository, expires_at: now + self.ttl() });
        while cache.len() > MAX_CACHE_ENTRIES {
            if let Some(first) = cache.keys().next().cloned() {
                cache.remove(&first);
            }
        }
    }

    fn get_info(&self, cwd: &Path, identity: &str, now: i64) -> Option<GitInfo> {
        let mut cache = lock(&self.info);
        let entry = cache.get(cwd)?.clone();
        if entry.expires_at <= now || entry.identity != identity {
            cache.remove(cwd);
            return None;
        }
        Some(entry.info)
    }

    fn set_info(&self, now: i64, cwd: PathBuf, common_dir: PathBuf, identity: String, info: GitInfo) {
        if self.ttl() <= 0 {
            return;
        }
        let mut cache = lock(&self.info);
        let observer = lock(&self.publication_observer).clone();
        if let Some(observer) = observer {
            observer(Publication::Info(&info));
        }
        cache.insert(cwd, CachedInfo { info, common_dir, identity, expires_at: now + self.ttl() });
        while cache.len() > MAX_CACHE_ENTRIES {
            if let Some(first) = cache.keys().next().cloned() {
                cache.remove(&first);
            }
        }
    }

    fn get_branches(&self, cwd: &Path, identity: &str, now: i64) -> Option<GitBranches> {
        let mut cache = lock(&self.branches);
        let entry = cache.get(cwd)?.clone();
        if entry.expires_at <= now || entry.identity != identity {
            cache.remove(cwd);
            return None;
        }
        Some(entry.branches)
    }

    fn set_branches(&self, now: i64, cwd: PathBuf, common_dir: PathBuf, identity: String, branches: GitBranches) {
        if self.ttl() <= 0 {
            return;
        }
        let mut cache = lock(&self.branches);
        let observer = lock(&self.publication_observer).clone();
        if let Some(observer) = observer {
            observer(Publication::Branches(&branches));
        }
        cache.insert(cwd, CachedBranches { branches, common_dir, identity, expires_at: now + self.ttl() });
        while cache.len() > MAX_CACHE_ENTRIES {
            if let Some(first) = cache.keys().next().cloned() {
                cache.remove(&first);
            }
        }
    }
}

fn cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(CancelToken::is_cancelled)
}

fn flight_wait(flight: &Flight, cancel: Option<&CancelToken>) -> Result<Shared, GitError> {
    let mut result = lock(&flight.result);
    loop {
        if let Some(value) = result.as_ref() {
            let outcome = value.clone();
            drop(result);
            flight.consumers.fetch_sub(1, Ordering::SeqCst);
            return outcome;
        }
        if cancelled(cancel) {
            drop(result);
            if flight.consumers.fetch_sub(1, Ordering::SeqCst) == 1 {
                flight.cancel.cancel();
            }
            return Err(GitError::aborted());
        }
        result = match flight.done.wait_timeout(result, std::time::Duration::from_millis(10)) {
            Ok((guard, _)) => guard,
            Err(poisoned) => poisoned.into_inner().0,
        };
    }
}

/// Join or start one shared flight. The operation runs on its own thread with a private token, so
/// a departing caller never cancels another's work; the last caller to leave does.
fn shared_flight(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    key: String,
    cancel: Option<&CancelToken>,
    operation: impl FnOnce(&Arc<ReadRunner>, &CancelToken) -> Result<Shared, GitError> + Send + 'static,
) -> Result<Shared, GitError> {
    if cancelled(cancel) {
        return Err(GitError::aborted());
    }
    let flight = {
        let mut flights = lock(&state.flights);
        if let Some(existing) = flights.get(&key) {
            Arc::clone(existing)
        } else {
            let flight = Arc::new(Flight {
                result: Mutex::new(None),
                done: Condvar::new(),
                consumers: AtomicUsize::new(0),
                cancel: CancelToken::new(),
            });
            flights.insert(key.clone(), Arc::clone(&flight));
            let owned = Arc::clone(&flight);
            let flight_key = key.clone();
            let state = Arc::clone(state);
            let runner = Arc::clone(runner);
            let thread = std::thread::Builder::new().name("aiden-git-read".to_owned()).spawn(move || {
                let outcome = operation(&runner, &owned.cancel);
                *lock(&owned.result) = Some(outcome);
                // Only the owner removes its flight; a caller that left and a later caller that
                // started a new flight must never see this result.
                let mut flights = lock(&state.flights);
                if flights.get(&flight_key).is_some_and(|current| Arc::ptr_eq(current, &owned)) {
                    flights.remove(&flight_key);
                }
                owned.done.notify_all();
            });
            if thread.is_err() {
                flights.remove(&key);
                return Err(GitError::new(GitErrorCode::CommandFailed, "Aiden could not start the Git read."));
            }
            flight
        }
    };
    flight.consumers.fetch_add(1, Ordering::SeqCst);
    let flight_observer = lock(&runner.flight_observer).clone();
    if let Some(observer) = flight_observer {
        observer(&key);
    }
    let outcome = flight_wait(&flight, cancel);
    if outcome.is_err() && cancelled(cancel) && flight.consumers.load(Ordering::SeqCst) == 0 {
        let mut flights = lock(&state.flights);
        if flights.get(&key).is_some_and(|current| Arc::ptr_eq(current, &flight)) {
            flights.remove(&key);
        }
    }
    outcome
}

pub(crate) fn discover(
    runner: &ReadRunner,
    cwd: &Path,
    cancel: Option<&CancelToken>,
) -> Result<Option<DisplayRepository>, GitError> {
    if cancelled(cancel) {
        return Err(GitError::aborted());
    }
    let Ok(canonical) = std::fs::canonicalize(cwd) else { return Ok(None) };
    let probe = runner.run_allow(
        &canonical,
        &["rev-parse", "--is-inside-work-tree", "--show-toplevel", "--git-common-dir"],
        &[128],
        cancel,
    )?;
    if probe.exit_code != 0 {
        return Ok(None);
    }
    let raw = probe.stdout.trim_end_matches(['\r', '\n']);
    let lines: Vec<&str> = raw.split('\n').map(|line| line.trim_end_matches('\r')).collect();
    let (top_level, common_dir) = if lines.len() == 3 && lines[0].trim() == "true" {
        (PathBuf::from(lines[1]), PathBuf::from(lines[2]))
    } else {
        let inside = runner.run_allow(&canonical, &["rev-parse", "--is-inside-work-tree"], &[128], cancel)?;
        if inside.exit_code != 0 || inside.stdout.trim() != "true" {
            return Ok(None);
        }
        let top = runner.run(&canonical, &["rev-parse", "--show-toplevel"], cancel)?;
        let common = runner.run(&canonical, &["rev-parse", "--git-common-dir"], cancel)?;
        (
            PathBuf::from(top.stdout.trim_end_matches(['\r', '\n'])),
            PathBuf::from(common.stdout.trim_end_matches(['\r', '\n'])),
        )
    };
    let common_dir = if common_dir.is_absolute() { common_dir } else { canonical.join(common_dir) };
    let common_dir = std::fs::canonicalize(&common_dir).unwrap_or(common_dir);
    Ok(Some(DisplayRepository { cwd: canonical, top_level, common_dir, read_identity: None }))
}

fn read_repository(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    cwd: &Path,
    cancel: Option<&CancelToken>,
    share: bool,
) -> Result<Option<DisplayRepository>, GitError> {
    if !share {
        return discover(runner, cwd, cancel);
    }
    let Ok(canonical) = std::fs::canonicalize(cwd) else { return Ok(None) };
    if let Some(cached) = state.get_repository(&canonical, runner.clock.now_ms())
        && cached.read_identity.is_some()
    {
        return Ok(Some(cached));
    }
    {
        let mut cache = lock(&state.repositories);
        cache.remove(&canonical);
    }
    let runner = Arc::clone(runner);
    let target = canonical.clone();
    let state_for_flight = Arc::clone(state);
    let outcome =
        shared_flight(state, &runner, format!("repository:{}", canonical.display()), cancel, move |runner, owner| {
            let runner = Arc::clone(runner);
            let state = &state_for_flight;
            for _ in 0..3 {
                let identity = root_read_identity(&target);
                let repo = match discover(&runner, &target, Some(owner)) {
                    Ok(repo) => repo,
                    // A routing change can fail discovery as well as redirect it: retry only when
                    // the proof taken before discovery no longer holds (TS `readRepository`).
                    Err(error) => {
                        if !owner.is_cancelled()
                            && identity.as_ref().is_some_and(|value| state.signature(&value.paths) != value.signature)
                        {
                            continue;
                        }
                        return Err(error);
                    }
                };
                let current = root_read_identity(&target);
                if identity.as_ref().map(|value| &value.signature) != current.as_ref().map(|value| &value.signature) {
                    continue;
                }
                let Some(mut repo) = repo else {
                    return Ok(Shared::Repository(DisplayRepository {
                        cwd: target.clone(),
                        top_level: target.clone(),
                        common_dir: target.clone(),
                        read_identity: None,
                    }));
                };
                let eligible = identity
                    .as_ref()
                    .is_some_and(|value| repo.cwd == repo.top_level && repo.common_dir == value.common_dir);
                if eligible {
                    repo.read_identity = identity;
                }
                return Ok(Shared::Repository(repo));
            }
            Err(GitError::new(
                GitErrorCode::StaleSnapshot,
                "The repository changed during discovery. Refresh and try again.",
            ))
        })?;
    let Shared::Repository(repository) = outcome else {
        return Err(GitError::new(GitErrorCode::CommandFailed, "Aiden could not read the repository."));
    };
    if repository.read_identity.is_some() {
        state.set_repository(runner.clock.now_ms(), canonical.clone(), repository.clone());
        return Ok(Some(repository));
    }
    // Unsupported discovery is only a hint; admit an independent current tuple.
    discover(&runner, cwd, cancel)
}

fn status(
    state: &ReadState,
    runner: &ReadRunner,
    repo: &DisplayRepository,
    cancel: Option<&CancelToken>,
) -> Result<GitInfo, GitError> {
    let raw =
        runner.run(&repo.cwd, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"], cancel)?;
    let remotes = runner.run(&repo.cwd, &["remote", "-v"], cancel)?;
    state.remember_repository_identity(repo, &remotes.stdout);
    let remote_refs = runner.run(
        &repo.cwd,
        &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(symref)%00", "refs/remotes"],
        cancel,
    )?;
    let parsed = parse_git_status(&raw.stdout);
    let remote_refs = parse_remote_refs(&remote_refs.stdout);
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

fn repository_info(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    repo: &DisplayRepository,
    cancel: Option<&CancelToken>,
) -> Result<GitInfo, GitError> {
    let Some(identity) = &repo.read_identity else {
        return state.stable_read(&repo.common_dir, cancel, || status(state, runner, repo, cancel));
    };
    let cwd = repo.cwd.clone();
    let common_dir = repo.common_dir.clone();
    let signature = state.value_identity(identity);
    let runner = Arc::clone(runner);
    let state_for_flight = Arc::clone(state);
    let inner_repo = repo.clone();
    let key = format!("[\"repository-info\",\"{}\",\"{}\"]", ctx_cwd(&cwd), signature);
    let outcome = shared_flight(state, &runner, key.clone(), cancel, move |runner, owner| {
        let value = state_for_flight.stable_read(&common_dir, Some(owner), || {
            if let Some(cached) = state_for_flight.get_info(&cwd, &signature, runner.clock.now_ms()) {
                return Ok(cached);
            }
            let info = status(&state_for_flight, runner, &inner_repo, Some(owner))?;
            if owner.is_cancelled() {
                return Err(GitError::aborted());
            }
            state_for_flight.set_info(
                runner.clock.now_ms(),
                cwd.clone(),
                common_dir.clone(),
                signature.clone(),
                info.clone(),
            );
            Ok(info)
        })?;
        Ok(Shared::Info(value))
    })?;
    let Shared::Info(info) = outcome else {
        return Err(GitError::new(GitErrorCode::CommandFailed, "Aiden could not read the repository status."));
    };
    Ok(info)
}

fn ctx_cwd(cwd: &Path) -> String {
    cwd.to_string_lossy().into_owned()
}

pub(crate) fn info(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    cwd: &Path,
    cancel: Option<&CancelToken>,
) -> Result<GitInfo, GitError> {
    if cancelled(cancel) {
        return Err(GitError::aborted());
    }
    let candidate_identity = std::fs::canonicalize(cwd).ok().and_then(|canonical| root_read_identity(&canonical));
    let admit_shared = candidate_identity.is_some();
    let mut admitted = match read_repository(state, runner, cwd, cancel, admit_shared)? {
        Some(repo) => repo,
        None => {
            if cancelled(cancel) {
                return Err(GitError::aborted());
            }
            return Ok(GitInfo::not_repo());
        }
    };
    if let Some(_identity) = &admitted.read_identity
        && let Some(cached) = read_info_cached(state, runner, &admitted)
    {
        return Ok(cached);
    }
    loop {
        let outcome = read_info_once(state, runner, &admitted, cancel);
        if let Ok(value) = &outcome {
            let still_current = match (&admitted.read_identity, std::fs::canonicalize(cwd).ok()) {
                (Some(identity), Some(canonical)) => {
                    canonical == admitted.cwd && state.signature(&identity.paths) == identity.signature
                }
                // TS compares `realpath(cwd)` with the admitted root: a vanished root retries.
                (Some(_), None) => false,
                (None, _) => true,
            };
            if still_current {
                return Ok(value.clone());
            }
        } else if !cancelled(cancel) {
            let still_current = match (&admitted.read_identity, std::fs::canonicalize(cwd).ok()) {
                (Some(identity), Some(canonical)) => {
                    canonical == admitted.cwd && state.signature(&identity.paths) == identity.signature
                }
                // TS compares `realpath(cwd)` with the admitted root: a vanished root retries.
                (Some(_), None) => false,
                (None, _) => true,
            };
            if still_current {
                return outcome;
            }
        } else {
            return Err(GitError::aborted());
        }
        if let Some(identity) = &admitted.read_identity {
            state.invalidate(&identity.common_dir);
            lock(&state.repositories).remove(&admitted.cwd);
        }
        admitted = match read_repository(state, runner, cwd, cancel, true)? {
            Some(repo) => repo,
            None => return Ok(GitInfo::not_repo()),
        };
    }
}

fn read_info_cached(state: &ReadState, runner: &ReadRunner, repo: &DisplayRepository) -> Option<GitInfo> {
    let identity = repo.read_identity.as_ref()?;
    state.get_info(&repo.cwd, &state.value_identity(identity), runner.clock.now_ms())
}

fn read_info_once(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    repo: &DisplayRepository,
    cancel: Option<&CancelToken>,
) -> Result<GitInfo, GitError> {
    if repo.read_identity.is_some() {
        repository_info(state, runner, repo, cancel)
    } else {
        state.stable_read(&repo.common_dir, cancel, || status(state, runner, repo, cancel))
    }
}

pub(crate) fn branches(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    cwd: &Path,
    cancel: Option<&CancelToken>,
) -> Result<GitBranches, GitError> {
    if cancelled(cancel) {
        return Err(GitError::aborted());
    }
    let candidate_identity = std::fs::canonicalize(cwd).ok().and_then(|canonical| root_read_identity(&canonical));
    let Some(mut admitted) = read_repository(state, runner, cwd, cancel, candidate_identity.is_some())? else {
        return Ok(GitBranches::default());
    };
    // `displayRead`: a disappearing or replaced root can fail a subprocess as well as return stale
    // data, so every outcome is validated against the routing proof it was admitted under and
    // retried on a rediscovered repository when that proof changed.
    loop {
        let outcome = branches_once(state, runner, &admitted, cancel);
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let still_current = match (&admitted.read_identity, std::fs::canonicalize(cwd).ok()) {
            (Some(identity), Some(canonical)) => {
                canonical == admitted.cwd && state.signature(&identity.paths) == identity.signature
            }
            (Some(_), None) => false,
            (None, _) => true,
        };
        if still_current {
            return outcome;
        }
        if let Some(identity) = &admitted.read_identity {
            state.invalidate(&identity.common_dir);
        }
        state.invalidate(&admitted.common_dir);
        lock(&state.repositories).remove(&admitted.cwd);
        admitted = match read_repository(state, runner, cwd, cancel, true)? {
            Some(repo) => repo,
            None => return Ok(GitBranches::default()),
        };
    }
}

fn branches_once(
    state: &Arc<ReadState>,
    runner: &Arc<ReadRunner>,
    repo: &DisplayRepository,
    cancel: Option<&CancelToken>,
) -> Result<GitBranches, GitError> {
    state.stable_read(&repo.common_dir, cancel, || {
        // Taken before Git is asked: a change seen while it answers leaves the value unused.
        let identity = repo.read_identity.as_ref().map(|identity| state.value_identity(identity));
        if let Some(identity) = &identity
            && let Some(cached) = state.get_branches(&repo.cwd, identity, runner.clock.now_ms())
        {
            return Ok(cached);
        }
        // Reuse admission and share raw status; the outer read validates routing afterwards.
        let info = repository_info(state, runner, repo, cancel)?;
        let local_result = runner.run(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)%00", "refs/heads"],
            cancel,
        )?;
        let remote = runner.run(
            &repo.cwd,
            &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(symref)%00", "refs/remotes"],
            cancel,
        )?;
        let mut local = parse_ref_list(&local_result.stdout);
        if info.unborn
            && let Some(branch) = &info.branch
            && !local.contains(branch)
        {
            local.insert(0, branch.clone());
        }
        let remote_refs = parse_remote_refs(&remote.stdout);
        if cancelled(cancel) {
            return Err(GitError::aborted());
        }
        let value =
            GitBranches { current: info.branch.clone(), info, branches: local, remote_branches: remote_refs.branches };
        if let Some(identity) = identity {
            state.set_branches(
                runner.clock.now_ms(),
                repo.cwd.clone(),
                repo.common_dir.clone(),
                identity,
                value.clone(),
            );
        }
        Ok(value)
    })
}
