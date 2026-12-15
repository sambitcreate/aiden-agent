//! port-of: main/handlers/bot-live.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_live::{
    BOT_LIVE_EVENT_CHANNEL, BotChatFrontInput, BotLiveHandlers, BotLiveOwner, BotLiveProjectionPort, BotLiveSinkFn,
    BotLiveSubscription, is_bot_chat_in_front,
};
use aiden_bot_handlers::ipc::{DetachListener, IpcResult};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

struct FakeDocument {
    key: String,
    received: Mutex<Vec<(&'static str, Value)>>,
    destroyed: AtomicBool,
    focused: AtomicBool,
    listeners: Mutex<Vec<Option<Box<dyn FnOnce() + Send>>>>,
    in_front_fn: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    may_follow_fn: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
}

impl FakeDocument {
    fn new(key: &str) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            received: Mutex::new(Vec::new()),
            destroyed: AtomicBool::new(false),
            focused: AtomicBool::new(false),
            listeners: Mutex::new(Vec::new()),
            in_front_fn: None,
            may_follow_fn: None,
        })
    }

    fn with_in_front(key: &str, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            received: Mutex::new(Vec::new()),
            destroyed: AtomicBool::new(false),
            focused: AtomicBool::new(false),
            listeners: Mutex::new(Vec::new()),
            in_front_fn: Some(Arc::new(f)),
            may_follow_fn: None,
        })
    }

    fn with_may_follow(key: &str, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            received: Mutex::new(Vec::new()),
            destroyed: AtomicBool::new(false),
            focused: AtomicBool::new(false),
            listeners: Mutex::new(Vec::new()),
            in_front_fn: None,
            may_follow_fn: Some(Arc::new(f)),
        })
    }

    fn reload(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let cbs: Vec<_> = self.listeners.lock().unwrap().iter_mut().filter_map(Option::take).collect();
        for cb in cbs {
            cb();
        }
    }
}

impl BotLiveOwner for FakeDocument {
    fn key(&self) -> &str {
        &self.key
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> DetachListener {
        let mut guard = self.listeners.lock().unwrap();
        let idx = guard.len();
        guard.push(Some(listener));
        // Detach is a no-op once cleared; index is sufficient for tests.
        let _ = idx;
        Box::new(|| {})
    }

    fn send(&self, channel: &'static str, event: Value) {
        self.received.lock().unwrap().push((channel, event));
    }

    fn in_front(&self, bot_id: &str) -> bool {
        if let Some(f) = &self.in_front_fn { f(bot_id) } else { self.focused.load(Ordering::SeqCst) }
    }

    fn may_follow(&self, bot_id: &str) -> bool {
        if let Some(f) = &self.may_follow_fn { f(bot_id) } else { true }
    }
}

struct FakeProjection {
    sinks: Arc<Mutex<HashMap<u64, (String, BotLiveSinkFn)>>>,
    next: AtomicU64,
    gates: Mutex<Vec<Arc<Notify>>>,
}

impl FakeProjection {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            sinks: Arc::new(Mutex::new(HashMap::new())),
            next: AtomicU64::new(0),
            gates: Mutex::new(Vec::new()),
        })
    }

    fn with_gates(count: usize) -> (Arc<Self>, Vec<Arc<Notify>>) {
        let gates: Vec<_> = (0..count).map(|_| Arc::new(Notify::new())).collect();
        let proj = Arc::new(Self {
            sinks: Arc::new(Mutex::new(HashMap::new())),
            next: AtomicU64::new(0),
            gates: Mutex::new(gates.clone()),
        });
        (proj, gates)
    }

    fn push(&self, bot_id: &str, seq: u64) {
        let targets: Vec<BotLiveSinkFn> =
            self.sinks.lock().unwrap().values().filter(|(id, _)| id == bot_id).map(|(_, s)| s.clone()).collect();
        for sink in targets {
            let _ = sink(
                json!({ "botId": bot_id, "epoch": "e1", "seq": seq, "type": "partial", "text": format!("t{seq}") }),
            );
        }
    }

    fn live(&self) -> usize {
        self.sinks.lock().unwrap().len()
    }
}

#[async_trait]
impl BotLiveProjectionPort for FakeProjection {
    async fn subscribe(&self, bot_id: &str, sink: BotLiveSinkFn) -> IpcResult<BotLiveSubscription> {
        let gate = {
            let mut g = self.gates.lock().unwrap();
            if g.is_empty() { None } else { Some(g.remove(0)) }
        };
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.sinks.lock().unwrap().insert(id, (bot_id.to_owned(), sink));
        let sinks = self.sinks.clone();
        Ok(BotLiveSubscription {
            snapshot: json!({ "botId": bot_id, "epoch": "e1", "seq": id }),
            unsubscribe: Arc::new(move || {
                sinks.lock().unwrap().remove(&id);
            }),
        })
    }

    async fn summary(&self, bot_id: &str) -> IpcResult<Value> {
        Ok(json!({
            "botId": bot_id,
            "preview": "hi",
            "updatedAt": 1,
            "state": { "kind": "idle" },
            "needsYou": true,
            "lastReplyAt": 1
        }))
    }
}

fn live_handlers(proj: Arc<FakeProjection>) -> BotLiveHandlers {
    BotLiveHandlers::new(proj, |v| {
        v.as_str().filter(|s| !s.is_empty()).map(str::to_owned).ok_or_else(|| "Invalid bot id.".to_owned())
    })
}

/// ts: a document gets its snapshot, then only its own Bot's events
#[tokio::test]
async fn document_gets_snapshot_then_only_its_own_bots_events() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake.clone());
    let mac = FakeDocument::new("window-1");
    let snap = live.subscribe(mac.clone(), &json!("bot:a")).await.unwrap();
    assert_eq!(snap.get("botId").unwrap(), &json!("bot:a"));
    fake.push("bot:a", 2);
    fake.push("bot:b", 3);
    let rec = mac.received.lock().unwrap();
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].0, BOT_LIVE_EVENT_CHANNEL);
    assert_eq!(rec[0].1.get("botId").unwrap(), &json!("bot:a"));
    assert_eq!(rec[0].1.get("seq").unwrap(), &json!(2));
}

/// ts: subscribing again replaces the document's earlier subscription
#[tokio::test]
async fn subscribing_again_replaces_earlier_subscription() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake.clone());
    let mac = FakeDocument::new("window-1");
    live.subscribe(mac.clone(), &json!("bot:a")).await.unwrap();
    live.subscribe(mac.clone(), &json!("bot:a")).await.unwrap();
    assert_eq!(fake.live(), 1);
    fake.push("bot:a", 5);
    assert_eq!(mac.received.lock().unwrap().len(), 1);
}

/// ts: unsubscribe and a reload both end the document's subscriptions
#[tokio::test]
async fn unsubscribe_and_reload_both_end_subscriptions() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake.clone());
    let first = FakeDocument::new("window-1");
    let second = FakeDocument::new("window-2");
    live.subscribe(first.clone(), &json!("bot:a")).await.unwrap();
    live.subscribe(first.clone(), &json!("bot:b")).await.unwrap();
    live.subscribe(second.clone(), &json!("bot:a")).await.unwrap();
    live.unsubscribe(first.as_ref(), &json!("bot:b")).unwrap();
    assert_eq!(fake.live(), 2);
    first.reload();
    assert_eq!(fake.live(), 1);
    fake.push("bot:a", 9);
    assert_eq!(first.received.lock().unwrap().len(), 0);
    assert_eq!(second.received.lock().unwrap().len(), 1);
    assert!(live.subscribe(first, &json!("bot:a")).await.unwrap_err().contains("document changed"));
}

/// ts: the list summary comes from the projection
#[tokio::test]
async fn list_summary_comes_from_projection() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake);
    let doc = FakeDocument::new("w");
    assert_eq!(
        live.summary(doc.as_ref(), &json!("bot:a")).await.unwrap(),
        json!({ "botId": "bot:a", "preview": "hi", "updatedAt": 1, "state": { "kind": "idle" }, "needsYou": true, "lastReplyAt": 1 })
    );
}

/// ts: leaving a Bot chat while its subscribe is still opening leaves no live subscription
#[tokio::test]
async fn leaving_bot_chat_while_subscribe_opening_leaves_no_live_subscription() {
    let (fake, gates) = FakeProjection::with_gates(1);
    let live = live_handlers(fake.clone());
    let mac = FakeDocument::new("window-1");
    let live_clone = live.clone();
    let mac_clone = mac.clone();
    let opening = tokio::spawn(async move { live_clone.subscribe(mac_clone, &json!("bot:a")).await });
    tokio::task::yield_now().await;
    live.unsubscribe(mac.as_ref(), &json!("bot:a")).unwrap();
    gates[0].notify_one();
    opening.await.unwrap().unwrap();
    assert_eq!(fake.live(), 0);
    fake.push("bot:a", 4);
    assert_eq!(mac.received.lock().unwrap().len(), 0);
}

/// ts: when an older subscribe finishes after a newer one, the newer subscription is kept
#[tokio::test]
async fn older_subscribe_finishing_after_newer_keeps_newer_subscription() {
    let (fake, gates) = FakeProjection::with_gates(2);
    let live = live_handlers(fake.clone());
    let mac = FakeDocument::new("window-1");

    let live1 = live.clone();
    let mac1 = mac.clone();
    let older = tokio::spawn(async move { live1.subscribe(mac1, &json!("bot:a")).await });
    tokio::task::yield_now().await;

    let live2 = live.clone();
    let mac2 = mac.clone();
    let newer = tokio::spawn(async move { live2.subscribe(mac2, &json!("bot:a")).await });
    tokio::task::yield_now().await;

    gates[1].notify_one();
    newer.await.unwrap().unwrap();
    gates[0].notify_one();
    older.await.unwrap().unwrap();

    assert_eq!(fake.live(), 1);
    fake.push("bot:a", 6);
    assert_eq!(mac.received.lock().unwrap().len(), 1);
    live.unsubscribe(mac.as_ref(), &json!("bot:a")).unwrap();
    assert_eq!(fake.live(), 0);
}

/// ts: two windows on one Bot each get the events, and one leaving keeps the other
#[tokio::test]
async fn two_windows_on_one_bot_each_get_events_and_one_leaving_keeps_other() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake.clone());
    let first = FakeDocument::new("window-1");
    let second = FakeDocument::new("window-2");
    live.subscribe(first.clone(), &json!("bot:a")).await.unwrap();
    live.subscribe(second.clone(), &json!("bot:a")).await.unwrap();
    fake.push("bot:a", 2);
    live.unsubscribe(first.as_ref(), &json!("bot:a")).unwrap();
    fake.push("bot:a", 3);
    let seqs1: Vec<u64> =
        first.received.lock().unwrap().iter().map(|(_, e)| e.get("seq").unwrap().as_f64().unwrap() as u64).collect();
    let seqs2: Vec<u64> =
        second.received.lock().unwrap().iter().map(|(_, e)| e.get("seq").unwrap().as_f64().unwrap() as u64).collect();
    assert_eq!(seqs1, vec![2]);
    assert_eq!(seqs2, vec![2, 3]);
}

/// ts: a Bot's chat is in front only while a focused document is subscribed to that Bot
#[tokio::test]
async fn bot_chat_in_front_only_while_focused_document_subscribed() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake);
    let front = FakeDocument::new("window-1");
    let behind = FakeDocument::new("window-2");
    live.subscribe(front.clone(), &json!("bot:a")).await.unwrap();
    live.subscribe(behind, &json!("bot:b")).await.unwrap();
    assert!(!live.shown_in_front("bot:a"));

    front.focused.store(true, Ordering::SeqCst);
    assert!(live.shown_in_front("bot:a"));
    assert!(!live.shown_in_front("bot:b"));
    assert!(!live.shown_in_front("bot:c"));

    live.unsubscribe(front.as_ref(), &json!("bot:a")).unwrap();
    assert!(!live.shown_in_front("bot:a"));

    live.subscribe(front.clone(), &json!("bot:a")).await.unwrap();
    front.reload();
    assert!(!live.shown_in_front("bot:a"));
}

/// ts: a document holding several Bots is in front only for the Bot it says it shows
#[tokio::test]
async fn document_holding_several_bots_in_front_only_for_shown_bot() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake);
    let open_bot = Arc::new(Mutex::new(Some("bot:b".to_owned())));
    let open_clone = open_bot.clone();
    let overlay = FakeDocument::with_in_front("overlay-1", move |id| open_clone.lock().unwrap().as_deref() == Some(id));
    live.subscribe(overlay.clone(), &json!("bot:a")).await.unwrap();
    live.subscribe(overlay, &json!("bot:b")).await.unwrap();
    assert!(live.shown_in_front("bot:b"));
    assert!(!live.shown_in_front("bot:a"));
    *open_bot.lock().unwrap() = None;
    assert!(!live.shown_in_front("bot:b"));
}

/// ts: a bubble overlay counts as in front only for its open mini chat's Bot; the main window for any Bot it shows
#[test]
fn bubble_overlay_counts_in_front_only_for_open_mini_chat_bot() {
    let focused_overlay = BotChatFrontInput {
        focused_web_contents_id: Some(7),
        owner_web_contents_id: 7,
        visible: true,
        minimized: false,
        idle_state: "active".to_owned(),
        is_bubble_overlay: true,
        open_bubble_bot_id: Some("bot:b".to_owned()),
    };
    assert!(is_bot_chat_in_front("bot:b", &focused_overlay));
    assert!(!is_bot_chat_in_front("bot:a", &focused_overlay));
    assert!(!is_bot_chat_in_front("bot:b", &BotChatFrontInput { open_bubble_bot_id: None, ..focused_overlay.clone() }));
    assert!(!is_bot_chat_in_front(
        "bot:b",
        &BotChatFrontInput { focused_web_contents_id: Some(1), ..focused_overlay.clone() }
    ));
    assert!(!is_bot_chat_in_front(
        "bot:b",
        &BotChatFrontInput { focused_web_contents_id: None, ..focused_overlay.clone() }
    ));
    assert!(!is_bot_chat_in_front(
        "bot:b",
        &BotChatFrontInput { idle_state: "idle".to_owned(), ..focused_overlay.clone() }
    ));

    let main = BotChatFrontInput { is_bubble_overlay: false, open_bubble_bot_id: None, ..focused_overlay };
    assert!(is_bot_chat_in_front("bot:a", &main));
    assert!(!is_bot_chat_in_front("bot:a", &BotChatFrontInput { minimized: true, ..main.clone() }));
    assert!(!is_bot_chat_in_front("bot:a", &BotChatFrontInput { visible: false, ..main }));
}

/// ts: a bubble overlay stops getting a Bot's events once its head moves to another display, without unsubscribing
#[tokio::test]
async fn bubble_overlay_stops_getting_events_when_head_moves_to_another_display() {
    let fake = FakeProjection::new();
    let live = live_handlers(fake.clone());
    let left_heads = Arc::new(Mutex::new(HashSet::from(["bot:a".to_owned()])));
    let right_heads = Arc::new(Mutex::new(HashSet::<String>::new()));

    let lh = left_heads.clone();
    let left = FakeDocument::with_may_follow("overlay-left", move |id| lh.lock().unwrap().contains(id));
    let rh = right_heads.clone();
    let right = FakeDocument::with_may_follow("overlay-right", move |id| rh.lock().unwrap().contains(id));

    live.subscribe(left.clone(), &json!("bot:a")).await.unwrap();
    assert!(live.subscribe(right.clone(), &json!("bot:a")).await.unwrap_err().contains("no longer shows that Bot"));
    fake.push("bot:a", 2);

    left_heads.lock().unwrap().remove("bot:a");
    right_heads.lock().unwrap().insert("bot:a".to_owned());
    live.subscribe(right.clone(), &json!("bot:a")).await.unwrap();
    fake.push("bot:a", 3);
    tokio::task::yield_now().await;
    fake.push("bot:a", 4);

    let left_seqs: Vec<u64> =
        left.received.lock().unwrap().iter().map(|(_, e)| e.get("seq").unwrap().as_f64().unwrap() as u64).collect();
    let right_seqs: Vec<u64> =
        right.received.lock().unwrap().iter().map(|(_, e)| e.get("seq").unwrap().as_f64().unwrap() as u64).collect();
    assert_eq!(left_seqs, vec![2]);
    assert_eq!(right_seqs, vec![3, 4]);
    assert_eq!(fake.live(), 1);
}

/// A projection that, like `BotLiveProjection`, holds its lock while it sends.
#[derive(Default)]
struct LockedProjection {
    sinks: Arc<Mutex<Vec<BotLiveSinkFn>>>,
}

#[async_trait]
impl BotLiveProjectionPort for LockedProjection {
    async fn subscribe(&self, bot_id: &str, sink: BotLiveSinkFn) -> IpcResult<BotLiveSubscription> {
        self.sinks.lock().unwrap().push(sink);
        let sinks = self.sinks.clone();
        Ok(BotLiveSubscription {
            snapshot: json!({ "botId": bot_id }),
            unsubscribe: Arc::new(move || sinks.lock().unwrap().clear()),
        })
    }

    async fn summary(&self, _bot_id: &str) -> IpcResult<Value> {
        Ok(Value::Null)
    }
}

/// rust-only: losing a Bot mid-send ends the feed after the send, so a projection that sends under
/// its own lock cannot deadlock against its own unsubscribe.
#[tokio::test]
async fn a_revoked_feed_is_released_after_the_projection_stops_sending() {
    let projection = Arc::new(LockedProjection::default());
    let sinks = projection.sinks.clone();
    let live = BotLiveHandlers::new(projection, |_| Ok("bot:a".to_owned()));
    let follows = Arc::new(AtomicBool::new(true));
    let may_follow = follows.clone();
    let overlay = FakeDocument::with_may_follow("overlay", move |_| may_follow.load(Ordering::SeqCst));
    live.subscribe(overlay.clone(), &json!("bot:a")).await.unwrap();
    follows.store(false, Ordering::SeqCst);
    {
        let sending = sinks.lock().unwrap();
        for sink in sending.iter() {
            sink(json!({ "seq": 1 })).unwrap();
        }
        assert_eq!(sending.len(), 1);
    }
    tokio::task::yield_now().await;
    assert!(sinks.try_lock().unwrap().is_empty());
    assert!(overlay.received.lock().unwrap().is_empty());
}
