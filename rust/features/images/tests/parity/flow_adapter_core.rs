//! port-of: renderer/images/flow-adapter-core.test.ts

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::schema::{
    WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData, WorkflowNodeDimensions, WorkflowPosition,
};
use aiden_feature_images::core::flow_adapter::{
    EdgeChange, FlowState, NodeChange, deletion_op, interpret_edge_changes, interpret_node_changes, to_flow_edges,
    to_flow_nodes,
};
use aiden_feature_images::core::session::{EditorOp, EditorSession};
use pretty_assertions::assert_eq;

use crate::support::{doc, generate, node, output, prompt};

const fn at(x: f64, y: f64) -> WorkflowPosition {
    WorkflowPosition { x, y }
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn document() -> WorkflowDocV1 {
    let image = WorkflowNode {
        position: at(3.0, 4.0),
        dimensions: Some(WorkflowNodeDimensions { width: 320.0, height: 160.0 }),
        ..node("i", WorkflowNodeData::ImageInput { asset_id: None, label: None })
    };
    doc(
        vec![WorkflowNode { position: at(1.0, 2.0), ..node("p", prompt("x")) }, image],
        vec![WorkflowEdge::new("e", "i", "image", "p", "never")],
    )
}

/// ts: document nodes and edges become flow elements carrying their ports and sizes
#[test]
fn nodes_and_edges_carry_their_ports_and_sizes() {
    let doc = document();
    let state = FlowState {
        dragging: BTreeMap::from([("p".to_owned(), at(50.0, 60.0))]),
        selected: set(&["i"]),
        ..FlowState::default()
    };
    let nodes = to_flow_nodes(&doc, &state);
    assert_eq!(nodes.iter().map(|node| node.node).collect::<Vec<_>>(), doc.nodes.iter().collect::<Vec<_>>());
    let drawn: Vec<_> = nodes.iter().map(|node| (node.position, node.selected, node.size)).collect();
    let size = WorkflowNodeDimensions { width: 320.0, height: 160.0 };
    assert_eq!(drawn, [(at(50.0, 60.0), false, None), (at(3.0, 4.0), true, Some(size))]);
    let edges = to_flow_edges(&doc, &BTreeSet::new());
    let handles: Vec<_> = edges.iter().map(|edge| (edge.source_handle, edge.target_handle)).collect();
    assert_eq!(handles, [("image", "never")]);
}

/// ts: a drag moves only the overlay and commits one move when it ends
#[test]
fn a_drag_commits_one_move_when_it_ends() {
    let mut state = FlowState::default();
    let position = |dragging, position| NodeChange::Position { id: "p".to_owned(), dragging, position };
    assert_eq!(interpret_node_changes(&[position(true, Some(at(10.0, 10.0)))], &mut state), []);
    assert_eq!(state.dragging, BTreeMap::from([("p".to_owned(), at(10.0, 10.0))]));
    let ops = interpret_node_changes(&[position(false, None)], &mut state);
    assert_eq!(ops, [EditorOp::MoveNodes { positions: vec![("p".to_owned(), at(10.0, 10.0))] }]);
    assert!(state.dragging.is_empty());
}

/// ts: deleting a node is one undo step that brings back the node and its connections
#[test]
fn deleting_a_node_is_one_undo_step() {
    let starter = doc(
        vec![node("p", prompt("x")), node("g", generate()), node("o", output())],
        vec![
            WorkflowEdge::new("e1", "p", "text", "g", "prompt"),
            WorkflowEdge::new("e2", "g", "images", "o", "images"),
        ],
    );
    // The canvas reports edge changes, then node changes, then the deletion with both.
    let mut state = FlowState { selected: set(&["g"]), ..FlowState::default() };
    let remove = |id: &str| EdgeChange::Remove { id: id.to_owned() };
    interpret_edge_changes(&[remove("e1"), remove("e2")], &mut state.selected);
    let mut ops = interpret_node_changes(&[NodeChange::Remove { id: "g".to_owned() }], &mut state);
    ops.extend(deletion_op(vec!["g".to_owned()], vec!["e1".to_owned(), "e2".to_owned()]));

    let mut session = EditorSession::new(starter.clone());
    for op in &ops {
        session.apply(op);
    }
    assert_eq!(session.doc().nodes.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["p", "o"]);
    assert_eq!(session.doc().edges, []);
    assert_eq!(session.history.past.len(), 1);
    session.undo();
    assert_eq!(*session.doc(), starter);
    assert!(state.selected.is_empty());
    assert_eq!(deletion_op(vec![], vec![]), None);
}

/// ts: selection follows select changes on nodes and edges
#[test]
fn selection_follows_select_changes() {
    let mut state = FlowState { selected: set(&["i"]), ..FlowState::default() };
    interpret_node_changes(&[NodeChange::Select { id: "p".to_owned(), selected: true }], &mut state);
    assert_eq!(state.selected, set(&["i", "p"]));
    let select = |id: &str, selected| EdgeChange::Select { id: id.to_owned(), selected };
    interpret_edge_changes(&[select("x", true), select("i", false)], &mut state.selected);
    assert_eq!(state.selected, set(&["p", "x"]));
}

/// ts: rendered sizes reported by React Flow are handed back so nodes stay visible
#[test]
fn rendered_sizes_are_handed_back() {
    let mut state = FlowState::default();
    let dimensions = WorkflowNodeDimensions { width: 280.0, height: 92.0 };
    let ops = interpret_node_changes(&[NodeChange::Dimensions { id: "p".to_owned(), dimensions }], &mut state);
    assert_eq!(ops, []);
    let doc = document();
    let measured: Vec<_> = to_flow_nodes(&doc, &state).into_iter().map(|node| node.measured).collect();
    assert_eq!(measured, [Some(dimensions), None]);
}
