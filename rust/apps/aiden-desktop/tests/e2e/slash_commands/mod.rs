//! The composer's slash commands do what they say, through the running app
//! (`renderer/shared/slash-commands.ts`, `selectSlashResult` in `renderer/components/composer.tsx`).

mod draft_files;
mod drafts;
mod history_fork;
mod sign_out;

use aiden_desktop::command_palette::PaletteMode;
use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};

/// The commands a new chat's palette once left out.
const APP_COMMANDS: [&str; 16] = [
    "session",
    "resume",
    "login",
    "logout",
    "providers",
    "assistant",
    "terminal",
    "environment",
    "quick-view",
    "review",
    "sidebar",
    "editor",
    "access",
    "connectors",
    "skills",
    "theme",
];

/// A chat with one answer, in a workspace folder.
fn started() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Slash Commands"));
    app.finish_lm_studio_onboarding();
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app
}

/// Types `text` in the composer and sends it.
fn submit(app: &mut AppHarness, text: &str) {
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(text);
    app.pump();
    app.press("Enter");
    app.pump();
}

fn draft(app: &AppHarness) -> &str {
    &app.state().composer.edit.text
}

fn message_count(app: &AppHarness) -> usize {
    app.state().transcript.messages.len()
}

fn settings_section(app: &AppHarness) -> Option<String> {
    app.state().route().path().split_once("section=").map(|(_, section)| section.to_owned())
}

#[test]
fn the_palette_offers_every_command() {
    let mut app = started();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/");
    app.pump();
    let offered: Vec<&str> =
        APP_COMMANDS.into_iter().filter(|command| app.h.by_key(&format!("slash-option-{command}")).is_some()).collect();
    assert_eq!(offered, APP_COMMANDS);
}

#[test]
fn model_opens_the_model_list_and_leaves_no_text() {
    let mut app = started();
    submit(&mut app, "/model");
    assert_eq!(app.state().command_palette.as_ref().map(|palette| palette.mode), Some(PaletteMode::Models));
    assert_eq!(draft(&app), "");
}

#[test]
fn resume_and_theme_open_the_palette_where_they_say() {
    let mut app = started();
    submit(&mut app, "/resume");
    assert_eq!(app.state().command_palette.as_ref().map(|palette| palette.mode), Some(PaletteMode::Chats));
    // From the chats back to the palette's first page, and out of it.
    app.press("Escape");
    app.press("Escape");
    app.pump();
    assert!(app.state().command_palette.is_none());
    submit(&mut app, "/theme");
    assert_eq!(app.state().command_palette.as_ref().map(|palette| palette.mode), Some(PaletteMode::Settings));
}

#[test]
fn settings_commands_open_their_section() {
    for (command, section) in [
        ("/hotkeys", "shortcut"),
        ("/login", "providers"),
        ("/providers", "providers"),
        ("/connectors", "mcp"),
        ("/skills", "skills"),
    ] {
        let mut app = started();
        submit(&mut app, command);
        assert_eq!(settings_section(&app).as_deref(), Some(section), "{command}");
        assert_eq!(draft(&app), "", "{command}");
    }
}

#[test]
fn name_opens_the_rename_dialog_with_the_chats_title() {
    let mut app = started();
    // The first Enter fills in the command, which takes a name; the second one runs it without.
    submit(&mut app, "/name");
    assert_eq!(draft(&app), "/name ");
    app.press("Enter");
    app.pump();
    assert!(app.role("dialog", "Rename chat").is_some());
    assert_eq!(draft(&app), "");
}

#[test]
fn rename_with_words_starts_the_dialog_with_them_and_sends_nothing() {
    let mut app = started();
    let messages = message_count(&app);
    submit(&mut app, "/rename Trip to Kyoto");
    assert!(app.role("dialog", "Rename chat").is_some());
    assert_eq!(message_count(&app), messages, "the words are not a message");
    app.wait_until("the name field has the keyboard", |a| {
        a.h.focused().as_deref() == Some(aiden_shell::dialogs::RENAME_INPUT)
    });
    app.press("Enter");
    app.wait_until("the chat takes the new name", |a| a.state().top.title == "Trip to Kyoto");
}

#[test]
fn delete_asks_before_it_deletes() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned);
    submit(&mut app, "/delete");
    assert!(app.role("alertdialog", "Delete this chat?").is_some());
    assert_eq!(app.state().open_chat_id().map(str::to_owned), chat, "nothing is deleted before the answer");
}

#[test]
fn session_shows_what_is_stored_about_the_chat() {
    let mut app = started();
    submit(&mut app, "/session");
    assert!(app.role("dialog", "Session details").is_some());
    let facts: Vec<String> =
        app.all("listitem").into_iter().filter_map(|node| node.name().map(str::to_owned)).collect();
    for expected in ["Workspace: Slash Commands", "Messages: 2", "Attachments: 0"] {
        assert!(facts.iter().any(|fact| fact == expected), "{expected} in {facts:?}");
    }
    assert!(app.state().modal_open(), "the window behind it waits");
    app.press("Escape");
    app.wait_until("Escape closes it", |a| a.role("dialog", "Session details").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
}

#[test]
fn panel_commands_open_their_panels() {
    let mut app = started();
    submit(&mut app, "/environment");
    assert!(app.state().environment_ui.tools_open);
    submit(&mut app, "/environment");
    assert!(!app.state().environment_ui.tools_open);

    submit(&mut app, "/review");
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Review);

    let shown = app.state().environment_ui.quick_view_open;
    submit(&mut app, "/quick-view");
    assert_eq!(app.state().environment_ui.quick_view_open, !shown);

    let collapsed = app.state().shell.split.state().collapsed;
    submit(&mut app, "/sidebar");
    assert_eq!(app.state().shell.split.state().collapsed, !collapsed);
}

#[test]
fn terminal_opens_the_drawer() {
    let mut app = started();
    submit(&mut app, "/terminal");
    app.wait_until("the terminal opens", |a| a.state().terminal.is_open());
}

/// `terminal.unavailableReason` (`root-view.tsx`): a folder Aiden may not touch gets no shell, and
/// the shortcut says why.
#[test]
fn the_terminal_stays_closed_where_workspace_access_is_off() {
    let options = Options::default().with_workspace("No Access").with_workspace_permission("none");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    submit(&mut app, "/terminal");
    assert!(!app.state().terminal.is_open());
    assert!(app.has_text_containing("the terminal can't open"));
}

#[test]
fn access_opens_the_approvals_menu_from_the_composer() {
    let mut app = started();
    submit(&mut app, "/access");
    let state = app.state();
    assert!(state.composer.approvals_menu_open, "the approvals menu");
    assert!(!state.modal_open());
    assert_eq!(settings_section(&app), None);
    assert_eq!(draft(&app), "");
}

#[test]
fn a_side_question_by_its_alias_is_not_a_message() {
    let mut app = started();
    let messages = message_count(&app);
    submit(&mut app, "/side-question What did I ask?");
    assert_eq!(draft(&app), "");
    assert_eq!(message_count(&app), messages);
    app.wait_until("the side question is answered beside the chat", |a| {
        a.h.by_key(aiden_feature_composer::BTW_CARD_KEY).is_some()
    });
}

/// `sendComposerPayload`: a question that was refused comes back to the box it was typed in.
#[test]
fn a_refused_side_question_returns_to_its_chats_box() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    let refused = "The side question could not start.";
    app.with_app(|s| s.turns.btw.test_seams.refuse_start = Some(refused.to_owned()));
    submit(&mut app, "/btw What did I ask?");
    assert_eq!(draft(&app), "/btw What did I ask?");
    assert_eq!(app.state().live_toasts(), [refused]);

    // A refusal that comes once another chat is open: that chat's box is left alone.
    app.with_app(|s| {
        s.turns.btw.test_seams.refuse_start = None;
        s.turns.btw.test_seams.hold_starts = true;
    });
    app.press("Enter");
    app.pump();
    assert_eq!(draft(&app), "");
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Home));
    app.pump();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("Another matter");
    app.with_app(|s| s.settle_held_btw_start_for_tests(&chat, Err(refused.to_owned())));
    app.pump();
    assert_eq!(draft(&app), "Another matter");
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat }));
    app.pump();
    assert_eq!(draft(&app), "/btw What did I ask?");
    let card = &app.state().turns.btw;
    assert!(card.views.is_empty(), "the refused question has no card");
}

/// The list and Send agree about `/visualize`: it starts a chat, and only the setting stops it.
#[test]
fn visualize_is_offered_wherever_it_can_be_sent() {
    let offered = |app: &AppHarness| {
        let row = app.h.by_key("slash-option-visualize").expect("the row");
        !row.name().unwrap_or_default().contains("Unavailable")
    };
    let mut app = AppHarness::launch(Options::default().with_workspace("Slash Commands"));
    app.finish_lm_studio_onboarding();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/visualize");
    app.pump();
    assert!(offered(&app), "a new chat");
    let drawn = app.with_app(|s| std::mem::replace(&mut s.appearance.inline_visuals, aiden_theme::InlineVisuals::Off));
    app.pump();
    assert!(!offered(&app), "visuals turned off");
    app.type_text(" a chart of rainfall");
    app.press("Enter");
    app.pump();
    assert_eq!(draft(&app), "/visualize a chart of rainfall");
    app.with_app(|s| s.appearance.inline_visuals = drawn);
    app.press("Enter");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    assert_eq!(draft(&app), "");
}

/// A command that cannot run says why and keeps the words.
#[test]
fn a_command_with_nothing_to_act_on_stays_in_the_box() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Slash Commands"));
    app.finish_lm_studio_onboarding();
    submit(&mut app, "/session");
    assert_eq!(draft(&app), "/session");
    assert!(app.role("dialog", "Session details").is_none());
    assert_eq!(app.state().open_chat_id(), None, "it is not sent as a message");
    assert!(app.has_text_containing("Open a chat first."));
}
