//! port-of: main/services/aiden-remote-chat-progress.test.ts
//!
//! Progress SSE delivery parity over the production `progress_events_sse::open_progress_sse`
//! pump and `ServiceProgressPort`, driven through a real `hyper` HTTP/1 connection over a
//! backpressured `AsyncWrite` socket.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService};
use aiden_remote_host::chat_progress_agents::{AgentProgressPorts, AgentSnapshotList};
use aiden_remote_host::chat_progress_authorize::AuthorizedProgressChat;
use aiden_remote_host::ports::ChatProgressPort as _;
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_proto::Capability;
use aiden_remote_server::http::ReplyBody;
use aiden_remote_server::progress_events_sse::{ServiceProgressPort, open_progress_sse};
use aiden_remote_server::sse::SseTiming;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream, ReadBuf};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn todo_snapshot(status: &str) -> Value {
    json!({
        "version": 1,
        "chatId": "chat-1",
        "availability": "ready",
        "tasks": [{"id": 1, "subject": "Verify changes", "status": status}]
    })
}

fn run_v1(index: usize) -> Value {
    json!({
        "version": 1,
        "runId": format!("private-run-{index}"),
        "groupId": "private-group",
        "childId": format!("private-child-{index}"),
        "generationId": "generation-1",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "reviewer",
        "label": format!("Review changes #{index}"),
        "taskPreview": "Private child instruction",
        "state": "completed",
        "startedAt": 10 + index,
        "updatedAt": 20 + index,
        "finishedAt": 20 + index,
        "modelId": "test-model",
        "turns": 1,
        "tools": 2,
        "tokens": 30,
        "warnings": [],
        "terminalMarkdown": "Private child result"
    })
}

fn progress_fixture(agent_count: usize) -> (Arc<ChatProgressService>, Arc<ChatProgressEvents>) {
    let events = Arc::new(ChatProgressEvents::new());
    let service = Arc::new(
        ChatProgressService::from_ports(ChatProgressPorts {
            instance_id: "instance-1".to_owned(),
            authorize: Arc::new(|device_id, chat_id, _| {
                assert_eq!(device_id, "device-1");
                assert_eq!(chat_id, "chat-1");
                Box::pin(async move {
                    Ok(AuthorizedProgressChat {
                        id: "chat-1".to_owned(),
                        latest_generation_id: Some("generation-1".to_owned()),
                    })
                })
            }),
            app_controls_enabled: None,
            read_todo: Arc::new(|_| {
                let todo = todo_snapshot("pending");
                Box::pin(async move { Ok(todo) })
            }),
            events: Arc::clone(&events),
            now: Arc::new(|| 1000.0),
        })
        .with_agent_ports(AgentProgressPorts {
            read_agents: Some(Arc::new(move |_| {
                let runs: Vec<Value> = (0..agent_count).map(run_v1).collect();
                Box::pin(async move { Ok(AgentSnapshotList::Untrusted(runs)) })
            })),
            ..Default::default()
        }),
    );
    (service, events)
}

#[derive(Default)]
struct GateState {
    /// Block writes as soon as the initial `task_update` SSE frame finishes writing, so the
    /// subsequent `agents_update` hydration frame fills hyper's HTTP/1 write buffer and applies
    /// genuine socket backpressure before any later task updates arrive.
    arm_after_first_task_frame: bool,
    blocked: bool,
    seen: Vec<u8>,
    waker: Option<Waker>,
}

/// Controller for [`BackpressuredIo`]: waits until the server socket genuinely blocks in
/// `poll_write`, then signals `drain()` to resume socket writability.
#[derive(Clone)]
struct WriteGate {
    state: Arc<Mutex<GateState>>,
    blocked_notify: Arc<Notify>,
}

impl WriteGate {
    fn block_after_first_task_frame() -> Self {
        Self {
            state: Arc::new(Mutex::new(GateState { arm_after_first_task_frame: true, ..Default::default() })),
            blocked_notify: Arc::new(Notify::new()),
        }
    }

    async fn wait_until_blocked(&self) {
        loop {
            let notified = self.blocked_notify.notified();
            if self.state.lock().unwrap().waker.is_some() {
                return;
            }
            notified.await;
        }
    }

    fn drain(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap();
            state.blocked = false;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

struct BackpressuredIo {
    inner: DuplexStream,
    gate: WriteGate,
}

impl AsyncRead for BackpressuredIo {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// Finds the byte offset immediately after the `\n\n` terminator of the first `event: task_update`
/// SSE frame inside `combined`, returning the slice length within the newly appended buffer.
fn first_task_frame_cut(prefix_len: usize, combined: &[u8]) -> Option<usize> {
    const MARKER: &[u8] = b"event: task_update";
    const END: &[u8] = b"\n\n";
    let start = combined.windows(MARKER.len()).position(|window| window == MARKER)?;
    let tail_offset = combined[start..].windows(END.len()).position(|window| window == END)?;
    let end_abs = start + tail_offset + END.len();
    (end_abs >= prefix_len).then_some(end_abs - prefix_len)
}

impl AsyncWrite for BackpressuredIo {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let mut slice_len = buf.len();
        let mut arm_block_after = false;
        {
            let mut state = self.gate.state.lock().unwrap();
            if state.blocked {
                state.waker = Some(cx.waker().clone());
                self.gate.blocked_notify.notify_waiters();
                return Poll::Pending;
            }
            if state.arm_after_first_task_frame {
                let prefix_len = state.seen.len();
                let mut combined = Vec::with_capacity(prefix_len + buf.len());
                combined.extend_from_slice(&state.seen);
                combined.extend_from_slice(buf);
                if let Some(cut) = first_task_frame_cut(prefix_len, &combined) {
                    slice_len = cut;
                    arm_block_after = true;
                }
            }
        }
        if slice_len == 0 && arm_block_after {
            let mut state = self.gate.state.lock().unwrap();
            state.arm_after_first_task_frame = false;
            state.blocked = true;
            state.waker = Some(cx.waker().clone());
            self.gate.blocked_notify.notify_waiters();
            return Poll::Pending;
        }
        match Pin::new(&mut self.inner).poll_write(cx, &buf[..slice_len]) {
            Poll::Ready(Ok(written)) => {
                let mut state = self.gate.state.lock().unwrap();
                state.seen.extend_from_slice(&buf[..written]);
                if arm_block_after && written == slice_len {
                    state.arm_after_first_task_frame = false;
                    state.blocked = true;
                }
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        {
            let mut state = self.gate.state.lock().unwrap();
            if state.blocked {
                state.waker = Some(cx.waker().clone());
                self.gate.blocked_notify.notify_waiters();
                return Poll::Pending;
            }
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn read_until_contains(client: &mut DuplexStream, wire: &mut String, needle: &str) {
    let mut chunk = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !wire.contains(needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for `{needle}` in wire output:\n{wire}");
        let n = tokio::time::timeout(remaining, client.read(&mut chunk))
            .await
            .expect("client read timeout")
            .expect("client read ok");
        assert!(n > 0, "stream closed before `{needle}` arrived:\n{wire}");
        wire.push_str(std::str::from_utf8(&chunk[..n]).expect("utf8 wire bytes"));
    }
}

/// ts: a blocked subscriber stays open and receives only the newest snapshot once the socket drains
#[tokio::test]
async fn a_blocked_subscriber_stays_open_and_receives_only_the_newest_snapshot_once_the_socket_drains() {
    // 24 agents (~10 KiB JSON) fill hyper's 8 KiB write buffer when the socket blocks right after
    // the initial `task_update`, so hyper stops polling `SseBody::poll_frame` until drain.
    let (service, events) = progress_fixture(24);
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo_snapshot("pending"));

    let port = Arc::new(ServiceProgressPort { service: Arc::clone(&service) });
    let shutdown = CancellationToken::new();
    let gate = WriteGate::block_after_first_task_frame();
    let (server_stream, mut client_stream) = tokio::io::duplex(64 * 1024);
    let server_io = TokioIo::new(BackpressuredIo { inner: server_stream, gate: gate.clone() });

    let server_port = Arc::clone(&port);
    let server_shutdown = shutdown.clone();
    let server_task = tokio::spawn(async move {
        let svc = service_fn(move |_req: hyper::Request<Incoming>| {
            let port = Arc::clone(&server_port);
            let shutdown = server_shutdown.clone();
            async move {
                let cursor = port
                    .open_stream("device-1", "chat-1", &[Capability::TasksRead, Capability::AgentsRead], 0, None)
                    .await
                    .expect("open_stream")
                    .expect("progress cursor");
                let reply = open_progress_sse(cursor, SseTiming::default(), shutdown);
                let mut builder = hyper::Response::builder().status(reply.status);
                for (name, value) in &reply.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                let ReplyBody::Sse(body) = reply.body else { panic!("expected ReplyBody::Sse") };
                Ok::<_, Infallible>(builder.body(body).expect("build response"))
            }
        });
        let _ = http1::Builder::new().max_buf_size(8_192).serve_connection(server_io, svc).await;
    });

    client_stream
        .write_all(b"GET /chats/chat-1/progress/events HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .expect("write request");

    let mut wire = String::new();
    read_until_contains(&mut client_stream, &mut wire, "\"status\":\"pending\"").await;
    tokio::time::timeout(Duration::from_secs(2), gate.wait_until_blocked())
        .await
        .expect("server socket must hit backpressure");
    // Give hyper a tick to pull `agents_update` into its write buffer and stall on `can_buffer_body`.
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(wire.starts_with("HTTP/1.1 200 OK"), "{wire}");
    assert!(wire.to_ascii_lowercase().contains("aiden-progress-resumed: false"), "{wire}");
    assert_eq!(wire.matches("event: task_update").count(), 1, "initial hydration delivers one task_update:\n{wire}");
    assert!(!server_task.is_finished(), "blocked subscriber must stay open");

    // Publish two updates while the HTTP/1 socket is genuinely blocked in `poll_write`.
    for status in ["in_progress", "completed"] {
        events.durable_todo("chat-1", "generation-1", todo_snapshot(status));
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // Nothing else may be written while the socket stays blocked.
    let mut probe = [0u8; 256];
    let unexpected = tokio::time::timeout(Duration::from_millis(50), client_stream.read(&mut probe)).await;
    assert!(unexpected.is_err(), "nothing more is queued to the socket while blocked");
    assert_eq!(wire.matches("event: task_update").count(), 1, "still only initial task_update before drain");
    assert!(!server_task.is_finished(), "subscriber stays open under backpressure");

    // Drain the socket: hyper flushes `agents_update`, then polls `open_progress_sse` once and
    // receives only the coalesced `completed` snapshot.
    gate.drain();
    read_until_contains(&mut client_stream, &mut wire, "\"status\":\"completed\"").await;
    // Wait briefly to confirm no extra stale task_update frame trails behind.
    let mut trailing = [0u8; 4096];
    if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(150), client_stream.read(&mut trailing)).await
        && n > 0
    {
        wire.push_str(std::str::from_utf8(&trailing[..n]).expect("utf8"));
    }

    assert!(wire.contains("event: agents_update"), "agents_update must be delivered:\n{wire}");
    assert_eq!(
        wire.matches("event: task_update").count(),
        2,
        "intermediate snapshots coalesce into one frame:\n{wire}"
    );
    assert!(!wire.contains("\"status\":\"in_progress\""), "intermediate snapshot must not be sent:\n{wire}");
    assert!(wire.contains("\"status\":\"completed\""), "newest snapshot must be delivered:\n{wire}");
    assert!(!server_task.is_finished(), "subscriber remains open after drain");

    service.close();
    shutdown.cancel();
    drop(client_stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn demand_driven_progress_sse_coalesces_without_prebuffering_stale_snapshots() {
    let (service, events) = progress_fixture(1);
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo_snapshot("pending"));

    let stream = service
        .open_events("device-1", "chat-1", &[Capability::TasksRead, Capability::AgentsRead], 0, None)
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let reply = open_progress_sse(Box::new(stream), SseTiming::default(), shutdown.clone());
    let ReplyBody::Sse(mut body) = reply.body else { panic!("expected ReplyBody::Sse") };

    let first = String::from_utf8(body.next_frame().await.expect("initial task_update").to_vec()).unwrap();
    let second = String::from_utf8(body.next_frame().await.expect("initial agents_update").to_vec()).unwrap();
    assert!(first.contains("event: task_update") && first.contains("\"status\":\"pending\""));
    assert!(second.contains("event: agents_update"));
    assert!(!body.was_aborted());

    // Stop polling `SseBody` (simulates a blocked writer): `open_progress_sse` must not pre-pull.
    for status in ["in_progress", "completed"] {
        events.durable_todo("chat-1", "generation-1", todo_snapshot(status));
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let next = tokio::time::timeout(Duration::from_secs(1), body.next_frame())
        .await
        .expect("coalesced frame arrives on drain")
        .expect("stream stays open");
    let text = String::from_utf8(next.to_vec()).unwrap();
    assert!(text.contains("event: task_update"));
    assert!(text.contains("\"status\":\"completed\""), "only newest snapshot delivered: {text}");
    assert!(!text.contains("\"status\":\"in_progress\""));
    assert!(!body.was_aborted());

    let extra = tokio::time::timeout(Duration::from_millis(150), body.next_frame()).await;
    assert!(extra.is_err(), "no stale intermediate frame trails behind");

    service.close();
}

#[tokio::test]
async fn blocked_progress_sse_closes_immediately_on_revocation_without_waiting_for_drain() {
    let (service, events) = progress_fixture(1);
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo_snapshot("pending"));

    let stream = service
        .open_events("device-1", "chat-1", &[Capability::TasksRead, Capability::AgentsRead], 0, None)
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let reply = open_progress_sse(Box::new(stream), SseTiming::default(), shutdown.clone());
    let ReplyBody::Sse(mut body) = reply.body else { panic!("expected ReplyBody::Sse") };

    let first = String::from_utf8(body.next_frame().await.expect("task frame").to_vec()).unwrap();
    let second = String::from_utf8(body.next_frame().await.expect("agents frame").to_vec()).unwrap();
    assert!(first.contains("event: task_update"));
    assert!(second.contains("event: agents_update"));

    service.revoke_device("device-1");
    let next = tokio::time::timeout(Duration::from_secs(1), body.next_frame()).await.expect("revocation aborts fast");
    assert!(next.is_none());
    assert!(body.was_aborted());
    service.close();
}

/// The state published right before the server stops reaches a client that has not asked for it yet.
#[tokio::test]
async fn the_last_progress_frame_before_a_stop_is_sent() {
    let (service, events) = progress_fixture(1);
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo_snapshot("pending"));
    let stream = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
    let shutdown = CancellationToken::new();
    let reply = open_progress_sse(Box::new(stream), SseTiming::default(), shutdown.clone());
    let ReplyBody::Sse(mut body) = reply.body else { panic!("expected ReplyBody::Sse") };
    assert!(body.next_frame().await.is_some());

    events.durable_todo("chat-1", "generation-1", todo_snapshot("completed"));
    shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let last = String::from_utf8(body.next_frame().await.expect("the last state").to_vec()).unwrap();
    assert!(last.contains("\"status\":\"completed\""), "{last}");
    let end = tokio::time::timeout(Duration::from_secs(1), body.next_frame()).await.expect("the stop ends it");
    assert!(end.is_none() && body.was_aborted());
    service.close();
}

#[tokio::test]
async fn stalled_progress_sse_aborts_after_drain_timeout() {
    let (service, events) = progress_fixture(1);
    events.begin("chat-1", "generation-1");
    events.durable_todo("chat-1", "generation-1", todo_snapshot("pending"));

    let stream = service.open_events("device-1", "chat-1", &[Capability::TasksRead], 0, None).await.unwrap();
    let shutdown = CancellationToken::new();
    let timing = SseTiming { heartbeat: Duration::from_millis(50), drain_timeout: Duration::from_millis(150) };
    let reply = open_progress_sse(Box::new(stream), timing, shutdown);
    let ReplyBody::Sse(mut body) = reply.body else { panic!("expected ReplyBody::Sse") };

    let first = String::from_utf8(body.next_frame().await.expect("task frame").to_vec()).unwrap();
    assert!(first.contains("event: task_update"));

    // Stay blocked past `drain_timeout`, publishing an update in between (must not reset timeout).
    tokio::time::sleep(Duration::from_millis(80)).await;
    events.durable_todo("chat-1", "generation-1", todo_snapshot("in_progress"));
    tokio::time::sleep(Duration::from_millis(150)).await;

    let end = tokio::time::timeout(Duration::from_secs(1), body.next_frame()).await.expect("timeout aborts stream");
    assert!(end.is_none());
    assert!(body.was_aborted());
    service.close();
}
