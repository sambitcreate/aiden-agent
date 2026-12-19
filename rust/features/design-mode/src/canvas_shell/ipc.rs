//! Real host IPC contract for the Design Canvas shell (`window.aidenAPI.designCanvas.*`).
//!
//! Production runtimes and views depend strictly on [`DesignCanvasIpc`]; all scripted fakes
//! and call-recording doubles live exclusively in test support.

use std::collections::BTreeMap;

use aiden_design_canvas::components::common::DesignBoardSnapshot;
use aiden_design_core::app_frame_errors::AppFrameErrorReport;
use aiden_design_core::app_frame_events::{DesignAppFrameMountError, DesignAppFrameMountResult};
use aiden_design_core::design_app::DesignAppsSnapshot;
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::DesignCanvas;
use aiden_design_core::styles_frame::StylesComponentRef;
use aiden_design_core::text_edit::DesignTextChange;
use aiden_design_core::tweaks::DesignTweakValues;
use aiden_json::Value;

use crate::app_actions::app_adopt::{AdoptExecuteRequest, DesignAdoptPlanReply, DesignAdoptResult};
use crate::app_actions::app_page_actions::{AddAppViewReply, AppViewSize, PageActionError};
use crate::app_actions::app_route_picker::{
    AppRoutePlaceAnswer, AppRoutePlaceError, AppRoutePlaceRequest, AppRoutesAnswer, AppRoutesError,
};
use crate::canvas_core::consistency_check::DesignSystemReply;
use crate::canvas_shell::design_canvas_state::{adopt_plan_reply, adopt_result};
use crate::canvas_shell::design_view::{DesignViewReport, KeptDesignView};
use crate::frame_helpers::styles_frame_data::StylesWatchAnswer;
use crate::panels::component_card_picker::{
    ComponentCardPlacerRequest, ComponentCardsLoadAnswer, ComponentCardsPlaceAnswer, ComponentCardsPlaceError,
};

/// Whether an IPC request completed immediately or is pending an asynchronous reply.
///
/// Production transports send the IPC request and return [`IpcDispatch::Pending`], later
/// delivering the reply via the runtime/shell's `deliver_*` methods.
#[derive(Debug, Clone, PartialEq)]
pub enum IpcDispatch<T> {
    /// Reply arrived synchronously.
    Ready(T),
    /// Request is in flight; caller must wait for an asynchronous reply event.
    Pending,
}

impl<T> IpcDispatch<T> {
    /// Maps a synchronous reply.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> IpcDispatch<U> {
        match self {
            Self::Ready(reply) => IpcDispatch::Ready(f(reply)),
            Self::Pending => IpcDispatch::Pending,
        }
    }
}

/// A mount reply without main's refusal: no reply reads as unavailable.
pub(crate) fn app_frame_mount_result(reply: Option<AppFrameMountReply>) -> DesignAppFrameMountResult {
    match reply {
        Some(r) => DesignAppFrameMountResult::Ok {
            origin: r.origin,
            card_path: (!r.card_path.is_empty()).then_some(r.card_path),
        },
        None => DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable },
    }
}

/// Answer returned by `designCanvas:save`.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignCanvasSaveReply {
    Ok { revision: u64, chat_pages: Option<BTreeMap<String, String>>, named_for: Option<BTreeMap<String, String>> },
    Conflict { doc: DesignCanvas },
    Moved { workspace_id: String },
    Invalid { issues: Vec<String> },
    TransportError { message: String },
}

/// Options sent with `designCanvas:save`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignCanvasSaveOptions {
    pub workspace_id: String,
    pub undone_routes: Option<Vec<String>>,
    pub redone_routes: Option<Vec<String>>,
    pub undone_cards: Option<Vec<String>>,
}

/// Result of `designCanvas:pickFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickFileReply {
    Picked { path: String },
    Cancelled,
    Error(String),
}

/// Result of `designCanvas:grant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantReply {
    pub grant: Option<String>,
    pub v2_backup_dir: Option<String>,
}

/// Result of `designCanvas:appAdoptPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptPlan {
    pub n: u8,
    pub original_frame_id: String,
    pub original_route: String,
    pub original_file: String,
    pub direction_frame_id: String,
    pub direction_route: String,
    pub direction_file: String,
    pub trashed_routes: Vec<(String, String)>,
}

/// Result of `designCanvas:appPageVariant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppPageVariantReply {
    Placed { id: String, page_id: String, route: String, file: String },
    Error(String),
}

/// Result of `designCanvas:appPageTrash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppPageTrashReply {
    Trashed {
        file: String,
        route: String,
        removed: Vec<String>,
        revision: u64,
    },
    Error(String),
    /// The file is in the Trash, but the canvas couldn't change and the file couldn't be put back.
    RestoreFailed(String),
}

/// Result of `designCanvas:appAdopt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAdoptReply {
    Adopted { revision: u64, file: String, n: u8 },
    Error(String),
}

/// Canonical [`DesignSystemReply`] paired with optional parsed `DESIGN.md` component references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemPayload {
    pub reply: DesignSystemReply,
    pub component_refs: Vec<StylesComponentRef>,
    /// The channel's own answer, which the Styles frame draws: lint summary, components, prose,
    /// findings, and a missing file's draft `target`.
    pub wire: Option<serde_json::Value>,
}

/// Result of `designCanvas:placeStyles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceStylesReply {
    Placed { id: String, page_id: String },
    Already { id: String, page_id: String },
    Error(String),
}

/// Result of `designCanvas:placeComponents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceComponentsReply {
    Ok { page_id: String, placed: Vec<String>, already: Vec<String> },
    Error(String),
}

/// Result of `designCanvas:copyImage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyImageReply {
    Ok { width: u32, height: u32 },
    Error(String),
}

/// Result of `chats:htmlArtifactSrcdoc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactSrcReply {
    pub title: String,
    pub src: String,
}

/// Result of `designCanvas:appFrameMount`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFrameMountReply {
    pub origin: String,
    pub card_path: String,
}

/// Result of `designCanvas:source`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameSourceReply {
    Ok { text: String, truncated: bool },
    Error(String),
}

/// Result of `designCanvas:bakeDesignTweaks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BakeTweaksReply {
    Ok { undo_id: String, written: DesignTweakValues, kept: Vec<String>, previous: DesignTweakValues },
    Error { reason: String },
}

/// Result of `designCanvas:undoBakeDesignTweaks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoBakeTweaksReply {
    Ok,
    Error { reason: String },
}

/// Host IPC port consumed by [`crate::canvas_shell::design_canvas_sync::DesignCanvasRuntime`]
/// and [`crate::canvas_shell::design_canvas_state::DesignCanvasShell`].
///
/// Every operation delegates to the host process; the shell never fabricates save successes
/// or holds an implicit in-memory canonical document.
pub trait DesignCanvasIpc {
    /// Current IPC bridge generation (increments if the preload bridge is reinstalled).
    fn bridge_id(&self) -> u64 {
        1
    }

    /// The first request id a new shell on this bridge counts from. A bridge that outlives its
    /// shells answers with a fresh range each time, so a late reply to a replaced shell never
    /// settles the new shell's request of the same number.
    fn first_request_id(&self) -> u64 {
        1
    }

    /// Reads the workspace's canvas document (`designCanvas:get`).
    fn get(&mut self, req_id: u64, chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>>;

    /// Persists a canvas document at `base_revision` (`designCanvas:save`).
    fn save(
        &mut self,
        req_id: u64,
        chat_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        options: &DesignCanvasSaveOptions,
    ) -> IpcDispatch<DesignCanvasSaveReply>;

    /// Asks for an off-live component card's picture (`designCanvas:captureComponentSnapshot`);
    /// the answer comes to `deliver_component_snapshot` with `ticket`.
    fn capture_component_snapshot(&mut self, _ticket: u64, _chat_id: &str, _frame_id: &str) {}

    /// Stops the pictures asked for these cards, or every one this window asked for
    /// (`designCanvas:cancelComponentSnapshots`).
    fn cancel_component_snapshots(&mut self, _chat_id: &str, _frame_ids: Option<&[String]>) {}

    /// Notifies main that refused edits for `workspace_id` were cleared (`designCanvas:clearRefused`).
    fn clear_refused(&mut self, _workspace_id: &str) {}

    /// Reads a chat's kept view (`designCanvas:view:get`).
    fn get_kept_view(&mut self, _chat_id: &str) -> Option<KeptDesignView> {
        None
    }

    /// Reports view updates and unmounts (`designCanvas:view`).
    fn report_view(&mut self, _report: &DesignViewReport) {}

    /// Asynchronous transport hook for [`DesignCanvasIpc::get_kept_view`].
    fn get_kept_view_dispatch(&mut self, _req_id: u64, chat_id: &str) -> IpcDispatch<Option<KeptDesignView>> {
        IpcDispatch::Ready(self.get_kept_view(chat_id))
    }

    /// Requests a file-serving grant (`designCanvas:grant`).
    fn request_grant(&mut self, _generation: u64, _chat_id: &str) -> IpcDispatch<GrantReply> {
        IpcDispatch::Pending
    }

    /// Registers watched workspace file paths for `chat_id` (`designCanvas:watch`).
    fn watch_files(&mut self, _chat_id: &str, _paths: &[String]) {}

    /// Opens the workspace file/image picker (`designCanvas:pickFile`).
    fn pick_file(&mut self, _chat_id: &str, _kind: &str) -> PickFileReply {
        PickFileReply::Cancelled
    }

    /// Async-capable dispatch for `designCanvas:pickFile`.
    fn pick_file_dispatch(&mut self, _req_id: u64, chat_id: &str, kind: &str) -> IpcDispatch<PickFileReply> {
        IpcDispatch::Ready(self.pick_file(chat_id, kind))
    }

    /// Commits an in-place page text edit (`designCanvas:editText`).
    fn edit_page_text(&mut self, _chat_id: &str, _frame_id: &str) {}

    /// Writes a page's changed words into its file (`designCanvas:editText`). `Err` carries why
    /// main kept the file as it was. `stamp` is the edited element's own source stamp.
    fn edit_page_text_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
        _changes: &[DesignTextChange],
        _stamp: Option<&str>,
    ) -> IpcDispatch<Result<(), String>> {
        self.edit_page_text(chat_id, frame_id);
        IpcDispatch::Ready(Ok(()))
    }

    /// Loads an HTML artifact's srcdoc (`chats:htmlArtifactSrcdoc`).
    fn load_artifact(&mut self, _chat_id: &str, _media_id: &str) -> Option<ArtifactSrcReply> {
        None
    }

    /// Async-capable dispatch for `chats:htmlArtifactSrcdoc`.
    fn load_artifact_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        media_id: &str,
    ) -> IpcDispatch<Option<ArtifactSrcReply>> {
        IpcDispatch::Ready(self.load_artifact(chat_id, media_id))
    }

    /// Captures a rectangle of the canvas window (`designCanvas:capture`).
    fn capture_rect(&mut self, _req_id: u64, _x: f64, _y: f64, _w: f64, _h: f64) -> IpcDispatch<Option<String>> {
        IpcDispatch::Pending
    }

    /// Answers a main-initiated whole-canvas snapshot request (`designCanvas:snapshot:answer`).
    fn answer_snapshot(&mut self, _request_id: &str, _data_url: Option<String>) {}

    /// Copies the canvas rectangle to the clipboard as an image (`designCanvas:copyImage`).
    fn copy_image(&mut self, _x: f64, _y: f64, _w: f64, _h: f64, _capturing_chrome: bool) -> CopyImageReply {
        CopyImageReply::Error("unavailable".into())
    }

    /// Asynchronous transport hook for [`DesignCanvasIpc::copy_image`].
    fn copy_image_dispatch(
        &mut self,
        _req_id: u64,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        capturing_chrome: bool,
    ) -> IpcDispatch<CopyImageReply> {
        IpcDispatch::Ready(self.copy_image(x, y, w, h, capturing_chrome))
    }

    /// Current running/candidate live apps snapshot for the workspace.
    fn apps_snapshot(&self) -> DesignAppsSnapshot {
        DesignAppsSnapshot {
            workspace_id: String::new(),
            target: aiden_design_core::design_app::DesignAppsTarget::None,
            apps: Vec::new(),
            candidates: Vec::new(),
            chosen: Vec::new(),
        }
    }

    /// True if the component board server is currently running for `app_root`.
    fn board_running(&self, _app_root: &str) -> bool {
        false
    }

    /// Current component board snapshot for `app_root` (`designApps:boards` / `onBoardStatus`).
    ///
    /// Returns `None` when no board status is available; the shell never fabricates an origin or port.
    fn board_snapshot(&self, _app_root: &str) -> Option<DesignBoardSnapshot> {
        None
    }

    /// Starts the component board server for `(chat_id, app_root)`.
    fn start_board(&mut self, _chat_id: &str, _app_root: &str) {}

    /// Starts a workspace app server for `(chat_id, app_root)` (`designApps:start`).
    fn start_app(&mut self, _chat_id: &str, _app_root: &str) {}

    /// Retries a workspace app server for `(chat_id, app_root)` (`designApps:retry`).
    fn retry_app(&mut self, _chat_id: &str, _app_root: &str) {}

    /// Mounts a live app or component frame (`designCanvas:appFrameMount`).
    fn app_frame_mount(&mut self, _chat_id: &str, _frame_id: &str) -> Option<AppFrameMountReply> {
        None
    }

    /// Async-capable dispatch for `designCanvas:appFrameMount`.
    fn app_frame_mount_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<AppFrameMountReply>> {
        IpcDispatch::Ready(self.app_frame_mount(chat_id, frame_id))
    }

    /// The same for a frame node's own mount, whose one-use `mount_token` names its page: main
    /// answers only a request that carries one.
    fn app_frame_mount_tokened(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
        _mount_token: &str,
    ) -> IpcDispatch<DesignAppFrameMountResult> {
        self.app_frame_mount_dispatch(req_id, chat_id, frame_id).map(app_frame_mount_result)
    }

    /// Duplicates an app page as a variant (`designCanvas:appPageVariant`).
    fn app_page_variant(&mut self, _chat_id: &str, _frame_id: &str) -> AppPageVariantReply {
        AppPageVariantReply::Error("unavailable".into())
    }

    /// Async-capable dispatch for `designCanvas:appPageVariant`.
    fn app_page_variant_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<AppPageVariantReply> {
        IpcDispatch::Ready(self.app_page_variant(chat_id, frame_id))
    }

    /// Adds a view of an app frame at another size (`designCanvas:addAppView`).
    fn add_app_view(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _frame_id: &str,
        _size: AppViewSize,
    ) -> IpcDispatch<AddAppViewReply> {
        IpcDispatch::Ready(AddAppViewReply::Error(PageActionError::Unavailable))
    }

    /// Moves an app page file to the Trash (`designCanvas:appPageTrash`).
    fn app_page_trash(&mut self, _req_id: u64, _chat_id: &str, _frame_id: &str) -> IpcDispatch<AppPageTrashReply> {
        IpcDispatch::Pending
    }

    /// Computes an Adopt plan for a direction frame (`designCanvas:appAdoptPlan`).
    fn app_adopt_plan(&mut self, _chat_id: &str, _frame_id: &str) -> Option<AdoptPlan> {
        None
    }

    /// Async-capable dispatch for `designCanvas:appAdoptPlan`.
    fn app_adopt_plan_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<AdoptPlan>> {
        IpcDispatch::Ready(self.app_adopt_plan(chat_id, frame_id))
    }

    /// Executes an Adopt plan (`designCanvas:appAdopt`).
    fn app_adopt(&mut self, _req_id: u64, _chat_id: &str, _frame_id: &str) -> IpcDispatch<AppAdoptReply> {
        IpcDispatch::Pending
    }

    /// `designCanvas:appAdoptPlan` with main's refusal kept (`None` when the host has no answer).
    fn app_adopt_plan_answer(
        &mut self,
        req_id: u64,
        chat_id: &str,
        frame_id: &str,
    ) -> IpcDispatch<Option<DesignAdoptPlanReply>> {
        self.app_adopt_plan_dispatch(req_id, chat_id, frame_id).map(|plan| plan.as_ref().map(adopt_plan_reply))
    }

    /// `designCanvas:appAdopt` with the workspace and the plan the person read, which main checks.
    fn app_adopt_exec(&mut self, req_id: u64, request: &AdoptExecuteRequest) -> IpcDispatch<DesignAdoptResult> {
        self.app_adopt(req_id, &request.chat_id, &request.frame_id).map(adopt_result)
    }

    /// Reads `DESIGN.md` for `(chat_id, app_root)` (`designCanvas:designSystem`).
    fn design_system(&mut self, _chat_id: &str, _app_root: &str) -> Option<DesignSystemPayload> {
        None
    }

    /// Async-capable dispatch for `designCanvas:designSystem`.
    fn design_system_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        app_root: &str,
    ) -> IpcDispatch<Option<DesignSystemPayload>> {
        IpcDispatch::Ready(self.design_system(chat_id, app_root))
    }

    /// Watches `DESIGN.md` folders for Styles frames (`designCanvas:stylesWatch`).
    ///
    /// Defaults to reporting every requested root as failed when unimplemented rather than
    /// fabricating a clean watch success.
    fn styles_watch(&mut self, _chat_id: &str, _seq: u64, app_roots: &[String]) -> StylesWatchAnswer {
        StylesWatchAnswer::Ok { failed: app_roots.to_vec() }
    }

    /// Async-capable dispatch for `designCanvas:stylesWatch`.
    fn styles_watch_dispatch(
        &mut self,
        chat_id: &str,
        seq: u64,
        app_roots: &[String],
    ) -> IpcDispatch<StylesWatchAnswer> {
        IpcDispatch::Ready(self.styles_watch(chat_id, seq, app_roots))
    }

    /// Places a Styles frame for `(chat_id, app_root, page_id)` (`designCanvas:placeStyles`).
    fn place_styles(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _app_root: &str,
        _page_id: &str,
    ) -> IpcDispatch<PlaceStylesReply> {
        IpcDispatch::Pending
    }

    /// Lists an app's routes for `Page from app…` (`designCanvas:appRoutes`).
    fn app_routes(&mut self, _req_id: u64, _chat_id: &str, _app_root: Option<&str>) -> IpcDispatch<AppRoutesAnswer> {
        IpcDispatch::Ready(AppRoutesAnswer::Error(AppRoutesError::Unavailable))
    }

    /// Places one app route the person chose (`designCanvas:placeAppRoute`).
    fn place_app_route(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _request: &AppRoutePlaceRequest,
    ) -> IpcDispatch<AppRoutePlaceAnswer> {
        IpcDispatch::Ready(AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unavailable))
    }

    /// Lists an app's component cards for `Component cards…` (`designApp:components`).
    fn component_cards(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _app_root: Option<&str>,
    ) -> IpcDispatch<ComponentCardsLoadAnswer> {
        IpcDispatch::Pending
    }

    /// Places the cards the person chose, then starts their board (`componentCardPlacer`).
    fn place_component_cards(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _request: &ComponentCardPlacerRequest,
    ) -> IpcDispatch<ComponentCardsPlaceAnswer> {
        IpcDispatch::Ready(ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unavailable))
    }

    /// Reads a stopped app server's last output lines (`readLastLogLines`).
    fn crash_log_lines(&mut self, _req_id: u64, _chat_id: &str, _app_root: &str) -> IpcDispatch<Vec<String>> {
        IpcDispatch::Pending
    }

    /// Places component cards (`designCanvas:placeComponents`).
    fn place_components(
        &mut self,
        _chat_id: &str,
        _app_root: &str,
        _component_file: &str,
        _export_name: Option<&str>,
    ) -> PlaceComponentsReply {
        PlaceComponentsReply::Error("unavailable".into())
    }

    /// Async-capable dispatch for `designCanvas:placeComponents`.
    fn place_components_dispatch(
        &mut self,
        _req_id: u64,
        chat_id: &str,
        app_root: &str,
        component_file: &str,
        export_name: Option<&str>,
    ) -> IpcDispatch<PlaceComponentsReply> {
        IpcDispatch::Ready(self.place_components(chat_id, app_root, component_file, export_name))
    }

    /// Reads source code for the Code / Tweaks tab (`designCanvas:source`).
    fn read_source(&mut self, _chat_id: &str, _frame_id: &str) -> FrameSourceReply {
        FrameSourceReply::Error("unavailable".into())
    }

    /// Reads a workspace image at its `aiden-design:` address, as a data URL.
    fn read_image_dispatch(&mut self, _req_id: u64, _src: &str) -> IpcDispatch<Option<String>> {
        IpcDispatch::Pending
    }

    /// Async-capable dispatch for `designCanvas:source`.
    fn read_source_dispatch(&mut self, _req_id: u64, chat_id: &str, frame_id: &str) -> IpcDispatch<FrameSourceReply> {
        IpcDispatch::Ready(self.read_source(chat_id, frame_id))
    }

    /// Resolves a live element source location (`designCanvas:elementSource`).
    fn element_source_dispatch(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _frame_id: &str,
        _path: &str,
        _line: Option<i64>,
        _base: Option<&str>,
    ) -> IpcDispatch<Option<crate::inspect::chips::ResolvedSource>> {
        IpcDispatch::Ready(None)
    }

    /// Exports / downloads a frame (`designCanvas:download`).
    fn download(&mut self, _chat_id: &str, _frame_id: &str, _format: DesignExportFormat) {}

    /// Writes plain text to the host clipboard.
    fn write_clipboard(&mut self, _text: &str) {}

    /// Opens an external/app URL in the system browser.
    fn open_in_browser(&mut self, _url: &str) {}

    /// Posts a bridge command payload to a live frame iframe.
    fn post_frame_command(&mut self, _frame_id: &str, _payload: Value, _origin: Option<&str>) {}

    /// Reports a coalesced app frame error to the host (`designCanvas:frameError`).
    fn report_frame_error(&mut self, _report: &AppFrameErrorReport) {}

    /// Dispatches a Tweaks action button command to a frame; returns `true` iff handled.
    fn tweak_action(&mut self, _chat_id: &str, _frame_id: &str, _action_id: &str) -> bool {
        false
    }

    /// Bakes current tweak values into the page's file defaults (`designCanvas:bakeDesignTweaks`).
    fn bake_design_tweaks(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _frame_id: &str,
        _values: &DesignTweakValues,
    ) -> IpcDispatch<BakeTweaksReply> {
        IpcDispatch::Pending
    }

    /// Reverts a previous tweak defaults bake (`designCanvas:undoBakeDesignTweaks`).
    fn undo_bake_design_tweaks(
        &mut self,
        _req_id: u64,
        _chat_id: &str,
        _frame_id: &str,
        _undo_id: &str,
    ) -> IpcDispatch<UndoBakeTweaksReply> {
        IpcDispatch::Pending
    }

    /// Measures the rendered pixel width of `text` in CSS `font` for Styles font availability probing.
    fn measure_font(&mut self, _font: &str, _text: &str) -> Result<f64, String> {
        Err("Font measurer unavailable".to_owned())
    }

    /// Reports consistency drift telemetry (`design_drift_checked`).
    fn report_drift_checked(&mut self, _chat_id: &str, _count: usize) {}

    /// Reports inspect/element-point telemetry (`design_point_used`).
    fn report_point_used(&mut self, _kind: &str) {}

    /// Toggles design mode (`chats:setDesignMode`).
    fn set_design_mode(&mut self, _enabled: bool) {}

    /// Sends a chat message (never called from canvas direction/chip actions).
    fn send_chat_message(&mut self, _chat_id: &str) {}

    /// Delegates `⌘F` / `Ctrl+F` to chat find when the canvas does not own Find.
    fn on_chat_find(&mut self, _command: &str) {}

    /// Downloads a JSON backup of the canvas document.
    fn download_backup(&mut self, _json: &str) {}
}
