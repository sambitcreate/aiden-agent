//! port-of: renderer/images/workflow-session-core.test.ts

use aiden_create_images::ipc_types::{SaveWorkflowFailure, SaveWorkflowResponse};
use aiden_create_images::run_types::{ImageMediaType, OutputRef};
use aiden_create_images::schema::{
    IMAGE_WORKFLOW_LIMITS, WorkflowDocV1, WorkflowEdge, WorkflowNodeData, WorkflowViewport,
};
use aiden_create_images::workflow_schema::parse_workflow_doc_v1;
use aiden_feature_images::core::editor::CanvasConnectionIntent;
use aiden_feature_images::core::node_dimensions::image_input_node_for_asset;
use aiden_feature_images::core::session::{
    Autosave, AutosaveState, EditorOp, EditorSession, FlushOutcome, apply_editor_op,
};
use pretty_assertions::assert_eq;

use crate::support::{asset, doc, generate, node, output, prompt};

fn base() -> WorkflowDocV1 {
    doc(
        vec![node("p", prompt("")), node("g", generate()), node("o", output())],
        vec![WorkflowEdge::new("e1", "g", "images", "o", "images")],
    )
}

fn type_prompt(text: &str) -> EditorOp {
    EditorOp::SetPrompt { node_id: "p".to_owned(), text: text.to_owned() }
}

/// ts: an edit that would break the graph is refused and the document is unchanged
#[test]
fn a_graph_breaking_edit_is_refused() {
    let mut session = EditorSession::new(base());
    let intent = CanvasConnectionIntent::between("p", "text", "g", "references");
    assert!(!session.apply(&EditorOp::Connect { edge_id: "bad".to_owned(), intent }));
    assert_eq!(*session.doc(), base());
    assert!(session.message.as_deref().is_some_and(|message| message.contains("cannot connect")));
    session.dismiss();
    assert_eq!(session.message, None);
}

/// ts: removing a node removes its connections
#[test]
fn removing_a_node_removes_its_connections() {
    let remove = EditorOp::Remove { node_ids: vec!["g".to_owned()], edge_ids: vec![] };
    let doc = apply_editor_op(&base(), &remove).expect("removed");
    assert_eq!(doc.nodes.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["p", "o"]);
    assert_eq!(doc.edges, []);
}

/// ts: typing in one prompt is one undo step, and the viewport is never undone
#[test]
fn typing_is_one_undo_step() {
    let viewport = WorkflowViewport { x: 10.0, y: 20.0, zoom: 2.0 };
    let mut session = EditorSession::new(base());
    session.apply(&type_prompt("A"));
    session.apply(&type_prompt("A red bicycle"));
    session.set_viewport(viewport);
    assert_eq!(session.document_to_save().viewport, Some(viewport));
    assert_eq!(session.history.past.len(), 1);
    session.undo();
    assert_eq!(session.doc().nodes[0].data, prompt(""));
    assert_eq!(session.viewport, Some(viewport));
    session.redo();
    assert_eq!(session.doc().nodes[0].data, prompt("A red bicycle"));
}

fn titled(title: &str) -> WorkflowDocV1 {
    WorkflowDocV1 { title: title.to_owned(), ..base() }
}

fn saved(revision: u64) -> Result<SaveWorkflowResponse, String> {
    Ok(SaveWorkflowResponse::Saved { revision })
}

fn refused(reason: SaveWorkflowFailure, issue: Option<&str>) -> Result<SaveWorkflowResponse, String> {
    Ok(SaveWorkflowResponse::Refused { reason, issues: issue.map(|issue| vec![issue.to_owned()]) })
}

/// The save the autosave sends now, as its title and base revision.
fn sent(autosave: &mut Autosave, now: i64) -> Option<(String, u64)> {
    let request = autosave.poll(now)?;
    assert_eq!(request.document.revision, request.base_revision);
    Some((request.document.title, request.base_revision))
}

fn save(title: &str, revision: u64) -> Option<(String, u64)> {
    Some((title.to_owned(), revision))
}

fn dirty() -> AutosaveState {
    AutosaveState { dirty: true, ..AutosaveState::default() }
}

/// ts: autosave collapses quick edits into one save of the newest document
#[test]
fn autosave_collapses_quick_edits() {
    let mut autosave = Autosave::new(800, 1);
    autosave.schedule(titled("One"), 0);
    autosave.schedule(titled("Two"), 100);
    assert_eq!(autosave.due_at(), Some(900));
    assert_eq!(*autosave.state(), dirty());
    assert_eq!(sent(&mut autosave, 899), None);
    assert_eq!(sent(&mut autosave, 900), save("Two", 1));
    autosave.flush();
    autosave.complete(saved(2));
    assert_eq!(sent(&mut autosave, 901), None);
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: true, revision: 2 }));
    assert_eq!(*autosave.state(), AutosaveState::default());
}

/// ts: flush waits for the save in flight, then saves the newest edit on the returned revision
#[test]
fn flush_waits_for_the_save_in_flight() {
    let mut autosave = Autosave::new(800, 4);
    autosave.schedule(titled("A"), 0);
    assert_eq!(sent(&mut autosave, 800), save("A", 4));
    autosave.schedule(titled("B"), 800);
    autosave.flush();
    assert_eq!(sent(&mut autosave, 800), None, "one save at a time");
    assert_eq!(autosave.take_flush_outcome(), None);
    autosave.complete(saved(5));
    assert_eq!(autosave.take_flush_outcome(), None, "the newest edit is not saved yet");
    assert_eq!(sent(&mut autosave, 800), save("B", 5));
    autosave.complete(saved(6));
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: true, revision: 6 }));
    assert_eq!(autosave.due_at(), None);
}

/// ts: a conflict stops autosave, keeps the edit unsaved and is reported
#[test]
fn a_conflict_stops_autosave() {
    let mut autosave = Autosave::new(800, 1);
    autosave.schedule(titled("Mine"), 0);
    autosave.flush();
    assert_eq!(sent(&mut autosave, 0), save("Mine", 1));
    autosave.complete(refused(SaveWorkflowFailure::Conflict, None));
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: false, revision: 1 }));
    autosave.schedule(titled("Again"), 0);
    assert_eq!(autosave.due_at(), None);
    assert_eq!(sent(&mut autosave, 5_000), None);
    assert_eq!(*autosave.state(), AutosaveState { conflict: true, ..dirty() });
}

/// ts: a save that throws before returning a promise still settles flush, and a later save succeeds
#[test]
fn a_save_that_never_got_an_answer_still_settles_flush() {
    let mut autosave = Autosave::new(800, 1);
    autosave.schedule(titled("First"), 0);
    autosave.flush();
    assert_eq!(sent(&mut autosave, 0), save("First", 1));
    autosave.complete(Err("The save channel is closed.".to_owned()));
    assert_eq!(sent(&mut autosave, 0), None, "a flush does not spin on a failing transport");
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: false, revision: 1 }));
    let error = Some("The save channel is closed.".to_owned());
    assert_eq!(*autosave.state(), AutosaveState { error, ..dirty() });
    autosave.schedule(titled("Second"), 0);
    assert_eq!(sent(&mut autosave, 800), save("Second", 1));
    autosave.flush();
    autosave.complete(saved(2));
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: true, revision: 2 }));
    assert_eq!(*autosave.state(), AutosaveState::default());
}

/// ts: a failed save reports the server's reason, and retrying with flush saves the same edit
#[test]
fn retrying_saves_the_same_edit() {
    let reason = "An image in this workflow is no longer available.";
    let mut autosave = Autosave::new(800, 2);
    autosave.schedule(titled("Mine"), 0);
    autosave.flush();
    assert_eq!(sent(&mut autosave, 0), save("Mine", 2));
    autosave.complete(refused(SaveWorkflowFailure::Invalid, Some(reason)));
    assert!(autosave.take_flush_outcome().is_some_and(|outcome| !outcome.ok));
    assert_eq!(autosave.state().error.as_deref(), Some(reason));
    autosave.flush();
    assert_eq!(sent(&mut autosave, 0), save("Mine", 2));
    autosave.complete(saved(3));
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: true, revision: 3 }));
    assert_eq!(autosave.state().error, None);
}

/// ts: saving a workflow that was deleted is reported as deleted, not as a conflict, and stops autosave
#[test]
fn a_deleted_workflow_is_reported_as_deleted() {
    let mut autosave = Autosave::new(800, 1);
    autosave.schedule(titled("Mine"), 0);
    autosave.flush();
    assert_eq!(sent(&mut autosave, 0), save("Mine", 1));
    autosave.complete(refused(SaveWorkflowFailure::NotFound, None));
    assert_eq!(autosave.take_flush_outcome(), Some(FlushOutcome { ok: false, revision: 1 }));
    autosave.schedule(titled("Again"), 0);
    assert_eq!(autosave.due_at(), None);
    assert_eq!(sent(&mut autosave, 5_000), None);
    assert_eq!(*autosave.state(), AutosaveState { deleted: true, ..dirty() });
}

/// ts: a far pan or zoom is saved inside the bounds the workflow schema accepts
#[test]
fn a_far_pan_or_zoom_is_saved_inside_the_bounds() {
    let limits = IMAGE_WORKFLOW_LIMITS;
    let limit = limits.position_limit;
    let mut session = EditorSession::new(base());
    let saved = |session: &mut EditorSession, x, y, zoom| {
        session.set_viewport(WorkflowViewport { x, y, zoom });
        session.document_to_save().viewport
    };
    let far = saved(&mut session, -5.0 * limit, 3.0 * limit, 40.0);
    assert_eq!(far, Some(WorkflowViewport { x: -limit, y: limit, zoom: limits.max_zoom }));
    let odd = saved(&mut session, f64::NAN, 12.0, 0.001);
    assert_eq!(odd, Some(WorkflowViewport { x: 0.0, y: 12.0, zoom: limits.min_zoom }));
}

/// ts: Use as Input adds an Image Input holding the image at the middle of the view, as one undo step the store accepts
#[test]
fn use_as_input_adds_an_image_input_at_the_middle_of_the_view() {
    let generated = OutputRef { asset_id: asset("c"), width: 1600, height: 900, media_type: ImageMediaType::Png };
    let viewport = WorkflowViewport { x: -200.0, y: 100.0, zoom: 0.5 };
    let pane = (1000.0, 600.0);
    let node = image_input_node_for_asset(&generated, "use-as-input".to_owned(), viewport, pane, 0);
    let mut session = EditorSession::new(base());
    session.apply(&EditorOp::AddNode { node });
    let added = session.doc().nodes.iter().find(|node| node.id == "use-as-input").expect("the new node");
    assert_eq!(added.data, WorkflowNodeData::ImageInput { asset_id: Some(generated.asset_id), label: None });
    // The node's centre, mapped back to screen pixels, is the canvas pane's centre.
    let size = added.dimensions.expect("a size");
    let screen = |flow: f64, offset: f64| flow * viewport.zoom + offset;
    assert!((screen(added.position.x + size.width / 2.0, viewport.x) - pane.0 / 2.0).abs() <= 1.0);
    assert!((screen(added.position.y + size.height / 2.0, viewport.y) - pane.1 / 2.0).abs() <= 1.0);
    // The store's schema accepts the saved document with the generated asset in it.
    let stored = aiden_json::to_value(&session.document_to_save()).expect("JSON");
    assert_eq!(parse_workflow_doc_v1(&stored).map(|_| ()), Ok(()));
    // Sized to the image's landscape aspect.
    assert!(size.height < size.width);
    // One Undo removes it.
    session.undo();
    assert_eq!(*session.doc(), base());
}
