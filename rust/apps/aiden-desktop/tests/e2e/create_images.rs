//! port-of: tests/e2e/create-images.spec.ts
//!
//! Drives the real desktop app over a loopback OpenRouter. Where the TS spec reads the DOM: React
//! Flow's nodes and edges are the canvas's own node and edge elements, `html[data-aiden-dirty]` is
//! the guard that holds a close, and an image's `src` is the asset behind it. An image counts as
//! decoded only when the picture the app draws has pixels.

use aiden_create_images::handlers::{ImageWorkflowReply, ImageWorkflowRequest};
use aiden_create_images::ipc_types::SaveWorkflowRequest;
use aiden_create_images::schema::{WorkflowDocV1, WorkflowEdge, WorkflowNodeData};
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::{ImageRequest, ToolScenario};
use aiden_feature_images::host::{ImagesHost as _, Picture};
use aiden_feature_images::state::canvas::{CANVAS_KEY, node_key};
use aiden_feature_images::state::editor::RUN_KEY;
use aiden_feature_images::views::consent::CONSENT_KEY;
use aiden_feature_images::views::nodes::{model_key, prompt_key};
use aiden_json::json;
use aiden_rune_test::Node;
use aiden_theme::mixes::{composite, with_transparent};
use pretty_assertions::assert_eq;

use crate::visuals::mixed_colours::{MODES, Shot, token};

const NANO_BANANA_LABEL: &str = "OpenRouter · Nano Banana 2 (Gemini 3.1 Flash Image)";
const CONSENT_ONE_REQUEST: &str = "Send 1 image request?";
const IMAGE_ONE: &str = "Generated image 1";
const STARTER: &str = "Prompt to image";
const RUN_PANEL: &str = "images-run-panel";
const LEAVE: &str = "Leave without saving?";
const DISCARD: &str = "Discard your changes?";

/// The app with the Images studio on and OpenRouter faked.
pub(super) struct Studio(Option<AppHarness>);

impl std::ops::Deref for Studio {
    type Target = AppHarness;
    fn deref(&self) -> &AppHarness {
        self.0.as_ref().expect("the app runs")
    }
}

impl std::ops::DerefMut for Studio {
    fn deref_mut(&mut self) -> &mut AppHarness {
        self.0.as_mut().expect("the app runs")
    }
}

impl Studio {
    fn launch() -> Self {
        Self::launch_with(Options::default())
    }

    pub(super) fn launch_with(options: Options) -> Self {
        let options = options
            .with_workspace("aiden-e2e-workspace")
            .empty()
            .with_env("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "1")
            .with_fake_openrouter();
        Self(Some(AppHarness::launch(options)))
    }

    fn relaunch(&mut self, how: impl FnOnce(AppHarness) -> AppHarness) {
        let old = self.0.take().expect("the app runs");
        self.0 = Some(how(old));
    }

    /// `test.afterEach`: Create Images reaches OpenRouter only for consented image requests.
    pub(super) fn done(self) {
        assert_eq!(self.open_router().other_requests(), Vec::<String>::new());
    }

    fn sent(&self) -> usize {
        self.open_router().image_requests().len()
    }
}

fn inside(app: &AppHarness, key: &str) -> Vec<Node> {
    let Some(root) = app.h.by_key(key) else { return Vec::new() };
    let inner = format!("{}/", root.info.path);
    let nodes = app.h.elements().into_iter().filter(|e| !e.inert && !e.exiting && e.path.starts_with(&inner));
    nodes.map(|info| Node { info }).collect()
}

fn inside_role(app: &AppHarness, key: &str, role: &str, name: &str) -> Option<Node> {
    inside(app, key).into_iter().find(|node| node.info.role == role && node.name() == Some(name))
}

/// Everything written inside `key`, in order.
fn text_in(app: &AppHarness, key: &str) -> String {
    inside(app, key).iter().filter_map(|node| node.info.text.clone()).collect::<Vec<_>>().join(" ")
}

#[track_caller]
pub(super) fn wait_text(app: &mut AppHarness, key: &str, text: &str) {
    app.wait_until(&format!("{key} to say {text:?}"), |a| text_in(a, key).contains(text));
}

#[track_caller]
pub(super) fn click_inside(app: &mut AppHarness, key: &str, name: &str) {
    app.wait_until(&format!("{name:?} in {key} to take clicks"), |a| {
        inside_role(a, key, "button", name).is_some_and(|node| a.hittable(&node))
    });
    let node = inside_role(app, key, "button", name).expect("just seen");
    app.h.click_node(&node);
    app.pump();
}

#[track_caller]
pub(super) fn open_images(app: &mut AppHarness) {
    let images = |a: &AppHarness| {
        let nav = a.role("navigation", "Primary")?;
        a.within(&nav.info.path, "button").into_iter().find(|node| node.name() == Some("Images"))
    };
    app.wait_until("Images in the primary navigation", |a| images(a).is_some_and(|node| a.hittable(&node)));
    let node = images(app).expect("just seen");
    app.h.click_node(&node);
    app.pump();
}

/// The open workflow's node with this kind of data.
fn node_id(app: &AppHarness, is: impl Fn(&WorkflowNodeData) -> bool) -> String {
    let editor = app.state().create_images.ui.editor.as_ref().expect("a workflow is open");
    let doc = editor.doc().expect("it is loaded");
    doc.nodes.iter().find(|node| is(&node.data)).expect("the node is there").id.clone()
}

fn prompt_field(app: &AppHarness) -> String {
    prompt_key(&node_id(app, |data| matches!(data, WorkflowNodeData::Prompt { .. })))
}

fn prompt_value(app: &AppHarness) -> Option<String> {
    app.h.by_key(&prompt_field(app))?.info.text
}

#[track_caller]
fn wait_editor(app: &mut AppHarness) {
    app.wait_until("the Images canvas", |a| {
        a.role("region", "Images canvas").is_some()
            && a.state().create_images.ui.editor.as_ref().is_some_and(|editor| editor.doc().is_some())
    });
}

#[track_caller]
fn new_starter(app: &mut AppHarness, prompt: &str) {
    app.finish_lm_studio_onboarding();
    starter_after_setup(app, prompt);
}

#[track_caller]
pub(super) fn starter_after_setup(app: &mut AppHarness, prompt: &str) {
    open_images(app);
    app.click_button("New from Starter");
    wait_editor(app);
    let field = prompt_field(app);
    app.fill(&field, prompt);
    let model = model_key(&node_id(app, |data| matches!(data, WorkflowNodeData::GenerateImage { .. })));
    wait_text(app, &model, "Nano Banana 2");
}

/// Calls the Create Images channels from the editor's own document, as another surface would.
fn invoke_images(app: &AppHarness, request: ImageWorkflowRequest) -> ImageWorkflowReply {
    let (handle, handlers, owner) = app.state().create_images.channels().expect("the studio is on");
    handle.block_on(async move { handlers.handle(&owner, request).await }).expect("the request is answered")
}

/// Saves a new revision of the Starter workflow from outside the open editor.
fn save_elsewhere(app: &AppHarness, change: impl FnOnce(&mut WorkflowDocV1)) {
    let ImageWorkflowReply::Workflows(list) = invoke_images(app, ImageWorkflowRequest::List) else {
        panic!("not a list");
    };
    let workflow_id = list.workflows.iter().find(|w| w.title == STARTER).expect("the starter").id.clone();
    let ImageWorkflowReply::Workflow(reply) =
        invoke_images(app, ImageWorkflowRequest::Get { workflow_id: workflow_id.clone() })
    else {
        panic!("not a workflow");
    };
    let mut document = reply.workflow;
    let base_revision = document.revision;
    change(&mut document);
    let request = SaveWorkflowRequest { workflow_id, base_revision, document };
    let reply = invoke_images(app, ImageWorkflowRequest::SaveDocument(request));
    assert!(matches!(reply, ImageWorkflowReply::Saved(ref saved) if saved.ok()), "{reply:?}");
}

fn with_prompt(words: &'static str) -> impl FnOnce(&mut WorkflowDocV1) {
    move |doc| {
        for node in &mut doc.nodes {
            if let WorkflowNodeData::Prompt { text } = &mut node.data {
                words.clone_into(text);
            }
        }
    }
}

#[track_caller]
fn open_starter_from_list(app: &mut AppHarness) {
    click_inside(app, "images-workflows", STARTER);
    wait_editor(app);
}

/// Run All opens the consent sheet. Nothing is sent until its Generate button is pressed.
#[track_caller]
pub(super) fn review_run(app: &mut AppHarness) {
    app.click_button("Run All");
    app.wait_until("the consent sheet", |a| a.role("dialog", CONSENT_ONE_REQUEST).is_some());
    let sheet = text_in(app, CONSENT_KEY);
    assert!(sheet.contains(NANO_BANANA_LABEL), "{sheet}");
    assert!(sheet.contains("Estimate unavailable"), "{sheet}");
}

#[track_caller]
pub(super) fn generate(app: &mut AppHarness) {
    click_inside(app, CONSENT_KEY, "Generate");
}

/// The asset shown as "Generated image 1" on the Output node, once its picture really decoded.
fn output_image(app: &AppHarness) -> Option<String> {
    inside_role(app, CANVAS_KEY, "img", IMAGE_ONE)?;
    let editor = app.state().create_images.ui.editor.as_ref()?;
    let doc = editor.doc()?;
    let output = doc.nodes.iter().find(|node| matches!(node.data, WorkflowNodeData::Output { .. }))?;
    let asset_id = editor.outputs(&output.id).first()?.asset_id.clone();
    let url = editor.asset_urls.get(&asset_id)?;
    decoded(app, url).then_some(asset_id)
}

fn decoded(app: &AppHarness, url: &str) -> bool {
    matches!(app.state().images_picture(url), Picture::Ready(pixels) if pixels.size() == (1, 1))
}

#[track_caller]
pub(super) fn wait_image(app: &mut AppHarness) -> String {
    app.wait_until("Generated image 1, decoded", |a| output_image(a).is_some());
    output_image(app).expect("just seen")
}

/// One successful run, then a second run whose request fails. The Output node still holds the
/// first image.
#[track_caller]
fn succeed_then_fail(app: &mut Studio, prompt: &str) -> String {
    new_starter(app, prompt);
    review_run(app);
    generate(app);
    let first = wait_image(app);
    wait_text(app, RUN_PANEL, "Finished");
    app.open_router().fail_next();
    review_run(app);
    generate(app);
    wait_text(app, RUN_PANEL, "Failed");
    assert_eq!(app.sent(), 2);
    assert_eq!(wait_image(app), first);
    first
}

#[track_caller]
fn wait_saved(app: &mut AppHarness) {
    app.wait_until("Saved", |a| a.has_text("Saved"));
}

/// `\$\d+\.\d{4} reported`.
fn reported_costs(text: &str) -> usize {
    let costs = text.match_indices(" reported").filter(|(at, _)| {
        let Some((_, cost)) = text[..*at].rsplit_once('$') else { return false };
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        cost.split_once('.').is_some_and(|(whole, part)| digits(whole) && part.len() == 4 && digits(part))
    });
    costs.count()
}

/// ts: a starter workflow generates one image only after explicit consent
#[test]
fn a_starter_workflow_generates_one_image_only_after_explicit_consent() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A red bicycle at dawn");
    review_run(&mut app);
    assert_eq!(app.open_router().image_requests(), Vec::<ImageRequest>::new());
    generate(&mut app);
    wait_image(&mut app);
    let request = ImageRequest {
        model: "google/gemini-3.1-flash-image".to_owned(),
        prompt: "A red bicycle at dawn".to_owned(),
        references: 0,
    };
    assert_eq!(app.open_router().image_requests(), vec![request]);
    wait_text(&mut app, RUN_PANEL, "Finished");
    // The fake reports token usage, which Aiden prices from the bundled catalog: exactly one cost line.
    let panel = text_in(&app, RUN_PANEL);
    assert_eq!(reported_costs(&panel), 1, "{panel}");
    // Focus returns to the run action, which became Stop and then Run All again; it is never lost.
    assert_eq!(app.button("Run All").expect("the run action").key(), RUN_KEY);
    assert_eq!(app.h.focused_node().map(|node| node.key().to_owned()).as_deref(), Some(RUN_KEY));
    app.done();
}

/// ts: cancelling the consent sheet sends nothing
#[test]
fn cancelling_the_consent_sheet_sends_nothing() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A blue kite");
    review_run(&mut app);
    click_inside(&mut app, CONSENT_KEY, "Cancel");
    app.wait_until("the sheet to close", |a| a.role("dialog", CONSENT_ONE_REQUEST).is_none());
    assert!(app.role("region", "Run").is_none());
    assert_eq!(app.sent(), 0);
    app.done();
}

/// ts: Stop aborts the request on the wire, records it may have been billed, and sends nothing after it
#[test]
fn stop_aborts_the_request_on_the_wire_records_it_may_have_been_billed_and_sends_nothing_after_it() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A yellow balloon");
    wait_saved(&mut app);
    open_images(&mut app);
    app.wait_until("the home", |a| a.h.by_key("images-workflows").is_some());
    // A second Generate step that waits for the first one's image, so a request remains after Stop.
    save_elsewhere(&app, |doc| {
        let find = |is: fn(&WorkflowNodeData) -> bool| doc.nodes.iter().find(|node| is(&node.data)).expect("a node");
        let prompt = find(|data| matches!(data, WorkflowNodeData::Prompt { .. })).id.clone();
        let first = find(|data| matches!(data, WorkflowNodeData::GenerateImage { .. })).clone();
        let mut second = first.clone();
        "second-step".clone_into(&mut second.id);
        second.position.y += 320.0;
        let edge = |id: &str, source: &str, source_port: &str, target_port: &str| WorkflowEdge {
            id: id.to_owned(),
            source: source.to_owned(),
            source_port: source_port.to_owned(),
            target: "second-step".to_owned(),
            target_port: target_port.to_owned(),
        };
        let edges = [
            edge("second-prompt", &prompt, "text", "prompt"),
            edge("second-reference", &first.id, "images", "references"),
        ];
        doc.nodes.push(second);
        doc.edges.extend(edges);
    });
    open_starter_from_list(&mut app);

    app.open_router().hold();
    app.click_button("Run All");
    app.wait_until("the consent sheet", |a| a.role("dialog", "Send 2 image requests?").is_some());
    generate(&mut app);
    app.wait_until("the first request", |a| a.open_router().image_requests().len() == 1);
    click_inside(&mut app, RUN_PANEL, "Stop");
    app.wait_until("the request to be aborted", |a| a.open_router().aborted_requests() == 1);
    // The headline reads Stopped only once the run has ended, so no request can follow it.
    let headline = |a: &AppHarness| inside(a, RUN_PANEL).into_iter().find(|node| node.info.role == "status");
    app.wait_until("the headline Stopped", |a| {
        headline(a).is_some_and(|node| node.info.text.as_deref().or(node.name()) == Some("Stopped"))
    });
    app.open_router().release();
    app.pump();
    assert_eq!(app.sent(), 1);

    let list = inside_role(&app, RUN_PANEL, "list", "Image requests in this run").expect("the requests");
    let requests = app.within(&list.info.path, "listitem");
    assert_eq!(requests.len(), 2);
    let words = |at: usize| text_in(&app, requests[at].key());
    assert!(words(0).contains("may have been billed"), "{}", words(0));
    assert!(words(1).contains("Stopped"), "{}", words(1));
    assert!(!words(1).contains("billed"), "{}", words(1));
    app.done();
}

/// ts: Retry from here reruns the node and what follows it
#[test]
fn retry_from_here_reruns_the_node_and_what_follows_it() {
    let mut app = Studio::launch();
    let first = succeed_then_fail(&mut app, "A red kite");
    click_inside(&mut app, RUN_PANEL, "Retry from here");
    app.wait_until("the consent sheet", |a| a.role("dialog", CONSENT_ONE_REQUEST).is_some());
    wait_text(&mut app, CONSENT_KEY, "everything after it will run");
    assert_eq!(app.sent(), 2, "the consent sheet sent nothing");
    generate(&mut app);
    wait_text(&mut app, RUN_PANEL, "Finished");
    assert_eq!(app.sent(), 3);
    // The Output node ran too: it now shows the retried request's image, not the first run's.
    app.wait_until("the retried image", |a| output_image(a).is_some_and(|image| image != first));
    assert!(!text_in(&app, CANVAS_KEY).contains("Out of date"));
    app.done();
}

/// ts: Retry this node only keeps the previous output and marks it out of date
#[test]
fn retry_this_node_only_keeps_the_previous_output_and_marks_it_out_of_date() {
    let mut app = Studio::launch();
    let first = succeed_then_fail(&mut app, "A blue kite");
    click_inside(&mut app, RUN_PANEL, "Retry this node only");
    app.wait_until("the consent sheet", |a| a.role("dialog", CONSENT_ONE_REQUEST).is_some());
    wait_text(&mut app, CONSENT_KEY, "Only this node will run");
    assert_eq!(app.sent(), 2);
    generate(&mut app);
    wait_text(&mut app, RUN_PANEL, "Finished");
    assert_eq!(app.sent(), 3);
    // The Output node keeps the first run's image and says it is out of date until it runs.
    wait_text(&mut app, CANVAS_KEY, "Out of date");
    assert_eq!(wait_image(&mut app), first);
    app.done();
}

/// ts: a crash mid-run shows Interrupted, and a fresh consent sends exactly one more request
#[test]
fn a_crash_mid_run_shows_interrupted_and_a_fresh_consent_sends_exactly_one_more_request() {
    let mut app = Studio::launch();
    app.open_router().hold();
    new_starter(&mut app, "A green lantern");
    review_run(&mut app);
    generate(&mut app);
    app.wait_until("the request", |a| a.open_router().image_requests().len() == 1);

    // The process dies with the paid request on the wire: no quit path runs.
    app.relaunch(|old| old.relaunch_after_crash(|_| {}));
    app.open_router().release();

    open_images(&mut app);
    open_starter_from_list(&mut app);
    wait_text(&mut app, RUN_PANEL, "Interrupted when Aiden quit");
    wait_text(&mut app, RUN_PANEL, "may have been billed");
    assert_eq!(app.sent(), 1);

    review_run(&mut app);
    generate(&mut app);
    wait_image(&mut app);
    assert_eq!(app.sent(), 2);
    app.done();
}

/// ts: the home shows each workflow's newest image, and All Images opens an image's workflow and comes back to it
#[test]
fn the_home_shows_each_workflows_newest_image_and_all_images_opens_an_images_workflow_and_comes_back_to_it() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A copper kettle");
    review_run(&mut app);
    generate(&mut app);
    wait_image(&mut app);

    open_images(&mut app);
    wait_text(&mut app, "images-workflows", "1 image");
    let cards = app.role("list", "Image workflows").expect("the workflows");
    let card = app.within(&cards.info.path, "listitem").into_iter().next().expect("one card");
    assert!(text_in(&app, card.key()).contains(STARTER));
    let pictures = inside(&app, card.key())
        .iter()
        .filter(|node| node.info.key.as_deref().is_some_and(|key| key.starts_with("images-card-picture-")))
        .count();
    assert_eq!(pictures, 1);
    app.wait_until("the card's picture to decode", |a| {
        let home = a.state().create_images.ui.home.as_ref();
        let urls = home
            .into_iter()
            .flat_map(|home| &home.gallery.items)
            .filter_map(|item| (!item.thumb_url.is_empty()).then_some(item.thumb_url.as_str()));
        let urls: Vec<_> = urls.collect();
        urls.len() == 1 && decoded(a, urls[0])
    });

    app.click_role("tab", "All Images");
    app.wait_until("Today", |a| a.role("heading", "Today").is_some());
    app.click_button("Image 1 of 1, Prompt to image: A copper kettle");
    app.wait_until("the viewer", |a| a.h.by_key("images-viewer").is_some());
    wait_text(&mut app, "images-viewer", "A copper kettle");
    click_inside(&mut app, "images-viewer", "Open Workflow");
    wait_editor(&mut app);

    app.click_button("Go back");
    app.wait_until("All Images to be selected again", |a| a.has_state("tab", "All Images", "selected"));
    assert_eq!(app.sent(), 1);
    app.done();
}

#[track_caller]
pub(super) fn ask_to_delete(app: &mut AppHarness) {
    open_images(app);
    app.click_button("More actions for Prompt to image");
    app.click_role("menuitem", "Delete…");
    app.wait_until("the delete question", |a| a.role("alertdialog", "Delete “Prompt to image”?").is_some());
}

/// ts: deleting a workflow names its image count and removes it after confirmation
#[test]
fn deleting_a_workflow_names_its_image_count_and_removes_it_after_confirmation() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A paper crane");
    review_run(&mut app);
    generate(&mut app);
    wait_image(&mut app);

    ask_to_delete(&mut app);
    wait_text(&mut app, "images-delete", "and 1 image.");
    click_inside(&mut app, "images-delete", "Delete");

    app.wait_until("the empty home", |a| a.has_text("No image workflows yet"));
    assert_eq!(app.sent(), 1);
    app.done();
}

/// ts: a delete while a run is in flight is refused and the workflow stays
#[test]
fn a_delete_while_a_run_is_in_flight_is_refused_and_the_workflow_stays() {
    let mut app = Studio::launch();
    app.open_router().hold();
    new_starter(&mut app, "A glass fish");
    review_run(&mut app);
    generate(&mut app);
    app.wait_until("the request", |a| a.open_router().image_requests().len() == 1);

    ask_to_delete(&mut app);
    click_inside(&mut app, "images-delete", "Delete");
    app.wait_until("the refusal", |a| {
        a.all("alert").iter().any(|alert| {
            let words = "Stop the run first, then delete this workflow.";
            alert.info.text.as_deref().is_some_and(|text| text.contains(words))
                || text_in(a, alert.key()).contains(words)
        })
    });
    app.wait_until("the workflow to stay", |a| inside_role(a, "images-workflows", "button", STARTER).is_some());
    app.open_router().release();
    // The held run finished in the background; reopening the workflow shows its image.
    open_starter_from_list(&mut app);
    wait_image(&mut app);
    app.done();
}

/// How many nodes and edges the canvas draws. A node's own controls are groups too, so only the
/// outermost group counts.
fn drawn(app: &AppHarness) -> (usize, usize) {
    let groups: Vec<_> = inside(app, CANVAS_KEY).into_iter().filter(|node| node.info.role == "group").collect();
    let keyed = |prefix: &str| {
        let found = groups.iter().filter(|node| node.info.key.as_deref().is_some_and(|key| key.starts_with(prefix)));
        let paths: Vec<_> = found.map(|node| format!("{}/", node.info.path)).collect();
        let outermost = |path: &&String| !paths.iter().any(|other| other != *path && path.starts_with(other.as_str()));
        paths.iter().filter(outermost).count()
    };
    (keyed("images-node-"), keyed("images-edge-"))
}

/// ts: deleting a node is one undo step that restores it with its connections
#[test]
fn deleting_a_node_is_one_undo_step_that_restores_it_with_its_connections() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A copper kettle");
    assert_eq!(drawn(&app), (3, 2));
    let node = node_key(&node_id(&app, |data| matches!(data, WorkflowNodeData::GenerateImage { .. })));
    let title = inside(&app, &node).into_iter().find(|n| n.info.text.as_deref() == Some("Generate Image"));
    app.h.click_node(&title.expect("the node's title"));
    app.pump();
    app.press("Backspace");
    app.wait_until("the node and its edges to go", |a| drawn(a) == (2, 0));
    app.click_button("Undo");
    app.wait_until("both back in one step", |a| drawn(a) == (3, 2));
    app.done();
}

/// ts: an edit that cannot be saved keeps the editor open until the user chooses
#[test]
fn an_edit_that_cannot_be_saved_keeps_the_editor_open_until_the_user_chooses() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A red bicycle");
    wait_saved(&mut app);
    save_elsewhere(&app, with_prompt("Saved elsewhere"));
    let prompt = prompt_field(&app);
    app.fill(&prompt, "My local edit");
    app.wait_until("the conflict", |a| a.has_text("Changed elsewhere"));

    // Leaving would lose the edit, so the editor asks; staying keeps it and quit stays guarded.
    open_images(&mut app);
    app.wait_until("the question", |a| a.role("alertdialog", LEAVE).is_some());
    click_inside(&mut app, "images-leave", "Cancel");
    app.wait_until("the question to close", |a| a.role("alertdialog", LEAVE).is_none());
    assert_eq!(prompt_value(&app).as_deref(), Some("My local edit"));
    assert!(app.state().create_images.unsaved());

    app.click_button("Keep My Version");
    wait_saved(&mut app);
    open_images(&mut app);
    app.wait_until("the home", |a| a.h.by_key("images-workflows").is_some());
    assert!(app.role("alertdialog", LEAVE).is_none());
    app.wait_until("nothing unsaved", |a| !a.state().create_images.unsaved());
    open_starter_from_list(&mut app);
    assert_eq!(prompt_value(&app).as_deref(), Some("My local edit"));
    app.done();
}

/// ts: reloading after a conflict asks before it discards the local edit
#[test]
fn reloading_after_a_conflict_asks_before_it_discards_the_local_edit() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A green bicycle");
    wait_saved(&mut app);
    save_elsewhere(&app, with_prompt("Saved elsewhere"));
    let prompt = prompt_field(&app);
    app.fill(&prompt, "My local edit");
    app.click_button("Discard and Reload…");
    app.wait_until("the question", |a| a.role("alertdialog", DISCARD).is_some());
    click_inside(&mut app, "images-reload", "Cancel");
    app.wait_until("the question to close", |a| a.role("alertdialog", DISCARD).is_none());
    assert_eq!(prompt_value(&app).as_deref(), Some("My local edit"));

    app.click_button("Discard and Reload…");
    app.wait_until("the question again", |a| a.role("alertdialog", DISCARD).is_some());
    click_inside(&mut app, "images-reload", "Discard and Reload");
    app.wait_until("the saved prompt", |a| {
        let loaded = a.state().create_images.ui.editor.as_ref().is_some_and(|editor| editor.doc().is_some());
        loaded && prompt_value(a).as_deref() == Some("Saved elsewhere")
    });
    assert!(!app.state().create_images.unsaved());
    app.done();
}

/// ts: quitting right after an edit saves it instead of stopping on the unsaved prompt
#[test]
fn quitting_right_after_an_edit_saves_it_instead_of_stopping_on_the_unsaved_prompt() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A quick quit");
    app.wait_until("Unsaved changes", |a| a.has_text("Unsaved changes"));
    app.relaunch(AppHarness::relaunch);
    open_images(&mut app);
    open_starter_from_list(&mut app);
    assert_eq!(prompt_value(&app).as_deref(), Some("A quick quit"));
    app.done();
}

const CLOSE_DIALOG: &str = "images-close-dialog";

/// What the window's close button gets: `true` once the window may go.
fn ask_to_close(app: &mut AppHarness) -> bool {
    let mut closes = false;
    app.h.update(|s, tx| closes = s.handle_close_request(tx) == rune::CloseResponse::Close);
    app.pump();
    closes
}

/// rust-only (`main/index.ts` `confirmImageRequestsBeforeQuit`): a close that quits asks about a
/// request on the wire; staying keeps it running.
#[test]
fn closing_with_a_request_on_the_wire_asks_first_and_staying_keeps_it() {
    let mut app = Studio::launch_with(Options::default().with_platform(aiden_core::Platform::Linux));
    app.open_router().hold();
    new_starter(&mut app, "A tin robot");
    wait_saved(&mut app);
    review_run(&mut app);
    generate(&mut app);
    app.wait_until("the request", |a| a.open_router().image_requests().len() == 1);

    assert!(!ask_to_close(&mut app));
    app.wait_until("the question", |a| a.role("alertdialog", "Image requests in progress").is_some());
    wait_text(&mut app, CLOSE_DIALOG, "1 image request in progress.");
    click_inside(&mut app, CLOSE_DIALOG, "Keep Aiden Open");
    app.wait_until("the question to close", |a| a.h.by_key(CLOSE_DIALOG).is_none());
    assert_eq!(app.open_router().aborted_requests(), 0);

    app.open_router().release();
    wait_image(&mut app);
    wait_text(&mut app, RUN_PANEL, "Finished");
    assert!(ask_to_close(&mut app), "nothing is left to ask about");
    app.done();
}

/// rust-only (main/index.ts:2110 `continueApplicationQuit` asks what every quit asks): Restart to
/// update does not drop a request that is still being paid for.
#[test]
fn restarting_to_update_asks_about_a_request_on_the_wire() {
    use aiden_desktop::app::{AppEvent, UiEvent};
    let mut app = Studio::launch();
    app.open_router().hold();
    new_starter(&mut app, "A paper boat");
    wait_saved(&mut app);
    review_run(&mut app);
    generate(&mut app);
    app.wait_until("the request", |a| a.open_router().image_requests().len() == 1);

    app.state().services.ui.send(UiEvent::App(AppEvent::UpdaterQuitForUpdate));
    app.wait_until("the question", |a| a.role("alertdialog", "Image requests in progress").is_some());
    assert!(!app.state().services.quit.is_committed());
    click_inside(&mut app, CLOSE_DIALOG, "Keep Aiden Open");
    app.wait_until("the question to close", |a| a.h.by_key(CLOSE_DIALOG).is_none());
    assert_eq!(app.open_router().aborted_requests(), 0);
    assert!(!aiden_desktop::updates_ui::update_quit_requested(app.state()));

    app.open_router().release();
    wait_image(&mut app);
    app.done();
}

/// rust-only (`main/index.ts` `confirmProtectedAction`): a close asks before it loses an edit that
/// cannot be saved.
#[test]
fn closing_with_an_edit_that_cannot_be_saved_asks_first() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A stone bridge");
    wait_saved(&mut app);
    save_elsewhere(&app, with_prompt("Saved elsewhere"));
    let prompt = prompt_field(&app);
    app.fill(&prompt, "My local edit");
    app.wait_until("the conflict", |a| a.has_text("Changed elsewhere"));

    assert!(!ask_to_close(&mut app));
    app.wait_until("the question", |a| a.h.by_key(CLOSE_DIALOG).is_some());
    app.click_key(&format!("{CLOSE_DIALOG}-cancel"));
    app.wait_until("the question to close", |a| a.h.by_key(CLOSE_DIALOG).is_none());
    assert_eq!(prompt_value(&app).as_deref(), Some("My local edit"));

    app.click_button("Keep My Version");
    wait_saved(&mut app);
    app.wait_until("nothing unsaved", |a| !a.state().create_images.unsaved());
    assert!(ask_to_close(&mut app));
    app.done();
}

fn asked_to_quit(app: &mut AppHarness) {
    app.state().services.ui.send(aiden_desktop::app::UiEvent::App(aiden_desktop::app::AppEvent::QuitRequested));
    app.pump();
}

/// rust-only (main's window takes its unsaved edits with it, `createMainWindow`): what the person
/// discarded with the window is not asked about again, where nobody could answer.
#[test]
fn an_edit_discarded_with_the_window_does_not_hold_up_a_later_quit() {
    let mut app = Studio::launch_with(Options::default().with_platform(aiden_core::Platform::MacOs));
    new_starter(&mut app, "A stone bridge");
    wait_saved(&mut app);
    save_elsewhere(&app, with_prompt("Saved elsewhere"));
    let prompt = prompt_field(&app);
    app.fill(&prompt, "My local edit");
    app.wait_until("the conflict", |a| a.has_text("Changed elsewhere"));
    assert!(!ask_to_close(&mut app));
    app.wait_until("the question", |a| a.h.by_key(CLOSE_DIALOG).is_some());
    app.click_key(&format!("{CLOSE_DIALOG}-confirm"));
    app.wait_until("the window to close", |a| a.state().shell_cores.window.destroyed);
    assert!(!app.state().services.quit.is_committed(), "Aiden goes on without its window");

    asked_to_quit(&mut app);
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
    assert!(app.state().shell_cores.window.destroyed, "nothing was asked");
}

/// rust-only (`main/index.ts` `confirmImageRequestsBeforeQuit`): with the window closed, the quit's
/// question opens it again.
#[test]
fn a_quit_with_no_window_opens_it_to_ask_about_a_request_on_the_wire() {
    let mut app = Studio::launch_with(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.open_router().hold();
    new_starter(&mut app, "A tin robot");
    wait_saved(&mut app);
    review_run(&mut app);
    generate(&mut app);
    app.wait_until("the request", |a| a.open_router().image_requests().len() == 1);
    assert!(ask_to_close(&mut app), "the request goes on without the window");
    assert!(app.state().shell_cores.window.destroyed);

    asked_to_quit(&mut app);
    app.wait_until("the question", |a| a.role("alertdialog", "Image requests in progress").is_some());
    assert!(!app.state().shell_cores.window.destroyed);
    assert!(!app.state().services.quit.is_committed());
    app.click_key(&format!("{CLOSE_DIALOG}-confirm"));
    app.wait_until("the quit", |a| a.state().services.quit.is_committed());
}

/// Asks for one run of the Starter from a chat and waits for the card. `prompt` names it.
fn ask_to_run(app: &mut AppHarness, workflow: &str, prompt: &str) -> aiden_fake_provider::ToolScenarioHandle {
    let arguments = json!({ "action": "run_workflow", "workflowId": workflow });
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![crate::self_tools::call("create_images_studio", arguments)],
            final_text: format!("Done with: {prompt}"),
        })
        .expect("enqueue the reply");
    app.send(prompt);
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    scenario
}

/// rust-only: a chat runs a workflow only as its card named it: one paid request for the approved
/// revision, and none for a workflow that changed while the card waited
#[test]
fn a_chat_runs_only_the_workflow_revision_the_person_approved() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A green teapot");
    wait_saved(&mut app);
    let ImageWorkflowReply::Workflows(list) = invoke_images(&app, ImageWorkflowRequest::List) else {
        panic!("not a list");
    };
    let workflow = list.workflows[0].id.clone();
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    app.pump();

    let first = "Studio: run the starter.";
    let scenario = ask_to_run(&mut app, &workflow, first);
    let card = format!("Run Create Images Studio workflow \"{workflow}\" (revision ");
    assert!(app.has_text_containing(&card), "the card names the workflow");
    assert!(app.has_text_containing("1 provider request(s)"), "and its requests");
    assert_eq!(app.sent(), 0);
    app.click_button("Allow once");
    app.wait_until("the reply", |a| a.has_text_containing(&format!("Done with: {first}")));
    let answer = format!("{:?}", scenario.state().results);
    assert!(answer.contains("started") && answer.contains("runId"), "{answer}");
    app.wait_until("the image request", |a| !a.open_router().image_requests().is_empty());
    assert_eq!(app.sent(), 1);

    let second = "Studio: run it again.";
    let scenario = ask_to_run(&mut app, &workflow, second);
    save_elsewhere(&app, with_prompt("A hundred teapots"));
    app.click_button("Allow once");
    app.wait_until("the second reply", |a| a.has_text_containing(&format!("Done with: {second}")));
    let answer = format!("{:?}", scenario.state().results);
    assert!(answer.contains("changed after approval"), "{answer}");
    assert_eq!(app.sent(), 1);
    app.done();
}

/// rust-only: a selected node is `list-selection` laid over `popover` (`canvas-node-chrome.tsx`), and
/// the overview is dimmed outside the view by `color-mix(in srgb, well 70%, transparent)`
#[test]
fn a_selected_node_and_the_overview_have_mains_colours() {
    let mut app = Studio::launch();
    new_starter(&mut app, "A copper kettle");
    app.click_button("Overview map");
    let node = node_key(&node_id(&app, |data| matches!(data, WorkflowNodeData::GenerateImage { .. })));
    let title = inside(&app, &node).into_iter().find(|n| n.info.text.as_deref() == Some("Generate Image"));
    app.h.click_node(&title.expect("the node's title"));
    app.pump();
    for mode in MODES {
        let Some(shot) = Shot::take(&mut app, mode, "images-selected-node") else { return };
        let popover = token(mode, "--surface-popover");
        let [x, y, w, _] = app.h.by_key(&node).expect("the node").info.rect;
        let selected = composite(popover, token(mode, "--surface-list-selection"));
        shot.expect(&format!("{mode:?}, a selected node"), (x + w / 2.0, y + 5.0), selected);
        let [x, y, w, _] = app.h.by_key("images-minimap").expect("the overview").info.rect;
        let dimmed = composite(popover, with_transparent(token(mode, "--surface-well"), 70.0));
        shot.expect(&format!("{mode:?}, the overview's edge"), (x + w / 2.0, y + 3.0), dimmed);
    }
    app.done();
}
