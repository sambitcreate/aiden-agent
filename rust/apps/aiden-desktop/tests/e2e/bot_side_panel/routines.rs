//! Switches and wake-ups in the panel while a change is on its way, and when it is refused.
//!
//! port-of: renderer/main/bots/bot-panel.test.tsx

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, read_json};
use aiden_schedule::store::ScheduleStoreGate;
use aiden_schedule::types::ScheduledTask;
use tokio::sync::Semaphore;

use super::follow::ask_planner_to_run;
use super::{BOT_ID, open_panel, planner, wait_for_focus};

const SWITCH: &str = "Enable Weekly meal prep";

/// Holds every change to the schedules until the test lets it through or refuses it.
struct Held {
    asked: AtomicUsize,
    answer: Semaphore,
    refuses: bool,
}

impl Held {
    fn hold(app: &AppHarness, refuses: bool) -> Arc<Self> {
        let held = Arc::new(Self { asked: AtomicUsize::new(0), answer: Semaphore::new(0), refuses });
        app.state().services.schedule_store.set_gate(Some(held.clone()));
        held
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    /// Answers everything asked so far and from now on.
    fn answer(&self) {
        self.answer.add_permits(100);
    }
}

#[async_trait::async_trait]
impl ScheduleStoreGate for Held {
    async fn before_tasks_commit(&self, _draft: &[ScheduledTask]) -> Result<(), String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answer.acquire().await.map_err(|error| error.to_string())?.forget();
        if self.refuses { Err("The disk is full.".to_owned()) } else { Ok(()) }
    }
}

/// Planner's panel on Activity with one routine, made there.
fn with_a_routine() -> AppHarness {
    let mut app = planner();
    open_panel(&mut app);
    app.wait_until("the suggestion", |a| a.h.by_key("bot-overview-create-routine").is_some());
    app.click_key("bot-overview-create-routine");
    app.wait_until("the editor over the panel", |a| a.role("dialog", "Add routine").is_some());
    app.fill("re-name", "Weekly meal prep");
    app.fill("re-prompt", "Plan this week's meals.");
    app.click_key("re-save");
    app.wait_until("the routine", |a| a.has_state("switch", SWITCH, "checked"));
    app
}

fn enabled_on_disk(app: &AppHarness) -> bool {
    let saved = read_json(&app.paths().user_data.join("schedules.json"));
    serde_json::Value::from(&saved)["tasks"][0]["enabled"] == serde_json::json!(true)
}

/// rust-only: v0.74's `bot-panel.test.tsx:1293`:
/// ts: Activity rolls back a failed inline routine toggle to its saved state
#[test]
fn activity_rolls_back_a_failed_inline_routine_toggle_to_its_saved_state() {
    let mut app = with_a_routine();
    let held = Held::hold(&app, true);
    app.click_role("switch", SWITCH);
    app.wait_until("the change on its way", |_| held.asked() == 1);
    assert!(!app.has_state("switch", SWITCH, "checked"), "it shows the choice at once");
    assert!(app.state().live_toasts().is_empty());
    held.answer();
    app.wait_until("the refusal", |a| !a.state().live_toasts().is_empty());
    app.wait_until("the switch as it is saved", |a| a.has_state("switch", SWITCH, "checked"));
    assert!(enabled_on_disk(&app));
}

/// rust-only: main's switch waits for its answer (`bot-routines.tsx:87-121`), in both views.
#[test]
fn a_routines_switch_pressed_twice_asks_once() {
    let mut app = with_a_routine();
    for (view, turned_on) in [("Activity", false), ("Routines", true)] {
        if view == "Routines" {
            app.click_key("bot-overview-routines-row");
            app.wait_until("the routines", |a| a.h.by_key("bot-routines-add").is_some());
        }
        let held = Held::hold(&app, false);
        app.click_role("switch", SWITCH);
        app.wait_until("the change on its way", |_| held.asked() == 1);
        let node = app.role("switch", SWITCH).expect("the switch");
        app.h.click_node(&node);
        app.pump();
        assert_eq!(app.has_state("switch", SWITCH, "checked"), turned_on, "{view} keeps the first choice");
        held.answer();
        app.wait_until("the change on disk", |a| enabled_on_disk(a) == turned_on);
        app.wait_until("the answer", |a| a.state().bots_ui.toggling_routines.is_empty());
        assert_eq!(held.asked(), 1, "{view} asked once");
        assert!(app.state().live_toasts().is_empty(), "{view} has nothing to report");
        assert_eq!(app.has_state("switch", SWITCH, "checked"), turned_on);
        app.state().services.schedule_store.set_gate(None);
    }
}

/// rust-only: a step that still runs shimmers, in the chat and on Activity, unless motion is reduced
/// (`bot-activity-recap.tsx:48`).
#[test]
fn a_step_shimmers_while_it_runs() {
    let mut app = planner();
    open_panel(&mut app);
    app.wait_until("no routines yet", |a| a.h.by_key("bot-overview-create-routine").is_some());
    let held = Held::hold(&app, false);
    let wake_up = aiden_json::json!({ "action": "set", "in_minutes": 60, "note": "check the oven" });
    let (_scenario, done) = ask_planner_to_run(&mut app, "wake_up", wake_up);
    let sweeps = |a: &AppHarness| {
        let sweep = |path: &str| path.contains("bot-step-") && path.ends_with("-shimmer");
        a.h.elements().into_iter().map(|e| e.path).filter(|path| sweep(path)).collect::<Vec<_>>()
    };
    app.wait_until("the step on its way", |a| held.asked() == 1 && !sweeps(a).is_empty());
    app.h.update(|s, _| s.applied.reduce_motion = true);
    app.wait_until("it to hold still", |a| sweeps(a).is_empty());
    app.h.update(|s, _| s.applied.reduce_motion = false);
    app.wait_until("it to move", |a| !sweeps(a).is_empty());
    held.answer();
    app.wait_until("the Bot's reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
    app.wait_until("nothing that runs", |a| sweeps(a).is_empty());
}

/// rust-only: v0.74's `bot-panel.test.tsx:1378`:
/// ts: Activity restores a refused wake-up cancel and still returns focus to Add routine
#[test]
fn activity_restores_a_refused_wake_up_cancel_and_still_returns_focus_to_add_routine() {
    let mut app = planner();
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    for (minutes, note) in [(60, "check the oven"), (90, "call the baker")] {
        let input = serde_json::json!({ "action": "set", "in_minutes": minutes, "note": note });
        let set = host.execute_wake_up_tool(BOT_ID, &input, |_, _| Ok(())).expect("the Bot sets a wake-up");
        assert!(!set.is_error, "{}", set.body);
    }
    open_panel(&mut app);
    app.wait_until("the wake-ups", |a| a.has_text("check the oven") && a.has_text("call the baker"));
    let wake_ups = &app.state().bots_ui.wake_ups;
    let id = wake_ups.iter().find(|it| it.prompt == "check the oven").expect("the wake-up").id.clone();
    let held = Held::hold(&app, true);
    app.click_key(&format!("bot-overview-wake-up-cancel-{id}"));
    app.wait_until("the cancel on its way", |_| held.asked() == 1);
    assert!(!app.has_text("check the oven"), "the row is gone at once");
    assert!(app.state().live_toasts().is_empty());
    held.answer();
    app.wait_until("the refusal", |a| !a.state().live_toasts().is_empty());
    app.wait_until("the row again", |a| a.has_text("check the oven"));
    wait_for_focus(&mut app, "bot-overview-add-routine");
    // Asked again, it goes.
    app.state().services.schedule_store.set_gate(None);
    app.click_key(&format!("bot-overview-wake-up-cancel-{id}"));
    app.wait_until("one wake-up left", |_| host.wake_ups().pending(BOT_ID).len() == 1);
    assert!(app.has_text("call the baker") && !app.has_text("check the oven"));
}
