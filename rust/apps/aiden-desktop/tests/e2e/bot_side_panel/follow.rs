//! What a Bot changes itself shows in the panel that is open: its memory, open work, wake-ups and
//! routines tell the window they changed (`open-work/service-main.ts:37-38`,
//! `bot-routine-events/sources-main.ts:72`, `use-bot-memory.ts:19-24`).

use aiden_bots::memory::BotMemoryTarget;
use aiden_bots::scheduled_routines::BotRoutineRunNowInput;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_fake_provider::ToolScenarioHandle;
use aiden_json::{Value, json};

use super::{BOT_ID, open_panel, planner, remember};

/// The person asks Planner for something and it answers after running `tool`.
fn planner_runs(app: &mut AppHarness, tool: &str, arguments: Value) {
    let (scenario, done) = ask_planner_to_run(app, tool, arguments);
    app.wait_until("the Bot's reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
}

/// Asks, and returns what Planner says once `tool` has run.
pub(super) fn ask_planner_to_run(app: &mut AppHarness, tool: &str, arguments: Value) -> (ToolScenarioHandle, String) {
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    let Value::Object(arguments) = arguments else { unreachable!("an object literal") };
    let (prompt, done) = (format!("Please use {tool}."), format!("I used {tool}."));
    let calls = vec![ScriptedCall { name: tool.to_owned(), arguments }];
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.clone(), calls, final_text: done.clone() })
        .expect("scripted reply");
    app.fill("bcp-composer", &prompt);
    app.press("Enter");
    (scenario, done)
}

/// rust-only: main's Memory page follows `bots:memory:changed` (`use-bot-memory.ts`).
#[test]
fn a_memory_the_bot_adds_shows_in_the_open_panel() {
    let mut app = planner();
    remember(&app, "Prefers short answers.");
    open_panel(&mut app);
    app.wait_until("how much it remembers", |a| a.has_text("1 thing"));
    let add = |words: &str| json!({ "target": "user", "operations": [{ "action": "add", "content": words }] });
    planner_runs(&mut app, "bot_memory", add("Cooks on Sundays."));
    app.wait_until("one more on Activity", |a| a.has_text("2 things"));

    app.click_key("bot-overview-memory");
    app.wait_until("the entries", |a| a.has_text("Cooks on Sundays."));
    // The Bot sets one more down while the page stands open.
    let memory = &app.state().services.bots.runtime.memory;
    let more = [aiden_bots::memory::BotMemoryOperation::Add { content: "Has two cats.".to_owned() }];
    memory.apply(BOT_ID, BotMemoryTarget::User, &more, &Default::default()).expect("memory");
    app.wait_until("it in the page", |a| a.has_text("Has two cats."));
}

/// rust-only: main's Open work page follows `bots:openWork:changed`.
#[test]
fn work_the_bot_takes_on_shows_in_the_open_panel() {
    let mut app = planner();
    app.h.update(|s, _| {
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "open_work".to_owned();
    });
    app.wait_until("the page", |a| a.state().bots_ui.open_work_page.snapshot.bot_id == BOT_ID);
    let shown = |a: &AppHarness| {
        let items = &a.state().bots_ui.open_work_page.snapshot.items;
        items.iter().map(|item| item.title.clone()).collect::<Vec<_>>()
    };
    assert!(shown(&app).is_empty());
    planner_runs(&mut app, "open_work", json!({ "action": "add", "title": "Review the invoice" }));
    app.wait_until("the item", |a| shown(a) == ["Review the invoice"] && a.has_text("Review the invoice"));
}

/// rust-only: main's Activity and Routines views follow `scheduledTasks:changed`.
#[test]
fn a_wake_up_and_a_routine_the_bot_makes_show_in_the_open_panel() {
    let mut app = planner();
    open_panel(&mut app);
    app.wait_until("no routines yet", |a| a.h.by_key("bot-overview-create-routine").is_some());
    planner_runs(&mut app, "wake_up", json!({ "action": "set", "in_minutes": 60, "note": "check the oven" }));
    let wake_up = |a: &AppHarness| a.state().bots_ui.wake_ups.first().map(|wake_up| wake_up.id.clone());
    app.wait_until("the wake-up on Activity", |a| {
        wake_up(a).is_some_and(|id| a.h.by_key(&format!("bot-overview-wake-up-cancel-{id}")).is_some())
    });

    app.click_key("bot-overview-routines-row");
    app.wait_until("the routines", |a| a.h.by_key("bot-routines-add").is_some());
    let schedule = json!({ "kind": "daily", "time": "08:00" });
    let digest = json!({
        "action": "create", "name": "Daily digest", "prompt": "Send the inbox digest.", "schedule": schedule
    });
    planner_runs(&mut app, "routines", digest);
    app.wait_until("the routine", |a| a.role("switch", "Enable Daily digest").is_some());

    // Its run goes on without the person and without a turn of theirs, and the panel tells how it ended.
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = host.routines().list(BOT_ID).into_iter().find(|it| it.name == "Daily digest").expect("the routine");
    let run =
        BotRoutineRunNowInput { bot_id: BOT_ID.to_owned(), routine_id: routine.id.clone(), expected_updated_at: None };
    host.routines().run_now(run).expect("run it now");
    app.wait_until("how the run ended", |a| {
        let shown = a.state().bots_ui.routines.iter().find(|it| it.id == routine.id);
        shown.is_some_and(|it| it.last_result.is_some())
    });

    // One list on Activity, oldest first, whoever set each (`scheduled-bot-routines.ts:1187`).
    app.click_button("Back to Planner");
    app.wait_until("Activity", |a| a.role("switch", "Enable Daily digest").is_some());
    let cancel = format!("bot-overview-wake-up-cancel-{}", wake_up(&app).expect("the wake-up"));
    let first = app.h.by_key(&cancel).expect("the wake-up").info.rect[1];
    let second = app.role("switch", "Enable Daily digest").expect("the routine").info.rect[1];
    assert!(first < second, "the wake-up at {first} was set before the routine at {second}");
}
