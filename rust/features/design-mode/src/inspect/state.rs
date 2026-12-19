//! Design Inspect controller and canvas interaction state machine (`renderer/design/design-inspect.tsx`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::bridge_messages::{DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::{AddCommentInput, DesignCommentPlace, add_comment, comment_label};
use aiden_design_core::design_tokens::{InspectRowJudgement, judge_inspect_values, token_sources_line};
use aiden_design_core::element_chips::{DesignChip, TextEditChipResult, element_chip_label};
use aiden_design_core::inspect_values::{
    DesignElementBrief, DesignGaps, DesignInspectedElement, ElementReferenceInput, InspectCommand, InspectReply,
    InspectStep, element_reference, measure_gaps, to_parent_gaps,
};
use aiden_design_core::measures::{
    DesignMeasureEnd, DesignMeasureInput, DesignMeasureRelation, KeepMeasureResult, keep_measure,
};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, DesignRect};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_ui::layers::{LayerKind, LayerStack};
use aiden_ui::toast::{ToastKind, ToastSpec, ToastStack};

use crate::frame_helpers::frame_probe::{
    FrameCommand, FrameEvent, FrameProbeKind, FrameProbeRegistry, FrameReply, ProbeRegistrationId,
};

use super::chips::{
    APP_TEXT_EDIT_ENTER_MS, APP_TEXT_EDIT_FINISH_MS, AddChipOutcome, AppTextEditSession, CHIP_STORE_FULL_MESSAGE,
    ChipRoom, DesignElementChipTicket, ElementChipStore, ResolvedSource, TEXT_EDIT_ADDED, TEXT_EDIT_TOO_LONG,
    TextEditPhase, build_text_edit_chip, chip_of, next_inspect_chip_id, source_text,
};
use super::geometry::{BoxRect, MeasureSegment, clip_box, clip_segment, element_comment_place, measure_segments};
use super::tokens::{
    DesignSystemReply, FrameTokenCache, FrameTokenConfig, FrameTokenController, FrameTokenState, ReadyFrameTokens,
    design_md_note,
};
use super::{SharedProbes, SharedTokenCache};

/// How long a page has to answer before the popover says so (`INSPECT_REPLY_TIMEOUT_MS`).
pub const INSPECT_REPLY_TIMEOUT_MS: f64 = 2000.0;

pub const NOTHING_THERE: &str = "Nothing to inspect there.";
pub const NOT_LIVE: &str = "This frame isn't live. Zoom in to 25% or more, or bring it into view.";
pub const NOT_RUNNING: &str = "Start the app to inspect this frame.";
pub const NO_ANSWER: &str = "The page didn't answer.";
pub const NO_SOURCE: &str = "Source not found in the app's files.";
pub const KEEP_HINT: &str = "Hold ⌥ over another element to measure it first.";

/// Fixed announcement for each [`KeepMeasureResult`].
pub fn keep_measure_message(result: KeepMeasureResult) -> &'static str {
    match result {
        KeepMeasureResult::Kept => "Kept the measurement",
        KeepMeasureResult::Already => "That measurement is already kept",
        KeepMeasureResult::FullFrame => "This frame has 20 measurements. Remove one first.",
        KeepMeasureResult::FullPage => "This page has 100 measurements. Remove one first.",
        KeepMeasureResult::Gone => "That frame can't keep measurements now.",
    }
}

/// Fixed announcement when stepping hits an end (`STEP_ENDS`).
pub fn step_end_message(step: InspectStep) -> &'static str {
    match step {
        InspectStep::Parent => "No parent",
        InspectStep::Child => "No children",
        InspectStep::Previous => "No previous element",
        InspectStep::Next => "No next element",
    }
}

/// Display label for an inspected element: its component, else its tag (`inspectedLabel`).
pub fn inspected_label(element: &DesignInspectedElement) -> &str {
    element.source.as_ref().and_then(|s| s.component.as_deref()).unwrap_or(element.tag.as_str())
}

/// Active canvas tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DesignTool {
    /// Select / move frames (`V`).
    #[default]
    Select,
    /// Pan canvas (`H`).
    Hand,
    /// Draw rectangle (`R`).
    DrawRect,
    /// Place comment pin (`C`).
    Comment,
    /// Inspect elements (`X`).
    Inspect,
}

/// Reason the inspector closed (governs `inspect-clear` and canvas focus return).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CloseReason {
    /// Plain dismissal (Escape, pane click, reload, app stop, hidden, tool change).
    #[default]
    Plain,
    /// Switched to Comment dialog on this element.
    Comment,
    /// Edit text took over: page keeps its selection and focus moves to iframe.
    Edit,
}

/// What the inspector asks the page (`InspectAsk`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InspectAsk {
    /// Inspect element at page CSS px `(x, y)`.
    At { x: f64, y: f64 },
    /// Inspect the frame's first element.
    Root,
    /// Step in a DOM direction.
    Step(InspectStep),
}

/// Current state of the inspector popover (`Inspector` in `design-inspect.tsx`).
#[derive(Debug, Clone, PartialEq)]
pub struct InspectorPopoverState {
    /// Frame id being inspected.
    pub frame_id: String,
    /// Non-live explanation when the frame cannot be inspected live.
    pub not_live: Option<String>,
    /// Currently inspected element, if answered.
    pub element: Option<DesignInspectedElement>,
    /// `None` while main is resolving `elementSource`; `Some(None)` if unresolved; `Some(Some(s))` if resolved.
    pub source: Option<Option<ResolvedSource>>,
    /// True while a request is in flight.
    pub pending: bool,
    /// True after a request timed out / failed.
    pub error: bool,
}

/// Active `⌥` measurement from the selected element (`Measure`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveMeasure {
    /// Frame id being measured.
    pub frame_id: String,
    /// Target rect in document CSS px.
    pub target: DesignRect,
    /// Computed gaps in whole CSS px.
    pub gaps: DesignGaps,
    /// True when target contains selected element.
    pub contains: bool,
    /// Optional target brief for `⌥S` keep.
    pub element: Option<DesignElementBrief>,
}

/// Placed screen-space geometry for the outline and `⌥` measure overlay (`Placed`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMeasureOverlay {
    /// Selected box in screen coords.
    pub selected: BoxRect,
    /// Target box in screen coords.
    pub target: BoxRect,
    /// Target highlight box clipped to canvas region.
    pub tint: Option<BoxRect>,
    /// Clipped dimension segments.
    pub segments: Vec<MeasureSegment>,
    /// Gaps value.
    pub gaps: DesignGaps,
}

/// Recorded IPC call to `designCanvas:elementSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementSourceRequest {
    /// Unique call id.
    pub id: u64,
    /// Chat id.
    pub chat_id: String,
    /// Frame id.
    pub frame_id: String,
    /// Raw page-reported path.
    pub path: String,
    /// Optional line number.
    pub line: Option<i64>,
    /// Optional base (`"workspace"`).
    pub base: Option<String>,
}

/// Recorded IPC call to `designCanvas:capture`.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureRequest {
    /// Unique call id.
    pub id: u64,
    /// Screen capture rect `(x, y, width, height)`.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Recorded IPC call to `designCanvas:designSystem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemRequest {
    /// Unique call id.
    pub id: u64,
    /// Chat id.
    pub chat_id: String,
    /// App root folder.
    pub app_root: String,
    /// Target frame id & token generation for correlation.
    pub frame_id: String,
    pub generation: u64,
}

/// Recorded `designCanvas:pointUsed` telemetry event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointUsedCall {
    /// Chat id.
    pub chat_id: String,
    /// `"inspect"`, `"ask"`, or `"comment"`.
    pub action: String,
}

/// Active new-comment draft dialog opened either from the Inspector's Comment button or the C tool.
#[derive(Debug, Clone, PartialEq)]
pub struct CommentDraft {
    /// Placement on frame or canvas.
    pub place: DesignCommentPlace,
    /// Context label shown in the box (`Pricing › section`).
    pub context_label: String,
    /// Draft text in the textarea.
    pub note: String,
    /// True when opened from the Inspector's `Comment` button (counts `point_used("comment")` on save).
    pub from_inspector: bool,
}

/// Pending chip-add waiting on capture or source resolution.
#[derive(Debug, Clone, PartialEq)]
struct PendingChipAdd {
    capture_id: u64,
    chat_id: String,
    workspace_id: String,
    ticket: DesignElementChipTicket,
    chip: DesignChip,
    is_text_edit: bool,
}

/// Parameters for capturing a chip crop and completing the add.
struct CaptureChipInput<'a> {
    chat_id: String,
    workspace_id: String,
    ticket: DesignElementChipTicket,
    frame_id: &'a str,
    rect: &'a DesignRect,
    chip: DesignChip,
    is_text_edit: bool,
}

/// Pending `⇧-click` inspect waiting on page reply.
#[derive(Debug, Clone, PartialEq)]
struct PendingShiftClick {
    request_id: String,
    frame_id: String,
    chat_id: String,
    workspace_id: String,
    ticket: DesignElementChipTicket,
}

/// Pending source lookup waiting for `resolve_element_source_reply`.
#[derive(Debug, Clone, PartialEq)]
struct PendingSourceLookup {
    call_id: u64,
    cache_key: String,
    frame_id: String,
    inspect_request_id: Option<String>,
}

/// Focus target requested by the inspect state machine for Rune's `Tx::focus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusTarget {
    /// Focus the inspector popover summary heading (`h2`).
    InspectorSummary,
    /// Return focus to the canvas region only if focus was lost (still inside inspector or unset).
    CanvasIfLost,
    /// Focus the entered app frame's iframe (Edit text).
    AppIframe(String),
    /// Focus the New comment dialog's textarea.
    CommentTextarea,
}

/// Key event metadata for window-level `Alt` and `⌥S` handling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowKeyInput {
    /// True if focus/target is an editable control (e.g. composer textarea).
    pub editable_target: bool,
    /// True if Ctrl is held.
    pub ctrl: bool,
    /// True if Meta / Cmd is held.
    pub meta: bool,
    /// True if Shift is held.
    pub shift: bool,
    /// True if Alt / Option is held.
    pub alt: bool,
    /// True for key repeat.
    pub repeat: bool,
    /// True during IME composition.
    pub composing: bool,
}

struct SettledProbeOutcome {
    request_id: String,
    frame_id: String,
    reply: Option<FrameReply>,
}

fn extract_inspect_reply(reply: Option<FrameReply>) -> Option<InspectReply> {
    match reply? {
        FrameReply::Inspect(r)
        | FrameReply::App(AppBridgeMessage::Inspect(r))
        | FrameReply::Design(DesignBridgeMessage::Inspect(r)) => Some(r),
        _ => None,
    }
}

/// Complete Design Inspect & Canvas integration state.
pub struct DesignInspectState {
    /// Owning chat id.
    pub chat_id: String,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Feature flag (`AIDEN_DESIGN_LIVE`).
    pub design_live: bool,
    /// Whether the canvas region is hidden behind the stacked Chat pane.
    pub hidden: bool,
    /// Whether the canvas wrapper has `inert` (behind stacked Chat pane).
    pub canvas_inert: bool,
    /// Canvas screen bounding rect (used to clip outline, measure overlay, and captures).
    pub canvas_rect: BoxRect,
    /// Current canvas document.
    pub doc: DesignCanvas,
    /// Undo history stack (prior canvas snapshots).
    pub undo_stack: Vec<DesignCanvas>,
    /// Saved canvas snapshots (`designCanvas:save`).
    pub saved_docs: Vec<DesignCanvas>,
    /// Measurements kept since the host last looked (frame, measurement), for its own document.
    pub kept_inputs: Vec<(String, DesignMeasureInput)>,
    /// Set of live frame ids.
    pub live: BTreeSet<String>,
    /// Active canvas tool.
    pub tool: DesignTool,
    /// Currently selected frame id on the canvas.
    pub selected_frame_id: Option<String>,
    /// Currently entered frame id (iframe is NOT inert while entered).
    pub entered_frame_id: Option<String>,
    /// The frame Inspect itself just entered (`Some(Some(id))`) or left (`Some(None)`), for the canvas to follow.
    pub entered_moved: Option<Option<String>>,
    /// Active inspector popover state.
    pub inspector: Option<InspectorPopoverState>,
    /// Active `⌥` measurement.
    pub measure: Option<ActiveMeasure>,
    /// Active comment draft dialog.
    pub comment_draft: Option<CommentDraft>,
    /// Polite live-region announcement text.
    pub announcement: String,
    /// Toast stack (used for 9th-chip refusal & copy errors).
    pub toasts: ToastStack,
    /// Overlay layer stack (`Modal`, `Menu`, `Popover`).
    pub layers: LayerStack,
    /// Shared canonical live frame probe registry & request correlation.
    pub probes: SharedProbes,
    /// Shared canonical element chip store.
    pub chips: ElementChipStore,
    /// Active inline text-edit session (Phase 4b).
    pub text_edit: Option<AppTextEditSession>,
    /// Token set state for the currently inspected frame (Phase 5a), backed by [`FrameTokenController`].
    pub tokens: FrameTokenState,
    /// Shared canonical token & scan cache (invalidated by `invalidate_design_system_reads`).
    pub token_cache: SharedTokenCache,
    /// Clipboard writes (`Copy reference`, source copy).
    pub clipboard: Vec<String>,
    /// Recorded `designCanvas:pointUsed` calls.
    pub point_used_calls: Vec<PointUsedCall>,
    /// Recorded `designCanvas:elementSource` calls.
    pub element_source_calls: Vec<ElementSourceRequest>,
    /// Recorded `designCanvas:capture` calls.
    pub capture_calls: Vec<CaptureRequest>,
    /// Recorded `designCanvas:designSystem` calls.
    pub design_system_calls: Vec<DesignSystemRequest>,
    /// Logical host clock in ms.
    pub now_ms: f64,
    /// When `true`, the host shell owns ticking the shared `probes` clock (`CS-7`).
    pub shared_clock_owned_by_host: bool,
    /// True while a screenshot capture is in flight (hides outline/popover).
    pub capturing: bool,
    /// Pending focus transition to apply on next Rune frame.
    pub pending_focus: Option<FocusTarget>,
    /// Whether `Alt` (`⌥`) is currently held for measuring.
    pub alt_held: bool,

    // Internal tracking fields
    used_this_activation: bool,
    current_inspect_request: Option<String>,
    last_inspect_ask: Option<(String, InspectAsk)>,
    close_reason: CloseReason,
    hovered_frame: Option<String>,
    pending_hover: Option<(String, f64, f64)>,
    last_pointer: Option<(String, f64, f64)>,
    pending_measure_move: Option<(String, f64, f64)>,
    current_measure_request: Option<String>,
    pending_shift_clicks: BTreeMap<String, PendingShiftClick>,
    pending_captures: BTreeMap<u64, PendingChipAdd>,
    source_cache: BTreeMap<String, ResolvedSource>,
    pending_source_lookups: BTreeMap<u64, PendingSourceLookup>,
    settled_queue: Rc<RefCell<Vec<SettledProbeOutcome>>>,
    token_controller: Option<FrameTokenController>,
    token_controller_id: u64,
    pending_design_system: BTreeMap<u64, (u64, u64)>,
    next_call_id: u64,
    next_request_seq: u64,
    next_comment_id: u64,
    next_measure_id: u64,
}

impl DesignInspectState {
    /// Construct a new inspect state for `chat_id` / `workspace_id` with `doc` and fresh
    /// canonical stores.
    pub fn new(chat_id: impl Into<String>, workspace_id: impl Into<String>, doc: DesignCanvas) -> Self {
        Self::with_chip_store(chat_id, workspace_id, doc, ElementChipStore::new())
    }

    /// Construct a new inspect state sharing the canonical [`ElementChipStore`] handle.
    pub fn with_chip_store(
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        doc: DesignCanvas,
        chips: ElementChipStore,
    ) -> Self {
        Self::with_shared_stores(
            chat_id,
            workspace_id,
            doc,
            chips,
            Rc::new(RefCell::new(FrameProbeRegistry::new())),
            Rc::new(RefCell::new(FrameTokenCache::new())),
        )
    }

    /// Construct a new inspect state sharing the canvas's canonical [`ElementChipStore`],
    /// [`FrameProbeRegistry`], and [`FrameTokenCache`].
    pub fn with_shared_stores(
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        doc: DesignCanvas,
        chips: ElementChipStore,
        probes: SharedProbes,
        token_cache: SharedTokenCache,
    ) -> Self {
        Self {
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            design_live: true,
            hidden: false,
            canvas_inert: false,
            canvas_rect: BoxRect::from_xywh(0.0, 0.0, 1000.0, 800.0),
            doc,
            undo_stack: Vec::new(),
            saved_docs: Vec::new(),
            kept_inputs: Vec::new(),
            live: BTreeSet::new(),
            tool: DesignTool::Select,
            selected_frame_id: None,
            entered_frame_id: None,
            entered_moved: None,
            inspector: None,
            measure: None,
            comment_draft: None,
            announcement: String::new(),
            toasts: ToastStack::new(),
            layers: LayerStack::new(),
            probes,
            chips,
            text_edit: None,
            tokens: FrameTokenState::Unavailable,
            token_cache,
            clipboard: Vec::new(),
            point_used_calls: Vec::new(),
            element_source_calls: Vec::new(),
            capture_calls: Vec::new(),
            design_system_calls: Vec::new(),
            now_ms: 0.0,
            shared_clock_owned_by_host: false,
            capturing: false,
            pending_focus: None,
            alt_held: false,
            used_this_activation: false,
            current_inspect_request: None,
            last_inspect_ask: None,
            close_reason: CloseReason::Plain,
            hovered_frame: None,
            pending_hover: None,
            last_pointer: None,
            pending_measure_move: None,
            current_measure_request: None,
            pending_shift_clicks: BTreeMap::new(),
            pending_captures: BTreeMap::new(),
            source_cache: BTreeMap::new(),
            pending_source_lookups: BTreeMap::new(),
            settled_queue: Rc::new(RefCell::new(Vec::new())),
            token_controller: None,
            token_controller_id: 0,
            pending_design_system: BTreeMap::new(),
            next_call_id: 0,
            next_request_seq: 0,
            next_comment_id: 0,
            next_measure_id: 0,
        }
    }

    fn next_request_id(&mut self, prefix: &str) -> String {
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        format!("{prefix}-{}", self.next_request_seq)
    }

    fn has_probe(&self, frame_id: &str) -> bool {
        self.probes.borrow().frame_probe(frame_id).is_some()
    }

    fn probe_kind(&self, frame_id: &str) -> Option<FrameProbeKind> {
        self.probes.borrow().frame_probe(frame_id).map(|p| p.kind)
    }

    fn probe_page_key(&self, frame_id: &str) -> Option<String> {
        self.probes.borrow().frame_probe(frame_id).map(|p| p.page_key.clone())
    }

    fn probe_page_point(&self, frame_id: &str, client_x: f64, client_y: f64) -> Option<[f64; 2]> {
        let f = {
            let probes = self.probes.borrow();
            Rc::clone(&probes.frame_probe(frame_id)?.page_point)
        };
        f(client_x, client_y)
    }

    fn probe_screen_rect(&self, frame_id: &str, rect: &DesignRect) -> Option<BoxRect> {
        let f = {
            let probes = self.probes.borrow();
            Rc::clone(&probes.frame_probe(frame_id)?.screen_rect)
        };
        let sr = f(*rect)?;
        Some(BoxRect::from_xywh(sr.x, sr.y, sr.width, sr.height))
    }

    fn post_to_probe(&self, frame_id: &str, command: FrameCommand) -> bool {
        let post = {
            let probes = self.probes.borrow();
            probes.frame_probe(frame_id).map(|p| Rc::clone(&p.post))
        };
        if let Some(post) = post {
            post(command);
            true
        } else {
            false
        }
    }

    fn post_hover_at(&self, frame_id: &str, x: f64, y: f64) {
        let cmd = match self.probe_kind(frame_id) {
            Some(FrameProbeKind::File) => FrameCommand::Design(DesignBridgeCommand::HoverAt { x, y, wide: None }),
            Some(FrameProbeKind::App) => FrameCommand::App(AppBridgeCommand::HoverAt { x, y, wide: None }),
            None => return,
        };
        let _ = self.post_to_probe(frame_id, cmd);
    }

    fn post_hover_clear(&self, frame_id: &str) {
        let cmd = match self.probe_kind(frame_id) {
            Some(FrameProbeKind::File) => FrameCommand::Design(DesignBridgeCommand::HoverClear { clear: true }),
            Some(FrameProbeKind::App) => FrameCommand::App(AppBridgeCommand::HoverClear { clear: true }),
            None => return,
        };
        let _ = self.post_to_probe(frame_id, cmd);
    }

    fn send_probe_request(&mut self, frame_id: &str, command: FrameCommand, timeout_ms: u64) -> Option<String> {
        if !self.has_probe(frame_id) {
            return None;
        }
        let request_id = command.request_id()?.to_owned();
        let queue = Rc::clone(&self.settled_queue);
        let req_id_cb = request_id.clone();
        let fid_cb = frame_id.to_owned();
        let _ = self.probes.borrow_mut().request_from_frame_with_callback(
            frame_id,
            command,
            timeout_ms,
            Some(Box::new(move |reply| {
                queue.borrow_mut().push(SettledProbeOutcome { request_id: req_id_cb, frame_id: fid_cb, reply });
            })),
        );
        Some(request_id)
    }

    /// True when Inspect tool is active.
    pub fn inspect_active(&self) -> bool {
        self.tool == DesignTool::Inspect
    }

    /// True when the inspector popover is open and visible (not hidden behind Chat).
    pub fn popover_open(&self) -> bool {
        self.inspect_active() && self.inspector.is_some() && !self.hidden
    }

    /// Whether frames can be dragged on the canvas (`false` while inspecting).
    pub fn frames_draggable(&self) -> bool {
        !self.inspect_active()
    }

    /// Whether the iframe for `frame_id` is currently `inert` (`true` unless entered).
    pub fn iframe_is_inert(&self, frame_id: &str) -> bool {
        self.entered_frame_id.as_deref() != Some(frame_id)
    }

    /// Frame id currently being measured with `⌥`, if any (`measuringFrameId`).
    pub fn measuring_frame_id(&self) -> Option<&str> {
        self.measure.as_ref().map(|m| m.frame_id.as_str())
    }

    /// Lookup a frame in `doc.frames`.
    pub fn frame(&self, frame_id: &str) -> Option<&DesignFrame> {
        self.doc.frames.iter().find(|f| f.id == frame_id)
    }

    /// Whether `frame` can be inspected (`app`, `component`, or `file`).
    pub fn is_inspectable(frame: &DesignFrame) -> bool {
        matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component | DesignFrameKind::File)
    }

    /// Not-live explanation text for `frame` (`notLiveText`).
    pub fn not_live_text(&self, frame: &DesignFrame) -> &'static str {
        if matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component) && self.live.contains(&frame.id) {
            NOT_RUNNING
        } else {
            NOT_LIVE
        }
    }

    /// Announce a polite live-region message (repeats still trigger announcement via NBSP toggle).
    pub fn announce(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        if self.announcement == text {
            self.announcement = format!("{text}\u{00a0}");
        } else {
            self.announcement = text.to_owned();
        }
    }

    /// Record a `designCanvas:pointUsed` call.
    fn point_used(&mut self, action: &str) {
        self.point_used_calls.push(PointUsedCall { chat_id: self.chat_id.clone(), action: action.to_owned() });
    }

    /// Switch active canvas tool.
    pub fn set_tool(&mut self, next: DesignTool) {
        if next == DesignTool::Inspect && !self.design_live {
            return;
        }
        let was_inspect = self.tool == DesignTool::Inspect;
        self.tool = next;
        if was_inspect && next != DesignTool::Inspect {
            self.used_this_activation = false;
            self.close_inspector(CloseReason::Plain);
            self.clear_hover();
            self.release_alt();
        }
    }

    /// Activate or deactivate Inspect tool.
    pub fn set_inspect_active(&mut self, active: bool) {
        if active {
            self.set_tool(DesignTool::Inspect);
        } else if self.tool == DesignTool::Inspect {
            self.set_tool(DesignTool::Select);
        }
    }

    /// Handle canvas-level tool shortcut keys (`X`, `C`, `V`, `H`, `R`, `Enter`, `Escape`, `Delete`, `Cmd+Z`).
    /// Returns `true` if the key was handled.
    pub fn handle_canvas_key(&mut self, key: &str, cmd_or_ctrl: bool) -> bool {
        if cmd_or_ctrl && key.eq_ignore_ascii_case("z") {
            return self.undo();
        }
        match key {
            "x" | "X" => {
                if !self.design_live {
                    return false;
                }
                self.set_tool(DesignTool::Inspect);
                true
            }
            "c" | "C" => {
                self.set_tool(DesignTool::Comment);
                true
            }
            "v" | "V" => {
                self.set_tool(DesignTool::Select);
                true
            }
            "h" | "H" => {
                self.set_tool(DesignTool::Hand);
                true
            }
            "r" | "R" => {
                self.set_tool(DesignTool::DrawRect);
                true
            }
            "Enter" if self.inspect_active() => {
                if let Some(frame_id) = self.selected_frame_id.clone()
                    && let Some(frame) = self.frame(&frame_id).cloned()
                    && Self::is_inspectable(&frame)
                {
                    self.open_on(&frame, InspectAsk::Root);
                }
                true
            }
            "Escape" => self.handle_escape(),
            "Delete" | "Backspace" => {
                if let Some(frame_id) = self.selected_frame_id.clone() {
                    self.remove_frame(&frame_id);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Handle Escape: closes comment draft, else inspector popover (returning focus to canvas if lost),
    /// else leaves Inspect tool.
    pub fn handle_escape(&mut self) -> bool {
        if self.comment_draft.is_some() {
            self.comment_draft = None;
            return true;
        }
        if self.inspector.is_some() {
            self.close_inspector(CloseReason::Plain);
            return true;
        }
        if self.entered_frame_id.is_some() {
            self.leave_entered_frame();
            return true;
        }
        if self.inspect_active() {
            self.set_inspect_active(false);
            return true;
        }
        false
    }

    /// Remove a frame from `doc.frames`, closing the inspector if it was open on that frame.
    pub fn remove_frame(&mut self, frame_id: &str) {
        self.doc.frames.retain(|f| f.id != frame_id);
        if self.selected_frame_id.as_deref() == Some(frame_id) {
            self.selected_frame_id = None;
        }
        if self.inspector.as_ref().is_some_and(|i| i.frame_id == frame_id) {
            self.close_inspector(CloseReason::Plain);
        }
        if self.entered_frame_id.as_deref() == Some(frame_id) {
            self.entered_frame_id = None;
            self.text_edit = None;
        }
    }

    /// Hide or unhide the canvas behind the stacked Chat pane.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        if hidden {
            self.close_inspector(CloseReason::Plain);
            self.clear_hover();
            self.release_alt();
        }
    }

    /// Update the canvas bounding rect (e.g. window resize or divider drag).
    pub fn set_canvas_rect(&mut self, rect: BoxRect) {
        self.canvas_rect = rect;
    }

    /// Update the live set of frames; closes an open live inspector if its frame left `live`
    /// or has no probe (including while still waiting on the first inspect).
    pub fn set_live(&mut self, live: BTreeSet<String>) {
        self.live = live;
        self.check_open_live_validity();
    }

    /// Unregister a frame's probe (e.g. app server stopped) and close any live inspector on it.
    pub fn unregister_probe(&mut self, frame_id: &str, reg_id: ProbeRegistrationId) {
        self.probes.borrow_mut().unregister_frame_probe(frame_id, reg_id);
        self.poll();
        self.check_open_live_validity();
    }

    fn check_open_live_validity(&mut self) {
        let Some(open) = &self.inspector else {
            return;
        };
        if open.not_live.is_some() {
            return;
        }
        let frame_id = open.frame_id.clone();
        if !self.live.contains(&frame_id) || !self.has_probe(&frame_id) {
            self.close_inspector(CloseReason::Plain);
        }
    }

    /// Close the inspector popover.
    pub fn close_inspector(&mut self, reason: CloseReason) {
        let Some(open) = self.inspector.take() else {
            return;
        };
        self.close_reason = reason;
        self.current_inspect_request = None;
        self.last_inspect_ask = None;
        self.release_alt();
        self.unmount_token_controller();
        if reason != CloseReason::Edit {
            let _ = self.post_to_probe(&open.frame_id, FrameCommand::Inspect(InspectCommand::InspectClear));
        }
        if reason == CloseReason::Plain {
            self.pending_focus = Some(FocusTarget::CanvasIfLost);
        }
    }

    /// Clear any pending or active hover highlight on a frame.
    pub fn clear_hover(&mut self) {
        self.pending_hover = None;
        if let Some(frame_id) = self.hovered_frame.take() {
            self.post_hover_clear(&frame_id);
        }
    }

    /// Stop `⌥` measuring without releasing `alt_held`.
    pub fn stop_measuring(&mut self) {
        self.pending_measure_move = None;
        self.current_measure_request = None;
        self.measure = None;
    }

    /// Release `⌥` and clear measuring.
    pub fn release_alt(&mut self) {
        self.alt_held = false;
        self.stop_measuring();
    }

    /// Pointer moved over frame `frame_id` at screen coordinates `(client_x, client_y)`.
    pub fn on_node_mouse_move(&mut self, frame_id: &str, client_x: f64, client_y: f64, alt_key: bool) {
        if !self.inspect_active() {
            return;
        }
        let inspectable_live = self.frame(frame_id).is_some_and(Self::is_inspectable)
            && self.live.contains(frame_id)
            && self.has_probe(frame_id);
        if !inspectable_live {
            self.last_pointer = None;
            self.clear_hover();
            self.stop_measuring();
            return;
        }
        self.last_pointer = Some((frame_id.to_owned(), client_x, client_y));
        if self.alt_held && !alt_key {
            self.release_alt();
        } else if self.alt_held {
            self.schedule_measure_at(frame_id, client_x, client_y);
        }
        self.pending_hover = Some((frame_id.to_owned(), client_x, client_y));
    }

    /// Pointer left a frame node.
    pub fn on_node_mouse_leave(&mut self) {
        self.last_pointer = None;
        self.clear_hover();
        self.stop_measuring();
    }

    /// Flush coalesced animation-frame hover and measure requests (mirrors `requestAnimationFrame`).
    pub fn flush_animation_frame(&mut self) {
        if let Some((frame_id, cx, cy)) = self.pending_hover.take() {
            if let Some(prev) = self.hovered_frame.as_deref()
                && prev != frame_id
            {
                let prev = prev.to_owned();
                self.post_hover_clear(&prev);
            }
            self.hovered_frame = Some(frame_id.clone());
            if let Some([px, py]) = self.probe_page_point(&frame_id, cx, cy) {
                self.post_hover_at(&frame_id, px, py);
            } else {
                self.post_hover_clear(&frame_id);
            }
        }
        if let Some((frame_id, cx, cy)) = self.pending_measure_move.take() {
            self.execute_measure_at(&frame_id, cx, cy);
        }
    }

    fn schedule_measure_at(&mut self, frame_id: &str, client_x: f64, client_y: f64) {
        let same_frame =
            self.inspector.as_ref().is_some_and(|open| open.element.is_some() && open.frame_id == frame_id);
        if !self.alt_held || !same_frame || !self.has_probe(frame_id) {
            self.stop_measuring();
            return;
        }
        self.pending_measure_move = Some((frame_id.to_owned(), client_x, client_y));
    }

    fn execute_measure_at(&mut self, frame_id: &str, client_x: f64, client_y: f64) {
        let same_frame =
            self.inspector.as_ref().is_some_and(|open| open.element.is_some() && open.frame_id == frame_id);
        if !self.alt_held || !same_frame {
            self.stop_measuring();
            return;
        }
        let Some([px, py]) = self.probe_page_point(frame_id, client_x, client_y) else {
            self.stop_measuring();
            return;
        };
        let request_id = self.next_request_id("measure");
        self.current_measure_request = Some(request_id.clone());
        let _ = self.send_probe_request(
            frame_id,
            FrameCommand::Inspect(InspectCommand::MeasureAt { request_id, x: px, y: py }),
            INSPECT_REPLY_TIMEOUT_MS as u64,
        );
    }

    /// Click on a canvas frame node at `(client_x, client_y)`.
    /// In Select mode, selects the frame. In Comment mode, opens a C-tool comment draft.
    /// In Inspect mode, inspects (or `⇧-click` adds a chip without opening the popover).
    pub fn on_node_click(&mut self, frame_id: &str, client_x: f64, client_y: f64, shift_key: bool) -> bool {
        let Some(frame) = self.frame(frame_id).cloned() else {
            return false;
        };
        if self.tool == DesignTool::Comment {
            self.open_canvas_comment_draft(&frame, client_x, client_y);
            return true;
        }
        if !self.inspect_active() {
            self.selected_frame_id = Some(frame.id);
            return false;
        }
        if !Self::is_inspectable(&frame) {
            self.close_inspector(CloseReason::Plain);
            return true;
        }
        let has_probe = self.live.contains(&frame.id) && self.has_probe(&frame.id);
        let point = if has_probe { self.probe_page_point(&frame.id, client_x, client_y) } else { None };
        // A live frame's header, outside its page: nothing to inspect, with or without ⇧.
        if has_probe && point.is_none() {
            return true;
        }
        if shift_key {
            if !has_probe {
                self.announce(self.not_live_text(&frame));
                return true;
            }
            if let Some([px, py]) = point {
                let ticket = self.chips.ticket(&self.chat_id);
                let request_id = self.next_request_id("shift-inspect");
                self.pending_shift_clicks.insert(
                    request_id.clone(),
                    PendingShiftClick {
                        request_id: request_id.clone(),
                        frame_id: frame.id.clone(),
                        chat_id: self.chat_id.clone(),
                        workspace_id: self.workspace_id.clone(),
                        ticket,
                    },
                );
                let _ = self.send_probe_request(
                    &frame.id,
                    FrameCommand::Inspect(InspectCommand::InspectAt { request_id, x: px, y: py }),
                    INSPECT_REPLY_TIMEOUT_MS as u64,
                );
            }
            return true;
        }
        let ask = match point {
            Some([px, py]) => InspectAsk::At { x: px, y: py },
            None => InspectAsk::Root,
        };
        self.open_on(&frame, ask);
        true
    }

    /// Click on empty canvas pane.
    pub fn on_pane_click(&mut self) -> bool {
        if !self.inspect_active() {
            return false;
        }
        self.close_inspector(CloseReason::Plain);
        true
    }

    /// Open the inspector on `frame` with `ask`.
    pub fn open_on(&mut self, frame: &DesignFrame, ask: InspectAsk) {
        if !self.live.contains(&frame.id) || !self.has_probe(&frame.id) {
            self.current_inspect_request = None;
            self.last_inspect_ask = None;
            self.unmount_token_controller();
            self.inspector = Some(InspectorPopoverState {
                frame_id: frame.id.clone(),
                not_live: Some(self.not_live_text(frame).to_owned()),
                element: None,
                source: None,
                pending: false,
                error: false,
            });
            self.pending_focus = Some(FocusTarget::InspectorSummary);
            return;
        }
        let switching_frame = self.inspector.as_ref().is_some_and(|open| open.frame_id != frame.id);
        if switching_frame && let Some(prev_id) = self.inspector.as_ref().map(|o| o.frame_id.clone()) {
            let _ = self.post_to_probe(&prev_id, FrameCommand::Inspect(InspectCommand::InspectClear));
        }
        let was_closed = self.inspector.is_none();
        let next = match &self.inspector {
            Some(prev) if prev.frame_id == frame.id && prev.not_live.is_none() => {
                InspectorPopoverState { pending: true, error: false, ..prev.clone() }
            }
            _ => InspectorPopoverState {
                frame_id: frame.id.clone(),
                not_live: None,
                element: None,
                source: None,
                pending: true,
                error: false,
            },
        };
        self.inspector = Some(next);
        if was_closed || switching_frame {
            self.pending_focus = Some(FocusTarget::InspectorSummary);
            self.mount_token_controller(frame);
        }
        self.run_inspect(&frame.id, ask);
    }

    fn run_inspect(&mut self, frame_id: &str, ask: InspectAsk) {
        let request_id = self.next_request_id("inspect");
        self.current_inspect_request = Some(request_id.clone());
        self.last_inspect_ask = Some((frame_id.to_owned(), ask));
        if let Some(open) = &mut self.inspector
            && open.frame_id == frame_id
        {
            open.pending = true;
            open.error = false;
        }
        let cmd = match ask {
            InspectAsk::At { x, y } => InspectCommand::InspectAt { request_id, x, y },
            InspectAsk::Root => InspectCommand::InspectRoot { request_id },
            InspectAsk::Step(step) => InspectCommand::InspectStep { request_id, step },
        };
        let _ = self.send_probe_request(frame_id, FrameCommand::Inspect(cmd), INSPECT_REPLY_TIMEOUT_MS as u64);
    }

    /// Retry the last timed-out inspect or step command (`Try again`).
    pub fn retry_inspect(&mut self) {
        if let Some((frame_id, ask)) = self.last_inspect_ask.clone() {
            self.run_inspect(&frame_id, ask);
        }
    }

    /// Step in DOM direction (`ArrowUp`/`ArrowDown`/`ArrowLeft`/`ArrowRight` or step buttons).
    pub fn step(&mut self, direction: InspectStep) {
        let Some(open) = &self.inspector else {
            return;
        };
        let Some(element) = &open.element else {
            return;
        };
        let can = element.steps.is_some_and(|s| match direction {
            InspectStep::Parent => s.parent,
            InspectStep::Child => s.child,
            InspectStep::Previous => s.previous,
            InspectStep::Next => s.next,
        });
        if !can {
            self.announce(step_end_message(direction));
            return;
        }
        let frame_id = open.frame_id.clone();
        self.run_inspect(&frame_id, InspectAsk::Step(direction));
    }

    /// Poll settled probe callbacks, `FrameTokenController` invalidations/replies, and live validity.
    pub fn poll(&mut self) {
        self.drain_settled_probe_outcomes();
        let _ = self.sync_token_invalidation();
        self.poll_token_controller();
        self.check_open_live_validity();
    }

    /// Deliver a reply from a live frame probe.
    pub fn deliver_reply(&mut self, frame_id: &str, page_key: &str, reply: FrameReply) {
        self.probes.borrow_mut().deliver_frame_reply(frame_id, page_key, reply);
        self.poll();
    }

    /// Deliver an event from a live frame (`ready`, `hmr`, `scroll`, `edit-start`, `edit-end`, `scheme`).
    pub fn deliver_event(&mut self, frame_id: &str, event: FrameEvent) {
        if let FrameEvent::Ready { ref page_key } = event {
            self.probes.borrow_mut().set_probe_page_key(frame_id, page_key.clone());
        }
        self.probes.borrow_mut().deliver_frame_event(frame_id, event.clone());
        self.note_event(frame_id, &event);
    }

    /// Takes an event the shared registry already delivered.
    pub fn note_event(&mut self, frame_id: &str, event: &FrameEvent) {
        self.drain_settled_probe_outcomes();

        // Invalidate cached source paths on HMR or Ready.
        if matches!(event, FrameEvent::Hmr | FrameEvent::Ready { .. }) {
            let prefix = format!("{frame_id}\n");
            self.source_cache.retain(|k, _| !k.starts_with(&prefix));
        }

        // Open inspector responds to Ready (closes) and forwards HMR/Scheme to FrameTokenController.
        if self.inspector.as_ref().is_some_and(|i| i.frame_id == frame_id) {
            match event {
                FrameEvent::Ready { .. } => {
                    self.close_inspector(CloseReason::Plain);
                }
                _ => {
                    if let Some(ctrl) = &mut self.token_controller {
                        let mut probes = self.probes.borrow_mut();
                        let mut cache = self.token_cache.borrow_mut();
                        ctrl.on_frame_event(frame_id, event, &mut probes, &mut cache);
                        self.tokens = ctrl.state().clone();
                    }
                }
            }
        }

        // Text edit session handling (Phase 4b).
        self.handle_text_edit_event(frame_id, event);
        self.poll();
    }

    /// Handle an `escape` message posted by an entered live app frame.
    pub fn on_frame_escape(&mut self, frame_id: &str) {
        if self.entered_frame_id.as_deref() == Some(frame_id) {
            self.leave_entered_frame();
        }
    }

    /// Advance the logical clock by `ms`, settling timed-out probe requests, text-edit deadlines,
    /// and HMR token re-reads.
    pub fn advance_ms(&mut self, ms: f64) {
        self.now_ms += ms;
        let delta = ms.max(0.0).round() as u64;
        if !self.shared_clock_owned_by_host {
            self.probes.borrow_mut().tick(delta);
        }

        if let Some(session) = &self.text_edit
            && let Some(deadline) = session.deadline_ms
            && deadline <= self.now_ms
        {
            self.text_edit = None;
        }

        if let Some(ctrl) = &mut self.token_controller {
            let mut probes = self.probes.borrow_mut();
            let mut cache = self.token_cache.borrow_mut();
            ctrl.tick(delta, &mut probes, &mut cache);
            self.tokens = ctrl.state().clone();
        }

        self.poll();
    }

    fn drain_settled_probe_outcomes(&mut self) {
        let settled: Vec<SettledProbeOutcome> = self.settled_queue.borrow_mut().drain(..).collect();
        for item in settled {
            let inspect_reply = extract_inspect_reply(item.reply);

            // 1. Shift-click inspect
            if let Some(shift) = self.pending_shift_clicks.remove(&item.request_id) {
                if self.chips.ticket(&shift.chat_id) != shift.ticket {
                    continue;
                }
                match inspect_reply {
                    Some(InspectReply::Inspected { element: Some(el), .. }) => {
                        self.start_add_element_chip(
                            shift.chat_id,
                            shift.workspace_id,
                            shift.ticket,
                            &shift.frame_id,
                            *el,
                            None,
                        );
                    }
                    Some(InspectReply::Inspected { element: None, .. }) => {
                        self.announce(NOTHING_THERE);
                    }
                    _ => {
                        self.announce(NO_ANSWER);
                    }
                }
                continue;
            }

            // 2. Active inspector request
            if self.current_inspect_request.as_deref() == Some(item.request_id.as_str()) {
                let open_matches = self.inspector.as_ref().is_some_and(|o| o.frame_id == item.frame_id);
                if !open_matches {
                    continue;
                }
                match inspect_reply {
                    Some(InspectReply::Inspected { element: Some(el), .. }) => {
                        let has_path = el.source.as_ref().and_then(|s| s.path.as_deref()).is_some();
                        let label = inspected_label(&el).to_owned();
                        self.stop_measuring();
                        self.inspector = Some(InspectorPopoverState {
                            frame_id: item.frame_id.clone(),
                            not_live: None,
                            element: Some(*el.clone()),
                            source: if has_path { None } else { Some(None) },
                            pending: false,
                            error: false,
                        });
                        self.announce(format!("Inspecting {label}"));
                        if !self.used_this_activation {
                            self.used_this_activation = true;
                            self.point_used("inspect");
                        }
                        if has_path {
                            self.request_element_source(&item.frame_id, &el, Some(item.request_id.clone()));
                        }
                    }
                    Some(InspectReply::Inspected { element: None, .. }) => {
                        let has_existing = self.inspector.as_ref().is_some_and(|o| o.element.is_some());
                        if has_existing {
                            if let Some(open) = &mut self.inspector {
                                open.pending = false;
                            }
                        } else {
                            self.close_inspector(CloseReason::Plain);
                            self.announce(NOTHING_THERE);
                        }
                    }
                    _ => {
                        if let Some(open) = &mut self.inspector {
                            open.pending = false;
                            open.error = true;
                        }
                        self.announce(NO_ANSWER);
                    }
                }
                continue;
            }

            // 3. Measure-at reply
            if self.current_measure_request.as_deref() == Some(item.request_id.as_str()) {
                if !self.alt_held {
                    continue;
                }
                match inspect_reply {
                    Some(InspectReply::Measured { target: Some(target), contains, element, .. }) => {
                        if let Some(open) = &self.inspector
                            && open.frame_id == item.frame_id
                            && let Some(selected) = &open.element
                        {
                            let gaps = measure_gaps(&selected.rect, &target, contains);
                            self.measure =
                                Some(ActiveMeasure { frame_id: item.frame_id, target, gaps, contains, element });
                        } else {
                            self.measure = None;
                        }
                    }
                    _ => {
                        self.measure = None;
                    }
                }
            }
        }
    }

    // ── Element source resolution ──

    fn source_cache_key(&self, frame_id: &str, element: &DesignInspectedElement) -> Option<String> {
        let source = element.source.as_ref()?;
        let path = source.path.as_deref()?;
        let page_key = self.probe_page_key(frame_id).unwrap_or_default();
        let line = source.line.map_or_else(String::new, |l| l.to_string());
        let base = source.base.map_or("", |_| "workspace");
        Some(format!("{frame_id}\n{page_key}\n{path}\n{line}\n{base}"))
    }

    fn request_element_source(
        &mut self,
        frame_id: &str,
        element: &DesignInspectedElement,
        inspect_request_id: Option<String>,
    ) {
        let Some(source) = element.source.as_ref() else {
            return;
        };
        let Some(path) = source.path.as_deref() else {
            return;
        };
        let Some(cache_key) = self.source_cache_key(frame_id, element) else {
            return;
        };
        if let Some(hit) = self.source_cache.get(&cache_key).cloned() {
            if let Some(open) = &mut self.inspector
                && open.frame_id == frame_id
                && self.current_inspect_request == inspect_request_id
            {
                open.source = Some(Some(hit));
            }
            return;
        }
        self.next_call_id += 1;
        let call_id = self.next_call_id;
        self.element_source_calls.push(ElementSourceRequest {
            id: call_id,
            chat_id: self.chat_id.clone(),
            frame_id: frame_id.to_owned(),
            path: path.to_owned(),
            line: source.line,
            base: source.base.map(|_| "workspace".to_owned()),
        });
        self.pending_source_lookups.insert(
            call_id,
            PendingSourceLookup { call_id, cache_key, frame_id: frame_id.to_owned(), inspect_request_id },
        );
    }

    /// Deliver the main-process reply for an `elementSource` call.
    /// Only resolved hits are cached; misses/errors are dropped from cache so a later HMR retries.
    pub fn resolve_element_source(&mut self, call_id: u64, resolved: Option<ResolvedSource>) {
        let Some(lookup) = self.pending_source_lookups.remove(&call_id) else {
            return;
        };
        if let Some(ref hit) = resolved {
            self.source_cache.insert(lookup.cache_key, hit.clone());
        }
        if let Some(open) = &mut self.inspector
            && open.frame_id == lookup.frame_id
            && self.current_inspect_request == lookup.inspect_request_id
        {
            open.source = Some(resolved);
        }
    }

    // ── Ask Aiden / Chip add ──

    /// Click "Ask Aiden" in the inspector popover.
    pub fn ask_aiden(&mut self) {
        let Some(open) = &self.inspector else {
            return;
        };
        let Some(element) = open.element.clone() else {
            return;
        };
        let frame_id = open.frame_id.clone();
        let resolved = open.source.clone().flatten();
        let ticket = self.chips.ticket(&self.chat_id);
        self.start_add_element_chip(
            self.chat_id.clone(),
            self.workspace_id.clone(),
            ticket,
            &frame_id,
            element,
            resolved,
        );
    }

    fn start_add_element_chip(
        &mut self,
        chat_id: String,
        workspace_id: String,
        ticket: DesignElementChipTicket,
        frame_id: &str,
        element: DesignInspectedElement,
        source: Option<ResolvedSource>,
    ) {
        if self.chips.ticket(&chat_id) != ticket {
            return;
        }
        let Some(frame) = self.frame(frame_id).cloned() else {
            return;
        };
        let resolved = source
            .or_else(|| self.source_cache_key(frame_id, &element).and_then(|k| self.source_cache.get(&k).cloned()));
        let chip_id = next_inspect_chip_id("el");
        let chip = DesignChip::Element(chip_of(chip_id, &frame, &element, resolved.as_ref()));
        let room = self.chips.room(&chat_id, &workspace_id, &chip);
        if room != ChipRoom::Room {
            self.announce_chip_refused(room);
            return;
        }
        self.begin_capture_for_chip(CaptureChipInput {
            chat_id,
            workspace_id,
            ticket,
            frame_id,
            rect: &element.rect,
            chip,
            is_text_edit: false,
        });
    }

    fn announce_chip_refused(&mut self, room: ChipRoom) {
        match room {
            ChipRoom::Already | ChipRoom::Replace => self.announce("Already in your message"),
            ChipRoom::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
                let _ = self.toasts.push(
                    ToastSpec {
                        kind: ToastKind::Info,
                        title: CHIP_STORE_FULL_MESSAGE.to_owned(),
                        ..ToastSpec::default()
                    },
                    48.0,
                    self.now_ms,
                );
            }
            ChipRoom::Room => {}
        }
    }

    fn begin_capture_for_chip(&mut self, input: CaptureChipInput<'_>) {
        let CaptureChipInput { chat_id, workspace_id, ticket, frame_id, rect, chip, is_text_edit } = input;
        let Some(screen) = self.probe_screen_rect(frame_id, rect) else {
            self.finish_chip_add(chat_id, workspace_id, ticket, chip, None, is_text_edit);
            return;
        };
        let pad = 8.0;
        let x = self.canvas_rect.left.max(screen.left - pad);
        let y = self.canvas_rect.top.max(screen.top - pad);
        let width = self.canvas_rect.right.min(screen.right + pad) - x;
        let height = self.canvas_rect.bottom.min(screen.bottom + pad) - y;
        if width < 4.0 || height < 4.0 {
            self.finish_chip_add(chat_id, workspace_id, ticket, chip, None, is_text_edit);
            return;
        }
        self.next_call_id += 1;
        let capture_id = self.next_call_id;
        self.capturing = true;
        self.capture_calls.push(CaptureRequest { id: capture_id, x, y, width, height });
        self.pending_captures
            .insert(capture_id, PendingChipAdd { capture_id, chat_id, workspace_id, ticket, chip, is_text_edit });
    }

    /// Deliver the screenshot capture result for `capture_id`.
    pub fn resolve_capture(&mut self, capture_id: u64, data_url: Option<&str>) {
        let Some(pending) = self.pending_captures.remove(&capture_id) else {
            return;
        };
        if self.pending_captures.is_empty() {
            self.capturing = false;
        }
        self.finish_chip_add(
            pending.chat_id,
            pending.workspace_id,
            pending.ticket,
            pending.chip,
            data_url,
            pending.is_text_edit,
        );
    }

    fn finish_chip_add(
        &mut self,
        chat_id: String,
        workspace_id: String,
        ticket: DesignElementChipTicket,
        chip: DesignChip,
        data_url: Option<&str>,
        is_text_edit: bool,
    ) {
        if self.chips.ticket(&chat_id) != ticket {
            return;
        }
        let label = match &chip {
            DesignChip::Element(c) => element_chip_label(c),
            _ => String::new(),
        };
        let added = self.chips.add(&chat_id, &workspace_id, chip, data_url, Some(ticket));
        match added {
            AddChipOutcome::Stale => {}
            AddChipOutcome::Added => {
                self.point_used("ask");
                if is_text_edit {
                    self.announce(TEXT_EDIT_ADDED);
                } else {
                    self.announce(format!("Added {label} to your message"));
                }
            }
            AddChipOutcome::Replaced => {
                if is_text_edit {
                    self.announce(TEXT_EDIT_ADDED);
                } else {
                    self.announce("Already in your message");
                }
            }
            AddChipOutcome::Already => {
                if is_text_edit {
                    self.announce(CHIP_STORE_FULL_MESSAGE);
                    let _ = self.toasts.push(
                        ToastSpec {
                            kind: ToastKind::Info,
                            title: CHIP_STORE_FULL_MESSAGE.to_owned(),
                            ..ToastSpec::default()
                        },
                        48.0,
                        self.now_ms,
                    );
                } else {
                    self.announce("Already in your message");
                }
            }
            AddChipOutcome::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
                let _ = self.toasts.push(
                    ToastSpec {
                        kind: ToastKind::Info,
                        title: CHIP_STORE_FULL_MESSAGE.to_owned(),
                        ..ToastSpec::default()
                    },
                    48.0,
                    self.now_ms,
                );
            }
        }
    }

    /// Clear design element chips (simulates design mode turning off).
    pub fn clear_chips(&mut self) {
        self.chips.clear(&self.chat_id);
    }

    // ── Copy reference & Copy source ──

    /// One-line element reference for the currently inspected element (`Copy reference`).
    pub fn current_reference(&self) -> String {
        let Some(open) = &self.inspector else {
            return String::new();
        };
        let Some(element) = &open.element else {
            return String::new();
        };
        let Some(frame) = self.frame(&open.frame_id) else {
            return String::new();
        };
        let source = open.source.as_ref().and_then(|s| source_text(s.as_ref()));
        let place = match frame.kind {
            DesignFrameKind::App => frame.route.clone().unwrap_or_else(|| "/".to_owned()),
            DesignFrameKind::Component => match (&frame.component_file, &frame.export_name) {
                (Some(cf), Some(en)) => format!("{cf} · {en}"),
                _ => frame.path.clone().unwrap_or_else(|| frame.title.clone()),
            },
            _ => frame.path.clone().unwrap_or_else(|| frame.title.clone()),
        };
        let viewport = match frame.kind {
            DesignFrameKind::App | DesignFrameKind::Component => {
                let vp = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
                Some((vp.width as f64, vp.height as f64))
            }
            _ => None,
        };
        element_reference(ElementReferenceInput {
            component: element.source.as_ref().and_then(|s| s.component.as_deref()),
            source: source.as_deref(),
            selector: &element.selector,
            place: &place,
            viewport,
        })
    }

    /// Copy the one-line reference to clipboard.
    pub fn copy_reference(&mut self) {
        let reference = self.current_reference();
        if !reference.is_empty() {
            self.clipboard.push(reference);
            self.announce("Copied the reference");
        }
    }

    /// Copy the resolved source `path:line` to clipboard.
    pub fn copy_source(&mut self) {
        let Some(text) = self.inspector.as_ref().and_then(|o| o.source.as_ref()).and_then(|s| source_text(s.as_ref()))
        else {
            return;
        };
        self.clipboard.push(text.clone());
        self.announce(format!("Copied {text}"));
    }

    // ── Comment from inspector (S125, S127) ──

    /// Click "Comment" in the inspector popover.
    pub fn comment_from_inspector(&mut self) {
        let Some(open) = &self.inspector else {
            return;
        };
        let Some(element) = open.element.clone() else {
            return;
        };
        let frame_id = open.frame_id.clone();
        let source = open.source.clone().flatten();
        let Some(frame) = self.frame(&frame_id).cloned() else {
            return;
        };
        let scroll = self.probes.borrow().frame_scroll(&frame_id);
        let place = element_comment_place(&frame, &element, source_text(source.as_ref()), scroll);
        let context_label = format!("{} › {}", frame.title, element.tag);
        self.close_inspector(CloseReason::Comment);
        self.tool = DesignTool::Comment;
        self.comment_draft = Some(CommentDraft { place, context_label, note: String::new(), from_inspector: true });
        self.pending_focus = Some(FocusTarget::CommentTextarea);
    }

    fn open_canvas_comment_draft(&mut self, frame: &DesignFrame, client_x: f64, client_y: f64) {
        let place = DesignCommentPlace::OnFrame {
            frame_id: frame.id.clone(),
            x: (client_x - frame.x).clamp(0.0, frame.w),
            y: (client_y - frame.y).clamp(0.0, frame.h),
            anchor: None,
        };
        self.comment_draft = Some(CommentDraft {
            place,
            context_label: frame.title.clone(),
            note: String::new(),
            from_inspector: false,
        });
        self.pending_focus = Some(FocusTarget::CommentTextarea);
    }

    /// Update the comment draft textarea text.
    pub fn set_comment_draft_note(&mut self, note: impl Into<String>) {
        if let Some(draft) = &mut self.comment_draft {
            draft.note = note.into();
        }
    }

    /// Save the active comment draft to `doc.comments`, recording `point_used("comment")` only
    /// when it originated from the Inspector.
    pub fn save_comment_draft(&mut self) -> bool {
        let Some(draft) = self.comment_draft.take() else {
            return false;
        };
        self.next_comment_id += 1;
        let id = format!("comment-{}", self.next_comment_id);
        let page_id = match &draft.place {
            DesignCommentPlace::OnFrame { frame_id, .. } => {
                self.frame(frame_id).map_or_else(|| "page-1".to_owned(), |f| f.page_id.clone())
            }
            DesignCommentPlace::OnCanvas { .. } => "page-1".to_owned(),
        };
        let next = add_comment(
            &self.doc,
            AddCommentInput {
                id,
                place: draft.place,
                note: draft.note,
                created_at: "2026-12-01T00:00:00.000Z".to_owned(),
                page_id,
                chat_id: self.chat_id.clone(),
                queued: true,
                marks: None,
            },
        );
        if let Some(updated) = next {
            self.commit_doc(updated, true);
            if draft.from_inspector {
                self.point_used("comment");
            }
            return true;
        }
        false
    }

    /// Cancel the active comment draft without saving or counting telemetry.
    pub fn cancel_comment_draft(&mut self) {
        self.comment_draft = None;
    }

    /// Human-readable label of the most recently saved comment.
    pub fn latest_comment_label(&self) -> Option<String> {
        self.doc.comments.last().map(|c| comment_label(&self.doc, c))
    }

    // ── Window Alt / ⌥S handling (S121, S197) ──

    fn is_measure_guarded(&self, input: WindowKeyInput) -> bool {
        input.editable_target
            || self.canvas_inert
            || self.layers.has_open_matching(|l| matches!(l.kind, LayerKind::Modal | LayerKind::Menu))
    }

    /// Handle window `keydown` for bare `Alt` (`"Alt"`) and `⌥S` (`"KeyS"`).
    /// Returns `true` if `event.preventDefault()` should be called.
    pub fn on_window_keydown(&mut self, code_or_key: &str, input: WindowKeyInput) -> bool {
        if !self.popover_open() {
            return false;
        }
        if code_or_key == "KeyS" && input.alt {
            if input.ctrl
                || input.meta
                || input.shift
                || input.repeat
                || input.composing
                || self.is_measure_guarded(input)
            {
                return false;
            }
            self.keep_shown_measure();
            return true;
        }
        let bare_alt = code_or_key == "Alt" && !input.ctrl && !input.meta && !input.shift;
        if !bare_alt || input.composing || self.is_measure_guarded(input) {
            return false;
        }
        if !self.alt_held {
            self.alt_held = true;
            if let Some((frame_id, cx, cy)) = self.last_pointer.clone() {
                self.schedule_measure_at(&frame_id, cx, cy);
            }
        }
        true
    }

    /// Handle window `keyup` for `Alt`. Always clears `alt_held` so Alt never sticks.
    /// Returns `true` if `event.preventDefault()` should be called.
    pub fn on_window_keyup(&mut self, code_or_key: &str, input: WindowKeyInput) -> bool {
        if !self.popover_open() || code_or_key != "Alt" {
            return false;
        }
        self.release_alt();
        let bare_alt = !input.ctrl && !input.meta && !input.shift;
        bare_alt && !self.is_measure_guarded(input)
    }

    /// Handle window `blur`: clears `alt_held` so Alt never sticks.
    pub fn on_window_blur(&mut self) {
        self.release_alt();
    }

    // ── Phase 4c: Keep measurement (S197, S207) ──

    /// `⌥S`: keep the active hovered measurement on its frame.
    pub fn keep_shown_measure(&mut self) {
        let Some(open) = &self.inspector else {
            self.announce(KEEP_HINT);
            return;
        };
        let (Some(selected), Some(shown)) = (&open.element, &self.measure) else {
            self.announce(KEEP_HINT);
            return;
        };
        let Some(target_brief) = &shown.element else {
            self.announce(KEEP_HINT);
            return;
        };
        if shown.frame_id != open.frame_id {
            self.announce(KEEP_HINT);
            return;
        }
        let frame_id = open.frame_id.clone();
        let input = DesignMeasureInput {
            from: DesignMeasureEnd {
                selector: selected.selector.clone(),
                tag: selected.tag.clone(),
                text: selected.text.clone(),
                rect: selected.rect,
            },
            to: DesignMeasureEnd {
                selector: target_brief.selector.clone(),
                tag: target_brief.tag.clone(),
                text: target_brief.text.clone(),
                rect: shown.target,
            },
            relation: if shown.contains { DesignMeasureRelation::Inside } else { DesignMeasureRelation::Apart },
            gaps: shown.gaps.clone(),
        };
        self.keep_measure_on_frame(&frame_id, &input);
    }

    /// Click "Keep this measurement" on the `To parent` row.
    pub fn keep_to_parent(&mut self) {
        let Some(open) = &self.inspector else {
            return;
        };
        let Some(element) = &open.element else {
            return;
        };
        let (Some(parent), Some(parent_rect), Some(gaps)) =
            (&element.parent, element.parent_rect, to_parent_gaps(element))
        else {
            return;
        };
        let frame_id = open.frame_id.clone();
        let input = DesignMeasureInput {
            from: DesignMeasureEnd {
                selector: element.selector.clone(),
                tag: element.tag.clone(),
                text: element.text.clone(),
                rect: element.rect,
            },
            to: DesignMeasureEnd {
                selector: parent.selector.clone(),
                tag: parent.tag.clone(),
                text: parent.text.clone(),
                rect: parent_rect,
            },
            relation: DesignMeasureRelation::Inside,
            gaps,
        };
        self.keep_measure_on_frame(&frame_id, &input);
    }

    fn keep_measure_on_frame(&mut self, frame_id: &str, input: &DesignMeasureInput) {
        self.next_measure_id += 1;
        let id = format!("m-{}", self.next_measure_id);
        let (next, result) = keep_measure(&self.doc, frame_id, input, &id, "2026-12-01T00:00:00.000Z");
        if result == KeepMeasureResult::Kept {
            self.kept_inputs.push((frame_id.to_owned(), input.clone()));
            self.commit_doc(next, true);
        }
        self.announce(keep_measure_message(result));
    }

    /// Commit a new document, optionally pushing an undo step, and record a save.
    pub fn commit_doc(&mut self, mut next: DesignCanvas, record_undo: bool) {
        if record_undo {
            self.undo_stack.push(self.doc.clone());
        }
        next.revision = self.doc.revision + 1;
        self.doc = next.clone();
        self.saved_docs.push(next);
    }

    /// Undo the last recorded canvas edit (`Cmd+Z` / `Ctrl+Z`).
    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        self.doc = previous.clone();
        self.saved_docs.push(previous);
        true
    }

    // ── Phase 4b: Edit text (S163, S171, S187, S189) ──

    /// Whether the "Edit text" button should be shown for the currently inspected element.
    pub fn can_edit_text(&self) -> bool {
        if !self.design_live {
            return false;
        }
        let Some(open) = &self.inspector else {
            return false;
        };
        let Some(element) = &open.element else {
            return false;
        };
        if element.editable != Some(true) {
            return false;
        }
        self.frame(&open.frame_id).is_some_and(|f| matches!(f.kind, DesignFrameKind::App | DesignFrameKind::Component))
    }

    /// Click "Edit text" in the inspector popover.
    pub fn start_edit_text(&mut self) {
        if !self.can_edit_text() {
            return;
        }
        let Some(open) = &self.inspector else {
            return;
        };
        let Some(element) = open.element.clone() else {
            return;
        };
        let frame_id = open.frame_id.clone();
        let Some(page_key) = self.probe_page_key(&frame_id) else {
            return;
        };
        let ticket = self.chips.ticket(&self.chat_id);
        let resolved_source = open.source.clone();
        let request_id = self.next_request_id("edit");

        // Close popover with CloseReason::Edit (no inspect-clear, no canvas refocus) and turn Inspect off.
        self.close_inspector(CloseReason::Edit);
        self.tool = DesignTool::Select;
        self.used_this_activation = false;
        self.clear_hover();

        self.text_edit = Some(AppTextEditSession {
            frame_id: frame_id.clone(),
            page_key: page_key.clone(),
            request_id: request_id.clone(),
            phase: TextEditPhase::Pending,
            deadline_ms: Some(self.now_ms + APP_TEXT_EDIT_ENTER_MS),
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            ticket,
            element,
            resolved_source,
        });

        // Enter the frame first (iframe becomes non-inert, receives focus), THEN post `edit-begin`.
        self.entered_frame_id = Some(frame_id.clone());
        self.entered_moved = Some(Some(frame_id.clone()));
        self.pending_focus = Some(FocusTarget::AppIframe(frame_id.clone()));
        self.take_pending_text_edit(&frame_id, &page_key);
    }

    /// Take the pending text edit once the frame is entered (not inert) and post `edit-begin`.
    pub fn take_pending_text_edit(&mut self, frame_id: &str, page_key: &str) -> Option<String> {
        if self.iframe_is_inert(frame_id) {
            return None;
        }
        let session = self.text_edit.as_mut()?;
        if session.frame_id != frame_id || session.phase != TextEditPhase::Pending {
            return None;
        }
        if session.page_key != page_key {
            self.text_edit = None;
            return None;
        }
        session.phase = TextEditPhase::Begun;
        session.deadline_ms = Some(self.now_ms + APP_TEXT_EDIT_ENTER_MS);
        let request_id = session.request_id.clone();
        let _ = self
            .post_to_probe(frame_id, FrameCommand::App(AppBridgeCommand::EditBegin { request_id: request_id.clone() }));
        Some(request_id)
    }

    /// Leave the entered frame; if editing text, transitions session to `Finishing` and posts
    /// `edit-finish { cancel: false }` so the resulting `edit-end` still adds its chip.
    pub fn leave_entered_frame(&mut self) {
        let Some(frame_id) = self.entered_frame_id.take() else {
            return;
        };
        self.entered_moved = Some(None);
        self.leave_text_edit(&frame_id);
        self.pending_focus = Some(FocusTarget::CanvasIfLost);
    }

    /// Follows the frame the canvas entered or left; leaving one with its text open commits the text.
    pub fn follow_entered(&mut self, entered: Option<&str>) {
        if self.entered_frame_id.as_deref() == entered {
            return;
        }
        if let Some(left) = std::mem::replace(&mut self.entered_frame_id, entered.map(str::to_owned)) {
            self.leave_text_edit(&left);
        }
    }

    /// Ends the text edit on a frame that was left (`leaveAppTextEdit`).
    fn leave_text_edit(&mut self, frame_id: &str) {
        let mut post_finish = false;
        if let Some(session) = &mut self.text_edit
            && session.frame_id == frame_id
        {
            match session.phase {
                TextEditPhase::Pending => {
                    self.text_edit = None;
                }
                TextEditPhase::Begun | TextEditPhase::Editing => {
                    session.phase = TextEditPhase::Finishing;
                    session.deadline_ms = Some(self.now_ms + APP_TEXT_EDIT_FINISH_MS);
                    post_finish = true;
                }
                TextEditPhase::Finishing => {}
            }
        }
        if post_finish {
            let _ = self.post_to_probe(frame_id, FrameCommand::App(AppBridgeCommand::EditFinish { cancel: false }));
        }
    }

    fn handle_text_edit_event(&mut self, frame_id: &str, event: &FrameEvent) {
        let Some(session) = &mut self.text_edit else {
            return;
        };
        if session.frame_id != frame_id {
            return;
        }
        match event {
            FrameEvent::Ready { page_key } => {
                if *page_key != session.page_key {
                    self.text_edit = None;
                }
            }
            FrameEvent::EditStart { page_key, message } => {
                if *page_key == session.page_key
                    && message.request_id == session.request_id
                    && session.phase == TextEditPhase::Begun
                {
                    session.phase = TextEditPhase::Editing;
                    session.deadline_ms = None;
                }
            }
            FrameEvent::EditEnd { page_key, message } => {
                if *page_key != session.page_key || message.request_id != session.request_id {
                    return;
                }
                if !matches!(session.phase, TextEditPhase::Editing | TextEditPhase::Finishing) {
                    return;
                }
                let finished = self.text_edit.take();
                if let Some(session) = finished {
                    self.finish_text_edit(
                        session,
                        message.cancelled,
                        message.plain,
                        &message.changes,
                        message.text.as_deref(),
                    );
                }
            }
            _ => {}
        }
    }

    fn finish_text_edit(
        &mut self,
        session: AppTextEditSession,
        cancelled: bool,
        plain: bool,
        changes: &[DesignTextChange],
        text: Option<&str>,
    ) {
        let already_left = session.phase == TextEditPhase::Finishing;
        if !already_left && self.entered_frame_id.as_deref() == Some(session.frame_id.as_str()) {
            self.entered_frame_id = None;
            self.entered_moved = Some(None);
            self.pending_focus = Some(FocusTarget::CanvasIfLost);
        }
        if cancelled || self.chips.ticket(&session.chat_id) != session.ticket {
            return;
        }
        let Some(frame) = self.frame(&session.frame_id).cloned() else {
            return;
        };
        let source = session.resolved_source.flatten().or_else(|| {
            self.source_cache_key(&session.frame_id, &session.element).and_then(|k| self.source_cache.get(&k).cloned())
        });
        let el_id = next_inspect_chip_id("te-el");
        let element_chip = chip_of(el_id, &frame, &session.element, source.as_ref());
        let chip_id = next_inspect_chip_id("te");
        match build_text_edit_chip(&chip_id, &element_chip, plain, changes, text) {
            TextEditChipResult::Unchanged => {}
            TextEditChipResult::TooLong => {
                self.announce(TEXT_EDIT_TOO_LONG);
                let _ = self.toasts.push(
                    ToastSpec { kind: ToastKind::Info, title: TEXT_EDIT_TOO_LONG.to_owned(), ..ToastSpec::default() },
                    48.0,
                    self.now_ms,
                );
            }
            TextEditChipResult::Chip(te) => {
                let chip = DesignChip::TextEdit(te);
                let room = self.chips.room(&session.chat_id, &session.workspace_id, &chip);
                if matches!(room, ChipRoom::Full | ChipRoom::Already) {
                    self.announce(CHIP_STORE_FULL_MESSAGE);
                    let _ = self.toasts.push(
                        ToastSpec {
                            kind: ToastKind::Info,
                            title: CHIP_STORE_FULL_MESSAGE.to_owned(),
                            ..ToastSpec::default()
                        },
                        48.0,
                        self.now_ms,
                    );
                    return;
                }
                self.begin_capture_for_chip(CaptureChipInput {
                    chat_id: session.chat_id,
                    workspace_id: session.workspace_id,
                    ticket: session.ticket,
                    frame_id: &session.frame_id,
                    rect: &session.element.rect,
                    chip,
                    is_text_edit: true,
                });
            }
        }
    }

    // ── Phase 5a: Token naming & Off scale (S214, S221, S256) ──

    fn unmount_token_controller(&mut self) {
        if let Some(mut ctrl) = self.token_controller.take() {
            ctrl.unmount(&mut self.probes.borrow_mut());
        }
        self.pending_design_system.clear();
        self.tokens = FrameTokenState::Unavailable;
    }

    fn record_design_system_request(
        &mut self,
        frame_id: &str,
        req: super::tokens::FrameTokenDesignSystemRequest,
    ) -> DesignSystemRequest {
        self.next_call_id = self.next_call_id.saturating_add(1);
        let call_id = self.next_call_id;
        let recorded = DesignSystemRequest {
            id: call_id,
            chat_id: req.chat_id,
            app_root: req.app_root,
            frame_id: frame_id.to_owned(),
            generation: req.ticket,
        };
        self.design_system_calls.push(recorded.clone());
        self.pending_design_system.insert(call_id, (self.token_controller_id, req.ticket));
        recorded
    }

    fn mount_token_controller(&mut self, frame: &DesignFrame) {
        self.unmount_token_controller();
        self.token_controller_id = self.token_controller_id.saturating_add(1);
        let config = FrameTokenConfig {
            chat_id: self.chat_id.clone(),
            frame: Some(frame.clone()),
            enabled: self.design_live,
            live: self.live.contains(&frame.id),
            with_frequency: true,
        };
        let (ctrl, req) = {
            let mut probes = self.probes.borrow_mut();
            let mut cache = self.token_cache.borrow_mut();
            FrameTokenController::mount(config, &mut probes, &mut cache)
        };
        self.tokens = ctrl.state().clone();
        self.token_controller = Some(ctrl);
        if let Some(ds_req) = req {
            let _ = self.record_design_system_request(&frame.id, ds_req);
        }
    }

    fn poll_token_controller(&mut self) {
        if let Some(ctrl) = &mut self.token_controller {
            let mut probes = self.probes.borrow_mut();
            let mut cache = self.token_cache.borrow_mut();
            ctrl.poll(&mut probes, &mut cache);
            self.tokens = ctrl.state().clone();
        }
    }

    /// Checks whether the shared [`FrameTokenCache`] was invalidated for the inspected frame's
    /// `app_root` (via `invalidate_design_system_reads(app_root)`) and starts a fresh `DESIGN.md`
    /// and token read if so.
    pub fn sync_token_invalidation(&mut self) -> Option<DesignSystemRequest> {
        let frame_id = self.inspector.as_ref()?.frame_id.clone();
        let req = {
            let ctrl = self.token_controller.as_mut()?;
            let mut probes = self.probes.borrow_mut();
            let mut cache = self.token_cache.borrow_mut();
            let req = ctrl.sync_invalidation(&mut probes, &mut cache);
            self.tokens = ctrl.state().clone();
            req
        };
        req.map(|ds_req| self.record_design_system_request(&frame_id, ds_req))
    }

    /// Deliver the `designCanvas:designSystem` reply for `call_id`.
    /// Replies from an older frame or generation are dropped so they never apply to another frame.
    pub fn resolve_design_system(&mut self, call_id: u64, reply: DesignSystemReply) {
        self.resolve_design_system_outcome(call_id, Ok(reply));
    }

    /// Deliver the async `designCanvas:designSystem` result for `call_id`.
    pub fn resolve_design_system_outcome(&mut self, call_id: u64, outcome: Result<DesignSystemReply, String>) {
        let Some((ctrl_id, ticket)) = self.pending_design_system.remove(&call_id) else {
            return;
        };
        if ctrl_id != self.token_controller_id {
            return;
        }
        if let Some(ctrl) = &mut self.token_controller {
            let mut probes = self.probes.borrow_mut();
            let mut cache = self.token_cache.borrow_mut();
            ctrl.resolve_design_system(ticket, outcome, &mut probes, &mut cache);
            self.tokens = ctrl.state().clone();
        }
    }

    /// Judged token rows for the currently inspected element, or `None` while loading / unavailable / file frame.
    pub fn judged_rows(&self) -> Option<Vec<InspectRowJudgement>> {
        let ready = self.ready_tokens_for_current_frame()?;
        let element = self.inspector.as_ref()?.element.as_ref()?;
        Some(judge_inspect_values(
            &element.values,
            &ready.set,
            element.own_text,
            element.values.box_model.display.as_deref(),
        ))
    }

    /// Sources line (`"Tokens: DESIGN.md (colours, spacing), CSS variables (radii)"` + optional DESIGN.md note).
    pub fn sources_line(&self) -> Option<String> {
        let ready = self.ready_tokens_for_current_frame()?;
        let _ = self.inspector.as_ref()?.element.as_ref()?;
        let mut parts = vec![token_sources_line(&ready.set)];
        if let Some(note) = design_md_note(Some(&ready.design_md)) {
            parts.push(note.to_owned());
        }
        Some(parts.join(". "))
    }

    fn ready_tokens_for_current_frame(&self) -> Option<&ReadyFrameTokens> {
        let open = self.inspector.as_ref()?;
        let frame = self.frame(&open.frame_id)?;
        if !matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component) {
            return None;
        }
        match &self.tokens {
            FrameTokenState::Ready(ready) if ready.frame_id == frame.id => Some(ready),
            _ => None,
        }
    }

    // ── Placed screen geometry (outline & measure overlay) ──

    /// Clipped screen box of the selected element outline, or `None` when hidden/capturing/closed.
    pub fn placed_outline(&self) -> Option<BoxRect> {
        if self.hidden || self.capturing {
            return None;
        }
        let open = self.inspector.as_ref()?;
        let element = open.element.as_ref()?;
        let screen = self.probe_screen_rect(&open.frame_id, &element.rect)?;
        clip_box(screen, self.canvas_rect)
    }

    /// Clipped screen-space measure overlay, or `None` when not measuring / hidden / capturing.
    pub fn placed_measure(&self) -> Option<PlacedMeasureOverlay> {
        if self.hidden || self.capturing {
            return None;
        }
        let open = self.inspector.as_ref()?;
        let element = open.element.as_ref()?;
        let measure = self.measure.as_ref()?;
        if measure.frame_id != open.frame_id {
            return None;
        }
        let selected = self.probe_screen_rect(&measure.frame_id, &element.rect)?;
        let target = self.probe_screen_rect(&measure.frame_id, &measure.target)?;
        let tint = clip_box(target, self.canvas_rect);
        let segments = measure_segments(selected, target, &measure.gaps)
            .into_iter()
            .filter_map(|s| clip_segment(s, self.canvas_rect))
            .collect();
        Some(PlacedMeasureOverlay { selected, target, tint, segments, gaps: measure.gaps.clone() })
    }
}
