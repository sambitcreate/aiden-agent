//! The drawing tools (`renderer/design/design-drawing.tsx`): text, artboards, shapes, arrows and
//! lines, the pencil and the pen. The tool's surface covers the canvas while one is picked, so a
//! press never pans, selects or drags underneath it.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::connectors::{DesignBox, DesignPoint, attach_target_at, sync_connectors};
use aiden_design_core::drawing::{
    CanvasStrokeGeometry, box_from_drag, container_at, regroup_frames, simplify_stroke, snap_angle, stroke_from_canvas,
};
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{
    DesignArrow, DesignCanvas, DesignColor, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignShapeKind,
    DesignTextSize, is_design_container,
};
use aiden_ui::Pal;
use aiden_ui::shape::ShapeExt;
use aiden_ui::toast::ToastKind;
use rune::shape::{LineCap, Shape};
use rune::{Drag, El, MagnifyEvent, Phase, PointerEvent, Tx, WheelEvent, canvas_with, el};

use crate::canvas_shell::design_canvas_state::{CANVAS_REGION_KEY, CanvasTool, DesignCanvasShell, DesignDrawTool};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;

/// Key of the surface that takes the pointer while a drawing tool is picked.
pub const DRAW_SURFACE_KEY: &str = "design-draw-surface";
/// Key prefix of the pen path's points (`.design-draft-point`).
pub const DRAFT_POINT_KEY: &str = "design-draft-point";

/// A press that moves no further than this, in pixels, is a click.
const CLICK_SLOP_PX: f64 = 4.0;
/// How near the first point, in pixels, a pen press closes the path.
const CLOSE_PATH_PX: f64 = 8.0;
/// Height of a new text item, in canvas units.
const TEXT_LINE_PX: f64 = 24.0;
/// Width of a text item placed with a click.
const CLICK_TEXT_W: f64 = 240.0;
/// Length of a line drawn with a click.
const CLICK_LINE: f64 = 160.0;
/// Outline of a new shape, connector and stroke (`DESIGN_DRAW_DEFAULTS`).
const SHAPE_STROKE: f64 = 2.0;
const CONNECTOR_STROKE: f64 = 2.0;
const STROKE_WIDTH: f64 = 3.0;

/// What a press and its drag are drawing, in canvas units.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawDraft {
    pub tool: DesignDrawTool,
    pub from: DesignPoint,
    pub to: DesignPoint,
    /// Every point so far (the pencil's line).
    pub trail: Vec<DesignPoint>,
    /// Shift keeps a box square.
    pub square: bool,
}

/// A pen path being clicked out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PenPath {
    pub anchors: Vec<DesignPoint>,
    pub handles: Vec<DesignPoint>,
    pub hover: Option<DesignPoint>,
    pub pressed: bool,
}

/// Half-drawn items and a connector end being dragged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawingState {
    pub draft: Option<DrawDraft>,
    pub pen: Option<PenPath>,
    /// A connector's end under the pointer: the connector, which end, and where.
    pub end_drag: Option<(String, usize, DesignPoint)>,
}

fn round_point(point: DesignPoint) -> DesignPoint {
    DesignPoint { x: (point.x + 0.5).floor(), y: (point.y + 0.5).floor() }
}

fn connector_end(point: DesignPoint, frame_id: Option<String>) -> DesignConnectorEnd {
    let at = round_point(point);
    DesignConnectorEnd { x: at.x, y: at.y, frame_id, side: None }
}

impl DesignCanvasShell {
    /// Canvas zoom, never zero.
    #[must_use]
    pub(crate) fn zoom(&self) -> f64 {
        if self.viewport.zoom > 0.0 { self.viewport.zoom } else { 1.0 }
    }

    /// A point on the pane in canvas units.
    fn canvas_point(&self, x: f32, y: f32) -> DesignPoint {
        let zoom = self.zoom();
        DesignPoint { x: (f64::from(x) - self.viewport.x) / zoom, y: (f64::from(y) - self.viewport.y) / zoom }
    }

    /// Picks Select or Hand, putting any drawing, comment or Inspect tool away.
    pub fn pick_canvas_tool(&mut self, tool: CanvasTool) {
        self.commenting = false;
        self.draw_tool = None;
        self.toolbar.tool = tool;
        self.inspect.set_inspect_active(false);
        self.sync_effects();
    }

    /// Picks a drawing tool.
    pub fn pick_draw_tool(&mut self, tool: DesignDrawTool) {
        self.commenting = false;
        self.toolbar.tool = CanvasTool::Select;
        self.draw_tool = Some(tool);
        self.entered = None;
        self.selection.clear();
        self.inspect.set_inspect_active(false);
        self.sync_effects();
    }

    /// A different tool, or none, drops anything half drawn; a pen path with two points is kept.
    pub(crate) fn settle_drawing(&mut self) {
        if self.draw_tool.is_none() {
            self.drawing.draft = None;
        }
        if self.draw_tool != Some(DesignDrawTool::Pen)
            && let Some(path) = self.drawing.pen.take()
        {
            self.place_pen_path(&path, false);
        }
    }

    /// Escape and Enter while drawing: a pen path is finished. Returns whether there was one.
    pub fn finish_pen(&mut self, closed: bool) -> bool {
        let Some(path) = self.drawing.pen.take() else {
            return false;
        };
        if path.anchors.len() >= 2 {
            self.place_pen_path(&path, closed);
            self.draw_tool = None;
            self.sync_effects();
        }
        true
    }

    fn place_pen_path(&mut self, path: &PenPath, closed: bool) {
        if path.anchors.len() < 2 {
            return;
        }
        if let Some(geometry) = stroke_from_canvas(&path.anchors, STROKE_WIDTH, Some(&path.handles)) {
            let mut frame = self.stroke_frame("Pen path", geometry);
            frame.closed = closed.then_some(true);
            self.create_drawn(frame);
        }
    }

    fn stroke_frame(&self, title: &str, geometry: CanvasStrokeGeometry) -> DesignFrame {
        let mut frame = DesignFrame::new(String::new(), DesignFrameKind::Stroke, title, self.page_id());
        (frame.x, frame.y, frame.w, frame.h) = (geometry.x, geometry.y, geometry.w, geometry.h);
        frame.points = Some(geometry.points);
        frame.handles = geometry.handles;
        frame.color = Some(DesignColor::Ink);
        frame.stroke_width = Some(STROKE_WIDTH);
        frame
    }

    /// Places an item a drawing tool made, at its own box, in the group or artboard it was drawn in.
    fn create_drawn(&mut self, mut template: DesignFrame) -> Option<String> {
        let id = self.new_id();
        template.id.clone_from(&id);
        let placed = Rc::new(Cell::new(false));
        let placed_in = Rc::clone(&placed);
        let new_id = id.clone();
        self.sync.change(
            Rc::new(move |latest: &DesignCanvas| {
                let mut frame = template.clone();
                let at = DesignBox { x: frame.x, y: frame.y, w: frame.w, h: frame.h };
                if !is_design_container(frame.kind) {
                    frame.group_id = container_at(latest, &frame.page_id, at, None).map(|holder| holder.id.clone());
                }
                let input = PlaceFrameInput { x: Some(frame.x), y: Some(frame.y), frame };
                let view = DesignBox { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
                match place_frame(latest, input, view, || new_id.clone()) {
                    PlaceFrameResult::Placed { doc, .. } => {
                        placed_in.set(true);
                        doc
                    }
                    PlaceFrameResult::Limit => latest.clone(),
                }
            }),
            true,
        );
        if !placed.get() {
            self.push_toast(ToastKind::Error, "This page is full. Remove something to draw more.", None, None);
            return None;
        }
        self.selection = HashSet::from([id.clone()]);
        Some(id)
    }

    /// A press, drag or release on the drawing surface.
    pub fn handle_draw_drag(&mut self, drag: &mut Drag, tx: &mut Tx) {
        let Some(tool) = self.draw_tool else {
            return;
        };
        self.note_interaction();
        let at = self.canvas_point(drag.x, drag.y);
        let shift = tx.mods().shift;
        if drag.phase == Phase::Down {
            tx.focus(CANVAS_REGION_KEY, false);
        }
        if tool == DesignDrawTool::Pen {
            self.handle_pen_drag(drag, at);
            return;
        }
        match drag.phase {
            Phase::Down => {
                self.drawing.draft = Some(DrawDraft { tool, from: at, to: at, trail: vec![at], square: shift });
            }
            Phase::Move => {
                if let Some(draft) = self.drawing.draft.as_mut() {
                    extend_draft(draft, at, shift);
                }
            }
            Phase::Up => {
                let Some(mut draft) = self.drawing.draft.take() else {
                    return;
                };
                if drag.cancelled() {
                    return;
                }
                let moved = f64::from(drag.dx).hypot(f64::from(drag.dy)) > CLICK_SLOP_PX;
                if moved && draft.to != at {
                    extend_draft(&mut draft, at, shift);
                }
                self.place_draft(draft, moved, tx);
                self.sync_effects();
            }
        }
    }

    fn handle_pen_drag(&mut self, drag: &mut Drag, at: DesignPoint) {
        let zoom = self.zoom();
        match drag.phase {
            Phase::Down => {
                if drag.clicks == 2 && self.drawing.pen.is_some() {
                    // The first press of the double-click already added this point.
                    self.finish_pen(false);
                    return;
                }
                let closes = self.drawing.pen.as_ref().is_some_and(|path| {
                    path.anchors.len() >= 2
                        && path
                            .anchors
                            .first()
                            .is_some_and(|first| (at.x - first.x).hypot(at.y - first.y) * zoom <= CLOSE_PATH_PX)
                });
                if closes {
                    self.finish_pen(true);
                    return;
                }
                let path = self.drawing.pen.get_or_insert_with(PenPath::default);
                path.anchors.push(at);
                path.handles.push(DesignPoint { x: 0.0, y: 0.0 });
                path.hover = None;
                path.pressed = true;
            }
            Phase::Move => {
                // Dragging out from the new point gives it a curve.
                if let Some(path) = self.drawing.pen.as_mut()
                    && path.pressed
                    && let (Some(anchor), Some(handle)) = (path.anchors.last(), path.handles.last_mut())
                {
                    *handle = DesignPoint { x: at.x - anchor.x, y: at.y - anchor.y };
                }
            }
            Phase::Up => {
                if let Some(path) = self.drawing.pen.as_mut() {
                    path.pressed = false;
                }
            }
        }
    }

    /// The pointer over the drawing surface with no button down: the pen shows its next line.
    pub fn handle_draw_hover(&mut self, x: f32, y: f32) {
        let at = self.canvas_point(x, y);
        if let Some(path) = self.drawing.pen.as_mut()
            && !path.pressed
        {
            path.hover = Some(at);
        }
    }

    /// Makes the item a finished draft stands for. Every tool but the pencil then steps aside.
    fn place_draft(&mut self, draft: DrawDraft, moved: bool, tx: &mut Tx) {
        let page = self.page_id();
        let from = draft.from;
        let made = match draft.tool {
            DesignDrawTool::Pencil => {
                if draft.trail.len() >= 2 {
                    let line = simplify_stroke(&draft.trail, 0.75 / self.zoom());
                    if let Some(geometry) = stroke_from_canvas(&line, STROKE_WIDTH, None) {
                        let frame = self.stroke_frame("Drawing", geometry);
                        self.create_drawn(frame);
                    }
                }
                return;
            }
            DesignDrawTool::Pen => return,
            DesignDrawTool::Arrow | DesignDrawTool::Line => {
                let to = if moved { draft.to } else { DesignPoint { x: from.x + CLICK_LINE, y: from.y } };
                let arrow = draft.tool == DesignDrawTool::Arrow;
                let (start, end) = self.shown_doc().map_or((None, None), |doc| {
                    let on = |at| attach_target_at(&doc, &page, at, &HashSet::new()).map(|f| f.id.clone());
                    (on(from), on(to))
                });
                // Both ends on one frame would draw a loop; the second end stays free instead.
                let end = end.filter(|id| start.as_ref() != Some(id));
                let title = if arrow { "Arrow" } else { "Line" };
                let mut frame = DesignFrame::new(String::new(), DesignFrameKind::Connector, title, page);
                let corner = round_point(DesignPoint { x: from.x.min(to.x), y: from.y.min(to.y) });
                (frame.x, frame.y, frame.w, frame.h) = (corner.x, corner.y, 1.0, 1.0);
                frame.ends = Some([connector_end(from, start), connector_end(to, end)]);
                frame.arrow = arrow.then_some(DesignArrow::End);
                frame.color = Some(DesignColor::Gray);
                frame.stroke_width = Some(CONNECTOR_STROKE);
                self.create_drawn(frame)
            }
            DesignDrawTool::Text => {
                let w = if moved { (draft.to.x - from.x).abs().max(40.0) } else { CLICK_TEXT_W };
                let at = if moved {
                    DesignPoint { x: from.x.min(draft.to.x), y: from.y.min(draft.to.y) }
                } else {
                    DesignPoint { x: from.x, y: from.y - TEXT_LINE_PX / 2.0 }
                };
                let at = round_point(at);
                let mut frame = DesignFrame::new(String::new(), DesignFrameKind::Text, "Text", page);
                (frame.x, frame.y, frame.w, frame.h) = (at.x, at.y, w.round(), TEXT_LINE_PX);
                frame.text = Some(String::new());
                frame.size = Some(DesignTextSize::Medium);
                let made = self.create_drawn(frame);
                if let Some(id) = &made {
                    self.start_text_edit(id, Some(tx));
                }
                made
            }
            DesignDrawTool::Frame | DesignDrawTool::Rect | DesignDrawTool::Oval => {
                let (title, shape, w, h) = match draft.tool {
                    DesignDrawTool::Frame => ("Frame", None, 640.0, 400.0),
                    DesignDrawTool::Oval => ("Oval", Some(DesignShapeKind::Oval), 120.0, 120.0),
                    _ => ("Rectangle", Some(DesignShapeKind::Rect), 160.0, 100.0),
                };
                let drawn = if moved {
                    box_from_drag(from, draft.to, draft.square)
                } else {
                    let at = round_point(DesignPoint { x: from.x - w / 2.0, y: from.y - h / 2.0 });
                    DesignBox { x: at.x, y: at.y, w, h }
                };
                let kind = if shape.is_some() { DesignFrameKind::Shape } else { DesignFrameKind::Frame };
                let mut frame = DesignFrame::new(String::new(), kind, title, page);
                (frame.x, frame.y, frame.w, frame.h) = (drawn.x, drawn.y, drawn.w, drawn.h);
                if shape.is_some() {
                    frame.shape = shape;
                    frame.fill = Some(DesignColor::Blue);
                    frame.color = Some(DesignColor::Blue);
                    frame.stroke_width = Some(SHAPE_STROKE);
                }
                self.create_drawn(frame)
            }
        };
        if made.is_some() {
            self.draw_tool = None;
        }
    }

    /// Drags a selected connector's end, onto the frame it is dropped on if there is one.
    pub fn handle_connector_end_drag(&mut self, frame_id: &str, index: usize, drag: &mut Drag) {
        if self.presentation.is_some() || self.hidden {
            return;
        }
        self.note_interaction();
        let zoom = self.zoom();
        let Some(resting) = self
            .shown_nodes()
            .into_iter()
            .find(|node| node.id == frame_id)
            .filter(|node| node.data.frame.locked != Some(true))
            .and_then(|node| node.data.ends)
            .map(|ends| ends[index.min(1)])
        else {
            return;
        };
        let point = DesignPoint { x: resting.x + f64::from(drag.dx) / zoom, y: resting.y + f64::from(drag.dy) / zoom };
        match drag.phase {
            Phase::Down | Phase::Move => self.drawing.end_drag = Some((frame_id.to_owned(), index, point)),
            Phase::Up => {
                self.drawing.end_drag = None;
                if !drag.cancelled() && (drag.dx != 0.0 || drag.dy != 0.0) {
                    self.move_connector_end(frame_id, index, point);
                }
            }
        }
    }

    fn move_connector_end(&mut self, frame_id: &str, index: usize, point: DesignPoint) {
        let id = frame_id.to_owned();
        self.sync.change(
            Rc::new(move |current: &DesignCanvas| {
                let mut next = current.clone();
                let Some(frame) = next.frames.iter_mut().find(|f| f.id == id) else {
                    return current.clone();
                };
                let Some(ends) = frame.ends.as_mut() else {
                    return current.clone();
                };
                let other = ends[1 - index.min(1)].frame_id.clone();
                // An end dropped on the frame the other end is on stays free, so the line never loops.
                let target = attach_target_at(current, &frame.page_id, point, &HashSet::from([id.clone()]))
                    .map(|f| f.id.clone())
                    .filter(|target| other.as_ref() != Some(target));
                ends[index.min(1)] = connector_end(point, target);
                sync_connectors(&next)
            }),
            true,
        );
        self.sync_effects();
    }

    /// A dragged item joins the group or artboard it was dropped in, or leaves the one it left.
    pub(crate) fn regroup_dropped(&mut self, frame_id: &str) {
        let id = frame_id.to_owned();
        let changes = self.raw_doc().is_some_and(|doc| regroup_frames(&doc, [frame_id]) != doc);
        if changes {
            self.sync.change(Rc::new(move |doc: &DesignCanvas| regroup_frames(doc, [id.as_str()])), false);
            self.sync_effects();
        }
    }
}

fn extend_draft(draft: &mut DrawDraft, at: DesignPoint, shift: bool) {
    draft.square = shift;
    match draft.tool {
        DesignDrawTool::Pencil => {
            draft.trail.push(at);
            draft.to = at;
        }
        DesignDrawTool::Arrow | DesignDrawTool::Line if shift => draft.to = snap_angle(draft.from, at),
        _ => draft.to = at,
    }
}

/// The surface a picked drawing tool draws on, with what is being drawn on top.
pub(crate) fn draw_surface<S: HasDesignCanvasShell>(state: &DesignCanvasShell, pal: &Pal) -> El {
    let zoom = state.zoom();
    let (vx, vy) = (state.viewport.x, state.viewport.y);
    let to_pane = move |p: DesignPoint| [(p.x * zoom + vx) as f32, (p.y * zoom + vy) as f32];
    let line = pal.fill_accent.rest;
    let soft = line.alpha(line.a * 0.1);

    let mut shape = Shape::new();
    if let Some(draft) = &state.drawing.draft {
        shape = match draft.tool {
            DesignDrawTool::Pencil => {
                shape.stroke(draft.trail.iter().map(|p| to_pane(*p)).collect::<Vec<_>>(), 2.0, line)
            }
            DesignDrawTool::Arrow | DesignDrawTool::Line => {
                shape.line(to_pane(draft.from), to_pane(draft.to), 2.0, LineCap::Round, line)
            }
            tool => {
                let drawn = box_from_drag(draft.from, draft.to, draft.square && tool != DesignDrawTool::Text);
                let [x, y] = to_pane(DesignPoint { x: drawn.x, y: drawn.y });
                let w = (drawn.w * zoom) as f32;
                let h = if tool == DesignDrawTool::Text { TEXT_LINE_PX } else { drawn.h } * zoom;
                let h = h as f32;
                if w < 1.0 || h < 1.0 {
                    shape
                } else {
                    let d = if tool == DesignDrawTool::Oval { oval_path(x, y, w, h) } else { rect_path(x, y, w, h) };
                    shape.fill_svg(&d, soft).stroke_svg(&d, 1.5, LineCap::Butt, line)
                }
            }
        };
    }
    if let Some(pen) = &state.drawing.pen {
        shape = pen_shape(shape, pen, &to_pane, line);
    }

    let mut surface = el()
        .key(DRAW_SURFACE_KEY)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .cursor(rune::Cursor::Crosshair)
        .instant_changes()
        .on_drag(|s: &mut S, drag: &mut Drag, tx: &mut Tx| s.shell_mut().handle_draw_drag(drag, tx))
        .on_pointer_move_local(|s: &mut S, ev: PointerEvent, _: &mut Tx| s.shell_mut().handle_draw_hover(ev.x, ev.y))
        .on_wheel(|s: &mut S, ev: WheelEvent, _| s.shell_mut().handle_wheel(ev))
        .on_magnify(|s: &mut S, ev: MagnifyEvent, _| s.shell_mut().handle_magnify(ev));
    if !shape.is_empty() {
        surface = surface
            .child(canvas_with(move |_, _| shape.clone()).absolute(0.0, 0.0).w_full().h_full().inert().a11y_hidden());
    }
    if let Some(pen) = &state.drawing.pen {
        for (index, anchor) in pen.anchors.iter().enumerate() {
            let [x, y] = to_pane(*anchor);
            surface = surface.child(
                el().key(format!("{DRAFT_POINT_KEY}-{index}"))
                    .absolute(x - 4.0, y - 4.0)
                    .size(8.0, 8.0)
                    .circle()
                    .fill(pal.background)
                    .border(1.5, line)
                    .inert(),
            );
        }
    }
    surface
}

fn pen_shape(mut shape: Shape, pen: &PenPath, to_pane: &impl Fn(DesignPoint) -> [f32; 2], line: rune::Color) -> Shape {
    let add = |a: DesignPoint, b: DesignPoint, k: f64| DesignPoint { x: a.x + b.x * k, y: a.y + b.y * k };
    for index in 1..pen.anchors.len() {
        let (a, b) = (pen.anchors[index - 1], pen.anchors[index]);
        let [ax, ay] = to_pane(a);
        let [hx, hy] = to_pane(add(a, pen.handles[index - 1], 1.0));
        let [kx, ky] = to_pane(add(b, pen.handles[index], -1.0));
        let [bx, by] = to_pane(b);
        shape = shape.stroke_svg(&format!("M{ax},{ay} C{hx},{hy} {kx},{ky} {bx},{by}"), 2.0, LineCap::Round, line);
    }
    let (Some(last), Some(handle)) = (pen.anchors.last(), pen.handles.last()) else {
        return shape;
    };
    if pen.pressed {
        if handle.x != 0.0 || handle.y != 0.0 {
            let (a, b) = (to_pane(add(*last, *handle, -1.0)), to_pane(add(*last, *handle, 1.0)));
            shape = shape.line(a, b, 2.0, LineCap::Round, line);
        }
    } else if let Some(hover) = pen.hover {
        // 4 px dashes to where the next point would go.
        let (a, b) = (to_pane(*last), to_pane(hover));
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mut at = 0.0_f32;
        while at < length {
            let on = |d: f32| [a[0] + (b[0] - a[0]) * d / length, a[1] + (b[1] - a[1]) * d / length];
            shape = shape.line(on(at), on((at + 4.0).min(length)), 2.0, LineCap::Butt, line);
            at += 8.0;
        }
    }
    shape
}

pub(crate) fn rect_path(x: f32, y: f32, w: f32, h: f32) -> String {
    format!("M{x},{y} L{},{y} L{},{} L{x},{} Z", x + w, x + w, y + h, y + h)
}

/// An ellipse as four cubic curves.
pub(crate) fn oval_path(x: f32, y: f32, w: f32, h: f32) -> String {
    const K: f32 = 0.552_284_8;
    let (rx, ry) = (w / 2.0, h / 2.0);
    let (cx, cy) = (x + rx, y + ry);
    let (kx, ky) = (rx * K, ry * K);
    format!(
        "M{l},{cy} C{l},{a} {b},{t} {cx},{t} C{c},{t} {r},{a} {r},{cy} C{r},{d} {c},{o} {cx},{o} C{b},{o} {l},{d} {l},{cy} Z",
        l = cx - rx,
        r = cx + rx,
        t = cy - ry,
        o = cy + ry,
        a = cy - ky,
        d = cy + ky,
        b = cx - kx,
        c = cx + kx,
    )
}
