//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! The Bot panel in the running app: opening, closing and coming back, where the keyboard goes, the
//! Library on the Bot's real folder, and Memory and routines through their real services.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::memory::{BotMemoryOperation, BotMemoryTarget};
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, read_json};

use crate::bot_open_work::snap_if_requested;

mod memory;
mod rename;

const BOT_ID: &str = "bot-planner";
const TOGGLE: &str = "bot-panel-toggle";
const ACTIVITY: &str = "bot-panel-activity-tab";
const LIBRARY: &str = "bot-panel-files-tab";
const SETTINGS: &str = "bot-panel-advanced-tab";

fn launch(platform: Platform) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_platform(platform));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    create_bot(&app, BOT_ID, "Planner");
    app
}

fn create_bot(app: &AppHarness, id: &str, name: &str) {
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot: BotCreateInput::new(name, "Plan trips.").description("Plans meals"),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create a Bot");
}

fn open_chat(app: &mut AppHarness) {
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Planner listed", |a| a.starting_with("button", "Planner").is_some());
    app.click_starting("button", "Planner");
    app.wait_until("Planner's chat", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Planner").is_some()
    });
}

/// Planner's chat on a Mac, with the panel closed.
fn planner() -> AppHarness {
    let mut app = launch(Platform::MacOs);
    open_chat(&mut app);
    app
}

/// Puts files in the Bot's own folder.
fn write_files(app: &AppHarness, files: &[(&str, &str)]) -> PathBuf {
    let workspace = &app.state().services.bots.runtime.managed_workspace;
    let home = PathBuf::from(workspace.resolve(BOT_ID).expect("Planner's folder").home_path);
    for (path, text) in files {
        let file = home.join(path);
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
        std::fs::write(file, text).expect("file");
    }
    home
}

fn is_open(app: &AppHarness) -> bool {
    app.role("complementary", "Bot panel").is_some()
}

fn in_panel(app: &AppHarness, role: &str) -> Vec<String> {
    let panel = app.role("complementary", "Bot panel").expect("the Bot panel");
    app.within(&panel.info.path, role).into_iter().filter_map(|node| node.name().map(str::to_owned)).collect()
}

fn wait_for_focus(app: &mut AppHarness, key: &str) {
    app.wait_until(&format!("the keyboard on {key}"), |a| a.h.focused().as_deref() == Some(key));
}

fn open_panel(app: &mut AppHarness) {
    app.click_button("Show panel");
    app.wait_until("the panel", is_open);
}

fn open_library(app: &mut AppHarness) {
    open_panel(app);
    app.click_key(LIBRARY);
    app.wait_until("the file", |a| a.button("groceries.md").is_some());
}

fn open_file(app: &mut AppHarness) {
    app.click_button("groceries.md");
    app.wait_until("what is in it", |a| a.h.by_key("library-contents").is_some());
}

/// ts: the panel toggle opens the Bot panel with the hero and primary tabs, focused on the selected tab, and Close gives focus back
#[test]
fn the_panel_toggle_opens_the_bot_panel_with_the_hero_and_primary_tabs_focused_on_the_selected_tab_and_close_gives_focus_back()
 {
    let mut app = planner();
    assert!(!is_open(&app));
    app.h.focus(TOGGLE);
    app.press("Enter");
    app.wait_until("the panel", is_open);
    let buttons = in_panel(&app, "button");
    assert!(buttons.iter().any(|name| name == "Change Planner’s look"), "{buttons:?}");
    assert!(buttons.iter().any(|name| name == "Rename Planner"), "{buttons:?}");
    assert_eq!(in_panel(&app, "tab"), ["Activity", "Library", "Settings"]);
    assert!(!buttons.iter().any(|name| name.starts_with("Close ") && name.ends_with(" tab")), "Bot tabs are fixed");
    assert!(!buttons.iter().any(|name| name == "New workspace tab" || name == "Open tabs"), "{buttons:?}");
    wait_for_focus(&mut app, ACTIVITY);
    app.press("ArrowRight");
    wait_for_focus(&mut app, LIBRARY);
    assert!(app.has_state("tab", "Library", "selected"));
    assert!(app.has_state("button", "Hide panel", "checked"));
    app.click_button("Close Bot panel");
    assert!(!is_open(&app));
    wait_for_focus(&mut app, TOGGLE);
}

/// ts: a panel restored open at launch does not take focus
#[test]
fn a_panel_restored_open_at_launch_does_not_take_focus() {
    let mut app = planner();
    open_panel(&mut app);
    app.click_key(LIBRARY);
    app.click_key(ACTIVITY);
    app.pump();
    let mut app = app.relaunch();
    let mut opened = false;
    if app.state().bots_ui.active_bot_id.is_none() {
        open_chat(&mut app);
        opened = true;
    }
    app.wait_until("the panel as it was", |a| is_open(a) && a.has_text("No activity yet"));
    app.pump();
    app.pump();
    let focused = app.h.focused();
    assert!(!focused.as_deref().is_some_and(|key| key.starts_with("bot-panel")), "{focused:?} ({opened})");
}

/// ts: Escape inside the Bot panel closes it and leaves the workspace panel's saved state alone
#[test]
fn escape_inside_the_bot_panel_closes_it_and_leaves_the_workspace_panels_saved_state_alone() {
    let mut app = planner();
    let workspace = |a: &AppHarness| {
        let saved = read_json(&a.paths().user_data.join("rust-ui-state.json"));
        let saved = saved.as_object().into_iter().flatten();
        let of_workspace = saved.filter(|(key, _)| key.starts_with("aiden-agent.environment."));
        (a.state().environment_ui.tools_open, of_workspace.map(|(k, v)| format!("{k}={v:?}")).collect::<Vec<_>>())
    };
    open_panel(&mut app);
    app.click_key(LIBRARY);
    let before = workspace(&app);
    app.h.focus(LIBRARY);
    app.press("Escape");
    assert!(!is_open(&app));
    assert_eq!(workspace(&app), before);
    // Outside the panel Escape is the chat's.
    open_panel(&mut app);
    assert!(app.has_state("tab", "Library", "selected"), "it reopens where it was");
    app.h.focus("bcp-composer");
    app.press("Escape");
    assert!(is_open(&app));
}

/// ts: Library lists the Bot's files and opens a file read-only, with All files to go back, keeping focus in the panel
#[test]
fn library_lists_the_bots_files_and_opens_a_file_read_only_with_all_files_to_go_back_keeping_focus_in_the_panel() {
    let mut app = planner();
    let home = write_files(&app, &[("lists/groceries.md", "eggs\nmilk")]);
    open_library(&mut app);
    open_file(&mut app);
    assert!(app.has_text_containing("milk"));
    snap_if_requested(&mut app, "bot-panel-file");
    assert!(app.button("Show in Finder").is_some());
    wait_for_focus(&mut app, "library-file-heading");
    assert_eq!(std::fs::read_to_string(home.join("lists/groceries.md")).unwrap(), "eggs\nmilk");
    app.click_button("All files");
    wait_for_focus(&mut app, "library-file-lists/groceries.md");
    // Focus never fell out of the panel, so Escape still closes it.
    app.press("Escape");
    assert!(!is_open(&app));
}

/// rust-only: main said "Show in Finder" on every computer.
#[test]
fn a_file_is_shown_in_its_folder_on_linux() {
    let mut app = launch(Platform::Linux);
    open_chat(&mut app);
    write_files(&app, &[("lists/groceries.md", "eggs\nmilk")]);
    open_library(&mut app);
    open_file(&mut app);
    assert!(app.button("Show in folder").is_some());
    assert!(app.button("Show in Finder").is_none());
}

/// A chat in which Planner wrote `lists/groceries.md`.
fn planner_who_wrote_groceries() -> AppHarness {
    let mut app = launch(Platform::MacOs);
    crate::bots_sidebar_panel::append_planner_transcript(&app, BOT_ID);
    write_files(&app, &[("lists/groceries.md", "eggs\nmilk")]);
    open_chat(&mut app);
    app.wait_until("the file chip", |a| a.button("Open groceries.md").is_some());
    app
}

/// ts: a file the Bot wrote is a chip that opens the panel's Library tab on that file, again after going back
#[test]
fn a_file_the_bot_wrote_is_a_chip_that_opens_the_panels_library_tab_on_that_file_again_after_going_back() {
    let mut app = planner_who_wrote_groceries();
    app.click_button("Open groceries.md");
    app.wait_until("the file", |a| a.h.by_key("library-contents").is_some());
    assert!(app.has_state("tab", "Library", "selected"));
    app.click_button("All files");
    app.wait_until("the list", |a| a.h.by_key("library-contents").is_none());
    app.click_button("Open groceries.md");
    app.wait_until("the file again", |a| a.h.by_key("library-contents").is_some());
    assert!(app.role("dialog", "Files").is_none(), "no Files dialog any more");
}

fn remember(app: &AppHarness, words: &str) {
    let memory = &app.state().services.bots.runtime.memory;
    let add = [BotMemoryOperation::Add { content: words.to_owned() }];
    memory.apply(BOT_ID, BotMemoryTarget::User, &add, &Default::default()).expect("memory");
}

/// ts: a chip clicked while the panel is open on Memory switches it to Library on that file
#[test]
fn a_chip_clicked_while_the_panel_is_open_on_memory_switches_it_to_library_on_that_file() {
    let mut app = planner_who_wrote_groceries();
    open_panel(&mut app);
    app.click_key("bot-overview-memory");
    app.wait_until("Memory", |a| a.role("heading", "Memory").is_some());
    wait_for_focus(&mut app, "bot-panel-back");
    app.click_button("Open groceries.md");
    app.wait_until("the file", |a| a.h.by_key("library-contents").is_some());
    assert!(app.has_state("tab", "Library", "selected"));
    wait_for_focus(&mut app, "library-file-heading");
}

/// ts: Memory in the panel opens from Activity and edits an entry
#[test]
fn memory_in_the_panel_opens_from_activity_and_edits_an_entry() {
    let mut app = planner();
    remember(&app, "Prefers short answers.");
    open_panel(&mut app);
    app.wait_until("how much it remembers", |a| a.has_text("1 thing"));
    app.click_key("bot-overview-memory");
    app.wait_until("the entry", |a| a.has_text("Prefers short answers."));
    wait_for_focus(&mut app, "bot-panel-back");
    let entry = app.state().services.bots.runtime.memory.view(BOT_ID).unwrap().user.entries.remove(0);
    app.click_key(&format!("mem-edit-{}", entry.id));
    app.h.focus("bot-memory-edit-input");
    app.press("mod+a");
    app.type_text("Prefers short, friendly answers.");
    app.click_key("bot-memory-edit-save");
    app.wait_until("the edited entry", |a| {
        let saved = a.state().services.bots.runtime.memory.view(BOT_ID).unwrap().user.entries;
        saved.iter().map(|entry| entry.text.as_str()).eq(["Prefers short, friendly answers."])
    });
    app.wait_until("it in the view", |a| {
        a.h.by_key("bot-memory-edit-save").is_none() && a.has_text("Prefers short, friendly answers.")
    });
}

/// ts: BotPanelHeader keeps one persistent <header> node across Hero and Sub-view transitions
#[test]
fn bot_panel_header_keeps_one_persistent_header_node_across_hero_and_sub_view_transitions() {
    let mut app = planner();
    open_panel(&mut app);
    let before = app.h.by_key("bot-panel-header").expect("the header").info.path;
    assert!(app.h.by_key("bot-panel-hero").is_some());
    app.click_key("bot-overview-memory");
    app.wait_until("Memory", |a| a.role("heading", "Memory").is_some());
    assert!(app.h.by_key("bot-panel-hero").is_none());
    assert_eq!(app.h.by_key("bot-panel-header").expect("the header").info.path, before);
    app.click_button("Back to Planner");
    app.wait_until("Activity", |a| a.role("tabpanel", "Activity").is_some());
    wait_for_focus(&mut app, ACTIVITY);
}

/// ts: clicking Search library while viewing an open file returns directly to search in one click
#[test]
fn clicking_search_library_while_viewing_an_open_file_returns_directly_to_search_in_one_click() {
    let mut app = planner();
    write_files(&app, &[("lists/groceries.md", "eggs\nmilk"), ("trip.txt", "pack")]);
    open_library(&mut app);
    app.click_button("Search library");
    app.wait_until("the search box", |a| a.role("searchbox", "Search library").is_some());
    app.type_text("groc");
    app.wait_until("only what matches", |a| a.button("trip.txt").is_none());
    snap_if_requested(&mut app, "bot-panel-library");
    open_file(&mut app);
    assert!(!app.has_state("button", "Search library", "checked"));
    app.click_button("Search library");
    app.wait_until("the search box again", |a| a.role("searchbox", "Search library").is_some());
    assert!(app.has_state("button", "Search library", "checked"));
    assert!(app.button("groceries.md").is_some() && app.button("trip.txt").is_none(), "the words stay");
    // Escape clears the words, then puts the box away; the panel stays.
    wait_for_focus(&mut app, "library-search-input");
    app.press("Escape");
    app.wait_until("every file", |a| a.button("trip.txt").is_some());
    wait_for_focus(&mut app, "library-search-input");
    app.press("Escape");
    app.wait_until("no box", |a| a.role("searchbox", "Search library").is_none());
    assert!(is_open(&app));
}

/// ts: Home and End in the tab strip jump to the first and last tab, and focus follows
#[test]
fn home_and_end_in_the_tab_strip_jump_to_the_first_and_last_tab_and_focus_follows() {
    let mut app = planner();
    open_panel(&mut app);
    wait_for_focus(&mut app, ACTIVITY);
    app.press("End");
    wait_for_focus(&mut app, SETTINGS);
    assert!(app.has_state("tab", "Settings", "selected"));
    app.press("Home");
    wait_for_focus(&mut app, ACTIVITY);
    assert!(app.has_state("tab", "Activity", "selected"));
}

/// ts: the Activity log's scroller can be reached by keyboard, inside a tab panel named once
#[test]
fn the_activity_logs_scroller_can_be_reached_by_keyboard_inside_a_tab_panel_named_once() {
    let mut app = planner();
    open_panel(&mut app);
    assert_eq!(in_panel(&app, "tabpanel"), ["Activity"]);
    let scroller = app.h.by_key("bot-panel-body").expect("the scroller");
    assert!(scroller.info.focusable, "the scroller takes a tab stop");
    assert!(!in_panel(&app, "region").iter().any(|name| name == "Activity"), "no second landmark repeats the name");
}

/// ts: Activity shows the Bot's routines with inline enable toggles and Add routine
#[test]
fn activity_shows_the_bots_routines_with_inline_enable_toggles_and_add_routine() {
    let mut app = planner();
    open_panel(&mut app);
    // Hiding the suggestion lasts, and leaves the keyboard in the panel.
    app.wait_until("the suggestion", |a| a.h.by_key("bot-overview-create-routine").is_some());
    snap_if_requested(&mut app, "bot-panel-suggested");
    app.click_key("bot-overview-hide-suggested");
    app.wait_until("no suggestion", |a| a.role("region", "Suggested").is_none());
    wait_for_focus(&mut app, "bot-overview-memory");
    let mut app = app.relaunch();
    if app.state().bots_ui.active_bot_id.is_none() {
        open_chat(&mut app);
    }
    app.wait_until("the panel as it was", |a| is_open(a) && a.h.by_key("bot-overview-memory").is_some());
    assert!(app.role("region", "Suggested").is_none(), "it stays hidden");

    app.click_key("bot-overview-routines-row");
    app.wait_until("the routines", |a| a.h.by_key("bot-routines-add").is_some());
    app.click_key("bot-routines-add");
    app.fill("re-name", "Weekly meal prep");
    app.fill("re-prompt", "Plan this week's meals.");
    app.h.wheel("bot-panel-body", -2000.0);
    app.click_key("re-save");
    app.wait_until("it saved", |a| a.state().bots_ui.routine_editor.is_none());
    app.click_key("bot-panel-back");
    app.wait_until("the routine on Activity", |a| a.role("switch", "Enable Weekly meal prep").is_some());
    snap_if_requested(&mut app, "bot-panel-activity");
    assert!(app.has_state("switch", "Enable Weekly meal prep", "checked"));
    app.click_role("switch", "Enable Weekly meal prep");
    let tasks = |a: &AppHarness| read_json(&a.paths().user_data.join("schedules.json"));
    app.wait_until("it is off on disk", |a| {
        serde_json::Value::from(&tasks(a))["tasks"][0]["enabled"] == serde_json::json!(false)
    });

    app.click_key("bot-overview-add-routine");
    app.wait_until("the editor over the panel", |a| a.role("dialog", "Add routine").is_some());
    app.press("Escape");
    app.wait_until("no editor", |a| a.role("dialog", "Add routine").is_none());
    wait_for_focus(&mut app, "bot-overview-add-routine");
    assert!(is_open(&app), "Escape closed the editor, not the panel");
}

/// rust-only: v0.74's `bot-panel.test.tsx:1293`:
/// "Activity rolls back a failed inline routine toggle to its saved state".
#[test]
fn activity_rolls_back_a_failed_inline_routine_toggle_to_its_saved_state() {
    let mut app = planner();
    open_panel(&mut app);
    app.wait_until("the suggestion", |a| a.h.by_key("bot-overview-create-routine").is_some());
    app.click_key("bot-overview-create-routine");
    app.wait_until("the editor over the panel", |a| a.role("dialog", "Add routine").is_some());
    app.fill("re-name", "Weekly meal prep");
    app.fill("re-prompt", "Plan this week's meals.");
    app.click_key("re-save");
    app.wait_until("the routine", |a| a.has_state("switch", "Enable Weekly meal prep", "checked"));
    // It changed somewhere else since it was read, so the change is refused.
    app.h.update(|s, _| s.bots_ui.routines[0].updated_at = 1);
    app.click_role("switch", "Enable Weekly meal prep");
    app.wait_until("the refusal", |a| !a.state().live_toasts().is_empty());
    app.wait_until("the switch as it is saved", |a| a.has_state("switch", "Enable Weekly meal prep", "checked"));
}

/// rust-only: v0.74's `bot-panel.test.tsx:1378`:
/// "Activity restores a refused wake-up cancel and still returns focus to Add routine".
#[test]
fn activity_restores_a_refused_wake_up_cancel_and_still_returns_focus_to_add_routine() {
    let mut app = planner();
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    for (minutes, note) in [(60, "check the oven"), (90, "call the baker")] {
        let input = serde_json::json!({ "action": "set", "in_minutes": minutes, "note": note });
        let set = host.execute_wake_up_tool(BOT_ID, &input, |_, _| Ok(())).expect("the Bot sets a wake-up");
        assert!(!set.is_error, "{}", set.body);
    }
    open_panel(&mut app);
    app.wait_until("the wake-ups", |a| a.has_text("check the oven") && a.has_text("call the baker"));
    // It changed somewhere else since it was read, so the cancel is refused.
    let shown = |app: &AppHarness| {
        let wake_ups = &app.state().bots_ui.wake_ups;
        wake_ups.iter().position(|it| it.prompt == "check the oven").expect("the wake-up")
    };
    let at = shown(&app);
    let id = app.state().bots_ui.wake_ups[at].id.clone();
    app.h.update(|s, _| s.bots_ui.wake_ups[at].updated_at = 1);
    app.click_key(&format!("bot-overview-wake-up-cancel-{id}"));
    assert!(!app.has_text("check the oven"), "the row is gone at once");
    app.wait_until("the refusal", |a| !a.state().live_toasts().is_empty());
    app.wait_until("the row again", |a| a.has_text("check the oven"));
    wait_for_focus(&mut app, "bot-overview-add-routine");
    // Read again, it can be cancelled.
    app.click_key(&format!("bot-overview-wake-up-cancel-{id}"));
    app.wait_until("one wake-up left", |_| host.wake_ups().pending(BOT_ID).len() == 1);
    assert!(app.has_text("call the baker") && !app.has_text("check the oven"));
}
