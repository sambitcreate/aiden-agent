//! port-of: main/services/gemini-live/computer-use-bridge.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_computer_use::controller::{
    ComputerUseApprovalDescriptor, ComputerUseResultDetails, ComputerUseTargetDetails, ComputerUseToolResult,
    ToolContentBlock,
};
use aiden_computer_use::safety::ComputerUseGrantPrepared;
use aiden_json::{Value, json};
use aiden_live::gemini_live::computer_use_bridge::{
    ComputerUseControllerAdapter, GEMINI_LIVE_COMPUTER_USE_MAX_QUEUE, GeminiLiveComputerUseBridge,
    GeminiLiveComputerUseBridgeOptions, GeminiLiveComputerUseController, GeminiLiveComputerUseSentResult,
    gemini_live_computer_use_response,
};
use aiden_live::gemini_live::live_tools::{LiveToolCall, LiveToolFuture};
use aiden_live::signal::AbortSignal;
use tokio::sync::oneshot;

async fn tick() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
}

fn result(action: &str, captured_after: Option<bool>, image: Option<&str>) -> ComputerUseToolResult {
    let mut content = vec![ToolContentBlock::Text {
        text: aiden_json::to_string(&Value::from(json!({ "ok": true, "action": action }))),
    }];
    if let Some(img) = image {
        content.push(ToolContentBlock::Image { data: img.to_owned(), mime_type: "image/png".to_owned() });
    }
    ComputerUseToolResult {
        content,
        details: ComputerUseResultDetails { action: action.to_owned(), captured_after, ..Default::default() },
    }
}

fn dummy_descriptor(action: &str, foreground: bool) -> ComputerUseApprovalDescriptor {
    ComputerUseApprovalDescriptor {
        tool_name: "computer_use",
        summary: format!("{action} exact target{}", if foreground { " foreground" } else { "" }),
        target: ComputerUseTargetDetails { pid: 7, window_id: 11, app: None, title: None },
        grant: ComputerUseGrantPrepared { target_revision: 1, fingerprint: "fp".to_owned(), bound_target: None },
        element: None,
        focused_element: None,
        secure_field_in_capture: None,
        menu_path: None,
    }
}

type ApprovalHook = Arc<
    dyn Fn(&Value, AbortSignal) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> + Send + Sync,
>;
type ExecuteHook =
    Arc<dyn Fn(&str, &Value, AbortSignal) -> LiveToolFuture<Result<ComputerUseToolResult, String>> + Send + Sync>;

struct FakeController {
    approvals: Mutex<Vec<Value>>,
    authorizations: Mutex<Vec<String>>,
    executions: Mutex<Vec<String>>,
    closed: AtomicBool,
    approval_hook: Mutex<Option<ApprovalHook>>,
    execute_hook: Mutex<Option<ExecuteHook>>,
}

impl FakeController {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            approvals: Mutex::new(Vec::new()),
            authorizations: Mutex::new(Vec::new()),
            executions: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            approval_hook: Mutex::new(None),
            execute_hook: Mutex::new(None),
        })
    }
}

impl GeminiLiveComputerUseController for FakeController {
    fn approval_for(
        &self,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
        if let Some(hook) = self.approval_hook.lock().unwrap().clone() {
            return hook(args, signal);
        }
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        if matches!(action.as_str(), "capture" | "wait" | "list_apps" | "list_windows") {
            return Box::pin(async { Ok(None) });
        }
        let fg = args.get("delivery_mode").and_then(Value::as_str) == Some("foreground");
        self.approvals.lock().unwrap().push(args.clone());
        Box::pin(async move { Ok(Some(dummy_descriptor(&action, fg))) })
    }

    fn authorize(
        &self,
        tool_call_id: &str,
        _args: &Value,
        _approval: &ComputerUseApprovalDescriptor,
    ) -> Result<(), String> {
        self.authorizations.lock().unwrap().push(tool_call_id.to_owned());
        Ok(())
    }

    fn execute(
        &self,
        tool_call_id: &str,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
        self.executions.lock().unwrap().push(tool_call_id.to_owned());
        if let Some(hook) = self.execute_hook.lock().unwrap().clone() {
            return hook(tool_call_id, args, signal);
        }
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        Box::pin(async move { Ok(result(&action, None, None)) })
    }

    fn close(&self) -> LiveToolFuture<()> {
        self.closed.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }
}

struct Harness {
    bridge: GeminiLiveComputerUseBridge,
    controller: Arc<FakeController>,
    responses: Arc<Mutex<Vec<GeminiLiveComputerUseSentResult>>>,
}

fn harness(
    controller: Option<Arc<FakeController>>,
    authorized: Option<Arc<dyn Fn() -> LiveToolFuture<bool> + Send + Sync>>,
) -> Harness {
    let controller = controller.unwrap_or_else(FakeController::new);
    let responses = Arc::new(Mutex::new(Vec::new()));
    let resp_clone = Arc::clone(&responses);
    let bridge = GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
        controller: controller.clone(),
        is_authorized: authorized.unwrap_or_else(|| Arc::new(|| Box::pin(async { true }))),
        on_activity: None,
        send_result: Arc::new(move |sent| resp_clone.lock().unwrap().push(sent)),
    });
    Harness { bridge, controller, responses }
}

fn err_code(val: &Value) -> &str {
    val.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("")
}

/// ts: session actions execute without prompts and still bind a fresh target grant
#[tokio::test]
async fn session_actions_execute_without_prompts_and_still_bind_a_fresh_target_grant() {
    let h = harness(None, None);
    h.bridge.enqueue(LiveToolCall {
        id: "type".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "type", "text": "hello" }),
    });
    tick().await;
    assert_eq!(*h.controller.authorizations.lock().unwrap(), vec!["type"]);
    assert_eq!(*h.controller.executions.lock().unwrap(), vec!["type"]);
    h.bridge.close();
}

/// ts: session actions recheck revoked authority after resolving the target
#[tokio::test]
async fn session_actions_recheck_revoked_authority_after_resolving_the_target() {
    let checks = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&checks);
    let h = harness(
        None,
        Some(Arc::new(move || {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move { n == 1 })
        })),
    );
    h.bridge.enqueue(LiveToolCall {
        id: "type".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "type", "text": "hello" }),
    });
    tick().await;
    assert!(h.controller.authorizations.lock().unwrap().is_empty());
    assert!(h.controller.executions.lock().unwrap().is_empty());
    h.bridge.close();
}

/// ts: Live bridge rejects unknown tools and fields before the controller
#[tokio::test]
async fn live_bridge_rejects_unknown_tools_and_fields_before_the_controller() {
    let h = harness(None, None);
    h.bridge.enqueue(LiveToolCall { id: "wrong".to_owned(), name: "shell".to_owned(), args: json!({}) });
    h.bridge.enqueue(LiveToolCall {
        id: "fields".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "list_apps", "api_key": "secret" }),
    });
    tick().await;
    assert!(h.controller.executions.lock().unwrap().is_empty());
    let summary: Vec<(String, String)> =
        h.responses.lock().unwrap().iter().map(|r| (r.id.clone(), err_code(&r.response).to_owned())).collect();
    assert_eq!(
        summary,
        vec![("wrong".to_owned(), "unknown_tool".to_owned()), ("fields".to_owned(), "invalid_arguments".to_owned()),]
    );
}

/// ts: capture is read-only while every mutation gets a fresh approval
#[tokio::test]
async fn capture_is_read_only_while_every_mutation_gets_a_fresh_approval() {
    let h = harness(None, None);
    h.bridge.enqueue(LiveToolCall {
        id: "capture".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "capture", "app": "Notes" }),
    });
    tick().await;
    h.bridge.enqueue(LiveToolCall {
        id: "click".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "click", "coordinate": [10, 20] }),
    });
    tick().await;
    h.bridge.enqueue(LiveToolCall {
        id: "foreground".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "type", "text": "hello", "delivery_mode": "foreground", "bring_to_front": true }),
    });
    tick().await;
    assert_eq!(*h.controller.authorizations.lock().unwrap(), vec!["click", "foreground"]);
    let approvals = h.controller.approvals.lock().unwrap();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[1].get("delivery_mode").and_then(Value::as_str), Some("foreground"));
}

/// ts: coordinate mutations require a current capture and post-capture is target-specific
#[tokio::test]
async fn coordinate_mutations_require_a_current_capture_and_post_capture_is_target_specific() {
    let h = harness(None, None);
    *h.controller.execute_hook.lock().unwrap() = Some(Arc::new(|_id, args, _sig| {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        let cap = args.get("capture_after").and_then(Value::as_bool) == Some(true);
        Box::pin(async move { Ok(result(&action, Some(cap), None)) })
    }));
    h.bridge.enqueue(LiveToolCall {
        id: "before".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "click", "coordinate": [1, 2] }),
    });
    tick().await;
    assert_eq!(err_code(&h.responses.lock().unwrap()[0].response), "computer_use_rejected");
    assert!(h.controller.approvals.lock().unwrap().is_empty());

    h.bridge.enqueue(LiveToolCall {
        id: "capture".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "capture", "pid": 7, "window_id": 11 }),
    });
    tick().await;
    h.bridge.enqueue(LiveToolCall {
        id: "with-post".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "click", "coordinate": [1, 2], "capture_after": true }),
    });
    tick().await;
    h.bridge.enqueue(LiveToolCall {
        id: "after-post".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "click", "coordinate": [3, 4] }),
    });
    tick().await;
    assert_eq!(*h.controller.authorizations.lock().unwrap(), vec!["with-post", "after-post"]);
}

/// ts: compound calls stay sequential and the session queue is bounded
#[tokio::test]
async fn compound_calls_stay_sequential_and_the_session_queue_is_bounded() {
    let h = harness(None, None);
    let (tx, rx) = oneshot::channel::<()>();
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    *h.controller.execute_hook.lock().unwrap() = Some(Arc::new(move |_id, args, _sig| {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        let rx_opt = if action == "list_apps" { rx_slot.lock().unwrap().take() } else { None };
        Box::pin(async move {
            if let Some(rx) = rx_opt {
                let _ = rx.await;
            }
            Ok(result(&action, None, None))
        })
    }));
    h.bridge.enqueue(LiveToolCall {
        id: "active".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "list_apps" }),
    });
    tick().await;
    for index in 1..GEMINI_LIVE_COMPUTER_USE_MAX_QUEUE {
        assert!(h.bridge.enqueue(LiveToolCall {
            id: format!("queued-{index}"),
            name: "computer_use".to_owned(),
            args: json!({ "action": "wait", "seconds": 0 }),
        }));
    }
    assert!(!h.bridge.enqueue(LiveToolCall {
        id: "overflow".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "wait" }),
    }));
    assert_eq!(h.controller.executions.lock().unwrap().len(), 1);
    let overflow_code =
        h.responses.lock().unwrap().iter().find(|r| r.id == "overflow").map(|r| err_code(&r.response).to_owned());
    assert_eq!(overflow_code.as_deref(), Some("queue_full"));
    let _ = tx.send(());
    tick().await;
    tick().await;
    assert_eq!(h.controller.executions.lock().unwrap().len(), GEMINI_LIVE_COMPUTER_USE_MAX_QUEUE);
}

/// ts: server cancellation and interruption abort pending approval before execution
#[tokio::test]
async fn server_cancellation_and_interruption_abort_pending_approval_before_execution() {
    let approval_aborted = Arc::new(AtomicUsize::new(0));
    let aborted_clone = Arc::clone(&approval_aborted);
    let controller = FakeController::new();
    *controller.approval_hook.lock().unwrap() = Some(Arc::new(move |args, signal| {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        if action == "capture" {
            return Box::pin(async { Ok(None) });
        }
        let aborted = Arc::clone(&aborted_clone);
        Box::pin(async move {
            signal.cancelled().await;
            aborted.fetch_add(1, Ordering::SeqCst);
            Ok(Some(dummy_descriptor(&action, false)))
        })
    }));
    let h = harness(Some(controller), None);
    h.bridge.enqueue(LiveToolCall {
        id: "capture".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "capture", "app": "Notes" }),
    });
    tick().await;
    h.bridge.enqueue(LiveToolCall {
        id: "click".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "click", "element": 0 }),
    });
    tick().await;
    h.bridge.cancel("click");
    tick().await;
    assert_eq!(approval_aborted.load(Ordering::SeqCst), 1);
    assert_eq!(*h.controller.executions.lock().unwrap(), vec!["capture"]);

    h.bridge.enqueue(LiveToolCall {
        id: "type".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "type", "text": "hello" }),
    });
    tick().await;
    h.bridge.interrupt();
    tick().await;
    assert_eq!(approval_aborted.load(Ordering::SeqCst), 2);
    assert_eq!(*h.controller.executions.lock().unwrap(), vec!["capture"]);
}

/// ts: Stop closes the controller and gate withdrawal fails closed
#[tokio::test]
async fn stop_closes_the_controller_and_gate_withdrawal_fails_closed() {
    let authorized = Arc::new(AtomicBool::new(true));
    let auth_clone = Arc::clone(&authorized);
    let h = harness(
        None,
        Some(Arc::new(move || {
            let v = auth_clone.load(Ordering::SeqCst);
            Box::pin(async move { v })
        })),
    );
    authorized.store(false, Ordering::SeqCst);
    h.bridge.enqueue(LiveToolCall {
        id: "apps".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "list_apps" }),
    });
    tick().await;
    assert!(h.controller.executions.lock().unwrap().is_empty());
    assert_eq!(err_code(&h.responses.lock().unwrap()[0].response), "computer_use_rejected");
    h.bridge.close();
    tick().await;
    assert!(h.controller.closed.load(Ordering::SeqCst));
    assert!(!h.bridge.enqueue(LiveToolCall {
        id: "late".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "list_apps" }),
    }));
}

/// ts: tool response keeps only bounded transient screenshots and has no persistence field
#[test]
fn tool_response_keeps_only_bounded_transient_screenshots_and_has_no_persistence_field() {
    let small = gemini_live_computer_use_response(&result("capture", None, Some(&"a".repeat(100))));
    assert_eq!(small.get("screenshot").and_then(|s| s.get("mime_type")).and_then(Value::as_str), Some("image/png"));
    assert!(small.get("path").is_none());
    assert!(small.get("history").is_none());
    let large = gemini_live_computer_use_response(&result("capture", None, Some(&"a".repeat(12_001))));
    assert!(large.get("screenshot").is_none());
}

/// Rust only: activity stays on across queued calls and turns off once, after the last one.
#[tokio::test]
async fn activity_does_not_flicker_between_queued_calls() {
    let controller = FakeController::new();
    let activity = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&activity);
    let bridge = GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
        controller: controller.clone(),
        is_authorized: Arc::new(|| Box::pin(async { true })),
        on_activity: Some(Arc::new(move |active| seen.lock().unwrap().push(active))),
        send_result: Arc::new(|_| {}),
    });
    for id in ["one", "two"] {
        assert!(bridge.enqueue(LiveToolCall {
            id: id.to_owned(),
            name: "computer_use".to_owned(),
            args: json!({ "action": "list_apps" }),
        }));
    }
    tick().await;
    assert_eq!(*controller.executions.lock().unwrap(), vec!["one", "two"]);
    assert_eq!(*activity.lock().unwrap(), vec![true, true, false]);
}

/// Rust only: closing revokes the running action and the controller before it returns, as the
/// socket is closed straight after.
#[tokio::test]
async fn close_revokes_authority_before_it_returns() {
    struct Deferred {
        token: Mutex<Option<tokio_util::sync::CancellationToken>>,
        revoked: Arc<AtomicBool>,
    }
    impl GeminiLiveComputerUseController for Deferred {
        fn approval_for(
            &self,
            _args: &Value,
            _signal: AbortSignal,
        ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn authorize(&self, _id: &str, _args: &Value, _approval: &ComputerUseApprovalDescriptor) -> Result<(), String> {
            Ok(())
        }
        fn execute(
            &self,
            _id: &str,
            _args: &Value,
            signal: AbortSignal,
        ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
            let token = ComputerUseControllerAdapter::cancel_token(&signal);
            *self.token.lock().unwrap() = Some(token.clone());
            Box::pin(async move {
                token.cancelled().await;
                Err("cancelled".to_owned())
            })
        }
        // Like the real controller: nothing happens until the future is polled.
        fn close(&self) -> LiveToolFuture<()> {
            let revoked = Arc::clone(&self.revoked);
            Box::pin(async move {
                revoked.store(true, Ordering::SeqCst);
                tokio::task::yield_now().await;
            })
        }
    }
    let controller = Arc::new(Deferred { token: Mutex::new(None), revoked: Arc::new(AtomicBool::new(false)) });
    let bridge = GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
        controller: controller.clone(),
        is_authorized: Arc::new(|| Box::pin(async { true })),
        on_activity: None,
        send_result: Arc::new(|_| {}),
    });
    bridge.enqueue(LiveToolCall {
        id: "apps".to_owned(),
        name: "computer_use".to_owned(),
        args: json!({ "action": "list_apps" }),
    });
    tick().await;
    let token = controller.token.lock().unwrap().clone().expect("the action is running");
    bridge.close();
    assert!(token.is_cancelled());
    assert!(controller.revoked.load(Ordering::SeqCst));
}
