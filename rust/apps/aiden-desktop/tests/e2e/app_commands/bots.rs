//! Go to Bots, Open a Bot… and Bubble this Bot, on the desktop and in the palette's Bots page.

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_desktop::command_palette::PaletteMode;
use aiden_desktop::command_palette::tabs::tab_key;
use aiden_shell_core::focus::FocusRegion;

use super::*;

fn with_bots() -> AppHarness {
    let mut app = started();
    let bots = app.state().services.bots.runtime.app_service.clone();
    bots.initialize().expect("the Bot service starts");
    for (id, name, description) in
        [("bot-planner", "Planner", "Plans the week"), ("bot-inbox", "Inbox Helper", "Reads the mail")]
    {
        bots.create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot: BotCreateInput::new(name, "Help.").description(description),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .unwrap_or_else(|error| panic!("create {name}: {error}"));
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.wait_until("both Bots", |a| a.state().bots_ui.cached_bots.len() == 2);
    app
}

#[test]
fn the_bots_page_finds_a_bot_by_name_or_purpose_and_opens_it() {
    let mut app = with_bots();
    app.press("mod+k");
    app.type_text("Open a Bot");
    app.pump();
    app.press("Enter");
    assert_eq!(app.state().command_palette.as_ref().map(|palette| palette.mode), Some(PaletteMode::Bots));
    let box_ = app.role("combobox", "Search bots").expect("the Bots page's field");
    assert!(box_.info.focused);
    let names: Vec<String> = rows(&app).into_iter().map(|row| row.label).collect();
    assert_eq!(names.len(), 2, "{names:?}");

    // What a Bot is for finds it too.
    app.type_text("mail");
    app.pump();
    let found: Vec<(String, Option<String>)> = rows(&app).into_iter().map(|row| (row.label, row.secondary)).collect();
    assert_eq!(found, [("Inbox Helper".to_owned(), Some("Reads the mail".to_owned()))]);
    app.press("Enter");
    app.wait_until("the Bot's chat", |a| a.state().route().path() == "/bots/bot-inbox");
    assert!(app.state().command_palette.is_none());

    // The command is a recent one, and nothing matching says so.
    app.press("mod+k");
    assert_eq!(rows(&app).first().map(|row| row.id.clone()).as_deref(), Some("mode:bots"));
    app.click_key(&tab_key(PaletteMode::Bots));
    app.type_text("zzz");
    app.pump();
    assert!(app.has_text("No bots match “zzz”."));
}

#[test]
fn a_bots_chat_has_its_areas_and_shrinks_into_a_bubble() {
    let mut app = with_bots();
    assert!(!can_run(&app, CommandId::BotsBubble), "no Bot is open");
    pick(&mut app, "Go to Bots");
    app.wait_until("a Bot's page", |a| a.state().route().path().starts_with("/bots"));
    app.h.update(|s, _| s.open_bot_route("bot-planner"));
    app.wait_until("the Bot's chat", |a| a.role("textbox", "Message Planner").is_some());

    run(&mut app, CommandId::FocusChat);
    assert_eq!(focused(&app), "bcp-transcript");
    run(&mut app, CommandId::FocusSidebar);
    assert_eq!(focused(&app), aiden_feature_bots::bot_sidebar::row_key("bot-planner"));
    let areas: Vec<FocusRegion> =
        aiden_shell::split::regions(app.state()).into_iter().map(|region| region.region).collect();
    assert_eq!(areas.iter().filter(|area| **area == FocusRegion::Sidebar).count(), 1, "{areas:?}");

    assert!(can_run(&app, CommandId::BotsBubble));
    app.press("mod+alt+b");
    app.wait_until("the Bot in a bubble", |a| !can_run(a, CommandId::BotsBubble));
    let bubbles = app.state().services.bots.bubbles.current_state();
    assert!(aiden_feature_bot_bubbles::shared::is_bot_bubbled(&bubbles, "bot-planner"));
}

const PLANNER_BOX: &str = "bcp-composer";

fn open_planner(app: &mut AppHarness) {
    app.h.update(|s, _| s.open_bot_route("bot-planner"));
    app.wait_until("the Bot's chat", |a| a.role("textbox", "Message Planner").is_some());
}

fn path(app: &AppHarness) -> String {
    app.state().route().path()
}

/// Beside a Bot the sidebar shows the Bots, and ⌘1–⌘9, Previous Chat and Next Chat go through them
/// (`bot-sidebar.tsx`), from the message box and from the Go menu too.
#[test]
fn chat_steps_and_numbers_go_through_the_bots_while_their_list_shows() {
    let mut app = with_bots();
    open_planner(&mut app);
    let list = app.state().bots_ui.sidebar.visible_ids();
    assert_eq!(list.len(), 2, "{list:?}");
    let at = list.iter().position(|id| id == "bot-planner").expect("the open Bot is listed");
    let other = format!("/bots/{}", list[1 - at]);
    let (to_other, back) = if at == 0 {
        (CommandId::ChatNext, CommandId::ChatPrevious)
    } else {
        (CommandId::ChatPrevious, CommandId::ChatNext)
    };
    assert!(can_run(&app, to_other));
    assert!(!can_run(&app, back), "there is no Bot past the end of the list");

    app.h.focus(PLANNER_BOX);
    app.press(&format!("mod+{}", 2 - at));
    assert_eq!(path(&app), other);
    app.wait_until("the other Bot's message box", |a| a.role("textbox", "Message Inbox Helper").is_some());
    app.h.focus(PLANNER_BOX);
    app.press(&format!("mod+{}", at + 1));
    assert_eq!(path(&app), "/bots/bot-planner");

    let pick = |app: &mut AppHarness, id: CommandId| {
        app.h.update(|s, tx| assert!(menu::popup_pick(s, id.as_str(), tx), "{id:?}"));
        app.pump();
    };
    pick(&mut app, to_other);
    assert_eq!(path(&app), other);
    pick(&mut app, back);
    assert_eq!(path(&app), "/bots/bot-planner");
    // A number past the end opens no hidden project chat.
    run(&mut app, CommandId::ChatJump3);
    assert_eq!(path(&app), "/bots/bot-planner");
}

/// Go to Bots asks for the list itself, as the sidebar's Bots row does (`navigateToBotList`), also
/// from Inbox, whose own list stays beside a Bot otherwise.
#[test]
fn go_to_bots_shows_the_bot_list_from_inbox_too() {
    let mut app = with_bots();
    let list = |app: &AppHarness| app.role("navigation", "Bots").is_some();
    app.h.update(|s, _| s.shell.view = aiden_shell_core::sidebar::organize::SidebarView::Inbox);
    app.pump();
    run(&mut app, CommandId::BotsOpen);
    app.wait_until("the Bot list", list);

    // On the Bots page without having asked for the list, it still brings it.
    app.h.update(|s, _| s.navigate(Route::Home));
    app.h.update(|s, _| s.navigate(Route::parse("/bots")));
    app.pump();
    if path(&app) == "/bots" {
        assert!(!list(&app), "Inbox keeps its list");
    }
    run(&mut app, CommandId::BotsOpen);
    app.wait_until("the Bot list", list);
}

/// The terminal and the message box of the workspace are not in a Bot's chat.
#[test]
fn a_bots_chat_has_no_terminal_and_settings_has_no_message_box() {
    let mut app = with_bots();
    assert!(can_run(&app, CommandId::TerminalToggle) && can_run(&app, CommandId::ComposerAttach));
    open_planner(&mut app);
    assert!(!can_run(&app, CommandId::TerminalToggle));
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.pump();
    for id in [CommandId::ComposerAttach, CommandId::TerminalToggle, CommandId::ChatPrevious, CommandId::ChatNext] {
        assert!(!can_run(&app, id), "{id:?}");
    }
    app.press("mod+u");
    assert!(app.h.rt.file_dialog().is_none(), "no dialog opens for a message box that is not there");
}

#[test]
fn focus_side_panel_goes_to_the_open_bots_panel() {
    let mut app = with_bots();
    open_planner(&mut app);
    run(&mut app, CommandId::EnvironmentToggle);
    app.wait_until("the Bot's panel", |a| a.h.by_key("bot-panel-activity-tab").is_some());
    run(&mut app, CommandId::FocusChat);
    assert_eq!(focused(&app), "bcp-transcript");
    run(&mut app, CommandId::FocusPanel);
    assert_eq!(focused(&app), "bot-panel-activity-tab");
}
