//! Design canvas document <-> node adapter (`renderer/design/canvas-adapter-core.ts`).
//!
//! Translates a [`DesignCanvas`] page into positioned canvas nodes and applies position, resize,
//! and remove edits back into the document. Reuses `aiden-design-core` placement, connectors,
//! comments, app-frame, and component-frame logic directly.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use aiden_design_core::app_frame::{
    APP_DEFAULT_VIEWPORT, AppResizeMode, AppResizeSide, AppViewport, EdgeResizeDrag, EdgeResizeFrame, app_edge_resize,
    app_frame_box, app_resize_scale,
};
use aiden_design_core::comments::comments_without_frames;
use aiden_design_core::component_frame::{COMPONENT_DEFAULT_VIEWPORT, component_edge_resize, component_frame_box};
use aiden_design_core::connectors::{DesignPoint, connector_geometry, sync_connectors, translate_connector};
use aiden_design_core::placement::{CopyFramesOptions, SizeAxis, clamp_coord, clamp_size, copy_frames};
pub use aiden_design_core::placement::{DESIGN_FRAME_GAP, PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, is_design_container, is_design_line,
};

/// How far a duplicate sits from its original (`DESIGN_DUPLICATE_OFFSET`).
pub const DESIGN_DUPLICATE_OFFSET: f64 = 32.0;

/// Payload attached to a rendered canvas node.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignNodeData {
    /// Underlying canvas frame.
    pub frame: DesignFrame,
    /// Connector's two ends in canvas units, for connector nodes.
    pub ends: Option<[DesignPoint; 2]>,
}

/// Optional pointer-events override for line/connector nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignNodeStyle {
    /// Pointer events rule (`"none"` for lines/connectors).
    pub pointer_events: &'static str,
}

/// Canvas node derived from a [`DesignFrame`] (`DesignNode`).
#[derive(Debug, Clone, PartialEq)]
pub struct DesignNode {
    /// Frame id.
    pub id: String,
    /// Frame kind (`node.type`).
    pub kind: DesignFrameKind,
    /// Top-left position in canvas units.
    pub position: DesignPoint,
    /// Width in canvas units.
    pub width: f64,
    /// Height in canvas units.
    pub height: f64,
    /// Whether selected in the canvas.
    pub selected: bool,
    /// Hidden flag (`true` if frame or its container is hidden).
    pub hidden: bool,
    /// Draggable flag (`false` when locked).
    pub draggable: Option<bool>,
    /// Deletable flag (`false` when locked).
    pub deletable: Option<bool>,
    /// Optional class name (`"design-locked"` when locked).
    pub class_name: Option<&'static str>,
    /// Node data payload.
    pub data: DesignNodeData,
    /// Optional style overrides (pointer-events: none for line kinds).
    pub style: Option<DesignNodeStyle>,
}

/// One node change event emitted by the canvas (`NodeChange<DesignNode>`).
#[derive(Debug, Clone, PartialEq)]
pub enum NodeChange {
    /// Non-document add notification (ignored).
    Add {
        /// Target frame id.
        id: String,
    },
    /// Non-document replace notification (ignored).
    Replace {
        /// Target frame id.
        id: String,
    },
    /// Selection toggle (ignored as a document edit).
    Select {
        /// Target frame id.
        id: String,
        /// New selected state.
        selected: bool,
    },
    /// Frame removal.
    Remove {
        /// Target frame id.
        id: String,
    },
    /// Position update.
    Position {
        /// Target frame id.
        id: String,
        /// New top-left position, if present.
        position: Option<DesignPoint>,
        /// Dragging flag during a drag gesture (`Some(true)` while dragging, `Some(false)` on end).
        dragging: Option<bool>,
    },
    /// Dimensions update (measurement or resize).
    Dimensions {
        /// Target frame id.
        id: String,
        /// New `(width, height)`, if present.
        dimensions: Option<(f64, f64)>,
        /// Resizing flag during a resize gesture (`Some(true)` while resizing, `Some(false)` on end).
        resizing: Option<bool>,
        /// True when dimensions came from explicit attribute resize rather than DOM measurement.
        set_attributes: bool,
    },
}

/// One page as canvas nodes; frames on other pages are not drawn (`nodesFromCanvas`).
///
/// Containers (`group`, `frame`) are listed first so their members draw above them.
pub fn nodes_from_canvas(doc: &DesignCanvas, page_id: &str, selection: &HashSet<String>) -> Vec<DesignNode> {
    let on_page: Vec<&DesignFrame> = doc.frames.iter().filter(|f| f.page_id == page_id).collect();
    let containers = on_page.iter().copied().filter(|f| is_design_container(f.kind));
    let others = on_page.iter().copied().filter(|f| !is_design_container(f.kind));
    let by_id: HashMap<&str, &DesignFrame> = doc.frames.iter().map(|f| (f.id.as_str(), f)).collect();

    containers
        .chain(others)
        .map(|frame| {
            let geometry = (frame.kind == DesignFrameKind::Connector).then(|| connector_geometry(&by_id, frame));
            let (x, y, w, h) = match geometry {
                Some(ref g) => (g.box_rect.x, g.box_rect.y, g.box_rect.w, g.box_rect.h),
                None => (frame.x, frame.y, frame.w, frame.h),
            };
            let hidden = frame.hidden == Some(true)
                || frame.group_id.as_deref().and_then(|gid| by_id.get(gid)).is_some_and(|g| g.hidden == Some(true));
            let locked = frame.locked == Some(true);
            DesignNode {
                id: frame.id.clone(),
                kind: frame.kind,
                position: DesignPoint { x, y },
                width: w,
                height: h,
                selected: selection.contains(&frame.id),
                hidden,
                draggable: locked.then_some(false),
                deletable: locked.then_some(false),
                class_name: locked.then_some("design-locked"),
                data: DesignNodeData { frame: frame.clone(), ends: geometry.map(|g| g.ends) },
                style: is_design_line(frame.kind).then_some(DesignNodeStyle { pointer_events: "none" }),
            }
        })
        .collect()
}

/// What Present and Open full window draw for one frame (`presentedFrameIds`):
/// the frame, its nested members (at any depth), and connectors whose attached ends are all
/// inside that set. Neighbours, even overlapping ones, are left out.
pub fn presented_frame_ids(doc: &DesignCanvas, id: &str) -> HashSet<String> {
    let mut shown = HashSet::new();
    if !doc.frames.iter().any(|f| f.id == id) {
        return shown;
    }
    shown.insert(id.to_owned());

    let mut grew = true;
    while grew {
        grew = false;
        for frame in &doc.frames {
            if !shown.contains(&frame.id)
                && let Some(ref gid) = frame.group_id
                && shown.contains(gid)
            {
                shown.insert(frame.id.clone());
                grew = true;
            }
        }
    }

    for frame in &doc.frames {
        if frame.kind != DesignFrameKind::Connector || shown.contains(&frame.id) {
            continue;
        }
        let Some(ref ends) = frame.ends else {
            continue;
        };
        let attached: Vec<&str> = ends.iter().filter_map(|e| e.frame_id.as_deref()).collect();
        if !attached.is_empty() && attached.iter().all(|fid| shown.contains(*fid)) {
            shown.insert(frame.id.clone());
        }
    }
    shown
}

#[derive(Clone, Copy)]
struct BoxState {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy)]
struct PendingEdgeDrag {
    side: AppResizeSide,
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
}

/// Applies position, resize, and remove changes to `doc` (`applyNodeChanges`).
///
/// Returns `Cow::Borrowed(doc)` when nothing in `changes` edited the document so callers can
/// skip saves, and `Cow::Owned(next)` when the document changed.
pub fn apply_node_changes<'a>(
    doc: &'a DesignCanvas,
    changes: &[NodeChange],
    resize_modes: Option<&HashMap<String, AppResizeMode>>,
) -> Cow<'a, DesignCanvas> {
    let original: HashMap<&str, &DesignFrame> = doc.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut boxes: HashMap<String, BoxState> = HashMap::new();
    let mut scales: HashMap<String, f64> = HashMap::new();
    let mut viewports: HashMap<String, AppViewport> = HashMap::new();
    let mut edge_drags: HashMap<String, PendingEdgeDrag> = HashMap::new();
    let mut moved: HashSet<String> = HashSet::new();
    let mut removed: HashSet<String> = HashSet::new();

    let edge_of = |id: &str| -> Option<AppResizeSide> {
        let mode = resize_modes?.get(id).copied()?;
        let kind = original.get(id)?.kind;
        if !matches!(kind, DesignFrameKind::App | DesignFrameKind::Component) {
            return None;
        }
        match mode {
            AppResizeMode::Corner => None,
            AppResizeMode::Left => Some(AppResizeSide::Left),
            AppResizeMode::Right => Some(AppResizeSide::Right),
            AppResizeMode::Top => Some(AppResizeSide::Top),
            AppResizeMode::Bottom => Some(AppResizeSide::Bottom),
        }
    };

    for change in changes {
        match change {
            NodeChange::Add { .. } | NodeChange::Replace { .. } | NodeChange::Select { .. } => {}
            NodeChange::Remove { id } => {
                let Some(frame) = original.get(id.as_str()) else {
                    continue;
                };
                if frame.locked == Some(true) {
                    continue;
                }
                removed.insert(id.clone());
            }
            NodeChange::Position { id, position, .. } => {
                let Some(frame) = original.get(id.as_str()) else {
                    continue;
                };
                if frame.locked == Some(true) {
                    continue;
                }
                let Some(pos) = position else {
                    continue;
                };
                if let Some(side) = edge_of(id) {
                    let entry = edge_drags.entry(id.clone()).or_insert(PendingEdgeDrag {
                        side,
                        x: None,
                        y: None,
                        w: None,
                        h: None,
                    });
                    entry.side = side;
                    entry.x = Some(pos.x);
                    entry.y = Some(pos.y);
                    continue;
                }
                let b = boxes.entry(id.clone()).or_insert(BoxState { x: frame.x, y: frame.y, w: frame.w, h: frame.h });
                b.x = clamp_coord(pos.x);
                b.y = clamp_coord(pos.y);
                moved.insert(id.clone());
            }
            NodeChange::Dimensions { id, dimensions, resizing, set_attributes } => {
                let Some(frame) = original.get(id.as_str()) else {
                    continue;
                };
                if frame.locked == Some(true) {
                    continue;
                }
                let Some((width, height)) = *dimensions else {
                    continue;
                };
                if resizing.is_none() && !set_attributes {
                    continue;
                }
                if frame.kind == DesignFrameKind::Connector {
                    continue;
                }
                if let Some(side) = edge_of(id) {
                    let entry = edge_drags.entry(id.clone()).or_insert(PendingEdgeDrag {
                        side,
                        x: None,
                        y: None,
                        w: None,
                        h: None,
                    });
                    entry.side = side;
                    entry.w = Some(width);
                    entry.h = Some(height);
                    continue;
                }
                let b = boxes.entry(id.clone()).or_insert(BoxState { x: frame.x, y: frame.y, w: frame.w, h: frame.h });
                if matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component) {
                    let default_vp = if frame.kind == DesignFrameKind::Component {
                        COMPONENT_DEFAULT_VIEWPORT
                    } else {
                        APP_DEFAULT_VIEWPORT
                    };
                    let vp = frame.viewport.unwrap_or(default_vp);
                    let w_arg = if width != b.w || height == b.h { Some(width) } else { None };
                    let scale = app_resize_scale(Some(vp), w_arg, Some(height), DesignCanvasLimits::MAX_SIZE as i64);
                    let (shown_w, shown_h) = if frame.kind == DesignFrameKind::Component {
                        component_frame_box(vp, scale)
                    } else {
                        app_frame_box(vp, scale)
                    };
                    scales.insert(id.clone(), scale);
                    b.w = shown_w as f64;
                    b.h = shown_h as f64;
                    continue;
                }
                b.w = clamp_size(width, Some(frame.kind), Some(SizeAxis::W));
                b.h = clamp_size(height, Some(frame.kind), Some(SizeAxis::H));
            }
        }
    }

    for (id, pending) in &edge_drags {
        let Some(frame) = original.get(id.as_str()) else {
            continue;
        };
        let ef = EdgeResizeFrame {
            x: frame.x,
            y: frame.y,
            w: frame.w,
            h: frame.h,
            viewport: frame.viewport,
            scale: frame.scale,
        };
        let drag = EdgeResizeDrag { x: pending.x, y: pending.y, w: pending.w, h: pending.h };
        let next = if frame.kind == DesignFrameKind::Component {
            component_edge_resize(ef, pending.side, drag, DesignCanvasLimits::MAX_SIZE as i64)
        } else {
            app_edge_resize(ef, pending.side, drag, DesignCanvasLimits::MAX_SIZE as i64)
        };
        boxes.insert(
            id.clone(),
            BoxState { x: clamp_coord(next.x), y: clamp_coord(next.y), w: next.w as f64, h: next.h as f64 },
        );
        viewports.insert(id.clone(), next.viewport);
    }

    // A moved container carries its members unless a member moved on its own in the same batch.
    for id in &moved {
        let Some(group) = original.get(id.as_str()) else {
            continue;
        };
        if !is_design_container(group.kind) {
            continue;
        }
        let Some(gbox) = boxes.get(id).copied() else {
            continue;
        };
        let dx = gbox.x - group.x;
        let dy = gbox.y - group.y;
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        for member in &doc.frames {
            if member.group_id.as_deref() != Some(id.as_str()) || moved.contains(&member.id) {
                continue;
            }
            let mbox = boxes.entry(member.id.clone()).or_insert(BoxState {
                x: member.x,
                y: member.y,
                w: member.w,
                h: member.h,
            });
            mbox.x = clamp_coord(mbox.x + dx);
            mbox.y = clamp_coord(mbox.y + dy);
        }
    }

    let mut changed = !removed.is_empty();
    let mut frames = Vec::with_capacity(doc.frames.len());
    for frame in &doc.frames {
        if removed.contains(&frame.id) {
            continue;
        }
        let mut next = frame.clone();
        let mut frame_changed = false;
        if let Some(b) = boxes.get(&frame.id).copied() {
            if frame.kind == DesignFrameKind::Connector {
                let drawn = connector_geometry(&original, frame).box_rect;
                let translated = translate_connector(frame, b.x - drawn.x, b.y - drawn.y);
                if translated != *frame {
                    next = translated;
                    frame_changed = true;
                }
            } else {
                let viewport = viewports.get(&frame.id).copied();
                let own = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
                let reflowed = viewport.is_some_and(|vp| vp.width != own.width || vp.height != own.height);
                if reflowed || b.x != frame.x || b.y != frame.y || b.w != frame.w || b.h != frame.h {
                    next.x = b.x;
                    next.y = b.y;
                    next.w = b.w;
                    next.h = b.h;
                    if let Some(scale) = scales.get(&frame.id).copied() {
                        next.scale = Some(scale);
                    }
                    if let Some(vp) = viewport {
                        next.viewport = Some(vp);
                    }
                    frame_changed = true;
                }
            }
        }
        if next.group_id.as_deref().is_some_and(|gid| removed.contains(gid)) {
            next.group_id = None;
            frame_changed = true;
        }
        if frame_changed {
            changed = true;
        }
        frames.push(next);
    }

    if !changed {
        return Cow::Borrowed(doc);
    }

    let comments =
        if !removed.is_empty() { comments_without_frames(&doc.comments, &removed) } else { doc.comments.clone() };
    let mut updated = doc.clone();
    updated.frames = frames;
    updated.comments = comments;
    Cow::Owned(sync_connectors(&updated))
}

/// Outcome of deciding whether a gesture batch should record an undo step (`gestureEdit`).
pub struct GestureEditPlan<'a, F> {
    /// Whether this batch should record a new undo entry.
    pub record: bool,
    /// Applies the edit and advances the gesture flag on first actual change.
    pub mutate: Box<dyn FnMut(&DesignCanvas) -> DesignCanvas + 'a>,
    _marker: std::marker::PhantomData<F>,
}

/// One undo step per drag or resize (`gestureEdit`).
///
/// The first change of a gesture that alters the canvas records the step; later changes join it,
/// and the gesture's last change ends it.
pub fn gesture_edit<'a, F>(gesture: &'a mut bool, edits: &[NodeChange], mut mutate: F) -> GestureEditPlan<'a, F>
where
    F: FnMut(&DesignCanvas) -> DesignCanvas + 'a,
{
    let mut has_true = false;
    let mut has_false = false;
    for entry in edits {
        let flag = match entry {
            NodeChange::Position { dragging, .. } => *dragging,
            NodeChange::Dimensions { resizing, .. } => *resizing,
            _ => None,
        };
        if flag == Some(true) {
            has_true = true;
        } else if flag == Some(false) {
            has_false = true;
        }
    }

    if has_true {
        if *gesture {
            return GestureEditPlan { record: false, mutate: Box::new(mutate), _marker: std::marker::PhantomData };
        }
        let mut first = true;
        return GestureEditPlan {
            record: true,
            mutate: Box::new(move |doc: &DesignCanvas| {
                let next = mutate(doc);
                if first && next != *doc {
                    *gesture = true;
                }
                first = false;
                next
            }),
            _marker: std::marker::PhantomData,
        };
    }

    if has_false {
        let record = !*gesture;
        *gesture = false;
        return GestureEditPlan { record, mutate: Box::new(mutate), _marker: std::marker::PhantomData };
    }

    GestureEditPlan { record: true, mutate: Box::new(mutate), _marker: std::marker::PhantomData }
}

/// Result of [`duplicate_frames`].
#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateFramesResult<'a> {
    /// Resulting canvas document (borrowed unchanged when nothing was copied).
    pub doc: Cow<'a, DesignCanvas>,
    /// Styles frame ids that could not be duplicated because only one per app root may exist.
    pub existing: Vec<String>,
}

/// Copies frames 32 px down and right (`duplicateFrames`).
pub fn duplicate_frames<'a>(
    doc: &'a DesignCanvas,
    ids: &[&str],
    new_id: impl FnMut() -> String,
) -> DuplicateFramesResult<'a> {
    let copied = copy_frames(
        doc,
        ids,
        new_id,
        CopyFramesOptions {
            dx: DESIGN_DUPLICATE_OFFSET,
            dy: DESIGN_DUPLICATE_OFFSET,
            created_by: DesignAuthor::Person,
            keep_group_lock: true,
        },
    );
    match copied {
        Some(res) => {
            let doc_out =
                if res.copies.is_empty() && res.doc == *doc { Cow::Borrowed(doc) } else { Cow::Owned(res.doc) };
            DuplicateFramesResult { doc: doc_out, existing: res.existing }
        }
        None => DuplicateFramesResult { doc: Cow::Borrowed(doc), existing: Vec::new() },
    }
}

/// Decision for a pending `canvas_focus` request (`CanvasFocusResolution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasFocusResolution {
    /// Keep waiting for frames to arrive or be measured.
    Wait,
    /// Drop the focus request.
    Drop,
    /// Fit these visible frame ids (empty = fit whole page).
    Fit(Vec<String>),
}

/// Input to [`resolve_canvas_focus`].
pub struct ResolveCanvasFocusInput<'a, F> {
    /// Frame ids requested (empty = whole page).
    pub requested_ids: &'a [&'a str],
    /// All node ids currently on the page.
    pub node_ids: &'a [&'a str],
    /// Hidden node ids on the page.
    pub hidden_ids: &'a [&'a str],
    /// Predicate reporting whether a node id has been measured.
    pub is_measured: F,
    /// Elapsed wait time in ms.
    pub waited_ms: u64,
    /// Maximum wait budget in ms.
    pub max_wait_ms: u64,
}

/// Decides whether a pending `canvas_focus` request should wait, drop, or fit (`resolveCanvasFocus`).
pub fn resolve_canvas_focus<F>(input: ResolveCanvasFocusInput<'_, F>) -> CanvasFocusResolution
where
    F: Fn(&str) -> bool,
{
    let hidden: HashSet<&str> = input.hidden_ids.iter().copied().collect();
    let visible_node_ids: Vec<&str> = input.node_ids.iter().copied().filter(|id| !hidden.contains(*id)).collect();
    let requested_visible: Vec<&str> = input.requested_ids.iter().copied().filter(|id| !hidden.contains(*id)).collect();

    if !input.requested_ids.is_empty() && requested_visible.is_empty() {
        return CanvasFocusResolution::Drop;
    }
    if input.requested_ids.is_empty() && !input.node_ids.is_empty() && visible_node_ids.is_empty() {
        return CanvasFocusResolution::Drop;
    }

    let present: Vec<&str> = requested_visible.iter().copied().filter(|id| visible_node_ids.contains(id)).collect();
    let measured_ids = if !present.is_empty() { &present } else { &visible_node_ids };
    let measured = !measured_ids.is_empty() && measured_ids.iter().all(|id| (input.is_measured)(id));
    let arriving = present.len() < requested_visible.len() || (!visible_node_ids.is_empty() && !measured);

    if arriving && input.waited_ms < input.max_wait_ms {
        return CanvasFocusResolution::Wait;
    }
    if !input.requested_ids.is_empty() && present.is_empty() {
        return CanvasFocusResolution::Drop;
    }
    CanvasFocusResolution::Fit(present.into_iter().map(str::to_owned).collect())
}
