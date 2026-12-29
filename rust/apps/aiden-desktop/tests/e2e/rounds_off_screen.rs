//! rust-only: what an earlier turn of the chat unlocked stays closed to a goal's round off screen
//! (`llm-client.ts`: `windowOnlyToolNames` holds the disclosed browser tools, and `deviceShimDir`
//! is left out of a windowless turn).

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, ScriptedCall, ToolScenario};
use aiden_json::{Value, json};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, TestPortsGuard, click_in_view};

const REVIEW_PROMPT: &str = "You are now checking whether the goal set in this chat is done";

fn call(name: &str, arguments: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().expect("arguments").clone() }
}

fn launch(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(
        options.with_platform(Platform::MacOs).with_workspace("Aiden E2E workspace").with_workspace_permission("full"),
    );
    app.finish_lm_studio_onboarding();
    app
}

/// Sends `prompt` in the open chat, runs `calls` there and returns their results.
fn run_on_screen(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> Vec<String> {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls,
            final_text: "Done on screen.".to_owned(),
        })
        .expect("enqueue the turn on screen");
    app.send_with_button(prompt);
    app.wait_for_reply("Done on screen.");
    app.wait_until("the turn on screen settled", |a| !a.state().open_chat_busy());
    results(&scenario.state())
}

/// Starts a goal in the open chat, opens another chat and runs `calls` in the goal's next round.
/// Returns their results and whether the goal offers Continue here.
fn run_off_screen(app: &mut AppHarness, calls: Vec<ScriptedCall>) -> (Vec<String>, bool) {
    for (verdict, times) in [
        (r#"{"verdict": "continue", "reason": "The page has not been checked yet."}"#, Some(1)),
        (r#"{"verdict": "blocked", "reason": "It can only be checked on screen."}"#, None),
    ] {
        app.provider.answer_tool_free_completions(REVIEW_PROMPT, verdict, times).expect("script a review");
    }
    let round = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Keep going · round 2 of 50".to_owned(),
            calls,
            final_text: "Tried off screen.".to_owned(),
        })
        .expect("enqueue the round off screen");
    let chat_id = app.state().open_chat_id().expect("the goal's chat").to_owned();
    app.provider.hold_completions();
    app.send("/goal Check the page");
    app.wait_until("goal bar visible", |a| a.role("group", "Goal: Check the page").is_some());
    app.click_button("New chat in Aiden E2E workspace");
    app.wait_until("another chat on screen", |a| a.state().open_chat_id() != Some(chat_id.as_str()));
    app.provider.release_completions();
    app.wait_until("the round off screen", |_| round.state().completed);
    app.wait_until("the goal needs the person", |a| {
        a.state().goal_for(&chat_id).is_some_and(|g| g.status == aiden_chat_orchestration::goal::GoalStatus::NeedsYou)
    });
    let state = round.state();
    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.wait_until("the goal's chat again", |a| {
        a.state().open_chat_id() == Some(chat_id.as_str()) && a.role("group", "Goal: Check the page").is_some()
    });
    (results(&state), app.button("Continue here").is_some())
}

fn results(state: &aiden_fake_provider::ToolScenarioState) -> Vec<String> {
    assert_eq!(state.error, None);
    state.results.iter().map(|(_, value)| aiden_json::to_string(value)).collect()
}

/// `browser` answered once in the chat, so every later turn holds the browser's own tools.
#[test]
fn a_round_off_screen_cannot_use_the_browser_an_earlier_turn_opened() {
    let mut app = launch(Options::default().with_own_ids(0x29));
    let opened = run_on_screen(&mut app, "Look at the page", vec![call("browser", json!({}))]);
    assert!(opened[0].contains("Browser tools are available"), "{opened:?}");

    let (refused, continue_here) = run_off_screen(
        &mut app,
        vec![
            call("todo", json!({ "action": "list" })),
            call("browser_open", json!({ "open": true })),
            call("browser_click", json!({ "locator": "role=button[name='Pay']" })),
        ],
    );
    for result in &refused[1..] {
        assert!(result.contains("the chat isn't open on screen"), "{result}");
    }
    assert!(continue_here, "the goal bar offers Continue here");
    assert!(app.state().services.browser.get_state(E2E_WORKSPACE_ID).tabs.is_empty(), "nothing reached the browser");
}

/// The simulator is driven by commands, so refusing the `device_` tools alone would not stop it.
#[test]
fn a_round_off_screen_has_no_agent_device_command() {
    let backend = FakeDeviceBackend::new().with_agent_not_installed();
    let _guard = TestPortsGuard::install(backend);
    let mut app = launch(Options::default().with_own_ids(0x2a).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"));
    app.send("Hello before simulators.");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    click_in_view(&mut app, "env-launch-devices");
    app.wait_until("devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("agent access can be given", |a| a.h.by_key("devices-agent-access").is_some());
    click_in_view(&mut app, "devices-agent-access");
    app.wait_until("agent-device on PATH", |a| a.h.state().devices.agent_path_pinned.is_some());
    let pinned = app.state().devices.agent_path_pinned.clone().expect("the pinned folder");
    let pinned = pinned.to_string_lossy().into_owned();
    app.click_button("Close environment panel");

    let path = || {
        call(
            "run_command",
            json!({ "command": "printf '%s' \"$PATH\"", "description": "Shows where commands are found" }),
        )
    };
    let on_screen = run_on_screen(&mut app, "Where are commands found?", vec![path()]);
    assert!(on_screen[0].contains(&pinned), "{on_screen:?}");

    let (off_screen, continue_here) = run_off_screen(&mut app, vec![path(), call("device_open", json!({}))]);
    assert!(off_screen[0].contains("/bin") && !off_screen[0].contains(&pinned), "{off_screen:?}");
    assert!(off_screen[1].contains("the chat isn't open on screen"), "{off_screen:?}");
    assert!(continue_here, "the goal bar offers Continue here");
}
