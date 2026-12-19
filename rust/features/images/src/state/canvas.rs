//! The editor's canvas: its view, selection, drags and connections (`studio-canvas.tsx` and what
//! React Flow does under it).

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::ports::image_node_definition;
use aiden_create_images::schema::{
    ImageNodeType, WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeDimensions, WorkflowPosition,
    WorkflowViewport,
};
use rune::{KeyEvent, Phase};

use super::ImagesUi;
use super::editor::Editor;
use crate::core::editor::{CanvasConnectionIntent, decide_canvas_connection};
use crate::core::flow_adapter::{
    EdgeChange, FlowState, NodeChange, deletion_op, interpret_edge_changes, interpret_node_changes,
};
use crate::core::node_dimensions::IMAGE_NODE_WIDTH;
use crate::core::session::EditorOp;

pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = 4.0;
/// One step of the zoom buttons.
const ZOOM_STEP: f64 = 1.2;
const WHEEL_ZOOM_SENSITIVITY: f64 = 0.005;
/// Empty space around the nodes when they are fitted to the canvas, as a share of it.
const FIT_PADDING: f64 = 0.2;
/// How near a port, in canvas units, a dragged connection snaps to it.
const CONNECTION_RADIUS: f64 = 20.0;
/// How near a connection, in canvas units, a click selects it, and how finely it is measured.
const EDGE_REACH: f64 = 10.0;
const EDGE_SAMPLES: u32 = 64;
/// Pointer travel that makes a press a drag.
const DRAG_THRESHOLD: f32 = 4.0;
/// How far an arrow key moves the selected nodes, and how much further with Shift.
const NUDGE: f64 = 5.0;
const NUDGE_FAST: f64 = 4.0;
/// The first port's centre below its node's top, and the distance to the next.
pub const FIRST_PORT_TOP: f64 = 44.0;
pub const PORT_GAP: f64 = 28.0;
/// The height a node is taken to have until it is laid out.
const UNMEASURED_HEIGHT: f64 = 100.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CanvasTool {
    #[default]
    Select,
    Hand,
}

/// One end of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortRef {
    pub node_id: String,
    pub port: String,
    pub output: bool,
}

/// A connection being made.
#[derive(Clone, Debug, PartialEq)]
pub struct Connecting {
    pub from: PortRef,
    /// The loose end, in canvas units, while it is dragged; `None` after a click or a key.
    pub to: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
enum Gesture {
    /// Pressed; not yet a drag.
    Pressed {
        multi: bool,
    },
    Pan {
        from: WorkflowViewport,
    },
    Nodes {
        from: BTreeMap<String, WorkflowPosition>,
    },
    Marquee,
}

/// A selection rectangle, in the pane's points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marquee {
    pub from: (f64, f64),
    pub to: (f64, f64),
}

impl Marquee {
    /// Left, top, width and height.
    pub fn rect(&self) -> (f64, f64, f64, f64) {
        let (x, y) = (self.from.0.min(self.to.0), self.from.1.min(self.to.1));
        (x, y, (self.from.0 - self.to.0).abs(), (self.from.1 - self.to.1).abs())
    }
}

#[derive(Debug, Default)]
pub struct Canvas {
    pub tool: CanvasTool,
    pub minimap: bool,
    /// The pane's size, in points.
    pub size: (f64, f64),
    pub flow: FlowState,
    pub connecting: Option<Connecting>,
    pub marquee: Option<Marquee>,
    gesture: Option<Gesture>,
}

/// What a pointer drag reports: its phase, whether it was taken away, its travel in window points,
/// and where it is in the element.
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    pub phase: Phase,
    pub cancelled: bool,
    pub dx: f32,
    pub dy: f32,
    pub at: (f64, f64),
    /// Held with Command or Control: adds to the selection.
    pub multi: bool,
    /// A middle or right drag, which pans with either tool.
    pub pans: bool,
}

impl Pointer {
    fn travelled(&self) -> bool {
        self.dx.hypot(self.dy) > DRAG_THRESHOLD
    }
}

/// Enter or Space.
pub(crate) fn presses(key: &rune::Key) -> bool {
    matches!(key, rune::Key::Enter) || matches!(key, rune::Key::Text(text) if text == " ")
}

/// A node's element key.
pub fn node_key(node_id: &str) -> String {
    format!("images-node-{node_id}")
}

/// The canvas region's key.
pub const CANVAS_KEY: &str = "images-canvas";

fn size_of(node: &WorkflowNode, flow: &FlowState) -> WorkflowNodeDimensions {
    let measured = || flow.measured.get(&node.id).copied();
    node.dimensions
        .or_else(measured)
        .unwrap_or(WorkflowNodeDimensions { width: IMAGE_NODE_WIDTH, height: UNMEASURED_HEIGHT })
}

/// A node's left, top, width and height, in canvas units.
pub fn node_rect(node: &WorkflowNode, flow: &FlowState) -> (f64, f64, f64, f64) {
    let at = flow.dragging.get(&node.id).copied().unwrap_or(node.position);
    let size = size_of(node, flow);
    (at.x, at.y, size.width, size.height)
}

/// The smallest rectangle around every node.
pub fn bounds(doc: &WorkflowDocV1, flow: &FlowState) -> Option<(f64, f64, f64, f64)> {
    let mut rects = doc.nodes.iter().map(|node| node_rect(node, flow));
    let (x, y, w, h) = rects.next()?;
    let (left, top, right, bottom) = rects.fold((x, y, x + w, y + h), |(left, top, right, bottom), (x, y, w, h)| {
        (left.min(x), top.min(y), right.max(x + w), bottom.max(y + h))
    });
    Some((left, top, right - left, bottom - top))
}

/// Where a port's circle is centred, in canvas units.
pub fn port_centre(node: &WorkflowNode, flow: &FlowState, port: &str, output: bool) -> Option<(f64, f64)> {
    let definition = image_node_definition(node.node_type());
    let ports = if output { definition.outputs } else { definition.inputs };
    let index = ports.iter().position(|candidate| candidate.id == port)?;
    let (x, y, w, _) = node_rect(node, flow);
    Some((x + if output { w } else { 0.0 }, y + FIRST_PORT_TOP + index as f64 * PORT_GAP))
}

/// A connection's curve: its ends and the two points it bends towards (React Flow's bezier).
pub fn curve(from: (f64, f64), to: (f64, f64)) -> [(f64, f64); 4] {
    let ahead = to.0 - from.0;
    let bend = if ahead >= 0.0 { ahead * 0.5 } else { 0.25 * 25.0 * (-ahead).sqrt() };
    [from, (from.0 + bend, from.1), (to.0 - bend, to.1), to]
}

/// The spot `t` of the way along a curve.
pub fn point_on(curve: &[(f64, f64); 4], t: f64) -> (f64, f64) {
    let u = 1.0 - t;
    let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let at = |axis: fn(&(f64, f64)) -> f64| curve.iter().zip(weights).map(|(point, weight)| axis(point) * weight).sum();
    (at(|point| point.0), at(|point| point.1))
}

/// Where a connection is drawn, in canvas units.
pub fn edge_curve(doc: &WorkflowDocV1, flow: &FlowState, edge: &WorkflowEdge) -> Option<[(f64, f64); 4]> {
    let node = |id: &str| doc.nodes.iter().find(|node| node.id == id);
    let from = port_centre(node(&edge.source)?, flow, &edge.source_port, true)?;
    let to = port_centre(node(&edge.target)?, flow, &edge.target_port, false)?;
    Some(curve(from, to))
}

fn intent(a: &PortRef, b: &PortRef) -> Option<CanvasConnectionIntent> {
    let (source, target) = match (a.output, b.output) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    Some(CanvasConnectionIntent::between(&source.node_id, &source.port, &target.node_id, &target.port))
}

/// Whether two ports may be joined.
fn joins(doc: &WorkflowDocV1, a: &PortRef, b: &PortRef) -> Option<CanvasConnectionIntent> {
    intent(a, b).filter(|intent| decide_canvas_connection(doc, intent, "probe").is_ok())
}

impl Editor {
    pub fn viewport(&self) -> WorkflowViewport {
        let saved = self.session.as_ref().and_then(|session| session.viewport);
        saved.unwrap_or(WorkflowViewport { x: 0.0, y: 0.0, zoom: 1.0 })
    }

    fn look_at(&mut self, viewport: WorkflowViewport) {
        if let Some(session) = &mut self.session {
            session.set_viewport(viewport);
        }
    }

    /// Zooms to `zoom`, keeping the spot at `at` (in the pane) where it is.
    fn zoom_about(&mut self, zoom: f64, at: (f64, f64)) {
        let from = self.viewport();
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let k = zoom / from.zoom;
        self.look_at(WorkflowViewport { x: at.0 - (at.0 - from.x) * k, y: at.1 - (at.1 - from.y) * k, zoom });
    }

    fn centre(&self) -> (f64, f64) {
        (self.canvas.size.0 / 2.0, self.canvas.size.1 / 2.0)
    }

    pub fn zoom_in(&mut self) {
        self.zoom_about(self.viewport().zoom * ZOOM_STEP, self.centre());
    }

    pub fn zoom_out(&mut self) {
        self.zoom_about(self.viewport().zoom / ZOOM_STEP, self.centre());
    }

    pub fn zoom_reset(&mut self) {
        self.zoom_about(1.0, self.centre());
    }

    /// Shows every node.
    pub fn fit_view(&mut self) {
        let (width, height) = self.canvas.size;
        let Some((x, y, w, h)) = self.doc().and_then(|doc| bounds(doc, &self.canvas.flow)) else { return };
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let pad = |side: f64| ((side - side / (1.0 + FIT_PADDING)) / 2.0).floor();
        let zoom = ((width - 2.0 * pad(width)) / w).min((height - 2.0 * pad(height)) / h).clamp(MIN_ZOOM, MAX_ZOOM);
        self.look_at(WorkflowViewport {
            x: width / 2.0 - (x + w / 2.0) * zoom,
            y: height / 2.0 - (y + h / 2.0) * zoom,
            zoom,
        });
    }

    /// Centres the canvas on a spot in canvas units, as the overview map does.
    pub fn centre_on(&mut self, at: (f64, f64)) {
        let zoom = self.viewport().zoom;
        let (x, y) = self.centre();
        self.look_at(WorkflowViewport { x: x - at.0 * zoom, y: y - at.1 * zoom, zoom });
    }

    /// The wheel pans; with Command or Control, as a trackpad pinch sends it, it zooms.
    pub fn wheel(&mut self, dx: f32, dy: f32, at: (f64, f64), zooms: bool) {
        let from = self.viewport();
        if zooms {
            self.zoom_about(from.zoom * (f64::from(dy) * WHEEL_ZOOM_SENSITIVITY).exp(), at);
        } else {
            self.look_at(WorkflowViewport { x: from.x + f64::from(dx), y: from.y + f64::from(dy), ..from });
        }
    }

    pub fn magnify(&mut self, delta: f32, at: (f64, f64)) {
        self.zoom_about(self.viewport().zoom * (1.0 + f64::from(delta)), at);
    }

    /// A node was laid out at this size.
    pub fn measured(&mut self, node_id: &str, width: f64, height: f64) {
        let dimensions = WorkflowNodeDimensions { width, height };
        interpret_node_changes(&[NodeChange::Dimensions { id: node_id.to_owned(), dimensions }], &mut self.canvas.flow);
    }

    fn select_only(&mut self, ids: impl IntoIterator<Item = String>) {
        self.canvas.flow.selected = ids.into_iter().collect();
    }

    fn select(&mut self, id: &str, multi: bool) {
        if multi {
            let selected = !self.canvas.flow.selected.contains(id);
            let change = EdgeChange::Select { id: id.to_owned(), selected };
            interpret_edge_changes(&[change], &mut self.canvas.flow.selected);
        } else {
            self.select_only([id.to_owned()]);
        }
    }

    fn pan(&mut self, from: WorkflowViewport, pointer: &Pointer) {
        let (dx, dy) = (f64::from(pointer.dx), f64::from(pointer.dy));
        self.look_at(WorkflowViewport { x: from.x + dx, y: from.y + dy, ..from });
    }

    /// A press or drag on the empty canvas. Returns whether it was a plain click.
    pub fn pane_pointer(&mut self, pointer: Pointer) -> bool {
        let pans = pointer.pans || self.canvas.tool == CanvasTool::Hand;
        match pointer.phase {
            Phase::Down => {
                self.canvas.gesture = Some(if pans {
                    Gesture::Pan { from: self.viewport() }
                } else {
                    Gesture::Pressed { multi: pointer.multi }
                });
                self.canvas.marquee = (!pans).then_some(Marquee { from: pointer.at, to: pointer.at });
                false
            }
            Phase::Move => {
                match self.canvas.gesture.clone() {
                    Some(Gesture::Pan { from }) => self.pan(from, &pointer),
                    Some(Gesture::Pressed { .. }) if pointer.travelled() => {
                        self.canvas.gesture = Some(Gesture::Marquee);
                        self.marquee_to(pointer.at);
                    }
                    Some(Gesture::Marquee) => self.marquee_to(pointer.at),
                    _ => {}
                }
                false
            }
            Phase::Up => {
                self.canvas.marquee = None;
                let clicked = match self.canvas.gesture.take() {
                    Some(Gesture::Pressed { .. }) => !pointer.cancelled,
                    Some(Gesture::Pan { .. }) => !pointer.cancelled && !pointer.pans && !pointer.travelled(),
                    _ => false,
                };
                if clicked {
                    match self.edge_near(pointer.at) {
                        Some(edge) => self.edge_pressed(&edge, pointer.multi),
                        None => self.canvas.flow.selected.clear(),
                    }
                }
                clicked
            }
        }
    }

    /// Selects the nodes wholly inside the marquee, and their connections.
    fn marquee_to(&mut self, at: (f64, f64)) {
        let Some(marquee) = &mut self.canvas.marquee else { return };
        marquee.to = at;
        let (left, top, width, height) = marquee.rect();
        let view = self.viewport();
        let Some(doc) = self.session.as_ref().map(|session| session.doc()) else { return };
        let mut selected = BTreeSet::new();
        for node in &doc.nodes {
            let (x, y, w, h) = node_rect(node, &self.canvas.flow);
            let (x, y) = (x * view.zoom + view.x, y * view.zoom + view.y);
            let (right, bottom) = (x + w * view.zoom, y + h * view.zoom);
            if x >= left && y >= top && right <= left + width && bottom <= top + height {
                selected.insert(node.id.clone());
            }
        }
        for edge in &doc.edges {
            if selected.contains(&edge.source) || selected.contains(&edge.target) {
                selected.insert(edge.id.clone());
            }
        }
        self.canvas.flow.selected = selected;
    }

    /// A press or drag on a node. Returns whether it was a plain click.
    pub fn node_pointer(&mut self, node_id: &str, pointer: Pointer) -> bool {
        match pointer.phase {
            Phase::Down => {
                let pans = pointer.pans || self.canvas.tool == CanvasTool::Hand;
                self.canvas.gesture = Some(if pans {
                    Gesture::Pan { from: self.viewport() }
                } else {
                    Gesture::Pressed { multi: pointer.multi }
                });
                false
            }
            Phase::Move => {
                match self.canvas.gesture.clone() {
                    Some(Gesture::Pan { from }) => self.pan(from, &pointer),
                    Some(Gesture::Pressed { multi }) if pointer.travelled() => {
                        // Dragging an unselected node drags it alone.
                        if !self.canvas.flow.selected.contains(node_id) {
                            self.select(node_id, multi);
                        }
                        let doc = self.doc().map(|doc| doc.nodes.as_slice()).unwrap_or_default();
                        let from = doc
                            .iter()
                            .filter(|node| self.canvas.flow.selected.contains(&node.id))
                            .map(|node| (node.id.clone(), node.position))
                            .collect();
                        self.drag_nodes(&from, &pointer, true);
                        self.canvas.gesture = Some(Gesture::Nodes { from });
                    }
                    Some(Gesture::Nodes { from }) => self.drag_nodes(&from, &pointer, true),
                    _ => {}
                }
                false
            }
            Phase::Up => match self.canvas.gesture.take() {
                Some(Gesture::Pressed { multi }) if !pointer.cancelled => {
                    self.select(node_id, multi);
                    true
                }
                Some(Gesture::Nodes { from }) => {
                    if pointer.cancelled {
                        self.canvas.flow.dragging.clear();
                    } else {
                        self.drag_nodes(&from, &pointer, false);
                    }
                    false
                }
                _ => false,
            },
        }
    }

    fn drag_nodes(&mut self, from: &BTreeMap<String, WorkflowPosition>, pointer: &Pointer, dragging: bool) {
        let zoom = self.viewport().zoom;
        let (dx, dy) = (f64::from(pointer.dx) / zoom, f64::from(pointer.dy) / zoom);
        self.move_nodes(from, dx, dy, dragging);
    }

    fn move_nodes(&mut self, from: &BTreeMap<String, WorkflowPosition>, dx: f64, dy: f64, dragging: bool) {
        let changes: Vec<NodeChange> = from
            .iter()
            .map(|(id, at)| NodeChange::Position {
                id: id.clone(),
                dragging,
                position: Some(WorkflowPosition { x: at.x + dx, y: at.y + dy }),
            })
            .collect();
        for op in interpret_node_changes(&changes, &mut self.canvas.flow) {
            self.apply(&op);
        }
    }

    /// A key on a focused node: Enter or Space selects, Escape deselects, arrows move the
    /// selection.
    pub fn node_key(&mut self, node_id: &str, event: &KeyEvent) -> bool {
        use rune::Key;
        if event.mods.cmd || event.mods.ctrl || event.mods.alt || self.canvas.tool == CanvasTool::Hand {
            return false;
        }
        let selected = self.canvas.flow.selected.contains(node_id);
        let step = if event.mods.shift { NUDGE * NUDGE_FAST } else { NUDGE };
        let (dx, dy) = match &event.key {
            key if !selected && presses(key) => {
                self.select(node_id, false);
                return true;
            }
            Key::Escape if selected => {
                self.canvas.flow.selected.remove(node_id);
                return true;
            }
            Key::Left => (-step, 0.0),
            Key::Right => (step, 0.0),
            Key::Up => (0.0, -step),
            Key::Down => (0.0, step),
            _ => return false,
        };
        if !selected {
            return false;
        }
        let nodes = self.doc().map(|doc| doc.nodes.as_slice()).unwrap_or_default();
        let from = nodes
            .iter()
            .filter(|node| self.canvas.flow.selected.contains(&node.id))
            .map(|node| (node.id.clone(), node.position))
            .collect();
        self.move_nodes(&from, dx, dy, false);
        true
    }

    /// The connection drawn through `at`, in the pane's points.
    fn edge_near(&self, at: (f64, f64)) -> Option<String> {
        let (view, doc) = (self.viewport(), self.doc()?);
        let at = ((at.0 - view.x) / view.zoom, (at.1 - view.y) / view.zoom);
        let near = |curve: [(f64, f64); 4]| {
            (0..=EDGE_SAMPLES).any(|step| {
                let (x, y) = point_on(&curve, f64::from(step) / f64::from(EDGE_SAMPLES));
                (x - at.0).hypot(y - at.1) <= EDGE_REACH
            })
        };
        let hit = doc.edges.iter().rev().find(|edge| edge_curve(doc, &self.canvas.flow, edge).is_some_and(near));
        hit.map(|edge| edge.id.clone())
    }

    /// A connection was clicked.
    pub fn edge_pressed(&mut self, edge_id: &str, multi: bool) {
        if self.canvas.tool == CanvasTool::Select {
            self.select(edge_id, multi);
        }
    }

    /// Escape on a focused connection.
    pub fn edge_deselect(&mut self, edge_id: &str) -> bool {
        self.canvas.flow.selected.remove(edge_id)
    }

    /// Deletes the selected nodes with their connections, and the selected connections, as one
    /// undo step.
    pub fn delete_selected(&mut self) -> bool {
        let Some(doc) = self.doc() else { return false };
        let selected = &self.canvas.flow.selected;
        let nodes: Vec<String> =
            doc.nodes.iter().map(|node| &node.id).filter(|id| selected.contains(*id)).cloned().collect();
        let edges: Vec<String> = doc
            .edges
            .iter()
            .filter(|edge| selected.contains(&edge.id) || nodes.contains(&edge.source) || nodes.contains(&edge.target))
            .map(|edge| edge.id.clone())
            .collect();
        let node_changes: Vec<NodeChange> = nodes.iter().map(|id| NodeChange::Remove { id: id.clone() }).collect();
        let edge_changes: Vec<EdgeChange> = edges.iter().map(|id| EdgeChange::Remove { id: id.clone() }).collect();
        let Some(op) = deletion_op(nodes, edges) else { return false };
        interpret_node_changes(&node_changes, &mut self.canvas.flow);
        interpret_edge_changes(&edge_changes, &mut self.canvas.flow.selected);
        self.apply(&op);
        true
    }

    /// A port was clicked, or pressed from the keyboard: the first starts a connection and the
    /// second completes it.
    pub fn port_pressed(&mut self, port: PortRef) {
        match self.canvas.connecting.take() {
            Some(started) => self.join(&started.from, &port),
            None => self.canvas.connecting = Some(Connecting { from: port, to: None }),
        }
    }

    fn join(&mut self, from: &PortRef, to: &PortRef) {
        if let Some(intent) = self.doc().and_then(|doc| joins(doc, from, to)) {
            self.apply(&EditorOp::Connect { edge_id: uuid::Uuid::new_v4().to_string(), intent });
        }
    }

    /// Escape abandons a connection that was started.
    pub fn abandon_connection(&mut self) -> bool {
        self.canvas.connecting.take().is_some()
    }

    /// A drag from a port. A press that does not travel is [`Editor::port_pressed`].
    pub fn port_pointer(&mut self, port: PortRef, pointer: Pointer) {
        match pointer.phase {
            Phase::Down => {}
            Phase::Move => {
                let dragging = self.canvas.connecting.as_ref().is_some_and(|c| c.to.is_some() && c.from == port);
                if dragging || pointer.travelled() {
                    let to = self.loose_end(&port, &pointer);
                    self.canvas.connecting = to.map(|to| Connecting { from: port, to: Some(to) });
                }
            }
            Phase::Up => {
                let dragged = self.canvas.connecting.as_ref().is_some_and(|connecting| connecting.to.is_some());
                if pointer.cancelled {
                    self.canvas.connecting = None;
                } else if dragged {
                    self.canvas.connecting = None;
                    if let Some(nearest) = self.loose_end(&port, &pointer).and_then(|at| self.port_near(&port, at)) {
                        self.join(&port, &nearest);
                    }
                }
            }
        }
    }

    /// Where the pointer dragging a connection from `port` is, in canvas units.
    fn loose_end(&self, port: &PortRef, pointer: &Pointer) -> Option<(f64, f64)> {
        let node = self.doc()?.nodes.iter().find(|node| node.id == port.node_id)?;
        let (x, y) = port_centre(node, &self.canvas.flow, &port.port, port.output)?;
        let zoom = self.viewport().zoom;
        Some((x + f64::from(pointer.dx) / zoom, y + f64::from(pointer.dy) / zoom))
    }

    /// The nearest port within reach of `at` that `from` can join.
    fn port_near(&self, from: &PortRef, at: (f64, f64)) -> Option<PortRef> {
        let doc = self.doc()?;
        let mut nearest: Option<(f64, PortRef)> = None;
        for node in &doc.nodes {
            let definition = image_node_definition(node.node_type());
            let ports = if from.output { definition.inputs } else { definition.outputs };
            for port in ports {
                let Some((x, y)) = port_centre(node, &self.canvas.flow, port.id, !from.output) else { continue };
                let distance = (x - at.0).hypot(y - at.1);
                let candidate = PortRef { node_id: node.id.clone(), port: port.id.to_owned(), output: !from.output };
                if distance <= CONNECTION_RADIUS
                    && nearest.as_ref().is_none_or(|(best, _)| distance < *best)
                    && joins(doc, from, &candidate).is_some()
                {
                    nearest = Some((distance, candidate));
                }
            }
        }
        nearest.map(|(_, port)| port)
    }
}

/// The title of a kind of node, as Add node names it.
pub fn node_type_title(node_type: ImageNodeType) -> &'static str {
    image_node_definition(node_type).title
}

impl ImagesUi {
    /// A key the canvas region got. Unmodified keys only, so no app shortcut is taken.
    pub fn canvas_key(&mut self, event: &KeyEvent) -> bool {
        use rune::Key;
        let viewing = self.viewer.viewing.is_some();
        let Some(editor) = self.editor.as_mut().filter(|_| !viewing && self.menu.is_none()) else { return false };
        let mods = event.mods;
        if mods.cmd || mods.ctrl || mods.alt {
            return false;
        }
        match &event.key {
            Key::Backspace => {
                if !editor.delete_selected() {
                    return false;
                }
                // What had focus may be gone; the canvas keeps the keyboard.
                self.out.focus(CANVAS_KEY, false);
            }
            Key::Escape => return editor.abandon_connection(),
            Key::Text(text) => match (text.to_lowercase().as_str(), mods.shift) {
                ("=" | "+", _) => editor.zoom_in(),
                ("-", false) => editor.zoom_out(),
                ("0" | ")", true) => editor.zoom_reset(),
                ("1" | "!", true) => editor.fit_view(),
                ("v", false) => editor.canvas.tool = CanvasTool::Select,
                ("h", false) => editor.canvas.tool = CanvasTool::Hand,
                ("m", false) => editor.canvas.minimap = !editor.canvas.minimap,
                _ => return false,
            },
            _ => return false,
        }
        true
    }
}
