//! Aiden's design canvas tools (`main/services/design-canvas/canvas-tools.ts`).
//!
//! Exposes [`create_design_canvas_tools`] producing the exact tool definitions, schemas,
//! descriptions, and behavioral handlers for:
//! - `canvas_read`, `canvas_place_frame`, `canvas_update_frame`, `canvas_remove_frame`,
//!   `canvas_focus`, `canvas_arrange`, `canvas_page`, `canvas_inspect`, `design_inspect`,
//!   `canvas_comment`, `canvas_duplicate`, `canvas_build`.

#![expect(clippy::type_complexity, reason = "explicit DI callback signatures mirror TS deps")]

pub mod inspect_format;
pub mod layout_pages;
pub mod place_update;
pub mod read_inspect;
pub mod schemas;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_core::app_devices::{APP_DEVICE_NAMES, AppDevice, AppDevicePreset};
use aiden_design_core::app_frame::{
    APP_DEFAULT_SCALE, APP_DEFAULT_VIEWPORT, AppFrameLimits, AppViewport, app_route_from_str, is_app_scale,
    is_app_viewport_side, round_app_scale,
};
use aiden_design_core::app_routes::is_concrete_route;
use aiden_design_core::app_variants::JoinAppVariantRefusal;
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::chat_pages::{chats_on_canvas, chats_on_page, landed_page_id, with_lazy_claim};
use aiden_design_core::connectors::{can_attach_to, sync_connectors};
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::placement::{DesignBeside, SizeAxis, clamp_coord, clamp_size, refit_groups};
use aiden_design_core::schema::{
    DESIGN_COLORS, DESIGN_DEFAULT_FILE_WIDTH, DESIGN_GUIDES, DESIGN_WIDTHS, DesignCanvas, DesignCanvasLimits,
    DesignColor, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignGuide, DesignPaper, DesignPrintMode,
    DesignShapeKind, DesignSide, DesignTextSize, can_design_guide, default_file_box, design_frame_by_id_or_path,
    is_design_container, is_design_line, is_design_printable, is_design_relative_path, without_styles_frames,
};
use aiden_design_core::tweaks::{DesignTweakLimits, is_design_tweak_target, is_design_tweak_value};
use aiden_design_core::view::DesignChatView;
use aiden_json::Value as JValue;
use aiden_json::js_round;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub use crate::canvas_store::store::BoxFuture;
pub use crate::canvas_store::written_pages::PendingEntries;
use crate::canvas_tools::page_files::{DesignResolveResult, encode_design_url_path, resolve_design_file};
use crate::canvas_tools::runtime_support::{
    BeforeWriteHook, ChatUpdateOptions, ClaimWithRoomInput, DesignCanvasStoreError, DesignCanvasUpdated,
    DesignChatCanvases, DesignLiveChats, DesignTurnPages, DesignTurnPagesOptions, claim_with_room, design_turn_pages,
    is_unchanged_update_err, unchanged_update_err,
};
use crate::canvas_tools::tools::inspect_format::{AppInspectResult, AppInspectTarget, DesignInspectErrorKind};
use crate::canvas_tools::tools::schemas::canvas_catalog_line;

/// Maximum canvas tool calls per turn (`DESIGN_CANVAS_CALLS_PER_TURN`).
pub const DESIGN_CANVAS_CALLS_PER_TURN: usize = 60;
/// Maximum boxes and connectors one `canvas_build` may draw (`DESIGN_BUILD_ITEMS`).
pub const DESIGN_BUILD_ITEMS: usize = 100;
/// Maximum variants one `canvas_duplicate` call may make (`DESIGN_VARIANTS_PER_CALL`).
pub const DESIGN_VARIANTS_PER_CALL: usize = 6;

pub(crate) const VARIANT_LABEL_CHARS: usize = 40;
pub(crate) const BUILD_REF_CHARS: usize = 40;
pub(crate) const LOCKED_MESSAGE: &str = "That frame is locked, so it stays as it is. Unlock it (canvas_update_frame with locked: false) only if the person asked you to.";
pub(crate) const STYLES_ONE_PER_PAGE: &str =
    "A Styles frame is one per app on a page; it's already here. Move it or place one on another page.";

/// Turn eligibility inputs for [`design_canvas_tools_allowed`] and [`design_mode_tool_allowed`].
#[derive(Debug, Clone)]
pub struct DesignTurn {
    /// Feature flag enabled.
    pub flag_enabled: bool,
    /// Local desktop renderer owns the turn.
    pub local_renderer: bool,
    /// Bot id if this is a bot turn.
    pub bot_id: Option<String>,
    /// True if this is an assistant turn.
    pub assistant: bool,
    /// True if this is a Telegram turn.
    pub telegram: bool,
    /// True if the chat has a workspace folder.
    pub has_workspace_folder: bool,
}

fn design_turn_eligible(turn: &DesignTurn) -> bool {
    turn.flag_enabled
        && turn.local_renderer
        && turn.bot_id.as_deref().is_none_or(str::is_empty)
        && !turn.assistant
        && !turn.telegram
        && turn.has_workspace_folder
}

/// Which turns get the canvas tools (`designCanvasToolsAllowed`).
pub fn design_canvas_tools_allowed(turn: &DesignTurn, design_mode: Option<bool>) -> bool {
    design_turn_eligible(turn) && design_mode == Some(true)
}

/// Which turns get `design_mode` (`designModeToolAllowed`).
pub fn design_mode_tool_allowed(turn: &DesignTurn, regular_chat: bool, inline_visuals: Option<&str>) -> bool {
    design_turn_eligible(turn) && regular_chat && inline_visuals.unwrap_or("automatic") == "automatic"
}

/// Store port abstracting [`DesignChatCanvases`] so callers/tests can inject racing wrappers.
pub trait DesignCanvasStorePort: Send + Sync {
    /// Look up the chat's workspace id.
    fn workspace_id_of<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, Option<String>>;
    /// Read the chat's canvas.
    fn get<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(String, DesignCanvas), String>>;
    /// Update the chat's canvas atomically.
    fn update<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: Option<&'a str>,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        before_write: Option<BeforeWriteHook<'static>>,
    ) -> BoxFuture<'a, Result<(String, DesignCanvas), DesignCanvasStoreError>>;
    /// Underlying `DesignChatCanvases` if concrete (for `claim_with_room`).
    fn as_chat_canvases(&self) -> Option<&DesignChatCanvases> {
        None
    }
}

impl DesignCanvasStorePort for DesignChatCanvases {
    fn workspace_id_of<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move { DesignChatCanvases::workspace_id_of(self, chat_id).await.ok().flatten() })
    }

    fn get<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(String, DesignCanvas), String>> {
        Box::pin(async move {
            let read = DesignChatCanvases::get(self, chat_id, workspace_id).await.map_err(|e| e.to_string())?;
            Ok((read.workspace_id, read.doc))
        })
    }

    fn update<'a>(
        &'a self,
        chat_id: &'a str,
        workspace_id: Option<&'a str>,
        mutate: Box<dyn FnOnce(DesignCanvas) -> Result<DesignCanvas, DesignCanvasStoreError> + Send + 'a>,
        before_write: Option<BeforeWriteHook<'static>>,
    ) -> BoxFuture<'a, Result<(String, DesignCanvas), DesignCanvasStoreError>> {
        Box::pin(async move {
            let read = DesignChatCanvases::update_try(
                self,
                chat_id,
                mutate,
                ChatUpdateOptions { workspace_id: workspace_id.map(str::to_owned), before_write, by_person: false },
            )
            .await?;
            Ok((read.workspace_id, read.doc))
        })
    }

    fn as_chat_canvases(&self) -> Option<&DesignChatCanvases> {
        Some(self)
    }
}

/// Minimal app status slice needed by `canvas_tools`.
#[derive(Debug, Clone)]
pub struct ToolAppStatus {
    /// App root (`.` or POSIX relative path).
    pub app_root: String,
    /// Lifecycle phase.
    pub phase: DesignAppPhase,
    /// Process exit code when crashed.
    pub exit_code: Option<i32>,
    /// Termination signal when crashed.
    pub signal: Option<String>,
}

/// Minimal apps snapshot needed by `canvas_tools`.
#[derive(Debug, Clone, Default)]
pub struct ToolAppsSnapshot {
    /// Known app server statuses.
    pub apps: Vec<ToolAppStatus>,
    /// Candidate roots.
    pub candidates: Vec<String>,
    /// Chosen roots.
    pub chosen: Vec<String>,
}

/// Minimal component board status slice needed by `canvas_tools`.
#[derive(Debug, Clone)]
pub struct ToolBoardStatus {
    /// App root.
    pub app_root: String,
    /// Lifecycle phase.
    pub phase: DesignAppPhase,
    /// Process exit code when crashed.
    pub exit_code: Option<i32>,
}

/// Minimal component board snapshot needed by `canvas_tools`.
#[derive(Debug, Clone, Default)]
pub struct ToolBoardsSnapshot {
    /// Known component boards.
    pub boards: Vec<ToolBoardStatus>,
}

/// Discovered component card entry.
#[derive(Debug, Clone)]
pub struct DiscoveredComponentCard {
    /// Named PascalCase export.
    pub export_name: String,
    /// Optional title override.
    pub title: Option<String>,
    /// Optional default width.
    pub width: Option<i64>,
    /// Optional default height.
    pub height: Option<i64>,
}

/// Discovered component canvas file.
#[derive(Debug, Clone)]
pub struct DiscoveredComponentFile {
    /// Relative `*.canvas.{tsx,jsx}` path.
    pub file: String,
    /// Display title.
    pub title: Option<String>,
    /// Optional parse problem (`"unreadable"`).
    pub problem: Option<String>,
    /// Exported cards.
    pub cards: Vec<DiscoveredComponentCard>,
}

/// Result of `discoverComponents`.
#[derive(Debug, Clone)]
pub enum ToolComponentDiscovery {
    /// Successful discovery.
    Ok {
        /// Resolved app root.
        app_root: String,
        /// Discovered files.
        files: Vec<DiscoveredComponentFile>,
        /// Truncated flag.
        truncated: bool,
    },
    /// Error message.
    Error {
        /// Human-readable error message.
        message: String,
    },
}

/// Frame error record stored per app/card frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFrameError {
    /// `"page"` or `"load"`.
    pub origin: String,
    /// Message text.
    pub message: String,
    /// Optional source file (`path` or `path:line`).
    pub source: Option<String>,
    /// Optional count of suppressed additional errors.
    pub more: Option<usize>,
}

/// Frame error lookup / retention hook (`frameErrors`).
pub trait CanvasFrameErrorsDep: Send + Sync {
    /// Look up error for a frame id & route.
    fn error_for(&self, workspace_id: &str, frame_id: &str, route: Option<&str>) -> Option<StoredFrameError>;
    /// Retain only active app frame ids for a workspace.
    fn retain(&self, workspace_id: &str, frame_ids: &HashSet<String>);
}

/// Apps snapshot provider (`apps`).
pub trait CanvasAppsDep: Send + Sync {
    /// Read current apps snapshot for `workspace_id`.
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, ToolAppsSnapshot>;
}

/// Component boards snapshot provider (`boards`).
pub trait CanvasBoardsDep: Send + Sync {
    /// Read current boards snapshot for `workspace_id`.
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, ToolBoardsSnapshot>;
}

/// Input to `inspectApp` dependency.
#[derive(Debug, Clone)]
pub struct InspectAppInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Target frame.
    pub frame: DesignFrame,
    /// Optional selector/point target.
    pub target: Option<AppInspectTarget>,
    /// Max matches (1..=5).
    pub limit: usize,
    /// Whether to capture a screenshot.
    pub picture: Option<bool>,
    /// Optional abort handle.
    pub signal: Option<Arc<AbortToken>>,
}

/// Simple cooperative abort token mirroring `AbortSignal`.
#[derive(Debug, Default)]
pub struct AbortToken {
    aborted: AtomicBool,
}

impl AbortToken {
    /// Create a new non-aborted token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal abort.
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
    }

    /// Check whether aborted.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

/// Error returned when a tool execution aborts or fails fatally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasToolExecError {
    /// Aborted by caller (`AbortError`).
    Aborted(String),
    /// Unexpected fatal error.
    Fatal(String),
}

impl std::fmt::Display for CanvasToolExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Aborted(m) | Self::Fatal(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CanvasToolExecError {}

/// Image attachment in tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImage {
    /// Base64 image data.
    pub data: String,
    /// MIME type (`"image/png"`).
    pub mime_type: String,
}

/// One content block of a canvas tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasToolContent {
    /// Plain text or JSON text.
    Text(String),
    /// Attached image.
    Image {
        /// Base64 data.
        data: String,
        /// MIME type.
        mime_type: String,
    },
}

/// Output returned by [`CanvasTool::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasToolOutput {
    /// Content blocks.
    pub content: Vec<CanvasToolContent>,
}

/// Focus request emitted by canvas tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasFocusRequest {
    /// Target page id.
    pub page_id: String,
    /// Frame ids to fit (empty fits whole page).
    pub frame_ids: Vec<String>,
    /// Optional focus sequence id.
    pub focus_id: Option<u64>,
}

/// Offline HTML page inspect result.
#[derive(Debug, Clone)]
pub struct OfflineInspectAnswer {
    /// Report text.
    pub text: String,
    /// Optional screenshot image.
    pub image: Option<ToolImage>,
}

/// Async callback returning `bool` (`stillAvailable`).
pub type StillAvailableFn = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;
/// Async callback waiting for a pending entry (`pendingEntry`).
pub type PendingEntryFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;
/// Async snapshot provider (`snapshot`).
pub type SnapshotFn = Arc<dyn Fn(Option<Arc<AbortToken>>) -> BoxFuture<'static, Option<ToolImage>> + Send + Sync>;
/// Async offline HTML inspector (`inspect`).
pub type OfflineInspectFn = Arc<
    dyn Fn(
            DesignFrame,
            f64,
            bool,
            Option<Arc<AbortToken>>,
        ) -> BoxFuture<'static, Result<OfflineInspectAnswer, CanvasToolExecError>>
        + Send
        + Sync,
>;
/// Async live app inspector (`inspectApp`).
pub type InspectAppFn = Arc<
    dyn Fn(
            InspectAppInput,
        ) -> BoxFuture<'static, Result<Result<AppInspectResult, DesignInspectErrorKind>, CanvasToolExecError>>
        + Send
        + Sync,
>;
/// Async `DESIGN.md` summary line provider (`designMdLine`).
pub type DesignMdLineFn = Arc<dyn Fn(Option<Arc<AbortToken>>) -> BoxFuture<'static, String> + Send + Sync>;
/// Async component discovery provider (`discoverComponents`).
pub type DiscoverComponentsFn = Arc<dyn Fn(Option<String>) -> BoxFuture<'static, ToolComponentDiscovery> + Send + Sync>;

/// Dependencies for [`create_design_canvas_tools`].
pub struct DesignCanvasToolDeps {
    /// Owning chat id.
    pub chat_id: String,
    /// Workspace root folder.
    pub workspace_root: PathBuf,
    /// Canvas store port.
    pub store: Arc<dyn DesignCanvasStorePort>,
    /// Broadcast callback.
    pub broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    /// Optional turn pages tracker.
    pub pages: Option<DesignTurnPages>,
    /// Optional availability check.
    pub still_available: Option<StillAvailableFn>,
    /// Optional live-chat filter.
    pub is_live: Option<DesignLiveChats>,
    /// Optional pending entry waiter.
    pub pending_entry: Option<PendingEntryFn>,
    /// Optional id generator (defaults to UUIDv4).
    pub new_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional focus callback.
    pub focus: Option<Arc<dyn Fn(CanvasFocusRequest) + Send + Sync>>,
    /// Optional canvas screenshot provider.
    pub snapshot: Option<SnapshotFn>,
    /// Whether the model can see images (defaults to `true`).
    pub sees_images: bool,
    /// Optional offline HTML page inspector.
    pub inspect: Option<OfflineInspectFn>,
    /// Optional clock returning ISO-8601 timestamp string.
    pub now_iso: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional message view state.
    pub view_state: Option<DesignViewState>,
    /// Optional `DESIGN.md` line provider.
    pub design_md_line: Option<DesignMdLineFn>,
    /// Whether live apps are enabled.
    pub design_live: bool,
    /// Optional apps snapshot provider.
    pub apps: Option<Arc<dyn CanvasAppsDep>>,
    /// Optional component boards snapshot provider.
    pub boards: Option<Arc<dyn CanvasBoardsDep>>,
    /// Optional component discovery provider.
    pub discover_components: Option<DiscoverComponentsFn>,
    /// Optional blocked-request counter per frame id.
    pub blocked_for: Option<Arc<dyn Fn(&str) -> i64 + Send + Sync>>,
    /// Optional app frame errors provider.
    pub frame_errors: Option<Arc<dyn CanvasFrameErrorsDep>>,
    /// Optional callback reporting each newly added/copied app frame's viewport width.
    pub on_app_frame_added: Option<Arc<dyn Fn(i64) + Send + Sync>>,
    /// Optional live app inspector (`design_inspect`).
    pub inspect_app: Option<InspectAppFn>,
}

/// One executable design canvas tool returned by [`create_design_canvas_tools`].
pub struct CanvasTool {
    /// Tool name (`canvas_read`, `canvas_place_frame`, ...).
    pub name: &'static str,
    /// UI label.
    pub label: &'static str,
    /// Tool description.
    pub description: String,
    /// JSON Schema parameters object.
    pub parameters: Value,
    /// On-demand catalog line, if held back until `load_tools`.
    pub catalog_line: Option<&'static str>,
    /// Replay policy (`"safe"` or `"never"`).
    pub replay: &'static str,
    executor: Arc<
        dyn Fn(Value, Option<Arc<AbortToken>>) -> BoxFuture<'static, Result<CanvasToolOutput, CanvasToolExecError>>
            + Send
            + Sync,
    >,
}

impl CanvasTool {
    /// Execute this tool with JSON arguments and optional abort token.
    pub async fn execute(
        &self,
        args: Value,
        signal: Option<Arc<AbortToken>>,
    ) -> Result<CanvasToolOutput, CanvasToolExecError> {
        (self.executor)(args, signal).await
    }

    /// Return `{ name, description, parameters }` JSON definition (matching TS `definition`).
    pub fn definition(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "parameters": self.parameters,
        })
    }
}

/// Internal recoverable tool validation/business-rule error (`CanvasToolError`).
#[derive(Debug, Clone)]
pub(crate) struct ToolErr(pub(crate) String);

impl ToolErr {
    pub(crate) fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

/// Internal result wrapper carrying either a JSON/text payload or an attached image.
pub(crate) enum ToolValue {
    Json(Value),
    Text(String),
    WithImage { value: Box<ToolValue>, image: ToolImage },
}

impl ToolValue {
    pub(crate) fn into_output(self) -> CanvasToolOutput {
        match self {
            Self::Json(v) => CanvasToolOutput {
                content: vec![CanvasToolContent::Text(serde_json::to_string(&v).unwrap_or_else(|_| "{}".to_owned()))],
            },
            Self::Text(s) => CanvasToolOutput { content: vec![CanvasToolContent::Text(s)] },
            Self::WithImage { value, image } => {
                let mut out = value.into_output();
                out.content.push(CanvasToolContent::Image { data: image.data, mime_type: image.mime_type });
                out
            }
        }
    }
}

/// Shared mutable per-turn state across all tools returned by [`create_design_canvas_tools`].
pub(crate) struct ToolContext {
    pub(crate) deps: DesignCanvasToolDeps,
    pub(crate) apps_on: bool,
    pub(crate) pages: DesignTurnPages,
    pub(crate) calls: AtomicUsize,
    pub(crate) inspect_calls: AtomicUsize,
    pub(crate) seen: Mutex<HashMap<String, String>>,
}

pub(crate) struct EditOutcome<T> {
    pub(crate) doc: DesignCanvas,
    pub(crate) value: T,
    pub(crate) show: Option<(String, Vec<String>)>,
    pub(crate) landed_none: bool,
    pub(crate) answer_from_saved: Option<Box<dyn FnOnce(&DesignCanvas) -> T + Send>>,
    pub(crate) unchanged: bool,
}

impl<T> EditOutcome<T> {
    pub(crate) fn simple(doc: DesignCanvas, value: T) -> Self {
        Self { doc, value, show: None, landed_none: false, answer_from_saved: None, unchanged: false }
    }
}

impl ToolContext {
    pub(crate) fn new_id(&self) -> String {
        if let Some(ref gen_id) = self.deps.new_id { gen_id() } else { Uuid::new_v4().to_string() }
    }

    pub(crate) fn hidden_styles(&self, frame: &DesignFrame) -> bool {
        !self.apps_on && frame.kind == DesignFrameKind::Styles
    }

    pub(crate) fn visible(&self, doc: &DesignCanvas) -> DesignCanvas {
        if self.apps_on { doc.clone() } else { without_styles_frames(doc) }
    }

    pub(crate) fn remember(&self, frames: &[&DesignFrame]) {
        let mut guard = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        for f in frames {
            guard.insert(f.id.clone(), box_key(f));
        }
    }

    pub(crate) fn now_iso(&self) -> String {
        if let Some(ref f) = self.deps.now_iso {
            return f();
        }
        let now = time::OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
            now.millisecond(),
        )
    }

    pub(crate) async fn run_tool<F, Fut>(&self, body: F) -> Result<CanvasToolOutput, CanvasToolExecError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<ToolValue, Result<ToolErr, CanvasToolExecError>>>,
    {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if count > DESIGN_CANVAS_CALLS_PER_TURN {
            return Ok(ToolValue::Json(json!({
                "status": "limit_reached",
                "limit": DESIGN_CANVAS_CALLS_PER_TURN,
                "message": format!(
                    "This turn has used its {} canvas calls, so the canvas takes no more changes until the person's next message. Do not retry: stop, tell the person what you finished and what is left, and let them ask you to go on.",
                    DESIGN_CANVAS_CALLS_PER_TURN
                ),
            }))
            .into_output());
        }
        if let Some(ref check) = self.deps.still_available
            && !check().await
        {
            return Ok(ToolValue::Json(json!({
                "status": "unavailable",
                "reason": "Design mode is off in this chat."
            }))
            .into_output());
        }
        match body().await {
            Ok(val) => Ok(val.into_output()),
            Err(Ok(tool_err)) => Ok(ToolValue::Json(json!({ "status": "error", "message": tool_err.0 })).into_output()),
            Err(Err(fatal)) => Err(fatal),
        }
    }

    pub(crate) async fn turn_for(&self) -> Result<String, Result<ToolErr, CanvasToolExecError>> {
        self.deps
            .store
            .workspace_id_of(&self.deps.chat_id)
            .await
            .ok_or_else(|| Err(CanvasToolExecError::Fatal("This chat is no longer available.".to_owned())))
    }

    pub(crate) async fn read(
        &self,
    ) -> Result<(DesignCanvas, DesignChatView, String), Result<ToolErr, CanvasToolExecError>> {
        let workspace_id = self.turn_for().await?;
        let (_, doc) = self
            .deps
            .store
            .get(&self.deps.chat_id, Some(&workspace_id))
            .await
            .map_err(|e| Err(CanvasToolExecError::Fatal(e)))?;
        let view =
            self.pages.view(&doc, &workspace_id).await.map_err(|e| Err(CanvasToolExecError::Fatal(e.to_string())))?;
        Ok((doc, view, workspace_id))
    }

    pub(crate) async fn show_on_canvas(&self, workspace_id: &str, page_id: &str, frame_ids: Vec<String>) {
        let focus_id = self.pages.show(workspace_id, page_id, None).await.ok().flatten();
        if let Some(ref focus) = self.deps.focus {
            focus(CanvasFocusRequest { page_id: page_id.to_owned(), frame_ids, focus_id });
        }
    }

    pub(crate) fn frame_in(
        &self,
        doc: &DesignCanvas,
        id: Option<&Value>,
        on_screen: &str,
    ) -> Result<DesignFrame, ToolErr> {
        let vis = self.visible(doc);
        let frame = frame_by_ref(&vis, id, on_screen)?;
        match frame {
            Some(f) if !self.hidden_styles(&f) => Ok(f),
            _ => Err(ToolErr::new(
                "No frame on this canvas has that id or shows that page. Call canvas_read for the current frames, or canvas_place_frame to put the page on the canvas.",
            )),
        }
    }

    pub(crate) fn beside_frame(
        &self,
        doc: &DesignCanvas,
        id: Option<&Value>,
        on_screen: &str,
    ) -> Result<DesignFrame, ToolErr> {
        let frame = self.frame_in(doc, id, on_screen)?;
        if frame.kind == DesignFrameKind::Connector {
            return Err(ToolErr::new("nextTo must name a frame, not a connector."));
        }
        Ok(frame)
    }

    pub(crate) async fn liveness_of(
        &self,
        doc: &DesignCanvas,
        workspace_id: &str,
    ) -> Arc<dyn Fn(&str) -> bool + Send + Sync> {
        let checked: HashSet<String> =
            chats_on_canvas(doc).into_iter().filter(|cid| cid != &self.deps.chat_id).collect();
        let Some(ref is_live) = self.deps.is_live else {
            return Arc::new(|_| true);
        };
        if checked.is_empty() {
            return Arc::new(|_| true);
        }
        let ids: Vec<String> = checked.iter().cloned().collect();
        let live = is_live(ids, workspace_id.to_owned()).await.unwrap_or_default();
        Arc::new(move |cid: &str| !checked.contains(cid) || live.contains(cid))
    }

    pub(crate) fn pages_answer(
        &self,
        doc: &DesignCanvas,
        on_screen: &str,
        is_live: &dyn Fn(&str) -> bool,
    ) -> Vec<Value> {
        doc.pages
            .iter()
            .map(|entry| {
                let frames = doc.frames.iter().filter(|f| f.page_id == entry.id && !self.hidden_styles(f)).count();
                let yours = doc.chat_pages.get(&self.deps.chat_id).map(String::as_str) == Some(entry.id.as_str());
                let other_chats = chats_on_page(doc, &entry.id, Some(is_live))
                    .into_iter()
                    .filter(|cid| cid != &self.deps.chat_id)
                    .count();
                json!({
                    "id": entry.id,
                    "name": entry.name,
                    "frames": frames,
                    "onScreen": entry.id == on_screen,
                    "yours": yours,
                    "otherChats": other_chats,
                })
            })
            .collect()
    }

    pub(crate) async fn edit<F>(
        &self,
        change: F,
        checked_in: Option<&str>,
    ) -> Result<Value, Result<ToolErr, CanvasToolExecError>>
    where
        F: FnOnce(&DesignCanvas, &DesignChatView) -> Result<EditOutcome<Value>, ToolErr> + Send,
    {
        if let Some(ref pend) = self.deps.pending_entry {
            pend().await;
        }
        let workspace_id = self.turn_for().await?;
        if let Some(checked) = checked_in
            && checked != workspace_id
        {
            return Err(Ok(ToolErr::new(
                "This chat moved to another workspace while the frame was being placed. Place it again.",
            )));
        }

        let seen_snapshot = self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let view_of =
            self.pages.resolver(&workspace_id).await.map_err(|e| Err(CanvasToolExecError::Fatal(e.to_string())))?;
        let chat_id_clone = self.deps.chat_id.clone();

        let value_slot: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let answer_slot: Arc<Mutex<Option<Box<dyn FnOnce(&DesignCanvas) -> Value + Send>>>> =
            Arc::new(Mutex::new(None));
        let landed_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let show_slot: Arc<Mutex<Option<(String, Vec<String>)>>> = Arc::new(Mutex::new(None));
        let report_slot: Arc<Mutex<Option<CoEditReport>>> = Arc::new(Mutex::new(None));
        let touched_slot: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let tool_err_slot: Arc<Mutex<Option<ToolErr>>> = Arc::new(Mutex::new(None));
        let unchanged_flag = Arc::new(AtomicBool::new(false));

        let v_c = Arc::clone(&value_slot);
        let a_c = Arc::clone(&answer_slot);
        let l_c = Arc::clone(&landed_slot);
        let s_c = Arc::clone(&show_slot);
        let r_c = Arc::clone(&report_slot);
        let t_c = Arc::clone(&touched_slot);
        let e_c = Arc::clone(&tool_err_slot);
        let u_c = Arc::clone(&unchanged_flag);

        let update_res = self
            .deps
            .store
            .update(
                &self.deps.chat_id,
                Some(&workspace_id),
                Box::new(move |doc: DesignCanvas| {
                    let view = view_of.resolve(&doc);
                    let outcome = match change(&doc, &view) {
                        Ok(o) => o,
                        Err(err) => {
                            *e_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                            return Err(unchanged_update_err());
                        }
                    };
                    if outcome.unchanged {
                        *v_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome.value);
                        u_c.store(true, Ordering::SeqCst);
                        return Err(unchanged_update_err());
                    }
                    let report = keep_persons_moves(&doc, &outcome.doc, &seen_snapshot);
                    let earlier: HashMap<&str, String> = doc
                        .frames
                        .iter()
                        .map(|f| (f.id.as_str(), serde_json::to_string(f).unwrap_or_default()))
                        .collect();
                    let touched: HashSet<String> = report
                        .doc
                        .frames
                        .iter()
                        .filter(|f| {
                            earlier.get(f.id.as_str()).map(String::as_str)
                                != Some(serde_json::to_string(f).unwrap_or_default().as_str())
                        })
                        .map(|f| f.id.clone())
                        .collect();
                    *t_c.lock().unwrap_or_else(|e| e.into_inner()) = touched;
                    *v_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome.value);
                    *a_c.lock().unwrap_or_else(|e| e.into_inner()) = outcome.answer_from_saved;
                    *s_c.lock().unwrap_or_else(|e| e.into_inner()) = outcome.show.clone();
                    let doc_unchanged = outcome.doc == doc;
                    let mut final_doc = report.doc.clone();
                    *r_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
                    if doc_unchanged || outcome.landed_none {
                        *l_c.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        return Ok(final_doc);
                    }
                    let show_page_exists = outcome
                        .show
                        .as_ref()
                        .map(|(pid, _)| pid.as_str())
                        .filter(|pid| final_doc.pages.iter().any(|p| p.id == *pid));
                    let landed = match show_page_exists {
                        Some(pid) => pid.to_owned(),
                        None => landed_page_id(&doc, &final_doc, &view.page_id),
                    };
                    *l_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(landed.clone());
                    final_doc = with_lazy_claim(&final_doc, &chat_id_clone, &landed, None);
                    Ok(final_doc)
                }),
                None,
            )
            .await;

        let saved = match update_res {
            Ok((_, saved)) => saved,
            Err(err) if is_unchanged_update_err(&err) => {
                if let Some(err) = tool_err_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    return Err(Ok(err));
                }
                if unchanged_flag.load(Ordering::SeqCst) {
                    return Ok(value_slot.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or(Value::Null));
                }
                return Err(Err(CanvasToolExecError::Fatal("Update aborted unexpectedly.".to_owned())));
            }
            Err(err) => {
                return Err(Err(CanvasToolExecError::Fatal(err.to_string())));
            }
        };

        (self.deps.broadcast)(DesignCanvasUpdated {
            workspace_id: workspace_id.clone(),
            chat_id: self.deps.chat_id.clone(),
            revision: saved.revision,
            aiden_turn: None,
            step: None,
        });
        let landed = landed_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(concrete_store) = self.deps.store.as_chat_canvases() {
            claim_with_room(ClaimWithRoomInput {
                chat_id: &self.deps.chat_id,
                workspace_id: &workspace_id,
                page_id: landed.as_deref(),
                saved: &saved,
                store: concrete_store,
                is_live: self.deps.is_live.clone(),
                broadcast: Arc::clone(&self.deps.broadcast),
                still_owned: None,
            })
            .await;
        }
        let touched = touched_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let touched_refs: Vec<&DesignFrame> = saved.frames.iter().filter(|f| touched.contains(&f.id)).collect();
        self.remember(&touched_refs);
        let report = report_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(ref rep) = report {
            let mut guard = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            for entry in &rep.changed {
                if let Some(now) = saved.frames.iter().find(|f| f.id == entry.id) {
                    guard.insert(entry.id.clone(), box_key(now));
                }
            }
        }
        let show_target = show_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((page_id, frame_ids)) = show_target {
            self.show_on_canvas(&workspace_id, &page_id, frame_ids).await;
        }
        let base_val = if let Some(answer_fn) = answer_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            answer_fn(&saved)
        } else {
            value_slot.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or(Value::Null)
        };
        Ok(with_co_edit_report(base_val, report.as_ref(), &saved))
    }
}

/// Build the full list of design canvas tools for one turn (`createDesignCanvasTools`).
pub fn create_design_canvas_tools(deps: DesignCanvasToolDeps) -> Vec<CanvasTool> {
    let apps_on = deps.design_live && deps.apps.is_some();
    let has_inspect_app = deps.inspect_app.is_some();
    let pages = deps.pages.clone().unwrap_or_else(|| {
        design_turn_pages(DesignTurnPagesOptions {
            views: None,
            chat_id: deps.chat_id.clone(),
            message: deps.view_state.clone(),
            prefer_kept_view: false,
        })
    });
    let ctx = Arc::new(ToolContext {
        deps,
        apps_on,
        pages,
        calls: AtomicUsize::new(0),
        inspect_calls: AtomicUsize::new(0),
        seen: Mutex::new(HashMap::new()),
    });

    let mut tools = vec![
        make_tool(
            "canvas_read",
            "Read design canvas",
            schemas::canvas_read_description(ctx.apps_on, ctx.deps.design_live),
            schemas::canvas_read_schema(),
            "safe",
            Arc::clone(&ctx),
            read_inspect::exec_canvas_read,
        ),
        make_tool(
            "canvas_place_frame",
            "Place on design canvas",
            schemas::canvas_place_frame_description(ctx.apps_on),
            schemas::canvas_place_frame_schema(ctx.apps_on),
            "never",
            Arc::clone(&ctx),
            place_update::exec_canvas_place_frame,
        ),
        make_tool(
            "canvas_update_frame",
            "Update design canvas frame",
            schemas::canvas_update_frame_description().to_owned(),
            schemas::canvas_update_frame_schema(ctx.apps_on),
            "never",
            Arc::clone(&ctx),
            place_update::exec_canvas_update_frame,
        ),
        make_tool(
            "canvas_remove_frame",
            "Remove design canvas frame",
            schemas::canvas_remove_frame_description().to_owned(),
            schemas::canvas_remove_frame_schema(),
            "never",
            Arc::clone(&ctx),
            place_update::exec_canvas_remove_frame,
        ),
        make_tool(
            "canvas_focus",
            "Show on design canvas",
            schemas::canvas_focus_description().to_owned(),
            schemas::canvas_focus_schema(),
            "never",
            Arc::clone(&ctx),
            read_inspect::exec_canvas_focus,
        ),
        make_tool(
            "canvas_arrange",
            "Arrange design canvas",
            schemas::canvas_arrange_description().to_owned(),
            schemas::canvas_arrange_schema(),
            "never",
            Arc::clone(&ctx),
            layout_pages::exec_canvas_arrange,
        ),
        make_tool(
            "canvas_page",
            "Change design canvas pages",
            schemas::canvas_page_description().to_owned(),
            schemas::canvas_page_schema(),
            "never",
            Arc::clone(&ctx),
            layout_pages::exec_canvas_page,
        ),
        make_tool(
            "canvas_inspect",
            "Inspect design page",
            schemas::canvas_inspect_description().to_owned(),
            schemas::canvas_inspect_schema(),
            "safe",
            Arc::clone(&ctx),
            read_inspect::exec_canvas_inspect,
        ),
    ];

    if has_inspect_app {
        tools.push(make_tool(
            "design_inspect",
            "Inspect live app",
            schemas::design_inspect_description().to_owned(),
            schemas::design_inspect_schema(),
            "safe",
            Arc::clone(&ctx),
            read_inspect::exec_design_inspect,
        ));
    }

    tools.push(make_tool(
        "canvas_comment",
        "Answer design comment",
        schemas::canvas_comment_description().to_owned(),
        schemas::canvas_comment_schema(),
        "never",
        Arc::clone(&ctx),
        read_inspect::exec_canvas_comment,
    ));
    tools.push(make_tool(
        "canvas_duplicate",
        "Duplicate on design canvas",
        schemas::canvas_duplicate_description(),
        schemas::canvas_duplicate_schema(),
        "never",
        Arc::clone(&ctx),
        layout_pages::exec_canvas_duplicate,
    ));
    tools.push(make_tool(
        "canvas_build",
        "Build on design canvas",
        schemas::canvas_build_description(),
        schemas::canvas_build_schema(),
        "never",
        Arc::clone(&ctx),
        layout_pages::exec_canvas_build,
    ));

    tools
}

fn make_tool<F, Fut>(
    name: &'static str,
    label: &'static str,
    description: String,
    parameters: Value,
    replay: &'static str,
    ctx: Arc<ToolContext>,
    handler: F,
) -> CanvasTool
where
    F: Fn(Arc<ToolContext>, Value, Option<Arc<AbortToken>>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolValue, Result<ToolErr, CanvasToolExecError>>> + Send + 'static,
{
    let handler = Arc::new(handler);
    CanvasTool {
        name,
        label,
        description,
        parameters,
        catalog_line: canvas_catalog_line(name),
        replay,
        executor: Arc::new(move |args, signal| {
            let ctx_c = Arc::clone(&ctx);
            let h = Arc::clone(&handler);
            Box::pin(async move { ctx_c.run_tool(|| h(Arc::clone(&ctx_c), args, signal)).await })
        }),
    }
}

// ---------------------------------------------------------------------------
// Co-edit protection (`keepPersonsMoves` / `withCoEditReport`)
// ---------------------------------------------------------------------------

pub(crate) struct ChangedBoxEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) box_val: Value,
}

pub(crate) struct CoEditReport {
    pub(crate) doc: DesignCanvas,
    pub(crate) changed: Vec<ChangedBoxEntry>,
    pub(crate) kept: Vec<String>,
}

pub(crate) fn js_num(v: f64) -> Value {
    if v.is_finite() && v.fract() == 0.0 && v >= (i64::MIN as f64) && v <= (i64::MAX as f64) {
        Value::from(v as i64)
    } else {
        json!(v)
    }
}

pub(crate) fn box_json(frame: &DesignFrame) -> Value {
    json!({
        "x": js_num(frame.x),
        "y": js_num(frame.y),
        "w": js_num(frame.w),
        "h": js_num(frame.h),
    })
}

pub(crate) fn box_key(frame: &DesignFrame) -> String {
    format!("{},{},{},{}", frame.x, frame.y, frame.w, frame.h)
}

pub(crate) fn keep_persons_moves(
    before: &DesignCanvas,
    after: &DesignCanvas,
    seen: &HashMap<String, String>,
) -> CoEditReport {
    let earlier: HashMap<&str, &DesignFrame> = before.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut changed: Vec<ChangedBoxEntry> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut refit: Vec<Option<String>> = Vec::new();

    let frames: Vec<DesignFrame> = after
        .frames
        .iter()
        .map(|frame| {
            let Some(was) = earlier.get(frame.id.as_str()).copied() else {
                return frame.clone();
            };
            let Some(saw) = seen.get(&frame.id) else {
                return frame.clone();
            };
            if saw == &box_key(was) {
                return frame.clone();
            }
            if serde_json::to_string(was).ok() == serde_json::to_string(frame).ok() {
                return frame.clone();
            }
            changed.push(ChangedBoxEntry { id: frame.id.clone(), title: was.title.clone(), box_val: box_json(was) });
            if box_key(frame) == box_key(was)
                || frame.kind == DesignFrameKind::Group
                || frame.kind == DesignFrameKind::Connector
            {
                return frame.clone();
            }
            let parts: Vec<f64> = saw.split(',').filter_map(|p| p.parse::<f64>().ok()).collect();
            if parts.len() != 4 {
                return frame.clone();
            }
            let (saw_x, saw_y, saw_w, saw_h) = (parts[0], parts[1], parts[2], parts[3]);
            let keep_place = (was.x != saw_x || was.y != saw_y) && (frame.x != was.x || frame.y != was.y);
            let keep_size = (was.w != saw_w || was.h != saw_h) && (frame.w != was.w || frame.h != was.h);
            if !keep_place && !keep_size {
                return frame.clone();
            }
            kept.push(frame.id.clone());
            refit.push(frame.group_id.clone());
            refit.push(was.group_id.clone());
            let mut out = frame.clone();
            if keep_place {
                out.x = was.x;
                out.y = was.y;
            }
            if keep_size {
                out.w = was.w;
                out.h = was.h;
            }
            out
        })
        .collect();

    if kept.is_empty() {
        return CoEditReport { doc: after.clone(), changed, kept };
    }
    let mut updated = after.clone();
    updated.frames = frames;
    let synced = sync_connectors(&updated);
    let refit_refs: Vec<Option<&str>> = refit.iter().map(|s| s.as_deref()).collect();
    CoEditReport { doc: refit_groups(&synced, refit_refs), changed, kept }
}

pub(crate) fn with_co_edit_report(value: Value, report: Option<&CoEditReport>, saved: &DesignCanvas) -> Value {
    let Some(report) = report else {
        return value;
    };
    if report.changed.is_empty() {
        return value;
    }
    let Value::Object(mut answer) = value else {
        return value;
    };
    let now: HashMap<&str, &DesignFrame> = saved.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    if !report.kept.is_empty() {
        let patch_entry = |entry: Value| -> Value {
            let Value::Object(mut map) = entry else {
                return entry;
            };
            let id = map.get("id").and_then(Value::as_str).map(str::to_owned);
            if let Some(fid) = id
                && map.contains_key("box")
                && let Some(frame) = now.get(fid.as_str())
            {
                map.insert("box".to_owned(), box_json(frame));
            }
            Value::Object(map)
        };
        for key in ["frame", "group"] {
            if let Some(v) = answer.remove(key) {
                answer.insert(key.to_owned(), patch_entry(v));
            }
        }
        for key in ["frames", "groups"] {
            if let Some(Value::Array(arr)) = answer.remove(key) {
                answer.insert(key.to_owned(), Value::Array(arr.into_iter().map(patch_entry).collect()));
            }
        }
    }
    let changed_since: Vec<Value> = report
        .changed
        .iter()
        .map(|entry| {
            let b = now.get(entry.id.as_str()).map(|f| box_json(f)).unwrap_or_else(|| entry.box_val.clone());
            json!({ "id": entry.id, "title": entry.title, "box": b })
        })
        .collect();
    answer.insert("changedSinceRead".to_owned(), Value::Array(changed_since));
    if !report.kept.is_empty() {
        answer.insert("keptPersonsBox".to_owned(), json!(report.kept));
    }
    answer.insert(
        "coEdit".to_owned(),
        Value::String(
            if !report.kept.is_empty() {
                "The person moved or resized these frames since you last read them, so they keep the place or size the person gave them; the rest of the change landed. Work from the boxes here, and ask before moving them again."
            } else {
                "The person moved or resized these frames since you last read them; the boxes here are where they are now."
            }
            .to_owned(),
        ),
    );
    Value::Object(answer)
}

// ---------------------------------------------------------------------------
// Shared argument validators & domain helpers
// ---------------------------------------------------------------------------

pub(crate) fn obj_of(raw: &Value) -> Map<String, Value> {
    raw.as_object().cloned().unwrap_or_default()
}

pub(crate) fn slice_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub(crate) fn text_arg(value: Option<&Value>, field: &str, max: usize) -> Result<String, ToolErr> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(ToolErr::new(format!("{field} must be a non-empty string.")));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(ToolErr::new(format!("{field} must be a non-empty string.")));
    }
    Ok(slice_chars(trimmed, max))
}

pub(crate) fn optional_number(value: Option<&Value>, field: &str) -> Result<Option<f64>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() => Ok(Some(n)),
            _ => Err(ToolErr::new(format!("{field} must be a number."))),
        },
    }
}

pub(crate) fn optional_boolean(value: Option<&Value>, field: &str) -> Result<Option<bool>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err(ToolErr::new(format!("{field} must be true or false."))),
    }
}

pub(crate) fn design_width_arg(value: Option<&Value>) -> Result<Option<u32>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            if let Some(n) = v.as_u64()
                && let Ok(w) = u32::try_from(n)
                && DESIGN_WIDTHS.contains(&w)
            {
                return Ok(Some(w));
            }
            let list = DESIGN_WIDTHS.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            Err(ToolErr::new(format!("designWidth must be one of {list}.")))
        }
    }
}

pub(crate) fn checked_path(root: &Path, value: Option<&Value>, kind: DesignFrameKind) -> Result<String, ToolErr> {
    let Some(path_str) = value.and_then(Value::as_str) else {
        return Err(ToolErr::new("path must be a workspace-relative path such as design/home.html."));
    };
    if !is_design_relative_path(path_str) {
        return Err(ToolErr::new("path must be a workspace-relative path such as design/home.html."));
    }
    let encoded = encode_design_url_path(path_str);
    let resolved = resolve_design_file(root, &encoded);
    let mime = match resolved {
        DesignResolveResult::Ok { mime_type, .. } => mime_type,
        DesignResolveResult::Err { status } => {
            return Err(ToolErr::new(if status == 413 {
                "That file is larger than 8 MiB, so the canvas cannot show it.".to_owned()
            } else {
                format!(
                    "There is no file the canvas can show at {path_str}. Write the file first, inside the workspace."
                )
            }));
        }
    };
    let base_mime = mime.split(';').next().unwrap_or("");
    if kind == DesignFrameKind::File && base_mime != "text/html" {
        return Err(ToolErr::new("A file frame shows an HTML page; use kind \"image\" for a picture."));
    }
    if kind == DesignFrameKind::Image
        && !matches!(base_mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/svg+xml")
    {
        return Err(ToolErr::new("An image frame needs a PNG, JPEG, GIF, WebP or SVG file."));
    }
    Ok(path_str.to_owned())
}

pub(crate) fn group_of(
    doc: &DesignCanvas,
    group_id: Option<&Value>,
    page_id: &str,
    current_group_id: Option<&str>,
) -> Result<Option<String>, ToolErr> {
    let Some(val) = group_id else {
        return Ok(None);
    };
    if val.is_null() || val.as_str() == Some("") {
        return Ok(None);
    }
    let group = val
        .as_str()
        .and_then(|gid| doc.frames.iter().find(|f| f.id == gid && is_design_container(f.kind) && f.page_id == page_id));
    let Some(group) = group else {
        return Err(ToolErr::new("groupId must be the id of a group or frame (artboard) on the same page."));
    };
    if group.locked == Some(true) && current_group_id != Some(group.id.as_str()) {
        let label = if group.title.is_empty() { &group.id } else { &group.title };
        let quoted = serde_json::to_string(label).unwrap_or_else(|_| format!("\"{label}\""));
        return Err(ToolErr::new(format!(
            "{quoted} is locked, so nothing can be put in it. Unlock it only if the person asked."
        )));
    }
    Ok(Some(group.id.clone()))
}

pub(crate) fn design_color_str(c: DesignColor) -> &'static str {
    match c {
        DesignColor::Ink => "ink",
        DesignColor::Gray => "gray",
        DesignColor::Blue => "blue",
        DesignColor::Green => "green",
        DesignColor::Yellow => "yellow",
        DesignColor::Red => "red",
        DesignColor::Purple => "purple",
        DesignColor::Teal => "teal",
        DesignColor::Pink => "pink",
    }
}

pub(crate) fn color_arg(value: Option<&Value>, field: &str) -> Result<Option<DesignColor>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match DesignColor::parse(s) {
            Some(c) => Ok(Some(c)),
            None => {
                let list = DESIGN_COLORS.iter().map(|c| design_color_str(*c)).collect::<Vec<_>>().join(", ");
                Err(ToolErr::new(format!("{field} must be one of {list}.")))
            }
        },
        _ => {
            let list = DESIGN_COLORS.iter().map(|c| design_color_str(*c)).collect::<Vec<_>>().join(", ");
            Err(ToolErr::new(format!("{field} must be one of {list}.")))
        }
    }
}

pub(crate) fn text_size_arg(value: Option<&Value>) -> Result<Option<DesignTextSize>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s == "small" => Ok(Some(DesignTextSize::Small)),
        Some(Value::String(s)) if s == "medium" => Ok(Some(DesignTextSize::Medium)),
        Some(Value::String(s)) if s == "large" => Ok(Some(DesignTextSize::Large)),
        _ => Err(ToolErr::new("size must be \"small\", \"medium\" or \"large\".")),
    }
}

pub(crate) fn arrow_of(value: Option<&Value>) -> Result<Option<aiden_design_core::schema::DesignArrow>, ToolErr> {
    use aiden_design_core::schema::DesignArrow;
    match value {
        None | Some(Value::Null) => Ok(Some(DesignArrow::End)),
        Some(Value::String(s)) if s == "end" => Ok(Some(DesignArrow::End)),
        Some(Value::String(s)) if s == "none" => Ok(None),
        Some(Value::String(s)) if s == "both" => Ok(Some(DesignArrow::Both)),
        _ => Err(ToolErr::new("arrow must be \"end\", \"both\" or \"none\".")),
    }
}

pub(crate) fn takes_fill(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::Shape | DesignFrameKind::Note | DesignFrameKind::Frame)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DrawnLook {
    pub(crate) words: Option<String>,
    pub(crate) size: Option<DesignTextSize>,
    pub(crate) fill: Option<DesignColor>,
    pub(crate) outline: Option<DesignColor>,
    pub(crate) shape: Option<DesignShapeKind>,
}

pub(crate) fn drawn_look(kind: DesignFrameKind, p: &Map<String, Value>, field: &str) -> Result<DrawnLook, ToolErr> {
    let at = field.strip_suffix('.').unwrap_or(field);
    let words = p.get("text").and_then(Value::as_str).map(|s| slice_chars(s, DesignCanvasLimits::NOTE_CHARS));
    if kind == DesignFrameKind::Text && words.as_deref().is_none_or(|w| w.trim().is_empty()) {
        return Err(ToolErr::new(if at.is_empty() {
            "A text item needs text.".to_owned()
        } else {
            format!("{at}: a text item needs text.")
        }));
    }
    let size = match kind {
        DesignFrameKind::Text => Some(text_size_arg(p.get("size"))?.unwrap_or(DesignTextSize::Medium)),
        DesignFrameKind::Note => text_size_arg(p.get("size"))?,
        _ => None,
    };
    if let Some(fv) = p.get("fill")
        && !fv.is_null()
        && !takes_fill(kind)
    {
        return Err(ToolErr::new(if at.is_empty() {
            "Only a shape, a note or an artboard (kind frame) has a fill.".to_owned()
        } else {
            format!("{at}: only a shape, a note or an artboard (kind frame) has a fill.")
        }));
    }
    let fill = if kind == DesignFrameKind::Shape {
        Some(color_arg(p.get("fill"), &format!("{field}fill"))?.unwrap_or(DesignColor::Blue))
    } else if takes_fill(kind) {
        color_arg(p.get("fill"), &format!("{field}fill"))?
    } else {
        None
    };
    let outline = if matches!(
        kind,
        DesignFrameKind::Shape | DesignFrameKind::Text | DesignFrameKind::Note | DesignFrameKind::Connector
    ) {
        let parsed = color_arg(p.get("color"), &format!("{field}color"))?;
        parsed.or(match kind {
            DesignFrameKind::Shape => Some(DesignColor::Blue),
            DesignFrameKind::Connector => Some(DesignColor::Gray),
            _ => None,
        })
    } else {
        None
    };
    let shape = if kind == DesignFrameKind::Shape {
        Some(if p.get("shape").and_then(Value::as_str) == Some("oval") {
            DesignShapeKind::Oval
        } else {
            DesignShapeKind::Rect
        })
    } else {
        None
    };
    Ok(DrawnLook { words, size, fill, outline, shape })
}

pub(crate) fn apply_drawn_fields(frame: &mut DesignFrame, kind: DesignFrameKind, look: &DrawnLook) {
    if kind == DesignFrameKind::Note {
        frame.text = Some(look.words.clone().unwrap_or_default());
    } else if matches!(kind, DesignFrameKind::Text | DesignFrameKind::Shape)
        && let Some(ref w) = look.words
        && !w.is_empty()
    {
        frame.text = Some(w.clone());
    }
    if let Some(sh) = look.shape {
        frame.shape = Some(sh);
        frame.stroke_width = Some(2.0);
    }
    if kind == DesignFrameKind::Connector {
        frame.stroke_width = Some(2.0);
    }
    if let Some(sz) = look.size {
        frame.size = Some(sz);
    }
    if let Some(fl) = look.fill {
        frame.fill = Some(fl);
    }
    if let Some(c) = look.outline {
        frame.color = Some(c);
    }
}

pub(crate) fn drawn_height(kind: DesignFrameKind, look: &DrawnLook, fallback: f64) -> f64 {
    if kind == DesignFrameKind::Text
        && let Some(sz) = look.size
    {
        let line_h = match sz {
            DesignTextSize::Small => 19.0,
            DesignTextSize::Medium => 24.0,
            DesignTextSize::Large => 42.0,
        };
        let lines = look.words.as_deref().map(|w| w.split('\n').count()).unwrap_or(1);
        return line_h * (lines as f64);
    }
    fallback
}

pub(crate) fn default_box_for(kind: DesignFrameKind) -> (f64, f64) {
    match kind {
        DesignFrameKind::Image => (320.0, 240.0),
        DesignFrameKind::Note => (240.0, 160.0),
        DesignFrameKind::Group | DesignFrameKind::Frame => (640.0, 400.0),
        DesignFrameKind::Text => (240.0, 24.0),
        DesignFrameKind::Shape => (160.0, 100.0),
        _ => (1.0, 1.0),
    }
}

#[derive(Debug, Default)]
pub(crate) struct StylePatch {
    pub(crate) dark: Option<Option<bool>>,
    pub(crate) tweaks: Option<Option<IndexMap<String, String>>>,
    pub(crate) radius: Option<f64>,
    pub(crate) guide: Option<Option<DesignGuide>>,
    pub(crate) paper: Option<DesignPaper>,
    pub(crate) print_mode: Option<DesignPrintMode>,
}

pub(crate) fn has_tweak_values(tweaks: Option<&Value>) -> bool {
    tweaks.and_then(Value::as_object).is_some_and(|obj| obj.values().any(|v| !v.is_null()))
}

pub(crate) fn style_patch(
    kind: DesignFrameKind,
    shape: Option<DesignShapeKind>,
    p: &Map<String, Value>,
    tweaks_before: Option<&IndexMap<String, String>>,
    declared: Option<(&str, Option<&[String]>)>,
) -> Result<StylePatch, ToolErr> {
    let mut patch = StylePatch::default();
    if let Some(dark) = optional_boolean(p.get("dark"), "dark")? {
        if !is_design_printable(kind) {
            return Err(ToolErr::new("Only a file or artifact frame has a dark look."));
        }
        patch.dark = Some(if dark { Some(true) } else { None });
    }
    if let Some(tv) = p.get("tweaks")
        && !tv.is_null()
    {
        if kind != DesignFrameKind::File {
            return Err(ToolErr::new("Only a file frame has tweaks."));
        }
        let Some(obj) = tv.as_object() else {
            return Err(ToolErr::new(
                "tweaks must map CSS variables (--name) or data attributes (data-name) to values.",
            ));
        };
        let mut next: IndexMap<String, String> = tweaks_before.cloned().unwrap_or_default();
        for (name, val) in obj {
            if !is_design_tweak_target(name) {
                let q = serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""));
                return Err(ToolErr::new(format!(
                    "The tweak {q} must be a CSS variable (--name) or a data attribute (data-name)."
                )));
            }
            if val.is_null() {
                next.shift_remove(name);
                continue;
            }
            if let Some((path, Some(names))) = declared
                && !names.iter().any(|n| n == name)
            {
                let q = serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""));
                return Err(ToolErr::new(if names.is_empty() {
                    format!(
                        "{path} declares no tweak controls, so {q} would change nothing. Add a <script type=\"application/aiden-tweaks\"> block to the page first."
                    )
                } else {
                    format!("{path} has no tweak {q}. Its tweaks are {}.", names.join(", "))
                }));
            }
            let Some(vs) = val.as_str() else {
                return Err(ToolErr::new(format!(
                    "The value for {name} must be text of at most {} characters without quotes, braces, semicolons or url().",
                    DesignTweakLimits::VALUE_CHARS
                )));
            };
            if !is_design_tweak_value(vs) {
                return Err(ToolErr::new(format!(
                    "The value for {name} must be text of at most {} characters without quotes, braces, semicolons or url().",
                    DesignTweakLimits::VALUE_CHARS
                )));
            }
            next.insert(name.clone(), vs.to_owned());
        }
        if next.len() > DesignTweakLimits::CONTROLS {
            return Err(ToolErr::new(format!("A page keeps at most {} tweak values.", DesignTweakLimits::CONTROLS)));
        }
        patch.tweaks = Some(if next.is_empty() { None } else { Some(next) });
    }
    if let Some(radius) = optional_number(p.get("radius"), "radius")? {
        if kind != DesignFrameKind::Frame && !(kind == DesignFrameKind::Shape && shape == Some(DesignShapeKind::Rect)) {
            return Err(ToolErr::new("Only an artboard (kind frame) or a rect shape has a corner radius."));
        }
        patch.radius = Some(radius.round().clamp(0.0, DesignCanvasLimits::MAX_RADIUS));
    }
    if let Some(gv) = p.get("guide")
        && !gv.is_null()
    {
        if !can_design_guide(kind) {
            return Err(ToolErr::new("Only a file, artifact or artboard has a layout guide."));
        }
        match gv.as_str() {
            Some("none") => patch.guide = Some(None),
            Some(s) if DesignGuide::parse(s).is_some() => patch.guide = Some(DesignGuide::parse(s)),
            _ => {
                let mut all: Vec<&str> = DESIGN_GUIDES
                    .iter()
                    .map(|g| match g {
                        DesignGuide::Columns4 => "columns-4",
                        DesignGuide::Columns8 => "columns-8",
                        DesignGuide::Columns12 => "columns-12",
                        DesignGuide::Grid8 => "grid-8",
                    })
                    .collect();
                all.push("none");
                return Err(ToolErr::new(format!("guide must be one of {}.", all.join(", "))));
            }
        }
    }
    if let Some(pv) = p.get("paper")
        && !pv.is_null()
    {
        if !is_design_printable(kind) {
            return Err(ToolErr::new("Only a file or artifact frame has a paper size."));
        }
        match pv.as_str() {
            Some("letter") => patch.paper = Some(DesignPaper::Letter),
            Some("a4") => patch.paper = Some(DesignPaper::A4),
            _ => return Err(ToolErr::new("paper must be \"letter\" or \"a4\".")),
        }
    }
    if let Some(pm) = p.get("printMode")
        && !pm.is_null()
    {
        if !is_design_printable(kind) {
            return Err(ToolErr::new("Only a file or artifact frame has a print mode."));
        }
        match pm.as_str() {
            Some("flow") => patch.print_mode = Some(DesignPrintMode::Flow),
            Some("fixed") => patch.print_mode = Some(DesignPrintMode::Fixed),
            _ => return Err(ToolErr::new("printMode must be \"flow\" or \"fixed\".")),
        }
    }
    Ok(patch)
}

pub(crate) fn apply_style(frame: &mut DesignFrame, patch: &StylePatch) {
    if let Some(dark) = patch.dark {
        frame.dark = dark;
    }
    if let Some(ref tweaks) = patch.tweaks {
        frame.tweaks = tweaks.clone();
    }
    if let Some(r) = patch.radius {
        frame.radius = Some(r);
    }
    if let Some(g) = patch.guide {
        frame.guide = g;
    }
    if let Some(p) = patch.paper {
        frame.paper = Some(p);
    }
    if let Some(pm) = patch.print_mode {
        frame.print_mode = Some(pm);
    }
}

pub(crate) fn frame_by_ref(
    doc: &DesignCanvas,
    value: Option<&Value>,
    on_screen: &str,
) -> Result<Option<DesignFrame>, ToolErr> {
    let Some(raw_str) = value.and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(frame) = design_frame_by_id_or_path(doc, Some(raw_str), Some(on_screen)) else {
        return Ok(None);
    };
    if frame.id == raw_str {
        return Ok(Some(frame.clone()));
    }
    let meant: Vec<&DesignFrame> = doc
        .frames
        .iter()
        .filter(|e| e.kind == DesignFrameKind::File && e.path == frame.path && e.page_id == frame.page_id)
        .collect();
    if meant.len() > 1 {
        let list = meant.iter().take(10).map(|e| format!("\"{}\"", e.id)).collect::<Vec<_>>().join(", ");
        let path_str = frame.path.as_deref().unwrap_or("");
        return Err(ToolErr::new(format!(
            "{path_str} is shown in {} frames ({list}). Name the one you mean by its id.",
            meant.len()
        )));
    }
    Ok(Some(frame.clone()))
}

pub(crate) fn end_of(
    doc: &DesignCanvas,
    value: Option<&Value>,
    field: &str,
    page_id: &str,
    self_id: Option<&str>,
) -> Result<DesignConnectorEnd, ToolErr> {
    let Some(raw) = value.and_then(Value::as_object) else {
        return Err(ToolErr::new(format!("{field} must be {{ frameId }} or {{ x, y }}.")));
    };
    if let Some(fid_val) = raw.get("frameId")
        && !fid_val.is_null()
        && fid_val.as_str() != Some("")
    {
        let frame = frame_by_ref(doc, Some(fid_val), page_id)?;
        let Some(frame) = frame else {
            return Err(ToolErr::new(format!(
                "{field}.frameId must be the id of a frame on the same page that is not an arrow, line or drawing, or the path of a page that frame shows."
            )));
        };
        if frame.page_id != page_id || self_id == Some(frame.id.as_str()) || !can_attach_to(&frame) {
            return Err(ToolErr::new(format!(
                "{field}.frameId must be the id of a frame on the same page that is not an arrow, line or drawing, or the path of a page that frame shows."
            )));
        }
        let side = match raw.get("side") {
            None => None,
            Some(Value::String(s)) if s == "top" => Some(DesignSide::Top),
            Some(Value::String(s)) if s == "right" => Some(DesignSide::Right),
            Some(Value::String(s)) if s == "bottom" => Some(DesignSide::Bottom),
            Some(Value::String(s)) if s == "left" => Some(DesignSide::Left),
            _ => return Err(ToolErr::new(format!("{field}.side must be top, right, bottom or left."))),
        };
        return Ok(DesignConnectorEnd {
            x: js_round(frame.x + frame.w / 2.0),
            y: js_round(frame.y + frame.h / 2.0),
            frame_id: Some(frame.id),
            side,
        });
    }
    let x = optional_number(raw.get("x"), &format!("{field}.x"))?;
    let y = optional_number(raw.get("y"), &format!("{field}.y"))?;
    let (Some(x), Some(y)) = (x, y) else {
        return Err(ToolErr::new(format!("{field} must be {{ frameId }} or {{ x, y }}.")));
    };
    Ok(DesignConnectorEnd { x: clamp_coord(x), y: clamp_coord(y), frame_id: None, side: None })
}

pub(crate) fn beside_of(value: Option<&Value>, field: &str) -> Result<DesignBeside, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(DesignBeside::Right),
        Some(Value::String(s)) if s == "right" => Ok(DesignBeside::Right),
        Some(Value::String(s)) if s == "left" => Ok(DesignBeside::Left),
        Some(Value::String(s)) if s == "below" => Ok(DesignBeside::Below),
        Some(Value::String(s)) if s == "above" => Ok(DesignBeside::Above),
        _ => Err(ToolErr::new(format!("{field} must be right, left, below or above."))),
    }
}

pub(crate) fn blockers_on<'a>(doc: &'a DesignCanvas, page_id: &str, skip: &HashSet<&str>) -> Vec<&'a DesignFrame> {
    doc.frames
        .iter()
        .filter(|f| f.page_id == page_id && !is_design_line(f.kind) && !skip.contains(f.id.as_str()))
        .collect()
}

pub(crate) fn group_beside(doc: &DesignCanvas, anchor: &DesignFrame) -> Option<String> {
    let gid = anchor.group_id.as_deref()?;
    let g = doc.frames.iter().find(|f| f.id == gid)?;
    (g.kind == DesignFrameKind::Group && g.locked != Some(true)).then(|| g.id.clone())
}

pub(crate) fn page_of(doc: &DesignCanvas, value: Option<&Value>, on_screen: &str) -> Result<String, ToolErr> {
    let Some(v) = value else {
        return Ok(on_screen.to_owned());
    };
    if v.is_null() || v.as_str() == Some("") {
        return Ok(on_screen.to_owned());
    }
    let raw_str = v.as_str().unwrap_or("");
    let wanted = raw_str.trim().to_lowercase();
    if let Some(p) = doc
        .pages
        .iter()
        .find(|e| e.id == raw_str)
        .or_else(|| doc.pages.iter().find(|e| e.name.to_lowercase() == wanted))
    {
        return Ok(p.id.clone());
    }
    let quoted_val = serde_json::to_string(v).unwrap_or_else(|_| "\"\"".to_owned());
    let names = doc
        .pages
        .iter()
        .map(|e| serde_json::to_string(&e.name).unwrap_or_else(|_| format!("\"{}\"", e.name)))
        .collect::<Vec<_>>()
        .join(", ");
    Err(ToolErr::new(format!("There is no page named {quoted_val}. The pages are: {names}.")))
}

pub(crate) fn box_for_width(frame: &DesignFrame, before: u32, after: u32) -> (f64, f64) {
    if before == after {
        return (frame.w, frame.h);
    }
    let (old_w, old_h) = default_file_box(before);
    if frame.w == old_w && frame.h == old_h {
        return default_file_box(after);
    }
    (clamp_size((frame.w * f64::from(after)) / f64::from(before), Some(DesignFrameKind::File), None), frame.h)
}

pub(crate) fn join_refusal_message(reason: JoinAppVariantRefusal) -> String {
    match reason {
        JoinAppVariantRefusal::Locked => "the original is locked, so this frame stays where it was.".to_owned(),
        JoinAppVariantRefusal::LockedGroup => {
            "a group it would join or leave is locked, so it stays where it was.".to_owned()
        }
        JoinAppVariantRefusal::PageFull => format!(
            "the page is full ({} frames), so there's no room for the set's group.",
            DesignCanvasLimits::FRAMES_PER_PAGE
        ),
        JoinAppVariantRefusal::CanvasFull => format!(
            "the canvas is full ({} frames), so there's no room for the set's group.",
            DesignCanvasLimits::FRAMES
        ),
        JoinAppVariantRefusal::NotFound => "it isn't an app frame on the original's page.".to_owned(),
        JoinAppVariantRefusal::Person => "the person placed it, so it stays where they put it.".to_owned(),
    }
}

pub(crate) fn app_roots_of(snapshot: &ToolAppsSnapshot) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for root in snapshot
        .apps
        .iter()
        .map(|a| a.app_root.as_str())
        .chain(snapshot.candidates.iter().map(String::as_str))
        .chain(snapshot.chosen.iter().map(String::as_str))
    {
        if seen.insert(root.to_owned()) {
            out.push(root.to_owned());
        }
    }
    out
}

pub(crate) fn app_viewport_side_arg(value: Option<&Value>, field: &str) -> Result<i64, ToolErr> {
    match value {
        None | Some(Value::Null) => {
            Ok(if field == "width" { APP_DEFAULT_VIEWPORT.width } else { APP_DEFAULT_VIEWPORT.height })
        }
        Some(v) => {
            let jv = JValue::from(v.clone());
            is_app_viewport_side(Some(&jv)).ok_or_else(|| {
                ToolErr::new(format!(
                    "{field} must be a whole number from {} to {}.",
                    AppFrameLimits::MIN_VIEWPORT,
                    AppFrameLimits::MAX_VIEWPORT
                ))
            })
        }
    }
}

pub(crate) fn app_scale_arg(value: Option<&Value>) -> Result<f64, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(APP_DEFAULT_SCALE),
        Some(v) => {
            let jv = JValue::from(v.clone());
            is_app_scale(Some(&jv)).map(round_app_scale).ok_or_else(|| {
                ToolErr::new(format!(
                    "scale must be from {} to {}.",
                    AppFrameLimits::MIN_SCALE,
                    AppFrameLimits::MAX_SCALE
                ))
            })
        }
    }
}

pub(crate) fn app_route_arg(value: Option<&Value>) -> Result<String, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok("/".to_owned()),
        Some(Value::String(s)) => {
            let Some(route) = app_route_from_str(s) else {
                return Err(ToolErr::new(format!(
                    "route must start with one / and stay on the app (no // at the start, no backslash), with no hidden characters, at most {} characters.",
                    AppFrameLimits::ROUTE_CHARS
                )));
            };
            if !is_concrete_route(&route) {
                let q = serde_json::to_string(&route).unwrap_or_else(|_| format!("\"{route}\""));
                let q_short = slice_chars(&q, 120);
                return Err(ToolErr::new(format!(
                    "route {q_short} is a pattern; fill each [bracket] with a real value, such as /blog/hello-world. .aiden/canvas.json params can give the app's values."
                )));
            }
            Ok(route)
        }
        _ => Err(ToolErr::new(format!(
            "route must start with one / and stay on the app (no // at the start, no backslash), with no hidden characters, at most {} characters.",
            AppFrameLimits::ROUTE_CHARS
        ))),
    }
}

pub(crate) fn app_device_arg(value: Option<&Value>) -> Result<Option<AppDevicePreset>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match AppDevice::parse(s) {
            Some(dev) => Ok(Some(dev.preset())),
            None => Err(ToolErr::new(app_device_error_msg())),
        },
        _ => Err(ToolErr::new(app_device_error_msg())),
    }
}

fn app_device_error_msg() -> String {
    let names = APP_DEVICE_NAMES.iter().map(|n| format!("\"{}\"", n.as_str())).collect::<Vec<_>>().join(", ");
    let details = APP_DEVICE_NAMES
        .iter()
        .map(|n| {
            let d = n.preset();
            format!("{} {} × {}", d.label, d.width, d.height)
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("device must be one of {names} ({details}).")
}

pub(crate) fn app_label_arg(value: Option<&Value>) -> Result<Option<String>, ToolErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.encode_utf16().count() > AppFrameLimits::LABEL_CHARS {
                return Err(ToolErr::new(format!(
                    "label must be text of at most {} characters.",
                    AppFrameLimits::LABEL_CHARS
                )));
            }
            let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
            Ok((!clean.is_empty()).then_some(clean))
        }
        _ => Err(ToolErr::new(format!("label must be text of at most {} characters.", AppFrameLimits::LABEL_CHARS))),
    }
}

pub(crate) fn delete_refusal(
    doc: &DesignCanvas,
    page_id: &str,
    is_live: &dyn Fn(&str) -> bool,
    chat_id: &str,
) -> Option<String> {
    let kept = doc
        .frames
        .iter()
        .filter(|f| {
            f.page_id == page_id
                && (f.created_by == aiden_design_core::schema::DesignAuthor::Person || f.locked == Some(true))
        })
        .count();
    let others = chats_on_page(doc, page_id, Some(is_live)).into_iter().filter(|other| other != chat_id).count();
    let mut reasons = Vec::new();
    if kept > 0 {
        reasons.push(format!(
            "holds {} {} the person added or locked",
            kept,
            if kept == 1 { "frame" } else { "frames" }
        ));
    }
    if others > 0 {
        reasons.push(format!("is the page of {} {}", others, if others == 1 { "other chat" } else { "other chats" }));
    }
    if reasons.is_empty() {
        return None;
    }
    Some(format!("That page {}. Delete it only if the person asked, and then pass force: true.", reasons.join(" and ")))
}

pub(crate) fn given_val(v: Option<&Value>) -> bool {
    v.is_some_and(|x| !x.is_null())
}

pub(crate) fn clamp_size_axis(value: f64, kind: DesignFrameKind, axis: Option<SizeAxis>) -> f64 {
    clamp_size(value, Some(kind), axis)
}

pub(crate) fn default_viewport_for(kind: DesignFrameKind) -> AppViewport {
    if kind == DesignFrameKind::Component {
        aiden_design_core::component_frame::COMPONENT_DEFAULT_VIEWPORT
    } else {
        APP_DEFAULT_VIEWPORT
    }
}

pub(crate) fn default_file_width() -> u32 {
    DESIGN_DEFAULT_FILE_WIDTH
}
