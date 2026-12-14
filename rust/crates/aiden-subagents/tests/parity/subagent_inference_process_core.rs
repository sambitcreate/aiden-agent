//! port-of: main/services/subagents/subagent-inference-process-core.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagents::inference_process::{
    BoxFuture, DynamicWireValue, InferenceAssistantMessage, InferenceEventStream, InferenceProcessStreamOwner,
    InferenceProcessTiming, InferenceStreamEvent, InferenceStreamHooks, KillableInferenceProcess, ListenerDispose,
    PrivateRuntimeFailureKind, SUBAGENT_INFERENCE_PROTOCOL_VERSION, StartupRetryPrivateFailureReport,
    SubagentInferenceOutboundBudget, WorkerSubprocessLockdownPolicy, ambient_provider_env,
    compact_assistant_message_event, expand_assistant_message_event, is_subagent_inference_parent_message,
    is_subagent_inference_worker_message, prepare_subagent_inference_context, prepare_subagent_inference_options,
    to_subagent_inference_wire_message, with_zero_activity_startup_retry,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn test_model() -> Value {
    json!({
        "id": "test",
        "name": "test",
        "api": "openai-completions",
        "provider": "test-provider",
        "baseUrl": "http://127.0.0.1:1",
        "reasoning": false,
        "input": ["text"],
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
        "contextWindow": 8192,
        "maxTokens": 1024
    })
}

fn test_request() -> Value {
    json!({
        "kind": "start",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "model": test_model(),
        "context": { "messages": [] },
        "options": {}
    })
}

fn assistant_error_value() -> Value {
    json!({
        "role": "assistant",
        "content": [],
        "api": "openai-completions",
        "provider": "test-provider",
        "model": "test",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "error",
        "errorMessage": "closed startup failure",
        "timestamp": 1
    })
}

fn done_assistant_message_value() -> Value {
    json!({
        "role": "assistant",
        "content": [],
        "api": "openai-completions",
        "provider": "test-provider",
        "model": "test",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "stop",
        "timestamp": 1
    })
}

fn startup_failure_stream() -> InferenceEventStream {
    let (tx, stream) = InferenceEventStream::channel();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        let err = InferenceAssistantMessage::error_for_model(&test_model(), "error", "closed startup failure")
            .with_private_failure(PrivateRuntimeFailureKind::InferenceStartup, None);
        tx.push(InferenceStreamEvent::Error { reason: "error".to_owned(), error: err });
    });
    stream
}

fn fast_timing() -> InferenceProcessTiming {
    InferenceProcessTiming {
        term_grace_ms: 2,
        kill_grace_ms: 2,
        stop_recovery_first_interval_ms: 1_000,
        stop_recovery_max_interval_ms: 10_000,
        stop_recovery_attempts: 10,
    }
}

#[derive(Default)]
struct FakeProcessConfig {
    launch_verified: bool,
    ready_token: String,
    stubborn: bool,
    indeterminate_has_exited: bool,
    throw_on_term: bool,
    throw_on_terminal_ack: bool,
    startup_diagnostic: Option<String>,
    async_proof: bool,
    exited_silently: bool,
    reject_non_json_post: bool,
    proof_failure: Option<String>,
    kill_hard_fails_while_proof_fails: bool,
}

struct FakeProcess {
    cfg: Mutex<FakeProcessConfig>,
    alive: AtomicBool,
    sent: Mutex<Vec<Value>>,
    terminations: AtomicUsize,
    hard_kills: AtomicUsize,
    msg_listeners: Mutex<Vec<(usize, Arc<dyn Fn(Value) + Send + Sync>)>>,
    exit_listeners: Mutex<Vec<(usize, Arc<dyn Fn(Option<i32>) + Send + Sync>)>>,
    err_listeners: Mutex<Vec<(usize, Arc<dyn Fn(String) + Send + Sync>)>>,
    next_listener_id: AtomicUsize,
    sent_notify: Notify,
}

impl FakeProcess {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cfg: Mutex::new(FakeProcessConfig {
                launch_verified: true,
                ready_token: "test-owner".to_owned(),
                ..FakeProcessConfig::default()
            }),
            alive: AtomicBool::new(true),
            sent: Mutex::new(Vec::new()),
            terminations: AtomicUsize::new(0),
            hard_kills: AtomicUsize::new(0),
            msg_listeners: Mutex::new(Vec::new()),
            exit_listeners: Mutex::new(Vec::new()),
            err_listeners: Mutex::new(Vec::new()),
            next_listener_id: AtomicUsize::new(1),
            sent_notify: Notify::new(),
        })
    }

    fn emit_message(&self, msg: Value) {
        let listeners: Vec<_> = self.msg_listeners.lock().unwrap().iter().map(|(_, f)| Arc::clone(f)).collect();
        for f in listeners {
            f(msg.clone());
        }
    }

    fn emit_exit(&self, code: Option<i32>) {
        self.alive.store(false, Ordering::Release);
        let listeners: Vec<_> = self.exit_listeners.lock().unwrap().iter().map(|(_, f)| Arc::clone(f)).collect();
        for f in listeners {
            f(code);
        }
    }

    fn sent_messages(&self) -> Vec<Value> {
        self.sent.lock().unwrap().clone()
    }

    fn listener_count(&self, kind: &str) -> usize {
        match kind {
            "message" => self.msg_listeners.lock().unwrap().len(),
            "exit" => self.exit_listeners.lock().unwrap().len(),
            "process-error" => self.err_listeners.lock().unwrap().len(),
            _ => 0,
        }
    }

    async fn wait_for_start(&self) {
        for _ in 0..50 {
            if !self.sent.lock().unwrap().is_empty() {
                return;
            }
            tokio::select! {
                () = self.sent_notify.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
    }
}

impl KillableInferenceProcess for FakeProcess {
    fn is_launch_verified(&self) -> bool {
        self.cfg.lock().unwrap().launch_verified
    }

    fn verify_ready_identity(&self, launch_token: &str) -> bool {
        self.cfg.lock().unwrap().ready_token == launch_token
    }

    fn post_message(&self, message: Value) -> Result<(), String> {
        let cfg = self.cfg.lock().unwrap();
        if cfg.throw_on_terminal_ack && message.get("kind").and_then(Value::as_str) == Some("terminal-ack") {
            return Err("IPC channel closed".to_owned());
        }
        if cfg.reject_non_json_post {
            let encoded = serde_json::to_string(&message).map_err(|e| e.to_string())?;
            let cloned: Value = serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
            self.sent.lock().unwrap().push(cloned);
        } else {
            self.sent.lock().unwrap().push(message);
        }
        self.sent_notify.notify_waiters();
        Ok(())
    }

    fn terminate(&self) -> Result<bool, String> {
        self.terminations.fetch_add(1, Ordering::AcqRel);
        if self.cfg.lock().unwrap().throw_on_term {
            return Err("TERM failed".to_owned());
        }
        Ok(true)
    }

    fn kill_hard(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let (is_async, stubborn, fail_while_proof, proof_err) = {
                let cfg = self.cfg.lock().unwrap();
                (cfg.async_proof, cfg.stubborn, cfg.kill_hard_fails_while_proof_fails, cfg.proof_failure.clone())
            };
            if is_async {
                tokio::task::yield_now().await;
            }
            self.hard_kills.fetch_add(1, Ordering::AcqRel);
            if fail_while_proof {
                if let Some(err) = proof_err {
                    return Err(err);
                }
                self.alive.store(false, Ordering::Release);
                return Ok(());
            }
            if !stubborn {
                self.alive.store(false, Ordering::Release);
                self.emit_exit(Some(137));
            }
            Ok(())
        })
    }

    fn has_exited(&self) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move {
            let (is_async, stubborn, indet, silent, proof_err) = {
                let cfg = self.cfg.lock().unwrap();
                (
                    cfg.async_proof,
                    cfg.stubborn,
                    cfg.indeterminate_has_exited,
                    cfg.exited_silently,
                    cfg.proof_failure.clone(),
                )
            };
            if is_async {
                tokio::task::yield_now().await;
            }
            if let Some(err) = proof_err {
                return Err(err);
            }
            if indet {
                return Err("process identity unavailable".to_owned());
            }
            if stubborn {
                return Ok(false);
            }
            Ok(silent || !self.alive.load(Ordering::Acquire))
        })
    }

    fn on_message(&self, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        let id = self.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.msg_listeners.lock().unwrap().push((id, listener));
        let ptr = self as *const Self as usize;
        // Safe: tests keep Arc<FakeProcess> alive across the owner's lifetime, or we use a Weak handle below.
        let _ = ptr;
        // Store disposer via separate Weak helper when called through Arc? Instead, clear via dedicated helper.
        Box::new(|| {})
    }

    fn on_exit(&self, listener: Arc<dyn Fn(Option<i32>) + Send + Sync>) -> ListenerDispose {
        let id = self.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.exit_listeners.lock().unwrap().push((id, listener));
        Box::new(|| {})
    }

    fn on_error(&self, listener: Arc<dyn Fn(String) + Send + Sync>) -> ListenerDispose {
        let id = self.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.err_listeners.lock().unwrap().push((id, listener));
        Box::new(|| {})
    }

    fn startup_diagnostic(&self) -> Option<String> {
        self.cfg.lock().unwrap().startup_diagnostic.clone()
    }
}

/// Arc-backed wrapper so `on_message`/`on_exit`/`on_error` disposers accurately decrement listener counts.
struct OwnedFakeProcess(Arc<FakeProcess>);

impl KillableInferenceProcess for OwnedFakeProcess {
    fn is_launch_verified(&self) -> bool {
        self.0.is_launch_verified()
    }
    fn verify_ready_identity(&self, launch_token: &str) -> bool {
        self.0.verify_ready_identity(launch_token)
    }
    fn post_message(&self, message: Value) -> Result<(), String> {
        self.0.post_message(message)
    }
    fn terminate(&self) -> Result<bool, String> {
        self.0.terminate()
    }
    fn kill_hard(&self) -> BoxFuture<'_, Result<(), String>> {
        self.0.kill_hard()
    }
    fn has_exited(&self) -> BoxFuture<'_, Result<bool, String>> {
        self.0.has_exited()
    }
    fn startup_diagnostic(&self) -> Option<String> {
        self.0.startup_diagnostic()
    }
    fn on_message(&self, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        let id = self.0.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.0.msg_listeners.lock().unwrap().push((id, listener));
        let inner = Arc::clone(&self.0);
        Box::new(move || {
            inner.msg_listeners.lock().unwrap().retain(|(entry_id, _)| *entry_id != id);
        })
    }
    fn on_exit(&self, listener: Arc<dyn Fn(Option<i32>) + Send + Sync>) -> ListenerDispose {
        let id = self.0.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.0.exit_listeners.lock().unwrap().push((id, listener));
        let inner = Arc::clone(&self.0);
        Box::new(move || {
            inner.exit_listeners.lock().unwrap().retain(|(entry_id, _)| *entry_id != id);
        })
    }
    fn on_error(&self, listener: Arc<dyn Fn(String) + Send + Sync>) -> ListenerDispose {
        let id = self.0.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.0.err_listeners.lock().unwrap().push((id, listener));
        let inner = Arc::clone(&self.0);
        Box::new(move || {
            inner.err_listeners.lock().unwrap().retain(|(entry_id, _)| *entry_id != id);
        })
    }
}

fn make_owner(
    child: Arc<FakeProcess>,
    on_cleanup_failure: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> InferenceProcessStreamOwner {
    InferenceProcessStreamOwner::new(
        Arc::new(move |_req, _cancel| {
            let c = Arc::clone(&child);
            Box::pin(async move { Ok(Arc::new(OwnedFakeProcess(c)) as Arc<dyn KillableInferenceProcess>) })
        }),
        fast_timing(),
        on_cleanup_failure,
    )
}

fn default_hooks() -> InferenceStreamHooks {
    InferenceStreamHooks { model: test_model(), on_payload: None, on_response: None, on_terminal: None }
}

/// ts: worker protocol rejects unknown fields and malformed sequences
#[test]
fn worker_protocol_rejects_unknown_fields_and_malformed_sequences() {
    let req = test_request();
    assert!(is_subagent_inference_parent_message(&req));
    let mut with_extra = req.clone();
    with_extra.as_object_mut().unwrap().insert("extra".to_owned(), json!(true));
    assert!(!is_subagent_inference_parent_message(&with_extra));
    assert!(is_subagent_inference_parent_message(&json!({
        "kind": "ready-ack",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1"
    })));
    assert!(is_subagent_inference_worker_message(&json!({
        "kind": "ready",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r",
        "launchToken": "test-owner"
    })));
    assert!(!is_subagent_inference_worker_message(&json!({
        "kind": "ready",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r"
    })));
    let valid = json!({
        "kind": "failure",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r",
        "message": "failed"
    });
    assert!(is_subagent_inference_worker_message(&valid));
    let mut with_cat = valid.clone();
    with_cat.as_object_mut().unwrap().insert("providerFailureCategory".to_owned(), json!("network"));
    assert!(!is_subagent_inference_worker_message(&with_cat));
    let mut with_secret = valid.clone();
    with_secret.as_object_mut().unwrap().insert("secret".to_owned(), json!("leak"));
    assert!(!is_subagent_inference_worker_message(&with_secret));
    assert!(is_subagent_inference_worker_message(&json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r",
        "sequence": 0,
        "event": { "type": "error", "reason": "error", "error": assistant_error_value() },
        "providerFailureCategory": "rate_limit"
    })));
    assert!(!is_subagent_inference_worker_message(&json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r",
        "sequence": 0,
        "event": { "type": "error", "reason": "error", "error": assistant_error_value() },
        "providerFailureCategory": "raw-provider-message"
    })));
    assert!(!is_subagent_inference_worker_message(&json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "r",
        "sequence": -1,
        "event": {}
    })));
}

/// ts: inference wire projection keeps Pi agent callbacks in main
#[test]
fn inference_wire_projection_keeps_pi_agent_callbacks_in_main() {
    let context = prepare_subagent_inference_context(&json!({
        "messages": [],
        "tools": [
            {
                "name": "read_file",
                "description": "Read a file",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } } },
                "label": "Read file",
                "execute": "<main-callback>"
            }
        ]
    }));
    let options = prepare_subagent_inference_options(&json!({
        "sessionId": "child-session",
        "reasoning": "medium",
        "signal": { "aborted": false },
        "getApiKey": "<must-stay-in-main>",
        "convertToLlm": "<must-stay-in-main>"
    }));
    let mut req = test_request();
    req.as_object_mut().unwrap().insert("context".to_owned(), context);
    req.as_object_mut().unwrap().insert("options".to_owned(), options);
    let wire = to_subagent_inference_wire_message(&req).expect("valid wire message");

    assert_eq!(
        wire["context"]["tools"],
        json!([{
            "name": "read_file",
            "description": "Read a file",
            "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
        }])
    );
    assert_eq!(wire["options"], json!({ "sessionId": "child-session", "reasoning": "medium" }));
    assert!(serde_json::to_string(&wire).is_ok());
}

/// ts: inference option projection preserves every documented provider option
#[test]
fn inference_option_projection_preserves_every_documented_provider_option() {
    let metadata = json!({ "user_id": "child" });
    let thinking_budgets = json!({ "low": 1024, "medium": 2048 });
    let projected = prepare_subagent_inference_options(&json!({
        "temperature": 0.25,
        "maxTokens": 4096,
        "apiKey": "secret",
        "transport": "sse",
        "cacheRetention": "long",
        "sessionId": "child-session",
        "headers": { "x-test": "present", "x-remove": null },
        "timeoutMs": 30000,
        "websocketConnectTimeoutMs": 5000,
        "maxRetries": 2,
        "maxRetryDelayMs": 10000,
        "metadata": metadata,
        "env": { "PI_CACHE_RETENTION": "long" },
        "reasoning": "medium",
        "thinkingBudgets": thinking_budgets,
        "signal": { "aborted": false },
        "onPayload": "<fn>",
        "onResponse": "<fn>",
        "transformHeaders": "<fn>",
        "getApiKey": "<fn>",
        "convertToLlm": "<fn>"
    }));
    assert_eq!(
        projected,
        json!({
            "temperature": 0.25,
            "maxTokens": 4096,
            "apiKey": "secret",
            "transport": "sse",
            "cacheRetention": "long",
            "sessionId": "child-session",
            "headers": { "x-test": "present", "x-remove": null },
            "timeoutMs": 30000,
            "websocketConnectTimeoutMs": 5000,
            "maxRetries": 2,
            "maxRetryDelayMs": 10000,
            "metadata": metadata,
            "env": { "PI_CACHE_RETENTION": "long" },
            "reasoning": "medium",
            "thinkingBudgets": thinking_budgets
        })
    );
}

/// ts: inference wire contract rejects circular provider metadata
#[test]
fn inference_wire_contract_rejects_circular_provider_metadata() {
    let node = Arc::new(Mutex::new(DynamicWireValue::Object(Vec::new())));
    {
        let mut guard = node.lock().unwrap();
        *guard = DynamicWireValue::Object(vec![("self".to_owned(), Arc::clone(&node))]);
    }
    let mut ancestors = std::collections::HashSet::new();
    ancestors.insert(Arc::as_ptr(&node) as usize);
    let root = node.lock().unwrap().clone();
    let err = root.to_json_checked(&mut ancestors).unwrap_err();
    *node.lock().unwrap() = DynamicWireValue::Json(Value::Null);
    assert!(err.contains("could not be serialized"), "unexpected err: {err}");

    // Also ensure overly deep/unbounded metadata nesting is rejected at the wire contract boundary
    let mut deep = json!({});
    for _ in 0..70 {
        deep = json!({ "self": deep });
    }
    let mut req = test_request();
    req.as_object_mut().unwrap().insert("options".to_owned(), json!({ "metadata": deep }));
    let err2 = to_subagent_inference_wire_message(&req).unwrap_err();
    assert!(err2.contains("could not be serialized"), "unexpected err: {err2}");
}

/// ts: process owner normalizes callback-bearing Pi input before IPC
#[tokio::test]
async fn process_owner_normalizes_callback_bearing_pi_input_before_ipc() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().reject_non_json_post = true;
    let owner = make_owner(Arc::clone(&child), None);
    let callback_request = json!({
        "kind": "start",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "model": test_model(),
        "context": {
            "messages": [],
            "tools": [
                {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": { "type": "object", "properties": {} },
                    "execute": "<main-callback>"
                }
            ]
        },
        "options": {
            "sessionId": "child-session",
            "signal": { "aborted": false },
            "getApiKey": "<must-stay-in-main>"
        }
    });
    let stream = owner.stream(callback_request, default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;

    let sent = child.sent_messages();
    let start = sent.iter().find(|m| m.get("kind").and_then(Value::as_str) == Some("start"));
    let start = start.expect("start message sent");
    assert!(start["context"]["tools"][0].get("execute").is_none());
    assert!(start["options"].get("getApiKey").is_none());
    assert!(start["options"].get("signal").is_none());

    child.emit_message(json!({
        "kind": "failure",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "message": "The isolated provider request failed."
    }));
    let events = events_task.await.unwrap();
    assert_eq!(events.last().map(InferenceStreamEvent::event_type), Some("error"));
}

/// ts: worker catch failures remain private host failures without provider classification
#[tokio::test]
async fn worker_catch_failures_remain_private_host_failures_without_provider_classification() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let observed_cat: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_cat_cb = Arc::clone(&observed_cat);
    let hooks = InferenceStreamHooks {
        model: test_model(),
        on_payload: None,
        on_response: None,
        on_terminal: Some(Arc::new(move |_msg, meta| {
            *observed_cat_cb.lock().unwrap() = meta.provider_failure_category.clone();
        })),
    };
    let stream = owner.stream(test_request(), hooks, None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;

    child.emit_message(json!({
        "kind": "failure",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "message": "The isolated provider request failed."
    }));

    let events = events_task.await.unwrap();
    let terminal = events.last().expect("terminal event");
    match terminal {
        InferenceStreamEvent::Error { error, .. } => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
            assert_eq!(error.private_diagnostic.as_ref().map(|d| d.code.as_str()), Some("worker_fatal"));
        }
        other => panic!("expected error, got {other:?}"),
    }
    assert_eq!(*observed_cat.lock().unwrap(), None);
}

/// ts: worker subprocess lockdown updates later ESM named imports
#[test]
fn worker_subprocess_lockdown_updates_later_esm_named_imports() {
    let policy = WorkerSubprocessLockdownPolicy::default();
    for entry in ["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"] {
        assert!(policy.check_spawn_allowed(entry).is_err(), "expected worker lockdown to block {entry}");
    }
}

/// ts: text deltas cross IPC without repeated partial snapshots
#[test]
fn text_deltas_cross_ipc_without_repeated_partial_snapshots() {
    let partial = json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": "hello" }],
        "api": "openai-completions",
        "provider": "test-provider",
        "model": "test",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "stop",
        "timestamp": 1
    });
    let compact = compact_assistant_message_event(&json!({
        "type": "text_delta",
        "contentIndex": 0,
        "delta": " world",
        "partial": partial
    }));
    assert!(compact.get("partial").is_none());
    let (expanded_ev, expanded_partial) =
        expand_assistant_message_event(&compact, Some(partial)).expect("expand text_delta");
    assert_eq!(expanded_ev["type"], "text_delta");
    let partial_out = expanded_partial.expect("partial");
    assert_eq!(partial_out["content"][0]["type"], "text");
    assert_eq!(partial_out["content"][0]["text"], "hello world");
}

/// ts: tool-call deltas omit growing partial snapshots and reconstruct at the terminal block
#[test]
fn tool_call_deltas_omit_growing_partial_snapshots_and_reconstruct_at_the_terminal_block() {
    let partial = json!({
        "role": "assistant",
        "content": [{ "type": "toolCall", "id": "call", "name": "write_file", "arguments": {} }],
        "api": "openai-completions",
        "provider": "test-provider",
        "model": "test",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "toolUse",
        "timestamp": 1
    });
    let compact_delta = compact_assistant_message_event(&json!({
        "type": "toolcall_delta",
        "contentIndex": 0,
        "delta": "{\"path\":\"large.txt\"}",
        "partial": partial
    }));
    assert!(compact_delta.get("partial").is_none());
    let final_tool_call = json!({
        "type": "toolCall",
        "id": "call",
        "name": "write_file",
        "arguments": { "path": "large.txt" }
    });
    let compact_end = compact_assistant_message_event(&json!({
        "type": "toolcall_end",
        "contentIndex": 0,
        "toolCall": final_tool_call,
        "partial": partial
    }));
    assert!(compact_end.get("partial").is_none());
    let (_ev, expanded_partial) =
        expand_assistant_message_event(&compact_end, Some(partial)).expect("expand toolcall_end");
    assert_eq!(expanded_partial.unwrap()["content"][0], final_tool_call);
}

/// ts: worker-side IPC accounting rejects a frame or aggregate before postMessage
#[test]
fn worker_side_ipc_accounting_rejects_a_frame_or_aggregate_before_post_message() {
    let frame_budget = SubagentInferenceOutboundBudget::new(32).unwrap();
    let err = frame_budget.consume_value(&json!({ "payload": "x".repeat(64) })).unwrap_err();
    assert!(err.contains("IPC budget"), "unexpected err: {err}");

    let aggregate_budget = SubagentInferenceOutboundBudget::new(64).unwrap();
    aggregate_budget.consume_value(&json!({ "payload": "first" })).unwrap();
    let err2 = aggregate_budget.consume_value(&json!({ "payload": "x".repeat(64) })).unwrap_err();
    assert!(err2.contains("IPC budget"), "unexpected err: {err2}");
}

/// ts: isolated built-in provider environments preserve only reviewed parity variables
#[test]
fn isolated_built_in_provider_environments_preserve_only_reviewed_parity_variables() {
    let source = BTreeMap::from([
        ("AZURE_OPENAI_BASE_URL".to_owned(), "https://resource.openai.azure.com".to_owned()),
        ("AZURE_OPENAI_RESOURCE_NAME".to_owned(), "resource".to_owned()),
        ("AZURE_OPENAI_API_VERSION".to_owned(), "2025-01-01".to_owned()),
        ("AWS_BEARER_TOKEN_BEDROCK".to_owned(), "bearer".to_owned()),
        ("AWS_BEDROCK_FORCE_HTTP1".to_owned(), "1".to_owned()),
        ("AWS_CONTAINER_CREDENTIALS_FULL_URI".to_owned(), "http://169.254.170.2/credentials".to_owned()),
        ("AWS_CONTAINER_AUTHORIZATION_TOKEN".to_owned(), "ecs-token".to_owned()),
        ("AWS_PROFILE".to_owned(), "must-not-enable-process-credentials".to_owned()),
        ("CLOUDFLARE_ACCOUNT_ID".to_owned(), "account".to_owned()),
        ("CLOUDFLARE_GATEWAY_ID".to_owned(), "gateway".to_owned()),
        ("PI_CACHE_RETENTION".to_owned(), "long".to_owned()),
        ("HTTPS_PROXY".to_owned(), "https://proxy.example".to_owned()),
        ("PRIVATE_UNRELATED_SECRET".to_owned(), "must-not-cross".to_owned()),
    ]);
    assert_eq!(
        ambient_provider_env("azure", &source),
        BTreeMap::from([
            ("AZURE_OPENAI_BASE_URL".to_owned(), source["AZURE_OPENAI_BASE_URL"].clone()),
            ("AZURE_OPENAI_RESOURCE_NAME".to_owned(), source["AZURE_OPENAI_RESOURCE_NAME"].clone()),
            ("AZURE_OPENAI_API_VERSION".to_owned(), source["AZURE_OPENAI_API_VERSION"].clone()),
            ("PI_CACHE_RETENTION".to_owned(), source["PI_CACHE_RETENTION"].clone()),
        ])
    );
    assert_eq!(
        ambient_provider_env("amazon-bedrock", &source),
        BTreeMap::from([
            ("AWS_BEARER_TOKEN_BEDROCK".to_owned(), source["AWS_BEARER_TOKEN_BEDROCK"].clone()),
            ("AWS_BEDROCK_FORCE_HTTP1".to_owned(), source["AWS_BEDROCK_FORCE_HTTP1"].clone()),
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI".to_owned(), source["AWS_CONTAINER_CREDENTIALS_FULL_URI"].clone(),),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN".to_owned(), source["AWS_CONTAINER_AUTHORIZATION_TOKEN"].clone(),),
            ("AWS_PROFILE".to_owned(), source["AWS_PROFILE"].clone()),
            ("PI_CACHE_RETENTION".to_owned(), source["PI_CACHE_RETENTION"].clone()),
            ("HTTPS_PROXY".to_owned(), source["HTTPS_PROXY"].clone()),
        ])
    );
    assert_eq!(
        ambient_provider_env("anthropic", &source),
        BTreeMap::from([("PI_CACHE_RETENTION".to_owned(), source["PI_CACHE_RETENTION"].clone())])
    );
    assert_eq!(
        ambient_provider_env("openai-codex", &source),
        BTreeMap::from([("PI_CACHE_RETENTION".to_owned(), source["PI_CACHE_RETENTION"].clone())])
    );
    assert_eq!(
        ambient_provider_env("cloudflare-ai-gateway", &source),
        BTreeMap::from([
            ("CLOUDFLARE_ACCOUNT_ID".to_owned(), source["CLOUDFLARE_ACCOUNT_ID"].clone()),
            ("CLOUDFLARE_GATEWAY_ID".to_owned(), source["CLOUDFLARE_GATEWAY_ID"].clone()),
            ("PI_CACHE_RETENTION".to_owned(), source["PI_CACHE_RETENTION"].clone()),
        ])
    );
}

/// ts: asynchronous identity proofs are awaited before escalation is considered settled
#[tokio::test]
async fn asynchronous_identity_proofs_are_awaited_before_escalation_is_considered_settled() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().async_proof = true;
    let owner = make_owner(Arc::clone(&child), None);
    let cancel = CancellationToken::new();
    let stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    assert_eq!(child.sent_messages().len(), 1, "a live process is not mistaken for an exited one");
    cancel.cancel();
    let seen = events_task.await.unwrap();
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert_eq!(seen.last().map(InferenceStreamEvent::event_type), Some("error"));
    assert!(owner.shutdown().await);
}

/// ts: an asynchronously indeterminate exit proof still fails closed
#[tokio::test]
async fn an_asynchronously_indeterminate_exit_proof_still_fails_closed() {
    let child = FakeProcess::new();
    {
        let mut cfg = child.cfg.lock().unwrap();
        cfg.async_proof = true;
        cfg.stubborn = true;
    }
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let cf_cb = Arc::clone(&cleanup_failures);
    let owner = make_owner(
        Arc::clone(&child),
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
        })),
    );
    let cancel = CancellationToken::new();
    let _stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    child.wait_for_start().await;
    child.cfg.lock().unwrap().proof_failure = Some("process identity unavailable".to_owned());
    cancel.cancel();
    assert!(!owner.shutdown().await);
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 1);
}

/// ts: a stop that could not be proven settles the run once the identity read recovers
#[tokio::test]
async fn a_stop_that_could_not_be_proven_settles_the_run_once_the_identity_read_recovers() {
    let child = FakeProcess::new();
    {
        let mut cfg = child.cfg.lock().unwrap();
        cfg.async_proof = true;
        cfg.kill_hard_fails_while_proof_fails = true;
    }
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let cf_cb = Arc::clone(&cleanup_failures);
    let child_for_cb = Arc::clone(&child);
    let child_for_launch = Arc::clone(&child);
    let owner = InferenceProcessStreamOwner::new(
        Arc::new(move |_req, _cancel| {
            let c = Arc::clone(&child_for_launch);
            Box::pin(async move { Ok(Arc::new(OwnedFakeProcess(c)) as Arc<dyn KillableInferenceProcess>) })
        }),
        InferenceProcessTiming {
            stop_recovery_first_interval_ms: 20,
            stop_recovery_max_interval_ms: 50,
            ..fast_timing()
        },
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
            // Transient ps overload clears after the first failed proof.
            child_for_cb.cfg.lock().unwrap().proof_failure = None;
        })),
    );
    let cancel = CancellationToken::new();
    let stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    child.wait_for_start().await;
    child.cfg.lock().unwrap().proof_failure = Some("process identity unavailable".to_owned());
    cancel.cancel();

    let result =
        tokio::time::timeout(Duration::from_secs(5), stream.result()).await.expect("stream settles after recovery");
    assert_eq!(result.stop_reason, "aborted", "the parent agent is no longer left waiting");
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 1);
    assert!(child.hard_kills.load(Ordering::Acquire) >= 2, "the hard kill is retried once identity can be verified");
    assert!(!owner.shutdown().await, "the earlier unproven stop still fails closed");
}

/// ts: a worker that exited before its exit listener attached is found by the asynchronous proof
#[tokio::test]
async fn a_worker_that_exited_before_its_exit_listener_attached_is_found_by_the_asynchronous_proof() {
    let child = FakeProcess::new();
    {
        let mut cfg = child.cfg.lock().unwrap();
        cfg.async_proof = true;
        cfg.exited_silently = true;
    }
    let owner = make_owner(Arc::clone(&child), None);
    let seen = owner.stream(test_request(), default_hooks(), None).collect_all().await;
    assert_eq!(seen.last().map(InferenceStreamEvent::event_type), Some("error"));
    assert!(owner.shutdown().await);
}

/// ts: abort escalates from cooperative cancel to TERM and verified hard kill
#[tokio::test]
async fn abort_escalates_from_cooperative_cancel_to_term_and_verified_hard_kill() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let cancel = CancellationToken::new();
    let stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    cancel.cancel();
    let seen = events_task.await.unwrap();
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert!(child.sent_messages().iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("cancel")));
    assert_eq!(seen.last().map(InferenceStreamEvent::event_type), Some("error"));
    assert!(owner.shutdown().await);
}

/// ts: a throwing TERM still escalates to verified hard kill and delivers cancellation
#[tokio::test]
async fn a_throwing_term_still_escalates_to_verified_hard_kill_and_delivers_cancellation() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().throw_on_term = true;
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let cf_cb = Arc::clone(&cleanup_failures);
    let owner = make_owner(
        Arc::clone(&child),
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
        })),
    );
    let stream = owner.stream(test_request(), default_hooks(), None);
    child.wait_for_start().await;

    assert!(owner.shutdown().await);
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 0);
    assert_eq!(stream.result().await.stop_reason, "aborted");
    for event in ["message", "exit", "process-error"] {
        assert_eq!(child.listener_count(event), 0, "expected 0 listeners for {event}");
    }
}

/// ts: out-of-sequence frames and cancellation share one owned shutdown
#[tokio::test]
async fn out_of_sequence_frames_and_cancellation_share_one_owned_shutdown() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 1,
        "event": { "type": "error", "reason": "error", "error": assistant_error_value() }
    }));

    assert!(owner.shutdown().await);
    assert_eq!(stream.result().await.stop_reason, "aborted");
    let cancel_count =
        child.sent_messages().iter().filter(|m| m.get("kind").and_then(Value::as_str) == Some("cancel")).count();
    assert_eq!(cancel_count, 1);
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
}

/// ts: out-of-sequence cleanup failure stays owned even when its observer throws
#[tokio::test]
async fn out_of_sequence_cleanup_failure_stays_owned_even_when_its_observer_throws() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().stubborn = true;
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(Notify::new());
    let cf_cb = Arc::clone(&cleanup_failures);
    let obs_cb = Arc::clone(&observed);
    let owner = make_owner(
        Arc::clone(&child),
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
            obs_cb.notify_waiters();
            panic!("Diagnostic observer failed");
        })),
    );
    let stream = owner.stream(test_request(), default_hooks(), None);
    let result_delivered = Arc::new(AtomicBool::new(false));
    let rd_task = Arc::clone(&result_delivered);
    let result_handle = tokio::spawn(async move {
        let res = stream.result().await;
        rd_task.store(true, Ordering::Release);
        res
    });
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 1,
        "event": { "type": "error", "reason": "error", "error": assistant_error_value() }
    }));

    tokio::time::timeout(Duration::from_secs(2), async {
        while cleanup_failures.load(Ordering::Acquire) == 0 {
            let n = observed.notified();
            if cleanup_failures.load(Ordering::Acquire) > 0 {
                break;
            }
            n.await;
        }
    })
    .await
    .expect("cleanup failure observed");

    assert!(!owner.shutdown().await);
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 1);
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert!(!result_delivered.load(Ordering::Acquire), "unverified process exit must not publish a terminal result");
    assert_eq!(child.listener_count("exit"), 1, "the unresolved child remains owned");

    child.emit_exit(Some(137));
    let res = tokio::time::timeout(Duration::from_secs(2), result_handle)
        .await
        .expect("result settles on late exit")
        .unwrap();
    assert_eq!(res.stop_reason, "aborted");
    assert!(!owner.shutdown().await, "late exit must not erase the cleanup failure");
    assert_eq!(child.listener_count("exit"), 0);
}

/// ts: an unverified launch never receives provider request data
#[tokio::test]
async fn an_unverified_launch_never_receives_provider_request_data() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().launch_verified = false;
    let owner = make_owner(Arc::clone(&child), None);
    let events = owner.stream(test_request(), default_hooks(), None).collect_all().await;
    assert!(!child.sent_messages().iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("start")));
    assert_eq!(events.last().map(InferenceStreamEvent::event_type), Some("error"));
    assert!(owner.shutdown().await);
}

/// ts: only a nonzero zero-activity worker exit carries private startup provenance
#[tokio::test]
async fn only_a_nonzero_zero_activity_worker_exit_carries_private_startup_provenance() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().startup_diagnostic =
        Some("AIDEN_SUBAGENT_BOOTSTRAP_FAILURE Error: missing runtime".to_owned());
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_exit(Some(9));
    let events = events_task.await.unwrap();
    let terminal = events.last().expect("terminal");
    assert!(!serde_json::to_string(terminal).unwrap().contains("inference-startup"));
    match terminal {
        InferenceStreamEvent::Error { error, .. } => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::InferenceStartup));
            let diag = error.private_diagnostic.as_ref().expect("diagnostic");
            assert_eq!(diag.stage, "bootstrap");
            assert_eq!(diag.code, "pre_ready_exit");
            assert_eq!(diag.exit_code, Some(9));
            assert_eq!(diag.detail.as_deref(), Some("AIDEN_SUBAGENT_BOOTSTRAP_FAILURE Error: missing runtime"));
            assert!(diag.duration_ms.is_some());
        }
        other => panic!("expected error, got {other:?}"),
    }
}

/// ts: a clean zero-activity worker exit is never retryable startup evidence
#[tokio::test]
async fn a_clean_zero_activity_worker_exit_is_never_retryable_startup_evidence() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_exit(Some(0));
    let events = events_task.await.unwrap();
    match events.last() {
        Some(InferenceStreamEvent::Error { error, .. }) => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
        }
        other => panic!("expected error, got {other:?}"),
    }
}

/// ts: worker readiness closes startup retry before any provider event
#[tokio::test]
async fn worker_readiness_closes_startup_retry_before_any_provider_event() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "ready",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "launchToken": "test-owner"
    }));
    assert!(child.sent_messages().iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("ready-ack")));
    child.emit_exit(Some(9));
    let events = events_task.await.unwrap();
    match events.last() {
        Some(InferenceStreamEvent::Error { error, .. }) => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
        }
        other => panic!("expected error, got {other:?}"),
    }
}

/// ts: worker readiness rejects a mismatched launch identity before provider activity
#[tokio::test]
async fn worker_readiness_rejects_a_mismatched_launch_identity_before_provider_activity() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "ready",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "launchToken": "wrong-owner"
    }));
    let events = events_task.await.unwrap();
    match events.last() {
        Some(InferenceStreamEvent::Error { error, .. }) => {
            assert_eq!(error.private_diagnostic.as_ref().map(|d| d.code.as_str()), Some("invalid_message"));
        }
        other => panic!("expected error, got {other:?}"),
    }
    assert!(!child.sent_messages().iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("ready-ack")));
}

/// ts: protocol and main-owned hook faults carry closed host provenance
#[tokio::test]
async fn protocol_and_main_owned_hook_faults_carry_closed_host_provenance() {
    let protocol_child = FakeProcess::new();
    let protocol_owner = make_owner(Arc::clone(&protocol_child), None);
    let p_stream = protocol_owner.stream(test_request(), default_hooks(), None);
    let p_task = tokio::spawn(p_stream.collect_all());
    protocol_child.wait_for_start().await;
    protocol_child.emit_message(json!({ "kind": "unexpected" }));
    let p_events = p_task.await.unwrap();
    match p_events.last() {
        Some(InferenceStreamEvent::Error { error, .. }) => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
        }
        other => panic!("expected error, got {other:?}"),
    }

    let hook_child = FakeProcess::new();
    let hook_owner = make_owner(Arc::clone(&hook_child), None);
    let hooks = InferenceStreamHooks {
        model: test_model(),
        on_payload: Some(Arc::new(|_payload, _model| Box::pin(async { Err("private hook detail".to_owned()) }))),
        on_response: None,
        on_terminal: None,
    };
    let h_stream = hook_owner.stream(test_request(), hooks, None);
    let h_task = tokio::spawn(h_stream.collect_all());
    hook_child.wait_for_start().await;
    hook_child.emit_message(json!({
        "kind": "hook",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "callId": 0,
        "hook": "payload",
        "payload": {}
    }));
    let h_events = h_task.await.unwrap();
    let terminal = h_events.last().expect("terminal");
    assert!(!serde_json::to_string(terminal).unwrap().contains("private hook detail"));
    match terminal {
        InferenceStreamEvent::Error { error, .. } => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Policy));
        }
        other => panic!("expected error, got {other:?}"),
    }
}

/// ts: startup retry is bounded to four zero-activity launches and emits only the final error
#[tokio::test]
async fn startup_retry_is_bounded_to_four_zero_activity_launches_and_emits_only_the_final_error() {
    let launches = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<StartupRetryPrivateFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let launches_cb = Arc::clone(&launches);
    let reports_cb = Arc::clone(&reports);
    let stream = with_zero_activity_startup_retry(
        test_model(),
        move || {
            launches_cb.fetch_add(1, Ordering::AcqRel);
            Ok(startup_failure_stream())
        },
        None,
        true,
        vec![0, 0, 0],
        Some(move |report| reports_cb.lock().unwrap().push(report)),
    );
    let events = stream.collect_all().await;
    assert_eq!(launches.load(Ordering::Acquire), 4);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type(), "error");
    let captured = reports.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].failure, PrivateRuntimeFailureKind::InferenceStartup);
    assert_eq!(captured[0].attempts, 4);
    assert!(captured[0].diagnostics.is_empty());
}

/// ts: startup retry never repeats after model activity
#[tokio::test]
async fn startup_retry_never_repeats_after_model_activity() {
    let launches = Arc::new(AtomicUsize::new(0));
    let launches_cb = Arc::clone(&launches);
    let stream = with_zero_activity_startup_retry::<_, fn(StartupRetryPrivateFailureReport)>(
        test_model(),
        move || {
            launches_cb.fetch_add(1, Ordering::AcqRel);
            let (tx, s) = InferenceEventStream::channel();
            tokio::spawn(async move {
                tokio::task::yield_now().await;
                tx.push(InferenceStreamEvent::Start { partial: assistant_error_value() });
                let err = InferenceAssistantMessage::error_for_model(&test_model(), "error", "closed startup failure")
                    .with_private_failure(PrivateRuntimeFailureKind::InferenceStartup, None);
                tx.push(InferenceStreamEvent::Error { reason: "error".to_owned(), error: err });
            });
            Ok(s)
        },
        None,
        true,
        vec![0, 0, 0],
        None,
    );
    let events = stream.collect_all().await;
    assert_eq!(launches.load(Ordering::Acquire), 1);
    let types: Vec<&str> = events.iter().map(InferenceStreamEvent::event_type).collect();
    assert_eq!(types, vec!["start", "error"]);
}

/// ts: cancellation owns startup retry backoff
#[tokio::test]
async fn cancellation_owns_startup_retry_backoff() {
    let cancel = CancellationToken::new();
    let launches = Arc::new(AtomicUsize::new(0));
    let launches_cb = Arc::clone(&launches);
    let stream = with_zero_activity_startup_retry::<_, fn(StartupRetryPrivateFailureReport)>(
        test_model(),
        move || {
            launches_cb.fetch_add(1, Ordering::AcqRel);
            Ok(startup_failure_stream())
        },
        Some(cancel.clone()),
        true,
        vec![100],
        None,
    );
    let events_task = tokio::spawn(stream.collect_all());
    tokio::time::sleep(Duration::from_millis(10)).await;
    cancel.cancel();
    let events = events_task.await.unwrap();
    assert_eq!(launches.load(Ordering::Acquire), 1);
    match events.last() {
        Some(InferenceStreamEvent::Error { reason, .. }) => assert_eq!(reason, "aborted"),
        other => panic!("expected aborted error, got {other:?}"),
    }
}

/// ts: startup wrapper exceptions retain closed host diagnostics
#[tokio::test]
async fn startup_wrapper_exceptions_retain_closed_host_diagnostics() {
    let reports: Arc<Mutex<Vec<StartupRetryPrivateFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_cb = Arc::clone(&reports);
    let stream = with_zero_activity_startup_retry(
        test_model(),
        || Err("private wrapper detail".to_owned()),
        None,
        true,
        vec![0, 0, 0],
        Some(move |report| reports_cb.lock().unwrap().push(report)),
    );
    let events = stream.collect_all().await;
    assert!(!serde_json::to_string(&events).unwrap().contains("private wrapper detail"));
    match events.last() {
        Some(InferenceStreamEvent::Error { error, .. }) => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
        }
        other => panic!("expected error, got {other:?}"),
    }
    let captured = reports.lock().unwrap();
    assert_eq!(captured[0].attempts, 1);
    assert_eq!(captured[0].diagnostics[0].code, "unknown");
    assert_eq!(captured[0].diagnostics[0].detail.as_deref(), Some("private wrapper detail"));
}

/// ts: a provider terminal frame racing cancellation cannot become success
#[tokio::test]
async fn a_provider_terminal_frame_racing_cancellation_cannot_become_success() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let cancel = CancellationToken::new();
    let stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    cancel.cancel();
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 0,
        "event": {
            "type": "done",
            "reason": "stop",
            "message": done_assistant_message_value()
        }
    }));
    let events = events_task.await.unwrap();
    assert_eq!(events.len(), 1);
    match &events[0] {
        InferenceStreamEvent::Error { reason, .. } => assert_eq!(reason, "aborted"),
        other => panic!("expected aborted error, got {other:?}"),
    }
}

/// ts: unverified hard-kill cleanup stays owned and makes shutdown fail closed
#[tokio::test]
async fn unverified_hard_kill_cleanup_stays_owned_and_makes_shutdown_fail_closed() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().stubborn = true;
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let cf_cb = Arc::clone(&cleanup_failures);
    let owner = make_owner(
        Arc::clone(&child),
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
        })),
    );
    let cancel = CancellationToken::new();
    let _stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    child.wait_for_start().await;
    cancel.cancel();
    assert!(!owner.shutdown().await);
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 1);
}

/// ts: indeterminate exit verification fails closed
#[tokio::test]
async fn indeterminate_exit_verification_fails_closed() {
    let child = FakeProcess::new();
    {
        let mut cfg = child.cfg.lock().unwrap();
        cfg.stubborn = true;
        cfg.indeterminate_has_exited = true;
    }
    let cleanup_failures = Arc::new(AtomicUsize::new(0));
    let cf_cb = Arc::clone(&cleanup_failures);
    let owner = make_owner(
        Arc::clone(&child),
        Some(Arc::new(move |_| {
            cf_cb.fetch_add(1, Ordering::AcqRel);
        })),
    );
    let cancel = CancellationToken::new();
    let _stream = owner.stream(test_request(), default_hooks(), Some(cancel.clone()));
    child.wait_for_start().await;
    cancel.cancel();
    assert!(!owner.shutdown().await);
    assert_eq!(cleanup_failures.load(Ordering::Acquire), 1);
}

/// ts: terminal acknowledgement failures clear stale provider classification
#[tokio::test]
async fn terminal_acknowledgement_failures_clear_stale_provider_classification() {
    let child = FakeProcess::new();
    child.cfg.lock().unwrap().throw_on_terminal_ack = true;
    let owner = make_owner(Arc::clone(&child), None);
    let observed_cat: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_cat_cb = Arc::clone(&observed_cat);
    let hooks = InferenceStreamHooks {
        model: test_model(),
        on_payload: None,
        on_response: None,
        on_terminal: Some(Arc::new(move |_msg, meta| {
            *observed_cat_cb.lock().unwrap() = meta.provider_failure_category.clone();
        })),
    };
    let stream = owner.stream(test_request(), hooks, None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 0,
        "event": {
            "type": "done",
            "reason": "stop",
            "message": done_assistant_message_value()
        }
    }));
    let events = events_task.await.unwrap();
    assert_eq!(events.len(), 1);
    match &events[0] {
        InferenceStreamEvent::Error { error, .. } => {
            assert_eq!(error.private_failure, Some(PrivateRuntimeFailureKind::Inference));
        }
        other => panic!("expected error, got {other:?}"),
    }
    assert_eq!(*observed_cat.lock().unwrap(), None);
}

/// ts: terminal provider event is delivered only through an exited owned process
#[tokio::test]
async fn terminal_provider_event_is_delivered_only_through_an_exited_owned_process() {
    let child = FakeProcess::new();
    // Use slightly longer grace window so the test deterministically observes streamSettled == false before exit
    let child_for_launch = Arc::clone(&child);
    let owner = InferenceProcessStreamOwner::new(
        Arc::new(move |_req, _cancel| {
            let c = Arc::clone(&child_for_launch);
            Box::pin(async move { Ok(Arc::new(OwnedFakeProcess(c)) as Arc<dyn KillableInferenceProcess>) })
        }),
        InferenceProcessTiming { term_grace_ms: 80, kill_grace_ms: 80, ..fast_timing() },
        None,
    );
    let stream = owner.stream(test_request(), default_hooks(), None);
    let settled = Arc::new(AtomicBool::new(false));
    let settled_task = Arc::clone(&settled);
    let events_task = tokio::spawn(async move {
        let evs = stream.collect_all().await;
        settled_task.store(true, Ordering::Release);
        evs
    });
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 0,
        "event": {
            "type": "done",
            "reason": "stop",
            "message": done_assistant_message_value()
        }
    }));
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 1,
        "event": { "type": "text_delta", "contentIndex": 0, "delta": "late" }
    }));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!settled.load(Ordering::Acquire));
    assert!(child.sent_messages().iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("terminal-ack")));

    child.emit_exit(Some(0));
    let events = events_task.await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type(), "done");
    assert_eq!(child.terminations.load(Ordering::Acquire), 0);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 0);
}

/// ts: closed provider failure categories reach only the main-owned terminal hook
#[tokio::test]
async fn closed_provider_failure_categories_reach_only_the_main_owned_terminal_hook() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let observed_cat: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_cat_cb = Arc::clone(&observed_cat);
    let hooks = InferenceStreamHooks {
        model: test_model(),
        on_payload: None,
        on_response: None,
        on_terminal: Some(Arc::new(move |_msg, meta| {
            *observed_cat_cb.lock().unwrap() = meta.provider_failure_category.clone();
        })),
    };
    let stream = owner.stream(test_request(), hooks, None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 0,
        "providerFailureCategory": "rate_limit",
        "event": { "type": "error", "reason": "error", "error": assistant_error_value() }
    }));

    let events = events_task.await.unwrap();
    assert_eq!(events.last().map(InferenceStreamEvent::event_type), Some("error"));
    assert_eq!(observed_cat.lock().unwrap().as_deref(), Some("rate_limit"));
    assert!(!serde_json::to_string(&events).unwrap().contains("rate_limit"));
}

/// ts: a worker that lingers after terminal ACK is still terminated and verified
#[tokio::test]
async fn a_worker_that_lingers_after_terminal_ack_is_still_terminated_and_verified() {
    let child = FakeProcess::new();
    let owner = make_owner(Arc::clone(&child), None);
    let stream = owner.stream(test_request(), default_hooks(), None);
    let events_task = tokio::spawn(stream.collect_all());
    child.wait_for_start().await;
    child.emit_message(json!({
        "kind": "event",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": "request-1",
        "sequence": 0,
        "event": {
            "type": "done",
            "reason": "stop",
            "message": done_assistant_message_value()
        }
    }));

    let events = events_task.await.unwrap();
    assert_eq!(events.last().map(InferenceStreamEvent::event_type), Some("done"));
    assert_eq!(child.terminations.load(Ordering::Acquire), 1);
    assert_eq!(child.hard_kills.load(Ordering::Acquire), 1);
    assert!(owner.shutdown().await);
}
