//! port-of: tests/e2e/design-live-viewports.spec.ts
//!
//! The saved canvas is the oracle for frames and their sizes; the workspace folder is the oracle
//! for the page files ⌘D writes and the Trash takes (the isolated home's `.Trash`).
//!
//! The frames' pages run in the real browser engine: `data-width`, `data-cols` and the headings are
//! read in the page itself.
//!
//! Deviation: screenshots are not taken.

use std::path::Path;

use aiden_e2e::{AppHarness, Node};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use serde_json::{Value, json};

use crate::design_live_routes::helpers::{
    add_route, app_frames, canvas_chord, clear_toasts, frame_group, id_of, node, only_frame, seed_routes, select_frame,
    shows_heading, text_of, toast_with,
};
use crate::design_live_styles::helpers::{
    on_big_stack, open_design_chat, open_live_chat, options, page_eval, page_text, poll_until, saved_frames,
    use_real_engine,
};

const TITLE: &str = "Design the pricing app";
const ABOUT: &str =
    "export default function About() {\n  return (\n    <main>\n      <h1>About</h1>\n    </main>\n  );\n}\n";

/// Presses on the middle of `key`, moves by (dx, dy) in steps, calls `during`, then lets go.
#[track_caller]
fn drag(app: &mut AppHarness, key: &str, dx: f32, dy: f32, during: impl FnOnce(&mut AppHarness)) {
    app.wait_until(&format!("the {key} handle"), |a| a.h.by_key(key).is_some_and(|n| a.hittable(&n)));
    let (x, y) = app.h.by_key(key).expect("the handle").center();
    app.h.rt.pointer_move(x, y);
    app.h.rt.pointer_down(x, y);
    app.pump();
    for step in 1..=12 {
        let t = step as f32 / 12.0;
        app.h.rt.pointer_move(x + dx * t, y + dy * t);
        app.pump();
    }
    during(app);
    app.h.rt.pointer_up(x + dx, y + dy);
    app.pump();
}

/// The size the frame's page is laid out at.
fn page_size(app: &AppHarness, id: &str) -> Option<(i64, i64)> {
    let frame = app.state().design_pane.shell.shown_doc()?.frames.into_iter().find(|f| f.id == id)?;
    let viewport = frame.viewport?;
    Some((viewport.width, viewport.height))
}

/// The page's own layout: `#layout`'s `data-width` and `data-cols`.
#[track_caller]
fn wait_layout(app: &mut AppHarness, id: &str, width: i64, cols: i64) {
    let layout = "(() => { const e = document.querySelector('#layout'); return e && e.dataset.width + ' ' + e.dataset.cols; })()";
    let expected = json!(format!("{width} {cols}"));
    poll_until(app, 30, &format!("the page laid out as {expected}"), |a| {
        page_eval(a, id, layout).as_ref() == Some(&expected)
    });
}

fn focused_name_holds(app: &AppHarness, text: &str) -> bool {
    app.h.focused_node().is_some_and(|n| n.name().is_some_and(|name| name.contains(text)))
}

/// The open menu's item whose name holds `text`.
fn item(app: &AppHarness, role: &str, text: &str) -> Option<Node> {
    app.all(role).into_iter().find(|n| n.name().is_some_and(|name| name.contains(text)))
}

fn viewport_of(app: &AppHarness, id: &str) -> Value {
    saved_frames(app).into_iter().find(|f| f["id"] == id).map(|f| f["viewport"].clone()).unwrap_or_default()
}

fn scale_of(app: &AppHarness, id: &str) -> Value {
    saved_frames(app).into_iter().find(|f| f["id"] == id).map(|f| f["scale"].clone()).unwrap_or_default()
}

/// ts: edges change the viewport, corners scale, and the device menu and Add view at width size the page
#[test]
fn edges_change_the_viewport_corners_scale_and_the_device_menu_and_add_view_size_the_page() {
    on_big_stack(edges_corners_devices);
}

fn edges_corners_devices() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_routes(app.workspace_dir());
    open_live_chat(&mut app, TITLE);
    add_route(&mut app, "pri");
    let pricing = only_frame(&mut app, "/pricing");
    let id = id_of(&pricing);
    wait_layout(&mut app, &id, 1280, 3);
    let laptop = json!({ "width": 1280, "height": 800 });
    assert_eq!(pricing["viewport"], laptop);
    let scale = pricing["scale"].clone();
    clear_toasts(&mut app);

    // A. Dragging the right edge to about 1000 changes the page's width and keeps the scale.
    select_frame(&mut app, "/pricing");
    let per_viewport_px = node(&app, &id).expect("the frame").info.rect[2] / 1280.0;
    drag(&mut app, &format!("resize-handle-right-{id}"), -280.0 * per_viewport_px, 0.0, |app| {
        app.wait_until("the size readout", |a| {
            a.h.by_key("app-viewport-readout").is_some_and(|readout| {
                let shown = format!("{} {}", readout.name().unwrap_or_default(), text_of(a, &readout));
                shown.split_once(" \u{d7} 800").is_some_and(|(width, _)| {
                    let width = width.trim();
                    (3..=4).contains(&width.len()) && width.chars().all(|c| c.is_ascii_digit())
                })
            })
        });
        // The page itself reports its breakpoints.
        let ticks: Vec<String> = app.h.elements().into_iter().filter_map(|e| e.key).collect();
        let mut ticks: Vec<u32> =
            ticks.iter().filter_map(|key| key.strip_prefix("app-viewport-tick-")?.parse().ok()).collect();
        ticks.sort_unstable();
        assert_eq!(ticks, [640, 768, 1024]);
    });
    app.wait_until("the ruler to go", |a| a.h.by_key("app-viewport-ruler").is_none());
    // The canvas saves after a short debounce.
    poll_until(&mut app, 15, "the saved width", |a| viewport_of(a, &id)["width"] != 1280);
    let dragged = viewport_of(&app, &id);
    let width = dragged["width"].as_i64().expect("width");
    assert!(width > 985 && width < 1015, "{width}");
    assert_eq!(dragged["height"], 800);
    assert_eq!(scale_of(&app, &id), scale);
    assert_eq!(page_size(&app, &id), Some((width, 800)));
    wait_layout(&mut app, &id, width, 2);

    // ⌘Z puts 1280 back in one step.
    canvas_chord(&mut app, "mod+z");
    poll_until(&mut app, 15, "1280 again", |a| viewport_of(a, &id) == laptop);
    wait_layout(&mut app, &id, 1280, 3);

    // B. A corner drag scales the frame and keeps the viewport.
    select_frame(&mut app, "/pricing");
    drag(&mut app, &format!("resize-handle-corner-{id}"), 60.0, 40.0, |_| {});
    poll_until(&mut app, 15, "the new scale", |a| scale_of(a, &id) != scale);
    assert_eq!(viewport_of(&app, &id), laptop);
    assert_eq!(page_size(&app, &id), Some((1280, 800)));
    wait_layout(&mut app, &id, 1280, 3);
    canvas_chord(&mut app, "mod+z");
    poll_until(&mut app, 15, "the old scale", |a| scale_of(a, &id) == scale);

    // C. The device menu, by keyboard: iPad, then Custom… 500 × 900, and focus comes back to the button.
    select_frame(&mut app, "/pricing");
    let device = format!("app-device-{id}-trigger");
    let device_name = |a: &AppHarness| a.h.by_key(&device).and_then(|n| n.name().map(str::to_owned));
    let device_focused =
        |a: &AppHarness| a.h.focused_node().is_some_and(|n| n.name().is_some_and(|l| l.starts_with("Viewport")));
    assert_eq!(device_name(&app).as_deref(), Some("Viewport, Laptop, 1280 by 800"));
    app.h.focus(&device);
    app.press("Enter");
    app.wait_until("iPhone focused", |a| focused_name_holds(a, "iPhone"));
    app.press("ArrowDown");
    app.wait_until("iPad focused", |a| focused_name_holds(a, "iPad"));
    app.press("Enter");
    poll_until(&mut app, 15, "the iPad size", |a| viewport_of(a, &id) == json!({ "width": 768, "height": 1024 }));
    assert_eq!(page_size(&app, &id), Some((768, 1024)));
    wait_layout(&mut app, &id, 768, 2);
    app.wait_until("the button's new name", |a| device_name(a).as_deref() == Some("Viewport, iPad, 768 by 1024"));
    app.wait_until("focus back on the button", device_focused);

    app.press("Enter");
    app.wait_until("iPhone focused", |a| focused_name_holds(a, "iPhone"));
    app.press("End");
    app.wait_until("Custom… focused", |a| focused_name_holds(a, "Custom\u{2026}"));
    app.press("Enter");
    app.wait_until("the Custom viewport dialog", |a| a.role("dialog", "Custom viewport").is_some());
    app.wait_until("Width focused", |a| a.role("textbox", "Width").is_some_and(|n| n.info.focused));
    app.fill(&format!("app-device-{id}-custom-width"), "500");
    app.fill(&format!("app-device-{id}-custom-height"), "900");
    app.press("Enter");
    app.wait_until("the dialog to close", |a| a.role("dialog", "Custom viewport").is_none());
    app.wait_until("focus back on the button", device_focused);
    poll_until(&mut app, 15, "the custom size", |a| viewport_of(a, &id) == json!({ "width": 500, "height": 900 }));
    assert_eq!(page_size(&app, &id), Some((500, 900)));
    wait_layout(&mut app, &id, 500, 1);

    // D. More ▸ Add view at width ▸ iPhone adds a second frame of the page at 390, in its variant set.
    clear_toasts(&mut app);
    app.click_button("More actions for /pricing");
    app.wait_until("the More menu", |a| item(a, "menuitem", "Add view at width").is_some());
    app.wait_until("the menu focused", |a| {
        // Here the open menu's first row takes the focus, where Radix focuses the menu around it.
        a.h.focused_node().is_some_and(|n| n.info.role == "menu" || n.info.role.starts_with("menuitem"))
    });
    let sub = item(&app, "menuitem", "Add view at width").and_then(|n| n.info.key).expect("the submenu row");
    app.h.focus(&sub);
    app.wait_until("the submenu row focused", |a| focused_name_holds(a, "Add view at width"));
    app.press("ArrowRight");
    app.wait_until("iPhone in the submenu", |a| item(a, "menuitem", "iPhone").is_some());
    let iphone = item(&app, "menuitem", "iPhone").expect("iPhone");
    app.click_role("menuitem", iphone.name().expect("a name"));
    poll_until(&mut app, 15, "two /pricing frames", |a| app_frames(a, "/pricing").len() == 2);
    let view = app_frames(&app, "/pricing").into_iter().find(|f| f["id"] != id.as_str()).expect("the view");
    assert_eq!(view["viewport"], json!({ "width": 390, "height": 844 }));
    assert_eq!(view["variantOf"], id.as_str());
    assert_eq!(view["createdBy"], "person");
    let view_id = id_of(&view);
    shows_heading(&mut app, &view_id, "Pricing");
    assert_eq!(page_size(&app, &view_id), Some((390, 844)));
    wait_layout(&mut app, &view_id, 390, 1);

    // J. That phone view's header is compact: the device button and More, each inside the frame and reachable by Tab.
    app.wait_until("the phone view's frame", |a| node(a, &view_id).is_some_and(|n| a.hittable(&n)));
    app.h.click_node(&node(&app, &view_id).expect("the view"));
    app.pump();
    let view_node = node(&app, &view_id).expect("the view");
    let header: Vec<Node> = app
        .within(&view_node.info.path, "button")
        .into_iter()
        .filter(|b| b.name().is_some_and(|n| n.starts_with("Viewport") || n.starts_with("More actions")))
        .collect();
    assert_eq!(header.len(), 2);
    let [left, _, frame_width, _] = view_node.info.rect;
    for button in &header {
        let [x, _, w, h] = button.info.rect;
        assert!(w > 0.0 && h > 0.0);
        assert!(
            x >= left - 1.0 && x + w <= left + frame_width + 1.0,
            "{:?} in {:?}",
            button.info.rect,
            view_node.info.rect
        );
    }
    app.h.focus(header[0].key());
    app.press("Tab");
    app.wait_until("Tab on More", |a| a.h.focused_node().is_some_and(|n| n.info.path == header[1].info.path));
}

fn route_files(workspace: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(workspace.join("src/routes"))
        .expect("the routes folder")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The shortcut sheet's rows for "live page".
fn live_page_shortcuts(app: &mut AppHarness) -> Vec<String> {
    app.press("mod+/");
    app.wait_until("the shortcut sheet", |a| a.role("dialog", "Keyboard shortcuts").is_some());
    app.wait_until("the search box focused", |a| {
        a.role("searchbox", "Search keyboard shortcuts").is_some_and(|n| n.info.focused)
    });
    app.type_text("live page");
    let sheet = app.role("dialog", "Keyboard shortcuts").expect("the sheet");
    let rows = app.within(&sheet.info.path, "listitem").iter().map(|row| text_of(app, row)).collect();
    app.press("Escape");
    app.wait_until("the sheet to close", |a| a.role("dialog", "Keyboard shortcuts").is_none());
    rows
}

/// ts: ⌘D copies the page file as -v2, ⌘Z takes the copy away and ⇧⌘Z brings it back; a dynamic page refuses with Ask Aiden
#[test]
fn duplicate_copies_the_page_file_as_v2_undo_takes_it_away_redo_brings_it_back_and_a_dynamic_page_refuses() {
    on_big_stack(duplicate_page);
}

fn duplicate_page() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_routes(&workspace);
    open_live_chat(&mut app, TITLE);
    add_route(&mut app, "pri");
    let pricing = only_frame(&mut app, "/pricing");
    shows_heading(&mut app, &id_of(&pricing), "Pricing");
    let copy = workspace.join("src/routes/pricing-v2.tsx");
    clear_toasts(&mut app);

    // E. ⌘D with the one frame selected writes the copy, and its frame shows the page.
    select_frame(&mut app, "/pricing");
    app.press("mod+d");
    poll_until(&mut app, 15, "the copied toast", |a| {
        toast_with(a, "Copied the page's file to src/routes/pricing-v2.tsx.")
    });
    assert!(copy.is_file());
    let variant = only_frame(&mut app, "/pricing-v2");
    assert_eq!(variant["label"], "v2");
    shows_heading(&mut app, &id_of(&variant), "Pricing");

    // ⌘Z takes the frame off and the copy to the Trash; ⇧⌘Z puts both back.
    canvas_chord(&mut app, "mod+z");
    poll_until(&mut app, 15, "the copy's frame to go", |a| app_frames(a, "/pricing-v2").is_empty());
    poll_until(&mut app, 15, "the copy to go", |_| !copy.exists());
    app.press("mod+shift+z");
    poll_until(&mut app, 15, "the copy's frame again", |a| app_frames(a, "/pricing-v2").len() == 1);
    poll_until(&mut app, 15, "the copy again", |_| copy.is_file());
    clear_toasts(&mut app);

    // G. A page from a dynamic route can't be copied: the toast says why and offers Ask Aiden.
    add_route(&mut app, "hello-world");
    let post = only_frame(&mut app, "/blog/hello-world");
    let post_id = id_of(&post);
    poll_until(&mut app, 30, "the post's heading", |a| page_text(a, &post_id, "h1").is_some());
    let before = route_files(&workspace);
    select_frame(&mut app, "/blog/hello-world");
    app.press("mod+d");
    poll_until(&mut app, 15, "the refusal", |a| {
        toast_with(a, "This page comes from a dynamic route, so copying its file would copy every page it serves.")
    });
    app.click_button("Ask Aiden");
    poll_until(&mut app, 15, "the note", |a| {
        toast_with(a, "Added a note for Aiden on this frame. It goes with your next message.")
    });
    assert_eq!(route_files(&workspace), before);
    assert_eq!(app_frames(&app, "/blog/hello-world").len(), 1);

    // I. The shortcut sheet lists ⌘D for a live page.
    let rows = live_page_shortcuts(&mut app);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains("Duplicate a live page as a variant"), "{rows:?}");
}

/// ts: F: Move page file to Trash asks first, removes the page, and Undo puts the frame and the file back
#[test]
fn f_move_page_file_to_trash_asks_first_removes_the_page_and_undo_puts_both_back() {
    on_big_stack(trash_page);
}

fn trash_page() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_routes(&workspace);
    let about = workspace.join("src/routes/about.tsx");
    std::fs::write(&about, ABOUT).expect("write about.tsx");
    open_live_chat(&mut app, TITLE);
    add_route(&mut app, "about");
    let frame = id_of(&only_frame(&mut app, "/about"));
    shows_heading(&mut app, &frame, "About");
    clear_toasts(&mut app);

    select_frame(&mut app, "/about");
    app.click_button("More actions for /about");
    app.click_role("menuitem", "Move page file to Trash\u{2026}");
    app.wait_until("the question", |a| a.role("alertdialog", "Move page file to Trash").is_some());
    let confirm = app.role("alertdialog", "Move page file to Trash").expect("the question");
    assert!(text_of(&app, &confirm).contains("The file that serves /about goes to the Trash"));
    app.wait_until("Cancel focused", |a| a.button("Cancel").is_some_and(|n| n.info.focused));
    app.click_button("Move to Trash");

    poll_until(&mut app, 15, "the file to go", |_| !about.exists());
    poll_until(&mut app, 15, "the frame to go", |a| app_frames(a, "/about").is_empty());
    app.wait_until("the frame off the canvas", |a| frame_group(a, "/about").is_none());
    app.wait_until("the canvas focused", |a| a.h.focused().as_deref() == Some(CANVAS_REGION_KEY));
    poll_until(&mut app, 15, "the Trash toast", |a| toast_with(a, "Moved src/routes/about.tsx to the Trash."));
    app.click_button("Undo");
    poll_until(&mut app, 15, "the same frame back", |a| {
        app_frames(a, "/about").iter().map(id_of).collect::<Vec<_>>() == [frame.as_str()]
    });
    // The file is there a moment before its text is.
    poll_until(&mut app, 15, "the file back", |_| std::fs::read_to_string(&about).is_ok_and(|text| text == ABOUT));
    shows_heading(&mut app, &frame, "About");
}

/// ts: H: ⌘D duplicates the selection, and neither the page actions nor their shortcut row show
#[test]
fn h_duplicate_copies_the_selection_and_neither_the_page_actions_nor_their_shortcut_row_show() {
    on_big_stack(live_off);
}

fn live_off() {
    let mut app = AppHarness::launch(options().with_env("AIDEN_DESIGN_LIVE", "0"));
    seed_routes(app.workspace_dir());
    open_design_chat(&mut app, TITLE);

    let notes = |a: &AppHarness| saved_frames(a).iter().filter(|f| f["kind"] == "note").count();
    app.click_button("Note");
    poll_until(&mut app, 15, "the note", |a| notes(a) == 1);
    app.press("Escape");
    app.press("mod+d");
    poll_until(&mut app, 15, "its copy", |a| notes(a) == 2);
    assert!(app.starting_with("button", "More actions for").is_none());
    assert!(app.starting_with("button", "Viewport").is_none());

    let rows = live_page_shortcuts(&mut app);
    assert!(!rows.iter().any(|r| r.contains("Duplicate a live page as a variant")), "{rows:?}");
}
