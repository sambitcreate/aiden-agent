//! port-of: renderer/main/chat-transition.test.tsx
//!
//! rust-only: cases that main #1245 added to `renderer/main/chat-transition.test.tsx`; the
//! TypeScript in this tree does not have them yet.
//!
//! A chat's first turn keeps its answer and its waiting approval card when the chat's new
//! workspace arrives, or when Quick Chat hands it to the main window (#1245).

use aiden_chat_orchestration::prompt::COMPUTER_USE_AGENT_GUIDANCE;
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_core::Platform;
use aiden_desktop::app::App;
use aiden_desktop::quick_chat::view::{EXPAND_MODAL_KEY, INPUT_KEY};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_feature_approvals::CARD_KEY;
use aiden_json::{Object, Value, json};
use aiden_shell_core::quick_chat::QuickChatOpenSource;

const ACCESS_CARD: &str = "Use your Mac with Computer Use?";

/// A Mac with Computer Use on, and the fake driver that stands in for its screen.
fn launched() -> (AppHarness, FakeCuaDriver) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("enable computer use");
    (app, driver)
}

fn computer_use(app: &AppHarness, prompt: &str, calls: &[Value]) -> ToolScenarioHandle {
    let calls = calls
        .iter()
        .map(|arguments| ScriptedCall {
            name: "computer_use".to_owned(),
            arguments: arguments.as_object().expect("arguments").clone(),
        })
        .collect();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls,
            final_text: "Finder is running.".to_owned(),
        })
        .expect("enqueue computer_use scenario")
}

fn choose_no_workspace(app: &mut AppHarness) {
    let picker = app
        .all("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.ends_with(". Choose a workspace.")))
        .expect("Choose a workspace button");
    app.h.click_node(&picker);
    app.pump();
    app.click_starting("option", "No workspace");
}

/// The workspace list is read again, as when the new workspace's broadcast lands, and the open
/// chat's workspace becomes the active one.
fn workspaces_arrive(app: &mut AppHarness) {
    app.h.update(|s, _| {
        s.reload_workspaces();
        aiden_desktop::workspaces::sync_active_workspace_for_open_chat(s);
        s.sync();
    });
    for _ in 0..5 {
        app.pump();
    }
}

fn active_workspace(s: &App) -> Option<String> {
    s.composer_snap.active_workspace_id.clone()
}

fn chat_workspace(app: &AppHarness, chat_id: &str) -> Option<String> {
    let chat = app.state().services.chats.get(chat_id).ok().flatten()?;
    chat.get("workspaceId").and_then(Value::as_str).map(str::to_owned)
}

/// rust-only: #1245: first send in a No workspace draft does not detach its own live generation when the new workspace arrives
#[test]
fn a_no_workspace_first_send_keeps_its_answer_and_its_approval_card_when_the_workspace_arrives() {
    let (mut app, driver) = launched();
    let before = active_workspace(app.state());
    let turn = computer_use(&app, "List my apps", &[json!({ "action": "list_apps" })]);
    choose_no_workspace(&mut app);
    app.send("List my apps");
    app.wait_until("access card", |a| a.role("region", ACCESS_CARD).is_some());
    let chat_id = app.state().open_chat_id().expect("the first send made a chat").to_owned();
    let stream = app.state().turns.live.get(&chat_id).and_then(|live| live.stream_id.clone());
    assert!(stream.is_some());

    // The active workspace still is the earlier one when the new one lands.
    app.h.update(move |s, _| s.composer_snap.active_workspace_id = before);
    workspaces_arrive(&mut app);

    assert_eq!(active_workspace(app.state()), chat_workspace(&app, &chat_id), "the chat's own workspace is active");
    assert!(app.role("region", ACCESS_CARD).is_some(), "the card still waits");
    assert_eq!(app.state().turns.live.get(&chat_id).and_then(|live| live.stream_id.clone()), stream);
    assert!(driver.calls().iter().all(|call| call.name != "list_apps"), "nothing ran before the answer");

    app.click_button("Allow in this chat");
    app.wait_until("turn completed", |_| turn.state().completed);
    let result = turn.state().results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(result.contains("Finder"), "the answered card still reaches its call: {result}");
}

/// rust-only: #1245: workspace arriving while isStartingGeneration is true does not detach or abandon the send
#[test]
fn a_workspace_that_arrives_between_save_and_start_does_not_abandon_the_send() {
    let (mut app, _driver) = launched();
    let turn = computer_use(&app, "List my apps", &[json!({ "action": "list_apps" })]);
    choose_no_workspace(&mut app);
    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("List my apps");
    assert!(app.state().turns.live.is_empty(), "the answer has not started");
    workspaces_arrive(&mut app);
    app.h.update(|s, _| s.release_pending_post_append_starts());
    app.wait_until("access card", |a| a.role("region", ACCESS_CARD).is_some());
    app.click_button("Allow in this chat");
    app.wait_until("turn completed", |_| turn.state().completed);
    assert_eq!(turn.state().error, None);
}

/// rust-only: #1245: Quick Chat handoff with a mismatched active workspace syncs workspace without detaching the handed-off stream
#[test]
fn a_quick_chat_handoff_keeps_the_answer_and_its_approval_card() {
    let (mut app, _driver) = launched();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("true"));
    arguments.insert("description", Value::from("Run npm test"));
    let turn = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Run the tests".to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "Tests ran.".to_owned(),
        })
        .expect("tool scenario");

    app.h.update(|s, _| {
        assert!(aiden_desktop::quick_chat::toggle(s, QuickChatOpenSource::Command), "toggle opens Quick Chat");
    });
    app.pump();
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Run the tests");
    app.quick_chat.press("Enter");
    app.wait_until("Quick Chat's approval card", |a| a.quick_chat.by_key(CARD_KEY).is_some());
    let chat_id = app.quick_chat_state().chat.as_ref().expect("active Quick Chat").id.clone();
    let stream = app.state().turns.live.get(&chat_id).and_then(|live| live.stream_id.clone());

    // The main window shows another workspace when the chat moves over.
    app.h.update(|s, _| {
        let other = aiden_desktop::workspaces::create_no_workspace(s).expect("another workspace");
        s.reload_workspaces();
        s.composer_snap.active_workspace_id = other.get("id").and_then(Value::as_str).map(str::to_owned);
    });
    assert_ne!(active_workspace(app.state()), chat_workspace(&app, &chat_id));
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY), "Expand to Aiden");
    app.wait_until("the chat in the main window", |a| a.state().open_chat_id() == Some(chat_id.as_str()));
    workspaces_arrive(&mut app);

    assert_eq!(active_workspace(app.state()), chat_workspace(&app, &chat_id));
    assert_eq!(app.state().turns.live.get(&chat_id).and_then(|live| live.stream_id.clone()), stream);
    app.wait_until("the card in the main window", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("turn completed", |_| turn.state().completed);
    let result = turn.state().results.first().map(|(_, v)| format!("{v:?}").to_lowercase()).unwrap_or_default();
    assert!(!result.contains("denied") && !result.contains("unavailable"), "the answer still counts: {result}");
}

/// rust-only: #1245: switching chats while chatsApi.setGoal is pending abandons the turn instead of starting a stale generation
#[test]
fn leaving_a_chat_before_its_goal_is_set_starts_no_answer() {
    let (mut app, _driver) = launched();
    app.send("First chat");
    app.wait_until("first answer", |a| a.state().open_chat_id().is_some() && !a.state().open_chat_busy());
    let chat_id = app.state().open_chat_id().expect("chat").to_owned();
    let requests = app.provider.requests().len();

    app.h.update(|s, _| s.turns.test_seams.hold_after_append = true);
    app.send("/goal Check that Finder is running");
    app.click_button("New Agent");
    app.wait_until("on a draft", |a| a.state().open_chat_id().is_none());
    app.h.update(|s, _| s.release_pending_post_append_starts());
    for _ in 0..5 {
        app.pump();
    }
    assert!(!app.state().turns.live.contains_key(&chat_id), "no answer starts for the chat the person left");
    assert_eq!(app.provider.requests().len(), requests);
    assert!(app.state().goal_for(&chat_id).is_none());
    assert_eq!(app.state().open_chat_id(), None);

    // The chat's next message is an ordinary one: it does not take up the abandoned goal.
    app.h.update({
        let chat_id = chat_id.clone();
        move |s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id })
    });
    app.pump();
    app.send("Just a question");
    app.wait_until("ordinary answer", |a| a.provider.requests().len() > requests && !a.state().open_chat_busy());
    assert!(app.state().goal_for(&chat_id).is_none());
}

/// The app sends the model the 0.84.1 tool and runs an allowed repeat: one call, that many presses.
#[test]
fn an_allowed_repeated_key_press_runs_through_the_app() {
    let (mut app, driver) = launched();
    let turn = computer_use(
        &app,
        "Move down four rows",
        &[
            json!({ "action": "capture", "mode": "ax", "app": "Finder" }),
            json!({ "action": "key", "keys": "down", "repeat": 4 }),
        ],
    );
    app.send("Move down four rows");
    app.wait_until("access card", |a| a.role("region", ACCESS_CARD).is_some());
    assert!(driver.calls().iter().all(|call| call.name != "press_key"));
    app.click_button("Allow in this chat");
    app.wait_until("turn completed", |_| turn.state().completed);
    let result = turn.state().results.get(1).map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert_eq!(driver.calls().iter().filter(|call| call.name == "press_key").count(), 4, "{result}");
    assert!(result.contains("completed"), "{result}");
}

/// What the model is sent in a real turn: main's Computer Use rules, once, and only while the tool
/// is offered.
#[test]
fn a_turn_tells_the_model_the_computer_use_rules_once_and_only_with_the_tool() {
    let system_text = |app: &AppHarness| {
        let request = app
            .provider
            .requests()
            .into_iter()
            .rfind(|r| r.method == "POST" && r.url.ends_with("/chat/completions") && r.body.get("tools").is_some())
            .expect("the turn's request");
        let messages = request.body.get("messages").and_then(Value::as_array).expect("messages").clone();
        messages.first().and_then(|m| m.get("content")).and_then(Value::as_str).expect("a system head").to_owned()
    };
    let (mut app, _driver) = launched();
    app.send("With Computer Use");
    app.wait_until("first answer", |a| a.state().open_chat_id().is_some() && !a.state().open_chat_busy());
    let with = system_text(&app);
    assert_eq!(with.matches(COMPUTER_USE_AGENT_GUIDANCE).count(), 1, "{with}");
    assert_eq!(with.matches("For native macOS apps use computer_use").count(), 1, "one version only");

    app.state().services.computer_use.set_enabled(false).expect("turn computer use off");
    app.click_button("New Agent");
    app.wait_until("on a draft", |a| a.state().open_chat_id().is_none());
    app.send("Without Computer Use");
    app.wait_until("second answer", |a| a.state().open_chat_id().is_some() && !a.state().open_chat_busy());
    let without = system_text(&app);
    assert!(!without.contains("cua-driver"), "{without}");
}
