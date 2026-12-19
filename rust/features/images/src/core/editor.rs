//! Graph edits' bounds, connection rules and bounded history (`renderer/images/editor-core.ts`).

use aiden_create_images::ports::{
    WorkflowGraphIssueCode, WorkflowGraphOptions, image_node_ports, is_image_port_compatible, validate_workflow_graph,
};
use aiden_create_images::schema::{
    IMAGE_WORKFLOW_LIMITS, WorkflowDocV1, WorkflowEdge, WorkflowPosition, WorkflowViewport,
};

/// The two ends a person is trying to connect; an end not chosen yet is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CanvasConnectionIntent {
    pub source: Option<String>,
    pub source_port: Option<String>,
    pub target: Option<String>,
    pub target_port: Option<String>,
}

impl CanvasConnectionIntent {
    /// A connection with both ends chosen.
    pub fn between(source: &str, source_port: &str, target: &str, target_port: &str) -> Self {
        Self {
            source: Some(source.to_owned()),
            source_port: Some(source_port.to_owned()),
            target: Some(target.to_owned()),
            target_port: Some(target_port.to_owned()),
        }
    }
}

/// Whether the workflow has room for these additions; `Err` says why not.
pub fn decide_canvas_mutation_capacity(
    node_count: usize,
    edge_count: usize,
    added_nodes: usize,
    added_edges: usize,
) -> Result<(), String> {
    let limits = IMAGE_WORKFLOW_LIMITS;
    if node_count + added_nodes > limits.max_nodes {
        return Err(format!("Workflows are limited to {} nodes.", limits.max_nodes));
    }
    if edge_count + added_edges > limits.max_edges {
        return Err(format!("Workflows are limited to {} connections.", super::gallery::grouped(limits.max_edges)));
    }
    Ok(())
}

fn bounded(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

/// A node position inside the schema's bounds.
pub fn bounded_canvas_position(position: WorkflowPosition) -> WorkflowPosition {
    let limit = IMAGE_WORKFLOW_LIMITS.position_limit;
    WorkflowPosition { x: bounded(position.x, -limit, limit, 0.0), y: bounded(position.y, -limit, limit, 0.0) }
}

/// The saved viewport stays inside the schema's bounds, so a far pan or zoom never makes saving fail.
pub fn bounded_viewport(viewport: WorkflowViewport) -> WorkflowViewport {
    let limits = IMAGE_WORKFLOW_LIMITS;
    let limit = limits.position_limit;
    WorkflowViewport {
        x: bounded(viewport.x, -limit, limit, 0.0),
        y: bounded(viewport.y, -limit, limit, 0.0),
        zoom: bounded(viewport.zoom, limits.min_zoom, limits.max_zoom, 1.0),
    }
}

/// The edge a connection would add, or why it is refused.
pub fn decide_canvas_connection(
    document: &WorkflowDocV1,
    intent: &CanvasConnectionIntent,
    edge_id: &str,
) -> Result<WorkflowEdge, String> {
    decide_canvas_mutation_capacity(document.nodes.len(), document.edges.len(), 0, 1)?;
    let chosen = |end: &Option<String>| end.clone().filter(|value| !value.is_empty());
    let (Some(source), Some(source_port), Some(target), Some(target_port)) =
        (chosen(&intent.source), chosen(&intent.source_port), chosen(&intent.target), chosen(&intent.target_port))
    else {
        return Err("Choose a source and destination port.".to_owned());
    };
    let find = |id: &str| document.nodes.iter().find(|node| node.id == id);
    let (Some(source_node), Some(target_node)) = (find(&source), find(&target)) else {
        return Err("That node is no longer available.".to_owned());
    };
    let output = image_node_ports(source_node.node_type()).outputs.iter().find(|port| port.id == source_port);
    let input = image_node_ports(target_node.node_type()).inputs.iter().find(|port| port.id == target_port);
    let (Some(output), Some(input)) = (output, input) else {
        return Err("Connect an output port to an input port.".to_owned());
    };
    if !is_image_port_compatible(output.kind, input.kind) {
        return Err(format!("{} cannot connect to {}.", output.label, input.label));
    }
    let edge = WorkflowEdge { id: edge_id.to_owned(), source, source_port, target, target_port };
    let mut next = document.clone();
    next.edges.push(edge.clone());
    let introduced = validate_workflow_graph(&next, &WorkflowGraphOptions::default())
        .into_iter()
        .find(|issue| issue.edge_id.as_deref() == Some(edge_id) || issue.code == WorkflowGraphIssueCode::Cycle);
    match introduced {
        Some(issue) => Err(issue.message),
        None => Ok(edge),
    }
}

/// Undo and redo around the present value.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorHistory<T> {
    pub past: Vec<T>,
    pub present: T,
    pub future: Vec<T>,
}

/// Most undo steps kept.
pub const HISTORY_LIMIT: usize = 50;

impl<T> EditorHistory<T> {
    pub fn new(present: T) -> Self {
        Self { past: Vec::new(), present, future: Vec::new() }
    }

    /// Makes `next` the present as one undo step; redo is cleared.
    pub fn commit(&mut self, next: T) {
        self.past.push(std::mem::replace(&mut self.present, next));
        if self.past.len() > HISTORY_LIMIT {
            let extra = self.past.len() - HISTORY_LIMIT;
            self.past.drain(..extra);
        }
        self.future.clear();
    }

    pub fn undo(&mut self) {
        if let Some(previous) = self.past.pop() {
            self.future.insert(0, std::mem::replace(&mut self.present, previous));
        }
    }

    pub fn redo(&mut self) {
        if !self.future.is_empty() {
            let next = self.future.remove(0);
            self.past.push(std::mem::replace(&mut self.present, next));
        }
    }
}

/// Truncates to the 16 KiB UTF-8 prompt bound without splitting a character.
pub fn bounded_prompt_text(value: &str) -> String {
    let max = IMAGE_WORKFLOW_LIMITS.max_prompt_bytes;
    if value.len() <= max {
        return value.to_owned();
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
