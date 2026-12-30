//! rust-only: what a routine did before a relaunch, or has nothing to say about, through the app's own
//! routine host, Bot sessions and notices.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bot_runtime::harness_host::{BOT_ROUTINES_DIR, BOT_SESSION_FILE, bot_directory_name};
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::routine_notifications::BotNotificationFeedOptions;
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use serde_json::{Value, json};

const BOT: &str = "bot-once";
const PROMPT: &str = "Review the overnight updates.";
/// A session of the Electron app: `desk-2` was cut off in a tool call.
const ELECTRON: &str =
    include_str!("../../../../../crates/aiden-bot-runtime/tests/fixtures/electron-session-pi110.sql");

fn app_with_bot() -> AppHarness {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    let runtime = Arc::clone(&app.state().services.bots.runtime);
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
    app
}

fn routine(app: &AppHarness, prompt: &str) -> String {
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = host.routines().create(BotRoutineCreateInput {
        bot_id: BOT.to_owned(),
        name: "Night review".to_owned(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        prompt: prompt.to_owned(),
        timezone: Some("UTC".to_owned()),
        source_proposal_id: None,
        wake_up: None,
        enabled: Some(true),
    });
    routine.expect("create the routine").id
}

/// Where Electron v0.75.0 keeps the routine's own conversation.
fn routine_file(user_data: &Path, routine: &str) -> PathBuf {
    let dir = user_data.join("bots").join(bot_directory_name(BOT).unwrap()).join(BOT_ROUTINES_DIR);
    let dir = dir.join(bot_directory_name(routine).unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(BOT_SESSION_FILE)
}

fn asked(app: &AppHarness) -> usize {
    app.provider.requests().iter().filter(|request| format!("{:?}", request.body).contains(PROMPT)).count()
}

fn notices(app: &AppHarness) -> usize {
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    host.notification_feed(None, BotNotificationFeedOptions::default()).expect("the notices").notifications.len()
}

#[test]
fn a_fire_electron_sent_in_the_routines_own_file_never_reaches_the_model_again() {
    let app = app_with_bot();
    let routine = routine(&app, PROMPT);
    let mut app = app.relaunch_with(|profile| {
        // A fire the closed app had claimed.
        let schedules = profile.paths.user_data.join("schedules.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&schedules).unwrap()).unwrap();
        let tasks = saved["tasks"].as_array_mut().unwrap();
        let task = tasks.iter_mut().find(|task| task["id"] == routine.as_str()).unwrap();
        let fire = format!("routine:{routine}:2");
        task["pendingRoutineFires"] =
            json!([{ "requestId": fire, "fireTime": 2, "prompt": PROMPT, "name": "Night review" }]);
        std::fs::write(&schedules, saved.to_string()).unwrap();

        let session = ELECTRON.replace("desk-", &format!("routine:{routine}:"));
        let file = routine_file(&profile.paths.user_data, &routine);
        rusqlite::Connection::open(file).unwrap().execute_batch(&session).unwrap();
    });
    let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.wait_until("the fire is settled", |_| {
        store.get(&routine).is_some_and(|task| task.pending_routine_fires.is_empty())
            && !store.runs(&routine).is_empty()
    });
    let runs = store.runs(&routine);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].failure.as_ref().map(|failure| failure.code.as_str()), Some("retry_effect_unknown"));
    assert_eq!(asked(&app), 0, "the model gets no second call");
    app.wait_until("the person is told", |a| notices(a) == 1);
}

/// A fire that comes up for the first time was never sent, so a damaged file does not hold it up.
#[test]
fn a_due_routine_runs_though_its_own_file_is_damaged() {
    let mut app = app_with_bot();
    let answer = "Two builds failed overnight.";
    let scenario = ToolScenario { prompt: PROMPT.to_owned(), calls: Vec::new(), final_text: answer.to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("script the answer");
    let routine = routine(&app, PROMPT);
    std::fs::write(routine_file(&app.state().paths.user_data, &routine), "damaged").unwrap();
    let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    store.update_runtime(&routine, Some(Some(2)), None, None, None).expect("make it due");
    app.wait_until("the run is recorded", |_| !store.runs(&routine).is_empty());
    let runs = store.runs(&routine);
    assert_eq!((runs[0].result.as_str(), runs[0].output.as_str()), ("success", answer), "{runs:?}");
    assert_eq!(asked(&app), 1);
}

#[test]
fn a_routine_answer_that_only_looks_silent_tells_nobody() {
    let mut app = app_with_bot();
    for (prompt, answer, result, told) in
        [("Look at the inbox.", "[NO_UPDATE]", "silent", 0), ("Did Alex write?", "No reply.", "success", 1)]
    {
        let scenario = ToolScenario { prompt: prompt.to_owned(), calls: Vec::new(), final_text: answer.to_owned() };
        app.provider.enqueue_tool_scenario(scenario).expect("script the answer");
        let routine = routine(&app, prompt);
        let now =
            BotRoutineRunNowInput { bot_id: BOT.to_owned(), routine_id: routine.clone(), expected_updated_at: None };
        host_for_profile(&app.state().paths.user_data).unwrap().routines().run_now(now).expect("run it now");
        let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
        app.wait_until("the run is recorded", |_| !store.runs(&routine).is_empty());
        assert_eq!(store.runs(&routine)[0].result, result, "{answer}");
        app.wait_until("what the person hears", |a| notices(a) == told);
    }
}
