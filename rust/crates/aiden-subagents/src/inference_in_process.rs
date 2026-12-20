//! In-process subagent inference worker.
//!
//! TS runs helper (child and Watchdog) model calls in an Electron utility process
//! (`subagent-inference-worker.ts`, owned by `SubagentInferenceProcessOwner`) so a slow provider
//! stream cannot stall the Node event loop. The Rust app's threaded runtime has no such loop, so
//! it runs the provider call in-process by design (plan §8.6, v0.4 deviations). The parent side is
//! unchanged: [`InProcessInferenceWorker`] speaks the ported worker protocol to
//! [`InferenceProcessStreamOwner`], so request shaping (`toSubagentInferenceWireMessage`), the
//! outbound and IPC byte budgets, readiness and terminal acknowledgements, sequence checks, stream
//! reconstruction, cancellation and the stop escalation are the same code TS runs. Only the
//! process boundary is gone: messages cross an in-memory channel instead of a parent port.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::inference_process::{
    BoxFuture, DEFAULT_SUBAGENT_INFERENCE_OUTBOUND_BUDGET_BYTES, InferenceProcessStreamOwner, InferenceProcessTiming,
    KillableInferenceProcess, LaunchKillableProcessFn, ListenerDispose, SUBAGENT_INFERENCE_PROTOCOL_VERSION,
    SubagentInferenceOutboundBudget, compact_assistant_message_event, is_subagent_inference_parent_message,
};

/// What the worker hands the provider (TS `streamSimple(message.model, normalizeContext(context),
/// { ...message.options, signal })`).
pub struct InProcessProviderRequest {
    pub model: Value,
    pub context: Value,
    pub options: Value,
    /// TS `cancellation.signal`.
    pub cancel: CancellationToken,
}

/// Starts one provider stream. The receiver yields pi `AssistantMessageEvent` JSON values in
/// order (start-type events carry `partial`), ending with `done` or `error`.
pub type InProcessProviderStreamFn =
    Arc<dyn Fn(InProcessProviderRequest) -> Result<mpsc::UnboundedReceiver<Value>, String> + Send + Sync>;

type Listeners<T> = Mutex<Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)>>;

struct WorkerShared {
    launch_token: String,
    message_listeners: Listeners<Value>,
    exit_listeners: Listeners<Option<i32>>,
    next_listener: AtomicU64,
    exited: AtomicBool,
    /// TS `active.cancellation` (provider abort).
    provider_cancel: CancellationToken,
    /// Process stop (`terminate` / `kill_hard`).
    stop: CancellationToken,
    ready_ack: Notify,
    ready_acked: AtomicBool,
    terminal_ack: Notify,
    terminal_acked: AtomicBool,
    active: AtomicBool,
    outbound: SubagentInferenceOutboundBudget,
}

impl WorkerShared {
    fn emit(&self, message: Value) {
        let listeners: Vec<_> = self
            .message_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, l)| Arc::clone(l))
            .collect();
        for listener in listeners {
            listener(message.clone());
        }
    }

    /// TS `post(message)`: charges the worker's outbound budget first.
    fn post(&self, message: Value) -> Result<(), String> {
        self.outbound.consume_value(&message)?;
        self.emit(message);
        Ok(())
    }

    /// TS `postFailure(requestId, error)`: not budgeted, never carries a provider category.
    fn post_failure(&self, request_id: &str, message: &str) {
        self.emit(json!({
            "kind": "failure",
            "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
            "requestId": request_id,
            "message": message,
        }));
    }

    fn exit(&self, code: Option<i32>) {
        if self.exited.swap(true, Ordering::AcqRel) {
            return;
        }
        self.provider_cancel.cancel();
        let listeners: Vec<_> = self
            .exit_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, l)| Arc::clone(l))
            .collect();
        for listener in listeners {
            listener(code);
        }
    }
}

/// One in-process worker "process" (one request, like a TS utility process).
pub struct InProcessInferenceWorker {
    shared: Arc<WorkerShared>,
    inbox: mpsc::UnboundedSender<Value>,
}

impl InProcessInferenceWorker {
    /// Starts the worker loop (TS `parentPort.on("message", ...)`).
    pub fn spawn(launch_token: String, provider: InProcessProviderStreamFn) -> Arc<Self> {
        let (inbox, mut rx) = mpsc::unbounded_channel::<Value>();
        let shared = Arc::new(WorkerShared {
            launch_token,
            message_listeners: Mutex::new(Vec::new()),
            exit_listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
            exited: AtomicBool::new(false),
            provider_cancel: CancellationToken::new(),
            stop: CancellationToken::new(),
            ready_ack: Notify::new(),
            ready_acked: AtomicBool::new(false),
            terminal_ack: Notify::new(),
            terminal_acked: AtomicBool::new(false),
            active: AtomicBool::new(false),
            outbound: SubagentInferenceOutboundBudget::new(DEFAULT_SUBAGENT_INFERENCE_OUTBOUND_BUDGET_BYTES)
                .unwrap_or_else(|_| unreachable!("the default budget is positive")),
        });
        let loop_shared = Arc::clone(&shared);
        tokio::spawn(async move {
            loop {
                let message = tokio::select! {
                    () = loop_shared.stop.cancelled() => break,
                    message = rx.recv() => match message { Some(m) => m, None => break },
                };
                if !is_subagent_inference_parent_message(&message) {
                    continue;
                }
                let request_id = message.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                match message.get("kind").and_then(Value::as_str).unwrap_or("") {
                    "ready-ack" => {
                        loop_shared.ready_acked.store(true, Ordering::Release);
                        loop_shared.ready_ack.notify_waiters();
                    }
                    "terminal-ack" => {
                        loop_shared.terminal_acked.store(true, Ordering::Release);
                        loop_shared.terminal_ack.notify_waiters();
                    }
                    "cancel" => loop_shared.provider_cancel.cancel(),
                    "start" if !loop_shared.active.swap(true, Ordering::AcqRel) => {
                        let run_shared = Arc::clone(&loop_shared);
                        let provider = Arc::clone(&provider);
                        tokio::spawn(async move {
                            run_request(&run_shared, &provider, &request_id, message).await;
                            // TS `setImmediate(() => process.exit(0))`.
                            run_shared.exit(Some(0));
                        });
                    }
                    // `hook-result`: the in-process provider installs no payload/response hooks.
                    _ => {}
                }
            }
        });
        Arc::new(Self { shared, inbox })
    }
}

async fn wait_flag(flag: &AtomicBool, notify: &Notify, stop: &CancellationToken, limit: Option<Duration>) {
    let wait = async {
        loop {
            let notified = notify.notified();
            if flag.load(Ordering::Acquire) {
                return;
            }
            tokio::select! {
                () = notified => {}
                () = stop.cancelled() => return,
            }
        }
    };
    match limit {
        Some(limit) => drop(tokio::time::timeout(limit, wait).await),
        None => wait.await,
    }
}

/// TS `subagent-inference-worker.ts` request body.
async fn run_request(shared: &Arc<WorkerShared>, provider: &InProcessProviderStreamFn, request_id: &str, start: Value) {
    const TERMINAL_ACK_WAIT: Duration = Duration::from_secs(1);
    // A parent may retry only if this worker dies before acknowledging the request.
    if let Err(err) = shared.post(json!({
        "kind": "ready",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": request_id,
        "launchToken": shared.launch_token,
    })) {
        shared.post_failure(request_id, &err);
        wait_flag(&shared.terminal_acked, &shared.terminal_ack, &shared.stop, Some(TERMINAL_ACK_WAIT)).await;
        return;
    }
    // No provider is contacted until the parent observed readiness.
    wait_flag(&shared.ready_acked, &shared.ready_ack, &shared.stop, None).await;
    if shared.stop.is_cancelled() {
        return;
    }
    let model_provider =
        start.get("model").and_then(|model| model.get("provider")).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut events = match provider(InProcessProviderRequest {
        model: start.get("model").cloned().unwrap_or(Value::Null),
        context: start.get("context").cloned().unwrap_or_else(|| json!({ "messages": [] })),
        options: start.get("options").cloned().unwrap_or_else(|| json!({})),
        cancel: shared.provider_cancel.clone(),
    }) {
        Ok(rx) => rx,
        Err(err) => {
            shared.post_failure(request_id, &err);
            wait_flag(&shared.terminal_acked, &shared.terminal_ack, &shared.stop, Some(TERMINAL_ACK_WAIT)).await;
            return;
        }
    };
    let mut sequence: u64 = 0;
    let mut terminal_sent = false;
    loop {
        let event = tokio::select! {
            () = shared.stop.cancelled() => return,
            event = events.recv() => match event { Some(e) => e, None => break },
        };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
        let authentication_failure = model_provider == aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID
            && kind == "error"
            && event
                .get("error")
                .and_then(|err| err.get("errorMessage"))
                .and_then(Value::as_str)
                .is_some_and(aiden_providers::codex_auth_failure::is_codex_authentication_failure);
        let safe_event = if kind == "error" { safe_error_event(event) } else { event };
        let mut wire_message = json!({
            "kind": "event",
            "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
            "requestId": request_id,
            "sequence": sequence,
            "event": compact_assistant_message_event(&safe_event),
        });
        if authentication_failure && let Some(obj) = wire_message.as_object_mut() {
            obj.insert("authenticationFailure".to_owned(), Value::Bool(true));
        }
        let posted = shared.post(wire_message);
        sequence += 1;
        if let Err(err) = posted {
            shared.post_failure(request_id, &err);
            wait_flag(&shared.terminal_acked, &shared.terminal_ack, &shared.stop, Some(TERMINAL_ACK_WAIT)).await;
            return;
        }
        if kind == "done" || kind == "error" {
            terminal_sent = true;
            break;
        }
    }
    if terminal_sent {
        wait_flag(&shared.terminal_acked, &shared.terminal_ack, &shared.stop, Some(TERMINAL_ACK_WAIT)).await;
    } else {
        shared.post_failure(request_id, "The isolated provider stream ended without a terminal event.");
        wait_flag(&shared.terminal_acked, &shared.terminal_ack, &shared.stop, Some(TERMINAL_ACK_WAIT)).await;
    }
}

/// TS `safeEvent`: the provider's own error text stays in the worker.
fn safe_error_event(mut event: Value) -> Value {
    let aborted = event.get("reason").and_then(Value::as_str) == Some("aborted");
    if let Some(error) = event.get_mut("error").and_then(Value::as_object_mut) {
        let text = if aborted {
            "The isolated provider request was cancelled."
        } else {
            "The isolated provider request failed."
        };
        error.insert("errorMessage".to_owned(), Value::String(text.to_owned()));
    }
    event
}

impl KillableInferenceProcess for InProcessInferenceWorker {
    fn is_launch_verified(&self) -> bool {
        true
    }

    fn verify_ready_identity(&self, launch_token: &str) -> bool {
        launch_token == self.shared.launch_token
    }

    fn post_message(&self, message: Value) -> Result<(), String> {
        if self.shared.exited.load(Ordering::Acquire) {
            return Err("The isolated subagent inference process has exited.".to_owned());
        }
        self.inbox.send(message).map_err(|_| "The isolated subagent inference process has exited.".to_owned())
    }

    fn terminate(&self) -> Result<bool, String> {
        self.shared.stop.cancel();
        self.shared.exit(None);
        Ok(true)
    }

    fn kill_hard(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.shared.stop.cancel();
            self.shared.exit(None);
            Ok(())
        })
    }

    fn has_exited(&self) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move { Ok(self.shared.exited.load(Ordering::Acquire)) })
    }

    fn on_message(&self, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        let id = self.shared.next_listener.fetch_add(1, Ordering::Relaxed);
        self.shared.message_listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, listener));
        let shared = Arc::clone(&self.shared);
        Box::new(move || {
            shared.message_listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(entry, _)| *entry != id);
        })
    }

    fn on_exit(&self, listener: Arc<dyn Fn(Option<i32>) + Send + Sync>) -> ListenerDispose {
        let id = self.shared.next_listener.fetch_add(1, Ordering::Relaxed);
        self.shared.exit_listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, listener));
        let shared = Arc::clone(&self.shared);
        Box::new(move || {
            shared.exit_listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(entry, _)| *entry != id);
        })
    }

    fn on_error(&self, _listener: Arc<dyn Fn(String) + Send + Sync>) -> ListenerDispose {
        // An in-process worker has no spawn error channel; failures arrive as `failure` messages.
        Box::new(|| {})
    }
}

/// The launch port for [`InferenceProcessStreamOwner`]: every request gets a fresh worker with a
/// fresh launch identity (TS `--aiden-inference-owner=<nonce>`).
pub fn in_process_inference_launch(provider: InProcessProviderStreamFn) -> LaunchKillableProcessFn {
    let counter = Arc::new(AtomicU64::new(0));
    Arc::new(move |_request: Value, _cancel: CancellationToken| {
        let provider = Arc::clone(&provider);
        let n = counter.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            let token = format!("in-process-{}-{n}", std::process::id());
            Ok(InProcessInferenceWorker::spawn(token, provider) as Arc<dyn KillableInferenceProcess>)
        })
    })
}

/// TS `SubagentInferenceProcessOwner` wired to the in-process worker.
pub fn in_process_inference_owner(provider: InProcessProviderStreamFn) -> InferenceProcessStreamOwner {
    InferenceProcessStreamOwner::new(in_process_inference_launch(provider), InferenceProcessTiming::default(), None)
}

/// TS start frame (`{ kind: "start", version, requestId, model, context, options }`); the owner
/// shapes and validates it with `toSubagentInferenceWireMessage` before the worker sees it.
pub fn in_process_start_request(request_id: &str, model: Value, context: Value, options: Value) -> Value {
    json!({
        "kind": "start",
        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
        "requestId": request_id,
        "model": model,
        "context": context,
        "options": options,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference_process::{InferenceStreamEvent, InferenceStreamHooks};

    fn model() -> Value {
        json!({
            "id": "test", "name": "test", "api": "openai-completions", "provider": "test-provider",
            "baseUrl": "http://127.0.0.1:1", "reasoning": false, "input": ["text"],
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
            "contextWindow": 8192, "maxTokens": 1024
        })
    }

    fn message(stop_reason: &str, content: Value, error: Option<&str>) -> Value {
        let mut m = json!({
            "role": "assistant", "content": content, "api": "openai-completions",
            "provider": "test-provider", "model": "test",
            "usage": { "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 5,
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
            "stopReason": stop_reason, "timestamp": 1
        });
        if let Some(e) = error {
            m["errorMessage"] = json!(e);
        }
        m
    }

    /// A provider that records what it was handed and replays `events` (or waits for cancel).
    fn provider(
        events: Vec<Value>,
        wait_for_cancel: bool,
        seen: Arc<Mutex<Vec<(Value, Value, Value)>>>,
        cancelled: Arc<AtomicBool>,
    ) -> InProcessProviderStreamFn {
        Arc::new(move |req: InProcessProviderRequest| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push((req.model, req.context, req.options));
            let (tx, rx) = mpsc::unbounded_channel();
            let events = events.clone();
            let cancelled = Arc::clone(&cancelled);
            tokio::spawn(async move {
                for event in events {
                    drop(tx.send(event));
                }
                if wait_for_cancel {
                    req.cancel.cancelled().await;
                    cancelled.store(true, Ordering::Release);
                    drop(tx.send(json!({
                        "type": "error", "reason": "aborted",
                        "error": message("aborted", json!([]), Some("socket closed by provider"))
                    })));
                }
            });
            Ok(rx)
        })
    }

    async fn run(provider: InProcessProviderStreamFn, signal: Option<CancellationToken>) -> Vec<InferenceStreamEvent> {
        let owner = in_process_inference_owner(provider);
        let request = in_process_start_request(
            "req-1",
            model(),
            json!({ "systemPrompt": "Be brief.", "messages": [] }),
            json!({ "reasoning": "low" }),
        );
        let stream = owner.stream(
            request,
            InferenceStreamHooks { model: model(), on_payload: None, on_response: None, on_terminal: None },
            signal,
        );
        tokio::time::timeout(Duration::from_secs(10), stream.collect_all()).await.unwrap_or_default()
    }

    #[tokio::test]
    async fn streams_provider_events_through_the_worker_protocol_to_a_done_result() {
        let partial = message("stop", json!([]), None);
        let text = json!([{ "type": "text", "text": "Hello" }]);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let events = run(
            provider(
                vec![
                    json!({ "type": "start", "partial": partial }),
                    json!({ "type": "text_start", "contentIndex": 0,
                        "partial": message("stop", json!([{ "type": "text", "text": "" }]), None) }),
                    json!({ "type": "text_delta", "contentIndex": 0, "delta": "Hello", "partial": message("stop", text.clone(), None) }),
                    json!({ "type": "text_end", "contentIndex": 0, "content": "Hello", "partial": message("stop", text.clone(), None) }),
                    json!({ "type": "done", "reason": "stop", "message": message("stop", text.clone(), None) }),
                ],
                false,
                Arc::clone(&seen),
                Arc::new(AtomicBool::new(false)),
            ),
            None,
        )
        .await;
        let kinds: Vec<&str> = events.iter().map(InferenceStreamEvent::event_type).collect();
        assert_eq!(kinds, vec!["start", "text_start", "text_delta", "text_end", "done"]);
        let Some(InferenceStreamEvent::Done { reason, message }) = events.last() else {
            unreachable!("the stream ends with done: {kinds:?}");
        };
        assert_eq!(reason, "stop");
        assert_eq!(message.content, vec![json!({ "type": "text", "text": "Hello" })]);
        assert_eq!(message.usage["totalTokens"], json!(5));
        // The provider saw the start frame's model, context and options.
        let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0["id"], json!("test"));
        assert_eq!(seen[0].1["systemPrompt"], json!("Be brief."));
        assert_eq!(seen[0].2["reasoning"], json!("low"));
    }

    #[tokio::test]
    async fn provider_error_text_stays_in_the_worker() {
        let events = run(
            provider(
                vec![json!({ "type": "error", "reason": "error",
                    "error": message("error", json!([]), Some("upstream 500 with sk-secret")) })],
                false,
                Arc::new(Mutex::new(Vec::new())),
                Arc::new(AtomicBool::new(false)),
            ),
            None,
        )
        .await;
        let Some(InferenceStreamEvent::Error { reason, error }) = events.last() else {
            unreachable!("the stream ends with an error");
        };
        assert_eq!(reason, "error");
        assert_eq!(error.error_message.as_deref(), Some("The isolated provider request failed."));
    }

    #[tokio::test]
    async fn parent_cancellation_aborts_the_provider_call() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let signal = CancellationToken::new();
        let cancel_later = signal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_later.cancel();
        });
        let events =
            run(provider(vec![], true, Arc::new(Mutex::new(Vec::new())), Arc::clone(&cancelled)), Some(signal)).await;
        assert!(cancelled.load(Ordering::Acquire), "the provider's cancel token fired");
        let Some(InferenceStreamEvent::Error { reason, error }) = events.last() else {
            unreachable!("a cancelled request ends with an error event");
        };
        assert_eq!(reason, "aborted");
        assert_ne!(error.error_message.as_deref(), Some("socket closed by provider"));
    }

    #[tokio::test]
    async fn a_stream_without_a_terminal_event_fails_closed() {
        let events = run(
            provider(
                vec![json!({ "type": "start", "partial": message("stop", json!([]), None) })],
                false,
                Arc::new(Mutex::new(Vec::new())),
                Arc::new(AtomicBool::new(false)),
            ),
            None,
        )
        .await;
        let last = events.last().map(InferenceStreamEvent::event_type);
        assert_eq!(
            last,
            Some("error"),
            "{:?}",
            events.iter().map(InferenceStreamEvent::event_type).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn the_worker_verifies_its_launch_token_and_refuses_messages_after_exit() {
        let worker = InProcessInferenceWorker::spawn(
            "token-a".to_owned(),
            provider(vec![], false, Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false))),
        );
        assert!(worker.verify_ready_identity("token-a"));
        assert!(!worker.verify_ready_identity("token-b"));
        assert!(!worker.has_exited().await.unwrap_or(true));
        worker.terminate().unwrap_or_default();
        assert!(worker.has_exited().await.unwrap_or(false));
        assert!(worker.post_message(json!({ "kind": "cancel" })).is_err());
    }

    #[tokio::test]
    async fn codex_error_event_propagates_authentication_failure_metadata_after_sanitizing_text() {
        for (provider_id, raw_error, expect_auth_failure) in [
            ("openai-codex", "Invalid token", true),
            ("openai-codex", "Rate limited", false),
            ("openai", "Invalid token", false),
        ] {
            let model_json = json!({
                "id": "gpt-5.6-sol",
                "name": "gpt-5.6-sol",
                "api": "openai-codex-responses",
                "provider": provider_id,
                "baseUrl": "http://127.0.0.1:1",
                "reasoning": false,
                "input": ["text"],
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
                "contextWindow": 32000,
                "maxTokens": 4096
            });
            let error_msg = json!({
                "role": "assistant",
                "content": [],
                "api": "openai-codex-responses",
                "provider": provider_id,
                "model": "gpt-5.6-sol",
                "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                           "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
                "stopReason": "error",
                "errorMessage": raw_error,
                "timestamp": 1
            });
            let owner = in_process_inference_owner(provider(
                vec![json!({ "type": "error", "reason": "error", "error": error_msg })],
                false,
                Arc::new(Mutex::new(Vec::new())),
                Arc::new(AtomicBool::new(false)),
            ));
            let observed = Arc::new(Mutex::new(None::<(Option<String>, bool)>));
            let observed_hook = Arc::clone(&observed);
            let request = in_process_start_request(
                "req-auth",
                model_json.clone(),
                json!({ "systemPrompt": "Be brief.", "messages": [] }),
                json!({}),
            );
            let stream = owner.stream(
                request,
                InferenceStreamHooks {
                    model: model_json,
                    on_payload: None,
                    on_response: None,
                    on_terminal: Some(Arc::new(move |msg, meta| {
                        *observed_hook.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some((msg.error_message.clone(), meta.authentication_failure));
                    })),
                },
                None,
            );
            let _events = tokio::time::timeout(Duration::from_secs(10), stream.collect_all()).await.unwrap_or_default();
            let got = observed.lock().unwrap_or_else(PoisonError::into_inner).clone();
            assert_eq!(
                got,
                Some((Some("The isolated provider request failed.".to_owned()), expect_auth_failure)),
                "provider={provider_id}, raw_error={raw_error}"
            );
        }
    }
}
