//! port-of: tests/e2e/live-app-control.spec.ts

use std::sync::Arc;
use std::time::{Duration, Instant};

use aiden_e2e::{AppHarness, Options};
use aiden_json::{Object, Value, json};
use aiden_live::gemini_live::app_control::provider::AidenAppControlProvider;
use aiden_live::gemini_live::live_tools::{LiveToolCall, LiveToolContext, LiveToolProvider};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::signal::{AbortController, AbortSignal};

#[allow(clippy::disallowed_methods, reason = "waits on a real tool thread")]
fn run_tool(app: &mut AppHarness, provider: &Arc<AidenAppControlProvider>, name: &str, args: Value) -> Value {
    let provider = Arc::clone(provider);
    let label = name.to_owned();
    let call_name = name.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            tx.send(Value::Null).ok();
            return;
        };
        let result = runtime.block_on(async move {
            provider
                .handle(
                    LiveToolCall { id: "c".to_owned(), name: call_name, args },
                    LiveToolContext { session_id: "e2e".to_owned(), signal: AbortController::new().signal() },
                )
                .await
                .unwrap_or(Value::Null)
        });
        tx.send(result).ok();
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.pump();
        aiden_desktop::live::app_control::observe(&app.h.rt);
        match rx.try_recv() {
            Ok(value) => return value,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if Instant::now() > deadline {
                    panic!("timed out waiting for {label}");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panic!("the tool thread stopped before answering {label}")
            }
        }
    }
}

fn number_of(screen: &str, matches: impl Fn(&str) -> bool, what: &str) -> usize {
    let line = screen
        .lines()
        .find(|line| line.chars().next().is_some_and(|c| c.is_ascii_digit()) && matches(line))
        .unwrap_or_else(|| panic!("{what} is listed in:\n{screen}"));
    line.split_whitespace().next().unwrap().parse::<usize>().unwrap()
}

fn screen_of(result: &Value) -> String {
    result.get("screen").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn args(value: Value) -> Value {
    let Value::Object(mut object) = value else { unreachable!("args must be an object") };
    if object.is_empty() {
        object = Object::new();
    }
    Value::Object(object)
}

/// Live's own window tools over the app's real port, admitted like the TS spec's `admittingRenderer`.
/// Every prompt for the user's OK is cancelled.
fn live_tools(app: &AppHarness) -> Arc<AidenAppControlProvider> {
    let port = app.state().live.app_control_port.clone();
    // An admitting renderer, like the TS spec's `admittingRenderer`.
    let slot: Arc<std::sync::Mutex<Option<aiden_live::gemini_live::live_tools::LiveRendererToolBroker>>> =
        Arc::new(std::sync::Mutex::new(None));
    let slot_hook = Arc::clone(&slot);
    let broker = aiden_live::gemini_live::live_tools::LiveRendererToolBroker::new(
        "e2e",
        move |outgoing| {
            if let aiden_live::gemini_live::live_tools::LiveRendererToolOutgoing::ToolRequest {
                request_id, args, ..
            } = outgoing
            {
                let op = args.get("op").and_then(Value::as_str).unwrap_or_default();
                let response = match op {
                    "watch" => return Ok(()),
                    "confirm" => json!({ "ok": true, "confirmed": false, "reason": "cancelled" }),
                    _ => json!({ "ok": true }),
                };
                if let Some(broker) = slot_hook.lock().unwrap().clone() {
                    broker.resolve(&request_id, &response);
                }
            }
            Ok(())
        },
        5_000,
        5_000,
    );
    *slot.lock().unwrap() = Some(broker.clone());
    let open: aiden_live::gemini_live::app_control::provider::AidenAppControlOpenFn =
        Arc::new(|_place: String, _signal: AbortSignal| -> BoxFuture<Result<String, String>> {
            Box::pin(async { Ok("unavailable".to_owned()) })
        });
    let enabled: Option<Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>> =
        Some(Arc::new(|| -> BoxFuture<bool> { Box::pin(async { true }) }));
    Arc::new(AidenAppControlProvider::new(port, broker, open, enabled, None).with_pacing_ms(1, 1))
}

/// Looks, then uses the control whose line `matches`. Returns the answer.
fn use_control(
    app: &mut AppHarness,
    provider: &Arc<AidenAppControlProvider>,
    action: Value,
    matches: impl Fn(&str) -> bool,
) -> Value {
    let look = run_tool(app, provider, "look_at_aiden", args(json!({})));
    let number = number_of(&screen_of(&look), matches, "the control");
    let Value::Object(mut action) = action else { unreachable!("an action is an object") };
    action.insert("element", Value::from(number));
    run_tool(app, provider, "use_aiden", Value::Object(action))
}

fn error_code(result: &Value) -> Option<&str> {
    result.get("error").and_then(|error| error.get("code")).and_then(Value::as_str)
}

/// ts: Live finds Settings in Aiden's real window, presses its way to Aiden Live, and can't flip its own switch
#[test]
fn live_finds_settings_in_aidens_real_window_presses_its_way_to_aiden_live_and_cant_flip_its_own_switch() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 1400.0));
    app.finish_lm_studio_onboarding();
    app.pump();
    let provider = live_tools(&app);

    let home = run_tool(&mut app, &provider, "look_at_aiden", args(json!({})));
    assert_eq!(home.get("ok").and_then(Value::as_bool), Some(true), "{home:?}");
    let home_screen = screen_of(&home);
    // The composer's approvals chip is the user's alone.
    let approvals = number_of(
        &home_screen,
        |line| line.contains("button “Approvals:") && line.contains("(only you can use this)"),
        "the user-only Approvals chip",
    );
    assert!(approvals > 0);
    let settings = number_of(&home_screen, |line| line.contains("button “Settings”"), "the Settings button");
    let navigated = run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": settings, "action": "press" })));
    assert_eq!(navigated.get("ok").and_then(Value::as_bool), Some(true), "{navigated:?}");
    app.pump();
    assert!(app.role("navigation", "Settings").is_some(), "Settings opened in the real window");
    let settings_screen = screen_of(&navigated);

    let voice =
        number_of(&settings_screen, |line| line.contains("button “Voice & Speech”"), "the Voice & Speech nav row");
    let voice_result = run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": voice, "action": "press" })));
    assert_eq!(voice_result.get("ok").and_then(Value::as_bool), Some(true), "{voice_result:?}");
    let voice_screen = screen_of(&voice_result);
    let live_tab = number_of(&voice_screen, |line| line.contains("tab “Aiden Live”"), "the Aiden Live tab");
    let live_tab_result =
        run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": live_tab, "action": "press" })));
    assert_eq!(live_tab_result.get("ok").and_then(Value::as_bool), Some(true), "{live_tab_result:?}");
    app.pump();
    assert!(app.role("switch", "Let Live move through Aiden").is_some(), "the real Aiden Live settings page");
    assert!(app.has_state("switch", "Let Live move through Aiden", "checked"));

    let look = run_tool(&mut app, &provider, "look_at_aiden", args(json!({ "focus": "In Aiden" })));
    let look_screen = screen_of(&look);
    let switch_number = number_of(
        &look_screen,
        |line| {
            line.contains("switch “Let Live move through Aiden”")
                && line.contains("(checked)")
                && line.contains("(only you can use this)")
        },
        "the guarded Aiden Live control switch",
    );
    assert!(
        screen_of(&live_tab_result).contains("(only you can use this)")
            || look_screen.contains("(only you can use this)")
    );
    let refused =
        run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": switch_number, "action": "toggle" })));
    let error = refused.get("error").cloned().unwrap_or(Value::Null);
    assert_eq!(error.get("code").and_then(Value::as_str), Some("user_only"), "{refused:?}");
    assert_eq!(
        error.get("message").and_then(Value::as_str),
        Some("Only the user can use this. Ask them to do it themselves.")
    );
    assert!(app.has_state("switch", "Let Live move through Aiden", "checked"));

    // The same goes for every other switch on Live's own page.
    let page = run_tool(&mut app, &provider, "look_at_aiden", args(json!({})));
    let page = screen_of(&page);
    let switches: Vec<&str> = page.lines().filter(|line| line.contains(" switch “")).collect();
    assert!(switches.len() > 1, "{page}");
    for line in switches {
        assert!(line.contains("(only you can use this)"), "{line}");
        let number = line.split_whitespace().next().unwrap().parse::<usize>().unwrap();
        let refused = run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": number, "action": "press" })));
        let code = refused.get("error").and_then(|error| error.get("code")).and_then(Value::as_str);
        assert_eq!(code, Some("user_only"), "{line}: {refused:?}");
    }
    provider.close();
}

/// rust-only: the look is the window's own accessibility tree, so a page nobody listed by hand is
/// there too, and an allowed control is used through its own focus and key handling.
#[test]
fn live_uses_the_real_controls_of_a_page_and_never_takes_its_own_keys_for_the_user() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let provider = live_tools(&app);
    // The window's own controller is mid-request, as in a session.
    let admitted = futures_util::FutureExt::now_or_never(app.state().live.app_control.handle(
        json!({ "op": "admit", "label": "Changing how Aiden looks" }).as_object().unwrap(),
        &aiden_live::live_session_bus::LiveRendererToolContext::direct("e2e", AbortController::new().signal()),
    ))
    .expect("admitting answers at once");
    assert_eq!(admitted.get("ok").and_then(Value::as_bool), Some(true), "{admitted:?}");
    use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("button “Settings”"));
    use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("button “Preferences”"));
    use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("tab “Appearance”"));

    let look = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    assert!(look.contains("radio “Dark” (not checked)"), "{look}");
    let dark = use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("radio “Dark”"));
    assert_eq!(dark.get("ok").and_then(Value::as_bool), Some(true), "{dark:?}");
    assert!(screen_of(&dark).contains("radio “Dark” (checked"), "{dark:?}");
    assert!(app.state().applied.dark(), "the app really went dark");

    // Appearance is the page whose switches Live may flip (`LIVE_SAFE_TOGGLE_SECTIONS`). This one is
    // further down the page, in a card Live opens like anybody else (`appearance-settings.tsx:709`):
    // its guard is only readable once it is scrolled into view.
    let card = |line: &str| line.contains("button “Chat details");
    let details = use_control(&mut app, &provider, json!({ "action": "press" }), card);
    assert_eq!(details.get("ok").and_then(Value::as_bool), Some(true), "{details:?}");
    let switch = |line: &str| line.contains("switch “Show tool activity”");
    assert!(!app.has_state("switch", "Show tool activity", "checked"));
    let flipped = use_control(&mut app, &provider, json!({ "action": "toggle" }), switch);
    assert_eq!(flipped.get("ok").and_then(Value::as_bool), Some(true), "{flipped:?}");
    assert!(app.has_state("switch", "Show tool activity", "checked"));

    // A page's own choice list is that page's control too.
    let opened = use_control(&mut app, &provider, json!({ "action": "select" }), |line| {
        line.contains("combobox “Work details”")
    });
    assert!(screen_of(&opened).contains("option “Detailed”"), "{opened:?}");
    let picked =
        use_control(&mut app, &provider, json!({ "action": "select" }), |line| line.contains("option “Detailed”"));
    assert_eq!(picked.get("ok").and_then(Value::as_bool), Some(true), "{picked:?}");
    let detail = app.state().services.settings.get_raw().unwrap().get("workDetails").cloned();
    assert!(app.has_text_containing("Detailed"), "{detail:?}");

    // None of the presses above were the user's, so Live still has the window…
    assert!(app.state().live.app_control.get().acting, "Live took its own keys for the user's");
    // …until the user really presses a key.
    app.press("Tab");
    assert!(!app.state().live.app_control.get().acting);
    provider.close();
}

/// rust-only: a guard attached to a real element, or a place Live may not act, refuses the action.
#[test]
fn live_is_refused_the_users_own_controls_wherever_they_are_drawn() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let provider = live_tools(&app);

    // With "Let Live use the open chat" on, Live types in the real message box…
    // (its placeholder is one of several, so it is found by the name it has now)
    let message_box = {
        let node = app.h.by_key(aiden_feature_composer::COMPOSER_INPUT_KEY).expect("the message box");
        format!("textbox “{}”", node.name().expect("the message box's name"))
    };
    let message = |line: &str| line.contains(&message_box);
    let typed = use_control(&mut app, &provider, json!({ "action": "type", "text": "hello from Live" }), message);
    assert_eq!(typed.get("ok").and_then(Value::as_bool), Some(true), "{typed:?}");
    assert_eq!(app.state().composer.edit.text, "hello from Live");

    // …and with it off, the composer's own guard makes everything in it the user's.
    app.h.rt.update(|s: &mut aiden_desktop::app::App, _| {
        s.live.settings.chat_access = false;
        s.sync();
    });
    let refused = use_control(&mut app, &provider, json!({ "action": "type", "text": "gone" }), message);
    assert_eq!(error_code(&refused), Some("user_only"), "{refused:?}");
    let look = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    for control in ["button “Attach files or images”", "button “Selected model:", message_box.as_str()] {
        let line = look.lines().find(|line| line.contains(control)).unwrap_or_else(|| panic!("{control}:\n{look}"));
        assert!(line.contains("(only you can use this)"), "{line}");
    }
    assert!(!look.contains("hello from Live"), "what the user wrote stays theirs:\n{look}");
    assert_eq!(app.state().composer.edit.text, "hello from Live");

    // A dialog or menu is the user's to answer.
    let menu = use_control(&mut app, &provider, json!({ "action": "press" }), |line| {
        line.contains("button “Organize sidebar”")
    });
    assert_eq!(menu.get("ok").and_then(Value::as_bool), Some(true), "{menu:?}");
    let opened = screen_of(&menu);
    let rows: Vec<&str> = opened.lines().filter(|line| line.contains(" menuitem")).collect();
    assert!(!rows.is_empty(), "{opened}");
    assert!(rows.iter().all(|line| line.contains("(only you can use this)")), "{opened}");
    provider.close();
}

/// rust-only: an answer to a question counts as the person's own decision, and so does a message to a Bot.
#[test]
fn live_sends_neither_a_late_answer_nor_a_message_to_a_bot() {
    const REFUSED: &str = "(only you can use this)";
    let mut app = crate::chat_message_queue::late_question_answers::with_a_late_answer();
    let provider = live_tools(&app);
    let send = |line: &str| line.contains("button “Send as follow-up”");
    let refused = use_control(&mut app, &provider, json!({ "action": "press" }), send);
    assert_eq!(error_code(&refused), Some("user_only"), "{refused:?}");
    assert!(app.button("Send as follow-up").is_some(), "the offer still waits for the person");
    // Dropping it does nothing in the person's name.
    let dropped = use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("“Discard”"));
    assert_eq!(dropped.get("ok").and_then(Value::as_bool), Some(true), "{dropped:?}");
    provider.close();
    drop(app);

    let mut app = AppHarness::launch(Options::default().with_workspace("Live And A Bot E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    crate::bot_live_chat::create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    app.provider.hold_completions();
    app.fill("bcp-composer", "What should I cook tonight?");
    app.press("Enter");
    app.wait_until("the Bot replies", |a| a.state().bots_ui.chat_pane.is_running());
    app.fill("bcp-composer", "And tomorrow?");
    let provider = live_tools(&app);
    let look = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    let line = look.lines().find(|line| line.contains("button “Queue message”")).unwrap_or_else(|| panic!("{look}"));
    assert!(line.contains(REFUSED), "{line}");
    let refused =
        use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("button “Queue message”"));
    assert_eq!(error_code(&refused), Some("user_only"), "{refused:?}");
    assert_eq!(app.state().bots_ui.chat_pane.draft, "And tomorrow?");
    provider.close();
    app.provider.release_completions();
}

/// rust-only: a Settings page in `LIVE_USER_ONLY_SECTIONS` is the user's, whatever is on it.
#[test]
fn live_can_read_but_not_touch_a_page_of_keys() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let provider = live_tools(&app);
    use_control(&mut app, &provider, json!({ "action": "press" }), |line| line.contains("button “Settings”"));
    let page = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    let nav = page.lines().position(|line| line.contains("button “Storage & About”")).expect("Settings' own list");
    let content: Vec<&str> = page
        .lines()
        .skip(nav + 1)
        .filter(|line| line.starts_with(|c: char| c.is_ascii_digit()))
        .filter(|line| !["Hide sidebar", "Go back", "Go forward"].iter().any(|name| line.contains(name)))
        .filter(|line| line.contains("button") || line.contains("textbox") || line.contains("switch"))
        .collect();
    assert!(!content.is_empty(), "{page}");
    for line in content {
        assert!(line.contains("(only you can use this)"), "{line}\nin\n{page}");
    }
    provider.close();
}

/// rust-only: a control that is not there any more when Live's action reaches the window.
#[test]
fn a_control_that_left_the_window_since_the_look_is_never_used() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let provider = live_tools(&app);
    let look = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    let new_agent = number_of(&look, |line| line.contains("button “New Agent”"), "New Agent");
    app.h.rt.update(|s: &mut aiden_desktop::app::App, _| {
        s.navigate(aiden_shell_core::route::Route::Settings { section: Some("appearance".to_owned()) })
    });
    let gone = run_tool(&mut app, &provider, "use_aiden", args(json!({ "element": new_agent, "action": "press" })));
    assert!(gone.get("error").is_some(), "{gone:?}");
    assert!(app.role("navigation", "Settings").is_some(), "the window stayed where the user took it");
    provider.close();
}
