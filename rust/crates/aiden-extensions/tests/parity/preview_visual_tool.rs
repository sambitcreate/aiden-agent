//! port-of: main/services/preview-visual-tool.test.ts

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::Poll;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolUpdates};
use aiden_approvals::approval_mode::ApprovalMode;
use aiden_approvals::gate::GateAccess;
use aiden_approvals::tool_classes::brings_outside_content;
use aiden_approvals::workspace_tool_approval::{
    RunModeGrants, WorkspaceToolApproval, WorkspaceToolApprovalInput, workspace_tool_approval,
};
use aiden_extensions::generative_ui::{
    GENERATIVE_UI_TOOL_NAME, GenerativeUiExtensionOptions, GenerativeUiPreviewOptions, OnUiVisualFn,
    create_generative_ui_extension_runtime_with_preview,
};
use aiden_extensions::preview_visual::PreviewCaptureFn;
use aiden_genui_core::generative_ui::PREVIEW_VISUAL_TOOL_NAME;
use aiden_genui_core::snapshot_core::{CapturedPreviewImage, SnapshotVisual, VisualPreviewOutcome};
use aiden_genui_core::visual_routing::DesignCanvasState;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use base64::Engine as _;
use tokio::sync::oneshot;

const PNG: &[u8] = &[0x89, 0x50, 0x4E, 0x47];

fn captured_with(height: u32, errors: &[&str]) -> VisualPreviewOutcome {
    let errors = errors.iter().map(|&error| error.to_owned()).collect();
    VisualPreviewOutcome::Captured {
        image: CapturedPreviewImage { bytes: PNG.to_vec(), mime_type: "image/png", height: Some(height), errors },
    }
}

fn captured() -> VisualPreviewOutcome {
    captured_with(420, &[])
}

/// What the next capture answers.
enum Next {
    With(VisualPreviewOutcome),
    Later(oneshot::Receiver<VisualPreviewOutcome>),
}

/// How the host under test differs from one that shows and captures everything.
struct Setup {
    supports_images: bool,
    captures: bool,
    shows_html: bool,
    on_ui_visual: OnUiVisualFn,
}

impl Default for Setup {
    fn default() -> Self {
        Self { supports_images: true, captures: true, shows_html: true, on_ui_visual: Arc::new(|_, _| Ok(true)) }
    }
}

struct Host {
    tools: Vec<Arc<dyn AgentTool>>,
    captures: Arc<Mutex<Vec<SnapshotVisual>>>,
    next: Arc<Mutex<Next>>,
}

fn build(setup: Setup) -> Host {
    let captures: Arc<Mutex<Vec<SnapshotVisual>>> = Arc::default();
    let next = Arc::new(Mutex::new(Next::With(captured())));
    let capture: PreviewCaptureFn = {
        let (captures, next) = (Arc::clone(&captures), Arc::clone(&next));
        Arc::new(move |visual, _cancel| {
            captures.lock().unwrap().push(visual);
            let mut slot = next.lock().unwrap();
            if let Next::With(outcome) = &*slot {
                let outcome = outcome.clone();
                return Box::pin(async move { outcome });
            }
            let Next::Later(outcome) = std::mem::replace(&mut *slot, Next::With(captured())) else { unreachable!() };
            Box::pin(async move { outcome.await.unwrap() })
        })
    };
    let shows_html = setup.shows_html;
    let options = GenerativeUiExtensionOptions {
        workspace_root: None,
        artifact_namespace: "ns-1".to_owned(),
        existing_chat_html_bytes: 0,
        existing_chat_html_count: 0,
        existing_chat_ui_count: 0,
        on_request: false,
        prefer_artifact_this_turn: false,
        remote_audience: false,
        workspace_artifacts: false,
        design_canvas: DesignCanvasState::Off,
        images: false,
        on_artifact: Arc::new(move |_, _, _, _| Ok(shows_html)),
        on_ui_visual: Some(setup.on_ui_visual),
    };
    let preview = GenerativeUiPreviewOptions {
        capture: setup.captures.then_some(capture),
        supports_images: setup.supports_images,
    };
    let tools = create_generative_ui_extension_runtime_with_preview(options, preview).extension.tools();
    Host { tools, captures, next }
}

impl Host {
    async fn run(&self, tool: &str, args: Value) -> Result<AgentToolResult, String> {
        let tool = self.tools.iter().find(|candidate| candidate.name() == tool).expect("declared");
        let args: Object = args.as_object().unwrap().clone();
        tool.execute("call", args, CancelSignal::new(), ToolUpdates::new()).await.map_err(|error| error.0)
    }

    async fn draw(&self, title: &str) {
        self.run(GENERATIVE_UI_TOOL_NAME, json!({ "title": title, "html": format!("<p>{title}</p>") })).await.unwrap();
    }

    async fn draw_ui(&self, title: &str) {
        let markup = format!("<Visual><Text>{title}</Text></Visual>");
        self.run("render_ui", json!({ "title": title, "markup": markup })).await.unwrap();
    }

    async fn preview(&self, title: &str) -> Result<AgentToolResult, String> {
        self.run(PREVIEW_VISUAL_TOOL_NAME, json!({ "title": title })).await
    }

    fn respond(&self, outcome: VisualPreviewOutcome) {
        *self.next.lock().unwrap() = Next::With(outcome);
    }

    fn captured_titles(&self) -> Vec<String> {
        let captures = self.captures.lock().unwrap();
        captures
            .iter()
            .map(|visual| match visual {
                SnapshotVisual::Html { title, .. } | SnapshotVisual::Ui { title, .. } => title.clone(),
            })
            .collect()
    }
}

fn text(result: &AgentToolResult) -> String {
    let parts = result.content.iter().filter_map(|part| match part {
        Content::Text(text) => Some(text.text.as_str()),
        _ => None,
    });
    parts.collect::<Vec<_>>().join("\n")
}

fn images(result: &AgentToolResult) -> Vec<(String, String)> {
    let parts = result.content.iter().filter_map(|part| match part {
        Content::Image(image) => Some((image.data.clone(), image.mime_type.clone())),
        _ => None,
    });
    parts.collect()
}

#[track_caller]
fn assert_in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let at = rest.find(part).unwrap_or_else(|| panic!("no {part:?} where expected in {text}"));
        rest = &rest[at + part.len()..];
    }
}

/// ts: preview_visual returns the picture, height and page errors of an HTML visual drawn in this reply
#[tokio::test]
async fn preview_visual_returns_the_picture_height_and_page_errors_of_an_html_visual_drawn_in_this_reply() {
    let host = build(Setup::default());
    let drawing = json!({ "title": "Revenue", "html": "<p>Revenue</p>", "layout": "wide" });
    host.run(GENERATIVE_UI_TOOL_NAME, drawing).await.unwrap();
    host.respond(captured_with(512, &["Uncaught TypeError: x is undefined"]));
    let result = host.preview("Revenue").await.unwrap();

    {
        let captures = host.captures.lock().unwrap();
        let [SnapshotVisual::Html { visual_id, title, layout }] = captures.as_slice() else { panic!("{captures:?}") };
        assert_eq!((title.as_str(), layout.as_deref()), ("Revenue", Some("wide")));
        // The capture reads the staged HTML by the same media id the chat placed.
        assert!(visual_id.len() == 64 && visual_id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    }
    assert_in_order(&text(&result), &["\"Revenue\"", "wide layout", "1024px wide", "512px tall"]);
    assert!(text(&result).contains("Uncaught TypeError: x is undefined"));
    let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
    assert_eq!(images(&result), [(encoded, "image/png".to_owned())]);
}

/// ts: preview_visual draws a native visual from the tree render_ui presented
#[tokio::test]
async fn preview_visual_draws_a_native_visual_from_the_tree_render_ui_presented() {
    let host = build(Setup::default());
    host.draw_ui("Board").await;
    let result = host.preview("Board").await.unwrap();
    let captures = host.captures.lock().unwrap();
    let [SnapshotVisual::Ui { visual, .. }] = captures.as_slice() else { panic!("{captures:?}") };
    assert_eq!(visual.title, "Board");
    assert_in_order(&text(&result), &["render_ui, column layout", "720px wide", "420px tall"]);
    assert!(!text(&result).contains("logged no errors"), "native visuals report in render_ui");
    assert_eq!(images(&result).len(), 1);
}

/// ts: a model without image input gets the measurements only
#[tokio::test]
async fn a_model_without_image_input_gets_the_measurements_only() {
    let host = build(Setup { supports_images: false, ..Setup::default() });
    host.draw("Chart").await;
    let result = host.preview("Chart").await.unwrap();
    assert_eq!(images(&result), []);
    assert!(text(&result).contains("420px tall"));
    assert!(text(&result).contains("cannot view images"));
}

/// ts: a visual at the height limit, or at the least height, is called out
#[tokio::test]
async fn a_visual_at_the_height_limit_or_at_the_least_height_is_called_out() {
    let host = build(Setup::default());
    host.draw("Tall").await;
    host.respond(captured_with(1600, &[]));
    assert!(text(&host.preview("Tall").await.unwrap()).contains("1600px limit"));
    host.draw("Empty").await;
    host.respond(captured_with(64, &[]));
    assert!(text(&host.preview("Empty").await.unwrap()).contains("not empty or collapsed"));
}

/// ts: an unknown title names the visuals this reply drew
#[tokio::test]
async fn an_unknown_title_names_the_visuals_this_reply_drew() {
    let host = build(Setup::default());
    let nothing = host.preview("Nope").await.unwrap_err();
    assert_in_order(&nothing, &["No visual titled \"Nope\"", "None has been drawn yet"]);
    host.draw("Plan").await;
    host.draw_ui("Steps").await;
    let drawn = host.preview("Nope").await.unwrap_err();
    assert!(drawn.contains(r#"Drawn so far: "Plan", "Steps"."#), "{drawn}");
    assert!(host.captured_titles().is_empty());
}

/// ts: a visual whose draw the host did not show cannot be previewed
#[tokio::test]
async fn a_visual_whose_draw_the_host_did_not_show_cannot_be_previewed() {
    let host = build(Setup { shows_html: false, ..Setup::default() });
    host.draw("Hidden").await;
    assert!(host.preview("Hidden").await.unwrap_err().contains("No visual titled \"Hidden\""));
}

/// ts: each version is previewed once; a redraw under the same title allows another look
#[tokio::test]
async fn each_version_is_previewed_once_a_redraw_under_the_same_title_allows_another_look() {
    let host = build(Setup::default());
    host.draw("Plan").await;
    host.preview("Plan").await.unwrap();
    let again = host.preview("Plan").await.unwrap();
    assert!(text(&again).contains("already previewed this version"));
    assert_eq!(images(&again), []);
    assert_eq!(host.captured_titles().len(), 1);

    host.draw("Plan").await;
    host.preview("Plan").await.unwrap();
    assert_eq!(host.captured_titles().len(), 2);
}

/// ts: a preview waits for a draw still running in the same step
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_waits_for_a_draw_still_running_in_the_same_step() {
    let (started, mut drawing_started) = tokio::sync::mpsc::unbounded_channel();
    let (show, shown) = mpsc::channel::<()>();
    let shown = Mutex::new(shown);
    let on_ui_visual: OnUiVisualFn = Arc::new(move |_, _| {
        started.send(()).unwrap();
        shown.lock().unwrap().recv().unwrap();
        Ok(true)
    });
    let host = Arc::new(build(Setup { on_ui_visual, ..Setup::default() }));
    let drawing = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.draw_ui("Late").await }
    });
    drawing_started.recv().await.unwrap();
    let mut previewing = pin!(host.preview("Late"));
    for _ in 0..3 {
        let waits = poll_fn(|context| Poll::Ready(previewing.as_mut().poll(context).is_pending())).await;
        assert!(waits, "the draw has not landed yet");
    }
    show.send(()).unwrap();
    drawing.await.unwrap();
    let result = previewing.await.unwrap();
    assert_eq!(host.captured_titles(), ["Late"]);
    assert_eq!(images(&result).len(), 1);
}

/// ts: a preview listed before the draw it checks, in one parallel step, still sees it
#[tokio::test]
async fn a_preview_listed_before_the_draw_it_checks_in_one_parallel_step_still_sees_it() {
    let host = build(Setup::default());
    let (result, ()) = tokio::join!(biased; host.preview("First"), host.draw("First"));
    assert_eq!(host.captured_titles(), ["First"]);
    assert_eq!(images(&result.unwrap()).len(), 1);
}

/// ts: failed previews answer in text, and a version that fails twice is not tried again
#[tokio::test]
async fn failed_previews_answer_in_text_and_a_version_that_fails_twice_is_not_tried_again() {
    let host = build(Setup::default());
    let preview = async || text(&host.preview("Spinner").await.unwrap());
    host.draw("Spinner").await;
    host.respond(VisualPreviewOutcome::Timeout { timeout_ms: 8000, queued: false });
    assert_in_order(&preview().await, &["could not capture \"Spinner\" within 8 s"]);
    host.respond(VisualPreviewOutcome::Failed { message: "The visual drew nothing to capture.".to_owned() });
    assert_in_order(&preview().await, &["drew nothing to capture", "will not be previewed again"]);
    host.respond(captured());
    assert_in_order(&preview().await, &["already tried", "2 times"]);
    assert_eq!(host.captured_titles().len(), 2, "a third try draws nothing");

    // A redraw is a new version with its own tries.
    host.draw("Spinner").await;
    host.respond(VisualPreviewOutcome::Timeout { timeout_ms: 14000, queued: true });
    assert_in_order(&preview().await, &["stayed busy for 14 s"]);
    host.respond(VisualPreviewOutcome::Unavailable);
    assert_in_order(&preview().await, &["cannot draw previews right now"]);

    host.draw("Spinner").await;
    host.respond(VisualPreviewOutcome::Cancelled);
    assert!(host.preview("Spinner").await.unwrap_err().contains("cancelled"));
    // A cancelled call is not a try.
    host.respond(captured());
    assert_eq!(images(&host.preview("Spinner").await.unwrap()).len(), 1);
}

/// ts: without a capture window the tool is still declared and says so
///
/// TS also asks the process-wide queue before anything installed it; here the capture callback is
/// the host's own, so there is no such state.
#[tokio::test]
async fn without_a_capture_window_the_tool_is_still_declared_and_says_so() {
    let host = build(Setup { captures: false, ..Setup::default() });
    host.draw("Map").await;
    assert!(text(&host.preview("Map").await.unwrap()).contains("cannot draw previews"));
}

/// ts: preview_visual is read-only: it runs without a card and brings no outside content
#[test]
fn preview_visual_is_read_only_it_runs_without_a_card_and_brings_no_outside_content() {
    for mode in [ApprovalMode::Ask, ApprovalMode::Auto, ApprovalMode::Never] {
        let args = json!({ "title": "Plan" });
        let mut input = WorkspaceToolApprovalInput::new(PREVIEW_VISUAL_TOOL_NAME, args, GateAccess::Ask);
        input.workspace_id = Some("w1".to_owned());
        input.approval = Some(RunModeGrants { mode, mac_grants: Default::default() });
        input.judge_available = true;
        let decision = workspace_tool_approval(&input).decision;
        assert!(matches!(decision, WorkspaceToolApproval::Allow { .. }), "{mode:?}: {decision:?}");
    }
    assert!(!brings_outside_content(PREVIEW_VISUAL_TOOL_NAME));
}

/// ts: parallel preview_visual calls for the same version capture once and do not race
#[tokio::test]
async fn parallel_preview_visual_calls_for_the_same_version_capture_once_and_do_not_race() {
    let host = build(Setup::default());
    host.draw("Parallel Chart").await;
    let (gate, outcome) = oneshot::channel();
    *host.next.lock().unwrap() = Next::Later(outcome);

    let mut first = pin!(host.preview("Parallel Chart"));
    while host.captured_titles().is_empty() {
        assert!(poll_fn(|context| Poll::Ready(first.as_mut().poll(context).is_pending())).await);
    }
    let second = host.preview("Parallel Chart").await.unwrap();
    assert_eq!(host.captured_titles().len(), 1);
    assert!(text(&second).contains("already running"));

    gate.send(captured()).unwrap();
    assert_eq!(images(&first.await.unwrap()).len(), 1);
}
