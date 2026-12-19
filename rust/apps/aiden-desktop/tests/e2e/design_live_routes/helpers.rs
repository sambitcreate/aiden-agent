//! Steps shared by the live routes, viewports and directions ports, over the
//! `tests/fixtures/design-live-routes` app.

use std::path::Path;

use aiden_e2e::{AppHarness, Node};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use serde_json::Value;

use crate::design_live_styles::helpers::{
    canvas, chat_id, link_node_modules, poll_until, repository_root, saved_canvas, saved_frames, texts_in,
    wait_page_text,
};

pub(crate) const ROUTE_FILTER: &str = "design-route-picker-filter";
const PICKER: &str = "Add a page from your app";

/// `seedFixture(workspaceDir, ROUTES_FIXTURE)`.
pub(crate) fn seed_routes(workspace: &Path) {
    copy_fixture("design-live-routes", workspace);
    link_node_modules(workspace);
}

pub(crate) fn copy_fixture(name: &str, into: &Path) {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("create folder");
        for entry in std::fs::read_dir(from).expect("read fixture") {
            let entry = entry.expect("fixture entry");
            let target = to.join(entry.file_name());
            if entry.file_type().expect("file type").is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).expect("copy fixture file");
            }
        }
    }
    copy(&repository_root().join("tests/fixtures").join(name), into);
}

/// `frameGroup(page, title)`, entered or not.
pub(crate) fn frame_group(app: &AppHarness, title: &str) -> Option<Node> {
    let region = canvas(app)?;
    app.within(&region.info.path, "group").into_iter().find(|g| g.name() == Some(title))
}

/// The id of the frame whose node holds `node`.
pub(crate) fn frame_id_at(node: &Node) -> String {
    let id = node.info.path.split('/').find_map(|part| part.strip_prefix("frame-node-"));
    id.expect("a node inside a frame").to_owned()
}

/// The canvas node of one frame.
pub(crate) fn node(app: &AppHarness, id: &str) -> Option<Node> {
    app.h.by_key(&format!("frame-node-{id}"))
}

/// Selects the frame on the canvas, as a click on it does.
#[track_caller]
pub(crate) fn select_frame(app: &mut AppHarness, title: &str) {
    app.wait_until(&format!("the {title} frame"), |a| frame_group(a, title).is_some());
    let group = frame_group(app, title).expect("the frame");
    app.h.click_node(&group);
    app.pump();
    let id = frame_id_at(&group);
    app.wait_until(&format!("{title} selected"), |a| {
        let selection = &a.state().design_pane.shell.selection;
        selection.len() == 1 && selection.contains(&id)
    });
}

/// A keyboard chord on the canvas (`page.locator(".studio-canvas").focus()` first).
pub(crate) fn canvas_chord(app: &mut AppHarness, chord: &str) {
    app.h.focus(CANVAS_REGION_KEY);
    app.press(chord);
}

/// The page the open chat claimed on the saved canvas.
pub(crate) fn page_of(app: &mut AppHarness) -> String {
    let chat = chat_id(app);
    let page = |a: &AppHarness| Some(saved_canvas(a)?["chatPages"][&chat].as_str()?.to_owned());
    poll_until(app, 15, "the chat's page", |a| page(a).is_some());
    page(app).expect("the chat's page")
}

/// `appRoutesOn`: the routes of the app frames on a page, sorted.
pub(crate) fn app_routes_on(app: &AppHarness, page: &str) -> Vec<String> {
    let mut routes: Vec<String> = saved_frames(app)
        .iter()
        .filter(|f| f["kind"] == "app" && f["pageId"] == page)
        .map(|f| f["route"].as_str().unwrap_or_default().to_owned())
        .collect();
    routes.sort();
    routes
}

pub(crate) fn app_frames(app: &AppHarness, route: &str) -> Vec<Value> {
    saved_frames(app).into_iter().filter(|f| f["kind"] == "app" && f["route"] == route).collect()
}

#[track_caller]
pub(crate) fn only_frame(app: &mut AppHarness, route: &str) -> Value {
    poll_until(app, 15, &format!("one {route} frame"), |a| app_frames(a, route).len() == 1);
    app_frames(app, route).remove(0)
}

pub(crate) fn id_of(frame: &Value) -> String {
    frame["id"].as_str().expect("frame id").to_owned()
}

#[track_caller]
pub(crate) fn open_picker(app: &mut AppHarness) {
    app.click_button("Add");
    app.click_role("menuitem", "Page from app\u{2026}");
    app.wait_until("the route picker", |a| a.role("dialog", PICKER).is_some());
}

pub(crate) fn picker(app: &AppHarness) -> Option<Node> {
    app.role("dialog", PICKER)
}

/// The route rows the picker lists.
pub(crate) fn route_options(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.role("listbox", "Routes") else { return Vec::new() };
    app.within(&list.info.path, "option").iter().filter_map(|o| o.name().map(str::to_owned)).collect()
}

/// Adds the route the filter narrows to through Add ▸ Page from app…, as the person would.
#[track_caller]
pub(crate) fn add_route(app: &mut AppHarness, filter: &str) {
    open_picker(app);
    poll_until(app, 15, "the app's routes", |a| !route_options(a).is_empty());
    app.fill(ROUTE_FILTER, filter);
    app.wait_until("the filtered route", |a| !route_options(a).is_empty());
    app.press("Enter");
    poll_until(app, 15, "the picker to close", |a| picker(a).is_none());
}

/// The running app's loopback origin.
pub(crate) fn origin(app: &AppHarness) -> Option<String> {
    let snapshot = app.state().design_pane.shell.apps_snapshot();
    snapshot.apps.iter().find(|a| a.app_root == ".")?.origin.clone()
}

/// The address the frame's page is mounted at.
pub(crate) fn page_address(app: &AppHarness, id: &str) -> Option<String> {
    app.state().design_pane.shell.app_nodes.get(id)?.iframe().map(|page| page.src)
}

/// `expect(inside(page, title).getByRole("heading", { name })).toBeVisible()`: the frame's own
/// page, run by the browser engine, shows `text` as its heading.
#[track_caller]
pub(crate) fn shows_heading(app: &mut AppHarness, id: &str, text: &str) {
    wait_page_text(app, id, "h1", text, 30);
}

/// A toast in the window or on the canvas whose text holds `text`.
pub(crate) fn toast_with(app: &AppHarness, text: &str) -> bool {
    app.has_text_containing(text)
}

/// `waitForToastsToClear`, for the window's toasts and the canvas's own.
pub(crate) fn clear_toasts(app: &mut AppHarness) {
    app.wait_for_toasts_to_clear();
    for _ in 0..30 {
        if app.state().design_pane.shell.toasts.stack().ids().is_empty() {
            return;
        }
        app.advance_clock(1_000);
    }
    panic!("the canvas's toasts did not clear");
}

/// Every text under the element keyed `key`, joined.
pub(crate) fn text_of(app: &AppHarness, node: &Node) -> String {
    texts_in(app, node).join(" ")
}
