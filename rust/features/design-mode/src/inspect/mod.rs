//! Design Inspect and Kept Measures UI feature module (`design-inspect.tsx`, `kept-measures.tsx`).

use std::cell::RefCell;
use std::rc::Rc;

pub mod chips;
pub mod geometry;
pub mod kept_measures;
pub mod state;
pub mod tokens;
pub mod view;

pub use crate::frame_helpers::frame_probe::{
    FrameCommand, FrameEditEnd, FrameEditStart, FrameEvent, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply,
    FrameRequestId, ProbeListenerId, ProbeRegistrationId, RequestResolution, ScreenRect,
};

/// Shared per-canvas handle to the canonical [`FrameProbeRegistry`].
pub type SharedProbes = Rc<RefCell<FrameProbeRegistry>>;

/// Shared per-canvas handle to the canonical [`FrameTokenCache`].
pub type SharedTokenCache = Rc<RefCell<FrameTokenCache>>;

pub use chips::{
    APP_TEXT_EDIT_ENTER_MS, APP_TEXT_EDIT_FINISH_MS, AddChipOutcome, AppTextEditSession, CHIP_STORE_FULL_MESSAGE,
    ChipRoom, DesignChipCrop, DesignElementChipTicket, ElementChipStore, PeekedDesignChips, ResolvedSource,
    TEXT_EDIT_ADDED, TEXT_EDIT_TOO_LONG, TextEditPhase, build_text_edit_chip, chip_of, next_inspect_chip_id,
    source_text,
};
pub use geometry::{
    BoxRect, DESIGN_DEFAULT_WIDTH, FrameScroll, KeptLabel, KeptMarks, MeasureBox, MeasureSegment, PageGeometry,
    body_box, clip_box, clip_segment, element_comment_place, kept_marks, measure_segments, page_place, page_scale,
    segment_x2, segment_y2, signed_px,
};
pub use kept_measures::{
    DrawnKeptMeasure, FrameErrorCards, HMR_RETRY_MS, HMR_SETTLE_MS, KEPT_MEASURES_MIN_ZOOM, KeptMeasureLocator,
    KeptMeasuresState, LOCATE_TIMEOUT_MS, LocatedAnchors, LocatorChange, RemovedMeasure, format_end_name,
};
pub use state::{
    ActiveMeasure, CaptureRequest, CloseReason, CommentDraft, DesignInspectState, DesignSystemRequest, DesignTool,
    ElementSourceRequest, FocusTarget, INSPECT_REPLY_TIMEOUT_MS, InspectAsk, InspectorPopoverState, KEEP_HINT,
    NO_ANSWER, NO_SOURCE, NOT_LIVE, NOT_RUNNING, NOTHING_THERE, PlacedMeasureOverlay, PointUsedCall, WindowKeyInput,
    inspected_label, keep_measure_message, step_end_message,
};
pub use tokens::{
    AppTokensTiming, DesignMdRefreshId, DesignSystemReply, FrameTokenCache, FrameTokenConfig, FrameTokenController,
    FrameTokenDesignSystemRequest, FrameTokenReady, FrameTokenState, ReadyFrameTokens, TOKENS_HMR_DELAY_MS,
    TOKENS_READ_TIMEOUT_MS, TOKENS_SCAN_TIMEOUT_MS, TokenScheme, design_md_note, design_md_tokens_of,
};
pub use view::{
    COMMENT_DIALOG_KEY, COMMENT_SAVE_KEY, COMMENT_TEXTAREA_KEY, DESIGN_CANVAS_REGION_KEY, INSPECT_ASK_KEY,
    INSPECT_BREADCRUMB_KEY, INSPECT_COMMENT_KEY, INSPECT_COPY_REF_KEY, INSPECT_EDIT_TEXT_KEY, INSPECT_KEEP_PARENT_KEY,
    INSPECT_MEASURE_OVERLAY_KEY, INSPECT_MEASURE_TINT_KEY, INSPECT_OUTLINE_KEY, INSPECT_POPOVER_KEY, INSPECT_RETRY_KEY,
    INSPECT_SOURCE_COPY_KEY, INSPECT_SOURCES_LINE_KEY, INSPECT_STATUS_KEY, INSPECT_STEP_GROUP_KEY, INSPECT_SUMMARY_KEY,
    INSPECT_VALUES_KEY, InspectViewHooks, KEPT_MEASURE_POPOVER_KEY, KEPT_MEASURE_REMOVE_KEY, KEPT_MEASURES_LINES_KEY,
    KEPT_MEASURES_ROOT_KEY, KeptMeasuresViewHooks, TOOLBAR_COMMENT_KEY, TOOLBAR_HAND_KEY, TOOLBAR_INSPECT_KEY,
    TOOLBAR_SELECT_KEY, apply_pending_focus, design_inspect_canvas_view, format_px, format_px_or_normal, format_sides,
    frame_iframe_key, frame_node_key, inspect_off_scale_key, inspect_overlays, inspect_popover_view,
    inspect_popover_view_for, inspect_row_value_key, inspect_step_key, kept_measure_label_key, kept_measure_line_key,
    kept_measure_popover, kept_measures_layers, kept_measures_view, kept_measures_view_for,
};
