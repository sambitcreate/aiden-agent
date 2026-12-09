//! port-of: main/services/aiden-remote-workspace-git-cache.test.ts
//! Port of `main/services/aiden-remote-workspace-git-cache.ts`.
//!
//! Workspace Git summaries served from memory and refreshed in the background
//! (stale-while-revalidate), so a Remote workspace request never waits on Git.
//!
//! Entries are keyed by repository root, so folders in one repository share a read; a folder whose
//! root is not known yet is keyed by its own path. [`RemoteWorkspaceGitCache::peek`] answers at once
//! with whatever is cached (nothing before the first read finishes) and queues a refresh when the
//! entry is missing or stale. Refreshes run under a small concurrency limit, one per key at a time,
//! each under its own deadline. A failed or abandoned read clears that folder's summary and backs
//! the folder off, doubling the wait on each further failure; other folders of the same repository
//! keep their summary and are not backed off. A read that outlives its deadline gives up its slot,
//! but its key stays taken until the read really ends, so a folder stuck in the filesystem holds at
//! most one read and never stops other folders from being read.
//!
//! The clock, the timer and the reader are injected ([`RemoteWorkspaceGitCacheOptions`]); the
//! defaults are the system clock and a detached timer thread, and
//! [`git_service_workspace_reader`] reads through `aiden_git::GitService::workspace_summary` on a
//! worker thread. A read reports back through its [`GitReadCompletion`]; dropping the completion
//! without finishing it counts as a failed read (a rejected promise in the TS).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_git::{CancelToken, GitInfo, GitService, WorkspaceSummary};

/// `AIDEN_REMOTE_WORKSPACE_GIT_FRESH_MS`: how long a summary is served before a background refresh.
pub const REMOTE_WORKSPACE_GIT_FRESH_MS: i64 = 30_000;
/// `AIDEN_REMOTE_WORKSPACE_GIT_READ_TIMEOUT_MS`: how long one background read may take.
pub const REMOTE_WORKSPACE_GIT_READ_TIMEOUT_MS: i64 = 15_000;
/// `AIDEN_REMOTE_WORKSPACE_GIT_CONCURRENCY`: how many background reads may run at once.
pub const REMOTE_WORKSPACE_GIT_CONCURRENCY: usize = 3;
/// `AIDEN_REMOTE_WORKSPACE_GIT_BACKOFF_MAX_MS`: the longest back-off.
pub const REMOTE_WORKSPACE_GIT_BACKOFF_MAX_MS: i64 = 30 * 60_000;
/// How many repositories and folders are remembered by default.
pub const REMOTE_WORKSPACE_GIT_MAX_ENTRIES: usize = 1_024;
/// `AIDEN_REMOTE_WORKSPACE_GIT_MAX_ABANDONED`: reads past their deadline that may give up their slot.
pub const REMOTE_WORKSPACE_GIT_MAX_ABANDONED: usize = 8;

const BRANCH_MAX_CODE_POINTS: usize = 255;

/// `AidenRemoteWorkspaceGitSummary`: no paths, remotes or refs beyond the branch name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWorkspaceGitSummary {
    /// Whether the folder is a repository.
    pub is_repo: bool,
    /// The branch name; absent for a detached HEAD.
    pub branch: Option<String>,
    /// Uncommitted entries.
    pub uncommitted: Option<u64>,
}

/// The status fields the projection reads (the TS `GitInfo`, whose fields are optional).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWorkspaceGitInfo {
    /// Whether the folder is inside a work tree.
    pub is_repo: bool,
    /// The branch.
    pub branch: Option<String>,
    /// HEAD is detached.
    pub detached: bool,
    /// Uncommitted entries.
    pub uncommitted: Option<u64>,
}

impl From<&GitInfo> for RemoteWorkspaceGitInfo {
    fn from(info: &GitInfo) -> Self {
        Self {
            is_repo: info.is_repo,
            branch: info.branch.clone(),
            detached: info.detached,
            uncommitted: info.is_repo.then_some(info.uncommitted),
        }
    }
}

/// `AidenRemoteWorkspaceGitRead`: the folder's repository root (the folder itself outside a
/// repository) and its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWorkspaceGitRead {
    /// The repository root.
    pub root: String,
    /// The status.
    pub info: RemoteWorkspaceGitInfo,
}

impl From<WorkspaceSummary> for RemoteWorkspaceGitRead {
    fn from(summary: WorkspaceSummary) -> Self {
        Self { info: RemoteWorkspaceGitInfo::from(&summary.info), root: summary.root }
    }
}

/// `projectAidenRemoteWorkspaceGit(info)`: whether the folder is a repository, its branch name and
/// its count of uncommitted entries. A detached HEAD has no branch, and a long branch name is cut
/// on a code-point boundary.
pub fn project_remote_workspace_git(info: &RemoteWorkspaceGitInfo) -> RemoteWorkspaceGitSummary {
    if !info.is_repo {
        return RemoteWorkspaceGitSummary { is_repo: false, branch: None, uncommitted: None };
    }
    let branch = info
        .branch
        .as_deref()
        .filter(|branch| {
            !info.detached && !branch.is_empty() && !branch.chars().any(|ch| (ch as u32) <= 0x1f || ch as u32 == 0x7f)
        })
        .map(|branch| branch.chars().take(BRANCH_MAX_CODE_POINTS).collect::<String>());
    // `Number.isSafeInteger`.
    let uncommitted = info.uncommitted.filter(|count| *count < 1u64 << 53);
    RemoteWorkspaceGitSummary { is_repo: true, branch, uncommitted }
}

/// `now()` in epoch milliseconds.
pub type GitCacheNow = Arc<dyn Fn() -> i64 + Send + Sync>;
/// Cancels a scheduled run.
pub type GitCacheCancel = Box<dyn FnOnce() + Send>;
/// `schedule(ms, run)`: runs `run` after `ms`, returning a cancel function. It must not call `run`
/// before returning.
pub type GitCacheSchedule = Arc<dyn Fn(i64, Box<dyn FnOnce() + Send>) -> GitCacheCancel + Send + Sync>;
/// `read(folderPath, signal)`: starts one read and reports it through the completion.
pub type GitCacheRead = Arc<dyn Fn(&str, CancelToken, GitReadCompletion) + Send + Sync>;

/// `AidenRemoteWorkspaceGitCacheOptions`.
#[derive(Clone)]
pub struct RemoteWorkspaceGitCacheOptions {
    /// Reads one folder. Anything but a clean answer should finish with `Err`; a failure leaves
    /// the folder without a summary.
    pub read: GitCacheRead,
    /// Defaults to the system clock.
    pub now: Option<GitCacheNow>,
    /// Defaults to a detached timer thread.
    pub schedule: Option<GitCacheSchedule>,
    /// How long a summary is served before a background refresh.
    pub fresh_ms: Option<i64>,
    /// How long one background read may take before it is abandoned and counted as a failure.
    pub read_timeout_ms: Option<i64>,
    /// How many background reads may run at once.
    pub concurrency: Option<usize>,
    /// The longest wait before a folder that keeps failing is read again.
    pub backoff_max_ms: Option<i64>,
    /// How many repositories and folders are remembered.
    pub max_entries: Option<usize>,
    /// How many reads past their deadline may give up their slot while they are still running.
    pub max_abandoned: Option<usize>,
}

impl RemoteWorkspaceGitCacheOptions {
    /// Options with every default and this reader.
    pub fn new(read: GitCacheRead) -> Self {
        Self {
            read,
            now: None,
            schedule: None,
            fresh_ms: None,
            read_timeout_ms: None,
            concurrency: None,
            backoff_max_ms: None,
            max_entries: None,
            max_abandoned: None,
        }
    }
}

impl std::fmt::Debug for RemoteWorkspaceGitCacheOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteWorkspaceGitCacheOptions")
            .field("fresh_ms", &self.fresh_ms)
            .field("read_timeout_ms", &self.read_timeout_ms)
            .field("concurrency", &self.concurrency)
            .finish_non_exhaustive()
    }
}

/// The default clock: `aiden_core::SystemClock`.
fn system_now() -> GitCacheNow {
    let clock = aiden_core::SystemClock::new();
    Arc::new(move || aiden_core::Clock::now_ms(&clock))
}

/// The default timer: a detached thread that runs `run` after `ms` unless cancelled first; a
/// cancel wakes the thread at once, so a cancelled deadline leaves nothing waiting.
pub fn thread_schedule() -> GitCacheSchedule {
    Arc::new(|ms, run| {
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        let delay = std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0));
        std::thread::spawn(move || {
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = cancelled.recv_timeout(delay) {
                run();
            }
        });
        Box::new(move || {
            // An `Err` means the timer thread already ran or gave up: nothing left to cancel.
            if cancel.send(()).is_err() {}
        })
    })
}

/// `gitWorkspaceSummary` as the cache's reader: each read runs
/// [`GitService::workspace_summary`] on its own thread, cancelled through the read's signal.
pub fn git_service_workspace_reader(git: Arc<GitService>) -> GitCacheRead {
    Arc::new(move |folder, signal, completion| {
        let git = Arc::clone(&git);
        let folder = folder.to_owned();
        std::thread::spawn(move || {
            let read = git.workspace_summary(Path::new(&folder), Some(&signal));
            completion.finish(read.map(RemoteWorkspaceGitRead::from).map_err(|error| error.message));
        });
    })
}

/// How one read reports back. Dropping it unfinished counts as a failed read.
pub struct GitReadCompletion {
    shared: Weak<Shared>,
    id: u64,
    finished: bool,
}

impl std::fmt::Debug for GitReadCompletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitReadCompletion").field("id", &self.id).finish()
    }
}

impl GitReadCompletion {
    /// The read settled: `Ok` with its answer or `Err` with why it failed.
    pub fn finish(mut self, result: Result<RemoteWorkspaceGitRead, String>) {
        self.finished = true;
        if let Some(shared) = self.shared.upgrade() {
            Shared::settle(&shared, self.id, result.ok());
        }
    }
}

impl Drop for GitReadCompletion {
    fn drop(&mut self) {
        if !self.finished
            && let Some(shared) = self.shared.upgrade()
        {
            Shared::settle(&shared, self.id, None);
        }
    }
}

/// A `Map` that remembers insertion order, so the oldest key is dropped first.
struct OrderedMap<V> {
    values: HashMap<String, (u64, V)>,
    order: BTreeMap<u64, String>,
    next: u64,
}

impl<V> OrderedMap<V> {
    fn new() -> Self {
        Self { values: HashMap::new(), order: BTreeMap::new(), next: 0 }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.values.get(key).map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.values.get_mut(key).map(|(_, value)| value)
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let (seq, value) = self.values.remove(key)?;
        self.order.remove(&seq);
        Some(value)
    }

    /// `remember(map, key, value)`: re-inserts `key` as newest and drops the oldest past `max`.
    fn remember(&mut self, key: &str, value: V, max: usize) {
        self.remove(key);
        self.next += 1;
        self.values.insert(key.to_owned(), (self.next, value));
        self.order.insert(self.next, key.to_owned());
        while self.values.len() > max {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            self.values.remove(&oldest);
        }
    }
}

struct Entry {
    summary: Option<RemoteWorkspaceGitSummary>,
    /// `i64::MIN` marks an entry stale (`-Infinity`).
    read_at: i64,
    /// The folder the entry was last read through.
    folder: String,
}

/// A folder whose last read failed: it shows no summary and is not read again before `retry_at`.
struct Failure {
    failures: u32,
    retry_at: i64,
}

#[derive(Clone)]
struct Job {
    key: String,
    folder: String,
}

struct Running {
    job: Job,
    signal: CancelToken,
    recorded: bool,
    slot_held: bool,
    abandoned: bool,
    cancel_deadline: Option<GitCacheCancel>,
}

struct State {
    roots: OrderedMap<String>,
    entries: OrderedMap<Entry>,
    failures: OrderedMap<Failure>,
    queue: VecDeque<Job>,
    queued: HashSet<String>,
    in_flight: HashSet<String>,
    /// Folders with a read still running, past its deadline or not.
    in_flight_folders: HashSet<String>,
    active: usize,
    /// Reads past their deadline that gave up their slot and haven't ended yet.
    abandoned: usize,
    running: HashMap<u64, Running>,
    next_id: u64,
}

struct Shared {
    read: GitCacheRead,
    now: GitCacheNow,
    schedule: GitCacheSchedule,
    fresh_ms: i64,
    read_timeout_ms: i64,
    concurrency: usize,
    backoff_max_ms: i64,
    max_entries: usize,
    max_abandoned: usize,
    state: Mutex<State>,
}

/// Work to do once the state lock is released: start reads and cancel deadlines.
#[derive(Default)]
struct Effects {
    start: Vec<(u64, String, CancelToken)>,
    cancel: Vec<GitCacheCancel>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn enqueue(&self, state: &mut State, job: Job, effects: &mut Effects) {
        if state.queued.contains(&job.key)
            || state.in_flight.contains(&job.key)
            || state.in_flight_folders.contains(&job.folder)
        {
            return;
        }
        state.queued.insert(job.key.clone());
        state.queue.push_back(job);
        self.pump(state, effects);
    }

    fn pump(&self, state: &mut State, effects: &mut Effects) {
        while state.active < self.concurrency {
            let Some(job) = state.queue.pop_front() else { break };
            state.queued.remove(&job.key);
            state.in_flight.insert(job.key.clone());
            state.in_flight_folders.insert(job.folder.clone());
            state.active += 1;
            state.next_id += 1;
            let id = state.next_id;
            let signal = CancelToken::new();
            effects.start.push((id, job.folder.clone(), signal.clone()));
            state.running.insert(
                id,
                Running { job, signal, recorded: false, slot_held: true, abandoned: false, cancel_deadline: None },
            );
        }
    }

    /// Runs the effects outside the lock: each started read gets its deadline, then its reader.
    fn apply(self: &Arc<Self>, effects: Effects) {
        for cancel in effects.cancel {
            cancel();
        }
        for (id, folder, signal) in effects.start {
            let weak = Arc::downgrade(self);
            let cancel = (self.schedule)(
                self.read_timeout_ms,
                Box::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        Shared::deadline(&shared, id);
                    }
                }),
            );
            {
                let mut state = self.lock();
                match state.running.get_mut(&id) {
                    Some(running) if !running.recorded => running.cancel_deadline = Some(cancel),
                    _ => {
                        drop(state);
                        cancel();
                    }
                }
            }
            let completion = GitReadCompletion { shared: Arc::downgrade(self), id, finished: false };
            (self.read)(&folder, signal, completion);
        }
    }

    fn record(&self, state: &mut State, id: u64, read: Option<RemoteWorkspaceGitRead>, effects: &mut Effects) {
        let Some(running) = state.running.get_mut(&id) else { return };
        if running.recorded {
            return;
        }
        running.recorded = true;
        if let Some(cancel) = running.cancel_deadline.take() {
            effects.cancel.push(cancel);
        }
        let job = running.job.clone();
        match read {
            Some(read) => self.record_read(state, &job, read),
            None => self.record_failure(state, &job),
        }
    }

    fn release_slot(&self, state: &mut State, id: u64, effects: &mut Effects) {
        let Some(running) = state.running.get_mut(&id) else { return };
        if !running.slot_held {
            return;
        }
        running.slot_held = false;
        state.active -= 1;
        self.pump(state, effects);
    }

    fn deadline(self: &Arc<Self>, id: u64) {
        let mut effects = Effects::default();
        {
            let mut state = self.lock();
            let Some(running) = state.running.get(&id) else { return };
            running.signal.cancel();
            self.record(&mut state, id, None, &mut effects);
            // A read stuck in an uncancellable filesystem call may never settle. It gives up its
            // slot so other folders keep being read, but its key stays taken, so the folder never
            // has a second read. At most `max_abandoned` do so at once; past that a stuck read
            // keeps its slot.
            let slot_held = state.running.get(&id).is_some_and(|running| running.slot_held);
            if slot_held && state.abandoned < self.max_abandoned {
                state.abandoned += 1;
                if let Some(running) = state.running.get_mut(&id) {
                    running.abandoned = true;
                }
                self.release_slot(&mut state, id, &mut effects);
            }
        }
        self.apply(effects);
    }

    fn settle(self: &Arc<Self>, id: u64, read: Option<RemoteWorkspaceGitRead>) {
        let mut effects = Effects::default();
        {
            let mut state = self.lock();
            if !state.running.contains_key(&id) {
                return;
            }
            self.record(&mut state, id, read, &mut effects);
            // The key stays taken until the read itself settles, even past its deadline, so reads
            // stuck in the filesystem cannot pile up for one folder.
            let Some(running) = state.running.get(&id) else { return };
            let (key, folder, abandoned, slot_held) =
                (running.job.key.clone(), running.job.folder.clone(), running.abandoned, running.slot_held);
            state.in_flight.remove(&key);
            state.in_flight_folders.remove(&folder);
            if abandoned {
                state.abandoned -= 1;
            }
            if slot_held {
                self.release_slot(&mut state, id, &mut effects);
            } else {
                self.pump(&mut state, &mut effects);
            }
            state.running.remove(&id);
        }
        self.apply(effects);
    }

    fn record_read(&self, state: &mut State, job: &Job, read: RemoteWorkspaceGitRead) {
        let root = read.root.clone();
        state.roots.remember(&job.folder, root.clone(), self.max_entries);
        if job.key != root && job.key == job.folder {
            state.entries.remove(&job.key);
        }
        state.failures.remove(&job.folder);
        state.entries.remember(
            &root,
            Entry {
                summary: Some(project_remote_workspace_git(&read.info)),
                read_at: (self.now)(),
                folder: job.folder.clone(),
            },
            self.max_entries,
        );
    }

    fn record_failure(&self, state: &mut State, job: &Job) {
        let now = (self.now)();
        // Forget which repository the folder was in: it may have moved or gone.
        state.roots.remove(&job.folder);
        // The failure is the folder's own, kept apart from the repository's shared entry. A shared
        // entry read through this folder is marked stale rather than overwritten, so another
        // folder of that repository keeps its summary and reads it afresh.
        if let Some(shared) = state.entries.get_mut(&job.key)
            && shared.folder == job.folder
        {
            shared.read_at = i64::MIN;
        }
        let failures = state.failures.get(&job.folder).map_or(0, |failure| failure.failures) + 1;
        let backoff = if failures >= 62 {
            self.backoff_max_ms
        } else {
            self.backoff_max_ms.min(self.fresh_ms.saturating_mul(1i64 << failures))
        };
        state.failures.remember(
            &job.folder,
            Failure { failures, retry_at: now.saturating_add(backoff) },
            self.max_entries,
        );
    }
}

/// `AidenRemoteWorkspaceGitCache`. Clones share one cache.
#[derive(Clone)]
pub struct RemoteWorkspaceGitCache {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for RemoteWorkspaceGitCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteWorkspaceGitCache").finish_non_exhaustive()
    }
}

impl RemoteWorkspaceGitCache {
    /// `new AidenRemoteWorkspaceGitCache(options)`.
    pub fn new(options: RemoteWorkspaceGitCacheOptions) -> Self {
        let shared = Shared {
            read: options.read,
            now: options.now.unwrap_or_else(system_now),
            schedule: options.schedule.unwrap_or_else(thread_schedule),
            fresh_ms: options.fresh_ms.unwrap_or(REMOTE_WORKSPACE_GIT_FRESH_MS),
            read_timeout_ms: options.read_timeout_ms.unwrap_or(REMOTE_WORKSPACE_GIT_READ_TIMEOUT_MS),
            concurrency: options.concurrency.unwrap_or(REMOTE_WORKSPACE_GIT_CONCURRENCY).max(1),
            backoff_max_ms: options.backoff_max_ms.unwrap_or(REMOTE_WORKSPACE_GIT_BACKOFF_MAX_MS),
            max_entries: options.max_entries.unwrap_or(REMOTE_WORKSPACE_GIT_MAX_ENTRIES).max(1),
            max_abandoned: options.max_abandoned.unwrap_or(REMOTE_WORKSPACE_GIT_MAX_ABANDONED),
            state: Mutex::new(State {
                roots: OrderedMap::new(),
                entries: OrderedMap::new(),
                failures: OrderedMap::new(),
                queue: VecDeque::new(),
                queued: HashSet::new(),
                in_flight: HashSet::new(),
                in_flight_folders: HashSet::new(),
                active: 0,
                abandoned: 0,
                running: HashMap::new(),
                next_id: 0,
            }),
        };
        Self { shared: Arc::new(shared) }
    }

    /// A cache reading through `git` ([`git_service_workspace_reader`]) with every default.
    pub fn with_git_service(git: Arc<GitService>) -> Self {
        Self::new(RemoteWorkspaceGitCacheOptions::new(git_service_workspace_reader(git)))
    }

    /// `peek(folderPath)`: the cached summary for a folder, stale or not; queues a background
    /// refresh when one is due. Never waits on Git.
    pub fn peek(&self, folder_path: &str) -> Option<RemoteWorkspaceGitSummary> {
        let shared = &self.shared;
        let mut effects = Effects::default();
        let summary = {
            let mut state = shared.lock();
            let key = state.roots.get(folder_path).cloned().unwrap_or_else(|| folder_path.to_owned());
            let now = (shared.now)();
            let job = Job { key: key.clone(), folder: folder_path.to_owned() };
            if let Some(failure) = state.failures.get(folder_path) {
                // The folder shows nothing until a read through it succeeds again.
                if now >= failure.retry_at {
                    shared.enqueue(&mut state, job, &mut effects);
                }
                None
            } else {
                let entry = state.entries.get(&key);
                let summary = entry.and_then(|entry| entry.summary.clone());
                if entry.is_none_or(|entry| now.saturating_sub(entry.read_at) >= shared.fresh_ms) {
                    shared.enqueue(&mut state, job, &mut effects);
                }
                summary
            }
        };
        shared.apply(effects);
        summary
    }
}
