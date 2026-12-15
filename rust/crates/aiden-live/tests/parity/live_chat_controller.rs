//! port-of: renderer/main/live-chat-controller.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_live::live_chat_controller::{
    ASSISTANT_WORKSPACE_ID, ChatRunInputAdmissionResult, ChatSurfaceInput, LiveChatControlRegistry, LiveChatController,
    LiveChatPaneState, LiveChatReadSnapshot, create_live_chat_controller, live_chat_reachable, stop_for_live,
};
use aiden_live::live_chat_tools::{LiveChatReadMessage, LiveChatRole, LiveChatSendMode, LiveChatTranscriptMessage};

struct PaneHarness {
    controller: Arc<dyn LiveChatController>,
    calls: Arc<Mutex<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
    steer_receipt: Arc<Mutex<Option<ChatRunInputAdmissionResult>>>,
}

fn pane(configure: impl FnOnce(&mut LiveChatPaneState)) -> PaneHarness {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let steer_receipt = Arc::new(Mutex::new(Some(ChatRunInputAdmissionResult {
        admitted: true,
        committed: true,
        reason: None,
        message_id: Some("m1".to_owned()),
    })));
    let c1 = Arc::clone(&calls);
    let c2 = Arc::clone(&calls);
    let c3 = Arc::clone(&calls);
    let c4 = Arc::clone(&calls);
    let e1 = Arc::clone(&errors);
    let sr = Arc::clone(&steer_receipt);
    let mut state = LiveChatPaneState {
        reachable: true,
        chat_id: "chat-1".to_owned(),
        workspace_id: Some("ws-1".to_owned()),
        is_draft: false,
        title: "Fix login".to_owned(),
        messages: vec![
            LiveChatTranscriptMessage {
                role: LiveChatRole::User,
                content: "Fix the login bug".to_owned(),
                ..Default::default()
            },
            LiveChatTranscriptMessage {
                role: LiveChatRole::Assistant,
                content: "Fixed it.".to_owned(),
                ..Default::default()
            },
        ],
        busy: false,
        steer_available: false,
        queue_available: true,
        has_queued: false,
        queue_paused: false,
        ready: true,
        first_sending: false,
        waiting_for_approval: false,
        send: Arc::new(move |text| {
            c1.lock().unwrap().push(format!("send:{text}"));
            Box::pin(async { Ok(()) })
        }),
        queue: Arc::new(move |text| {
            c2.lock().unwrap().push(format!("queue:{text}"));
            Box::pin(async { Ok(()) })
        }),
        steer: Arc::new(move |text| {
            c3.lock().unwrap().push(format!("steer:{text}"));
            let receipt = sr.lock().unwrap().clone();
            Box::pin(async move { Ok(receipt) })
        }),
        stop: Arc::new(move || {
            c4.lock().unwrap().push("stop".to_owned());
            true
        }),
        show_error: Arc::new(move |msg| e1.lock().unwrap().push(msg)),
    };
    configure(&mut state);
    let controller = create_live_chat_controller(move || state.clone());
    PaneHarness { controller, calls, errors, steer_receipt }
}

fn err_code(val: &Value) -> &str {
    val.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("")
}

fn err_msg(val: &Value) -> &str {
    val.get("error").and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or("")
}

/// ts: auto sends now in an idle chat through the composer's send
#[tokio::test]
async fn auto_sends_now_in_an_idle_chat_through_the_composers_send() {
    let h = pane(|_| {});
    assert_eq!(
        h.controller.send("Also check the reset page".to_owned(), LiveChatSendMode::Auto).await,
        Value::from(json!({ "ok": true, "status": "sent", "title": "Fix login" }))
    );
    assert_eq!(*h.calls.lock().unwrap(), vec!["send:Also check the reset page"]);
}

/// ts: auto steers a working chat and reports what the run did with it
#[tokio::test]
async fn auto_steers_a_working_chat_and_reports_what_the_run_did_with_it() {
    let working = pane(|s| {
        s.busy = true;
        s.steer_available = true;
    });
    assert_eq!(
        working
            .controller
            .send("Use staging".to_owned(), LiveChatSendMode::Auto)
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("steered")
    );
    assert_eq!(*working.calls.lock().unwrap(), vec!["steer:Use staging"]);

    *working.steer_receipt.lock().unwrap() = Some(ChatRunInputAdmissionResult {
        admitted: false,
        committed: true,
        reason: Some("run_not_active".to_owned()),
        message_id: Some("m2".to_owned()),
    });
    assert_eq!(
        working
            .controller
            .send("Too late".to_owned(), LiveChatSendMode::Steer)
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("saved_not_read")
    );

    *working.steer_receipt.lock().unwrap() = Some(ChatRunInputAdmissionResult {
        admitted: false,
        committed: true,
        reason: Some("invalid".to_owned()),
        message_id: Some("m3".to_owned()),
    });
    let hook_refused = working.controller.send("Blocked words".to_owned(), LiveChatSendMode::Steer).await;
    assert_eq!(hook_refused.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(err_code(&hook_refused), "hook_blocked");

    *working.steer_receipt.lock().unwrap() = Some(ChatRunInputAdmissionResult {
        admitted: false,
        committed: false,
        reason: Some("capacity".to_owned()),
        message_id: None,
    });
    let refused = working.controller.send("More".to_owned(), LiveChatSendMode::Steer).await;
    assert_eq!(refused.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(err_code(&refused), "steer_rejected");

    *working.steer_receipt.lock().unwrap() = None;
    let ended = working.controller.send("Ended".to_owned(), LiveChatSendMode::Steer).await;
    assert_eq!(err_code(&ended), "cannot_steer");
}

/// ts: a chat that isn't ready, or whose first message is saving, sends nothing
#[tokio::test]
async fn a_chat_that_isnt_ready_or_whose_first_message_is_saving_sends_nothing() {
    let not_ready = pane(|s| s.ready = false);
    assert_eq!(
        not_ready.controller.send("Hello".to_owned(), LiveChatSendMode::Auto).await.get("ok").and_then(Value::as_bool),
        Some(false)
    );
    assert!(not_ready.calls.lock().unwrap().is_empty());

    let saving = pane(|s| s.first_sending = true);
    assert_eq!(
        saving.controller.send("Hello".to_owned(), LiveChatSendMode::Auto).await.get("ok").and_then(Value::as_bool),
        Some(false)
    );
    assert!(saving.calls.lock().unwrap().is_empty());
}

/// ts: a send that fails is reported with a fixed message and shown in the window
#[tokio::test]
async fn a_send_that_fails_is_reported_with_a_fixed_message_and_shown_in_the_window() {
    let h = pane(|s| {
        s.send = Arc::new(|_| {
            Box::pin(async { Err("Wait for the previous response to finish saving before sending again.".to_owned()) })
        });
    });
    assert_eq!(
        h.controller.send("Hello".to_owned(), LiveChatSendMode::Auto).await,
        Value::from(
            json!({ "ok": false, "error": { "code": "send_failed", "message": "Aiden couldn't send the message." } })
        )
    );
    assert_eq!(
        *h.errors.lock().unwrap(),
        vec!["Wait for the previous response to finish saving before sending again."]
    );
}

/// ts: queue mode on a working chat queues behind the reply
#[tokio::test]
async fn queue_mode_on_a_working_chat_queues_behind_the_reply() {
    let h = pane(|s| {
        s.busy = true;
        s.steer_available = true;
    });
    assert_eq!(
        h.controller
            .send("After that, run lint".to_owned(), LiveChatSendMode::Queue)
            .await
            .get("status")
            .and_then(Value::as_str),
        Some("queued")
    );
    assert_eq!(*h.calls.lock().unwrap(), vec!["queue:After that, run lint"]);
}

/// ts: stop is the composer's Stop, and says when nothing is running
#[test]
fn stop_is_the_composers_stop_and_says_when_nothing_is_running() {
    let idle = pane(|_| {});
    assert_eq!(err_code(&idle.controller.stop()), "nothing_running");
    assert!(idle.calls.lock().unwrap().is_empty());

    let working = pane(|s| s.busy = true);
    assert_eq!(
        working.controller.stop(),
        Value::from(json!({ "ok": true, "status": "stopping", "title": "Fix login" }))
    );
    assert_eq!(*working.calls.lock().unwrap(), vec!["stop"]);

    let queued = pane(|s| {
        s.busy = true;
        s.has_queued = true;
    });
    assert_eq!(
        queued.controller.stop(),
        Value::from(json!({ "ok": true, "status": "stopping", "title": "Fix login", "queuePaused": true }))
    );

    let starting = pane(|s| {
        s.busy = true;
        s.stop = Arc::new(|| false);
    });
    assert_eq!(err_code(&starting.controller.stop()), "cannot_stop");
}

/// ts: read reports title, busy, a waiting approval and the bounded transcript
#[test]
fn read_reports_title_busy_a_waiting_approval_and_the_bounded_transcript() {
    let h = pane(|s| {
        s.busy = true;
        s.waiting_for_approval = true;
    });
    assert_eq!(
        h.controller.read(Some(1)),
        LiveChatReadSnapshot {
            title: "Fix login".to_owned(),
            busy: true,
            waiting_for_approval: true,
            messages: vec![LiveChatReadMessage {
                role: LiveChatRole::Assistant,
                text: "Fixed it.".to_owned(),
                by_voice: false
            }],
            truncated: true,
        }
    );
}

/// ts: Live's Stop pauses the queue only when the composer's Stop really stopped something
#[test]
fn lives_stop_pauses_the_queue_only_when_the_composers_stop_really_stopped_something() {
    for stopped in [true, false] {
        let log = Mutex::new(Vec::<&str>::new());
        let result = stop_for_live(
            || {
                log.lock().unwrap().push("stop");
                stopped
            },
            || log.lock().unwrap().push("stopping"),
            || log.lock().unwrap().push("pause"),
        );
        assert_eq!(result, stopped);
        assert_eq!(*log.lock().unwrap(), if stopped { vec!["stop", "stopping", "pause"] } else { vec!["stop"] });
    }
}

/// ts: a paused queue is never fed: Live refuses instead of leaving the message waiting unseen
#[tokio::test]
async fn a_paused_queue_is_never_fed_live_refuses_instead_of_leaving_the_message_waiting_unseen() {
    let idle_with_queue = pane(|s| {
        s.has_queued = true;
        s.queue_paused = true;
    });
    let result = idle_with_queue.controller.send("Next step".to_owned(), LiveChatSendMode::Auto).await;
    assert_eq!(err_code(&result), "queue_paused");

    let busy = pane(|s| {
        s.busy = true;
        s.queue_paused = true;
    });
    assert_eq!(err_code(&busy.controller.send("Later".to_owned(), LiveChatSendMode::Queue).await), "queue_paused");
    assert!(idle_with_queue.calls.lock().unwrap().is_empty());
    assert!(busy.calls.lock().unwrap().is_empty());

    let idle = pane(|s| s.queue_paused = true);
    assert_eq!(
        idle.controller.send("Hi".to_owned(), LiveChatSendMode::Auto).await.get("status").and_then(Value::as_str),
        Some("sent")
    );
}

/// ts: an unconfirmed send or steer is outcome_unknown, so Live never resends it
#[tokio::test]
async fn an_unconfirmed_send_or_steer_is_outcome_unknown_so_live_never_resends_it() {
    let send = pane(|s| {
        s.send = Arc::new(|_| {
            Box::pin(async {
                Err("Error invoking remote method: AIDEN_APPEND_RECONCILIATION_REQUIRED: Message save status is unknown. Reload Aiden before sending again.".to_owned())
            })
        });
    });
    let sent = send.controller.send("Hello".to_owned(), LiveChatSendMode::Auto).await;
    assert_eq!(err_code(&sent), "outcome_unknown");
    assert!(err_msg(&sent).contains("do not resend"));
    assert_eq!(send.errors.lock().unwrap().len(), 1);

    let steer = pane(|s| {
        s.busy = true;
        s.steer_available = true;
        s.steer = Arc::new(|_| Box::pin(async { Err("lost".to_owned()) }));
    });
    let steered = steer.controller.send("Use staging".to_owned(), LiveChatSendMode::Auto).await;
    assert_eq!(err_code(&steered), "outcome_unknown");
    assert!(err_msg(&steered).contains("couldn't confirm the guidance"));
}

/// ts: only a loaded regular chat is reachable: never Bot, Assistant or feature chats
#[test]
fn only_a_loaded_regular_chat_is_reachable_never_bot_assistant_or_feature_chats() {
    assert!(!live_chat_reachable(None));
    assert!(live_chat_reachable(Some(&ChatSurfaceInput {
        workspace_id: Some("ws-1".to_owned()),
        ..Default::default()
    })));
    assert!(!live_chat_reachable(Some(&ChatSurfaceInput {
        workspace_id: Some("ws-1".to_owned()),
        bot_id: Some("bot-1".to_owned()),
        ..Default::default()
    })));
    assert!(!live_chat_reachable(Some(&ChatSurfaceInput {
        workspace_id: Some(ASSISTANT_WORKSPACE_ID.to_owned()),
        ..Default::default()
    })));
    assert!(!live_chat_reachable(Some(&ChatSurfaceInput {
        workspace_id: Some("ws-1".to_owned()),
        owner: true,
        ..Default::default()
    })));
}

/// ts: the pane registers its controller only while its chat is reachable
#[test]
fn the_pane_registers_its_controller_only_while_its_chat_is_reachable() {
    let registry = LiveChatControlRegistry::new();
    let controller = pane(|_| {}).controller;
    // reachable = false -> not registered
    assert!(registry.current().is_none());
    // reachable = true -> register
    let owner1 = registry.owner();
    let unregister1 = registry.register(owner1, Arc::clone(&controller));
    assert_eq!(registry.current().map(|c| c.chat_id().to_owned()), Some("chat-1".to_owned()));
    // reachable = false -> unregister
    unregister1();
    assert!(registry.current().is_none());
    // reachable = true -> register then unmount -> unregister
    let owner2 = registry.owner();
    let unregister2 = registry.register(owner2, Arc::clone(&controller));
    assert!(registry.current().is_some());
    unregister2();
    assert!(registry.current().is_none());
}
