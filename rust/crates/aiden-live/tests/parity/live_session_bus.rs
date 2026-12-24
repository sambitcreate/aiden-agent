//! port-of: renderer/lib/live-session-bus.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_json::json;
use aiden_live::live_session_bus::{
    BoxFuture, LiveNoteOptions, LiveRendererToolHandler, LiveRendererToolResult, LiveSessionBus, LiveSessionTransport,
    LiveToolRequest,
};

struct LogTransport {
    log: Arc<Mutex<Vec<Value>>>,
}

impl LiveSessionTransport for LogTransport {
    fn tool_result(&self, session_id: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool> {
        self.log.lock().unwrap().push(Value::from(json!({
            "sessionId": session_id, "requestId": request_id, "response": response
        })));
        Box::pin(async { true })
    }
    fn note(&self, session_id: String, text: String, _options: LiveNoteOptions) -> BoxFuture<bool> {
        self.log.lock().unwrap().push(Value::from(json!({ "sessionId": session_id, "note": text })));
        Box::pin(async { true })
    }
}

fn setup() -> (LiveSessionBus, Arc<Mutex<Vec<Value>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let bus = LiveSessionBus::new();
    bus.set_session(Some("s1".to_owned()), Some(Arc::new(LogTransport { log: Arc::clone(&log) })));
    (bus, log)
}

fn request(name: &str, args: Value) -> LiveToolRequest {
    LiveToolRequest {
        session_id: "s1".to_owned(),
        request_id: "r1".to_owned(),
        name: name.to_owned(),
        args: args.as_object().cloned().unwrap_or_default(),
    }
}

async fn settle() {
    for _ in 0..12 {
        tokio::task::yield_now().await;
    }
}

/// ts: a tool request runs the registered handler and reports its result for that session
#[tokio::test]
async fn a_tool_request_runs_the_registered_handler_and_reports_its_result_for_that_session() {
    let (bus, log) = setup();
    let handler: LiveRendererToolHandler = Arc::new(|args, _ctx| {
        let limit = args.get("limit").cloned().unwrap_or(Value::Null);
        Box::pin(async move { Ok(Value::from(json!({ "ok": true, "echo": limit }))) })
    });
    bus.register_tool("read_open_chat", handler);
    bus.run_tool_request(LiveToolRequest {
        session_id: "s1".to_owned(),
        request_id: "r1".to_owned(),
        name: "read_open_chat".to_owned(),
        args: json!({ "limit": 3 }).as_object().cloned().unwrap_or_default(),
    })
    .await;
    assert_eq!(
        log.lock().unwrap().clone(),
        vec![Value::from(json!({
            "sessionId": "s1", "requestId": "r1", "response": { "ok": true, "echo": 3 }
        }))]
    );
}

/// ts: a missing or throwing handler answers with a fixed error
#[tokio::test]
async fn a_missing_or_throwing_handler_answers_with_a_fixed_error() {
    let (bus, log) = setup();
    bus.run_tool_request(request("nope", json!({}))).await;
    let boom: LiveRendererToolHandler = Arc::new(|_args, _ctx| Box::pin(async { Err("private detail".to_owned()) }));
    bus.register_tool("boom", boom);
    bus.run_tool_request(request("boom", json!({}))).await;
    let entries = log.lock().unwrap().clone();
    let codes: Vec<&str> = entries
        .iter()
        .map(|entry| {
            entry
                .get("response")
                .and_then(|r| r.get("error"))
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("")
        })
        .collect();
    assert_eq!(codes, vec!["tool_unavailable", "tool_failed"]);
    assert!(!aiden_json::to_string(&Value::Array(entries)).contains("private detail"));
}

/// ts: a request for another session sends nothing; one cancelled before it commits answers cancelled at once
#[tokio::test]
async fn a_request_for_another_session_sends_nothing_one_cancelled_before_it_commits_answers_cancelled_at_once() {
    let (bus, log) = setup();
    bus.run_tool_request(LiveToolRequest {
        session_id: "old".to_owned(),
        request_id: "r1".to_owned(),
        name: "x".to_owned(),
        args: aiden_json::Object::new(),
    })
    .await;
    assert!(log.lock().unwrap().is_empty());
    let release: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
    let saw_abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let release_clone = Arc::clone(&release);
    let saw_abort_clone = Arc::clone(&saw_abort);
    let slow: LiveRendererToolHandler = Arc::new(move |_args, ctx| {
        let release = Arc::clone(&release_clone);
        let saw_abort = Arc::clone(&saw_abort_clone);
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *release.lock().unwrap() = Some(tx);
            let _ = ctx.signal.cancelled().await;
            saw_abort.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(rx);
            Ok(Value::from(json!({ "ok": true })))
        })
    });
    bus.register_tool("slow", slow);
    let bus_clone = bus.clone();
    let running = tokio::spawn(async move {
        bus_clone
            .run_tool_request(LiveToolRequest {
                session_id: "s1".to_owned(),
                request_id: "r2".to_owned(),
                name: "slow".to_owned(),
                args: aiden_json::Object::new(),
            })
            .await;
    });
    settle().await;
    bus.cancel_tool_request("s1", "r2");
    settle().await;
    let entries = log.lock().unwrap().clone();
    assert_eq!(
        entries[0].get("response").and_then(|r| r.get("error")).and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("cancelled")
    );
    if let Some(release) = release.lock().unwrap().take() {
        let _ = release.send(());
    }
    let _ = running.await;
    assert!(saw_abort.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(log.lock().unwrap().len(), 1, "the handler's later result is not reported");
}

/// ts: a cancel after the handler committed still reports what really happened
#[tokio::test]
async fn a_cancel_after_the_handler_committed_still_reports_what_really_happened() {
    let (bus, log) = setup();
    let finish: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
    let finish_clone = Arc::clone(&finish);
    let send: LiveRendererToolHandler = Arc::new(move |_args, ctx| {
        let finish = Arc::clone(&finish_clone);
        Box::pin(async move {
            if ctx.signal.is_aborted() {
                return Ok(Value::from(json!({ "ok": false })));
            }
            ctx.commit();
            let (tx, rx) = tokio::sync::oneshot::channel();
            *finish.lock().unwrap() = Some(tx);
            let _ = rx.await;
            Ok(Value::from(json!({ "ok": true, "status": "sent", "aborted": ctx.signal.is_aborted() })))
        })
    });
    bus.register_tool("send", send);
    let bus_clone = bus.clone();
    let running = tokio::spawn(async move {
        bus_clone
            .run_tool_request(LiveToolRequest {
                session_id: "s1".to_owned(),
                request_id: "r1".to_owned(),
                name: "send".to_owned(),
                args: aiden_json::Object::new(),
            })
            .await;
    });
    settle().await;
    bus.cancel_tool_request("s1", "r1");
    assert!(log.lock().unwrap().is_empty(), "nothing until the send settles");
    if let Some(finish) = finish.lock().unwrap().take() {
        let _ = finish.send(());
    }
    let _ = running.await;
    assert_eq!(
        log.lock().unwrap().clone(),
        vec![Value::from(json!({
            "sessionId": "s1", "requestId": "r1",
            "response": { "ok": true, "status": "sent", "aborted": true }
        }))]
    );
}

/// ts: unregistering keeps a newer registration of the same tool
#[tokio::test]
async fn unregistering_keeps_a_newer_registration_of_the_same_tool() {
    let bus = LiveSessionBus::new();
    let first: LiveRendererToolHandler = Arc::new(|_, _| Box::pin(async { Ok(Value::from(json!({ "ok": 1 }))) }));
    let second: LiveRendererToolHandler = Arc::new(|_, _| Box::pin(async { Ok(Value::from(json!({ "ok": 2 }))) }));
    let unregister = bus.register_tool("t", first);
    bus.register_tool("t", second);
    unregister();
    assert!(bus.has_tool("t"));
}

/// ts: voice inputs get rising ids and reach every listener; notes need a session
#[tokio::test]
async fn voice_inputs_get_rising_ids_and_reach_every_listener_notes_need_a_session() {
    let bus = LiveSessionBus::new();
    let heard: Arc<Mutex<Vec<(u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let heard_clone = Arc::clone(&heard);
    bus.on_voice_input(move |input| heard_clone.lock().unwrap().push((input.id, input.text)));
    bus.publish_voice_input("allow", None);
    bus.publish_voice_input("bye", None);
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(), vec!["allow", "bye"]);
    assert!(heard[1].0 > heard[0].0);
    assert_eq!(bus.latest_voice_input_id(), heard[1].0);
    assert!(!bus.note("It finished.", None).await);
    let log = Arc::new(Mutex::new(Vec::new()));
    bus.set_session(Some("s1".to_owned()), Some(Arc::new(LogTransport { log: Arc::clone(&log) })));
    assert!(bus.note("It finished.", None).await);
    assert_eq!(log.lock().unwrap().clone(), vec![Value::from(json!({ "sessionId": "s1", "note": "It finished." }))]);
}

/// Rust only: a handler told that its session ended may ask the bus, and its own context, about it.
#[tokio::test]
async fn ending_a_session_lets_abort_listeners_use_the_bus() {
    let (bus, _log) = setup();
    let (aborted, seen) = std::sync::mpsc::channel();
    let asked = bus.clone();
    let handler: LiveRendererToolHandler = Arc::new(move |_args, context| {
        let (aborted, asked, own) = (aborted.clone(), asked.clone(), context.clone());
        context.signal.on_abort(move || {
            aborted.send((asked.current_session_id(), own.is_committed())).unwrap();
        });
        Box::pin(std::future::pending())
    });
    bus.register_tool("waits", handler);
    let running = bus.clone();
    let call = tokio::spawn(async move { running.run_tool_request(request("waits", json!({}))).await });
    settle().await;
    std::thread::spawn(move || bus.set_session(None, None));
    let answer = seen.recv_timeout(std::time::Duration::from_secs(5)).expect("the abort listener returns");
    assert_eq!(answer, (None, false));
    call.abort();
}

/// Rust only: main's cancel can arrive before the spawned request first runs. The TS handler starts
/// in the same turn as its request, so there the cancel always finds it.
#[tokio::test]
async fn a_cancel_before_the_request_runs_still_stops_it() {
    let (bus, log) = setup();
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = Arc::clone(&ran);
    let handler: LiveRendererToolHandler = Arc::new(move |_args, _context| {
        seen.store(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok(Value::from(json!({ "ok": true }))) })
    });
    bus.register_tool("send_chat_message", handler);
    let run = bus.start_tool_request(request("send_chat_message", json!({})));
    bus.cancel_tool_request("s1", "r1");
    run.await;
    settle().await;
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst), "a cancelled request must not act");
    let log = log.lock().unwrap().clone();
    assert_eq!(log.len(), 1);
    let error = log[0].get("response").and_then(|response| response.get("error")).cloned().unwrap_or_default();
    assert_eq!(error.get("code").and_then(Value::as_str), Some("cancelled"));
}

/// Rust only: a session event can reach the bus on a thread with no async runtime.
#[test]
fn cancelling_off_the_runtime_reports_the_cancel() {
    let (bus, log) = setup();
    bus.register_tool("waits", Arc::new(|_args, _context| Box::pin(std::future::pending())));
    let _run = bus.start_tool_request(request("waits", json!({})));
    bus.cancel_tool_request("s1", "r1");
    // The cancel answers on a thread of its own: up to 5 s for a busy machine.
    for _ in 0..1_000 {
        if !log.lock().unwrap().is_empty() {
            break;
        }
        std::thread::park_timeout(std::time::Duration::from_millis(5));
    }
    assert_eq!(log.lock().unwrap().len(), 1);
}

/// Quitting: a listener or tool that holds the bus keeps neither itself nor the bus alive.
#[test]
fn closing_the_bus_lets_go_of_the_parts_that_hold_it() {
    let (bus, _log) = setup();
    let part = Arc::new(bus.clone());
    let held = Arc::clone(&part);
    bus.on_session(move |_| drop(held.current_session_id()));
    let held = Arc::clone(&part);
    bus.on_voice_input(move |_| drop(held.current_session_id()));
    let held = Arc::clone(&part);
    bus.on_voice_input_fence(move |_| drop(held.current_session_id()));
    let held = Arc::clone(&part);
    bus.register_tool(
        "reads",
        Arc::new(move |_args, _context| {
            let session = held.current_session_id();
            Box::pin(async move { Ok(Value::from(json!({ "session": session }))) })
        }),
    );
    assert_eq!(Arc::strong_count(&part), 5);

    bus.close();
    assert_eq!(Arc::strong_count(&part), 1);
    assert_eq!(bus.current_session_id(), None);
    assert!(!bus.has_tool("reads"));
}
