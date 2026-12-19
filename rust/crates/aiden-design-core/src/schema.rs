//! The workspace design canvas document (version 3) and its parser
//! (`renderer/shared/design-canvas/schema.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::app_frame::{
    AppFrameLimits, AppViewport, app_frame_box, app_route_from, app_route_from_str, fit_app_scale, is_app_root,
    is_app_scale, is_app_viewport_side,
};
use crate::component_frame::{
    ComponentFrameLimits, component_card_key, is_component_canvas_file, is_component_card_key,
    is_component_export_name, is_component_viewport_height, is_component_viewport_width,
};
use crate::connectors::sync_connectors;
use crate::measures::{DesignMeasure, DesignMeasureLimits, can_keep_measures, parse_design_measure_list};
use crate::ready_for_dev::parse_ready_for_dev;
pub use crate::ready_for_dev::{DesignReadyForDev, can_mark_ready_for_dev};
use crate::tweaks::{DesignTweakValues, DesignTweakVersion, parse_design_tweak_values, parse_design_tweak_versions};
use crate::unicode_prefix::{clipped_unicode, js_round, slice_utf16_floor};

/// Frame kinds on the design canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignFrameKind {
    /// Workspace HTML page file.
    File,
    /// Chat artifact media.
    Artifact,
    /// Workspace image file.
    Image,
    /// Sticky note.
    Note,
    /// Auto-fitting group container.
    Group,
    /// Text block.
    Text,
    /// Rectangle or oval shape.
    Shape,
    /// Arrow or line connector.
    Connector,
    /// Pencil or pen stroke.
    Stroke,
    /// Artboard container.
    Frame,
    /// Live running web app route.
    App,
    /// DESIGN.md styles panel.
    Styles,
    /// Component card from `*.canvas.{tsx,jsx}`.
    Component,
}

impl DesignFrameKind {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "file" => Some(Self::File),
            "artifact" => Some(Self::Artifact),
            "image" => Some(Self::Image),
            "note" => Some(Self::Note),
            "group" => Some(Self::Group),
            "text" => Some(Self::Text),
            "shape" => Some(Self::Shape),
            "connector" => Some(Self::Connector),
            "stroke" => Some(Self::Stroke),
            "frame" => Some(Self::Frame),
            "app" => Some(Self::App),
            "styles" => Some(Self::Styles),
            "component" => Some(Self::Component),
            _ => None,
        }
    }

    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Artifact => "artifact",
            Self::Image => "image",
            Self::Note => "note",
            Self::Group => "group",
            Self::Text => "text",
            Self::Shape => "shape",
            Self::Connector => "connector",
            Self::Stroke => "stroke",
            Self::Frame => "frame",
            Self::App => "app",
            Self::Styles => "styles",
            Self::Component => "component",
        }
    }
}

/// The fixed colours a drawn item can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignColor {
    /// Theme ink.
    Ink,
    /// Gray.
    Gray,
    /// Blue.
    Blue,
    /// Green.
    Green,
    /// Yellow.
    Yellow,
    /// Red.
    Red,
    /// Purple.
    Purple,
    /// Teal.
    Teal,
    /// Pink.
    Pink,
}

impl DesignColor {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ink" => Some(Self::Ink),
            "gray" => Some(Self::Gray),
            "blue" => Some(Self::Blue),
            "green" => Some(Self::Green),
            "yellow" => Some(Self::Yellow),
            "red" => Some(Self::Red),
            "purple" => Some(Self::Purple),
            "teal" => Some(Self::Teal),
            "pink" => Some(Self::Pink),
            _ => None,
        }
    }
}

/// All allowed `DesignColor` values.
pub const DESIGN_COLORS: [DesignColor; 9] = [
    DesignColor::Ink,
    DesignColor::Gray,
    DesignColor::Blue,
    DesignColor::Green,
    DesignColor::Yellow,
    DesignColor::Red,
    DesignColor::Purple,
    DesignColor::Teal,
    DesignColor::Pink,
];

/// Shape geometry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignShapeKind {
    /// Rectangle.
    Rect,
    /// Oval.
    Oval,
}

/// PDF print layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignPrintMode {
    /// Reflowed to paper.
    Flow,
    /// Fixed at design width and scaled to fit.
    Fixed,
}

/// PDF paper size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignPaper {
    /// US Letter.
    Letter,
    /// ISO A4.
    A4,
}

/// Layout guide overlay kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesignGuide {
    /// 4 equal columns.
    #[serde(rename = "columns-4")]
    Columns4,
    /// 8 equal columns.
    #[serde(rename = "columns-8")]
    Columns8,
    /// 12 equal columns.
    #[serde(rename = "columns-12")]
    Columns12,
    /// 8 px square grid.
    #[serde(rename = "grid-8")]
    Grid8,
}

impl DesignGuide {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "columns-4" => Some(Self::Columns4),
            "columns-8" => Some(Self::Columns8),
            "columns-12" => Some(Self::Columns12),
            "grid-8" => Some(Self::Grid8),
            _ => None,
        }
    }
}

/// All allowed layout guides.
pub const DESIGN_GUIDES: [DesignGuide; 4] =
    [DesignGuide::Columns4, DesignGuide::Columns8, DesignGuide::Columns12, DesignGuide::Grid8];

/// Text size preset for notes and text frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignTextSize {
    /// Small.
    Small,
    /// Medium.
    Medium,
    /// Large.
    Large,
}

impl DesignTextSize {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "small" => Some(Self::Small),
            "medium" => Some(Self::Medium),
            "large" => Some(Self::Large),
            _ => None,
        }
    }
}

/// Side of a box that a connector attaches to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignSide {
    /// Top side.
    Top,
    /// Right side.
    Right,
    /// Bottom side.
    Bottom,
    /// Left side.
    Left,
}

impl DesignSide {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top" => Some(Self::Top),
            "right" => Some(Self::Right),
            "bottom" => Some(Self::Bottom),
            "left" => Some(Self::Left),
            _ => None,
        }
    }
}

/// Arrowhead placement on a connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignArrow {
    /// Arrow at second end.
    End,
    /// Arrows at both ends.
    Both,
}

/// App/component color scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignColorScheme {
    /// Light mode.
    Light,
    /// Dark mode.
    Dark,
}

/// Author of a frame or approval stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAuthor {
    /// The user.
    Person,
    /// Aiden.
    Aiden,
}

/// One end of an arrow or line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignConnectorEnd {
    /// X in canvas units.
    pub x: f64,
    /// Y in canvas units.
    pub y: f64,
    /// Attached frame id, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// Explicit attachment side, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<DesignSide>,
}

/// One frame on the design canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignFrame {
    /// Unique frame id.
    pub id: String,
    /// Frame kind.
    pub kind: DesignFrameKind,
    /// Display title.
    pub title: String,
    /// X in canvas units.
    pub x: f64,
    /// Y in canvas units.
    pub y: f64,
    /// Width in canvas units.
    pub w: f64,
    /// Height in canvas units.
    pub h: f64,
    /// Containing group or artboard id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Design width preset (`390 | 768 | 1280 | 1440`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design_width: Option<u32>,
    /// Workspace-relative file path (`file`, `image`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Artifact media id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    /// Chat id that produced an artifact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// Text content (Markdown subset for notes/text; plain label for shapes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Type size (`text`, `note`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<DesignTextSize>,
    /// Shape kind (`shape`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<DesignShapeKind>,
    /// Fill color (`shape`, `note`, `frame`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<DesignColor>,
    /// Corner radius (`frame`, `rect` shape).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// Stroke / text color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<DesignColor>,
    /// Stroke width (`shape`, `connector`, `stroke`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>,
    /// Connector endpoints (`connector`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends: Option<[DesignConnectorEnd; 2]>,
    /// Arrowhead style (`connector`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrow: Option<DesignArrow>,
    /// Normalized points (`stroke`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    /// Normalized bezier handles (`stroke`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handles: Option<Vec<[f64; 2]>>,
    /// Closed pen path (`stroke`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    /// PDF print mode (`file`, `artifact`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print_mode: Option<DesignPrintMode>,
    /// PDF paper size (`file`, `artifact`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paper: Option<DesignPaper>,
    /// Layout guide overlay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<DesignGuide>,
    /// Dark mode toggle (`file`, `artifact`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
    /// Tweak overrides (`file`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tweaks: Option<DesignTweakValues>,
    /// Saved tweak versions (`file`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tweak_versions: Option<Vec<DesignTweakVersion>>,
    /// App folder in workspace (`app`, `styles`, `component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_root: Option<String>,
    /// App route (`app`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Component canvas file (`component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_file: Option<String>,
    /// Named export (`component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_name: Option<String>,
    /// Viewport size (`app`, `component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport: Option<AppViewport>,
    /// Draw scale (`app`, `component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Color scheme (`app`, `component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<DesignColorScheme>,
    /// Short variant label (`app`, `component`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Source frame id for variants (`app`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant_of: Option<String>,
    /// Kept measurements (`app`, `component`, `file`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measures: Option<Vec<DesignMeasure>>,
    /// Ready for Dev approval stamp (`app`, `component`, `file`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_for_dev: Option<DesignReadyForDev>,
    /// Hidden from canvas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Locked from edits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// Page id containing this frame.
    pub page_id: String,
    /// Who created this frame.
    pub created_by: DesignAuthor,
}

impl DesignFrame {
    /// Construct a minimal frame with all optional fields set to `None`.
    pub fn new(
        id: impl Into<String>,
        kind: DesignFrameKind,
        title: impl Into<String>,
        page_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            title: title.into(),
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            group_id: None,
            design_width: None,
            path: None,
            media_id: None,
            chat_id: None,
            text: None,
            size: None,
            shape: None,
            fill: None,
            radius: None,
            color: None,
            stroke_width: None,
            ends: None,
            arrow: None,
            points: None,
            handles: None,
            closed: None,
            print_mode: None,
            paper: None,
            guide: None,
            dark: None,
            tweaks: None,
            tweak_versions: None,
            app_root: None,
            route: None,
            component_file: None,
            export_name: None,
            viewport: None,
            scale: None,
            color_scheme: None,
            label: None,
            variant_of: None,
            measures: None,
            ready_for_dev: None,
            hidden: None,
            locked: None,
            page_id: page_id.into(),
            created_by: DesignAuthor::Person,
        }
    }
}

/// Kinds that print and export as a page: a workspace page or an artifact.
pub fn is_design_printable(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::File | DesignFrameKind::Artifact)
}

/// Kinds a layout guide can be drawn over.
pub fn can_design_guide(kind: DesignFrameKind) -> bool {
    matches!(
        kind,
        DesignFrameKind::File
            | DesignFrameKind::Artifact
            | DesignFrameKind::Frame
            | DesignFrameKind::App
            | DesignFrameKind::Component
    )
}

/// Kinds other frames can sit in, with `groupId`: a group or an artboard.
pub fn is_design_container(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::Group | DesignFrameKind::Frame)
}

/// Kinds drawn as a line, so their box is only where the line is.
pub fn is_design_line(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::Connector | DesignFrameKind::Stroke)
}

/// Default box and minimum dimensions for a Styles frame.
pub struct StylesFrameBox;

impl StylesFrameBox {
    /// Default width.
    pub const W: f64 = 960.0;
    /// Default height.
    pub const H: f64 = 720.0;
    /// Minimum width.
    pub const MIN_W: f64 = 480.0;
    /// Minimum height.
    pub const MIN_H: f64 = 360.0;
}

/// The smallest box a frame of this kind keeps.
pub fn design_min_size(kind: DesignFrameKind) -> f64 {
    if is_design_line(kind) {
        return 1.0;
    }
    if matches!(kind, DesignFrameKind::Text | DesignFrameKind::Shape) {
        return 8.0;
    }
    if kind == DesignFrameKind::App {
        return AppFrameLimits::MIN_VIEWPORT as f64 * AppFrameLimits::MIN_SCALE;
    }
    if kind == DesignFrameKind::Component {
        return ComponentFrameLimits::MIN_HEIGHT as f64 * ComponentFrameLimits::MIN_SCALE;
    }
    DesignCanvasLimits::MIN_SIZE
}

/// The smallest width and height a frame of this kind keeps.
pub fn design_min_box(kind: DesignFrameKind) -> (f64, f64) {
    if kind == DesignFrameKind::Styles {
        return (StylesFrameBox::MIN_W, StylesFrameBox::MIN_H);
    }
    if kind == DesignFrameKind::Component {
        return (
            ComponentFrameLimits::MIN_WIDTH as f64 * ComponentFrameLimits::MIN_SCALE,
            ComponentFrameLimits::MIN_HEIGHT as f64 * ComponentFrameLimits::MIN_SCALE,
        );
    }
    let min = design_min_size(kind);
    (min, min)
}

/// The Styles frame for `app_root` on `page_id` (at most one per app root on a page).
pub fn styles_frame_on<'a>(doc: &'a DesignCanvas, page_id: &str, app_root: &str) -> Option<&'a DesignFrame> {
    doc.frames
        .iter()
        .find(|f| f.kind == DesignFrameKind::Styles && f.page_id == page_id && f.app_root.as_deref() == Some(app_root))
}

/// The document without its Styles frames, and without the comments on them.
pub fn without_styles_frames(doc: &DesignCanvas) -> DesignCanvas {
    if !doc.frames.iter().any(|f| f.kind == DesignFrameKind::Styles) {
        return doc.clone();
    }
    let gone: HashSet<&str> =
        doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Styles).map(|f| f.id.as_str()).collect();
    let mut next = doc.clone();
    next.frames = doc.frames.iter().filter(|f| !gone.contains(f.id.as_str())).cloned().collect();
    next.comments =
        doc.comments.iter().filter(|c| c.frame_id.as_deref().is_none_or(|id| !gone.contains(id))).cloned().collect();
    next
}

/// A box in a page's own CSS pixels, from the top left of its document.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignRect {
    /// Left offset.
    pub x: f64,
    /// Top offset.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

/// Anchor pointing a comment at an element inside a live page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignCommentAnchor {
    /// Comment id written as `data-aiden-comment`.
    pub comment_id: String,
    /// CSS selector.
    pub selector: String,
    /// Text excerpt.
    pub text: String,
    /// Tag name.
    pub tag: String,
    /// Nearest `data-aiden-src` stamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// Last known bounding box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<DesignRect>,
    /// Pin point in CSS pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<[f64; 2]>,
    /// Element outer HTML excerpt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

/// A freehand mark attached to a comment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignCommentMark {
    /// Normalized points along the stroke.
    pub points: Vec<[f64; 2]>,
}

/// Lifecycle state of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignCommentState {
    /// Open comment.
    Open,
    /// Sent to Aiden.
    Sent,
    /// Resolved.
    Resolved,
}

/// Anchor tracking state of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAnchorState {
    /// Exactly anchored to element.
    Anchored,
    /// Fuzzy-matched to a moved/changed element.
    Stale,
    /// Element not found.
    Lost,
}

/// Aiden's latest reply on a comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignCommentReply {
    /// Reply body.
    pub text: String,
    /// ISO-8601 timestamp.
    pub at: String,
}

/// One comment on the design canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignComment {
    /// Unique comment id.
    pub id: String,
    /// Page containing the comment.
    pub page_id: String,
    /// Frame the comment sits on, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Element anchor, if picked on a page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<DesignCommentAnchor>,
    /// Drawn mark strokes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marks: Option<Vec<DesignCommentMark>>,
    /// Comment body.
    pub note: String,
    /// Lifecycle state.
    pub state: DesignCommentState,
    /// Anchor state.
    pub anchor_state: DesignAnchorState,
    /// Creation timestamp.
    pub created_at: String,
    /// Queued in tray (`open` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued: Option<bool>,
    /// Sent timestamp (`sent` / `resolved`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<String>,
    /// Resolved timestamp (`resolved` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    /// Aiden's latest reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<DesignCommentReply>,
    /// Owning chat id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

/// Viewport pan and zoom.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignViewport {
    /// Pan X.
    pub x: f64,
    /// Pan Y.
    pub y: f64,
    /// Zoom factor.
    pub zoom: f64,
}

/// One page of the design canvas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignPage {
    /// Page id.
    pub id: String,
    /// Page display name.
    pub name: String,
    /// Chat id this page was automatically named for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named_for: Option<String>,
}

/// The workspace design canvas document (version 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignCanvas {
    /// Schema version (always `3`).
    pub version: u32,
    /// Monotonic revision counter.
    pub revision: u64,
    /// Pages in picker order (always non-empty).
    pub pages: Vec<DesignPage>,
    /// Chat id -> claimed page id.
    pub chat_pages: IndexMap<String, String>,
    /// Frames across all pages.
    pub frames: Vec<DesignFrame>,
    /// Comments across all pages.
    pub comments: Vec<DesignComment>,
    /// App route keys removed by the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_app_routes: Option<Vec<String>>,
    /// Component card keys removed by the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_component_cards: Option<Vec<String>>,
}

/// Global canvas limits.
pub struct DesignCanvasLimits;

impl DesignCanvasLimits {
    /// Maximum frames across the whole canvas.
    pub const FRAMES: usize = 4000;
    /// Maximum frames on one page.
    pub const FRAMES_PER_PAGE: usize = 400;
    /// Maximum comments across the whole canvas.
    pub const COMMENTS: usize = 2000;
    /// Maximum pages.
    pub const PAGES: usize = 200;
    /// Maximum UTF-16 length of a page name.
    pub const PAGE_NAME_CHARS: usize = 60;
    /// Maximum chat page claims.
    pub const CHAT_PAGES: usize = 2000;
    /// Default minimum box size.
    pub const MIN_SIZE: f64 = 40.0;
    /// Maximum box size.
    pub const MAX_SIZE: f64 = 8000.0;
    /// Maximum absolute coordinate.
    pub const MAX_COORD: f64 = 1_000_000.0;
    /// Maximum frame title UTF-16 length.
    pub const TITLE_CHARS: usize = 120;
    /// Maximum note/comment UTF-16 length.
    pub const NOTE_CHARS: usize = 2000;
    /// Maximum anchor outer HTML UTF-16 length.
    pub const ANCHOR_HTML_CHARS: usize = 1500;
    /// Maximum comment reply UTF-16 length.
    pub const REPLY_CHARS: usize = 1000;
    /// Minimum zoom.
    pub const MIN_ZOOM: f64 = 0.1;
    /// Maximum zoom.
    pub const MAX_ZOOM: f64 = 4.0;
    /// Maximum stroke points.
    pub const STROKE_POINTS: usize = 2000;
    /// Minimum stroke width.
    pub const MIN_STROKE_WIDTH: f64 = 1.0;
    /// Maximum stroke width.
    pub const MAX_STROKE_WIDTH: f64 = 24.0;
    /// Maximum corner radius.
    pub const MAX_RADIUS: f64 = 200.0;
    /// Maximum remembered removed app routes.
    pub const REMOVED_APP_ROUTES: usize = 200;
    /// Maximum remembered removed component cards.
    pub const REMOVED_COMPONENT_CARDS: usize = 200;
}

/// Allowed design widths for file frames.
pub const DESIGN_WIDTHS: [u32; 4] = [390, 768, 1280, 1440];
/// Default design width for a file frame.
pub const DESIGN_DEFAULT_FILE_WIDTH: u32 = 1280;
/// Id of a new canvas's first page.
pub const DESIGN_FIRST_PAGE_ID: &str = "page-1";

const MAX_ID_CHARS: usize = 128;
const MAX_PATH_CHARS: usize = 1024;
const MAX_SELECTOR_CHARS: usize = 2000;
const MAX_TAG_CHARS: usize = 64;
const MAX_TIMESTAMP_CHARS: usize = 64;
const MAX_MARKS: usize = 64;
const MAX_MARK_POINTS: usize = 2000;
const APP_ROUTE_KEY_CHARS: usize = 2300;

static SAFE_CHAT_ID_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]{1,160}$").ok());
static SOURCE_STAMP_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^(.*?)(?::([0-9]{1,7}))?$").ok());

/// Default canvas box for a file frame at `design_width`.
pub fn default_file_box(design_width: u32) -> (f64, f64) {
    match design_width {
        390 => (390.0, 844.0),
        768 => (576.0, 768.0),
        1440 => (720.0, 486.0),
        _ => (640.0, 436.0),
    }
}

/// A chat id safe to key a map or a file by: no slashes, and not `.` or `..`.
pub fn is_design_chat_id(value: &str) -> bool {
    value != "." && value != ".." && SAFE_CHAT_ID_RE.as_ref().is_some_and(|r| r.is_match(value))
}

/// Result of `parse_design_canvas`.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignCanvasParseResult {
    /// Successfully parsed canvas document along with count of dropped invalid/excess entries.
    Ok {
        /// Parsed and sanitized canvas document.
        doc: DesignCanvas,
        /// Number of dropped pages, chatPages, frames, measures, and comments.
        dropped: usize,
    },
    /// Structural validation failure.
    Err {
        /// Human-readable validation issues.
        issues: Vec<String>,
    },
}

/// Fresh empty version 3 design canvas.
pub fn empty_design_canvas() -> DesignCanvas {
    DesignCanvas {
        version: 3,
        revision: 0,
        pages: vec![DesignPage { id: DESIGN_FIRST_PAGE_ID.to_owned(), name: "Page 1".to_owned(), named_for: None }],
        chat_pages: IndexMap::new(),
        frames: Vec::new(),
        comments: Vec::new(),
        removed_app_routes: None,
        removed_component_cards: None,
    }
}

/// A workspace-relative page path as a frame stores it: trimmed, with no leading `"./"`.
pub fn design_page_path(path: &str) -> String {
    let mut s = aiden_shared::js::trim(path);
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.to_owned()
}

/// The frame showing a workspace page: the one on `page_id` when present, else the first on any page.
pub fn frame_showing_design_page<'a>(
    doc: &'a DesignCanvas,
    path: &str,
    page_id: Option<&str>,
) -> Option<&'a DesignFrame> {
    let wanted = design_page_path(path);
    if wanted.is_empty() {
        return None;
    }
    let showing: Vec<&DesignFrame> =
        doc.frames.iter().filter(|f| f.kind == DesignFrameKind::File && f.path.as_deref() == Some(&wanted)).collect();
    if let Some(pid) = page_id
        && let Some(on_page) = showing.iter().copied().find(|f| f.page_id == pid)
    {
        return Some(on_page);
    }
    showing.into_iter().next()
}

/// A frame named by its id or, when no frame has that id, by the workspace page it shows.
pub fn design_frame_by_id_or_path<'a>(
    doc: &'a DesignCanvas,
    value: Option<&str>,
    page_id: Option<&str>,
) -> Option<&'a DesignFrame> {
    let s = value?;
    if s.is_empty() {
        return None;
    }
    doc.frames.iter().find(|f| f.id == s).or_else(|| frame_showing_design_page(doc, s, page_id))
}

/// The frames on one page, in document order.
pub fn frames_on_page<'a>(doc: &'a DesignCanvas, page_id: &str) -> Vec<&'a DesignFrame> {
    doc.frames.iter().filter(|f| f.page_id == page_id).collect()
}

/// Lexical check for a workspace-relative path.
pub fn is_design_relative_path(value: &str) -> bool {
    let len = utf16_len(value);
    if len == 0 || len > MAX_PATH_CHARS {
        return false;
    }
    if value.chars().any(|c| {
        let code = c as u32;
        code <= 0x1f || code == 0x7f || c == '\\'
    }) {
        return false;
    }
    if value.starts_with('/') {
        return false;
    }
    let mut chars = value.chars();
    if let (Some(first), Some(':')) = (chars.next(), chars.next())
        && first.is_ascii_alphabetic()
    {
        return false;
    }
    value.split('/').all(|seg| !seg.is_empty() && !seg.starts_with('.'))
}

/// One app route key (`<appRoot>\0<route>`).
pub fn app_route_key(app_root: &str, route: &str) -> String {
    format!("{app_root}\0{route}")
}

/// An app root and a route joined by NUL, each valid, at most 2300 characters.
pub fn is_app_route_key(value: &str) -> bool {
    if utf16_len(value) > APP_ROUTE_KEY_CHARS {
        return false;
    }
    let Some(split) = value.find('\0') else {
        return false;
    };
    if value[split + 1..].contains('\0') {
        return false;
    }
    let root = &value[..split];
    let route = &value[split + 1..];
    is_app_root(root) && app_route_from_str(route).as_deref() == Some(route)
}

/// The app routes the frames of `doc` show (ordered as first encountered).
pub fn shown_app_routes(doc: &DesignCanvas) -> indexmap::IndexSet<String> {
    let mut set = indexmap::IndexSet::new();
    for frame in &doc.frames {
        if frame.kind == DesignFrameKind::App
            && let (Some(root), Some(route)) = (frame.app_root.as_deref(), frame.route.as_deref())
        {
            set.insert(app_route_key(root, route));
        }
    }
    set
}

/// The removed app routes `after` should carry when it replaces `before`.
pub fn with_removed_app_routes(
    before: &DesignCanvas,
    after: &DesignCanvas,
    by_person: bool,
    undone: &HashSet<String>,
) -> DesignCanvas {
    let shown = shown_app_routes(after);
    let gone: Vec<String> = if by_person {
        shown_app_routes(before).into_iter().filter(|entry| !shown.contains(entry) && !undone.contains(entry)).collect()
    } else {
        Vec::new()
    };
    let mut combined: Vec<String> = before
        .removed_app_routes
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|entry| !shown.contains(entry.as_str()) && !gone.contains(entry))
        .cloned()
        .collect();
    combined.extend(gone);
    let keep_from = combined.len().saturating_sub(DesignCanvasLimits::REMOVED_APP_ROUTES);
    let removed = combined.split_off(keep_from);
    let mut out = after.clone();
    out.removed_app_routes = (!removed.is_empty()).then_some(removed);
    out
}

/// The component cards the frames of `doc` show (ordered as first encountered).
pub fn shown_component_cards(doc: &DesignCanvas) -> indexmap::IndexSet<String> {
    let mut set = indexmap::IndexSet::new();
    for frame in &doc.frames {
        if frame.kind == DesignFrameKind::Component
            && let (Some(root), Some(file), Some(export)) =
                (frame.app_root.as_deref(), frame.component_file.as_deref(), frame.export_name.as_deref())
        {
            set.insert(component_card_key(root, file, export));
        }
    }
    set
}

/// The removed component cards `after` should carry when it replaces `before`.
pub fn with_removed_component_cards(
    before: &DesignCanvas,
    after: &DesignCanvas,
    by_person: bool,
    undone: &HashSet<String>,
) -> DesignCanvas {
    let shown = shown_component_cards(after);
    let gone: Vec<String> = if by_person {
        shown_component_cards(before)
            .into_iter()
            .filter(|entry| !shown.contains(entry) && !undone.contains(entry))
            .collect()
    } else {
        Vec::new()
    };
    let mut combined: Vec<String> = before
        .removed_component_cards
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|entry| !shown.contains(entry.as_str()) && !gone.contains(entry))
        .cloned()
        .collect();
    combined.extend(gone);
    let keep_from = combined.len().saturating_sub(DesignCanvasLimits::REMOVED_COMPONENT_CARDS);
    let removed = combined.split_off(keep_from);
    let mut out = after.clone();
    out.removed_component_cards = (!removed.is_empty()).then_some(removed);
    out
}

/// A source stamp: a workspace-relative path with an optional `:line`. No colon in the path part.
pub fn is_source_stamp(value: &str) -> bool {
    let Some(caps) = SOURCE_STAMP_RE.as_ref().and_then(|r| r.captures(value)) else {
        return false;
    };
    let path = caps.get(1).map_or("", |m| m.as_str());
    !path.contains(':') && is_design_relative_path(path)
}

/// Parse an untyped JSON value into a sanitized version 3 `DesignCanvas`.
pub fn parse_design_canvas(value: &Value) -> DesignCanvasParseResult {
    let Some(obj) = value.as_object() else {
        return DesignCanvasParseResult::Err { issues: vec!["The canvas document is not an object.".to_owned()] };
    };
    let mut issues = Vec::new();
    if obj.get("version").and_then(Value::as_f64) != Some(3.0) {
        issues.push("The canvas document is not version 3.".to_owned());
    }
    let revision = match obj.get("revision").and_then(Value::as_f64) {
        Some(n) if is_safe_integer(n) && n >= 0.0 => Some(n as u64),
        _ => {
            issues.push("The canvas revision is not a non-negative integer.".to_owned());
            None
        }
    };
    let raw_frames = match obj.get("frames").and_then(Value::as_array) {
        Some(arr) => Some(arr),
        None => {
            issues.push("The canvas frames are not a list.".to_owned());
            None
        }
    };
    let raw_comments = match obj.get("comments").and_then(Value::as_array) {
        Some(arr) => Some(arr),
        None => {
            issues.push("The canvas comments are not a list.".to_owned());
            None
        }
    };
    if !issues.is_empty() {
        return DesignCanvasParseResult::Err { issues };
    }
    let (Some(revision), Some(raw_frames), Some(raw_comments)) = (revision, raw_frames, raw_comments) else {
        return DesignCanvasParseResult::Err { issues };
    };

    let (pages, dropped_pages) = parse_pages(obj.get("pages"));
    let mut dropped = dropped_pages;
    let page_ids: HashSet<String> = pages.iter().map(|p| p.id.clone()).collect();
    let first_page_id = pages[0].id.clone();

    let page_of = |raw: &Value| -> String {
        raw.as_object()
            .and_then(|o| identifier(o.get("pageId")))
            .filter(|id| page_ids.contains(id))
            .unwrap_or_else(|| first_page_id.clone())
    };

    let mut chat_pages = IndexMap::new();
    if let Some(cp_obj) = obj.get("chatPages").and_then(Value::as_object) {
        for (chat_id, pid_val) in cp_obj.iter() {
            let Some(pid) = pid_val.as_str() else {
                continue;
            };
            if !is_design_chat_id(chat_id) || !page_ids.contains(pid) {
                continue;
            }
            if chat_pages.len() >= DesignCanvasLimits::CHAT_PAGES {
                dropped += 1;
                continue;
            }
            chat_pages.insert(chat_id.to_owned(), pid.to_owned());
        }
    }

    let mut frames: Vec<DesignFrame> = Vec::new();
    let mut frame_ids: HashSet<String> = HashSet::new();
    let mut per_page: HashMap<String, usize> = HashMap::new();
    let mut styles_keys: HashSet<String> = HashSet::new();
    let mut measures_per_page: HashMap<String, usize> = HashMap::new();

    for raw in raw_frames {
        let page_id = page_of(raw);
        let room = frames.len() < DesignCanvasLimits::FRAMES
            && per_page.get(&page_id).copied().unwrap_or(0) < DesignCanvasLimits::FRAMES_PER_PAGE;
        let parsed_frame = if room { parse_frame(raw, &page_id) } else { None };
        let Some(mut frame) = parsed_frame else {
            dropped += 1;
            continue;
        };
        let styles_key = (frame.kind == DesignFrameKind::Styles)
            .then(|| format!("{}\0{}", frame.page_id, frame.app_root.as_deref().unwrap_or("")));
        if frame_ids.contains(&frame.id) || styles_key.as_ref().is_some_and(|k| styles_keys.contains(k)) {
            dropped += 1;
            continue;
        }
        if let Some(k) = styles_key {
            styles_keys.insert(k);
        }
        frame_ids.insert(frame.id.clone());
        *per_page.entry(page_id.clone()).or_insert(0) += 1;

        if let Some(raw_measures) = raw.as_object().and_then(|o| o.get("measures")) {
            let used = measures_per_page.get(&page_id).copied().unwrap_or(0);
            let m_room =
                if can_keep_measures(frame.kind) { DesignMeasureLimits::PER_PAGE.saturating_sub(used) } else { 0 };
            let (measures, dropped_measures) = parse_design_measure_list(Some(raw_measures), m_room);
            dropped += dropped_measures;
            if !measures.is_empty() {
                let added = measures.len();
                frame.measures = Some(measures);
                measures_per_page.insert(page_id, used + added);
            }
        }
        frames.push(frame);
    }

    let group_pages: HashMap<String, String> =
        frames.iter().filter(|f| is_design_container(f.kind)).map(|f| (f.id.clone(), f.page_id.clone())).collect();
    for frame in &mut frames {
        if let Some(ref gid) = frame.group_id
            && (is_design_container(frame.kind)
                || group_pages.get(gid).map(String::as_str) != Some(frame.page_id.as_str()))
        {
            frame.group_id = None;
        }
    }
    let frame_pages: HashMap<String, String> = frames.iter().map(|f| (f.id.clone(), f.page_id.clone())).collect();

    let mut comments: Vec<DesignComment> = Vec::new();
    let mut comment_ids: HashSet<String> = HashSet::new();
    for raw in raw_comments {
        let parsed =
            if comments.len() < DesignCanvasLimits::COMMENTS { parse_comment(raw, &page_of(raw)) } else { None };
        let Some(mut comment) = parsed else {
            dropped += 1;
            continue;
        };
        if comment_ids.contains(&comment.id) {
            dropped += 1;
            continue;
        }
        if let Some(ref fid) = comment.frame_id {
            if !frame_ids.contains(fid) {
                comment.frame_id = None;
            } else if let Some(fp) = frame_pages.get(fid) {
                comment.page_id = fp.clone();
            }
        }
        comment_ids.insert(comment.id.clone());
        comments.push(comment);
    }

    let removed_app_routes =
        parse_unique_tail(obj.get("removedAppRoutes"), is_app_route_key, DesignCanvasLimits::REMOVED_APP_ROUTES);
    let removed_component_cards = parse_unique_tail(
        obj.get("removedComponentCards"),
        is_component_card_key,
        DesignCanvasLimits::REMOVED_COMPONENT_CARDS,
    );

    let doc = sync_connectors(&DesignCanvas {
        version: 3,
        revision,
        pages,
        chat_pages,
        frames,
        comments,
        removed_app_routes,
        removed_component_cards,
    });
    DesignCanvasParseResult::Ok { doc, dropped }
}

fn parse_unique_tail(value: Option<&Value>, pred: fn(&str) -> bool, max: usize) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && pred(s)
            && seen.insert(s.to_owned())
        {
            out.push(s.to_owned());
        }
    }
    let start = out.len().saturating_sub(max);
    let tail = out.split_off(start);
    (!tail.is_empty()).then_some(tail)
}

fn parse_pages(value: Option<&Value>) -> (Vec<DesignPage>, usize) {
    let mut pages = Vec::new();
    let mut ids = HashSet::new();
    let mut dropped = 0usize;
    if let Some(arr) = value.and_then(Value::as_array) {
        for raw in arr {
            let Some(obj) = raw.as_object() else {
                continue;
            };
            let Some(id) = identifier(obj.get("id")) else {
                continue;
            };
            if !ids.insert(id.clone()) {
                continue;
            }
            if pages.len() >= DesignCanvasLimits::PAGES {
                dropped += 1;
                continue;
            }
            let name = page_name(obj.get("name"), pages.len());
            let named_for =
                obj.get("namedFor").and_then(Value::as_str).filter(|s| is_design_chat_id(s)).map(str::to_owned);
            pages.push(DesignPage { id, name, named_for });
        }
    }
    if pages.is_empty() {
        pages.push(DesignPage { id: DESIGN_FIRST_PAGE_ID.to_owned(), name: "Page 1".to_owned(), named_for: None });
    }
    (pages, dropped)
}

fn page_name(value: Option<&Value>, index: usize) -> String {
    if let Some(s) = value.and_then(Value::as_str) {
        let trimmed = aiden_shared::js::trim(s);
        let clipped = slice_utf16_floor(trimmed, DesignCanvasLimits::PAGE_NAME_CHARS);
        if !clipped.is_empty() {
            return clipped.to_owned();
        }
    }
    format!("Page {}", index + 1)
}

fn parse_frame(value: &Value, page_id: &str) -> Option<DesignFrame> {
    let obj = value.as_object()?;
    let id = identifier(obj.get("id"))?;
    let kind = DesignFrameKind::parse(obj.get("kind").and_then(Value::as_str)?)?;
    let x = finite(obj.get("x"))?;
    let y = finite(obj.get("y"))?;
    let w = finite(obj.get("w"))?;
    let h = finite(obj.get("h"))?;

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(|s| slice_utf16_floor(s, DesignCanvasLimits::TITLE_CHARS).to_owned())
        .unwrap_or_default();
    let created_by = match obj.get("createdBy").and_then(Value::as_str) {
        Some("aiden") => DesignAuthor::Aiden,
        _ => DesignAuthor::Person,
    };

    let mut frame = DesignFrame {
        id,
        kind,
        title,
        x: clamp_coord(x),
        y: clamp_coord(y),
        w: clamp_size(w, kind, true),
        h: clamp_size(h, kind, false),
        group_id: identifier(obj.get("groupId")),
        design_width: None,
        path: None,
        media_id: None,
        chat_id: None,
        text: None,
        size: None,
        shape: None,
        fill: None,
        radius: None,
        color: None,
        stroke_width: None,
        ends: None,
        arrow: None,
        points: None,
        handles: None,
        closed: None,
        print_mode: None,
        paper: None,
        guide: None,
        dark: None,
        tweaks: None,
        tweak_versions: None,
        app_root: None,
        route: None,
        component_file: None,
        export_name: None,
        viewport: None,
        scale: None,
        color_scheme: None,
        label: None,
        variant_of: None,
        measures: None,
        ready_for_dev: None,
        hidden: None,
        locked: None,
        page_id: page_id.to_owned(),
        created_by,
    };

    if !matches!(kind, DesignFrameKind::App | DesignFrameKind::Component)
        && let Some(dw) = obj.get("designWidth").and_then(Value::as_f64)
        && dw.fract() == 0.0
        && let Some(dw_u32) = DESIGN_WIDTHS.iter().copied().find(|&w| w as f64 == dw)
    {
        frame.design_width = Some(dw_u32);
    }

    if matches!(kind, DesignFrameKind::File | DesignFrameKind::Image) {
        let path = obj.get("path").and_then(Value::as_str)?;
        if !is_design_relative_path(path) {
            return None;
        }
        frame.path = Some(path.to_owned());
    }
    if kind == DesignFrameKind::App && !parse_app_fields(&mut frame, obj) {
        return None;
    }
    if kind == DesignFrameKind::Component && !parse_component_fields(&mut frame, obj) {
        return None;
    }
    if kind == DesignFrameKind::Styles {
        let root = obj.get("appRoot").and_then(Value::as_str)?;
        if !is_app_root(root) {
            return None;
        }
        frame.app_root = Some(root.to_owned());
    }
    if kind == DesignFrameKind::Artifact {
        let media_id = identifier(obj.get("mediaId"))?;
        frame.media_id = Some(media_id);
        if let Some(cid) = obj.get("chatId").and_then(Value::as_str).filter(|s| is_design_chat_id(s)) {
            frame.chat_id = Some(cid.to_owned());
        }
    }
    if matches!(kind, DesignFrameKind::Note | DesignFrameKind::Text) {
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .map(|s| slice_utf16_floor(s, DesignCanvasLimits::NOTE_CHARS).to_owned())
            .unwrap_or_default();
        frame.text = Some(text);
        if let Some(size) = obj.get("size").and_then(Value::as_str).and_then(DesignTextSize::parse) {
            frame.size = Some(size);
        }
    }
    if kind == DesignFrameKind::Shape {
        let shape = match obj.get("shape").and_then(Value::as_str)? {
            "rect" => DesignShapeKind::Rect,
            "oval" => DesignShapeKind::Oval,
            _ => return None,
        };
        frame.shape = Some(shape);
        if let Some(text) = obj.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            frame.text = Some(slice_utf16_floor(text, DesignCanvasLimits::NOTE_CHARS).to_owned());
        }
        if let Some(fill) = obj.get("fill").and_then(Value::as_str).and_then(DesignColor::parse) {
            frame.fill = Some(fill);
        }
    }
    if matches!(kind, DesignFrameKind::Note | DesignFrameKind::Frame)
        && let Some(fill) = obj.get("fill").and_then(Value::as_str).and_then(DesignColor::parse)
    {
        frame.fill = Some(fill);
    }
    if (kind == DesignFrameKind::Frame
        || (kind == DesignFrameKind::Shape && frame.shape == Some(DesignShapeKind::Rect)))
        && let Some(radius) = finite(obj.get("radius"))
    {
        frame.radius = Some(js_round(radius).clamp(0.0, DesignCanvasLimits::MAX_RADIUS));
    }
    if can_design_guide(kind)
        && let Some(guide) = obj.get("guide").and_then(Value::as_str).and_then(DesignGuide::parse)
    {
        frame.guide = Some(guide);
    }
    if obj.get("hidden").and_then(Value::as_bool) == Some(true) {
        frame.hidden = Some(true);
    }
    if obj.get("locked").and_then(Value::as_bool) == Some(true) {
        frame.locked = Some(true);
    }
    if can_mark_ready_for_dev(kind)
        && let Some(raw_rfd) = obj.get("readyForDev")
    {
        frame.ready_for_dev = parse_ready_for_dev(Some(raw_rfd));
    }
    if is_design_printable(kind) && obj.get("dark").and_then(Value::as_bool) == Some(true) {
        frame.dark = Some(true);
    }
    if kind == DesignFrameKind::File {
        frame.tweaks = parse_design_tweak_values(obj.get("tweaks"));
        frame.tweak_versions = parse_design_tweak_versions(obj.get("tweakVersions"));
    }
    if (matches!(kind, DesignFrameKind::Shape | DesignFrameKind::Text | DesignFrameKind::Note) || is_design_line(kind))
        && let Some(color) = obj.get("color").and_then(Value::as_str).and_then(DesignColor::parse)
    {
        frame.color = Some(color);
    }
    if (kind == DesignFrameKind::Shape || is_design_line(kind))
        && let Some(sw) = finite(obj.get("strokeWidth"))
    {
        frame.stroke_width = Some(sw.clamp(DesignCanvasLimits::MIN_STROKE_WIDTH, DesignCanvasLimits::MAX_STROKE_WIDTH));
    }
    if kind == DesignFrameKind::Connector {
        let ends_arr = obj.get("ends")?.as_array()?;
        if ends_arr.len() != 2 {
            return None;
        }
        let from = parse_end(&ends_arr[0])?;
        let to = parse_end(&ends_arr[1])?;
        frame.ends = Some([from, to]);
        frame.arrow = match obj.get("arrow").and_then(Value::as_str) {
            Some("end") => Some(DesignArrow::End),
            Some("both") => Some(DesignArrow::Both),
            _ => None,
        };
    }
    if is_design_printable(kind) {
        frame.print_mode = match obj.get("printMode").and_then(Value::as_str) {
            Some("flow") => Some(DesignPrintMode::Flow),
            Some("fixed") => Some(DesignPrintMode::Fixed),
            _ => None,
        };
        frame.paper = match obj.get("paper").and_then(Value::as_str) {
            Some("letter") => Some(DesignPaper::Letter),
            Some("a4") => Some(DesignPaper::A4),
            _ => None,
        };
    }
    if kind == DesignFrameKind::Stroke {
        let points = parse_fractions(obj.get("points"), 0.0)?;
        if points.len() < 2 {
            return None;
        }
        let handles = parse_fractions(obj.get("handles"), 1.0).filter(|h| h.len() == points.len());
        let closed = (obj.get("closed").and_then(Value::as_bool) == Some(true) && handles.is_some()).then_some(true);
        frame.points = Some(points);
        frame.handles = handles;
        frame.closed = closed;
    }
    Some(frame)
}

fn parse_app_fields(frame: &mut DesignFrame, obj: &Object) -> bool {
    let Some(app_root) = obj.get("appRoot").and_then(Value::as_str).filter(|s| is_app_root(s)) else {
        return false;
    };
    let Some(route) = app_route_from(obj.get("route")) else {
        return false;
    };
    let Some(vp_obj) = obj.get("viewport").and_then(Value::as_object) else {
        return false;
    };
    let (Some(width), Some(height)) =
        (is_app_viewport_side(vp_obj.get("width")), is_app_viewport_side(vp_obj.get("height")))
    else {
        return false;
    };
    let Some(raw_scale) = is_app_scale(obj.get("scale")) else {
        return false;
    };
    let viewport = AppViewport { width, height };
    let scale = fit_app_scale(viewport, raw_scale, DesignCanvasLimits::MAX_SIZE as i64);
    let (w, h) = app_frame_box(viewport, scale);
    frame.app_root = Some(app_root.to_owned());
    frame.route = Some(route);
    frame.viewport = Some(viewport);
    frame.scale = Some(scale);
    frame.w = w as f64;
    frame.h = h as f64;
    frame.color_scheme = match obj.get("colorScheme").and_then(Value::as_str) {
        Some("light") => Some(DesignColorScheme::Light),
        Some("dark") => Some(DesignColorScheme::Dark),
        _ => None,
    };
    if let Some(label) = obj.get("label").and_then(Value::as_str)
        && !aiden_shared::js::trim(label).is_empty()
    {
        frame.label = Some(slice_utf16_floor(label, AppFrameLimits::LABEL_CHARS).to_owned());
    }
    frame.variant_of = identifier(obj.get("variantOf"));
    true
}

fn parse_component_fields(frame: &mut DesignFrame, obj: &Object) -> bool {
    let Some(app_root) = obj.get("appRoot").and_then(Value::as_str).filter(|s| is_app_root(s)) else {
        return false;
    };
    let Some(component_file) = obj.get("componentFile").and_then(Value::as_str).filter(|s| is_component_canvas_file(s))
    else {
        return false;
    };
    let Some(export_name) = obj.get("exportName").and_then(Value::as_str).filter(|s| is_component_export_name(s))
    else {
        return false;
    };
    let Some(vp_obj) = obj.get("viewport").and_then(Value::as_object) else {
        return false;
    };
    let (Some(width), Some(height)) =
        (is_component_viewport_width(vp_obj.get("width")), is_component_viewport_height(vp_obj.get("height")))
    else {
        return false;
    };
    let Some(raw_scale) = is_app_scale(obj.get("scale")) else {
        return false;
    };
    let viewport = AppViewport { width, height };
    let scale = fit_app_scale(viewport, raw_scale, DesignCanvasLimits::MAX_SIZE as i64);
    let (w, h) = app_frame_box(viewport, scale);
    frame.app_root = Some(app_root.to_owned());
    frame.component_file = Some(component_file.to_owned());
    frame.export_name = Some(export_name.to_owned());
    frame.viewport = Some(viewport);
    frame.scale = Some(scale);
    frame.w = w as f64;
    frame.h = h as f64;
    frame.color_scheme = match obj.get("colorScheme").and_then(Value::as_str) {
        Some("light") => Some(DesignColorScheme::Light),
        Some("dark") => Some(DesignColorScheme::Dark),
        _ => None,
    };
    if let Some(label) = obj.get("label").and_then(Value::as_str)
        && !aiden_shared::js::trim(label).is_empty()
    {
        frame.label = Some(slice_utf16_floor(label, AppFrameLimits::LABEL_CHARS).to_owned());
    }
    true
}

fn parse_end(value: &Value) -> Option<DesignConnectorEnd> {
    let obj = value.as_object()?;
    let x = finite(obj.get("x"))?;
    let y = finite(obj.get("y"))?;
    let frame_id = identifier(obj.get("frameId"));
    let side =
        if frame_id.is_some() { obj.get("side").and_then(Value::as_str).and_then(DesignSide::parse) } else { None };
    Some(DesignConnectorEnd { x: clamp_coord(x), y: clamp_coord(y), frame_id, side })
}

fn parse_fractions(value: Option<&Value>, reach: f64) -> Option<Vec<[f64; 2]>> {
    let arr = value?.as_array()?;
    let mut points = Vec::new();
    for item in arr.iter().take(DesignCanvasLimits::STROKE_POINTS) {
        let pair = item.as_array()?;
        if pair.len() != 2 {
            return None;
        }
        let px = finite(pair.first())?;
        let py = finite(pair.get(1))?;
        points.push([px.clamp(-reach, 1.0 + reach), py.clamp(-reach, 1.0 + reach)]);
    }
    Some(points)
}

fn parse_comment(value: &Value, page_id: &str) -> Option<DesignComment> {
    let obj = value.as_object()?;
    let id = identifier(obj.get("id"))?;
    let x = finite(obj.get("x"))?;
    let y = finite(obj.get("y"))?;
    let note_str = obj.get("note")?.as_str()?;
    let state = match obj.get("state")?.as_str()? {
        "open" => DesignCommentState::Open,
        "sent" => DesignCommentState::Sent,
        "resolved" => DesignCommentState::Resolved,
        _ => return None,
    };
    let anchor_state = match obj.get("anchorState")?.as_str()? {
        "anchored" => DesignAnchorState::Anchored,
        "stale" => DesignAnchorState::Stale,
        "lost" => DesignAnchorState::Lost,
        _ => return None,
    };
    let created_at = obj.get("createdAt")?.as_str()?;
    if utf16_len(created_at) > MAX_TIMESTAMP_CHARS {
        return None;
    }

    let frame_id = identifier(obj.get("frameId"));
    let anchor = parse_anchor(obj.get("anchor"));
    let marks = parse_marks(obj.get("marks"));
    let queued =
        (obj.get("queued").and_then(Value::as_bool) == Some(true) && state == DesignCommentState::Open).then_some(true);
    let sent_at = if state != DesignCommentState::Open { timestamp(obj.get("sentAt")) } else { None };
    let resolved_at = if state == DesignCommentState::Resolved { timestamp(obj.get("resolvedAt")) } else { None };
    let reply = obj.get("reply").and_then(Value::as_object).and_then(|r| {
        let text = r.get("text")?.as_str()?;
        if aiden_shared::js::trim(text).is_empty() {
            return None;
        }
        let at = timestamp(r.get("at"))?;
        Some(DesignCommentReply { text: slice_utf16_floor(text, DesignCanvasLimits::REPLY_CHARS).to_owned(), at })
    });
    let chat_id = obj.get("chatId").and_then(Value::as_str).filter(|s| is_design_chat_id(s)).map(str::to_owned);

    Some(DesignComment {
        id,
        page_id: page_id.to_owned(),
        frame_id,
        x: clamp_coord(x),
        y: clamp_coord(y),
        anchor,
        marks,
        note: slice_utf16_floor(note_str, DesignCanvasLimits::NOTE_CHARS).to_owned(),
        state,
        anchor_state,
        created_at: created_at.to_owned(),
        queued,
        sent_at,
        resolved_at,
        reply,
        chat_id,
    })
}

fn parse_anchor(value: Option<&Value>) -> Option<DesignCommentAnchor> {
    let obj = value?.as_object()?;
    let comment_id = identifier(obj.get("commentId"))?;
    let selector = obj.get("selector")?.as_str()?;
    let text = obj.get("text")?.as_str()?;
    let tag = obj.get("tag")?.as_str()?;
    let source_path = obj.get("sourcePath").and_then(Value::as_str).filter(|s| is_source_stamp(s)).map(str::to_owned);
    let rect = parse_rect(obj.get("rect"));
    let point = obj.get("point").and_then(Value::as_array).and_then(|arr| {
        if arr.len() != 2 {
            return None;
        }
        Some([clamp_coord(finite(arr.first())?), clamp_coord(finite(arr.get(1))?)])
    });
    let html = obj
        .get("html")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| clipped_unicode(s, DesignCanvasLimits::ANCHOR_HTML_CHARS, ""));
    Some(DesignCommentAnchor {
        comment_id,
        selector: slice_utf16_floor(selector, MAX_SELECTOR_CHARS).to_owned(),
        text: slice_utf16_floor(text, DesignCanvasLimits::NOTE_CHARS).to_owned(),
        tag: slice_utf16_floor(tag, MAX_TAG_CHARS).to_owned(),
        source_path,
        rect,
        point,
        html,
    })
}

fn parse_rect(value: Option<&Value>) -> Option<DesignRect> {
    let obj = value?.as_object()?;
    let x = finite(obj.get("x"))?;
    let y = finite(obj.get("y"))?;
    let w = finite(obj.get("w"))?;
    let h = finite(obj.get("h"))?;
    Some(DesignRect { x: clamp_coord(x), y: clamp_coord(y), w: clamp_coord(w).max(0.0), h: clamp_coord(h).max(0.0) })
}

fn timestamp(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= MAX_TIMESTAMP_CHARS).then(|| s.to_owned())
}

fn parse_marks(value: Option<&Value>) -> Option<Vec<DesignCommentMark>> {
    let arr = value?.as_array()?;
    let mut marks = Vec::new();
    for raw in arr.iter().take(MAX_MARKS) {
        let Some(pts_arr) = raw.as_object().and_then(|o| o.get("points")).and_then(Value::as_array) else {
            continue;
        };
        let mut points = Vec::new();
        for pt in pts_arr.iter().take(MAX_MARK_POINTS) {
            let Some(pair) = pt.as_array() else {
                continue;
            };
            if pair.len() != 2 {
                continue;
            }
            if let (Some(px), Some(py)) = (finite(pair.first()), finite(pair.get(1))) {
                points.push([clamp_coord(px), clamp_coord(py)]);
            }
        }
        if !points.is_empty() {
            marks.push(DesignCommentMark { points });
        }
    }
    (!marks.is_empty()).then_some(marks)
}

fn identifier(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= MAX_ID_CHARS).then(|| s.to_owned())
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|n| n.is_finite())
}

fn clamp_coord(value: f64) -> f64 {
    value.clamp(-DesignCanvasLimits::MAX_COORD, DesignCanvasLimits::MAX_COORD)
}

fn clamp_size(value: f64, kind: DesignFrameKind, is_width: bool) -> f64 {
    let (min_w, min_h) = design_min_box(kind);
    let min = if is_width { min_w } else { min_h };
    value.clamp(min, DesignCanvasLimits::MAX_SIZE)
}
