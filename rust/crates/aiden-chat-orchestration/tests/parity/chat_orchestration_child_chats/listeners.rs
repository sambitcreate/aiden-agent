//! `on_changed` may bring the followed run back to the check that called it, as a listener that
//! reads or answers the run does. No TS twin: Node has no lock to hold while it calls.

use std::sync::atomic::AtomicBool;

use super::*;

#[tokio::test]
async fn a_listener_may_touch_the_run_that_told_it() {
    let remote = FakeRemote::new();
    let (services, listener) = (remote.clone(), remote.clone());
    let heard = Arc::new(AtomicUsize::new(0));
    let (count, answered) = (Arc::clone(&heard), AtomicBool::new(false));
    let child_chats = Arc::new(ChildChats::new(ChildChatsDeps {
        services: Arc::new(move || {
            let services: Arc<dyn ChildChatServices> = services.clone();
            Box::pin(async move { Ok(services) })
        }),
        links: Arc::new(ChatLinkStore::new(MemoryLinkStorage::new())),
        lead: Arc::new(|_| {
            Box::pin(async {
                Ok(ChildChatLead {
                    workspace_id: Some("w1".to_owned()),
                    title: "Release prep".to_owned(),
                    ceiling: lead_ceiling(),
                    bot_id: None,
                })
            })
        }),
        place: None,
        answer_in: Arc::new(|| Box::pin(async { "Aiden on Studio".to_owned() })),
        on_run_ended: None,
        discard_worktree: None,
        // Answers the approval at once: the run streams again and tells its watchers.
        on_changed: Some(Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            let run = listener
                .inner
                .lock()
                .unwrap()
                .runs
                .iter()
                .find_map(|(id, run)| (run.state == StreamState::WaitingForApproval).then(|| id.clone()));
            if let Some(run) = run
                && !answered.swap(true, Ordering::SeqCst)
            {
                listener.set_state(&run, StreamState::Streaming);
            }
        })),
        work: None,
        now: Arc::new(|| 1_000),
    }));
    let started = child_chats
        .start(LEAD, "call-1", &[req("Docs", "Update the docs")], ChildChatSendOptions::default())
        .await
        .unwrap();
    let run_id = unwrap_started(&started[0]).1.to_owned();
    let before = heard.load(Ordering::SeqCst);
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        remote.set_state(&run_id, StreamState::WaitingForApproval);
        done.send(()).ok();
    });
    assert!(wait.recv_timeout(Duration::from_secs(5)).is_ok(), "the listener hangs");
    assert_eq!(heard.load(Ordering::SeqCst), before + 2, "it waits, and it goes on");
}
