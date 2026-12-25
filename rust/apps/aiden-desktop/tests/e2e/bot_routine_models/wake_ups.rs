//! A wake-up the Bot set for itself, in the Routines tab over the running routine host.

use super::*;

/// rust-only: the Routines tab lists a wake-up with its note and when, and Cancel removes it without opening the editor
#[test]
fn the_routines_tab_lists_a_wake_up_once_and_cancel_deletes_it() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    app.wait_until("Bots are ready", |a| a.state().services.bots.access_notice().is_ok());
    let bots = &app.state().services.bots;
    bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
    bots.runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(BOT_ID.to_owned()),
            bot: BotCreateInput::new("Oven Helper", "Watches the oven."),
            preset_id: None,
            source: Some("test".to_owned()),
            access: None,
            grant_full_web_search: true,
        })
        .expect("create the Bot");
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    host.routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT_ID.to_owned(),
            name: "Morning review".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: "Review the morning updates.".to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create a routine");
    let input = json!({ "action": "set", "in_minutes": 60, "note": "check the oven" });
    let set = host.execute_wake_up_tool(BOT_ID, &input, |_, _| Ok(())).expect("the Bot sets a wake-up");
    assert!(!set.is_error, "{}", set.body);

    open_routines(&mut app);
    app.wait_until("the wake-up is listed", |a| a.has_text("check the oven"));
    assert!(app.role("switch", "Enable Morning review").is_some());
    assert!(app.role("switch", "Enable Wake-up").is_none(), "a wake-up is not a routine to edit");
    assert!(app.button("Model for Wake-up").is_none());

    app.click_button("Cancel");
    assert!(!app.has_text("check the oven"), "the row is gone at once");
    app.wait_until("the wake-up is deleted", |_| host.wake_ups().pending(BOT_ID).is_empty());
    assert!(app.button("Model for Morning review").is_some(), "the routine stays");
}
