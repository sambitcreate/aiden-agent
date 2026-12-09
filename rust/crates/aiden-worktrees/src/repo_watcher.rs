//! Git repository watcher (`main/services/git-repo-watcher.ts`).
//!
//! Pushes repository-state invalidations to the renderer so Git display reads do not need fast
//! polling. Only Git metadata is observed (HEAD, index, refs, packed-refs), never the working tree,
//! and a workspace is watched only after a display read asked for it and until it goes unread for
//! the idle window.
//!
//! The TS module owns `fs.watch` handles. Here the watcher owns the state machine; a host attaches
//! watchers through a [`WatchSource`] and feeds their events with [`GitRepoWatcher::deliver_event`]
//! (one workspace) or [`GitRepoWatcher::deliver_polled`] (routed by directory), and flushes the
//! debounce timers and the idle sweep from its poll loop with [`GitRepoWatcher::tick`].
//! [`PollingWatchSource`] is a dependency-free native source: it snapshots each watched directory
//! (inode, size, modification time) and reports the entries that changed, which is what
//! `fs.watch` reports for the same directories.
//!
//! Two clocks, as in TS: `now` (`options.now`) stamps display reads for the idle window, while the
//! debounce and sweep timers (`setTimeout`/`setInterval`) run on the timer clock, a monotonic
//! clock unless a test injects one with [`GitRepoWatcher::with_timer_clock`].

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

/// Where a checkout's Git metadata lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWatchTargets {
    /// Per-worktree administrative directory (HEAD, index).
    pub git_dir: PathBuf,
    /// Shared directory (refs, packed-refs); equals `git_dir` outside linked worktrees.
    pub common_dir: PathBuf,
}

const ADMIN_FILES: [&str; 8] =
    ["HEAD", "index", "packed-refs", "ORIG_HEAD", "MERGE_HEAD", "FETCH_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];
const SHARED_FILES: [&str; 1] = ["packed-refs"];

fn read_git_dir_pointer(dot_git: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dot_git).ok()?;
    let target = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:").map(str::trim).filter(|target| !target.is_empty()))?;
    // `path.resolve(path.dirname(dotGit), target)`: absolute targets are normalized too.
    Some(normalize(&dot_git.parent().unwrap_or(Path::new("")).join(target)))
}

fn normalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut result = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// `resolveGitWatchTargets(folderPath)`: Git discovery's `.git`-file/`commondir` handling.
pub fn resolve_git_watch_targets(folder_path: &Path) -> Option<GitWatchTargets> {
    let mut dir = normalize(folder_path);
    loop {
        let dot_git = dir.join(".git");
        let git_dir = match std::fs::metadata(&dot_git) {
            Ok(metadata) if metadata.is_dir() => Some(dot_git),
            Ok(metadata) if metadata.is_file() => read_git_dir_pointer(&dot_git),
            _ => None,
        };
        if let Some(git_dir) = git_dir {
            let common = std::fs::read_to_string(git_dir.join("commondir"))
                .map(|text| text.trim().to_owned())
                .ok()
                .filter(|text| !text.is_empty());
            let common_dir = common.map_or_else(|| git_dir.clone(), |common| normalize(&git_dir.join(common)));
            return Some(GitWatchTargets { git_dir, common_dir });
        }
        let parent = dir.parent()?.to_path_buf();
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

/// Which files of a watched directory start a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchFilter {
    /// Only these file names.
    Only(BTreeSet<String>),
    /// Any entry (branch refs).
    Any,
}

/// A watcher handle (the host's real watcher thread; a fake in tests).
pub trait WatchHandle {
    /// Stop watching.
    fn close(&mut self);
}

/// A source of filesystem events, one per watched directory.
pub trait WatchSource {
    /// The handle type.
    type Handle: WatchHandle;

    /// Start watching `target`; `recursive` is a hint (directories under refs).
    fn watch(&mut self, target: &Path, recursive: bool) -> Option<Self::Handle>;
}

/// Which events count for a watched directory.
#[derive(Debug, Clone)]
struct Watched {
    directory: PathBuf,
    filter: WatchFilter,
    recursive: bool,
    /// The source attached a watcher (TS: `watch()` did not throw).
    established: bool,
}

struct Entry {
    folder_path: PathBuf,
    last_read: i64,
    watched: Vec<Watched>,
    handles: Vec<Box<dyn WatchHandle>>,
    /// When the debounce timer fires (timer clock).
    pending_since: Option<i64>,
    closed: bool,
}

/// Target discovery (`options.resolveTargets`).
type ResolveTargets = Box<dyn Fn(&Path) -> Option<GitWatchTargets>>;

/// Notification callback: `(workspaceId, generation)`.
pub type Notify = Box<dyn FnMut(&str, u64)>;

/// `GitRepoWatcher`.
pub struct GitRepoWatcher {
    entries: BTreeMap<String, Entry>,
    generations: BTreeMap<String, u64>,
    debounce_ms: i64,
    idle_ms: i64,
    now: Box<dyn Fn() -> i64>,
    timer_now: Box<dyn Fn() -> i64>,
    notify: Notify,
    resolve_targets: ResolveTargets,
    /// Debounce timers of entries a watcher error closed (`schedule(…, force)`), by workspace.
    forced: BTreeMap<String, i64>,
    /// When the idle sweep next runs (timer clock); `None` while no sweep is scheduled.
    sweep_due: Option<i64>,
}

impl std::fmt::Debug for GitRepoWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitRepoWatcher").field("entries", &self.entries.len()).finish_non_exhaustive()
    }
}

impl GitRepoWatcher {
    /// A watcher with TS defaults (250 ms debounce, ten idle minutes).
    pub fn new(notify: Notify) -> Self {
        Self {
            entries: BTreeMap::new(),
            generations: BTreeMap::new(),
            debounce_ms: 250,
            idle_ms: 10 * 60_000,
            now: Box::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
            timer_now: {
                let clock = aiden_core::SystemClock::new();
                Box::new(move || i64::try_from(aiden_core::Clock::monotonic(&clock).as_millis()).unwrap_or(i64::MAX))
            },
            notify,
            resolve_targets: Box::new(resolve_git_watch_targets),
            forced: BTreeMap::new(),
            sweep_due: None,
        }
    }

    /// Override the timer clock the debounce and sweep timers run on (tests' mocked `setTimeout`).
    pub fn with_timer_clock(mut self, now: impl Fn() -> i64 + 'static) -> Self {
        self.timer_now = Box::new(now);
        self
    }

    fn sweep_interval(&self) -> i64 {
        (self.idle_ms / 2).max(1_000)
    }

    /// `ensureSweep()`.
    fn ensure_sweep(&mut self) {
        if self.sweep_due.is_none() {
            self.sweep_due = Some((self.timer_now)() + self.sweep_interval());
        }
    }

    /// Override the debounce window.
    pub fn with_debounce_ms(mut self, debounce_ms: i64) -> Self {
        self.debounce_ms = debounce_ms;
        self
    }

    /// Override the idle window.
    pub fn with_idle_ms(mut self, idle_ms: i64) -> Self {
        self.idle_ms = idle_ms;
        self
    }

    /// Override the display-read clock (`options.now`), used for the idle window.
    pub fn with_now(mut self, now: impl Fn() -> i64 + 'static) -> Self {
        self.now = Box::new(now);
        self
    }

    /// Override target discovery (tests, remote hosts).
    pub fn with_resolve_targets(mut self, resolve: impl Fn(&Path) -> Option<GitWatchTargets> + 'static) -> Self {
        self.resolve_targets = Box::new(resolve);
        self
    }

    /// Registers a display read; starts watching the workspace's repository if needed.
    ///
    /// `start` attaches the host's real watchers; its handles are closed with the entry.
    pub fn observe_with<S: WatchSource>(&mut self, workspace_id: &str, folder_path: &Path, source: &mut S)
    where
        S::Handle: 'static,
    {
        if let Some(existing) = self.entries.get_mut(workspace_id)
            && existing.folder_path == folder_path
        {
            existing.last_read = (self.now)();
            return;
        }
        self.close(workspace_id);
        let mut entry = Entry {
            folder_path: folder_path.to_path_buf(),
            last_read: (self.now)(),
            watched: Vec::new(),
            handles: Vec::new(),
            pending_since: None,
            closed: false,
        };
        self.ensure_sweep();
        let targets = (self.resolve_targets)(folder_path);
        if let Some(targets) = targets {
            let mut watched = Vec::new();
            let mut handles: Vec<Box<dyn WatchHandle>> = Vec::new();
            let mut add = |directory: PathBuf, filter: WatchFilter, recursive: bool| -> bool {
                let handle = source.watch(&directory, recursive);
                let established = handle.is_some();
                if let Some(handle) = handle {
                    handles.push(Box::new(handle));
                }
                // Hosts without recursive watching fall back to refs/heads; the failed refs
                // watch is not recorded.
                if established || !recursive {
                    watched.push(Watched { directory, filter, recursive, established });
                }
                established
            };
            add(
                targets.git_dir.clone(),
                WatchFilter::Only(ADMIN_FILES.iter().map(|name| (*name).to_owned()).collect()),
                false,
            );
            if targets.common_dir != targets.git_dir {
                add(
                    targets.common_dir.clone(),
                    WatchFilter::Only(SHARED_FILES.iter().map(|name| (*name).to_owned()).collect()),
                    false,
                );
            }
            let refs = targets.common_dir.join("refs");
            if !add(refs.clone(), WatchFilter::Any, true) {
                // Hosts without recursive watching still see local branch updates.
                add(refs.join("heads"), WatchFilter::Any, false);
            }
            entry.watched = watched;
            entry.handles = handles;
        }
        self.entries.insert(workspace_id.to_owned(), entry);
    }

    /// Registers a display read without attaching watchers: the host watches the targets itself
    /// and feeds their events with [`Self::deliver_event`], so every target counts as watched.
    pub fn observe(&mut self, workspace_id: &str, folder_path: &Path) {
        struct HostSource;
        impl WatchSource for HostSource {
            type Handle = NoHandle;
            fn watch(&mut self, _target: &Path, _recursive: bool) -> Option<Self::Handle> {
                Some(NoHandle)
            }
        }
        self.observe_with(workspace_id, folder_path, &mut HostSource);
    }

    /// The watched filters for a workspace (tests assert admin vs recursive refs).
    pub fn watched_filters(&self, workspace_id: &str) -> Vec<(WatchFilter, bool)> {
        self.entries
            .get(workspace_id)
            .map(|entry| entry.watched.iter().map(|watched| (watched.filter.clone(), watched.recursive)).collect())
            .unwrap_or_default()
    }

    /// A filesystem event for `workspace_id`; `directory` is the watched directory the event came
    /// from, `filename` the reported name (`None` when the platform omitted it).
    ///
    /// Unrelated names and ignored lockfiles are dropped; a relevant event starts (or restarts) the
    /// quiet period.
    pub fn deliver_event(&mut self, workspace_id: &str, directory: &Path, filename: Option<&str>) {
        let now = (self.timer_now)();
        let Some(entry) = self.entries.get_mut(workspace_id) else {
            return;
        };
        if entry.closed {
            return;
        }
        let name = filename.map(|filename| {
            Path::new(filename)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| filename.to_owned())
        });
        let relevant = entry.watched.iter().any(|watched| {
            if !watched.established || watched.directory != directory {
                return false;
            }
            if watched.recursive && name.is_some() {
                // A refs watch reports the last path component; any ref name counts.
                return true;
            }
            match (&watched.filter, &name) {
                (WatchFilter::Any, _) => true,
                (WatchFilter::Only(names), Some(name)) => names.contains(name),
                (WatchFilter::Only(_), None) => true,
            }
        });
        if !relevant {
            return;
        }
        entry.pending_since = Some(now);
    }

    /// A watcher error (a deleted or replaced Git dir): drop the entry so the next read re-resolves,
    /// and still notify once the quiet period passes (`schedule(…, force)`).
    pub fn deliver_watch_error(&mut self, workspace_id: &str) {
        if !self.entries.contains_key(workspace_id) {
            return;
        }
        self.close(workspace_id);
        let now = (self.timer_now)();
        self.forced.insert(workspace_id.to_owned(), now);
    }

    /// An event from a directory watcher that does not know its workspace (for example
    /// [`PollingWatchSource`]): routed to every workspace watching `directory`.
    pub fn deliver_path_event(&mut self, directory: &Path, filename: Option<&str>) {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.watched.iter().any(|watched| watched.established && watched.directory == directory)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.deliver_event(&id, directory, filename);
        }
    }

    /// A watcher error for `directory`: every workspace watching it is closed and notified.
    pub fn deliver_path_error(&mut self, directory: &Path) {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.watched.iter().any(|watched| watched.established && watched.directory == directory)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.deliver_watch_error(&id);
        }
    }

    /// Feeds a [`PollingWatchSource::poll`] batch.
    pub fn deliver_polled(&mut self, events: Vec<PolledWatchEvent>) {
        for event in events {
            match event {
                PolledWatchEvent::Changed { directory, filename } => {
                    self.deliver_path_event(&directory, Some(&filename));
                }
                PolledWatchEvent::Error { directory } => self.deliver_path_error(&directory),
            }
        }
    }

    fn schedule_immediate(&mut self, workspace_id: &str) {
        let generation = self.generations.get(workspace_id).copied().unwrap_or(0) + 1;
        self.generations.insert(workspace_id.to_owned(), generation);
        (self.notify)(workspace_id, generation);
    }

    /// Runs the timers that are due on the timer clock: debounced notifications (including those a
    /// watcher error forced) and the idle sweep. The host calls this from its poll loop.
    pub fn tick(&mut self) {
        let now = (self.timer_now)();
        let due: Vec<String> = self
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                entry.pending_since.filter(|since| now - *since >= self.debounce_ms).map(|_| id.clone())
            })
            .collect();
        for id in due {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.pending_since = None;
            }
            self.schedule_immediate(&id);
        }
        let forced: Vec<String> = self
            .forced
            .iter()
            .filter(|(_, since)| now - **since >= self.debounce_ms)
            .map(|(id, _)| id.clone())
            .collect();
        for id in forced {
            self.forced.remove(&id);
            self.schedule_immediate(&id);
        }
        if let Some(sweep) = self.sweep_due
            && now >= sweep
        {
            self.sweep_due = Some(now + self.sweep_interval());
            self.evict_idle();
        }
    }

    /// The workspace's current generation.
    pub fn generation(&self, workspace_id: &str) -> u64 {
        self.generations.get(workspace_id).copied().unwrap_or(0)
    }

    /// How many workspaces are watched.
    pub fn watched_workspace_count(&self) -> usize {
        self.entries.len()
    }

    /// Closes watchers that have not been read for the idle window.
    pub fn evict_idle(&mut self) {
        let cutoff = (self.now)() - self.idle_ms;
        let idle: Vec<String> =
            self.entries.iter().filter(|(_, entry)| entry.last_read <= cutoff).map(|(id, _)| id.clone()).collect();
        for id in idle {
            self.close(&id);
        }
        if self.entries.is_empty() {
            self.sweep_due = None;
        }
    }

    /// Stops watching one workspace.
    pub fn close(&mut self, workspace_id: &str) {
        if let Some(mut entry) = self.entries.remove(workspace_id) {
            entry.closed = true;
            for mut handle in entry.handles.drain(..) {
                handle.close();
            }
        }
    }

    /// Stops watching everything.
    pub fn dispose(&mut self) {
        let ids: Vec<String> = self.entries.keys().cloned().collect();
        for id in ids {
            self.close(&id);
        }
        self.sweep_due = None;
    }

    /// The poll interval a host should use for [`Self::tick`].
    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis((self.debounce_ms / 5).max(20) as u64)
    }
}

/// A watcher handle that owns nothing (an already-closed watch).
pub struct NoHandle;

impl WatchHandle for NoHandle {
    fn close(&mut self) {}
}

/// What a [`PollingWatchSource`] saw change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolledWatchEvent {
    /// An entry of `directory` was added, removed or changed; `filename` is its path relative to
    /// `directory` (a single name for a non-recursive watch).
    Changed {
        /// The watched directory.
        directory: PathBuf,
        /// The changed entry.
        filename: String,
    },
    /// `directory` itself disappeared or became unreadable (the TS watcher's `error` event).
    Error {
        /// The watched directory.
        directory: PathBuf,
    },
}

type Snapshot = BTreeMap<String, (u64, u64, u128, bool)>;

struct PolledWatch {
    /// Distinguishes a reused slot's watches, so a stale handle never closes its successor.
    id: u64,
    directory: PathBuf,
    recursive: bool,
    snapshot: Snapshot,
    open: bool,
}

/// A native, dependency-free [`WatchSource`]: each watch snapshots its directory's entries and
/// [`Self::poll`] reports what changed since the last poll.
#[derive(Clone, Default)]
pub struct PollingWatchSource {
    watches: Rc<RefCell<Vec<PolledWatch>>>,
    next_id: Rc<std::cell::Cell<u64>>,
}

impl std::fmt::Debug for PollingWatchSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollingWatchSource").field("watches", &self.watches.borrow().len()).finish()
    }
}

/// The handle of one [`PollingWatchSource`] watch.
pub struct PolledWatchHandle {
    watches: Rc<RefCell<Vec<PolledWatch>>>,
    index: usize,
    id: u64,
}

impl std::fmt::Debug for PolledWatchHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolledWatchHandle").field("index", &self.index).finish()
    }
}

impl WatchHandle for PolledWatchHandle {
    fn close(&mut self) {
        if let Some(watch) = self.watches.borrow_mut().get_mut(self.index).filter(|watch| watch.id == self.id) {
            watch.open = false;
            watch.snapshot.clear();
        }
    }
}

fn snapshot_directory(directory: &Path, recursive: bool) -> Option<Snapshot> {
    fn visit(root: &Path, directory: &Path, recursive: bool, out: &mut Snapshot) -> std::io::Result<()> {
        for entry in std::fs::read_dir(directory)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else { continue };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos());
            #[cfg(unix)]
            let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
            #[cfg(not(unix))]
            let inode = 0_u64;
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            let is_dir = metadata.is_dir();
            out.insert(relative, (inode, metadata.len(), modified, is_dir));
            if recursive && is_dir {
                // An unreadable subdirectory is skipped, like a watch that cannot descend.
                visit(root, &path, recursive, out).ok();
            }
        }
        Ok(())
    }
    if !std::fs::metadata(directory).ok()?.is_dir() {
        return None;
    }
    let mut snapshot = Snapshot::new();
    visit(directory, directory, recursive, &mut snapshot).ok()?;
    Some(snapshot)
}

impl PollingWatchSource {
    /// A source with no watches.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many watches are open.
    pub fn open_watch_count(&self) -> usize {
        self.watches.borrow().iter().filter(|watch| watch.open).count()
    }

    /// Re-snapshots every open watch and returns what changed (each change once per directory).
    pub fn poll(&self) -> Vec<PolledWatchEvent> {
        let mut events = Vec::new();
        let mut seen = BTreeSet::new();
        for watch in self.watches.borrow_mut().iter_mut().filter(|watch| watch.open) {
            let Some(next) = snapshot_directory(&watch.directory, watch.recursive) else {
                watch.open = false;
                let event = PolledWatchEvent::Error { directory: watch.directory.clone() };
                if seen.insert(format!("{event:?}")) {
                    events.push(event);
                }
                continue;
            };
            let changed: BTreeSet<&String> = watch
                .snapshot
                .iter()
                .filter(|(name, state)| next.get(*name) != Some(*state))
                .map(|(name, _)| name)
                .chain(next.keys().filter(|name| !watch.snapshot.contains_key(*name)))
                .collect();
            for filename in changed {
                // A directory's own timestamp changes when an entry inside it does; that entry is
                // reported itself.
                if watch.snapshot.get(filename).is_some_and(|state| state.3)
                    && next.get(filename).is_some_and(|state| state.3)
                {
                    continue;
                }
                let event =
                    PolledWatchEvent::Changed { directory: watch.directory.clone(), filename: filename.clone() };
                if seen.insert(format!("{event:?}")) {
                    events.push(event);
                }
            }
            watch.snapshot = next;
        }
        events
    }
}

impl WatchSource for PollingWatchSource {
    type Handle = PolledWatchHandle;

    /// `fs.watch(target, { recursive })`: `None` when `target` is not a readable directory.
    fn watch(&mut self, target: &Path, recursive: bool) -> Option<Self::Handle> {
        let snapshot = snapshot_directory(target, recursive)?;
        let mut watches = self.watches.borrow_mut();
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        let watch = PolledWatch { id, directory: target.to_path_buf(), recursive, snapshot, open: true };
        // A closed watch's slot is reused (its handle was consumed by `close`), so a long-lived
        // source that follows workspace switches does not grow without bound.
        let index = if let Some(index) = watches.iter().position(|watch| !watch.open) {
            watches[index] = watch;
            index
        } else {
            watches.push(watch);
            watches.len() - 1
        };
        Some(PolledWatchHandle { watches: Rc::clone(&self.watches), index, id })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Default)]
    struct FakeSource {
        started: Rc<RefCell<Vec<(PathBuf, bool)>>>,
        closed: Rc<RefCell<u32>>,
    }

    struct FakeHandle(Rc<RefCell<u32>>);

    impl WatchHandle for FakeHandle {
        fn close(&mut self) {
            *self.0.borrow_mut() += 1;
        }
    }

    impl WatchSource for FakeSource {
        type Handle = FakeHandle;

        fn watch(&mut self, target: &Path, recursive: bool) -> Option<Self::Handle> {
            self.started.borrow_mut().push((target.to_path_buf(), recursive));
            Some(FakeHandle(Rc::clone(&self.closed)))
        }
    }

    type Events = Rc<RefCell<Vec<(String, u64)>>>;

    fn synthetic(debounce: i64) -> (GitRepoWatcher, Events, Rc<RefCell<i64>>) {
        let events: Rc<RefCell<Vec<(String, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        let clock = Rc::new(RefCell::new(0_i64));
        let sink = Rc::clone(&events);
        let now = Rc::clone(&clock);
        let watcher = GitRepoWatcher::new(Box::new(move |workspace, generation| {
            sink.borrow_mut().push((workspace.to_owned(), generation));
        }))
        .with_debounce_ms(debounce)
        .with_timer_clock({
            let now = Rc::clone(&now);
            move || *now.borrow()
        })
        .with_now(move || *now.borrow())
        .with_resolve_targets(|_| {
            Some(GitWatchTargets {
                git_dir: PathBuf::from("/synthetic/repo/.git"),
                common_dir: PathBuf::from("/synthetic/repo/.git"),
            })
        });
        (watcher, events, clock)
    }

    #[test]
    fn resolves_administrative_and_shared_directories_for_checkouts_subfolders_and_linked_worktrees() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("repo");
        let git = repo.join(".git");
        std::fs::create_dir_all(&git).expect("git");
        assert_eq!(
            resolve_git_watch_targets(&repo),
            Some(GitWatchTargets { git_dir: git.clone(), common_dir: git.clone() })
        );
        assert_eq!(
            resolve_git_watch_targets(&repo.join("src")),
            Some(GitWatchTargets { git_dir: git.clone(), common_dir: git.clone() })
        );

        let linked = dir.path().join("linked");
        std::fs::create_dir_all(&linked).expect("linked");
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", git.join("worktrees/linked").display()))
            .expect("pointer");
        std::fs::create_dir_all(git.join("worktrees/linked")).expect("admin");
        std::fs::write(git.join("worktrees/linked/commondir"), "../..\n").expect("commondir");
        assert_eq!(
            resolve_git_watch_targets(&linked),
            Some(GitWatchTargets { git_dir: git.join("worktrees/linked"), common_dir: git.clone() })
        );

        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain");
        assert_eq!(resolve_git_watch_targets(&plain), None);
    }

    #[test]
    fn coalesces_metadata_bursts_across_the_quiet_period_and_advances_generations_monotonically() {
        let (mut watcher, events, clock) = synthetic(250);
        let mut source = FakeSource::default();
        watcher.observe_with("ws-1", Path::new("/synthetic/repo"), &mut source);
        let filters = watcher.watched_filters("ws-1");
        assert_eq!(filters.len(), 2, "admin dir + refs");
        assert_eq!(filters[0].0, WatchFilter::Only(ADMIN_FILES.iter().map(|n| (*n).to_owned()).collect()));
        assert!(!filters[0].1);
        assert!(filters[1].1, "refs watch is recursive");

        let git_dir = Path::new("/synthetic/repo/.git");
        let refs = Path::new("/synthetic/repo/.git/refs");
        for ignored in ["COMMIT_EDITMSG", "index.lock", "HEAD.lock", "config", "logs", "objects"] {
            watcher.deliver_event("ws-1", git_dir, Some(ignored));
        }
        *clock.borrow_mut() = 500;
        watcher.tick();
        assert!(events.borrow().is_empty());

        watcher.deliver_event("ws-1", git_dir, Some("index"));
        *clock.borrow_mut() = 749;
        watcher.deliver_event("ws-1", git_dir, Some("HEAD"));
        *clock.borrow_mut() = 998;
        watcher.deliver_event("ws-1", refs, Some("heads/main"));
        *clock.borrow_mut() = 1247;
        watcher.deliver_event("ws-1", git_dir, Some("ORIG_HEAD"));
        *clock.borrow_mut() = 1496;
        watcher.deliver_event("ws-1", git_dir, Some("index.lock"));
        watcher.tick();
        assert!(events.borrow().is_empty(), "no notification before the quiet period completes");
        *clock.borrow_mut() = 1497;
        watcher.tick();
        assert_eq!(*events.borrow(), vec![("ws-1".to_owned(), 1)]);
        assert_eq!(watcher.generation("ws-1"), 1);

        *clock.borrow_mut() = 3_997;
        watcher.tick();
        assert_eq!(events.borrow().len(), 1);

        watcher.deliver_event("ws-1", git_dir, Some("HEAD"));
        watcher.deliver_event("ws-1", refs, Some("heads/topic"));
        *clock.borrow_mut() = 3_998;
        assert_eq!(events.borrow().len(), 1);
        *clock.borrow_mut() = 4_247;
        watcher.tick();
        assert_eq!(*events.borrow(), vec![("ws-1".to_owned(), 1), ("ws-1".to_owned(), 2)]);

        // A missing filename still invalidates conservatively.
        watcher.deliver_event("ws-1", git_dir, None);
        *clock.borrow_mut() = 4_497;
        watcher.tick();
        assert_eq!(watcher.generation("ws-1"), 3);

        // Closing and re-observing never rewinds the counter.
        watcher.close("ws-1");
        assert_eq!(watcher.watched_workspace_count(), 0);
        watcher.observe("ws-1", Path::new("/synthetic/repo"));
        watcher.deliver_event("ws-1", git_dir, Some("HEAD"));
        *clock.borrow_mut() = 4_747;
        watcher.tick();
        assert_eq!(watcher.generation("ws-1"), 4);
    }

    #[test]
    fn linked_worktrees_filter_common_dir_admin_noise_and_fall_back_to_refs_heads() {
        let events: Rc<RefCell<Vec<(String, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        let clock = Rc::new(RefCell::new(0_i64));
        let sink = Rc::clone(&events);
        let now = Rc::clone(&clock);
        let mut watcher = GitRepoWatcher::new(Box::new(move |workspace, generation| {
            sink.borrow_mut().push((workspace.to_owned(), generation));
        }))
        .with_debounce_ms(50)
        .with_timer_clock({
            let now = Rc::clone(&now);
            move || *now.borrow()
        })
        .with_now(move || *now.borrow())
        .with_resolve_targets(|_| {
            Some(GitWatchTargets {
                git_dir: PathBuf::from("/synthetic/repo/.git/worktrees/linked"),
                common_dir: PathBuf::from("/synthetic/repo/.git"),
            })
        });
        struct FailingRecursive;
        struct Handle;
        impl WatchHandle for Handle {
            fn close(&mut self) {}
        }
        impl WatchSource for FailingRecursive {
            type Handle = Handle;
            fn watch(&mut self, _target: &Path, recursive: bool) -> Option<Self::Handle> {
                (!recursive).then_some(Handle)
            }
        }
        watcher.observe_with("linked", Path::new("/synthetic/linked"), &mut FailingRecursive);
        let filters = watcher.watched_filters("linked");
        assert!(filters.iter().any(|(filter, recursive)| matches!(filter, WatchFilter::Any) && !*recursive));

        let common = Path::new("/synthetic/repo/.git");
        watcher.deliver_event("linked", common, Some("index"));
        watcher.deliver_event("linked", common, Some("HEAD"));
        *clock.borrow_mut() = 100;
        watcher.tick();
        assert!(events.borrow().is_empty());

        watcher.deliver_event("linked", common, Some("packed-refs"));
        *clock.borrow_mut() = 150;
        watcher.tick();
        assert_eq!(*events.borrow(), vec![("linked".to_owned(), 1)]);

        watcher.deliver_event("linked", &common.join("refs/heads"), Some("main"));
        *clock.borrow_mut() = 200;
        watcher.tick();
        assert_eq!(events.borrow().len(), 2);
    }

    #[test]
    fn idle_workspaces_stop_being_watched_until_read_again() {
        let (mut watcher, events, clock) = synthetic(20);
        let mut source = FakeSource::default();
        let closed = Rc::clone(&source.closed);
        watcher = watcher.with_idle_ms(1_000);
        watcher.observe_with("ws-1", Path::new("/synthetic/repo"), &mut source);
        assert_eq!(watcher.watched_workspace_count(), 1);
        *clock.borrow_mut() = 500;
        watcher.evict_idle();
        assert_eq!(watcher.watched_workspace_count(), 1);
        *clock.borrow_mut() = 1_000;
        watcher.evict_idle();
        assert_eq!(watcher.watched_workspace_count(), 0);
        assert!(*closed.borrow() > 0);
        watcher.deliver_event("ws-1", Path::new("/synthetic/repo/.git"), Some("HEAD"));
        *clock.borrow_mut() = 2_000;
        watcher.tick();
        assert!(events.borrow().is_empty(), "an evicted workspace never notifies");
        watcher.observe("ws-1", Path::new("/synthetic/repo"));
        watcher.deliver_event("ws-1", Path::new("/synthetic/repo/.git"), Some("HEAD"));
        *clock.borrow_mut() = 2_100;
        watcher.tick();
        assert_eq!(events.borrow().len(), 1);
    }

    #[test]
    fn non_repository_folders_are_tolerated_and_never_notify() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let events: Rc<RefCell<Vec<(String, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&events);
        let mut watcher = GitRepoWatcher::new(Box::new(move |workspace, generation| {
            sink.borrow_mut().push((workspace.to_owned(), generation));
        }))
        .with_debounce_ms(20);
        let mut source = FakeSource::default();
        watcher.observe_with("plain", dir.path(), &mut source);
        watcher.deliver_event("plain", dir.path(), Some("file.txt"));
        watcher.tick();
        assert!(events.borrow().is_empty());
        assert!(source.started.borrow().is_empty(), "no watcher for a non-repository");
    }

    #[test]
    fn a_watch_error_drops_the_entry_and_notifies_after_the_quiet_period() {
        let (mut watcher, events, clock) = synthetic(20);
        let mut source = FakeSource::default();
        watcher.observe_with("ws-1", Path::new("/synthetic/repo"), &mut source);
        watcher.deliver_watch_error("ws-1");
        assert_eq!(watcher.watched_workspace_count(), 0);
        assert!(events.borrow().is_empty(), "the forced notification is debounced like any other");
        *clock.borrow_mut() = 20;
        watcher.tick();
        assert_eq!(events.borrow().len(), 1);
    }
}
