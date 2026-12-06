//! port-of: tests/e2e/chat-top-bar.spec.ts

use std::path::Path;
use std::process::Command;

use aiden_core::Platform;
use aiden_desktop::environment_ui::{
    FILE_EDITOR_KEY, FILE_REFRESH_KEY, FILE_SAVE_KEY, TOOLS_SURFACE_KEY, WS_SETTINGS_ACCESS_KEY, WS_SETTINGS_DONE_KEY,
};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_json::Value;
use aiden_shell::host::TopBarToolTab;
use aiden_shell::split::FORWARD_KEY;
use aiden_shell::top_bar::{
    CHIP_KEY, ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY, TERMINAL_TOGGLE_KEY, TITLE_KEY, TOOL_BUTTONS_KEY,
    TOOLS_MENU_KEY, tool_button_key,
};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").arg("-C").arg(dir).args(args).status().expect("git command should run");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn init_git_repo(dir: &Path) {
    let status = Command::new("git").args(["init", "-b", "main"]).arg(dir).status().expect("git init");
    assert!(status.success());
    git(
        dir,
        &["-c", "user.email=e2e@example.com", "-c", "user.name=Aiden E2E", "commit", "--allow-empty", "-m", "init"],
    );
}

fn rect_of(app: &AppHarness, key: &str) -> Option<[f32; 4]> {
    app.h.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
}

fn key_has_state(app: &AppHarness, key: &str, state: &str) -> bool {
    let Some(node) = app.h.by_key(key) else { return false };
    let Some(name) = node.name() else { return false };
    app.has_state(node.info.role, name, state)
}

fn start_persisted_chat(app: &mut AppHarness) {
    app.fill(COMPOSER_INPUT_KEY, "Top bar check");
    app.click_button("Send message");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    app.pump();
}

/// ts: a plain folder gets folder actions but no Git-only ones
#[test]
fn a_plain_folder_gets_folder_actions_but_no_git_only_ones() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Draft offers the workspace bar with its workspace picker trigger and no PR chip.
    assert!(app.role("group", "Composer workspace bar").is_some());
    assert!(app.h.by_key(aiden_feature_composer::PICKER_TRIGGER_KEY).is_some());
    assert!(!app.has_text("Local"), "a plain-folder draft shows no Local label");
    assert!(app.all("button").into_iter().all(|b| !b.name().unwrap_or("").starts_with("Pull requests for this chat")));

    start_persisted_chat(&mut app);
    // After the first message, plain-folder workspace bar hides.
    assert!(app.role("group", "Composer workspace bar").is_none());

    let chip = app.h.by_key(CHIP_KEY).expect("workspace chip");
    assert_eq!(chip.name(), Some("Workspace Aiden E2E workspace"));
    app.h.click(CHIP_KEY);
    app.pump();
    assert!(app.role("menu", "Workspace Aiden E2E workspace").is_some());
    assert!(app.has_text("Not a Git repository"));
    let ws_dir = app.workspace_dir().to_string_lossy().into_owned();
    assert!(app.has_text(&ws_dir));
    assert!(app.role("menuitem", "Copy folder path").is_some());
    assert!(app.role("menuitem", "Copy branch name").is_none());
    assert!(app.role("menuitem", "Open on GitHub").is_none());
    app.press("Escape");
    assert!(app.role("menu", "Workspace Aiden E2E workspace").is_none());

    // Changes needs a repository; Files and Browser do not.
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Review)).is_none());
    let files_key = tool_button_key(TopBarToolTab::Files);
    assert_eq!(app.h.by_key(&files_key).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Show Files"));
    app.h.click(&files_key);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_some());
    assert!(app.has_state("tab", "Files", "selected"));
    assert!(key_has_state(&app, &files_key, "checked"));
    assert_eq!(app.h.by_key(&files_key).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Hide Files"));
    app.h.click(&files_key);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_none());
    assert!(!key_has_state(&app, &files_key, "checked"));

    // Browser ships in v0.4 (plan §10), so it stays out of the v0.2 top bar.
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Browser)).is_none());
    // Pressing a different tool (Context from ⋯) while Files is showing switches the panel to it.
    app.h.click(&files_key);
    app.pump();
    app.h.click(TOOLS_MENU_KEY);
    app.pump();
    app.click_role("menuitem", "Context");
    assert!(!key_has_state(&app, &files_key, "checked"));
    assert!(app.role("complementary", "Environment work surface").is_some());
}

/// ts: a Git repository adds branch, GitHub, and Changes
#[test]
fn a_git_repository_adds_branch_github_and_changes() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    init_git_repo(&ws);
    git(&ws, &["remote", "add", "origin", "https://github.com/example-owner/example-repo.git"]);
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();

    start_persisted_chat(&mut app);
    // The bar collapses to the branch summary; no "Choose a workspace" or PR chip.
    assert!(app.role("group", "Composer workspace bar").is_some());
    assert!(app.role("button", "main").is_some());
    assert!(app.role("button", "Choose a workspace").is_none());

    app.h.click(CHIP_KEY);
    app.pump();
    let menu = app.role("menu", "Workspace Aiden E2E workspace").expect("workspace chip menu");
    let prefix = format!("{}/", menu.info.path);
    assert!(
        app.h.elements().iter().any(|e| e.path.starts_with(&prefix)
            && (e.text.as_deref() == Some("main") || e.label.as_deref() == Some("main"))),
        "the chip menu's status line reads the branch"
    );
    assert!(app.role("menuitem", "Copy branch name").is_some());
    assert!(app.role("menuitem", "Open on GitHub").is_some());
    app.press("Escape");

    let review_key = tool_button_key(TopBarToolTab::Review);
    app.h.click(&review_key);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_some());
    assert!(app.has_state("tab", "Changes", "selected"));
    assert!(key_has_state(&app, &review_key, "checked"));
}

/// ts: the headline name opens the workspace menu, and a typed path moves the draft there
#[test]
fn the_headline_name_opens_the_workspace_menu_and_a_typed_path_moves_the_draft_there() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let typed_folder = app.paths().home.join("typed-project");
    std::fs::create_dir_all(&typed_folder).expect("create typed-project");
    app.finish_lm_studio_onboarding();

    app.fill(COMPOSER_INPUT_KEY, "Keep this draft text");
    // "What should we build in Aiden E2E workspace?"
    assert!(app.has_text("What should we build in "));
    assert!(app.role("button", "Aiden E2E workspace").is_some());
    app.click_button("Aiden E2E workspace");
    app.wait_until("Search workspaces combobox", |a| a.role("combobox", "Search workspaces").is_some());
    assert!(app.all("option").into_iter().any(|o| o.name().unwrap_or("").starts_with("Scratch chat")));

    app.fill("workspace-search", "~/typed-project");
    app.pump();
    let expected_prefix = format!("Open {}", typed_folder.to_string_lossy());
    assert!(
        app.all("option").into_iter().any(|o| o.name().unwrap_or("") == expected_prefix),
        "expected typed path option {expected_prefix:?}"
    );
    app.press("Enter");
    app.pump();

    assert!(app.role("combobox", "Search workspaces").is_none());
    assert!(app.has_text("What should we build in "));
    assert!(app.role("button", "typed-project").is_some(), "the headline names the typed folder");
    assert_eq!(app.state().composer.edit.text, "Keep this draft text");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));

    app.press("Enter");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    let index = read_json(&app.paths().user_data.join("chats").join("index.json"));
    let chat_ws_id = index
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e.get("botId").is_none()))
        .and_then(|e| e.get("workspaceId"))
        .and_then(Value::as_str)
        .expect("saved chat workspaceId");
    let ws = app.state().workspaces.iter().find(|w| w.id == chat_ws_id).expect("workspace");
    assert!(
        ws.folder_path.as_deref().is_some_and(|p| p.ends_with("typed-project")),
        "expected folderPath ending with typed-project, got {:?}",
        ws.folder_path
    );
}

/// ts: the title menu renames the chat everywhere it is shown
#[test]
fn the_title_menu_renames_the_chat_everywhere_it_is_shown() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    app.click_key(TITLE_KEY);
    app.click_role("menuitem", "Rename\u{2026}");
    app.wait_until("Rename chat dialog", |a| a.role("dialog", "Rename chat").is_some());
    app.fill(aiden_shell::dialogs::RENAME_INPUT, "Renamed from the top bar");
    app.click_button("Save");
    app.wait_until("Rename dialog closed", |a| a.role("dialog", "Rename chat").is_none());
    // Like TS `toContainText`/`toBeVisible`, which wait for the renamed rows to render.
    app.wait_until("the title menu shows the new name", |a| {
        a.h.by_key(TITLE_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref() == Some("Renamed from the top bar")
    });
    app.wait_until("the sidebar row shows the new name", |a| {
        a.h.by_key(aiden_shell::sidebar::SIDEBAR_KEY).is_some_and(|sidebar| {
            a.within(&sidebar.info.path, "button").iter().any(|b| b.name() == Some("Renamed from the top bar"))
        })
    });
}

/// ts: turning workspace access off hides repository and folder actions
#[test]
fn turning_workspace_access_off_hides_repository_and_folder_actions() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    init_git_repo(&ws);
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    start_persisted_chat(&mut app);
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Review)).is_some());

    // Open Workspace settings via chip menu and switch Folder access to Chat only.
    app.h.click(CHIP_KEY);
    app.pump();
    app.click_role("menuitem", "Workspace settings\u{2026}");
    app.wait_until("Workspace settings dialog", |a| a.role("dialog", "Workspace settings").is_some());
    app.h.click(WS_SETTINGS_ACCESS_KEY);
    app.pump();
    app.click_role("option", "Chat only");
    app.h.click(WS_SETTINGS_DONE_KEY);
    app.wait_until("Workspace settings closed", |a| a.role("dialog", "Workspace settings").is_none());

    assert!(
        app.all("button").into_iter().any(|b| b.name().unwrap_or("").starts_with("Approvals: Chat only.")),
        "Chat only chip stays visible"
    );
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Review)).is_none());
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Files)).is_none());
    assert!(app.h.by_key(TERMINAL_TOGGLE_KEY).is_none());
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Browser)).is_none());
    assert!(app.h.by_key(TOOLS_MENU_KEY).is_some());
    assert!(app.h.by_key(ENVIRONMENT_TOGGLE_KEY).is_some());

    app.h.click(CHIP_KEY);
    app.pump();
    assert!(app.has_text("Workspace access is off"));
    assert!(app.role("menuitem", "Show in Finder").is_none());
    assert!(app.role("menuitem", "Open folder").is_none());
    assert!(app.role("menuitem", "Copy branch name").is_none());
    assert!(app.role("menuitem", "Copy folder path").is_some());
    app.press("Escape");
}

/// ts: a narrow window keeps the title readable and nothing overlaps
#[test]
fn a_narrow_window_keeps_the_title_readable_and_nothing_overlaps() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    // 680px forces the sidebar closed; 760px leaves it to the saved state.
    for width in [680.0_f32, 760.0, 900.0] {
        app.resize((width, 800.0));
        // Like TS `expect.poll`: the header padding animates, so read again until it settles.
        let check = |a: &AppHarness| -> String {
            let (Some(title_box), Some(tools_box)) = (rect_of(a, TITLE_KEY), rect_of(a, TOOL_BUTTONS_KEY)) else {
                return format!("missing at {width}");
            };
            if title_box[2] < 80.0 {
                return format!("title {}px at {width}", title_box[2]);
            }
            let title_end = title_box[0] + title_box[2];
            match rect_of(a, CHIP_KEY) {
                Some(chip) if chip[0] < title_end || chip[0] + chip[2] > tools_box[0] => {
                    format!("chip overlaps at {width}: title {title_box:?} chip {chip:?} tools {tools_box:?}")
                }
                None if title_end > tools_box[0] => format!("title overlaps at {width}"),
                _ => "ok".to_owned(),
            }
        };
        if !app.try_wait_until(5_000, &|a| check(a) == "ok") {
            panic!("{}", check(&app));
        }
    }
}

/// ts: Quick View leads the workspace tools and Environment ends them
#[test]
fn quick_view_leads_the_workspace_tools_and_environment_ends_them() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    let keys = [
        ("quickView", QUICK_VIEW_TOGGLE_KEY),
        ("terminal", TERMINAL_TOGGLE_KEY),
        ("more", TOOLS_MENU_KEY),
        ("environment", ENVIRONMENT_TOGGLE_KEY),
    ];
    let mut positions: Vec<(&str, f32)> = keys
        .iter()
        .map(|(name, key)| (*name, rect_of(&app, key).unwrap_or_else(|| panic!("missing {key}"))[0]))
        .collect();
    positions.sort_by(|a, b| a.1.total_cmp(&b.1));
    let order: Vec<&str> = positions.into_iter().map(|(n, _)| n).collect();
    assert_eq!(order, vec!["quickView", "terminal", "more", "environment"]);

    for width in [680.0_f32, 760.0] {
        app.resize((width, 800.0));
        app.pump();
        assert!(app.h.by_key(QUICK_VIEW_TOGGLE_KEY).is_some(), "Quick View toggle stays visible at {width}");
        assert!(app.h.by_key(ENVIRONMENT_TOGGLE_KEY).is_some(), "Environment toggle stays visible at {width}");
    }
}

/// ts: a tool covered by Quick View reads as not showing until it comes forward
#[test]
fn a_tool_covered_by_quick_view_reads_as_not_showing_until_it_comes_forward() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_platform(Platform::Linux)
            .with_env("XDG_CURRENT_DESKTOP", "sway"),
    );
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);
    app.click_button("Hide sidebar");
    app.resize((890.0, 720.0));
    app.pump();

    let files_key = tool_button_key(TopBarToolTab::Files);
    app.click_key(&files_key);
    assert!(key_has_state(&app, &files_key, "checked"));

    app.h.click(QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    assert!(app.state().environment_ui.is_stacked(890.0));
    assert!(app.state().environment_ui.tools_inert(890.0));
    assert!(!key_has_state(&app, &files_key, "checked"), "covered Files tool reads as not pressed");

    // Pressing it brings the tools forward rather than closing what was hidden.
    app.h.click(&files_key);
    app.pump();
    assert!(!app.state().environment_ui.tools_inert(890.0));
    assert!(key_has_state(&app, &files_key, "checked"));
    assert!(app.h.by_key(TOOLS_SURFACE_KEY).is_some());
}

/// ts: history traversal keeps unsaved file edits until they are saved
#[test]
fn history_traversal_keeps_unsaved_file_edits_until_they_are_saved() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let notes = app.workspace_dir().join("notes.txt");
    std::fs::write(&notes, "original\n").expect("write notes.txt");
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    // Put a history entry outside the chat shell ahead of the chat.
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Go back");
    app.wait_until("back on chat", |a| a.h.by_key(TITLE_KEY).is_some());

    app.h.click(&tool_button_key(TopBarToolTab::Files));
    app.pump();
    app.h.click(FILE_REFRESH_KEY);
    app.pump();
    app.click_button("notes.txt");
    app.pump();
    app.fill(FILE_EDITOR_KEY, "unsaved edit\n");
    app.pump();

    app.click_button("Go forward");
    app.pump();
    assert!(app.has_text_containing("Save or discard the open file's edits first"));
    assert!(app.role("navigation", "Settings").is_none());
    assert_eq!(app.state().environment_ui.file_editor.text, "unsaved edit\n");

    app.h.click(FILE_SAVE_KEY);
    app.pump();
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "unsaved edit\n");
    assert!(app.has_text_containing("Saved"));

    app.click_button("Go forward");
    app.wait_until("Settings nav after save", |a| a.role("navigation", "Settings").is_some());
}

/// ts: a workspace without a folder keeps only folder-free tools
#[test]
fn a_workspace_without_a_folder_keeps_only_folder_free_tools() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.choose_folderless_workspace("Notes");
    start_persisted_chat(&mut app);

    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Review)).is_none());
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Files)).is_none());
    assert!(app.h.by_key(TERMINAL_TOGGLE_KEY).is_none());
    assert!(app.h.by_key(&tool_button_key(TopBarToolTab::Browser)).is_none());
    assert!(app.h.by_key(TOOLS_MENU_KEY).is_some());
    assert!(app.h.by_key(ENVIRONMENT_TOGGLE_KEY).is_some());

    // Nothing to act on without a folder, so the chip is a plain label, not a menu.
    let chip = app.h.by_key(CHIP_KEY).expect("workspace chip");
    assert_ne!(chip.info.role, "button", "folderless chip is not an interactive menu button");
}

/// ts: back and forward move through in-app navigation
#[test]
fn back_and_forward_move_through_in_app_navigation() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    assert!(app.is_disabled("button", "Go forward"));
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Go back");
    app.wait_until("back to chat", |a| a.h.by_key(TITLE_KEY).is_some() && a.h.by_key(COMPOSER_INPUT_KEY).is_some());
    assert!(!app.is_disabled("button", "Go forward"));
    app.click_button("Go forward");
    app.wait_until("forward to Settings", |a| a.role("navigation", "Settings").is_some());
    assert!(app.is_disabled("button", "Go forward"));
}

/// ts: a collapsed sidebar keeps the title clear of the leading controls
#[test]
fn a_collapsed_sidebar_keeps_the_title_clear_of_the_leading_controls() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    start_persisted_chat(&mut app);

    app.click_button("Hide sidebar");
    app.wait_until("Show sidebar button", |a| a.role("button", "Show sidebar").is_some());
    app.pump();
    let controls = rect_of(&app, FORWARD_KEY).expect("Go forward box");
    let heading = rect_of(&app, TITLE_KEY).expect("title box");
    assert!(
        heading[0] >= controls[0] + controls[2] - 1.0,
        "title ({heading:?}) should start clear of leading controls ({controls:?})"
    );
}
