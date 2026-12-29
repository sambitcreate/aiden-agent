//! Requests that go again after a passing failure (`HarnessSettings.retry`, pi-durable `generation.js:670-677`).

use super::*;

/// rust-only: with counted costs, a request that failed and is paid for goes again as a request of its
/// own (`harness-host.ts:55-58`), counted by itself, and the tool that ran before it does not run again.
/// When no try is left, the failure is the answer
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_request_goes_again_and_the_call_before_it_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let spending = make_spending(Arc::new(Mutex::new(SpendingDocument::default())), 5.0, 5.0);
    let transport = ScriptedTransport::new();
    let port = TestPort::new(Arc::clone(&transport), Some(spending));
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ran);
    let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
    opts.retry_enabled = true;
    opts.tools = Some(Arc::new(move || {
        let counted = Arc::clone(&counted);
        Box::pin(async move {
            vec![BotExecutionTool {
                name: "hold".to_owned(),
                replay: ToolReplay::Safe,
                execute: Arc::new(move |_, _, _| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { Ok("done".to_owned()) })
                }),
            }]
        })
    }));
    let failed = || {
        let mut failed = make_msg("", 0.0, StopReason::Error);
        failed.error_message = Some("502 Bad Gateway".to_owned());
        failed.usage = usage_with_cost(0.25);
        failed
    };
    transport.push_msg(make_tool_msg("hold", json!({})));
    transport.push_msg(failed());
    transport.push_msg(make_msg("Done.", 0.01, StopReason::Stop));
    let session = BotExecutionSession::open(opts).await.unwrap();
    let sent = session.send(BotExecutionSendInput::new("A", "work")).await.unwrap();
    let outcome = session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(matches!(outcome, BotExecutionReplyOutcome::Completed { .. }), "{outcome:?}");
    assert_eq!((transport.calls().len(), ran.load(Ordering::SeqCst)), (3, 1));
    let paid: HashSet<String> = port.charges.lock().unwrap().iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(paid.len(), 3, "each request is counted once");

    transport.push_msg(failed());
    transport.push_msg(failed());
    let sent = session.send(BotExecutionSendInput::new("B", "again")).await.unwrap();
    let outcome = session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(
        matches!(&outcome, BotExecutionReplyOutcome::Failed { detail, .. } if detail.as_deref() == Some("502 Bad Gateway")),
        "{outcome:?}"
    );
    assert_eq!(transport.calls().len(), 5);
    session.shutdown().await;
}
