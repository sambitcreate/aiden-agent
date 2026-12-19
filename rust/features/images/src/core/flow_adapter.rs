//! The document as canvas items, and canvas changes as document edits
//! (`renderer/images/flow-adapter-core.ts`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::schema::{WorkflowDocV1, WorkflowNode, WorkflowNodeDimensions, WorkflowPosition};

use super::session::EditorOp;

/// One node as the canvas draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowNode<'a> {
    pub node: &'a WorkflowNode,
    /// The transient drag position while dragging, else the document's.
    pub position: WorkflowPosition,
    pub selected: bool,
    /// The stored size; a node without one is measured.
    pub size: Option<WorkflowNodeDimensions>,
    pub measured: Option<WorkflowNodeDimensions>,
}

/// One connection as the canvas draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowEdge<'a> {
    pub id: &'a str,
    pub source: &'a str,
    pub source_handle: &'a str,
    pub target: &'a str,
    pub target_handle: &'a str,
    pub selected: bool,
}

/// A change the canvas reports about one node.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeChange {
    /// `dragging: false` is the drop; a drop without a position commits the last dragged one.
    Position {
        id: String,
        dragging: bool,
        position: Option<WorkflowPosition>,
    },
    Dimensions {
        id: String,
        dimensions: WorkflowNodeDimensions,
    },
    Remove {
        id: String,
    },
    Select {
        id: String,
        selected: bool,
    },
}

/// A change the canvas reports about one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeChange {
    Remove { id: String },
    Select { id: String, selected: bool },
}

/// What the canvas keeps outside the document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowState {
    pub dragging: BTreeMap<String, WorkflowPosition>,
    pub selected: BTreeSet<String>,
    pub measured: BTreeMap<String, WorkflowNodeDimensions>,
}

pub fn to_flow_nodes<'a>(doc: &'a WorkflowDocV1, state: &FlowState) -> Vec<FlowNode<'a>> {
    doc.nodes
        .iter()
        .map(|node| FlowNode {
            node,
            position: state.dragging.get(&node.id).copied().unwrap_or(node.position),
            selected: state.selected.contains(&node.id),
            size: node.dimensions,
            measured: state.measured.get(&node.id).copied(),
        })
        .collect()
}

pub fn to_flow_edges<'a>(doc: &'a WorkflowDocV1, selected: &BTreeSet<String>) -> Vec<FlowEdge<'a>> {
    doc.edges
        .iter()
        .map(|edge| FlowEdge {
            id: &edge.id,
            source: &edge.source,
            source_handle: &edge.source_port,
            target: &edge.target,
            target_handle: &edge.target_port,
            selected: selected.contains(&edge.id),
        })
        .collect()
}

/// Applies node changes to the transient state and returns the edits they make. Drags stay a
/// transient overlay; only the drop becomes one undoable move. Removals only clear transient state:
/// the document edit comes once from [`deletion_op`], so a deletion stays one undo step.
pub fn interpret_node_changes(changes: &[NodeChange], state: &mut FlowState) -> Vec<EditorOp> {
    let mut moves = Vec::new();
    for change in changes {
        match change {
            NodeChange::Position { id, dragging: true, position } => {
                if let Some(position) = position {
                    state.dragging.insert(id.clone(), *position);
                }
            }
            NodeChange::Position { id, dragging: false, position } => {
                let dragged = state.dragging.remove(id);
                if let Some(position) = position.or(dragged) {
                    moves.push((id.clone(), position));
                }
            }
            NodeChange::Dimensions { id, dimensions } => {
                state.measured.insert(id.clone(), *dimensions);
            }
            NodeChange::Remove { id } => {
                state.selected.remove(id);
                state.dragging.remove(id);
                state.measured.remove(id);
            }
            NodeChange::Select { id, selected } => select(&mut state.selected, id, *selected),
        }
    }
    if moves.is_empty() { Vec::new() } else { vec![EditorOp::MoveNodes { positions: moves }] }
}

fn select(set: &mut BTreeSet<String>, id: &str, selected: bool) {
    if selected {
        set.insert(id.to_owned());
    } else {
        set.remove(id);
    }
}

pub fn interpret_edge_changes(changes: &[EdgeChange], selected: &mut BTreeSet<String>) {
    for change in changes {
        match change {
            EdgeChange::Remove { id } => select(selected, id, false),
            EdgeChange::Select { id, selected: on } => select(selected, id, *on),
        }
    }
}

/// One deletion (Backspace on a node, its edges, or a selection) is one undoable edit.
pub fn deletion_op(node_ids: Vec<String>, edge_ids: Vec<String>) -> Option<EditorOp> {
    (!node_ids.is_empty() || !edge_ids.is_empty()).then_some(EditorOp::Remove { node_ids, edge_ids })
}
