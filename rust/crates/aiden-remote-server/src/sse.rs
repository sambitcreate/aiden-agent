//! The wake-then-read SSE pump (`openCursorSse`, `main/services/aiden-remote-sse.ts`).
//!
//! The stream journal is the only queue: the pump pulls one bounded batch at a time into a
//! small channel and stops pulling while the channel (the socket's write buffer) is full. A
//! client that stays blocked past the drain timeout is disconnected; a 15 s heartbeat comment
//! keeps an idle stream open; `onClose(finished)` runs exactly once, with `finished` only after
//! a clean end was handed to the connection.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use aiden_remote_host::streams::service::{EventCursor, Pull};
use hyper::body::{Body, Bytes, Frame};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::http::{Reply, ReplyBody};

/// `AIDEN_REMOTE_SSE_HEARTBEAT_MS`.
pub const HEARTBEAT: Duration = Duration::from_millis(15_000);
/// `AIDEN_REMOTE_SSE_DRAIN_TIMEOUT_MS`.
pub const DRAIN_TIMEOUT: Duration = Duration::from_millis(30_000);
/// Frames buffered between the pump and the connection.
const CHANNEL_FRAMES: usize = 8;

/// One message from the pump to the body.
enum Chunk {
    Frame(Bytes),
}

/// The response body of an event stream.
pub struct SseBody {
    receiver: mpsc::Receiver<Chunk>,
    demand: Option<mpsc::Sender<()>>,
    demand_in_flight: bool,
    finished: Option<oneshot::Sender<()>>,
    abort: Arc<AtomicBool>,
    aborted: bool,
}

/// Why the body failed: the pump dropped the connection.
#[derive(Debug, thiserror::Error)]
#[error("the event stream was closed")]
pub struct SseAborted;

impl SseBody {
    /// The next frame (tests read the stream without a socket). `None` at a clean end; an
    /// abort also reads as `None` and [`SseBody::was_aborted`] says which.
    pub async fn next_frame(&mut self) -> Option<Bytes> {
        if let Some(demand) = &self.demand
            && !self.demand_in_flight
        {
            self.demand_in_flight = true;
            demand.try_send(()).ok();
        }
        match self.receiver.recv().await {
            Some(Chunk::Frame(bytes)) => {
                self.demand_in_flight = false;
                Some(bytes)
            }
            None => {
                self.demand_in_flight = false;
                if self.abort.load(Ordering::SeqCst) {
                    self.aborted = true;
                } else if let Some(done) = self.finished.take() {
                    done.send(()).ok();
                }
                None
            }
        }
    }

    /// Whether the pump aborted the stream.
    pub fn was_aborted(&self) -> bool {
        self.aborted
    }
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = SseAborted;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, SseAborted>>> {
        let this = self.get_mut();
        match this.receiver.poll_recv(cx) {
            Poll::Pending => {
                if let Some(demand) = &this.demand
                    && !this.demand_in_flight
                {
                    this.demand_in_flight = true;
                    demand.try_send(()).ok();
                }
                Poll::Pending
            }
            Poll::Ready(Some(Chunk::Frame(bytes))) => {
                this.demand_in_flight = false;
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            Poll::Ready(None) => {
                this.demand_in_flight = false;
                if this.abort.load(Ordering::SeqCst) {
                    this.aborted = true;
                    return Poll::Ready(Some(Err(SseAborted)));
                }
                if let Some(done) = this.finished.take() {
                    done.send(()).ok();
                }
                Poll::Ready(None)
            }
        }
    }
}

/// The pump's timing (tests shorten them).
#[derive(Debug, Clone, Copy)]
pub struct SseTiming {
    /// Heartbeat interval.
    pub heartbeat: Duration,
    /// How long a blocked client may stay blocked.
    pub drain_timeout: Duration,
}

/// A cursor the SSE pump drives (the turn-stream, run and progress cursors all share the pump).
pub trait SseCursor: Send {
    /// Next frames.
    fn pull(&mut self) -> Pull;
    /// Waits for a change or for the cursor's close.
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
    /// Releases the cursor; `finished` after a clean end was delivered.
    fn close(&mut self, finished: bool);
    /// Whether the cursor has already closed (revocation, cap eviction or service close).
    fn is_closed(&self) -> bool {
        false
    }
}

impl SseCursor for EventCursor {
    fn pull(&mut self) -> Pull {
        EventCursor::pull(self)
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(EventCursor::changed(self))
    }

    fn close(&mut self, finished: bool) {
        EventCursor::close(self, finished);
    }

    fn is_closed(&self) -> bool {
        EventCursor::is_closed(self)
    }
}

impl Default for SseTiming {
    fn default() -> Self {
        Self { heartbeat: HEARTBEAT, drain_timeout: DRAIN_TIMEOUT }
    }
}

/// The event-stream response headers.
pub fn sse_headers() -> Vec<(String, String)> {
    vec![
        ("aiden-protocol-version".into(), aiden_remote_proto::PROTOCOL_VERSION.to_string()),
        ("cache-control".into(), "no-store".into()),
        ("connection".into(), "keep-alive".into()),
        ("content-type".into(), "text/event-stream; charset=utf-8".into()),
        ("x-accel-buffering".into(), "no".into()),
        ("x-content-type-options".into(), "nosniff".into()),
    ]
}

/// Opens a cursor stream: the reply to send now, with a pump spawned on the current runtime.
/// `shutdown` drops the connection (revocation, server stop). `on_close(finished)` runs once.
pub fn open_cursor_sse(
    cursor: EventCursor,
    timing: SseTiming,
    shutdown: CancellationToken,
    on_close: Option<Arc<dyn Fn(bool) + Send + Sync>>,
) -> Reply {
    open_cursor_sse_boxed(Box::new(cursor), timing, shutdown, on_close, Vec::new())
}

/// [`open_cursor_sse`] over any [`SseCursor`], with headers the stream's protocol adds.
pub fn open_cursor_sse_boxed(
    cursor: Box<dyn SseCursor>,
    timing: SseTiming,
    shutdown: CancellationToken,
    on_close: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    extra_headers: Vec<(String, String)>,
) -> Reply {
    let (sender, receiver) = mpsc::channel(CHANNEL_FRAMES);
    let (finished_tx, finished_rx) = oneshot::channel();
    let abort = Arc::new(AtomicBool::new(false));
    tokio::spawn(pump(
        cursor,
        sender,
        PumpState { finished: finished_rx, abort: Arc::clone(&abort), timing, shutdown, on_close },
    ));
    let mut headers = sse_headers();
    headers.extend(extra_headers);
    Reply {
        status: 200,
        headers,
        body: ReplyBody::Sse(SseBody {
            receiver,
            demand: None,
            demand_in_flight: false,
            finished: Some(finished_tx),
            abort,
            aborted: false,
        }),
    }
}

/// [`open_cursor_sse_boxed`] for full-snapshot coalescing streams (such as chat progress):
/// pulls from `cursor` only when the HTTP body polls for the next frame, so a blocked socket
/// never pulls or buffers stale intermediate snapshots ahead of the write buffer.
pub fn open_cursor_sse_demand(
    cursor: Box<dyn SseCursor>,
    timing: SseTiming,
    shutdown: CancellationToken,
    on_close: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    extra_headers: Vec<(String, String)>,
) -> Reply {
    let (sender, receiver) = mpsc::channel(1);
    let (demand_tx, demand_rx) = mpsc::channel(1);
    let (finished_tx, finished_rx) = oneshot::channel();
    let abort = Arc::new(AtomicBool::new(false));
    tokio::spawn(demand_pump(
        cursor,
        sender,
        demand_rx,
        PumpState { finished: finished_rx, abort: Arc::clone(&abort), timing, shutdown, on_close },
    ));
    let mut headers = sse_headers();
    headers.extend(extra_headers);
    Reply {
        status: 200,
        headers,
        body: ReplyBody::Sse(SseBody {
            receiver,
            demand: Some(demand_tx),
            demand_in_flight: false,
            finished: Some(finished_tx),
            abort,
            aborted: false,
        }),
    }
}

/// How long a server that stops still gives a progress stream: a change that was published right before
/// waits for its turn (changes are bundled), and the client has to ask for it.
const LAST_FRAME_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

enum Step {
    Continue,
    Wait,
    Ended,
    Abort,
}

struct PumpState {
    finished: oneshot::Receiver<()>,
    abort: Arc<AtomicBool>,
    timing: SseTiming,
    shutdown: CancellationToken,
    on_close: Option<Arc<dyn Fn(bool) + Send + Sync>>,
}

async fn pump(mut cursor: Box<dyn SseCursor>, sender: mpsc::Sender<Chunk>, state: PumpState) {
    let mut heartbeat =
        tokio::time::interval_at(tokio::time::Instant::now() + state.timing.heartbeat, state.timing.heartbeat);
    let mut queued = VecDeque::<String>::new();
    let outcome = loop {
        // Stop pulling while the client is blocked; past the drain timeout, or once the cursor gave it
        // up (a phone over its limit), it is dropped.
        let drained = tokio::time::timeout(state.timing.drain_timeout, sender.reserve());
        tokio::pin!(drained);
        let mut may_change = true;
        let reserved = loop {
            if cursor.is_closed() {
                break None;
            }
            tokio::select! {
                biased;
                reserved = &mut drained => break reserved.ok().and_then(Result::ok),
                // What was read before the stop is still sent.
                () = state.shutdown.cancelled(), if queued.is_empty() => break None,
                // A stream that is over still has its last frames to send.
                changed = cursor.changed(), if may_change => may_change = changed,
            }
        };
        let Some(permit) = reserved else { break Step::Abort };
        if let Some(frame) = queued.pop_front() {
            permit.send(Chunk::Frame(Bytes::from(frame)));
            continue;
        }
        let step = match cursor.pull() {
            Pull::Frames(frames) => {
                queued.extend(frames);
                if let Some(first) = queued.pop_front() {
                    permit.send(Chunk::Frame(Bytes::from(first)));
                }
                Step::Continue
            }
            Pull::Wait => {
                drop(permit);
                Step::Wait
            }
            Pull::End => {
                drop(permit);
                Step::Ended
            }
            Pull::Abort => {
                drop(permit);
                Step::Abort
            }
        };
        match step {
            Step::Continue => {}
            Step::Ended | Step::Abort => break step,
            Step::Wait => {
                // A change comes before the stop: the server stops right after the replies ended, and
                // the client still hears how. Main writes such a frame the moment it is published.
                tokio::select! {
                    biased;
                    () = sender.closed() => break Step::Abort,
                    changed = cursor.changed() => if !changed { break Step::Abort },
                    () = state.shutdown.cancelled() => break Step::Abort,
                    _ = heartbeat.tick() => {
                        match sender.try_send(Chunk::Frame(Bytes::from_static(b": heartbeat\n\n"))) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break Step::Abort,
                        }
                    }
                }
            }
        }
    };
    finish_pump(cursor, sender, state, outcome).await;
}

async fn demand_pump(
    mut cursor: Box<dyn SseCursor>,
    sender: mpsc::Sender<Chunk>,
    mut demand_rx: mpsc::Receiver<()>,
    state: PumpState,
) {
    let mut heartbeat =
        tokio::time::interval_at(tokio::time::Instant::now() + state.timing.heartbeat, state.timing.heartbeat);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut queued = VecDeque::<String>::new();
    let mut last_frame = None;
    let mut last_frame_by = || *last_frame.get_or_insert_with(|| tokio::time::Instant::now() + LAST_FRAME_WAIT);
    let outcome = 'outer: loop {
        // Wait until the connection polls for the next frame. While the socket is blocked, do
        // not pull from `cursor` so full-snapshot sources coalesce intermediate updates in place
        // and heartbeats are skipped; staying blocked past `drain_timeout` drops the connection.
        let drain_deadline = tokio::time::sleep(state.timing.drain_timeout);
        tokio::pin!(drain_deadline);
        let demanded = loop {
            if cursor.is_closed() {
                break false;
            }
            tokio::select! {
                biased;
                () = sender.closed() => break false,
                demand = demand_rx.recv() => break demand.is_some(),
                () = state.shutdown.cancelled() => {
                    break matches!(tokio::time::timeout_at(last_frame_by(), demand_rx.recv()).await, Ok(Some(())));
                }
                () = &mut drain_deadline => break false,
                changed = cursor.changed() => {
                    if !changed || cursor.is_closed() {
                        break false;
                    }
                }
            }
        };
        if !demanded {
            break Step::Abort;
        }
        loop {
            if let Some(frame) = queued.pop_front() {
                if sender.send(Chunk::Frame(Bytes::from(frame))).await.is_err() {
                    break 'outer Step::Abort;
                }
                continue 'outer;
            }
            match cursor.pull() {
                Pull::Frames(frames) => {
                    let mut iter = frames.into_iter();
                    if let Some(first) = iter.next() {
                        queued.extend(iter);
                        if sender.send(Chunk::Frame(Bytes::from(first))).await.is_err() {
                            break 'outer Step::Abort;
                        }
                        continue 'outer;
                    }
                }
                Pull::Wait => {}
                Pull::End => break 'outer Step::Ended,
                Pull::Abort => break 'outer Step::Abort,
            }
            tokio::select! {
                biased;
                () = sender.closed() => break 'outer Step::Abort,
                // As in `pump`: what was published before the stop is still sent.
                changed = cursor.changed() => {
                    if !changed || cursor.is_closed() {
                        break 'outer Step::Abort;
                    }
                }
                () = state.shutdown.cancelled() => {
                    let changed = tokio::time::timeout_at(last_frame_by(), cursor.changed()).await;
                    if changed != Ok(true) || cursor.is_closed() {
                        break 'outer Step::Abort;
                    }
                }
                _ = heartbeat.tick() => {
                    if sender.send(Chunk::Frame(Bytes::from_static(b": heartbeat\n\n"))).await.is_err() {
                        break 'outer Step::Abort;
                    }
                    continue 'outer;
                }
            }
        }
    };
    finish_pump(cursor, sender, state, outcome).await;
}

async fn finish_pump(mut cursor: Box<dyn SseCursor>, sender: mpsc::Sender<Chunk>, state: PumpState, outcome: Step) {
    let delivered = match outcome {
        Step::Ended => {
            drop(sender);
            // The connection reads to the end of the channel; that confirms delivery. A client
            // that never confirms past the drain timeout is dropped, exactly as the TS
            // `response.destroy()` in the blocked-end timer.
            match tokio::time::timeout(state.timing.drain_timeout, state.finished).await {
                Ok(Ok(())) => true,
                _ => {
                    state.abort.store(true, Ordering::SeqCst);
                    false
                }
            }
        }
        _ => {
            state.abort.store(true, Ordering::SeqCst);
            drop(sender);
            false
        }
    };
    cursor.close(delivered);
    if let Some(on_close) = state.on_close {
        on_close(delivered);
    }
}

/// The response body of a host feed (`GET /host/events`), fed by [`aiden_remote_host::host_feed::HostFeedService`].
pub struct HostFeedBody {
    receiver: mpsc::UnboundedReceiver<Chunk>,
    finished: Option<oneshot::Sender<()>>,
    abort: Arc<AtomicBool>,
    aborted: bool,
}

impl HostFeedBody {
    /// The next frame (tests read the stream without a socket).
    pub async fn next_frame(&mut self) -> Option<Bytes> {
        match self.receiver.recv().await {
            Some(Chunk::Frame(bytes)) => Some(bytes),
            None => {
                if self.abort.load(Ordering::SeqCst) {
                    self.aborted = true;
                } else if let Some(done) = self.finished.take() {
                    done.send(()).ok();
                }
                None
            }
        }
    }

    /// Whether the feed was destroyed (revocation or server stop).
    pub fn was_aborted(&self) -> bool {
        self.aborted
    }
}

impl Body for HostFeedBody {
    type Data = Bytes;
    type Error = SseAborted;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, SseAborted>>> {
        match self.receiver.poll_recv(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Chunk::Frame(bytes))) => Poll::Ready(Some(Ok(Frame::data(bytes)))),
            Poll::Ready(None) => {
                if self.abort.load(Ordering::SeqCst) {
                    self.aborted = true;
                    return Poll::Ready(Some(Err(SseAborted)));
                }
                if let Some(done) = self.finished.take() {
                    done.send(()).ok();
                }
                Poll::Ready(None)
            }
        }
    }
}

struct ChannelSink {
    sender: mpsc::UnboundedSender<Chunk>,
    destroyed: AtomicBool,
    /// `response.destroy()` aborts the body instead of ending it cleanly.
    abort: Arc<AtomicBool>,
}

impl aiden_remote_host::host_feed::HostFeedSink for ChannelSink {
    fn write_head(&self, _status: u16, _headers: &[(String, String)]) {}
    fn write(&self, frame: &str) -> bool {
        self.sender.send(Chunk::Frame(Bytes::from(frame.to_owned()))).is_ok()
    }
    fn end(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
    fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        self.abort.store(true, Ordering::SeqCst);
        self.sender.send(Chunk::Frame(Bytes::new())).ok();
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
}

/// Opens a live host feed (`hostFeed.open`): refresh, run the revocation fence `admit`, then the
/// 200 reply with the service's subscription writing frames into it. As in TS, nothing is written
/// before the fence passes: a failed opening read or a revocation that won while the feed was
/// opening answers with that error instead of a 200 stream. `shutdown` ends the subscription.
/// The service's own heartbeat frames keep an idle stream open.
pub async fn open_host_feed_sse(
    service: Arc<aiden_remote_host::host_feed::HostFeedService>,
    device: aiden_remote_host::host_feed::HostFeedDevice,
    cursor: Option<String>,
    admit: Box<dyn FnOnce() -> aiden_remote_host::HostResult<()> + Send>,
    shutdown: CancellationToken,
) -> aiden_remote_host::HostResult<Reply> {
    let (sender, receiver) = mpsc::unbounded_channel();
    let (finished_tx, _finished_rx) = oneshot::channel();
    let abort = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(ChannelSink { sender, destroyed: AtomicBool::new(false), abort: Arc::clone(&abort) });
    let sink_for_open: Arc<dyn aiden_remote_host::host_feed::HostFeedSink> = sink;
    service.open(&device, cursor.as_deref(), sink_for_open, admit).await?;
    let revoke = Arc::clone(&service);
    let revoked_device = device.id.clone();
    tokio::spawn(async move {
        shutdown.cancelled().await;
        revoke.revoke_device(&revoked_device);
    });
    Ok(Reply {
        status: 200,
        headers: sse_headers(),
        body: ReplyBody::HostFeed(HostFeedBody { receiver, finished: Some(finished_tx), abort, aborted: false }),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use tokio::sync::Notify;

    use super::*;

    #[derive(Default)]
    struct Given {
        closed: AtomicBool,
        let_go: AtomicUsize,
        wake: Notify,
    }

    /// Always has a frame, until it is given up.
    struct Busy(Arc<Given>);

    impl SseCursor for Busy {
        fn pull(&mut self) -> Pull {
            Pull::Frames(vec!["data: x\n\n".to_owned()])
        }
        fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
            Box::pin(async {
                self.0.wake.notified().await;
                true
            })
        }
        fn close(&mut self, _finished: bool) {
            self.0.let_go.fetch_add(1, Ordering::SeqCst);
        }
        fn is_closed(&self) -> bool {
            self.0.closed.load(Ordering::SeqCst)
        }
    }

    /// A phone that reads too slowly loses its place when it is over its limit, not after the drain time.
    #[tokio::test]
    async fn a_client_that_was_given_up_is_let_go_while_it_still_blocks() {
        let given = Arc::new(Given::default());
        let reply = open_cursor_sse_boxed(
            Box::new(Busy(Arc::clone(&given))),
            SseTiming::default(),
            CancellationToken::new(),
            None,
            Vec::new(),
        );
        let ReplyBody::Sse(_blocked) = reply.body else { panic!("expected ReplyBody::Sse") };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(given.let_go.load(Ordering::SeqCst), 0);
        given.closed.store(true, Ordering::SeqCst);
        given.wake.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while given.let_go.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("its place is free");
    }

    /// A paired computer that is removed while it reads a run's events too slowly is let go at once.
    #[tokio::test]
    async fn the_run_stream_of_a_removed_device_ends_while_it_still_blocks() {
        use aiden_json::Value;
        use aiden_remote_host::HostResult;
        use aiden_remote_host::host_runs::{
            AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService,
            HostRunServiceOptions, InputAdmission, RunDevice,
        };
        use aiden_remote_host::util::BoxFut;
        let registry = Arc::new(HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 0.0))));
        registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
        for step in 0..3 * CHANNEL_FRAMES {
            registry.publish("run-1", "chat:status", &aiden_json::json!({ "phase": format!("step-{step}") }));
        }
        let service = HostRunService::new(HostRunServiceOptions {
            registry,
            controls: HostRunControls {
                cancel: Arc::new(|_: &str| false),
                approve: Arc::new(|_: &str, _: &str, _: &str, _: bool, _| false),
                answer: Arc::new(|_: &str, _: &str, _: &str, _: &Value| AskOutcome::Rejected),
                admit_input: Arc::new(|_: &str, _: &str, _, _: &str| {
                    Box::pin(async { Ok(InputAdmission::default()) }) as BoxFut<'static, HostResult<InputAdmission>>
                }),
            },
            now: Arc::new(|| 0.0),
            idempotency_ttl_ms: 600_000.0,
        });
        let device = |id: &str| RunDevice { id: id.to_owned(), capabilities: Vec::new(), device_type: None };
        let open = |id: &str| {
            let cursor = service.open_run_events(&device(id), "run-1", 0.0, None, false).unwrap();
            let timing = SseTiming::default();
            let reply = crate::run_events::open_run_sse(cursor, "epoch".to_owned(), timing, CancellationToken::new());
            let ReplyBody::Sse(body) = reply.body else { panic!("expected ReplyBody::Sse") };
            body
        };
        let (removed, other) = (open("removed"), open("other"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!removed.abort.load(Ordering::SeqCst));
        service.revoke_device("removed");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !removed.abort.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("its stream is over");
        assert!(!other.abort.load(Ordering::SeqCst));
    }
}
