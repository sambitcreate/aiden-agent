//! Rust-only (no TS e2e twin): an app with nothing to do goes idle. React draws only when state
//! changes; a Rune app draws when its `poll` asks to wake (`Tx::wake_after`) or a real animation
//! runs. A wake asked again every frame while nothing changes keeps the window drawing (and the
//! CPU busy) at 60 Hz while it waits on the user, and makes a long `advance_clock` cost one full
//! poll per frame. Each case brings the app to a resting state, lets it settle, and counts the
//! distinct wake deadlines over the next idle stretch: no more than its timers account for.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

/// The shortest timer the app keeps while it waits on nothing but the clock (toasts, the retry
/// countdown, the subagent transcript reads): a quarter second.
const SHORTEST_IDLE_TIMER_MS: f64 = 250.0;

/// The frames sampled over an idle stretch (about two seconds at 60 Hz).
const IDLE_FRAMES: usize = 120;

fn launched_asking() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    app
}

/// The distinct wake deadlines (Rune's `wake_deadline`, in ms) the app keeps over
/// [`IDLE_FRAMES`] (with when they started), after a second to let any transition finish. A timer shows up once per
/// period; a wake asked again every frame shows up on every frame.
fn idle_wakes(app: &mut AppHarness) -> (f64, Vec<f64>) {
    app.h.settle();
    for _ in 0..60 {
        app.pump();
    }
    let start = app.h.now_ms();
    let mut seen: Vec<f64> = Vec::new();
    for _ in 0..IDLE_FRAMES {
        app.pump();
        if let Some(due) = app.h.rt.wake_deadline().map(|due| (due * 1000.0 * 10.0).round() / 10.0)
            && seen.last() != Some(&due)
        {
            seen.push(due);
        }
    }
    (start, seen)
}

#[track_caller]
fn assert_idle(app: &mut AppHarness, what: &str) {
    let (start, wakes) = idle_wakes(app);
    let stretch = app.h.now_ms() - start;
    // One per shortest timer period, plus the one pending when the stretch starts and ends.
    let allowed = (stretch / SHORTEST_IDLE_TIMER_MS).ceil() as usize + 2;
    assert!(
        wakes.len() <= allowed,
        "{what}: {} wake deadlines in {stretch} ms of idle frames (at most {allowed} for timers no \
         shorter than {SHORTEST_IDLE_TIMER_MS} ms); the first, in ms after the stretch began: {:?}",
        wakes.len(),
        wakes.iter().take(8).map(|due| due - start).collect::<Vec<_>>(),
    );
}

/// A command the workspace's "ask" permission holds for approval.
fn command_scenario(prompt: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("echo idle"));
    arguments.insert("description", Value::from("Print a word"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
        final_text: "Printed it.".to_owned(),
    }
}

/// A fresh chat window with nothing running asks for no per-frame wakes.
#[test]
fn a_new_chat_with_nothing_running_goes_idle() {
    let mut app = launched_asking();
    assert_idle(&mut app, "new chat");
}

/// A chat whose reply finished streaming goes idle once the reply is drawn.
#[test]
fn a_chat_whose_reply_finished_goes_idle() {
    let mut app = launched_asking();
    app.send("Check the release notes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert_idle(&mut app, "finished reply");
}

/// A tool approval card waiting on the user is a resting state: no frame until something changes.
#[test]
fn a_tool_approval_waiting_on_the_user_goes_idle() {
    let mut app = launched_asking();
    let run = app.provider.enqueue_tool_scenario(command_scenario("Print a word")).expect("scenario");
    app.send("Print a word");
    app.wait_until("the approval card", |a| a.button("Allow once").is_some());
    assert_idle(&mut app, "approval waiting");
    app.click_button("Allow once");
    app.wait_until("the run ends", |_| run.state().completed);
}

/// Settings open over an idle window goes idle too.
#[test]
fn settings_open_goes_idle() {
    let mut app = launched_asking();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    assert_idle(&mut app, "Settings open");
}
