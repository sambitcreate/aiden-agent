//! A message that is stopped before the Bot takes it.

use aiden_bot_runtime::bot_session_service::SEND_STOPPED;
use aiden_bots::pause_store::BotPauseOrigin;

use super::*;

/// rust-only: Stop and Pause end the wait before an input is accepted, and the Bot takes
/// the next one. Main passes no signal there (bot-tool-sources-main.ts:460)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_wait_before_an_input_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    let port = TestPort::new(Arc::clone(&transport), None);
    let waits = Arc::new(Notify::new());
    let waits_c = Arc::clone(&waits);
    *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, claim, signal, runtime| {
        let waits = Arc::clone(&waits_c);
        Box::pin(async move {
            if claim.request_id != "A" {
                return Ok(runtime);
            }
            waits.notify_one();
            signal.cancelled().await;
            Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "aborted"))
        })
    }));
    let s =
        BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port))).await.unwrap();
    let service = s.service.session().clone();
    let bot_id = s.bot_id.clone();
    let input = || BotExecutionSendInput::new("A", "A").into_send_input();
    let (sent, ()) = tokio::join!(service.try_send(&bot_id, input()), async {
        waits.notified().await;
        service.stop(&bot_id).await.unwrap();
    });
    assert_eq!(sent.unwrap_err().message, SEND_STOPPED);
    assert!(s.submission_for_request("A").unwrap().is_none());

    transport.push_msg(make_msg("B final", 0.01, StopReason::Stop));
    let next = s.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
    let outcome = s.await_reply(&next.submission_id, BotSignal::new()).await.unwrap();
    assert!(matches!(outcome, BotExecutionReplyOutcome::Completed { .. }));

    let (sent, ()) = tokio::join!(service.try_send(&bot_id, input()), async {
        waits.notified().await;
        service.pause(&bot_id, BotPauseOrigin::Mac).await.unwrap();
    });
    assert_eq!(sent.unwrap_err().message, SEND_STOPPED);
    s.shutdown().await;
}

/// Stops a turn while its provider answers. Returns the Bot's ledger once the stop is settled.
async fn ledger_after_a_stop(counts: bool) -> (BotExecutionSession, Arc<SpendingService>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let spending = make_spending(Arc::new(Mutex::new(SpendingDocument::default())), 5.0, 5.0);
    let transport = ScriptedTransport::new();
    let asked = Arc::new(Notify::new());
    let asked_c = Arc::clone(&asked);
    transport.push_stream(Arc::new(move |_, signal| {
        let asked = Arc::clone(&asked_c);
        Box::pin(async move {
            asked.notify_one();
            signal.cancelled().await;
            Ok(make_msg("Half of", 0.0, StopReason::Aborted))
        })
    }));
    transport.push_msg(make_msg("B final", 0.01, StopReason::Stop));
    let port = TestPort::new(transport, Some(Arc::clone(&spending)));
    port.counts_spend.store(counts, Ordering::SeqCst);
    let charges = Arc::clone(&port.charges);
    let session = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), port)).await.unwrap();
    session.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
    asked.notified().await;
    session.service.session().stop(&session.bot_id).await.unwrap();
    let settled = async {
        while charges.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), settled).await.expect("the stopped request is settled");
    (session, spending, dir)
}

/// rust-only: after a Stop, main asks for a review of the charge of a model that costs nothing
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_request_waits_for_a_review_only_when_it_can_cost_something() {
    let owner = SpendingOwner {
        scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
        budget_scopes: None,
    };
    let (session, spending, _dir) = ledger_after_a_stop(false).await;
    let next = session.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
    let outcome = session.await_reply(&next.submission_id, BotSignal::new()).await.unwrap();
    assert!(matches!(outcome, BotExecutionReplyOutcome::Completed { .. }), "{outcome:?}");
    assert!(spending.pending_dispatch(&owner).unwrap().is_none());
    session.shutdown().await;

    let (session, spending, _dir) = ledger_after_a_stop(true).await;
    assert!(spending.pending_dispatch(&owner).unwrap().is_some(), "as in main");
    session.shutdown().await;
}
