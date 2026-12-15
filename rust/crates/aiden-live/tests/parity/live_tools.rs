//! port-of: main/services/gemini-live/live-tools.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_live::gemini_live::live_tools::{
    LiveRendererToolBroker, LiveRendererToolOutgoing, LiveRendererToolRequestOptions, LiveToolCall, LiveToolContext,
    LiveToolDeclaration, LiveToolFuture, LiveToolProvider, LiveToolRegistry, LiveToolResponse,
};
use aiden_live::signal::AbortController;

type HandleFn =
    Arc<dyn Fn(LiveToolCall, LiveToolContext) -> LiveToolFuture<Result<LiveToolResponse, String>> + Send + Sync>;

struct FnProvider {
    names: Vec<String>,
    handle: HandleFn,
    on_close: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl LiveToolProvider for FnProvider {
    fn declarations(&self) -> Vec<LiveToolDeclaration> {
        self.names
            .iter()
            .map(|name| LiveToolDeclaration {
                name: name.clone(),
                description: name.clone(),
                parameters: None,
                behavior: None,
            })
            .collect()
    }

    fn handle(&self, call: LiveToolCall, context: LiveToolContext) -> LiveToolFuture<Result<LiveToolResponse, String>> {
        (self.handle)(call, context)
    }

    fn close(&self) {
        if let Some(cb) = &self.on_close {
            cb();
        }
    }
}

fn provider(
    names: &[&str],
    handle: impl Fn(LiveToolCall, LiveToolContext) -> LiveToolFuture<Result<LiveToolResponse, String>>
    + Send
    + Sync
    + 'static,
) -> Arc<dyn LiveToolProvider> {
    Arc::new(FnProvider {
        names: names.iter().map(|s| (*s).to_owned()).collect(),
        handle: Arc::new(handle),
        on_close: None,
    })
}

fn err_code(val: &Value) -> &str {
    val.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("")
}

fn obj(val: Value) -> Object {
    val.as_object().cloned().unwrap_or_default()
}

/// ts: a call reaches the provider that declared its name
#[tokio::test]
async fn a_call_reaches_the_provider_that_declared_its_name() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let s1 = Arc::clone(&seen);
    let s2 = Arc::clone(&seen);
    let registry = LiveToolRegistry::new(
        vec![
            provider(&["read_open_chat"], move |call, _| {
                s1.lock().unwrap().push(format!("chat:{}", call.name));
                Box::pin(async { Ok(Value::from(json!({ "ok": true, "title": "Fix login" }))) })
            }),
            provider(&["end_session"], move |call, _| {
                s2.lock().unwrap().push(format!("end:{}", call.name));
                Box::pin(async { Ok(Value::from(json!({ "ok": true }))) })
            }),
        ],
        "s1",
    )
    .unwrap();

    assert_eq!(
        registry.dispatch(LiveToolCall { id: "1".to_owned(), name: "end_session".to_owned(), args: json!({}) }).await,
        Value::from(json!({ "ok": true }))
    );
    assert_eq!(*seen.lock().unwrap(), vec!["end:end_session"]);
    let decls: Vec<(String, Option<String>)> =
        registry.function_declarations().into_iter().map(|d| (d.name, d.behavior)).collect();
    assert_eq!(
        decls,
        vec![
            ("read_open_chat".to_owned(), Some("NON_BLOCKING".to_owned())),
            ("end_session".to_owned(), Some("NON_BLOCKING".to_owned())),
        ]
    );
}

/// ts: an unknown tool and a throwing provider answer with fixed errors, never the thrown text
#[tokio::test]
async fn an_unknown_tool_and_a_throwing_provider_answer_with_fixed_errors_never_the_thrown_text() {
    let registry = LiveToolRegistry::new(
        vec![provider(&["boom"], |_, _| Box::pin(async { Err("/Users/secret/path".to_owned()) }))],
        "s1",
    )
    .unwrap();
    let unknown =
        registry.dispatch(LiveToolCall { id: "1".to_owned(), name: "nope".to_owned(), args: json!({}) }).await;
    assert_eq!(err_code(&unknown), "tool_unavailable");
    let failed = registry.dispatch(LiveToolCall { id: "2".to_owned(), name: "boom".to_owned(), args: json!({}) }).await;
    assert_eq!(err_code(&failed), "tool_failed");
    assert!(!aiden_json::to_string(&failed).contains("secret"));
}

/// ts: two providers may not declare the same name, and names must be snake case
#[test]
fn two_providers_may_not_declare_the_same_name_and_names_must_be_snake_case() {
    let ok = || provider(&["a_tool"], |_, _| Box::pin(async { Ok(Value::from(json!({ "ok": true }))) }));
    assert!(LiveToolRegistry::new(vec![ok(), ok()], "s").is_err());
    let bad = provider(&["Bad-Name"], |_, _| Box::pin(async { Ok(Value::from(json!({ "ok": true }))) }));
    assert!(LiveToolRegistry::new(vec![bad], "s").is_err());
}

/// ts: cancelling a call aborts its signal and reports it as cancelled
#[tokio::test]
async fn cancelling_a_call_aborts_its_signal_and_reports_it_as_cancelled() {
    let aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let aborted_clone = Arc::clone(&aborted);
    let registry = Arc::new(
        LiveToolRegistry::new(
            vec![provider(&["slow"], move |_, ctx| {
                let aborted = Arc::clone(&aborted_clone);
                Box::pin(async move {
                    ctx.signal.cancelled().await;
                    aborted.store(true, Ordering::SeqCst);
                    Ok(Value::from(json!({ "ok": true })))
                })
            })],
            "s1",
        )
        .unwrap(),
    );
    let reg = Arc::clone(&registry);
    let pending = tokio::spawn(async move {
        reg.dispatch(LiveToolCall { id: "c1".to_owned(), name: "slow".to_owned(), args: json!({}) }).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    registry.cancel("c1");
    let response = pending.await.unwrap();
    assert!(aborted.load(Ordering::SeqCst));
    assert_eq!(err_code(&response), "cancelled");
}

/// ts: closing the registry aborts in-flight calls, closes providers and refuses new calls
#[tokio::test]
async fn closing_the_registry_aborts_in_flight_calls_closes_providers_and_refuses_new_calls() {
    let closed = Arc::new(AtomicUsize::new(0));
    let closed_clone = Arc::clone(&closed);
    let prov: Arc<dyn LiveToolProvider> = Arc::new(FnProvider {
        names: vec!["wait".to_owned()],
        handle: Arc::new(|_, ctx| {
            Box::pin(async move {
                ctx.signal.cancelled().await;
                Ok(Value::from(json!({ "ok": true })))
            })
        }),
        on_close: Some(Arc::new(move || {
            closed_clone.fetch_add(1, Ordering::SeqCst);
        })),
    });
    let registry = Arc::new(LiveToolRegistry::new(vec![prov], "s1").unwrap());
    let reg = Arc::clone(&registry);
    let pending = tokio::spawn(async move {
        reg.dispatch(LiveToolCall { id: "w1".to_owned(), name: "wait".to_owned(), args: json!({}) }).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    registry.close();
    assert_eq!(err_code(&pending.await.unwrap()), "cancelled");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    let after = registry.dispatch(LiveToolCall { id: "w2".to_owned(), name: "wait".to_owned(), args: json!({}) }).await;
    assert_eq!(err_code(&after), "tool_unavailable");
}

/// ts: the renderer broker resolves a request with the window's result exactly once
#[tokio::test]
async fn the_renderer_broker_resolves_a_request_with_the_windows_result_exactly_once() {
    let sent = Arc::new(Mutex::new(Vec::<LiveRendererToolOutgoing>::new()));
    let sent_clone = Arc::clone(&sent);
    let broker = LiveRendererToolBroker::with_defaults("s1", move |req| {
        sent_clone.lock().unwrap().push(req);
        Ok(())
    });
    let b = broker.clone();
    let pending = tokio::spawn(async move {
        b.request("read_open_chat", obj(json!({ "limit": 5 })), None, LiveRendererToolRequestOptions::default()).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let request_id = match &sent.lock().unwrap()[0] {
        LiveRendererToolOutgoing::ToolRequest { request_id, name, args, .. } => {
            assert_eq!(name, "read_open_chat");
            assert_eq!(Value::Object(args.clone()), Value::from(json!({ "limit": 5 })));
            request_id.clone()
        }
        other => panic!("unexpected {other:?}"),
    };
    assert!(broker.resolve(&request_id, &Value::from(json!({ "ok": true, "title": "Fix login" }))));
    assert!(!broker.resolve(&request_id, &Value::from(json!({ "ok": false }))));
    assert_eq!(pending.await.unwrap(), Value::from(json!({ "ok": true, "title": "Fix login" })));
}

/// ts: the renderer broker times out, cancels on abort, and settles everything on close
#[tokio::test]
async fn the_renderer_broker_times_out_cancels_on_abort_and_settles_everything_on_close() {
    let sent = Arc::new(Mutex::new(Vec::<LiveRendererToolOutgoing>::new()));
    let sent_clone = Arc::clone(&sent);
    let broker = LiveRendererToolBroker::new(
        "s1",
        move |req| {
            sent_clone.lock().unwrap().push(req);
            Ok(())
        },
        20,
        2_000,
    );
    let timed_out = broker.request("slow", Object::new(), None, LiveRendererToolRequestOptions::default()).await;
    assert_eq!(err_code(&timed_out), "timeout");

    let abort = Arc::new(AbortController::new());
    let b = broker.clone();
    let sig = abort.signal();
    let cancelled = tokio::spawn(async move {
        b.request("slow", Object::new(), Some(sig), LiveRendererToolRequestOptions::default()).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    abort.abort();
    assert_eq!(err_code(&cancelled.await.unwrap()), "cancelled");
    assert!(sent.lock().unwrap().iter().any(|e| matches!(e, LiveRendererToolOutgoing::ToolCancel { .. })));

    let b = broker.clone();
    let open =
        tokio::spawn(
            async move { b.request("slow", Object::new(), None, LiveRendererToolRequestOptions::default()).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    broker.close();
    assert_eq!(err_code(&open.await.unwrap()), "cancelled");
    let after_close = broker.request("slow", Object::new(), None, LiveRendererToolRequestOptions::default()).await;
    assert_eq!(err_code(&after_close), "cancelled");
}

/// ts: a non-object renderer result becomes a fixed failure
#[tokio::test]
async fn a_non_object_renderer_result_becomes_a_fixed_failure() {
    let sent = Arc::new(Mutex::new(Vec::<LiveRendererToolOutgoing>::new()));
    let sent_clone = Arc::clone(&sent);
    let broker = LiveRendererToolBroker::with_defaults("s1", move |req| {
        sent_clone.lock().unwrap().push(req);
        Ok(())
    });
    let b = broker.clone();
    let pending =
        tokio::spawn(
            async move { b.request("x", Object::new(), None, LiveRendererToolRequestOptions::default()).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let request_id = match &sent.lock().unwrap()[0] {
        LiveRendererToolOutgoing::ToolRequest { request_id, .. } => request_id.clone(),
        other => panic!("unexpected {other:?}"),
    };
    broker.resolve(&request_id, &Value::from(json!(["not", "an", "object"])));
    assert_eq!(err_code(&pending.await.unwrap()), "tool_failed");
}

/// ts: a timeout tells the window to cancel too, so a late request cannot still act
#[tokio::test]
async fn a_timeout_tells_the_window_to_cancel_too_so_a_late_request_cannot_still_act() {
    let sent = Arc::new(Mutex::new(Vec::<LiveRendererToolOutgoing>::new()));
    let sent_clone = Arc::clone(&sent);
    let broker = LiveRendererToolBroker::new(
        "s1",
        move |req| {
            sent_clone.lock().unwrap().push(req);
            Ok(())
        },
        20,
        2_000,
    );
    let timed_out =
        broker.request("read_open_chat", Object::new(), None, LiveRendererToolRequestOptions::default()).await;
    assert_eq!(err_code(&timed_out), "timeout");
    let events = sent.lock().unwrap().clone();
    assert_eq!(events.len(), 2);
    let req_id = match &events[0] {
        LiveRendererToolOutgoing::ToolRequest { request_id, .. } => request_id.clone(),
        other => panic!("expected ToolRequest, got {other:?}"),
    };
    let cancel_id = match &events[1] {
        LiveRendererToolOutgoing::ToolCancel { request_id, .. } => request_id.clone(),
        other => panic!("expected ToolCancel, got {other:?}"),
    };
    assert_eq!(cancel_id, req_id);
}

/// ts: a mutating request the window already has reports its real outcome, or outcome_unknown, never cancelled
#[tokio::test]
async fn a_mutating_request_the_window_already_has_reports_its_real_outcome_or_outcome_unknown_never_cancelled() {
    let sent = Arc::new(Mutex::new(Vec::<LiveRendererToolOutgoing>::new()));
    let sent_clone = Arc::clone(&sent);
    let broker = LiveRendererToolBroker::new(
        "s1",
        move |req| {
            sent_clone.lock().unwrap().push(req);
            Ok(())
        },
        20,
        30,
    );
    let lost = broker
        .request(
            "send_to_open_chat",
            obj(json!({ "text": "Hi" })),
            None,
            LiveRendererToolRequestOptions { mutating: true },
        )
        .await;
    assert_eq!(err_code(&lost), "outcome_unknown");
    assert_eq!(lost.get("committed").and_then(Value::as_bool), Some(true));
    assert_eq!(
        sent.lock().unwrap().iter().filter(|e| matches!(e, LiveRendererToolOutgoing::ToolCancel { .. })).count(),
        1
    );

    let last_request_id = || -> String {
        sent.lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                LiveRendererToolOutgoing::ToolRequest { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
            .unwrap()
    };

    let abort = Arc::new(AbortController::new());
    let b = broker.clone();
    let sig = abort.signal();
    let sending = tokio::spawn(async move {
        b.request(
            "send_to_open_chat",
            obj(json!({ "text": "Hi" })),
            Some(sig),
            LiveRendererToolRequestOptions { mutating: true },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    abort.abort();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    broker.resolve(&last_request_id(), &Value::from(json!({ "ok": true, "status": "sent" })));
    assert_eq!(sending.await.unwrap(), Value::from(json!({ "ok": true, "status": "sent", "committed": true })));

    let early = Arc::new(AbortController::new());
    let b = broker.clone();
    let sig = early.signal();
    let not_started = tokio::spawn(async move {
        b.request(
            "send_to_open_chat",
            obj(json!({ "text": "Hi" })),
            Some(sig),
            LiveRendererToolRequestOptions { mutating: true },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    early.abort();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    broker.resolve(
        &last_request_id(),
        &Value::from(json!({ "ok": false, "error": { "code": "cancelled", "message": "The request was cancelled." } })),
    );
    assert_eq!(err_code(&not_started.await.unwrap()), "cancelled");

    let before = AbortController::new();
    before.abort();
    let never = broker
        .request(
            "send_to_open_chat",
            Object::new(),
            Some(before.signal()),
            LiveRendererToolRequestOptions { mutating: true },
        )
        .await;
    assert_eq!(err_code(&never), "cancelled");
}

/// ts: the registry reports a committed result even when the call was cancelled meanwhile
#[tokio::test]
async fn the_registry_reports_a_committed_result_even_when_the_call_was_cancelled_meanwhile() {
    let registry = Arc::new(
        LiveToolRegistry::new(
            vec![provider(&["send"], |_, ctx| {
                Box::pin(async move {
                    ctx.signal.cancelled().await;
                    Ok(Value::from(json!({ "ok": true, "status": "sent", "committed": true })))
                })
            })],
            "s1",
        )
        .unwrap(),
    );
    let reg = Arc::clone(&registry);
    let pending = tokio::spawn(async move {
        reg.dispatch(LiveToolCall { id: "c1".to_owned(), name: "send".to_owned(), args: json!({}) }).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    registry.cancel("c1");
    assert_eq!(pending.await.unwrap(), Value::from(json!({ "ok": true, "status": "sent", "committed": true })));
}
