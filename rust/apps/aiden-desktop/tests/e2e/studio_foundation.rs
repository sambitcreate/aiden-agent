//! port-of: tests/e2e/studio-foundation.spec.ts
//!
//! Drives the real desktop app (`AppHarness`). The TS checks that lazy `/assets/images-route` and
//! `canvas` chunks load only with a studio route have no Rust counterpart: the studio is linked
//! into the one binary, so these tests check that no studio view is mounted instead.

use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_shell_core::route::Route;

const ENVIRONMENT: &str = "Environment work surface";

fn path(app: &AppHarness) -> String {
    app.state().route().path()
}

/// `navigateTo`: drives the app's own router, which has no URL bar.
fn navigate_to(app: &mut AppHarness, to: &str) {
    let route = Route::parse(to);
    app.h.update(|s, _| {
        s.navigate(route);
        s.sync();
    });
    app.pump();
}

fn open_command_palette(app: &mut AppHarness) {
    app.press("mod+k");
    app.wait_until("the command palette", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
}

fn close_command_palette(app: &mut AppHarness) {
    app.press("Escape");
    app.wait_until("the command palette to close", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_none());
}

#[track_caller]
fn assert_palette_lacks(app: &mut AppHarness, command: &str) {
    app.fill(PALETTE_INPUT_KEY, command);
    let found = app.all("option").into_iter().any(|n| n.name().is_some_and(|n| n.contains(command)));
    assert!(!found, "the palette offers {command:?}");
}

/// A row in the Primary navigation.
fn nav_row(app: &AppHarness, name: &str) -> Option<aiden_rune_test::Node> {
    let nav = app.role("navigation", "Primary")?;
    app.within(&nav.info.path, "button").into_iter().find(|n| n.name() == Some(name))
}

fn nav_row_names(app: &AppHarness) -> Vec<String> {
    let nav = app.role("navigation", "Primary").expect("Primary navigation");
    app.within(&nav.info.path, "button").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect()
}

/// `aria-current="page"` on the Images row.
fn images_row_is_current(app: &AppHarness) -> bool {
    fn find(node: &serde_json::Value) -> bool {
        (node.get("key").and_then(serde_json::Value::as_str) == Some("nav-images")
            && node.get("current").and_then(serde_json::Value::as_str) == Some("page"))
            || node.get("children").and_then(serde_json::Value::as_array).is_some_and(|c| c.iter().any(find))
    }
    find(&app.h.a11y())
}

fn studio_mounted(app: &AppHarness) -> bool {
    ["images-studio-home", "images-workflow-detail", "design-canvas-root"].iter().any(|key| app.h.by_key(key).is_some())
}

/// The normal chat surface: an editable composer, and no studio canvas.
#[track_caller]
fn expect_home_chat(app: &mut AppHarness) {
    app.wait_until("the composer", |a| a.h.by_key(COMPOSER_INPUT_KEY).is_some());
    // The Rust home route is `/` with the draft chat open; the TS router spells it `/chat/<draft>`.
    assert!(matches!(app.state().route(), Route::Home | Route::Chat { .. }), "on {}", path(app));
    assert!(app.role("region", "Design canvas").is_none());
    assert!(app.role("region", "Images canvas").is_none());
    assert!(!studio_mounted(app));
}

/// ts: adds no studio rows, commands, chunks or routes
#[test]
fn adds_no_studio_rows_commands_chunks_or_routes() {
    // Design mode is on by default, so its kill switch turns it off here.
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_env("AIDEN_DESIGN_MODE", "0"));
    app.finish_lm_studio_onboarding();
    expect_home_chat(&mut app);

    assert!(nav_row(&app, "Scheduled").is_some());
    assert!(nav_row(&app, "Design").is_none());
    assert!(nav_row(&app, "Images").is_none());

    open_command_palette(&mut app);
    assert_palette_lacks(&mut app, "Open Design Studio");
    assert_palette_lacks(&mut app, "Open Create Images");
    close_command_palette(&mut app);

    // Startup never touched the studio asset store, so userData has no trace of it.
    assert!(!app.paths().user_data.join("studio-assets").exists());

    // Studio routes redirect to the home chat, whether or not they carry an id.
    for target in ["/design", "/design/project-1", "/images", "/images/workflow-1"] {
        navigate_to(&mut app, "/scheduled");
        assert_eq!(path(&app), "/scheduled");
        navigate_to(&mut app, target);
        expect_home_chat(&mut app);
        assert!(nav_row(&app, "Scheduled").is_some());
    }
}

/// ts: Images opens beside the sidebar, and Design Studio is gone
#[test]
fn images_opens_beside_the_sidebar_and_design_studio_is_gone() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            // Design Studio was removed; its old flag must change nothing.
            .with_env("AIDEN_EXPERIMENTAL_DESIGN_STUDIO", "1")
            .with_env("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.h.rt.pointer_move(1.0, 1.0);
    expect_home_chat(&mut app);

    // Startup opens the asset store, creating its database under userData.
    let database = app.paths().user_data.join("studio-assets").join("assets-v1.sqlite");
    app.wait_until("the studio asset database", |_| database.exists());

    if app.role("complementary", ENVIRONMENT).is_none() {
        app.click_key(aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY);
    }
    app.wait_until("the Environment work surface", |a| a.role("complementary", ENVIRONMENT).is_some());

    // Primary navigation sits above the workspace outline, in a fixed order.
    let names = nav_row_names(&app);
    assert_eq!(names[..3], ["New Agent", "New chat in…", "Scheduled"], "{names:?}");
    assert_eq!(names.last().map(String::as_str), Some("Images"), "{names:?}");
    assert!(nav_row(&app, "Design").is_none());
    let nav = app.role("navigation", "Primary").expect("Primary navigation").info.rect;
    let images = nav_row(&app, "Images").expect("Images row").info.rect;
    let workspaces = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("Workspaces"))
        .expect("the Workspaces heading")
        .rect;
    assert!(nav[1] + nav[3] <= workspaces[1], "nav {nav:?}, workspaces {workspaces:?}");
    assert!(images[1] < workspaces[1]);

    app.click_role("button", "Images");
    app.wait_until("the Images home", |a| a.has_text("No image workflows yet"));
    assert_eq!(path(&app), "/images");
    assert!(images_row_is_current(&app));
    assert!(app.role("navigation", "Primary").is_some(), "the sidebar stays");
    assert!(app.role("complementary", ENVIRONMENT).is_none(), "the workbench is suppressed");
    assert!(studio_mounted(&app), "the studio check can see the studio");

    // Back in a chat, the Environment workbench returns exactly as it was.
    app.click_button("New Agent");
    app.wait_until("the workbench returns", |a| a.role("complementary", ENVIRONMENT).is_some());

    // The palette opens Images and offers no Design Studio command.
    open_command_palette(&mut app);
    assert_palette_lacks(&mut app, "Open Design Studio");
    app.fill(PALETTE_INPUT_KEY, "Open Create Images");
    app.click_starting("option", "Open Create Images");
    app.wait_until("New from Starter", |a| a.button("New from Starter").is_some());
    assert_eq!(path(&app), "/images");

    // The detail route keeps its sidebar row selected.
    navigate_to(&mut app, "/images/workflow-1");
    app.wait_until("the missing workflow", |a| a.has_text("This workflow could not be opened"));
    assert_eq!(path(&app), "/images/workflow-1");
    assert!(images_row_is_current(&app));

    // A stale Design Studio link, with or without a project id, lands on the home chat.
    for stale in ["/design", "/design/project-1"] {
        navigate_to(&mut app, "/scheduled");
        assert_eq!(path(&app), "/scheduled");
        navigate_to(&mut app, stale);
        expect_home_chat(&mut app);
    }

    // Relaunching without the flags removes every trace.
    let mut app = app.relaunch_with_env(Vec::new());
    expect_home_chat(&mut app);
    assert!(nav_row(&app, "Scheduled").is_some());
    assert!(nav_row(&app, "Images").is_none());
    open_command_palette(&mut app);
    assert_palette_lacks(&mut app, "Open Create Images");
    close_command_palette(&mut app);
}
