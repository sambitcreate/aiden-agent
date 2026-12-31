//! The commands of the keymap that open a page, a Bot, a tool or an area of the window, run from the
//! command palette and their keys (`renderer/shared/keybindings.ts`, `command-palette.tsx`).

mod bots;
pub(crate) mod composer_keys;
mod window_zoom;

use aiden_desktop::command_palette::{PaletteItem, items_for};
use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_desktop::{commands, menu};
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;
use aiden_shell_core::route::Route;

/// A chat with one answer, in a workspace folder.
fn started() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("App Commands"));
    app.finish_lm_studio_onboarding();
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app
}

fn run(app: &mut AppHarness, id: CommandId) -> bool {
    let mut ran = false;
    app.h.update(|s, tx| ran = commands::run(s, id, tx));
    app.pump();
    ran
}

fn can_run(app: &AppHarness, id: CommandId) -> bool {
    app.state().kernel.commands.can_run(id, app.state())
}

fn rows(app: &AppHarness) -> Vec<PaletteItem> {
    app.state().command_palette.as_ref().map(|palette| items_for(app.state(), palette).0).unwrap_or_default()
}

/// Opens the palette, looks for `words` and presses Enter on the row they name.
fn pick(app: &mut AppHarness, words: &str) {
    app.press("mod+k");
    app.type_text(words);
    app.pump();
    assert!(app.has_state("option", words, "selected"), "{words} is the first of {:?}", rows(app));
    app.press("Enter");
    app.pump();
    assert!(app.state().command_palette.is_none(), "{words} closes the palette");
}

/// The last part of the focused element's key.
fn focused(app: &AppHarness) -> String {
    app.h.focused().map(|key| key.rsplit('/').next().unwrap_or_default().to_owned()).unwrap_or_default()
}

fn bind(app: &mut AppHarness, command_id: CommandId, binding: &str) {
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, KeybindingMutation::bind(command_id, binding)).expect("save the shortcut");
    });
    app.pump();
}

#[test]
fn the_palette_opens_each_tool_beside_the_chat() {
    let mut app = started();
    // The folder is no Git repository, so there are no Changes to open.
    assert!(!can_run(&app, CommandId::ToolsReview));
    for (words, tab) in [
        ("Open Files", EnvironmentTab::Files),
        ("Open Browser", EnvironmentTab::Browser),
        ("Open Context", EnvironmentTab::Context),
    ] {
        pick(&mut app, words);
        let panel = &app.state().environment_ui;
        assert!(panel.tools_open && panel.active_tab == tab, "{words} shows {:?}", panel.active_tab);
    }
    // Git work holds the panel as it is.
    app.h.update(|s, _| s.environment_ui.git_busy = true);
    assert!(!can_run(&app, CommandId::ToolsFiles));
    app.h.update(|s, _| s.environment_ui.git_busy = false);
    // The panel belongs to a chat.
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    assert!(!can_run(&app, CommandId::ToolsFiles));
}

#[test]
fn a_repository_offers_its_changes_and_a_key_opens_them() {
    let mut app = started();
    let folder = app.state().workspaces[0].folder_path.clone().expect("the workspace's folder");
    let made = std::process::Command::new("git").arg("init").arg("-q").current_dir(&folder).status().expect("run git");
    assert!(made.success());
    app.h.update(|s, _| s.refresh_workspace_git_probe());
    app.wait_until("the folder is a repository", |a| can_run(a, CommandId::ToolsReview));
    bind(&mut app, CommandId::ToolsReview, "Command+Shift+Y");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+shift+y");
    assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Review);
    assert!(app.state().environment_ui.tools_open);
}

#[test]
fn chat_details_and_folder_access_leave_what_is_typed() {
    let mut app = started();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("half a thought");
    pick(&mut app, "Chat details");
    assert!(app.role("dialog", "Session details").is_some());
    app.press("Escape");
    app.wait_until("Escape closes it", |a| a.role("dialog", "Session details").is_none());

    pick(&mut app, "Change folder access");
    assert!(app.state().composer.approvals_menu_open, "the approvals menu");
    app.press("Escape");
    app.pump();

    // Too short to compact, which it says as `/compact` does.
    assert!(run(&mut app, CommandId::ChatCompact));
    assert_eq!(app.state().composer.edit.text, "half a thought");

    // A new chat has none of them.
    app.h.update(|s, _| s.navigate(Route::Home));
    for id in [CommandId::ChatDetails, CommandId::ChatCompact, CommandId::ChatMoveToWorkspace] {
        assert!(!can_run(&app, id), "{id:?} needs a chat");
    }
}

#[test]
fn move_to_workspace_opens_its_dialog_and_leaves_a_bots_chat_alone() {
    let mut app = started();
    pick(&mut app, "Move to workspace…");
    app.wait_until("the dialog", |a| a.h.by_key(aiden_desktop::attach_workspace::ATTACH_DIALOG_KEY).is_some());
    app.press("Escape");
    app.pump();
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();
    let path = app.paths().user_data.join("chats").join(format!("{chat}.json"));
    let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).expect("the chat")).expect("JSON");
    record["botId"] = "bot-planner".into();
    std::fs::write(&path, record.to_string()).expect("write the chat");
    let app = app.relaunch();
    assert!(!aiden_desktop::attach_workspace::can_move(app.state(), &chat));
}

#[test]
fn a_page_and_the_message_box_are_a_command_away() {
    let mut app = started();
    pick(&mut app, "Go to Profile");
    assert_eq!(app.state().route().path(), "/profile");
    // No conversation, message box or panel here: the words say so.
    assert!(!can_run(&app, CommandId::ComposerFocus));
    for (id, words) in [
        (CommandId::FocusChat, "There’s no conversation on this page."),
        (CommandId::FocusPanel, "No side panel is open."),
    ] {
        assert!(run(&mut app, id));
        assert!(app.has_text(words), "{words}");
    }
    run(&mut app, CommandId::NavigateBack);
    app.wait_until("back in the chat", |a| a.state().open_chat_id().is_some());
    assert!(can_run(&app, CommandId::NavigateForward));

    run(&mut app, CommandId::FocusSidebar);
    let open = aiden_shell::sidebar::chat_key(app.state().open_chat_id().expect("the open chat"));
    assert_eq!(focused(&app), open);
    pick(&mut app, "Focus composer");
    assert_eq!(focused(&app), COMPOSER_INPUT_KEY);
    run(&mut app, CommandId::FocusChat);
    assert_eq!(focused(&app), "conversation");

    // The work surface beside the chat is the panel.
    pick(&mut app, "Open Context");
    app.h.focus(COMPOSER_INPUT_KEY);
    pick(&mut app, "Focus side panel");
    assert_eq!(focused(&app), aiden_desktop::environment_ui::selected_strip_key(app.state()));

    // A hidden sidebar names the key that shows it.
    run(&mut app, CommandId::SidebarToggle);
    app.advance_clock(1_000);
    run(&mut app, CommandId::FocusSidebar);
    assert!(app.has_text_containing("Show the sidebar first ("));
}

#[test]
fn back_and_forward_run_only_with_somewhere_to_go() {
    let mut app = started();
    pick(&mut app, "Go to Profile");
    assert!(can_run(&app, CommandId::NavigateBack));
    assert!(!can_run(&app, CommandId::NavigateForward));
}

/// Previous Chat and Next Chat are on only with a chat there (`chat-sidebar.tsx:1884-1897`).
#[test]
fn a_step_is_offered_only_with_a_chat_to_step_to() {
    let mut app = started();
    let step = |app: &AppHarness| (can_run(app, CommandId::ChatPrevious), can_run(app, CommandId::ChatNext));
    assert_eq!(step(&app), (false, false), "one chat has no neighbour");
    app.h.update(|s, _| s.new_chat(None));
    app.send("A second chat");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let (previous, next) = step(&app);
    assert!(previous != next, "the open chat is at one end of the list");
    let open = app.state().open_chat_id().map(str::to_owned);
    run(&mut app, if next { CommandId::ChatNext } else { CommandId::ChatPrevious });
    assert_ne!(app.state().open_chat_id().map(str::to_owned), open);
    assert_eq!(step(&app), (next, previous), "and now at the other");
}

/// The side panel is the work surface beside the chat, not the terminal under it
/// (`workbench-panel.tsx:448`).
#[test]
fn focus_side_panel_passes_the_terminal() {
    let mut app = started();
    run(&mut app, CommandId::TerminalToggle);
    assert!(app.state().terminal.is_open());
    app.h.focus(COMPOSER_INPUT_KEY);
    run(&mut app, CommandId::FocusPanel);
    assert!(app.has_text("No side panel is open."));
    assert_eq!(focused(&app), COMPOSER_INPUT_KEY);

    pick(&mut app, "Open Context");
    app.h.focus(COMPOSER_INPUT_KEY);
    run(&mut app, CommandId::FocusPanel);
    assert_eq!(focused(&app), aiden_desktop::environment_ui::selected_strip_key(app.state()));
}

/// The system-wide key for the message box goes to it, and not to Quick Chat.
#[test]
fn the_global_composer_key_focuses_the_message_box() {
    let mut app = started();
    run(&mut app, CommandId::FocusSidebar);
    assert_ne!(focused(&app), COMPOSER_INPUT_KEY);
    app.h.update(|s, tx| menu::run_global(s, CommandId::ComposerFocus, tx));
    app.pump();
    assert_eq!(focused(&app), COMPOSER_INPUT_KEY);
    assert!(!app.quick_chat_visible());
    app.h.update(|s, tx| menu::run_global(s, CommandId::QuickChatToggle, tx));
    app.pump();
    assert!(app.quick_chat_visible(), "its own key opens Quick Chat");
}
