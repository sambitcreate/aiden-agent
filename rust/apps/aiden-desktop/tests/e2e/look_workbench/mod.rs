//! The workbench beside the chat, drawn by the running app: the states of the reference stories
//! `rust/tools/reference-shots/stories/workbench/*`, which show main's screens (Electron v0.75.0).
//! With `AIDEN_SNAP_DIR` set each state is also written as `<story>-<theme>.png`, for a person to
//! compare with main's picture. The checks are the parts of the layout that carry meaning.

use std::path::Path;
use std::process::Command;

use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_desktop::environment_ui::{EnvironmentTab, QV_CARD_CHANGES_KEY, QV_CARD_ENV_KEY};
use aiden_desktop::git_review_ui::{COMMIT_DIALOG_KEY, PUSH_DIALOG_KEY, REVIEW_FILE_ROW_PREFIX};
use aiden_desktop::quick_view::{QUICK_VIEW_GIT_ACTION_KEY, QUICK_VIEW_TOGGLE_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

const APP_BEFORE: &str = "import { connect } from \"./net\";\nimport { retry } from \"./old/legacy\";\n\nexport async \
                          function main(): Promise<void> {\n  const socket = await connect(\"localhost\", 8080);\n  \
                          socket.on(\"message\", (text) => {\n    console.log(text);\n  });\n}\n";
const APP_AFTER: &str = "import { connect } from \"./net\";\nimport { retry } from \"./retry\";\nimport { log } from \
                         \"./log\";\n\nexport async function main(): Promise<void> {\n  const socket = await retry(() \
                         => connect(\"localhost\", 8080), { attempts: 5 });\n  socket.on(\"message\", (text) => {\n    \
                         log.info(text);\n  });\n}\n";
const RETRY: &str = "// Limits of the retries.\nexport const MAX = 10;\n\nexport function wait(attempt: number): \
                     number {\n  return Math.min(2 ** attempt * 100, 30_000);\n}\n";

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// The five changed files of the reference stories, two commits ahead of `origin/main`.
fn changed_repository(dir: &Path) {
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().expect("its folder")).expect("make the folder");
        std::fs::write(path, text).expect("write the file");
    };
    git(dir, &["init", "-q", "-b", "main"]);
    write("README.md", "# Aiden\n\nA demo.\n");
    write("package.json", "{ \"name\": \"demo\" }\n");
    write("src/app.ts", APP_BEFORE);
    write("src/old/legacy.ts", &"export const old = 1;\n".repeat(40));
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "Fixture"]);
    let remote = dir.parent().expect("the profile root").join("look-remote.git");
    git(dir, &["init", "-q", "--bare", &remote.to_string_lossy()]);
    git(dir, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(dir, &["push", "-q", "-u", "origin", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "One"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "Two"]);
    write("README.md", "# Aiden\n\nA demo app.\n\nRun `npm start`.\n");
    write("src/app.ts", APP_AFTER);
    write("src/retry.ts", RETRY);
    write("docs/notes.md", "# Notes\n\n- Retry five times\n");
    std::fs::remove_file(dir.join("src/old/legacy.ts")).expect("remove the old file");
}

fn launch(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options.golden());
    changed_repository(app.workspace_dir());
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app
}

fn workspace() -> Options {
    Options { viewport: (1280.0, 800.0), ..Options::default().with_workspace("Aiden E2E workspace") }
}

/// Writes the state in both themes when `AIDEN_SNAP_DIR` is set.
pub(super) fn snap(app: &mut AppHarness, story: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).expect("the pictures' folder");
    app.h.hover_at(1.0, 799.0);
    for theme in [aiden_theme::AppearanceMode::Dark, aiden_theme::AppearanceMode::Light] {
        crate::git_review::set_theme(app, theme);
        for _ in 0..40 {
            app.pump();
        }
        drop(app.h.snap_to(Path::new(&dir).join(format!("{story}-{theme:?}.png").to_lowercase())));
    }
}

fn open(app: &mut AppHarness, tab: EnvironmentTab) {
    app.h.update(move |s, tx| s.open_environment_tab(tab, tx));
    for _ in 0..40 {
        app.pump();
    }
    the_selected_tab_shows(app);
}

/// The strip keeps the selected tool's tab in view, however it was opened (`WorkbenchTabStrip`).
fn the_selected_tab_shows(app: &AppHarness) {
    let strips = app.h.all_by_role("tablist");
    let selected = app.h.all_by_role("tab").into_iter().filter(|tab| tab.info.item_selected);
    let mut seen = 0;
    for tab in selected {
        let inside = |strip: &&aiden_e2e::Node| tab.info.path.starts_with(&format!("{}/", strip.info.path));
        let Some(strip) = strips.iter().find(inside) else { continue };
        let ([x, _, w, _], [left, _, room, _]) = (tab.info.rect, strip.info.rect);
        assert!(x >= left - 0.5 && x + w <= left + room + 0.5, "{:?} is outside {:?}", tab.info, strip.info.rect);
        seen += 1;
    }
    assert!(seen > 0, "no tab is selected");
}

/// The tools of the workbench that need nothing but a workspace with changes.
#[test]
fn the_workbench_tools_as_main_draws_them() {
    let mut app = launch(workspace());
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    snap(&mut app, "launcher");
    app.click_key(LAUNCHER_MORE_KEY);
    app.wait_until("all tools", |a| a.h.by_key("env-launch-subagents").is_some());
    snap(&mut app, "launcher-more");

    app.click_key("env-launch-review");
    app.wait_until("the changes", |a| a.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}src/app.ts")).is_some());
    app.wait_until("the first diff", |a| a.state().git.diff.is_some());
    snap(&mut app, "review");
    app.h.click(&format!("{REVIEW_FILE_ROW_PREFIX}src/app.ts"));
    app.wait_until("its diff", |a| a.state().git.diff.as_ref().is_some_and(|d| d.path == "src/app.ts"));
    snap(&mut app, "review-diff");

    open(&mut app, EnvironmentTab::Files);
    app.wait_until("the tree", |a| a.h.by_key("file-row-src").is_some());
    snap(&mut app, "files");
    app.click_key("file-row-src");
    app.wait_until("the folder's files", |a| a.h.by_key("file-row-src/retry.ts").is_some());
    app.click_key("file-row-src/retry.ts");
    app.wait_until("the editor", |a| a.h.by_key(aiden_desktop::environment_ui::FILE_EDITOR_KEY).is_some());
    snap(&mut app, "files-open");

    open(&mut app, EnvironmentTab::Context);
    snap(&mut app, "context");
    open(&mut app, EnvironmentTab::Artifacts);
    snap(&mut app, "artifacts-empty");
    open(&mut app, EnvironmentTab::Subagents);
    snap(&mut app, "subagents-empty");
    open(&mut app, EnvironmentTab::Browser);
    assert!(app.role("tab", "Browser").is_some(), "the Browser without a page has its tab");
    snap(&mut app, "browser-empty");
    open(&mut app, EnvironmentTab::Terminal);
    for _ in 0..200 {
        app.pump();
    }
    snap(&mut app, "terminal");
}

/// The Subagents tab with a helper at work, one that is done and one that failed.
#[test]
fn the_list_of_helpers_as_main_draws_it() {
    let mut app = launch(workspace());
    app.send("Help me plan the launch checklist.");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().expect("an open chat").to_owned();
    let story: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../parity/fixtures/workbench/stories/subagents.json"))
            .expect("the story");
    // The same moments as in the story, moved to now.
    let shift = app.state().now() - 1_764_000_100_000;
    for mut run in story["channels"]["subagents:list"].as_array().expect("its helpers").clone() {
        run["chatId"] = chat.clone().into();
        for time in ["startedAt", "updatedAt", "finishedAt"] {
            if let Some(at) = run[time].as_i64() {
                run[time] = (at + shift).into();
            }
        }
        let run = aiden_subagents::wire::parse_subagent_run_snapshot(&run).expect("a valid helper");
        let chat = chat.clone();
        app.h.update(move |s, _| {
            s.handle_subagents_event(aiden_desktop::subagents_ui::SubagentsEvent::Snapshot {
                chat_id: chat,
                snapshot: run,
            });
        });
    }
    open(&mut app, EnvironmentTab::Subagents);
    app.wait_until("the helpers", |a| a.h.by_key("subagent-usage-run-2").is_some());
    snap(&mut app, "subagents");
}

/// Quick View with its cards open, the Git menu and its two dialogs.
#[test]
fn quick_view_as_main_draws_it() {
    let mut app = launch(workspace());
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("the Changes card", |a| a.h.by_key(QV_CARD_CHANGES_KEY).is_some());
    snap(&mut app, "quick-view");
    app.click_key(QV_CARD_ENV_KEY);
    app.click_key(QV_CARD_CHANGES_KEY);
    app.wait_until("the Git row", |a| a.h.by_key(QUICK_VIEW_GIT_ACTION_KEY).is_some());
    snap(&mut app, "quick-view-open");
    app.click_key(QUICK_VIEW_GIT_ACTION_KEY);
    app.wait_until("the Git menu", |a| a.starting_with("menuitem", "Commit").is_some());
    snap(&mut app, "quick-view-commit");
    app.click_starting("menuitem", "Commit");
    app.wait_until("the Commit dialog", |a| a.h.by_key(COMMIT_DIALOG_KEY).is_some());
    snap(&mut app, "commit-dialog");
    app.press("Escape");
    app.wait_until("no Commit dialog", |a| a.h.by_key(COMMIT_DIALOG_KEY).is_none());
    app.click_key(QUICK_VIEW_GIT_ACTION_KEY);
    app.click_starting("menuitem", "Push");
    app.wait_until("the Push dialog", |a| a.h.by_key(PUSH_DIALOG_KEY).is_some());
    snap(&mut app, "push-dialog");
}

/// The canvas page of a reference story, with this chat in the place of the story's.
fn story_canvas(story: &str, chat_id: &str) -> aiden_design_core::schema::DesignCanvas {
    let story: serde_json::Value = serde_json::from_str(story).expect("the story");
    let doc = story["channels"]["designCanvas:get"].to_string().replace("scene-chat", chat_id);
    serde_json::from_str(&doc).expect("the story's canvas")
}

/// Words that are wider than the Styles card must wrap: nothing in it stands right of its edge.
fn stays_in_the_styles_card(app: &AppHarness) {
    let card = app.role("region", "Styles for Styles").expect("the Styles frame");
    let (right, inside) = (card.info.rect[0] + card.info.rect[2], format!("{}/", card.info.path));
    for part in app.h.elements().into_iter().filter(|e| e.path.starts_with(&inside)) {
        assert!(part.rect[0] + part.rect[2] <= right + 0.5, "{:?} {:?} leaves {right}", part.path, part.rect);
    }
}

fn show_canvas(app: &mut AppHarness, story: &'static str) {
    app.h.update(move |s, _| {
        let shell = &mut s.design_pane.shell;
        let doc = story_canvas(story, &shell.chat_id);
        shell.sync.change(std::rc::Rc::new(move |_| doc.clone()), true);
        shell.sync_effects();
        shell.show_page("p1");
    });
}

/// The design canvas: its tools, menus, side panel and comments.
#[test]
fn the_design_canvas_as_main_draws_it() {
    use aiden_feature_design_mode::panels::side_panel::DesignPanelTab;
    let mut app = launch(workspace());
    crate::design_mode::choose_workspace(&mut app, crate::design_mode::WORKSPACE_NAME);
    crate::design_mode::send_first_message(&mut app, "Help me plan the launch checklist.");
    crate::design_mode::type_slash_command(&mut app, "/design");
    app.wait_until("the empty canvas", |a| a.has_text("Ask Aiden to design something, or add a note."));
    app.wait_for_toasts_to_clear();
    snap(&mut app, "design-empty");

    show_canvas(&mut app, include_str!("../../../../../parity/fixtures/workbench/stories/design-frames.json"));
    app.wait_until("the waiting comments", |a| a.h.by_key(aiden_feature_composer::DESIGN_COMMENT_TRAY_KEY).is_some());
    stays_in_the_styles_card(&app);
    snap(&mut app, "design-frames");
    app.click_button("2 comments for Aiden");
    snap(&mut app, "design-frames-tray");
    show_canvas(&mut app, include_str!("../../../../../parity/fixtures/workbench/stories/design.json"));
    app.wait_until("the story's page", |a| a.button("Page: Launch page").is_some());
    snap(&mut app, "design");

    let show = |app: &mut AppHarness, story: &str, key: &str, open: &str| {
        app.click_key(key);
        app.wait_until(open, |a| a.h.by_key(open).is_some());
        snap(app, story);
        app.press("Escape");
        app.wait_until("it to close", |a| a.h.by_key(open).is_none());
    };
    show(&mut app, "design-page-menu", "page-picker-trigger", "page");
    show(&mut app, "design-shapes-menu", "design-toolbar-shapes", "design-toolbar-shapes-menu");
    show(&mut app, "design-add-menu", "design-toolbar-add", "design-toolbar-add-menu");
    app.click_key("canvas-zoom-minimap");
    app.wait_until("the overview", |a| a.h.by_key("design-minimap").is_some());
    snap(&mut app, "design-overview");
    app.click_key("canvas-zoom-minimap");

    app.click_button("All comments, 1 open");
    app.wait_until("the comments", |a| a.role("dialog", "All comments").is_some());
    snap(&mut app, "design-comments");
    app.press("Escape");
    app.wait_until("the comments to close", |a| a.role("dialog", "All comments").is_none());

    let select = |app: &mut AppHarness, id: &'static str, tab: Option<DesignPanelTab>| {
        app.h.update(move |s, _| {
            let shell = &mut s.design_pane.shell;
            shell.selection.clear();
            shell.selection.insert(id.to_owned());
            if let Some(tab) = tab {
                shell.panel.open = true;
                shell.panel.tab = tab;
            }
            shell.sync_effects();
        });
        app.pump();
    };
    select(&mut app, "f3", None);
    snap(&mut app, "design-note");
    select(&mut app, "f2", Some(DesignPanelTab::Properties));
    snap(&mut app, "design-shape");
    for (tab, story) in [
        (DesignPanelTab::Layers, "design-layers"),
        (DesignPanelTab::Code, "design-code"),
        (DesignPanelTab::Tweaks, "design-tweaks"),
        (DesignPanelTab::Consistency, "design-checks"),
    ] {
        select(&mut app, "f2", Some(tab));
        snap(&mut app, story);
    }
    // The canvas is narrower than its actions here; the panel's own button still closes it.
    let close = app.button("Hide side panel").expect("the panel's button");
    assert!(app.h.hittable(&close), "{:?}", close.info.rect);
    app.h.click_node(&close);
    app.wait_until("the panel to close", |a| a.button("Show side panel").is_some());
    app.click_key(aiden_feature_design_mode::panels::find::FIND_BUTTON_KEY);
    app.wait_until("the frames", |a| a.role("listbox", "Frames").is_some());
    snap(&mut app, "design-find");
    app.press("Escape");
    app.click_button("Present this page");
    app.wait_until("the presentation", |a| a.role("toolbar", "Presentation").is_some());
    snap(&mut app, "design-present");
}

/// A Styles frame with every section of a DESIGN.md. Nothing of it stands outside the card.
#[test]
fn a_styles_frame_as_main_draws_it() {
    let mut app = launch(Options { viewport: (1280.0, 2000.0), ..workspace() });
    let root = app.workspace_dir().to_path_buf();
    std::fs::write(root.join("package.json"), r#"{ "name": "demo", "devDependencies": { "vite": "^8.0.2" } }"#)
        .expect("write package.json");
    crate::design_live_styles::helpers::seed_design_md(&root, ".");
    crate::design_mode::choose_workspace(&mut app, crate::design_mode::WORKSPACE_NAME);
    crate::design_mode::send_first_message(&mut app, "Help me plan the launch checklist.");
    crate::design_mode::type_slash_command(&mut app, "/design");
    app.wait_until("the empty canvas", |a| a.has_text("Ask Aiden to design something, or add a note."));
    app.wait_for_toasts_to_clear();
    show_canvas(&mut app, include_str!("../../../../../parity/fixtures/workbench/stories/design-styles.json"));
    app.wait_until("the last section", |a| a.has_text("Findings"));
    stays_in_the_styles_card(&app);
    snap(&mut app, "design-styles");
}

/// The picker of component cards in a workspace with two apps. No app is started to list them.
#[test]
fn the_picker_of_component_cards_as_main_draws_it() {
    use aiden_feature_design_mode::panels::component_card_picker::{
        PICKER_APP_SELECT_KEY, PICKER_FILTER_KEY, picker_app_option_key,
    };
    let mut app = launch(workspace());
    let package = r#"{ "name": "demo", "dependencies": { "react": "^19.1.1" }, "devDependencies": { "vite": "^8.0.2" }, "scripts": { "dev": "vite" } }"#;
    let button = "export const Primary = () => null;\nexport const Disabled = () => null;\nexport const Loading = () \
                  => null;\nLoading.meta = { title: \"Waiting for an answer\" };\n";
    for (file, text) in [
        ("package.json", r#"{ "name": "demo", "private": true, "workspaces": ["apps/*"] }"#),
        ("apps/web/package.json", package),
        ("apps/web/vite.config.ts", "export default {};\n"),
        ("apps/web/src/Button.canvas.tsx", button),
        ("apps/web/src/Badge.canvas.tsx", "export const Count = () => null;\n"),
        ("apps/worker/package.json", package),
        ("apps/worker/vite.config.ts", "export default {};\n"),
    ] {
        let path = app.workspace_dir().join(file);
        std::fs::create_dir_all(path.parent().expect("its folder")).expect("make the folder");
        std::fs::write(path, text).expect("write the file");
    }
    crate::design_mode::choose_workspace(&mut app, crate::design_mode::WORKSPACE_NAME);
    crate::design_mode::send_first_message(&mut app, "Help me plan the launch checklist.");
    crate::design_mode::type_slash_command(&mut app, "/design");
    app.wait_until("the empty canvas", |a| a.has_text("Ask Aiden to design something, or add a note."));
    app.wait_for_toasts_to_clear();
    app.click_button("Add");
    app.click_role("menuitem", "Component cards…");
    app.wait_until("the cards", |a| a.role("listbox", "Component cards").is_some());
    snap(&mut app, "design-components");
    app.wait_until("the filter to have the focus", |a| a.h.focused().as_deref() == Some(PICKER_FILTER_KEY));
    // The other apps open over the rows under the select and push nothing down.
    let [_, filter_y, _, filter_h] = app.h.by_key(PICKER_FILTER_KEY).expect("the filter").info.rect;
    app.click_key(PICKER_APP_SELECT_KEY);
    app.wait_until("the apps", |a| a.h.by_key(&picker_app_option_key("apps/worker")).is_some());
    snap(&mut app, "design-components-apps");
    let first = app.h.by_key(&picker_app_option_key("apps/web")).expect("the first app").info.rect;
    assert!(first[1] < filter_y + filter_h, "{first:?}");
    // An app without cards offers to have them made.
    app.click_key(&picker_app_option_key("apps/worker"));
    app.wait_until("no cards", |a| a.has_text("No *.canvas.tsx files found in this app yet."));
    snap(&mut app, "design-components-none");
    app.click_button("Ask Aiden to create cards");
    app.wait_until("the picker to close", |a| a.role("dialog", "Add component cards").is_none());
    app.wait_until("the chip in the composer", |a| a.role("list", "Design elements for Aiden").is_some());
    snap(&mut app, "design-components-chip");
    // The chip stands in the message box and is a message on its own.
    let rect = |app: &AppHarness, key: &str| app.h.by_key(key).unwrap_or_else(|| panic!("{key}")).info.rect;
    let (chips, input) = (
        app.role("list", "Design elements for Aiden").expect("the chips").info.rect,
        rect(&app, aiden_feature_composer::COMPOSER_INPUT_KEY),
    );
    let bar = app.button("Send message").expect("Send, with only a chip").info.rect;
    assert!(chips[1] < input[1] && input[1] - chips[1] < 60.0, "chips {chips:?} input {input:?} send {bar:?}");
    app.click_button("Send message");
    app.wait_until("the message", |a| a.has_text("Please create component cards for this app."));
    app.wait_until("the chip to go", |a| a.role("list", "Design elements for Aiden").is_none());
}

/// The chat's context: the meter's details, the tab they open, and Quick View's card.
#[test]
fn the_context_of_a_chat_as_main_draws_it() {
    let mut app = launch(workspace());
    crate::design_mode::choose_workspace(&mut app, crate::design_mode::WORKSPACE_NAME);
    crate::design_mode::send_first_message(&mut app, "Help me plan the launch checklist.");
    app.wait_until("the meter", |a| a.h.by_key(aiden_feature_composer::METER_KEY).is_some());
    app.click_key(aiden_feature_composer::METER_KEY);
    app.wait_until("its details", |a| a.h.by_key("context-meter-details").is_some());
    // Ten tiles a side, each one hundredth of the window.
    let tile = |app: &AppHarness, n: usize| app.h.by_key(&format!("context-tile-{n}")).expect("a tile").info.rect;
    let (first, below) = (tile(&app, 0), tile(&app, 10));
    assert!((first[2] - first[3]).abs() < 0.6, "a tile is square: {first:?}");
    assert!((first[0] - below[0]).abs() < 0.6 && below[1] > first[1], "the eleventh starts the second row");
    snap(&mut app, "context-meter");

    app.click_button("View context details");
    app.wait_until("the Context tab", |a| a.h.by_key("chat-context-panel").is_some());
    assert!(app.h.by_key("context-meter-details").is_none(), "the details closed");
    assert!(app.has_text("Last activity"));
    snap(&mut app, "context-chat");

    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.click_key(&aiden_desktop::quick_view::QuickViewSectionId::Context.header_key());
    app.wait_until("the card's tiles", |a| a.h.by_key("context-tiles-grid").is_some());
    snap(&mut app, "quick-view-context");
}

/// Images: the empty home, the editor, the question before a paid request, the picture, its library
/// and viewer. Its pages have the window's full height: the chat's top bar is not over them.
#[test]
fn the_images_pages_as_main_draws_them() {
    use crate::create_images as images;
    let mut app = images::Studio::launch_with(Options { viewport: (1280.0, 800.0), ..Options::default() }.golden());
    app.finish_lm_studio_onboarding();
    images::open_images(&mut app);
    app.wait_until("the empty home", |a| a.has_text("No image workflows yet"));
    app.wait_for_toasts_to_clear();
    snap(&mut app, "images-empty");
    let header = app.h.by_key("images-header").expect("the page's own header").info.rect;
    assert!(header[1] < 1.0, "the header is at the window's top: {header:?}");
    assert!(app.h.by_key(ENVIRONMENT_TOGGLE_KEY).is_none(), "no chat top bar");

    images::starter_after_setup(&mut app, "A copper kettle on a wooden table");
    snap(&mut app, "images-editor-new");
    images::review_run(&mut app);
    snap(&mut app, "images-consent");
    images::generate(&mut app);
    images::wait_image(&mut app);
    snap(&mut app, "images-editor");
    app.click_role("tab", "History");
    app.pump();
    snap(&mut app, "images-history");

    images::open_images(&mut app);
    images::wait_text(&mut app, "images-workflows", "1 image");
    snap(&mut app, "images");
    app.click_role("tab", "All Images");
    app.wait_until("Today", |a| a.role("heading", "Today").is_some());
    snap(&mut app, "images-library");
    app.click_button("Image 1 of 1, Prompt to image: A copper kettle on a wooden table");
    app.wait_until("the viewer", |a| a.h.by_key("images-viewer").is_some());
    snap(&mut app, "images-viewer");
    images::click_inside(&mut app, "images-viewer", "Close");
    app.wait_until("the viewer to close", |a| a.h.by_key("images-viewer").is_none());
    app.click_role("tab", "Workflows");
    app.pump();
    images::ask_to_delete(&mut app);
    snap(&mut app, "images-delete");
    app.done();
}

/// Shows a browser tab in this state, without a page behind it.
fn show_browser_tab(app: &mut AppHarness, state: serde_json::Value) {
    app.h.update(move |s, _| {
        let mut shown = s.visible_browser_state();
        let mut tab = serde_json::json!({
            "id": "tab-1", "workspaceId": s.active_browser_workspace_id(), "profileId": "default",
            "selectedInChat": true, "url": "http://127.0.0.1:5173/", "title": "Launch page", "loading": false,
            "canGoBack": true, "canGoForward": false, "crashed": false, "audible": false, "muted": false,
            "viewport": { "mode": "fill", "width": 390, "height": 844 }, "appearance": "system", "zoom": 1.0,
            "recording": false, "agentControlling": false, "floating": false,
        });
        let fields = tab.as_object_mut().expect("a tab");
        if let Some(chat) = s.active_browser_chat_id() {
            fields.insert("presentationChatId".into(), chat.into());
        }
        fields.extend(state.as_object().expect("its state").clone());
        shown.active_tab_id = Some("tab-1".into());
        shown.tabs = vec![serde_json::from_value(tab).expect("a browser tab")];
        shown.revision += 1;
        s.accept_browser_snapshot(shown);
    });
    app.pump();
}

/// A browser tab with the size of a phone, and one whose page did not load.
#[test]
fn a_browser_page_in_a_device_size_and_one_that_failed_as_main_draws_them() {
    let mut app = launch(workspace());
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    open(&mut app, EnvironmentTab::Browser);
    let phone = serde_json::json!({ "viewport": { "mode": "responsive", "width": 390, "height": 844 } });
    show_browser_tab(&mut app, phone);
    app.wait_until("the size", |a| a.role("combobox", "Browser device preset").is_some());
    snap(&mut app, "browser-device");

    let failed = serde_json::json!({ "error": "This site can’t be reached. The connection was refused." });
    show_browser_tab(&mut app, failed);
    app.wait_until("the error", |a| a.has_text("This page could not be loaded"));
    snap(&mut app, "browser-error");
    let content = app.h.by_key("browser-content").expect("the page's place").center();
    let reload = app.button("Reload page").expect("Reload page").center();
    assert!((content.0 - reload.0).abs() < 2.0, "the error is in the middle: {content:?}, {reload:?}");
}
