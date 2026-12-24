//! The connector reads a person approves for a Bot's routine, in the Routines tab's editor
//! (`renderer/main/bots/bot-routine-editor.tsx:130-389`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::panel::BotPanelPart;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options, read_json};
use serde_json::{Value, json};

const BOT_ID: &str = "bot_reads";
const FIELD: &str = "re-approved-reads";

fn open_routine(app: &mut AppHarness, name: &str) {
    app.h.update(|s, _| {
        s.open_bot_route(BOT_ID);
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "routines".to_owned();
    });
    app.state().services.bots.load_panel_async(BOT_ID, BotPanelPart::of_tab("routines"));
    app.wait_until("the routine is listed", |app| app.button(name).is_some());
    app.click_button(name);
    app.wait_until("its editor opens", |app| app.role("dialog", "Edit routine").is_some());
}

/// The editor is longer than the panel, so the person scrolls to its last fields.
fn scroll_to_save(app: &mut AppHarness) {
    assert!(app.h.wheel("bot-panel-body", -2000.0), "the panel scrolls");
}

fn save_and_close(app: &mut AppHarness) {
    scroll_to_save(app);
    app.click_key("re-save");
    app.wait_until("the routine is saved", |app| app.role("dialog", "Edit routine").is_none());
}

fn stored(app: &AppHarness) -> Value {
    Value::from(&read_json(&app.paths().user_data.join("schedules.json")))["tasks"][0].clone()
}

/// rust-only: reads approved in Electron show in the routine's editor and can be taken away; new ones
/// are saved for the routine, and an action that changes something is refused
#[test]
fn a_routines_approved_reads_are_shown_granted_and_removed_in_its_editor() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bot store is ready", |app| app.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("the notice is acknowledged");
    let bot = CreateBotApplicationInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: Some(BOT_ID.to_owned()),
        bot: BotCreateInput::new("Ada", "Reads the inbox."),
        preset_id: None,
        source: Some("test".to_owned()),
        access: None,
        grant_full_web_search: true,
    };
    app.state().services.bots.runtime.app_service.create_bot(bot).expect("the Bot is created");

    // What Electron v0.74 leaves on disk for a weekday routine with two approved reads.
    let task = json!({
        "id": "r-inbox", "name": "Inbox brief", "mode": "llm", "cron": "30 7 * * 1-5", "timezone": "UTC",
        "botId": BOT_ID, "routineSchedule": { "kind": "weekdays", "time": "07:30" },
        "prompt": "Summarize unread mail.", "permission": "read-only", "enabled": true, "notify": true,
        "approvedReadActions": ["gmail_fetch_emails", "calendar_list_events"],
        "createdAt": 1_700_000_000_000_i64, "updatedAt": 1_700_000_000_000_i64,
    });
    let mut app = app.relaunch_with(|profile| {
        let file = profile.paths.user_data.join("schedules.json");
        std::fs::write(file, json!({ "version": 1, "tasks": [task] }).to_string()).expect("schedules.json");
    });

    open_routine(&mut app, "Inbox brief");
    let typed = |app: &AppHarness| app.state().bots_ui.routine_editor_edits.approved_reads.text.clone();
    assert_eq!(typed(&app), "gmail_fetch_emails, calendar_list_events");
    assert!(app.has_text("Weekdays at 7:30 AM"));
    assert!(app.h.by_key(FIELD).is_some(), "the person sees them");

    // Saving something else keeps them.
    app.fill("re-name", "Morning inbox");
    save_and_close(&mut app);
    let saved = stored(&app);
    assert_eq!(saved["name"], "Morning inbox");
    assert_eq!(saved["routineSchedule"], json!({ "kind": "weekdays", "time": "07:30" }));
    assert_eq!(saved["approvedReadActions"], json!(["gmail_fetch_emails", "calendar_list_events"]));

    // An action that sends is never approved.
    open_routine(&mut app, "Morning inbox");
    scroll_to_save(&mut app);
    app.fill(FIELD, "gmail_fetch_emails, gmail_send_email");
    app.click_key("re-save");
    app.wait_until("the editor says why", |app| {
        app.has_text_containing("\"gmail_send_email\" is not an eligible read-only action slug")
    });
    assert_eq!(stored(&app)["approvedReadActions"], json!(["gmail_fetch_emails", "calendar_list_events"]));

    // Emptied, the routine has none; typed again, it has the new one.
    app.fill(FIELD, "");
    save_and_close(&mut app);
    assert!(stored(&app).get("approvedReadActions").is_none(), "{}", stored(&app));
    open_routine(&mut app, "Morning inbox");
    assert_eq!(typed(&app), "");
    scroll_to_save(&mut app);
    app.fill(FIELD, "imcp:mail_search");
    save_and_close(&mut app);
    assert_eq!(stored(&app)["approvedReadActions"], json!(["imcp:mail_search"]));
}
