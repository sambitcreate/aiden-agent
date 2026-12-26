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
