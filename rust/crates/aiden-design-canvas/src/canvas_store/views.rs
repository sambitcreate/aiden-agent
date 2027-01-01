//! Per-chat design canvas views (`main/services/design-canvas/views.ts`).
//!
//! Tracks each chat's active page, per-page viewport history (bounded by `DesignCanvasLimits::PAGES`),
//! `focusId`, mounted/visible presence, and debounced per-workspace persistence (`<root>/<workspaceId>.json`).

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock, utf16_len};
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::schema::{DesignCanvas, DesignCanvasLimits, DesignViewport, is_design_chat_id};
use aiden_design_core::view::{DESIGN_FRESH_VIEWPORT, DesignChatView, DesignViewSize, parse_design_viewport};
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Object, Value};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, Notify, OnceCell};
use tokio::task::JoinHandle;

use crate::canvas_store::lazy_main::{DesignCanvasFlushableViews, FlushViewsOptions, wait_within_ms};
use crate::canvas_store::store::{BoxFuture, DesignCanvasStoreError, assert_design_canvas_workspace_id};

const MAX_PAGE_ID_CHARS: usize = 128;
const WRITE_DELAY_MS: u64 = 1_000;

/// What a mounting canvas reads back: page, viewport there, newest `focusId`, and all kept viewports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignKeptView {
    /// Active page id.
    pub page_id: String,
    /// Viewport on `page_id`.
    pub viewport: DesignViewport,
    /// Latest Aiden focus id.
    pub focus_id: u64,
    /// Per-page remembered viewports.
    pub viewports: IndexMap<String, DesignViewport>,
}

/// Callback checking whether the window showing a canvas is currently visible (not minimized/hidden).
pub type WindowShownFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Presence listener notified with `(workspace_id, visible_count)` whenever a workspace's count changes.
pub type PresenceListener = Arc<dyn Fn(&str, usize) + Send + Sync>;

/// Custom file reader hook for [`DesignCanvasViews`].
pub type ViewsReadTextFn = Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<String, ViewsReadError>> + Send + Sync>;

/// Error returned by [`ViewsReadTextFn`].
#[derive(Debug, Clone)]
pub enum ViewsReadError {
    /// File does not exist (`ENOENT`).
    NotFound,
    /// Other read error.
    Other(String),
}

/// Custom atomic JSON writer hook for [`DesignCanvasViews`].
pub type ViewsWriteJsonFn = Arc<dyn Fn(PathBuf, Value) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Options for [`DesignCanvasViews::new`].
#[derive(Default)]
pub struct DesignCanvasViewsOptions {
    /// Storage root for `<workspaceId>.json`. When `None`, views live in memory only.
    pub root: Option<Arc<dyn Fn() -> PathBuf + Send + Sync>>,
    /// Custom file reader (defaults to `tokio::fs::read_to_string`).
    pub read_file: Option<ViewsReadTextFn>,
    /// Custom JSON writer (defaults to atomic 0600/0700 write).
    pub write_json: Option<ViewsWriteJsonFn>,
    /// Debounce delay in milliseconds before flushing dirty views (defaults to 1 000 ms).
    pub write_delay_ms: Option<u64>,
    /// Error sink for load, write, and presence listener errors.
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Optional long-lived Tokio runtime handle for debounced persistence timers.
    pub runtime: Option<tokio::runtime::Handle>,
}

impl DesignCanvasViewsOptions {
    /// Convenience options backed by a directory on disk.
    pub fn for_root(root: impl Into<PathBuf>) -> Self {
        let dir = root.into();
        Self { root: Some(Arc::new(move || dir.clone())), ..Default::default() }
    }
}

#[derive(Clone)]
struct Entry {
    page_id: String,
    viewports: IndexMap<String, DesignViewport>,
    focus_id: u64,
    mounted: bool,
    visible: bool,
    window_shown: Option<WindowShownFn>,
    size: Option<DesignViewSize>,
}

struct WorkspaceState {
    entries: IndexMap<String, Entry>,
    dirty: bool,
    timer: Option<JoinHandle<()>>,
}

struct WorkspaceHandle {
    state: Mutex<WorkspaceState>,
    loaded: OnceCell<()>,
    write_mu: AsyncMutex<()>,
}

impl WorkspaceHandle {
    fn new() -> Self {
        Self {
            state: Mutex::new(WorkspaceState { entries: IndexMap::new(), dirty: false, timer: None }),
            loaded: OnceCell::new(),
            write_mu: AsyncMutex::new(()),
        }
    }
}

struct PendingTracker {
    count: AtomicUsize,
    notify: Notify,
}

impl PendingTracker {
    fn new() -> Self {
        Self { count: AtomicUsize::new(0), notify: Notify::new() }
    }
}

struct MutationGuard {
    tracker: Arc<PendingTracker>,
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        self.tracker.count.fetch_sub(1, Ordering::AcqRel);
        self.tracker.notify.notify_waiters();
    }
}

struct ViewsInner {
    root: Option<Arc<dyn Fn() -> PathBuf + Send + Sync>>,
    read_text: ViewsReadTextFn,
    write_json: ViewsWriteJsonFn,
    write_delay_ms: u64,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    workspaces: Mutex<HashMap<String, Arc<WorkspaceHandle>>>,
    removed: Mutex<HashSet<String>>,
    presence_listeners: Mutex<IndexMap<u64, PresenceListener>>,
    next_listener_id: AtomicU64,
    presence_seq: AtomicU64,
    announced: Mutex<HashMap<String, usize>>,
    pending_by_workspace: Mutex<HashMap<String, Arc<PendingTracker>>>,
    workspace_epoch: Mutex<HashMap<String, u64>>,
}

/// Main-process registry of every chat's view of its workspace canvas.
#[derive(Clone)]
pub struct DesignCanvasViews {
    inner: Arc<ViewsInner>,
}

impl Default for DesignCanvasViews {
    fn default() -> Self {
        Self::new(DesignCanvasViewsOptions::default())
    }
}

impl DesignCanvasViews {
    /// Creates a new `DesignCanvasViews` instance (in-memory if `options.root` is `None`).
    pub fn new(options: DesignCanvasViewsOptions) -> Self {
        let read_text = options.read_file.unwrap_or_else(|| {
            Arc::new(|file| {
                Box::pin(async move {
                    match tokio::fs::read_to_string(&file).await {
                        Ok(s) => Ok(s),
                        Err(e) if e.kind() == ErrorKind::NotFound => Err(ViewsReadError::NotFound),
                        Err(e) => Err(ViewsReadError::Other(e.to_string())),
                    }
                })
            })
        });
        let write_json = options.write_json.unwrap_or_else(|| {
            Arc::new(|file, value| {
                Box::pin(async move {
                    write_json_atomic(
                        &file,
                        &value,
                        WriteJson {
                            space: None,
                            trailing_newline: false,
                            write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
                        },
                    )
                    .map_err(|e| e.to_string())
                })
            })
        });
        let on_error = options.on_error.unwrap_or_else(|| Arc::new(|_| {}));
        let runtime = options.runtime.or_else(|| tokio::runtime::Handle::try_current().ok());
        Self {
            inner: Arc::new(ViewsInner {
                root: options.root,
                read_text,
                write_json,
                write_delay_ms: options.write_delay_ms.unwrap_or(WRITE_DELAY_MS),
                on_error,
                runtime: Mutex::new(runtime),
                workspaces: Mutex::new(HashMap::new()),
                removed: Mutex::new(HashSet::new()),
                presence_listeners: Mutex::new(IndexMap::new()),
                next_listener_id: AtomicU64::new(1),
                presence_seq: AtomicU64::new(0),
                announced: Mutex::new(HashMap::new()),
                pending_by_workspace: Mutex::new(HashMap::new()),
                workspace_epoch: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Creates a disk-backed views registry rooted at `root`.
    pub fn for_root(root: impl Into<PathBuf>) -> Self {
        Self::new(DesignCanvasViewsOptions::for_root(root))
    }

    /// Attaches a long-lived Tokio runtime handle for debounced view persistence timers.
    pub fn with_runtime(self, handle: tokio::runtime::Handle) -> Self {
        *self.inner.runtime.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        self
    }

    /// Returns the attached or captured long-lived Tokio runtime handle, if any.
    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.inner.runtime.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reports a mounted canvas's view. A report behind main's `focus_id` is ignored for view state,
    /// though it still marks the canvas mounted and updates visibility.
    pub async fn report(
        &self,
        chat_id: &str,
        workspace_id: &str,
        view: DesignChatView,
        focus_id: u64,
        visible: bool,
        window_shown: Option<WindowShownFn>,
    ) -> Result<(), DesignCanvasStoreError> {
        let _guard = self.enter_mutation(workspace_id);
        let ws = self.workspace(workspace_id).await?;
        let changed = {
            let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = st.entries.get_mut(chat_id)
                && focus_id < entry.focus_id
            {
                entry.mounted = true;
                entry.visible = visible;
                if let Some(ws_fn) = window_shown {
                    entry.window_shown = Some(ws_fn);
                }
                false
            } else {
                let entry = st.entries.entry(chat_id.to_owned()).or_insert_with(|| Entry {
                    page_id: view.page_id.clone(),
                    viewports: IndexMap::new(),
                    focus_id: 0,
                    mounted: true,
                    visible,
                    window_shown: None,
                    size: None,
                });
                entry.page_id = view.page_id.clone();
                remember(entry, &view.page_id, view.viewport);
                entry.focus_id = entry.focus_id.max(focus_id);
                entry.mounted = true;
                entry.visible = visible;
                if let Some(ws_fn) = window_shown {
                    entry.window_shown = Some(ws_fn);
                }
                entry.size = view.size;
                true
            }
        };
        if changed {
            self.mark_changed(workspace_id, &ws);
        }
        self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        self.announce(workspace_id);
        Ok(())
    }

    /// Marks the chat's canvas as unmounted while keeping its page and viewports.
    pub fn unmount(&self, chat_id: &str) {
        let affected: Vec<String> = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids = Vec::new();
            for (ws_id, ws) in workspaces.iter() {
                let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = st.entries.get_mut(chat_id) {
                    entry.mounted = false;
                    entry.visible = false;
                    ids.push(ws_id.clone());
                }
            }
            ids
        };
        if !affected.is_empty() {
            self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        }
        for ws_id in affected {
            self.announce(&ws_id);
        }
    }

    /// How many chats currently show `workspace_id`'s canvas (mounted, pane visible, and window shown).
    pub fn visible(&self, workspace_id: &str) -> usize {
        let ws = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.get(workspace_id).cloned()
        };
        let Some(ws) = ws else {
            return 0;
        };
        let entries: Vec<(bool, bool, Option<WindowShownFn>)> = {
            let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            st.entries.values().map(|e| (e.mounted, e.visible, e.window_shown.clone())).collect()
        };
        entries
            .into_iter()
            .filter(|(mounted, visible, win)| *mounted && *visible && win.as_ref().is_none_or(|f| f()))
            .count()
    }

    /// Re-evaluates and announces visible counts across all workspaces after a window visibility change.
    pub fn window_changed(&self) {
        self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        let ids: Vec<String> = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.keys().cloned().collect()
        };
        for ws_id in ids {
            self.announce(&ws_id);
        }
    }

    /// Subscribes to workspace visible-count transitions. Returns an unsubscribe closure.
    pub fn on_presence(&self, listener: PresenceListener) -> Box<dyn FnOnce() + Send> {
        let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut listeners = self.inner.presence_listeners.lock().unwrap_or_else(|e| e.into_inner());
            listeners.insert(id, listener);
        }
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            let mut listeners = inner.presence_listeners.lock().unwrap_or_else(|e| e.into_inner());
            listeners.shift_remove(&id);
        })
    }

    /// Aiden shows `page_id` to `chat_id`. Returns the new `focusId`, or `None` if `still_owned` returned `false`.
    pub async fn show_page<'a>(
        &self,
        chat_id: &str,
        workspace_id: &str,
        page_id: &str,
        still_owned: Option<Box<dyn FnOnce() -> BoxFuture<'a, bool> + Send + 'a>>,
    ) -> Result<Option<u64>, DesignCanvasStoreError> {
        let _guard = self.enter_mutation(workspace_id);
        let ws = self.workspace(workspace_id).await?;
        if let Some(check) = still_owned
            && !check().await
        {
            return Ok(None);
        }
        let focus_id = {
            let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.entries.entry(chat_id.to_owned()).or_insert_with(|| Entry {
                page_id: page_id.to_owned(),
                viewports: IndexMap::new(),
                focus_id: 0,
                mounted: false,
                visible: false,
                window_shown: None,
                size: None,
            });
            entry.page_id = page_id.to_owned();
            entry.focus_id += 1;
            entry.focus_id
        };
        self.mark_changed(workspace_id, &ws);
        Ok(Some(focus_id))
    }

    /// The chat's current view (page, viewport, and optional on-screen size).
    pub async fn get(
        &self,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<Option<DesignChatView>, DesignCanvasStoreError> {
        let ws = self.workspace(workspace_id).await?;
        let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.entries.get(chat_id) else {
            return Ok(None);
        };
        let viewport = entry.viewports.get(&entry.page_id).copied().unwrap_or(DESIGN_FRESH_VIEWPORT);
        Ok(Some(DesignChatView { page_id: entry.page_id.clone(), viewport, size: entry.size }))
    }

    /// Per-page viewport map for `chat_id` in `workspace_id`.
    pub async fn viewports(
        &self,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<IndexMap<String, DesignViewport>, DesignCanvasStoreError> {
        let ws = self.workspace(workspace_id).await?;
        let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.entries.get(chat_id).map(|e| e.viewports.clone()).unwrap_or_default())
    }

    /// Kept view and newest `focusId` for a mounting canvas.
    pub async fn kept(
        &self,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<Option<DesignKeptView>, DesignCanvasStoreError> {
        let ws = self.workspace(workspace_id).await?;
        let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.entries.get(chat_id) else {
            return Ok(None);
        };
        let viewport = entry.viewports.get(&entry.page_id).copied().unwrap_or(DESIGN_FRESH_VIEWPORT);
        Ok(Some(DesignKeptView {
            page_id: entry.page_id.clone(),
            viewport,
            focus_id: entry.focus_id,
            viewports: entry.viewports.clone(),
        }))
    }

    /// Pages every other chat on `workspace_id` was last on.
    pub async fn page_ids_of(
        &self,
        workspace_id: &str,
        except_chat_id: &str,
    ) -> Result<HashSet<String>, DesignCanvasStoreError> {
        let ws = self.workspace(workspace_id).await?;
        let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut page_ids = HashSet::new();
        for (chat_id, entry) in &st.entries {
            if chat_id != except_chat_id {
                page_ids.insert(entry.page_id.clone());
            }
        }
        Ok(page_ids)
    }

    /// How many chats have `workspace_id`'s canvas open.
    pub fn mounted(&self, workspace_id: &str) -> usize {
        let ws = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.get(workspace_id).cloned()
        };
        let Some(ws) = ws else {
            return 0;
        };
        let st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.values().filter(|e| e.mounted).count()
    }

    /// Marks every canvas unmounted while keeping every chat's page and viewports.
    pub fn unmount_all(&self) {
        let ids: Vec<String> = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (ws_id, ws) in workspaces.iter() {
                let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                for entry in st.entries.values_mut() {
                    entry.mounted = false;
                    entry.visible = false;
                }
                out.push(ws_id.clone());
            }
            out
        };
        if !ids.is_empty() {
            self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        }
        for ws_id in ids {
            self.announce(&ws_id);
        }
    }

    /// Drops `chat_id`'s view from `workspace_id` (and any other loaded workspace).
    pub async fn forget(&self, chat_id: &str, workspace_id: &str) -> Result<(), DesignCanvasStoreError> {
        let _guard = self.enter_mutation(workspace_id);
        let ws = self.workspace(workspace_id).await?;
        let deleted = {
            let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            st.entries.shift_remove(chat_id).is_some()
        };
        if deleted {
            self.mark_changed(workspace_id, &ws);
        }
        let other_ids: Vec<String> = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids = Vec::new();
            for (other_id, other) in workspaces.iter() {
                let mut st = other.state.lock().unwrap_or_else(|e| e.into_inner());
                st.entries.shift_remove(chat_id);
                ids.push(other_id.clone());
            }
            ids
        };
        if !other_ids.is_empty() {
            self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        }
        for other_id in other_ids {
            self.announce(&other_id);
        }
        Ok(())
    }

    /// Removes `workspace_id`'s views file and prevents any further writes to it.
    pub async fn remove_workspace(&self, workspace_id: &str) -> Result<(), DesignCanvasStoreError> {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.enter_mutation(workspace_id);
        {
            let mut removed = self.inner.removed.lock().unwrap_or_else(|e| e.into_inner());
            removed.insert(workspace_id.to_owned());
        }
        self.bump_epoch(workspace_id);
        let existing = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.get(workspace_id).cloned()
        };
        if let Some(ws) = existing {
            {
                let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(timer) = st.timer.take() {
                    timer.abort();
                }
                st.dirty = false;
            }
            // Wait for any in-flight write to complete before deleting the file.
            let _write_guard = ws.write_mu.lock().await;
        }
        {
            let mut workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.remove(workspace_id);
        }
        self.inner.presence_seq.fetch_add(1, Ordering::AcqRel);
        self.announce(workspace_id);
        if let Some(file) = self.file(workspace_id) {
            match tokio::fs::remove_file(&file).await {
                Ok(()) => {}
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
            }
        }
        Ok(())
    }

    /// Flushes every pending view change now, independently per workspace so a hung load never
    /// blocks unrelated workspaces.
    pub async fn flush(&self, options: FlushViewsOptions) -> Result<(), String> {
        let clock = SystemClock::new();
        let deadline = options.drain_budget_ms.map(|ms| clock.monotonic() + Duration::from_millis(ms));
        let mut flushed: HashSet<String> = HashSet::new();
        loop {
            let next_ids: Vec<String> = {
                let ws_keys: Vec<String> = {
                    let guard = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
                    guard.keys().cloned().collect()
                };
                let pending_keys: Vec<String> = {
                    let guard = self.inner.pending_by_workspace.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .iter()
                        .filter(|(_, tracker)| tracker.count.load(Ordering::Acquire) > 0)
                        .map(|(k, _)| k.clone())
                        .collect()
                };
                let mut combined = HashSet::new();
                for k in ws_keys.into_iter().chain(pending_keys) {
                    if !flushed.contains(&k) {
                        combined.insert(k);
                    }
                }
                combined.into_iter().collect()
            };
            if next_ids.is_empty() {
                return Ok(());
            }
            for id in &next_ids {
                flushed.insert(id.clone());
            }
            self.flush_workspaces_concurrent(&next_ids, clock, deadline).await;
            if deadline.is_some_and(|d| clock.monotonic() >= d) {
                return Ok(());
            }
        }
    }

    async fn flush_workspaces_concurrent(&self, targets: &[String], clock: SystemClock, deadline: Option<Duration>) {
        let mut set = tokio::task::JoinSet::new();
        for ws_id in targets {
            let this = self.clone();
            let id = ws_id.clone();
            set.spawn(async move {
                this.flush_workspace(&id, clock, deadline).await;
            });
        }
        while set.join_next().await.is_some() {}
    }

    async fn flush_workspace(&self, workspace_id: &str, clock: SystemClock, deadline: Option<Duration>) {
        let existing = {
            let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            workspaces.get(workspace_id).cloned()
        };
        if let Some(ref ws) = existing {
            let is_dirty = {
                let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.dirty {
                    if let Some(timer) = st.timer.take() {
                        timer.abort();
                    }
                    true
                } else {
                    false
                }
            };
            if is_dirty {
                self.write_workspace(workspace_id, ws).await;
            }
        }

        loop {
            let tracker = {
                let pending = self.inner.pending_by_workspace.lock().unwrap_or_else(|e| e.into_inner());
                pending.get(workspace_id).cloned()
            };
            if let Some(tracker) = tracker
                && tracker.count.load(Ordering::Acquire) > 0
            {
                let notified = tracker.notify.notified();
                if tracker.count.load(Ordering::Acquire) > 0 {
                    match deadline {
                        None => {
                            notified.await;
                            continue;
                        }
                        Some(d) => {
                            let rem = remaining_ms(&clock, d);
                            if rem > 0 && wait_within_ms(notified, rem).await {
                                continue;
                            }
                        }
                    }
                }
            }

            let ws = {
                let workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
                workspaces.get(workspace_id).cloned()
            };
            let Some(ws) = ws else {
                return;
            };
            let epoch_before = self.epoch_of(workspace_id);
            {
                let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(timer) = st.timer.take() {
                    timer.abort();
                }
            }
            self.write_workspace(workspace_id, &ws).await;

            let has_pending = {
                let pending = self.inner.pending_by_workspace.lock().unwrap_or_else(|e| e.into_inner());
                pending.get(workspace_id).is_some_and(|t| t.count.load(Ordering::Acquire) > 0)
            };
            let epoch_changed = self.epoch_of(workspace_id) != epoch_before;
            if !has_pending && !epoch_changed {
                return;
            }
            if deadline.is_some_and(|d| clock.monotonic() >= d) {
                let still_dirty = {
                    let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
                    if epoch_changed && st.dirty {
                        if let Some(timer) = st.timer.take() {
                            timer.abort();
                        }
                        true
                    } else {
                        false
                    }
                };
                if still_dirty {
                    self.write_workspace(workspace_id, &ws).await;
                }
                return;
            }
        }
    }

    fn announce(&self, workspace_id: &str) {
        loop {
            let seq_before = self.inner.presence_seq.load(Ordering::Acquire);
            let count = self.visible(workspace_id);
            let changed = {
                let mut announced = self.inner.announced.lock().unwrap_or_else(|e| e.into_inner());
                // Re-read if another visibility change landed while we were computing `visible`.
                if self.inner.presence_seq.load(Ordering::Acquire) != seq_before {
                    continue;
                }
                let prev = announced.get(workspace_id).copied().unwrap_or(0);
                if prev == count {
                    false
                } else {
                    if count == 0 {
                        announced.remove(workspace_id);
                    } else {
                        announced.insert(workspace_id.to_owned(), count);
                    }
                    true
                }
            };
            if !changed {
                return;
            }
            let listeners: Vec<PresenceListener> = {
                let guard = self.inner.presence_listeners.lock().unwrap_or_else(|e| e.into_inner());
                guard.values().cloned().collect()
            };
            for listener in listeners {
                let ws_id = workspace_id.to_owned();
                if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    listener(&ws_id, count);
                })) {
                    let msg = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "presence listener panicked".to_owned());
                    (self.inner.on_error)(msg);
                }
            }
            if self.inner.presence_seq.load(Ordering::Acquire) == seq_before {
                return;
            }
        }
    }

    fn enter_mutation(&self, workspace_id: &str) -> MutationGuard {
        let tracker = {
            let mut pending = self.inner.pending_by_workspace.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(pending.entry(workspace_id.to_owned()).or_insert_with(|| Arc::new(PendingTracker::new())))
        };
        tracker.count.fetch_add(1, Ordering::AcqRel);
        MutationGuard { tracker }
    }

    fn bump_epoch(&self, workspace_id: &str) {
        let mut epochs = self.inner.workspace_epoch.lock().unwrap_or_else(|e| e.into_inner());
        let entry = epochs.entry(workspace_id.to_owned()).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    fn epoch_of(&self, workspace_id: &str) -> u64 {
        let epochs = self.inner.workspace_epoch.lock().unwrap_or_else(|e| e.into_inner());
        epochs.get(workspace_id).copied().unwrap_or(0)
    }

    async fn workspace(&self, workspace_id: &str) -> Result<Arc<WorkspaceHandle>, DesignCanvasStoreError> {
        assert_design_canvas_workspace_id(workspace_id)?;
        let ws = {
            let mut workspaces = self.inner.workspaces.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(workspaces.entry(workspace_id.to_owned()).or_insert_with(|| Arc::new(WorkspaceHandle::new())))
        };
        ws.loaded
            .get_or_init(|| async {
                self.load_workspace(workspace_id, &ws).await;
            })
            .await;
        Ok(ws)
    }

    async fn load_workspace(&self, workspace_id: &str, ws: &WorkspaceHandle) {
        let Some(file) = self.file(workspace_id) else {
            return;
        };
        if self.is_removed(workspace_id) {
            return;
        }
        let text = match (self.inner.read_text)(file).await {
            Ok(t) => t,
            Err(ViewsReadError::NotFound) => return,
            Err(ViewsReadError::Other(err)) => {
                (self.inner.on_error)(err);
                return;
            }
        };
        let raw = match aiden_json::parse(&text) {
            Ok(v) => v,
            Err(err) => {
                (self.inner.on_error)(err.to_string());
                return;
            }
        };
        let Some(obj) = raw.as_object() else {
            return;
        };
        let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        for (chat_id, value) in obj.iter() {
            if is_design_chat_id(chat_id)
                && !st.entries.contains_key(chat_id.as_str())
                && let Some(entry) = parse_stored_entry(value)
            {
                st.entries.insert(chat_id.clone(), entry);
            }
        }
    }

    fn is_removed(&self, workspace_id: &str) -> bool {
        let removed = self.inner.removed.lock().unwrap_or_else(|e| e.into_inner());
        removed.contains(workspace_id)
    }

    fn mark_changed(&self, workspace_id: &str, ws: &Arc<WorkspaceHandle>) {
        if self.inner.root.is_none() || self.is_removed(workspace_id) {
            return;
        }
        self.bump_epoch(workspace_id);
        let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dirty = true;
        if st.timer.as_ref().is_some_and(JoinHandle::is_finished) {
            st.timer = None;
        }
        if st.timer.is_some() {
            return;
        }
        let handle = self
            .inner
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok());
        if let Some(handle) = handle {
            let this = self.clone();
            let ws_clone = Arc::clone(ws);
            let ws_id = workspace_id.to_owned();
            let delay = Duration::from_millis(self.inner.write_delay_ms);
            st.timer = Some(handle.spawn(async move {
                tokio::time::sleep(delay).await;
                {
                    let mut st = ws_clone.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.timer = None;
                }
                this.write_workspace(&ws_id, &ws_clone).await;
            }));
        }
    }

    async fn write_workspace(&self, workspace_id: &str, ws: &WorkspaceHandle) {
        let _write_guard = ws.write_mu.lock().await;
        let Some(file) = self.file(workspace_id) else {
            return;
        };
        if self.is_removed(workspace_id) {
            return;
        }
        let snapshot: Option<Value> = {
            let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.dirty {
                None
            } else {
                st.dirty = false;
                let mut root_obj = Object::new();
                for (chat_id, entry) in &st.entries {
                    let mut vps = Object::new();
                    for (pid, vp) in &entry.viewports {
                        if let Ok(vp_val) = aiden_json::to_value(vp) {
                            vps.insert(pid.as_str(), vp_val);
                        }
                    }
                    let mut entry_obj = Object::new();
                    entry_obj.insert("pageId", Value::from(entry.page_id.as_str()));
                    entry_obj.insert("viewports", Value::Object(vps));
                    entry_obj.insert("focusId", Value::Number(entry.focus_id as f64));
                    root_obj.insert(chat_id.as_str(), Value::Object(entry_obj));
                }
                Some(Value::Object(root_obj))
            }
        };
        let Some(stored) = snapshot else {
            return;
        };
        if let Err(err) = (self.inner.write_json)(file, stored).await {
            let mut st = ws.state.lock().unwrap_or_else(|e| e.into_inner());
            st.dirty = true;
            (self.inner.on_error)(err);
        }
    }

    fn file(&self, workspace_id: &str) -> Option<PathBuf> {
        self.inner.root.as_ref().map(|root_fn| root_fn().join(format!("{workspace_id}.json")))
    }
}

impl DesignCanvasFlushableViews for DesignCanvasViews {
    fn flush(&self, options: FlushViewsOptions) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(DesignCanvasViews::flush(self, options))
    }
}

fn remember(entry: &mut Entry, page_id: &str, viewport: DesignViewport) {
    entry.viewports.shift_remove(page_id);
    entry.viewports.insert(page_id.to_owned(), viewport);
    while entry.viewports.len() > DesignCanvasLimits::PAGES {
        entry.viewports.shift_remove_index(0);
    }
}

fn parse_stored_entry(value: &Value) -> Option<Entry> {
    let obj = value.as_object()?;
    let page_id = obj.get("pageId")?.as_str()?;
    let page_len = utf16_len(page_id);
    if page_len == 0 || page_len > MAX_PAGE_ID_CHARS {
        return None;
    }
    let focus_id = match obj.get("focusId").and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= ((1u64 << 53) - 1) as f64 => n as u64,
        _ => 0,
    };
    let mut entry = Entry {
        page_id: page_id.to_owned(),
        viewports: IndexMap::new(),
        focus_id,
        mounted: false,
        visible: false,
        window_shown: None,
        size: None,
    };
    if let Some(viewports) = obj.get("viewports").and_then(Value::as_object) {
        for (page, raw) in viewports.iter() {
            let plen = utf16_len(page);
            if plen > 0
                && plen <= MAX_PAGE_ID_CHARS
                && let Some(vp) = parse_design_viewport(Some(raw))
            {
                remember(&mut entry, page, vp);
            }
        }
    }
    Some(entry)
}

fn remaining_ms(clock: &SystemClock, deadline: Duration) -> u64 {
    let dur = deadline.saturating_sub(clock.monotonic());
    u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

// ── DesignTurnPages ──

/// Options for [`design_turn_pages`].
#[derive(Clone, Default)]
pub struct DesignTurnPagesOptions {
    /// Views registry, if main keeps views.
    pub views: Option<DesignCanvasViews>,
    /// Chat id for this turn.
    pub chat_id: String,
    /// Optional view state attached to the person's message.
    pub message: Option<DesignViewState>,
    /// When true, the kept view takes precedence over `message.page_id`.
    pub prefer_kept_view: bool,
}

/// Snapshot resolver returned by [`DesignTurnPages::resolver`].
#[derive(Clone)]
pub struct DesignTurnPageResolver {
    chat_id: String,
    shown: Option<String>,
    message_page_id: Option<String>,
    message_size: Option<DesignViewSize>,
    kept_page_id: Option<String>,
    kept_size: Option<DesignViewSize>,
    viewports: IndexMap<String, DesignViewport>,
    prefer_kept_view: bool,
}

impl DesignTurnPageResolver {
    /// Resolves the turn's view against `doc` without awaiting.
    pub fn resolve(&self, doc: &DesignCanvas) -> DesignChatView {
        let exists = |pid: Option<&str>| -> Option<String> {
            let id = pid?;
            doc.pages.iter().any(|p| p.id == id).then(|| id.to_owned())
        };
        let claim = doc.chat_pages.get(&self.chat_id).map(String::as_str);
        let order: [Option<&str>; 4] = if self.prefer_kept_view {
            [self.shown.as_deref(), self.kept_page_id.as_deref(), self.message_page_id.as_deref(), claim]
        } else {
            [self.shown.as_deref(), self.message_page_id.as_deref(), self.kept_page_id.as_deref(), claim]
        };
        let page_id = order
            .into_iter()
            .find_map(exists)
            .unwrap_or_else(|| doc.pages.first().map(|p| p.id.clone()).unwrap_or_default());
        let viewport = self.viewports.get(&page_id).copied().unwrap_or(DESIGN_FRESH_VIEWPORT);
        let size = self.message_size.or(self.kept_size);
        DesignChatView { page_id, viewport, size }
    }
}

/// Resolves which page a chat's Aiden turn works on.
#[derive(Clone)]
pub struct DesignTurnPages {
    views: Option<DesignCanvasViews>,
    chat_id: String,
    message: Option<DesignViewState>,
    prefer_kept_view: bool,
    shown: Arc<Mutex<Option<String>>>,
}

impl DesignTurnPages {
    /// Reads what main keeps for the chat in `workspace_id` once and returns a synchronous resolver.
    pub async fn resolver(&self, workspace_id: &str) -> Result<DesignTurnPageResolver, DesignCanvasStoreError> {
        let kept = match &self.views {
            Some(v) => v.get(&self.chat_id, workspace_id).await?,
            None => None,
        };
        let viewports = match &self.views {
            Some(v) => v.viewports(&self.chat_id, workspace_id).await?,
            None => IndexMap::new(),
        };
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Ok(DesignTurnPageResolver {
            chat_id: self.chat_id.clone(),
            shown,
            message_page_id: self.message.as_ref().and_then(|m| m.page_id.clone()),
            message_size: self.message.as_ref().and_then(|m| m.view_size),
            kept_page_id: kept.as_ref().map(|k| k.page_id.clone()),
            kept_size: kept.as_ref().and_then(|k| k.size),
            viewports,
            prefer_kept_view: self.prefer_kept_view,
        })
    }

    /// The chat's view for this turn on a page that exists in `doc`.
    pub async fn view(&self, doc: &DesignCanvas, workspace_id: &str) -> Result<DesignChatView, DesignCanvasStoreError> {
        Ok(self.resolver(workspace_id).await?.resolve(doc))
    }

    /// The page the turn works on before the kept view is asked: the one Aiden showed last, else the
    /// one the message was sent from.
    pub fn turn_page_id(&self) -> Option<String> {
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner()).clone();
        shown.or_else(|| self.message.as_ref().and_then(|m| m.page_id.clone()))
    }

    /// Aiden shows `page_id`: later calls in the turn work on it. Returns `focusId` if views are kept.
    pub async fn show<'a>(
        &self,
        workspace_id: &str,
        page_id: &str,
        still_owned: Option<Box<dyn FnOnce() -> BoxFuture<'a, bool> + Send + 'a>>,
    ) -> Result<Option<u64>, DesignCanvasStoreError> {
        {
            let mut guard = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(page_id.to_owned());
        }
        match &self.views {
            Some(v) => v.show_page(&self.chat_id, workspace_id, page_id, still_owned).await,
            None => Ok(None),
        }
    }
}

/// Creates a [`DesignTurnPages`] resolver for one turn (or entry).
pub fn design_turn_pages(options: DesignTurnPagesOptions) -> DesignTurnPages {
    DesignTurnPages {
        views: options.views,
        chat_id: options.chat_id,
        message: options.message,
        prefer_kept_view: options.prefer_kept_view,
        shown: Arc::new(Mutex::new(None)),
    }
}
