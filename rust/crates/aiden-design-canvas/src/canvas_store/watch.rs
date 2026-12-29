//! Watches workspace files shown by a chat's design canvas (`main/services/design-canvas/watch.ts`).
//!
//! One watcher per real folder (shallow at workspace root, recursive inside subfolders), capped at
//! 50 paths per chat, debounced by 150 ms, with canvas own-write suppression, neighbour snapshot
//! verification (up to 500 entries), file-clock-offset compensation, deadline note eviction,
//! pending-event carry-over across `set`, and immediate teardown on `clear`/`clear_root`/`clear_all`.
//!
//! **Backend note:** The default [`WatchBackend`] ([`default_native_watch_backend`]) uses the
//! platform's native OS file watcher via `notify::recommended_watcher` (FSEvents on macOS,
//! inotify on Linux, ReadDirectoryChanges on Windows) with no entry-count ceiling and zero polling
//! CPU overhead. Hosts or environments requiring polling (for example network filesystems) can
//! inject [`polling_watch_backend`] or a custom backend via [`DesignFileWatcherDeps::watch`].

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
#[cfg(not(unix))]
use std::time::UNIX_EPOCH;

use aiden_core::{Clock, SystemClock};

use aiden_design_core::schema::is_design_relative_path;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, OnceCell};
use tokio::task::JoinHandle;

use crate::canvas_store::resolve_core::is_path_inside;
use crate::canvas_store::store::BoxFuture;
use crate::file_change;

/// The most workspace paths one chat's canvas watches.
pub const DESIGN_WATCH_LIMIT: usize = 50;

/// Quiet period before a burst of writes is reported, in milliseconds.
pub const DESIGN_WATCH_DEBOUNCE_MS: u64 = 150;

/// How long after the canvas's own write an unnamed event may still be attributed to that write.
pub const DESIGN_OWN_WRITE_WINDOW_MS: u64 = 3_000;

/// Maximum folder entries scanned beside a page (hidden ones counted too).
pub const DESIGN_NEIGHBOURHOOD_LIMIT: usize = 500;

/// IPC channel broadcast when watched workspace files change.
pub const DESIGN_FILES_CHANGED_CHANNEL: &str = "designCanvas:filesChanged";

/// Default polling interval (in ms) for [`default_polling_watch_backend`].
pub const DESIGN_WATCH_POLL_INTERVAL_MS: u64 = 100;

/// Maximum non-hidden entries scanned per watched folder by the default polling backend.
pub const DESIGN_WATCH_POLL_ENTRY_CAP: usize = 16_384;

/// Broadcast payload on `designCanvas:filesChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignFilesChanged {
    /// Chat whose watched files changed.
    pub chat_id: String,
    /// Workspace-relative paths that need reload.
    pub paths: Vec<String>,
}

/// Options passed to a [`WatchBackend`] when starting a folder watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchFolderOptions {
    /// True for subfolders inside the workspace; false for the workspace root itself.
    pub recursive: bool,
    /// Always `false` (watcher does not keep process alive).
    pub persistent: bool,
}

/// Callback invoked by a watcher when a folder event occurs: `(event_kind, optional_filename)`.
pub type WatchListener = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

/// Active folder watcher handle returned by [`WatchBackend`].
pub trait WatchHandle: Send + Sync {
    /// Closes the watcher handle and stops further events.
    fn close(&self);
}

/// Pluggable folder watcher backend (defaults to native OS `notify::recommended_watcher`; tests can inject fakes).
pub type WatchBackend =
    Arc<dyn Fn(&Path, WatchFolderOptions, WatchListener) -> Result<Arc<dyn WatchHandle>, String> + Send + Sync>;

/// Optional hook invoked right after listing neighbours in `beside_page` (for race testing).
pub type NotingHook = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// Predicate re-checked before every watch report; returning `false` stops watching that chat.
pub type WatchAllowedFn = Arc<dyn Fn(&str, &Path) -> bool + Send + Sync>;

/// Dependencies for [`DesignFileWatcher::new`].
pub struct DesignFileWatcherDeps {
    /// Called when one or more watched paths should reload.
    pub on_change: Arc<dyn Fn(DesignFilesChanged) + Send + Sync>,
    /// Re-checked before every report; `false` closes the chat's watchers.
    pub allowed: Option<WatchAllowedFn>,
    /// Optional custom watch backend (defaults to native OS `notify::recommended_watcher`).
    pub watch: Option<WatchBackend>,
    /// Debounce quiet period in ms (defaults to [`DESIGN_WATCH_DEBOUNCE_MS`]).
    pub debounce_ms: Option<u64>,
    /// Own-write unnamed-event window in ms (defaults to [`DESIGN_OWN_WRITE_WINDOW_MS`]).
    pub own_write_window_ms: Option<u64>,
    /// Monotonic clock in milliseconds.
    pub now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    /// Wall-clock time in milliseconds (matching filesystem timestamps).
    pub wall_now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    /// Lookback window before an own write started (defaults to `own_write_window_ms`).
    pub neighbour_lookback_ms: Option<f64>,
    /// Optional hook run during neighbour snapshotting.
    pub noting: Option<NotingHook>,
}

#[derive(Debug, Clone, Copy)]
struct Queued {
    beside: bool,
    unnamed_at: Option<f64>,
}

#[derive(Debug, Clone)]
struct Neighbours {
    rows: String,
    latest: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventKind {
    Page,
    Unnamed,
    Beside,
}

struct OwnWrite {
    id: u64,
    digest: String,
    settled_flag: AtomicBool,
    settled_notify: Notify,
    settled_at: Mutex<Option<f64>>,
    started_at: f64,
    file_clock_offset: OnceCell<f64>,
    /// Holds the `beside_page` result while inside the own-write window; cleared to `None` once released.
    beside_active: AtomicBool,
    beside_cell: OnceCell<Option<Neighbours>>,
    beside_notify: Notify,
    beside_done: AtomicBool,
}

impl OwnWrite {
    fn new(id: u64, digest: String, started_at: f64, has_root: bool) -> Self {
        let cell = OnceCell::new();
        if !has_root {
            drop(cell.set(None));
        }
        Self {
            id,
            digest,
            settled_flag: AtomicBool::new(false),
            settled_notify: Notify::new(),
            settled_at: Mutex::new(None),
            started_at,
            file_clock_offset: OnceCell::new(),
            beside_active: AtomicBool::new(has_root),
            beside_cell: cell,
            beside_notify: Notify::new(),
            beside_done: AtomicBool::new(!has_root),
        }
    }

    async fn wait_settled(&self) {
        loop {
            let notified = self.settled_notify.notified();
            if self.settled_flag.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    async fn wait_noted(&self) -> Option<Neighbours> {
        loop {
            let notified = self.beside_notify.notified();
            if self.beside_done.load(Ordering::Acquire) {
                if !self.beside_active.load(Ordering::Acquire) {
                    return None;
                }
                return self.beside_cell.get().cloned().flatten();
            }
            notified.await;
        }
    }

    fn settle_at(&self, at: f64) {
        {
            let mut guard = self.settled_at.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(at);
        }
        self.settled_flag.store(true, Ordering::Release);
        self.settled_notify.notify_waiters();
    }

    fn settled_at_ms(&self) -> Option<f64> {
        *self.settled_at.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One folder of a chat's canvas, watched for as long as the canvas shows a page of it.
struct FolderWatch {
    id: u64,
    folder: PathBuf,
    recursive: bool,
    /// The folder that was there when the watch began: a watch may follow the folder, not the path.
    identity: Option<FolderIdentity>,
    handle: Arc<dyn WatchHandle>,
}

/// Device and inode of a folder.
type FolderIdentity = (u64, u64);

/// Whose pages an event of a [`FolderWatch`] is about at this moment.
struct Route {
    chat_id: String,
    generation: u64,
    paths: Vec<String>,
}

struct ChatWatch {
    root: PathBuf,
    generation: u64,
    paths: HashSet<String>,
    folders: Vec<FolderWatch>,
    pending: IndexMap<String, Queued>,
    timer: Option<JoinHandle<()>>,
}

struct WatcherState {
    chats: HashMap<String, ChatWatch>,
    /// The open folder watches by id; an event of a watch without one is dropped.
    routes: HashMap<u64, Route>,
    pending_roots: HashMap<String, PathBuf>,
    generations: HashMap<String, u64>,
    own_writes: HashMap<String, HashMap<String, Arc<OwnWrite>>>,
    flushing: HashMap<String, usize>,
    note_timers: HashMap<String, Vec<JoinHandle<()>>>,
}

struct WatcherInner {
    state: Mutex<WatcherState>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    on_change: Arc<dyn Fn(DesignFilesChanged) + Send + Sync>,
    allowed: Option<WatchAllowedFn>,
    watch: WatchBackend,
    debounce_ms: u64,
    own_write_window_ms: f64,
    neighbour_lookback_ms: f64,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    wall_now: Arc<dyn Fn() -> f64 + Send + Sync>,
    noting: Option<NotingHook>,
    next_write_id: AtomicU64,
    next_folder_id: AtomicU64,
}

/// Watches workspace HTML pages and companion assets for live frame reloads.
#[derive(Clone)]
pub struct DesignFileWatcher {
    inner: Arc<WatcherInner>,
}

impl DesignFileWatcher {
    /// Creates a new file watcher with the given dependencies.
    pub fn new(deps: DesignFileWatcherDeps) -> Self {
        let clock = SystemClock::new();
        let own_write_window_ms = deps.own_write_window_ms.unwrap_or(DESIGN_OWN_WRITE_WINDOW_MS) as f64;
        let neighbour_lookback_ms = deps.neighbour_lookback_ms.unwrap_or(own_write_window_ms);
        let now = deps.now.unwrap_or_else(|| Arc::new(move || clock.monotonic().as_secs_f64() * 1000.0));
        let wall_now = deps.wall_now.unwrap_or_else(|| Arc::new(system_wall_ms));
        let watch = deps.watch.unwrap_or_else(default_native_watch_backend);
        Self {
            inner: Arc::new(WatcherInner {
                state: Mutex::new(WatcherState {
                    chats: HashMap::new(),
                    routes: HashMap::new(),
                    pending_roots: HashMap::new(),
                    generations: HashMap::new(),
                    own_writes: HashMap::new(),
                    flushing: HashMap::new(),
                    note_timers: HashMap::new(),
                }),
                runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
                on_change: deps.on_change,
                allowed: deps.allowed,
                watch,
                debounce_ms: deps.debounce_ms.unwrap_or(DESIGN_WATCH_DEBOUNCE_MS),
                own_write_window_ms,
                neighbour_lookback_ms,
                now,
                wall_now,
                noting: deps.noting,
                next_write_id: AtomicU64::new(1),
                next_folder_id: AtomicU64::new(1),
            }),
        }
    }

    fn capture_runtime(&self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mut guard = self.inner.runtime.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(handle);
        }
    }

    fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return Some(handle);
        }
        self.inner.runtime.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replaces `chat_id`'s watched set. An empty list stops watching.
    ///
    /// The set counts from this call on, whenever its future runs: of two calls the later one stays.
    /// A folder that both sets hold keeps its watch, so a save on its way is not lost between two watches.
    pub fn set(&self, chat_id: &str, root: &Path, relative_paths: &[&str]) -> impl Future<Output = ()> + Send + use<> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for &p in relative_paths {
            if is_design_relative_path(p) && seen.insert(p.to_owned()) {
                unique.push(p.to_owned());
                if unique.len() >= DESIGN_WATCH_LIMIT {
                    break;
                }
            }
        }
        let generation = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_gen = st.generations.get(chat_id).copied().unwrap_or(0) + 1;
            st.generations.insert(chat_id.to_owned(), next_gen);
            st.pending_roots.insert(chat_id.to_owned(), root.to_path_buf());
            forget_unwatched_writes_locked(&mut st, chat_id, &seen);
            next_gen
        };
        let asked_at_ms = file_change::now_ms();
        let (this, chat_id, root) = (self.clone(), chat_id.to_owned(), root.to_path_buf());
        async move { this.open_set(&chat_id, root, unique, generation, asked_at_ms).await }
    }

    async fn open_set(&self, chat_id: &str, root: PathBuf, unique: Vec<String>, generation: u64, asked_at_ms: i64) {
        self.capture_runtime();
        let mut by_folder = Vec::new();
        for (folder, (paths, recursive)) in group_by_real_folder(&root, &unique).await.unwrap_or_default() {
            let identity = folder_identity(&folder).await;
            by_folder.push((folder, paths, recursive, identity));
        }

        let (to_open, to_close) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            // A newer set() or clear() came while the disk was read.
            if st.generations.get(chat_id).copied() != Some(generation) {
                return;
            }
            st.pending_roots.remove(chat_id);
            let mut pending = IndexMap::new();
            let mut open = Vec::new();
            if let Some(mut previous) = st.chats.remove(chat_id) {
                if let Some(timer) = previous.timer.take() {
                    timer.abort();
                }
                if previous.root == root {
                    pending = previous.pending;
                    pending.retain(|relative, _| unique.contains(relative));
                }
                open = previous.folders;
            }
            let (mut folders, mut to_open) = (Vec::new(), Vec::new());
            for (folder, paths, recursive, identity) in by_folder {
                let same = |held: &FolderWatch| {
                    identity.is_some()
                        && held.identity == identity
                        && held.recursive == recursive
                        && held.folder == folder
                };
                let kept = open.iter().position(same).map(|at| open.swap_remove(at));
                let id = match &kept {
                    Some(held) => held.id,
                    None => self.inner.next_folder_id.fetch_add(1, Ordering::Relaxed),
                };
                // Before the watch opens: it may tell of a save while it does.
                st.routes.insert(id, Route { chat_id: chat_id.to_owned(), generation, paths });
                match kept {
                    Some(held) => folders.push(held),
                    None => to_open.push((id, folder, recursive, identity)),
                }
            }
            for old in &open {
                st.routes.remove(&old.id);
            }
            if !folders.is_empty() || !to_open.is_empty() {
                let scheduled = !pending.is_empty();
                let paths = unique.into_iter().collect();
                st.chats
                    .insert(chat_id.to_owned(), ChatWatch { root, generation, paths, folders, pending, timer: None });
                if scheduled {
                    self.schedule_flush_locked(&mut st, chat_id, generation);
                }
            }
            (to_open, open)
        };
        for old in to_close {
            old.handle.close();
        }

        let mut opened_pages = Vec::new();
        for (id, folder, recursive, identity) in to_open {
            let this = self.clone();
            let listener: WatchListener = Arc::new(move |_event, filename| this.on_folder_event(id, filename));
            let opened = (self.inner.watch)(&folder, WatchFolderOptions { recursive, persistent: false }, listener);
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(handle) = opened else {
                st.routes.remove(&id);
                continue;
            };
            let pages = st.routes.get(&id).map(|route| route.paths.clone()).unwrap_or_default();
            let current = st.chats.get_mut(chat_id).filter(|entry| entry.generation == generation);
            if let Some(entry) = current {
                opened_pages.extend(pages.into_iter().map(|page| (entry.root.join(&page), page)));
                entry.folders.push(FolderWatch { id, folder, recursive, identity, handle });
            } else {
                st.routes.remove(&id);
                drop(st);
                handle.close();
            }
        }

        self.queue_changed_while_opening(chat_id, generation, opened_pages, asked_at_ms).await;

        // Nothing could be watched.
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.chats.get(chat_id).is_some_and(|entry| entry.generation == generation && entry.folders.is_empty()) {
            take_closed_handles_locked(&mut st, chat_id);
        }
    }

    /// Reports the pages that changed since the set was asked for. macOS can take seconds to open a watch while other
    /// programs open theirs, and tells nothing of what was saved before that.
    async fn queue_changed_while_opening(
        &self,
        chat_id: &str,
        generation: u64,
        pages: Vec<(PathBuf, String)>,
        asked_at_ms: i64,
    ) {
        let changed = move || {
            let changed = |file: &Path| file_change::changed_at_ms(file).is_some_and(|at| at > asked_at_ms);
            pages.into_iter().filter(|(file, _)| changed(file)).map(|(_, page)| page).collect::<Vec<_>>()
        };
        let changed = tokio::task::spawn_blocking(changed).await.unwrap_or_default();
        if !changed.is_empty() {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            self.queue_locked(&mut st, chat_id, generation, &changed, EventKind::Page);
        }
    }

    /// An event of the folder watch `id`: a watched page, something beside the pages, or a change without a name.
    fn on_folder_event(&self, id: u64, filename: Option<&str>) {
        if filename.is_some_and(|name| name.split(['/', '\\']).any(|segment| segment.starts_with('.'))) {
            return;
        }
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(route) = st.routes.get(&id) else {
            return;
        };
        let page = filename.and_then(|name| route.paths.iter().find(|relative| posix_basename(relative) == name));
        let (paths, kind) = match page {
            Some(page) => (vec![page.clone()], EventKind::Page),
            None if filename.is_none() => (route.paths.clone(), EventKind::Unnamed),
            None => (route.paths.clone(), EventKind::Beside),
        };
        let (chat_id, generation) = (route.chat_id.clone(), route.generation);
        self.queue_locked(&mut st, &chat_id, generation, &paths, kind);
    }

    /// The pages of `chat_id` whose folder is open by now: a save from here on is told by the system.
    pub fn open_pages(&self, chat_id: &str) -> Vec<String> {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let folders = st.chats.get(chat_id).map(|entry| entry.folders.as_slice()).unwrap_or_default();
        folders.iter().filter_map(|held| st.routes.get(&held.id)).flat_map(|route| route.paths.clone()).collect()
    }

    /// Stops watching all files for `chat_id` and drops its own-write notes.
    pub fn clear(&self, chat_id: &str) {
        let (handles, timers) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_gen = st.generations.get(chat_id).copied().unwrap_or(0) + 1;
            st.generations.insert(chat_id.to_owned(), next_gen);
            st.pending_roots.remove(chat_id);
            st.own_writes.remove(chat_id);
            let note_timers = st.note_timers.remove(chat_id).unwrap_or_default();
            let handles = take_closed_handles_locked(&mut st, chat_id);
            (handles, note_timers)
        };
        for t in timers {
            t.abort();
        }
        for h in handles {
            h.close();
        }
    }

    /// Immediately stops every chat's watches rooted at `root` (including in-flight registrations).
    pub fn clear_root(&self, root: &Path) {
        let resolved = resolve_lexical_path(root);
        let matches = |candidate: &Path| candidate == root || resolve_lexical_path(candidate) == resolved;
        let affected: Vec<String> = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut set = HashSet::new();
            for (cid, watch) in &st.chats {
                if matches(&watch.root) {
                    set.insert(cid.clone());
                }
            }
            for (cid, pending_root) in &st.pending_roots {
                if matches(pending_root) {
                    set.insert(cid.clone());
                }
            }
            set.into_iter().collect()
        };
        for cid in affected {
            self.clear(&cid);
        }
    }

    /// Stops all active and pending watches across all chats.
    pub fn clear_all(&self) {
        let affected: Vec<String> = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut set = HashSet::new();
            for cid in st.chats.keys() {
                set.insert(cid.clone());
            }
            for cid in st.pending_roots.keys() {
                set.insert(cid.clone());
            }
            set.into_iter().collect()
        };
        for cid in affected {
            self.clear(&cid);
        }
    }

    /// Records that the canvas is about to write `content` to `relative_path`.
    /// Call the returned closure with `true` once written or `false` if the write failed.
    pub fn own_write(&self, chat_id: &str, relative_path: &str, content: &str) -> Box<dyn FnOnce(bool) + Send> {
        let id = self.inner.next_write_id.fetch_add(1, Ordering::Relaxed);
        let started_at = (self.inner.wall_now)();
        let digest = sha256_hex(content.as_bytes());
        let (root, before, write) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let root = st.chats.get(chat_id).map(|c| c.root.clone());
            let write = Arc::new(OwnWrite::new(id, digest, started_at, root.is_some()));
            let writes = st.own_writes.entry(chat_id.to_owned()).or_default();
            let before = writes.insert(relative_path.to_owned(), Arc::clone(&write));
            (root, before, write)
        };

        if let Some(ref root_dir) = root {
            let root_clone = root_dir.clone();
            let rel_clone = relative_path.to_owned();
            let write_clone = Arc::clone(&write);
            let noting = self.inner.noting.clone();
            if let Some(handle) = self.runtime_handle() {
                handle.spawn(async move {
                    let result = beside_page(&root_clone, &rel_clone, noting.as_ref()).await;
                    drop(write_clone.beside_cell.set(result));
                    write_clone.beside_done.store(true, Ordering::Release);
                    write_clone.beside_notify.notify_waiters();
                });
            } else {
                drop(write_clone.beside_cell.set(None));
                write_clone.beside_active.store(false, Ordering::Release);
                write_clone.beside_done.store(true, Ordering::Release);
                write_clone.beside_notify.notify_waiters();
            }
        }

        let this = self.clone();
        let cid = chat_id.to_owned();
        let rel = relative_path.to_owned();
        Box::new(move |written: bool| {
            if !written {
                let mut st = this.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(writes) = st.own_writes.get_mut(&cid)
                    && writes.get(&rel).is_some_and(|cur| cur.id == write.id)
                {
                    match before {
                        Some(prev) => {
                            writes.insert(rel.clone(), prev);
                        }
                        None => {
                            writes.remove(&rel);
                        }
                    }
                }
            }
            if written && let Some(ref root_dir) = root {
                let file_path = root_dir.join(&rel);
                let written_at = (this.inner.wall_now)();
                let write_clone = Arc::clone(&write);
                let offset = compute_file_clock_offset(&file_path, written_at);
                drop(write_clone.file_clock_offset.set(offset));
            } else {
                drop(write.file_clock_offset.set(0.0));
            }
            let settled_now = (this.inner.now)();
            write.settle_at(settled_now);
            if write.beside_active.load(Ordering::Acquire) {
                this.let_go_of_note_at_deadline(&cid, &write);
            }
        })
    }

    /// How many of `chat_id`'s latest page writes still retain a neighbour snapshot.
    pub fn held_notes(&self, chat_id: &str) -> usize {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.own_writes
            .get(chat_id)
            .map(|writes| writes.values().filter(|w| w.beside_active.load(Ordering::Acquire)).count())
            .unwrap_or(0)
    }

    /// Waits until the neighbour snapshot for `chat_id`'s latest write to `relative_path` completes.
    pub async fn noted(&self, chat_id: &str, relative_path: &str) {
        let write = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.own_writes.get(chat_id).and_then(|m| m.get(relative_path)).cloned()
        };
        if let Some(w) = write {
            let _ = w.wait_noted().await;
        }
    }

    /// Manually advances debounce / flush check (useful when tests drive custom clocks).
    pub fn flush_now_for_test(&self, chat_id: &str) {
        let generation = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.chats.get(chat_id).map(|c| c.generation)
        };
        if let Some(generation_id) = generation {
            let this = self.clone();
            let cid = chat_id.to_owned();
            if let Some(handle) = self.runtime_handle() {
                handle.spawn(async move {
                    this.flush(&cid, generation_id).await;
                });
            }
        }
    }

    fn let_go_of_note_at_deadline(&self, chat_id: &str, write: &Arc<OwnWrite>) {
        let Some(settled_at) = write.settled_at_ms() else {
            return;
        };
        let until = settled_at + self.inner.own_write_window_ms;
        let delay_ms = (until - (self.inner.now)()).max(0.0).ceil() as u64 + 1;
        let Some(handle) = self.runtime_handle() else {
            return;
        };
        let this = self.clone();
        let cid = chat_id.to_owned();
        let write_clone = Arc::clone(write);
        let task = handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let now = (this.inner.now)();
            let should_reschedule = {
                let mut st = this.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                forget_stale_notes_locked(&mut st, &cid, now, this.inner.own_write_window_ms);
                prune_finished_note_timers_locked(&mut st, &cid);
                let is_current = st.own_writes.get(&cid).is_some_and(|m| m.values().any(|w| w.id == write_clone.id));
                is_current && write_clone.beside_active.load(Ordering::Acquire) && now <= until
            };
            if should_reschedule {
                this.let_go_of_note_at_deadline(&cid, &write_clone);
            }
        });
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let timers = st.note_timers.entry(chat_id.to_owned()).or_default();
        timers.retain(|h| !h.is_finished());
        timers.push(task);
    }

    fn queue_locked(&self, st: &mut WatcherState, chat_id: &str, generation: u64, paths: &[String], kind: EventKind) {
        let at = if kind == EventKind::Unnamed { Some((self.inner.now)()) } else { None };
        let incoming = Queued { beside: kind == EventKind::Beside, unnamed_at: at };
        let Some(entry) = st.chats.get_mut(chat_id).filter(|entry| entry.generation == generation) else {
            return;
        };
        for relative in paths {
            merge_queued(&mut entry.pending, relative, incoming);
        }
        self.schedule_flush_locked(st, chat_id, generation);
    }

    fn schedule_flush_locked(&self, st: &mut WatcherState, chat_id: &str, generation: u64) {
        let Some(entry) = st.chats.get_mut(chat_id) else {
            return;
        };
        if let Some(prev_timer) = entry.timer.take() {
            prev_timer.abort();
        }
        if let Some(handle) = self.runtime_handle() {
            let this = self.clone();
            let cid = chat_id.to_owned();
            let delay = Duration::from_millis(self.inner.debounce_ms);
            entry.timer = Some(handle.spawn(async move {
                tokio::time::sleep(delay).await;
                this.flush(&cid, generation).await;
            }));
        }
    }

    async fn flush(&self, chat_id: &str, generation: u64) {
        let (root, pending, needs_own_check) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = st.chats.get_mut(chat_id) else {
                return;
            };
            if entry.generation != generation {
                return;
            }
            entry.timer = None;
            let root = entry.root.clone();
            if let Some(ref allowed) = self.inner.allowed
                && !allowed(chat_id, &root)
            {
                drop(st);
                self.clear(chat_id);
                return;
            }
            let pending: Vec<(String, Queued)> = entry.pending.drain(..).collect();
            let has_writes = st
                .own_writes
                .get(chat_id)
                .is_some_and(|w| pending.iter().any(|(rel, q)| !q.beside && w.contains_key(rel)));
            if !has_writes {
                let paths: Vec<String> = pending.into_iter().map(|(rel, _)| rel).collect();
                let now = (self.inner.now)();
                let to_report = report_paths_locked(&mut st, chat_id, paths);
                forget_stale_notes_locked(&mut st, chat_id, now, self.inner.own_write_window_ms);
                drop(st);
                if !to_report.is_empty() {
                    (self.inner.on_change)(DesignFilesChanged { chat_id: chat_id.to_owned(), paths: to_report });
                }
                return;
            }
            *st.flushing.entry(chat_id.to_owned()).or_insert(0) += 1;
            (root, pending, true)
        };

        if !needs_own_check {
            return;
        }

        let mut reported = Vec::new();
        for (relative, queued) in pending {
            let keep = self.check_pending_item(chat_id, &root, &relative, queued).await;
            if keep {
                reported.push(relative);
            }
        }

        let should_clear;
        let final_report = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            should_clear = if let Some(current) = st.chats.get(chat_id) {
                if current.root == root {
                    if let Some(ref allowed) = self.inner.allowed
                        && !allowed(chat_id, &current.root)
                    {
                        true
                    } else {
                        let filtered: Vec<String> =
                            reported.into_iter().filter(|rel| current.paths.contains(rel)).collect();
                        out = report_paths_locked(&mut st, chat_id, filtered);
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };

            if let Some(count) = st.flushing.get_mut(chat_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    st.flushing.remove(chat_id);
                }
            }
            let now = (self.inner.now)();
            forget_stale_notes_locked(&mut st, chat_id, now, self.inner.own_write_window_ms);
            out
        };

        if should_clear {
            self.clear(chat_id);
            return;
        }
        if !final_report.is_empty() {
            (self.inner.on_change)(DesignFilesChanged { chat_id: chat_id.to_owned(), paths: final_report });
        }
    }

    async fn check_pending_item(&self, chat_id: &str, root: &Path, relative: &str, queued: Queued) -> bool {
        if queued.beside {
            return true;
        }
        let Some(write) = self.settled_own_write(chat_id, relative).await else {
            return true;
        };
        if let Some(unnamed_at) = queued.unnamed_at {
            let settled_at = write.settled_at_ms().unwrap_or(0.0);
            if unnamed_at > settled_at + self.inner.own_write_window_ms {
                return true;
            }
        }
        let Ok(bytes) = tokio::fs::read(root.join(relative)).await else {
            return true;
        };
        if sha256_hex(&bytes) != write.digest {
            return true;
        }
        if queued.unnamed_at.is_none() {
            return false;
        }
        let then = write.wait_noted().await;
        let beside = beside_page(root, relative, None).await;
        let offset = write.file_clock_offset.get().copied().unwrap_or(0.0);
        match (then, beside) {
            (Some(t), Some(b)) if b.rows == t.rows => {
                b.latest >= write.started_at + offset - self.inner.neighbour_lookback_ms
            }
            _ => true,
        }
    }

    async fn settled_own_write(&self, chat_id: &str, relative: &str) -> Option<Arc<OwnWrite>> {
        let mut current = {
            let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.own_writes.get(chat_id).and_then(|m| m.get(relative)).cloned()
        };
        while let Some(write) = current {
            write.wait_settled().await;
            let latest = {
                let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.own_writes.get(chat_id).and_then(|m| m.get(relative)).cloned()
            };
            if latest.as_ref().is_some_and(|l| l.id == write.id) {
                return Some(write);
            }
            current = latest;
        }
        None
    }
}

fn merge_queued(target: &mut IndexMap<String, Queued>, relative: &str, incoming: Queued) {
    let prev = target.get(relative).copied().unwrap_or(Queued { beside: false, unnamed_at: None });
    target.insert(
        relative.to_owned(),
        Queued { beside: prev.beside || incoming.beside, unnamed_at: incoming.unnamed_at.or(prev.unnamed_at) },
    );
}

fn prune_finished_note_timers_locked(st: &mut WatcherState, chat_id: &str) {
    if let Some(timers) = st.note_timers.get_mut(chat_id) {
        timers.retain(|h| !h.is_finished());
        if timers.is_empty() {
            st.note_timers.remove(chat_id);
        }
    }
}

fn forget_unwatched_writes_locked(st: &mut WatcherState, chat_id: &str, watched: &HashSet<String>) {
    if let Some(writes) = st.own_writes.get_mut(chat_id) {
        writes.retain(|rel, _| watched.contains(rel));
        if writes.is_empty() {
            st.own_writes.remove(chat_id);
        }
    }
}

fn forget_stale_notes_locked(st: &mut WatcherState, chat_id: &str, now: f64, own_write_window_ms: f64) {
    if st.flushing.contains_key(chat_id) {
        return;
    }
    let pending_unnamed: HashMap<String, Option<f64>> = st
        .chats
        .get(chat_id)
        .map(|c| c.pending.iter().map(|(k, v)| (k.clone(), v.unnamed_at)).collect())
        .unwrap_or_default();
    let Some(writes) = st.own_writes.get(chat_id) else {
        return;
    };
    for (rel, write) in writes {
        let Some(settled_at) = write.settled_at_ms() else {
            continue;
        };
        if !write.beside_active.load(Ordering::Acquire) {
            continue;
        }
        let until = settled_at + own_write_window_ms;
        if now <= until {
            continue;
        }
        if let Some(Some(unnamed_at)) = pending_unnamed.get(rel)
            && *unnamed_at <= until
        {
            continue;
        }
        write.beside_active.store(false, Ordering::Release);
    }
}

fn report_paths_locked(st: &mut WatcherState, chat_id: &str, paths: Vec<String>) -> Vec<String> {
    if paths.is_empty() {
        return paths;
    }
    if let Some(writes) = st.own_writes.get_mut(chat_id) {
        for rel in &paths {
            writes.remove(rel);
        }
    }
    paths
}

fn take_closed_handles_locked(st: &mut WatcherState, chat_id: &str) -> Vec<Arc<dyn WatchHandle>> {
    let Some(mut entry) = st.chats.remove(chat_id) else {
        return Vec::new();
    };
    if let Some(timer) = entry.timer.take() {
        timer.abort();
    }
    for held in &entry.folders {
        st.routes.remove(&held.id);
    }
    entry.folders.into_iter().map(|held| held.handle).collect()
}

#[cfg(unix)]
async fn folder_identity(folder: &Path) -> Option<FolderIdentity> {
    use std::os::unix::fs::MetadataExt;
    tokio::fs::metadata(folder).await.ok().map(|meta| (meta.dev(), meta.ino()))
}

/// Unknown here, so a new set opens its folders anew.
#[cfg(not(unix))]
async fn folder_identity(_folder: &Path) -> Option<FolderIdentity> {
    None
}

async fn group_by_real_folder(root: &Path, paths: &[String]) -> Option<IndexMap<PathBuf, (Vec<String>, bool)>> {
    if paths.is_empty() {
        return None;
    }
    let real_root = tokio::fs::canonicalize(root).await.ok()?;
    let mut by_folder: IndexMap<PathBuf, (Vec<String>, bool)> = IndexMap::new();
    for relative in paths {
        let dir_rel = posix_dirname(relative);
        let candidate = if dir_rel == "." { real_root.clone() } else { real_root.join(dir_rel) };
        let Ok(folder) = tokio::fs::canonicalize(&candidate).await else {
            continue;
        };
        if !is_path_inside(&real_root, &folder, true) {
            continue;
        }
        let recursive = folder != real_root;
        by_folder.entry(folder).or_insert_with(|| (Vec::new(), recursive)).0.push(relative.clone());
    }
    if by_folder.is_empty() { None } else { Some(by_folder) }
}

async fn beside_page(root: &Path, relative_path: &str, noting: Option<&NotingHook>) -> Option<Neighbours> {
    let dir_rel = posix_dirname(relative_path);
    let folder = if dir_rel == "." { root.to_path_buf() } else { root.join(dir_rel) };
    let page = root.join(relative_path);
    let recursive = dir_rel != ".";
    let mut files = Vec::new();
    let mut folders = vec![folder.clone()];
    let mut seen = 0usize;

    while let Some(next_dir) = folders.pop() {
        let mut rd = tokio::fs::read_dir(&next_dir).await.ok()?;
        while let Some(item) = rd.next_entry().await.ok()? {
            seen += 1;
            if seen > DESIGN_NEIGHBOURHOOD_LIMIT {
                return None;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let entry_path = next_dir.join(&name);
            let ft = item.file_type().await.ok()?;
            if ft.is_dir() {
                if recursive {
                    folders.push(entry_path);
                }
            } else if (ft.is_file() || ft.is_symlink()) && entry_path != page {
                files.push(entry_path);
            }
        }
    }

    if let Some(hook) = noting {
        hook().await;
    }

    let real_root = tokio::fs::canonicalize(root).await.ok()?;
    let mut latest = 0.0_f64;
    let mut rows = Vec::with_capacity(files.len());

    for file in files {
        let name = file.strip_prefix(&folder).unwrap_or(&file).to_string_lossy().into_owned();
        let Ok(own) = tokio::fs::symlink_metadata(&file).await else {
            rows.push(format!("{name}\0gone"));
            continue;
        };
        let (own_row, own_max) = metadata_times_row(&own);
        latest = latest.max(own_max);
        if !own.file_type().is_symlink() {
            rows.push(format!("{name}\0{own_row}"));
            continue;
        }
        let target = tokio::fs::canonicalize(&file).await.ok()?;
        if !is_path_inside(&real_root, &target, true) {
            return None;
        }
        let pointed = tokio::fs::metadata(&target).await.ok()?;
        if pointed.is_dir() {
            return None;
        }
        let (pointed_row, pointed_max) = metadata_times_row(&pointed);
        latest = latest.max(pointed_max);
        rows.push(format!("{name}\0{own_row}\0{}\0{pointed_row}", target.display()));
    }

    rows.sort();
    Some(Neighbours { rows: rows.join("\n"), latest })
}

fn compute_file_clock_offset(file: &Path, written_at: f64) -> f64 {
    let Ok(stats) = std::fs::metadata(file) else {
        return 0.0;
    };
    let (_, max_time) = metadata_times_row(&stats);
    (max_time - written_at).min(0.0)
}

#[cfg(unix)]
fn metadata_times_row(stats: &std::fs::Metadata) -> (String, f64) {
    use std::os::unix::fs::MetadataExt;
    let mtime_ms = (stats.mtime() as f64) * 1000.0 + (stats.mtime_nsec() as f64) / 1_000_000.0;
    let ctime_ms = (stats.ctime() as f64) * 1000.0 + (stats.ctime_nsec() as f64) / 1_000_000.0;
    let latest = mtime_ms.max(ctime_ms);
    (format!("{}\0{}\0{mtime_ms}\0{ctime_ms}", stats.size(), stats.ino()), latest)
}

#[cfg(not(unix))]
fn metadata_times_row(stats: &std::fs::Metadata) -> (String, f64) {
    let mtime_ms =
        stats.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    (format!("{}\00\0{mtime_ms}\0{mtime_ms}", stats.len()), mtime_ms)
}

fn system_wall_ms() -> f64 {
    SystemClock::new().now_ms() as f64
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn posix_dirname(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => ".",
    }
}

fn posix_basename(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(idx) => &rel[idx + 1..],
        None => rel,
    }
}

fn resolve_lexical_path(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    };
    let combined = base.join(path);
    let mut out = PathBuf::new();
    for comp in combined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

// ── Default native OS WatchBackend (notify::recommended_watcher) ──

/// Ends an OS watcher on a thread of its own, so that closing never waits for an event: on macOS the end waits for the
/// event that is being delivered, and that event may want a lock that the closer holds. A watcher may therefore
/// deliver an event after its close, and its listener has to know that by itself.
pub(crate) fn end_os_watcher(watcher: &Mutex<Option<notify::RecommendedWatcher>>) {
    let taken = watcher.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(taken) = taken {
        let ended = std::thread::Builder::new().name("end-folder-watch".to_owned()).spawn(move || drop(taken));
        // Without a thread the watcher was dropped here already.
        drop(ended);
    }
}

struct NativeWatchHandle {
    closed: Arc<AtomicBool>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

impl WatchHandle for NativeWatchHandle {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        end_os_watcher(&self.watcher);
    }
}

impl Drop for NativeWatchHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// Default native OS filesystem watcher backend powered by `notify::recommended_watcher`
/// (FSEvents on macOS, inotify on Linux, ReadDirectoryChanges on Windows).
///
/// Observes file creates, modifies, renames, deletes, and symlink changes with no entry-count
/// ceiling and no background polling loop. Closing or dropping the returned [`WatchHandle`]
/// tears down the underlying OS watcher cleanly.
pub fn default_native_watch_backend() -> WatchBackend {
    Arc::new(|folder: &Path, options: WatchFolderOptions, listener: WatchListener| {
        if !folder.is_dir() {
            return Err("Folder does not exist.".to_owned());
        }
        let orig_dir = folder.to_path_buf();
        let watch_root = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        let closed = Arc::new(AtomicBool::new(false));
        let closed_cb = Arc::clone(&closed);
        let root_cb = watch_root.clone();
        let orig_cb = orig_dir;
        let recursive = options.recursive;

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if closed_cb.load(Ordering::Acquire) {
                return;
            }
            let Ok(event) = res else {
                listener("change", None);
                return;
            };
            let event_type = match event.kind {
                notify::EventKind::Access(_) => return,
                notify::EventKind::Create(_)
                | notify::EventKind::Remove(_)
                | notify::EventKind::Modify(notify::event::ModifyKind::Name(_)) => "rename",
                notify::EventKind::Modify(_) | notify::EventKind::Any => "change",
                notify::EventKind::Other => {
                    if event.need_rescan() {
                        listener("change", None);
                    }
                    return;
                }
            };
            if event.need_rescan() || event.paths.is_empty() {
                listener(event_type, None);
                return;
            }
            for path in &event.paths {
                if closed_cb.load(Ordering::Acquire) {
                    return;
                }
                let Some(rel_path) = path.strip_prefix(&root_cb).or_else(|_| path.strip_prefix(&orig_cb)).ok() else {
                    continue;
                };
                if rel_path.as_os_str().is_empty() {
                    continue;
                }
                let rel = rel_path.to_string_lossy().replace('\\', "/");
                if !recursive && rel.contains('/') {
                    continue;
                }
                listener(event_type, Some(&rel));
            }
        })
        .map_err(|e| e.to_string())?;

        let mode =
            if options.recursive { notify::RecursiveMode::Recursive } else { notify::RecursiveMode::NonRecursive };
        notify::Watcher::watch(&mut watcher, &watch_root, mode).map_err(|e| e.to_string())?;

        Ok(Arc::new(NativeWatchHandle { closed, watcher: Mutex::new(Some(watcher)) }) as Arc<dyn WatchHandle>)
    })
}

// ── Explicit fallback polling WatchBackend ──

struct PollingStopSignal {
    closed: Mutex<bool>,
    cvar: Condvar,
}

impl PollingStopSignal {
    fn new() -> Self {
        Self { closed: Mutex::new(false), cvar: Condvar::new() }
    }

    fn close(&self) {
        let mut closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        *closed = true;
        self.cvar.notify_all();
    }

    fn is_closed(&self) -> bool {
        *self.closed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits up to `interval`, returning `true` if closed before or during the wait.
    fn wait_interval(&self, interval: Duration) -> bool {
        let guard = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = self.cvar.wait_timeout(guard, interval).unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

struct PollingWatchHandle {
    stop: Arc<PollingStopSignal>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WatchHandle for PollingWatchHandle {
    fn close(&self) {
        self.stop.close();
        // Detach the thread handle; the thread wakes immediately via Condvar and exits.
        drop(self.thread.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}

impl Drop for PollingWatchHandle {
    fn drop(&mut self) {
        self.stop.close();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PollEntrySig {
    len: u64,
    ino: u64,
    mtime_nanos: i128,
    ctime_nanos: i128,
    link_target: Option<PathBuf>,
    content_hash: Option<[u8; 32]>,
}

fn hash_small_file(path: &Path, len: u64) -> Option<[u8; 32]> {
    if len > 262_144 {
        return None;
    }
    std::fs::read(path).ok().map(|b| {
        let d = Sha256::digest(&b);
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&d);
        arr
    })
}

fn snapshot_folder_entries(folder: &Path, recursive: bool, stop: &PollingStopSignal) -> HashMap<String, PollEntrySig> {
    let mut out = HashMap::new();
    let mut stack = vec![folder.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        if stop.is_closed() {
            return out;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            if stop.is_closed() {
                return out;
            }
            seen += 1;
            if seen > DESIGN_WATCH_POLL_ENTRY_CAP {
                return out;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                // Observe symlinked files safely (never recurse into symlinked directories to avoid cycles).
                let link_target = std::fs::read_link(&path).ok();
                let rel = path.strip_prefix(folder).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                match std::fs::metadata(&path) {
                    Ok(target_meta) if target_meta.is_file() => {
                        let (mtime_nanos, ctime_nanos, ino) = poll_meta_sig(&target_meta);
                        let content_hash = hash_small_file(&path, target_meta.len());
                        out.insert(
                            rel,
                            PollEntrySig {
                                len: target_meta.len(),
                                ino,
                                mtime_nanos,
                                ctime_nanos,
                                link_target,
                                content_hash,
                            },
                        );
                    }
                    Ok(target_meta) if target_meta.is_dir() => {
                        // Record the symlink itself (without recursing) so retargeting/unlinking is seen.
                        let (mtime_nanos, ctime_nanos, ino) = poll_meta_sig(&meta);
                        out.insert(
                            rel,
                            PollEntrySig {
                                len: meta.len(),
                                ino,
                                mtime_nanos,
                                ctime_nanos,
                                link_target,
                                content_hash: None,
                            },
                        );
                    }
                    _ => {
                        // Dangling symlink: track link metadata/target so creating its target triggers a change.
                        let (mtime_nanos, ctime_nanos, ino) = poll_meta_sig(&meta);
                        out.insert(
                            rel,
                            PollEntrySig { len: 0, ino, mtime_nanos, ctime_nanos, link_target, content_hash: None },
                        );
                    }
                }
            } else if meta.is_dir() {
                if recursive {
                    stack.push(path);
                }
            } else if meta.is_file() {
                let rel = path.strip_prefix(folder).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                let (mtime_nanos, ctime_nanos, ino) = poll_meta_sig(&meta);
                let content_hash = hash_small_file(&path, meta.len());
                out.insert(
                    rel,
                    PollEntrySig { len: meta.len(), ino, mtime_nanos, ctime_nanos, link_target: None, content_hash },
                );
            }
        }
    }
    out
}

#[cfg(unix)]
fn poll_meta_sig(meta: &std::fs::Metadata) -> (i128, i128, u64) {
    use std::os::unix::fs::MetadataExt;
    let m = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
    let c = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
    (m, c, meta.ino())
}

#[cfg(not(unix))]
fn poll_meta_sig(meta: &std::fs::Metadata) -> (i128, i128, u64) {
    let m = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i128);
    (m, m, 0)
}

/// Real-filesystem polling watcher backend running on a dedicated OS thread with an explicit
/// `poll_interval`. Observes up to [`DESIGN_WATCH_POLL_ENTRY_CAP`] non-hidden entries per folder,
/// including symlinked files (without recursing into symlinked directories).
pub fn polling_watch_backend(poll_interval: Duration) -> WatchBackend {
    Arc::new(move |folder: &Path, options: WatchFolderOptions, listener: WatchListener| {
        let dir = folder.to_path_buf();
        if !dir.is_dir() {
            return Err("Folder does not exist.".to_owned());
        }
        let stop = Arc::new(PollingStopSignal::new());
        let stop_clone = Arc::clone(&stop);
        let initial = snapshot_folder_entries(&dir, options.recursive, &stop);
        let thread = std::thread::Builder::new()
            .name("aiden-design-watch".to_owned())
            .spawn(move || {
                let mut prev = initial;
                while !stop_clone.wait_interval(poll_interval) {
                    let next = snapshot_folder_entries(&dir, options.recursive, &stop_clone);
                    if stop_clone.is_closed() {
                        break;
                    }
                    let mut changed = Vec::new();
                    for (rel, sig) in &next {
                        if prev.get(rel) != Some(sig) {
                            changed.push(rel.clone());
                        }
                    }
                    for rel in prev.keys() {
                        if !next.contains_key(rel) {
                            changed.push(rel.clone());
                        }
                    }
                    prev = next;
                    for rel in changed {
                        if stop_clone.is_closed() {
                            break;
                        }
                        listener("change", Some(&rel));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(PollingWatchHandle { stop, thread: Mutex::new(Some(thread)) }) as Arc<dyn WatchHandle>)
    })
}

/// Default real-filesystem polling watcher backend ([`DESIGN_WATCH_POLL_INTERVAL_MS`] = 100 ms,
/// dedicated blocking OS thread, capped at [`DESIGN_WATCH_POLL_ENTRY_CAP`] entries per folder).
pub fn default_polling_watch_backend() -> WatchBackend {
    polling_watch_backend(Duration::from_millis(DESIGN_WATCH_POLL_INTERVAL_MS))
}
