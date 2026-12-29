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
