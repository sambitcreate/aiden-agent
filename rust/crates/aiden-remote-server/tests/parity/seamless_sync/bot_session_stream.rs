//! port-of: main/services/aiden-remote-bot-session.test.ts
//!
//! Live text in steps, and a phone that reads too slowly (v0.75.0, #1198).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_json::json;
use aiden_remote_host::streams::service::Pull;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionService, AudienceOptions, BOT_SESSION_MAX_PENDING_BYTES, BotSessionState,
};
use aiden_remote_server::http::{Reply, ReplyBody};
use aiden_remote_server::sse::{SseBody, SseCursor, SseTiming, open_cursor_sse_boxed};
use http_body_util::BodyExt as _;
use tokio_util::sync::CancellationToken;

use crate::aiden_remote_bot_session_support::*;

fn service(
    driven: &TestConversation,
    window_ms: Option<u64>,
    max_bytes: Option<usize>,
) -> (Arc<TestRuntime>, AidenRemoteBotSessionService) {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let service = service_with_options(runtime, bots_harness(Some("Scout"), false).bots, |mut options| {
        options.projector_idle_ms = Some(60_000);
        options.coalesce_window_ms = window_ms;
        options.max_pending_bytes = max_bytes;
        options.with_notify_bots_changed(Arc::new(|_| {}))
    });
    (fake, service)
}

fn cards() -> AudienceOptions {
    AudienceOptions { cards: true, ..AudienceOptions::default() }
}

fn text(frame: &aiden_json::Value) -> &str {
    frame.get("payload").and_then(|payload| payload.get("text")).and_then(aiden_json::Value::as_str).unwrap_or("?")
}

/// rust-only: main v0.75\'s "Remote SSE coalesces rapid partial updates within one window with contiguous seq and replay support"
#[tokio::test(start_paused = true)]
async fn a_burst_of_text_is_one_frame_a_reconnect_can_replay() {
    let history = vec![user(1, "Stream a long answer")];
    let driven = TestConversation::from_entries(history.clone());
    let (_fake, service) = service(&driven, None, None);
    let mut stream = open_resumed_stream(&service, DEVICE_ID, cards(), BOT_ID, None).await;
    stream.until(|s| s.frames.len() == 1, "the first snapshot").await;
    let (epoch, base) = (frame_epoch(&stream.frames[0]).to_owned(), frame_seq(&stream.frames[0]));

    for index in 1..=25 {
        driven.emit_partial(history.clone(), Some(&format!("Token {index}"))).await;
    }
    stream.until(|s| s.frames.len() == 2, "the text").await;
    assert_eq!((frame_type(&stream.frames[1]), text(&stream.frames[1])), ("partial", "Token 25"));
    assert_eq!(frame_seq(&stream.frames[1]), base + 1);

    let mut replay = open_resumed_stream(&service, DEVICE_ID, cards(), BOT_ID, Some(&format!("{epoch}:{base}"))).await;
    replay.until(|s| s.frames.len() == 1, "the missed frame").await;
    assert_eq!((frame_type(&replay.frames[0]), frame_seq(&replay.frames[0])), ("partial", base + 1));
    assert_eq!(text(&replay.frames[0]), "Token 25");
    replay.close().await;
    stream.close().await;
    service.close().await;
}

/// rust-only: main v0.75\'s "Remote SSE flushes pending partial before lifecycle frames and flushes partial clear immediately"
#[tokio::test(start_paused = true)]
async fn the_end_of_a_turn_reaches_a_phone_at_once_behind_its_text() {
    let history = vec![user(1, "Question")];
    let driven = TestConversation::from_entries(history.clone());
    let (fake, service) = service(&driven, Some(3_600_000), None);
    let mut stream = open_resumed_stream(&service, DEVICE_ID, cards(), BOT_ID, None).await;
    stream.until(|s| s.frames.len() == 1, "the first snapshot").await;
    let base = frame_seq(&stream.frames[0]);

    driven.emit_partial(history.clone(), Some("Drafting...")).await;
    fake.set_state(BotSessionState::Idle);
    driven.emit([history.clone(), vec![assistant(2, "Done.")]].concat()).await;
    stream.until(|s| s.frames.len() == 5, "the end of the turn").await;
    let live = &stream.frames[1..];
    assert_eq!(live.iter().map(frame_type).collect::<Vec<_>>(), ["partial", "entry", "partial", "state"]);
    assert_eq!((text(&live[0]), text(&live[2])), ("Drafting...", ""));
    assert_eq!(live.iter().map(frame_seq).collect::<Vec<_>>(), (base + 1..=base + 4).collect::<Vec<_>>());

    // A question, an approval or an error is read by a refresh: it sends the text that waits, too.
    driven.emit_partial([history, vec![assistant(2, "Done.")]].concat(), Some("More")).await;
    service.session(BOT_ID, cards()).await.expect("the session");
    stream.until(|s| s.frames.len() == 6, "the held text").await;
    assert_eq!(text(&stream.frames[5]), "More");
    stream.close().await;
    service.close().await;
}

/// A cursor that counts how often its stream asks whether something changed.
struct Counted(Box<dyn SseCursor>, Arc<AtomicUsize>);

impl SseCursor for Counted {
    fn pull(&mut self) -> Pull {
        self.0.pull()
    }
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.changed()
    }
    fn close(&mut self, finished: bool) {
        self.0.close(finished);
    }
    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The stream as the server sends it, read only when a test asks for the next frame.
async fn open_body(service: &AidenRemoteBotSessionService, device: &str) -> (SseBody, Arc<AtomicUsize>) {
    let cursor = service.open_events_cursor(device, BOT_ID, cards(), None, &|| Ok(())).await.expect("open events");
    let asked = Arc::new(AtomicUsize::new(0));
    let cursor = Box::new(Counted(cursor, Arc::clone(&asked)));
    let reply: Reply = open_cursor_sse_boxed(cursor, SseTiming::default(), CancellationToken::new(), None, Vec::new());
    let ReplyBody::Sse(body) = reply.body else { panic!("a stream") };
    (body, asked)
}

async fn read(body: &mut SseBody) -> Option<String> {
    let frame = body.frame().await?.ok()?;
    Some(String::from_utf8(frame.into_data().ok()?.to_vec()).unwrap())
}

/// rust-only: main v0.75\'s "slow Remote SSE subscriber exceeding maxPendingBytes disconnects cleanly so reconnect gets a snapshot"
#[tokio::test(start_paused = true)]
async fn a_phone_that_leaves_too_many_bytes_is_closed_and_starts_again_from_a_snapshot() {
    let history = vec![user(1, "Start")];
    let driven = TestConversation::from_entries(history.clone());
    let (_fake, service) = service(&driven, Some(0), Some(4_096));
    let (mut slow, asked) = open_body(&service, "device_slow").await;
    assert!(read(&mut slow).await.unwrap().contains("event: snapshot\n"));

    // The phone's socket is blocked. What waits is looked at once per change, not all the time.
    driven.emit_partial(history.clone(), Some(&format!("0:{}", "b".repeat(700)))).await;
    let blocked = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(asked.load(Ordering::SeqCst) < 10, "asked {} times", asked.load(Ordering::SeqCst));

    let last = format!("9:{}", "b".repeat(700));
    for index in 1..=8 {
        driven.emit_partial(history.clone(), Some(&format!("{index}:{}", "b".repeat(700)))).await;
    }
    driven.emit_partial(history.clone(), Some(&last)).await;
    let mut late = Vec::new();
    while let Some(frame) = read(&mut slow).await {
        late.push(frame);
    }
    // The first was on its way already; nothing that waited behind it is sent.
    assert!(late.len() == 1 && late[0].contains("\"0:b"), "{} late frames", late.len());
    assert!(blocked.elapsed() < Duration::from_secs(6), "closed at once, not when its socket gives up");

    let mut again = open_resumed_stream(&service, "device_slow", cards(), BOT_ID, None).await;
    again.until(|s| s.frames.len() == 1, "a fresh snapshot").await;
    assert_eq!(frame_type(&again.frames[0]), "snapshot");
    assert_eq!(snapshot_session(&again.frames[0]).get("partial"), Some(&json!(last)));
    driven.emit_partial(history, Some("Recovered")).await;
    again.until(|s| s.frames.len() == 2, "live text again").await;
    assert_eq!(text(&again.frames[1]), "Recovered");
    again.close().await;
    service.close().await;
}

/// `BOT_SESSION_MAX_PENDING_BYTES`: 8 MiB when nothing else is said, long before 256 frames.
#[tokio::test(start_paused = true)]
async fn eight_mebibytes_may_wait_for_a_phone_and_no_more() {
    let history = vec![user(1, "Start")];
    let driven = TestConversation::from_entries(history.clone());
    let (_fake, service) = service(&driven, Some(0), None);
    let mut cursor =
        service.open_events_cursor(DEVICE_ID, BOT_ID, cards(), None, &|| Ok(())).await.expect("open events");
    assert!(matches!(cursor.pull(), Pull::Frames(_)));
    driven.emit_partial(history.clone(), Some(&format!("0{}", "c".repeat(100_000)))).await;
    let Pull::Frames(frames) = cursor.pull() else { panic!("one frame") };
    let fits = BOT_SESSION_MAX_PENDING_BYTES / frames[0].len();
    assert!(fits < 200, "bytes run out before frames do: {fits}");
    for (round, count) in [fits - 1, fits + 1].into_iter().enumerate() {
        for index in 0..count {
            driven.emit_partial(history.clone(), Some(&format!("{round}{index}{}", "c".repeat(100_000)))).await;
        }
        match (round, cursor.pull()) {
            (0, Pull::Frames(frames)) => assert_eq!(frames.len(), count),
            (1, Pull::Abort) => {}
            (round, _) => panic!("round {round}"),
        }
    }
    cursor.close(false);
    service.close().await;
}
