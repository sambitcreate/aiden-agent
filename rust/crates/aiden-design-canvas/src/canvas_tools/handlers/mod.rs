//! IPC handlers for the design canvas (`main/handlers/design-canvas.ts`).
//!
//! Registers all `designCanvas:*` channels behind `deps.enabled()`, enforcing
//! attended-chat authority, workspace confinement, live-flag gating, sender-reset
//! cleanup, and serialized file / canvas updates.

#![expect(clippy::type_complexity, reason = "explicit DI callback seams mirror TS registerDesignCanvasHandlers")]

pub mod core_channels;
pub mod files_export_channels;
pub mod live_channels;
pub mod page_files_channels;
pub mod support;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_core::design_app::{DesignAppCandidate, DesignAppStatus, DesignAppsSnapshot};
use aiden_design_core::schema::{DesignFrame, is_design_chat_id};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::canvas_tools::app_page_ledger::{PageFileLedger, PageFileOutcome};
use crate::canvas_tools::handlers::support::{
    BoxFuture, ComponentSnapshotQueue, DesignAppFrameErrors, DesignBoardSnapshot, DesignMdReader,
    DesignRefusedWorkspaces, HandlerAppsSnapshot,
};
use crate::canvas_tools::page_files::{AsyncFileLocks, RewriteHandle, RewriteRefusalReason, TargetResult};
use crate::canvas_tools::runtime_support::{
    DesignCanvasUpdated, DesignCanvasViews, DesignChatCanvases, DesignGrantRegistry, persisted_chat_workspace_id,
};

/// Broadcast channel for page-file undo/redo outcomes (`DESIGN_PAGE_FILE_CHANNEL`).
pub const DESIGN_PAGE_FILE_CHANNEL: &str = "designCanvas:pageFile";
/// IPC channel for live app/component frame mounting (`DESIGN_APP_FRAME_MOUNT_CHANNEL`).
pub const DESIGN_APP_FRAME_MOUNT_CHANNEL: &str = "designCanvas:appFrameMount";
/// Frame snapshot longest side in pixels.
pub const DESIGN_CAPTURE_MAX_SIDE: u32 = 1024;
/// Copy-as-image longest side in device pixels.
pub const DESIGN_COPY_IMAGE_MAX_SIDE: u32 = 8192;
/// Maximum source bytes returned by `designCanvas:source` and page-file actions (512 KiB).
pub const DESIGN_SOURCE_MAX_BYTES: usize = 512 * 1024;
/// Standard unavailable error message.
pub const UNAVAILABLE_ERR: &str = "Design mode is not available.";
/// Valid actions accepted by `designCanvas:pointUsed`.
pub const DESIGN_POINT_ACTIONS: &[&str] = &["inspect", "ask", "comment"];

/// Chat metadata fields inspected by the design canvas handlers (`DesignCanvasChat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignCanvasChat {
    /// Chat id.
    pub id: String,
    /// Optional workspace id (absent/empty defaults to `"default"`).
    pub workspace_id: Option<String>,
    /// Whether design mode is currently enabled on this chat.
    pub design_mode: bool,
    /// Optional Bot id (non-`None` => Bot chat, never attended).
    pub bot_id: Option<String>,
    /// Optional routine/service owner (non-`None` => routine chat, never attended).
    pub owner: Option<String>,
}

/// Workspace permission level (`WorkspacePermission | "read-only"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignWorkspacePermission {
    /// No workspace access.
    None,
    /// Read-only access (cannot create variants, trash, or adopt).
    ReadOnly,
    /// Read-write access.
    ReadWrite,
    /// Full workspace access.
    Full,
}

impl DesignWorkspacePermission {
    /// Whether this permission allows page-file writes.
    pub fn is_writable(self) -> bool {
        !matches!(self, Self::None | Self::ReadOnly)
    }
}

/// Workspace folder + permission pair returned by `workspace_access`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAccess {
    /// Workspace root path on disk.
    pub root: PathBuf,
    /// Effective permission.
    pub permission: DesignWorkspacePermission,
}

/// Opaque sender metadata carried on each IPC invocation (`Event`).
#[derive(Debug, Clone, Default)]
pub struct DesignCanvasEvent {
    /// Optional stable sender identifier (representing a BrowserWindow / WebContents).
    pub sender_id: Option<String>,
    /// Optional destroyed flag (for testing destroyed senders).
    pub destroyed: Arc<AtomicBool>,
}

impl DesignCanvasEvent {
    /// Create an event with no sender identity.
    pub fn anonymous() -> Self {
        Self::default()
    }

    /// Create an event bound to a named sender id.
    pub fn from_sender(sender_id: impl Into<String>) -> Self {
        Self { sender_id: Some(sender_id.into()), destroyed: Arc::new(AtomicBool::new(false)) }
    }

    /// Whether this sender is marked destroyed.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
}

/// Result of invoking an IPC handler.
pub type IpcResult = Result<Value, String>;

/// Async IPC handler function.
pub type IpcHandlerFn = Arc<dyn Fn(DesignCanvasEvent, Vec<Value>) -> BoxFuture<'static, IpcResult> + Send + Sync>;

/// In-memory IPC channel registry used by [`register_design_canvas_handlers`].
#[derive(Clone, Default)]
pub struct DesignCanvasIpcRegistry {
    handlers: Arc<Mutex<IndexMap<String, IpcHandlerFn>>>,
}

impl DesignCanvasIpcRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a handler on `channel`.
    pub fn handle(&self, channel: impl Into<String>, handler: IpcHandlerFn) {
        self.handlers.lock().unwrap_or_else(|e| e.into_inner()).insert(channel.into(), handler);
    }

    /// List registered channel names.
    pub fn channels(&self) -> Vec<String> {
        self.handlers.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    /// Invoke a registered channel with `event` and JSON `args`.
    pub async fn invoke(&self, channel: &str, event: DesignCanvasEvent, args: Vec<Value>) -> IpcResult {
        let handler = {
            let guard = self.handlers.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(channel).cloned()
        };
        let Some(handler) = handler else {
            return Err(format!("No handler for channel {channel}"));
        };
        handler(event, args).await
    }
}

/// Focus request sent back to the asking window (`sendFocus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusRequest {
    /// Chat id.
    pub chat_id: String,
    /// Target page id.
    pub page_id: String,
    /// Frame ids to focus.
    pub frame_ids: Vec<String>,
    /// Monotonic focus sequence id; none when the frames only fit on the page already shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_id: Option<u64>,
    /// True when the person initiated the focus (`own: true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<bool>,
}

/// Capture image abstraction mirroring Electron's `NativeImage` (`DesignCanvasCaptureImage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Whether the captured image is empty.
    pub empty: bool,
    /// Encoded `data:image/png;base64,...` data URL.
    pub data_url: String,
}

impl CaptureImage {
    /// Resize to `(width, height)`, preserving aspect metadata for capture/copy tests.
    pub fn resized(&self, width: u32, height: u32) -> Self {
        Self { width, height, empty: self.empty, data_url: format!("data:image/png;base64,resized-{width}x{height}") }
    }
}

/// Capture rectangle in window points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRect {
    /// Left coordinate.
    pub x: i32,
    /// Top coordinate.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// Asking window abstraction (`DesignCanvasCaptureWindow`).
pub trait CaptureWindow: Send + Sync {
    /// Content `[width, height]` in window points.
    fn content_size(&self) -> (u32, u32);
    /// Zoom factor (defaults to `1.0`).
    fn zoom_factor(&self) -> f64 {
        1.0
    }
    /// `NativeImage.resize`: `image` drawn at `width` by `height` pixels.
    fn resize(&self, image: &CaptureImage, width: u32, height: u32) -> CaptureImage {
        image.resized(width, height)
    }
    /// Capture `rect` from the window.
    fn capture_page(&self, rect: CaptureRect) -> BoxFuture<'static, Result<CaptureImage, String>>;
}

/// Pick file dialog options (`DesignCanvasPickOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickFileOptions {
    /// Initial directory path.
    pub default_path: PathBuf,
    /// `"file"` or `"image"`.
    pub kind: String,
    /// File filters `(name, extensions)`.
    pub filters: Vec<(String, Vec<String>)>,
}

/// Save file dialog options (`DesignCanvasSaveOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFileOptions {
    /// Suggested file name.
    pub default_path: String,
    /// File filters `(name, extensions)`.
    pub filters: Vec<(String, Vec<String>)>,
}

/// Hidden window frame export request (`DesignFrameRenderRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRenderRequest {
    /// URL to draw.
    pub url: String,
    /// Frame width.
    pub width: i64,
    /// `"png"` or `"pdf"`.
    pub format: String,
    /// Optional paper size.
    pub paper: Option<String>,
    /// Optional print mode.
    pub print_mode: Option<String>,
}

/// Live app/component frame export request (`DesignAppRenderRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRenderRequest {
    /// Full URL (`origin + route/cardPath`).
    pub url: String,
    /// Verified running server origin.
    pub origin: String,
    /// Viewport width.
    pub width: i64,
    /// Viewport height.
    pub height: i64,
    /// `"png"` or `"pdf"`.
    pub format: String,
    /// Optional color scheme override (`"light"` or `"dark"`).
    pub color_scheme: Option<String>,
}

/// Workspace file watcher seam (`DesignFileWatcher`).
pub trait FileWatcherDeps: Send + Sync {
    /// Replace watched paths for `chat_id`.
    fn set(&self, chat_id: &str, root: &Path, paths: Vec<String>) -> BoxFuture<'static, ()>;
    /// Stop watching for `chat_id`.
    fn clear(&self, chat_id: &str);
    /// Suppress own-write reload echo for `(chat_id, rel_path)` and return a settle callback.
    fn own_write(&self, chat_id: &str, rel_path: &str, next: &str) -> Box<dyn FnOnce(bool) + Send>;
}

/// Styles (`DESIGN.md`) watcher seam (`DesignMdWatcher`).
pub trait StylesWatchDeps: Send + Sync {
    /// Replace watched `app_roots` for `(chat_id, workspace_id, seq)`, returning failed roots.
    fn set(
        &self,
        chat_id: &str,
        workspace_id: &str,
        seq: u64,
        app_roots: Vec<String>,
    ) -> BoxFuture<'static, Vec<String>>;
    /// Clear all watches for `chat_id`.
    fn clear_chat(&self, chat_id: &str);
}

/// Optional `DESIGN.md` reader seam (`deps.designMd`).
pub struct DesignMdDeps {
    /// Whether `DESIGN.md` reading is enabled.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Optional override reader; defaults to [`DesignMdReader`].
    pub reader: Option<Arc<dyn Fn(&Path, &str) -> BoxFuture<'static, Value> + Send + Sync>>,
    /// Optional app-root resolver when `appRoot` is omitted.
    pub app_roots: Option<Arc<dyn Fn(&Path) -> BoxFuture<'static, Vec<String>> + Send + Sync>>,
}

/// Optional page-file filesystem hooks for testing case-insensitive / failure scenarios.
#[derive(Clone, Default)]
pub struct PageFsOverrides {
    /// Override `write_confined_file` (returns `Some(TargetResult)` to intercept, `None` for OS default).
    pub write_confined:
        Option<Arc<dyn Fn(&Path, &str, &[u8], u32, bool) -> BoxFuture<'static, Option<TargetResult>> + Send + Sync>>,
    /// Override `rmdir` (returns `Some(Result)` to intercept).
    pub rmdir: Option<Arc<dyn Fn(&Path) -> BoxFuture<'static, Option<Result<(), String>>> + Send + Sync>>,
    /// Override `rewrite_confined_file` (returns `Some(Result)` to intercept).
    pub rewrite: Option<
        Arc<
            dyn Fn(
                    &Path,
                    &str,
                    usize,
                ) -> BoxFuture<'static, Option<Result<Arc<dyn RewriteHandle>, RewriteRefusalReason>>>
                + Send
                + Sync,
        >,
    >,
}

/// One discovered component card entry (`DesignComponentCard`).
#[derive(Debug, Clone)]
pub struct HandlerComponentCard {
    /// Exported card name.
    pub export_name: String,
    /// Optional card title.
    pub title: Option<String>,
    /// Optional viewport width override.
    pub width: Option<i64>,
    /// Optional viewport height override.
    pub height: Option<i64>,
}

/// One discovered `*.canvas.{tsx,jsx}` file (`DesignComponentFile`).
#[derive(Debug, Clone)]
pub struct HandlerComponentFile {
    /// App-relative file path.
    pub file: String,
    /// Optional file display title.
    pub title: Option<String>,
    /// Discovered cards.
    pub cards: Vec<HandlerComponentCard>,
    /// Optional parse/read problem.
    pub problem: Option<String>,
}

/// Result of `discover_components` (`DesignComponentDiscovery`).
#[derive(Debug, Clone)]
pub enum HandlerComponentDiscovery {
    /// Discovery succeeded.
    Ok {
        /// Discovered files.
        files: Vec<HandlerComponentFile>,
    },
    /// Discovery unavailable.
    Unavailable,
    /// No app at root.
    NoApp,
}

/// Live app-frames dependency bundle (`deps.appFrames`).
pub struct AppFramesDeps {
    /// Whether live app frames are enabled (`AIDEN_DESIGN_LIVE`).
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Frame navigation registry (`registry()`).
    pub registry: Arc<dyn Fn() -> Option<support::AppFrameRegistry> + Send + Sync>,
    /// Optional service-worker clear waiter (`clearSettled`).
    pub clear_settled: Option<Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>>,
    /// Optional live app frame renderer for `designCanvas:export`.
    pub render_app: Option<Arc<dyn Fn(AppRenderRequest) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>>,
    /// Workspace apps snapshot provider.
    pub apps_snapshot: Arc<dyn Fn(String) -> BoxFuture<'static, HandlerAppsSnapshot> + Send + Sync>,
    /// Exact-address app lookup (`appForOrigin`).
    pub app_for_origin: Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>,
    /// Optional route discovery for `appRoutes` / `placeAppRoute`.
    pub app_routes: Option<Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>>,
    /// Optional board snapshot provider (kind-strict component boards).
    pub boards_snapshot: Option<Arc<dyn Fn(String) -> BoxFuture<'static, DesignBoardSnapshot> + Send + Sync>>,
    /// Optional exact-address board lookup (`boardForOrigin`).
    pub board_for_origin: Option<Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>>,
    /// Optional component snapshot queue.
    pub component_snapshots: Option<ComponentSnapshotQueue>,
    /// Optional effective app color scheme (`"light"` or `"dark"`).
    pub effective_app_scheme: Option<Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>>,
    /// Optional static component discovery (`discoverComponents`).
    pub discover_components:
        Option<Arc<dyn Fn(PathBuf, String) -> BoxFuture<'static, HandlerComponentDiscovery> + Send + Sync>>,
    /// Optional analytics callback when the person adds an app frame (`onAppFrameAdded`).
    pub on_app_frame_added: Option<Arc<dyn Fn(i64) + Send + Sync>>,
    /// Optional analytics callback for `designCanvas:pointUsed`.
    pub on_point_used: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Optional analytics callback for `designCanvas:driftChecked`.
    pub on_drift_checked: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Optional live app frame error tracker.
    pub errors: Option<Arc<Mutex<DesignAppFrameErrors>>>,
    /// Optional Trash mover (`trash`).
    pub trash: Option<Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
    /// Optional broadcaster for `designCanvas:pageFile`.
    pub broadcast_page_file: Option<Arc<dyn Fn(PageFileOutcome) + Send + Sync>>,
    /// Optional analytics callback when Adopt completes (`onDirectionAdopted`).
    pub on_direction_adopted: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Complete dependency bundle for [`register_design_canvas_handlers`].
pub struct DesignCanvasHandlerDeps {
    /// Master feature flag (`AIDEN_DESIGN_MODE`).
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Chat-addressed canvas store.
    pub store: Arc<DesignChatCanvases>,
    /// Broadcast canvas update events.
    pub broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    /// Chat lookup by id.
    pub get_chat: Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignCanvasChat>> + Send + Sync>,
    /// Grant registry.
    pub grants: Arc<DesignGrantRegistry>,
    /// Open-canvas view registry.
    pub views: DesignCanvasViews,
    /// Optional sender-reset registration `(event, key, reset_cb)`.
    pub when_sender_resets: Option<Arc<dyn Fn(&DesignCanvasEvent, &str, Box<dyn Fn() + Send + Sync>) + Send + Sync>>,
    /// Optional refused-workspaces tracker.
    pub refused_workspaces: Option<DesignRefusedWorkspaces>,
    /// Optional `DESIGN.md` watcher.
    pub styles_watch: Option<Arc<dyn StylesWatchDeps>>,
    /// Optional window-shown probe `(event, changed_cb) -> is_shown_fn`.
    pub sender_window_shown: Option<
        Arc<
            dyn Fn(&DesignCanvasEvent, Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync>
                + Send
                + Sync,
        >,
    >,
    /// Optional focus sender (`designCanvas:focus`).
    pub send_focus: Option<Arc<dyn Fn(&DesignCanvasEvent, FocusRequest) + Send + Sync>>,
    /// Chat workspace folder resolver.
    pub workspace_root: Arc<dyn Fn(DesignCanvasChat) -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>,
    /// Window lookup for `capture` / `copyImage`.
    pub window_for: Arc<dyn Fn(&DesignCanvasEvent) -> Option<Arc<dyn CaptureWindow>> + Send + Sync>,
    /// Optional clipboard image writer for `copyImage`.
    pub write_clipboard_image: Option<Arc<dyn Fn(CaptureImage) + Send + Sync>>,
    /// Workspace file watcher.
    pub watcher: Arc<dyn FileWatcherDeps>,
    /// Open file dialog.
    pub pick_file: Arc<dyn Fn(DesignCanvasEvent, PickFileOptions) -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>,
    /// Save file dialog.
    pub save_file: Arc<dyn Fn(DesignCanvasEvent, SaveFileOptions) -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>,
    /// Hidden export renderer.
    pub render_frame: Arc<dyn Fn(ExportRenderRequest) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>,
    /// Artifact preview resolver `(chat_id, media_id, theme) -> Option<src>`.
    pub artifact_preview:
        Arc<dyn Fn(String, String, Option<Value>) -> BoxFuture<'static, Option<String>> + Send + Sync>,
    /// Artifact source exporter `(event, chat_id, media_id) -> Result<saved, String>`.
    pub export_artifact_source:
        Arc<dyn Fn(DesignCanvasEvent, String, String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    /// Artifact HTML reader.
    pub artifact_html: Arc<dyn Fn(String, String) -> BoxFuture<'static, Option<String>> + Send + Sync>,
    /// Artifact title reader.
    pub artifact_title: Arc<dyn Fn(String, String) -> BoxFuture<'static, Option<String>> + Send + Sync>,
    /// Optional frame id generator (defaults to UUIDv4).
    pub new_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional `DESIGN.md` reader bundle.
    pub design_md: Option<DesignMdDeps>,
    /// Optional live app frames bundle.
    pub app_frames: Option<AppFramesDeps>,
    /// Optional workspace root + permission resolver for page-file actions.
    pub workspace_access:
        Option<Arc<dyn Fn(DesignCanvasChat) -> BoxFuture<'static, Option<WorkspaceAccess>> + Send + Sync>>,
    /// Optional background work tracker for shutdown drain.
    pub track_background_work: Option<Arc<dyn Fn(BoxFuture<'static, ()>) -> BoxFuture<'static, ()> + Send + Sync>>,
    /// Optional page-file FS overrides (for tests).
    pub page_fs: Option<PageFsOverrides>,
}

/// Shared internal state held by all registered `designCanvas:*` handlers.
pub(crate) struct HandlerRuntime {
    pub deps: DesignCanvasHandlerDeps,
    pub file_locks: AsyncFileLocks,
    pub view_queues: AsyncFileLocks,
    pub tweak_undo: Mutex<IndexMap<String, TweakUndoEntry>>,
    pub refusal_epochs: Mutex<HashMap<String, u64>>,
    pub styles_senders: Mutex<HashMap<String, StylesSenderState>>,
    pub snapshot_senders: Mutex<HashMap<String, SnapshotSenderState>>,
    pub next_snapshot_sender_id: AtomicU64,
    pub frame_error_turns: Mutex<HashMap<String, u64>>,
    pub frame_error_seq: AtomicU64,
    pub page_ledger: Option<Arc<PageFileLedger>>,
    pub default_design_md_reader: DesignMdReader,
}

pub(crate) struct TweakUndoEntry {
    pub id: String,
    pub before: String,
    pub after_digest: String,
}

#[derive(Default)]
pub(crate) struct StylesSenderState {
    pub chats: HashSet<String>,
    pub resets: u64,
}

pub(crate) struct SnapshotSenderState {
    pub id: u64,
    pub resets: u64,
}

/// Persisted workspace id for `chat` (`designCanvasWorkspaceOf`).
pub fn design_canvas_workspace_of(chat: &DesignCanvasChat) -> String {
    persisted_chat_workspace_id(chat.workspace_id.as_deref())
}

/// Whether `chat` is an attended desktop chat (not a Bot or routine).
pub fn attended(chat: &DesignCanvasChat) -> bool {
    chat.bot_id.is_none() && chat.owner.is_none()
}

/// Whether `chat` may frame workspace files / live apps (`canFrame`).
pub fn can_frame(chat: Option<&DesignCanvasChat>) -> bool {
    chat.is_some_and(|c| c.design_mode && attended(c))
}

/// Convert [`HandlerAppsSnapshot`] into [`DesignAppsSnapshot`] for [`crate::canvas_tools::app_labels`].
pub(crate) fn to_core_apps_snapshot(snap: &HandlerAppsSnapshot) -> DesignAppsSnapshot {
    use aiden_design_core::design_app::{DesignAppSource, DesignAppsTarget};
    let target = match snap.target.as_str() {
        "single" => DesignAppsTarget::Single,
        "choose" => DesignAppsTarget::Choose,
        "react-nonweb" => DesignAppsTarget::ReactNonweb,
        "none" => DesignAppsTarget::None,
        _ => DesignAppsTarget::Unavailable,
    };
    let apps = snap
        .apps
        .iter()
        .map(|a| DesignAppStatus {
            workspace_id: a.workspace_id.clone(),
            app_root: a.app_root.clone(),
            source: if a.source == "attached" { DesignAppSource::Attached } else { DesignAppSource::Started },
            url: a.origin.clone(),
            framework: None,
            framework_label: a.framework_label.clone(),
            manager: None,
            script: None,
            phase: a.phase,
            since: 0,
            origin: a.origin.clone(),
            port: a.port,
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            mock: None,
            revision: 0,
        })
        .collect();
    let candidates = snap
        .candidates
        .iter()
        .map(|c| DesignAppCandidate {
            app_root: c.app_root.clone(),
            name: c.name.clone(),
            framework: None,
            framework_label: c.framework_label.clone(),
            script: None,
            mock: c.mock.then_some(true),
        })
        .collect();
    DesignAppsSnapshot {
        workspace_id: snap.workspace_id.clone(),
        target,
        apps,
        candidates,
        chosen: snap.chosen.clone(),
    }
}

impl HandlerRuntime {
    pub(crate) fn new_id(&self) -> String {
        if let Some(ref f) = self.deps.new_id { f() } else { Uuid::new_v4().to_string() }
    }

    pub(crate) fn assert_chat_id(val: Option<&Value>) -> Result<String, String> {
        let Some(id) = val.and_then(Value::as_str) else {
            return Err("Invalid chat id.".to_owned());
        };
        if !is_design_chat_id(id) {
            return Err("Invalid chat id.".to_owned());
        }
        Ok(id.to_owned())
    }

    pub(crate) async fn require_chat(&self, chat_id: Option<&Value>) -> Result<DesignCanvasChat, String> {
        if !(self.deps.enabled)() {
            return Err(UNAVAILABLE_ERR.to_owned());
        }
        let id = Self::assert_chat_id(chat_id)?;
        let Some(chat) = (self.deps.get_chat)(id).await else {
            return Err("This chat is no longer available.".to_owned());
        };
        if !attended(&chat) {
            return Err(UNAVAILABLE_ERR.to_owned());
        }
        Ok(chat)
    }

    pub(crate) async fn live_chat(
        &self,
        chat_id: Option<&Value>,
    ) -> Result<Option<(DesignCanvasChat, String)>, String> {
        let Some(ref live) = self.deps.app_frames else {
            return Ok(None);
        };
        if !(live.enabled)() {
            return Ok(None);
        }
        let chat = self.require_chat(chat_id).await?;
        if !can_frame(Some(&chat)) {
            return Ok(None);
        }
        let ws = design_canvas_workspace_of(&chat);
        Ok(Some((chat, ws)))
    }

    pub(crate) async fn still_framing(&self, chat_id: &str, workspace_id: &str) -> bool {
        let current = (self.deps.get_chat)(chat_id.to_owned()).await;
        match current {
            Some(ref c) => can_frame(Some(c)) && design_canvas_workspace_of(c) == workspace_id,
            None => false,
        }
    }

    pub(crate) async fn artifact_owner(&self, chat: &DesignCanvasChat, frame: &DesignFrame) -> Option<String> {
        let owner_id = frame.chat_id.as_deref().unwrap_or(&chat.id);
        if owner_id == chat.id {
            return Some(chat.id.clone());
        }
        let owner = (self.deps.get_chat)(owner_id.to_owned()).await?;
        if attended(&owner) && design_canvas_workspace_of(&owner) == design_canvas_workspace_of(chat) {
            Some(owner.id)
        } else {
            None
        }
    }

    pub(crate) async fn writable_workspace(&self, chat: &DesignCanvasChat) -> WritableWorkspaceResult {
        let Some(ref access_fn) = self.deps.workspace_access else {
            return WritableWorkspaceResult::Missing;
        };
        let Some(access) = access_fn(chat.clone()).await else {
            return WritableWorkspaceResult::Missing;
        };
        if !access.permission.is_writable() {
            return WritableWorkspaceResult::ReadOnly;
        }
        match tokio::fs::canonicalize(&access.root).await {
            Ok(real) => WritableWorkspaceResult::Writable(real),
            Err(_) => WritableWorkspaceResult::Missing,
        }
    }
}

pub(crate) enum WritableWorkspaceResult {
    Writable(PathBuf),
    ReadOnly,
    Missing,
}

/// Register all `designCanvas:*` IPC handlers on `ipc` (`registerDesignCanvasHandlers`).
///
/// Registers nothing when `deps.enabled()` is false. Returns the internal [`PageFileLedger`]
/// (present when `app_frames.trash` is configured) so callers/tests can inspect or drive it.
pub fn register_design_canvas_handlers(
    ipc: &DesignCanvasIpcRegistry,
    deps: DesignCanvasHandlerDeps,
) -> Option<Arc<PageFileLedger>> {
    if !(deps.enabled)() {
        return None;
    }

    let file_locks = AsyncFileLocks::new();
    let runtime = Arc::new_cyclic(|weak_rt| {
        let ledger = page_files_channels::build_page_ledger(&deps, &file_locks, weak_rt.clone());
        HandlerRuntime {
            deps,
            file_locks,
            view_queues: AsyncFileLocks::new(),
            tweak_undo: Mutex::new(IndexMap::new()),
            refusal_epochs: Mutex::new(HashMap::new()),
            styles_senders: Mutex::new(HashMap::new()),
            snapshot_senders: Mutex::new(HashMap::new()),
            next_snapshot_sender_id: AtomicU64::new(1),
            frame_error_turns: Mutex::new(HashMap::new()),
            frame_error_seq: AtomicU64::new(0),
            page_ledger: ledger,
            default_design_md_reader: DesignMdReader::default(),
        }
    });

    core_channels::register(ipc, &runtime);
    files_export_channels::register(ipc, &runtime);
    live_channels::register(ipc, &runtime);
    page_files_channels::register(ipc, &runtime);

    runtime.page_ledger.clone()
}
