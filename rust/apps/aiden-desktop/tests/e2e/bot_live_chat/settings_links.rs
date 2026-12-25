//! What Settings and the Bot templates know about each other's side: a connector names the Bots that
//! use it, the Web Search and Remote Access pages mention Bots, the Bot tool activity switch follows a
//! Bot set to Detailed, and a template shows which of its apps are connected.

use aiden_bots::types::{BotChatActivityLevel, BotCreateInput, resolve_bot_chat_activity};
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::AppHarness;
use aiden_feature_settings::appearance::TOOL_ACTIVITY_KEY;
use aiden_settings_core::SettingsSection;

use crate::bot_connect_card::{bot_with_card, connect_notion, launch, open_bot};
use crate::bot_live_chat::create_bot;
use crate::settings_unification::{click_revealed, reveal};

/// Two Bots: one with Custom access that was given Notion, and one with Full access.
fn launch_with_a_bot_that_uses_notion() -> AppHarness {
    let mut app = launch();
    connect_notion(&app);
    let bots = &app.state().services.bots.runtime;
    bots.app_service
        .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some("bot-open".to_owned()),
            bot: BotCreateInput::new("Open Keeper", "Does everything").description("Does everything"),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: None,
        })
        .expect("create the Full access Bot");
    bot_with_card(&app, "bot-notes", "Note Keeper");
    open_bot(&mut app, "Note Keeper");
    app.wait_until("the card asks to add Notion", |a| a.role("group", "Connect Notion").is_some());
    app.click_button("Connect Notion");
    app.wait_until("Notion joined the Bot's access", |a| a.role("group", "Notion").is_some());
    app
}

/// Settings opens from Aiden's own sidebar, not from the Bots one.
fn open_settings_section(app: &mut AppHarness, section: SettingsSection) {
    if app.button("Back to Aiden").is_some() {
        app.click_button("Back to Aiden");
        app.wait_until("Aiden's sidebar", |a| a.button("Settings").is_some());
    }
    crate::open_settings_section(app, section);
}

fn open_notion_connector(app: &mut AppHarness) {
    open_settings_section(app, SettingsSection::Mcp);
    app.wait_until("the connector tile", |a| a.h.by_key("connector-tile-preset-notion").is_some());
    click_revealed(app, "connector-tile-preset-notion");
}

/// rust-only (main/handlers/phase2.ts:185-215): the Bots whose Custom access names a connector are
/// named before it is removed. A Full access Bot reaches every connector and is not listed.
#[test]
fn removing_a_connector_a_bot_uses_names_the_bot() {
    let mut app = launch_with_a_bot_that_uses_notion();
    open_notion_connector(&mut app);
    app.wait_until("the Advanced disclosure", |a| a.h.by_key("mcp-detail-advanced").is_some());
    click_revealed(&mut app, "mcp-detail-advanced");
    app.wait_until("the remove button", |a| a.h.by_key("mcp-remove-preset-notion").is_some());
    click_revealed(&mut app, "mcp-remove-preset-notion");
    app.wait_until("the confirmation names the Bot", |a| {
        a.has_text_containing(
            "Bot “Note Keeper” uses this connector. They will stop running with it until you choose another connector.",
        )
    });
    assert!(!app.has_text_containing("Open Keeper"), "a Full access Bot does not depend on one connector");
}

/// rust-only (renderer/components/settings/mcp-settings.tsx:276-296): a connector that only a Bot
/// uses is not switched off without asking.
#[test]
fn switching_off_a_connector_only_a_bot_uses_asks_first() {
    let mut app = launch_with_a_bot_that_uses_notion();
    open_notion_connector(&mut app);
    let enabled = |a: &AppHarness| a.state().services.mcp.configured_servers()[0].enabled;
    app.wait_until("the switch", |a| a.role("switch", "Enable Notion").is_some());
    app.click_role("switch", "Enable Notion");
    app.wait_until("the question", |a| a.has_text_containing("Bot “Note Keeper” uses this connector."));
    assert!(enabled(&app), "nothing is saved before the answer");
}

/// rust-only (renderer/components/settings/web-search-settings.tsx:2030-2057).
#[test]
fn web_search_settings_lead_to_the_bot_and_schedule_grants() {
    let mut app = launch();
    open_settings_section(&mut app, SettingsSection::Websearch);
    app.wait_until("the grants", |a| {
        a.has_text_containing("Bots and schedules still require their own explicit Web Search grant.")
    });
    click_revealed(&mut app, "settings-web-search-bot-grants");
    app.wait_until("the Bots page", |a| a.role("navigation", "Bots").is_some());
    assert_eq!(app.state().route().path(), "/bots");

    // Leaving Bots goes back to the page it was opened from.
    app.click_button("Back to Aiden");
    app.wait_until("the schedule grants", |a| a.h.by_key("settings-web-search-schedule-grants").is_some());
    click_revealed(&mut app, "settings-web-search-schedule-grants");
    app.wait_until("the Scheduled page", |a| a.state().route().path() == "/scheduled");
}

/// rust-only (renderer/components/settings/appearance-settings.tsx:346): until the person chooses,
/// "Show tool activity" is on when a Bot is set to Detailed, and one press turns it off.
#[test]
fn show_tool_activity_starts_on_for_a_detailed_bot() {
    let mut app = launch();
    let bot_id = create_bot(&mut app, "Meal Planner");
    let on = |a: &AppHarness| a.has_state("switch", "Show tool activity", "checked");
    open_settings_section(&mut app, SettingsSection::Appearance);
    app.wait_until("the switch", |a| a.h.by_key(TOOL_ACTIVITY_KEY).is_some());
    assert!(!on(&app), "no Bot is Detailed yet");

    app.state()
        .services
        .bots
        .update_bot(&bot_id, |input| {
            let mut activity = resolve_bot_chat_activity(None);
            activity.level = BotChatActivityLevel::Detailed;
            input.chat_activity = Some(activity);
        })
        .expect("set the Bot to Detailed");
    app.wait_until("the switch follows the Bot", on);

    reveal(&mut app, TOOL_ACTIVITY_KEY);
    app.click_role("switch", "Show tool activity");
    app.wait_until("one press turns it off", |a| !on(a));
    assert_eq!(app.state().appearance.show_tool_activity, Some(false));
}

/// rust-only (renderer/main/bots/bot-templates-dialog.tsx:170, use-connection-setup.tsx `isConnected`).
#[test]
fn a_template_shows_which_of_its_apps_are_connected() {
    let mut app = launch();
    connect_notion(&app);
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Create");
    app.wait_until("Templates menuitem", |a| a.role("menuitem", "Templates").is_some());
    app.click_role("menuitem", "Templates");
    app.wait_until("the templates", |a| a.role("dialog", "Templates").is_some());
    app.click_key("template-card-chief-of-staff");
    let says = |a: &AppHarness, plugin: &str, text: &str| {
        let Some(row) = a.h.by_key(&format!("template-app-{plugin}")) else { return false };
        let inside = format!("{}/", row.info.path);
        a.h.elements().into_iter().any(|e| e.path.starts_with(&inside) && e.text.as_deref() == Some(text))
    };
    app.wait_until("Notion reads Connected", |a| says(a, "notion", "Connected"));
    assert!(says(&app, "gmail", "Not connected"), "an app that was never set up");
}

/// rust-only (renderer/components/settings/remote-access-settings.tsx names Bots when they are on):
/// a phone reaches Bots too, so Remote Access says so.
#[test]
fn remote_access_says_a_phone_reaches_bots_too() {
    let mut app = launch();
    open_settings_section(&mut app, SettingsSection::RemoteAccess);
    app.wait_until("Bots in the description", |a| {
        a.has_text_containing("Use your Bots and workspaces from your phone")
    });
}
