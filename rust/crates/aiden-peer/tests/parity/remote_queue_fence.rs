//! port-of: renderer/lib/hosts/remote-queue-fence.test.ts

use aiden_peer::hosts::remote_queue_fence::{
    REMOTE_QUEUE_FENCE_STALL_MS, RemoteQueueFence, RemoteQueueFenceRun, RemoteQueueFenceStore, RemoteQueueFenceView,
    remote_queue_fence_holds,
};

fn fence() -> RemoteQueueFence {
    RemoteQueueFence { run_id: Some("run-b".to_owned()), since: 1_000 }
}

fn view() -> RemoteQueueFenceView {
    RemoteQueueFenceView { run: None, host_run_state: None, now: 2_000 }
}

/// ts: an accepted turn whose run this Mac hasn't seen settle still holds the queue
#[test]
fn an_accepted_turn_whose_run_this_mac_hasnt_seen_settle_still_holds_the_queue() {
    let f = fence();
    assert!(remote_queue_fence_holds(Some(&f), &view()));
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView { run: Some(RemoteQueueFenceRun { run_id: None, ended: false }), ..view() }
    ));
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView {
            run: Some(RemoteQueueFenceRun { run_id: Some("run-a".to_owned()), ended: true }),
            ..view()
        }
    ));
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView { host_run_state: Some("working".to_owned()), ..view() }
    ));
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView { host_run_state: Some("needs_approval".to_owned()), ..view() }
    ));
}

/// ts: the fence lifts on news about that very run settling
#[test]
fn the_fence_lifts_on_news_about_that_very_run_settling() {
    let f = fence();
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView {
            run: Some(RemoteQueueFenceRun { run_id: Some("run-b".to_owned()), ended: false }),
            ..view()
        }
    ));
    assert!(!remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView {
            run: Some(RemoteQueueFenceRun { run_id: Some("run-b".to_owned()), ended: true }),
            ..view()
        }
    ));
    for state in ["done", "failed", "cancelled"] {
        assert!(!remote_queue_fence_holds(
            Some(&f),
            &RemoteQueueFenceView { host_run_state: Some(state.to_owned()), ..view() }
        ));
    }
}

/// ts: a run never heard from stops holding the queue after the stall window
#[test]
fn a_run_never_heard_from_stops_holding_the_queue_after_the_stall_window() {
    let f = fence();
    assert!(remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView { now: f.since + REMOTE_QUEUE_FENCE_STALL_MS - 1, ..view() }
    ));
    assert!(!remote_queue_fence_holds(
        Some(&f),
        &RemoteQueueFenceView { now: f.since + REMOTE_QUEUE_FENCE_STALL_MS, ..view() }
    ));
    assert!(!remote_queue_fence_holds(None, &view()));
}

/// ts: the fence belongs to the host and chat, not to a pane
#[test]
fn the_fence_belongs_to_the_host_and_chat_not_to_a_pane() {
    let store = RemoteQueueFenceStore::new();
    let f = fence();
    store.set("host-b:chat-1", Some(f.clone()));
    assert_eq!(store.get("host-b:chat-1"), Some(f));
    assert_eq!(store.get("host-b:chat-2"), None);
    store.set("host-b:chat-1", None);
    assert_eq!(store.get("host-b:chat-1"), None);
}

/// ts: any turn the host accepts fences its chat's queue, and one it didn't confirm leaves it open
#[tokio::test]
async fn any_turn_the_host_accepts_fences_its_chats_queue_and_one_it_didnt_confirm_leaves_it_open() {
    let store = RemoteQueueFenceStore::new();
    let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
    let store_c = store.clone();
    let task = tokio::spawn(async move {
        store_c
            .send_fenced_turn(Some("host-b:chat-9"), || async move { Ok::<_, String>(rx.await.unwrap()) }, || 4_000)
            .await
    });
    tokio::task::yield_now().await;
    assert!(remote_queue_fence_holds(
        store.get("host-b:chat-9").as_ref(),
        &RemoteQueueFenceView { now: 4_001, ..view() }
    ));
    tx.send(Some("run-first".to_owned())).unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(store.get("host-b:chat-9").and_then(|f| f.run_id), Some("run-first".to_owned()));

    store
        .send_fenced_turn(Some("host-b:chat-9"), || async { Ok::<_, String>(Some("run-typed".to_owned())) }, || 5_000)
        .await
        .unwrap();
    assert_eq!(
        store.get("host-b:chat-9"),
        Some(RemoteQueueFence { run_id: Some("run-typed".to_owned()), since: 5_000 })
    );

    store
        .send_fenced_turn(Some("host-b:chat-9"), || async { Ok::<_, String>(Some("run-retry".to_owned())) }, || 6_000)
        .await
        .unwrap();
    assert_eq!(store.get("host-b:chat-9").and_then(|f| f.run_id), Some("run-retry".to_owned()));

    store.set("host-b:chat-9", None);
    store.send_fenced_turn(Some("host-b:chat-9"), || async { Ok::<_, String>(None) }, || 7_000).await.unwrap();
    assert_eq!(store.get("host-b:chat-9"), None);

    let err = store
        .send_fenced_turn(Some("host-b:chat-9"), || async { Err::<Option<String>, _>("refused".to_owned()) }, || 8_000)
        .await;
    assert!(err.is_err());
    assert_eq!(store.get("host-b:chat-9"), None);
}

/// ts: a refused attempt puts back the fence of the turn accepted before it
#[tokio::test]
async fn a_refused_attempt_puts_back_the_fence_of_the_turn_accepted_before_it() {
    let store = RemoteQueueFenceStore::new();
    store
        .send_fenced_turn(Some("host-b:chat-8"), || async { Ok::<_, String>(Some("run-a".to_owned())) }, || 1_000)
        .await
        .unwrap();
    let err = store
        .send_fenced_turn(
            Some("host-b:chat-8"),
            || async { Err::<Option<String>, _>("turn_already_active".to_owned()) },
            || 1_500,
        )
        .await;
    assert!(err.is_err());
    assert_eq!(store.get("host-b:chat-8"), Some(RemoteQueueFence { run_id: Some("run-a".to_owned()), since: 1_000 }));
    store.send_fenced_turn(Some("host-b:chat-8"), || async { Ok::<_, String>(None) }, || 1_600).await.unwrap();
    assert_eq!(store.get("host-b:chat-8").and_then(|f| f.run_id), Some("run-a".to_owned()));
}
