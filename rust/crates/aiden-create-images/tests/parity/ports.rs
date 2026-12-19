//! port-of: renderer/shared/images/ports.test.ts

use aiden_create_images::ports::{
    ImagePortKind, WorkflowGraphIssue, WorkflowGraphOptions, is_image_port_compatible, topological_workflow_order,
    validate_workflow_graph,
};
use aiden_create_images::schema::{WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData};
use pretty_assertions::assert_eq;

use crate::support::{AT, doc, generate, image_input, output, prompt};

fn edge(id: &str, source: &str, source_port: &str, target: &str, target_port: &str) -> WorkflowEdge {
    WorkflowEdge::new(id, source, source_port, target, target_port)
}

fn bicycle(id: &str) -> WorkflowNode {
    prompt(id, "A red bicycle")
}

fn validate(document: &WorkflowDocV1) -> Vec<WorkflowGraphIssue> {
    validate_workflow_graph(document, &WorkflowGraphOptions::default())
}

fn by_edge(issues: &[WorkflowGraphIssue]) -> Vec<(&str, &str)> {
    issues.iter().map(|issue| (issue.edge_id.as_deref().unwrap(), issue.code.as_str())).collect()
}

/// ts: typed ports accept an image into references and reject text there
#[test]
fn typed_ports_accept_an_image_into_references_and_reject_text_there() {
    assert!(is_image_port_compatible(ImagePortKind::Image, ImagePortKind::Images));
    assert!(is_image_port_compatible(ImagePortKind::Images, ImagePortKind::Images));
    assert!(!is_image_port_compatible(ImagePortKind::Text, ImagePortKind::Images));
    assert!(!is_image_port_compatible(ImagePortKind::Images, ImagePortKind::Image));
    let issues = validate(&doc(vec![bicycle("p"), generate("g")], vec![edge("e1", "p", "text", "g", "references")]));
    assert_eq!(by_edge(&issues), [("e1", "incompatible_port")]);
}

/// ts: direction, unknown ports, duplicates and self loops are reported per edge
#[test]
fn direction_unknown_ports_duplicates_and_self_loops_are_reported_per_edge() {
    let issues = validate(&doc(
        vec![bicycle("p"), generate("g"), output("o")],
        vec![
            edge("reverse", "g", "prompt", "o", "images"),
            edge("unknown", "p", "nope", "g", "prompt"),
            edge("ok", "p", "text", "g", "prompt"),
            edge("dup", "p", "text", "g", "prompt"),
            edge("self", "g", "images", "g", "references"),
        ],
    ));
    assert_eq!(
        by_edge(&issues),
        [
            ("reverse", "invalid_direction"),
            ("unknown", "unknown_port"),
            ("dup", "duplicate_connection"),
            ("self", "self_loop")
        ]
    );
}

/// ts: connection limits: one prompt, at most four references
#[test]
fn connection_limits_one_prompt_at_most_four_references() {
    let asset = "a".repeat(64);
    let mut nodes = vec![bicycle("p1"), bicycle("p2"), generate("g")];
    let mut edges = vec![edge("p1", "p1", "text", "g", "prompt"), edge("p2", "p2", "text", "g", "prompt")];
    for n in 1..=5 {
        nodes.push(image_input(&format!("i{n}"), &asset));
        edges.push(edge(&format!("r{n}"), &format!("i{n}"), "image", "g", "references"));
    }
    let issues = validate(&doc(nodes, edges));
    assert_eq!(by_edge(&issues), [("p2", "connection_limit"), ("r5", "connection_limit")]);
}

/// ts: cycles are rejected and the order follows document order among ready nodes
#[test]
fn cycles_are_rejected_and_the_order_follows_document_order_among_ready_nodes() {
    let cyclic = doc(
        vec![generate("a"), generate("b"), bicycle("p")],
        vec![edge("e1", "a", "images", "b", "references"), edge("e2", "b", "images", "a", "references")],
    );
    assert!(validate(&cyclic).iter().any(|issue| issue.code.as_str() == "cycle"));
    assert!(topological_workflow_order(&cyclic).is_err(), "a cycle has no order");

    let chain = doc(
        vec![output("o"), generate("g"), bicycle("p2"), bicycle("p1")],
        vec![edge("e1", "p1", "text", "g", "prompt"), edge("e2", "g", "images", "o", "images")],
    );
    assert_eq!(topological_workflow_order(&chain).unwrap(), ["p2", "p1", "g", "o"]);
}

/// ts: run validation reports missing inputs, prompt, asset and model only for the requested nodes
#[test]
fn run_validation_reports_missing_inputs_prompt_asset_and_model_only_for_the_requested_nodes() {
    let workflow = doc(
        vec![
            prompt("empty", "  "),
            WorkflowNode::new("g", AT, WorkflowNodeData::GenerateImage { model: None, count: 1 }),
            WorkflowNode::new("i", AT, WorkflowNodeData::ImageInput { asset_id: None, label: None }),
            output("o"),
            prompt("elsewhere", ""),
        ],
        vec![edge("e1", "empty", "text", "g", "prompt"), edge("e2", "i", "image", "g", "references")],
    );
    let issues = |node_ids: Option<&[&str]>| {
        let node_ids = node_ids.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());
        let mut found: Vec<(String, &str)> =
            validate_workflow_graph(&workflow, &WorkflowGraphOptions { for_run: true, node_ids })
                .into_iter()
                .map(|issue| (issue.node_id.unwrap(), issue.code.as_str()))
                .collect();
        found.sort();
        found
    };
    let expected = [
        ("elsewhere", "missing_prompt"),
        ("empty", "missing_prompt"),
        ("g", "missing_model"),
        ("i", "missing_asset"),
        ("o", "missing_required_input"),
    ]
    .map(|(node, code)| (node.to_owned(), code));
    assert_eq!(issues(None), expected);
    assert_eq!(issues(Some(&["g", "empty"])), [expected[1].clone(), expected[2].clone()]);
    assert_eq!(validate(&workflow), []);
}
