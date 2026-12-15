//! port-of: renderer/components/assistant/use-live-chat-voice-approvals.test.tsx

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_live::live_activity::LiveActivityStore;
use aiden_live::live_chat_approvals::{
    ApprovalDecision, ApprovalPrompt, LiveApprovalVoiceHint, LiveChatApprovalDecide, LiveChatApprovalsSnapshot,
    LiveChatApprovalsStore, LiveChatVoiceApprovals, LiveChatVoiceApprovalsDependencies,
};
use aiden_live::live_open_chat::{LiveOpenChatSnapshot, LiveOpenChatStore};
use aiden_live::live_session_bus::{
    BoxFuture, LiveNoteOptions, LiveRendererToolResult, LiveSessionBus, LiveSessionTransport,
};

struct OkTransport;

impl LiveSessionTransport for OkTransport {
    fn tool_result(&self, _: String, _: String, _: LiveRendererToolResult) -> BoxFuture<bool> {
        Box::pin(async { true })
    }
    fn note(&self, _: String, _: String, _: LiveNoteOptions) -> BoxFuture<bool> {
        Box::pin(async { true })
    }
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
}

/// ts: approvals left in state from the previous chat are never published under the next chat
#[test]
fn approvals_left_in_state_from_the_previous_chat_are_never_published_under_the_next_chat() {
    let mut store = LiveChatApprovalsStore::new();
    let decide: LiveChatApprovalDecide = Arc::new(|_, _| Box::pin(async { Ok(()) }));
    let first = vec![ApprovalPrompt::run_tests()];

    store.publish(
        1,
        LiveChatApprovalsSnapshot { chat_id: "c1".into(), approvals: first.clone(), decide: Arc::clone(&decide) },
    );
    assert_eq!(store.get().map(|s| s.chat_id.as_str()), Some("c1"));
    assert_eq!(store.get().unwrap().approvals.iter().map(|p| p.approval_id.as_str()).collect::<Vec<_>>(), vec!["a1"]);

    // Switching to c2 publishes empty approvals until c2's own list arrives.
    store.publish(
        1,
        LiveChatApprovalsSnapshot { chat_id: "c2".into(), approvals: Vec::new(), decide: Arc::clone(&decide) },
    );
    assert_eq!(store.get().map(|s| s.chat_id.as_str()), Some("c2"));
    assert!(store.get().unwrap().approvals.is_empty());

    let mut b1 = ApprovalPrompt::run_tests();
    b1.approval_id = "b1".into();
    store.publish(1, LiveChatApprovalsSnapshot { chat_id: "c2".into(), approvals: vec![b1], decide });
    assert_eq!(store.get().unwrap().approvals.iter().map(|p| p.approval_id.as_str()).collect::<Vec<_>>(), vec!["b1"]);

    store.clear(1);
    assert!(store.get().is_none());
}

/// ts: a decide published for one chat refuses once the pane shows another chat
#[tokio::test]
async fn a_decide_published_for_one_chat_refuses_once_the_pane_shows_another_chat() {
    let mut store = LiveChatApprovalsStore::new();
    let current_chat = Arc::new(Mutex::new("c1".to_owned()));
    let answered = Arc::new(Mutex::new(Vec::<String>::new()));

    let make_decide = |chat: &str| -> LiveChatApprovalDecide {
        let bound = chat.to_owned();
        let cur = Arc::clone(&current_chat);
        let ans = Arc::clone(&answered);
        Arc::new(move |prompt, _decision| {
            let bound = bound.clone();
            let cur = Arc::clone(&cur);
            let ans = Arc::clone(&ans);
            Box::pin(async move {
                if *cur.lock().unwrap() != bound {
                    return Err("chat switched".to_owned());
                }
                ans.lock().unwrap().push(format!("{bound}:{}", prompt.approval_id));
                Ok(())
            })
        })
    };

    store.publish(
        1,
        LiveChatApprovalsSnapshot {
            chat_id: "c1".into(),
            approvals: vec![ApprovalPrompt::run_tests()],
            decide: make_decide("c1"),
        },
    );
    let c1_decide = Arc::clone(&store.get().unwrap().decide);

    *current_chat.lock().unwrap() = "c2".to_owned();
    store.publish(
        1,
        LiveChatApprovalsSnapshot {
            chat_id: "c2".into(),
            approvals: vec![ApprovalPrompt::run_tests()],
            decide: make_decide("c2"),
        },
    );

    assert!(c1_decide(ApprovalPrompt::run_tests(), ApprovalDecision::Allow).await.is_err());
    assert!(answered.lock().unwrap().is_empty());

    let c2_decide = Arc::clone(&store.get().unwrap().decide);
    c2_decide(ApprovalPrompt::run_tests(), ApprovalDecision::Deny).await.unwrap();
    assert_eq!(*answered.lock().unwrap(), vec!["c2:a1"]);
}

/// ts: a spoken allow sends the same chat:approve as tapping Allow once
#[tokio::test]
async fn a_spoken_allow_sends_the_same_chat_approve_as_tapping_allow_once() {
    let run_pane = |by_voice: bool| async move {
        let bus = LiveSessionBus::new();
        let open_chat = Arc::new(Mutex::new(LiveOpenChatStore::new()));
        let store = Arc::new(Mutex::new(LiveChatApprovalsStore::new()));
        let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
        let calls = Arc::new(Mutex::new(Vec::<(String, ApprovalDecision)>::new()));
        let controller = LiveChatVoiceApprovals::new(LiveChatVoiceApprovalsDependencies {
            bus: bus.clone(),
            open_chat: Arc::clone(&open_chat),
            approvals: Arc::clone(&store),
            activity,
            schedule: Some(Arc::new(|run, _ms| {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    run();
                });
                Arc::new(|| {})
            })),
        });
        controller.set_enabled(true);
        let _stop = controller.start();
        bus.set_session(Some("s1".into()), Some(Arc::new(OkTransport)));
        open_chat.lock().unwrap().publish(
            1,
            LiveOpenChatSnapshot {
                chat_id: "c1".into(),
                title: "Fix login".into(),
                workspace_id: None,
                busy: true,
                stream_id: Some("s".into()),
            },
        );
        let c = Arc::clone(&calls);
        let s_clone = Arc::clone(&store);
        let decide: LiveChatApprovalDecide = Arc::new(move |prompt, decision| {
            c.lock().unwrap().push((prompt.approval_id, decision));
            let s_clone = Arc::clone(&s_clone);
            Box::pin(async move {
                s_clone.lock().unwrap().clear(1);
                Ok(())
            })
        });
        store.lock().unwrap().publish(
            1,
            LiveChatApprovalsSnapshot {
                chat_id: "c1".into(),
                approvals: vec![ApprovalPrompt::run_tests()],
                decide: Arc::clone(&decide),
            },
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(controller.voice_hint(Some("a1")), Some(LiveApprovalVoiceHint::Voice));
        if by_voice {
            bus.publish_voice_input("permitir", None);
        } else {
            decide(ApprovalPrompt::run_tests(), ApprovalDecision::Allow).await.unwrap();
        }
        settle().await;
        calls.lock().unwrap().clone()
    };

    let by_tap = run_pane(false).await;
    let by_voice = run_pane(true).await;
    assert_eq!(by_voice, by_tap);
    assert_eq!(by_tap, vec![("a1".to_owned(), ApprovalDecision::Allow)]);
}

/// ts: with the switch off the card shows no voice hint and speech does nothing
#[tokio::test]
async fn with_the_switch_off_the_card_shows_no_voice_hint_and_speech_does_nothing() {
    let bus = LiveSessionBus::new();
    let open_chat = Arc::new(Mutex::new(LiveOpenChatStore::new()));
    let store = Arc::new(Mutex::new(LiveChatApprovalsStore::new()));
    let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
    let calls = Arc::new(Mutex::new(Vec::<(String, ApprovalDecision)>::new()));
    let controller = LiveChatVoiceApprovals::new(LiveChatVoiceApprovalsDependencies {
        bus: bus.clone(),
        open_chat: Arc::clone(&open_chat),
        approvals: Arc::clone(&store),
        activity,
        schedule: Some(Arc::new(|run, _ms| {
            tokio::spawn(async move {
                run();
            });
            Arc::new(|| {})
        })),
    });
    controller.set_enabled(false);
    let _stop = controller.start();
    bus.set_session(Some("s1".into()), Some(Arc::new(OkTransport)));
    open_chat.lock().unwrap().publish(
        1,
        LiveOpenChatSnapshot {
            chat_id: "c1".into(),
            title: "Fix login".into(),
            workspace_id: None,
            busy: true,
            stream_id: Some("s".into()),
        },
    );
    let c = Arc::clone(&calls);
    let decide: LiveChatApprovalDecide = Arc::new(move |prompt, decision| {
        c.lock().unwrap().push((prompt.approval_id, decision));
        Box::pin(async { Ok(()) })
    });
    store.lock().unwrap().publish(
        1,
        LiveChatApprovalsSnapshot { chat_id: "c1".into(), approvals: vec![ApprovalPrompt::run_tests()], decide },
    );
    settle().await;
    assert_eq!(controller.voice_hint(Some("a1")), None);
    bus.publish_voice_input("allow", None);
    settle().await;
    assert!(calls.lock().unwrap().is_empty());
}
