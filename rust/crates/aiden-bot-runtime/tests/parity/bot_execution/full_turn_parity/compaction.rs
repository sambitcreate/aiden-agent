//! What a Bot's own compaction reads, keeps and says about itself (pi-durable `generation.js:92-108`).

use super::*;

/// Compaction must summarize what was said, and the answer must still see the current message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_summarizes_the_real_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    let port = TestPort::new(Arc::clone(&transport), None);
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    for text in ["They like pears.", "Pears it is."] {
        let bodies = Arc::clone(&bodies);
        transport.push_stream(Arc::new(move |request, _| {
            bodies.lock().unwrap().push(serde_json::to_string(&request.messages).unwrap());
            Box::pin(async move { Ok(make_msg(text, 0.01, StopReason::Stop)) })
        }));
    }
    let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
    opts.compaction = BotExecutionCompactionConfig { enabled: true, ..BotExecutionCompactionConfig::default() };
    let reasons: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = Arc::clone(&reasons);
    opts.before_compact = Some(Arc::new(move |_, reason, _, _| {
        heard.lock().unwrap().push(reason);
        Box::pin(async { Ok(None) })
    }));
    let s = BotExecutionSession::open(opts).await.unwrap();
    for _ in 0..4 {
        s.append_seed_entry("proof.seed", &"I like pears. ".repeat(250)).unwrap();
    }
    let sent = s.send(BotExecutionSendInput::new("A", "Which fruit?")).await.unwrap();
    assert!(matches!(
        s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
        BotExecutionReplyOutcome::Completed { .. }
    ));
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].contains("I like pears."), "the summary request must carry the conversation");
    assert!(!bodies[0].contains("Which fruit?"), "the message being answered is kept, not summarized");
    assert!(bodies[1].contains("Which fruit?"));
    assert!(bodies[1].contains("They like pears."), "the answer must see the summary");
    assert!(!bodies[1].contains("I like pears."), "the answer must not resend what was summarized");
    assert_eq!(*reasons.lock().unwrap(), ["threshold"], "what PreCompact hooks read as aiden_reason");
    s.shutdown().await;
}
