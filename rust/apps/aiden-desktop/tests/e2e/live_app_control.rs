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

/// ts: Live finds Settings in Aiden's real window, presses its way to Aiden Live, and can't flip its own switch
#[test]
fn live_finds_settings_in_aidens_real_window_presses_its_way_to_aiden_live_and_cant_flip_its_own_switch() {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 1400.0));
    app.finish_lm_studio_onboarding();
    app.pump();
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
    let provider = Arc::new(AidenAppControlProvider::new(port, broker, open, enabled, None).with_pacing_ms(1, 1));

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
