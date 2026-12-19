//! port-of: renderer/images/editor-core.test.ts

use aiden_create_images::schema::{WorkflowDocV1, WorkflowEdge, WorkflowNodeDimensions, WorkflowPosition};
use aiden_feature_images::core::editor::{
    CanvasConnectionIntent, EditorHistory, bounded_canvas_position, bounded_prompt_text, decide_canvas_connection,
    decide_canvas_mutation_capacity,
};
use aiden_feature_images::core::node_dimensions::{
    IMAGE_NODE_WIDTH, MEDIA_NODE_FRAME_HORIZONTAL, MEDIA_NODE_FRAME_VERTICAL, fit_node_to_media_aspect,
};
use pretty_assertions::assert_eq;

use crate::support::{doc, generate, node, output, prompt};

fn graph() -> WorkflowDocV1 {
    doc(vec![node("p", prompt("x")), node("g1", generate()), node("g2", generate()), node("o", output())], vec![])
}

fn with_edges(edges: Vec<WorkflowEdge>) -> WorkflowDocV1 {
    WorkflowDocV1 { edges, ..graph() }
}

/// ts: connections follow typed ports and refuse duplicates, limits and cycles
#[test]
fn connections_follow_typed_ports() {
    let base = graph();
    let to_prompt = CanvasConnectionIntent::between("p", "text", "g1", "prompt");
    let edge = decide_canvas_connection(&base, &to_prompt, "e1").expect("an edge");
    assert_eq!(edge, WorkflowEdge::new("e1", "p", "text", "g1", "prompt"));
    assert!(decide_canvas_connection(&with_edges(vec![edge]), &to_prompt, "e2").is_err());
    let refused = CanvasConnectionIntent::between("p", "text", "g1", "references");
    assert!(decide_canvas_connection(&base, &refused, "e3").is_err());
    let backwards = CanvasConnectionIntent::between("o", "images", "g1", "references");
    assert!(decide_canvas_connection(&base, &backwards, "e4").is_err());
    let chained = with_edges(vec![WorkflowEdge::new("c1", "g1", "images", "g2", "references")]);
    let cycle = CanvasConnectionIntent::between("g2", "images", "g1", "references");
    let message = decide_canvas_connection(&chained, &cycle, "c2").expect_err("a cycle is refused");
    assert!(message.contains("Cycles"), "{message}");
}

/// ts: history is bounded and a new edit clears redo
#[test]
fn history_is_bounded() {
    let mut history = EditorHistory::new(0);
    for value in 1..=60 {
        history.commit(value);
    }
    assert_eq!(history.past.len(), 50);
    history.undo();
    history.undo();
    assert_eq!(history.present, 58);
    let mut redone = history.clone();
    redone.redo();
    assert_eq!(redone.present, 59);
    history.commit(100);
    assert!(history.future.is_empty());
    let mut fresh = EditorHistory::new("x");
    fresh.undo();
    assert_eq!(fresh.present, "x");
}

/// ts: capacity, prompt and position bounds keep edits inside the schema
#[test]
fn bounds_keep_edits_inside_the_schema() {
    assert!(decide_canvas_mutation_capacity(500, 0, 1, 0).is_err());
    assert!(decide_canvas_mutation_capacity(10, 2_000, 0, 1).is_err());
    assert!(decide_canvas_mutation_capacity(499, 1_999, 1, 1).is_ok());
    // 4 bytes each: 20,000 bytes.
    let bounded = bounded_prompt_text(&"🙂".repeat(5_000));
    assert_eq!(bounded.len(), 16 * 1024);
    assert_eq!(bounded, "🙂".repeat(4_096));
    let position = bounded_canvas_position(WorkflowPosition { x: f64::NAN, y: 2_000_000.0 });
    assert_eq!(position, WorkflowPosition { x: 0.0, y: 1_000_000.0 });
}

/// ts: an image node is sized so the rendered frame holds its image at the image's aspect
#[test]
fn an_image_node_holds_its_image_at_its_aspect() {
    let size = |width, height| Some(WorkflowNodeDimensions { width, height });
    for (width, height) in [(1024.0, 1024.0), (1920.0, 1080.0), (768.0, 1024.0), (1080.0, 1920.0)] {
        let node = fit_node_to_media_aspect(None, width, height).expect("a size");
        assert_eq!(node.width, IMAGE_NODE_WIDTH, "a new node takes the width every image node renders at");
        let image_width = node.width - MEDIA_NODE_FRAME_HORIZONTAL;
        let image_height = node.height - MEDIA_NODE_FRAME_VERTICAL;
        assert!((image_width / image_height - width / height).abs() < 0.01, "{width}×{height}");
    }
    // A square image in a default node: a 256px image under a 36px title, above the 48px controls.
    assert_eq!(fit_node_to_media_aspect(None, 512.0, 512.0), size(280.0, 340.0));
    // A stored width is kept, so the node never jumps sideways under its edges.
    let kept = fit_node_to_media_aspect(size(320.0, 200.0), 1024.0, 512.0).expect("a size");
    assert_eq!(kept.width, 320.0);
    // Extreme aspects stay inside the schema's node bounds; the image letterboxes inside the frame.
    assert_eq!(fit_node_to_media_aspect(None, 100.0, 10_000.0), size(280.0, 1_600.0));
    assert_eq!(fit_node_to_media_aspect(None, 10_000.0, 100.0), size(280.0, 120.0));
    assert_eq!(fit_node_to_media_aspect(None, 0.0, 10.0), None);
    assert_eq!(fit_node_to_media_aspect(None, f64::NAN, 10.0), None);
}
