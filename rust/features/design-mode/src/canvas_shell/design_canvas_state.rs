//! Stateful controller for `DesignCanvas` (`renderer/design/design-canvas.tsx`),
//! unifying canonical `canvas_core`, `frame_helpers`, `panels`, `nodes`, `inspect`,
//! and `app_actions` stores and views over the real [`DesignCanvasIpc`] host port.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_devices::AppDevice;
use aiden_design_core::app_directions::direction_of;
use aiden_design_core::app_frame::{AppResizeMode, AppViewport, with_app_viewport};
use aiden_design_core::app_frame_errors::{AppFrameErrorReport, PageErrorKind};
use aiden_design_core::arrange::tidy_up;
use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::chat_pages::chats_on_page;
use aiden_design_core::code_drift::{CodeDrift, CodeDriftsInput, ColorScheme, code_drifts};
use aiden_design_core::comments::{
    DesignCommentAnchorInput, comment_label, design_comments_block, mark_comments_sent, queued_comments,
    unmark_comments_sent,
};
use aiden_design_core::connectors::{DesignBox, DesignPoint, sync_connectors};
use aiden_design_core::consistency::{
    AppRootDrifts, CheckedFrame, ConsistencyInput, ConsistencyResults, OffScaleExample, OffScaleGroup, SkippedFrame,
    SkippedReason, consistency_announcement, consistency_results,
};
use aiden_design_core::design_app::{DesignAppsSnapshot, DesignAppsTarget, design_app_root_text};
use aiden_design_core::design_tokens::{BuildTokenSetInput, TokenSet, build_token_set};
use aiden_design_core::element_chips::{
    DesignChip, DesignDirectionsChip, DesignDriftChip, DesignTokenChip, DriftDirection, consistency_chip_from,
    design_chip_label,
};
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::layers::{DesignLayerDirection, DesignLayerPlace, reorder_layer, step_layer};
use aiden_design_core::measures::{apply_measure_locate, keep_measure, remove_measure};
use aiden_design_core::pages::{add_page, delete_page, duplicate_page, move_page, rename_page};
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame, refit_groups};
use aiden_design_core::presentation::presentation_order;
use aiden_design_core::ready_for_dev::{
    ReadyForDevContext, ReadyForDevStatus, can_mark_ready_for_dev, create_ready_for_dev, latest_save_epoch_ms,
    ready_for_dev_status,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignColorScheme, DesignCommentMark, DesignCommentState,
    DesignFrame, DesignFrameKind, DesignViewport, empty_design_canvas, frames_on_page, without_styles_frames,
};
use aiden_design_core::styles_frame::{StylesComponentRef, StylesModel, styles_component_refs, styles_model};
use aiden_keymap::KeyboardPlatform;
use aiden_ui::toast::{ToastId, ToastKind};
use rune::{Drag, MagnifyEvent, Phase, TextEdit, Tx, WheelEvent};

pub use crate::app_actions::app_adopt::{
    AdoptConfirmOpId, AdoptOpenOpId, AdoptOpener, AdoptPlanFrame, AdoptPlanTrashed, AdoptState, AdoptStatus,
    AppAdoptController, DesignAdoptPlan, DesignAdoptPlanReply, DesignAdoptRefusal, DesignAdoptResult,
    DesignAdoptSuccess, OpenAdoptOutcome, toast_adopt_locked,
};
pub use crate::app_actions::app_frame_menus::{
    ADOPT_LOCKED_REASON, AppDeviceMenuState, AppDirectionInfo, AppMoreAction, AppMoreActionOutcome, AppMoreFolded,
    AppMoreLayer, AppMoreMenuState, AppMoreOptions, direction_info_of,
};
pub use crate::app_actions::app_page_actions::{
    AddAppViewReply, AppPageActionsController, AppViewSize, DuplicateAppPageReply, PageActionEffect, PageActionError,
    PageActionKind, PageActionOpId, TrashAppPageReply, first_variant_path, page_file_message,
};
use crate::app_actions::app_route_picker::{
    AppRoutePlaceAnswer, AppRoutePlaceError, AppRoutePlaceRequest, AppRoutesAnswer, RouteLoadSeq, RoutePickerAction,
    RouteViewSize,
};
use crate::app_actions::support::NamedToastStack as AppNamedToastStack;
pub use crate::app_actions::support::{AppToastAction, AppToastStackExt, adopt_locked_toast_id};
pub use crate::canvas_core::canvas_adapter::{
    CanvasFocusResolution, DESIGN_DUPLICATE_OFFSET, DesignNode, NodeChange, ResolveCanvasFocusInput,
    apply_node_changes, duplicate_frames, gesture_edit, nodes_from_canvas, presented_frame_ids, resolve_canvas_focus,
};
pub use crate::canvas_core::canvas_focus_requests::{
    CANVAS_REGION_KEY, CanvasFocusRequest, CanvasFocusStore, FocusNode, FocusTree, PersonCanvasActivity,
    canvas_focus_lost, focus_yields_to_person,
};
pub use crate::canvas_core::canvas_history::{CanvasMutation, HistoryEntryId};
pub use crate::canvas_core::canvas_keymap::{CanvasCommand, CanvasKeyEvent, CanvasTool};
pub use crate::canvas_core::canvas_viewport::{CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM, format_zoom_percent};
pub use crate::canvas_core::comment_geometry::{DESIGN_DEFAULT_WIDTH, FrameScroll};
pub use crate::canvas_core::consistency_check::{DesignSystemReply, design_md_tokens_of};
use crate::canvas_core::copy_image;
pub use crate::canvas_core::design_canvas_keymap::{
    DesignCanvasCommand, DesignDrawTool, DesignKeyContext, DesignKeyPlatform, resolve_design_canvas_key,
};
pub use crate::canvas_core::element_chip_store::{
    AddChipOutcome, AddConsistencyGroupOutcome, CHIP_STORE_FULL_MESSAGE, ElementChipStore,
};
pub use crate::canvas_core::font_availability::FontMeasurer;
use crate::canvas_core::handoff_chips::{HandoffChipOutcome, add_handoff_chip};
pub use crate::canvas_core::live_set::{
    DESIGN_LIVE_LIMIT, DESIGN_LIVE_MIN_ZOOM, LiveViewSize, LiveViewport, SelectLiveFramesInput, select_live_frames,
};
use crate::canvas_shell::comments::CommentsState;
use crate::canvas_shell::design_canvas_sync::{
    DesignCanvasRuntime, DesignCanvasSaveError, DesignCanvasSaveReply, DesignCanvasStatus, DesignCanvasUpdatedEvent,
};
use crate::canvas_shell::design_view::{
    DesignPane, DesignPaneState, DesignViewController, DesignViewFocusUpdate, KeptDesignView,
};
use crate::canvas_shell::drawing::DrawingState;
use crate::canvas_shell::images::ImagesState;
use crate::canvas_shell::ipc::app_frame_mount_result;
pub use crate::canvas_shell::ipc::{
    AdoptPlan, AppAdoptReply, AppFrameMountReply, AppPageTrashReply, AppPageVariantReply, ArtifactSrcReply,
    BakeTweaksReply, CopyImageReply, DesignCanvasIpc, DesignCanvasSaveOptions, DesignSystemPayload, FrameSourceReply,
    GrantReply, IpcDispatch, PickFileReply, PlaceComponentsReply, PlaceStylesReply, UndoBakeTweaksReply,
};
use crate::canvas_shell::live_feedback::LiveFeedback;
use crate::canvas_shell::page_text::PageTextState;
use crate::canvas_shell::present::presentation_key;
use crate::canvas_shell::save_notice::SaveNotice;
use crate::canvas_shell::text_editing::TextEditingState;
use crate::canvas_shell::tweaks::{PendingBake, TweaksState};
pub use crate::frame_helpers::app_frame_feedback::{FrameFeedbackStore, FrameSignalKind, PAGE_ERROR_CLEAR_MS};
use crate::frame_helpers::app_tokens::FrameTokenCache;
pub use crate::frame_helpers::component_snapshots::BoardSaveGenerationStore;
use crate::frame_helpers::component_snapshots::ComponentSnapshotCaptureCall;
pub use crate::frame_helpers::frame_probe::{
    FrameCommand, FrameEvent, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply, FrameRequestId,
    ProbeRegistrationId, RequestResolution,
};
pub use crate::frame_helpers::frame_search::{
    FRAME_SEARCH_LIMIT, FrameSearchItem, FrameSearchMatch, frame_search_items, search_frames,
};
pub use crate::frame_helpers::frame_snapshots::{
    FrameCaptureOutcome, FrameSnapshotCache, FrameSnapshotKey, FrameSnapshotSource, PendingFrameCapture, SnapshotRect,
    begin_frame_snapshot_capture, finish_frame_snapshot_capture,
};
pub use crate::frame_helpers::styles_frame_data::{StylesWatchAnswer, StylesWatchController, styles_frame_roots};
pub use crate::frame_helpers::tweak_versions::TweakVersionPictureStore;
pub use crate::frame_helpers::use_app_save_feedback::NamedToastStack;
pub use crate::inspect::{
    BoxRect, DesignInspectState, DesignTool, InspectAsk, KeptMeasureLocator, KeptMeasuresState, ResolvedSource,
    SharedTokenCache, WindowKeyInput,
};
use crate::inspect::{COMMENT_TEXTAREA_KEY, FocusTarget, INSPECT_SUMMARY_KEY};
pub use crate::nodes::app_node::{
    AppFrameSharedStores, AppFrameState, AppMountRequest, AppNodePort, RefusedNavigationToast,
};
pub use crate::nodes::component_node::{ComponentColorSchemePatch, ComponentNodePort, ComponentNodeState};
pub use crate::nodes::file_node::{FileFrameState, FileNodePort};
pub use crate::nodes::shared::SharedNodeStores;
pub use crate::nodes::styles_node::{
    ComponentCardActivation, DesignSystemRead as StylesNodeRead, LiveCssVars, LiveVarsRequest, StylesFrameState,
    StylesNodePort, first_live_app_frame,
};
use crate::panels::component_card_picker::{
    ComponentCardPlaceRequest, ComponentCardPlacerRequest, ComponentCardsLoadAnswer, ComponentCardsPlaceAnswer,
    ComponentCardsPlaceError, PlacerViewSize,
};
pub use crate::panels::consistency_panel::DesignConsistencyPanelState;
pub use crate::panels::element_chips::DesignElementChipsState;
pub use crate::panels::find::{DesignFindState, FIND_INPUT_KEY};
pub use crate::panels::item_properties::DesignItemEdit;
use crate::panels::side_panel::shows_code;
pub use crate::panels::side_panel::{DesignPanelTab, DesignSidePanelState, FrameSourceState, SidePanelCapabilities};
pub use crate::panels::toolbar::{DesignAddKind, DesignToolbarState};
use crate::panels::tweaks_panel::TweaksPreferences;
pub use aiden_design_canvas::app_server_a::app_records::DesignBoardRuntime;
use aiden_design_canvas::canvas_tools::app_page_ledger::{PageFileAction, PageFileFailureReason, PageFileOutcome};
pub use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_canvas::design_md::watcher::DesignSystemChanged;
use aiden_design_core::app_frame_events::DesignAppFrameMountResult;
use aiden_design_core::design_app::DesignAppPhase;

/// Quiet window after user interaction before Aiden's `canvas_focus` fits (`FOCUS_QUIET_MS`).
pub const FOCUS_QUIET_MS: u64 = 3_000;
/// Maximum wait for frames named by `canvas_focus` (`FOCUS_WAIT_MS`).
pub const FOCUS_WAIT_MS: u64 = 3_000;
/// Consistency example highlight clear duration (ms).
pub const CONSISTENCY_HIGHLIGHT_MS: u64 = 3_000;
/// Storage key for persisted side panel state (`PANEL_STORAGE_KEY`).
pub const PANEL_STORAGE_KEY: &str = "aiden.design.sidePanel";

/// Maximum wait for an inspect element-crop capture before releasing `capturing` (`CS-8`).
const INSPECT_CAPTURE_TIMEOUT_MS: u64 = 5_000;

const ZOOM_STEP_FACTOR: f64 = 1.25;
const WHEEL_ZOOM_SENSITIVITY: f64 = 0.005;

/// Formats epoch milliseconds as RFC-3339 / ISO-8601 UTC with millisecond precision
/// (`YYYY-MM-DDTHH:MM:SS.sssZ`), matching JS `new Date(ms).toISOString()`.
#[must_use]
pub fn format_iso_timestamp_ms(epoch_ms: i64) -> String {
    let nanos = i128::from(epoch_ms) * 1_000_000;
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let (year, month, day) = dt.to_calendar_date();
    let (hour, minute, second, milli) = dt.to_hms_milli();
    format!("{year:04}-{:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z", u8::from(month))
}

/// Persisted side panel open/tab state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignPanelState {
    pub open: bool,
    pub tab: DesignPanelTab,
}

impl Default for DesignPanelState {
    fn default() -> Self {
        Self { open: false, tab: DesignPanelTab::Properties }
    }
}

/// Presentation mode state (`DesignPresentation`).
#[derive(Debug, Clone, PartialEq)]
pub struct DesignPresentation {
    pub ids: Vec<String>,
    pub index: usize,
    pub single: bool,
    pub restore: DesignViewport,
}

/// Active resize readout state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveResizeState {
    pub frame_id: String,
    pub side: AppResizeMode,
}

/// Incoming `designCanvas:pageFile` notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFileOutcomeEvent {
    pub chat_id: String,
    pub file: String,
    pub done: Option<String>,
    pub failed: Option<String>,
    pub reason: Option<String>,
}

/// Active comment box state (new or editing an existing comment).
#[derive(Debug, Clone)]
pub struct CommentDialogState {
    pub editing_id: Option<String>,
    /// The id a new comment is saved with, or the open comment's.
    pub draft_id: String,
    pub page_id: String,
    pub frame_id: Option<String>,
    pub target_label: String,
    pub x: f64,
    pub y: f64,
    pub anchor: Option<DesignCommentAnchorInput>,
    pub note: TextEdit,
    pub send_to_aiden: bool,
    pub drawing_marks: bool,
    pub marks: Vec<DesignCommentMark>,
    pub current_stroke: Vec<[f64; 2]>,
    pub reply_text: Option<String>,
    pub from_inspector: bool,
}

/// Open dropdown menu kind (tracks overlay key guard for page/styles/file-download menus).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenMenu {
    PagePicker,
    AddStylesSubmenu,
}

/// Queued design comment tray item (`DesignTrayComment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayCommentItem {
    pub id: String,
    pub label: String,
    pub note: String,
}

/// Snapshot of the composer's queued comment tray for a chat (`designCommentTray(chatId)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentTraySnapshot {
    pub comments: Vec<TrayCommentItem>,
    pub block: String,
}

/// Token returned by `mark_tray_comments_sent` allowing rollback if message send fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentSendUndoToken {
    pub ids: Vec<String>,
    pub sent_at: String,
}

/// Reported view snapshot for design-mode messages (`designCanvasViewFor(chatId)`).
#[derive(Debug, Clone, PartialEq)]
pub struct NotedCanvasView {
    pub selection: Vec<String>,
    pub page_id: String,
    pub view_size: Option<(f64, f64)>,
}

/// Which composed node owns a pending asynchronous capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeCaptureKind {
    App,
    Component,
    File,
}

/// Pending asynchronous node snapshot capture initiated via a node port.
struct PendingNodeCapture {
    req_id: u64,
    kind: NodeCaptureKind,
    frame_id: String,
    pending: PendingFrameCapture,
}

/// Pending asynchronous `designCanvas:appFrameMount` request.
pub(super) struct PendingAppMount {
    chat_id: String,
    frame_id: String,
    mount_token: String,
    is_component: bool,
}

/// How a Styles frame names a component file's cards, or one export's: `file#export`.
fn component_card_lookup(file: &str, export_name: Option<&str>) -> String {
    format!("{file}#{}", export_name.unwrap_or(""))
}

/// `componentCardFrameIds`: an app's component cards on a page, by file and by export.
fn component_cards_on(frames: &[DesignFrame], page: &str, app_root: &str) -> HashMap<String, Vec<String>> {
    let mut cards: HashMap<String, Vec<String>> = HashMap::new();
    for frame in frames {
        if frame.kind != DesignFrameKind::Component
            || frame.page_id != page
            || frame.app_root.as_deref().unwrap_or(".") != app_root
        {
            continue;
        }
        let Some(file) = frame.component_file.as_deref() else { continue };
        cards.entry(component_card_lookup(file, None)).or_default().push(frame.id.clone());
        if let Some(export) = frame.export_name.as_deref().filter(|e| !e.is_empty()) {
            cards.entry(component_card_lookup(file, Some(export))).or_default().push(frame.id.clone());
        }
    }
    cards
}

/// What a download that failed for `reason` tells the person (`EXPORT_ERRORS`).
fn design_export_error(reason: &str, component: bool) -> &'static str {
    match reason {
        "unsaved" => "The canvas couldn't be saved, so this frame can't be downloaded yet.",
        "unavailable" => "This frame can't be downloaded.",
        "missing" => "This frame's file is gone, so it can't be downloaded.",
        "app-not-running" if component => "Start the component board to download this card.",
        "app-not-running" => "Start the app to download this frame.",
        "live-off" => "Live apps are off.",
        _ => "The download couldn't be saved. Try again.",
    }
}

/// Work that waits for the canvas's pending save (`await flush()`): main reads the saved canvas.
pub(super) enum FlushWork {
    Mount(PendingAppMount),
    Duplicate { op: PageActionOpId, chat_id: String, frame_id: String },
    Trash { op: PageActionOpId, chat_id: String, frame_id: String },
    AdoptPlan(AdoptOpenOpId),
    Adopt { op: AdoptConfirmOpId, original_frame_id: String },
    AddView { chat_id: String, frame_id: String, size: AppViewSize },
    ComponentCards { chat_id: String, app_root: String, component_file: String, export_name: Option<String> },
    FrameSource { frame_id: String },
    Download { chat_id: String, frame_id: String, format: DesignExportFormat },
    PageText { chat_id: String },
    FloatSource { frame_id: String },
    Bake { chat_id: String, bake: PendingBake },
    ComponentSnapshot(ComponentSnapshotCaptureCall),
}

/// What the Code and Tweaks tabs' text was read for: the page, its file's version, and whether the
/// canvas could be saved then. A change reads it again.
pub(super) type FrameSourceKey = (String, String, u64, bool);

/// Deferred side-effect events queued by node ports and drained by [`DesignCanvasShell`].
enum ShellNodePortEvent {
    AppMountRequested(AppMountRequest),
    ComponentMountRequested { chat_id: String, frame_id: String, mount_token: String },
    NodeCaptureRequested { kind: NodeCaptureKind, frame_id: String, pending: PendingFrameCapture },
    EnterFrame(String),
    LeaveFrame(String),
    RemoveFrame(String),
    DuplicateFrame(String),
    CheckConsistency(String),
    ColorSchemePatch { frame_id: String, scheme: Option<DesignColorScheme> },
    ViewportChange { frame_id: String, viewport: AppViewport },
    ResizeStart { frame_id: String, mode: AppResizeMode },
    RefusedToast(RefusedNavigationToast),
    FileMissing(String),
    FileEditMessage { frame_id: String, message: DesignBridgeMessage },
    StylesDesignSystemRequest { app_root: String },
    StylesLiveVarsRequest { styles_frame_id: String, req: LiveVarsRequest },
    StylesActivateComponentRef { app_root: String, activation: ComponentCardActivation },
    Toast(String),
}

/// Active pointer drag tracking for a frame on the spatial canvas.
#[derive(Debug, Clone)]
struct FrameDragSession {
    frame_id: String,
    start_x: f64,
    start_y: f64,
    moved: bool,
}

/// Active pointer resize tracking for a frame handle on the spatial canvas.
#[derive(Debug, Clone)]
struct FrameResizeDragSession {
    frame_id: String,
    mode: AppResizeMode,
    start_w: f64,
    start_h: f64,
}

/// Active canvas background pan drag tracking in Hand mode.
#[derive(Debug, Clone, Copy)]
struct CanvasPanSession {
    start_vx: f64,
    start_vy: f64,
}

/// Pending asynchronous IPC operation tracking.
struct PendingPlaceStyles {
    req_id: u64,
    ticket: u64,
}

/// `Page from app…` requests waiting on a reply (`appRoutePlacer`: the canvas saves first).
#[derive(Default)]
struct PendingRoutePicker {
    load: Option<(u64, RouteLoadSeq)>,
    flush: Option<(u64, AppRoutePlaceRequest)>,
    place: Option<u64>,
}

/// `Component cards…` requests waiting on a reply (`componentCardPlacer`: the canvas saves first).
#[derive(Default)]
struct PendingComponentPicker {
    load: Option<(u64, u64)>,
    flush: Option<(u64, ComponentCardPlacerRequest)>,
    place: Option<u64>,
}

struct PendingWholeSnapshot {
    req_id: u64,
    request_id: String,
    epoch: u64,
}

struct PendingConsistencyTarget {
    frame: DesignFrame,
    tok_token: FrameRequestId,
    scan_token: FrameRequestId,
}

struct PendingConsistencyCheck {
    ticket: u64,
    skipped: Vec<SkippedFrame>,
    targets: Vec<PendingConsistencyTarget>,
    /// The checked apps' design systems, read once every page has answered.
    systems: BTreeMap<String, Option<DesignSystemPayload>>,
    /// Design system reads still waiting on main, by request id.
    system_reads: BTreeMap<u64, String>,
}

/// Complete mounted `DesignCanvas` shell state rendered by
/// [`crate::canvas_shell::design_canvas_view::design_canvas_view`].
type PendingStylesLiveVarsQueue = Rc<RefCell<Vec<(String, u64, Option<FrameReply>)>>>;

pub struct DesignCanvasShell {
    pub workspace_id: String,
    pub chat_id: String,
    pub design_live: bool,
    pub is_mac: bool,
    pub hidden: bool,
    pub view_size: (f64, f64),
    /// `document.hasFocus()`: an updated dot waits for the person to be looking (S155).
    pub window_focused: bool,
    /// `⌥` is held.
    alt_down: bool,
    pub sync: DesignCanvasRuntime,
    pub view: DesignViewController,
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    clock: Arc<dyn Clock>,
    last_sent_at_ms: i64,
    id_gen: Rc<RefCell<dyn FnMut() -> String>>,

    // Canonical shared stores across panels, nodes, inspect, and shell
    pub stores: SharedNodeStores,
    pub token_cache: SharedTokenCache,
    pub board_saves: Rc<RefCell<BoardSaveGenerationStore>>,
    /// Save toasts and the resting component cards' pictures.
    pub live_feedback: LiveFeedback,
    pub tweak_pictures: Rc<RefCell<TweakVersionPictureStore>>,
    pub focus_store: CanvasFocusStore,
    pub noted_views: BTreeMap<String, NotedCanvasView>,
    pub storage: BTreeMap<String, String>,
    pub toasts: AppNamedToastStack,
    pub announcement: String,
    pub announcement_seq: u64,
    pub capturing_chrome: bool,
    pub mounted: bool,

    // Composed canonical panel / node / inspect / app_actions state
    pub toolbar: DesignToolbarState,
    pub find: DesignFindState,
    pub side_panel: DesignSidePanelState,
    pub consistency_panel: DesignConsistencyPanelState,
    pub element_chips_ui: DesignElementChipsState,
    pub inspect: DesignInspectState,
    pub kept_measures: KeptMeasuresState,
    /// Finds every live page's kept measurements again after a load or a hot update.
    pub measure_locator: KeptMeasureLocator,
    /// Page events heard since the locator last looked.
    frame_events: Rc<RefCell<Vec<(String, FrameEvent)>>>,
    pub app_page_actions: AppPageActionsController,
    pub app_adopt: AppAdoptController,
    pub active_device_menu_frame: Option<String>,
    pub hovered_device_menu_frame: Option<String>,
    pub active_device_menu: AppDeviceMenuState,
    closed_device_menu: AppDeviceMenuState,
    pub active_more_menu_frame: Option<String>,
    pub hovered_more_menu_frame: Option<String>,
    pub active_more_menu: AppMoreMenuState,
    closed_more_menu: AppMoreMenuState,
    pub file_nodes: BTreeMap<String, FileFrameState>,
    pub app_nodes: BTreeMap<String, AppFrameState>,
    pub component_nodes: BTreeMap<String, ComponentNodeState>,
    pub styles_nodes: BTreeMap<String, StylesFrameState>,
    styles_watch: Option<StylesWatchController>,
    node_port_events: Rc<RefCell<Vec<ShellNodePortEvent>>>,
    font_measurer_override: Rc<RefCell<Option<Box<dyn FontMeasurer>>>>,
    board_snapshots: BTreeMap<String, DesignBoardSnapshot>,
    pending_node_captures: Vec<PendingNodeCapture>,
    pending_app_mounts: BTreeMap<u64, PendingAppMount>,
    after_flush: Vec<(u64, FlushWork)>,
    pending_variant_ops: BTreeMap<u64, PageActionOpId>,
    pending_add_views: HashSet<u64>,
    pending_trash_op: Option<(u64, PageActionOpId)>,
    pending_adopt_plan: Option<(u64, AdoptOpenOpId)>,
    pending_adopt_exec: Option<(u64, AdoptConfirmOpId, String)>,
    pub(super) last_poll_ms: Option<i64>,

    // Interactive shell state
    pub draw_tool: Option<DesignDrawTool>,
    pub minimap: bool,
    pub selection: HashSet<String>,
    pub entered: Option<String>,
    pub renaming_frame: Option<String>,
    pub rename_frame_edit: TextEdit,
    pub rename_page_open: bool,
    pub rename_page_edit: TextEdit,
    pub auto_focus_note_id: Option<String>,
    pub note_edits: BTreeMap<String, TextEdit>,
    /// The words being edited and the formatting bar's popovers.
    pub text: TextEditingState,
    /// Half-drawn items.
    pub drawing: DrawingState,
    pub viewport: DesignViewport,
    pub live: HashSet<String>,
    pub grant: Option<String>,
    pub grant_generation: u64,
    pub file_versions: BTreeMap<String, u64>,
    pub kept_frame_versions: BTreeMap<String, (String, u64)>,
    pub artifact_srcs: BTreeMap<String, Option<String>>,
    pub artifact_loaded_keys: BTreeMap<String, String>,
    pub component_mounted_srcs: BTreeMap<String, String>,
    pub styles_models: BTreeMap<String, (StylesModel, Vec<StylesComponentRef>, String, aiden_json::Value)>,
    pub styles_watch_failed: BTreeSet<String>,
    pub styles_focused_item: usize,
    pub styles_ticket: u64,
    pending_route_picker: PendingRoutePicker,
    pending_component_picker: PendingComponentPicker,
    /// Crash-card log reads in flight: request id to `(frame id, server run key)`.
    pending_crash_logs: BTreeMap<u64, (String, String)>,
    /// Error cards' source lookups in flight: the frame and what it asked for.
    pending_error_sources: BTreeMap<u64, (String, String)>,
    pending_place_styles: Option<PendingPlaceStyles>,
    /// The file dialog in flight: its request id and kind (`"file"` or `"image"`).
    pending_pick_file: Option<(u64, String)>,
    pending_place_styles_flush: Option<(u64, String, String, u64)>,
    pub token_set_reads: BTreeMap<String, usize>,
    last_watched_key: Option<(String, Vec<String>)>,

    // Overlays, menus, dialogs
    pub open_menu: Option<OpenMenu>,
    pub commenting: bool,
    pub comment_dialog: Option<CommentDialogState>,
    pub comments: CommentsState,
    pub all_comments_open: bool,
    pub all_comments_filter: DesignCommentState,
    pub presentation: Option<DesignPresentation>,

    // Side panel & consistency checks
    pub panel: DesignPanelState,
    pub consistency_running: bool,
    pub consistency_ticket_seq: u64,
    pub active_consistency_ticket: Option<u64>,
    pending_consistency: Option<PendingConsistencyCheck>,
    pub consistency_results: Option<ConsistencyResults>,
    pub consistency_last_scope: BTreeMap<String, Option<Vec<String>>>,
    pub active_highlight: Option<(String, String, u64)>,
    probe_req_seq: u64,

    // Focus, resize, drag, gesture, snapshots
    pub pending_focus: Option<CanvasFocusRequest>,
    /// The frame whose page was just left; the next poll moves its focus to the canvas.
    left_frame: Option<String>,
    pub fitted_ids: Vec<String>,
    pub last_interaction_ms: u64,
    gesture: bool,
    pub resize_modes: HashMap<String, AppResizeMode>,
    pub resize_generation: u64,
    pub resize_dragged: bool,
    pub pending_resize_clear: Option<u64>,
    pub active_resize: Option<ActiveResizeState>,
    frame_drag: Option<FrameDragSession>,
    resize_drag: Option<FrameResizeDragSession>,
    canvas_pan: Option<CanvasPanSession>,
    pub visible_epoch: u64,
    pending_whole_snapshots: Vec<PendingWholeSnapshot>,
    next_ipc_req_id: u64,
    pub(super) save_notice: SaveNotice,
    pub active_focus_lost_keys: BTreeSet<String>,
    // CS-1 / CS-8 / CS-10 inspect IPC correlation, forwarded state, & real pointer press coordinates
    pending_inspect_captures: BTreeMap<u64, (u64, u64)>,
    pending_inspect_element_sources: BTreeMap<u64, u64>,
    pending_inspect_design_systems: BTreeMap<u64, u64>,
    /// Requests waiting on main's answer, so the canvas never waits for one.
    pending_kept_view: Option<u64>,
    pending_root_design_systems: BTreeMap<u64, String>,
    /// The app root and `file#export` each `placeComponents` in flight was asked for.
    pending_place_components: BTreeMap<u64, (String, String)>,
    pending_copy_images: BTreeMap<u64, copy_image::CopyImageOutcome>,
    pending_frame_source: Option<(u64, String)>,
    frame_source_key: Option<FrameSourceKey>,
    pub(super) pending_text_edits: BTreeMap<u64, String>,
    /// Words edited inside an entered page.
    pub page_text: PageTextState,
    /// Tweaks beyond the side panel's tab.
    pub tweaks: TweaksState,
    /// The pictures of Image frames.
    pub(super) images: ImagesState,
    forwarded_inspect_toasts: Vec<ToastId>,
    // CS-2 correlated Styles live-vars probe replies
    pending_styles_live_vars: PendingStylesLiveVarsQueue,
}

impl DesignCanvasShell {
    /// Creates and mounts a new `DesignCanvasShell` using the real host [`DesignCanvasIpc`],
    /// system clock, and UUID v4 id generator.
    pub fn new(
        workspace_id: impl Into<String>,
        chat_id: impl Into<String>,
        design_live: bool,
        ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
        storage: BTreeMap<String, String>,
    ) -> Self {
        Self::with_clock_and_ids(
            workspace_id,
            chat_id,
            design_live,
            ipc,
            storage,
            Arc::new(SystemClock::default()),
            Rc::new(RefCell::new(|| uuid::Uuid::new_v4().to_string())),
        )
    }

    /// Creates and mounts a `DesignCanvasShell` with injected clock and id generator
    /// (production defaults to [`SystemClock`] and [`uuid::Uuid::new_v4`]).
    pub fn with_clock_and_ids(
        workspace_id: impl Into<String>,
        chat_id: impl Into<String>,
        design_live: bool,
        ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
        storage: BTreeMap<String, String>,
        clock: Arc<dyn Clock>,
        id_gen: Rc<RefCell<dyn FnMut() -> String>>,
    ) -> Self {
        let workspace_id = workspace_id.into();
        let chat_id = chat_id.into();
        let mut sync = DesignCanvasRuntime::new(Rc::clone(&ipc));
        sync.mount(&workspace_id, &chat_id);
        let kept_req_id = ipc.borrow().first_request_id();
        let next_ipc_req_id = kept_req_id.saturating_add(1);

        let kept = ipc.borrow_mut().get_kept_view_dispatch(kept_req_id, &chat_id);
        let mut view = DesignViewController::new(&workspace_id, &chat_id, DesignPaneState::default());
        let doc_opt = sync.view().doc;
        let pending_kept_view = match kept {
            IpcDispatch::Ready(kept) => {
                view.on_load_succeeded(kept, doc_opt.as_ref(), 0);
                None
            }
            IpcDispatch::Pending => Some(kept_req_id),
        };
        let initial_vp = view.viewport(doc_opt.as_ref());
        let panel = read_panel_state(&storage, design_live);

        let stores = SharedNodeStores::new();
        let board_saves = Rc::new(RefCell::new(BoardSaveGenerationStore::new()));
        let tweak_pictures = Rc::new(RefCell::new(TweakVersionPictureStore::new()));
        let initial_doc = doc_opt.clone().unwrap_or_else(empty_design_canvas);
        let initial_page = view.page_id(Some(&initial_doc)).to_owned();

        let mut toolbar = DesignToolbarState::new(initial_doc.clone(), chat_id.clone(), design_live);
        toolbar.snapshot = Some(ipc.borrow().apps_snapshot());

        let mut side_panel = DesignSidePanelState::with_stores(
            initial_doc.clone(),
            initial_page.clone(),
            panel.tab,
            Rc::clone(&stores.feedback),
            Rc::clone(&board_saves),
            Rc::clone(&tweak_pictures),
        );
        side_panel.workspace_id = workspace_id.clone();
        side_panel.tweaks.prefs = TweaksPreferences::read(&storage);
        side_panel.capabilities = SidePanelCapabilities {
            design_live,
            arrange_enabled: design_live,
            copy_image_enabled: design_live,
            handoff_enabled: design_live,
            checks_enabled: design_live,
        };

        let token_cache: SharedTokenCache = Rc::new(RefCell::new(FrameTokenCache::new()));
        let element_chips_ui = DesignElementChipsState::with_store(chat_id.clone(), stores.chips.clone());
        let mut inspect = DesignInspectState::with_shared_stores(
            chat_id.clone(),
            workspace_id.clone(),
            initial_doc.clone(),
            stores.chips.clone(),
            Rc::clone(&stores.probes),
            Rc::clone(&token_cache),
        );
        // CS-7: shell owns ticking the shared probe clock once per tick/poll.
        inspect.shared_clock_owned_by_host = true;
        let kept_measures =
            KeptMeasuresState::with_probes(initial_doc.clone(), initial_page, Rc::clone(&stores.probes));
        let measure_locator =
            KeptMeasureLocator::with_probes(initial_doc, BTreeSet::new(), design_live, Rc::clone(&stores.probes));
        let frame_events: Rc<RefCell<Vec<(String, FrameEvent)>>> = Rc::default();
        let heard = Rc::clone(&frame_events);
        stores.probes.borrow_mut().on_any_frame_event(move |frame_id, event| {
            if !matches!(event, FrameEvent::Scroll { .. }) {
                heard.borrow_mut().push((frame_id.to_owned(), event.clone()));
            }
        });
        let comments = CommentsState::listening(&stores.probes);
        let platform = if cfg!(target_os = "macos") { KeyboardPlatform::Darwin } else { KeyboardPlatform::Linux };
        let app_page_actions = AppPageActionsController::new(chat_id.clone(), workspace_id.clone(), platform);
        let app_adopt = AppAdoptController::new(chat_id.clone(), workspace_id.clone(), platform);

        let live_feedback = LiveFeedback::new(&chat_id, &workspace_id, design_live, &mut stores.feedback.borrow_mut());

        let mut shell = Self {
            workspace_id,
            chat_id,
            design_live,
            is_mac: cfg!(target_os = "macos"),
            hidden: false,
            view_size: (1000.0, 800.0),
            window_focused: true,
            alt_down: false,
            sync,
            view,
            ipc,
            clock,
            last_sent_at_ms: i64::MIN,
            id_gen,
            stores,
            token_cache,
            board_saves,
            live_feedback,
            tweak_pictures,
            focus_store: CanvasFocusStore::new(),
            noted_views: BTreeMap::new(),
            storage,
            toasts: AppNamedToastStack::new(),
            announcement: String::new(),
            announcement_seq: 0,
            capturing_chrome: false,
            mounted: true,
            toolbar,
            find: DesignFindState::default(),
            side_panel,
            consistency_panel: DesignConsistencyPanelState::default(),
            element_chips_ui,
            inspect,
            kept_measures,
            measure_locator,
            frame_events,
            app_page_actions,
            app_adopt,
            active_device_menu_frame: None,
            hovered_device_menu_frame: None,
            active_device_menu: AppDeviceMenuState::new(),
            closed_device_menu: AppDeviceMenuState::new(),
            active_more_menu_frame: None,
            hovered_more_menu_frame: None,
            active_more_menu: AppMoreMenuState::new(),
            closed_more_menu: AppMoreMenuState::new(),
            file_nodes: BTreeMap::new(),
            app_nodes: BTreeMap::new(),
            component_nodes: BTreeMap::new(),
            styles_nodes: BTreeMap::new(),
            styles_watch: None,
            node_port_events: Rc::new(RefCell::new(Vec::new())),
            font_measurer_override: Rc::new(RefCell::new(None)),
            board_snapshots: BTreeMap::new(),
            pending_node_captures: Vec::new(),
            pending_app_mounts: BTreeMap::new(),
            after_flush: Vec::new(),
            pending_variant_ops: BTreeMap::new(),
            pending_add_views: HashSet::new(),
            pending_trash_op: None,
            pending_adopt_plan: None,
            pending_adopt_exec: None,
            last_poll_ms: None,
            draw_tool: None,
            minimap: false,
            selection: HashSet::new(),
            entered: None,
            renaming_frame: None,
            rename_frame_edit: TextEdit::default(),
            rename_page_open: false,
            rename_page_edit: TextEdit::default(),
            auto_focus_note_id: None,
            note_edits: BTreeMap::new(),
            text: TextEditingState::default(),
            drawing: DrawingState::default(),
            viewport: initial_vp,
            live: HashSet::new(),
            grant: None,
            grant_generation: 0,
            file_versions: BTreeMap::new(),
            kept_frame_versions: BTreeMap::new(),
            artifact_srcs: BTreeMap::new(),
            artifact_loaded_keys: BTreeMap::new(),
            component_mounted_srcs: BTreeMap::new(),
            styles_models: BTreeMap::new(),
            styles_watch_failed: BTreeSet::new(),
            styles_focused_item: 0,
            styles_ticket: 0,
            pending_route_picker: PendingRoutePicker::default(),
            pending_component_picker: PendingComponentPicker::default(),
            pending_crash_logs: BTreeMap::new(),
            pending_error_sources: BTreeMap::new(),
            pending_place_styles: None,
            pending_pick_file: None,
            pending_place_styles_flush: None,
            token_set_reads: BTreeMap::new(),
            last_watched_key: None,
            open_menu: None,
            commenting: false,
            comment_dialog: None,
            comments,
            all_comments_open: false,
            all_comments_filter: DesignCommentState::Open,
            presentation: None,
            panel,
            consistency_running: false,
            consistency_ticket_seq: 0,
            active_consistency_ticket: None,
            pending_consistency: None,
            consistency_results: None,
            consistency_last_scope: BTreeMap::new(),
            active_highlight: None,
            probe_req_seq: 0,
            pending_focus: None,
            left_frame: None,
            fitted_ids: Vec::new(),
            last_interaction_ms: 0,
            gesture: false,
            resize_modes: HashMap::new(),
            resize_generation: 0,
            resize_dragged: false,
            pending_resize_clear: None,
            active_resize: None,
            frame_drag: None,
            resize_drag: None,
            canvas_pan: None,
            visible_epoch: 0,
            pending_whole_snapshots: Vec::new(),
            next_ipc_req_id,
            save_notice: SaveNotice::default(),
            active_focus_lost_keys: BTreeSet::new(),
            pending_inspect_captures: BTreeMap::new(),
            pending_inspect_element_sources: BTreeMap::new(),
            pending_inspect_design_systems: BTreeMap::new(),
            pending_kept_view,
            pending_root_design_systems: BTreeMap::new(),
            pending_place_components: BTreeMap::new(),
            pending_copy_images: BTreeMap::new(),
            pending_frame_source: None,
            frame_source_key: None,
            pending_text_edits: BTreeMap::new(),
            page_text: PageTextState::default(),
            tweaks: TweaksState::default(),
            images: ImagesState::default(),
            forwarded_inspect_toasts: Vec::new(),
            pending_styles_live_vars: Rc::new(RefCell::new(Vec::new())),
        };
        shell.bootstrap_after_mount();
        shell
    }

    /// Installs a host [`FontMeasurer`] used by every composed `StylesFrameState` font probe.
    pub fn set_font_measurer<M: FontMeasurer + 'static>(&mut self, measurer: M) {
        *self.font_measurer_override.borrow_mut() = Some(Box::new(measurer));
        let ipc = Rc::clone(&self.ipc);
        let over = Rc::clone(&self.font_measurer_override);
        for node in self.styles_nodes.values_mut() {
            node.set_font_measurer(ShellFontMeasurer { ipc: Rc::clone(&ipc), override_measurer: Rc::clone(&over) });
        }
    }

    fn make_font_measurer(&self) -> ShellFontMeasurer {
        ShellFontMeasurer { ipc: Rc::clone(&self.ipc), override_measurer: Rc::clone(&self.font_measurer_override) }
    }

    /// Replaces the id generator (tests may inject a deterministic generator; production uses UUID v4).
    pub fn set_id_generator(&mut self, generator: impl FnMut() -> String + 'static) {
        self.id_gen = Rc::new(RefCell::new(generator));
    }

    /// Allocates a new globally unique id from the injected generator (UUID v4 in production).
    pub fn new_id(&mut self) -> String {
        (self.id_gen.borrow_mut())()
    }

    /// Current wall-clock epoch milliseconds derived solely from the injected [`Clock`].
    #[must_use]
    pub fn now_epoch_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Current ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.sssZ`).
    #[must_use]
    pub fn now_iso(&self) -> String {
        format_iso_timestamp_ms(self.now_epoch_ms())
    }

    /// Monotonically increasing ISO-8601 UTC timestamp for `sentAt` comment batches.
    fn next_sent_iso(&mut self) -> String {
        let candidate = self.now_epoch_ms();
        let next = if candidate <= self.last_sent_at_ms { self.last_sent_at_ms.saturating_add(1) } else { candidate };
        self.last_sent_at_ms = next;
        format_iso_timestamp_ms(next)
    }

    pub(crate) fn alloc_ipc_req_id(&mut self) -> u64 {
        let id = self.next_ipc_req_id;
        self.next_ipc_req_id = self.next_ipc_req_id.saturating_add(1);
        id
    }

    /// Shared handle to the host [`DesignCanvasIpc`] transport.
    pub fn ipc(&self) -> &Rc<RefCell<dyn DesignCanvasIpc>> {
        &self.ipc
    }

    /// Runs initial effects on mount: grant, file watch, styles watch, live set, artifacts, component cards, early focus.
    pub fn bootstrap_after_mount(&mut self) {
        self.view.set_size(self.view_size.0, self.view_size.1, self.sync.now_ms);
        self.request_grant();
        self.sync_effects();
        if let Some(early) = self.focus_store.take(&self.chat_id) {
            self.receive_focus(early);
        }
    }

    /// Document as displayed (strips `Styles` frames when `design_live` is false).
    pub fn shown_doc(&self) -> Option<DesignCanvas> {
        let doc = self.sync.view().doc?;
        Some(if self.design_live { doc } else { without_styles_frames(&doc) })
    }

    /// Raw stored/local document including hidden Styles frames.
    pub fn raw_doc(&self) -> Option<DesignCanvas> {
        self.sync.view().doc
    }

    /// Active page id on screen.
    pub fn page_id(&self) -> String {
        let doc = self.shown_doc();
        self.view.page_id(doc.as_ref()).to_owned()
    }

    /// Active page display name.
    pub fn page_name(&self) -> String {
        let Some(doc) = self.shown_doc() else {
            return "Page 1".into();
        };
        let pid = self.view.page_id(Some(&doc));
        doc.pages.iter().find(|p| p.id == pid).map_or_else(|| "Page 1".into(), |p| p.name.clone())
    }

    /// Nodes currently shown on screen (filtered when presenting), produced by `canvas_core::canvas_adapter`.
    pub fn shown_nodes(&self) -> Vec<DesignNode> {
        let Some(doc) = self.shown_doc() else {
            return Vec::new();
        };
        let pid = self.view.page_id(Some(&doc));
        let nodes = nodes_from_canvas(&doc, pid, &self.selection);
        let Some(pres) = self.presentation.as_ref() else {
            return nodes;
        };
        let Some(presented_id) = pres.ids.get(pres.index) else {
            return nodes;
        };
        let shown = presented_frame_ids(&doc, presented_id);
        nodes.into_iter().filter(|n| shown.contains(&n.id)).collect()
    }

    /// Effective file version for `frame` (honoring single-frame kept version after text edit).
    pub fn frame_version(&self, frame_id: &str, path: &str) -> u64 {
        if let Some((kept_path, kept_ver)) = self.kept_frame_versions.get(frame_id)
            && kept_path == path
        {
            return *kept_ver;
        }
        self.file_versions.get(path).copied().unwrap_or(0)
    }

    /// Resolved iframe / image `src` URL for a file or image frame.
    pub fn file_frame_src(&self, frame_id: &str, path: &str) -> Option<String> {
        let grant = self.grant.as_deref()?;
        let ver = self.frame_version(frame_id, path);
        if ver == 0 {
            Some(format!("aiden-design://{grant}/{path}"))
        } else {
            Some(format!("aiden-design://{grant}/{path}?v={ver}"))
        }
    }

    /// Computes direction info for `frame_id` via canonical `app_actions::app_frame_menus::direction_info_of`.
    pub fn direction_info(&self, frame_id: &str) -> Option<AppDirectionInfo> {
        if !self.design_live {
            return None;
        }
        let doc = self.shown_doc()?;
        direction_info_of(&doc, frame_id)
    }

    /// True if `frame_id` is currently dimmed by Trash or Adopt.
    pub fn is_frame_dimmed(&self, frame_id: &str) -> bool {
        self.app_page_actions.trashing().contains(frame_id) || self.app_adopt.dimming().contains(frame_id)
    }

    /// True if `frame_id` currently has an error tint in the minimap (from canonical `FrameFeedbackStore`).
    pub fn frame_has_error(&self, frame_id: &str) -> bool {
        self.stores.feedback.borrow().frames_with_errors().contains(frame_id)
    }

    /// True if `frame_id` currently shows an unhidden error card (from canonical `FrameFeedbackStore`).
    pub fn frame_shows_error_card(&self, frame_id: &str) -> bool {
        self.stores.feedback.borrow().frames_showing_error_card().contains(frame_id)
    }

    /// Records a polite screen-reader announcement (alternates trailing NBSP so repeated text announces twice).
    pub fn announce(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.announcement_seq += 1;
        if self.announcement == text {
            self.announcement = format!("{text}\u{00a0}");
        } else {
            self.announcement = text;
        }
    }

    /// Pushes a toast using canonical [`AppNamedToastStack`] (`ToastStack::replace`, no `+250ms` clock hack).
    pub fn push_toast(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        tag: Option<&str>,
        action: Option<(String, AppToastAction)>,
    ) {
        let now = self.sync.now_ms as f64;
        self.toasts.push_named(tag, kind, title, action, now);
    }

    /// Executes the action payload attached to a toast id.
    pub fn run_toast_id_action(&mut self, id: aiden_ui::toast::ToastId, tx: Option<&mut Tx>) {
        let now = self.sync.now_ms as f64;
        let Some(action) = self.toasts.action_of(id).cloned() else {
            return;
        };
        match action {
            AppToastAction::TrashUndo { .. } | AppToastAction::AskAiden { .. } => {
                let doc = self.shown_doc().unwrap_or_else(empty_design_canvas);
                let doc_token = doc.revision;
                let mut queued_note: Option<(String, String)> = None;
                let effect = self.app_page_actions.on_toast_action(
                    id,
                    &doc,
                    doc_token,
                    |fid, note| {
                        queued_note = Some((fid.to_owned(), note.to_owned()));
                        true
                    },
                    &mut self.toasts,
                    now,
                );
                // Dismiss the clicked toast now that its action callback has executed.
                drop(self.toasts.take_action(id, now));
                if let Some((fid, note)) = queued_note {
                    self.queue_comment_on_frame(&fid, note);
                }
                if let Some(eff) = effect {
                    self.apply_page_action_effect(eff, tx);
                }
            }
            AppToastAction::AdoptUndo { entry_id } => {
                drop(self.toasts.take_action(id, now));
                if !self.sync.undo_if_top(entry_id) {
                    let key = if self.is_mac { "⌘Z" } else { "Ctrl+Z" };
                    self.push_toast(
                        ToastKind::Normal,
                        format!("Undo isn't available here. Press {key} to undo the Adopt step."),
                        None,
                        None,
                    );
                }
                self.sync_effects();
            }
            AppToastAction::Custom(cmd) => {
                drop(self.toasts.take_action(id, now));
                if let Some(page_id) = cmd.strip_prefix("undo-delete-page:") {
                    self.sync.undo();
                    let doc = self.shown_doc();
                    self.view.show_page(page_id, doc.as_ref(), self.sync.now_ms);
                    self.sync_effects();
                } else if let Some(undo_id) = cmd.strip_prefix("undo-bake:") {
                    self.undo_tweaks_default(undo_id);
                } else {
                    self.show_saved_frames(&cmd, tx);
                }
            }
        }
    }

    fn apply_page_action_effect(&mut self, effect: PageActionEffect, tx: Option<&mut Tx>) {
        match effect {
            PageActionEffect::FocusCanvas { unless_moved } => {
                self.focus_canvas(tx, unless_moved);
            }
            PageActionEffect::Undo => {
                self.sync.undo();
                self.sync_effects();
                self.focus_canvas(tx, false);
            }
            PageActionEffect::QueueOnFrame { .. } => {}
        }
    }

    /// Executes the action attached to the newest live toast matching `action_label` (e.g. `"Undo"` or `"Ask Aiden"`).
    pub fn run_toast_action_by_label(&mut self, action_label: &str, tx: Option<&mut Tx>) -> bool {
        let target_id = self.toasts.live_ids().into_iter().find(|&id| {
            self.toasts
                .stack()
                .spec(id)
                .and_then(|s| s.action.as_ref())
                .is_some_and(|a| a.label == action_label || a.id == action_label)
        });
        let Some(id) = target_id else {
            return false;
        };
        self.run_toast_id_action(id, tx);
        true
    }

    /// Requests a grant from the host IPC.
    pub fn request_grant(&mut self) {
        self.grant_generation += 1;
        let generation = self.grant_generation;
        let dispatch = self.ipc.borrow_mut().request_grant(generation, &self.chat_id);
        if let IpcDispatch::Ready(reply) = dispatch {
            self.apply_grant_reply(generation, reply);
        }
    }

    /// Delivers an asynchronous `designCanvas:grant` reply for `generation`.
    /// Even if cancelled by a newer `workspaces:changed`, `v2_backup_dir` still toasts.
    pub fn deliver_grant_reply(&mut self, generation: u64, reply: GrantReply) {
        self.apply_grant_reply(generation, reply);
    }

    fn apply_grant_reply(&mut self, generation: u64, reply: GrantReply) {
        if let Some(dir) = reply.v2_backup_dir.as_deref() {
            self.push_toast(
                ToastKind::Info,
                format!("Earlier design canvases were backed up to {dir}."),
                Some("v2-backup"),
                None,
            );
        }
        if generation != self.grant_generation {
            return;
        }
        self.grant = reply.grant;
        self.sync_node_views();
    }

    /// Handles `workspaces:changed` broadcast.
    pub fn on_workspaces_changed(&mut self, kind: Option<&str>) {
        if kind == Some("created") {
            return;
        }
        self.request_grant();
        self.register_file_watch();
    }

    /// Switches chat (unmounts old view flushing pending report, mounts new chat view & sync).
    pub fn switch_chat(&mut self, next_chat_id: &str) {
        let doc = self.shown_doc();
        let reports = self.view.unmount(doc.as_ref());
        for report in &reports {
            self.ipc.borrow_mut().report_view(report);
        }
        self.invalidate_styles_ticket();
        self.invalidate_consistency_check();
        self.clear_pending_inspect_requests();
        self.forwarded_inspect_toasts.clear();
        self.chat_id = next_chat_id.to_owned();
        self.element_chips_ui.chat_id = self.chat_id.clone();
        self.app_adopt.set_scope(
            self.chat_id.clone(),
            self.workspace_id.clone(),
            &mut self.toasts,
            self.sync.now_ms as f64,
        );
        let platform = if self.is_mac { KeyboardPlatform::Darwin } else { KeyboardPlatform::Linux };
        self.app_page_actions =
            AppPageActionsController::new(self.chat_id.clone(), self.workspace_id.clone(), platform);
        self.sync.mount(&self.workspace_id, &self.chat_id);
        self.pending_root_design_systems.clear();
        self.pending_place_components.clear();
        self.pending_frame_source = None;
        self.frame_source_key = None;
        let kept_req_id = self.alloc_ipc_req_id();
        let kept = self.ipc.borrow_mut().get_kept_view_dispatch(kept_req_id, &self.chat_id);
        let doc_opt = self.shown_doc();
        self.view = DesignViewController::new(&self.workspace_id, &self.chat_id, DesignPaneState::default());
        self.pending_kept_view = None;
        match kept {
            IpcDispatch::Ready(kept) => self.view.on_load_succeeded(kept, doc_opt.as_ref(), self.sync.now_ms),
            IpcDispatch::Pending => self.pending_kept_view = Some(kept_req_id),
        }
        self.viewport = self.view.viewport(doc_opt.as_ref());
        self.selection.clear();
        self.entered = None;
        self.sync_effects();
    }

    /// Delivers an asynchronous `designCanvas:view:get` reply: the view opens where main kept it,
    /// unless the person already moved it.
    pub fn deliver_kept_view_reply(&mut self, req_id: u64, kept: Option<KeptDesignView>) {
        if self.pending_kept_view.take_if(|id| *id == req_id).is_none() {
            return;
        }
        let doc = self.shown_doc();
        self.view.on_load_succeeded(kept, doc.as_ref(), self.sync.now_ms);
        self.viewport = self.view.viewport(doc.as_ref());
        self.sync_effects();
    }

    /// Delivers main's answer to a `designCanvas:stylesWatch` call: the Styles frames whose
    /// `DESIGN.md` can't be watched say so.
    pub fn deliver_styles_watch_reply(&mut self, seq: u64, answer: StylesWatchAnswer) {
        if let Some(ctrl) = self.styles_watch.as_mut() {
            ctrl.resolve_watch(seq, answer);
            self.styles_watch_failed = ctrl.failed();
            self.sync_node_views();
        }
    }

    /// Toggles `hidden` (stacked layout Chat vs Canvas pane).
    pub fn set_hidden(&mut self, hidden: bool) {
        if self.hidden == hidden {
            return;
        }
        self.hidden = hidden;
        self.invalidate_styles_ticket();
        if hidden {
            self.visible_epoch += 1;
            self.stores.snapshots.borrow_mut().invalidate_in_flight();
            self.live.clear();
            self.find.close();
        }
        let doc = self.shown_doc();
        self.view.sync(
            doc.as_ref(),
            DesignPaneState { stacked: true, pane: if hidden { DesignPane::Chat } else { DesignPane::Canvas } },
            self.sync.now_ms,
        );
        self.sync_effects();
    }

    /// Unmounts the canvas, invalidating in-flight captures and flushing view/sync.
    pub fn unmount(&mut self) {
        if !self.mounted {
            return;
        }
        self.mounted = false;
        self.visible_epoch += 1;
        self.stores.snapshots.borrow_mut().invalidate_in_flight();
        self.invalidate_styles_ticket();
        self.invalidate_consistency_check();
        self.clear_pending_inspect_requests();
        self.forwarded_inspect_toasts.clear();
        self.app_adopt.unmount(&mut self.toasts, self.sync.now_ms as f64);
        self.unmount_live_feedback();
        if let Some(mut ctrl) = self.styles_watch.take()
            && let Some(call) = ctrl.unmount(self.sync.now_ms)
        {
            let dispatch = self.ipc.borrow_mut().styles_watch_dispatch(&call.chat_id, call.seq, &call.app_roots);
            if let IpcDispatch::Ready(answer) = dispatch {
                ctrl.resolve_watch(call.seq, answer);
                self.styles_watch_failed = ctrl.failed();
            }
        }
        let doc = self.shown_doc();
        let reports = self.view.unmount(doc.as_ref());
        for report in &reports {
            self.ipc.borrow_mut().report_view(report);
        }
        self.sync.unmount();
        self.live.clear();
    }

    /// Advances the clock for sync debounce, view debounce, all composed node timers (file, app,
    /// component, styles), inspect timers, page/adopt action waits, highlights, find debounce, and toasts.
    pub fn tick(&mut self, ms: u64) {
        self.sync.tick(ms);
        let now = self.sync.now_ms;
        let doc = self.shown_doc();
        if let Some(report) = self.view.tick(now, doc.as_ref()) {
            self.ipc.borrow_mut().report_view(&report);
        }
        // Advance canonical feedback, probe, inspect, and ALL four composed node timer maps.
        self.stores.feedback.borrow_mut().tick(ms);
        self.stores.probes.borrow_mut().tick(ms);
        self.tick_tweak_pictures(ms);
        let delta_i64 = i64::try_from(ms).unwrap_or(i64::MAX);
        for node in self.file_nodes.values_mut() {
            node.advance_ms(delta_i64);
        }
        for node in self.app_nodes.values_mut() {
            node.advance_ms(delta_i64);
        }
        for node in self.component_nodes.values_mut() {
            node.advance_ms(delta_i64);
        }
        for node in self.styles_nodes.values_mut() {
            node.advance_ms(delta_i64);
        }
        self.inspect.advance_ms(ms as f64);
        self.measure_locator.advance_timers(ms as f64);
        self.inspect.flush_animation_frame();
        self.expire_inspect_captures();
        self.drain_node_port_events();
        self.drain_styles_live_vars(None);
        self.drain_inspect_effects(None);
        self.try_finish_consistency_check();
        self.find.advance_ms(ms as f64);

        self.settle_due_marks();
        // Check pending flush for Add -> Styles frame.
        if let Some((ticket, app_root, page_at, flush_id)) = self.pending_place_styles_flush.clone()
            && let Some(saved) = self.sync.flush_result(flush_id)
        {
            self.pending_place_styles_flush = None;
            self.finish_place_styles_after_flush(ticket, &app_root, &page_at, saved);
        }
        self.settle_after_flush();
        self.settle_route_place_flush();
        self.settle_component_place_flush();
        self.app_page_actions.tick(&mut self.toasts, now as f64);
        self.app_adopt.tick(&mut self.toasts, now as f64);
        self.tick_live_feedback(ms);
        self.toasts.tick(now as f64);
        self.sync_effects();
    }

    /// Ends what only lasts a moment: a resize press that never dragged, and Show's outline.
    fn settle_due_marks(&mut self) {
        // Clear pending press-without-drag resize mode on next task (`ms >= 0`).
        if let Some(generation) = self.pending_resize_clear.take()
            && generation == self.resize_generation
        {
            self.resize_modes.clear();
            self.active_resize = None;
        }
        // Clear consistency highlight after 3s (CS-3: release probe registry borrow before calling `post`).
        if let Some((fid, _, due)) = self.active_highlight.as_ref()
            && self.sync.now_ms >= *due
        {
            let fid = fid.clone();
            self.active_highlight = None;
            let post = self.stores.probes.borrow().frame_probe(&fid).map(|p| Rc::clone(&p.post));
            if let Some(post) = post {
                post(FrameCommand::App(AppBridgeCommand::HighlightClear { clear: true }));
            }
        }
    }

    /// While no canvas is mounted: the closed canvases' save retries still come due.
    pub fn poll_closed(&mut self, now_ms: i64, tx: &mut Tx) {
        let delta = self.last_poll_ms.map_or(0, |prev| now_ms.saturating_sub(prev).max(0));
        self.last_poll_ms = Some(now_ms);
        if let Ok(delta) = u64::try_from(delta)
            && delta > 0
        {
            self.sync.tick(delta);
        }
        if let Some(due) = self.sync.next_timer_due_ms() {
            tx.wake_after(std::time::Duration::from_millis(due.saturating_sub(self.sync.now_ms).max(1)));
        }
    }

    /// Host Rune poll entry point: advances and polls EVERY composed node (`app_nodes`,
    /// `component_nodes`, `styles_nodes`, `file_nodes`) at `now_ms`, arming `tx.wake_after`
    /// for any remaining node timers and draining side effects.
    pub fn poll(&mut self, now_ms: i64, tx: &mut Tx) {
        let delta = self.last_poll_ms.map_or(0, |prev| now_ms.saturating_sub(prev).max(0));
        self.last_poll_ms = Some(now_ms);
        if delta > 0 {
            let delta_u64 = u64::try_from(delta).unwrap_or(0);
            self.sync.tick(delta_u64);
            let doc = self.shown_doc();
            if let Some(report) = self.view.tick(self.sync.now_ms, doc.as_ref()) {
                self.ipc.borrow_mut().report_view(&report);
            }
            self.stores.feedback.borrow_mut().tick(delta_u64);
            self.stores.probes.borrow_mut().tick(delta_u64);
            self.tick_tweak_pictures(delta_u64);
            self.inspect.advance_ms(delta as f64);
            self.measure_locator.advance_timers(delta as f64);
            self.find.advance_ms(delta as f64);
            self.app_page_actions.tick(&mut self.toasts, self.sync.now_ms as f64);
            self.app_adopt.tick(&mut self.toasts, self.sync.now_ms as f64);
            self.toasts.tick(self.sync.now_ms as f64);
        }
        for node in self.app_nodes.values_mut() {
            let target = node.now_ms.saturating_add(delta);
            node.poll(target, tx);
        }
        for node in self.component_nodes.values_mut() {
            let target = node.now_ms.saturating_add(delta);
            node.poll(target, tx);
        }
        for node in self.styles_nodes.values_mut() {
            let target = node.now_ms.saturating_add(delta);
            node.poll(target, tx);
        }
        for node in self.file_nodes.values_mut() {
            let target = node.now_ms.saturating_add(delta);
            node.poll(target, tx);
        }
        self.tick_live_feedback(u64::try_from(delta).unwrap_or(0));
        self.request_crash_logs();
        self.request_error_sources();
        self.inspect.flush_animation_frame();
        self.expire_inspect_captures();
        self.settle_after_flush();
        self.settle_route_place_flush();
        self.settle_component_place_flush();
        self.drain_node_port_events();
        if let Some(left) = self.left_frame.take()
            && self.entered.is_none()
            && tx.focused().is_none_or(|key| key == format!("app-frame-iframe-{left}"))
        {
            self.focus_canvas(Some(&mut *tx), false);
        }
        self.drain_styles_live_vars(Some(tx));
        self.drain_inspect_effects(Some(tx));
        // Pages answer through their nodes, so a check moves on here; it repaints the panel.
        self.try_finish_consistency_check();
        self.settle_due_marks();
        self.sync_effects();
        self.focus_comment_box(tx);
        if let Some((_, _, due)) = self.active_highlight.as_ref() {
            tx.wake_after(std::time::Duration::from_millis(due.saturating_sub(self.sync.now_ms).max(1)));
        }
        let timeout = self.stores.probes.borrow().next_timeout_ms();
        if let Some(due) = timeout {
            tx.wake_after(std::time::Duration::from_millis(due.max(1)));
        }
        if let Some(due) = self.comments_due_ms() {
            tx.wake_after(std::time::Duration::from_millis(due.max(1)));
        }
        if let Some(due) = self.measure_locator.next_due_ms() {
            tx.wake_after(std::time::Duration::from_millis(due.ceil().max(1.0) as u64));
        }
        if let Some(due) = self.live_feedback_due_ms() {
            tx.wake_after(std::time::Duration::from_millis(due.max(1)));
        }
    }

    /// Synchronizes derived effects: save-error toast, live set, file watch, styles watch, artifact loads,
    /// component mounts, pending focus resolution, pending trash toast, Code tab, noted view, and sibling views.
    pub fn sync_effects(&mut self) {
        self.note_canvas_changes();
        self.settle_drawing();
        self.settle_presentation();
        self.notice_save();

        let Some(doc) = self.shown_doc() else {
            return;
        };

        // Sync view controller with updated doc (handles fallback pages & page deletion).
        let prev_page = self.view.page_id(Some(&doc)).to_owned();
        self.view.sync(
            Some(&doc),
            DesignPaneState {
                stacked: self.hidden,
                pane: if self.hidden { DesignPane::Chat } else { DesignPane::Canvas },
            },
            self.sync.now_ms,
        );
        let cur_page = self.view.page_id(Some(&doc)).to_owned();
        if prev_page != cur_page {
            self.on_page_changed();
        }

        // Update noted view for design-mode messages.
        self.noted_views.insert(
            self.chat_id.clone(),
            NotedCanvasView {
                selection: self.selection.iter().cloned().collect(),
                page_id: cur_page.clone(),
                view_size: (self.view_size.0 >= 1.0 && self.view_size.1 >= 1.0).then_some(self.view_size),
            },
        );

        // Live set computation via canonical `canvas_core::live_set::select_live_frames`.
        if self.hidden || !self.mounted {
            self.live.clear();
        } else {
            let on_page: Vec<DesignFrame> =
                frames_on_page(&doc, &cur_page).into_iter().filter(|f| f.hidden != Some(true)).cloned().collect();
            self.live = select_live_frames(SelectLiveFramesInput {
                frames: &on_page,
                viewport: LiveViewport { x: self.viewport.x, y: self.viewport.y, zoom: self.viewport.zoom },
                view: LiveViewSize { w: self.view_size.0, h: self.view_size.1 },
                selected: &self.selection,
                entered: self.entered.as_deref(),
                previous: &self.live,
                visible: Some(true),
            });
        }

        // File watch registration (deduped against last watch call).
        let watched = watched_paths_of(&doc);
        let watch_key = (self.chat_id.clone(), watched.clone());
        if self.last_watched_key.as_ref() != Some(&watch_key) {
            self.last_watched_key = Some(watch_key);
            self.ipc.borrow_mut().watch_files(&self.chat_id, &watched);
        }

        // Styles watch registration via canonical `frame_helpers::styles_frame_data::StylesWatchController`.
        if self.design_live {
            let roots: Vec<String> = if self.hidden {
                Vec::new()
            } else {
                let mut seen = BTreeSet::new();
                for f in &doc.frames {
                    if f.kind == DesignFrameKind::Styles {
                        seen.insert(f.app_root.clone().unwrap_or_else(|| ".".into()));
                    }
                }
                seen.into_iter().collect()
            };
            let shown = !self.hidden;
            let now_ms = self.sync.now_ms;
            let calls = if let Some(ctrl) = self.styles_watch.as_mut() {
                ctrl.update(&self.chat_id, &self.workspace_id, &roots, shown, now_ms)
            } else {
                let (ctrl, calls) =
                    StylesWatchController::mount(&self.chat_id, &self.workspace_id, &roots, shown, now_ms);
                self.styles_watch = Some(ctrl);
                calls
            };
            for call in calls {
                let dispatch = self.ipc.borrow_mut().styles_watch_dispatch(&call.chat_id, call.seq, &call.app_roots);
                if let IpcDispatch::Ready(answer) = dispatch
                    && let Some(ctrl) = self.styles_watch.as_mut()
                {
                    ctrl.resolve_watch(call.seq, answer);
                }
            }
            if let Some(ctrl) = self.styles_watch.as_ref() {
                self.styles_watch_failed = ctrl.failed();
            }

            // Load Styles frame data for Styles frames on current page.
            for root in styles_frame_roots(&doc.frames, &cur_page) {
                if !self.styles_models.contains_key(&root)
                    && !self.pending_root_design_systems.values().any(|pending| *pending == root)
                {
                    self.load_design_system_for_root(&root);
                }
            }
        }

        // Artifact frame loading when live.
        for f in frames_on_page(&doc, &cur_page) {
            if f.kind == DesignFrameKind::Artifact
                && self.live.contains(&f.id)
                && let Some(media_id) = f.media_id.as_deref()
            {
                let art_chat = f.chat_id.as_deref().unwrap_or(&self.chat_id).to_owned();
                let load_key = format!("{art_chat}:{media_id}");
                if self.artifact_loaded_keys.get(&f.id).map(String::as_str) != Some(load_key.as_str()) {
                    self.artifact_loaded_keys.insert(f.id.clone(), load_key);
                    let req_id = self.alloc_ipc_req_id();
                    if let IpcDispatch::Ready(reply) =
                        self.ipc.borrow_mut().load_artifact_dispatch(req_id, &art_chat, media_id)
                    {
                        self.artifact_srcs.insert(f.id.clone(), reply.map(|r| r.src));
                    }
                }
            }
        }

        // Component card mounting when board is running.
        if self.design_live {
            for f in frames_on_page(&doc, &cur_page) {
                if f.kind == DesignFrameKind::Component && self.live.contains(&f.id) {
                    let root = f.app_root.as_deref().unwrap_or(".");
                    let board_on = self.board_snapshot_for(root).is_some_and(|s| {
                        s.boards.iter().any(|b| b.app_root == root && b.phase == DesignAppPhase::Running)
                    }) || self.ipc.borrow().board_running(root);
                    // A card's node asks for its own mount, with its own token.
                    if board_on
                        && !self.component_nodes.contains_key(&f.id)
                        && !self.component_mounted_srcs.contains_key(&f.id)
                    {
                        let req_id = self.alloc_ipc_req_id();
                        if let IpcDispatch::Ready(Some(mount_reply)) =
                            self.ipc.borrow_mut().app_frame_mount_dispatch(req_id, &self.chat_id, &f.id)
                        {
                            self.component_mounted_srcs
                                .insert(f.id.clone(), format!("{}{}", mount_reply.origin, mount_reply.card_path));
                            if self.stores.probes.borrow().frame_probe(&f.id).is_none() {
                                self.stores.probes.borrow_mut().register_frame_probe(FrameProbe::new(
                                    f.id.clone(),
                                    FrameProbeKind::App,
                                    "comp",
                                    |_| {},
                                ));
                            }
                        }
                    }
                }
            }
        }

        // Layout watch for canonical AppPageActionsController and AppAdoptController (pending Trash/Adopt toasts).
        let now_f64 = self.sync.now_ms as f64;
        let doc_token = doc.revision;
        self.app_page_actions.on_doc_updated(&doc, doc_token, &mut self.toasts, now_f64);
        if let Some((history, person_steps)) = self.sync.named_history() {
            self.app_adopt.sync_canvas(&doc, &history, &person_steps, &mut self.toasts, now_f64);
        }
        if self.app_adopt.state().is_none() && matches!(self.active_more_menu.layer, Some(AppMoreLayer::Adopt)) {
            self.active_more_menu.layer = None;
        }

        // Resolve pending focus request.
        self.process_pending_focus();

        // Update Code & Tweaks source when side panel is open on Code/Tweaks with one page, artifact or
        // component card selected.
        if self.panel.open
            && matches!(self.panel.tab, DesignPanelTab::Code | DesignPanelTab::Tweaks)
            && self.selection.len() == 1
            && let Some(fid) = self.selection.iter().next().cloned()
        {
            let shown = doc.frames.iter().find(|f| f.id == fid && shows_code(f.kind));
            if let Some(shown) = shown {
                let path = shown.component_file.as_deref().or(shown.path.as_deref());
                self.refresh_frame_source(&fid, path.unwrap_or_default());
            }
        } else {
            // Opening the tab again reads the file again.
            self.frame_source_key = None;
        }

        self.sync_live_feedback(&doc, &cur_page);

        // Synchronize composed canonical panels, node states, and inspect state.
        self.sync_composed_states(&doc, &cur_page);
    }

    fn sync_composed_states(&mut self, doc: &DesignCanvas, cur_page: &str) {
        self.sync_text_edits(doc);

        // Toolbar state
        self.toolbar.doc = doc.clone();
        self.toolbar.chat_id = self.chat_id.clone();
        self.toolbar.page_id = cur_page.to_owned();
        self.toolbar.design_live = self.design_live;
        self.toolbar.snapshot = Some(self.ipc.borrow().apps_snapshot());
        self.toolbar.set_draw_tool(self.draw_tool);
        self.toolbar.commenting = self.commenting;
        self.toolbar.inspecting = self.is_inspect_active();
        self.toolbar.styles_apps = self.design_live.then(|| self.styleable_apps().len());

        // Side panel state
        self.side_panel.doc = doc.clone();
        self.side_panel.page_id = cur_page.to_owned();
        self.side_panel.workspace_id = self.workspace_id.clone();
        self.side_panel.tab = self.panel.tab;
        self.side_panel.capabilities = SidePanelCapabilities {
            design_live: self.design_live,
            arrange_enabled: self.design_live,
            copy_image_enabled: self.design_live,
            handoff_enabled: self.design_live,
            checks_enabled: self.design_live,
        };
        if self.side_panel.selection != self.selection {
            self.side_panel.set_selection(self.selection.iter().cloned());
        } else {
            self.side_panel.sync_dimension_drafts();
            self.side_panel.sync_tweaks_state();
        }
        self.sync_tweaks(doc);
        self.sync_images(doc, cur_page);

        // Consistency panel state
        self.consistency_panel.running = self.consistency_running;
        self.consistency_panel.results = self.consistency_results.clone();

        // Element chips state
        self.element_chips_ui.chat_id = self.chat_id.clone();

        self.hear_frame_events();

        // Inspect state (shares probes, chips, and token_cache with shell)
        self.inspect.doc = doc.clone();
        self.inspect.design_live = self.design_live;
        self.inspect.selected_frame_id =
            if self.selection.len() == 1 { self.selection.iter().next().cloned() } else { None };
        // Edit text enters a frame, and its end leaves it; otherwise Inspect follows the canvas.
        if let Some(entered) = self.inspect.entered_moved.take() {
            self.entered = entered;
        }
        self.inspect.follow_entered(self.entered.as_deref());
        self.inspect.set_hidden(self.hidden);
        self.inspect.set_live(self.live.iter().cloned().collect());
        self.inspect.set_canvas_rect(BoxRect {
            left: 0.0,
            top: 0.0,
            right: self.view_size.0,
            bottom: self.view_size.1,
        });
        self.drain_inspect_effects(None);

        // Kept measures state
        self.kept_measures.doc = doc.clone();
        self.kept_measures.page_id = cur_page.to_owned();
        self.kept_measures.zoom = self.viewport.zoom;
        self.kept_measures.entered = self.entered.clone();
        self.kept_measures.hidden = self.hidden;
        self.kept_measures.presenting = self.presentation.is_some();
        // The frame the pointer is measuring on keeps its kept measurements out of the way.
        self.kept_measures.hidden_for = self.inspect.measure.iter().map(|m| m.frame_id.clone()).collect();
        self.kept_measures.error_frames = self.stores.feedback.borrow().frames_showing_error_card().clone();
        self.kept_measures.sync_open_popover();
        self.sync_measure_locator(doc);
        self.sync_comments(doc);

        // Node view states
        self.sync_node_views();
        self.drain_node_port_events();
        self.drain_styles_live_vars(None);
    }

    /// Hands the locator what its pages said since it last looked, and applies what it found to the
    /// document without an undo step.
    fn sync_measure_locator(&mut self, doc: &DesignCanvas) {
        self.measure_locator.doc = doc.clone();
        self.measure_locator.enabled = self.design_live;
        self.measure_locator.live = self.live.iter().cloned().collect();
        self.measure_locator.poll();
        self.measure_locator.changes.clear();
        for found in std::mem::take(&mut self.measure_locator.located) {
            self.sync.change(
                Rc::new(move |current| {
                    let mut next = current.clone();
                    if let Some(frame) = next.frames.iter_mut().find(|f| f.id == found.frame_id)
                        && let Some(measures) = apply_measure_locate(frame, &found.results, found.keep_unfound)
                    {
                        frame.measures = Some(measures);
                    }
                    next
                }),
                false,
            );
        }
    }

    /// Writes the measurements Inspect kept into the canvas, each in one undo step.
    fn drain_kept_inputs(&mut self) {
        for (frame_id, input) in std::mem::take(&mut self.inspect.kept_inputs) {
            let (id, at) = (self.new_id(), self.now_iso());
            self.sync.change(Rc::new(move |doc| keep_measure(doc, &frame_id, &input, &id, &at).0), true);
        }
        self.inspect.saved_docs.clear();
    }

    /// After the kept measurement's popover closed: what Remove took out leaves the canvas, and
    /// the canvas takes focus back.
    pub fn settle_kept_popover(&mut self, mut tx: Option<&mut Tx>) {
        for removed in std::mem::take(&mut self.kept_measures.removed) {
            self.remove_kept_measure(&removed.frame_id, &removed.measure_id, false, tx.as_deref_mut());
        }
        self.focus_canvas(tx, false);
    }

    /// Whether the Inspect tool is currently active (`CS-6`).
    #[must_use]
    pub fn is_inspect_active(&self) -> bool {
        self.inspect.tool == DesignTool::Inspect
    }

    /// Toggles Inspect mode (`X` shortcut or toolbar Inspect button), gated on `design_live`.
    pub fn toggle_inspect(&mut self, tx: Option<&mut Tx>) {
        if !self.design_live {
            return;
        }
        let next = !self.is_inspect_active();
        if next {
            self.commenting = false;
            self.draw_tool = None;
            self.toolbar.tool = CanvasTool::Select;
            self.entered = None;
        }
        self.inspect.set_inspect_active(next);
        self.drain_inspect_effects(tx);
        self.sync_effects();
    }

    /// Handles a click on a frame node, routing to Inspect when active or selecting/focusing otherwise (`CS-6`).
    pub fn on_frame_click(
        &mut self,
        frame_id: &str,
        client_x: f64,
        client_y: f64,
        shift_key: bool,
        tx: Option<&mut Tx>,
    ) {
        self.note_interaction();
        if self.presentation.is_some() {
            return;
        }
        if self.is_inspect_active() && self.inspect.on_node_click(frame_id, client_x, client_y, shift_key) {
            self.drain_inspect_effects(tx);
            self.sync_effects();
            return;
        }
        if self.commenting {
            let wide = tx.as_ref().is_some_and(|tx| tx.mods().alt);
            self.comment_frame_click(frame_id, client_x, client_y, wide, tx);
            return;
        }
        self.selection.clear();
        self.selection.insert(frame_id.to_owned());
        self.sync_effects();
        if let Some(tx) = tx {
            tx.focus(format!("frame-node-{frame_id}"), true);
        }
    }

    /// Handles a double-click on a frame: a live app frame that can take the keyboard is entered.
    pub fn on_frame_double_click(&mut self, frame_id: &str) {
        if self.is_inspect_active() || self.commenting || self.presentation.is_some() {
            return;
        }
        if let Some(node) = self.app_nodes.get_mut(frame_id) {
            node.double_click();
        } else if let Some(node) = self.component_nodes.get_mut(frame_id) {
            node.double_click();
        } else if let Some(node) = self.file_nodes.get_mut(frame_id) {
            node.double_click();
        } else {
            return;
        }
        self.drain_node_port_events();
        self.sync_effects();
    }

    /// Handles a click on the canvas background pane, closing/delegating to Inspect when active (`CS-6`).
    pub fn on_pane_click(&mut self, tx: Option<&mut Tx>) {
        self.on_pane_click_at(None, tx);
    }

    /// [`Self::on_pane_click`] at a point of the pane, where the comment tool puts its pin.
    pub fn on_pane_click_at(&mut self, at: Option<(f64, f64)>, mut tx: Option<&mut Tx>) {
        if self.is_inspect_active() && self.inspect.on_pane_click() {
            self.drain_inspect_effects(tx);
            self.sync_effects();
            return;
        }
        if let Some(shown) = self.presentation.as_ref() {
            // Clicking off the slide leaves an entered frame; a full-window frame stays entered.
            if !shown.single {
                self.entered = None;
            }
            return;
        }
        if self.comment_pane_click(at, tx.as_deref_mut()) {
            return;
        }
        self.selection.clear();
        self.entered = None;
        self.focus_canvas(tx, false);
        self.sync_effects();
    }

    /// Forwards pointer hover inside a frame to Inspect and flushes hover/measure requests (`CS-6`, `CS-10`).
    pub fn on_frame_mouse_move(&mut self, frame_id: &str, client_x: f64, client_y: f64, alt_key: bool) {
        if self.is_inspect_active() {
            self.inspect.on_node_mouse_move(frame_id, client_x, client_y, alt_key);
            self.inspect.flush_animation_frame();
            self.drain_inspect_effects(None);
        } else if self.commenting {
            self.comment_hover(frame_id, client_x, client_y, alt_key);
        }
    }

    /// Forwards pointer leave from a frame to Inspect (`CS-6`, `CS-10`).
    pub fn on_frame_mouse_leave(&mut self) {
        if self.is_inspect_active() {
            self.inspect.on_node_mouse_leave();
            self.inspect.flush_animation_frame();
            self.drain_inspect_effects(None);
        } else {
            self.clear_comment_hover();
        }
    }

    /// Forwards window keydown (e.g. `Alt` for `⌥` measure) to Inspect (`CS-6`).
    pub fn on_window_keydown(&mut self, code_or_key: &str, input: WindowKeyInput) -> bool {
        let handled = self.inspect.on_window_keydown(code_or_key, input);
        if handled {
            self.drain_inspect_effects(None);
        }
        handled
    }

    /// Forwards window keyup (e.g. releasing `Alt`) to Inspect (`CS-6`).
    pub fn on_window_keyup(&mut self, code_or_key: &str, input: WindowKeyInput) -> bool {
        let handled = self.inspect.on_window_keyup(code_or_key, input);
        if handled {
            self.drain_inspect_effects(None);
        }
        handled
    }

    /// The held modifier keys changed: `⌥` alone measures while it is down. `typing` is whether the
    /// focus is in a text field.
    pub fn on_modifiers(&mut self, mods: rune::Mods, typing: bool) {
        let input = WindowKeyInput {
            editable_target: typing,
            ctrl: mods.ctrl,
            meta: mods.logo || (self.is_mac && mods.cmd),
            shift: mods.shift,
            alt: mods.alt,
            ..WindowKeyInput::default()
        };
        if mods.alt != self.alt_down {
            self.alt_down = mods.alt;
            if mods.alt {
                self.on_window_keydown("Alt", input);
            } else {
                self.on_window_keyup("Alt", input);
            }
        }
    }

    /// Forwards window blur (clears held `Alt` measure state) to Inspect (`CS-6`).
    pub fn on_window_blur(&mut self) {
        self.alt_down = false;
        self.inspect.on_window_blur();
        self.drain_inspect_effects(None);
    }

    /// Passes what the live pages said since the last time to the kept measurements, Inspect and
    /// the Styles frames.
    fn hear_frame_events(&mut self) {
        let events = std::mem::take(&mut *self.frame_events.borrow_mut());
        for (frame_id, event) in events {
            if matches!(event, FrameEvent::Ready { .. } | FrameEvent::Hmr) {
                self.measure_locator.note_event(&frame_id, &event);
            }
            self.inspect.note_event(&frame_id, &event);
            for snode in self.styles_nodes.values_mut() {
                snode.on_frame_event(&frame_id, &event);
            }
        }
    }

    /// Delivers a live `FrameEvent` from a page, as its node does (`CS-6`).
    pub fn deliver_frame_event(&mut self, frame_id: &str, event: FrameEvent) {
        if let FrameEvent::Ready { page_key } = &event {
            self.stores.probes.borrow_mut().set_probe_page_key(frame_id, page_key.clone());
        }
        self.stores.probes.borrow_mut().deliver_frame_event(frame_id, event);
        self.hear_frame_events();
        self.drain_node_port_events();
        self.drain_styles_live_vars(None);
        self.drain_inspect_effects(None);
    }

    fn clear_pending_inspect_requests(&mut self) {
        let pending_caps = std::mem::take(&mut self.pending_inspect_captures);
        for (_, (call_id, _)) in pending_caps {
            self.inspect.resolve_capture(call_id, None);
        }
        self.pending_inspect_element_sources.clear();
        self.pending_inspect_design_systems.clear();
    }

    fn expire_inspect_captures(&mut self) {
        let now = self.sync.now_ms;
        let expired: Vec<(u64, u64)> = self
            .pending_inspect_captures
            .iter()
            .filter_map(|(&req_id, &(call_id, due_ms))| (now >= due_ms).then_some((req_id, call_id)))
            .collect();
        for (req_id, call_id) in expired {
            self.pending_inspect_captures.remove(&req_id);
            self.inspect.resolve_capture(call_id, None);
        }
    }

    /// Moves the keyboard's focus where Inspect asks for it.
    pub(super) fn focus_inspect_target(&mut self, target: FocusTarget, tx: &mut Tx) {
        match target {
            FocusTarget::InspectorSummary => tx.focus(INSPECT_SUMMARY_KEY, true),
            FocusTarget::CanvasIfLost => self.focus_canvas(Some(tx), true),
            FocusTarget::AppIframe(frame_id) => tx.focus(format!("app-frame-iframe-{frame_id}"), true),
            FocusTarget::CommentTextarea => tx.focus(COMMENT_TEXTAREA_KEY, false),
        }
    }

    /// Drains outbound requests and UI effects from the composed [`DesignInspectState`] into the
    /// host [`DesignCanvasIpc`] and shell state (`CS-1`): captures, clipboard writes, element
    /// source lookups, `DESIGN.md` reads, `pointUsed` telemetry, toasts, announcements, and
    /// inspector comment drafts.
    pub fn drain_inspect_effects(&mut self, mut tx: Option<&mut Tx>) {
        self.drain_kept_inputs();
        if let Some(tx) = tx.as_deref_mut()
            && let Some(target) = self.inspect.pending_focus.take()
        {
            self.focus_inspect_target(target, tx);
        }
        // 1. Capture requests (Ask Aiden / Shift-click / Edit text element crop).
        let captures = std::mem::take(&mut self.inspect.capture_calls);
        for req in captures {
            let req_id = self.alloc_ipc_req_id();
            let dispatch = self.ipc.borrow_mut().capture_rect(req_id, req.x, req.y, req.width, req.height);
            match dispatch {
                IpcDispatch::Ready(data_url) => {
                    self.inspect.resolve_capture(req.id, data_url.as_deref());
                }
                IpcDispatch::Pending => {
                    let due_ms = self.sync.now_ms.saturating_add(INSPECT_CAPTURE_TIMEOUT_MS);
                    self.pending_inspect_captures.insert(req_id, (req.id, due_ms));
                }
            }
        }

        // 2. Clipboard writes (Copy reference, Copy source).
        let clips = std::mem::take(&mut self.inspect.clipboard);
        for text in clips {
            self.ipc.borrow_mut().write_clipboard(&text);
        }

        // 3. Element source lookups (`designCanvas:elementSource`).
        let sources = std::mem::take(&mut self.inspect.element_source_calls);
        for req in sources {
            let req_id = self.alloc_ipc_req_id();
            let dispatch = self.ipc.borrow_mut().element_source_dispatch(
                req_id,
                &req.chat_id,
                &req.frame_id,
                &req.path,
                req.line,
                req.base.as_deref(),
            );
            match dispatch {
                IpcDispatch::Ready(resolved) => {
                    self.inspect.resolve_element_source(req.id, resolved);
                }
                IpcDispatch::Pending => {
                    self.pending_inspect_element_sources.insert(req_id, req.id);
                }
            }
        }

        // 4. DESIGN.md token reads (`designCanvas:designSystem`).
        let ds_reqs = std::mem::take(&mut self.inspect.design_system_calls);
        for req in ds_reqs {
            let req_id = self.alloc_ipc_req_id();
            let dispatch = self.ipc.borrow_mut().design_system_dispatch(req_id, &req.chat_id, &req.app_root);
            match dispatch {
                IpcDispatch::Ready(payload) => {
                    let outcome = payload.map(|p| p.reply).ok_or_else(|| "unavailable".to_owned());
                    self.inspect.resolve_design_system_outcome(req.id, outcome);
                }
                IpcDispatch::Pending => {
                    self.pending_inspect_design_systems.insert(req_id, req.id);
                }
            }
        }

        // 5. Point-used telemetry (`designCanvas:pointUsed`).
        let points = std::mem::take(&mut self.inspect.point_used_calls);
        for call in points {
            self.ipc.borrow_mut().report_point_used(&call.action);
        }

        // 6. Toasts raised by Inspect (e.g. 9th-chip refusal); prune ids no longer in Inspect's stack (`CS-8`).
        let toast_ids = self.inspect.toasts.ids();
        self.forwarded_inspect_toasts.retain(|id| toast_ids.contains(id));
        for id in toast_ids {
            if !self.forwarded_inspect_toasts.contains(&id) {
                self.forwarded_inspect_toasts.push(id);
                if let Some(spec) = self.inspect.toasts.spec(id).cloned() {
                    let msg = match spec.description {
                        Some(desc) if !desc.is_empty() => format!("{} — {desc}", spec.title),
                        _ => spec.title,
                    };
                    self.push_toast(spec.kind, msg, None, None);
                }
            }
            self.inspect.toasts.dismiss(id, self.inspect.now_ms);
        }

        // 7. Polite live-region announcement mirroring: clear after forwarding so identical
        // consecutive announcements (e.g. "Nothing there") are never dropped (`CS-9`).
        let announcement = std::mem::take(&mut self.inspect.announcement);
        if !announcement.is_empty() {
            self.announce(announcement);
        }

        // 8. Inspector Comment button -> open the shell's comment dialog preserving element anchor.
        if let Some(draft) = self.inspect.comment_draft.take() {
            self.start_comment_draft(draft.place, draft.context_label, draft.from_inspector, tx);
            if let Some(dialog) = self.comment_dialog.as_mut() {
                dialog.note = TextEdit::new(&draft.note);
            }
        }

        // 9. Prune stale pending element-source / design-system lookups once Inspect closes (`CS-8`).
        if self.inspect.inspector.is_none() {
            self.pending_inspect_element_sources.clear();
            self.pending_inspect_design_systems.clear();
        }
    }

    /// Delivers an asynchronous `designCanvas:elementSource` reply for `req_id`.
    pub fn deliver_inspect_element_source(&mut self, req_id: u64, resolved: Option<ResolvedSource>) {
        if self.finish_pick_source(req_id, resolved.clone()) || self.finish_error_source(req_id, resolved.as_ref()) {
            return;
        }
        if let Some(call_id) = self.pending_inspect_element_sources.remove(&req_id) {
            self.inspect.resolve_element_source(call_id, resolved);
            self.drain_inspect_effects(None);
        }
    }

    /// Delivers an asynchronous `designCanvas:designSystem` reply to what asked for it: a Styles
    /// frame, a consistency check, or Inspect.
    pub fn deliver_inspect_design_system(&mut self, req_id: u64, payload: Option<DesignSystemPayload>) {
        if let Some(app_root) = self.pending_root_design_systems.remove(&req_id) {
            self.apply_root_design_system(&app_root, payload);
            self.sync_node_views();
            return;
        }
        if let Some(check) = self.pending_consistency.as_mut()
            && let Some(app_root) = check.system_reads.remove(&req_id)
        {
            check.systems.insert(app_root, payload);
            self.try_finish_consistency_check();
            return;
        }
        if let Some(call_id) = self.pending_inspect_design_systems.remove(&req_id) {
            let outcome = payload.map(|p| p.reply).ok_or_else(|| "unavailable".to_owned());
            self.inspect.resolve_design_system_outcome(call_id, outcome);
            self.drain_inspect_effects(None);
        }
    }

    /// Drains settled correlated `TokensRead` replies queued by `StylesLiveVarsRequest` (`CS-2`).
    pub fn drain_styles_live_vars(&mut self, mut tx: Option<&mut Tx>) {
        let settled = std::mem::take(&mut *self.pending_styles_live_vars.borrow_mut());
        for (styles_frame_id, generation, reply) in settled {
            let live_vars = match reply {
                Some(FrameReply::App(AppBridgeMessage::Tokens(t))) => {
                    Some(LiveCssVars { vars: t.vars, root_font_size: t.root_font_size })
                }
                _ => None,
            };
            if let Some(snode) = self.styles_nodes.get_mut(&styles_frame_id) {
                if let Some(tx) = tx.as_deref_mut() {
                    snode.resolve_live_vars_tx(generation, live_vars, tx);
                } else {
                    snode.resolve_live_vars(generation, live_vars);
                }
            }
        }
    }

    /// Returns the real component board snapshot for `app_root` from pushed status or host IPC
    /// (never fabricates an origin, port, or revision).
    #[must_use]
    pub fn board_snapshot_for(&self, app_root: &str) -> Option<DesignBoardSnapshot> {
        self.board_snapshots.get(app_root).cloned().or_else(|| self.ipc.borrow().board_snapshot(app_root))
    }

    /// Delivers a pushed `onBoardStatus` update from the host and refreshes composed Component nodes.
    pub fn deliver_board_status(&mut self, status: DesignBoardStatus) {
        let root = status.app_root.clone();
        let ws = status.workspace_id.clone();
        let entry = self
            .board_snapshots
            .entry(root.clone())
            .or_insert_with(|| DesignBoardSnapshot { workspace_id: ws, boards: Vec::new() });
        if let Some(existing) = entry.boards.iter_mut().find(|b| b.app_root == root) {
            *existing = status;
        } else {
            entry.boards.push(status);
        }
        self.sync_effects();
    }

    /// Delivers a pushed `DesignBoardSnapshot` for `app_root` (or clears it when `None`).
    pub fn deliver_board_snapshot(&mut self, app_root: &str, snapshot: Option<DesignBoardSnapshot>) {
        if let Some(snap) = snapshot {
            self.board_snapshots.insert(app_root.to_owned(), snap);
        } else {
            self.board_snapshots.remove(app_root);
        }
        self.sync_effects();
    }

    fn sync_node_views(&mut self) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let cur_page = self.view.page_id(Some(&doc)).to_owned();
        let apps_snapshot = self.ipc.borrow().apps_snapshot();
        let now_ms = i64::try_from(self.sync.now_ms).unwrap_or(i64::MAX);
        let on_page: Vec<DesignFrame> = frames_on_page(&doc, &cur_page).into_iter().cloned().collect();
        let present_ids: HashSet<String> = on_page.iter().map(|f| f.id.clone()).collect();

        self.file_nodes.retain(|id, _| present_ids.contains(id));
        self.app_nodes.retain(|id, _| present_ids.contains(id));
        self.component_nodes.retain(|id, _| present_ids.contains(id));
        self.styles_nodes.retain(|id, _| present_ids.contains(id));

        let zoom = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
        let vx = self.viewport.x;
        let vy = self.viewport.y;
        for frame in on_page {
            let selected = self.selection.contains(&frame.id);
            let live = self.live.contains(&frame.id);
            let entered = self.entered.as_deref() == Some(frame.id.as_str());
            // The page box alone, so `PageGeometry::page_point` maps screen clicks into exact page
            // coordinates and rejects clicks on the header bars (`CS-10a`).
            let frame_screen_rect = page_screen_rect(&frame, (vx, vy, zoom));
            let bounds = crate::nodes::shared::CanvasBounds {
                left: 0.0,
                top: 0.0,
                right: self.view_size.0,
                bottom: self.view_size.1,
            };
            match frame.kind {
                DesignFrameKind::File => {
                    let path = frame.path.as_deref().unwrap_or("");
                    let ver = self.frame_version(&frame.id, path);
                    let fid = frame.id.clone();
                    let ipc = Rc::clone(&self.ipc);
                    let events = Rc::clone(&self.node_port_events);
                    let entry = self.file_nodes.entry(frame.id.clone()).or_insert_with(|| {
                        let port = ShellFileNodePort { frame_id: fid, ipc, events };
                        let mut st = FileFrameState::with_stores_and_port(
                            frame.clone(),
                            self.grant.clone(),
                            live,
                            &self.stores,
                            Rc::new(port),
                        );
                        st.shared_clock_owned_by_host = true;
                        st.edit_enabled_callback = true;
                        st
                    });
                    let prev_ver = entry.version;
                    entry.frame = frame;
                    entry.selected = selected;
                    entry.canvas_visible = !self.hidden;
                    entry.content_rect = Some(frame_screen_rect);
                    // Never snapshot a retiring File iframe whose version just changed or was kept across an in-place edit.
                    entry.hidden_or_inert = self.hidden
                        || (!live && (prev_ver != ver || self.kept_frame_versions.contains_key(&entry.frame.id)));
                    entry.set_version(ver);
                    entry.set_grant(self.grant.clone());
                    entry.set_live(live);
                    entry.set_entered(entered);
                }
                DesignFrameKind::App => {
                    let shared = AppFrameSharedStores::from_stores(self.stores.clone());
                    let fid = frame.id.clone();
                    let chat_id = self.chat_id.clone();
                    let ipc = Rc::clone(&self.ipc);
                    let events = Rc::clone(&self.node_port_events);
                    let entry = self.app_nodes.entry(frame.id.clone()).or_insert_with(|| {
                        let port = ShellAppNodePort { frame_id: fid, chat_id: chat_id.clone(), ipc, events };
                        // Not live until its chat is set below: a live node asks for its mount at once.
                        let mut st = AppFrameState::with_shared_and_port(
                            frame.clone(),
                            self.design_live,
                            false,
                            Some(Some(apps_snapshot.clone())),
                            shared,
                            false,
                            Rc::new(port),
                        );
                        st.chat_id = chat_id;
                        // Frame signals are told on the canvas's clock, as the saves are.
                        st.start_clock_at(now_ms);
                        st.shared_clock_owned_by_host = true;
                        st
                    });
                    entry.chat_id = self.chat_id.clone();
                    entry.frame = frame;
                    entry.design_live = self.design_live;
                    entry.selected = selected;
                    entry.canvas_visible = !self.hidden;
                    entry.content_rect = Some(frame_screen_rect);
                    entry.live = live;
                    entry.entered = entered;
                    entry.apps_snapshot = Some(Some(apps_snapshot.clone()));
                    entry.window_focused = self.window_focused;
                    entry.canvas_bounds = bounds;
                    entry.reconcile();
                }
                DesignFrameKind::Component => {
                    let root = frame.app_root.clone().unwrap_or_else(|| ".".into());
                    let board_snap = self.board_snapshot_for(&root);
                    let fid = frame.id.clone();
                    let chat_id = self.chat_id.clone();
                    let workspace_id = self.workspace_id.clone();
                    let ipc = Rc::clone(&self.ipc);
                    let events = Rc::clone(&self.node_port_events);
                    let entry = self.component_nodes.entry(frame.id.clone()).or_insert_with(|| {
                        let port = ShellComponentPort { frame_id: fid, chat_id: chat_id.clone(), ipc, events };
                        // Not live until its chat is set below: a live node asks for its mount at once.
                        let mut st = ComponentNodeState::with_stores_and_port(
                            frame.clone(),
                            self.design_live,
                            false,
                            board_snap.clone(),
                            self.stores.clone(),
                            Rc::new(port),
                        );
                        st.chat_id = chat_id;
                        st.workspace_id = workspace_id;
                        st.now_ms = now_ms;
                        st.shared_clock_owned_by_host = true;
                        st
                    });
                    entry.chat_id = self.chat_id.clone();
                    entry.workspace_id = self.workspace_id.clone();
                    entry.frame = frame;
                    entry.design_live = self.design_live;
                    entry.selected = selected;
                    entry.canvas_visible = !self.hidden;
                    entry.content_rect = Some(frame_screen_rect);
                    entry.canvas_bounds = bounds;
                    entry.set_board_snapshot(board_snap);
                    entry.set_live(live);
                    entry.set_entered(entered);
                }
                DesignFrameKind::Styles => {
                    let root = frame.app_root.clone().unwrap_or_else(|| ".".into());
                    let read = self
                        .styles_models
                        .get(&root)
                        .map_or(StylesNodeRead::Loading, |(_, _, _, wire)| StylesNodeRead::Ready(wire.clone()));
                    let fid = frame.id.clone();
                    let root_port = root.clone();
                    let ipc = Rc::clone(&self.ipc);
                    let events = Rc::clone(&self.node_port_events);
                    let measurer = self.make_font_measurer();
                    let entry = self.styles_nodes.entry(frame.id.clone()).or_insert_with(|| {
                        let port = ShellStylesNodePort { frame_id: fid, app_root: root_port, ipc, events };
                        let mut st = StylesFrameState::with_chips_and_port(
                            frame.clone(),
                            read.clone(),
                            self.stores.chips.clone(),
                            Rc::new(port),
                        );
                        st.set_font_measurer(measurer);
                        st
                    });
                    entry.frame = frame;
                    entry.chat_id = self.chat_id.clone();
                    entry.workspace_id = self.workspace_id.clone();
                    entry.selected = selected;
                    entry.entered = entered;
                    entry.watch_failed = self.styles_watch_failed.contains(&root);
                    entry.read = read;
                    // A frame stays live (drawn) while its app is stopped, so the variables come only
                    // from an app main says is running.
                    let running =
                        apps_snapshot.apps.iter().any(|a| a.app_root == root && a.phase == DesignAppPhase::Running);
                    entry.set_live_frame(
                        running.then(|| first_live_app_frame(&doc.frames, &cur_page, &self.live, &root)).flatten(),
                    );
                    entry.existing_component_cards = component_cards_on(&doc.frames, &cur_page, &root);
                }
                _ => {}
            }
        }
        self.sync_card_pictures();
        self.drain_node_port_events();
    }

    /// Drains side-effect events emitted by composed `AppNodePort`, `ComponentNodePort`,
    /// `StylesNodePort`, and `FileNodePort` implementations and forwards them to host IPC and shell state.
    pub fn drain_node_port_events(&mut self) {
        for _ in 0..8 {
            let batch: Vec<ShellNodePortEvent> = {
                let mut q = self.node_port_events.borrow_mut();
                if q.is_empty() {
                    return;
                }
                std::mem::take(&mut *q)
            };
            for ev in batch {
                match ev {
                    ShellNodePortEvent::AppMountRequested(req) => {
                        self.run_after_flush(
                            FlushWork::Mount(PendingAppMount {
                                chat_id: req.chat_id,
                                frame_id: req.frame_id,
                                mount_token: req.mount_token,
                                is_component: false,
                            }),
                            None,
                        );
                    }
                    ShellNodePortEvent::ComponentMountRequested { chat_id, frame_id, mount_token } => {
                        // Every mount has its own one-use token, and main admits a page only for a token
                        // it was told, so an earlier mount's answer never stands in for this one.
                        self.run_after_flush(
                            FlushWork::Mount(PendingAppMount { chat_id, frame_id, mount_token, is_component: true }),
                            None,
                        );
                    }
                    ShellNodePortEvent::NodeCaptureRequested { kind, frame_id, pending } => {
                        let req_id = self.alloc_ipc_req_id();
                        let rect = pending.rect;
                        let dispatch =
                            self.ipc.borrow_mut().capture_rect(req_id, rect.x, rect.y, rect.width, rect.height);
                        match dispatch {
                            IpcDispatch::Ready(data_url) => {
                                self.complete_node_capture(kind, &frame_id, pending, data_url);
                            }
                            IpcDispatch::Pending => {
                                self.pending_node_captures.push(PendingNodeCapture { req_id, kind, frame_id, pending });
                            }
                        }
                    }
                    ShellNodePortEvent::EnterFrame(fid) => {
                        self.entered = Some(fid);
                    }
                    ShellNodePortEvent::LeaveFrame(fid) => {
                        if self.entered.as_deref() == Some(fid.as_str()) {
                            self.entered = None;
                        }
                        // Only focus that was in the frame's page goes to the canvas (`leaveFrame`).
                        self.left_frame = Some(fid);
                    }
                    ShellNodePortEvent::RemoveFrame(fid) => {
                        self.remove_frames(std::slice::from_ref(&fid));
                    }
                    ShellNodePortEvent::DuplicateFrame(fid) => {
                        self.duplicate_frames_by_id(std::slice::from_ref(&fid));
                    }
                    ShellNodePortEvent::CheckConsistency(fid) => {
                        self.check_consistency(Some(vec![fid]));
                    }
                    ShellNodePortEvent::ColorSchemePatch { frame_id, scheme } => {
                        self.set_frame_color_scheme(&frame_id, scheme);
                    }
                    ShellNodePortEvent::ViewportChange { frame_id, viewport } => {
                        self.set_app_viewport(&frame_id, viewport);
                    }
                    ShellNodePortEvent::ResizeStart { frame_id, mode } => {
                        self.start_resize(&frame_id, mode);
                    }
                    ShellNodePortEvent::RefusedToast(toast) => {
                        self.push_toast(ToastKind::Info, toast.message, Some("refused-navigation"), None);
                    }
                    ShellNodePortEvent::FileMissing(fid) => {
                        self.announce(format!("File for frame {fid} was not found."));
                    }
                    ShellNodePortEvent::FileEditMessage { frame_id, message } => {
                        self.on_page_text_message(&frame_id, message);
                    }
                    ShellNodePortEvent::StylesDesignSystemRequest { app_root } => {
                        self.load_design_system_for_root(&app_root);
                    }
                    ShellNodePortEvent::StylesLiveVarsRequest { styles_frame_id, req } => {
                        let has_probe = self.stores.probes.borrow().frame_probe(&req.frame_id).is_some();
                        if has_probe {
                            self.probe_req_seq = self.probe_req_seq.saturating_add(1);
                            let req_id = format!("styles-vars-{}-{}", req.generation, self.probe_req_seq);
                            let queue = Rc::clone(&self.pending_styles_live_vars);
                            let sfid = styles_frame_id.clone();
                            let generation = req.generation;
                            self.stores.probes.borrow_mut().request_from_frame_with_callback(
                                &req.frame_id,
                                FrameCommand::App(AppBridgeCommand::TokensRead { request_id: req_id }),
                                crate::canvas_core::consistency_check::TOKENS_READ_TIMEOUT_MS,
                                Some(Box::new(move |reply| {
                                    queue.borrow_mut().push((sfid, generation, reply));
                                })),
                            );
                        } else if let Some(snode) = self.styles_nodes.get_mut(&styles_frame_id) {
                            snode.resolve_live_vars(req.generation, None);
                        }
                    }
                    ShellNodePortEvent::StylesActivateComponentRef { app_root, activation } => {
                        self.activate_component_cards(&app_root, &activation.file, activation.export_name.as_deref());
                    }
                    ShellNodePortEvent::Toast(msg) => {
                        self.push_toast(ToastKind::Normal, msg, None, None);
                    }
                }
            }
        }
    }

    fn apply_app_mount_reply(
        &mut self,
        frame_id: &str,
        mount_token: &str,
        is_component: bool,
        result: DesignAppFrameMountResult,
    ) {
        if is_component {
            if let Some(node) = self.component_nodes.get_mut(frame_id) {
                let result = match result {
                    DesignAppFrameMountResult::Ok { origin, card_path } => {
                        let card_path = card_path.unwrap_or_default();
                        self.component_mounted_srcs.insert(frame_id.to_owned(), format!("{origin}{card_path}"));
                        DesignAppFrameMountResult::Ok { origin, card_path: Some(card_path) }
                    }
                    refused => refused,
                };
                node.resolve_mount(mount_token, result);
            }
        } else if let Some(node) = self.app_nodes.get_mut(frame_id) {
            node.resolve_mount(mount_token, result);
        }
    }

    /// Runs `work` once the canvas's pending save has settled (at once when nothing is being saved).
    pub(super) fn run_after_flush(&mut self, work: FlushWork, tx: Option<&mut Tx>) {
        let flush_id = self.sync.flush();
        match self.sync.flush_result(flush_id) {
            Some(saved) => self.run_flush_work(work, saved, tx),
            None => self.after_flush.push((flush_id, work)),
        }
    }

    /// Asks for a card's picture once the canvas is saved.
    pub(super) fn capture_component_after_flush(&mut self, ask: ComponentSnapshotCaptureCall) {
        self.run_after_flush(FlushWork::ComponentSnapshot(ask), None);
    }

    fn settle_after_flush(&mut self) {
        for (flush_id, work) in std::mem::take(&mut self.after_flush) {
            match self.sync.flush_result(flush_id) {
                Some(saved) => self.run_flush_work(work, saved, None),
                None => self.after_flush.push((flush_id, work)),
            }
        }
    }

    fn run_flush_work(&mut self, work: FlushWork, saved: bool, tx: Option<&mut Tx>) {
        match work {
            // A frame that couldn't be saved is asked for all the same: main says what's wrong.
            FlushWork::Mount(mount) => self.send_app_mount(mount),
            FlushWork::Duplicate { op, chat_id, frame_id } => self.send_page_variant(op, saved, &chat_id, &frame_id),
            FlushWork::Trash { op, chat_id, frame_id } => self.send_page_trash(op, saved, &chat_id, &frame_id, tx),
            FlushWork::AdoptPlan(op) => self.send_adopt_plan(op, saved),
            FlushWork::Adopt { op, original_frame_id } => self.send_adopt(op, saved, original_frame_id, tx),
            FlushWork::AddView { chat_id, frame_id, size } => self.send_add_view(saved, &chat_id, &frame_id, size),
            FlushWork::ComponentCards { chat_id, app_root, component_file, export_name } => {
                if chat_id != self.chat_id {
                    return;
                }
                if saved {
                    self.send_place_components(&app_root, &component_file, export_name.as_deref());
                } else {
                    self.component_cards_failed(
                        &app_root,
                        &component_card_lookup(&component_file, export_name.as_deref()),
                        "The canvas couldn't be saved, so the component cards weren't added. Try again in a moment.",
                    );
                }
            }
            FlushWork::FrameSource { frame_id } => self.send_frame_source(saved, &frame_id),
            FlushWork::Download { chat_id, frame_id, format } => self.send_download(saved, &chat_id, &frame_id, format),
            FlushWork::FloatSource { frame_id } => self.send_float_source(saved, &frame_id),
            FlushWork::Bake { chat_id, bake } => self.send_bake(saved, &chat_id, bake),
            FlushWork::PageText { chat_id } => self.send_page_text(&chat_id, saved),
            FlushWork::ComponentSnapshot(ask) => {
                self.send_component_snapshot(saved, ask.ticket, &ask.chat_id, &ask.frame_id);
            }
        }
    }

    fn send_app_mount(&mut self, mount: PendingAppMount) {
        let req_id = self.alloc_ipc_req_id();
        let dispatch =
            self.ipc.borrow_mut().app_frame_mount_tokened(req_id, &mount.chat_id, &mount.frame_id, &mount.mount_token);
        match dispatch {
            IpcDispatch::Ready(result) => {
                self.apply_app_mount_reply(&mount.frame_id, &mount.mount_token, mount.is_component, result);
            }
            IpcDispatch::Pending => {
                self.pending_app_mounts.insert(req_id, mount);
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:appFrameMount` reply for `req_id`.
    pub fn deliver_app_frame_mount(&mut self, req_id: u64, reply: Option<AppFrameMountReply>) {
        self.deliver_app_frame_mount_result(req_id, app_frame_mount_result(reply));
    }

    /// The same, with main's reason when it refused.
    pub fn deliver_app_frame_mount_result(&mut self, req_id: u64, result: DesignAppFrameMountResult) {
        if let Some(pending) = self.pending_app_mounts.remove(&req_id) {
            self.apply_app_mount_reply(&pending.frame_id, &pending.mount_token, pending.is_component, result);
            self.drain_node_port_events();
        }
    }

    fn complete_node_capture(
        &mut self,
        kind: NodeCaptureKind,
        frame_id: &str,
        pending: PendingFrameCapture,
        data_url: Option<String>,
    ) {
        let outcome = if self.hidden || !self.mounted {
            FrameCaptureOutcome::Error("canvas hidden".into())
        } else {
            match data_url {
                Some(url) => FrameCaptureOutcome::DataUrl(url),
                None => FrameCaptureOutcome::Error("capture unavailable".into()),
            }
        };
        match kind {
            NodeCaptureKind::App => {
                if let Some(node) = self.app_nodes.get_mut(frame_id) {
                    // Stale captures (epoch changed) return None and are intentionally ignored.
                    node.finish_capture(pending, outcome);
                }
            }
            NodeCaptureKind::Component => {
                if let Some(node) = self.component_nodes.get_mut(frame_id) {
                    // Stale captures (epoch changed) return None and are intentionally ignored.
                    node.finish_capture(pending, outcome);
                }
            }
            NodeCaptureKind::File => {
                if let Some(node) = self.file_nodes.get_mut(frame_id) {
                    node.finish_retiring_capture(outcome);
                }
            }
        }
    }

    fn register_file_watch(&mut self) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let watched = watched_paths_of(&doc);
        self.last_watched_key = Some((self.chat_id.clone(), watched.clone()));
        self.ipc.borrow_mut().watch_files(&self.chat_id, &watched);
    }

    fn load_design_system_for_root(&mut self, app_root: &str) {
        // Only the newest read of a root may land.
        self.pending_root_design_systems.retain(|_, pending| pending != app_root);
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().design_system_dispatch(req_id, &self.chat_id, app_root);
        match dispatch {
            IpcDispatch::Ready(payload) => self.apply_root_design_system(app_root, payload),
            IpcDispatch::Pending => {
                self.pending_root_design_systems.insert(req_id, app_root.to_owned());
            }
        }
    }

    fn apply_root_design_system(&mut self, app_root: &str, payload: Option<DesignSystemPayload>) {
        // A read that failed outright is an answer too, so it isn't asked for on every frame.
        let payload = payload.unwrap_or_else(|| DesignSystemPayload {
            reply: DesignSystemReply::Error("unavailable".to_owned()),
            component_refs: Vec::new(),
            wire: None,
        });
        {
            let (status_str, path, hash, tokens) = match &payload.reply {
                DesignSystemReply::Ok { path, hash, tokens, .. } => ("ok", path.clone(), hash.clone(), tokens.clone()),
                DesignSystemReply::Missing { .. } => ("missing", String::new(), String::new(), Vec::new()),
                DesignSystemReply::TooLarge { path, .. } => {
                    ("too-large", path.clone().unwrap_or_default(), String::new(), Vec::new())
                }
                DesignSystemReply::Unreadable { path, .. } => {
                    ("unreadable", path.clone().unwrap_or_default(), String::new(), Vec::new())
                }
                DesignSystemReply::Invalid { path, .. } => {
                    ("invalid", path.clone().unwrap_or_default(), String::new(), Vec::new())
                }
                DesignSystemReply::Status { status, .. } => (status.as_str(), String::new(), String::new(), Vec::new()),
                DesignSystemReply::Error(_) => ("error", String::new(), String::new(), Vec::new()),
            };
            let built = serde_json::json!({
                "status": status_str,
                "appRoot": app_root,
                "path": path,
                "hash": hash,
                "tokens": tokens,
                "componentRefs": payload.component_refs,
            });
            let wire_val = payload.wire.unwrap_or(built);
            let wire_str = serde_json::to_string(&wire_val).unwrap_or_default();
            let wire_aiden = aiden_json::parse(&wire_str).unwrap_or(aiden_json::Value::Null);
            let model = styles_model(&wire_aiden);
            let refs = styles_component_refs(wire_aiden.get("componentRefs"));
            self.styles_models.insert(app_root.to_owned(), (model, refs, path, wire_aiden));
        }
    }

    fn on_page_changed(&mut self) {
        self.selection.clear();
        self.entered = None;
        self.renaming_frame = None;
        self.invalidate_styles_ticket();
        self.invalidate_consistency_check();
        self.clear_pending_inspect_requests();
        self.forwarded_inspect_toasts.clear();
    }

    fn invalidate_styles_ticket(&mut self) {
        self.styles_ticket += 1;
        self.pending_place_styles = None;
        self.pending_pick_file = None;
        self.pending_place_styles_flush = None;
    }

    fn invalidate_consistency_check(&mut self) {
        self.consistency_ticket_seq += 1;
        self.active_consistency_ticket = None;
        self.pending_consistency = None;
        self.consistency_running = false;
        self.consistency_panel.running = false;
    }

    /// Notes user pointer/wheel/key interaction on the canvas (updates quiet window).
    pub fn note_interaction(&mut self) {
        self.last_interaction_ms = self.sync.now_ms.max(1);
    }

    /// Applies a `designCanvas:focus` request (`receiveFocus`).
    pub fn receive_focus(&mut self, request: CanvasFocusRequest) {
        let age = self.sync.now_ms.saturating_sub(request.at);
        self.receive_early_focus(request, age);
    }

    /// Takes over a request that came `age_ms` ago, while no canvas showed the chat (`takeCanvasFocus`): this
    /// canvas's clock started later.
    pub fn receive_early_focus(&mut self, mut request: CanvasFocusRequest, age_ms: u64) {
        let now = self.sync.now_ms;
        request.at = now.saturating_sub(age_ms);
        let fresh = age_ms <= FOCUS_WAIT_MS;
        if request.focus_id.is_some() {
            let doc = self.shown_doc();
            self.view.apply_focus(
                DesignViewFocusUpdate { page_id: request.page_id.clone(), focus_id: request.focus_id },
                doc.as_ref(),
                now,
            );
        }
        if fresh {
            if let Some(current) = self.pending_focus.as_ref()
                && current.select
                && !request.select
                && request.ids.iter().all(|id| current.ids.contains(id))
            {
                request.ids = current.ids.clone();
                request.select = true;
                request.keep_focus = current.keep_focus;
                request.own |= current.own;
            }
            self.pending_focus = Some(request);
            self.process_pending_focus();
        }
        self.sync_effects();
    }

    fn process_pending_focus(&mut self) {
        let Some(req) = self.pending_focus.clone() else {
            return;
        };
        let since = if self.last_interaction_ms == 0 {
            u64::MAX
        } else {
            self.sync.now_ms.saturating_sub(self.last_interaction_ms)
        };
        if focus_yields_to_person(
            req.own,
            PersonCanvasActivity { gesture: self.gesture, since_interaction_ms: since, quiet_ms: FOCUS_QUIET_MS },
        ) {
            self.pending_focus = None;
            return;
        }
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let cur_page = self.view.page_id(Some(&doc)).to_owned();
        let for_page = req
            .page_id
            .clone()
            .or_else(|| doc.frames.iter().find(|f| req.ids.contains(&f.id)).map(|f| f.page_id.clone()));
        if let Some(target_page) = for_page
            && target_page != cur_page
        {
            if req.select {
                self.view.show_page(&target_page, Some(&doc), self.sync.now_ms);
                self.on_page_changed();
                return;
            }
            if req.focus_id.is_none() || req.page_id.is_some() {
                self.pending_focus = None;
            } else {
                self.view.show_page(&target_page, Some(&doc), self.sync.now_ms);
                self.on_page_changed();
            }
            return;
        }
        let nodes = nodes_from_canvas(&doc, &cur_page, &self.selection);
        let node_ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let hidden_ids: Vec<&str> = nodes.iter().filter(|n| n.hidden).map(|n| n.id.as_str()).collect();
        let req_ids: Vec<&str> = req.ids.iter().map(String::as_str).collect();
        let decision = resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &req_ids,
            node_ids: &node_ids,
            hidden_ids: &hidden_ids,
            is_measured: |_: &str| true,
            waited_ms: self.sync.now_ms.saturating_sub(req.at),
            max_wait_ms: FOCUS_WAIT_MS,
        });
        // "Show the page" can come before the read that brings the page's first frame: it waits for that too.
        let empty_page = nodes.is_empty() && self.sync.now_ms.saturating_sub(req.at) < FOCUS_WAIT_MS;
        if decision == CanvasFocusResolution::Wait || empty_page {
            return;
        }
        self.pending_focus = None;
        if let CanvasFocusResolution::Fit(ids) = decision {
            // No ids fits the whole page. Never past 100 %: a single note should not fill the canvas.
            self.fit_view_up_to(Some(&ids), 1.0);
            if req.select && !ids.is_empty() {
                self.selection = ids.into_iter().collect();
            }
        }
    }

    /// Shows and selects `frame_id`, announcing `"Showing {title}"`.
    pub fn show_frame(&mut self, frame_id: &str, keep_focus: bool, tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
            return;
        };
        let name = frame.title.clone();
        let target_page = frame.page_id.clone();
        self.announce(format!("Showing {name}"));
        self.pending_focus = Some(CanvasFocusRequest {
            ids: vec![frame_id.to_owned()],
            page_id: Some(target_page),
            focus_id: None,
            own: true,
            select: true,
            keep_focus,
            at: self.sync.now_ms,
        });
        self.process_pending_focus();
        self.process_pending_focus();
        if !keep_focus {
            self.focus_canvas(tx, false);
        }
        self.sync_effects();
    }

    /// Moves keyboard focus onto [`CANVAS_REGION_KEY`].
    ///
    /// When `only_if_lost` is `true`, inspects real Rune focus (`tx.focused()`,
    /// `tx.focus_within(CANVAS_REGION_KEY)`) and routes the decision through
    /// [`canvas_focus_lost`] so focus moved outside the canvas (e.g. into a chat composer)
    /// is never stolen.
    pub fn focus_canvas(&mut self, tx: Option<&mut Tx>, only_if_lost: bool) {
        let Some(tx) = tx else {
            return;
        };
        if only_if_lost {
            let active_key = tx.focused().map(str::to_owned);
            let within_canvas = tx.focus_within(CANVAS_REGION_KEY);
            let mut tree = FocusTree::new();
            tree.insert(FocusNode {
                id: CANVAS_REGION_KEY.to_owned(),
                is_connected: true,
                is_body: false,
                data_slot: None,
                data_state: None,
                parent: None,
            });
            if let Some(ref key) = active_key
                && key != CANVAS_REGION_KEY
            {
                let closing_popover = self.active_focus_lost_keys.contains(key);
                tree.insert(FocusNode {
                    id: key.clone(),
                    is_connected: true,
                    is_body: false,
                    data_slot: closing_popover.then(|| "popover-content".to_owned()),
                    data_state: closing_popover.then(|| "closed".to_owned()),
                    parent: within_canvas.then(|| CANVAS_REGION_KEY.to_owned()),
                });
            }
            if !canvas_focus_lost(&tree, active_key.as_deref(), Some(CANVAS_REGION_KEY)) {
                return;
            }
        }
        tx.focus(CANVAS_REGION_KEY, true);
    }

    /// Adds a new note centered in the current view and focuses its text input.
    pub fn add_note(&mut self, tx: Option<&mut Tx>) -> Option<String> {
        let id = self.place_centered_frame(DesignFrameKind::Note, "Note", None, 240.0, 160.0, None)?;
        self.auto_focus_note_id = Some(id.clone());
        if let Some(tx) = tx {
            tx.focus(format!("note-text-{id}"), true);
        }
        Some(id)
    }

    /// Adds an empty group titled `"Group"`.
    pub fn add_group(&mut self) -> Option<String> {
        self.place_centered_frame(DesignFrameKind::Group, "Group", None, 640.0, 400.0, None)
    }

    /// Triggers `designCanvas:pickFile` for `"file"` or `"image"`.
    pub fn pick_file(&mut self, kind: &str) {
        self.open_menu = None;
        self.toolbar.add_menu_open = false;
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().pick_file_dispatch(req_id, &self.chat_id, kind);
        match dispatch {
            IpcDispatch::Ready(reply) => self.apply_pick_file_reply(kind, reply),
            IpcDispatch::Pending => self.pending_pick_file = Some((req_id, kind.to_owned())),
        }
    }

    /// Delivers an asynchronous `designCanvas:pickFile` reply.
    pub fn deliver_pick_file_reply(&mut self, req_id: u64, reply: PickFileReply) {
        if let Some((_, kind)) = self.pending_pick_file.take_if(|(id, _)| *id == req_id) {
            self.apply_pick_file_reply(&kind, reply);
        }
    }

    fn apply_pick_file_reply(&mut self, kind: &str, reply: PickFileReply) {
        match reply {
            PickFileReply::Cancelled => {}
            PickFileReply::Error(msg) => {
                self.push_toast(ToastKind::Error, msg, None, None);
            }
            PickFileReply::Picked { path } => {
                let title = path.rsplit('/').next().unwrap_or(&path).to_owned();
                if kind == "file" {
                    self.place_centered_frame(
                        DesignFrameKind::File,
                        &title,
                        Some(&path),
                        640.0,
                        436.0,
                        Some(DESIGN_DEFAULT_WIDTH as u32),
                    );
                } else {
                    self.place_centered_frame(DesignFrameKind::Image, &title, Some(&path), 320.0, 240.0, None);
                }
            }
        }
    }

    fn place_centered_frame(
        &mut self,
        kind: DesignFrameKind,
        title: &str,
        path: Option<&str>,
        w: f64,
        h: f64,
        design_width: Option<u32>,
    ) -> Option<String> {
        let page = self.page_id();
        let zoom = if self.viewport.zoom == 0.0 { 1.0 } else { self.viewport.zoom };
        let view_box = DesignBox {
            x: -self.viewport.x / zoom,
            y: -self.viewport.y / zoom,
            w: self.view_size.0 / zoom,
            h: self.view_size.1 / zoom,
        };
        let id = self.new_id();
        let mut template = DesignFrame::new(id.clone(), kind, title, page);
        template.w = w;
        template.h = h;
        if kind == DesignFrameKind::Note {
            template.text = Some(String::new());
        }
        template.path = path.map(str::to_owned);
        template.design_width = design_width;

        let placed = Rc::new(Cell::new(false));
        let placed_c = Rc::clone(&placed);
        let id_c = id.clone();
        let mutate: CanvasMutation = Rc::new(move |latest: &DesignCanvas| {
            let input = PlaceFrameInput { frame: template.clone(), x: None, y: None };
            match place_frame(latest, input, view_box, || id_c.clone()) {
                PlaceFrameResult::Placed { doc, .. } => {
                    placed_c.set(true);
                    doc
                }
                PlaceFrameResult::Limit => latest.clone(),
            }
        });
        self.sync.change(mutate, true);
        if !placed.get() {
            self.push_toast(ToastKind::Error, "This canvas is full. Remove a frame to add another.", None, None);
            return None;
        }
        self.selection.clear();
        self.selection.insert(id.clone());
        self.sync_effects();
        Some(id)
    }

    /// Removes `ids` from the canvas (and their attached comments).
    pub fn remove_frames(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let changes: Vec<NodeChange> = ids.iter().map(|id| NodeChange::Remove { id: id.clone() }).collect();
        self.sync.change(Rc::new(move |doc| apply_node_changes(doc, &changes, None).into_owned()), true);
        for id in ids {
            self.selection.remove(id);
            if self.entered.as_deref() == Some(id.as_str()) {
                self.entered = None;
            }
            self.inspect.remove_frame(id);
        }
        self.sync_effects();
    }

    /// Applies spatial viewport pan/zoom from wheel input (`on_wheel`).
    pub fn handle_wheel(&mut self, ev: WheelEvent) -> bool {
        if self.presentation.is_some() || self.hidden {
            return false;
        }
        self.note_interaction();
        let prev = self.viewport;
        let zoom_prev = if prev.zoom > 0.0 { prev.zoom } else { 1.0 };
        if ev.mods.cmd || ev.mods.ctrl {
            let factor = (f64::from(ev.dy) * WHEEL_ZOOM_SENSITIVITY).exp();
            let next_zoom = (zoom_prev * factor).clamp(CANVAS_MIN_ZOOM, CANVAS_MAX_ZOOM);
            let px = f64::from(ev.x);
            let py = f64::from(ev.y);
            let world_x = (px - prev.x) / zoom_prev;
            let world_y = (py - prev.y) / zoom_prev;
            self.viewport =
                DesignViewport { x: px - world_x * next_zoom, y: py - world_y * next_zoom, zoom: next_zoom };
        } else {
            self.viewport =
                DesignViewport { x: prev.x + f64::from(ev.dx), y: prev.y + f64::from(ev.dy), zoom: zoom_prev };
        }
        let doc = self.shown_doc();
        self.view.moved(self.viewport, doc.as_ref(), self.sync.now_ms);
        self.sync_effects();
        true
    }

    /// Applies pinch-to-zoom (`on_magnify`) anchored around `(ev.x, ev.y)`.
    pub fn handle_magnify(&mut self, ev: MagnifyEvent) -> bool {
        if self.presentation.is_some() || self.hidden {
            return false;
        }
        self.note_interaction();
        let prev = self.viewport;
        let zoom_prev = if prev.zoom > 0.0 { prev.zoom } else { 1.0 };
        let next_zoom = (zoom_prev * (1.0 + f64::from(ev.delta))).clamp(CANVAS_MIN_ZOOM, CANVAS_MAX_ZOOM);
        let px = f64::from(ev.x);
        let py = f64::from(ev.y);
        let world_x = (px - prev.x) / zoom_prev;
        let world_y = (py - prev.y) / zoom_prev;
        self.viewport = DesignViewport { x: px - world_x * next_zoom, y: py - world_y * next_zoom, zoom: next_zoom };
        let doc = self.shown_doc();
        self.view.moved(self.viewport, doc.as_ref(), self.sync.now_ms);
        self.sync_effects();
        true
    }

    /// Active canvas tool (`Select` or `Hand`), owned canonically by `self.toolbar`.
    #[must_use]
    pub fn tool(&self) -> CanvasTool {
        self.toolbar.tool
    }

    /// Sets the active canvas tool (`Select` or `Hand`).
    pub fn set_tool(&mut self, tool: CanvasTool) {
        self.toolbar.tool = tool;
    }

    /// Pans the canvas viewport during a pointer drag in Hand mode.
    pub fn handle_canvas_pan_drag(&mut self, drag: &mut Drag) {
        if self.presentation.is_some() || self.hidden || self.toolbar.tool != CanvasTool::Hand {
            return;
        }
        self.note_interaction();
        match drag.phase {
            Phase::Down => {
                self.canvas_pan = Some(CanvasPanSession { start_vx: self.viewport.x, start_vy: self.viewport.y });
            }
            Phase::Move | Phase::Up => {
                if let Some(pan) = self.canvas_pan {
                    let zoom = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
                    self.viewport = DesignViewport {
                        x: pan.start_vx + f64::from(drag.dx),
                        y: pan.start_vy + f64::from(drag.dy),
                        zoom,
                    };
                    let doc = self.shown_doc();
                    self.view.moved(self.viewport, doc.as_ref(), self.sync.now_ms);
                    self.sync_effects();
                }
                if drag.phase == Phase::Up {
                    self.canvas_pan = None;
                }
            }
        }
    }

    /// Drags an unlocked frame node on the spatial canvas using `gesture_edit` + `apply_node_changes`.
    pub fn handle_frame_drag(&mut self, frame_id: &str, drag: &mut Drag) {
        if self.presentation.is_some() || self.hidden || self.commenting || self.toolbar.tool == CanvasTool::Hand {
            return;
        }
        self.note_interaction();
        let zoom = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
        match drag.phase {
            Phase::Down => {
                if let Some(doc) = self.shown_doc()
                    && let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id)
                {
                    if frame.locked == Some(true) {
                        return;
                    }
                    // A connector moves from where its line is drawn, not its saved corner.
                    let (start_x, start_y) = self
                        .shown_nodes()
                        .iter()
                        .find(|node| node.id == frame_id)
                        .map_or((frame.x, frame.y), |node| (node.position.x, node.position.y));
                    self.selection.clear();
                    self.selection.insert(frame_id.to_owned());
                    self.frame_drag =
                        Some(FrameDragSession { frame_id: frame_id.to_owned(), start_x, start_y, moved: false });
                    self.sync_effects();
                }
            }
            Phase::Move => {
                let Some(session) = self.frame_drag.as_mut() else {
                    return;
                };
                if session.frame_id != frame_id {
                    return;
                }
                let next_x = session.start_x + f64::from(drag.dx) / zoom;
                let next_y = session.start_y + f64::from(drag.dy) / zoom;
                session.moved = true;
                let edits = vec![NodeChange::Position {
                    id: frame_id.to_owned(),
                    position: Some(DesignPoint { x: next_x, y: next_y }),
                    dragging: Some(true),
                }];
                self.apply_gesture_changes(&edits, None);
            }
            Phase::Up => {
                let Some(session) = self.frame_drag.take() else {
                    return;
                };
                if !session.moved {
                    return;
                }
                let next_x = session.start_x + f64::from(drag.dx) / zoom;
                let next_y = session.start_y + f64::from(drag.dy) / zoom;
                let edits = vec![NodeChange::Position {
                    id: session.frame_id,
                    position: Some(DesignPoint { x: next_x, y: next_y }),
                    dragging: Some(false),
                }];
                self.apply_gesture_changes(&edits, None);
                self.regroup_dropped(frame_id);
            }
        }
    }

    /// Drags a resize handle on a frame using `start_resize` + `apply_resize_drag`.
    pub fn handle_resize_handle_drag(&mut self, frame_id: &str, mode: AppResizeMode, drag: &mut Drag) {
        if self.presentation.is_some() || self.hidden {
            return;
        }
        self.note_interaction();
        let zoom = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
        match drag.phase {
            Phase::Down => {
                if let Some(doc) = self.shown_doc()
                    && let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id)
                {
                    if frame.locked == Some(true) {
                        return;
                    }
                    self.start_resize(frame_id, mode);
                    self.resize_drag = Some(FrameResizeDragSession {
                        frame_id: frame_id.to_owned(),
                        mode,
                        start_w: frame.w,
                        start_h: frame.h,
                    });
                }
            }
            Phase::Move => {
                let Some(session) = self.resize_drag.clone() else {
                    return;
                };
                if session.frame_id != frame_id {
                    return;
                }
                let (w, h) = compute_resized_box(&session, drag.dx, drag.dy, zoom);
                self.apply_resize_drag(frame_id, w, h, true);
            }
            Phase::Up => {
                let Some(session) = self.resize_drag.take() else {
                    self.end_resize_pointer_up();
                    return;
                };
                let (w, h) = compute_resized_box(&session, drag.dx, drag.dy, zoom);
                self.apply_resize_drag(&session.frame_id, w, h, false);
            }
        }
    }

    fn apply_gesture_changes(&mut self, edits: &[NodeChange], modes: Option<HashMap<String, AppResizeMode>>) {
        let mut gesture = self.gesture;
        let edits_owned = edits.to_vec();
        let modes_for_plan = modes.clone();
        let (record, should_set_gesture_after) = {
            let plan = gesture_edit(&mut gesture, &edits_owned, |doc| {
                apply_node_changes(doc, &edits_owned, modes_for_plan.as_ref()).into_owned()
            });
            let rec = plan.record;
            let mut mutate_fn = plan.mutate;
            let changed = self.shown_doc().is_some_and(|d| mutate_fn(&d) != d);
            (rec, changed)
        };
        let edits_c = edits.to_vec();
        self.sync.change(Rc::new(move |doc| apply_node_changes(doc, &edits_c, modes.as_ref()).into_owned()), record);
        // Mirror `gesture_edit` state transition across frames.
        let has_true = edits.iter().any(|e| {
            matches!(
                e,
                NodeChange::Position { dragging: Some(true), .. } | NodeChange::Dimensions { resizing: Some(true), .. }
            )
        });
        let has_false = edits.iter().any(|e| {
            matches!(
                e,
                NodeChange::Position { dragging: Some(false), .. }
                    | NodeChange::Dimensions { resizing: Some(false), .. }
            )
        });
        if has_true && should_set_gesture_after {
            self.gesture = true;
        } else if has_false {
            self.gesture = false;
        } else {
            self.gesture = gesture;
        }
        self.sync_effects();
    }

    /// Zooms in one step around the viewport centre.
    pub fn zoom_in(&mut self) {
        self.zoom_by_factor(ZOOM_STEP_FACTOR);
    }

    /// Zooms out one step around the viewport centre.
    pub fn zoom_out(&mut self) {
        self.zoom_by_factor(1.0 / ZOOM_STEP_FACTOR);
    }

    /// Resets zoom to 100% around the viewport centre.
    pub fn zoom_reset(&mut self) {
        let cur = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
        self.zoom_by_factor(1.0 / cur);
    }

    fn zoom_by_factor(&mut self, factor: f64) {
        self.note_interaction();
        let prev = self.viewport;
        let zoom_prev = if prev.zoom > 0.0 { prev.zoom } else { 1.0 };
        let next_zoom = (zoom_prev * factor).clamp(CANVAS_MIN_ZOOM, CANVAS_MAX_ZOOM);
        let cx = self.view_size.0 / 2.0;
        let cy = self.view_size.1 / 2.0;
        let world_x = (cx - prev.x) / zoom_prev;
        let world_y = (cy - prev.y) / zoom_prev;
        self.viewport = DesignViewport { x: cx - world_x * next_zoom, y: cy - world_y * next_zoom, zoom: next_zoom };
        let doc = self.shown_doc();
        self.view.moved(self.viewport, doc.as_ref(), self.sync.now_ms);
        self.sync_effects();
    }

    /// Fits all visible frames (or `ids` when non-empty) inside the current viewport.
    pub fn fit_view(&mut self, ids: Option<&[String]>) {
        self.fit_view_up_to(ids, CANVAS_MAX_ZOOM);
    }

    fn fit_view_up_to(&mut self, ids: Option<&[String]>, max_zoom: f64) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let page = self.page_id();
        let frames: Vec<&DesignFrame> = frames_on_page(&doc, &page)
            .into_iter()
            .filter(|f| f.hidden != Some(true))
            .filter(|f| ids.is_none_or(|wanted| wanted.is_empty() || wanted.iter().any(|w| w == &f.id)))
            .collect();
        if frames.is_empty() {
            return;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for f in &frames {
            min_x = min_x.min(f.x);
            min_y = min_y.min(f.y);
            max_x = max_x.max(f.x + f.w);
            max_y = max_y.max(f.y + f.h);
        }
        let bw = (max_x - min_x).max(1.0);
        let bh = (max_y - min_y).max(1.0);
        let pad = 64.0;
        let avail_w = (self.view_size.0 - pad * 2.0).max(1.0);
        let avail_h = (self.view_size.1 - pad * 2.0).max(1.0);
        let zoom = (avail_w / bw).min(avail_h / bh).clamp(CANVAS_MIN_ZOOM, max_zoom);
        let vx = (self.view_size.0 - bw * zoom) / 2.0 - min_x * zoom;
        let vy = (self.view_size.1 - bh * zoom) / 2.0 - min_y * zoom;
        self.viewport = DesignViewport { x: vx, y: vy, zoom };
        self.fitted_ids = frames.iter().map(|f| f.id.clone()).collect();
        self.view.moved(self.viewport, Some(&doc), self.sync.now_ms);
        self.sync_effects();
    }

    /// Handles page picker actions (`show`, `add`, `rename`, `duplicate`, `move`, `delete`).
    pub fn show_page(&mut self, page_id: &str) {
        self.open_menu = None;
        let doc = self.shown_doc();
        self.view.show_page(page_id, doc.as_ref(), self.sync.now_ms);
        self.on_page_changed();
        self.viewport = self.view.viewport(doc.as_ref());
        self.sync_effects();
    }

    /// Adds a new empty page and switches to it.
    pub fn add_new_page(&mut self) {
        self.open_menu = None;
        let id = self.new_id();
        let after = self.page_id();
        let added = Rc::new(Cell::new(false));
        let added_c = Rc::clone(&added);
        let id_c = id.clone();
        self.sync.change(
            Rc::new(move |doc| {
                let next = add_page(doc, &id_c, None, Some(&after));
                if next != *doc {
                    added_c.set(true);
                }
                next
            }),
            true,
        );
        if added.get() {
            let doc = self.shown_doc();
            self.view.show_page(&id, doc.as_ref(), self.sync.now_ms);
            self.on_page_changed();
        }
        self.sync_effects();
    }

    /// Opens the Rename page dialog seeded with the current page's name.
    pub fn open_rename_page(&mut self, tx: Option<&mut Tx>) {
        self.open_menu = None;
        self.rename_page_open = true;
        self.rename_page_edit = TextEdit::new(self.page_name());
        if let Some(tx) = tx {
            tx.focus("rename-page-input", true);
        }
    }

    /// Commits the Rename page dialog.
    pub fn commit_rename_page(&mut self) {
        if !self.rename_page_open {
            return;
        }
        let page_id = self.page_id();
        let new_name = self.rename_page_edit.text.clone();
        self.rename_page_open = false;
        self.sync.change(Rc::new(move |doc| rename_page(doc, &page_id, &new_name)), true);
        self.sync_effects();
    }

    /// Duplicates the current page using the injected id generator.
    pub fn duplicate_current_page(&mut self) {
        self.open_menu = None;
        let id = self.page_id();
        let copy_id = self.new_id();
        let id_gen = Rc::clone(&self.id_gen);
        let copy_id_c = copy_id.clone();
        let made = Rc::new(Cell::new(false));
        let made_c = Rc::clone(&made);
        self.sync.change(
            Rc::new(move |doc| {
                let next = duplicate_page(doc, &id, &copy_id_c, || (id_gen.borrow_mut())());
                made_c.set(next != *doc);
                next
            }),
            true,
        );
        if !made.get() {
            self.push_toast(ToastKind::Error, "This canvas is full. Remove some frames to copy this page.", None, None);
        } else {
            let doc = self.shown_doc();
            self.view.show_page(&copy_id, doc.as_ref(), self.sync.now_ms);
            self.on_page_changed();
        }
        self.sync_effects();
    }

    /// Moves the current page up (`-1`) or down (`1`).
    pub fn move_current_page(&mut self, step: i32) {
        self.open_menu = None;
        let id = self.page_id();
        self.sync.change(Rc::new(move |doc| move_page(doc, &id, step)), true);
        self.sync_effects();
    }

    /// Deletes the current page and shows an Undo toast.
    pub fn delete_current_page(&mut self) {
        self.open_menu = None;
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let pid = self.page_id();
        let at = doc.pages.iter().position(|p| p.id == pid).unwrap_or(0);
        let name = doc.pages.get(at).map_or_else(|| "Page".into(), |p| p.name.clone());
        let neighbour = if at > 0 {
            doc.pages.get(at - 1).map(|p| p.id.clone())
        } else {
            doc.pages.get(at + 1).map(|p| p.id.clone())
        };
        let pid_c = pid.clone();
        self.sync.change(Rc::new(move |d| delete_page(d, &pid_c)), true);
        if let Some(nb) = neighbour {
            let doc2 = self.shown_doc();
            self.view.show_page(&nb, doc2.as_ref(), self.sync.now_ms);
            self.on_page_changed();
        }
        self.push_toast(
            ToastKind::Normal,
            format!("Deleted \"{name}\""),
            None,
            Some(("Undo".into(), AppToastAction::Custom(format!("undo-delete-page:{pid}")))),
        );
        self.sync_effects();
    }

    /// Formats a page picker radio row label (marks this chat's claim & counts other chats without naming them).
    pub fn page_picker_row_label(&self, doc: &DesignCanvas, page_id: &str, name: &str) -> String {
        let chats = chats_on_page(doc, page_id, None);
        let has_mine = chats.iter().any(|c| c == &self.chat_id);
        let others = chats.iter().filter(|c| c.as_str() != self.chat_id.as_str()).count();
        if has_mine {
            if others == 0 { format!("{name}, This chat") } else { format!("{name}, This chat · {others} more") }
        } else if others == 1 {
            format!("{name}, 1 chat")
        } else if others > 1 {
            format!("{name}, {others} chats")
        } else {
            name.to_owned()
        }
    }

    /// Starts inline rename of `frame_id`.
    pub fn start_rename_frame(&mut self, frame_id: &str, tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
            return;
        };
        self.renaming_frame = Some(frame_id.to_owned());
        self.rename_frame_edit = TextEdit::new(&frame.title);
        if let Some(tx) = tx {
            tx.focus("rename-frame-input", true);
        }
    }

    /// Commits inline frame rename in one undo step.
    pub fn commit_rename_frame(&mut self) {
        let Some(fid) = self.renaming_frame.take() else {
            return;
        };
        let next_title = self.rename_frame_edit.text.trim().to_owned();
        if !next_title.is_empty() {
            self.sync.change(
                Rc::new(move |doc| {
                    let mut next = doc.clone();
                    for f in &mut next.frames {
                        if f.id == fid {
                            f.title = next_title.clone();
                        }
                    }
                    next
                }),
                true,
            );
        }
        self.sync_effects();
    }

    /// Cancels inline frame rename without modifying the frame.
    pub fn cancel_rename_frame(&mut self) {
        self.renaming_frame = None;
    }

    /// Reloads watched file paths (`designCanvas:filesChanged`), optionally keeping `keep_frame_id` on its version.
    pub fn on_files_changed(&mut self, chat_id: &str, paths: &[String], keep_frame_id: Option<&str>) {
        if chat_id != self.chat_id || paths.is_empty() {
            return;
        }
        if let Some(keep) = keep_frame_id {
            self.stores.snapshots.borrow_mut().forget(keep);
        }
        for path in paths {
            let before = self.file_versions.get(path).copied().unwrap_or(0);
            self.file_versions.insert(path.clone(), before + 1);
            let prev_kept =
                keep_frame_id.and_then(|k| self.kept_frame_versions.get(k)).filter(|(p, _)| p == path).map(|(_, v)| *v);
            self.kept_frame_versions.retain(|_, (p, _)| p != path);
            if let Some(keep) = keep_frame_id {
                self.kept_frame_versions.insert(keep.to_owned(), (path.clone(), prev_kept.unwrap_or(before)));
            }
        }
        self.sync_effects();
    }

    /// Handles an in-place text edit finishing on a live file frame (`aiden-design:edit-end`).
    pub fn on_page_text_edit_end(&mut self, frame_id: &str) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(path) = doc.frames.iter().find(|f| f.id == frame_id).and_then(|f| f.path.clone()) else {
            return;
        };
        self.on_files_changed(&self.chat_id.clone(), &[path], Some(frame_id));
    }

    /// Handles `designCanvas:snapshot` request from main.
    pub fn on_snapshot_request(&mut self, request_id: &str, chat_id: &str) {
        if chat_id != self.chat_id {
            return;
        }
        if self.hidden || !self.mounted || self.view_size.0 < 1.0 || self.view_size.1 < 1.0 {
            self.ipc.borrow_mut().answer_snapshot(request_id, None);
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().capture_rect(req_id, 0.0, 0.0, self.view_size.0, self.view_size.1);
        match dispatch {
            IpcDispatch::Ready(shot) => {
                self.ipc.borrow_mut().answer_snapshot(request_id, shot);
            }
            IpcDispatch::Pending => {
                self.pending_whole_snapshots.push(PendingWholeSnapshot {
                    req_id,
                    request_id: request_id.to_owned(),
                    epoch: self.visible_epoch,
                });
            }
        }
    }

    /// Delivers an asynchronous capture result for `req_id` (whole-canvas snapshots, composed node captures, or inspect element crops).
    pub fn deliver_capture_reply(&mut self, req_id: u64, data_url: Option<String>) {
        if let Some(pos) = self.pending_whole_snapshots.iter().position(|p| p.req_id == req_id) {
            let pending = self.pending_whole_snapshots.remove(pos);
            let still_visible = self.mounted && !self.hidden && self.visible_epoch == pending.epoch;
            self.ipc.borrow_mut().answer_snapshot(&pending.request_id, if still_visible { data_url } else { None });
            return;
        }
        if let Some(pos) = self.pending_node_captures.iter().position(|p| p.req_id == req_id) {
            let cap = self.pending_node_captures.remove(pos);
            self.complete_node_capture(cap.kind, &cap.frame_id, cap.pending, data_url);
            return;
        }
        if self.deliver_tweak_picture(req_id, data_url.as_deref()) {
            return;
        }
        if self.finish_comment_crop(req_id, data_url.as_deref()) {
            return;
        }
        if let Some((call_id, _)) = self.pending_inspect_captures.remove(&req_id) {
            self.inspect.resolve_capture(call_id, data_url.as_deref());
            self.drain_inspect_effects(None);
        }
    }

    /// Delivers `data_url` to every currently pending whole-canvas capture.
    pub fn deliver_all_pending_captures(&mut self, data_url: Option<String>) {
        let pending = std::mem::take(&mut self.pending_whole_snapshots);
        for item in pending {
            let still_visible = self.mounted && !self.hidden && self.visible_epoch == item.epoch;
            self.ipc
                .borrow_mut()
                .answer_snapshot(&item.request_id, if still_visible { data_url.clone() } else { None });
        }
    }

    /// Returns the queued comment tray snapshot for `chat_id`, or `None` when empty.
    pub fn comment_tray(&self) -> Option<CommentTraySnapshot> {
        let doc = self.shown_doc()?;
        let queued = queued_comments(&doc, &self.chat_id);
        if queued.is_empty() {
            return None;
        }
        let comments: Vec<TrayCommentItem> = queued
            .iter()
            .map(|c| TrayCommentItem { id: c.id.clone(), label: comment_label(&doc, c), note: c.note.clone() })
            .collect();
        let block = design_comments_block(&doc, &queued, &HashMap::new());
        Some(CommentTraySnapshot { comments, block })
    }

    /// Marks queued comments as sent using a real ISO-8601 timestamp and flushes immediately;
    /// rolls back & returns `None` if save fails.
    pub fn mark_tray_comments_sent(&mut self, ids: &[String]) -> Option<CommentSendUndoToken> {
        let (token, flush_id) = self.begin_tray_comments_sent(ids);
        self.settle_tray_comments_sent(token, self.sync.flush_result(flush_id) == Some(true))
    }

    /// Marks queued comments as sent and starts saving them: what takes it back, and the save to
    /// wait for before [`Self::settle_tray_comments_sent`].
    pub fn begin_tray_comments_sent(&mut self, ids: &[String]) -> (CommentSendUndoToken, u64) {
        self.note_comments_sent(ids);
        let sent_at = self.next_sent_iso();
        let token = CommentSendUndoToken { ids: ids.to_vec(), sent_at };
        let (marked, chat_id) = (token.clone(), self.chat_id.clone());
        self.sync.change(
            Rc::new(move |doc| {
                let refs: Vec<&str> = marked.ids.iter().map(String::as_str).collect();
                mark_comments_sent(doc, &refs, &marked.sent_at, &chat_id)
            }),
            false,
        );
        let flush_id = self.sync.flush();
        self.sync_effects();
        (token, flush_id)
    }

    /// The save of a sent batch settled. One that failed would leave Aiden reading drafts, so the
    /// comments go back to the tray and nothing is sent.
    pub fn settle_tray_comments_sent(
        &mut self,
        token: CommentSendUndoToken,
        saved: bool,
    ) -> Option<CommentSendUndoToken> {
        if saved {
            return Some(token);
        }
        self.unmark_tray_comments_sent(&token);
        self.sync_effects();
        None
    }

    fn unmark_tray_comments_sent(&mut self, token: &CommentSendUndoToken) {
        self.forget_comments_sent(&token.ids);
        let CommentSendUndoToken { ids, sent_at } = token.clone();
        self.sync.change(
            Rc::new(move |doc| {
                let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                unmark_comments_sent(doc, &refs, &sent_at)
            }),
            false,
        );
    }

    /// Reverts a previously marked-sent batch when the chat send failed and handles the flush outcome (C-9).
    pub fn undo_tray_comments_sent(&mut self, token: &CommentSendUndoToken) -> bool {
        self.unmark_tray_comments_sent(token);
        let fid = self.sync.flush();
        let saved = self.sync.flush_result(fid) == Some(true);
        self.sync_effects();
        saved
    }

    /// Retries a failed canvas save from the persistent save-error banner ("Try again", C-9).
    pub fn retry_save(&mut self) -> bool {
        let fid = self.sync.flush();
        let saved = self.sync.flush_result(fid) == Some(true);
        self.sync_effects();
        saved
    }

    /// Changes an app/component frame's viewport preset, keeping scale and refitting its group.
    pub fn set_app_device(&mut self, frame_id: &str, device: AppDevice) {
        let preset = device.preset();
        self.set_app_viewport(frame_id, AppViewport { width: preset.width, height: preset.height });
    }

    /// Changes an app/component frame's viewport to `vp`, keeping scale and refitting its group.
    pub fn set_app_viewport(&mut self, frame_id: &str, vp: AppViewport) {
        self.open_menu = None;
        let fid = frame_id.to_owned();
        self.sync.change(
            Rc::new(move |doc| {
                let Some(frame) = doc
                    .frames
                    .iter()
                    .find(|f| f.id == fid && matches!(f.kind, DesignFrameKind::App | DesignFrameKind::Component))
                else {
                    return doc.clone();
                };
                if frame.locked == Some(true) {
                    return doc.clone();
                }
                let updated = with_app_viewport(frame.scale, vp, DesignCanvasLimits::MAX_SIZE as i64);
                let gid = frame.group_id.clone();
                let mut next = doc.clone();
                for entry in &mut next.frames {
                    if entry.id == fid {
                        entry.viewport = Some(updated.viewport);
                        entry.scale = Some(updated.scale);
                        entry.w = updated.w as f64;
                        entry.h = updated.h as f64;
                    }
                }
                let synced = sync_connectors(&next);
                refit_groups(&synced, [gid.as_deref()])
            }),
            true,
        );
        self.sync_effects();
    }

    /// Updates a frame's color scheme (`light` / `dark` / inherit) as an undoable edit.
    pub fn set_frame_color_scheme(&mut self, frame_id: &str, scheme: Option<DesignColorScheme>) {
        let fid = frame_id.to_owned();
        self.sync.change(
            Rc::new(move |doc| {
                let mut next = doc.clone();
                for entry in &mut next.frames {
                    if entry.id == fid {
                        entry.color_scheme = scheme;
                    }
                }
                next
            }),
            true,
        );
        self.sync_effects();
    }

    /// Duplicates specific frame ids on the canvas.
    pub fn duplicate_frames_by_id(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let ids_owned = ids.to_vec();
        let id_gen = Rc::clone(&self.id_gen);
        self.sync.change(
            Rc::new(move |current| {
                let refs: Vec<&str> = ids_owned.iter().map(String::as_str).collect();
                duplicate_frames(current, &refs, || (id_gen.borrow_mut())()).doc.into_owned()
            }),
            true,
        );
        self.sync_effects();
    }

    /// Starts a resize control press (`mousedown` on edge or corner handle).
    pub fn start_resize(&mut self, frame_id: &str, mode: AppResizeMode) {
        self.resize_modes.insert(frame_id.to_owned(), mode);
        self.resize_generation += 1;
        self.resize_dragged = false;
        self.pending_resize_clear = None;
        self.active_resize = Some(ActiveResizeState { frame_id: frame_id.to_owned(), side: mode });
        if self.entered.as_deref() == Some(frame_id) {
            self.entered = None;
        }
    }

    /// Pointer release on window: schedules next-task clear of resize modes (unless a real drag already started).
    pub fn end_resize_pointer_up(&mut self) {
        if self.resize_modes.is_empty() || self.resize_dragged {
            return;
        }
        self.pending_resize_clear = Some(self.resize_generation);
    }

    /// Applies an interactive resize drag (`mousemove` + `mouseup` -> `resizing: true` then `resizing: false`).
    pub fn apply_resize_drag(&mut self, frame_id: &str, width: f64, height: f64, resizing: bool) {
        if resizing {
            self.resize_dragged = true;
            self.pending_resize_clear = None;
        }
        let modes = (!self.resize_modes.is_empty()).then(|| self.resize_modes.clone());
        let edits = vec![NodeChange::Dimensions {
            id: frame_id.to_owned(),
            dimensions: Some((width, height)),
            resizing: Some(resizing),
            set_attributes: true,
        }];
        self.apply_gesture_changes(&edits, modes);
        if !resizing && self.resize_modes.remove(frame_id).is_some() {
            if self.active_resize.as_ref().is_some_and(|r| r.frame_id == frame_id) {
                self.active_resize = None;
            }
            self.resize_dragged = false;
            self.pending_resize_clear = None;
        }
        self.sync_effects();
    }

    /// Returns whether any composed frame menu, Trash popover, or Adopt alertdialog is open.
    #[must_use]
    pub fn has_open_frame_overlay(&self) -> bool {
        self.open_menu.is_some()
            || self.toolbar.add_menu_open
            || self.toolbar.menus.any_open()
            || self.text.menus.any_open()
            || self.active_device_menu.menu.open
            || self.active_device_menu.custom.is_some()
            || self.active_more_menu.menu.open
            || self.active_more_menu.layer.is_some()
            || self.app_adopt.state().is_some()
    }

    /// Returns the `AppDeviceMenuState` to render for `frame_id` (shared active state if active,
    /// otherwise an idle closed state so only one frame shows its popup).
    #[must_use]
    pub fn device_menu_state_for(&self, frame_id: &str) -> &AppDeviceMenuState {
        if self.active_device_menu_frame.as_deref() == Some(frame_id) {
            &self.active_device_menu
        } else {
            &self.closed_device_menu
        }
    }

    /// Returns the `AppMoreMenuState` to render for `frame_id` (shared active state if active or
    /// owning the Adopt popover, otherwise an idle closed state).
    #[must_use]
    pub fn more_menu_state_for(&self, frame_id: &str) -> &AppMoreMenuState {
        let owns_adopt = self.app_adopt.state().is_some_and(|st| st.frame_id == frame_id);
        if owns_adopt || self.active_more_menu_frame.as_deref() == Some(frame_id) {
            &self.active_more_menu
        } else {
            &self.closed_more_menu
        }
    }

    /// Prepares `active_device_menu_frame` when pointer hover or keyboard focus enters `frame_id`'s
    /// device menu trigger, without disturbing an already-open device menu on another frame.
    pub fn prepare_device_menu_frame(&mut self, frame_id: &str, force_switch: bool) {
        let is_open = self.active_device_menu.menu.open || self.active_device_menu.custom.is_some();
        if !is_open || (force_switch && self.active_device_menu_frame.as_deref() != Some(frame_id)) {
            if is_open {
                self.active_device_menu.set_menu_open(false, false);
                self.active_device_menu.custom = None;
            }
            self.active_device_menu_frame = Some(frame_id.to_owned());
        }
    }

    /// Prepares `active_more_menu_frame` when pointer hover or keyboard focus enters `frame_id`'s
    /// More/Adopt header controls, without disturbing an already-open More/Adopt/Trash overlay.
    pub fn prepare_more_menu_frame(&mut self, frame_id: &str, force_switch: bool) {
        let is_open = self.active_more_menu.menu.open
            || self.active_more_menu.layer.is_some()
            || self.app_adopt.state().is_some();
        if !is_open || (force_switch && self.active_more_menu_frame.as_deref() != Some(frame_id)) {
            if is_open {
                self.active_more_menu.menu.set_open(&mut self.active_more_menu.layers, false, false);
                self.active_more_menu.close_sub();
                self.active_more_menu.layer = None;
                self.app_adopt.close_adopt();
            }
            self.active_more_menu_frame = Some(frame_id.to_owned());
        }
    }

    /// Handles a viewport selection from composed `app_actions::app_frame_menus::app_device_menu`.
    pub fn handle_app_device_viewport(&mut self, viewport: AppViewport, _tx: &mut Tx) {
        if let Some(fid) = self.active_device_menu_frame.clone() {
            self.set_app_viewport(&fid, viewport);
        }
    }

    /// Handles an action emitted by composed `app_actions::app_frame_menus::app_more_menu`.
    pub fn handle_app_more_action(&mut self, action: AppMoreAction, tx: &mut Tx) -> AppMoreActionOutcome {
        let frame_id = match &action {
            AppMoreAction::AdoptLocked { frame_id } => Some(frame_id.clone()),
            _ => self.active_more_menu_frame.clone().or_else(|| self.app_adopt.state().map(|st| st.frame_id.clone())),
        };
        let Some(fid) = frame_id else {
            return AppMoreActionOutcome::default();
        };
        match action {
            AppMoreAction::ToggleDark => {
                let next = self
                    .shown_doc()
                    .and_then(|d| d.frames.into_iter().find(|f| f.id == fid))
                    .map(|f| {
                        if f.color_scheme == Some(DesignColorScheme::Dark) {
                            None
                        } else {
                            Some(DesignColorScheme::Dark)
                        }
                    })
                    .unwrap_or(None);
                self.set_frame_color_scheme(&fid, next);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::Download { format } => {
                let fmt = match format.as_str() {
                    "pdf" => DesignExportFormat::Pdf,
                    "source" | "html" => DesignExportFormat::Source,
                    _ => DesignExportFormat::Png,
                };
                self.download_frame(&fid, fmt);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::AddView(size) => {
                self.add_app_view(&fid, size);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::Duplicate => {
                self.duplicate_app_page(&fid);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::Trash => {
                self.trash_app_page(&fid, Some(tx));
                AppMoreActionOutcome::default()
            }
            AppMoreAction::Remove => {
                self.remove_frames(std::slice::from_ref(&fid));
                AppMoreActionOutcome::default()
            }
            AppMoreAction::CheckConsistency => {
                self.check_consistency(Some(vec![fid]));
                AppMoreActionOutcome::default()
            }
            AppMoreAction::Explore => {
                self.explore_directions(&fid, Some(tx));
                AppMoreActionOutcome { opened: false, to_composer: true }
            }
            AppMoreAction::ToggleReady => {
                self.toggle_ready_for_dev(&fid);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::ReconfirmReady => {
                self.reconfirm_ready_for_dev(&fid);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::HandoffPr => {
                let to_composer = self.handoff_pr(&fid, Some(tx));
                AppMoreActionOutcome { opened: false, to_composer }
            }
            AppMoreAction::AdoptLocked { frame_id } => {
                toast_adopt_locked(&mut self.toasts, &frame_id, self.sync.now_ms as f64);
                AppMoreActionOutcome::default()
            }
            AppMoreAction::OpenAdopt { opener } => {
                let opened = self.open_adopt_for_frame(&fid, opener, Some(tx));
                AppMoreActionOutcome { opened, to_composer: false }
            }
            AppMoreAction::ConfirmAdopt => {
                self.confirm_adopt(Some(tx));
                AppMoreActionOutcome::default()
            }
            AppMoreAction::AskAidenToAdopt => {
                let to_composer = self.ask_aiden_to_adopt(Some(tx));
                AppMoreActionOutcome { opened: false, to_composer }
            }
            AppMoreAction::CloseAdopt => {
                self.close_adopt_dialog(Some(tx));
                AppMoreActionOutcome::default()
            }
        }
    }

    /// Downloads `frame_id` as `format` (`designCanvas:export`). The host exports what is saved, so
    /// a frame added or changed a moment ago is saved first.
    pub fn download_frame(&mut self, frame_id: &str, format: DesignExportFormat) {
        self.open_menu = None;
        let (chat_id, frame_id) = (self.chat_id.clone(), frame_id.to_owned());
        self.run_after_flush(FlushWork::Download { chat_id, frame_id, format }, None);
    }

    fn send_download(&mut self, saved: bool, chat_id: &str, frame_id: &str, format: DesignExportFormat) {
        if saved {
            self.ipc.borrow_mut().download(chat_id, frame_id, format);
        } else {
            self.push_toast(ToastKind::Error, design_export_error("unsaved", false), None, None);
        }
    }

    /// Says how a download ended (`error` is the host's reason, `None` once the file is saved).
    pub fn finish_download(&mut self, frame_id: &str, format: DesignExportFormat, error: Option<&str>) {
        let Some(error) = error else {
            let title = match format {
                DesignExportFormat::Png => "Saved the PNG.",
                DesignExportFormat::Pdf => "Saved the PDF.",
                DesignExportFormat::Source => "Saved the original file.",
            };
            self.push_toast(ToastKind::Success, title, None, None);
            return;
        };
        let component = self
            .shown_doc()
            .is_some_and(|doc| doc.frames.iter().any(|f| f.id == frame_id && f.kind == DesignFrameKind::Component));
        self.push_toast(ToastKind::Error, design_export_error(error, component), None, None);
    }

    /// Computes the canonical [`ReadyForDevStatus`] for `frame` using live feedback and open comments.
    #[must_use]
    pub fn ready_status_for(&self, frame: &DesignFrame) -> ReadyForDevStatus {
        let fb = self.stores.feedback.borrow().frame_feedback(&frame.id);
        let app_saved = self.app_nodes.get(&frame.id).and_then(|a| a.app_saved_at_ms);
        let last_saved_at_ms = latest_save_epoch_ms(fb.last_changed_epoch_ms.map(|ms| ms as f64), app_saved);
        let open_comments = self
            .shown_doc()
            .map(|doc| {
                doc.comments
                    .iter()
                    .filter(|c| {
                        c.frame_id.as_deref() == Some(frame.id.as_str()) && c.state != DesignCommentState::Resolved
                    })
                    .count()
            })
            .unwrap_or(0);
        ready_for_dev_status(frame, ReadyForDevContext { last_saved_at_ms, open_comments })
    }

    /// Toggles `ready_for_dev` on `frame_id` (clears when already set, stamps fresh when unset).
    pub fn toggle_ready_for_dev(&mut self, frame_id: &str) {
        let fid = frame_id.to_owned();
        let now_iso = self.now_iso();
        self.sync.change(
            Rc::new(move |doc| {
                let mut next = doc.clone();
                for entry in &mut next.frames {
                    if entry.id == fid && can_mark_ready_for_dev(entry.kind) {
                        if entry.ready_for_dev.is_some() {
                            entry.ready_for_dev = None;
                        } else {
                            entry.ready_for_dev =
                                Some(create_ready_for_dev(entry, DesignAuthor::Person, now_iso.clone()));
                        }
                    }
                }
                next
            }),
            true,
        );
        self.sync_effects();
    }

    /// Re-confirms a stale `ready_for_dev` stamp on `frame_id` with a fresh timestamp and fingerprint.
    pub fn reconfirm_ready_for_dev(&mut self, frame_id: &str) {
        let fid = frame_id.to_owned();
        let now_iso = self.now_iso();
        self.sync.change(
            Rc::new(move |doc| {
                let mut next = doc.clone();
                for entry in &mut next.frames {
                    if entry.id == fid && can_mark_ready_for_dev(entry.kind) {
                        entry.ready_for_dev = Some(create_ready_for_dev(entry, DesignAuthor::Person, now_iso.clone()));
                    }
                }
                next
            }),
            true,
        );
        self.sync_effects();
    }

    /// Adds or refreshes an "Implement & open PR" handoff chip for `frame_id` into the shared
    /// [`ElementChipStore`], focuses the composer when added, and never auto-sends.
    pub fn handoff_pr(&mut self, frame_id: &str, tx: Option<&mut Tx>) -> bool {
        let Some(doc) = self.shown_doc() else {
            return false;
        };
        let fb = self.stores.feedback.borrow().frame_feedback(frame_id);
        let app_saved = self.app_nodes.get(frame_id).and_then(|a| a.app_saved_at_ms);
        let last_saved_at_ms = latest_save_epoch_ms(fb.last_changed_epoch_ms.map(|ms| ms as f64), app_saved);
        let mut announcements = Vec::new();
        let mut info_toasts = Vec::new();
        let outcome = add_handoff_chip(
            &self.stores.chips,
            &self.chat_id,
            &self.workspace_id,
            &doc,
            frame_id,
            last_saved_at_ms,
            &mut |msg| announcements.push(msg.to_owned()),
            &mut |msg| info_toasts.push(msg.to_owned()),
        );
        for msg in announcements {
            self.announce(msg);
        }
        for msg in info_toasts {
            self.push_toast(ToastKind::Info, msg, None, None);
        }
        let moved = matches!(outcome, HandoffChipOutcome::Added | HandoffChipOutcome::Replaced);
        if moved && let Some(tx) = tx {
            tx.focus("composer-input", true);
        }
        moved
    }

    /// Dispatches a Tweaks action control (`on_action`): sends `tweak-action` to the frame's live
    /// bridge probe and/or host IPC, returning `true` ONLY when actually handled.
    pub fn run_tweak_action(&mut self, frame_id: &str, action_id: &str) -> bool {
        let exists = self.shown_doc().is_some_and(|d| d.frames.iter().any(|f| f.id == frame_id));
        if !exists {
            return false;
        }
        let mut handled = false;
        // CS-3: clone `post` and release the probe registry borrow before invoking it.
        let post = self.stores.probes.borrow().frame_probe(frame_id).map(|p| Rc::clone(&p.post));
        if let Some(post) = post {
            post(FrameCommand::Design(DesignBridgeCommand::TweakAction { id: action_id.to_owned() }));
            handled = true;
        }
        if self.ipc.borrow_mut().tweak_action(&self.chat_id, frame_id, action_id) {
            handled = true;
        }
        handled
    }

    /// Sends the Tweaks summary to Aiden by queueing a comment on `frame_id`; returns `true` only
    /// when `frame_id` exists and `note` is non-empty and queued.
    pub fn send_tweaks_to_aiden(&mut self, frame_id: &str, note: String) -> bool {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return false;
        }
        let exists = self.shown_doc().is_some_and(|d| d.frames.iter().any(|f| f.id == frame_id));
        if !exists {
            return false;
        }
        self.queue_comment_on_frame(frame_id, trimmed.to_owned())
    }

    /// Adds a second view of `frame_id` at `size` (`Add view at width`): main places it in the page's
    /// variant set once the canvas is saved.
    pub fn add_app_view(&mut self, frame_id: &str, size: AppViewSize) {
        let work = FlushWork::AddView { chat_id: self.chat_id.clone(), frame_id: frame_id.to_owned(), size };
        self.run_after_flush(work, None);
        self.sync_effects();
    }

    fn send_add_view(&mut self, saved: bool, chat_id: &str, frame_id: &str, size: AppViewSize) {
        if !saved {
            self.finish_add_view(false, None);
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().add_app_view(req_id, chat_id, frame_id, size);
        match dispatch {
            IpcDispatch::Ready(reply) => self.finish_add_view(true, Some(reply)),
            IpcDispatch::Pending => {
                self.pending_add_views.insert(req_id);
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:addAppView` reply.
    pub fn deliver_add_app_view_reply(&mut self, req_id: u64, reply: AddAppViewReply) {
        if self.pending_add_views.remove(&req_id) {
            self.finish_add_view(true, Some(reply));
        }
    }

    fn finish_add_view(&mut self, saved: bool, reply: Option<AddAppViewReply>) {
        self.app_page_actions.finish_add_app_view(saved, reply, &mut self.toasts, self.sync.now_ms as f64);
    }

    /// Triggers 3c `Duplicate page as variant` via canonical [`AppPageActionsController`]
    /// (flushes pending edits first!).
    pub fn duplicate_app_page(&mut self, frame_id: &str) {
        self.open_menu = None;
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let now = self.sync.now_ms as f64;
        let Some(op) =
            self.app_page_actions.start_duplicate_app_page(frame_id, &doc, &mut self.stores.feedback.borrow_mut(), now)
        else {
            return;
        };
        let work = FlushWork::Duplicate { op, chat_id: self.chat_id.clone(), frame_id: frame_id.to_owned() };
        self.run_after_flush(work, None);
    }

    fn send_page_variant(&mut self, op: PageActionOpId, saved: bool, chat_id: &str, frame_id: &str) {
        let should_send = self.app_page_actions.resolve_duplicate_flush(
            op,
            saved,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            self.sync.now_ms as f64,
        );
        if should_send {
            let req_id = self.alloc_ipc_req_id();
            let dispatch = self.ipc.borrow_mut().app_page_variant_dispatch(req_id, chat_id, frame_id);
            match dispatch {
                IpcDispatch::Ready(reply) => {
                    let mapped = match reply {
                        AppPageVariantReply::Placed { file, .. } => DuplicateAppPageReply::Ok { file },
                        AppPageVariantReply::Error(err) => DuplicateAppPageReply::Error {
                            error: parse_page_action_error(&err),
                            kept: None,
                            empty: None,
                        },
                    };
                    self.complete_page_variant(op, mapped);
                }
                IpcDispatch::Pending => {
                    self.pending_variant_ops.insert(req_id, op);
                }
            }
        }
        self.sync_effects();
    }

    /// Delivers an asynchronous `designCanvas:appPageVariant` reply.
    pub fn deliver_page_variant_reply(&mut self, req_id: u64, reply: DuplicateAppPageReply) {
        if let Some(op) = self.pending_variant_ops.remove(&req_id) {
            self.complete_page_variant(op, reply);
            self.sync_effects();
        }
    }

    fn complete_page_variant(&mut self, op: PageActionOpId, reply: DuplicateAppPageReply) {
        self.app_page_actions.resolve_duplicate_reply(
            op,
            reply,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            self.sync.now_ms as f64,
        );
    }

    /// Executes 3c `Move page file to Trash` on `frame_id` through canonical [`AppPageActionsController`]:
    /// dims all frames of that page, focuses canvas, flushes pending edits (handling failure, C-9),
    /// and invokes `designCanvas:appPageTrash`.
    pub fn trash_app_page(&mut self, frame_id: &str, mut tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let now = self.sync.now_ms as f64;
        let Some((op, effects)) =
            self.app_page_actions.start_trash_app_page(frame_id, &doc, &mut self.stores.feedback.borrow_mut(), now)
        else {
            return;
        };
        for eff in effects {
            self.apply_page_action_effect(eff, tx.as_deref_mut());
        }
        let work = FlushWork::Trash { op, chat_id: self.chat_id.clone(), frame_id: frame_id.to_owned() };
        self.run_after_flush(work, tx);
    }

    fn send_page_trash(&mut self, op: PageActionOpId, saved: bool, chat_id: &str, frame_id: &str, tx: Option<&mut Tx>) {
        let should_send = self.app_page_actions.resolve_trash_flush(
            op,
            saved,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            self.sync.now_ms as f64,
        );
        if !should_send {
            self.sync_effects();
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().app_page_trash(req_id, chat_id, frame_id);
        match dispatch {
            IpcDispatch::Ready(reply) => self.complete_trash_op(op, reply, tx),
            IpcDispatch::Pending => {
                self.pending_trash_op = Some((req_id, op));
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:appPageTrash` reply.
    pub fn deliver_trash_reply(&mut self, req_id: u64, reply: AppPageTrashReply, tx: Option<&mut Tx>) {
        if self.pending_trash_op.is_some_and(|(id, _)| id == req_id)
            && let Some((_, op)) = self.pending_trash_op.take()
        {
            self.complete_trash_op(op, reply, tx);
        }
    }

    fn complete_trash_op(&mut self, op: PageActionOpId, reply: AppPageTrashReply, mut tx: Option<&mut Tx>) {
        let doc = self.shown_doc().unwrap_or_else(empty_design_canvas);
        let doc_token = doc.revision;
        let now = self.sync.now_ms as f64;
        let mapped = match reply {
            AppPageTrashReply::Trashed { file, route, removed, revision } => {
                TrashAppPageReply::Ok { trashed: file, route, removed, revision }
            }
            AppPageTrashReply::Error(err) => {
                TrashAppPageReply::Error { error: parse_page_action_error(&err), restore_failed: false }
            }
            AppPageTrashReply::RestoreFailed(err) => {
                TrashAppPageReply::Error { error: parse_page_action_error(&err), restore_failed: true }
            }
        };
        let effects = self.app_page_actions.resolve_trash_reply(
            op,
            mapped,
            &doc,
            doc_token,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            now,
        );
        for eff in effects {
            self.apply_page_action_effect(eff, tx.as_deref_mut());
        }
        self.sync_effects();
    }

    /// Handles `designCanvas:pageFile` notification via canonical `AppPageActionsController::on_page_file_outcome`.
    ///
    /// The app delivers the ledger's own outcome ([`Self::on_page_file_result`]): this event has no
    /// direction number or list of files left in the Trash.
    pub fn on_page_file_outcome(&mut self, event: PageFileOutcomeEvent) {
        let parse_action = |s: &str| match s {
            "restore" => PageFileAction::Restore,
            "adopt-undo" => PageFileAction::AdoptUndo,
            "adopt-redo" => PageFileAction::AdoptRedo,
            _ => PageFileAction::Trash,
        };
        let parse_reason = |s: Option<&str>| match s {
            Some("changed") => PageFileFailureReason::Changed,
            Some("exists") => PageFileFailureReason::Exists,
            _ => PageFileFailureReason::Io,
        };
        let outcome = if let Some(done) = event.done.as_deref() {
            PageFileOutcome::Done { chat_id: event.chat_id, file: event.file, n: None, done: parse_action(done) }
        } else {
            PageFileOutcome::Failed {
                chat_id: event.chat_id,
                file: event.file,
                n: None,
                failed: parse_action(event.failed.as_deref().unwrap_or("trash")),
                reason: parse_reason(event.reason.as_deref()),
                left: None,
                in_trash: None,
                unrestored: None,
            }
        };
        self.on_page_file_result(&outcome);
    }

    /// Says what the page-file ledger did after an undo or redo.
    pub fn on_page_file_result(&mut self, outcome: &PageFileOutcome) {
        self.app_page_actions.on_page_file_outcome(outcome, &mut self.toasts, self.sync.now_ms as f64);
    }

    /// Opens Adopt for direction `frame_id` through canonical [`AppAdoptController`].
    pub fn open_adopt_for_frame(&mut self, frame_id: &str, opener: AdoptOpener, tx: Option<&mut Tx>) -> bool {
        let Some(info) = self.direction_info(frame_id) else {
            return false;
        };
        if info.locked {
            toast_adopt_locked(&mut self.toasts, frame_id, self.sync.now_ms as f64);
            return false;
        }
        let Some(doc) = self.shown_doc() else {
            return false;
        };
        self.open_menu = None;
        self.active_more_menu_frame = Some(frame_id.to_owned());
        let now = self.sync.now_ms as f64;
        match self.app_adopt.open_adopt(frame_id, opener, &doc, &mut self.toasts, now) {
            OpenAdoptOutcome::NotOpened => false,
            OpenAdoptOutcome::FocusedExisting => {
                if let Some(tx) = tx {
                    tx.focus(format!("app-more-{frame_id}-cancel"), false);
                }
                true
            }
            OpenAdoptOutcome::Opened(op) => {
                self.run_after_flush(FlushWork::AdoptPlan(op), None);
                self.app_adopt.state().is_some()
            }
        }
    }

    fn send_adopt_plan(&mut self, op: AdoptOpenOpId, saved: bool) {
        let now = self.sync.now_ms as f64;
        let Some(req) = self.app_adopt.resolve_open_flush(op, saved, &mut self.toasts, now) else {
            return;
        };
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().app_adopt_plan_answer(req_id, &req.chat_id, &req.frame_id);
        match dispatch {
            IpcDispatch::Ready(reply) => self.finish_adopt_plan(op, reply),
            IpcDispatch::Pending => self.pending_adopt_plan = Some((req_id, op)),
        }
    }

    /// Delivers an asynchronous `designCanvas:appAdoptPlan` reply.
    pub fn deliver_adopt_plan(&mut self, req_id: u64, plan: Option<AdoptPlan>) {
        self.deliver_adopt_plan_reply(req_id, plan.as_ref().map(adopt_plan_reply));
    }

    /// The same, with main's reason when it refused.
    pub fn deliver_adopt_plan_reply(&mut self, req_id: u64, reply: Option<DesignAdoptPlanReply>) {
        if self.pending_adopt_plan.is_some_and(|(id, _)| id == req_id)
            && let Some((_, op)) = self.pending_adopt_plan.take()
        {
            self.finish_adopt_plan(op, reply);
            self.sync_effects();
        }
    }

    fn finish_adopt_plan(&mut self, op: AdoptOpenOpId, reply: Option<DesignAdoptPlanReply>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        if let Some(reply) = reply {
            self.app_adopt.resolve_plan_reply(op, reply, &doc);
        }
    }

    /// Closes the Adopt alertdialog through canonical [`AppAdoptController`].
    pub fn close_adopt_dialog(&mut self, tx: Option<&mut Tx>) {
        let fid = self.app_adopt.state().map(|st| st.frame_id.clone());
        let opener = self.app_adopt.state().map(|st| st.opener);
        self.app_adopt.close_adopt();
        if matches!(self.active_more_menu.layer, Some(AppMoreLayer::Adopt)) {
            self.active_more_menu.layer = None;
        }
        if let (Some(fid), Some(tx)) = (fid, tx) {
            let target = match opener {
                Some(AdoptOpener::Header) => format!("app-more-{fid}-header-adopt"),
                _ => format!("app-more-{fid}-trigger"),
            };
            tx.focus(target, true);
        }
    }

    /// Confirms Adopt inside the alertdialog through canonical [`AppAdoptController`]:
    /// dims all direction frames in the set, opens the quiet write window, and invokes `appAdopt`.
    pub fn confirm_adopt(&mut self, tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let now = self.sync.now_ms as f64;
        let orig_frame_id = self
            .app_adopt
            .state()
            .and_then(|st| match &st.status {
                AdoptStatus::Ready { plan, .. } => Some(plan.original.frame_id.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let Some(op) = self.app_adopt.confirm_adopt(&doc, &mut self.stores.feedback.borrow_mut(), now) else {
            return;
        };
        self.run_after_flush(FlushWork::Adopt { op, original_frame_id: orig_frame_id }, tx);
    }

    fn send_adopt(&mut self, op: AdoptConfirmOpId, saved: bool, orig_frame_id: String, tx: Option<&mut Tx>) {
        let Some(exec) = self.app_adopt.resolve_confirm_flush(
            op,
            saved,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            self.sync.now_ms as f64,
        ) else {
            self.sync_effects();
            return;
        };
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().app_adopt_exec(req_id, &exec);
        match dispatch {
            IpcDispatch::Ready(reply) => self.complete_adopt_op(op, &orig_frame_id, reply, tx),
            IpcDispatch::Pending => {
                self.pending_adopt_exec = Some((req_id, op, orig_frame_id));
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:appAdopt` reply.
    pub fn deliver_adopt_reply(&mut self, req_id: u64, reply: AppAdoptReply) {
        self.deliver_adopt_result(req_id, adopt_result(reply), None);
    }

    /// The same, with main's whole answer.
    pub fn deliver_adopt_result(&mut self, req_id: u64, reply: DesignAdoptResult, tx: Option<&mut Tx>) {
        if self.pending_adopt_exec.as_ref().is_some_and(|(id, _, _)| *id == req_id)
            && let Some((_, op, orig_frame_id)) = self.pending_adopt_exec.take()
        {
            self.complete_adopt_op(op, &orig_frame_id, reply, tx);
        }
    }

    fn complete_adopt_op(
        &mut self,
        op: AdoptConfirmOpId,
        orig_frame_id: &str,
        mut reply: DesignAdoptResult,
        mut tx: Option<&mut Tx>,
    ) {
        let doc = self.shown_doc().unwrap_or_else(empty_design_canvas);
        let now = self.sync.now_ms as f64;
        if let DesignAdoptResult::Adopted(done) = &mut reply
            && done.original_frame_id.is_empty()
        {
            done.original_frame_id = orig_frame_id.to_owned();
        }
        let (history_clone, steps_clone) = self
            .sync
            .named_history()
            .unwrap_or_else(|| (crate::app_actions::support::CanvasHistory::default(), BTreeMap::new()));
        let effects = self.app_adopt.resolve_adopt_reply(
            op,
            reply,
            &doc,
            &history_clone,
            &steps_clone,
            &mut self.stores.feedback.borrow_mut(),
            &mut self.toasts,
            now,
        );
        if effects.confirmed {
            self.active_more_menu.confirmed = true;
            if let Some(fid) = self.active_more_menu_frame.clone()
                && let Some(tx_ref) = tx.as_deref_mut()
            {
                let prefix = format!("app-more-{fid}");
                let header_connected = self.direction_info(&fid).is_some();
                self.active_more_menu.apply_adopt_effects(
                    &prefix,
                    &fid,
                    &effects,
                    self.app_adopt.state(),
                    header_connected,
                    Some(CANVAS_REGION_KEY),
                    tx_ref,
                );
            }
        }
        if let Some(sel) = effects.select {
            self.selection = sel.into_iter().collect();
        }
        if let Some(unless_moved) = effects.focus_canvas_unless_moved {
            self.focus_canvas(tx, unless_moved);
        }
        if self.app_adopt.state().is_none() && matches!(self.active_more_menu.layer, Some(AppMoreLayer::Adopt)) {
            self.active_more_menu.layer = None;
        }
        self.sync_effects();
    }

    fn ask_aiden_to_adopt(&mut self, tx: Option<&mut Tx>) -> bool {
        let Some(doc) = self.shown_doc() else {
            return false;
        };
        let mut announcements = Vec::new();
        let moved = self.app_adopt.ask_aiden_to_adopt(
            &doc,
            &self.stores.chips,
            &mut |msg| announcements.push(msg),
            &mut self.toasts,
            self.sync.now_ms as f64,
        );
        for msg in announcements {
            self.announce(msg);
        }
        if moved && let Some(tx) = tx {
            tx.focus("composer-input", true);
        }
        moved
    }

    /// Runs `Explore 3 directions` from a frame's More menu: adds directions chip for original to the
    /// shared [`ElementChipStore`], focuses composer, sends nothing.
    pub fn explore_directions(&mut self, frame_id: &str, tx: Option<&mut Tx>) {
        self.open_menu = None;
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let original = direction_of(&doc, frame_id)
            .map(|d| d.original.clone())
            .or_else(|| doc.frames.iter().find(|f| f.id == frame_id).cloned());
        let Some(orig) = original else {
            return;
        };
        let chip = DesignChip::Directions(DesignDirectionsChip {
            id: self.new_id(),
            app_root: orig.app_root.unwrap_or_else(|| ".".into()),
            frame_id: orig.id,
            route: orig.route.unwrap_or_else(|| "/".into()),
            title: orig.title,
        });
        self.add_element_chip(chip, false);
        if let Some(tx) = tx {
            tx.focus("composer-input", true);
        }
    }

    /// Adds a chip to this chat's canonical [`ElementChipStore`].
    pub fn add_element_chip(&mut self, chip: DesignChip, announce_result: bool) {
        let label = design_chip_label(&chip);
        let outcome = self.stores.chips.add(&self.chat_id, &self.workspace_id, chip, None, None);
        if !announce_result {
            return;
        }
        match outcome {
            AddChipOutcome::Added | AddChipOutcome::Replaced => {
                self.announce(format!("Added {label} to your message"));
            }
            AddChipOutcome::Already => {
                self.announce("Already in your message");
            }
            AddChipOutcome::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
            }
            AddChipOutcome::Stale => {}
        }
    }

    /// Adds a single off-scale consistency row into the chat's shared [`ElementChipStore`].
    pub fn add_consistency_group_chip(&mut self, group: &OffScaleGroup) {
        let page_id = self.page_id();
        let sources = self.consistency_results.as_ref().map_or_else(String::new, |r| r.sources.clone());
        let doc_opt = self.shown_doc();
        let id = self.new_id();
        let outcome = self.stores.chips.add_consistency_group(
            &self.chat_id,
            &self.workspace_id,
            &id,
            &page_id,
            group,
            &sources,
            |fid: &str| {
                doc_opt
                    .as_ref()
                    .and_then(|d| d.frames.iter().find(|f| f.id == fid).map(|f| f.title.clone()))
                    .unwrap_or_else(|| "a frame".into())
            },
            None,
        );
        match outcome {
            AddConsistencyGroupOutcome::Added | AddConsistencyGroupOutcome::Merged => {
                let label = self
                    .stores
                    .chips
                    .peek(&self.chat_id)
                    .and_then(|p| p.chips.into_iter().find(|c| matches!(c, DesignChip::Consistency(_))))
                    .map(|c| design_chip_label(&c))
                    .unwrap_or_else(|| "Consistency check".to_owned());
                self.announce(format!("Added {label} to your message"));
            }
            AddConsistencyGroupOutcome::Already => {
                self.announce("Already in your message");
            }
            AddConsistencyGroupOutcome::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
            }
            AddConsistencyGroupOutcome::Stale => {}
        }
    }

    /// Adds a Fix-all consistency chip covering every finding in `consistency_results`.
    pub fn add_fix_all_chip(&mut self) {
        let Some(results) = self.consistency_results.clone() else {
            return;
        };
        let page_id = self.page_id();
        let doc_opt = self.shown_doc();
        let id = self.new_id();
        let chip = consistency_chip_from(&id, &page_id, &results, |fid| {
            doc_opt
                .as_ref()
                .and_then(|d| d.frames.iter().find(|f| f.id == fid).map(|f| f.title.clone()))
                .unwrap_or_else(|| "a frame".into())
        });
        self.add_element_chip(DesignChip::Consistency(chip), true);
    }

    /// Adds a drift chip (`Update code` or `Update DESIGN.md`).
    pub fn add_drift_chip(
        &mut self,
        drift: &CodeDrift,
        app_root: &str,
        design_md_path: &str,
        direction: DriftDirection,
    ) {
        let chip = DesignChip::Drift(DesignDriftChip {
            id: self.new_id(),
            app_root: app_root.to_owned(),
            direction,
            token: drift.token.clone(),
            design_value: drift.design_value.clone(),
            css_var: drift.css_var.clone(),
            live_value: drift.live_value.clone(),
            design_md_path: design_md_path.to_owned(),
        });
        self.add_element_chip(chip, true);
    }

    /// Adds the picker's `Ask Aiden to create cards` chip for `app_root`.
    pub fn ask_aiden_for_components(&mut self, app_root: &str) {
        let chip = DesignChip::Components(aiden_design_core::element_chips::DesignComponentsChip {
            id: self.new_id(),
            app_root: app_root.to_owned(),
        });
        self.add_element_chip(chip, false);
    }

    /// Adds a token chip when a swatch in an entered Styles frame is clicked.
    pub fn click_styles_swatch(&mut self, app_root: &str, token: &str, hex: &str) {
        let design_md_path =
            self.styles_models.get(app_root).map_or_else(|| "DESIGN.md".into(), |(_, _, p, _)| p.clone());
        let chip = DesignChip::Token(DesignTokenChip {
            id: self.new_id(),
            app_root: app_root.to_owned(),
            token: token.to_owned(),
            value: hex.to_owned(),
            design_md_path,
        });
        self.add_element_chip(chip, true);
    }

    /// Returns the queued element chips for the current chat from the canonical [`ElementChipStore`].
    #[must_use]
    pub fn current_element_chips(&self) -> Vec<DesignChip> {
        self.stores.chips.peek(&self.chat_id).map(|p| p.chips).unwrap_or_default()
    }

    /// Runs `Check consistency` for either the whole page (`None`) or a specific frame list (`Some(ids)`),
    /// querying live frames through the canonical [`FrameProbeRegistry`] and host [`DesignCanvasIpc`].
    pub fn check_consistency(&mut self, frame_ids: Option<Vec<String>>) {
        if !self.design_live {
            return;
        }
        self.open_menu = None;
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let page_id = self.page_id();
        self.consistency_last_scope.insert(page_id.clone(), frame_ids.clone());
        self.consistency_ticket_seq += 1;
        let ticket = self.consistency_ticket_seq;
        self.active_consistency_ticket = Some(ticket);
        self.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Consistency });
        self.consistency_running = true;
        self.consistency_panel.running = true;

        let zoomed_out = (if self.viewport.zoom == 0.0 { 1.0 } else { self.viewport.zoom }) < DESIGN_LIVE_MIN_ZOOM;
        let candidates: Vec<DesignFrame> = frames_on_page(&doc, &page_id)
            .into_iter()
            .filter(|f| {
                f.kind == DesignFrameKind::App
                    && frame_ids.as_ref().is_none_or(|wanted| wanted.iter().any(|w| w == &f.id))
            })
            .cloned()
            .collect();

        let mut skipped: Vec<SkippedFrame> = Vec::new();
        let mut targets: Vec<PendingConsistencyTarget> = Vec::new();

        for frame in candidates {
            let reason = if self.frame_shows_error_card(&frame.id) {
                Some(SkippedReason::Error)
            } else if zoomed_out {
                Some(SkippedReason::ZoomedOut)
            } else if !self.live.contains(&frame.id) {
                Some(SkippedReason::NotLive)
            } else if self.stores.probes.borrow().frame_probe(&frame.id).is_none() {
                Some(SkippedReason::Stopped)
            } else {
                None
            };
            if let Some(reason) = reason {
                skipped.push(SkippedFrame { frame_id: frame.id.clone(), title: frame.title.clone(), reason });
                continue;
            }

            self.probe_req_seq = self.probe_req_seq.saturating_add(1);
            let tok_req_id = format!("tok-{}", self.probe_req_seq);
            let scan_req_id = format!("scan-{}", self.probe_req_seq);

            let (tok_token, scan_token) = {
                let mut reg = self.stores.probes.borrow_mut();
                let t1 = reg.request_from_frame(
                    &frame.id,
                    FrameCommand::App(AppBridgeCommand::TokensRead { request_id: tok_req_id }),
                    crate::canvas_core::consistency_check::TOKENS_READ_TIMEOUT_MS,
                );
                let t2 = reg.request_from_frame(
                    &frame.id,
                    FrameCommand::App(AppBridgeCommand::Scan { request_id: scan_req_id }),
                    crate::canvas_core::consistency_check::SCAN_TIMEOUT_MS,
                );
                (t1, t2)
            };
            targets.push(PendingConsistencyTarget { frame, tok_token, scan_token });
        }

        self.pending_consistency = Some(PendingConsistencyCheck {
            ticket,
            skipped,
            targets,
            systems: BTreeMap::new(),
            system_reads: BTreeMap::new(),
        });
        self.try_finish_consistency_check();
    }

    /// Delivers a bridge reply to the canonical [`FrameProbeRegistry`] and advances any pending
    /// consistency checks, Styles live-vars reads, and Inspect effects.
    pub fn deliver_probe_reply(&mut self, frame_id: &str, page_key: &str, reply: FrameReply) {
        self.stores.probes.borrow_mut().deliver_frame_reply(frame_id, page_key, reply);
        self.inspect.poll();
        self.drain_styles_live_vars(None);
        self.drain_inspect_effects(None);
        self.try_finish_consistency_check();
    }

    /// Applies what the pages just answered through their nodes: Inspect, Styles and a running check.
    pub fn settle_page_answers(&mut self) {
        self.inspect.poll();
        self.drain_styles_live_vars(None);
        self.drain_inspect_effects(None);
        self.try_finish_consistency_check();
    }

    /// What a page's answer, or its silence, changes on screen: the window redraws when it does.
    pub fn answers_shown(&self) -> (bool, Option<(bool, bool)>, String) {
        let inspector = self.inspect.inspector.as_ref().map(|open| (open.pending, open.error));
        (self.consistency_running, inspector, self.inspect.announcement.clone())
    }

    /// Asks for the design system of every app whose page answered the scan. Returns whether all of
    /// them are here.
    fn read_consistency_systems(&mut self) -> bool {
        let wanted: BTreeSet<String> = {
            let Some(check) = self.pending_consistency.as_ref() else { return false };
            let reg = self.stores.probes.borrow();
            check
                .targets
                .iter()
                .filter(|t| matches!(reg.request_state(t.scan_token), RequestResolution::Resolved(Some(_))))
                .map(|t| t.frame.app_root.clone().unwrap_or_else(|| ".".into()))
                .filter(|root| !check.systems.contains_key(root) && !check.system_reads.values().any(|r| r == root))
                .collect()
        };
        for root in wanted {
            let req_id = self.alloc_ipc_req_id();
            let dispatch = self.ipc.borrow_mut().design_system_dispatch(req_id, &self.chat_id, &root);
            if let Some(check) = self.pending_consistency.as_mut() {
                match dispatch {
                    IpcDispatch::Ready(payload) => {
                        check.systems.insert(root, payload);
                    }
                    IpcDispatch::Pending => {
                        check.system_reads.insert(req_id, root);
                    }
                }
            }
        }
        self.pending_consistency.as_ref().is_some_and(|check| check.system_reads.is_empty())
    }

    /// Completes the active consistency check once every pending probe request has resolved or timed out.
    pub fn try_finish_consistency_check(&mut self) {
        let ready = {
            let Some(pending) = self.pending_consistency.as_ref() else {
                return;
            };
            let reg = self.stores.probes.borrow();
            pending.targets.iter().all(|t| {
                !matches!(reg.request_state(t.tok_token), RequestResolution::Pending)
                    && !matches!(reg.request_state(t.scan_token), RequestResolution::Pending)
            })
        };
        if !ready {
            self.sync_effects();
            return;
        }
        if !self.read_consistency_systems() {
            self.sync_effects();
            return;
        }
        let Some(pending) = self.pending_consistency.take() else {
            return;
        };
        if self.active_consistency_ticket != Some(pending.ticket) {
            self.sync_effects();
            return;
        }

        let mut skipped = pending.skipped;
        let mut checked: Vec<CheckedFrame> = Vec::new();
        let mut token_sets: BTreeMap<String, TokenSet> = BTreeMap::new();
        let mut drifts_by_root: BTreeMap<String, AppRootDrifts> = BTreeMap::new();

        for target in pending.targets {
            let (tok_res, scan_res) = {
                let mut reg = self.stores.probes.borrow_mut();
                (reg.take_resolution(target.tok_token).flatten(), reg.take_resolution(target.scan_token).flatten())
            };
            let frame = target.frame;
            let (vars, root_font_size) = match tok_res {
                Some(FrameReply::App(AppBridgeMessage::Tokens(t))) => (t.vars, t.root_font_size),
                _ => (Vec::new(), 16.0),
            };
            let groups = match scan_res {
                Some(FrameReply::App(AppBridgeMessage::Scanned(s))) => s.groups,
                _ => {
                    skipped.push(SkippedFrame {
                        frame_id: frame.id.clone(),
                        title: frame.title.clone(),
                        reason: SkippedReason::NoReply,
                    });
                    continue;
                }
            };

            let app_root = frame.app_root.clone().unwrap_or_else(|| ".".into());
            let reply_ref = pending.systems.get(&app_root).and_then(Option::as_ref).map(|p| &p.reply);
            let md_tokens = design_md_tokens_of(reply_ref).to_vec();
            let md_path = reply_ref.and_then(DesignSystemReply::path).unwrap_or("DESIGN.md").to_owned();

            let ts = build_token_set(BuildTokenSetInput {
                design_md: &md_tokens,
                css_vars: &vars,
                groups: &groups,
                root_font_size: Some(root_font_size),
            });
            token_sets.insert(app_root.clone(), ts.clone());
            if !md_tokens.is_empty() && !vars.is_empty() {
                let scheme = match frame.color_scheme {
                    Some(DesignColorScheme::Dark) => ColorScheme::Dark,
                    _ => ColorScheme::Light,
                };
                let drift_res = code_drifts(CodeDriftsInput {
                    tokens: &md_tokens,
                    vars: &vars,
                    scheme,
                    root_font_size,
                    frame_id: &frame.id,
                });
                if !drift_res.drifts.is_empty() {
                    drifts_by_root.insert(
                        app_root.clone(),
                        AppRootDrifts {
                            path: md_path,
                            drifts: drift_res.drifts,
                            not_as_variables: drift_res.unused.len(),
                        },
                    );
                }
            }
            checked.push(CheckedFrame {
                frame_id: frame.id.clone(),
                app_root,
                route: frame.route.clone().unwrap_or_else(|| "/".into()),
                title: frame.title.clone(),
                groups,
                truncated: false,
                token_set: Some(ts),
            });
        }

        let mut token_set_map = Default::default();
        Extend::extend(&mut token_set_map, token_sets);
        let mut drifts_map = Default::default();
        Extend::extend(&mut drifts_map, drifts_by_root);
        let checked_count = checked.len();
        let results = consistency_results(ConsistencyInput {
            frames: &checked,
            skipped: &skipped,
            token_sets: &token_set_map,
            drifts: &drifts_map,
            now: i64::try_from(self.sync.now_ms).unwrap_or(0),
        });
        if self.active_consistency_ticket == Some(pending.ticket) {
            self.consistency_running = false;
            self.announce(consistency_announcement(&results));
            if checked_count > 0 {
                self.ipc.borrow_mut().report_drift_checked(&self.chat_id, checked_count);
            }
            self.consistency_results = Some(results);
            self.consistency_panel.running = false;
            self.consistency_panel.results = self.consistency_results.clone();
        }
        self.sync_effects();
    }

    /// Repeats the page's last consistency check (`Check again`).
    pub fn check_consistency_again(&mut self) {
        let page_id = self.page_id();
        let scope = self.consistency_last_scope.get(&page_id).cloned().flatten();
        self.check_consistency(scope);
    }

    /// Outlines an off-scale example in its frame probe and selects the frame without saving (`Show`).
    pub fn show_consistency_example(&mut self, example: &OffScaleExample) {
        if let Some((old_fid, _, _)) = self.active_highlight.take()
            && let Some(probe) = self.stores.probes.borrow().frame_probe(&old_fid)
        {
            (probe.post)(FrameCommand::App(AppBridgeCommand::HighlightClear { clear: true }));
        }
        self.show_frame(&example.frame_id, true, None);
        if let Some(probe) = self.stores.probes.borrow().frame_probe(&example.frame_id) {
            (probe.post)(FrameCommand::App(AppBridgeCommand::Highlight {
                comment_id: "aiden-consistency".into(),
                selector: Some(example.selector.clone()),
            }));
        }
        self.active_highlight =
            Some((example.frame_id.clone(), example.selector.clone(), self.sync.now_ms + CONSISTENCY_HIGHLIGHT_MS));
    }

    /// Delivers a `ready` frame event (re-posts active consistency highlight if within 3s window).
    pub fn deliver_frame_ready(&mut self, frame_id: &str) {
        if let Some((fid, selector, due)) = self.active_highlight.clone()
            && fid == frame_id
            && self.sync.now_ms < due
            && let Some(probe) = self.stores.probes.borrow().frame_probe(frame_id)
        {
            (probe.post)(FrameCommand::App(AppBridgeCommand::Highlight {
                comment_id: "aiden-consistency".into(),
                selector: Some(selector),
            }));
        }
    }

    /// Runs an `Add ▸ Page from app…` dialog request: lists an app's routes, or places the chosen
    /// one on the page on screen once the pending canvas save lands (`appRoutePlacer`).
    pub fn route_picker_action(&mut self, action: RoutePickerAction) {
        match action {
            RoutePickerAction::Load { seq, app_root } => {
                let req_id = self.alloc_ipc_req_id();
                self.pending_route_picker.load = Some((req_id, seq));
                let dispatch = self.ipc.borrow_mut().app_routes(req_id, &self.chat_id, app_root.as_deref());
                if let IpcDispatch::Ready(answer) = dispatch {
                    self.deliver_app_routes_reply(req_id, answer);
                }
            }
            RoutePickerAction::Place { app_root, route } => {
                let (w, h) = self.view_size;
                let request = AppRoutePlaceRequest {
                    app_root,
                    route,
                    page_id: self.page_id(),
                    view_size: (w >= 1.0 && h >= 1.0).then_some(RouteViewSize { w: w as i64, h: h as i64 }),
                };
                let flush_id = self.sync.flush();
                self.pending_route_picker.flush = Some((flush_id, request));
                self.settle_route_place_flush();
            }
            RoutePickerAction::Closed => self.pending_route_picker.load = None,
        }
    }

    fn settle_route_place_flush(&mut self) {
        let Some(saved) = self.pending_route_picker.flush.as_ref().and_then(|(id, _)| self.sync.flush_result(*id))
        else {
            return;
        };
        let Some((_, request)) = self.pending_route_picker.flush.take() else { return };
        if !saved {
            self.toolbar.route_picker.resolve_place(AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unsaved));
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        self.pending_route_picker.place = Some(req_id);
        let dispatch = self.ipc.borrow_mut().place_app_route(req_id, &self.chat_id, &request);
        if let IpcDispatch::Ready(answer) = dispatch {
            self.deliver_place_app_route_reply(req_id, answer);
        }
    }

    /// Delivers an asynchronous `designCanvas:appRoutes` reply.
    pub fn deliver_app_routes_reply(&mut self, req_id: u64, answer: AppRoutesAnswer) {
        if let Some((_, seq)) = self.pending_route_picker.load.take_if(|(id, _)| *id == req_id) {
            self.toolbar.route_picker.resolve_load(seq, answer);
        }
    }

    /// Delivers an asynchronous `designCanvas:placeAppRoute` reply.
    pub fn deliver_place_app_route_reply(&mut self, req_id: u64, answer: AppRoutePlaceAnswer) {
        if self.pending_route_picker.place.take_if(|id| *id == req_id).is_some() {
            self.toolbar.route_picker.resolve_place(answer);
        }
    }

    /// Opens `Add ▸ Component cards…` and discovers the workspace's cards.
    pub fn open_component_picker(&mut self, opener: Option<&str>) {
        let seq = self.toolbar.picker.open_and_begin_load(opener);
        self.load_component_cards(seq, None);
    }

    /// Discovers the cards of the app chosen in the picker.
    pub fn switch_component_picker_app(&mut self, app_root: &str) {
        let seq = self.toolbar.picker.switch_app(app_root.to_owned());
        self.load_component_cards(seq, Some(app_root));
    }

    fn load_component_cards(&mut self, seq: u64, app_root: Option<&str>) {
        let req_id = self.alloc_ipc_req_id();
        self.pending_component_picker.load = Some((req_id, seq));
        let dispatch = self.ipc.borrow_mut().component_cards(req_id, &self.chat_id, app_root);
        if let IpcDispatch::Ready(answer) = dispatch {
            self.deliver_component_cards_reply(req_id, answer);
        }
    }

    /// Places the picked card, or every card of its file, once the pending canvas save lands.
    pub fn place_picked_component_cards(&mut self, request: ComponentCardPlaceRequest) {
        let (w, h) = self.view_size;
        let request = ComponentCardPlacerRequest {
            app_root: request.app_root,
            component_file: request.component_file,
            export_name: request.export_name,
            page_id: self.page_id(),
            view_size: (w >= 1.0 && h >= 1.0).then_some(PlacerViewSize { w, h }),
            even_if_removed: true,
        };
        self.toolbar.picker.busy = true;
        let flush_id = self.sync.flush();
        self.pending_component_picker.flush = Some((flush_id, request));
        self.settle_component_place_flush();
    }

    fn settle_component_place_flush(&mut self) {
        let Some(saved) = self.pending_component_picker.flush.as_ref().and_then(|(id, _)| self.sync.flush_result(*id))
        else {
            return;
        };
        let Some((_, request)) = self.pending_component_picker.flush.take() else { return };
        if !saved {
            self.toolbar.picker.apply_place_answer(ComponentCardsPlaceAnswer::Error(ComponentCardsPlaceError::Unsaved));
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        self.pending_component_picker.place = Some(req_id);
        let dispatch = self.ipc.borrow_mut().place_component_cards(req_id, &self.chat_id, &request);
        if let IpcDispatch::Ready(answer) = dispatch {
            self.deliver_place_component_cards_reply(req_id, answer);
        }
    }

    /// Delivers an asynchronous `designApp:components` reply.
    pub fn deliver_component_cards_reply(&mut self, req_id: u64, answer: ComponentCardsLoadAnswer) {
        if let Some((_, seq)) = self.pending_component_picker.load.take_if(|(id, _)| *id == req_id) {
            self.toolbar.picker.finish_load(seq, answer);
        }
    }

    /// Delivers an asynchronous `designCanvas:placeComponents` reply for the picker.
    pub fn deliver_place_component_cards_reply(&mut self, req_id: u64, answer: ComponentCardsPlaceAnswer) {
        if self.pending_component_picker.place.take_if(|id| *id == req_id).is_some() {
            self.toolbar.picker.apply_place_answer(answer);
        }
    }

    /// Reads the last output of each newly stopped server whose frame shows its card.
    /// Asks main for the file and line behind each page error whose card still waits for it.
    fn request_error_sources(&mut self) {
        let wanted: Vec<(String, String, String, Option<i64>)> = self
            .app_nodes
            .iter()
            .filter_map(|(id, node)| {
                let (key, path, line) = node.wanted_error_source()?;
                let asked = self.pending_error_sources.values().any(|(frame, at)| frame == id && *at == key);
                (!asked).then(|| (id.clone(), key, path, line))
            })
            .collect();
        for (frame_id, key, path, line) in wanted {
            let req_id = self.alloc_ipc_req_id();
            let dispatch =
                self.ipc.borrow_mut().element_source_dispatch(req_id, &self.chat_id, &frame_id, &path, line, None);
            self.pending_error_sources.insert(req_id, (frame_id, key));
            if let IpcDispatch::Ready(found) = dispatch {
                self.finish_error_source(req_id, found.as_ref());
            }
        }
    }

    /// Shows a page error's source on its card. Returns whether `req_id` was a card's lookup.
    fn finish_error_source(&mut self, req_id: u64, found: Option<&ResolvedSource>) -> bool {
        let Some((frame_id, key)) = self.pending_error_sources.remove(&req_id) else { return false };
        if let Some(node) = self.app_nodes.get_mut(&frame_id)
            && node.wanted_error_source().is_some_and(|(wanted, ..)| wanted == key)
        {
            node.resolve_element_source(found.map(|source| (source.path.as_str(), source.line)));
        }
        true
    }

    fn request_crash_logs(&mut self) {
        let wanted: Vec<(String, String, String)> = self
            .app_nodes
            .iter()
            .filter_map(|(id, node)| {
                let (key, app_root) = node.wanted_crash_logs()?;
                let asked = self.pending_crash_logs.values().any(|(frame, run)| frame == id && *run == key);
                (!asked).then(|| (id.clone(), key, app_root))
            })
            .collect();
        for (frame_id, key, app_root) in wanted {
            let req_id = self.alloc_ipc_req_id();
            self.pending_crash_logs.insert(req_id, (frame_id, key));
            let dispatch = self.ipc.borrow_mut().crash_log_lines(req_id, &self.chat_id, &app_root);
            if let IpcDispatch::Ready(lines) = dispatch {
                self.deliver_crash_log_lines(req_id, lines);
            }
        }
    }

    /// Delivers a stopped server's last output lines to its card.
    pub fn deliver_crash_log_lines(&mut self, req_id: u64, lines: Vec<String>) {
        let Some((frame_id, key)) = self.pending_crash_logs.remove(&req_id) else { return };
        if let Some(node) = self.app_nodes.get_mut(&frame_id) {
            node.resolve_crash_logs(&key, lines);
        }
    }

    /// Runs `Add ▸ Styles frame` for `app_root`.
    pub fn add_styles_frame(&mut self, app_root: &str) {
        self.open_menu = None;
        if self.hidden || !self.design_live {
            return;
        }
        let ticket = self.styles_ticket;
        let page_at = self.page_id();
        let flush_id = self.sync.flush();
        if let Some(saved) = self.sync.flush_result(flush_id) {
            self.finish_place_styles_after_flush(ticket, app_root, &page_at, saved);
        } else {
            self.pending_place_styles_flush = Some((ticket, app_root.to_owned(), page_at, flush_id));
        }
    }

    fn finish_place_styles_after_flush(&mut self, ticket: u64, app_root: &str, page_at: &str, saved: bool) {
        if self.styles_ticket != ticket {
            return;
        }
        if !saved {
            self.push_toast(
                ToastKind::Error,
                "The canvas couldn't be saved, so the Styles frame wasn't added. Try again in a moment.",
                None,
                None,
            );
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().place_styles(req_id, &self.chat_id, app_root, page_at);
        match dispatch {
            IpcDispatch::Ready(reply) => self.apply_place_styles_reply(ticket, reply),
            IpcDispatch::Pending => {
                self.pending_place_styles = Some(PendingPlaceStyles { req_id, ticket });
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:placeStyles` reply.
    pub fn deliver_place_styles_reply(&mut self, req_id: u64, reply: PlaceStylesReply) {
        if self.pending_place_styles.as_ref().is_some_and(|p| p.req_id == req_id)
            && let Some(pending) = self.pending_place_styles.take()
        {
            self.apply_place_styles_reply(pending.ticket, reply);
        }
    }

    fn apply_place_styles_reply(&mut self, ticket: u64, reply: PlaceStylesReply) {
        if self.styles_ticket != ticket {
            return;
        }
        match reply {
            PlaceStylesReply::Placed { .. } => {}
            PlaceStylesReply::Already { id, .. } => {
                self.show_frame(&id, false, None);
            }
            PlaceStylesReply::Error(err) => {
                let msg = match err.as_str() {
                    "unsaved" => {
                        "The canvas couldn't be saved, so the Styles frame wasn't added. Try again in a moment."
                    }
                    "unknown-root" => "That app isn't in this workspace any more.",
                    "full" => "This canvas is full. Remove a frame to add another.",
                    _ => "A Styles frame can't be added to this canvas.",
                };
                self.push_toast(ToastKind::Error, msg, None, None);
            }
        }
    }

    /// Handles `designCanvas:designSystemChanged` notification.
    pub fn on_design_system_changed(&mut self, workspace_id: &str, app_root: &str) {
        if !self.design_live || workspace_id != self.workspace_id {
            return;
        }
        self.token_cache.borrow_mut().invalidate_design_system_reads(app_root);
        if self.inspect.sync_token_invalidation().is_some() {
            self.drain_inspect_effects(None);
        }
        if let Some(count) = self.token_set_reads.get_mut(app_root) {
            *count += 1;
        }
        if self.styles_models.contains_key(app_root)
            || self.pending_root_design_systems.values().any(|pending| pending == app_root)
        {
            self.load_design_system_for_root(app_root);
            self.sync_node_views();
        }
    }

    /// A `DESIGN.md` watch that stopped working after it was armed.
    pub fn on_design_system_watch_failed(&mut self, workspace_id: &str, app_root: &str) {
        if let Some(ctrl) = self.styles_watch.as_mut() {
            ctrl.on_design_system_changed(&DesignSystemChanged {
                workspace_id: workspace_id.to_owned(),
                app_root: app_root.to_owned(),
                watch_failed: true,
            });
            self.styles_watch_failed = ctrl.failed();
        }
    }

    /// Clicks `Focus cards` inside an entered Styles frame. The canvas saves first.
    pub fn activate_component_cards(&mut self, app_root: &str, component_file: &str, export_name: Option<&str>) {
        let work = FlushWork::ComponentCards {
            chat_id: self.chat_id.clone(),
            app_root: app_root.to_owned(),
            component_file: component_file.to_owned(),
            export_name: export_name.map(str::to_owned),
        };
        self.run_after_flush(work, None);
        self.sync_effects();
    }

    fn send_place_components(&mut self, app_root: &str, component_file: &str, export_name: Option<&str>) {
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().place_components_dispatch(
            req_id,
            &self.chat_id,
            app_root,
            component_file,
            export_name,
        );
        let cards = component_card_lookup(component_file, export_name);
        match dispatch {
            IpcDispatch::Ready(reply) => self.apply_place_components_reply(app_root, &cards, reply),
            IpcDispatch::Pending => {
                self.pending_place_components.insert(req_id, (app_root.to_owned(), cards));
            }
        }
    }

    /// The card links that asked take another press, and their frame reads DESIGN.md again.
    fn settle_component_cards(&mut self, app_root: &str, cards: &str) {
        let key = format!("componentRef:{cards}");
        for node in self.styles_nodes.values_mut().filter(|n| n.busy_refs.contains(&key)) {
            if node.frame.app_root.as_deref().unwrap_or(".") == app_root {
                node.settle_component_ref_activation(&key);
            }
        }
    }

    fn component_cards_failed(&mut self, app_root: &str, cards: &str, message: &str) {
        self.push_toast(ToastKind::Error, message.to_owned(), None, None);
        self.settle_component_cards(app_root, cards);
    }

    /// Delivers an asynchronous `designCanvas:placeComponents` reply to a Styles frame's `Focus cards`.
    pub fn deliver_place_components_reply(&mut self, req_id: u64, reply: PlaceComponentsReply) {
        if let Some((app_root, cards)) = self.pending_place_components.remove(&req_id) {
            self.apply_place_components_reply(&app_root, &cards, reply);
        }
    }

    fn apply_place_components_reply(&mut self, app_root: &str, cards: &str, reply: PlaceComponentsReply) {
        self.settle_component_cards(app_root, cards);
        match reply {
            PlaceComponentsReply::Ok { page_id, placed, already } => {
                let mut target_ids: Vec<String> = Vec::new();
                for id in placed.into_iter().chain(already) {
                    if !target_ids.contains(&id) {
                        target_ids.push(id);
                    }
                }
                if target_ids.is_empty() {
                    self.push_toast(ToastKind::Normal, "No component cards found in that file.".to_owned(), None, None);
                    return;
                }
                self.ipc.borrow_mut().start_board(&self.chat_id, app_root);
                self.selection = target_ids.iter().cloned().collect();
                self.pending_focus = Some(CanvasFocusRequest {
                    ids: target_ids,
                    page_id: Some(page_id),
                    focus_id: None,
                    own: true,
                    select: true,
                    keep_focus: false,
                    at: self.sync.now_ms,
                });
            }
            PlaceComponentsReply::Error(error) => {
                let message = match error.as_str() {
                    "not-found" => "That component card file or export wasn't found.",
                    "full" => "This page is full. Remove a frame or use another page.",
                    "no-app" => "That app doesn't support live component cards.",
                    _ => "Component cards can't be added right now.",
                };
                self.push_toast(ToastKind::Error, message.to_owned(), None, None);
            }
        }
        self.sync_effects();
    }

    /// Runs `Tidy up` on the current selection or whole page (`⇧T` or Properties button).
    pub fn tidy(&mut self) {
        if !self.design_live {
            return;
        }
        let page = self.page_id();
        let selected: Vec<String> = self.selection.iter().cloned().collect();
        let moved_cell = Rc::new(Cell::new(0usize));
        let locked_cell = Rc::new(Cell::new(0usize));
        let moved_c = Rc::clone(&moved_cell);
        let locked_c = Rc::clone(&locked_cell);
        self.sync.change(
            Rc::new(move |doc| {
                let sel_refs: Vec<&str> = selected.iter().map(String::as_str).collect();
                let res = tidy_up(doc, &page, &sel_refs);
                moved_c.set(res.moved);
                locked_c.set(res.locked);
                res.doc
            }),
            true,
        );
        let moved = moved_cell.get();
        let locked = locked_cell.get();
        if moved == 0 {
            self.announce("Nothing to tidy up.");
        } else {
            let frames = format!("Tidied up {moved} frame{}", if moved == 1 { "" } else { "s" });
            if locked > 0 {
                self.announce(format!("{frames} · {locked} locked stayed"));
            } else {
                self.announce(frames);
            }
        }
        self.sync_effects();
    }

    /// Runs `Copy as image` (`⇧⌘C` or Properties button).
    pub fn copy_image(&mut self) {
        if !self.design_live || self.presentation.is_some() || self.entered.is_some() || self.hidden {
            return;
        }
        // The selected frames' on-screen union clipped to the canvas, or the whole view (`copyCanvasImage`).
        let zoom = if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 };
        let (vx, vy) = (self.viewport.x, self.viewport.y);
        let board = copy_image::CanvasCaptureBoard {
            canvas_rect: copy_image::ScreenRect::new(0.0, 0.0, self.view_size.0, self.view_size.1),
            nodes: self
                .shown_nodes()
                .into_iter()
                .filter(|node| !node.hidden)
                .map(|node| copy_image::CanvasNodeBox {
                    rect: copy_image::ScreenRect::new(
                        node.position.x * zoom + vx,
                        node.position.y * zoom + vy,
                        node.width * zoom,
                        node.height * zoom,
                    ),
                    id: node.id,
                })
                .collect(),
        };
        let selected: Vec<String> = self.selection.iter().cloned().collect();
        let selected: Vec<&str> = selected.iter().map(String::as_str).collect();
        self.capturing_chrome = true;
        let req_id = self.alloc_ipc_req_id();
        let mut pending = false;
        let ipc = Rc::clone(&self.ipc);
        let outcome = copy_image::copy_canvas_image(
            &board,
            &selected,
            &copy_image::CaptureChromeState::new(),
            || {},
            |rect| {
                let dispatch =
                    ipc.borrow_mut().copy_image_dispatch(req_id, rect.x, rect.y, rect.width, rect.height, true);
                Ok(match dispatch {
                    IpcDispatch::Ready(CopyImageReply::Ok { width, height }) => {
                        copy_image::CopyDesignImageReply::Ok { width: f64::from(width), height: f64::from(height) }
                    }
                    IpcDispatch::Ready(CopyImageReply::Error(error)) => copy_image::CopyDesignImageReply::Error(error),
                    // What the copy covers is known now; whether it worked comes with the reply.
                    IpcDispatch::Pending => {
                        pending = true;
                        copy_image::CopyDesignImageReply::Ok { width: rect.width, height: rect.height }
                    }
                })
            },
        );
        if pending {
            self.pending_copy_images.insert(req_id, outcome);
            return;
        }
        self.finish_copy_image(outcome);
    }

    /// Delivers an asynchronous `designCanvas:copyImage` reply.
    pub fn deliver_copy_image_reply(&mut self, req_id: u64, reply: CopyImageReply) {
        if let Some(outcome) = self.pending_copy_images.remove(&req_id) {
            self.finish_copy_image(match reply {
                CopyImageReply::Ok { .. } => outcome,
                CopyImageReply::Error(_) => copy_image::CopyImageOutcome::Failed,
            });
        }
    }

    fn finish_copy_image(&mut self, outcome: copy_image::CopyImageOutcome) {
        self.capturing_chrome = !self.pending_copy_images.is_empty();
        let (kind, title) = match outcome {
            copy_image::CopyImageOutcome::Copied => (ToastKind::Success, "Copied as an image."),
            copy_image::CopyImageOutcome::Clipped => (ToastKind::Success, "Copied the part on screen as an image."),
            copy_image::CopyImageOutcome::OffScreen if self.is_mac => {
                (ToastKind::Normal, "The selection isn't on screen. Press ⇧2 to show it, then copy again.")
            }
            copy_image::CopyImageOutcome::OffScreen => {
                (ToastKind::Normal, "The selection isn't on screen. Press Shift+2 to show it, then copy again.")
            }
            copy_image::CopyImageOutcome::Failed => (ToastKind::Error, "The canvas couldn't be copied."),
        };
        self.push_toast(kind, title, None, None);
    }

    /// Reorders a layer from the real `DesignSidePanel` Layers tab.
    pub fn reorder_frame_layer(&mut self, frame_id: &str, target_id: &str, place: DesignLayerPlace) {
        let fid = frame_id.to_owned();
        let tid = target_id.to_owned();
        self.sync.change(Rc::new(move |doc| reorder_layer(doc, &fid, &tid, place)), true);
        self.sync_effects();
    }

    /// Steps a layer forward/backward from the real `DesignSidePanel` Layers tab.
    pub fn step_frame_layer(&mut self, frame_id: &str, direction: DesignLayerDirection) {
        let fid = frame_id.to_owned();
        self.sync.change(Rc::new(move |doc| step_layer(doc, &fid, direction)), true);
        self.sync_effects();
    }

    /// Applies one change from the side panel in one undo step.
    pub fn edit_item(&mut self, frame_id: &str, edit: DesignItemEdit) {
        match edit {
            DesignItemEdit::MoveTo { x, y } => {
                let edits = vec![NodeChange::Position {
                    id: frame_id.to_owned(),
                    position: Some(DesignPoint { x, y }),
                    dragging: None,
                }];
                self.sync.change(Rc::new(move |doc| apply_node_changes(doc, &edits, None).into_owned()), true);
                self.sync_effects();
            }
            DesignItemEdit::ResizeTo { w, h } => self.resize_frame_to(frame_id, w, h),
            edit => self.update_frame(frame_id, true, move |frame| edit.apply(frame)),
        }
    }

    /// Resizes a frame to explicit dimensions from the real `DesignSidePanel` Properties tab.
    pub fn resize_frame_to(&mut self, frame_id: &str, w: f64, h: f64) {
        let edits = vec![NodeChange::Dimensions {
            id: frame_id.to_owned(),
            dimensions: Some((w, h)),
            resizing: None,
            set_attributes: true,
        }];
        self.sync.change(Rc::new(move |doc| apply_node_changes(doc, &edits, None).into_owned()), true);
        self.sync_effects();
    }

    /// Removes kept measurement `measure_id` from `frame_id` in one undo step.
    pub fn remove_kept_measure(
        &mut self,
        frame_id: &str,
        measure_id: &str,
        from_arrange_panel: bool,
        tx: Option<&mut Tx>,
    ) {
        let remaining_next = if from_arrange_panel {
            self.shown_doc().and_then(|doc| {
                let f = doc.frames.iter().find(|f| f.id == frame_id)?;
                let measures = f.measures.as_ref()?;
                let pos = measures.iter().position(|m| m.id == measure_id)?;
                measures
                    .get(pos + 1)
                    .or_else(|| pos.checked_sub(1).and_then(|i| measures.get(i)))
                    .map(|m| format!("design-measure-remove-{frame_id}-{}", m.id))
            })
        } else {
            None
        };
        let fid = frame_id.to_owned();
        let mid = measure_id.to_owned();
        self.sync.change(Rc::new(move |doc| remove_measure(doc, &fid, &mid)), true);
        self.kept_measures.open_key = None;
        self.announce("Removed the measurement.");
        if from_arrange_panel {
            let next_focus =
                remaining_next.unwrap_or_else(|| crate::panels::side_panel::SIDE_PANEL_TIDY_KEY.to_owned());
            if let Some(tx) = tx {
                tx.focus(next_focus, true);
            }
        } else {
            self.focus_canvas(tx, false);
        }
        self.sync_effects();
    }

    /// Opens canonical `Find a frame` (`DesignFindState`, `⌘F` in `designCanvas` scope) or re-selects its text if already open.
    pub fn open_find(&mut self, tx: Option<&mut Tx>) {
        if !self.design_live || self.presentation.is_some() || self.hidden {
            return;
        }
        if let Some(tx) = tx {
            if self.find.open {
                let len = self.find.query.text.len();
                self.find.query.anchor = 0;
                self.find.query.focus = len;
                self.find.request_focus(tx);
            } else {
                self.find.open_popover(tx);
                tx.focus_when_shown(crate::panels::find::FIND_INPUT_KEY, true);
            }
        } else {
            self.find.open = true;
            let len = self.find.query.text.len();
            self.find.query.anchor = 0;
            self.find.query.focus = len;
        }
    }

    /// Applies the canvas's measured size.
    pub fn set_view_size(&mut self, size: (f64, f64)) {
        self.view_size = size;
        // A presentation fills the window, so its frame fits that and the chat's own view stays.
        if self.presentation.is_some() {
            self.fit_presented();
        } else {
            let now = self.sync.now_ms;
            self.view.set_size(size.0, size.1, now);
        }
    }

    /// Starts presentation mode on the current page.
    pub fn start_present(&mut self, from_id: Option<&str>, single: bool) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let ids: Vec<String> = if single && let Some(fid) = from_id {
            vec![fid.to_owned()]
        } else {
            let on_page = frames_on_page(&doc, &self.page_id());
            let owned: Vec<DesignFrame> = on_page.into_iter().cloned().collect();
            presentation_order(&owned)
        };
        if ids.is_empty() {
            self.push_toast(ToastKind::Normal, "There's nothing on this page to present yet.", None, None);
            return;
        }
        let index = from_id.and_then(|id| ids.iter().position(|x| x == id)).unwrap_or(0);
        self.commenting = false;
        self.draw_tool = None;
        self.renaming_frame = None;
        self.find.close();
        self.selection.clear();
        let takes_input = |id: &String| {
            let frame = doc.frames.iter().find(|frame| frame.id == *id);
            frame.is_some_and(|frame| matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::Artifact))
        };
        self.entered = ids.get(index).filter(|id| single && takes_input(id)).cloned();
        self.presentation = Some(DesignPresentation { ids, index, single, restore: self.viewport });
        self.fit_presented();
        self.sync_effects();
    }

    /// Exits presentation mode and restores viewport.
    pub fn stop_presenting(&mut self, tx: Option<&mut Tx>) {
        if let Some(pres) = self.presentation.take() {
            self.entered = None;
            self.viewport = pres.restore;
            self.focus_canvas(tx, false);
            self.sync_effects();
        }
    }

    /// Updates and persists side panel state.
    pub fn set_panel(&mut self, next: DesignPanelState) {
        self.panel = next;
        self.side_panel.tab = next.tab;
        let json = serde_json::json!({ "open": next.open, "tab": next.tab.as_str() }).to_string();
        self.storage.insert(PANEL_STORAGE_KEY.to_owned(), json);
    }

    /// Reads the selected page's file for the Code and Tweaks tabs when the page, its file, or
    /// whether the canvas saves changed. The canvas saves first, so main knows the frame.
    fn refresh_frame_source(&mut self, frame_id: &str, path: &str) {
        let failing = self.sync.view().status == DesignCanvasStatus::Error;
        let key = (frame_id.to_owned(), path.to_owned(), self.frame_version(frame_id, path), failing);
        if self.frame_source_key.as_ref() == Some(&key) {
            return;
        }
        if self.frame_source_key.as_ref().is_none_or(|(shown, shown_path, ..)| shown != frame_id || shown_path != path)
        {
            self.set_frame_source(FrameSourceState::Loading);
        }
        self.frame_source_key = Some(key);
        self.run_after_flush(FlushWork::FrameSource { frame_id: frame_id.to_owned() }, None);
    }

    fn send_frame_source(&mut self, saved: bool, frame_id: &str) {
        if self.frame_source_key.as_ref().is_none_or(|(wanted, ..)| wanted != frame_id) {
            return;
        }
        if !saved {
            self.set_frame_source(FrameSourceState::Error(
                "The canvas couldn't be saved, so the code can't be shown yet.".into(),
            ));
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc.borrow_mut().read_source_dispatch(req_id, &self.chat_id, frame_id);
        self.pending_frame_source = None;
        match dispatch {
            IpcDispatch::Ready(reply) => self.apply_frame_source(reply),
            IpcDispatch::Pending => self.pending_frame_source = Some((req_id, frame_id.to_owned())),
        }
    }

    /// Delivers an asynchronous `designCanvas:source` reply.
    pub fn deliver_frame_source_reply(&mut self, req_id: u64, reply: FrameSourceReply) {
        let Some(reply) = self.deliver_float_source(req_id, reply) else {
            return;
        };
        if let Some((_, frame_id)) = self.pending_frame_source.take_if(|(id, _)| *id == req_id)
            && self.frame_source_key.as_ref().is_some_and(|(wanted, ..)| *wanted == frame_id)
        {
            self.apply_frame_source(reply);
        }
    }

    fn apply_frame_source(&mut self, reply: FrameSourceReply) {
        self.set_frame_source(match reply {
            FrameSourceReply::Ok { text, truncated } => FrameSourceState::Loaded { text, truncated },
            FrameSourceReply::Error(e) => FrameSourceState::Error(e),
        });
    }

    fn set_frame_source(&mut self, next: FrameSourceState) {
        self.side_panel.code_source = next.clone();
        self.side_panel.set_tweaks_source(next);
    }

    /// Records a page error on `frame_id` in the canonical [`FrameFeedbackStore`].
    pub fn note_page_error(&mut self, frame_id: &str, message: impl Into<String>) {
        let now = self.sync.now_ms as f64;
        self.stores.feedback.borrow_mut().note_page_error(frame_id, PageErrorKind::Error, message, None, now);
    }

    /// Records a load error on `frame_id` in the canonical [`FrameFeedbackStore`].
    pub fn note_load_failed(&mut self, frame_id: &str, message: impl Into<String>) {
        let now = self.sync.now_ms as f64;
        self.stores.feedback.borrow_mut().note_load_failed(frame_id, message, now);
    }

    /// Records an `hmr` or `ready` frame signal in the canonical [`FrameFeedbackStore`].
    pub fn note_frame_signal(&mut self, frame_id: &str, signal: &str) {
        let kind = match signal {
            "hmr" => FrameSignalKind::Hmr,
            "ready" => FrameSignalKind::Ready,
            _ => FrameSignalKind::Settled,
        };
        let now = self.sync.now_ms as f64;
        self.stores.feedback.borrow_mut().note_frame_signal(frame_id, kind, now, true);
    }

    /// Downloads a JSON backup of the current document via host IPC (`Download backup`).
    pub fn download_backup(&mut self) {
        if let Some(doc) = self.raw_doc()
            && let Ok(json) = serde_json::to_string_pretty(&doc)
        {
            self.ipc.borrow_mut().download_backup(&json);
        }
    }

    /// Handles a command-level `⌘F` / `Ctrl+F` keydown from a target (`"canvas"`, `"composer"`, `"measure-popover"`, `"find-input"`).
    pub fn handle_find_shortcut(&mut self, target: &str, tx: Option<&mut Tx>) -> bool {
        if target == "composer" {
            self.ipc.borrow_mut().on_chat_find("chat.find");
            return true;
        }
        if !self.design_live || self.presentation.is_some() || self.hidden {
            self.ipc.borrow_mut().on_chat_find("chat.find");
            return true;
        }
        self.open_find(tx);
        true
    }

    /// Handles a key event inside the canvas region or a focused sub-control (`resolveKey`).
    /// Returns `true` when the canvas handled/consumed the key.
    pub fn handle_key(
        &mut self,
        event: &CanvasKeyEvent,
        editable: bool,
        in_select_combobox: bool,
        in_panel: bool,
        mut tx: Option<&mut Tx>,
    ) -> bool {
        self.note_interaction();

        // Adopt alertdialog handles Escape by returning focus to its opener button.
        if self.app_adopt.state().is_some() {
            if event.code == "Escape" {
                self.close_adopt_dialog(tx);
                return true;
            }
            return true;
        }

        // Modal / overlay guards: frame menus & Trash confirmation block ⌘D and Backspace/Delete.
        if self.has_open_frame_overlay() {
            if event.code == "Escape" {
                self.open_menu = None;
                self.toolbar.add_menu_open = false;
                self.toolbar.menus.close();
                self.text.menus.close();
                self.active_device_menu.set_menu_open(false, false);
                self.active_device_menu.custom = None;
                self.active_more_menu.menu.set_open(&mut self.active_more_menu.layers, false, false);
                self.active_more_menu.close_sub();
                self.active_more_menu.layer = None;
                return true;
            }
            return true;
        }

        // An open popover owns the keyboard (`hasOpenLayer(isOverlayLayer)`): Enter on its button
        // presses that, not the canvas's Enter. The inspector's Escape is the canvas's to handle.
        let in_inspector = tx.as_deref().is_some_and(|tx| tx.focus_within(crate::inspect::INSPECT_POPOVER_KEY));
        if self.kept_measures.open_key.is_some() || (in_inspector && event.code != "Escape") {
            return false;
        }

        // The comment box and its pen take Escape first.
        if self.comment_dialog.is_some() && event.code == "Escape" {
            return self.escape_comments(tx);
        }

        // Entered Styles frame keeps arrows/Backspace/Delete inside it; Esc leaves and focuses the frame node.
        if let Some(entered_id) = self.entered.clone()
            && let Some(doc) = self.shown_doc()
            && let Some(frame) = doc.frames.iter().find(|f| f.id == entered_id && f.kind == DesignFrameKind::Styles)
        {
            // The Styles node moves between its own items; this is for focus still on the canvas.
            let colors: Vec<String> = self.styles_nodes.get(&frame.id).map_or_else(Vec::new, |node| {
                node.section_items("Colors").into_iter().map(|item| item.element_key).collect()
            });
            match event.code.as_str() {
                "Escape" => {
                    self.entered = None;
                    if let Some(tx) = tx {
                        tx.focus(format!("frame-node-{entered_id}"), true);
                    }
                    self.sync_effects();
                    return true;
                }
                "ArrowRight" | "ArrowDown" => {
                    if !colors.is_empty() {
                        self.styles_focused_item = (self.styles_focused_item + 1).min(colors.len() - 1);
                        if let Some((tx, key)) = tx.zip(colors.get(self.styles_focused_item)) {
                            tx.focus(key.clone(), true);
                        }
                    }
                    return true;
                }
                "ArrowLeft" | "ArrowUp" => {
                    self.styles_focused_item = self.styles_focused_item.saturating_sub(1);
                    if let Some((tx, key)) = tx.zip(colors.get(self.styles_focused_item)) {
                        tx.focus(key.clone(), true);
                    }
                    return true;
                }
                "Backspace" | "Delete" => {
                    return true;
                }
                // Already entered: Enter presses the focused token, not the canvas's Enter.
                "Enter" => return false,
                _ => {}
            }
        }

        // Panel-local `I` shortcut (S279): closes panel from non-editable, non-combobox controls and returns focus to canvas.
        if in_panel {
            if !editable
                && !in_select_combobox
                && !event.ctrl_key
                && !event.meta_key
                && !event.alt_key
                && !event.shift_key
                && event.code == "KeyI"
            {
                self.set_panel(DesignPanelState { open: false, tab: self.panel.tab });
                self.focus_canvas(tx.as_deref_mut(), false);
                return true;
            }
            return false;
        }

        // A pen path takes Return and Esc as "that's all of it".
        if !editable && matches!(event.code.as_str(), "Escape" | "Enter") && self.finish_pen(false) {
            return true;
        }

        // Command-F (`Find a frame`).
        let cmd_mod = if self.is_mac { event.meta_key && !event.ctrl_key } else { event.ctrl_key && !event.meta_key };
        if cmd_mod && !event.shift_key && !event.alt_key && event.code == "KeyF" {
            return self.handle_find_shortcut("canvas", tx);
        }

        if self.presentation.is_some() {
            // The canvas's own keys (tools, zoom) do nothing while presenting.
            let Some(to) = presentation_key(event) else {
                return false;
            };
            self.step_presentation(to, tx);
            return true;
        }

        let platform = if self.is_mac { DesignKeyPlatform::Darwin } else { DesignKeyPlatform::Other };
        let Some(cmd) = resolve_design_canvas_key(event, DesignKeyContext { editable, platform }) else {
            return false;
        };

        match cmd {
            DesignCanvasCommand::Undo => {
                self.undo_page_text_or_canvas();
                true
            }
            DesignCanvasCommand::Redo => {
                self.redo_page_text_or_canvas();
                true
            }
            DesignCanvasCommand::Duplicate => {
                let Some(doc) = self.shown_doc() else {
                    return true;
                };
                if self.design_live
                    && self.selection.len() == 1
                    && let Some(only) = self.selection.iter().next().cloned()
                    && doc.frames.iter().any(|f| f.id == only && f.kind == DesignFrameKind::App)
                {
                    self.duplicate_app_page(&only);
                    return true;
                }
                if !self.selection.is_empty() {
                    let selected: Vec<String> = self.selection.iter().cloned().collect();
                    let sel_refs: Vec<&str> = selected.iter().map(String::as_str).collect();
                    let probe = duplicate_frames(&doc, &sel_refs, String::new);
                    if probe.doc.as_ref() == &doc && !probe.existing.is_empty() {
                        self.selection = probe.existing.into_iter().collect();
                        self.announce("Already on this page");
                        self.sync_effects();
                        return true;
                    }
                    let id_gen = Rc::clone(&self.id_gen);
                    self.sync.change(
                        Rc::new(move |current| {
                            let refs: Vec<&str> = selected.iter().map(String::as_str).collect();
                            duplicate_frames(current, &refs, || (id_gen.borrow_mut())()).doc.into_owned()
                        }),
                        true,
                    );
                    self.sync_effects();
                }
                true
            }
            DesignCanvasCommand::Delete => {
                if self.selection.is_empty() {
                    return false;
                }
                let ids: Vec<String> = self.selection.iter().cloned().collect();
                self.remove_frames(&ids);
                self.focus_canvas(tx.as_deref_mut(), false);
                true
            }
            DesignCanvasCommand::Enter => {
                if self.selection.len() != 1 {
                    return false;
                }
                let Some(id) = self.selection.iter().next().cloned() else {
                    return false;
                };
                let Some(doc) = self.shown_doc() else {
                    return false;
                };
                let Some(frame) = doc.frames.iter().find(|f| f.id == id) else {
                    return false;
                };
                if self.is_inspect_active() {
                    self.inspect.open_on(frame, InspectAsk::Root);
                    self.drain_inspect_effects(tx);
                    self.sync_effects();
                    return true;
                }
                match frame.kind {
                    DesignFrameKind::Note => {
                        self.auto_focus_note_id = Some(id.clone());
                        if let Some(tx) = tx {
                            tx.focus(format!("note-text-{id}"), true);
                        }
                        true
                    }
                    DesignFrameKind::Text | DesignFrameKind::Shape => {
                        self.start_text_edit(&id, tx);
                        true
                    }
                    DesignFrameKind::File | DesignFrameKind::Artifact | DesignFrameKind::App => {
                        self.entered = Some(id);
                        self.sync_effects();
                        true
                    }
                    DesignFrameKind::Styles => {
                        self.entered = Some(id.clone());
                        self.styles_focused_item = 0;
                        self.sync_effects();
                        // Its first section's item, or Draft DESIGN.md when the file is missing (S242).
                        if let Some((tx, node)) = tx.zip(self.styles_nodes.get(&id)) {
                            tx.focus(node.first_entry_focus_key(), true);
                        }
                        true
                    }
                    DesignFrameKind::Component => {
                        if frame.locked == Some(true) || self.stores.probes.borrow().frame_probe(&id).is_none() {
                            return false;
                        }
                        self.entered = Some(id);
                        self.sync_effects();
                        true
                    }
                    _ => false,
                }
            }
            DesignCanvasCommand::Rename => {
                if self.selection.len() != 1 {
                    return false;
                }
                if let Some(id) = self.selection.iter().next().cloned() {
                    self.start_rename_frame(&id, tx);
                    return true;
                }
                false
            }
            DesignCanvasCommand::AddNote => self.add_note(tx).is_some(),
            DesignCanvasCommand::Comment => {
                self.set_commenting(!self.commenting);
                true
            }
            DesignCanvasCommand::Panel => {
                let next = DesignPanelState { open: !self.panel.open, tab: self.panel.tab };
                self.set_panel(next);
                self.sync_effects();
                true
            }
            DesignCanvasCommand::Tidy => {
                if !self.design_live {
                    return false;
                }
                self.tidy();
                true
            }
            DesignCanvasCommand::CopyImage => {
                if !self.design_live || self.entered.is_some() || self.hidden || self.presentation.is_some() {
                    return false;
                }
                self.copy_image();
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::Tool(tool)) => {
                self.pick_canvas_tool(tool);
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::ToggleMinimap) => {
                self.minimap = !self.minimap;
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::ZoomIn) => {
                self.zoom_in();
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::ZoomOut) => {
                self.zoom_out();
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::ZoomReset) => {
                self.zoom_reset();
                true
            }
            DesignCanvasCommand::Canvas(CanvasCommand::FitView) => {
                self.fit_view(None);
                true
            }
            DesignCanvasCommand::FitSelection => {
                let sel: Vec<String> = self.selection.iter().cloned().collect();
                self.fit_view((!sel.is_empty()).then_some(sel.as_slice()));
                true
            }
            DesignCanvasCommand::Draw(dtool) => {
                self.pick_draw_tool(dtool);
                true
            }
            DesignCanvasCommand::Escape => {
                let inspect_owns_escape = self.is_inspect_active()
                    || self.inspect.inspector.is_some()
                    || self.inspect.measure.is_some()
                    || self.inspect.text_edit.is_some();
                if inspect_owns_escape && self.inspect.handle_escape() {
                    self.drain_inspect_effects(tx);
                    self.sync_effects();
                    return true;
                }
                if self.commenting {
                    self.commenting = false;
                } else if self.draw_tool.is_some() {
                    self.draw_tool = None;
                } else if self.entered.is_some() {
                    self.entered = None;
                } else if !self.selection.is_empty() {
                    self.selection.clear();
                } else {
                    return false;
                }
                self.sync_effects();
                true
            }
            DesignCanvasCommand::Inspect => {
                if !self.design_live {
                    return false;
                }
                self.toggle_inspect(tx);
                true
            }
        }
    }

    /// Returns the apps eligible for `Add ▸ Styles frame` (`styleableApps`).
    pub fn styleable_apps(&self) -> Vec<(String, String)> {
        let snapshot = self.ipc.borrow().apps_snapshot();
        if snapshot.target == DesignAppsTarget::None || snapshot.target == DesignAppsTarget::Unavailable {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for app in &snapshot.apps {
            if seen.insert(app.app_root.clone()) {
                let root_text = design_app_root_text(&app.app_root);
                let label = format!("{} · {root_text}", app.framework_label);
                out.push((app.app_root.clone(), label));
            }
        }
        for cand in &snapshot.candidates {
            if seen.insert(cand.app_root.clone()) {
                let root_text = design_app_root_text(&cand.app_root);
                let label = format!("{} · {root_text}", cand.framework_label);
                out.push((cand.app_root.clone(), label));
            }
        }
        out
    }

    /// Delivers a `designCanvas:updated` notification through the sync runtime and refreshes effects.
    pub fn emit_updated(&mut self, event: DesignCanvasUpdatedEvent) {
        self.sync.emit_updated(event);
        self.sync_effects();
    }

    /// Delivers an asynchronous `designCanvas:save` reply and advances any pending Styles-frame flush.
    pub fn deliver_save_reply(&mut self, req_id: u64, reply: DesignCanvasSaveReply) {
        self.sync.deliver_save_reply(req_id, reply);
        if let Some((ticket, app_root, page_at, flush_id)) = self.pending_place_styles_flush.clone()
            && let Some(saved) = self.sync.flush_result(flush_id)
        {
            self.pending_place_styles_flush = None;
            self.finish_place_styles_after_flush(ticket, &app_root, &page_at, saved);
        }
        self.sync_effects();
    }

    /// Returns the save error kind currently active on `sync`.
    pub fn save_error(&self) -> Option<DesignCanvasSaveError> {
        self.sync.view().save_error
    }

    /// Tracks an external `useFrameTokenSet` consumer for `app_root`.
    pub fn register_token_set_reader(&mut self, app_root: &str) {
        self.token_set_reads.insert(app_root.to_owned(), 1);
    }

    /// Returns how many times `useFrameTokenSet` read `DESIGN.md` for `app_root`.
    pub fn token_set_read_count(&self, app_root: &str) -> usize {
        self.token_set_reads.get(app_root).copied().unwrap_or(0)
    }

    /// Current live apps snapshot from the host IPC.
    pub fn apps_snapshot(&self) -> DesignAppsSnapshot {
        self.ipc.borrow().apps_snapshot()
    }
}

fn compute_resized_box(session: &FrameResizeDragSession, dx: f32, dy: f32, zoom: f64) -> (f64, f64) {
    let cdx = f64::from(dx) / zoom;
    let cdy = f64::from(dy) / zoom;
    match session.mode {
        AppResizeMode::Right => ((session.start_w + cdx).max(40.0), session.start_h),
        AppResizeMode::Left => ((session.start_w - cdx).max(40.0), session.start_h),
        AppResizeMode::Bottom => (session.start_w, (session.start_h + cdy).max(40.0)),
        AppResizeMode::Top => (session.start_w, (session.start_h - cdy).max(40.0)),
        AppResizeMode::Corner => ((session.start_w + cdx).max(40.0), (session.start_h + cdy).max(40.0)),
    }
}

fn read_panel_state(storage: &BTreeMap<String, String>, design_live: bool) -> DesignPanelState {
    let Some(raw) = storage.get(PANEL_STORAGE_KEY) else {
        return DesignPanelState::default();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return DesignPanelState::default();
    };
    let open = val.get("open").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let parsed_tab = val
        .get("tab")
        .and_then(serde_json::Value::as_str)
        .map(DesignPanelTab::parse)
        .unwrap_or(DesignPanelTab::Properties);
    let tab =
        if !design_live && parsed_tab == DesignPanelTab::Consistency { DesignPanelTab::Properties } else { parsed_tab };
    DesignPanelState { open, tab }
}

fn watched_paths_of(doc: &DesignCanvas) -> Vec<String> {
    let mut paths = Vec::new();
    for frame in &doc.frames {
        if matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::Image)
            && let Some(path) = frame.path.as_deref()
            && !paths.iter().any(|p: &String| p == path)
        {
            paths.push(path.to_owned());
        }
    }
    paths
}

/// Where a frame's page is on the pane: below the frame's title row, which scales with the canvas.
pub(crate) fn page_screen_rect(
    frame: &DesignFrame,
    (vx, vy, zoom): (f64, f64, f64),
) -> crate::nodes::shared::ScreenRect {
    let header = aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX as f64;
    crate::nodes::shared::ScreenRect {
        x: frame.x * zoom + vx,
        y: (frame.y + header) * zoom + vy,
        width: (frame.w * zoom).max(1.0),
        height: ((frame.h - header) * zoom).max(1.0),
    }
}

/// An Adopt plan from a host that answers only the plan.
pub(crate) fn adopt_plan_reply(plan: &AdoptPlan) -> DesignAdoptPlanReply {
    DesignAdoptPlanReply::Plan(adopt_plan_to_design(plan))
}

/// An Adopt answer from a host that answers only the file, revision and number.
pub(crate) fn adopt_result(reply: AppAdoptReply) -> DesignAdoptResult {
    match reply {
        AppAdoptReply::Adopted { revision, file, n } => DesignAdoptResult::Adopted(DesignAdoptSuccess {
            original: file,
            trashed: Vec::new(),
            original_frame_id: String::new(),
            removed: Vec::new(),
            revision,
            n,
        }),
        AppAdoptReply::Error(err) => {
            DesignAdoptResult::Error { error: parse_adopt_refusal(&err), plan: None, at: None, unrestored: Vec::new() }
        }
    }
}

fn adopt_plan_to_design(plan: &AdoptPlan) -> DesignAdoptPlan {
    let trashed: Vec<AdoptPlanTrashed> = plan
        .trashed_routes
        .iter()
        .map(|(route, file)| AdoptPlanTrashed { route: route.clone(), file: file.clone() })
        .collect();
    let frames = trashed.len();
    DesignAdoptPlan {
        n: plan.n,
        original: AdoptPlanFrame {
            frame_id: plan.original_frame_id.clone(),
            route: plan.original_route.clone(),
            file: plan.original_file.clone(),
        },
        direction: AdoptPlanFrame {
            frame_id: plan.direction_frame_id.clone(),
            route: plan.direction_route.clone(),
            file: plan.direction_file.clone(),
        },
        trashed,
        frames,
        views: 1,
    }
}

/// Main's wire code for a page copy or Trash refusal.
pub fn parse_page_action_error(code: &str) -> PageActionError {
    match code {
        "config-router" => PageActionError::ConfigRouter,
        "dynamic" => PageActionError::Dynamic,
        "layout" => PageActionError::Layout,
        "no-file" => PageActionError::NoFile,
        "several-files" => PageActionError::SeveralFiles,
        "special-files" => PageActionError::SpecialFiles,
        "relative-imports" => PageActionError::RelativeImports,
        "route-literal" => PageActionError::RouteLiteral,
        "too-many" => PageActionError::TooMany,
        "too-large" => PageActionError::TooLarge,
        "not-regular" => PageActionError::NotRegular,
        "truncated" => PageActionError::Truncated,
        "read-only" => PageActionError::ReadOnly,
        "not-found" => PageActionError::NotFound,
        "locked" => PageActionError::Locked,
        "full" => PageActionError::Full,
        "io" => PageActionError::Io,
        _ => PageActionError::Unavailable,
    }
}

/// Main's wire code for an Adopt refusal.
pub fn parse_adopt_refusal(code: &str) -> DesignAdoptRefusal {
    match code {
        "not-found" => DesignAdoptRefusal::NotFound,
        "not-direction" => DesignAdoptRefusal::NotDirection,
        "locked" => DesignAdoptRefusal::Locked,
        "convention" => DesignAdoptRefusal::Convention,
        "changed" => DesignAdoptRefusal::Changed,
        "io" => DesignAdoptRefusal::Io,
        "moved" => DesignAdoptRefusal::Moved,
        "config-router" => DesignAdoptRefusal::ConfigRouter,
        "dynamic" => DesignAdoptRefusal::Dynamic,
        "layout" => DesignAdoptRefusal::Layout,
        "no-file" => DesignAdoptRefusal::NoFile,
        "several-files" => DesignAdoptRefusal::SeveralFiles,
        "special-files" => DesignAdoptRefusal::SpecialFiles,
        "relative-imports" => DesignAdoptRefusal::RelativeImports,
        "route-literal" => DesignAdoptRefusal::RouteLiteral,
        "too-many" => DesignAdoptRefusal::TooMany,
        "too-large" => DesignAdoptRefusal::TooLarge,
        "not-regular" => DesignAdoptRefusal::NotRegular,
        "truncated" => DesignAdoptRefusal::Truncated,
        "read-only" => DesignAdoptRefusal::ReadOnly,
        _ => DesignAdoptRefusal::Unavailable,
    }
}

/// Converts a `rune::KeyEvent` into a canonical [`CanvasKeyEvent`] for canvas keyboard dispatch.
pub fn canvas_key_from_rune(ev: &rune::KeyEvent) -> CanvasKeyEvent {
    let (key, code, shift_implied) = match &ev.key {
        rune::Key::Backspace => ("Backspace".to_owned(), "Backspace".to_owned(), false),
        rune::Key::Delete => ("Delete".to_owned(), "Delete".to_owned(), false),
        rune::Key::Enter => ("Enter".to_owned(), "Enter".to_owned(), false),
        rune::Key::Escape => ("Escape".to_owned(), "Escape".to_owned(), false),
        rune::Key::Left => ("ArrowLeft".to_owned(), "ArrowLeft".to_owned(), false),
        rune::Key::Right => ("ArrowRight".to_owned(), "ArrowRight".to_owned(), false),
        rune::Key::Up => ("ArrowUp".to_owned(), "ArrowUp".to_owned(), false),
        rune::Key::Down => ("ArrowDown".to_owned(), "ArrowDown".to_owned(), false),
        rune::Key::Home => ("Home".to_owned(), "Home".to_owned(), false),
        rune::Key::End => ("End".to_owned(), "End".to_owned(), false),
        rune::Key::PageUp => ("PageUp".to_owned(), "PageUp".to_owned(), false),
        rune::Key::PageDown => ("PageDown".to_owned(), "PageDown".to_owned(), false),
        rune::Key::Function(n) => (format!("F{n}"), format!("F{n}"), false),
        rune::Key::Command(ch) => {
            if ch.is_ascii_alphabetic() {
                (ch.to_string(), format!("Key{}", ch.to_ascii_uppercase()), false)
            } else if ch.is_ascii_digit() {
                (ch.to_string(), format!("Digit{ch}"), false)
            } else {
                (ch.to_string(), ch.to_string(), false)
            }
        }
        rune::Key::Text(s) => match s.as_str() {
            "F2" => ("F2".to_owned(), "F2".to_owned(), false),
            "=" => ("=".to_owned(), "Equal".to_owned(), false),
            "+" => ("+".to_owned(), "Equal".to_owned(), true),
            "-" => ("-".to_owned(), "Minus".to_owned(), false),
            "!" => ("!".to_owned(), "Digit1".to_owned(), true),
            "@" => ("@".to_owned(), "Digit2".to_owned(), true),
            ")" => (")".to_owned(), "Digit0".to_owned(), true),
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) if ch.is_ascii_alphabetic() => {
                        (ch.to_string(), format!("Key{}", ch.to_ascii_uppercase()), ch.is_ascii_uppercase())
                    }
                    (Some(ch), None) if ch.is_ascii_digit() => (ch.to_string(), format!("Digit{ch}"), false),
                    _ => (other.to_owned(), other.to_owned(), false),
                }
            }
        },
        _ => (String::new(), String::new(), false),
    };
    CanvasKeyEvent {
        key,
        code,
        shift_key: ev.mods.shift || shift_implied,
        ctrl_key: ev.mods.ctrl,
        meta_key: ev.mods.cmd,
        alt_key: ev.mods.alt,
        repeat: false,
        is_composing: false,
    }
}

struct ShellAppNodePort {
    frame_id: String,
    chat_id: String,
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    events: Rc<RefCell<Vec<ShellNodePortEvent>>>,
}

impl AppNodePort for ShellAppNodePort {
    fn on_mount_request(&self, req: AppMountRequest) {
        self.events.borrow_mut().push(ShellNodePortEvent::AppMountRequested(req));
    }

    fn on_start_app(&self, chat_id: &str, app_root: &str) {
        self.ipc.borrow_mut().start_app(chat_id, app_root);
    }

    fn on_retry_app(&self, chat_id: &str, app_root: &str) {
        self.ipc.borrow_mut().retry_app(chat_id, app_root);
    }

    fn on_enter(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::EnterFrame(frame_id.to_owned()));
    }

    fn on_leave(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::LeaveFrame(frame_id.to_owned()));
    }

    fn on_open_in_browser(&self, url: &str) {
        self.ipc.borrow_mut().open_in_browser(url);
    }

    fn post_command(&self, payload: aiden_json::Value, origin: &str) {
        self.ipc.borrow_mut().post_frame_command(&self.frame_id, payload, Some(origin));
    }

    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.events.borrow_mut().push(ShellNodePortEvent::NodeCaptureRequested {
            kind: NodeCaptureKind::App,
            frame_id: self.frame_id.clone(),
            pending,
        });
    }

    fn write_clipboard(&self, text: &str) {
        self.ipc.borrow_mut().write_clipboard(text);
    }

    fn on_resize_start(&self, frame_id: &str, mode: AppResizeMode) {
        self.events.borrow_mut().push(ShellNodePortEvent::ResizeStart { frame_id: frame_id.to_owned(), mode });
    }

    fn on_color_scheme_patch(&self, scheme: Option<DesignColorScheme>) {
        self.events.borrow_mut().push(ShellNodePortEvent::ColorSchemePatch { frame_id: self.frame_id.clone(), scheme });
    }

    fn on_download(&self, frame_id: &str, format: DesignExportFormat) {
        self.ipc.borrow_mut().download(&self.chat_id, frame_id, format);
    }

    fn on_refused_toast(&self, toast: RefusedNavigationToast) {
        self.events.borrow_mut().push(ShellNodePortEvent::RefusedToast(toast));
    }

    fn on_point_used(&self, kind: &str) {
        self.ipc.borrow_mut().report_point_used(kind);
    }

    fn on_error_report(&self, report: AppFrameErrorReport) {
        self.ipc.borrow_mut().report_frame_error(&report);
    }
}

struct ShellComponentPort {
    frame_id: String,
    chat_id: String,
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    events: Rc<RefCell<Vec<ShellNodePortEvent>>>,
}

impl ComponentNodePort for ShellComponentPort {
    fn on_enter(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::EnterFrame(frame_id.to_owned()));
    }

    fn on_leave(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::LeaveFrame(frame_id.to_owned()));
    }

    fn on_color_scheme_patch(&self, patch: ComponentColorSchemePatch) {
        self.events
            .borrow_mut()
            .push(ShellNodePortEvent::ColorSchemePatch { frame_id: patch.frame_id, scheme: patch.color_scheme });
    }

    fn on_download(&self, frame_id: &str, format: DesignExportFormat) {
        self.ipc.borrow_mut().download(&self.chat_id, frame_id, format);
    }

    fn on_viewport_change(&self, frame_id: &str, viewport: AppViewport) {
        self.events.borrow_mut().push(ShellNodePortEvent::ViewportChange { frame_id: frame_id.to_owned(), viewport });
    }

    fn on_start_board(&self, chat_id: &str, app_root: &str) {
        self.ipc.borrow_mut().start_board(chat_id, app_root);
    }

    fn on_retry_board(&self, chat_id: &str, app_root: &str) {
        self.ipc.borrow_mut().start_board(chat_id, app_root);
    }

    fn on_duplicate(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::DuplicateFrame(frame_id.to_owned()));
    }

    fn on_remove(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::RemoveFrame(frame_id.to_owned()));
    }

    fn on_check_consistency(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::CheckConsistency(frame_id.to_owned()));
    }

    fn on_mount_request(&self, chat_id: &str, frame_id: &str, mount_token: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::ComponentMountRequested {
            chat_id: chat_id.to_owned(),
            frame_id: frame_id.to_owned(),
            mount_token: mount_token.to_owned(),
        });
    }

    fn post_command(&self, payload: aiden_json::Value, origin: &str) {
        self.ipc.borrow_mut().post_frame_command(&self.frame_id, payload, Some(origin));
    }

    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.events.borrow_mut().push(ShellNodePortEvent::NodeCaptureRequested {
            kind: NodeCaptureKind::Component,
            frame_id: self.frame_id.clone(),
            pending,
        });
    }

    fn write_clipboard(&self, text: &str) {
        self.ipc.borrow_mut().write_clipboard(text);
    }

    fn on_refused_toast(&self, toast: RefusedNavigationToast) {
        self.events.borrow_mut().push(ShellNodePortEvent::RefusedToast(toast));
    }

    fn on_error_report(&self, report: AppFrameErrorReport) {
        self.ipc.borrow_mut().report_frame_error(&report);
    }
}

struct ShellStylesNodePort {
    frame_id: String,
    app_root: String,
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    events: Rc<RefCell<Vec<ShellNodePortEvent>>>,
}

impl StylesNodePort for ShellStylesNodePort {
    fn on_enter(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::EnterFrame(frame_id.to_owned()));
    }

    fn on_leave(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::LeaveFrame(frame_id.to_owned()));
    }

    fn on_remove(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::RemoveFrame(frame_id.to_owned()));
    }

    fn on_refresh_read(&self) {
        self.events
            .borrow_mut()
            .push(ShellNodePortEvent::StylesDesignSystemRequest { app_root: self.app_root.clone() });
    }

    fn on_design_system_request(&self, _chat_id: &str, app_root: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::StylesDesignSystemRequest { app_root: app_root.to_owned() });
    }

    fn on_live_vars_request(&self, req: LiveVarsRequest) {
        self.events
            .borrow_mut()
            .push(ShellNodePortEvent::StylesLiveVarsRequest { styles_frame_id: self.frame_id.clone(), req });
    }

    fn on_activate_component_ref(&self, activation: ComponentCardActivation) {
        self.events
            .borrow_mut()
            .push(ShellNodePortEvent::StylesActivateComponentRef { app_root: self.app_root.clone(), activation });
    }

    fn on_toast(&self, message: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::Toast(message.to_owned()));
    }

    fn on_point_used(&self, point: &str) {
        self.ipc.borrow_mut().report_point_used(point);
    }
}

struct ShellFileNodePort {
    frame_id: String,
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    events: Rc<RefCell<Vec<ShellNodePortEvent>>>,
}

impl FileNodePort for ShellFileNodePort {
    fn on_enter(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::EnterFrame(frame_id.to_owned()));
    }

    fn on_missing(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::FileMissing(frame_id.to_owned()));
    }

    fn on_remove(&self, frame_id: &str) {
        self.events.borrow_mut().push(ShellNodePortEvent::RemoveFrame(frame_id.to_owned()));
    }

    fn on_edit_message(&self, message: &DesignBridgeMessage) {
        self.events
            .borrow_mut()
            .push(ShellNodePortEvent::FileEditMessage { frame_id: self.frame_id.clone(), message: message.clone() });
    }

    fn post_command(&self, payload: aiden_json::Value) {
        self.ipc.borrow_mut().post_frame_command(&self.frame_id, payload, None);
    }

    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.events.borrow_mut().push(ShellNodePortEvent::NodeCaptureRequested {
            kind: NodeCaptureKind::File,
            frame_id: self.frame_id.clone(),
            pending,
        });
    }
}

struct ShellFontMeasurer {
    ipc: Rc<RefCell<dyn DesignCanvasIpc>>,
    override_measurer: Rc<RefCell<Option<Box<dyn FontMeasurer>>>>,
}

impl FontMeasurer for ShellFontMeasurer {
    fn measure(&mut self, font: &str, text: &str) -> Result<f64, String> {
        if let Some(custom) = self.override_measurer.borrow_mut().as_mut() {
            return custom.measure(font, text);
        }
        self.ipc.borrow_mut().measure_font(font, text)
    }
}
