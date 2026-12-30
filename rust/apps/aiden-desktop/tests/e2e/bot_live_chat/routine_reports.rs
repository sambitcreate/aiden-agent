//! rust-only: what a person sees of a Bot's routines beside its chat (#1204, v0.75.0): the line of the ones that
//! run with Stop, "Running" in the panel, and the card of what each did. Real routine host, sessions and window.

use std::sync::Arc;

use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineReport, BotRoutineRunNowInput, BotRoutineSchedule,
};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use aiden_theme::AppearanceMode;

use super::outside_content::{create_bot, launch, open};
use super::pause_and_stop::on_app;
use super::snap;

const BOT: &str = "bot-owl";
const SLOW: &str = "Inbox triage";
const QUICK: &str = "Night review";
const SLOW_PROMPT: &str = "Sort every message in the inbox.";
const QUICK_PROMPT: &str = "Review the overnight updates.";
const LONG_PROMPT: &str = "Write up the whole week.";
const ANSWER: &str = "Two builds failed overnight.";

fn routine(app: &AppHarness, name: &str, prompt: &str) -> String {
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let created = host.routines().create(BotRoutineCreateInput {
        bot_id: BOT.to_owned(),
        name: name.to_owned(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
        prompt: prompt.to_owned(),
        timezone: Some("UTC".to_owned()),
        source_proposal_id: None,
        wake_up: None,
        enabled: Some(true),
    });
    created.expect("create the routine").id
}

fn run_now(app: &AppHarness, routine: &str) {
    let now =
        BotRoutineRunNowInput { bot_id: BOT.to_owned(), routine_id: routine.to_owned(), expected_updated_at: None };
    host_for_profile(&app.state().paths.user_data).unwrap().routines().run_now(now).expect("run it now");
}

/// The Bot's row, as the lists show it.
fn row(app: &AppHarness) -> (Option<i64>, String) {
    let live = app.state().services.bots.runtime.live_projection.clone();
    let summary = on_app(app, async move { live.summary(BOT).await.expect("the row") });
    (summary.last_reply_at, summary.preview.unwrap_or_default())
}

fn pictures(app: &mut AppHarness, name: &str) {
    for (mode, look) in [(AppearanceMode::Dark, "dark"), (AppearanceMode::Light, "light")] {
        app.h.update(|s, _| {
            let mut config = s.appearance.clone();
            config.mode = mode;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &config));
        });
        app.advance_clock(600);
        app.pump();
        snap(app, &format!("{name}-{look}"));
    }
}

#[test]
fn a_slow_routine_is_stopped_from_the_chat_and_another_one_reports() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    let (slow, quick) = (routine(&app, SLOW, SLOW_PROMPT), routine(&app, QUICK, QUICK_PROMPT));
    let _never_finished = app.provider.enqueue_streamed_reply(SLOW_PROMPT).expect("a reply that hangs");
    let scenario = ToolScenario { prompt: QUICK_PROMPT.to_owned(), calls: Vec::new(), final_text: ANSWER.to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("script the quick routine's answer");
    open(&mut app, BOT);
    assert!(app.role("status", "Running routines").is_none());

    // The slow one runs: the chat says so and stays free.
    run_now(&app, &slow);
    app.wait_until("the line of the slow routine", |a| a.role("status", "Running routines").is_some());
    assert!(app.button("Stop Inbox triage").is_some() && !app.state().bots_ui.chat_pane.is_running());

    // The other one waits for the Bot's model (one Bot's requests take turns). Stop ends only the one it names.
    let before = row(&app).0;
    run_now(&app, &quick);
    app.wait_until("both are named", |a| a.button("Stop Night review").is_some());
    let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.click_button("Stop Inbox triage");
    app.wait_until("the slow run is over", |_| !store.runs(&slow).is_empty());
    assert!(store.runs(&slow).iter().all(|run| run.result != "success"), "{:?}", store.runs(&slow));

    // It reports, which is a reply the person has not seen before.
    app.wait_until("the report", |a| a.role("group", "Routine report: Night review").is_some());
    app.wait_until("nothing runs", |a| a.role("status", "Running routines").is_none());
    assert!(app.has_text_containing(ANSWER));
    assert!(app.role("group", "Routine report: Inbox triage").is_none(), "a stopped run reports nothing");
    let (last, preview) = row(&app);
    assert!(last > before, "{last:?} is no newer than {before:?}");
    assert_eq!(preview, format!("{QUICK}: {ANSWER}"));

    // The card opens the routines, where one that runs says so.
    let long = routine(&app, "Weekly digest", LONG_PROMPT);
    let _never_finished_either = app.provider.enqueue_streamed_reply(LONG_PROMPT).expect("a reply that hangs");
    run_now(&app, &long);
    app.click_button("Routines");
    let stop = format!("routine-stop-{long}");
    app.wait_until("Stop in the panel", |a| a.h.by_key(&stop).is_some());
    assert!(app.has_text("Running") && app.h.by_key(&format!("routine-stop-{quick}")).is_none());
    assert!(app.role("status", "Running routines").is_some());
    pictures(&mut app, "running-and-report");

    // Tools that failed without a word about it are named on the card.
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let report = BotRoutineReport {
        routine_id: slow,
        routine_name: SLOW.to_owned(),
        run_id: "routine:slow:2".to_owned(),
        text: "Everything is sorted.".to_owned(),
        truncated: false,
        unverified_tools: vec!["gmail_archive".to_owned()],
        at: row(&app).0.unwrap() + 1,
    };
    on_app(&app, async move { sessions.append_routine_report(BOT, report).await }).expect("write the report");
    app.wait_until("the warning", |a| a.has_text_containing("Unverified claim: gmail_archive failed during this run."));
    pictures(&mut app, "unverified-report");
}

/// The panel's own Stop does the same as the one in the chat.
#[test]
fn a_routine_is_stopped_from_the_panel() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    let slow = routine(&app, SLOW, SLOW_PROMPT);
    let _never_finished = app.provider.enqueue_streamed_reply(SLOW_PROMPT).expect("a reply that hangs");
    run_now(&app, &slow);
    let store = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.wait_until("the routine asks its model", |a| {
        a.provider.requests().iter().any(|sent| aiden_json::to_string(&sent.body).contains(SLOW_PROMPT))
    });

    // The chat opens while it runs already.
    open(&mut app, BOT);
    app.wait_until("the line", |a| a.role("status", "Running routines").is_some());
    app.click_button("Show panel");
    app.wait_until("the Bot's routines", |a| a.role("button", "Routines & watches").is_some());
    app.click_button("Routines & watches");
    let stop = format!("routine-stop-{slow}");
    app.wait_until("Stop in the panel", |a| a.h.by_key(&stop).is_some());
    app.click_key(&stop);
    app.wait_until("nothing runs", |a| a.role("status", "Running routines").is_none() && a.h.by_key(&stop).is_none());
    app.wait_until("its run is over", |_| !store.runs(&slow).is_empty());
}
