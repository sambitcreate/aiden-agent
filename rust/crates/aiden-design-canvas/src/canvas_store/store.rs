//! Workspace design canvas documents (`main/services/design-canvas/store.ts`).
//!
//! `<root>/<workspaceId>.json`, one atomic 0600 file per workspace, shared by every chat of that
//! workspace. Every read and write for a workspace runs on that workspace's FIFO chain, so a
//! compare-and-swap save and an Aiden-side `update` never interleave.
//!
//! Pre-v3 per-chat canvases are moved aside to a sibling `<root>-v2-backup` folder on first access
//! when `.layout-v3` is absent, using a write-ahead `.layout-v3.pending` pointer so an
//! interruption never loses the one-time backup notice. Cleanup paths (`update_if_v3`, `delete`,
//! `workspace_ids`) never trigger layout migration.

use aiden_core::{Clock, SystemClock};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_design_core::chat_pages::{DeletedPage, deleted_claims, merge_saved_chat_pages};
use aiden_design_core::schema::{
    DesignCanvas, DesignCanvasParseResult, empty_design_canvas, is_design_chat_id, parse_design_canvas,
    with_removed_app_routes, with_removed_component_cards,
};
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Value, json};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

/// IPC channel name broadcast when a workspace's canvas changes.
pub const DESIGN_CANVAS_UPDATED_CHANNEL: &str = "designCanvas:updated";

/// Marker written once the folder holds only v3 workspace canvases.
pub const DESIGN_CANVAS_LAYOUT_MARKER: &str = ".layout-v3";

/// Write-ahead pointer written before moving pre-v3 entries so an interruption never loses the notice.
pub const DESIGN_CANVAS_BACKUP_PENDING: &str = ".layout-v3.pending";

/// A canvas holds at most 4 000 frames and 2 000 comments; anything past 16 MiB is not ours.
pub const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

/// Deleted pages with claims or a `namedFor` remembered per workspace; the oldest go first.
const DELETED_PAGES_LIMIT: usize = 200;

/// Broadcast on `designCanvas:updated` after a save or an Aiden edit lands on a workspace's canvas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignCanvasUpdated {
    /// Workspace whose canvas changed.
    pub workspace_id: String,
    /// Chat whose action made the change.
    pub chat_id: String,
    /// New stored revision.
    pub revision: u64,
    /// Optional turn id grouping an Aiden reply's changes into one undo step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aiden_turn: Option<String>,
    /// Optional undo step id for a person-initiated main-side edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

/// Result of a compare-and-swap save.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignCanvasSaveResult {
    /// Save landed at `revision`. `chat_pages` and `named_for` are populated only when merge changed them.
    Ok {
        /// New stored revision.
        revision: u64,
        /// Authoritative `chatPages` if merge changed what was sent.
        chat_pages: Option<IndexMap<String, String>>,
        /// Authoritative page-id -> chat-id `namedFor` map if merge changed what was sent.
        named_for: Option<IndexMap<String, String>>,
    },
    /// Base revision was stale; returns the stored document.
    Conflict {
        /// Current stored canvas document.
        doc: DesignCanvas,
    },
    /// The chat moved to another workspace while the save was in flight.
    Moved {
        /// The chat's new workspace id.
        workspace_id: String,
    },
    /// Validation or size check rejected the document.
    Invalid {
        /// Human-readable validation issues.
        issues: Vec<String>,
    },
}

/// Errors produced by [`DesignCanvasStore`] and [`DesignChatCanvases`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DesignCanvasStoreError {
    /// Invalid chat id.
    #[error("Invalid chat id.")]
    InvalidChatId,
    /// Invalid workspace id.
    #[error("Invalid workspace id.")]
    InvalidWorkspaceId,
    /// Invalid canvas revision.
    #[error("Invalid canvas revision.")]
    InvalidRevision,
    /// The chat or workspace is no longer available.
    #[error("{0}")]
    Unavailable(String),
    /// A mutation returned an invalid canvas document.
    #[error("The canvas update is invalid: {0}")]
    InvalidUpdate(String),
    /// The serialized canvas exceeded `max_document_bytes`.
    #[error("The canvas is too large to save.")]
    TooLarge,
    /// A caller-supplied `before_write` hook rejected the write.
    #[error("{0}")]
    BeforeWrite(String),
    /// Filesystem or serialization error.
    #[error("{0}")]
    Io(String),
}

impl DesignCanvasStoreError {
    /// True when this error represents [`DesignCanvasUnavailableError`].
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }
}

/// `isWorkspaceArtifactWorkspaceId`: `^[A-Za-z0-9_-]{1,128}$`.
pub fn is_workspace_artifact_workspace_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates a chat id for canvas operations.
pub fn assert_design_canvas_chat_id(chat_id: &str) -> Result<(), DesignCanvasStoreError> {
    if is_design_chat_id(chat_id) { Ok(()) } else { Err(DesignCanvasStoreError::InvalidChatId) }
}

/// Validates a workspace id for canvas operations.
pub fn assert_design_canvas_workspace_id(workspace_id: &str) -> Result<(), DesignCanvasStoreError> {
    if is_workspace_artifact_workspace_id(workspace_id) {
        Ok(())
    } else {
        Err(DesignCanvasStoreError::InvalidWorkspaceId)
    }
}

/// Boxed async future type for pluggable store callbacks.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Custom atomic JSON writer hook (matching `writeJson` / `writeMarkerJson` options in TS).
pub type StoreWriteJsonFn = Arc<dyn Fn(PathBuf, Value) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Options for [`DesignCanvasStore::new`].
pub struct DesignCanvasStoreOptions {
    /// Returns the root folder holding workspace canvas files.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Optional custom writer for canvas JSON documents (default: atomic 0600/0700 write).
    pub write_json: Option<StoreWriteJsonFn>,
    /// Optional custom writer for `.layout-v3` marker JSON (default: atomic 0600/0700 write).
    pub write_marker_json: Option<StoreWriteJsonFn>,
    /// Optional byte ceiling for canvas documents (default: 16 MiB).
    pub max_document_bytes: Option<usize>,
}

impl DesignCanvasStoreOptions {
    /// Convenience constructor using default atomic writers and 16 MiB cap.
    pub fn for_root(root: impl Into<PathBuf>) -> Self {
        let path = root.into();
        Self {
            root: Arc::new(move || path.clone()),
            write_json: None,
            write_marker_json: None,
            max_document_bytes: None,
        }
    }
}

/// Hook run on the workspace's serialization chain right before writing.
pub type BeforeWriteHook<'a> = Box<dyn FnOnce() -> BoxFuture<'a, Result<(), DesignCanvasStoreError>> + Send + 'a>;

/// Async liveness check for chats referenced by a restored page's `namedFor`.
pub type ChatsLiveHook<'a> = Box<dyn FnOnce(Vec<String>) -> BoxFuture<'a, Result<HashSet<String>, String>> + Send + 'a>;

/// Listener notified with the exact written document after a save commits.
pub type OnCommittedHook<'a> = Box<dyn FnOnce(DesignCanvas) + Send + 'a>;

/// Options for [`DesignCanvasStore::save`] and [`DesignCanvasStore::save_value`].
#[derive(Default)]
pub struct SaveOptions<'a> {
    /// App routes (`appRouteKey`) removed by undo (not recorded in `removedAppRoutes`).
    pub undone_routes: HashSet<String>,
    /// Component cards (`componentCardKey`) removed by undo (not recorded in `removedComponentCards`).
    pub undone_cards: HashSet<String>,
    /// Check run on the workspace's chain right before writing; error aborts the write.
    pub before_write: Option<BeforeWriteHook<'a>>,
    /// Listener notified once the write lands (never fails the save).
    pub on_committed: Option<OnCommittedHook<'a>>,
    /// Liveness predicate asked only for chats whose restored page carried `namedFor`.
    pub chats_live: Option<ChatsLiveHook<'a>>,
}

/// Options for [`DesignCanvasStore::update`] and [`DesignCanvasStore::update_if_v3`].
#[derive(Default)]
pub struct UpdateOptions<'a> {
    /// Check run on the workspace's chain right before writing; error aborts the write.
    pub before_write: Option<BeforeWriteHook<'a>>,
    /// Marks a person-initiated change through main so removed routes/cards are remembered.
    pub by_person: bool,
}

#[derive(Default)]
struct StoreMemory {
    /// Per workspace: page id -> `DeletedPage` (insertion-ordered so oldest evicts first).
    deleted_pages: HashMap<String, IndexMap<String, DeletedPage>>,
    /// Per workspace: chats that some page is `namedFor` as of the last read/write.
    named_for: HashMap<String, HashSet<String>>,
    /// Whether the pre-v3 backup notice has been checked and cleared/absent.
    notice_checked: bool,
}

/// Workspace design canvas store (`<root>/<workspaceId>.json`).
pub struct DesignCanvasStore {
    root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    write_json: StoreWriteJsonFn,
    write_marker_json: StoreWriteJsonFn,
    max_document_bytes: usize,
    /// Per-workspace FIFO async locks (pruned automatically once idle).
    chains: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Coordinates one-time v2 backup migration across concurrent first accesses.
    layout_mu: AsyncMutex<bool>,
    /// Serializes one-time consumption of the pre-v3 backup notice.
    notice_mu: AsyncMutex<()>,
    memory: Mutex<StoreMemory>,
    /// Optional long-lived Tokio runtime handle for synchronous trait bridges.
    runtime: Option<tokio::runtime::Handle>,
}

struct WorkspaceChainRelease<'a> {
    store: &'a DesignCanvasStore,
    workspace_id: String,
    lock: Option<Arc<AsyncMutex<()>>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for WorkspaceChainRelease<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        drop(self.lock.take());
        let mut map = self.store.chains.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arc) = map.get(&self.workspace_id)
            && Arc::strong_count(arc) == 1
        {
            map.remove(&self.workspace_id);
        }
    }
}

impl DesignCanvasStore {
    /// Creates a new canvas store with the given options.
    pub fn new(options: DesignCanvasStoreOptions) -> Self {
        let default_writer = default_write_json_fn();
        Self {
            root: options.root,
            write_json: options.write_json.unwrap_or_else(|| Arc::clone(&default_writer)),
            write_marker_json: options.write_marker_json.unwrap_or(default_writer),
            max_document_bytes: options.max_document_bytes.unwrap_or(MAX_DOCUMENT_BYTES),
            chains: Mutex::new(HashMap::new()),
            layout_mu: AsyncMutex::new(false),
            notice_mu: AsyncMutex::new(()),
            memory: Mutex::new(StoreMemory::default()),
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }

    /// Creates a store rooted at `root` with default atomic writers and 16 MiB cap.
    pub fn for_root(root: impl Into<PathBuf>) -> Self {
        Self::new(DesignCanvasStoreOptions::for_root(root))
    }

    /// Attaches a long-lived Tokio runtime handle used by synchronous `aiden-chats` bridges.
    pub fn with_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.runtime = Some(handle);
        self
    }

    /// Returns the attached or captured long-lived Tokio runtime handle, if any.
    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime.clone()
    }

    /// Number of workspaces currently holding an active serialization chain lock.
    pub fn active_chain_count(&self) -> usize {
        self.chains.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The workspace's canvas, or `empty_design_canvas()` when missing or unreadable.
    pub async fn get(&self, workspace_id: &str) -> Result<DesignCanvas, DesignCanvasStoreError> {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.ensure_layout().await?;
        self.read(workspace_id).await
    }

    /// Stores `doc` as `base_revision + 1` if `base_revision` is still the stored revision.
    pub async fn save(
        &self,
        workspace_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'_>,
    ) -> Result<DesignCanvasSaveResult, DesignCanvasStoreError> {
        let value = aiden_json::to_value(doc).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        self.save_value(workspace_id, value, base_revision, options).await
    }

    /// Compare-and-swap save accepting a raw JSON [`Value`] (for untrusted / invalid-doc callers).
    pub async fn save_value(
        &self,
        workspace_id: &str,
        mut doc_value: Value,
        base_revision: u64,
        options: SaveOptions<'_>,
    ) -> Result<DesignCanvasSaveResult, DesignCanvasStoreError> {
        assert_design_canvas_workspace_id(workspace_id)?;
        if base_revision >= (1u64 << 53) {
            return Err(DesignCanvasStoreError::InvalidRevision);
        }
        if let Some(obj) = doc_value.as_object_mut() {
            obj.insert("revision", Value::Number(base_revision as f64));
        }
        let parsed = match parse_design_canvas(&doc_value) {
            DesignCanvasParseResult::Ok { doc, .. } => doc,
            DesignCanvasParseResult::Err { issues } => {
                return Ok(DesignCanvasSaveResult::Invalid { issues });
            }
        };
        let too_large_result =
            || DesignCanvasSaveResult::Invalid { issues: vec!["The canvas is too large to save.".to_owned()] };
        if self.too_large(&parsed)? {
            return Ok(too_large_result());
        }

        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.ensure_layout().await?;

        let current = self.read(workspace_id).await?;
        if current.revision != base_revision {
            return Ok(DesignCanvasSaveResult::Conflict { doc: current });
        }
        let revision = base_revision + 1;
        let deleted = self.deleted_of(workspace_id);
        let live_filter = self.liveness_for(&current, &parsed, &deleted, options.chats_live).await?;
        let is_live_closure;
        let is_live_ref: Option<&dyn Fn(&str) -> bool> = match live_filter {
            Some((asked, live)) => {
                is_live_closure = move |chat_id: &str| !asked.contains(chat_id) || live.contains(chat_id);
                Some(&is_live_closure)
            }
            None => None,
        };
        let merged = merge_saved_chat_pages(&current, &parsed, &deleted, is_live_ref);
        let mut with_rev = merged.doc;
        with_rev.revision = revision;
        let with_routes = with_removed_app_routes(&current, &with_rev, true, &options.undone_routes);
        let doc = with_removed_component_cards(&current, &with_routes, true, &options.undone_cards);
        if self.too_large(&doc)? {
            return Ok(too_large_result());
        }
        if let Some(before_write) = options.before_write {
            before_write().await?;
        }
        self.write(workspace_id, &doc).await?;
        if let Some(on_committed) = options.on_committed {
            let doc_clone = doc.clone();
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                on_committed(doc_clone);
            })));
        }
        self.forget_restored(workspace_id, &merged.restored);
        self.remember(workspace_id, &removed_page_ids(&current, &doc), merged.deleted_now);
        if !merged.changed {
            return Ok(DesignCanvasSaveResult::Ok { revision, chat_pages: None, named_for: None });
        }
        let named_for: IndexMap<String, String> =
            doc.pages.iter().filter_map(|p| p.named_for.as_ref().map(|nf| (p.id.clone(), nf.clone()))).collect();
        Ok(DesignCanvasSaveResult::Ok { revision, chat_pages: Some(doc.chat_pages), named_for: Some(named_for) })
    }

    /// Applies `mutate` to the latest canvas and stores the result at the next revision.
    pub async fn update<F>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<DesignCanvas, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> DesignCanvas,
    {
        self.update_try(workspace_id, |doc| Ok(mutate(doc)), options).await
    }

    /// Fallible variant of [`Self::update`] allowing the mutator to abort cleanly without writing.
    pub async fn update_try<F, E>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<DesignCanvas, E>
    where
        F: FnOnce(DesignCanvas) -> Result<DesignCanvas, E>,
        E: From<DesignCanvasStoreError>,
    {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.ensure_layout().await?;
        self.run_update_try(workspace_id, mutate, options).await
    }

    /// Variant of [`Self::update`] accepting a raw [`Value`] result (for testing invalid mutations).
    pub async fn update_value<F>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<DesignCanvas, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> Value,
    {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.ensure_layout().await?;
        let current = self.read(workspace_id).await?;
        let mut next = mutate(current.clone());
        let revision = current.revision + 1;
        if let Some(obj) = next.as_object_mut() {
            obj.insert("revision", Value::Number(revision as f64));
        }
        let parsed = match parse_design_canvas(&next) {
            DesignCanvasParseResult::Ok { doc, .. } => doc,
            DesignCanvasParseResult::Err { issues } => {
                return Err(DesignCanvasStoreError::InvalidUpdate(issues.join(" ")));
            }
        };
        self.finish_update(workspace_id, &current, parsed, options).await
    }

    /// Like [`Self::update`], but no-ops cleanly returning `Ok(None)` when `.layout-v3` is absent.
    pub async fn update_if_v3<F>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<Option<DesignCanvas>, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> DesignCanvas,
    {
        self.update_if_v3_try(workspace_id, |doc| Ok(mutate(doc)), options).await
    }

    /// Fallible variant of [`Self::update_if_v3`].
    pub async fn update_if_v3_try<F, E>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<Option<DesignCanvas>, E>
    where
        F: FnOnce(DesignCanvas) -> Result<DesignCanvas, E>,
        E: From<DesignCanvasStoreError>,
    {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.wait_layout_if_inflight().await;
        if !self.has_v3_layout().await? {
            return Ok(None);
        }
        let doc = self.run_update_try(workspace_id, mutate, options).await?;
        Ok(Some(doc))
    }

    async fn run_update_try<F, E>(
        &self,
        workspace_id: &str,
        mutate: F,
        options: UpdateOptions<'_>,
    ) -> Result<DesignCanvas, E>
    where
        F: FnOnce(DesignCanvas) -> Result<DesignCanvas, E>,
        E: From<DesignCanvasStoreError>,
    {
        let current = self.read(workspace_id).await?;
        let mut next = mutate(current.clone())?;
        next.revision = current.revision + 1;
        let next_value = aiden_json::to_value(&next).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        let parsed = match parse_design_canvas(&next_value) {
            DesignCanvasParseResult::Ok { doc, .. } => doc,
            DesignCanvasParseResult::Err { issues } => {
                return Err(DesignCanvasStoreError::InvalidUpdate(issues.join(" ")).into());
            }
        };
        let saved = self.finish_update(workspace_id, &current, parsed, options).await?;
        Ok(saved)
    }

    async fn finish_update(
        &self,
        workspace_id: &str,
        current: &DesignCanvas,
        parsed: DesignCanvas,
        options: UpdateOptions<'_>,
    ) -> Result<DesignCanvas, DesignCanvasStoreError> {
        let empty = HashSet::new();
        let with_routes = with_removed_app_routes(current, &parsed, options.by_person, &empty);
        let doc = with_removed_component_cards(current, &with_routes, options.by_person, &empty);
        if self.too_large(&doc)? {
            return Err(DesignCanvasStoreError::TooLarge);
        }
        if let Some(before_write) = options.before_write {
            before_write().await?;
        }
        self.write(workspace_id, &doc).await?;
        self.remember(workspace_id, &removed_page_ids(current, &doc), deleted_claims(current, &doc));
        Ok(doc)
    }

    /// Workspaces that have a canvas file. Returns empty when `.layout-v3` is absent.
    pub async fn workspace_ids(&self) -> Result<Vec<String>, DesignCanvasStoreError> {
        self.wait_layout_if_inflight().await;
        if !self.has_v3_layout().await? {
            return Ok(Vec::new());
        }
        let root = (self.root)();
        let mut entries = match tokio::fs::read_dir(&root).await {
            Ok(rd) => rd,
            Err(e) if is_missing(&e) => return Ok(Vec::new()),
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        };
        let mut ids = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|e| DesignCanvasStoreError::Io(e.to_string()))? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = name.strip_suffix(".json")
                && is_workspace_artifact_workspace_id(stem)
            {
                ids.push(stem.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Chats some page of the workspace's canvas is made for, as of the last read/write; `None` until the first.
    pub fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        let mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        mem.named_for.get(workspace_id).cloned()
    }

    /// Ensures v3 layout and returns the sibling backup folder path once when pre-v3 files were moved aside.
    pub async fn consume_v2_backup_notice<'a>(
        &self,
        can_deliver: Option<Box<dyn Fn() -> BoxFuture<'a, bool> + Send + Sync + 'a>>,
    ) -> Result<Option<String>, DesignCanvasStoreError> {
        self.ensure_layout().await?;
        {
            let mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            if mem.notice_checked {
                return Ok(None);
            }
        }
        let _guard = self.notice_mu.lock().await;
        {
            let mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            if mem.notice_checked {
                return Ok(None);
            }
        }
        let marker = (self.root)().join(DESIGN_CANVAS_LAYOUT_MARKER);
        let raw_bytes = match tokio::fs::read(&marker).await {
            Ok(bytes) => bytes,
            Err(e) if is_missing(&e) => return Ok(None),
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        };
        let raw = String::from_utf8_lossy(&raw_bytes);
        let trimmed = raw.trim();
        if !trimmed.starts_with('{') {
            self.set_notice_checked(true);
            return Ok(None);
        }
        let Ok(parsed) = aiden_json::parse(trimmed) else {
            self.set_notice_checked(true);
            return Ok(None);
        };
        let Some(obj) = parsed.as_object() else {
            self.set_notice_checked(true);
            return Ok(None);
        };
        let notice_pending = obj.get("noticePending").and_then(Value::as_bool) == Some(true);
        let backup_dir = obj.get("backupDir").and_then(Value::as_str).filter(|s| !s.is_empty());
        let Some(backup_dir) = (if notice_pending { backup_dir } else { None }) else {
            self.set_notice_checked(true);
            return Ok(None);
        };
        let backup_dir = backup_dir.to_owned();
        if let Some(ref check) = can_deliver
            && !check().await
        {
            return Ok(None);
        }
        (self.write_marker_json)(marker.clone(), json!({ "backupDir": backup_dir, "noticePending": false }))
            .await
            .map_err(DesignCanvasStoreError::Io)?;
        if let Some(ref check) = can_deliver
            && !check().await
        {
            (self.write_marker_json)(marker, json!({ "backupDir": backup_dir, "noticePending": true }))
                .await
                .map_err(DesignCanvasStoreError::Io)?;
            return Ok(None);
        }
        self.set_notice_checked(true);
        Ok(Some(backup_dir))
    }

    /// Removes the workspace's canvas file and any set-aside corrupt copies. Missing or pre-v3 is fine.
    pub async fn delete(&self, workspace_id: &str) -> Result<(), DesignCanvasStoreError> {
        assert_design_canvas_workspace_id(workspace_id)?;
        let _guard = self.acquire_workspace_lock(workspace_id).await;
        self.wait_layout_if_inflight().await;
        if !self.has_v3_layout().await? {
            return Ok(());
        }
        {
            let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            mem.named_for.remove(workspace_id);
        }
        let file = self.file(workspace_id);
        remove_file_if_present(&file).await?;
        let prefix = format!("{workspace_id}.json.corrupt-");
        let root = (self.root)();
        match tokio::fs::read_dir(&root).await {
            Ok(mut rd) => {
                while let Some(entry) = rd.next_entry().await.map_err(|e| DesignCanvasStoreError::Io(e.to_string()))? {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&prefix) {
                        remove_file_if_present(&root.join(&name)).await?;
                    }
                }
            }
            Err(e) if is_missing(&e) => {}
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        }
        // Only once the files are gone: a delete that fails leaves the canvas, so undo still needs the record.
        {
            let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            mem.deleted_pages.remove(workspace_id);
        }
        Ok(())
    }

    fn set_notice_checked(&self, checked: bool) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        mem.notice_checked = checked;
    }

    async fn acquire_workspace_lock(&self, workspace_id: &str) -> WorkspaceChainRelease<'_> {
        let lock = {
            let mut map = self.chains.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(map.entry(workspace_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
        };
        let mut release = WorkspaceChainRelease {
            store: self,
            workspace_id: workspace_id.to_owned(),
            lock: Some(Arc::clone(&lock)),
            guard: None,
        };
        let guard = lock.lock_owned().await;
        release.guard = Some(guard);
        release.lock = None;
        release
    }

    async fn liveness_for(
        &self,
        current: &DesignCanvas,
        saved: &DesignCanvas,
        deleted: &IndexMap<String, DeletedPage>,
        chats_live: Option<ChatsLiveHook<'_>>,
    ) -> Result<Option<(HashSet<String>, HashSet<String>)>, DesignCanvasStoreError> {
        let Some(chats_live) = chats_live else {
            return Ok(None);
        };
        let stored: HashSet<&str> = current.pages.iter().map(|p| p.id.as_str()).collect();
        let mut asked = HashSet::new();
        for page in &saved.pages {
            if stored.contains(page.id.as_str()) {
                continue;
            }
            if let Some(ref nf) = page.named_for
                && deleted.get(&page.id).and_then(|d| d.named_for.as_deref()) == Some(nf.as_str())
            {
                asked.insert(nf.clone());
            }
        }
        if asked.is_empty() {
            return Ok(None);
        }
        let ids: Vec<String> = asked.iter().cloned().collect();
        let live = chats_live(ids).await.map_err(DesignCanvasStoreError::Io)?;
        Ok(Some((asked, live)))
    }

    fn deleted_of(&self, workspace_id: &str) -> IndexMap<String, DeletedPage> {
        let mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        mem.deleted_pages.get(workspace_id).cloned().unwrap_or_default()
    }

    fn remember(&self, workspace_id: &str, removed: &[String], deleted: IndexMap<String, DeletedPage>) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = mem.deleted_pages.get_mut(workspace_id) {
            for page_id in removed {
                record.shift_remove(page_id);
            }
        }
        if deleted.is_empty() {
            if mem.deleted_pages.get(workspace_id).is_some_and(IndexMap::is_empty) {
                mem.deleted_pages.remove(workspace_id);
            }
            return;
        }
        let record = mem.deleted_pages.entry(workspace_id.to_owned()).or_default();
        for (page_id, entry) in deleted {
            record.shift_remove(&page_id);
            record.insert(page_id, entry);
        }
        while record.len() > DELETED_PAGES_LIMIT {
            record.shift_remove_index(0);
        }
    }

    fn forget_restored(&self, workspace_id: &str, restored: &IndexMap<String, DeletedPage>) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        let Some(record) = mem.deleted_pages.get_mut(workspace_id) else {
            return;
        };
        for (page_id, given) in restored {
            let remove_entry = if let Some(entry) = record.get_mut(page_id) {
                for chat_id in given.claims.keys() {
                    entry.claims.shift_remove(chat_id);
                }
                if given.named_for.is_some() && entry.named_for == given.named_for {
                    entry.named_for = None;
                }
                entry.claims.is_empty() && entry.named_for.is_none()
            } else {
                false
            };
            if remove_entry {
                record.shift_remove(page_id);
            }
        }
        if record.is_empty() {
            mem.deleted_pages.remove(workspace_id);
        }
    }

    fn file(&self, workspace_id: &str) -> PathBuf {
        (self.root)().join(format!("{workspace_id}.json"))
    }

    async fn read(&self, workspace_id: &str) -> Result<DesignCanvas, DesignCanvasStoreError> {
        let doc = self.read_file(workspace_id).await?;
        self.note_named(workspace_id, &doc);
        Ok(doc)
    }

    async fn read_file(&self, workspace_id: &str) -> Result<DesignCanvas, DesignCanvasStoreError> {
        let file = self.file(workspace_id);
        let meta = match tokio::fs::metadata(&file).await {
            Ok(m) => m,
            Err(e) if is_missing(&e) => return Ok(empty_design_canvas()),
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        };
        if !meta.is_file() {
            return Ok(empty_design_canvas());
        }
        if meta.len() > self.max_document_bytes as u64 {
            return self.set_aside(workspace_id).await;
        }
        let bytes = match tokio::fs::read(&file).await {
            Ok(b) => b,
            Err(e) if is_missing(&e) => return Ok(empty_design_canvas()),
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        };
        if bytes.len() > self.max_document_bytes {
            return self.set_aside(workspace_id).await;
        }
        let text = String::from_utf8_lossy(&bytes);
        let Ok(value) = aiden_json::parse(&text) else {
            return self.set_aside(workspace_id).await;
        };
        match parse_design_canvas(&value) {
            DesignCanvasParseResult::Ok { doc, .. } => Ok(doc),
            DesignCanvasParseResult::Err { .. } => self.set_aside(workspace_id).await,
        }
    }

    async fn set_aside(&self, workspace_id: &str) -> Result<DesignCanvas, DesignCanvasStoreError> {
        let file = self.file(workspace_id);
        let aside = PathBuf::from(format!("{}.corrupt-{}", file.display(), now_ms()));
        match tokio::fs::rename(&file, &aside).await {
            Ok(()) => {}
            Err(e) if is_missing(&e) => {}
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        }
        Ok(empty_design_canvas())
    }

    fn too_large(&self, doc: &DesignCanvas) -> Result<bool, DesignCanvasStoreError> {
        let value = aiden_json::to_value(doc).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        let text = aiden_json::to_string(&value);
        Ok(text.len() > self.max_document_bytes)
    }

    async fn write(&self, workspace_id: &str, doc: &DesignCanvas) -> Result<(), DesignCanvasStoreError> {
        let value = aiden_json::to_value(doc).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        (self.write_json)(self.file(workspace_id), value).await.map_err(DesignCanvasStoreError::Io)?;
        self.note_named(workspace_id, doc);
        Ok(())
    }

    fn note_named(&self, workspace_id: &str, doc: &DesignCanvas) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        let set: HashSet<String> = doc.pages.iter().filter_map(|p| p.named_for.clone()).collect();
        mem.named_for.insert(workspace_id.to_owned(), set);
    }

    async fn has_v3_layout(&self) -> Result<bool, DesignCanvasStoreError> {
        let marker = (self.root)().join(DESIGN_CANVAS_LAYOUT_MARKER);
        match tokio::fs::metadata(&marker).await {
            Ok(_) => Ok(true),
            Err(e) if is_missing(&e) => Ok(false),
            Err(e) => Err(DesignCanvasStoreError::Io(e.to_string())),
        }
    }

    async fn wait_layout_if_inflight(&self) {
        let _guard = self.layout_mu.lock().await;
    }

    async fn ensure_layout(&self) -> Result<(), DesignCanvasStoreError> {
        let mut done = self.layout_mu.lock().await;
        if *done {
            return Ok(());
        }
        self.backup_old_layout().await?;
        *done = true;
        Ok(())
    }

    async fn backup_old_layout(&self) -> Result<(), DesignCanvasStoreError> {
        let root = (self.root)();
        let marker = root.join(DESIGN_CANVAS_LAYOUT_MARKER);
        let pending = root.join(DESIGN_CANVAS_BACKUP_PENDING);
        match tokio::fs::metadata(&marker).await {
            Ok(_) => {
                drop(remove_file_if_present(&pending).await);
                return Ok(());
            }
            Err(e) if is_missing(&e) => {}
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        }

        let resumed_backup_dir = read_pending_backup_dir(&pending).await;
        let names = match tokio::fs::read_dir(&root).await {
            Ok(mut rd) => {
                let mut out = Vec::new();
                while let Some(entry) = rd.next_entry().await.map_err(|e| DesignCanvasStoreError::Io(e.to_string()))? {
                    out.push(entry.file_name().to_string_lossy().into_owned());
                }
                out
            }
            Err(e) if is_missing(&e) => Vec::new(),
            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
        };
        let legacy: Vec<String> = names
            .into_iter()
            .filter(|name| name != DESIGN_CANVAS_LAYOUT_MARKER && name != DESIGN_CANVAS_BACKUP_PENDING)
            .collect();

        if resumed_backup_dir.is_some() || !legacy.is_empty() {
            let allocated_now = resumed_backup_dir.is_none();
            let backup_dir: PathBuf = match resumed_backup_dir {
                Some(dir) => {
                    create_private_dir_all(&dir)?;
                    dir
                }
                None => {
                    let parent = root.parent().unwrap_or_else(|| Path::new("."));
                    let base = format!("{}-v2-backup", root.file_name().unwrap_or_default().to_string_lossy());
                    create_private_dir_all(parent)?;
                    let mut allocated = None;
                    for attempt in 0..20usize {
                        let suffix = match attempt {
                            0 => String::new(),
                            1 => format!("-{}", now_ms()),
                            _ => format!("-{}-{attempt}", now_ms()),
                        };
                        let candidate = parent.join(format!("{base}{suffix}"));
                        match create_private_dir_new(&candidate) {
                            Ok(()) => {
                                allocated = Some(candidate);
                                break;
                            }
                            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                            Err(e) => return Err(DesignCanvasStoreError::Io(e.to_string())),
                        }
                    }
                    let Some(dir) = allocated else {
                        return Err(DesignCanvasStoreError::Io(
                            "Could not allocate a backup folder for pre-v3 design canvases.".to_owned(),
                        ));
                    };
                    let dir_str = dir.to_string_lossy().into_owned();
                    write_private_json_atomic(&pending, &json!({ "backupDir": dir_str }))?;
                    dir
                }
            };

            for (moved, name) in legacy.iter().enumerate() {
                if let Err(err) = move_entry(&root.join(name), &backup_dir.join(name)).await {
                    if allocated_now && moved == 0 {
                        drop(remove_file_if_present(&pending).await);
                        drop(tokio::fs::remove_dir(&backup_dir).await);
                    }
                    return Err(err);
                }
            }
            create_private_dir_all(&root)?;
            let backup_str = backup_dir.to_string_lossy().into_owned();
            write_private_json_atomic(&marker, &json!({ "backupDir": backup_str, "noticePending": true }))?;
            drop(remove_file_if_present(&pending).await);
            self.set_notice_checked(false);
            return Ok(());
        }

        create_private_dir_all(&root)?;
        write_private_empty_file(&marker)?;
        Ok(())
    }
}

fn default_write_json_fn() -> StoreWriteJsonFn {
    Arc::new(|target, value| {
        Box::pin(async move { write_private_json_atomic(&target, &value).map_err(|e| e.to_string()) })
    })
}

fn write_private_json_atomic(target: &Path, value: &Value) -> Result<(), DesignCanvasStoreError> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        create_private_dir_all(parent)?;
    }
    write_json_atomic(
        target,
        value,
        WriteJson {
            space: None,
            trailing_newline: false,
            write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
        },
    )
    .map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    set_private_file_mode(target);
    Ok(())
}

fn write_private_empty_file(target: &Path) -> Result<(), DesignCanvasStoreError> {
    std::fs::write(target, b"").map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    set_private_file_mode(target);
    Ok(())
}

fn create_private_dir_all(dir: &Path) -> Result<(), DesignCanvasStoreError> {
    let existed = dir.exists();
    std::fs::create_dir_all(dir).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    if !existed {
        set_private_dir_mode(dir);
    }
    Ok(())
}

fn create_private_dir_new(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)?;
    set_private_dir_mode(dir);
    Ok(())
}

#[cfg(unix)]
fn set_private_dir_mode(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    drop(std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)));
}

#[cfg(not(unix))]
fn set_private_dir_mode(_dir: &Path) {}

#[cfg(unix)]
fn set_private_file_mode(file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    drop(std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)));
}

#[cfg(not(unix))]
fn set_private_file_mode(_file: &Path) {}

async fn read_pending_backup_dir(pending_path: &Path) -> Option<PathBuf> {
    let raw_bytes = tokio::fs::read(pending_path).await.ok()?;
    let raw = String::from_utf8_lossy(&raw_bytes);
    let parsed = aiden_json::parse(&raw).ok()?;
    let dir = parsed.as_object()?.get("backupDir")?.as_str()?;
    if dir.is_empty() { None } else { Some(PathBuf::from(dir)) }
}

async fn move_entry(from: &Path, to: &Path) -> Result<(), DesignCanvasStoreError> {
    match tokio::fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            copy_recursive(from, to)?;
            let meta = std::fs::symlink_metadata(from).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
            if meta.is_dir() {
                tokio::fs::remove_dir_all(from).await.map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
            } else {
                remove_file_if_present(from).await?;
            }
            Ok(())
        }
        Err(e) => Err(DesignCanvasStoreError::Io(e.to_string())),
    }
}

#[cfg(unix)]
fn create_symlink_verbatim(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_symlink_verbatim(target: &Path, link: &Path) -> std::io::Result<()> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

fn copy_recursive(from: &Path, to: &Path) -> Result<(), DesignCanvasStoreError> {
    let meta = std::fs::symlink_metadata(from).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        create_symlink_verbatim(&target, to).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    } else if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
        for entry in std::fs::read_dir(from).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))? {
            let entry = entry.map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(from, to).map_err(|e| DesignCanvasStoreError::Io(e.to_string()))?;
    }
    Ok(())
}

async fn remove_file_if_present(path: &Path) -> Result<(), DesignCanvasStoreError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if is_missing(&e) => Ok(()),
        Err(e) => Err(DesignCanvasStoreError::Io(e.to_string())),
    }
}

fn removed_page_ids(before: &DesignCanvas, after: &DesignCanvas) -> Vec<String> {
    let kept: HashSet<&str> = after.pages.iter().map(|p| p.id.as_str()).collect();
    before.pages.iter().filter(|p| !kept.contains(p.id.as_str())).map(|p| p.id.clone()).collect()
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn now_ms() -> u128 {
    u128::try_from(SystemClock::new().now_ms()).unwrap_or(0)
}

// ── DesignChatCanvases ──

/// Result of reading or updating a chat's workspace canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignChatCanvasRead {
    /// Canvas document.
    pub doc: DesignCanvas,
    /// Workspace id whose canvas was used.
    pub workspace_id: String,
}

/// Result of saving a chat's workspace canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignChatCanvasSave {
    /// Compare-and-swap save result.
    pub result: DesignCanvasSaveResult,
    /// Workspace id whose canvas was used.
    pub workspace_id: String,
}

/// Backend surface required by [`DesignChatCanvases`] (implemented by [`DesignCanvasStore`] and test doubles).
pub trait ChatCanvasesStoreBackend: Send + Sync {
    /// Reads a workspace's canvas.
    fn get<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>>;
    /// Compare-and-swap save.
    fn save<'a>(
        &'a self,
        workspace_id: &'a str,
        doc: &'a DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvasSaveResult, DesignCanvasStoreError>>;
    /// Serialized read-modify-write.
    fn update<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>>;
    /// Serialized read-modify-write that no-ops when `.layout-v3` is absent.
    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>>;
    /// Cached `namedFor` chat ids for `workspace_id`.
    fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        let _ = workspace_id;
        None
    }
    /// Consumes the one-time v2 backup notice.
    fn consume_v2_backup_notice<'a>(
        &'a self,
        can_deliver: Option<Box<dyn Fn() -> BoxFuture<'a, bool> + Send + Sync + 'a>>,
    ) -> BoxFuture<'a, Result<Option<String>, DesignCanvasStoreError>> {
        let _ = can_deliver;
        Box::pin(async { Ok(None) })
    }
}

impl ChatCanvasesStoreBackend for DesignCanvasStore {
    fn get<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        Box::pin(DesignCanvasStore::get(self, workspace_id))
    }

    fn save<'a>(
        &'a self,
        workspace_id: &'a str,
        doc: &'a DesignCanvas,
        base_revision: u64,
        options: SaveOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvasSaveResult, DesignCanvasStoreError>> {
        Box::pin(DesignCanvasStore::save(self, workspace_id, doc, base_revision, options))
    }

    fn update<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<DesignCanvas, DesignCanvasStoreError>> {
        Box::pin(DesignCanvasStore::update_try(self, workspace_id, mutate, options))
    }

    fn update_if_v3<'a>(
        &'a self,
        workspace_id: &'a str,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        options: UpdateOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<DesignCanvas>, DesignCanvasStoreError>> {
        Box::pin(DesignCanvasStore::update_if_v3_try(self, workspace_id, mutate, options))
    }

    fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        DesignCanvasStore::named_chats(self, workspace_id)
    }

    fn consume_v2_backup_notice<'a>(
        &'a self,
        can_deliver: Option<Box<dyn Fn() -> BoxFuture<'a, bool> + Send + Sync + 'a>>,
    ) -> BoxFuture<'a, Result<Option<String>, DesignCanvasStoreError>> {
        Box::pin(DesignCanvasStore::consume_v2_backup_notice(self, can_deliver))
    }
}

/// Callback resolving a chat id to its workspace id (or `None` when gone).
pub type WorkspaceIdOfFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// Callback checking whether a workspace record still exists.
pub type WorkspaceExistsFn = Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>;

/// Callback checking whether a chat is still live in `workspace_id`.
pub type ChatIsLiveFn = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;

/// Options for [`DesignChatCanvases::new`].
pub struct DesignChatCanvasesOptions {
    /// Underlying workspace canvas store.
    pub store: Arc<dyn ChatCanvasesStoreBackend>,
    /// Resolves a chat id to its workspace id.
    pub workspace_id_of: WorkspaceIdOfFn,
    /// Optional workspace existence check (refuses removed workspaces).
    pub workspace_exists: Option<WorkspaceExistsFn>,
    /// Optional chat liveness check for restored `namedFor` pages.
    pub chat_is_live: Option<ChatIsLiveFn>,
}

/// Options for [`DesignChatCanvases::save`].
#[derive(Default)]
pub struct ChatSaveOptions<'a> {
    /// App routes removed by undo.
    pub undone_routes: HashSet<String>,
    /// Component cards removed by undo.
    pub undone_cards: HashSet<String>,
    /// Caller-resolved workspace id.
    pub workspace_id: Option<String>,
    /// Commit listener.
    pub on_committed: Option<OnCommittedHook<'a>>,
}

/// Options for [`DesignChatCanvases::update`] and [`DesignChatCanvases::update_if_v3`].
#[derive(Default)]
pub struct ChatUpdateOptions<'a> {
    /// Optional pre-write check.
    pub before_write: Option<BeforeWriteHook<'a>>,
    /// Caller-resolved workspace id.
    pub workspace_id: Option<String>,
    /// Marks a person-initiated change through main.
    pub by_person: bool,
}

/// The workspace canvas store seen through chats.
pub struct DesignChatCanvases {
    store: Arc<dyn ChatCanvasesStoreBackend>,
    resolve_workspace: WorkspaceIdOfFn,
    workspace_exists: Option<WorkspaceExistsFn>,
    chat_is_live: Option<ChatIsLiveFn>,
}

impl DesignChatCanvases {
    /// Creates a new chat-scoped view over a workspace canvas store.
    pub fn new(options: DesignChatCanvasesOptions) -> Self {
        Self {
            store: options.store,
            resolve_workspace: options.workspace_id_of,
            workspace_exists: options.workspace_exists,
            chat_is_live: options.chat_is_live,
        }
    }

    /// The chat's workspace id, or `None` when the chat is gone.
    pub async fn workspace_id_of(&self, chat_id: &str) -> Result<Option<String>, DesignCanvasStoreError> {
        assert_design_canvas_chat_id(chat_id)?;
        Ok((self.resolve_workspace)(chat_id.to_owned()).await)
    }

    /// Cached chats that a page of `workspace_id`'s canvas is made for.
    pub fn named_chats(&self, workspace_id: &str) -> Option<HashSet<String>> {
        self.store.named_chats(workspace_id)
    }

    /// Consumes the one-time pre-v3 backup notice.
    pub async fn consume_v2_backup_notice<'a>(
        &'a self,
        can_deliver: Option<Box<dyn Fn() -> BoxFuture<'a, bool> + Send + Sync + 'a>>,
    ) -> Result<Option<String>, DesignCanvasStoreError> {
        self.store.consume_v2_backup_notice(can_deliver).await
    }

    /// Reads the chat's workspace canvas.
    pub async fn get(
        &self,
        chat_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<DesignChatCanvasRead, DesignCanvasStoreError> {
        let ws = self.workspace_for(chat_id, workspace_id).await?;
        let doc = self.store.get(&ws).await?;
        Ok(DesignChatCanvasRead { doc, workspace_id: ws })
    }

    /// Compare-and-swap save through a chat.
    pub async fn save(
        &self,
        chat_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        options: ChatSaveOptions<'_>,
    ) -> Result<DesignChatCanvasSave, DesignCanvasStoreError> {
        let ws = self.workspace_for(chat_id, options.workspace_id.as_deref()).await?;
        let exists_fn = self.workspace_exists.clone();
        let ws_for_exists = ws.clone();
        let before_write: BeforeWriteHook<'_> = Box::new(move || {
            Box::pin(async move {
                if let Some(check) = exists_fn
                    && !check(ws_for_exists).await
                {
                    return Err(DesignCanvasStoreError::Unavailable(
                        "This workspace is no longer available.".to_owned(),
                    ));
                }
                Ok(())
            })
        });
        let chats_live: Option<ChatsLiveHook<'_>> = self.chat_is_live.clone().map(|ask| {
            let ws_live = ws.clone();
            let hook: ChatsLiveHook<'_> = Box::new(move |chat_ids: Vec<String>| {
                Box::pin(async move {
                    let mut live = HashSet::new();
                    for id in chat_ids {
                        if ask(id.clone(), ws_live.clone()).await? {
                            live.insert(id);
                        }
                    }
                    Ok(live)
                })
            });
            hook
        });
        let result = self
            .store
            .save(
                &ws,
                doc,
                base_revision,
                SaveOptions {
                    undone_routes: options.undone_routes,
                    undone_cards: options.undone_cards,
                    before_write: Some(before_write),
                    on_committed: options.on_committed,
                    chats_live,
                },
            )
            .await?;
        Ok(DesignChatCanvasSave { result, workspace_id: ws })
    }

    /// Serialized update through a chat.
    pub async fn update<F>(
        &self,
        chat_id: &str,
        mutate: F,
        options: ChatUpdateOptions<'_>,
    ) -> Result<DesignChatCanvasRead, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> DesignCanvas + Send,
    {
        self.update_try(chat_id, |doc| Ok(mutate(doc)), options).await
    }

    /// Fallible serialized update through a chat.
    pub async fn update_try<F>(
        &self,
        chat_id: &str,
        mutate: F,
        options: ChatUpdateOptions<'_>,
    ) -> Result<DesignChatCanvasRead, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send,
    {
        let ws = self.workspace_for(chat_id, options.workspace_id.as_deref()).await?;
        let exists_fn = self.workspace_exists.clone();
        let ws_for_exists = ws.clone();
        let user_before = options.before_write;
        let before_write: BeforeWriteHook<'_> = Box::new(move || {
            Box::pin(async move {
                if let Some(check) = exists_fn
                    && !check(ws_for_exists).await
                {
                    return Err(DesignCanvasStoreError::Unavailable(
                        "This workspace is no longer available.".to_owned(),
                    ));
                }
                if let Some(bw) = user_before {
                    bw().await?;
                }
                Ok(())
            })
        });
        let doc = self
            .store
            .update(
                &ws,
                Box::new(mutate),
                UpdateOptions { before_write: Some(before_write), by_person: options.by_person },
            )
            .await?;
        Ok(DesignChatCanvasRead { doc, workspace_id: ws })
    }

    /// Like [`Self::update`], but returns `Ok(None)` without migrating pre-v3 files when `.layout-v3` is absent.
    pub async fn update_if_v3<F>(
        &self,
        chat_id: &str,
        mutate: F,
        options: ChatUpdateOptions<'_>,
    ) -> Result<Option<DesignChatCanvasRead>, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> DesignCanvas + Send,
    {
        self.update_if_v3_try(chat_id, |doc| Ok(mutate(doc)), options).await
    }

    /// Fallible variant of [`Self::update_if_v3`].
    pub async fn update_if_v3_try<F>(
        &self,
        chat_id: &str,
        mutate: F,
        options: ChatUpdateOptions<'_>,
    ) -> Result<Option<DesignChatCanvasRead>, DesignCanvasStoreError>
    where
        F: FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send,
    {
        let ws = self.workspace_for(chat_id, options.workspace_id.as_deref()).await?;
        let exists_fn = self.workspace_exists.clone();
        let ws_for_exists = ws.clone();
        let user_before = options.before_write;
        let before_write: BeforeWriteHook<'_> = Box::new(move || {
            Box::pin(async move {
                if let Some(check) = exists_fn
                    && !check(ws_for_exists).await
                {
                    return Err(DesignCanvasStoreError::Unavailable(
                        "This workspace is no longer available.".to_owned(),
                    ));
                }
                if let Some(bw) = user_before {
                    bw().await?;
                }
                Ok(())
            })
        });
        let doc = self
            .store
            .update_if_v3(
                &ws,
                Box::new(mutate),
                UpdateOptions { before_write: Some(before_write), by_person: options.by_person },
            )
            .await?;
        Ok(doc.map(|d| DesignChatCanvasRead { doc: d, workspace_id: ws }))
    }

    async fn workspace_for(&self, chat_id: &str, given: Option<&str>) -> Result<String, DesignCanvasStoreError> {
        assert_design_canvas_chat_id(chat_id)?;
        let workspace_id = match given {
            Some(id) => {
                assert_design_canvas_workspace_id(id)?;
                id.to_owned()
            }
            None => match (self.resolve_workspace)(chat_id.to_owned()).await {
                Some(id) => id,
                None => {
                    return Err(DesignCanvasStoreError::Unavailable("This chat is no longer available.".to_owned()));
                }
            },
        };
        if let Some(ref check) = self.workspace_exists
            && !check(workspace_id.clone()).await
        {
            return Err(DesignCanvasStoreError::Unavailable("This workspace is no longer available.".to_owned()));
        }
        Ok(workspace_id)
    }
}

/// Helper to bridge async store/views operations into synchronous trait ports without panicking
/// whether called outside a tokio runtime, on a multi-thread runtime, or on a current-thread runtime.
///
/// Prefers the injected long-lived `runtime` handle so spawned background work (such as debounced
/// `DesignCanvasViews` flush timers) survives after the synchronous call returns.
pub(crate) fn block_on_sync<F, T>(runtime: Option<&tokio::runtime::Handle>, fut: F) -> Result<T, String>
where
    F: Future<Output = T> + Send,
    T: Send,
{
    let current = tokio::runtime::Handle::try_current().ok();
    if let Some(handle) = runtime {
        match (handle.runtime_flavor(), current.as_ref().map(tokio::runtime::Handle::runtime_flavor)) {
            (tokio::runtime::RuntimeFlavor::MultiThread, Some(tokio::runtime::RuntimeFlavor::MultiThread)) => {
                return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
            }
            (tokio::runtime::RuntimeFlavor::MultiThread, Some(_)) => {
                return std::thread::scope(|scope| {
                    scope.spawn(|| handle.block_on(fut)).join().map_err(|_| "async bridge thread panicked".to_owned())
                });
            }
            (tokio::runtime::RuntimeFlavor::MultiThread, None) => {
                return Ok(handle.block_on(fut));
            }
            (_, None) => {
                return Ok(handle.block_on(fut));
            }
            (_, Some(tokio::runtime::RuntimeFlavor::MultiThread)) => {
                return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
            }
            (_, Some(_)) => {
                // Current thread is already inside a current-thread runtime; driving `fut` on a
                // scoped helper thread avoids deadlocking the caller's runtime while any
                // `DesignCanvasViews` timers spawned inside still target their captured `runtime`.
            }
        }
    }
    match current {
        Some(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            Ok(tokio::task::block_in_place(|| handle.block_on(fut)))
        }
        Some(_) => std::thread::scope(|scope| {
            let join = scope.spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .map(|rt| rt.block_on(fut))
            });
            join.join().map_err(|_| "async bridge thread panicked".to_owned())?
        }),
        None => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .map(|rt| rt.block_on(fut)),
    }
}
