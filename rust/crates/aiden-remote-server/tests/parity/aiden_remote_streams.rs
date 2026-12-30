//! port-of: main/services/aiden-remote-streams.test.ts
//!
//! The stream-delivery half of the TS file: the SSE pump in `aiden-remote-server::sse`
//! (`openCursorSse`) and the reconnect/retention behaviour of `EventCursor`. The service logic
//! itself ports in `aiden-remote-host/tests/parity/aiden_remote_streams.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed frames")]

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::streams::{EventCursor, Pull, StreamOptions, StreamService, StreamState};
use aiden_remote_server::http::ReplyBody;
use aiden_remote_server::sse::{DRAIN_TIMEOUT, SseBody, SseTiming, open_cursor_sse};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct App {
    service: StreamService,
    cancelled: Arc<Mutex<Vec<String>>>,
}

fn clock(now: Arc<AtomicI64>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(move || now.load(Ordering::SeqCst))
}

/// The TS `fixture()`: cancel and approve succeed and are recorded.
fn fixture() -> App {
    let now = Arc::new(AtomicI64::new(1_000));
    let cancelled: Arc<Mutex<Vec<String>>> = Arc::default();
    let options = StreamOptions::new(
        clock(now),
        Arc::new({
            let cancelled = cancelled.clone();
            move |stream, owner| {
                cancelled.lock().unwrap().push(format!("{stream}:{owner}"));
                true
            }
        }),
        Arc::new(|_, _, _, _| true),
    );
    App { service: StreamService::new(options).unwrap(), cancelled }
}

fn send(owner: &aiden_remote_host::streams::StreamOwner, channel: &str, payload: Value) {
    owner.send(channel, &payload).unwrap();
}

fn done(owner: &aiden_remote_host::streams::StreamOwner) {
    send(owner, "chat:done", json!({ "chat": { "messages": [{ "id": "assistant-1", "role": "assistant" }] } }));
}

fn frame_json(frame: &str) -> Value {
    let data = frame.lines().find_map(|line| line.strip_prefix("data: ")).expect("a data line");
    aiden_json::parse(data).unwrap()
}

fn frame_id(frame: &str) -> u64 {
    frame.lines().next().unwrap().strip_prefix("id: ").unwrap().parse().unwrap()
}

/// Opens a cursor-backed SSE body and reports whether `onClose` said the end was delivered.
fn open(app: &App, from: u64, snapshot_reasons: bool) -> (SseBody, Arc<AtomicBool>, CancellationToken) {
    let cursor = app.service.open_events("device-1", "stream-1", from, snapshot_reasons).unwrap();
    open_cursor(app, cursor)
}

fn open_cursor(app: &App, cursor: EventCursor) -> (SseBody, Arc<AtomicBool>, CancellationToken) {
    let _ = app;
    let finished = Arc::new(AtomicBool::new(false));
    let shutdown = CancellationToken::new();
    let reply = open_cursor_sse(
        cursor,
        SseTiming::default(),
        shutdown.clone(),
        Some(Arc::new({
            let finished = finished.clone();
            move |delivered| finished.store(delivered, Ordering::SeqCst)
        })),
    );
    let ReplyBody::Sse(body) = reply.body else { panic!("an SSE reply") };
    (body, finished, shutdown)
}

async fn next(body: &mut SseBody) -> Option<String> {
    body.next_frame().await.map(|frame| String::from_utf8(frame.to_vec()).unwrap())
}

async fn read_all(body: &mut SseBody) -> Vec<String> {
    let mut frames = Vec::new();
    while let Some(frame) = next(body).await {
        frames.push(frame);
    }
    frames
}

/// Reads the frames that are ready now, then stops at the idle live stream (the TS test reads a
/// fake response's `output` synchronously).
async fn read_ready(body: &mut SseBody) -> Vec<String> {
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(50), next(body)).await {
        frames.push(frame);
    }
    frames
}

async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// `aiden serve` ends the replies and then its connections, with nothing in between: the end of a
/// reply that was published before the stop is still delivered, however the two arrive together.
#[tokio::test]
async fn the_end_of_a_reply_published_right_before_the_server_stops_is_delivered() {
    let app = fixture();
    for turn in 0..40 {
        let stream = format!("stream-{turn}");
        let owner = app.service.create("device-1", &stream, &format!("chat-{turn}"), &format!("turn-{turn}")).unwrap();
        let cursor = app.service.open_events("device-1", &stream, 0, false).unwrap();
        let (mut body, finished, shutdown) = open_cursor(&app, cursor);
        assert!(next(&mut body).await.is_some(), "the client watches the running reply");
        settle().await;

        send(&owner, "chat:error", json!({ "message": "Generation cancelled.", "cancelled": true }));
        shutdown.cancel();

        let heard = read_all(&mut body).await;
        assert!(heard.last().is_some_and(|frame| frame.contains("event: cancelled")), "turn {turn}: {heard:?}");
        assert!(!body.was_aborted(), "turn {turn}");
        settle().await;
        assert!(finished.load(Ordering::SeqCst), "turn {turn}: a clean end");
    }

    // A reply that goes on when the server stops is cut off, not waited for.
    let _owner = app.service.create("device-1", "running", "chat-running", "turn-running").unwrap();
    let cursor = app.service.open_events("device-1", "running", 0, false).unwrap();
    let (mut body, finished, shutdown) = open_cursor(&app, cursor);
    assert!(next(&mut body).await.is_some());
    shutdown.cancel();
    assert!(read_all(&mut body).await.is_empty());
    assert!(body.was_aborted() && !finished.load(Ordering::SeqCst));
}

fn drain(cursor: &mut EventCursor) -> (Vec<String>, bool) {
    let mut frames = Vec::new();
    loop {
        match cursor.pull() {
            Pull::Frames(next) => frames.extend(next),
            Pull::Wait | Pull::Abort => return (frames, false),
            Pull::End => {
                cursor.close(true);
                return (frames, true);
            }
        }
    }
}

fn ordered(frames: &[Value]) -> bool {
    let mut last = 0;
    for frame in frames {
        let sequence = frame.get("sequence").and_then(Value::as_f64).unwrap() as u64;
        if sequence != last + 1 && !(frame.get("type").and_then(Value::as_str) == Some("snapshot")) {
            return false;
        }
        last = sequence;
    }
    true
}

/// ts: SSE replay waits for drain and delivers terminal completion in order
#[tokio::test]
async fn sse_replay_waits_for_drain_and_delivers_terminal_completion_in_order() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    send(&owner, "chat:delta", json!({ "delta": "Hello" }));
    done(&owner);
    let (mut body, finished, _shutdown) = open(&app, 0, false);
    assert!(!finished.load(Ordering::SeqCst), "the terminal end is not confirmed before delivery");
    let frames = read_all(&mut body).await;
    assert_eq!(frames.iter().map(|frame| frame_id(frame)).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(!body.was_aborted());
    settle().await;
    assert!(finished.load(Ordering::SeqCst), "a clean end after delivery is confirmed");
}

/// ts: a blocked subscriber does not buffer live events or stall healthy subscribers
#[tokio::test]
async fn a_blocked_subscriber_does_not_buffer_live_events_or_stall_healthy_subscribers() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut slow, _, _slow_shutdown) = open(&app, 0, false);
    let (mut fast, _, _fast_shutdown) = open(&app, 0, false);
    // The healthy subscriber reads each delta as it arrives (an unblocked response).
    let mut fast_frames = vec![next(&mut fast).await.unwrap()];
    for index in 0..30 {
        send(&owner, "chat:delta", json!({ "delta": index.to_string() }));
        fast_frames.push(next(&mut fast).await.unwrap());
    }
    done(&owner);
    fast_frames.extend(read_all(&mut fast).await);
    assert_eq!(fast_frames.len(), 32);
    assert!(!fast.was_aborted());
    let slow_frames = read_all(&mut slow).await;
    assert_eq!(slow_frames, fast_frames, "the slow connection catches up from the journal");
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Done);
    assert!(app.cancelled.lock().unwrap().is_empty());
}

/// ts: stalled SSE output skips heartbeats and times out without cancelling generation
#[tokio::test(start_paused = true)]
async fn stalled_sse_output_skips_heartbeats_and_times_out_without_cancelling_generation() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, finished, _shutdown) = open(&app, 0, false);
    for index in 0..12 {
        send(&owner, "chat:tool", json!({ "phase": "call", "toolName": format!("tool_{index}") }));
        settle().await;
    }
    tokio::time::advance(Duration::from_millis(15_000)).await;
    settle().await;
    assert!(!finished.load(Ordering::SeqCst));
    tokio::time::advance(Duration::from_millis(15_000)).await;
    settle().await;
    let stalled = read_all(&mut body).await;
    assert!(body.was_aborted(), "a client blocked past the drain timeout is dropped");
    assert!(stalled.iter().all(|frame| !frame.starts_with(": heartbeat")), "heartbeats are skipped while blocked");
    send(&owner, "chat:delta", json!({ "delta": "Still running" }));
    assert!(app.cancelled.lock().unwrap().is_empty());
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Running);
    let (mut replay, _, _replay_shutdown) = open(&app, 1, false);
    let text = read_ready(&mut replay).await.concat();
    assert!(text.contains("Still running"), "{text}");
}

/// ts: heartbeat backpressure pauses live delivery until drain
#[tokio::test(start_paused = true)]
async fn heartbeat_backpressure_pauses_live_delivery_until_drain() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, _, _shutdown) = open(&app, 0, false);
    assert_eq!(next(&mut body).await.as_deref().map(frame_id), Some(1));
    for index in 0..9 {
        send(&owner, "chat:tool", json!({ "phase": "call", "toolName": format!("tool_{index}") }));
        settle().await;
    }
    tokio::time::advance(Duration::from_millis(15_000)).await;
    settle().await;
    let pending = next(&mut body).await.unwrap();
    assert!(!pending.starts_with(": heartbeat"), "the heartbeat is skipped while the output is full");
    let rest = read_ready(&mut body).await;
    assert!(rest.iter().all(|frame| !frame.starts_with(": heartbeat")) || !body.was_aborted());
    tokio::time::advance(Duration::from_millis(15_000)).await;
    settle().await;
    let heartbeat = tokio::time::timeout(Duration::from_secs(1), next(&mut body)).await.unwrap();
    assert_eq!(heartbeat.as_deref(), Some(": heartbeat\n\n"));
    assert!(!body.was_aborted());
}

/// ts: disconnect and response errors release blocked SSE delivery
#[tokio::test]
async fn disconnect_and_response_errors_release_blocked_sse_delivery() {
    // `close`: the client dropped the body.
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (body, finished, _shutdown) = open(&app, 0, false);
    drop(body);
    send(&owner, "chat:delta", json!({ "delta": "After disconnect" }));
    settle().await;
    assert!(!finished.load(Ordering::SeqCst), "a dropped connection is not a confirmed delivery");
    assert!(app.cancelled.lock().unwrap().is_empty());
    let snapshot = app.service.snapshot();
    assert_eq!(aiden_json::to_string(&snapshot).len(), app.service.snapshot_bytes());

    // `error`: the transport tears the connection down.
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, finished, shutdown) = open(&app, 0, false);
    let _ = next(&mut body).await;
    for index in 0..9 {
        send(&owner, "chat:tool", json!({ "phase": "call", "toolName": format!("tool_{index}") }));
        settle().await;
    }
    shutdown.cancel();
    settle().await;
    let _released = read_all(&mut body).await;
    assert!(body.was_aborted());
    assert!(!finished.load(Ordering::SeqCst));
    send(&owner, "chat:delta", json!({ "delta": "After the error" }));
    assert!(app.service.status("device-1", "stream-1").is_ok());
    assert!(app.cancelled.lock().unwrap().is_empty());
}

/// ts: a subscriber overtaken by journal retention disconnects for snapshot recovery
#[tokio::test]
async fn a_subscriber_overtaken_by_journal_retention_disconnects_for_snapshot_recovery() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, _, _shutdown) = open(&app, 0, false);
    assert_eq!(next(&mut body).await.as_deref().map(frame_id), Some(1));
    for _ in 0..140 {
        send(&owner, "chat:delta", json!({ "delta": "x".repeat(65_536) }));
        settle().await;
    }
    let frames = read_all(&mut body).await;
    assert!(!frames.is_empty());
    assert!(body.was_aborted(), "a cursor behind retained history reconnects");
    let (mut replay, _, _replay_shutdown) = open(&app, 1, false);
    let first = next(&mut replay).await.unwrap();
    assert!(first.contains("event: snapshot"), "{first}");
    assert!(app.cancelled.lock().unwrap().is_empty());
}

/// ts: terminal replay drains each accepted frame exactly once before ending
#[tokio::test]
async fn terminal_replay_drains_each_accepted_frame_exactly_once_before_ending() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    done(&owner);
    let (mut body, finished, _shutdown) = open(&app, 0, false);
    let frames = read_all(&mut body).await;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames.iter().map(|frame| frame_id(frame)).collect::<Vec<_>>(), vec![1, 2]);
    settle().await;
    assert!(finished.load(Ordering::SeqCst));
    let (mut again, finished_again, _again_shutdown) = open(&app, 2, false);
    let drained = read_all(&mut again).await;
    assert!(drained.is_empty(), "an already drained terminal stream sends nothing new");
    settle().await;
    assert!(finished_again.load(Ordering::SeqCst));
}

/// ts: revocation destroys blocked delivery and removes drain ownership
#[tokio::test]
async fn revocation_destroys_blocked_delivery_and_removes_drain_ownership() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, finished, shutdown) = open(&app, 0, false);
    assert_eq!(next(&mut body).await.as_deref().map(frame_id), Some(1));
    for index in 0..9 {
        send(&owner, "chat:tool", json!({ "phase": "call", "toolName": format!("tool_{index}") }));
        settle().await;
    }
    // The server cancels the connection's token when it revokes the device.
    shutdown.cancel();
    settle().await;
    let _frames = read_all(&mut body).await;
    assert!(body.was_aborted());
    assert!(!finished.load(Ordering::SeqCst));
    assert_eq!(app.service.status("device-1", "stream-1").unwrap().state, StreamState::Running);
    assert!(app.cancelled.lock().unwrap().is_empty());
}

/// ts: a synchronous socket write failure cannot interrupt generation publication
#[tokio::test]
async fn a_synchronous_socket_write_failure_cannot_interrupt_generation_publication() {
    let app = fixture();
    let owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let (mut body, _, _shutdown) = open(&app, 0, false);
    assert_eq!(next(&mut body).await.as_deref().map(frame_id), Some(1));
    drop(body);
    send(&owner, "chat:delta", json!({ "delta": "Saved" }));
    settle().await;
    let events = app.service.snapshot().get("streams").unwrap().as_array().unwrap()[0]
        .get("events")
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let last = events.last().unwrap();
    assert_eq!(last.get("payload").and_then(|payload| payload.get("text")), Some(&Value::from("Saved")));
    assert!(app.cancelled.lock().unwrap().is_empty());
}

fn stream_events(app: &App) -> Vec<Value> {
    app.service.snapshot().get("streams").unwrap().as_array().unwrap()[0]
        .get("events")
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// ts: lagging-cursor reconnect on a live stream stays connection-local without disturbing healthy subscribers or persistence
#[tokio::test]
async fn lagging_cursor_reconnect_on_a_live_stream_stays_connection_local_without_disturbing_healthy_subscribers_or_persistence()
 {
    let now = Arc::new(AtomicI64::new(5_000));
    let writes: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut options = StreamOptions::new(clock(now.clone()), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true));
    options.persist_coalesce_ms = Some(0);
    options.persist = Some(Arc::new({
        let writes = writes.clone();
        move |write| {
            let writes = writes.clone();
            Box::pin(async move {
                writes.lock().unwrap().push(write.live);
                Ok(())
            })
        }
    }));
    let service = StreamService::new(options).unwrap();
    let run = service.create("device-1", "stream-live", "chat-live", "turn-live").unwrap();
    let mut healthy = service.open_events("device-1", "stream-live", 0, true).unwrap();
    let (mut healthy_frames, _) = drain(&mut healthy);
    for index in 0..4_105 {
        send(&run, "chat:delta", json!({ "delta": format!("chunk-{index}") }));
        if index % 256 == 0 {
            healthy_frames.extend(drain(&mut healthy).0);
        }
    }
    healthy_frames.extend(drain(&mut healthy).0);
    service.settle_persistence().await.unwrap();

    let before = service.snapshot();
    let journal = stream_events(&App { service: service.clone(), cancelled: Arc::default() });
    let earliest = journal[0].get("sequence").and_then(Value::as_f64).unwrap() as u64;
    let head = journal.last().unwrap().get("sequence").and_then(Value::as_f64).unwrap() as u64;
    let healthy_before = healthy_frames.len();
    let writes_before = writes.lock().unwrap().len();
    assert!(earliest > 5);

    now.store(99_000, Ordering::SeqCst);
    let mut lagging = service.open_events("device-1", "stream-live", 2, true).unwrap();
    let (initial, _) = drain(&mut lagging);
    service.settle_persistence().await.unwrap();

    assert_eq!(healthy_frames.len(), healthy_before, "an up-to-date subscriber received no fan-out snapshot");
    assert_eq!(writes.lock().unwrap().len(), writes_before, "a lagging reconnect caused zero journal writes");
    assert_eq!(service.snapshot(), before, "the shared journal and its timestamps stayed untouched");
    let first = frame_json(&initial[0]);
    assert_eq!(first.get("type").and_then(Value::as_str), Some("snapshot"));
    assert_eq!(first.get("sequence").and_then(Value::as_f64), Some((earliest - 1) as f64));
    assert_eq!(first.get("payload").and_then(|payload| payload.get("reason")).and_then(Value::as_str), Some("gap"));
    assert_eq!(
        first.get("payload").and_then(|payload| payload.get("nextSequence")).and_then(Value::as_f64),
        Some(earliest as f64)
    );
    assert_eq!(frame_json(initial.last().unwrap()).get("sequence").and_then(Value::as_f64), Some(head as f64));

    send(&run, "chat:delta", json!({ "delta": "live-tail" }));
    send(&run, "chat:done", json!({ "chat": { "messages": [{ "id": "assistant-live", "role": "assistant" }] } }));
    let (healthy_live, healthy_ended) = drain(&mut healthy);
    assert!(healthy_ended);
    let healthy_all: Vec<Value> =
        healthy_frames.iter().chain(healthy_live.iter()).map(|frame| frame_json(frame)).collect();
    assert!(ordered(&healthy_all));
    assert!(!healthy_all.iter().any(|event| event.get("type").and_then(Value::as_str) == Some("snapshot")));
    assert_eq!(healthy_all.last().unwrap().get("type").and_then(Value::as_str), Some("done"));

    let (lagging_live, lagging_ended) = drain(&mut lagging);
    assert!(lagging_ended);
    let lagging_all: Vec<Value> = initial.iter().chain(lagging_live.iter()).map(|frame| frame_json(frame)).collect();
    assert!(ordered(&lagging_all));
    assert_eq!(
        lagging_all.iter().filter(|event| event.get("type").and_then(Value::as_str) == Some("snapshot")).count(),
        1
    );
    assert_eq!(lagging_all.last().unwrap().get("type").and_then(Value::as_str), Some("done"));
}

/// ts: snapshot reason field is projected only for devices that negotiated stream:snapshot-reasons across reset and aggregate pressure
#[tokio::test]
async fn snapshot_reason_field_is_projected_only_for_devices_that_negotiated_stream_snapshot_reasons_across_reset_and_aggregate_pressure()
 {
    let app = fixture();
    let run = app.service.create("device-1", "stream-reset", "chat-1", "turn-1").unwrap();
    send(&run, "chat:delta", json!({ "delta": "draft" }));
    send(&run, "chat:delta", json!({ "reset": true, "delta": "replacement" }));
    done(&run);

    let mut legacy = app.service.open_events("device-1", "stream-reset", 0, false).unwrap();
    let (legacy_frames, _) = drain(&mut legacy);
    let legacy_snapshot = legacy_frames
        .iter()
        .map(|frame| frame_json(frame))
        .find(|event| event.get("type").and_then(Value::as_str) == Some("snapshot"))
        .unwrap();
    assert_eq!(
        legacy_snapshot.get("payload"),
        Some(&json!({ "chatId": "chat-1", "turnId": "turn-1", "nextSequence": 4 }))
    );
    assert!(!legacy_snapshot.get("payload").unwrap().as_object().unwrap().contains_key("reason"));

    let mut modern = app.service.open_events("device-1", "stream-reset", 0, true).unwrap();
    let (modern_frames, _) = drain(&mut modern);
    let modern_snapshot = modern_frames
        .iter()
        .map(|frame| frame_json(frame))
        .find(|event| event.get("type").and_then(Value::as_str) == Some("snapshot"))
        .unwrap();
    assert_eq!(
        modern_snapshot.get("payload"),
        Some(&json!({ "chatId": "chat-1", "turnId": "turn-1", "reason": "reset", "nextSequence": 4 }))
    );

    // Aggregate budget replacement (`events.length === 1` snapshot) also strips `reason` for
    // legacy readers.
    let pressure = fixture();
    for index in 0..90 {
        let heavy = pressure
            .service
            .create("device-1", &format!("heavy-{index}"), &format!("chat-h-{index}"), &format!("turn-h-{index}"))
            .unwrap();
        send(&heavy, "chat:delta", json!({ "delta": "y".repeat(200_000) }));
    }
    let replaced = pressure
        .service
        .snapshot()
        .get("streams")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|stream| {
            let events = stream.get("events").unwrap().as_array().unwrap();
            events.len() == 1 && events[0].get("type").and_then(Value::as_str) == Some("snapshot")
        })
        .expect("an aggregate-replaced stream")
        .clone();
    let stream_id = replaced.get("streamId").unwrap().as_str().unwrap().to_owned();
    let replaced_seq =
        replaced.get("events").unwrap().as_array().unwrap()[0].get("sequence").and_then(Value::as_f64).unwrap() as u64;

    let mut old_legacy = pressure.service.open_events("device-1", &stream_id, replaced_seq - 1, false).unwrap();
    let (old_legacy_frames, _) = drain(&mut old_legacy);
    assert_eq!(old_legacy_frames.len(), 1);
    let event = frame_json(&old_legacy_frames[0]);
    assert_eq!(event.get("type").and_then(Value::as_str), Some("snapshot"));
    assert!(!event.get("payload").unwrap().as_object().unwrap().contains_key("reason"));
    drop(old_legacy);

    let mut old_modern = pressure.service.open_events("device-1", &stream_id, replaced_seq - 1, true).unwrap();
    let (old_modern_frames, _) = drain(&mut old_modern);
    assert_eq!(old_modern_frames.len(), 1);
    let event = frame_json(&old_modern_frames[0]);
    assert_eq!(event.get("type").and_then(Value::as_str), Some("snapshot"));
    assert_eq!(event.get("payload").and_then(|payload| payload.get("reason")).and_then(Value::as_str), Some("gap"));
}

/// ts: blocked synthetic gap snapshot drains retained tail in order or disconnects cleanly if retention overtakes it again
#[tokio::test]
async fn blocked_synthetic_gap_snapshot_drains_retained_tail_in_order_or_disconnects_cleanly_if_retention_overtakes_it_again()
 {
    // 1. Drains cleanly on a trimmed finished stream.
    let finished = fixture();
    let done_run = finished.service.create("device-1", "stream-drain", "chat-1", "turn-1").unwrap();
    for index in 0..2_052 {
        send(&done_run, "chat:delta", json!({ "delta": format!("a{index}") }));
        send(&done_run, "chat:reasoning-delta", json!({ "delta": format!("b{index}") }));
    }
    done(&done_run);
    let earliest = stream_events(&finished)[0].get("sequence").and_then(Value::as_f64).unwrap() as u64;

    let mut draining = finished.service.open_events("device-1", "stream-drain", 1, true).unwrap();
    let first = match draining.pull() {
        Pull::Frames(frames) => frame_json(&frames[0]),
        other => panic!("expected the synthetic snapshot, got {other:?}"),
    };
    assert_eq!(first.get("type").and_then(Value::as_str), Some("snapshot"));
    assert_eq!(first.get("sequence").and_then(Value::as_f64), Some((earliest - 1) as f64));
    let (tail, ended) = drain(&mut draining);
    assert!(ended);
    let mut all = vec![first];
    all.extend(tail.iter().map(|frame| frame_json(frame)));
    assert!(ordered(&all), "the retained tail is contiguous after the synthetic snapshot");
    assert_eq!(all[1].get("sequence").and_then(Value::as_f64), Some(earliest as f64));
    assert_eq!(all.last().unwrap().get("type").and_then(Value::as_str), Some("done"));

    // 2. Disconnects cleanly for reconnect if retention overtakes `earliest` while blocked.
    let live = fixture();
    let live_run = live.service.create("device-1", "stream-overtake", "chat-2", "turn-2").unwrap();
    for index in 0..2_052 {
        send(&live_run, "chat:delta", json!({ "delta": format!("c{index}") }));
        send(&live_run, "chat:reasoning-delta", json!({ "delta": format!("d{index}") }));
    }
    let mut stalled = live.service.open_events("device-1", "stream-overtake", 1, true).unwrap();
    assert!(matches!(stalled.pull(), Pull::Frames(_)), "the synthetic snapshot is written");
    send(&live_run, "chat:delta", json!({ "delta": "next-1" }));
    send(&live_run, "chat:reasoning-delta", json!({ "delta": "next-2" }));
    assert_eq!(stalled.pull(), Pull::Abort, "retention past the promised nextSequence aborts for a reconnect");
}

/// How a blocked terminal delivery settles (the TS `settlement` loop variable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settlement {
    /// The client reads the done frame and the end of the body.
    Drain,
    /// The client never reads; the drain timeout drops it.
    Timeout,
    /// The client disconnects without reading.
    Abort,
    /// The client reads the done frame but disconnects before confirming the end.
    FinishAbort,
    /// The client reads the done frame but never confirms the end; the drain timeout drops it.
    FinishTimeout,
    /// As `Timeout`, then ordinary terminal retention expires the replay record.
    Retention,
}

fn rate_limited(app: &App) -> bool {
    app.service.create("device-1", "new-stream", "new-chat", "new-turn").err().and_then(|error| error.code())
        == Some(aiden_remote_proto::ErrorCode::RateLimited)
}

fn snapshot_within_budget(app: &App) -> bool {
    aiden_json::to_string(&app.service.snapshot()).len() <= 16 * 1_024 * 1_024
}

/// `aggregate pressure preserves blocked terminal delivery until ${settlement}`. The TS fake
/// response separates `end()` from the socket's `finish`; the channel body confirms delivery
/// when the client reads past the last frame. The blocked client therefore reads the status and
/// done frames (its output) and stops; the `finish-*` variants never read the final end, and
/// `listenerCount("drain") === 0` is the pump's close callback having run.
async fn aggregate_pressure_preserves_blocked_terminal_delivery_until(settlement: Settlement) {
    let now = Arc::new(AtomicI64::new(1_000));
    let cancelled: Arc<Mutex<Vec<String>>> = Arc::default();
    let options = StreamOptions::new(
        clock(now.clone()),
        Arc::new({
            let cancelled = cancelled.clone();
            move |stream, owner| {
                cancelled.lock().unwrap().push(format!("{stream}:{owner}"));
                true
            }
        }),
        Arc::new(|_, _, _, _| true),
    );
    let app = App { service: StreamService::new(options).unwrap(), cancelled };
    let label = format!("{settlement:?}");

    let owner = app.service.create("device-1", "terminal", "chat-1", "turn-1").unwrap();
    let cursor = app.service.open_events("device-1", "terminal", 0, false).unwrap();
    let closed: Arc<Mutex<Option<bool>>> = Arc::default();
    let reply = open_cursor_sse(
        cursor,
        SseTiming::default(),
        CancellationToken::new(),
        Some(Arc::new({
            let closed = closed.clone();
            move |delivered| *closed.lock().unwrap() = Some(delivered)
        })),
    );
    let ReplyBody::Sse(mut client) = reply.body else { panic!("an SSE reply") };
    // The status frame is written while the fake response is unblocked, then the client stops
    // reading; the done frame is still accepted into the blocked output.
    let mut output = vec![next(&mut client).await.expect("the status frame")];
    done(&owner);
    output.push(next(&mut client).await.expect("the done frame"));
    assert!(output[1].contains("event: done"), "{label}: the blocked client accepted the done frame");
    assert!(!client.was_aborted(), "{label}");
    assert_eq!(*closed.lock().unwrap(), None, "{label}: the end is not confirmed while the client is blocked");

    // Three active journals exceed the shared 16 MiB limit even though each remains below its
    // individual limit. The terminal journal is oldest.
    let producers: Vec<_> = (0..3)
        .map(|index| {
            app.service
                .create(
                    "device-1",
                    &format!("load-{index}"),
                    &format!("chat-{}", index + 2),
                    &format!("turn-{}", index + 2),
                )
                .unwrap()
        })
        .collect();
    for index in 0..252 {
        app.service
            .create("device-1", &format!("idle-{index}"), &format!("idle-chat-{index}"), &format!("idle-turn-{index}"))
            .unwrap();
    }
    let delta = "x".repeat(200_000);
    for producer in &producers {
        for _ in 0..30 {
            send(producer, "chat:delta", json!({ "delta": delta.as_str() }));
        }
    }
    settle().await;
    assert_eq!(*closed.lock().unwrap(), None, "{label}: pressure must not discard accepted terminal bytes");
    assert_eq!(app.service.status("device-1", "terminal").unwrap().state, StreamState::Done, "{label}");
    assert!(snapshot_within_budget(&app), "{label}");
    assert!(rate_limited(&app), "{label}");

    match settlement {
        Settlement::Drain => {
            output.extend(read_all(&mut client).await);
            assert!(output.iter().any(|frame| frame.contains("event: done")), "{label}");
            assert!(!client.was_aborted(), "{label}");
            settle().await;
            assert_eq!(*closed.lock().unwrap(), Some(true), "{label}");
        }
        Settlement::Timeout | Settlement::Retention => {
            tokio::time::advance(DRAIN_TIMEOUT).await;
            settle().await;
            assert_eq!(*closed.lock().unwrap(), Some(false), "{label}: the blocked client is dropped");
            // The dropped connection surfaces as an aborted body, the TS `destroyed` response.
            assert!(read_all(&mut client).await.is_empty(), "{label}");
            assert!(client.was_aborted(), "{label}: the blocked client is destroyed");
        }
        Settlement::FinishAbort | Settlement::FinishTimeout => {
            // Every frame through the done frame was read above; the end of the body is not.
            assert!(output.last().unwrap().contains("event: done"), "{label}");
            assert_eq!(app.service.status("device-1", "terminal").unwrap().state, StreamState::Done, "{label}");
            if settlement == Settlement::FinishTimeout {
                tokio::time::advance(DRAIN_TIMEOUT).await;
                settle().await;
            } else {
                drop(client);
                settle().await;
            }
            assert_eq!(*closed.lock().unwrap(), Some(false), "{label}: an unconfirmed end is not delivery");
        }
        Settlement::Abort => {
            drop(client);
            settle().await;
            assert_eq!(*closed.lock().unwrap(), Some(false), "{label}");
        }
    }
    if settlement != Settlement::Drain {
        assert_eq!(app.service.status("device-1", "terminal").unwrap().state, StreamState::Done, "{label}");
        assert!(rate_limited(&app), "{label}");
        // New pressure must not evict the disconnected client's replay record.
        send(&producers[0], "chat:delta", json!({ "delta": "y".repeat(200_000) }));
        assert!(snapshot_within_budget(&app), "{label}");
        assert_eq!(app.service.status("device-1", "terminal").unwrap().state, StreamState::Done, "{label}");
        if settlement == Settlement::Retention {
            now.store(1_000 + 24 * 60 * 60 * 1_000, Ordering::SeqCst);
        } else {
            let (mut replay, delivered, _shutdown) =
                open_cursor(&app, app.service.open_events("device-1", "terminal", 1, false).unwrap());
            let frames = read_all(&mut replay).await;
            assert!(frames.iter().any(|frame| frame.contains("event: done")), "{label}");
            assert!(!replay.was_aborted(), "{label}");
            settle().await;
            assert!(delivered.load(Ordering::SeqCst), "{label}");
        }
    }
    // Successful terminal delivery frees deferred capacity without another append. Abandoned
    // replay remains bounded by ordinary terminal retention.
    app.service.create("device-1", "new-stream", "new-chat", "new-turn").unwrap();
    assert_eq!(
        app.service.status("device-1", "terminal").err().and_then(|error| error.code()),
        Some(aiden_remote_proto::ErrorCode::NotFound),
        "{label}"
    );
    assert!(app.cancelled.lock().unwrap().is_empty(), "{label}");
    assert_eq!(app.service.snapshot_bytes(), aiden_json::to_string(&app.service.snapshot()).len(), "{label}");
    assert!(snapshot_within_budget(&app), "{label}");
}

/// ts: aggregate pressure preserves blocked terminal delivery until ${settlement}
#[tokio::test(start_paused = true)]
async fn aggregate_pressure_preserves_blocked_terminal_delivery_until_each_settlement() {
    for settlement in [
        Settlement::Drain,
        Settlement::Timeout,
        Settlement::Abort,
        Settlement::FinishAbort,
        Settlement::FinishTimeout,
        Settlement::Retention,
    ] {
        aggregate_pressure_preserves_blocked_terminal_delivery_until(settlement).await;
    }
}
