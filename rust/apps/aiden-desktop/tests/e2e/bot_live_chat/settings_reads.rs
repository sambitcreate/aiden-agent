//! What the Settings of a Bot and the New bot dialog read apart from the window: neither waits for a
//! connector, and both follow what changes meanwhile (`queryKeys.botCapabilityCatalog` in
//! renderer/main/bots/bot-advanced.tsx and bot-create-flow.tsx).

use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::ScheduledSettingsHost as _;

use super::bot_settings::{disable, open_settings, save};
use super::outside_content::{create_bot, launch, open};
use crate::bot_access_requests::{create_custom_bot, share_folder};
use crate::mcp_turn::{ShellConnector, connect_as_a_save_does};

const BOT: &str = "bot-linked";
/// How long a connector may take to answer.
const THE_CONNECTORS_TIME: Duration = Duration::from_secs(10);

fn started() -> AppHarness {
    let mut app = launch(Options::default().empty());
    app.resize((1280.0, 1400.0));
    app
}

/// A connector that never answers would hold the window for its ten seconds.
#[test]
fn a_bots_settings_open_while_a_connector_is_silent() {
    let mut app = started();
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let connector = ShellConnector::add_silent(&app);
    app.click_button("Show panel");
    let since = SystemClock::new();
    app.click_role("tab", "Settings");
    app.wait_until("Settings", |a| a.h.by_key("ba-delete-bot").is_some());
    let waited = since.monotonic();
    assert!(waited < THE_CONNECTORS_TIME / 2, "the window stood still for {waited:?}");
    assert!(app.role("status", "Loading the model").is_some(), "{}", app.h.tree());
    assert!(!app.has_text("No AI model yet"));
    app.wait_until("the tools", |a| a.button("Disable a tool").is_some());
    assert!(app.role("status", "Loading the model").is_none());
    assert!(connector.starts() <= 1, "one read asks it once");
}

#[test]
fn the_new_bot_dialog_opens_while_a_connector_is_silent_and_makes_the_bot() {
    let mut app = started();
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let connector = ShellConnector::add_silent(&app);
    app.click_button("Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    let since = SystemClock::new();
    app.click_role("menuitem", "New bot");
    app.wait_until("the dialog", |a| a.role("dialog", "New bot").is_some());
    let waited = since.monotonic();
    assert!(waited < THE_CONNECTORS_TIME / 2, "the window stood still for {waited:?}");
    app.wait_until("the connector is asked", |_| connector.starts() > 0);
    connector.set_ready(true);
    app.fill("bot-create-name", "Gardener");
    app.press("Enter");
    app.wait_until("its chat", |a| a.state().bots_ui.chat_pane.bot_name == "Gardener");
    assert!(app.role("dialog", "New bot").is_none());
}

/// An app that connects while Settings are open is there to give, without opening them again.
#[test]
fn an_app_that_connects_shows_in_the_open_settings() {
    let mut app = started();
    create_bot(&app, BOT);
    open(&mut app, BOT);
    open_settings(&mut app);
    disable(&mut app, "Run commands");
    save(&mut app);
    let connector = ShellConnector::add(&app, "true");
    assert!(app.button("Turn on Fixture").is_none(), "{}", app.h.tree());
    connect_as_a_save_does(&mut app, &connector.server.id);
    app.wait_until("the app in the list", |a| a.button("Turn on Fixture").is_some());
}

/// "Turn on Scheduled tasks" gives back the tool that needs them.
#[test]
fn turning_scheduled_tasks_on_offers_the_schedules_tool() {
    let mut app = started();
    create_bot(&app, BOT);
    open(&mut app, BOT);
    app.h.update(|s, _| s.scheduled_settings_set_enabled(false));
    open_settings(&mut app);
    disable(&mut app, "Run commands");
    save(&mut app);
    assert!(app.button("Turn on Schedules").is_none(), "{}", app.h.tree());
    app.click_button("Turn on Scheduled tasks");
    app.wait_until("the tool", |a| a.button("Turn on Schedules").is_some());
}

/// main: `botHasDriftedGrants`: a folder that is gone stays in the list until it is taken away
#[test]
fn a_folder_that_is_gone_can_be_taken_from_the_bot() {
    let mut app = started();
    let bot = create_custom_bot(&mut app, "Planner");
    share_folder(&app, &bot, "Receipts", None);
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    open_settings(&mut app);
    assert!(app.has_text("Files"));
    assert!(app.has_state("switch", "Allow Receipts", "checked"), "{}", app.h.tree());
    app.click_button("Close Bot panel");

    std::fs::remove_dir_all(app.paths().home.join("Documents/Receipts")).expect("the folder goes");
    open_settings(&mut app);
    app.click_button("Turn on Run commands");
    app.click_role("switch", "Allow Receipts");
    save(&mut app);
    let access = app.state().services.bots.runtime.app_service.bot_access(&bot).expect("the access");
    let custom = access.custom.expect("chosen access");
    assert!(custom.shell_enabled);
    assert_eq!(custom.file_scope_ids.len(), 1, "its own folder is left: {:?}", custom.file_scope_ids);
}
