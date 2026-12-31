//! port-of: tests/e2e/design-live-feedback.spec.ts
//!
//! Save toasts, error frames and text edits. The workspace is a copy of the fixture app: its
//! shared footer (src/App.tsx) is on every route, `/probe?throw=render` throws from a known line,
//! `/probe?forge=errors` floods the canvas with forged messages, `/broken-500` answers 500 while
//! `broken-500.flag` exists, and `/crash-server` stops the dev server with a last line of output.
//! The pages run in the real browser engine.
//!
//! Deviations: screenshots are not taken, and the axe audits are `audit_names`.

use std::time::Duration;

use aiden_design_core::design_app::DesignAppPhase;
use aiden_e2e::{AppHarness, Node, RealWait, ScriptedCall, ToolScenario};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_design_mode::frame_helpers::app_frame_error_card::ERROR_CARD_MESSAGE_KEY;
use aiden_feature_design_mode::panels::element_chips::ELEMENT_CHIPS_LIST_KEY;
use serde_json::{Value, json};

use crate::design_live_components::{click_in, frame, http_get};
use crate::design_live_inspect::helpers::{
    answer, chips, click_at, enter, inspecting, inspector, launch_live, launch_live_with, middle, model_saw,
    place_at_half, press_in_page, run_for, toggle_inspect,
};
use crate::design_live_routes::helpers::{canvas_chord, clear_toasts, text_of, toast_with};
use crate::design_live_styles::helpers::{
    audit_names, canvas, chat_id, fixture, invoke, on_big_stack, page_eval, page_text, poll_until, saved_canvas,
    texts_in, wait_page_text,
};

const PAGE_ERROR: &str = "Error in this page";
const LOAD_ERROR: &str = "The page didn't load";
const STOPPED: &str = "The app's dev server stopped";

fn error_card(app: &AppHarness, title: &str, heading: &str) -> Option<Node> {
    let frame = frame(app, title)?;
    app.within(&frame.info.path, "group").into_iter().find(|g| g.name() == Some(heading))
}

fn card_says(app: &AppHarness, title: &str, heading: &str, text: &str) -> bool {
    error_card(app, title, heading).is_some_and(|card| text_of(app, &card).contains(text))
}

/// Aiden's `canvas_read` answer, as text.
fn canvas_read(app: &mut AppHarness, prompt: &str) -> String {
    answer(app, prompt, "canvas_read", json!({}))
}

/// What main keeps of the frame's error and answers to a report of one, for a failure's message.
fn report_state(app: &AppHarness, id: &str) -> String {
    let saved = saved_canvas(app).unwrap_or_default();
    let frame = saved["frames"].as_array().and_then(|all| all.iter().find(|f| f["id"] == id));
    let route = frame.map_or(Value::Null, |f| f["route"].clone());
    let kept = || {
        let mut errors = app.state().services.design.app_frame_errors.lock().unwrap_or_else(|e| e.into_inner());
        (errors.run_of("aiden-e2e-workspace", "."), errors.error_for("aiden-e2e-workspace", id, route.as_str()))
    };
    let before = kept();
    let error = json!({ "origin": "page", "message": "asked", "at": { "path": ".env", "line": 1 }, "more": 7 });
    let report = json!({ "frameId": id, "route": &route, "error": error });
    let answer = invoke(app, "designCanvas:appFrameError", vec![json!(chat_id(app)), report]);
    let shell = &app.state().design_pane.shell;
    let told = shell.app_nodes.get(id).map(|node| node.reported_error());
    let seen = shell.stores.feedback.borrow().frame_feedback(id).error;
    format!("before {before:?}, answer {answer}, after {:?}, told {told:?}, seen {seen:?}", kept())
}

/// Inspect on, then a click on the element opens its popover.
fn inspect_at(app: &mut AppHarness, id: &str, selector: &str) -> Node {
    if !inspecting(app) {
        toggle_inspect(app, true);
    }
    let at = middle(app, id, selector);
    click_at(app, at);
    poll_until(app, 10, &format!("the inspector on {selector}"), |a| inspector(a).is_some());
    inspector(app).expect("the inspector")
}

fn editable(app: &AppHarness, id: &str, selector: &str) -> bool {
    page_eval(app, id, &format!("document.querySelector('{selector}').isContentEditable")) == Some(Value::Bool(true))
}

/// The fixture's line that throws on Break (1-based).
fn throw_line() -> usize {
    let source = std::fs::read_to_string(fixture().join("src/Probe.tsx")).expect("the probe");
    source.lines().position(|line| line.contains("// probe-throw-line")).expect("the throwing line") + 1
}

/// The dots on frames that updated after a save.
fn dots(app: &AppHarness) -> usize {
    let elements = app.h.elements();
    elements.iter().filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-updated-dot"))).count()
}

/// Waits for a save's toast; a timeout says which toasts were shown instead.
#[track_caller]
fn wait_save_toast(app: &mut AppHarness, seconds: u64, text: &str) {
    let mut said = std::collections::BTreeSet::new();
    let mut watch = RealWait::start();
    while !toast_with(app, text) {
        let shown = app.state().design_pane.shell.toasts.titles();
        said.extend(shown);
        assert!(
            !watch.passed(Duration::from_secs(seconds)),
            "no toast says {text:?} after {seconds} s; {} dots; said: {said:?}",
            dots(app),
        );
        watch.round(app);
    }
}

/// Holds the window "unfocused" for the dots' clear, so they stay until let go.
fn hold_dots(app: &mut AppHarness, held: bool) {
    app.h.update(move |s, _| s.design_pane.set_window_focused(!held));
    app.pump();
}

/// How much of the frame's box is on screen.
fn in_view(app: &AppHarness, title: &str) -> f32 {
    let Some(node) = frame(app, title) else { return 0.0 };
    let ([_, _, w, h], [_, _, shown_w, shown_h]) = (node.info.rect, node.info.visible);
    (shown_w * shown_h) / (w * h)
}

fn edit_file(app: &AppHarness, path: &str, edit: impl Fn(&str) -> String) {
    let file = app.workspace_dir().join(path);
    let before = std::fs::read_to_string(&file).expect("read the file");
    let after = edit(&before);
    assert_ne!(before, after, "the edit applies");
    std::fs::write(file, after).expect("write the file");
}

fn app_phase(app: &AppHarness) -> Option<DesignAppPhase> {
    let snapshot = app.state().design_pane.shell.apps_snapshot();
    snapshot.apps.iter().find(|a| a.app_root == ".").map(|a| a.phase)
}

/// ts: saves say which frames updated: Aiden's edit names its file, the person's counts frames, Show fits them, and dots clear once seen; off with live apps off
#[test]
fn saves_say_which_frames_updated() {
    on_big_stack(save_toasts);
}

fn save_toasts() {
    let mut app = launch_live();
    let prompt = "Feedback test: put home and pricing on the canvas.";
    let ids = place_at_half(&mut app, &[("Home", "/"), ("Pricing", "/pricing")], prompt);
    for id in &ids {
        wait_page_text(&mut app, id, "#site-footer", "Made with the fixture", 30);
    }
    clear_toasts(&mut app);

    // A. Aiden edits the shared footer: its file name, both frames, and a dot on each. The toast
    // is on screen for a few seconds from the save, so it is watched for during the turn.
    hold_dots(&mut app, true);
    let edit = json!({
        "path": "src/App.tsx", "old_string": "Made with the fixture", "new_string": "Made with care",
    });
    let edit = aiden_json::parse(&edit.to_string()).expect("arguments");
    let prompt = "Feedback test: warm up the footer.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "edit_file".to_owned(),
                arguments: edit.as_object().cloned().expect("an object"),
            }],
            final_text: "Done.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.send(prompt);
    wait_save_toast(&mut app, 45, "App.tsx saved · 2 frames updated");
    app.click_button("Show");
    poll_until(&mut app, 60, "the turn to end", |a| scenario.state().completed && a.state().turns.live.is_empty());
    assert_eq!(scenario.state().error, None);
    wait_page_text(&mut app, &ids[0], "#site-footer", "Made with care", 15);
    assert_eq!(dots(&app), 2);
    for title in ["Home", "Pricing"] {
        assert!(in_view(&app, title) >= 0.5, "{title} is in view");
    }
    // Seen: once the window has focus, both dots go.
    hold_dots(&mut app, false);
    // Five seconds of the app's own time: a dot goes after a second in view.
    for _ in 0..5_000 / 16 {
        if dots(&app) == 0 {
            break;
        }
        run_for(&mut app, 1);
    }
    assert_eq!(dots(&app), 0);
    clear_toasts(&mut app);

    // B. The person's own save: both frames load the stylesheet, and the toast names no file.
    edit_file(&app, "src/pricing.css", |css| format!("{css}\n#site-footer {{ color: #3b6cf6; }}\n"));
    wait_save_toast(&mut app, 10, "Updated 2 frames");
    assert!(!toast_with(&app, ".css"));
    clear_toasts(&mut app);

    // J. With live apps off: a save shows no toast, and there's no Inspect (so no Edit text).
    let mut env = app.options().env_vars.clone();
    env.push(("AIDEN_DESIGN_LIVE".to_owned(), "0".to_owned()));
    let mut app = app.relaunch_with_env(env);
    app.resize((1440.0, 900.0));
    poll_until(&mut app, 20, "the design canvas", |a| canvas(a).is_some());
    poll_until(&mut app, 20, "Home's card", |a| {
        frame(a, "Home").is_some_and(|f| text_of(a, &f).contains("Live apps are off"))
    });
    assert!(app.button("Inspect").is_none());
    edit_file(&app, "src/pricing.css", |css| format!("{css}\n#site-footer {{ color: #1a1c1e; }}\n"));
    for _ in 0..30 {
        run_for(&mut app, 100);
        let said = ["frame updated", "frames updated", "Updated "].iter().any(|t| toast_with(&app, t));
        assert!(!said, "a save says nothing with live apps off");
    }
}

/// ts: a thrown error shows its card and source; Fix with Aiden, Edit text and Inspect hand Aiden all three kinds; the fix clears it
#[test]
fn a_thrown_error_shows_its_card_and_source_and_the_fix_clears_it() {
    on_big_stack(thrown_error);
}

fn thrown_error() {
    let source = format!("src/Probe.tsx:{}", throw_line());
    let mut app = launch_live();
    let prompt = "Feedback test: put home and the probe on the canvas.";
    let ids = place_at_half(&mut app, &[("Home", "/"), ("Probe", "/probe?throw=render")], prompt);
    let (home, probe) = (ids[0].clone(), ids[1].clone());
    poll_until(&mut app, 30, "Break", |a| page_text(a, &probe, "#break").is_some());
    poll_until(&mut app, 30, "the tagline", |a| page_text(a, &home, "#tagline").is_some());
    clear_toasts(&mut app);

    // C. Break throws while rendering: the card shows the message and the mapped line.
    enter(&mut app, "Probe", &probe);
    press_in_page(&mut app, &probe, "#break");
    poll_until(&mut app, 10, "the error card", |a| card_says(a, "Probe", PAGE_ERROR, "Probe render failed"));
    poll_until(&mut app, 10, "its source", |a| card_says(a, "Probe", PAGE_ERROR, &source));
    assert!(card_says(&app, "Probe", PAGE_ERROR, "Reported by the page."));
    // K. The card passes the audit.
    assert_eq!(audit_names(&app, "app-frame-error-card"), Vec::<String>::new());

    // canvas_read lists the error, with the data note. The canvas tells main of an error 250 ms after
    // it shows it (APP_FRAME_ERROR_REPORT_MS in main's app-node.tsx); a scripted turn can be faster.
    poll_until(&mut app, 10, "the canvas to report the error", |a| {
        a.state().design_pane.shell.app_nodes.get(&probe).is_some_and(|node| node.reported_error().is_some())
    });
    let read = canvas_read(&mut app, "Feedback test: read the canvas with the error.");
    for text in ["Probe render failed", &source, "aboutErrors"] {
        assert!(read.contains(text), "{text} in {read}");
    }

    // I. The minimap tints the erroring frame only.
    let tinted = |a: &AppHarness| {
        let map = a.role("img", "Canvas overview")?;
        let nodes = a.within(&map.info.path, "img");
        Some(nodes.iter().filter(|n| n.name().is_some_and(|n| n.contains("design-minimap-error"))).count())
    };
    canvas_chord(&mut app, "m");
    app.wait_until("the minimap", |a| tinted(a) == Some(1));
    app.press("m");
    app.wait_until("no minimap", |a| tinted(a).is_none());

    // Fix with Aiden adds an error chip.
    let card = error_card(&app, "Probe", PAGE_ERROR).expect("the card");
    click_in(&mut app, &card, "button", "Fix with Aiden");
    app.wait_until("the error chip", |a| chips(a).len() == 1);
    assert!(chips(&app)[0].starts_with("Error on "), "{:?}", chips(&app));

    // H. Edit text on the tagline: Enter commits, the chip names the route, and the page shows
    // its own words again.
    let dialog = inspect_at(&mut app, &home, "#tagline");
    click_in(&mut app, &dialog, "button", "Edit text");
    app.wait_until("the inspector closed", |a| inspector(a).is_none() && !inspecting(a));
    poll_until(&mut app, 10, "the tagline to take typing", |a| editable(a, &home, "#tagline"));
    app.press("mod+a");
    app.type_text("Ship sooner with the fixture");
    wait_page_text(&mut app, &home, "#tagline", "Ship sooner with the fixture", 10);
    app.press("Enter");
    poll_until(&mut app, 10, "the text chip", |a| chips(a).iter().filter(|c| c.contains("Text on /")).count() == 1);
    wait_page_text(&mut app, &home, "#tagline", "Ship faster with the fixture", 10);
    let marked = page_eval(&app, &home, "document.querySelector('#tagline').hasAttribute('contenteditable')");
    assert_eq!(marked, Some(Value::Bool(false)));

    // An element chip too: the row has all three kinds.
    let dialog = inspect_at(&mut app, &home, "#home-title");
    click_in(&mut app, &dialog, "button", "Ask Aiden");
    poll_until(&mut app, 10, "three chips", |a| chips(a).len() == 3);
    app.press("Escape");
    if inspecting(&app) {
        toggle_inspect(&mut app, false);
    }
    clear_toasts(&mut app);
    assert_eq!(audit_names(&app, ELEMENT_CHIPS_LIST_KEY), Vec::<String>::new());

    // Sending gives Aiden the error with its source and the text change.
    app.fill(COMPOSER_INPUT_KEY, "fix it");
    app.press("Enter");
    poll_until(&mut app, 30, "the elements at the model", |a| model_saw(a, "attached-design-elements"));
    for text in ["Probe render failed", &source, "Ship sooner with the fixture"] {
        assert!(model_saw(&app, text), "{text}");
    }
    app.wait_until("no chips", |a| chips(a).is_empty());
    poll_until(&mut app, 30, "the turn to end", |a| a.state().turns.live.is_empty());

    // D. The fix: after HMR the card clears, and canvas_read lists no error.
    edit_file(&app, "src/Probe.tsx", |code| {
        let throws = "throw new Error(\"Probe render failed\"); // probe-throw-line";
        code.replace(throws, "return <p id=\"fixed\">Fixed</p>;")
    });
    poll_until(&mut app, 15, "the card to clear", |a| error_card(a, "Probe", PAGE_ERROR).is_none());
    run_for(&mut app, 1_000);
    let fixed = canvas_read(&mut app, "Feedback test: read the canvas after the fix.");
    assert!(!fixed.contains("Probe render failed") && !fixed.contains("aboutErrors"), "{fixed}");

    // An HMR after the text edit still updates the tagline: React's nodes are the page's own again.
    edit_file(&app, "src/Home.tsx", |code| {
        code.replace("Ship faster with the fixture", "Ship calmer with the fixture")
    });
    wait_page_text(&mut app, &home, "#tagline", "Ship calmer with the fixture", 15);

    // A text edit on the counter (`Count {count}`) leaves it counting.
    let dialog = inspect_at(&mut app, &home, "#counter");
    click_in(&mut app, &dialog, "button", "Edit text");
    poll_until(&mut app, 10, "the counter to take typing", |a| editable(a, &home, "#counter"));
    app.press("mod+a");
    app.type_text("Total 0");
    app.press("Enter");
    poll_until(&mut app, 10, "the text chip", |a| chips(a).iter().filter(|c| c.contains("Text on /")).count() == 1);
    wait_page_text(&mut app, &home, "#counter", "Count 0", 10);
    enter(&mut app, "Home", &home);
    press_in_page(&mut app, &home, "#counter");
    wait_page_text(&mut app, &home, "#counter", "Count 1", 10);
}

/// ts: a crashed dev server shows its last output; the status chip's Fix with Aiden adds one server chip; Retry clears the cards
#[test]
fn a_crashed_dev_server_shows_its_last_output_and_retry_brings_it_back() {
    on_big_stack(crashed_server);
}

fn crashed_server() {
    let mut app = launch_live();
    let prompt = "Feedback test: put home and pricing on the canvas.";
    let ids = place_at_half(&mut app, &[("Home", "/"), ("Pricing", "/pricing")], prompt);
    poll_until(&mut app, 30, "Home's page", |a| page_text(a, &ids[0], "#home-title").is_some());
    clear_toasts(&mut app);

    // E. The server stops itself after two lines of output.
    let snapshot = app.state().design_pane.shell.apps_snapshot();
    let port = snapshot.apps.iter().find(|a| a.app_root == ".").and_then(|a| a.port).expect("the app's port");
    http_get(port, "/crash-server");
    poll_until(&mut app, 20, "the crash", |a| app_phase(a) == Some(DesignAppPhase::Crashed));
    poll_until(&mut app, 10, "both stopped cards", |a| {
        ["Home", "Pricing"].iter().all(|title| error_card(a, title, STOPPED).is_some())
    });
    poll_until(&mut app, 10, "the server's last output", |a| {
        error_card(a, "Home", STOPPED).is_some_and(|card| {
            a.within(&card.info.path, "region")
                .into_iter()
                .filter(|r| r.name() == Some("Last output"))
                .any(|r| texts_in(a, &r).iter().any(|t| t.contains("the fixture server stopped on purpose")))
        })
    });
    clear_toasts(&mut app);

    app.click_starting("button", "Live app:");
    app.click_role("menuitem", "Fix with Aiden");
    poll_until(&mut app, 10, "the server chip", |a| chips(a).len() == 1);
    assert!(chips(&app)[0].contains("App server stopped"), "{:?}", chips(&app));

    // Both frames fitted are too small to show the whole card: its buttons are cut off. Electron
    // keeps them in reach at that size (see the report), here Home is zoomed to first.
    let [x, y, ..] = frame(&app, "Home").expect("Home").info.rect;
    click_at(&mut app, (x + 20.0, y + 10.0));
    canvas_chord(&mut app, "shift+2");
    run_for(&mut app, 400);
    let card = error_card(&app, "Home", STOPPED).expect("Home's stopped card");
    click_in(&mut app, &card, "button", "Retry");
    poll_until(&mut app, 90, "the app to run again", |a| app_phase(a) == Some(DesignAppPhase::Running));
    poll_until(&mut app, 30, "the stopped cards to clear", |a| {
        ["Home", "Pricing"].iter().all(|title| error_card(a, title, STOPPED).is_none())
    });
    poll_until(&mut app, 30, "Home's page again", |a| page_text(a, &ids[0], "#home-title").is_some());
}

/// ts: a hostile page's flood shows one clean line, no source, no forged load card or chip, and the canvas keeps answering
#[test]
fn a_hostile_pages_flood_shows_one_clean_line_and_the_canvas_keeps_answering() {
    on_big_stack(hostile_flood);
}

fn hostile_flood() {
    let mut app = launch_live();
    let prompt = "Feedback test: put the forging probe on the canvas.";
    let id = place_at_half(&mut app, &[("Forge", "/probe?forge=errors")], prompt).remove(0);
    wait_page_text(&mut app, &id, "h1", "Probe", 30);

    // F. The short message, as one line of text with its bidi controls gone; the 1 MB one never shows.
    let message = |a: &AppHarness| {
        let card = error_card(a, "Forge", PAGE_ERROR)?.info.path;
        let elements = a.h.elements();
        let found = elements
            .into_iter()
            .find(|e| e.path.starts_with(&card) && e.key.as_deref() == Some(ERROR_CARD_MESSAGE_KEY));
        found?.text
    };
    poll_until(&mut app, 10, "the forged message", |a| {
        message(a).is_some_and(|m| m.split_once("Forged").is_some_and(|(_, rest)| rest.contains("failure")))
    });
    let text = message(&app).expect("the message");
    assert!(!text.contains('\n'), "{text:?}");
    assert!(!text.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')), "{text:?}");
    assert!(text.encode_utf16().count() <= 500);
    run_for(&mut app, 1_000);
    let card = error_card(&app, "Forge", PAGE_ERROR).expect("the card");
    let shown = text_of(&app, &card);
    assert!(!shown.contains(".env") && !shown.contains("EEEE"), "{shown}");
    // The forged load-failed and the unasked edit-end do nothing.
    assert!(error_card(&app, "Forge", LOAD_ERROR).is_none());
    assert_eq!(chips(&app), Vec::<String>::new());

    // Still answering: the canvas fits, and canvas_read gives the message under aboutErrors.
    app.click_button("Fit to screen");
    app.wait_until("Forge in view", |a| in_view(a, "Forge") > 0.0);
    let read = canvas_read(&mut app, "Feedback test: read the forged canvas.");
    assert!(read.contains("aboutErrors") && read.contains("failure"), "{read}\n{}", report_state(&app, &id));
    assert!(!read.contains(".env"), "{read}");
}

/// ts: a route that answers 500 shows the load card past its error page; Reload after the fix clears it
#[test]
fn a_route_that_answers_500_shows_the_load_card_until_a_reload_after_the_fix() {
    on_big_stack(broken_route);
}

fn broken_route() {
    let mut app = launch_live_with(|workspace| {
        std::fs::write(workspace.join("broken-500.flag"), "").expect("the flag");
    });
    let prompt = "Feedback test: put the broken route on the canvas.";
    let id = place_at_half(&mut app, &[("Broken", "/broken-500")], prompt).remove(0);

    // G. The card says what main saw, and the error document's own load doesn't clear it.
    let says = "The app answered 500 for /broken-500.";
    poll_until(&mut app, 30, "the load card", |a| card_says(a, "Broken", LOAD_ERROR, says));
    run_for(&mut app, 2_000);
    assert!(card_says(&app, "Broken", LOAD_ERROR, says));
    clear_toasts(&mut app);

    std::fs::remove_file(app.workspace_dir().join("broken-500.flag")).expect("the fix");
    let card = error_card(&app, "Broken", LOAD_ERROR).expect("the card");
    click_in(&mut app, &card, "button", "Reload");
    poll_until(&mut app, 15, "the card to clear", |a| error_card(a, "Broken", LOAD_ERROR).is_none());
    // Without the flag the SPA fallback serves the app, which draws home for an unknown path.
    poll_until(&mut app, 15, "the app's page", |a| page_text(a, &id, "#home-title").is_some());
}
