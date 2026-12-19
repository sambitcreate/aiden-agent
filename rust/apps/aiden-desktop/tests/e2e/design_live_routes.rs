//! port-of: tests/e2e/design-live-routes.spec.ts
//!
//! The workspace is a copy of `tests/fixtures/design-live-routes` with the repo's `node_modules`
//! linked; its Vite dev server really runs. Aiden's writes are the fake model's `write_file` and
//! `edit_file` calls; the person's go through Add ▸ Page from app….
//!
//! The frames' pages run in the real browser engine, and `inside(page, title)` reads their DOM.
//!
//! Deviation: screenshots are not taken.

pub(crate) mod helpers;

use std::time::Duration;

use aiden_e2e::{AppHarness, ScriptedCall, Stopwatch, ToolScenario};
use serde_json::{Value, json};

use crate::design_live_styles::helpers::{
    chat_id, link_node_modules, on_big_stack, open_design_chat, open_live_chat, options, poll_until, running,
    saved_canvas, saved_frames, texts_in, turn, use_real_engine, wait_page_text,
};
use crate::design_mode::{choose_workspace, send_first_message, type_slash_command};
use helpers::{
    ROUTE_FILTER, app_routes_on, canvas_chord, clear_toasts, copy_fixture, frame_group, id_of, only_frame, open_picker,
    page_of, picker, route_options, seed_routes, select_frame, shows_heading, text_of,
};

const A_TITLE: &str = "Design the pricing app";
const SAVE_ERROR: &str = "The canvas couldn't save your latest changes.";
const ABOUT: &str =
    "export default function About() {\n  return (\n    <main>\n      <h1>About</h1>\n    </main>\n  );\n}\n";
const ABOUT_FILE: &str = "src/routes/about.tsx";

fn settle_for_a_second(app: &mut AppHarness) {
    let watch = Stopwatch::start();
    while !watch.passed(Duration::from_secs(1)) {
        app.pump();
        aiden_e2e::pause(Duration::from_millis(20));
    }
}

fn has_note(app: &AppHarness) -> bool {
    saved_frames(app).iter().any(|f| f["kind"] == "note")
}

fn menu_items(app: &AppHarness) -> Vec<String> {
    app.all("menuitem").iter().filter_map(|i| i.name().map(str::to_owned)).collect()
}

/// ts: entering design mode shows the app's home, and Add ▸ Page from app places a route once, undoably
#[test]
fn entering_design_mode_shows_the_apps_home_and_page_from_app_places_a_route_once_undoably() {
    on_big_stack(home_and_page_from_app);
}

fn home_and_page_from_app() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_routes(app.workspace_dir());
    open_live_chat(&mut app, A_TITLE);
    let page = page_of(&mut app);

    // D. A chat that wrote nothing enters on the app's home.
    poll_until(&mut app, 15, "the home frame", |a| app_routes_on(a, &page) == ["/"]);
    let home = only_frame(&mut app, "/");
    wait_page_text(&mut app, &id_of(&home), "#home-title", "Routes home", 30);

    // A. The Add menu offers a page of the app, once, beside the other kinds.
    app.click_button("Add");
    app.wait_until("the Add menu", |a| !a.all("menuitem").is_empty());
    assert_eq!(
        menu_items(&app),
        ["Group", "File\u{2026}", "Image\u{2026}", "Page from app\u{2026}", "Component cards\u{2026}", "Styles frame"]
    );
    assert!(!app.is_disabled("menuitem", "Page from app\u{2026}"));
    clear_toasts(&mut app);
    app.press("Escape");

    // The picker lists the app's files and canvas.json's filled route.
    open_picker(&mut app);
    poll_until(&mut app, 15, "the app's routes", |a| route_options(a).len() == 4);
    let mut listed = route_options(&app);
    listed.sort();
    assert_eq!(listed, ["/", "/blog/[slug]", "/blog/hello-world", "/pricing"]);
    assert!(app.has_text("From your app's files"));
    // A dynamic row comes filled with canvas.json's value, and a typed address gets its own row.
    app.fill(ROUTE_FILTER, "/blog");
    app.wait_until("the typed address's row", |a| route_options(a).iter().any(|o| o == "Go to /blog"));
    let slug = app.role("textbox", "slug").expect("the slug field");
    assert_eq!(slug.info.text.as_deref(), Some("hello-world"));

    // Enter adds the route the filter narrowed to, live, on this chat's page.
    app.fill(ROUTE_FILTER, "pri");
    app.press("Enter");
    poll_until(&mut app, 15, "the picker to close", |a| picker(a).is_none());
    let pricing = only_frame(&mut app, "/pricing");
    shows_heading(&mut app, &id_of(&pricing), "Pricing");
    poll_until(&mut app, 15, "both routes", |a| app_routes_on(a, &page) == ["/", "/pricing"]);
    assert_eq!(pricing["createdBy"], "person");

    // Adding it again finds the frame already there.
    helpers::add_route(&mut app, "pri");
    assert_eq!(app.all("group").iter().filter(|g| g.name() == Some("/pricing")).count(), 1);
    assert_eq!(app_routes_on(&app, &page), ["/", "/pricing"]);

    // ⌘Z takes it off, and saving that undo works: it isn't remembered as removed.
    canvas_chord(&mut app, "mod+z");
    app.wait_until("the frame to go", |a| frame_group(a, "/pricing").is_none());
    poll_until(&mut app, 15, "the saved undo", |a| app_routes_on(a, &page) == ["/"]);
    let removed = saved_canvas(&app).expect("canvas")["removedAppRoutes"].clone();
    assert!(removed.is_null() || removed == json!([]), "{removed}");
    // The next edit saves too.
    app.click_button("Note");
    poll_until(&mut app, 15, "the saved note", has_note);
    assert!(!app.has_text(SAVE_ERROR));
    app.press("Escape");
    app.press("Backspace");
    poll_until(&mut app, 15, "the note to go", |a| !has_note(a));

    // Variants of the home, labelled in their headers, and a phone-size frame.
    let home_id = id_of(&only_frame(&mut app, "/"));
    let variant = |title: &str, label: &str| json!({ "kind": "app", "route": "/", "title": title, "variantOf": home_id, "label": label, "duplicate": true });
    turn(
        &mut app,
        "Routes test: try two directions for the home and a phone pricing page.",
        &[
            ("canvas_update_frame", json!({ "id": home_id, "label": "Current" })),
            ("canvas_place_frame", variant("Home calm", "Calm")),
            ("canvas_place_frame", variant("Home bold", "Bold")),
            (
                "canvas_place_frame",
                json!({ "kind": "app", "route": "/pricing", "title": "Pricing phone", "device": "phone" }),
            ),
        ],
    );
    let after = saved_frames(&app);
    let variants: Vec<&Value> = after.iter().filter(|f| f["variantOf"] == home_id.as_str()).collect();
    let mut labels: Vec<&str> = variants.iter().filter_map(|f| f["label"].as_str()).collect();
    labels.sort_unstable();
    assert_eq!(labels, ["Bold", "Calm"]);
    let group = &after.iter().find(|f| f["id"] == home_id.as_str()).expect("home")["groupId"];
    assert!(group.is_string());
    assert!(variants.iter().all(|f| &f["groupId"] == group));
    let phone = after.iter().find(|f| f["title"] == "Pricing phone").expect("phone frame").clone();
    assert_eq!(phone["viewport"], json!({ "width": 390, "height": 844 }));
    app.wait_until("the variant labels", |a| {
        let Some(canvas) = a.role("region", "Design canvas") else { return false };
        let shown = texts_in(a, &canvas);
        ["Current", "Calm", "Bold"].iter().all(|label| shown.iter().any(|t| t == label))
    });
    app.click_button("Fit to screen");
    shows_heading(&mut app, &id_of(&phone), "Pricing");
}

/// ts: a route file Aiden writes lands live, edits reload it in place, and a removed route stays off
#[test]
fn a_route_file_aiden_writes_lands_live_edits_reload_it_in_place_and_a_removed_route_stays_off() {
    on_big_stack(written_routes);
}

fn written_routes() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_routes(app.workspace_dir());
    open_live_chat(&mut app, A_TITLE);
    let page = page_of(&mut app);
    poll_until(&mut app, 15, "the home frame", |a| app_routes_on(a, &page) == ["/"]);

    // B. A new route file is one live frame on the chat's page.
    turn(
        &mut app,
        "Routes test: write the about page.",
        &[("write_file", json!({ "path": ABOUT_FILE, "content": ABOUT }))],
    );
    poll_until(&mut app, 15, "the about frame", |a| app_routes_on(a, &page) == ["/", "/about"]);
    let about = only_frame(&mut app, "/about");
    shows_heading(&mut app, &id_of(&about), "About");
    assert_eq!(about["createdBy"], "aiden");
    clear_toasts(&mut app);

    // An edit of the same file changes the frame already there.
    let edit = |path: &str, old: &str, new: &str| {
        [("edit_file", json!({ "path": path, "old_string": old, "new_string": new }))]
    };
    turn(&mut app, "Routes test: retitle the about page.", &edit(ABOUT_FILE, "<h1>About</h1>", "<h1>About us</h1>"));
    shows_heading(&mut app, &id_of(&about), "About us");
    assert_eq!(app_routes_on(&app, &page), ["/", "/about"]);

    // C. A component isn't a route: nothing new lands, and the home shows the change.
    app.click_button("Fit to screen");
    turn(&mut app, "Routes test: change the banner.", &edit("src/components/Banner.tsx", "Spring sale", "Summer sale"));
    let home = id_of(&only_frame(&mut app, "/"));
    wait_page_text(&mut app, &home, "#banner", "Summer sale", 30);
    assert_eq!(app_routes_on(&app, &page), ["/", "/about"]);

    // F. The person takes /about off; Aiden editing it again doesn't bring it back.
    select_frame(&mut app, "/about");
    app.press("Backspace");
    poll_until(&mut app, 15, "/about to go", |a| app_routes_on(a, &page) == ["/"]);
    let removed = saved_canvas(&app).expect("canvas")["removedAppRoutes"].clone();
    assert!(removed.as_array().is_some_and(|r| r.contains(&json!(".\u{0}/about"))), "{removed}");
    turn(&mut app, "Routes test: tighten the about copy.", &edit(ABOUT_FILE, "About us", "About the team"));
    settle_for_a_second(&mut app);
    assert_eq!(app_routes_on(&app, &page), ["/"]);
    assert!(frame_group(&app, "/about").is_none());
}

/// Opens the saved chat titled `title` from the sidebar.
fn open_sidebar_chat(app: &mut AppHarness, title: &str) {
    let id = {
        let chats = &app.state().sidebar.chats;
        chats.iter().find(|c| c.title == title).map(|c| c.id.clone()).expect("the saved chat")
    };
    app.click_starting("button", title);
    app.wait_until("the chat to open", |a| a.state().open_chat_id() == Some(id.as_str()));
}

/// ts: E: a route chat A writes while chat B's canvas is on screen lands on A's page only
#[test]
fn e_a_route_chat_a_writes_while_chat_bs_canvas_is_on_screen_lands_on_as_page_only() {
    on_big_stack(written_in_the_background);
}

fn written_in_the_background() {
    const B_TITLE: &str = "Sketch the blog";
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    seed_routes(app.workspace_dir());
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    let design = |app: &mut AppHarness, title: &str| {
        choose_workspace(app, crate::design_mode::WORKSPACE_NAME);
        send_first_message(app, title);
        type_slash_command(app, "/design");
        app.wait_until("the design canvas", |a| a.role("region", "Design canvas").is_some());
        let card = |a: &AppHarness| a.button("Allow").is_some();
        poll_until(app, 30, "the Run app card", |a| card(a) || running(a));
        if card(app) {
            app.click_button("Allow");
        }
        poll_until(app, 90, "the running app", running);
        page_of(app)
    };
    let a_page = design(&mut app, A_TITLE);
    app.click_button("New Agent");
    let b_page = design(&mut app, B_TITLE);
    assert_ne!(a_page, b_page);
    poll_until(&mut app, 15, "B's home frame", |a| app_routes_on(a, &b_page) == ["/"]);

    // A's turn waits at the model while B's canvas comes back on screen.
    open_sidebar_chat(&mut app, A_TITLE);
    app.wait_until("A's canvas", |a| a.role("region", "Design canvas").is_some());
    let prompt = "Routes test: write the A page.";
    let arguments = json!({ "path": "src/routes/a.tsx", "content": ABOUT.replace("About", "Page A") });
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "write_file".to_owned(),
                arguments: aiden_json::parse(&arguments.to_string()).unwrap().as_object().cloned().unwrap(),
            }],
            final_text: "Done.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.provider.hold_completions();
    app.send(prompt);
    open_sidebar_chat(&mut app, B_TITLE);
    app.wait_until("B's canvas", |a| a.button(&format!("Page: {B_TITLE}")).is_some());
    app.provider.release_completions();
    poll_until(&mut app, 30, "A's turn", |_| scenario.state().completed);
    assert_eq!(scenario.state().error, None);

    poll_until(&mut app, 15, "/a on A's page", |a| app_routes_on(a, &a_page) == ["/", "/a"]);
    assert_eq!(app_routes_on(&app, &b_page), ["/"]);
    assert!(frame_group(&app, "/a").is_none());
}

/// ts: the picker chooses between two apps, and says when an app's only route is /
#[test]
fn the_picker_chooses_between_two_apps_and_says_when_an_apps_only_route_is_home() {
    on_big_stack(two_apps);
}

fn two_apps() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    std::fs::write(
        workspace.join("package.json"),
        "{\n  \"name\": \"two-apps\",\n  \"private\": true,\n  \"workspaces\": [\"apps/*\"]\n}",
    )
    .expect("root package.json");
    copy_fixture("design-live-routes", &workspace.join("apps/shop"));
    copy_fixture("design-live-app", &workspace.join("apps/site"));
    link_node_modules(&workspace);
    open_design_chat(&mut app, "Design the two apps");

    poll_until(&mut app, 15, "the workspace's apps", |a| {
        let snapshot = a.state().design_pane.shell.apps_snapshot();
        snapshot.candidates.len() + snapshot.apps.len() >= 2
    });
    open_picker(&mut app);
    poll_until(&mut app, 15, "the App choice", |a| a.role("combobox", "App").is_some());
    app.click_role("combobox", "App");
    let offered = |a: &AppHarness, name: &str| {
        a.h.elements()
            .iter()
            .any(|e| !e.inert && e.role.starts_with("menuitem") && e.label.as_deref().is_some_and(|l| l.contains(name)))
    };
    app.wait_until("both apps", |a| offered(a, "design-live-routes-fixture") && offered(a, "design-live-app-fixture"));
    let role = app
        .h
        .elements()
        .into_iter()
        .find(|e| {
            e.label.as_deref().is_some_and(|l| l.contains("design-live-app-fixture")) && e.role.starts_with("menuitem")
        })
        .map(|e| (e.role.to_string(), e.label.unwrap()))
        .expect("the site's item");
    app.click_role(&role.0, &role.1);
    poll_until(&mut app, 15, "the fallback line", |a| {
        picker(a).is_some_and(|d| text_of(a, &d).contains("Only / found: list routes in .aiden/canvas.json"))
    });
    assert_eq!(route_options(&app), ["/"]);
}

/// ts: G: the Add menu has no Page from app, and a route file Aiden writes places nothing
#[test]
fn g_the_add_menu_has_no_page_from_app_and_a_route_file_aiden_writes_places_nothing() {
    on_big_stack(live_off);
}

fn live_off() {
    let mut app = AppHarness::launch(options().with_env("AIDEN_DESIGN_LIVE", "0"));
    seed_routes(app.workspace_dir());
    open_design_chat(&mut app, A_TITLE);
    assert!(!chat_id(&app).is_empty());

    app.click_button("Add");
    app.wait_until("the Add menu", |a| !a.all("menuitem").is_empty());
    assert_eq!(menu_items(&app), ["Group", "File\u{2026}", "Image\u{2026}"]);
    app.press("Escape");

    turn(
        &mut app,
        "Routes test: write the about page with live apps off.",
        &[("write_file", json!({ "path": ABOUT_FILE, "content": ABOUT }))],
    );
    settle_for_a_second(&mut app);
    assert!(app.workspace_dir().join(ABOUT_FILE).is_file());
    assert!(!saved_frames(&app).iter().any(|f| f["kind"] == "app"));
    assert!(app.state().design_pane.shell.app_nodes.is_empty());
}
