//! Guidance sent to a Bot that is already answering.

use super::*;

/// rust-only (`main/services/bot-runtime/bot-session-service.ts:1327` refuses it): guidance for a
/// working Bot is bound to its own model choice, so it runs next instead of failing the reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guidance_for_a_working_bot_runs_after_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    let port = TestPort::new(Arc::clone(&transport), None);
    let clocks = BotSubagentReplyClocks::new();
    let entered = Gate::new();
    let finish = Gate::new();
    transport.push_msg(make_tool_msg("subagent", json!({ "text": "First" })));
    transport.push_msg(make_msg("Finished first", 0.01, StopReason::Stop));
    transport.push_msg(make_msg("Took the guidance", 0.01, StopReason::Stop));
    let mut opts = base_options(dir.path().join("session.sqlite"), port);
    opts.clocks = Some(Arc::clone(&clocks));
    opts.build_registry = Some(registry_with_tools(vec![clock_subagent_tool(
        clocks,
        Arc::new(Mutex::new(VecDeque::from([0]))),
        Arc::default(),
        Arc::default(),
        Some((Arc::clone(&entered), Arc::clone(&finish), Arc::new(Mutex::new(None)))),
        None,
    )]));
    let s = BotExecutionSession::open(opts).await.unwrap();
    let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
    entered.wait().await;
    let steer = BotExecutionSendInput { when_busy: Some("steer".to_owned()), ..BotExecutionSendInput::new("B", "B") };
    let b = s.send(steer).await.unwrap();
    finish.release();
    for (sent, expected) in [(a, "Finished first"), (b, "Took the guidance")] {
        let reply = s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
        let BotExecutionReplyOutcome::Completed { text, .. } = reply else { panic!("{expected}: {reply:?}") };
        assert_eq!(text, expected);
    }
    s.shutdown().await;
}
