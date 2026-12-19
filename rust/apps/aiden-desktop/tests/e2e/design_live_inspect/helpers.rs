//! Steps shared by the live inspect, consistency, feedback and component-card ports: pointing at
//! what a frame's own page draws, and reading what Aiden says about it.

use std::path::Path;
use std::time::Duration;

use aiden_e2e::{AppHarness, Node, Stopwatch};
use aiden_feature_design_mode::inspect::{INSPECT_OUTLINE_KEY, INSPECT_POPOVER_KEY, inspect_row_value_key};
use rune::Mods;
use serde_json::{Value, json};

use crate::design_live_routes::helpers::{frame_group, id_of};
use crate::design_live_styles::helpers::{
    open_live_chat, options, page_eval, poll_until, saved_canvas, saved_frames, seed_fixture, texts_in, turn,
    use_real_engine,
};

pub(crate) const CHIPS: &str = "Design elements for Aiden";

/// A window over the fixture app's workspace, its pages run by the real browser engine.
pub(crate) fn launch_live() -> AppHarness {
    launch_live_with(|_| {})
}

/// The same, with the workspace changed by `seed` before the app runs.
pub(crate) fn launch_live_with(seed: impl FnOnce(&Path)) -> AppHarness {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    seed(app.workspace_dir());
    open_live_chat(&mut app, "Design the pricing app");
    app
}

/// `page.waitForTimeout`, with the app running.
pub(crate) fn run_for(app: &mut AppHarness, ms: u64) {
    let watch = Stopwatch::start();
    while !watch.passed(Duration::from_millis(ms)) {
        app.pump();
        aiden_e2e::pause(Duration::from_millis(20));
    }
}

/// Aiden places these app frames at half size and the canvas fits them; their ids, in order.
pub(crate) fn place_at_half(app: &mut AppHarness, frames: &[(&str, &str)], prompt: &str) -> Vec<String> {
    let calls: Vec<_> = frames
        .iter()
        .map(|(title, route)| {
            ("canvas_place_frame", json!({ "kind": "app", "title": title, "route": route, "scale": 0.5 }))
        })
        .collect();
    turn(app, prompt, &calls);
    frames.iter().map(|(title, _)| placed(app, title)).collect()
}

/// Waits for the frame `title` on the canvas and its file, fits the canvas, and gives its id.
pub(crate) fn placed(app: &mut AppHarness, title: &str) -> String {
    app.wait_until(&format!("the {title} frame"), |a| frame_group(a, title).is_some());
    app.click_button("Fit to screen");
    let saved = |a: &AppHarness| saved_frames(a).iter().find(|f| f["title"] == title).map(id_of);
    poll_until(app, 10, &format!("{title} saved"), |a| saved(a).is_some());
    saved(app).expect("the saved frame")
}

/// Where the canvas draws the frame's page. A page nobody entered is inert, so the lookups by key
/// and role pass over it.
#[track_caller]
pub(crate) fn page_rect(app: &AppHarness, frame: &str) -> [f32; 4] {
    let inside = format!("/frame-node-{frame}/");
    let page = app.h.elements().into_iter().find(|e| !e.exiting && e.role == "document" && e.path.contains(&inside));
    page.expect("the page's element").rect
}

/// `over(page, title, selector, { nth, at })`: the window point over an element of the frame's
/// page, from the page's own layout and where the canvas draws the page.
#[track_caller]
pub(crate) fn over(app: &AppHarness, frame: &str, selector: &str, nth: usize, at: (f32, f32)) -> (f32, f32) {
    let expression = format!(
        "(() => {{ const r = document.querySelectorAll({})[{nth}].getBoundingClientRect(); \
         return [r.x, r.y, r.width, r.height, innerWidth]; }})()",
        json!(selector)
    );
    let found = page_eval(app, frame, &expression).unwrap_or_else(|| panic!("no {selector} [{nth}] in the page"));
    let [x, y, w, h, width] = std::array::from_fn(|i| found[i].as_f64().expect("a number") as f32);
    let page = page_rect(app, frame);
    let scale = page[2] / width;
    (page[0] + (x + w * at.0) * scale, page[1] + (y + h * at.1) * scale)
}

/// The middle of the first element for `selector`.
#[track_caller]
pub(crate) fn middle(app: &AppHarness, frame: &str, selector: &str) -> (f32, f32) {
    over(app, frame, selector, 0, (0.5, 0.5))
}

pub(crate) fn move_to(app: &mut AppHarness, (x, y): (f32, f32)) {
    app.h.rt.pointer_move(x, y);
    app.pump();
}

pub(crate) fn click_at(app: &mut AppHarness, at: (f32, f32)) {
    move_to(app, at);
    app.h.rt.pointer_down(at.0, at.1);
    app.h.rt.pointer_up(at.0, at.1);
    app.pump();
}

/// `clickAt(page, point, ["Shift"])`.
pub(crate) fn shift_click_at(app: &mut AppHarness, at: (f32, f32)) {
    move_to(app, at);
    hold(app, Mods { shift: true, ..Mods::default() });
    app.h.rt.pointer_down(at.0, at.1);
    app.h.rt.pointer_up(at.0, at.1);
    app.pump();
    hold(app, Mods::default());
}

/// The modifiers the person holds from here on, as the window hears them.
fn hold(app: &mut AppHarness, mods: Mods) {
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(mods));
    app.h.update(|s, tx| aiden_desktop::on_modifiers(s, mods, tx));
    app.pump();
}

pub(crate) fn hold_alt(app: &mut AppHarness, held: bool) {
    hold(app, Mods { alt: held, ..Mods::default() });
}

pub(crate) fn inspecting(app: &AppHarness) -> bool {
    app.state().design_pane.shell.is_inspect_active()
}

/// `inspectButton(page).click()`, until the tool is `on`.
#[track_caller]
pub(crate) fn toggle_inspect(app: &mut AppHarness, on: bool) {
    app.click_button("Inspect");
    app.wait_until(if on { "Inspect on" } else { "Inspect off" }, |a| inspecting(a) == on);
}

/// `popover(page)`.
pub(crate) fn inspector(app: &AppHarness) -> Option<Node> {
    app.starting_with("dialog", "Inspector, ")
}

/// Waits until the inspector shows `name` and the page has answered.
#[track_caller]
pub(crate) fn wait_inspector(app: &mut AppHarness, name: &str) {
    let wanted = format!("Inspector, {name}");
    let watch = Stopwatch::start();
    while !(inspector(app).is_some_and(|d| d.name() == Some(&*wanted)) && !row(app, "Size").is_empty()) {
        assert!(!watch.passed(Duration::from_secs(10)), "{wanted} never showed: {}", inspect_state(app),);
        run_for(app, 50);
    }
}

/// What Inspect is doing, for a failure's message.
pub(crate) fn inspect_state(app: &AppHarness) -> String {
    let inspect = &app.state().design_pane.shell.inspect;
    let open = inspect.inspector.as_ref().map(|open| {
        let steps = open.element.as_ref().map(|element| element.steps);
        format!("pending {} error {} not live {:?} steps {steps:?}", open.pending, open.error, open.not_live)
    });
    let rect = |key: &str| app.h.by_key(key).map(|n| n.info.rect);
    format!(
        "{:?}, {open:?}, outline {:?}, popover {:?}, said {:?}, focus {:?}",
        inspector(app).and_then(|d| d.name().map(str::to_owned)),
        rect(INSPECT_OUTLINE_KEY),
        rect(INSPECT_POPOVER_KEY),
        inspect.announcement,
        app.h.focused(),
    )
}

/// `row(dialog, name)`: the text of one value in the inspector.
pub(crate) fn row(app: &AppHarness, name: &str) -> String {
    app.h.by_key(&inspect_row_value_key(name)).map_or_else(String::new, |cell| texts_in(app, &cell).join(" "))
}

/// Whether `text` is `value`, alone or with a token's note after it (`/^40px(?: · |$)/u`).
pub(crate) fn value_is(text: &str, value: &str) -> bool {
    text.strip_prefix(value).is_some_and(|rest| rest.is_empty() || rest.starts_with(" · "))
}

/// The chips in the composer, as their whole text.
pub(crate) fn chips(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.role("list", CHIPS) else { return Vec::new() };
    let items = app.within(&list.info.path, "listitem");
    items.iter().map(|chip| chip.name().map_or_else(|| texts_in(app, chip).join(" "), str::to_owned)).collect()
}

/// `modelSaw(lmStudio.requests, text)`, with the JSON escapes in strings inside strings dropped.
pub(crate) fn model_saw(app: &AppHarness, text: &str) -> bool {
    app.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).replace('\\', "").contains(text))
}

/// `getByRole("status").filter({ hasText })`.
pub(crate) fn announced(app: &AppHarness, text: &str) -> bool {
    app.all("status")
        .iter()
        .any(|s| s.name().is_some_and(|n| n.contains(text)) || texts_in(app, s).iter().any(|t| t.contains(text)))
}

/// One turn's first answer, as text.
pub(crate) fn answer(app: &mut AppHarness, prompt: &str, tool: &str, arguments: Value) -> String {
    let state = turn(app, prompt, &[(tool, arguments)]);
    result_text(&state.results[0].1)
}

pub(crate) fn result_text(content: &aiden_json::Value) -> String {
    content
        .as_str()
        .map_or_else(|| aiden_json::to_string(content).replace("\\n", "\n").replace('\\', ""), str::to_owned)
}

/// The canvas saved on disk, after the first save.
pub(crate) fn revision(app: &AppHarness) -> Option<i64> {
    saved_canvas(app)?["revision"].as_i64()
}

/// `enter(page, title)`: a double click hands the page the pointer and the keys.
#[track_caller]
pub(crate) fn enter(app: &mut AppHarness, title: &str, id: &str) {
    let group = frame_group(app, title).expect("the frame");
    app.h.click_node(&group);
    app.h.click_node(&group);
    app.wait_until(&format!("{title} entered"), |a| page_inert(a, id) == Some(false));
}

/// Whether the frame's page is mounted, and if so whether it is inert.
pub(crate) fn page_inert(app: &AppHarness, id: &str) -> Option<bool> {
    let shell = &app.state().design_pane.shell;
    let app_page = shell.app_nodes.get(id).and_then(|n| n.iframe()).map(|page| page.inert);
    app_page.or_else(|| shell.component_nodes.get(id)?.iframe().map(|page| page.inert))
}

/// `press(control)`: focuses the control in the page and presses Enter there.
#[track_caller]
pub(crate) fn press_in_page(app: &mut AppHarness, id: &str, selector: &str) {
    app.h.focus(&format!("app-frame-iframe-{id}"));
    app.pump();
    let focus = format!(
        "(() => {{ const e = document.querySelector({0}); e.focus(); return document.activeElement === e; }})()",
        json!(selector)
    );
    poll_until(app, 10, &format!("{selector} focused"), |a| page_eval(a, id, &focus) == Some(Value::Bool(true)));
    app.press("Enter");
}
