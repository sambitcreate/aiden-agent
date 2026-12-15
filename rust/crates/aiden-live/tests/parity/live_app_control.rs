//! port-of: renderer/lib/live-app-control.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use aiden_live::live_activity::{LiveActivity, LiveActivityStore};
use aiden_live::live_app_control::{LiveAppControlController, LiveAppControlDependencies, LiveAppControlInputEvent};
use aiden_live::live_session_bus::{LiveRendererToolContext, LiveSessionBus};
use aiden_live::signal::AbortController;

fn setup() -> (LiveSessionBus, Arc<Mutex<LiveActivityStore>>, Arc<LiveAppControlController>) {
    let bus = LiveSessionBus::new();
    let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
    let mut deps = LiveAppControlDependencies::new(bus.clone(), Arc::clone(&activity));
    deps.linger_ms = 0;
    deps.confirm_timeout_ms = 5_000;
    let controller = Arc::new(LiveAppControlController::new(deps));
    (bus, activity, controller)
}

fn ctx(abort: &AbortController) -> LiveRendererToolContext {
    LiveRendererToolContext::direct("s1", abort.signal())
}

fn obj(value: Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

/// ts: tapping Confirm on the ribbon answers yes; the prompt then leaves the ribbon
#[tokio::test]
async fn tapping_confirm_on_the_ribbon_answers_yes_the_prompt_then_leaves_the_ribbon() {
    let (_bus, activity, controller) = setup();
    let ctrl = Arc::clone(&controller);
    let answer = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "confirm", "label": "Delete chat? — “Delete”" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    let confirm_cb = match activity.lock().unwrap().get() {
        Some(LiveActivity::Confirm { confirm, .. }) => Arc::clone(confirm),
        _ => panic!("expected confirm activity"),
    };
    confirm_cb();
    assert_eq!(answer.await.unwrap(), Value::from(json!({ "ok": true, "confirmed": true, "reason": "confirmed" })));
    assert!(activity.lock().unwrap().get().is_none());
    controller.dispose();
}

/// ts: the ribbon's Take over ends the watch and refuses actions until the user speaks
#[tokio::test]
async fn the_ribbons_take_over_ends_the_watch_and_refuses_actions_until_the_user_speaks() {
    let (bus, activity, controller) = setup();
    let abort = AbortController::new();
    assert_eq!(
        controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Settings”" })), &ctx(&abort)).await,
        Value::from(json!({ "ok": true, "remaining": 29 }))
    );
    let ctrl = Arc::clone(&controller);
    let watch = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "watch" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    let take_over_cb = match activity.lock().unwrap().get() {
        Some(LiveActivity::Acting { label, take_over }) => {
            assert_eq!(label, "Pressing “Settings”");
            Arc::clone(take_over)
        }
        _ => panic!("expected acting activity"),
    };
    take_over_cb();
    assert_eq!(watch.await.unwrap(), Value::from(json!({ "ok": true, "takenOver": true })));
    assert!(activity.lock().unwrap().get().is_none());
    assert!(!controller.get().acting);
    let refused = controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Save”" })), &ctx(&abort)).await;
    assert_eq!(refused.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("taken_over"));
    bus.publish_voice_input("go on", None);
    let ok = controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Save”" })), &ctx(&abort)).await;
    assert_eq!(ok.get("ok").and_then(Value::as_bool), Some(true));
    controller.dispose();
}

/// ts: main ending the watch clears the outline, and a guarded prompt is never replaced by acting
#[tokio::test]
async fn main_ending_the_watch_clears_the_outline_and_a_guarded_prompt_is_never_replaced_by_acting() {
    let (_bus, activity, controller) = setup();
    let abort = AbortController::new();
    controller.handle(&obj(json!({ "op": "admit", "label": "Typing in “Search”" })), &ctx(&abort)).await;
    let watch_abort = Arc::new(AbortController::new());
    let watch_ctx = ctx(&watch_abort);
    let ctrl = Arc::clone(&controller);
    let watch = tokio::spawn(async move { ctrl.handle(&obj(json!({ "op": "watch" })), &watch_ctx).await });
    tokio::time::sleep(Duration::from_millis(5)).await;
    watch_abort.abort();
    assert_eq!(watch.await.unwrap(), Value::from(json!({ "ok": true, "ended": true })));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!controller.get().acting);
    assert!(activity.lock().unwrap().get().is_none());

    let ctrl = Arc::clone(&controller);
    let confirm = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "confirm", "label": "Press “Sign out”" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Other”" })), &ctx(&abort)).await;
    assert!(matches!(activity.lock().unwrap().get(), Some(LiveActivity::Confirm { .. })));
    controller.reset();
    assert_eq!(confirm.await.unwrap(), Value::from(json!({ "ok": true, "confirmed": false, "reason": "cancelled" })));
    assert!(activity.lock().unwrap().get().is_none(), "a session that ends leaves nothing on the ribbon");
    controller.dispose();
}

/// ts: the user's input between Live's steps takes over until they speak; before Live acts it changes nothing
#[tokio::test]
async fn the_users_input_between_lives_steps_takes_over_until_they_speak_before_live_acts_it_changes_nothing() {
    let (bus, _activity, controller) = setup();
    let abort = AbortController::new();
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("a".to_owned()),
        is_trusted: true,
        answers_confirmation: false,
    });
    controller.user_input(LiveAppControlInputEvent {
        event_type: "pointerdown".to_owned(),
        key: None,
        is_trusted: true,
        answers_confirmation: false,
    });
    assert_eq!(
        controller
            .handle(&obj(json!({ "op": "admit", "label": "Pressing “Settings”" })), &ctx(&abort))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    let watch_abort = Arc::new(AbortController::new());
    let watch_ctx = ctx(&watch_abort);
    let ctrl = Arc::clone(&controller);
    let watch = tokio::spawn(async move { ctrl.handle(&obj(json!({ "op": "watch" })), &watch_ctx).await });
    tokio::time::sleep(Duration::from_millis(5)).await;
    watch_abort.abort();
    let _ = watch.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!controller.get().acting, "between steps no outline shows");
    controller.user_input(LiveAppControlInputEvent {
        event_type: "wheel".to_owned(),
        key: None,
        is_trusted: true,
        answers_confirmation: false,
    });
    let refused = controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Save”" })), &ctx(&abort)).await;
    assert_eq!(refused.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("taken_over"));
    bus.publish_voice_input("ok, carry on", None);
    assert_eq!(
        controller
            .handle(&obj(json!({ "op": "admit", "label": "Pressing “Save”" })), &ctx(&abort))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    controller.dispose();
}

/// ts: while Live waits for an OK, the user's own click, scroll, touch or key elsewhere refuses it and takes over
#[tokio::test]
async fn while_live_waits_for_an_ok_the_users_own_click_scroll_touch_or_key_elsewhere_refuses_it_and_takes_over() {
    let inputs = vec![
        LiveAppControlInputEvent {
            event_type: "pointerdown".to_owned(),
            is_trusted: true,
            key: None,
            answers_confirmation: false,
        },
        LiveAppControlInputEvent {
            event_type: "wheel".to_owned(),
            is_trusted: true,
            key: None,
            answers_confirmation: false,
        },
        LiveAppControlInputEvent {
            event_type: "touchstart".to_owned(),
            is_trusted: true,
            key: None,
            answers_confirmation: false,
        },
        LiveAppControlInputEvent {
            event_type: "keydown".to_owned(),
            is_trusted: true,
            key: Some("Enter".to_owned()),
            answers_confirmation: false,
        },
        LiveAppControlInputEvent {
            event_type: "keydown".to_owned(),
            is_trusted: true,
            key: Some("Backspace".to_owned()),
            answers_confirmation: false,
        },
    ];
    for input in inputs {
        let (bus, activity, controller) = setup();
        let ctrl = Arc::clone(&controller);
        let answer = tokio::spawn(async move {
            let abort = AbortController::new();
            ctrl.handle(&obj(json!({ "op": "confirm", "label": "Delete chat? — “Delete”" })), &ctx(&abort)).await
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        controller.user_input(input);
        assert_eq!(
            answer.await.unwrap(),
            Value::from(json!({ "ok": true, "confirmed": false, "reason": "taken_over" }))
        );
        assert!(activity.lock().unwrap().get().is_none(), "the question leaves the ribbon");
        let abort = AbortController::new();
        let refused =
            controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Delete”" })), &ctx(&abort)).await;
        assert_eq!(refused.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("taken_over"));
        bus.publish_voice_input("ok, go on", None);
        assert_eq!(
            controller
                .handle(&obj(json!({ "op": "admit", "label": "Pressing “Delete”" })), &ctx(&abort))
                .await
                .get("ok")
                .and_then(Value::as_bool),
            Some(true)
        );
        controller.dispose();
    }
}

/// ts: while Live waits for an OK, Escape refuses it and takes over too
#[tokio::test]
async fn while_live_waits_for_an_ok_escape_refuses_it_and_takes_over_too() {
    let (_bus, _activity, controller) = setup();
    let ctrl = Arc::clone(&controller);
    let answer = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "confirm", "label": "Press “Sign out”" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("Escape".to_owned()),
        is_trusted: true,
        answers_confirmation: false,
    });
    assert_eq!(answer.await.unwrap(), Value::from(json!({ "ok": true, "confirmed": false, "reason": "cancelled" })));
    let abort = AbortController::new();
    let refused = controller.handle(&obj(json!({ "op": "admit", "label": "Pressing “Sign out”" })), &ctx(&abort)).await;
    assert_eq!(refused.get("error").and_then(|e| e.get("code")).and_then(Value::as_str), Some("taken_over"));
    controller.dispose();
}

/// ts: pressing or keying the ribbon's Confirm or Cancel answers it; Tab to reach them and Live's own events change nothing
#[tokio::test]
async fn pressing_or_keying_the_ribbons_confirm_or_cancel_answers_it_tab_to_reach_them_and_lives_own_events_change_nothing()
 {
    let (_bus, activity, controller) = setup();
    let ctrl = Arc::clone(&controller);
    let answer = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "confirm", "label": "Delete chat? — “Delete”" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("Tab".to_owned()),
        is_trusted: true,
        answers_confirmation: false,
    });
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("Shift".to_owned()),
        is_trusted: true,
        answers_confirmation: false,
    });
    controller.user_input(LiveAppControlInputEvent {
        event_type: "pointerdown".to_owned(),
        key: None,
        is_trusted: false,
        answers_confirmation: false,
    });
    controller.user_input(LiveAppControlInputEvent {
        event_type: "pointerdown".to_owned(),
        key: None,
        is_trusted: true,
        answers_confirmation: true,
    });
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some("Enter".to_owned()),
        is_trusted: true,
        answers_confirmation: true,
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!answer.is_finished(), "still waiting for the answer");
    let confirm_cb = match activity.lock().unwrap().get() {
        Some(LiveActivity::Confirm { confirm, .. }) => Arc::clone(confirm),
        _ => panic!("expected confirm"),
    };
    confirm_cb();
    assert_eq!(answer.await.unwrap(), Value::from(json!({ "ok": true, "confirmed": true, "reason": "confirmed" })));

    let ctrl = Arc::clone(&controller);
    let second = tokio::spawn(async move {
        let abort = AbortController::new();
        ctrl.handle(&obj(json!({ "op": "confirm", "label": "Press “Sign out”" })), &ctx(&abort)).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    controller.user_input(LiveAppControlInputEvent {
        event_type: "keydown".to_owned(),
        key: Some(" ".to_owned()),
        is_trusted: true,
        answers_confirmation: true,
    });
    let cancel_cb = match activity.lock().unwrap().get() {
        Some(LiveActivity::Confirm { cancel, .. }) => Arc::clone(cancel),
        _ => panic!("expected confirm"),
    };
    cancel_cb();
    assert_eq!(second.await.unwrap(), Value::from(json!({ "ok": true, "confirmed": false, "reason": "cancelled" })));
    let abort = AbortController::new();
    assert_eq!(
        controller
            .handle(&obj(json!({ "op": "admit", "label": "Pressing “Other”" })), &ctx(&abort))
            .await
            .get("ok")
            .and_then(Value::as_bool),
        Some(true),
        "Cancel is an answer, not a take-over"
    );
    controller.dispose();
}
