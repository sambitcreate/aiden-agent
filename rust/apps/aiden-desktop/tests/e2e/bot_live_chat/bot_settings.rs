//! A Bot's Settings against its next request to the model: what is switched off under Tools is not
//! offered, and what the person wrote as instructions is what the model is told.
//! Main: `AccessSection` in bot-advanced.tsx:393 and bot-instructions-editor.tsx.

use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use aiden_mcp::server::McpServer;

use super::connectors::{never_ask, offered};
use super::outside_content::{ask, create_bot, launch, open};
use crate::bot_access_requests::create_custom_bot_with;
use crate::mcp_turn::{ShellConnector, connect_as_a_save_does, save_servers};

const BOT: &str = "bot-linked";
const ECHO: &str = "fixture__echo";
const FIELD: &str = "bot-instructions";

pub(super) fn open_settings(app: &mut AppHarness) {
    if !app.state().bots_ui.panel_open {
        app.click_button("Show panel");
    }
    app.click_role("tab", "Settings");
    app.wait_until("the Bot's tools", |a| a.button("Disable a tool").is_some());
}

pub(super) fn save(app: &mut AppHarness) {
    app.click_button("Save");
    app.wait_until("Saved", |a| a.has_text("Saved") && a.role("region", "Unsaved changes").is_none());
}

pub(super) fn disable(app: &mut AppHarness, tool: &str) {
    app.click_button("Disable a tool");
    app.wait_until("the picker", |a| a.role("dialog", "Disable a tool").is_some());
    super::snap(app, "bot-settings-tool-picker");
    app.click_role("option", tool);
    app.wait_until("the tool to be off", |a| a.button(&format!("Turn on {tool}")).is_some());
}

/// Whether the model was offered the connector's tool for `prompt`.
fn has_echo(app: &mut AppHarness, prompt: &str) -> bool {
    ask(app, prompt, Vec::new());
    let tools = offered(app, prompt);
    assert!(!tools.is_empty(), "the model was asked");
    tools.iter().any(|tool| tool == ECHO)
}

/// Every message of the last request that carries `prompt`.
fn told(app: &AppHarness, prompt: &str) -> String {
    let requests = app.provider.requests();
    let mut bodies = requests.iter().rev().map(|request| aiden_json::to_string(&request.body));
    bodies.find(|body| body.contains(prompt)).expect("the request")
}

/// main: bot-advanced.tsx:393 `AccessSection`: an app switched off is off after Save and after a restart,
/// the Bot's requests don't have it, and it can be switched on again
#[test]
fn an_app_switched_off_in_settings_leaves_the_requests_until_it_is_switched_on() {
    let mut app = launch(Options::default().empty());
    app.resize((1280.0, 900.0));
    never_ask(&app);
    let connector = ShellConnector::add(&app, "true");
    connect_as_a_save_does(&mut app, &connector.server.id);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    assert!(has_echo(&mut app, "Which lines are there?"));

    open_settings(&mut app);
    disable(&mut app, "Fixture");
    super::snap(&mut app, "bot-settings-tool-off");
    save(&mut app);
    assert!(app.button("Turn on Fixture").is_some(), "Save keeps it in sight");
    assert!(app.button("Turn on Run commands").is_none(), "nothing else went off");
    assert!(!has_echo(&mut app, "And without the app?"));

    let mut app = app.relaunch();
    app.wait_until("the connector to connect", |a| a.state().services.mcp.has_existing_connector("mcp-fixture"));
    open(&mut app, BOT);
    open_settings(&mut app);
    assert!(app.button("Turn on Fixture").is_some(), "{}", app.h.tree());
    assert!(!has_echo(&mut app, "And after a restart?"));
    app.click_button("Turn on Fixture");
    app.wait_until("the switch", |a| a.button("Turn on Fixture").is_none());
    save(&mut app);
    assert!(has_echo(&mut app, "And with it again?"));

    // Only "Use everything" gives it back what the person connects later.
    app.click_button("Use everything");
    save(&mut app);
    let access = app.state().services.bots.runtime.app_service.bot_access(BOT).expect("the access");
    assert_eq!(access.access_mode, "full");
    assert!(app.button("Use everything").is_none());
}

/// rust-only: an app that was given to a Bot and then switched off in Settings holds back every other
/// change of its access. The Settings name it and can take it away; main hides it (`toolOptions` lists only
/// what is available) and refuses every Save
#[test]
fn an_app_that_is_away_is_named_and_can_be_taken_from_the_bot() {
    let mut app = launch(Options::default().empty());
    app.resize((1280.0, 900.0));
    never_ask(&app);
    let connector = ShellConnector::add(&app, "true");
    connect_as_a_save_does(&mut app, &connector.server.id);
    let bot = create_custom_bot_with(&mut app, BOT, &["Fixture"]);
    app.h.update(|s, _| s.open_bot_route(&bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
    save_servers(&app, &[McpServer { enabled: false, ..connector.server.clone() }]);
    app.state().services.mcp.disconnect(&connector.server.id);

    open_settings(&mut app);
    assert!(app.has_text("Connected apps · Not available right now"), "{}", app.h.tree());
    app.click_button("Turn on Run commands");
    app.click_button("Save");
    app.wait_until("the reason", |a| a.has_text_containing("Fixture isn’t available right now."));
    assert!(app.role("region", "Unsaved changes").is_some(), "the switch waits");
    app.click_button("Turn off Fixture");
    save(&mut app);
    let access = app.state().services.bots.runtime.app_service.bot_access(&bot).expect("the access");
    let custom = access.custom.expect("chosen access");
    assert!(custom.shell_enabled);
    assert!(custom.connection_ids.is_empty());
    ask(&mut app, "What is new?", Vec::new());
}

/// rust-only: while Skills are switched off for the whole app, the skills a Bot was given wait, and the rest
/// of its access can still be saved (`retainedBindings` in main's `saveBotAccess`)
#[test]
fn a_bots_skills_wait_while_skills_are_off_for_the_app() {
    let mut app = launch(Options::default().empty());
    app.resize((1280.0, 900.0));
    let skill = app.paths().home.join(".agents/skills/meal-notes");
    std::fs::create_dir_all(&skill).expect("the skill's folder");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: meal-notes\ndescription: Notes about meals\n---\nWrite it down.\n",
    )
    .expect("the skill");
    let mut app = app.relaunch();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    open_settings(&mut app);
    disable(&mut app, "Run commands");
    save(&mut app);
    let service = &app.state().services.bots.runtime.app_service;
    let given = service.bot_access(BOT).expect("the access").custom.expect("chosen access").skill_ids;
    let catalog = service.capability_catalog(DESKTOP_AUDIENCE_ID, Some(BOT)).expect("the catalog");
    let notes = catalog.skills.iter().find(|skill| skill.label == "meal-notes").expect("the skill is offered");
    assert!(given.contains(&notes.id));

    let mut patch = aiden_json::Object::new();
    patch.insert("skillsEnabled", false.into());
    app.state().services.stores.patch_settings(patch).expect("skills off");
    app.click_button("Turn on Run commands");
    save(&mut app);
    let access = app.state().services.bots.runtime.app_service.bot_access(BOT).expect("the access");
    let custom = access.custom.expect("chosen access");
    assert!(custom.shell_enabled);
    assert_eq!(custom.skill_ids, given);
}

/// main: bot-instructions-editor.tsx: the text is saved and is what the next request tells the model; a
/// closed edit comes back. rust-only: what the Bot saved meanwhile is shown before it is replaced
#[test]
fn edited_instructions_are_in_the_next_request() {
    let mut app = launch(Options::default().empty());
    app.resize((1280.0, 900.0));
    create_bot(&app, BOT);
    open(&mut app, BOT);
    ask(&mut app, "What do you do?", Vec::new());
    assert!(told(&app, "What do you do?").contains("Reads the news."));

    open_settings(&mut app);
    // The row is named by its label alone (`bot-advanced.tsx:597`).
    app.click_button("Instructions");
    app.wait_until("the editor", |a| a.role("dialog", "Instructions").is_some());
    app.fill(FIELD, "Waters the plants.");
    super::snap(&mut app, "bot-settings-instructions");
    app.click_button("Cancel");
    app.wait_until("the editor to close", |a| a.role("dialog", "Instructions").is_none());
    app.click_button("Instructions");
    app.wait_until("the kept edit", |a| a.has_text("Your unsaved edit is back."));

    let bots = &app.state().services.bots;
    bots.update_bot(BOT, |input| input.instructions = "Reads the mail.".to_owned()).expect("the Bot's own change");
    app.click_key("bot-instructions-confirm");
    app.wait_until("the other text", |a| a.has_text("Reads the mail."));
    let saved = |app: &AppHarness| app.state().services.bots.get_bot(BOT).expect("read").expect("the Bot").instructions;
    assert_eq!(saved(&app), "Reads the mail.", "nothing is replaced unseen");
    super::snap(&mut app, "bot-settings-instructions-newer");
    app.click_button("Save anyway");
    app.wait_until("the editor to close", |a| a.role("dialog", "Instructions").is_none());
    assert_eq!(saved(&app), "Waters the plants.");
    assert!(app.has_text("Waters the plants."), "Settings show them");

    ask(&mut app, "And now?", Vec::new());
    let told = told(&app, "And now?");
    assert!(told.contains("Waters the plants.") && !told.contains("Reads the news."), "{told}");
}
