//! port-of: main/services/computer-use/computer-use-tool.test.ts
//!
//! rust-only: cases that main #1245 added to `main/services/computer-use/computer-use-tool.test.ts`; the
//! TypeScript in this tree does not have them yet.
//!
//! One approval for a repeated key press: it sends exactly the approved presses and stops at the
//! first sign of trouble.

use super::*;

fn press_key(effect: &str) -> Value {
    action_result(
        "press_key",
        json!({ "effect": effect, "route": "synthetic_events", "delivery": { "mode": "background" } }),
    )
}

/// rust-only: #1245: key repeat executes multiple presses with one capture_after and preserves vision mode and max_image_dimension
#[tokio::test]
async fn key_repeat_sends_every_press_with_one_capture_after_in_the_last_screenshots_mode() {
    let h = harness(true, 0);
    let first =
        json!({ "action": "capture", "mode": "vision", "pid": 42, "window_id": 7, "max_image_dimension": 1024 });
    h.controller.execute("vision-cap", &first, None).await.unwrap();
    let args = json!({ "action": "key", "keys": "down", "repeat": 4, "capture_after": true });
    let result = approved(&h.controller, "repeat-down", &args).await.unwrap();
    let payload = payload_of(&result);
    assert_eq!(payload.get("repeat"), Some(&json!(4)));
    assert_eq!(payload.get("completed"), Some(&json!(4)));
    assert_eq!(payload.get("stopped_early"), None);
    assert_eq!(payload.get("capture").and_then(|c| obj_get(c, "mode")), Some(&json!("vision")));

    let presses = h.session.calls_named("press_key");
    assert_eq!(presses.len(), 4);
    for press in presses {
        assert_eq!(press.args.get("repeat"), None, "the driver has no repeat");
        assert_eq!(press.args.get("post_action_wait"), Some(&json!("none")), "a press or the capture follows");
    }
    let captures = h.session.calls_named("get_window_state");
    assert_eq!(captures.len(), 2);
    let after = &captures[1].args;
    assert_eq!(after.get("include_accessibility_tree"), Some(&json!(false)));
    assert_eq!(after.get("include_screenshot"), Some(&json!(true)));
    assert_eq!(after.get("max_image_dimension"), Some(&json!(1024)));
    h.controller.close().await;
}

/// rust-only: #1245: key repeat stops early on suspected_noop/partial, reports completed & stopped_early, and handles hotkey repeat
#[tokio::test]
async fn key_repeat_stops_early_and_reports_it_and_a_hotkey_repeats_too() {
    for effect in ["suspected_noop", "partial"] {
        let h = harness(false, 0);
        capture(&h.controller, "ax").await;
        let presses = AtomicUsize::new(0);
        h.session.set_sync_handler(move |name, args, driver| {
            if name != "press_key" {
                return driver.call(name, args);
            }
            if presses.fetch_add(1, Ordering::SeqCst) == 0 {
                return press_key("confirmed");
            }
            action_result(
                "press_key",
                json!({ "effect": effect, "route": "synthetic_events", "hint": "List reached its end." }),
            )
        });
        let args = json!({ "action": "key", "keys": "down", "repeat": 5 });
        let payload = payload_of(&approved(&h.controller, "early", &args).await.unwrap());
        for (key, expected) in [
            ("repeat", json!(5)),
            ("completed", json!(2)),
            ("effect", json!(effect)),
            ("hint", json!("List reached its end.")),
            ("stopped_early", json!({ "reason": effect, "after_step": 2 })),
        ] {
            assert_eq!(payload.get(key), Some(&expected), "{key}");
        }
        assert_eq!(h.session.calls_named("press_key").len(), 2);
        h.controller.close().await;
    }

    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let args = json!({ "action": "key", "keys": "cmd+z", "repeat": 3 });
    let payload = payload_of(&approved(&h.controller, "undo", &args).await.unwrap());
    assert_eq!((payload.get("completed"), payload.get("stopped_early")), (Some(&json!(3)), None));
    let waits: Vec<_> =
        h.session.calls_named("hotkey").iter().map(|call| call.args.get("post_action_wait").cloned()).collect();
    assert_eq!(waits, [Some(json!("none")), Some(json!("none")), None], "only the last press waits for its effect");
    h.controller.close().await;
}

/// rust-only: #1245: key repeat partial failure invalidates snapshot, updates focus facts, and throws execution_unknown
#[tokio::test]
async fn a_failure_after_a_press_reports_an_unknown_execution_and_drops_the_capture() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| form_elements());
    capture(&h.controller, "som").await;
    approved(&h.controller, "focus-pw", &json!({ "action": "click", "element": 1 })).await.unwrap();
    capture(&h.controller, "som").await;
    let typing = json!({ "action": "type", "text": "abc" });
    assert!(h.controller.approval_for(&typing, None).await.unwrap().unwrap().focused_element.is_some());

    let presses = AtomicUsize::new(0);
    h.session.set_sync_handler(move |name, args, driver| match name {
        "press_key" if presses.fetch_add(1, Ordering::SeqCst) == 2 => refused_action("window_not_key"),
        "press_key" => press_key("confirmed"),
        _ => driver.call(name, args),
    });
    let args = json!({ "action": "key", "keys": "tab", "repeat": 4 });
    let approval = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    h.controller.authorize("partial", &args, &approval).unwrap();
    let err = h.controller.execute("partial", &args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("execution_unknown"));
    let message = err.to_string();
    assert!(message.starts_with("2 of 4 key presses already ran before cua-driver stopped"), "{message}");
    assert!(message.contains("window_not_key from driver"), "the reason survives: {message}");
    assert_eq!(h.controller.lifecycle_state(), ControllerLifecycleState::Ready);
    assert!(!capture_still_usable(&h.controller).await);
    let pixels = json!({ "action": "click", "coordinate": [10, 10] });
    assert!(h.controller.approval_for(&pixels, None).await.unwrap_err().to_string().contains("fresh screenshot"));
    // Tab moved the focus, so later typing no longer claims to go to the password field.
    assert_eq!(h.controller.approval_for(&typing, None).await.unwrap().unwrap().focused_element, None);
    h.controller.close().await;
}

/// Nothing ran before the first press failed, so the error and the capture stay what they are.
#[tokio::test]
async fn a_repeat_that_fails_on_its_first_press_reports_the_plain_refusal() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    h.session.set_sync_handler(|name, args, driver| {
        if name == "press_key" { refused_action("window_not_key") } else { driver.call(name, args) }
    });
    let args = json!({ "action": "key", "keys": "tab", "repeat": 4 });
    let approval = h.controller.approval_for(&args, None).await.unwrap().unwrap();
    h.controller.authorize("first", &args, &approval).unwrap();
    let err = h.controller.execute("first", &args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("focus_unconfirmed"));
    assert_eq!(h.session.calls_named("press_key").len(), 1);
    assert!(capture_still_usable(&h.controller).await);
    h.controller.close().await;
}

/// An approval names its number of presses: it never covers another number, nor a second run.
#[tokio::test]
async fn an_approval_for_one_number_of_presses_never_runs_another() {
    let h = harness(false, 0);
    capture(&h.controller, "ax").await;
    let presses = |repeat: i64| json!({ "action": "key", "keys": "delete", "repeat": repeat });
    let once = json!({ "action": "key", "keys": "delete" });
    let approval = h.controller.approval_for(&presses(2), None).await.unwrap().unwrap();
    assert!(approval.summary.starts_with("press \"delete\" ×2"), "{}", approval.summary);
    for other in [&once, &presses(3), &presses(20)] {
        assert!(h.controller.authorize("call", other, &approval).is_err(), "{other:?}");
    }
    h.controller.authorize("call", &presses(2), &approval).unwrap();
    assert!(h.controller.execute("call", &presses(20), None).await.is_err());
    assert_eq!(h.session.calls_named("press_key").len(), 0);

    capture(&h.controller, "ax").await;
    approved(&h.controller, "second", &presses(2)).await.unwrap();
    assert!(h.controller.execute("second", &presses(2), None).await.is_err(), "a grant is used once");
    assert_eq!(h.session.calls_named("press_key").len(), 2);
    h.controller.close().await;
}

/// Stopping the turn, or closing the controller when access is taken back, ends a running repeat.
#[tokio::test]
async fn stopping_between_presses_sends_no_further_press() {
    for close in [false, true] {
        let h = harness(false, 0);
        capture(&h.controller, "ax").await;
        let stop = CancellationToken::new();
        let pressed = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (seen, gate, driver) = (Arc::clone(&pressed), Arc::clone(&release), Arc::clone(&h.session.driver));
        *h.session.handler.lock().unwrap() = Some(Arc::new(move |name, args, _options| {
            let (seen, gate, driver) = (Arc::clone(&seen), Arc::clone(&gate), Arc::clone(&driver));
            Box::pin(async move {
                if name == "press_key" {
                    seen.notify_one();
                    gate.notified().await;
                    return Ok(press_key("confirmed"));
                }
                Ok(driver.lock().unwrap().call(&name, &args))
            })
        }));
        let args = json!({ "action": "key", "keys": "down", "repeat": 5 });
        let approval = h.controller.approval_for(&args, None).await.unwrap().unwrap();
        h.controller.authorize("stopped", &args, &approval).unwrap();
        let (controller, token) = (Arc::clone(&h.controller), stop.clone());
        let run = tokio::spawn(async move { controller.execute("stopped", &args, Some(token)).await });
        pressed.notified().await;
        let closing = close.then(|| {
            let controller = Arc::clone(&h.controller);
            tokio::spawn(async move { controller.close().await })
        });
        if close {
            // `close` marks the controller before it waits for the running call.
            while h.controller.lifecycle_state() == ControllerLifecycleState::Ready {
                tokio::task::yield_now().await;
            }
        } else {
            stop.cancel();
        }
        release.notify_one();
        assert!(run.await.unwrap().is_err(), "close: {close}");
        assert_eq!(h.session.calls_named("press_key").len(), 1, "close: {close}");
        if let Some(closing) = closing {
            closing.await.unwrap();
        }
        h.controller.close().await;
    }
}
