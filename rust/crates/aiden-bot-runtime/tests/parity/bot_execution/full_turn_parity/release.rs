//! The execution service keeps every open Bot's tools, and those tools ran through the service.

use super::*;

mod session;

/// A service that kept itself this way kept the app's stores too, for each time Aiden closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shut_down_service_is_freed_after_its_tools_ran() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    transport.push_msg(make_tool_msg("note", json!({})));
    transport.push_msg(make_msg("done", 0.01, StopReason::Stop));
    let port = TestPort::new(Arc::clone(&transport), None);
    let kept = Arc::downgrade(&port);
    let mut options = base_options(dir.path().join("session.sqlite"), port);
    options.tools = Some(Arc::new(|| {
        Box::pin(async {
            vec![BotExecutionTool {
                name: "note".to_owned(),
                replay: ToolReplay::Safe,
                execute: Arc::new(|_, _, _| Box::pin(async { Ok("noted".to_owned()) })),
            }]
        })
    }));
    let session = BotExecutionSession::open(options).await.unwrap();
    let sent = session.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
    let outcome = session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(matches!(&outcome, BotExecutionReplyOutcome::Completed { text } if text == "done"), "{outcome:?}");

    session.shutdown().await;
    drop(session);
    wait_for(|| kept.upgrade().is_none(), "the service to be freed").await;
}
