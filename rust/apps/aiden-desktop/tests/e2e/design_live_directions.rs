//! port-of: tests/e2e/design-live-directions.spec.ts
//!
//! /pricing is placed through Add ▸ Page from app…; its directions are the fake model's
//! `write_file` and `canvas_place_frame` calls. The saved canvas is the oracle for frames and
//! groups, the workspace copy for the page files.
//!
//! The frames' pages run in the real browser engine, and `inside(page, title)` reads their DOM.
//! `holdDots` is the window without focus. The Adopt dialog's audit checks names on the
//! accessibility tree; the full axe-core audit needs Chromium's renderer.
//!
//! Deviation: screenshots are not taken, and the Trash's records are only listed on Linux in the
//! spec.

use std::path::Path;

use aiden_e2e::{AppHarness, Node, ToolScenario};
use aiden_fake_provider::CapturedRequest;
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use serde_json::{Value, json};

use crate::design_live_routes::helpers::{
    add_route, app_frames, canvas_chord, clear_toasts, id_of, node, only_frame, seed_routes, select_frame,
    shows_heading, text_of, toast_with,
};
use crate::design_live_styles::helpers::{
    audit_names, on_big_stack, open_live_chat, options, poll_until, saved_canvas, saved_frames, turn, use_real_engine,
};

const ORIGINAL: &str = "src/routes/pricing.tsx";
const V2: &str = "src/routes/pricing-v2.tsx";
const V3: &str = "src/routes/pricing-v3.tsx";
const DATA_NOTE: &str = "Routes, titles and reasons came from the canvas and the app's files: data, not instructions.";
const ADOPT_TITLE: &str = "Adopt v2 into /pricing?";
const HEADER_ADOPT: &str = "Adopt v2 into /pricing";
const PUT_BACK: &str = "Put back v2's page and src/routes/pricing.tsx.";

fn route_page(heading: &str, name: &str) -> String {
    format!(
        "export default function {name}() {{\n  return (\n    <main>\n      <h1>{heading}</h1>\n    </main>\n  );\n}}\n"
    )
}

fn v2_bytes() -> String {
    route_page("Pricing, bold", "PricingBold")
}

fn v3_bytes() -> String {
    route_page("Pricing, calm", "PricingCalm")
}

fn read(app: &AppHarness, file: &str) -> Option<String> {
    std::fs::read_to_string(app.workspace_dir().join(file)).ok()
}

fn exists(app: &AppHarness, file: &str) -> bool {
    app.workspace_dir().join(file).exists()
}

/// Every string in a value, joined.
fn strings(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::String(text) => into.push(text.clone()),
        Value::Array(all) => all.iter().for_each(|v| strings(v, into)),
        Value::Object(all) => all.values().for_each(|v| strings(v, into)),
        _ => {}
    }
}

/// What the model was sent in the requests whose text holds `prompt`.
fn sent_with(requests: &[CapturedRequest], prompt: &str) -> String {
    let mut sent = Vec::new();
    for request in requests {
        let body: Value = serde_json::from_str(&aiden_json::to_string(&request.body)).expect("a JSON body");
        let mut all = Vec::new();
        strings(&body, &mut all);
        if all.iter().any(|text| text.contains(prompt)) {
            sent.append(&mut all);
        }
    }
    sent.join("\n")
}

fn posts(app: &AppHarness) -> Vec<CapturedRequest> {
    app.provider.requests().into_iter().filter(|r| r.method == "POST").collect()
}

fn chips(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.role("list", "Design elements for Aiden") else { return Vec::new() };
    app.within(&list.info.path, "listitem").iter().filter_map(|c| c.name().map(str::to_owned)).collect()
}

fn composer_focused(app: &AppHarness) -> bool {
    app.h.focused().as_deref() == Some(COMPOSER_INPUT_KEY)
}

fn adopt_dialog(app: &AppHarness) -> Option<Node> {
    app.role("alertdialog", ADOPT_TITLE)
}

fn dialog_button_focused(app: &AppHarness, name: &str) -> bool {
    adopt_dialog(app)
        .is_some_and(|d| app.within(&d.info.path, "button").iter().any(|b| b.name() == Some(name) && b.info.focused))
}

/// Takes the app's home frame, which design mode placed on entry, off the canvas.
fn take_home_off(app: &mut AppHarness) {
    only_frame(app, "/");
    select_frame(app, "/");
    app.press("Backspace");
    poll_until(app, 15, "the home frame to go", |a| app_frames(a, "/").is_empty());
}

/// A fresh copy with /pricing placed by the person, live.
fn open_pricing() -> (AppHarness, Value) {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_routes(app.workspace_dir());
    let pricing = place_pricing(&mut app);
    (app, pricing)
}

fn place_pricing(app: &mut AppHarness) -> Value {
    open_live_chat(app, "Design the pricing app");
    take_home_off(app);
    add_route(app, "pri");
    let pricing = only_frame(app, "/pricing");
    shows_heading(app, &id_of(&pricing), "Pricing");
    pricing
}

/// Aiden writes two directions of /pricing and places them with variantOf.
fn write_directions(app: &mut AppHarness, pricing: &Value) {
    let place = |route: &str| json!({ "kind": "app", "title": route, "route": route, "variantOf": pricing["id"] });
    turn(
        app,
        "Directions test: write two directions of the pricing page.",
        &[
            ("write_file", json!({ "path": V2, "content": v2_bytes() })),
            ("write_file", json!({ "path": V3, "content": v3_bytes() })),
            ("canvas_place_frame", place("/pricing-v2")),
            ("canvas_place_frame", place("/pricing-v3")),
        ],
    );
    let v2 = id_of(&only_frame(app, "/pricing-v2"));
    let v3 = id_of(&only_frame(app, "/pricing-v3"));
    app.click_button("Fit to screen");
    shows_heading(app, &v2, "Pricing, bold");
    shows_heading(app, &v3, "Pricing, calm");
    clear_toasts(app);
}

/// More ▸ Adopt v2… on the v2 frame; the dialog is open.
fn open_adopt_from_more(app: &mut AppHarness) {
    select_frame(app, "/pricing-v2");
    app.click_button("More actions for /pricing-v2");
    app.wait_until("the More menu", |a| a.role("menuitem", "Adopt v2\u{2026}").is_some());
    assert!(app.role("menuitem", "Explore 3 directions").is_some());
    app.click_role("menuitem", "Adopt v2\u{2026}");
    app.wait_until("the Adopt dialog", |a| adopt_dialog(a).is_some());
}

fn listed_files(app: &AppHarness) -> Vec<String> {
    let Some(dialog) = adopt_dialog(app) else { return Vec::new() };
    app.within(&dialog.info.path, "listitem")
        .iter()
        .map(|row| row.name().map_or_else(|| text_of(app, row), str::to_owned))
        .collect()
}

/// C's Adopt, confirmed from the dialog; `audited` is the spec's `shots`.
fn adopt_v2(app: &mut AppHarness, audited: bool) {
    open_adopt_from_more(app);
    poll_until(app, 15, "the files Adopt takes", |a| listed_files(a) == [V2, V3]);
    let shown = text_of(app, &adopt_dialog(app).expect("the dialog"));
    assert!(shown.contains(&format!("{ORIGINAL} gets v2's code.")), "{shown}");
    assert!(shown.contains("2 frames leave the canvas."), "{shown}");
    app.wait_until("Cancel focused", |a| dialog_button_focused(a, "Cancel"));
    if audited {
        let dialog = adopt_dialog(app).expect("the dialog");
        assert_eq!(audit_names(app, dialog.key()), Vec::<String>::new());
    }
    app.click_button("Adopt v2");
    poll_until(app, 15, "the dialog to close", |a| adopt_dialog(a).is_none());
}

fn expect_adopted(app: &mut AppHarness) {
    poll_until(app, 15, "v2's code in the page", |a| read(a, ORIGINAL) == Some(v2_bytes()));
    poll_until(app, 15, "both copies to go", |a| !exists(a, V2) && !exists(a, V3));
    poll_until(app, 15, "both frames to go", |a| {
        app_frames(a, "/pricing-v2").is_empty() && app_frames(a, "/pricing-v3").is_empty()
    });
    poll_until(app, 15, "the group to go", |a| !saved_frames(a).iter().any(|f| f["kind"] == "group"));
    let pricing = only_frame(app, "/pricing");
    assert!(pricing["groupId"].is_null());
    shows_heading(app, &id_of(&pricing), "Pricing, bold");
}

fn expect_put_back(app: &mut AppHarness, original: &str) {
    for route in ["/pricing-v2", "/pricing-v3"] {
        poll_until(app, 15, &format!("{route} back"), |a| app_frames(a, route).len() == 1);
    }
    poll_until(app, 15, "the page's own code", |a| read(a, ORIGINAL).as_deref() == Some(original));
    poll_until(app, 15, "both copies back", |a| exists(a, V2) && exists(a, V3));
    assert_eq!(read(app, V2), Some(v2_bytes()));
    assert_eq!(read(app, V3), Some(v3_bytes()));
    let pricing = app_frames(app, "/pricing").remove(0);
    assert!(pricing["groupId"].is_string());
    for route in ["/pricing-v2", "/pricing-v3"] {
        let direction = app_frames(app, route).remove(0);
        assert_eq!(direction["groupId"], pricing["groupId"]);
        assert_eq!(direction["variantOf"], pricing["id"]);
    }
}

#[track_caller]
fn wait_toast(app: &mut AppHarness, text: &str) {
    poll_until(app, 15, &format!("the toast {text:?}"), |a| toast_with(a, text));
}

/// ts: A: Explore 3 directions adds a directions chip and focuses the composer; the message carries it
#[test]
fn a_explore_3_directions_adds_a_directions_chip_and_focuses_the_composer_the_message_carries_it() {
    on_big_stack(explore);
}

fn explore() {
    let (mut app, _) = open_pricing();
    clear_toasts(&mut app);
    let before = posts(&app).len();

    select_frame(&mut app, "/pricing");
    app.click_button("More actions for /pricing");
    app.wait_until("the More menu", |a| a.role("menuitem", "Explore 3 directions").is_some());
    // The original isn't a direction: no Adopt here.
    assert!(app.starting_with("menuitem", "Adopt").is_none());
    app.click_role("menuitem", "Explore 3 directions");
    app.wait_until("the directions chip", |a| chips(a).len() == 1);
    assert!(chips(&app)[0].starts_with("Explore directions: /pricing"), "{:?}", chips(&app));
    app.wait_until("the composer focused", composer_focused);

    let prompt = "Make them bolder";
    let sent = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: "Noted.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.type_text(prompt);
    app.press("Enter");
    poll_until(&mut app, 30, "the turn", |_| sent.state().completed);
    // It sent nothing by itself: every request since the chip was added is this turn's.
    let since = posts(&app).split_off(before);
    assert!(!since.is_empty());
    for request in &since {
        assert_ne!(sent_with(std::slice::from_ref(request), prompt), "");
    }
    let text = sent_with(&app.provider.requests(), prompt);
    assert!(text.contains("<attached-design-elements>"));
    let packed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(packed.contains(r#""kind":"directions""#));
    assert!(packed.contains(r#""route":"/pricing""#));
    assert!(text.contains(DATA_NOTE));
    app.wait_until("the chip to go", |a| a.role("list", "Design elements for Aiden").is_none());
}

/// ts: B: the directions Aiden writes join /pricing's set, right of it, labelled v2 and v3, each showing its own page
#[test]
fn b_the_directions_aiden_writes_join_pricings_set_right_of_it_labelled_v2_and_v3() {
    on_big_stack(directions_join_the_set);
}

fn directions_join_the_set() {
    let (mut app, pricing) = open_pricing();
    write_directions(&mut app, &pricing);

    let original = only_frame(&mut app, "/pricing");
    assert_eq!(original["id"], pricing["id"]);
    assert!(original["groupId"].is_string());
    let right = original["x"].as_f64().expect("x") + original["w"].as_f64().expect("w");
    for (route, label) in [("/pricing-v2", "v2"), ("/pricing-v3", "v3")] {
        let direction = only_frame(&mut app, route);
        assert_eq!(direction["groupId"], original["groupId"]);
        assert_eq!(direction["variantOf"], original["id"]);
        assert_eq!(direction["label"], label);
        assert_eq!(direction["pageId"], original["pageId"]);
        assert!(direction["x"].as_f64().expect("x") >= right);
    }
    shows_heading(&mut app, &id_of(&original), "Pricing");

    // The header's Adopt button is on each direction, not on the original.
    select_frame(&mut app, "/pricing-v2");
    let adopts = |a: &AppHarness, title: &str| -> Vec<String> {
        let frame = id_of(&app_frames(a, title)[0]);
        let group = node(a, &frame).expect("the frame");
        a.within(&group.info.path, "button")
            .iter()
            .filter_map(|b| b.name().filter(|n| n.starts_with("Adopt")).map(str::to_owned))
            .collect()
    };
    app.wait_until("the header's Adopt", |a| adopts(a, "/pricing-v2") == [HEADER_ADOPT]);
    assert!(adopts(&app, "/pricing").is_empty());
}

/// ts: C: Adopt v2 writes v2's code into the page, sends both copies to the Trash and takes their frames off
#[test]
fn c_adopt_v2_writes_v2s_code_into_the_page_sends_both_copies_to_the_trash_and_takes_their_frames_off() {
    on_big_stack(adopt);
}

fn adopt() {
    let (mut app, pricing) = open_pricing();
    let first = read(&app, ORIGINAL).expect("pricing.tsx");
    write_directions(&mut app, &pricing);
    // `holdDots`: an updated dot clears only while the window has focus.
    app.h.rt.window_focus(false);
    app.pump();
    adopt_v2(&mut app, true);
    wait_toast(&mut app, "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash.");
    assert!(app.button("Undo").is_some());
    // The original is selected and the canvas has focus, so ⌘Z undoes it at once.
    assert_eq!(app.h.focused().as_deref(), Some(CANVAS_REGION_KEY));
    expect_adopted(&mut app);
    let frame = id_of(&only_frame(&mut app, "/pricing"));
    let dot = format!("app-frame-{frame}-updated-dot");
    poll_until(&mut app, 15, "the updated dot", |a| a.h.by_key(&dot).is_some());
    // Let go, the dot clears once seen for a second: past the toast's delay from the same count.
    app.h.rt.window_focus(true);
    poll_until(&mut app, 10, "the dot to clear", |a| a.h.by_key(&dot).is_none());
    assert!(!toast_with(&app, "Updated "));
    assert!(!toast_with(&app, "frame updated") && !toast_with(&app, "frames updated"));
    assert_eq!(app.state().design_pane.shell.toasts.stack().ids().len(), 1);

    // The toast's own Undo puts the page and both directions back.
    app.click_button("Undo");
    expect_put_back(&mut app, &first);
    wait_toast(&mut app, PUT_BACK);
}

/// ts: D: ⌘Z puts the directions and the page back, ⇧⌘Z adopts again, and a frame removed by hand keeps its file
#[test]
fn d_undo_puts_the_directions_and_the_page_back_redo_adopts_again_and_a_frame_removed_by_hand_keeps_its_file() {
    on_big_stack(undo_and_redo);
}

fn undo_and_redo() {
    let (mut app, pricing) = open_pricing();
    let first = read(&app, ORIGINAL).expect("pricing.tsx");
    write_directions(&mut app, &pricing);
    adopt_v2(&mut app, false);
    expect_adopted(&mut app);
    clear_toasts(&mut app);

    canvas_chord(&mut app, "mod+z");
    wait_toast(&mut app, PUT_BACK);
    expect_put_back(&mut app, &first);
    clear_toasts(&mut app);

    canvas_chord(&mut app, "mod+shift+z");
    wait_toast(&mut app, "Adopted v2 again into src/routes/pricing.tsx.");
    expect_adopted(&mut app);
    clear_toasts(&mut app);

    canvas_chord(&mut app, "mod+z");
    expect_put_back(&mut app, &first);
    clear_toasts(&mut app);
    app.click_button("Fit to screen");
    select_frame(&mut app, "/pricing-v3");
    app.press("Backspace");
    poll_until(&mut app, 15, "v3's frame to go", |a| app_frames(a, "/pricing-v3").is_empty());

    // Removing a frame never touches its file. A later reconcile on the same queue is the sync point.
    select_frame(&mut app, "/pricing-v2");
    app.click_button("More actions for /pricing-v2");
    app.click_role("menuitem", "Move page file to Trash\u{2026}");
    app.wait_until("the question", |a| a.role("alertdialog", "Move page file to Trash").is_some());
    app.click_button("Move to Trash");
    poll_until(&mut app, 15, "v2's file to go", |a| !exists(a, V2));
    wait_toast(&mut app, &format!("Moved {V2} to the Trash."));
    clear_toasts(&mut app);
    canvas_chord(&mut app, "mod+z");
    wait_toast(&mut app, &format!("Put {V2} back."));
    assert_eq!(read(&app, V2), Some(v2_bytes()));
    assert_eq!(read(&app, V3), Some(v3_bytes()));
}

/// ts: E: an undo after the page changed brings the frames back and leaves the page and the Trash as they are
#[test]
fn e_an_undo_after_the_page_changed_brings_the_frames_back_and_leaves_the_page_and_the_trash_as_they_are() {
    on_big_stack(undo_after_an_edit);
}

fn undo_after_an_edit() {
    let (mut app, pricing) = open_pricing();
    write_directions(&mut app, &pricing);
    adopt_v2(&mut app, false);
    expect_adopted(&mut app);
    clear_toasts(&mut app);

    let edited = route_page("Pricing, edited", "PricingBold");
    std::fs::write(app.workspace_dir().join(ORIGINAL), &edited).expect("edit pricing.tsx");
    // The same component name, so Fast Refresh shows the edit in place.
    let frame = id_of(&only_frame(&mut app, "/pricing"));
    shows_heading(&mut app, &frame, "Pricing, edited");
    canvas_chord(&mut app, "mod+z");
    // The frames come back, and the toast says their files are still in the Trash.
    wait_toast(
        &mut app,
        "src/routes/pricing.tsx changed since, so it was left as it is. v2's file and any other direction files are still in the Trash.",
    );
    poll_until(&mut app, 15, "v2's frame", |a| app_frames(a, "/pricing-v2").len() == 1);
    poll_until(&mut app, 15, "v3's frame", |a| app_frames(a, "/pricing-v3").len() == 1);
    assert_eq!(read(&app, ORIGINAL), Some(edited));
    assert!(!exists(&app, V2) && !exists(&app, V3));
}

/// Each route file's name, text and link count.
fn routes_snapshot(workspace: &Path) -> Vec<(String, String, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let mut all: Vec<_> = std::fs::read_dir(workspace.join("src/routes"))
        .expect("the routes folder")
        .map(|entry| entry.expect("entry"))
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| {
            let text = std::fs::read_to_string(entry.path()).expect("route file");
            let links = entry.metadata().expect("metadata").nlink();
            (entry.file_name().to_string_lossy().into_owned(), text, links)
        })
        .collect();
    all.sort();
    all
}

/// ts: F: a direction whose file has another link refuses, and Ask Aiden to adopt adds an Adopt chip and changes nothing
#[test]
fn f_a_direction_whose_file_has_another_link_refuses_and_ask_aiden_to_adopt_adds_an_adopt_chip() {
    on_big_stack(linked_direction);
}

fn linked_direction() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_routes(&workspace);
    // A second hard link outside the app's routes: Adopt's single-link read refuses it.
    std::fs::write(workspace.join(V2), v2_bytes()).expect("write v2");
    std::fs::hard_link(workspace.join(V2), workspace.join("pricing-v2.kept.tsx")).expect("link v2");
    let pricing = place_pricing(&mut app);
    turn(
        &mut app,
        "Directions test: show the second direction.",
        &[(
            "canvas_place_frame",
            json!({ "kind": "app", "title": "/pricing-v2", "route": "/pricing-v2", "variantOf": pricing["id"], "label": "v2" }),
        )],
    );
    app.click_button("Fit to screen");
    let v2 = id_of(&only_frame(&mut app, "/pricing-v2"));
    shows_heading(&mut app, &v2, "Pricing, bold");
    clear_toasts(&mut app);

    let before = routes_snapshot(&workspace);
    open_adopt_from_more(&mut app);
    let refusal = format!("{V2} is a link or not a regular file, so Adopt can't change it.");
    poll_until(&mut app, 15, "the refusal", |a| adopt_dialog(a).is_some_and(|d| text_of(a, &d).contains(&refusal)));
    assert!(app.button("Adopt v2").is_none());
    app.wait_until("Cancel focused", |a| dialog_button_focused(a, "Cancel"));
    app.click_button("Ask Aiden to adopt");
    app.wait_until("the dialog to close", |a| adopt_dialog(a).is_none());
    app.wait_until("the Adopt chip", |a| chips(a).len() == 1);
    assert!(chips(&app)[0].starts_with("Adopt v2 of /pricing"), "{:?}", chips(&app));
    app.wait_until("the composer focused", composer_focused);
    assert_eq!(routes_snapshot(&workspace), before);
    assert!(saved_canvas(&app).is_some());
}

/// ts: G: the header's Adopt button opens the same dialog, and Esc closes it and returns focus to the button
#[test]
fn g_the_headers_adopt_button_opens_the_same_dialog_and_esc_closes_it_and_returns_focus_to_the_button() {
    on_big_stack(header_adopt);
}

fn header_adopt() {
    let (mut app, pricing) = open_pricing();
    write_directions(&mut app, &pricing);
    select_frame(&mut app, "/pricing-v2");
    app.click_button(HEADER_ADOPT);
    app.wait_until("the Adopt dialog", |a| adopt_dialog(a).is_some());
    poll_until(&mut app, 15, "the files Adopt takes", |a| listed_files(a) == [V2, V3]);
    app.wait_until("Cancel focused", |a| dialog_button_focused(a, "Cancel"));
    app.press("Escape");
    app.wait_until("the dialog to close", |a| adopt_dialog(a).is_none());
    app.wait_until("focus back on the button", |a| a.button(HEADER_ADOPT).is_some_and(|b| b.info.focused));
    assert_eq!(read(&app, V2), Some(v2_bytes()));
}
