//! port-of: renderer/images/images-components.test.tsx

use std::collections::BTreeMap;

use aiden_create_images::run_types::{
    AttemptSnapshot, AttemptState, ImageMediaType, ImageRunConsentPlan, ImageRunConsentRequest, OutputRef, RunScope,
    RunSnapshot, RunState,
};
use aiden_create_images::schema::{ImageModelRef, WorkflowNodeData};
use aiden_feature_images::core::node_dimensions::{IMAGE_NODE_WIDTH, fit_node_to_media_aspect};
use aiden_feature_images::host::ImagesRoute;
use aiden_feature_images::state::canvas::node_key;
use aiden_feature_images::state::editor::RUN_KEY;
use aiden_feature_images::views::consent::CONSENT_KEY;
use aiden_feature_images::views::nodes::{model_key, prompt_key};
use pretty_assertions::assert_eq;

use crate::fake::{Fake, H, click, disabled, inside, mount, names, press, pump, text_in};
use crate::support::{asset, attempt, model_option, node, snapshot};

fn editor(fake: Fake) -> H {
    mount(fake, ImagesRoute::Workflow("wf".to_owned()))
}

fn request() -> ImageRunConsentRequest {
    ImageRunConsentRequest {
        node_id: "g".to_owned(),
        variant: 0,
        provider: "openrouter".to_owned(),
        provider_label: "OpenRouter".to_owned(),
        model: "m".to_owned(),
        model_label: "M".to_owned(),
        reference_count: 0,
        reference_bytes: 0,
        pending_reference_count: 0,
        pending_reference_steps: None,
    }
}

fn plan(scope: RunScope, requests: Vec<ImageRunConsentRequest>) -> ImageRunConsentPlan {
    ImageRunConsentPlan {
        consent_id: "c".repeat(32),
        workflow_id: "wf".to_owned(),
        workflow_revision: 2,
        scope,
        total_requests: requests.len(),
        requests,
        estimate: Default::default(),
        created_at: 0,
        expires_at: 300_000,
    }
}

/// What the consent dialog says for `plan`.
fn consent_text(plan: ImageRunConsentPlan) -> String {
    let mut fake = Fake::new();
    fake.plan = Some(plan);
    let mut h = editor(fake);
    click(&mut h, RUN_KEY);
    text_in(&h, CONSENT_KEY)
}

fn sent(state: AttemptState) -> AttemptSnapshot {
    AttemptSnapshot {
        provider: Some("openrouter".to_owned()),
        model: Some("m".to_owned()),
        submitted_at: Some(1),
        ..attempt("g", state)
    }
}

fn run(state: RunState, attempts: Vec<AttemptSnapshot>) -> RunSnapshot {
    RunSnapshot { attempts, ..snapshot("r", 1, state) }
}

fn image(seed: &str) -> OutputRef {
    OutputRef { asset_id: asset(seed), width: 8, height: 8, media_type: ImageMediaType::Png }
}

fn buttons(h: &H, key: &str) -> Vec<String> {
    names(&inside(h, key), "button")
}

/// ts: the consent summary names provider, model, references and the unavailable estimate
#[test]
fn the_consent_summary_names_provider_model_references_and_the_unavailable_estimate() {
    let text = consent_text(plan(
        RunScope::All,
        vec![ImageRunConsentRequest {
            model: "google/gemini-3.1-flash-image".to_owned(),
            model_label: "Google: Nano Banana 2 (Gemini 3.1 Flash Image)".to_owned(),
            reference_count: 2,
            reference_bytes: 1_572_864,
            ..request()
        }],
    ));
    assert!(text.contains("OpenRouter · Google: Nano Banana 2 (Gemini 3.1 Flash Image)"), "{text}");
    assert!(text.contains("2 reference images (1.5 MB)"), "{text}");
    assert!(text.contains("Estimate unavailable"), "{text}");
    assert!(text.contains("never retries a paid request"), "{text}");
}

/// ts: a consent for references from earlier steps states the per-request upper bound
#[test]
fn a_consent_for_references_from_earlier_steps_states_the_per_request_upper_bound() {
    let text = consent_text(plan(
        RunScope::All,
        vec![ImageRunConsentRequest { reference_count: 1, pending_reference_count: 1, ..request() }],
    ));
    assert!(text.contains("Up to 4 reference images per request, including images from earlier steps."), "{text}");
}

/// ts: the run panel offers Stop only while running and flags stopped requests as possibly billed
#[test]
fn the_run_panel_offers_stop_only_while_running_and_flags_stopped_requests_as_possibly_billed() {
    let mut live = Fake::new();
    live.run = Some(run(RunState::Running, vec![sent(AttemptState::Running)]));
    assert_eq!(buttons(&editor(live), "images-run-panel"), ["Stop"]);

    let mut stopped = Fake::new();
    stopped.doc.nodes[1].title = Some("Hero image".to_owned());
    let cancelled = AttemptSnapshot { may_have_been_billed: true, ..sent(AttemptState::Cancelled) };
    stopped.run = Some(run(RunState::Cancelled, vec![cancelled]));
    let stopped = editor(stopped);
    let text = text_in(&stopped, "images-run-panel");
    assert!(text.contains("Hero image"), "{text}");
    assert!(text.contains("may have been billed"), "{text}");
    // Owner decision 1: both retry choices are offered, in this order.
    assert_eq!(buttons(&stopped, "images-run-panel"), ["Retry from here", "Retry this node only"]);
}

/// ts: a retry consent says which nodes run, and nodes left behind are labelled Out of date
#[test]
fn a_retry_consent_says_which_nodes_run_and_nodes_left_behind_are_labelled_out_of_date() {
    let requests = |count: usize| {
        (0..count).map(|index| ImageRunConsentRequest { node_id: format!("g{index}"), ..request() }).collect()
    };
    let only = consent_text(plan(RunScope::NodeOnly { node_id: "g0".to_owned() }, requests(1)));
    let at = only.find("Only this node will run").expect("the scope");
    assert!(only[at..].contains("Out of date"), "{only}");
    let here = consent_text(plan(RunScope::FromNode { node_id: "g0".to_owned() }, requests(2)));
    assert!(here.contains("everything after it will run"), "{here}");
    assert!(!here.contains("Out of date"), "{here}");
    assert!(!consent_text(plan(RunScope::All, requests(1))).contains("will run"));

    let mut fake = Fake::new();
    fake.outputs = BTreeMap::from([("o".to_owned(), vec![image("a")])]);
    let fresh = editor(fake);
    assert!(!text_in(&fresh, &node_key("o")).contains("Out of date"));
    assert!(!text_in(&fresh, &node_key("g")).contains("Out of date"));
    let mut fake = Fake::new();
    fake.outputs = BTreeMap::from([("o".to_owned(), vec![image("a")])]);
    fake.stale = vec!["o".to_owned(), "g".to_owned()];
    let stale = editor(fake);
    assert!(text_in(&stale, &node_key("o")).contains("Out of date"));
    assert!(text_in(&stale, &node_key("g")).contains("Out of date"));
}

/// ts: the Output mini-gallery shows at most four granted images and a hint when empty
#[test]
fn the_output_mini_gallery_shows_at_most_four_granted_images_and_a_hint_when_empty() {
    let seeds = ["a", "b", "c", "d", "e"];
    let mut fake = Fake::new();
    fake.outputs = BTreeMap::from([("o".to_owned(), seeds.map(image).to_vec())]);
    fake.urls = seeds[..3].iter().map(|seed| (asset(seed), format!("aiden-asset://grant/{seed}"))).collect();
    let h = editor(fake);
    let gallery = inside(&h, &node_key("o"));
    assert_eq!(gallery.iter().filter(|node| node.info.role == "listitem").count(), 4);
    assert_eq!(names(&gallery, "img"), ["Generated image 1", "Generated image 2", "Generated image 3"]);
    assert!(text_in(&editor(Fake::new()), &node_key("o")).contains("Run the workflow to see images here"));
}

/// ts: the model picker points to Image Generation settings when no image model is configured
#[test]
fn the_model_picker_points_to_image_generation_settings_when_no_image_model_is_configured() {
    let h = editor(Fake::new());
    assert!(text_in(&h, &node_key("g")).contains("Add an image key in Settings → Web & Media → Image Generation."));
    assert!(h.by_key(&model_key("g")).is_none(), "there is nothing to pick");
    assert!(buttons(&h, &node_key("g")).contains(&"Open Image Generation".to_owned()));
}

fn with_model(option: aiden_create_images::port::ImageModelOption) -> H {
    let mut fake = Fake::new();
    let model = ImageModelRef { provider: option.provider.clone(), id: option.model.clone() };
    fake.doc.nodes[1].data = WorkflowNodeData::GenerateImage { model: Some(model), count: 1 };
    fake.models = vec![option];
    editor(fake)
}

/// ts: the model picker shows the selected model's maker mark
#[test]
fn the_model_picker_shows_the_selected_models_maker_mark() {
    let h = with_model(model_option("google/gemini-3.1-flash-image", "Nano Banana 2"));
    assert!(text_in(&h, &model_key("g")).contains("Nano Banana 2"));
    assert!(h.by_key(&format!("{}-logo-google", model_key("g"))).is_some());
}

/// ts: the model picker uses the model's explicit maker for its mark
#[test]
fn the_model_picker_uses_the_models_explicit_maker_for_its_mark() {
    // A Replicate-hosted id whose owner prefix would not infer this maker.
    let option = aiden_create_images::port::ImageModelOption {
        provider: "replicate".to_owned(),
        provider_label: "Replicate".to_owned(),
        maker: Some("black-forest-labs".to_owned()),
        ..model_option("someone/custom-finetune", "Custom finetune")
    };
    let h = with_model(option);
    assert!(h.by_key(&format!("{}-logo-black-forest-labs", model_key("g"))).is_some());
}

/// ts: a Generate node shows its run status and disables Run from Here during a run
#[test]
fn a_generate_node_shows_its_run_status_and_disables_run_from_here_during_a_run() {
    let mut fake = Fake::new();
    let interrupted = AttemptSnapshot { may_have_been_billed: true, ..sent(AttemptState::Interrupted) };
    fake.run = Some(run(RunState::Running, vec![interrupted]));
    let h = editor(fake);
    let text = text_in(&h, &node_key("g"));
    assert!(text.contains("Interrupted"), "{text}");
    assert!(text.contains("may have been billed"), "{text}");
    assert!(disabled(&h, &format!("{}-run", node_key("g"))));
    assert!(!disabled(&editor(Fake::new()), &format!("{}-run", node_key("g"))));
}

/// ts: retry choices are disabled while a run is being prepared, so a second click cannot open a second consent
#[test]
fn retry_choices_are_disabled_while_a_run_is_being_prepared_so_a_second_click_cannot_open_a_second_consent() {
    let mut fake = Fake::new();
    fake.run = Some(run(RunState::Failed, vec![sent(AttemptState::Failed)]));
    let mut h = editor(fake);
    let keys = ["images-attempt-g-0-retry-0", "images-attempt-g-0-retry-1"];
    assert!(keys.iter().all(|key| !disabled(&h, key)));
    h.update(|s, _| s.hold = true);
    click(&mut h, keys[0]);
    assert_eq!(buttons(&h, "images-run-panel"), ["Retry from here", "Retry this node only"]);
    assert!(keys.iter().all(|key| disabled(&h, key)));
    click(&mut h, keys[1]);
    assert_eq!(h.state().prepares, 1);
}

/// ts: a sized image node renders exactly the box React Flow lays out and attaches edges to
#[test]
fn a_sized_image_node_renders_exactly_the_box_the_canvas_lays_out_and_attaches_edges_to() {
    let dimensions = fit_node_to_media_aspect(None, 1920.0, 1080.0).expect("a size");
    let mut fake = Fake::new();
    let mut sized = node("i", WorkflowNodeData::ImageInput { asset_id: Some(asset("a")), label: None });
    sized.position.x = 70.0;
    sized.position.y = 300.0;
    sized.dimensions = Some(dimensions);
    fake.doc.nodes = vec![sized, node("p", crate::support::prompt(""))];
    let h = editor(fake);
    let [_, _, width, height] = h.by_key(&node_key("i")).expect("the image node").info.rect;
    assert_eq!((f64::from(width), f64::from(height)), (dimensions.width, dimensions.height));
    // An unsized node takes the shared width; the canvas measures its height.
    let [_, _, width, height] = h.by_key(&node_key("p")).expect("the prompt node").info.rect;
    assert_eq!(f64::from(width), IMAGE_NODE_WIDTH);
    let editor = h.state().ui.editor.as_ref().expect("the editor");
    assert_eq!(editor.canvas.flow.measured["p"].height, f64::from(height));
}

/// ts: ports are keyboard controls that announce which port they are
#[test]
fn ports_are_keyboard_controls_that_announce_which_port_they_are() {
    let mut h = editor(Fake::new());
    let ports: Vec<_> = inside(&h, &node_key("g"))
        .into_iter()
        .filter(|node| node.name().is_some_and(|name| name.ends_with(" input") || name.ends_with(" output")))
        .collect();
    assert!(ports.len() >= 2);
    for port in &ports {
        assert!(port.info.focusable);
        assert_eq!(port.info.role, "button");
    }
    // Enter on a port starts a connection, and Space on another completes it.
    h.focus("images-node-p-out-text");
    press(&mut h, "Enter");
    assert!(h.state().ui.editor.as_ref().is_some_and(|editor| editor.canvas.connecting.is_some()));
    h.focus("images-node-g-in-prompt");
    h.type_text(" ");
    pump(&mut h);
    let edges = &h.state().ui.editor.as_ref().and_then(|editor| editor.doc()).expect("the document").edges;
    assert_eq!(edges.iter().map(|e| (e.source.as_str(), e.target.as_str())).collect::<Vec<_>>(), [("p", "g")]);
    assert!(h.by_key(&prompt_key("p")).is_some());
}
