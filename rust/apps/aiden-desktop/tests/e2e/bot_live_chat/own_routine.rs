//! rust-only: a routine runs beside the Bot's chat in a conversation of its own and reports to the chat
//! (`openRoutine` and `destroyRoutine` in main/services/bot-runtime/harness-host.ts of v0.75.0), through
//! the app's own chat, routine host and Bot sessions.

use std::sync::Arc;

use aiden_bot_runtime::durable_harness::EntryScanOrder;
use aiden_bot_runtime::harness_host::{BOT_ROUTINES_DIR, BOT_SESSION_FILE, bot_directory_name};
use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineRunNowInput, BotRoutineSchedule,
};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use serde_json::json;

use super::hooks::{asks, of, save_hook};
use super::outside_content::{call, create_bot, launch, open};
use super::pause_and_stop::{on_app, running};

const BOT: &str = "bot-owl";
const PROMPT: &str = "Review the overnight updates.";
const ANSWER: &str = "Two builds failed overnight.";
const WORK: &str = "Look at the two builds";
const QUESTION: &str = "Remember that I count spoons.";

/// The text of each routine report in the Bot's chat, the oldest first.
fn reports(app: &AppHarness) -> Vec<String> {
    let sessions = app.state().services.bots.runtime.sessions.clone();
    on_app(app, async move {
        let chat = sessions.conversation(BOT).await.expect("the chat");
        let entries = chat.entries(EntryScanOrder::Ascending, 200, None).expect("its entries").items;
        let data = entries.into_iter().filter_map(|entry| entry.data);
        let reports = data.filter(|data| data["notice"] == "routine_report");
        reports.map(|report| report["text"].as_str().unwrap().to_owned()).collect()
    })
}

/// Runs the routine and waits for its answer.
fn run(app: &mut AppHarness, routine: &str) {
    let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    let before = store.runs(routine).len();
    let now =
        BotRoutineRunNowInput { bot_id: BOT.to_owned(), routine_id: routine.to_owned(), expected_updated_at: None };
    host_for_profile(&app.state().paths.user_data).unwrap().routines().run_now(now).expect("run it now");
    app.wait_until("the run is recorded", |_| store.runs(routine).len() > before);
    let last = store.runs(routine).into_iter().max_by_key(|run| run.finished_at).unwrap();
    assert_eq!((last.result.as_str(), last.output.as_str()), ("success", ANSWER), "{last:?}");
}

/// The newest request of the routine.
fn asked(app: &AppHarness) -> String {
    let requests = app.provider.requests();
    let mut texts = requests.iter().map(|request| aiden_json::to_string(&request.body));
    texts.rfind(|text| text.contains(PROMPT)).expect("the routine asked the model")
}

fn send(app: &mut AppHarness, words: &str) {
    app.fill("bcp-composer", words);
    app.press("Enter");
}

#[test]
fn a_routine_runs_beside_the_chat_and_its_conversation_goes_with_it() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_memory"), asks("Check this note"));
    let user_data = app.state().paths.user_data.clone();
    let routine = host_for_profile(&user_data).expect("the routine host").routines().create(BotRoutineCreateInput {
        bot_id: BOT.to_owned(),
        name: "Night review".to_owned(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        prompt: PROMPT.to_owned(),
        timezone: Some("UTC".to_owned()),
        source_proposal_id: None,
        wake_up: None,
        enabled: Some(true),
    });
    let routine = routine.expect("create the routine").id;

    let work = call("open_work", aiden_json::json!({ "action": "add", "title": WORK }));
    let scenario = ToolScenario { prompt: PROMPT.to_owned(), calls: vec![work], final_text: ANSWER.to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("script the routine's answer");

    // The chat's turn waits for the person.
    open(&mut app, BOT);
    let note = json!({ "target": "user", "operations": [{ "action": "add", "content": "Counts spoons." }] });
    let calls = vec![call("bot_memory", serde_json::from_value(note).unwrap())];
    let scenario = ToolScenario { prompt: QUESTION.to_owned(), calls, final_text: "Noted.".to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("script the chat's answer");
    send(&mut app, QUESTION);
    app.wait_until("the card", |a| a.button("Allow once").is_some());

    run(&mut app, &routine);
    app.wait_until("the report", |a| reports(a) == [ANSWER]);
    assert!(running(&app, BOT) && app.button("Allow once").is_some(), "the chat's turn still waits");
    assert!(!asked(&app).contains(QUESTION), "the routine reads its own conversation");
    app.click_button("Allow once");
    app.wait_until("the reply", |a| a.has_text_containing("Noted.") && !running(a, BOT));

    // The work it filed belongs to its own run, not to the chat's message with the same number.
    let work = &app.state().services.bots.runtime.open_work;
    let filed = work.snapshot(BOT).expect("the open work").items.into_iter().find(|item| item.title == WORK);
    let filed = filed.expect("the routine's work");
    assert_eq!((filed.execution.state.as_str(), filed.execution.can_stop), ("idle", false), "{filed:?}");
    let read = |kind: &str| work.evidence(BOT, &filed.id, kind).expect("the evidence").expect("still there").text;
    assert!(read("source").contains(PROMPT), "{}", read("source"));
    assert_eq!(read("result"), ANSWER);

    let mut app = app.relaunch();
    app.wait_until("the Bots", |a| {
        a.state().services.bots.access_notice().is_ok() && host_for_profile(&a.state().paths.user_data).is_some()
    });
    run(&mut app, &routine);
    let read = asked(&app);
    assert!(read.contains(ANSWER) && !read.contains(QUESTION), "{read}");
    app.wait_until("the second report", |a| reports(a) == [ANSWER, ANSWER]);
    open(&mut app, BOT);
    app.wait_until("the chat is shown", |a| a.has_text_containing("Noted."));

    let bot = user_data.join("bots").join(bot_directory_name(BOT).unwrap());
    let own = bot.join(BOT_ROUTINES_DIR).join(bot_directory_name(&routine).unwrap());
    assert!(own.join(BOT_SESSION_FILE).exists());
    let gone = BotRoutineDeleteInput { bot_id: BOT.to_owned(), id: routine, expected_updated_at: None };
    host_for_profile(&user_data).unwrap().routines().delete(gone).expect("delete the routine");
    app.wait_until("its conversation is gone", |_| !own.exists());
    assert!(bot.join(BOT_SESSION_FILE).exists(), "the chat stays");
}
