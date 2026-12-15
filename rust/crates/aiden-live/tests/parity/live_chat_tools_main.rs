//! port-of: main/services/gemini-live/live-chat-tools.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_live::gemini_live::live_chat_tools_main::{
    GEMINI_LIVE_CHAT_FLAG, gemini_live_chat_tools_enabled, live_chat_tool_provider_factory,
};
use aiden_live::gemini_live::live_tool_providers::{live_tool_provider_factories, prepare_live_tool_providers};
use aiden_live::gemini_live::live_tools::{
    LiveRendererToolBroker, LiveRendererToolOutgoing, LiveToolCall, LiveToolPrepareInput, LiveToolRegistry,
};
use aiden_live::signal::AbortController;

fn harness(
    answer: impl Fn(&str, &Object) -> Value + Send + Sync + 'static,
) -> (LiveToolPrepareInput, Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<String>>>) {
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let cancels = Arc::new(Mutex::new(Vec::<String>::new()));
    let broker_slot: Arc<Mutex<Option<LiveRendererToolBroker>>> = Arc::new(Mutex::new(None));
    let answer = Arc::new(answer);

    let req_clone = Arc::clone(&requests);
    let cancel_clone = Arc::clone(&cancels);
    let slot_clone = Arc::clone(&broker_slot);
    let broker = LiveRendererToolBroker::with_defaults("s1", move |event| {
        match event {
            LiveRendererToolOutgoing::ToolCancel { request_id, .. } => {
                cancel_clone.lock().unwrap().push(request_id);
            }
            LiveRendererToolOutgoing::ToolRequest { request_id, name, args, .. } => {
                req_clone.lock().unwrap().push(name.clone());
                let response = answer(&name, &args);
                let slot = Arc::clone(&slot_clone);
                tokio::spawn(async move {
                    if let Some(broker) = slot.lock().unwrap().clone() {
                        broker.resolve(&request_id, &response);
                    }
                });
            }
        }
        Ok(())
    });
    *broker_slot.lock().unwrap() = Some(broker.clone());
    let input =
        LiveToolPrepareInput { session_id: "s1".to_owned(), signal: AbortController::new().signal(), renderer: broker };
    (input, requests, cancels)
}

fn env_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn obj(value: Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

/// ts: the chat tools are offered by default and left out by the switch, the kill switch or Live's own flag
#[tokio::test]
async fn the_chat_tools_are_offered_by_default_and_left_out_by_the_switch_the_kill_switch_or_lives_own_flag() {
    let (input, _, _) = harness(|_, _| Value::from(json!({ "ok": true })));
    let names = |settings: Object, env: HashMap<String, String>| -> Option<Vec<String>> {
        live_chat_tool_provider_factory(&input, &settings, &env)
            .map(|p| p.declarations().into_iter().map(|d| d.name).collect())
    };

    assert_eq!(
        names(Object::new(), HashMap::new()),
        Some(vec![
            "read_open_chat".to_owned(),
            "send_to_open_chat".to_owned(),
            "stop_open_chat".to_owned(),
            "find_and_open_chat".to_owned(),
            "start_new_chat".to_owned(),
        ])
    );
    assert_eq!(names(obj(json!({ "aidenLiveChatAccess": false })), HashMap::new()), None);
    assert_eq!(names(Object::new(), env_map(&[(GEMINI_LIVE_CHAT_FLAG, "0")])), None);
    assert_eq!(names(Object::new(), env_map(&[(GEMINI_LIVE_CHAT_FLAG, "off")])), None);
    assert!(names(Object::new(), env_map(&[(GEMINI_LIVE_CHAT_FLAG, "true")])).is_some());
    assert_eq!(names(Object::new(), env_map(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0")])), None);
    assert!(!gemini_live_chat_tools_enabled(&env_map(&[
        ("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0"),
        (GEMINI_LIVE_CHAT_FLAG, "1"),
    ])));

    let prepared = prepare_live_tool_providers(
        &input,
        &obj(json!({ "aidenLiveChatAccess": false })),
        &live_tool_provider_factories(),
    )
    .await;
    assert!(!prepared.iter().any(|p| p.declarations().iter().any(|d| d.name == "send_to_open_chat")));
}

/// ts: each call runs in the window with checked, bounded arguments
#[tokio::test]
async fn each_call_runs_in_the_window_with_checked_bounded_arguments() {
    let (input, requests, _) =
        harness(|_, args| Value::from(json!({ "ok": true, "echoed": Value::Object(args.clone()) })));
    let provider = live_chat_tool_provider_factory(&input, &Object::new(), &HashMap::new()).unwrap();
    let registry = LiveToolRegistry::new(vec![provider], "s1").unwrap();

    assert_eq!(
        registry
            .dispatch(LiveToolCall {
                id: "c1".to_owned(),
                name: "send_to_open_chat".to_owned(),
                args: json!({ "text": "  Run the tests  ", "mode": "steer" }),
            })
            .await,
        Value::from(json!({ "ok": true, "echoed": { "text": "Run the tests", "mode": "steer" } }))
    );
    assert_eq!(
        registry
            .dispatch(LiveToolCall {
                id: "c2".to_owned(),
                name: "read_open_chat".to_owned(),
                args: json!({ "limit": 500 }),
            })
            .await,
        Value::from(json!({ "ok": true, "echoed": { "limit": 20.0 } }))
    );
    assert_eq!(
        registry
            .dispatch(LiveToolCall {
                id: "c3".to_owned(),
                name: "start_new_chat".to_owned(),
                args: json!({ "workspace": "Website", "text": "Hello" }),
            })
            .await,
        Value::from(json!({ "ok": true, "echoed": { "workspace": "Website", "text": "Hello" } }))
    );
    assert_eq!(*requests.lock().unwrap(), vec!["send_to_open_chat", "read_open_chat", "start_new_chat"]);
}

/// ts: bad arguments are refused in main and never reach the window
#[tokio::test]
async fn bad_arguments_are_refused_in_main_and_never_reach_the_window() {
    let (input, requests, _) = harness(|_, _| Value::from(json!({ "ok": true })));
    let provider = live_chat_tool_provider_factory(&input, &Object::new(), &HashMap::new()).unwrap();
    let registry = LiveToolRegistry::new(vec![provider], "s1").unwrap();
    let long_text = "x".repeat(4_001);
    let refusals = vec![
        ("send_to_open_chat", json!({ "text": long_text, "mode": "auto" })),
        ("send_to_open_chat", json!({ "text": "   ", "mode": "auto" })),
        ("send_to_open_chat", json!({ "text": "Hi", "mode": "approve" })),
        ("find_and_open_chat", json!({ "query": 42 })),
        ("start_new_chat", json!({ "workspace": "" })),
        ("read_open_chat", json!({ "limit": "many" })),
    ];
    for (index, (name, args)) in refusals.into_iter().enumerate() {
        let response =
            registry.dispatch(LiveToolCall { id: format!("bad-{index}"), name: name.to_owned(), args }).await;
        assert_eq!(
            response.get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
            Some("invalid_arguments"),
            "{name}"
        );
    }
    assert_eq!(requests.lock().unwrap().len(), 0);
}

/// ts: a cancelled call is withdrawn from the window; a lost send, stop, open or start is outcome_unknown, not cancelled
#[tokio::test]
async fn a_cancelled_call_is_withdrawn_from_the_window_a_lost_send_stop_open_or_start_is_outcome_unknown_not_cancelled()
{
    let request_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let cancels = Arc::new(Mutex::new(Vec::<String>::new()));
    let req_clone = Arc::clone(&request_ids);
    let cancel_clone = Arc::clone(&cancels);
    let broker = LiveRendererToolBroker::new(
        "s1",
        move |event| {
            match event {
                LiveRendererToolOutgoing::ToolCancel { request_id, .. } => {
                    cancel_clone.lock().unwrap().push(request_id);
                }
                LiveRendererToolOutgoing::ToolRequest { request_id, .. } => {
                    req_clone.lock().unwrap().push(request_id);
                }
            }
            Ok(())
        },
        30_000,
        20,
    );
    let input =
        LiveToolPrepareInput { session_id: "s1".to_owned(), signal: AbortController::new().signal(), renderer: broker };
    let provider = live_chat_tool_provider_factory(&input, &Object::new(), &HashMap::new()).unwrap();
    let registry = Arc::new(LiveToolRegistry::new(vec![provider], "s1").unwrap());
    let code = |response: &Value| {
        response.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("").to_owned()
    };

    let reg = Arc::clone(&registry);
    let read = tokio::spawn(async move {
        reg.dispatch(LiveToolCall { id: "c1".to_owned(), name: "read_open_chat".to_owned(), args: json!({}) }).await
    });
    tokio::task::yield_now().await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    registry.cancel("c1");
    assert_eq!(code(&read.await.unwrap()), "cancelled");

    for (id, name, args) in [
        ("c2", "stop_open_chat", json!({})),
        ("c3", "send_to_open_chat", json!({ "text": "Hi", "mode": "auto" })),
        ("c4", "start_new_chat", json!({ "text": "Hi" })),
        ("c5", "find_and_open_chat", json!({ "query": "Fix login" })),
    ] {
        let reg = Arc::clone(&registry);
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let pending =
            tokio::spawn(async move { reg.dispatch(LiveToolCall { id: id_owned, name: name_owned, args }).await });
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        registry.cancel(id);
        assert_eq!(code(&pending.await.unwrap()), "outcome_unknown", "{name}");
    }
    assert_eq!(*cancels.lock().unwrap(), *request_ids.lock().unwrap());
}
