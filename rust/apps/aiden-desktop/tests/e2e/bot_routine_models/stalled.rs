//! A routine whose model stops answering, through the app's own routine host, Bot session and
//! stuck-run watchdog (#1145).

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::health::BotRoutineFailureKind;
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};

const BOT: &str = "bot-stalled";
const PROMPT: &str = "Review the overnight updates.";

/// rust-only: a routine run that makes no progress for ten minutes is stopped and recorded as stalled
#[test]
fn a_silent_routine_run_is_stopped_after_ten_minutes_and_recorded_as_stalled() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    let runtime = std::sync::Arc::clone(&app.state().services.bots.runtime);
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(BOT.to_owned()),
            bot: BotCreateInput::new("Night Owl", "Reviews overnight."),
            preset_id: None,
            source: Some("e2e".to_owned()),
            access: None,
            grant_full_web_search: false,
        })
        .expect("create the Bot");
    let routines = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = routines
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT.to_owned(),
            name: "Night review".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: PROMPT.to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");

    app.provider.hold_completions();
    routines
        .routines()
        .run_now(BotRoutineRunNowInput {
            bot_id: BOT.to_owned(),
            routine_id: routine.id.clone(),
            expected_updated_at: None,
        })
        .expect("run it now");
    app.wait_until("the model was asked", |a| {
        a.provider.requests().iter().any(|request| format!("{:?}", request.body).contains(PROMPT))
    });

    // One check a minute, as the watchdog's own interval makes: a longer gap would mean sleep.
    let checks = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let recorded = || runtime.schedule_store.runs(&routine.id).into_iter().find_map(|run| run.failure);
    for minute in 1..=8 {
        app.advance_clock(60_000);
        checks.block_on(runtime.services.run_watchdog.check());
        assert_eq!(recorded(), None, "stopped after {minute} minutes");
    }
    for _ in 9..=11 {
        app.advance_clock(60_000);
        checks.block_on(runtime.services.run_watchdog.check());
    }
    app.wait_until("the stalled run is recorded", |_| recorded().is_some());
    let failure = recorded().expect("a failure");
    assert_eq!((failure.kind, failure.code.as_str()), (BotRoutineFailureKind::Stalled, "no_progress"));
}
