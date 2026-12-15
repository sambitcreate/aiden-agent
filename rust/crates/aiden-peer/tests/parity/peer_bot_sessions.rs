//! port-of: main/services/peer-bot-sessions.test.ts
//!
//! Shared peer Bot session SSE streams via `PeerHostManager`: ref-counting, immediate reopen
//! on clean close with backoff on repeated closes, 404/403 gone vs 429 retry, malformed frame
//! drop+retry, unsupported host refusal, forward-compatible degradation/resync.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_peer::PEER_BOT_SESSION_CHANNEL;
use aiden_peer::manager::{
    ConnectionStateLookup, PEER_BACKOFF_STEPS_MS, PeerHostManager, PeerHostManagerOptions, PeerManagerRegistry,
};
use aiden_peer::registry::{PeerRegistryError, PeerRegistryRequestOptions, PeerRegistryResponse};
use aiden_peer::transport::{
    PeerRequest, PeerStreamEnd, PeerStreamEndReason, PeerTransportError, PeerTransportErrorCode,
};
use aiden_peer::types::{PeerConnectionState, PeerHostView};
use aiden_remote_proto::PROTOCOL_VERSION;
use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::remote_chat_support::FakeTimers;

async fn settle() {
    for _ in 0..25 {
        tokio::task::yield_now().await;
    }
}

fn default_view() -> PeerHostView {
    PeerHostView {
        id: "host_a".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["bot-durable-session-v1".to_owned(), "bot-activity-v1".to_owned()],
        capabilities: vec![
            "chat:read".to_owned(),
            "chat:write".to_owned(),
            "bot:read".to_owned(),
            "bot:write".to_owned(),
        ],
        routes: None,
        active_route_kind: None,
        has_suppressed_routes: None,
    }
}

fn frame(ty: &str, seq: u64, payload: Value, epoch: &str) -> String {
    let body = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "botId": "bot_1",
        "epoch": epoch,
        "seq": seq,
        "type": ty,
        "payload": payload,
    });
    format!("id: {epoch}:{seq}\nevent: {ty}\ndata: {}", aiden_json::to_string(&body))
}

fn snapshot(epoch: &str, text: &str) -> String {
    frame(
        "snapshot",
        0,
        json!({
            "session": {
                "botId": "bot_1",
                "epoch": epoch,
                "seq": 0,
                "state": "idle",
                "interrupted": false,
                "entries": [{ "type": "message", "id": "m1", "role": "user", "text": text }],
                "hasOlder": false,
                "question": null,
                "approval": null,
            }
        }),
        epoch,
    )
}

#[derive(Clone)]
struct OpenStream {
    path: String,
    on_frame: Arc<Mutex<Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>>>,
    finish: Arc<Mutex<Option<oneshot::Sender<Result<PeerRegistryResponse, PeerRegistryError>>>>>,
    aborted: Arc<AtomicBool>,
}

impl OpenStream {
    fn send(&self, text: &str) {
        if let Some(cb) = self.on_frame.lock().unwrap().as_mut() {
            cb(text);
        }
    }
    fn end(&self) {
        if let Some(tx) = self.finish.lock().unwrap().take() {
            drop(tx.send(Ok(PeerRegistryResponse::StreamEnd(PeerStreamEnd { reason: PeerStreamEndReason::Eof }))));
        }
    }
    fn refuse(&self, status: u16) {
        if let Some(tx) = self.finish.lock().unwrap().take() {
            drop(tx.send(Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::RequestFailed,
                Some(status),
                None,
                None,
                None,
                None,
            )))));
        }
    }
    fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

struct FakeRegistry {
    view: PeerHostView,
    streams: Arc<Mutex<Vec<OpenStream>>>,
}

#[async_trait]
impl PeerManagerRegistry for FakeRegistry {
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        Ok(vec![self.view.clone()])
    }
    async fn connect(
        &self,
        _host_id: &str,
        _signal: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<PeerHostView, PeerRegistryError> {
        Ok(self.view.clone())
    }
    async fn request(
        &self,
        _host_id: &str,
        input: PeerRequest,
        on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        _options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        let (tx, rx) = oneshot::channel();
        let aborted = Arc::new(AtomicBool::new(false));
        let finish = Arc::new(Mutex::new(Some(tx)));
        if let Some(cancel) = input.signal.clone() {
            let ab = Arc::clone(&aborted);
            let fin = Arc::clone(&finish);
            tokio::spawn(async move {
                cancel.cancelled().await;
                ab.store(true, Ordering::SeqCst);
                if let Some(tx) = fin.lock().unwrap().take() {
                    drop(tx.send(Err(PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )))));
                }
            });
        }
        let open = OpenStream { path: input.path, on_frame: Arc::new(Mutex::new(on_frame)), finish, aborted };
        self.streams.lock().unwrap().push(open);
        if let Some(on_open) = input.on_open {
            on_open();
        }
        rx.await.unwrap_or_else(|_| {
            Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                None,
                None,
                None,
            )))
        })
    }
    async fn set_enabled(&self, _host_id: &str, _enabled: bool) -> Result<(), PeerRegistryError> {
        Ok(())
    }
    async fn remove(&self, _host_id: &str) -> Result<(), PeerRegistryError> {
        Ok(())
    }
    fn on_changed(&self, _cb: Arc<dyn Fn() + Send + Sync>) -> u64 {
        1
    }
    fn off_changed(&self, _id: u64) {}
    fn attach_connection_state(&self, _state: ConnectionStateLookup) {}
}

struct Harness {
    manager: PeerHostManager,
    timers: Arc<FakeTimers>,
    streams: Arc<Mutex<Vec<OpenStream>>>,
    messages: Arc<Mutex<Vec<Value>>>,
}

fn harness(view: PeerHostView) -> Harness {
    let timers = FakeTimers::new(1_000_000);
    let streams = Arc::new(Mutex::new(Vec::new()));
    let messages = Arc::new(Mutex::new(Vec::new()));
    let msg_clone = Arc::clone(&messages);
    let timers_now = Arc::clone(&timers);
    let registry = Arc::new(FakeRegistry { view, streams: Arc::clone(&streams) });
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry,
        broadcast: Arc::new(move |channel, payload| {
            if channel == PEER_BOT_SESSION_CHANNEL {
                msg_clone.lock().unwrap().push(payload);
            }
        }),
        timers: Some(timers.clone()),
        now: Some(Arc::new(move || timers_now.now.load(Ordering::SeqCst))),
        random: Some(Arc::new(|| 0.5)),
    });
    Harness { manager, timers, streams, messages }
}

fn events(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .filter(|m| m.get("kind").and_then(Value::as_str) == Some("event"))
        .filter_map(|m| m.get("event").cloned())
        .collect()
}

/// ts: windows following one host Bot share a single session stream and get its parsed events
#[tokio::test]
async fn windows_following_one_host_bot_share_a_single_session_stream_and_get_its_parsed_events() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    let a = h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    let b = h.manager.bot_session_subscribe("host_a", "bot_1", "window-b").await.unwrap();
    settle().await;
    assert_ne!(a.subscription_id, b.subscription_id);
    {
        let streams = h.streams.lock().unwrap();
        assert_eq!(streams.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), vec!["/bots/bot_1/session/events"]);
        streams[0].send(&snapshot("e1", "hello"));
        streams[0].send(&frame("state", 1, json!({ "state": "running", "interrupted": false }), "e1"));
        streams[0].send(&frame("partial", 2, json!({ "text": "Hi th" }), "e1"));
    }
    settle().await;
    {
        let msgs = h.messages.lock().unwrap();
        let ev_list = events(&msgs);
        let evs: Vec<(&str, u64)> = ev_list
            .iter()
            .map(|e| {
                (e.get("type").and_then(Value::as_str).unwrap(), e.get("seq").and_then(Value::as_f64).unwrap() as u64)
            })
            .collect();
        assert_eq!(evs, vec![("snapshot", 0), ("state", 1), ("partial", 2)]);
        assert!(msgs.iter().any(|m| {
            m.get("kind").and_then(Value::as_str) == Some("state")
                && m.get("state").and_then(Value::as_str) == Some("streaming")
        }));
    }

    assert!(h.manager.bot_session_unsubscribe(&a.subscription_id, "window-a"));
    assert!(!h.streams.lock().unwrap()[0].is_aborted());
    assert!(!h.manager.bot_session_unsubscribe(&a.subscription_id, "window-b"));
    h.manager.release_owner("window-b");
    settle().await;
    assert!(h.streams.lock().unwrap()[0].is_aborted());
    h.manager.close();
}

/// ts: a closed session reopens at once and adopts the new epoch's snapshot; a host that keeps closing backs off
#[tokio::test]
async fn a_closed_session_reopens_at_once_and_adopts_the_new_epochs_snapshot() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    {
        let s = h.streams.lock().unwrap()[0].clone();
        s.send(&snapshot("e1", "before"));
        s.send(&frame("closed", 1, json!({}), "e1"));
        s.end();
    }
    settle().await;
    assert_eq!(h.streams.lock().unwrap().len(), 2);
    assert!(!h.messages.lock().unwrap().iter().any(|m| {
        m.get("kind").and_then(Value::as_str) == Some("state")
            && m.get("state").and_then(Value::as_str) == Some("waiting")
    }));
    {
        let s = h.streams.lock().unwrap()[1].clone();
        s.send(&snapshot("e2", "after"));
    }
    settle().await;
    {
        let msgs = h.messages.lock().unwrap();
        let seen = events(&msgs);
        let last = seen.last().unwrap();
        assert_eq!(last.get("type").and_then(Value::as_str), Some("snapshot"));
        assert_eq!(last.get("epoch").and_then(Value::as_str), Some("e2"));
    }
    for idx in [1usize, 2usize] {
        let s = h.streams.lock().unwrap()[idx].clone();
        s.send(&frame("closed", 1, json!({}), "e1"));
        s.end();
        settle().await;
    }
    assert_eq!(h.streams.lock().unwrap().len(), 3);
    h.timers.advance(PEER_BACKOFF_STEPS_MS[0] as i64 * 2);
    settle().await;
    assert_eq!(h.streams.lock().unwrap().len(), 4);
    h.manager.close();
}

/// ts: a refused stream ends for good and tells the windows the Bot is gone
#[tokio::test]
async fn a_refused_stream_ends_for_good_and_tells_the_windows_the_bot_is_gone() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    let sub = h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    h.streams.lock().unwrap()[0].refuse(404);
    settle().await;
    h.timers.advance(60_000);
    settle().await;
    assert_eq!(h.streams.lock().unwrap().len(), 1);
    let msgs = h.messages.lock().unwrap();
    let final_msg = msgs.last().unwrap();
    assert_eq!(final_msg.get("kind").and_then(Value::as_str), Some("state"));
    assert_eq!(final_msg.get("state").and_then(Value::as_str), Some("gone"));
    assert!(!h.manager.bot_session_unsubscribe(&sub.subscription_id, "window-a"));
    h.manager.close();
}

/// ts: a busy host's refusal is retried, and the Bot is not reported gone
#[tokio::test]
async fn a_busy_hosts_refusal_is_retried_and_the_bot_is_not_reported_gone() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    h.streams.lock().unwrap()[0].refuse(429);
    settle().await;
    assert!(!h.messages.lock().unwrap().iter().any(|m| {
        m.get("kind").and_then(Value::as_str) == Some("state") && m.get("state").and_then(Value::as_str) == Some("gone")
    }));
    h.timers.advance(60_000);
    settle().await;
    assert_eq!(h.streams.lock().unwrap().len(), 2);
    h.streams.lock().unwrap()[1].send(&snapshot("e1", "back"));
    settle().await;
    let msgs = h.messages.lock().unwrap();
    let seen = events(&msgs);
    assert_eq!(seen.last().unwrap().get("type").and_then(Value::as_str), Some("snapshot"));
    h.manager.close();
}

/// ts: a malformed frame drops the connection, forwards nothing and retries
#[tokio::test]
async fn a_malformed_frame_drops_the_connection_forwards_nothing_and_retries() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    h.streams.lock().unwrap()[0].send(&frame("snapshot", 0, json!({ "session": { "botId": "bot_1" } }), "e1"));
    settle().await;
    assert!(h.streams.lock().unwrap()[0].is_aborted());
    assert!(events(&h.messages.lock().unwrap()).is_empty());
    h.timers.advance(PEER_BACKOFF_STEPS_MS[1] as i64);
    settle().await;
    assert_eq!(h.streams.lock().unwrap().len(), 2);
    h.manager.close();
}

/// ts: a host that does not share its Bots' sessions refuses the subscription
#[tokio::test]
async fn a_host_that_does_not_share_its_bots_sessions_refuses_the_subscription() {
    let mut v = default_view();
    v.features = vec!["host-events-v1".to_owned()];
    let h = harness(v);
    h.manager.when_ready().await;
    let err = h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap_err();
    assert!(err.contains("does not share"));
    assert_eq!(h.streams.lock().unwrap().len(), 0);
    h.manager.close();
}

/// ts: a newer host's session opens here: unknown states, entries and events degrade instead of failing
#[tokio::test]
async fn a_newer_hosts_session_opens_here_unknown_states_entries_and_events_degrade_instead_of_failing() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    {
        let s = h.streams.lock().unwrap()[0].clone();
        s.send(&frame(
            "snapshot",
            0,
            json!({
                "session": {
                    "botId": "bot_1",
                    "epoch": "e1",
                    "seq": 0,
                    "state": "hibernating",
                    "interrupted": false,
                    "entries": [
                        { "type": "message", "id": "m1", "role": "user", "text": "Book the flight" },
                        { "type": "hand_off", "id": "h1", "text": "Sign in for me" },
                    ],
                    "hasOlder": false,
                    "question": null,
                    "approval": null,
                    "pausedBy": "person",
                }
            }),
            "e1",
        ));
        s.send(&frame("hand_off", 1, json!({ "handOff": { "id": "h1" } }), "e1"));
        s.send(&frame("partial", 2, json!({ "text": "Still here" }), "e1"));
    }
    settle().await;
    let msgs = h.messages.lock().unwrap();
    let seen = events(&msgs);
    let opened = &seen[0];
    assert_eq!(opened.get("type").and_then(Value::as_str), Some("snapshot"));
    let sess = opened.get("payload").unwrap().get("session").unwrap();
    assert_eq!(sess.get("state").and_then(Value::as_str), Some("unavailable"));
    let ids: Vec<&str> = sess
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(ids, vec!["m1"]);
    assert!(msgs.iter().any(|m| m.get("kind").and_then(Value::as_str) == Some("resync")));
    assert_eq!(seen.last().unwrap().get("type").and_then(Value::as_str), Some("partial"));
    assert_eq!(h.streams.lock().unwrap().len(), 1);
    assert!(!h.streams.lock().unwrap()[0].is_aborted());
    h.manager.close();
}

/// ts: a frame that is not a Bot session event at all still fails the stream
#[tokio::test]
async fn a_frame_that_is_not_a_bot_session_event_at_all_still_fails_the_stream() {
    let h = harness(default_view());
    h.manager.when_ready().await;
    settle().await;
    h.manager.bot_session_subscribe("host_a", "bot_1", "window-a").await.unwrap();
    settle().await;
    {
        let s = h.streams.lock().unwrap()[0].clone();
        s.send(&snapshot("e1", "hello"));
        s.send(&format!(
            "event: partial\ndata: {}",
            aiden_json::to_string(&json!({
                "protocolVersion": 2,
                "botId": "bot_1",
                "epoch": "e1",
                "seq": 1,
                "type": "partial",
                "payload": { "text": "x" },
            }))
        ));
    }
    settle().await;
    assert!(h.streams.lock().unwrap()[0].is_aborted());
    h.manager.close();
}
