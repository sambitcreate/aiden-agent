//! port-of: tests/e2e/design-live-styles.spec.ts

pub(crate) mod helpers;

use aiden_design_core::design_app::DesignAppPhase;
use aiden_e2e::{AppHarness, Node, ToolScenarioState};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use rune::runtime::ElementInfo;
use serde_json::{Value, json};

use crate::design_app_server::helpers::choose;
use helpers::{
    audit_names, chat_id, design_md_is_watched, edit_design_md, fixture, link_node_modules, on_big_stack,
    open_design_chat, open_live_chat, options, place_apps, poll_until, running, saved_canvas, saved_frames,
    seed_design_md, seed_fixture, texts_in, turn, use_real_engine, wait_page_text,
};

fn styles_frames(app: &AppHarness) -> Vec<Value> {
    saved_frames(app).into_iter().filter(|f| f["kind"] == "styles").collect()
}

fn node_of(app: &AppHarness, id: &str) -> Option<Node> {
    app.h.by_key(&format!("frame-node-{id}"))
}

fn shows(app: &AppHarness, node: Option<Node>, text: &str) -> bool {
    node.is_some_and(|n| texts_in(app, &n).iter().any(|t| t.to_lowercase().contains(&text.to_lowercase())))
}

/// Add ▸ Styles frame, or the submenu's item whose name holds `choose`; returns the new frame's id.
fn add_styles_frame(app: &mut AppHarness, choose: Option<&str>) -> String {
    let before: Vec<Value> = styles_frames(app).iter().map(|f| f["id"].clone()).collect();
    app.click_button("Add");
    app.click_role("menuitem", "Styles frame");
    if let Some(choose) = choose {
        app.wait_until("the app's item", |a| {
            a.all("menuitem").iter().any(|i| i.name().is_some_and(|n| n.contains(choose)))
        });
        let item = app.all("menuitem").into_iter().find(|i| i.name().is_some_and(|n| n.contains(choose)));
        app.h.click_node(&item.expect("the app's item"));
        app.pump();
    }
    poll_until(app, 15, "the new Styles frame", |a| styles_frames(a).len() > before.len());
    let new = styles_frames(app).into_iter().find(|f| !before.contains(&f["id"])).expect("a new frame");
    let id = new["id"].as_str().expect("id").to_owned();
    app.wait_until("the Styles frame on the canvas", |a| node_of(a, &id).is_some());
    app.click_button("Fit to screen");
    id
}

fn announced(app: &AppHarness, text: &str) -> bool {
    app.all("status").iter().any(|s| s.name().is_some_and(|n| n.contains(text)))
}

/// The first call's result as text.
fn result_text(state: &ToolScenarioState) -> String {
    aiden_json::to_string(&state.results[0].1)
}

/// A token item in the entered frame: a button named "Change <token>, <value>" (S242).
fn item(app: &AppHarness, token: &str) -> Option<Node> {
    app.starting_with("button", &format!("Change {token},"))
}

fn named(app: &AppHarness, token: &str) -> String {
    item(app, token).and_then(|n| n.name().map(str::to_owned)).unwrap_or_else(|| panic!("no item for {token}"))
}

fn parts(app: &AppHarness, node: &Node) -> Vec<ElementInfo> {
    let prefix = format!("{}/", node.info.path);
    app.h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).collect()
}

fn near(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.6
}

/// ts: A, F, G, J. Add ▸ Styles frame shows every section, keeps one per page, tells fonts apart, and passes the accessibility audit
#[test]
fn a_f_g_j_add_styles_frame_shows_every_section() {
    on_big_stack(every_section);
}

fn every_section() {
    let mut app = AppHarness::launch(options());
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    seed_design_md(&workspace, ".");
    open_live_chat(&mut app, "Styles: add and show");
    app.wait_for_toasts_to_clear();
    let id = add_styles_frame(&mut app, None);
    let node_key = format!("frame-node-{id}");
    let frame = styles_frames(&app).remove(0);
    assert_eq!((frame["appRoot"].as_str(), frame["createdBy"].as_str()), (Some("."), Some("person")));
    let region_name = format!("Styles for {}", frame["title"].as_str().expect("title"));
    app.wait_until("the region", |a| a.role("region", &region_name).is_some());

    // A. The header names the file and its lint counts.
    app.wait_until("the header", |a| shows(a, node_of(a, &id), "1 error") && shows(a, node_of(a, &id), "DESIGN.md"));
    assert!(item(&app, "colors.accent").is_none(), "items are buttons only inside the entered frame");

    // Enter enters it: focus moves to its first section.
    let node = node_of(&app, &id).expect("the frame");
    app.h.click_node(&node);
    app.pump();
    app.h.focus(CANVAS_REGION_KEY);
    app.press("Enter");
    app.wait_until("the entered frame", |a| item(a, "colors.accent").is_some());
    assert!(app.h.focused().is_some_and(|k| k.starts_with(&format!("styles-item-{id}-"))), "{:?}", app.h.focused());

    // Colours: Light and Dark side by side with primary in both; the accent in the base grid.
    assert!(app.has_text("Light") && app.has_text("Dark"));
    assert!(named(&app, "colors.light.primary").to_lowercase().contains("#1a1c1e"));
    assert!(named(&app, "colors.dark.primary").to_lowercase().contains("#f5f5f5"));
    let light = item(&app, "colors.light.primary").unwrap().info.rect;
    let dark = item(&app, "colors.dark.primary").unwrap().info.rect;
    assert!((light[1] - dark[1]).abs() < 4.0 && light[0] < dark[0], "{light:?} {dark:?}");
    assert!(named(&app, "colors.accent").to_lowercase().contains("#3366ff"));

    // Typography: the body sample is set in sans-serif; the hostile family is refused and never applied.
    let sample = |a: &AppHarness, token: &str| {
        a.h.by_key(&format!("styles-type-sample-{token}")).and_then(|n| n.info.text_style).expect("the sample")
    };
    // sans-serif is the sans slot, the family the app's own headings draw in.
    let heading = app.all("heading").into_iter().find(|n| n.name() == Some("Typography")).expect("the heading");
    let sans = heading.info.text_style.expect("the heading's type").family;
    assert_eq!(sample(&app, "typography.body").family, sans);
    assert_eq!(sample(&app, "typography.body").size, 16.0);
    let hostile = named(&app, "typography.hostile");
    assert!(hostile.contains("Can't show this font family"), "{hostile}");
    assert_eq!(sample(&app, "typography.hostile").family, sans);

    // Rounded: a 48 px box with the 8 px radius. Spacing: a bar 16 px wide, right after its label.
    let rounded = item(&app, "rounded.md").expect("rounded.md");
    let scale = rounded.info.scale;
    assert!(
        parts(&app, &rounded)
            .iter()
            .any(|e| { near(e.rect[2], 48.0 * scale) && near(e.rect[3], 48.0 * scale) && near(e.radius, 8.0 * scale) })
    );
    assert!(texts_in(&app, &rounded).iter().any(|t| t.contains("8px")));
    let spacing = item(&app, "spacing.md").expect("spacing.md");
    let spacing_parts = parts(&app, &spacing);
    let bar = spacing_parts
        .iter()
        .find(|e| e.text.is_none() && near(e.rect[2], 16.0 * scale) && e.fill.a > 0.0)
        .expect("a 16 px bar");
    let label = spacing_parts.iter().find(|e| e.text.as_deref() == Some("spacing.md")).expect("the label");
    assert!(texts_in(&app, &spacing).iter().any(|t| t.contains("16px")));
    assert!(label.rect[0] - spacing.info.rect[0] < 24.0);
    assert!(bar.rect[0] > label.rect[0] && bar.rect[0] - label.rect[0] <= 200.0, "{bar:?} {label:?}");

    // Components: the background as a swatch, and the unresolved border as its reference text.
    assert!(named(&app, "components.button-primary.backgroundColor").to_lowercase().contains("#3366ff"));
    assert!(shows(&app, node_of(&app, &id), "{colors.missing}"));

    // Swatches have no border; a colour with alpha is drawn over an opaque checker, an opaque one isn't.
    let overlay = item(&app, "colors.overlay").expect("colors.overlay");
    assert!(overlay.name().is_some_and(|n| n.contains("with alpha")));
    let accent = item(&app, "colors.accent").expect("colors.accent");
    assert!(parts(&app, &overlay).iter().chain(&parts(&app, &accent)).all(|e| e.border_color.is_none()));
    let tiles = |node: &Node| -> Vec<f32> {
        parts(&app, node)
            .iter()
            .filter(|e| near(e.rect[2], 4.0 * scale) && near(e.rect[3], 4.0 * scale))
            .map(|e| e.fill.a)
            .collect()
    };
    let checker = tiles(&overlay);
    assert!(!checker.is_empty() && checker.iter().all(|a| *a >= 0.1), "{checker:?}");
    assert!(tiles(&accent).is_empty());
    assert!(
        parts(&app, &overlay).iter().any(|e| near(e.rect[2], 32.0 * scale) && e.fill.a >= 1.0),
        "the checker's base is opaque"
    );

    // Guidance: plain text, no link element, no markdown markers. Findings: the pinned linter's `motion` key.
    for text in [
        "Read the link for more, and keep it bold but calm.",
        "Do use the accent for one action per screen.",
        "token-like-ignored",
        "\"motion\" looks like a design-token map",
    ] {
        assert!(shows(&app, node_of(&app, &id), text), "{text}");
    }
    let frame_parts = parts(&app, &node_of(&app, &id).unwrap());
    assert!(frame_parts.iter().all(|e| e.role != "link"));
    assert!(!shows(&app, node_of(&app, &id), "**") && !shows(&app, node_of(&app, &id), "]("));

    // G. Fonts: the missing family says Not installed here; the generic and the refused one don't.
    assert!(named(&app, "typography.missing").contains("Not installed here"));
    assert!(!named(&app, "typography.body").contains("Not installed here"));
    assert!(!hostile.contains("Not installed here"));

    // J. Accessibility of the entered frame. Esc leaves it and hands focus to the frame's node.
    assert_eq!(audit_names(&app, &node_key), Vec::<String>::new());
    app.press("Escape");
    app.wait_until("the frame left", |a| item(a, "colors.accent").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(node_key.as_str()));

    // A. ⌘D on it says it's already here and copies nothing; selected, its body keeps the card surface.
    let node = node_of(&app, &id).expect("the frame");
    app.h.click_node(&node);
    app.pump();
    assert!(app.state().design_pane.shell.selection.contains(&id));
    let popover = aiden_desktop::hosts::kit(app.state()).0.popover;
    assert_eq!(app.role("region", &region_name).expect("the region").info.fill, popover);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("mod+d");
    app.wait_until("Already on this page", |a| announced(a, "Already on this page"));

    // A. The corner handle stops at 480 × 360.
    let box_ = node_of(&app, &id).expect("the frame").info.rect;
    let handle = app.h.by_key(&format!("resize-handle-corner-{id}")).expect("the corner handle").info.rect;
    let (x, y) = (handle[0] + handle[2] / 2.0, handle[1] + handle[3] / 2.0);
    app.h.rt.pointer_move(x, y);
    app.h.rt.pointer_down(x, y);
    app.pump();
    for step in 1..=12 {
        let part = step as f32 / 12.0;
        app.h.rt.pointer_move(x - box_[2] * part, y - box_[3] * part);
        app.pump();
    }
    app.h.rt.pointer_up(x - box_[2], y - box_[3]);
    app.pump();
    poll_until(&mut app, 15, "the smallest size", |a| {
        let frames = styles_frames(a);
        frames.len() == 1
            && frames[0]["id"] == id.as_str()
            && frames[0]["w"].as_f64() == Some(480.0)
            && frames[0]["h"].as_f64() == Some(360.0)
    });
    app.click_button("Fit to screen");

    // F. Add ▸ Styles frame again shows the one already here.
    app.click_button("Add");
    app.click_role("menuitem", "Styles frame");
    app.wait_until("Showing", |a| announced(a, "Showing "));
    let ids =
        |a: &AppHarness| styles_frames(a).iter().map(|f| f["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(ids(&app), std::slice::from_ref(&id));

    // F. Aiden's canvas_place_frame answers already; canvas_read lists it with appRoot and nothing from the file.
    let place = json!({ "kind": "styles", "title": "Styles", "appRoot": "." });
    let placed = turn(&mut app, "Styles test: place the Styles frame again.", &[("canvas_place_frame", place)]);
    let placed = result_text(&placed);
    assert!(placed.contains("already") && placed.contains(&id), "{placed}");
    assert_eq!(ids(&app), std::slice::from_ref(&id));
    let read = result_text(&turn(&mut app, "Styles test: read the canvas.", &[("canvas_read", json!({}))]));
    let flat = read.replace(['\\', ' '], "");
    assert!(read.contains(&id) && flat.contains("\"appRoot\":\".\""), "{read}");
    assert!(!read.to_lowercase().contains("#3366ff") && !read.contains("token-like-ignored"));
}

/// ts: B. Watch: an editor's save redraws the Styles frame within 2 s without reloading the canvas; deleting DESIGN.md shows the missing state and writing it back returns
#[test]
fn b_watch_an_editors_save_redraws_the_styles_frame() {
    on_big_stack(|| {
        let mut app = AppHarness::launch(options());
        let workspace = app.workspace_dir().to_path_buf();
        seed_fixture(&workspace, ".");
        seed_design_md(&workspace, ".");
        open_live_chat(&mut app, "Styles: watch");
        app.wait_for_toasts_to_clear();
        let id = add_styles_frame(&mut app, None);
        // Not entered, the frame draws its items as text.
        app.wait_until("the accent", |a| shows(a, node_of(a, &id), "#3366ff"));
        design_md_is_watched(&mut app);
        // A canvas that reloaded is a new shell, with its own stores, or a new session of its sync runtime.
        let canvas = |a: &AppHarness| {
            let shell = &a.state().design_pane.shell;
            (std::rc::Rc::as_ptr(&shell.stores.probes).addr(), shell.sync.active_session_id())
        };
        let opened = canvas(&app);
        assert!(opened.1.is_some());
        let stores = std::rc::Rc::clone(&app.state().design_pane.shell.stores.probes);

        edit_design_md(&workspace, "accent: \"#3366FF\"", "accent: \"#FF3366\"");
        poll_until(&mut app, 2, "the new accent", |a| shows(a, node_of(a, &id), "#ff3366"));
        assert!(!shows(&app, node_of(&app, &id), "#3366ff"));
        assert_eq!(canvas(&app), opened);

        std::fs::remove_file(workspace.join("DESIGN.md")).expect("remove DESIGN.md");
        poll_until(&mut app, 2, "the missing state", |a| shows(a, node_of(a, &id), "Draft DESIGN.md"));
        assert!(!shows(&app, node_of(&app, &id), "#ff3366"));
        seed_design_md(&workspace, ".");
        poll_until(&mut app, 2, "the file's values again", |a| shows(a, node_of(a, &id), "#3366ff"));
        assert!(!shows(&app, node_of(&app, &id), "Draft DESIGN.md"));
        assert_eq!(canvas(&app), opened);
        // Held until here, so no new canvas could have taken the same address.
        drop(stores);
    });
}

/// ts: Add ▸ Styles frame lists each app of a two-app workspace and places one frame per app
#[test]
fn add_styles_frame_lists_each_app_of_a_two_app_workspace_and_places_one_frame_per_app() {
    on_big_stack(|| {
        let mut app = AppHarness::launch(options());
        let workspace = app.workspace_dir().to_path_buf();
        std::fs::write(
            workspace.join("package.json"),
            "{\n  \"name\": \"two-apps\",\n  \"private\": true,\n  \"workspaces\": [\"apps/*\"]\n}",
        )
        .expect("root package.json");
        seed_fixture(&workspace, "apps/web");
        seed_fixture(&workspace, "apps/docs");
        std::fs::write(
            workspace.join("apps/docs/package.json"),
            r#"{
  "name": "design-live-docs-fixture",
  "private": true,
  "type": "module",
  "scripts": { "dev": "vite" },
  "devDependencies": {
    "@vitejs/plugin-react": "^6.0.1",
    "react": "^19.1.1",
    "react-dom": "^19.1.1",
    "vite": "^8.0.2"
  }
}"#,
        )
        .expect("docs package.json");
        link_node_modules(&workspace);
        seed_design_md(&workspace, "apps/web");
        open_design_chat(&mut app, "Styles: two apps");

        app.click_button("Add");
        app.click_role("menuitem", "Styles frame");
        for root in ["apps/web", "apps/docs"] {
            app.wait_until(root, |a| a.all("menuitem").iter().any(|i| i.name().is_some_and(|n| n.contains(root))));
        }
        app.press("Escape");
        app.press("Escape");

        let web = add_styles_frame(&mut app, Some("apps/web"));
        let docs = add_styles_frame(&mut app, Some("apps/docs"));
        let placed: Vec<_> = styles_frames(&app)
            .iter()
            .map(|f| (f["id"].as_str().unwrap().to_owned(), f["appRoot"].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(placed, [(web.clone(), "apps/web".to_owned()), (docs.clone(), "apps/docs".to_owned())]);
        let regions = app.all("region");
        assert_eq!(regions.iter().filter(|r| r.name().is_some_and(|n| n.starts_with("Styles for "))).count(), 2);
        // apps/web has its DESIGN.md; apps/docs has none.
        app.wait_until("the web accent", |a| shows(a, node_of(a, &web), "#3366ff"));
        app.wait_until("the docs draft", |a| shows(a, node_of(a, &docs), "Draft DESIGN.md"));
        assert!(!shows(&app, node_of(&app, &web), "Draft DESIGN.md"));
    });
}

/// ts: E. Entering the frame and pressing a token adds a Change chip once; Draft DESIGN.md adds a draft chip beside it
#[test]
fn e_token_and_draft_chips_come_from_the_entered_frame_and_go_with_the_message() {
    on_big_stack(token_and_draft_chips);
}

fn chips(app: &AppHarness, name: &str) -> usize {
    app.all("listitem").iter().filter(|i| i.name() == Some(name)).count()
}

/// The chip's `title` attribute.
fn chip_title(app: &AppHarness, name: &str) -> Option<String> {
    app.all("listitem").into_iter().find(|i| i.name() == Some(name))?.info.help
}

/// Every model request whose body holds `prompt`, as one text without escapes or spaces.
fn sent_with(app: &AppHarness, prompt: &str) -> String {
    app.provider
        .requests()
        .iter()
        .map(|r| format!("{:?}", r.body).replace('\\', ""))
        .filter(|body| body.contains(prompt))
        .collect::<String>()
        .replace(' ', "")
}

fn app_phase(app: &AppHarness) -> Option<DesignAppPhase> {
    app.state().design_pane.shell.apps_snapshot().apps.iter().find(|a| a.app_root == ".").map(|a| a.phase)
}

/// `setRootApp`: stops or starts the root app with the status chip's Stop and Start.
fn set_root_app(app: &mut AppHarness, on: bool) {
    choose(app, if on { "Start" } else { "Stop" });
    if on {
        poll_until(app, 30, "the Run card or the app", |a| a.button("Allow").is_some() || running(a));
        if app.button("Allow").is_some() {
            app.click_button("Allow");
        }
    }
    let wanted = if on { DesignAppPhase::Running } else { DesignAppPhase::Stopped };
    poll_until(app, 90, "the app's phase", |a| app_phase(a) == Some(wanted));
}

/// The titles of the saved App frames with their ids.
fn app_frame_id(app: &AppHarness, title: &str) -> String {
    let frame = saved_frames(app).into_iter().find(|f| f["kind"] == "app" && f["title"] == title);
    frame.expect("the app frame")["id"].as_str().expect("id").to_owned()
}

fn canvas_read(app: &mut AppHarness, prompt: &str) -> String {
    result_text(&turn(app, prompt, &[("canvas_read", json!({}))]))
}

fn enter(app: &mut AppHarness, id: &str) {
    let node = node_of(app, id).expect("the frame");
    app.h.click_node(&node);
    app.pump();
    app.h.focus(CANVAS_REGION_KEY);
    app.press("Enter");
}

fn token_and_draft_chips() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    seed_design_md(&workspace, ".");
    open_live_chat(&mut app, "Styles: token chip");
    app.wait_for_toasts_to_clear();
    let id = add_styles_frame(&mut app, None);

    app.wait_until("the accent", |a| shows(a, node_of(a, &id), "#3366ff"));
    enter(&mut app, &id);
    app.wait_until("the entered frame", |a| item(a, "colors.accent").is_some());
    let accent = item(&app, "colors.accent").and_then(|n| n.info.key).expect("the accent's key");
    for _ in 0..12 {
        if app.h.focused().as_deref() == Some(accent.as_str()) {
            break;
        }
        app.press("Right");
    }
    assert_eq!(app.h.focused().as_deref(), Some(accent.as_str()));
    app.press("Enter");
    app.wait_until("the token chip", |a| chips(a, "Change colors.accent") == 1);
    let title = chip_title(&app, "Change colors.accent").map(|t| t.to_lowercase());
    assert_eq!(title.as_deref(), Some("change colors.accent · now #3366ff · design.md"));
    assert!(app.button("Remove Change colors.accent").is_some());
    // Again: it's already there.
    app.press("Enter");
    app.wait_until("already", |a| announced(a, "Already in your message"));
    assert_eq!(chips(&app, "Change colors.accent"), 1);

    // The file goes; entering the missing state puts focus on Draft DESIGN.md.
    app.press("Escape");
    std::fs::remove_file(workspace.join("DESIGN.md")).expect("remove DESIGN.md");
    poll_until(&mut app, 5, "the missing state", |a| shows(a, node_of(a, &id), "Draft DESIGN.md"));
    // The home page defines no root variables, and the frame says so rather than drawing nothing.
    poll_until(&mut app, 15, "no variables", |a| shows(a, node_of(a, &id), "No CSS variables on this page."));
    enter(&mut app, &id);
    app.wait_until("Draft DESIGN.md focused", |a| {
        a.h.focused_node().is_some_and(|n| n.name() == Some("Draft DESIGN.md"))
    });
    app.press("Enter");
    app.wait_until("the draft chip", |a| chips(a, "Draft DESIGN.md") == 1);
    assert_eq!(chip_title(&app, "Draft DESIGN.md").as_deref(), Some("Draft DESIGN.md · Write DESIGN.md"));
    app.wait_until("the composer", |a| a.h.focused().as_deref() == Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
    assert_eq!(chips(&app, "Change colors.accent"), 1);

    let prompt = "Styles test: change the accent and draft.";
    turn(&mut app, prompt, &[]);
    let sent = sent_with(&app, prompt);
    for part in ["\"kind\":\"token\"", "\"token\":\"colors.accent\"", "\"kind\":\"draft\""] {
        assert!(sent.contains(part), "{part} in {sent}");
    }
    assert_eq!(chips(&app, "Draft DESIGN.md") + chips(&app, "Change colors.accent"), 0);
}

/// ts: C. Without a DESIGN.md the frame lists the live page's CSS variables, says to start the app when it's stopped, and Draft DESIGN.md sends a draft entry
#[test]
fn c_without_a_design_md_the_frame_lists_the_live_pages_variables() {
    on_big_stack(live_variables);
}

fn live_variables() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_fixture(app.workspace_dir(), ".");
    open_live_chat(&mut app, "Styles: no DESIGN.md");
    // The fixture's /tokens route sets its variables on :root. It goes left of the page's home
    // frame, top-aligned, so it's first in reading order.
    let mut place = json!({ "kind": "app", "title": "/tokens", "route": "/tokens", "scale": 0.25 });
    if let Some(home) = saved_frames(&app).into_iter().find(|f| f["kind"] == "app") {
        place["nextTo"] = json!({ "frameId": home["id"], "side": "left" });
    }
    turn(&mut app, "Styles test: put the tokens route on the canvas.", &[("canvas_place_frame", place)]);
    app.click_button("Fit to screen");
    let tokens = app_frame_id(&app, "/tokens");
    wait_page_text(&mut app, &tokens, "#tokens-title", "Tokens", 30);
    app.wait_for_toasts_to_clear();
    let id = add_styles_frame(&mut app, None);

    // The header names the live frame the variables come from, by its title.
    let header = "From the running app's CSS variables (/tokens)";
    poll_until(&mut app, 15, "the live header", |a| {
        shows(a, node_of(a, &id), header) && shows(a, node_of(a, &id), "--color-primary")
    });
    for text in ["#1b1c1e", "--spacing-md", "16px", "Draft DESIGN.md"] {
        assert!(shows(&app, node_of(&app, &id), text), "{text}");
    }
    // Drawn, but a button only once the frame is entered.
    assert!(app.button("Draft DESIGN.md").is_none());

    // The app stopped: the start-the-app line instead.
    set_root_app(&mut app, false);
    poll_until(&mut app, 15, "the start-the-app line", |a| {
        shows(a, node_of(a, &id), "Start the app and show one of its pages to see its CSS variables.")
    });
    assert!(!shows(&app, node_of(&app, &id), "--color-primary"));

    // Entering puts focus on Draft DESIGN.md; it adds a draft chip and moves to the composer.
    enter(&mut app, &id);
    app.wait_until("Draft DESIGN.md focused", |a| {
        a.h.focused_node().is_some_and(|n| n.name() == Some("Draft DESIGN.md"))
    });
    app.press("Enter");
    app.wait_until("the draft chip", |a| chips(a, "Draft DESIGN.md") == 1);
    app.wait_until("the composer", |a| a.h.focused().as_deref() == Some(aiden_desktop::view::COMPOSER_INPUT_KEY));
    let prompt = "Styles test: draft it from the chip.";
    turn(&mut app, prompt, &[]);
    let sent = sent_with(&app, prompt);
    for part in ["<attached-design-elements>", "\"kind\":\"draft\"", "\"target\":\"DESIGN.md\""] {
        assert!(sent.contains(part), "{part} in {sent}");
    }
    assert_eq!(chips(&app, "Draft DESIGN.md"), 0);
}

/// `seedRuntimeRootStyle`: root variables that exist only while the page runs. Every name and value
/// is built from pieces, so the on-disk style scan can't read them.
fn seed_runtime_root_style(workspace: &std::path::Path) {
    let main = workspace.join("src/main.tsx");
    let mut text = std::fs::read_to_string(&main).expect("main.tsx");
    text.push_str(
        r##"
{
  const runtimeRoot = document.createElement("style");
  runtimeRoot.textContent = ":root { " + ["--radius-" + "md: 8px", "--spacing-" + "md: 16px", "--color-" + "live: #12" + "3456"].join("; ") + " }";
  document.head.append(runtimeRoot);
}
"##,
    );
    std::fs::write(main, text).expect("main.tsx");
}

/// Whether the draft has the three values only the running page holds: `rounded.md`, `spacing.md`
/// and the `live` colour.
fn from_page(result: &str) -> (bool, bool, bool) {
    let text = result.replace("\\\\n", "\n").replace("\\n", "\n").replace('\\', "");
    let in_section = |section: &str, entry: &[&str]| {
        let mut inside = false;
        text.lines().any(|line| {
            if !line.starts_with(' ') {
                inside = line.trim_end() == format!("{section}:");
            }
            inside && entry.contains(&line.trim().replace('"', "").as_str())
        })
    };
    (
        in_section("rounded", &["md: 8px"]),
        in_section("spacing", &["md: 16px"]),
        text.lines().any(|line| line.trim().replace(['"', '\''], "") == "live: #123456"),
    )
}

/// ts: D. A draft reads the running app's root variables, and the turn that writes it places one Styles frame on the chat's page
#[test]
fn d_a_draft_reads_the_running_apps_variables_and_places_one_styles_frame() {
    on_big_stack(draft_from_the_page);
}

fn draft_from_the_page() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    seed_runtime_root_style(&workspace);
    open_live_chat(&mut app, "Styles: draft");
    app.wait_for_toasts_to_clear();
    let draft = ("design_system", json!({ "action": "draft", "appRoot": "." }));
    // Any written DESIGN.md counts; the fake model can't echo the draft back, so it writes the fixture's.
    let content = std::fs::read_to_string(fixture().join("design-md/DESIGN.styles.md")).expect("the fixture's file");
    let write = ("write_file", json!({ "path": "DESIGN.md", "content": content }));

    // The app stopped: the same draft comes from the style files alone, and nothing is placed.
    set_root_app(&mut app, false);
    let stopped = turn(&mut app, "Styles test: draft with the app stopped.", std::slice::from_ref(&draft));
    let stopped = result_text(&stopped);
    assert_eq!(from_page(&stopped), (false, false, false), "{stopped}");
    // A written draft's frame is placed at its turn's end; a later turn's answer comes after that.
    canvas_read(&mut app, "Styles test: read the canvas after the stopped draft.");
    let none = styles_frames(&app);
    assert!(none.is_empty(), "{none:?}; DESIGN.md exists: {}", workspace.join("DESIGN.md").exists());

    // Running: the draft has all three, and the written draft places one Styles frame on the chat's page.
    set_root_app(&mut app, true);
    let prompt = "Styles test: draft with the app running, then write it.";
    let answer = result_text(&turn(&mut app, prompt, &[draft.clone(), write.clone()]));
    assert_eq!(from_page(&answer), (true, true, true), "{answer}");
    poll_until(&mut app, 15, "the Styles frame", |a| styles_frames(a).len() == 1);
    let placed = styles_frames(&app).remove(0);
    let chat = chat_id(&app);
    let page = saved_canvas(&app).expect("canvas")["chatPages"][&chat].clone();
    assert!(page.is_string());
    assert_eq!((&placed["appRoot"], &placed["createdBy"], &placed["pageId"]), (&json!("."), &json!("aiden"), &page));
    app.wait_until("the region", |a| a.starting_with("region", "Styles for ").is_some());

    // A second identical turn (the file removed so the draft runs again) adds none.
    std::fs::remove_file(workspace.join("DESIGN.md")).expect("remove DESIGN.md");
    turn(&mut app, "Styles test: draft and write it once more.", &[draft, write]);
    let after = canvas_read(&mut app, "Styles test: read the canvas after the second draft.");
    assert!(after.contains(placed["id"].as_str().expect("id")), "{after}");
    let ids: Vec<Value> = styles_frames(&app).iter().map(|f| f["id"].clone()).collect();
    assert_eq!(ids, std::slice::from_ref(&placed["id"]));
}

/// Opens Layers in the side panel, and the names it lists.
fn open_layers(app: &mut AppHarness) {
    if app.role("complementary", "Side panel").is_none() {
        app.click_button("Show side panel");
    }
    app.click_role("radio", "Layers");
    app.wait_until("the Layers list", |a| a.role("list", "Layers").is_some());
}

fn layer_names(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.role("list", "Layers") else { return Vec::new() };
    app.within(&list.info.path, "button")
        .iter()
        .filter(|n| n.key().starts_with("design-layer-name-"))
        .filter_map(|n| n.name().map(str::to_owned))
        .collect()
}

/// ts: H, I. A window reload keeps the watch and the live frames; with live apps off the stored frame is neither drawn, listed nor read, and comes back with them on
#[test]
fn h_i_a_reload_keeps_the_watch_and_live_apps_off_hides_the_stored_frame() {
    on_big_stack(reload_and_flag);
}

fn reload_and_flag() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    seed_design_md(&workspace, ".");
    open_live_chat(&mut app, "Styles: reload and flag");
    place_apps(&mut app, &[("Home", "/")], "Styles test: put home on the canvas.");
    let home = app_frame_id(&app, "Home");
    wait_page_text(&mut app, &home, "#site-footer", "Made with the fixture", 30);
    app.wait_for_toasts_to_clear();
    let id = add_styles_frame(&mut app, None);
    let title = styles_frames(&app).remove(0)["title"].as_str().expect("title").to_owned();
    let homes = |a: &AppHarness| {
        let pages = &a.state().design_pane.pages;
        let live = saved_frames(a).iter().filter(|f| f["kind"] == "app" && f["title"] == "Home").count();
        (live, a.all("group").iter().filter(|g| g.name() == Some("Home")).count(), pages.tab_id(&home).is_some())
    };

    // I. `page.reload()`: the window's canvas goes and mounts again over the same running main side.
    // The canvas comes back with one live Home frame, and an edit still redraws the frame.
    let stores = std::rc::Rc::clone(&app.state().design_pane.shell.stores.probes);
    app.h.update(|s, tx| {
        s.design_pane.sync_canvas_host(None, None, 0, tx);
        assert!(!s.design_pane.shell.mounted, "the window's canvas is gone");
    });
    poll_until(&mut app, 30, "the canvas again", |a| {
        let shell = &a.state().design_pane.shell;
        shell.mounted && !std::rc::Rc::ptr_eq(&shell.stores.probes, &stores)
    });
    drop(stores);
    poll_until(&mut app, 20, "the Styles frame again", |a| shows(a, node_of(a, &id), "#3366ff"));
    wait_page_text(&mut app, &home, "#site-footer", "Made with the fixture", 30);
    assert_eq!(homes(&app), (1, 1, true));
    edit_design_md(&workspace, "accent: \"#3366FF\"", "accent: \"#FF3366\"");
    poll_until(&mut app, 5, "the new accent", |a| shows(a, node_of(a, &id), "#ff3366"));
    assert_eq!(homes(&app), (1, 1, true));

    // Layers lists it while live apps are on.
    open_layers(&mut app);
    poll_until(&mut app, 10, "the Styles layer", |a| layer_names(a).contains(&title));

    // H. Live apps off: no Add item, the frame isn't drawn or in Layers, and canvas_read leaves it out.
    let on = app.options().env_vars.clone();
    let mut off = on.clone();
    off.push(("AIDEN_DESIGN_LIVE".to_owned(), "0".to_owned()));
    let mut app = app.relaunch_with_env(off);
    use_real_engine(&mut app);
    app.resize((1440.0, 900.0));
    poll_until(&mut app, 20, "the design canvas", |a| helpers::canvas(a).is_some());
    poll_until(&mut app, 20, "the canvas's document", |a| !a.state().design_pane.shell.toolbar.doc.frames.is_empty());
    app.click_button("Fit to screen");
    assert!(node_of(&app, &id).is_none());
    assert!(app.starting_with("region", "Styles for ").is_none());
    app.click_button("Add");
    app.wait_until("the Add menu", |a| !a.all("menuitem").is_empty());
    assert!(app.all("menuitem").iter().all(|i| !i.name().is_some_and(|n| n.contains("Styles frame"))));
    app.press("Escape");
    open_layers(&mut app);
    poll_until(&mut app, 10, "the other layers", |a| !layer_names(a).is_empty());
    assert!(!layer_names(&app).contains(&title));
    let frames = saved_frames(&app);
    let stored = frames.iter().find(|f| f["id"] == id.as_str()).expect("the stored frame is kept");
    let read = canvas_read(&mut app, "Styles test: read the canvas with live apps off.");
    assert!(!read.contains(&id), "{read}");
    for frame in frames.iter().filter(|f| f["kind"] != "styles" && f["pageId"] == stored["pageId"]) {
        assert!(read.contains(frame["id"].as_str().expect("id")), "canvas_read still lists {}", frame["title"]);
    }

    // On again: the frame is back.
    let mut app = app.relaunch_with_env(on);
    app.resize((1440.0, 900.0));
    poll_until(&mut app, 20, "the design canvas", |a| helpers::canvas(a).is_some());
    poll_until(&mut app, 20, "the canvas's document", |a| !a.state().design_pane.shell.toolbar.doc.frames.is_empty());
    app.click_button("Fit to screen");
    app.wait_until("the Styles frame back", |a| {
        node_of(a, &id).is_some() && a.starting_with("region", "Styles for ").is_some()
    });
}
