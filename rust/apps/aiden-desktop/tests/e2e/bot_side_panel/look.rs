//! rust-only: how the Bot panel's pages and dialogs are laid out (main's `bot-*.tsx` with
//! `settings.css`), on the data `rust/tools/reference-shots/stories/bots-panel` shows main with.
//! Each test takes a picture for the reviewer when `AIDEN_SNAP_DIR` asks for one.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::health_section::{
    BotHealthCheckResult, BotHealthCheckStatus, BotHealthReport, BotHealthStatus,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

const PLANNER: &str = "bot-planner";
/// Tall enough to show a whole page.
const TALL: (f32, f32) = (1280.0, 2900.0);
const WINDOW: (f32, f32) = (1280.0, 900.0);

pub(crate) fn dark() -> bool {
    crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1")
}

pub(crate) fn snap(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    for _ in 0..30 {
        app.pump();
    }
    app.h.settle();
    if let Some(shot) = app.h.snap() {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("the pictures' folder");
        shot.write_png(&dir.join(format!("{name}-{}.png", if dark() { "dark" } else { "light" }))).expect("a picture");
    }
}

fn create(app: &AppHarness, id: &str, name: &str, about: &str, instructions: &str) {
    let service = &app.state().services.bots.runtime.app_service;
    service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot: BotCreateInput::new(name, instructions).description(about),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create a Bot");
}

/// Planner's chat with the panel on `view`.
fn panel(view: &str, size: (f32, f32)) -> AppHarness {
    let mut app = AppHarness::launch(Options { dark: dark(), ..Options::default() });
    app.resize(size);
    app.finish_lm_studio_onboarding();
    create(&app, PLANNER, "Planner", "Plans meals", "Plan meals for the week.\nKeep it simple.");
    create(&app, "bot-inbox", "Inbox Helper", "Email", "Sort my email.");
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Planner listed", |a| a.starting_with("button", "Planner").is_some());
    app.click_starting("button", "Planner");
    app.wait_until("Planner's chat", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Planner").is_some()
    });
    app.click_button("Show panel");
    app.wait_until("the panel", |a| a.role("complementary", "Bot panel").is_some());
    app.click_key(&format!("bot-panel-{view}-tab"));
    app.h.settle();
    app
}

fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("nothing is keyed {key}")).info.rect
}

fn check(id: &str, label: &str, status: BotHealthCheckStatus) -> BotHealthCheckResult {
    BotHealthCheckResult { id: id.to_owned(), status, label: label.to_owned() }
}

#[test]
fn settings_are_cards_with_each_control_under_its_words() {
    let mut app = panel("advanced", TALL);
    app.wait_until("the page", |a| a.h.by_key("ba-delete-bot").is_some());
    app.h.update(|s, _| {
        s.bots_ui.health_status = Some(BotHealthStatus::NeedsYou);
        s.bots_ui.health_report = Some(BotHealthReport {
            bot_id: PLANNER.to_owned(),
            checked_at: 1_797_237_000_000,
            trigger: "manual".to_owned(),
            results: vec![
                check("bot_state", "Bot", BotHealthCheckStatus::Ok),
                check("model", "AI model", BotHealthCheckStatus::Ok),
                check("connections", "Gmail needs reconnecting", BotHealthCheckStatus::NeedsYou),
            ],
        });
    });
    app.h.settle();
    snap(&mut app, "settings");
    // A switch stays beside its label; everything else goes under it, at the card's right edge.
    let (row, switch) = (rect(&app, "ba-notif-row"), rect(&app, "ba-notif-switch"));
    assert!(switch[0] > row[0] + row[2] / 2.0);
    let (words, delete) = (rect(&app, "ba-delete-bot-row-description"), rect(&app, "ba-delete-bot"));
    assert!(delete[1] >= words[1] + words[3], "Delete Bot… is under its words");
    let picker = rect(&app, "ba-model-btn");
    assert!(picker[2] > row[2] - 40.0, "the model takes the card's width");
}

#[test]
fn quiet_hours_and_disable_a_tool_are_dialogs_over_the_window() {
    let mut app = panel("advanced", WINDOW);
    app.wait_until("the page", |a| a.h.by_key("ba-quiet-hours-btn").is_some());
    snap(&mut app, "settings-1");
    app.click_key("ba-quiet-hours-btn");
    app.wait_until("the dialog", |a| a.role("dialog", "Quiet hours").is_some());
    snap(&mut app, "quiet-hours");
    centred(&app, "ba-quiet-hours-dialog");
    app.click_button("Done");
    app.wait_until("no dialog", |a| a.role("dialog", "Quiet hours").is_none());
    press(&mut app, "ba-disable-tool-btn");
    app.wait_until("the tools", |a| a.h.by_key("ba-disable-tool-dialog").is_some());
    snap(&mut app, "disable-tool");
    centred(&app, "ba-disable-tool-dialog");
    app.press("Escape");
    app.wait_until("no dialog", |a| a.h.by_key("ba-disable-tool-dialog").is_none());
    app.fill("ba-subtitle-input", "Plans meals and shopping");
    app.wait_until("Save", |a| a.role("region", "Unsaved changes").is_some());
    app.h.settle();
    snap(&mut app, "settings-edits");
    let (panel, bar) = (rect(&app, "bot-side-panel"), app.role("region", "Unsaved changes").unwrap().info.rect);
    assert!(bar[1] + bar[3] <= WINDOW.1 && bar[1] > WINDOW.1 - 90.0, "it stays at the bottom: {bar:?}");
    assert!(bar[0] >= panel[0] && bar[0] + bar[2] <= panel[0] + panel[2]);
}

/// What the stories in `rust/tools/reference-shots/stories/bots-panel` answer `channel` with.
fn story(channel: &str) -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../parity/fixtures/bots-panel/stories/panel.json");
    let panel: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("the stories' data")).unwrap();
    let answer = &panel["channels"][channel];
    answer.pointer("/$byArg/bot-planner").unwrap_or(answer).clone()
}

fn read<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("the stories' data as the app reads it")
}

/// The dialog `key` stands in the middle of the window.
fn centred(app: &AppHarness, key: &str) {
    let [x, _, w, _] = rect(app, key);
    assert!((x + w / 2.0 - WINDOW.0 / 2.0).abs() < 1.0, "{key} is not in the middle");
}

/// Presses `key` after scrolling to it.
fn press(app: &mut AppHarness, key: &str) {
    app.h.update(|_, tx| tx.scroll_into_view(key.to_owned()));
    app.h.settle();
    app.click_key(key);
    app.h.settle();
}

/// Planner's panel on a view that opens from another one.
fn sub_view(view: &str, key: &str) -> AppHarness {
    let mut app = panel("activity", WINDOW);
    let id = view.to_owned();
    app.h.update(|s, _| {
        s.bots_ui.panel_tab = id;
        s.sync();
    });
    app.wait_until("the view", |a| a.h.by_key(key).is_some());
    app
}

#[test]
fn routines_are_cards_and_their_editors_dialogs() {
    let mut app = sub_view("routines", "bot-routines-add");
    app.resize((1280.0, 1300.0));
    snap(&mut app, "routines-empty");
    app.h.update(|s, _| {
        s.bots_ui.routines = read(story("bots:routines:list").as_array().unwrap()[..2].into());
        s.bots_ui.event_routines = read(story("bots:eventRoutines:list"));
        let mut wake_up = story("bots:routines:list")[2].clone();
        wake_up["order"] = 2.into();
        s.bots_ui.wake_ups = vec![read(wake_up)];
        let watches = story("bots:connectorWatches:list");
        s.bots_ui.connector_watches.supported = true;
        s.bots_ui.connector_watches.templates = read(watches["templates"].clone());
        s.bots_ui.connector_watches.watches = read(watches["watches"].clone());
        s.sync();
    });
    app.h.settle();
    snap(&mut app, "routines");
    app.resize(WINDOW);
    app.click_button("Weekly meal prep");
    app.wait_until("the editor", |a| a.role("dialog", "Edit routine").is_some());
    snap(&mut app, "routine-editor");
    centred(&app, "bot-routine-dialog");
    let (cancel, save) = (rect(&app, "re-cancel"), rect(&app, "re-save"));
    assert!(cancel[0] < save[0] && (cancel[1] - save[1]).abs() < 1.0, "Cancel, then Save");
    app.click_key("re-cancel");
    press(&mut app, "bot-routines-add");
    app.wait_until("the editor", |a| a.role("dialog", "Add routine").is_some());
    snap(&mut app, "routine-new");
    app.click_key("re-cancel");
    app.resize((1280.0, 2100.0));
    press(&mut app, "er-open-add");
    app.click_role("radio", "A page or script gives a new answer");
    app.h.settle();
    snap(&mut app, "event-editor");
    app.click_key("er-cancel");
    press(&mut app, "cw-open-add");
    snap(&mut app, "watch-editor");
}

#[test]
fn memory_learning_and_open_work_are_cards_of_rows() {
    let mut app = sub_view("memory", "bot-memory-page");
    snap(&mut app, "memory-empty");
    app.h.update(|s, _| {
        s.bots_ui.memory_page.view = read(story("bots:memory:get"));
        s.sync();
    });
    app.h.settle();
    snap(&mut app, "memory");
    press(&mut app, "bot-memory-forget-all");
    snap(&mut app, "forget");
    centred(&app, "bot-memory-forget-dialog");

    let mut app = sub_view("learning", "bot-panel-back");
    snap(&mut app, "learning-empty");
    app.h.update(|s, _| {
        s.bots_ui.learning_overview = read(story("bots:learning:get"));
        s.sync();
    });
    app.h.settle();
    snap(&mut app, "learning");

    let mut app = sub_view("open_work", "ow-open-add");
    snap(&mut app, "open-work-empty");
    app.h.update(|s, _| {
        s.bots_ui.open_work_page.snapshot = read(story("bots:openWork:snapshot"));
        s.sync();
    });
    app.h.settle();
    snap(&mut app, "open-work");
    press(&mut app, "ow-open-add");
    snap(&mut app, "open-work-editor");
}

#[test]
fn what_settings_opens_stands_over_the_window() {
    let mut app = panel("advanced", WINDOW);
    app.wait_until("the page", |a| a.h.by_key("ba-peers").is_some());
    press(&mut app, "ba-peers");
    app.wait_until("Bot messaging", |a| a.state().bots_ui.peers_manager.settings.is_some());
    app.h.update(|s, _| {
        crate::snap_env("AIDEN_SNAP_DIR").inspect(|_| {
            s.bots_ui.peers_manager.settings = Some(read(story("bots:peers:settings")));
        });
    });
    app.h.settle();
    snap(&mut app, "peers");
    centred(&app, "bot-peer-manager-dialog");
    let under = app.h.elements().into_iter().any(|element| element.path.contains("ba-peers"));
    assert!(under, "Settings stays underneath");
    app.click_key("bot-peer-close");
    app.wait_until("Settings again", |a| a.role("dialog", "Bot messaging · Planner").is_none());
    app.h.settle();
    assert_eq!(app.h.focused().as_deref(), Some("ba-peers"), "the keyboard is back on its row");

    press(&mut app, "ba-chat-places-btn");
    app.wait_until("the workspaces", |a| {
        a.state().bots_ui.chat_places.as_ref().is_some_and(|dialog| dialog.view.is_some())
    });
    app.h.update(|s, _| {
        s.bots_ui.chat_places.as_mut().unwrap().view = Some(read(story("bots:chatPlaces")));
    });
    app.h.settle();
    snap(&mut app, "chat-places");
    let (approval, remove) = (rect(&app, "bot-chat-place-approval-ws1"), rect(&app, "bot-chat-place-remove-ws1"));
    assert!(remove[1] >= approval[1] + approval[3], "Remove is under what it removes");
    app.click_key("bot-chat-places-cancel");

    press(&mut app, "ba-instructions");
    app.wait_until("the editor", |a| a.role("dialog", "Instructions").is_some());
    snap(&mut app, "instructions");
    app.click_button("Cancel");
    press(&mut app, "ba-model-btn");
    snap(&mut app, "model-picker");
    app.press("Escape");
    app.h.settle();
    press(&mut app, "ba-delete-bot");
    app.wait_until("the question", |a| a.role("alertdialog", "Delete Planner?").is_some());
    snap(&mut app, "delete");
}

#[test]
fn the_look_popover_opens_under_the_face() {
    let mut app = panel("activity", WINDOW);
    app.wait_until("the face", |a| a.h.by_key("bot-look-trigger").is_some());
    let face = rect(&app, "bot-look-trigger");
    app.click_key("bot-look-trigger");
    app.wait_until("the popover", |a| a.h.by_key("bot-look-popover").is_some());
    snap(&mut app, "look");
    let look = rect(&app, "bot-look-popover");
    assert!(look[1] >= face[1] + face[3] - 1.0);
    assert!(((look[0] + look[2] / 2.0) - (face[0] + face[2] / 2.0)).abs() < 2.0, "centred under the face");
}

#[test]
fn activity_starts_with_a_card_to_create_a_routine() {
    let mut app = panel("activity", WINDOW);
    app.wait_until("the page", |a| a.h.by_key("bot-overview-create-routine").is_some());
    snap(&mut app, "activity");
    let (body, card) = (rect(&app, "bot-panel-body"), rect(&app, "bot-overview-create-routine"));
    assert!(card[2] > body[2] * 0.8, "a row as wide as its card");
}

#[test]
fn the_bots_page_without_a_bot_offers_one() {
    let mut app = AppHarness::launch(Options { dark: dark(), ..Options::default() });
    app.resize(WINDOW);
    app.finish_lm_studio_onboarding();
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("the page", |a| a.button("Templates").is_some());
    snap(&mut app, "home-empty");
    let bots = app.h.state().bots_ui.sidebar.bots_data.clone();
    app.h.update(|s, _| {
        s.bots_ui.sidebar.bots_data = None;
        s.bots_ui.sidebar.list_error = Some("nope".to_owned());
    });
    app.h.settle();
    snap(&mut app, "home-error");
    assert_eq!(app.all("alert").len(), 2, "in the sidebar and on the page (`bots-view.tsx:83-107`)");
    app.h.update(|s, _| {
        s.bots_ui.sidebar.bots_data = bots;
        s.bots_ui.sidebar.list_error = None;
    });
    app.click_button("Templates");
    app.wait_until("the templates", |a| a.role("dialog", "Templates").is_some());
    snap(&mut app, "templates");
    centred(&app, "bot-templates-dialog");
    let card = app.all("button").into_iter().find(|it| it.name().is_some_and(|name| name.starts_with("Meal Planner:")));
    app.h.click_node(&card.expect("a template"));
    app.wait_until("its page", |a| a.role("dialog", "Meal Planner").is_some());
    snap(&mut app, "template-detail");
    app.click_button("Back");
    app.wait_until("the templates", |a| a.role("dialog", "Templates").is_some());
    app.click_button("Close");
    app.wait_until("no dialog", |a| a.role("dialog", "Templates").is_none());
    app.click_button("New bot");
    app.wait_until("the dialog", |a| a.role("dialog", "New bot").is_some());
    snap(&mut app, "create");
    centred(&app, "bot-create-dialog");
}

#[test]
fn the_sidebars_menus() {
    let mut app = panel("activity", WINDOW);
    app.h.hover("bot-row-bot-inbox");
    app.click_button("More for Inbox Helper");
    app.h.settle();
    snap(&mut app, "bot-menu");
    assert!(app.role("menuitem", "Delete…").is_some() || !app.all("menuitem").is_empty());
    app.press("Escape");
    app.h.settle();
    let create = app.all("button").into_iter().find(|node| node.name() == Some("Create")).expect("Create");
    app.h.click_node(&create);
    app.h.settle();
    snap(&mut app, "create-menu");
    assert!(!app.all("menuitem").is_empty());
}
