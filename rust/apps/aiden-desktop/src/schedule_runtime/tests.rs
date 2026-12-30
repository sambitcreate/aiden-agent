use super::list_mcp_events::until_stopped;
use super::*;

/// rust-only: a failed turn's error is kept with the run, goes into the card of a task paused after
/// three of them, and from there to the model. Main keeps it as it is (schedule-service.ts:51-58,
/// .orch/ELECTRON-DEFECTS.md).
#[test]
fn a_failed_turns_error_is_recorded_without_its_credentials() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let ended = |error: &str| {
        let (tx, rx) = oneshot::channel();
        let finish = TurnFinish { content: String::new(), error: Some(error.to_owned()), cancelled: false };
        tx.send(finish).unwrap();
        runtime.block_on(finish_llm(&ScheduledTask::default(), rx, None)).unwrap()
    };
    let failed = ended("The host answered: Authorization: Bearer zq7Wm-invented-41xK");
    assert_eq!(failed.error.as_deref(), Some("The host answered: Authorization: Bearer [redacted]"));
    assert_eq!(failed.result, ScheduledRunResult::Error);
    // What decides "blocked" is the error itself, not what is left of it.
    let refused = ended("password=denied");
    assert_eq!((refused.error.as_deref(), refused.result), (Some("password=[redacted]"), ScheduledRunResult::Blocked));
    let plain = ended("The model reached its output limit.");
    assert_eq!(plain.error.as_deref(), Some("The model reached its output limit."));
}

/// main v0.75's "createListMcpEventsTool queries 6 connected servers with bounded concurrency 4 …, and
/// stops on abort" (mcp-push-events.test.ts:407), its last part: four silent servers end with the Stop,
/// and the other two are never asked.
#[tokio::test]
async fn a_stopped_listing_ends_at_once_and_asks_no_further_server() {
    let signal = aiden_approvals::coordinator::AbortSignal::new();
    let asked = std::cell::RefCell::new(Vec::new());
    let listing = aiden_schedule::server_requests::ask_servers(0..6, async |server| {
        asked.borrow_mut().push(server);
        if asked.borrow().len() == 4 {
            signal.abort();
        }
        std::future::pending::<()>().await;
    });
    assert!(until_stopped(Some(&signal), listing).await.is_none());
    assert_eq!((asked.into_inner(), signal.listener_count()), (vec![0, 1, 2, 3], 0));

    assert_eq!(until_stopped(Some(&signal), std::future::ready(1)).await, None, "stopped before it began");
    let live = aiden_approvals::coordinator::AbortSignal::new();
    assert_eq!(until_stopped(Some(&live), std::future::ready(1)).await, Some(1));
    assert_eq!((until_stopped(None, std::future::ready(2)).await, live.listener_count()), (Some(2), 0));
}
