//! port-of: main/handlers/bot-bubbles.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_bubbles::{
    BOT_BUBBLE_BRING_BACK_CHANNEL, BOT_BUBBLE_BUBBLE_CHANNEL, BOT_BUBBLE_CLOSE_CHANNEL,
    BOT_BUBBLE_FORGET_RECENT_CHANNEL, BOT_BUBBLE_MOVE_CHANNEL, BOT_BUBBLE_OPEN_CHANNEL,
    BOT_BUBBLE_OVERLAY_INFO_CHANNEL, BOT_BUBBLE_SET_DRAGGING_CHANNEL, BOT_BUBBLE_SET_INTERACTIVE_CHANNEL,
    BOT_BUBBLE_STATE_CHANNEL, BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL, BotBubbleCreateOptions, BotBubbleHandlers,
    BotBubbleOverlayInfo, BotBubblePlacement, BotBubbleRect, BotBubbleSender, BotBubbleServicePort, BotBubbleSide,
    BotBubbleWindowPort, CloseBubbleFn, parse_bot_bubble_placement, parse_bot_bubble_rect,
};
use aiden_bot_handlers::ipc::IpcResult;
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

#[derive(Debug, Clone)]
struct BubbleEntry {
    bot_id: String,
    placement: BotBubblePlacement,
}

#[derive(Debug)]
struct BubbleStateInner {
    host: &'static str,
    bubbles: Vec<BubbleEntry>,
    open_bot_id: Option<String>,
    recents: Vec<String>,
}

impl BubbleStateInner {
    fn to_json(&self) -> Value {
        let bubbles: Vec<Value> = self
            .bubbles
            .iter()
            .map(|b| {
                json!({
                    "botId": b.bot_id,
                    "placement": {
                        "side": match b.placement.side { BotBubbleSide::Left => "left", BotBubbleSide::Right => "right" },
                        "y": b.placement.y,
                        "displayId": b.placement.display_id,
                    }
                })
            })
            .collect();
        json!({
            "host": self.host,
            "bubbles": bubbles,
            "openBotId": self.open_bot_id,
            "recents": self.recents,
        })
    }
}

struct TestBubbleService {
    inner: Arc<Mutex<BubbleStateInner>>,
}

#[async_trait]
impl BotBubbleServicePort for TestBubbleService {
    async fn state(&self) -> IpcResult<Value> {
        Ok(self.inner.lock().unwrap().to_json())
    }

    async fn bubble(&self, bot_id: &str, options: BotBubbleCreateOptions) -> IpcResult<Value> {
        if !bot_id.starts_with("bot-") {
            return Err("This Bot no longer exists.".to_owned());
        }
        let mut s = self.inner.lock().unwrap();
        if !s.bubbles.iter().any(|b| b.bot_id == bot_id) {
            s.bubbles.push(BubbleEntry {
                bot_id: bot_id.to_owned(),
                placement: BotBubblePlacement {
                    side: options.side.unwrap_or(BotBubbleSide::Right),
                    y: 0.2,
                    display_id: options.display_id,
                },
            });
        }
        Ok(s.to_json())
    }

    async fn close(&self, bot_id: &str) -> IpcResult<Value> {
        let mut s = self.inner.lock().unwrap();
        s.bubbles.retain(|b| b.bot_id != bot_id);
        if s.open_bot_id.as_deref() == Some(bot_id) {
            s.open_bot_id = None;
        }
        s.recents.retain(|r| r != bot_id);
        s.recents.insert(0, bot_id.to_owned());
        Ok(s.to_json())
    }

    async fn open(&self, bot_id: Option<&str>, if_open: Option<&str>) -> IpcResult<Value> {
        let mut s = self.inner.lock().unwrap();
        if let Some(expected) = if_open
            && s.open_bot_id.as_deref() != Some(expected)
        {
            return Ok(s.to_json());
        }
        s.open_bot_id = bot_id.map(str::to_owned);
        Ok(s.to_json())
    }

    async fn move_bubble(&self, bot_id: &str, placement: BotBubblePlacement) -> IpcResult<Value> {
        let mut s = self.inner.lock().unwrap();
        if let Some(entry) = s.bubbles.iter_mut().find(|b| b.bot_id == bot_id) {
            entry.placement = placement;
        }
        Ok(s.to_json())
    }

    async fn forget_recent(&self, bot_id: &str) -> IpcResult<Value> {
        let mut s = self.inner.lock().unwrap();
        s.recents.retain(|r| r != bot_id);
        Ok(s.to_json())
    }
}

struct TestBubbleWindows {
    state: Arc<Mutex<BubbleStateInner>>,
    log: Arc<Mutex<Vec<String>>>,
    overlay_listens: bool,
}

#[async_trait]
impl BotBubbleWindowPort for TestBubbleWindows {
    async fn capture(&self, _sender: BotBubbleSender, rect: BotBubbleRect) -> IpcResult<Option<String>> {
        self.log.lock().unwrap().push(format!("capture:{}x{}", rect.width as i64, rect.height as i64));
        Ok(Some("data:image/png;base64,AAAA".to_owned()))
    }

    async fn cover_chat(
        &self,
        _sender: BotBubbleSender,
        bot_id: &str,
        _rect: BotBubbleRect,
        _image: &str,
    ) -> IpcResult<bool> {
        let heads = self.state.lock().unwrap().bubbles.len();
        self.log.lock().unwrap().push(format!("cover:{bot_id}:{heads} heads"));
        Ok(self.overlay_listens)
    }

    fn transition_shown(&self, _sender: BotBubbleSender, cover: i64) {
        self.log.lock().unwrap().push(format!("shown:{cover}"));
    }

    fn play_shrink(&self, _sender: BotBubbleSender, bot_id: &str, _rect: BotBubbleRect, image: Option<&str>) {
        self.log.lock().unwrap().push(format!("shrink:{bot_id}:{}", if image.is_some() { "image" } else { "none" }));
    }

    async fn bring_back(&self, bot_id: &str, close: CloseBubbleFn) -> IpcResult<Value> {
        self.log.lock().unwrap().push(format!("grow:{bot_id}"));
        let state = close().await?;
        self.log.lock().unwrap().push(format!("showChat:{bot_id}"));
        Ok(state)
    }

    fn display_id_for(&self, _sender: BotBubbleSender) -> Option<i64> {
        Some(3)
    }

    fn set_interactive(&self, _sender: BotBubbleSender, interactive: bool) {
        self.log.lock().unwrap().push(format!("interactive:{interactive}"));
    }

    fn set_dragging(&self, _sender: BotBubbleSender, dragging: bool) {
        self.log.lock().unwrap().push(format!("dragging:{dragging}"));
    }

    fn overlay_info(&self, _sender: BotBubbleSender) -> BotBubbleOverlayInfo {
        BotBubbleOverlayInfo { display_id: 3, width: 1440, height: 875, primary: None }
    }
}

fn harness(platform: &str, overlay_listens: bool) -> (BotBubbleHandlers, Arc<Mutex<Vec<String>>>) {
    let host = if platform == "darwin" { "overlay" } else { "window" };
    let inner = Arc::new(Mutex::new(BubbleStateInner { host, bubbles: vec![], open_bot_id: None, recents: vec![] }));
    let log = Arc::new(Mutex::new(Vec::new()));
    let handlers = BotBubbleHandlers::new(
        Arc::new(TestBubbleService { inner: inner.clone() }),
        Arc::new(TestBubbleWindows { state: inner, log: log.clone(), overlay_listens }),
    );
    (handlers, log)
}

/// ts: bubbling from the main window captures the chat, adds the head on the window's display and plays the shrink
#[tokio::test]
async fn bubbling_from_main_window_captures_adds_head_and_plays_shrink() {
    let (h, log) = harness("darwin", false);
    let state = h
        .invoke(
            BOT_BUBBLE_BUBBLE_CHANNEL,
            BotBubbleSender::MainWindow,
            json!({ "botId": "bot-a", "side": "left", "sourceRect": { "x": 0, "y": 0, "width": 400, "height": 600 } }),
        )
        .await
        .unwrap();
    assert_eq!(
        state.get("bubbles").unwrap(),
        &json!([{ "botId": "bot-a", "placement": { "side": "left", "y": 0.2, "displayId": 3 } }])
    );
    assert_eq!(
        *log.lock().unwrap(),
        vec!["capture:400x600".to_owned(), "cover:bot-a:0 heads".to_owned(), "shrink:bot-a:image".to_owned()]
    );
}

/// ts: with an overlay listening, the chat's picture covers the chat before the head exists and the shrink is not sent again
#[tokio::test]
async fn with_overlay_listening_picture_covers_chat_and_shrink_not_sent_again() {
    let (h, log) = harness("darwin", true);
    let state = h
        .invoke(
            BOT_BUBBLE_BUBBLE_CHANNEL,
            BotBubbleSender::MainWindow,
            json!({ "botId": "bot-a", "sourceRect": { "x": 0, "y": 0, "width": 400, "height": 600 } }),
        )
        .await
        .unwrap();
    assert_eq!(state.get("bubbles").unwrap().as_array().unwrap()[0].get("botId").unwrap(), &json!("bot-a"));
    assert_eq!(*log.lock().unwrap(), vec!["capture:400x600".to_owned(), "cover:bot-a:0 heads".to_owned()]);
}

/// ts: only a trusted overlay may say a shrink's picture is on screen
#[tokio::test]
async fn only_overlay_may_report_transition_shown() {
    let (h, log) = harness("darwin", false);
    h.invoke(BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "cover": 7 }))
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["shown:7".to_owned()]);
    assert!(
        h.invoke(BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL, BotBubbleSender::MainWindow, json!({ "cover": 7 }))
            .await
            .unwrap_err()
            .contains("Untrusted")
    );
    assert!(
        h.invoke(BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL, BotBubbleSender::Untrusted, json!({ "cover": 7 }))
            .await
            .unwrap_err()
            .contains("Untrusted")
    );
    for bad in [json!({}), json!({ "cover": "7" }), json!({ "cover": 1.5 }), json!({ "cover": 7, "extra": true })] {
        assert!(
            h.invoke(BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, bad)
                .await
                .unwrap_err()
                .contains("Invalid")
        );
    }
    assert_eq!(*log.lock().unwrap(), vec!["shown:7".to_owned()]);
}

/// ts: without a float-over-apps host there is no capture or shrink
#[tokio::test]
async fn without_overlay_host_no_capture_or_shrink() {
    let (h, log) = harness("linux", false);
    let state = h
        .invoke(
            BOT_BUBBLE_BUBBLE_CHANNEL,
            BotBubbleSender::MainWindow,
            json!({ "botId": "bot-a", "sourceRect": { "x": 0, "y": 0, "width": 400, "height": 600 } }),
        )
        .await
        .unwrap();
    assert_eq!(state.get("host").unwrap(), &json!("window"));
    assert!(log.lock().unwrap().is_empty());
}

/// ts: only the main window may bubble a Bot or forget a recent bubble
/// rust-only: a case main had until v0.75.0, "only the main window may bubble a Bot"
#[tokio::test]
async fn only_main_window_may_bubble_a_bot() {
    let (h, _) = harness("darwin", false);
    assert!(
        h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "botId": "bot-a" }))
            .await
            .unwrap_err()
            .contains("Untrusted")
    );
    assert!(
        h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::Untrusted, json!({ "botId": "bot-a" }))
            .await
            .unwrap_err()
            .contains("Untrusted")
    );
}

/// ts: the main window and the overlay share head-scoped close, open, move, bring back and state; strangers get nothing
#[tokio::test]
async fn main_window_and_overlay_share_controls_strangers_get_nothing() {
    let (h, log) = harness("darwin", false);
    h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "bot-a" })).await.unwrap();
    h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "bot-b" })).await.unwrap();

    assert_eq!(
        h.invoke(BOT_BUBBLE_OPEN_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "botId": "bot-a" }))
            .await
            .unwrap()
            .get("openBotId")
            .unwrap(),
        &json!("bot-a")
    );
    let moved = h
        .invoke(
            BOT_BUBBLE_MOVE_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "botId": "bot-a", "placement": { "side": "left", "y": 0.6, "displayId": 3 } }),
        )
        .await
        .unwrap();
    assert_eq!(
        moved.get("bubbles").unwrap().as_array().unwrap()[0].get("placement").unwrap(),
        &json!({ "side": "left", "y": 0.6, "displayId": 3 })
    );
    assert_eq!(
        h.invoke(BOT_BUBBLE_OPEN_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": null }))
            .await
            .unwrap()
            .get("openBotId")
            .unwrap(),
        &Value::Null
    );

    let back = h
        .invoke(BOT_BUBBLE_BRING_BACK_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "botId": "bot-a" }))
        .await
        .unwrap();
    assert_eq!(back.get("bubbles").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(back.get("bubbles").unwrap().as_array().unwrap()[0].get("botId").unwrap(), &json!("bot-b"));
    let log_vec = log.lock().unwrap().clone();
    assert_eq!(&log_vec[log_vec.len() - 2..], &["grow:bot-a".to_owned(), "showChat:bot-a".to_owned()]);

    let closed =
        h.invoke(BOT_BUBBLE_CLOSE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "bot-b" })).await.unwrap();
    assert_eq!(closed.get("recents").unwrap(), &json!(["bot-b", "bot-a"]));
    assert_eq!(
        h.invoke(
            BOT_BUBBLE_FORGET_RECENT_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "botId": "bot-a" })
        )
        .await
        .unwrap()
        .get("recents")
        .unwrap(),
        &json!(["bot-b"])
    );
    assert_eq!(
        h.invoke(BOT_BUBBLE_STATE_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, Value::Null)
            .await
            .unwrap()
            .get("recents")
            .unwrap(),
        &json!(["bot-b"])
    );

    for (channel, payload) in [
        (BOT_BUBBLE_STATE_CHANNEL, Value::Null),
        (BOT_BUBBLE_CLOSE_CHANNEL, json!({ "botId": "bot-b" })),
        (BOT_BUBBLE_OPEN_CHANNEL, json!({ "botId": null })),
        (
            BOT_BUBBLE_MOVE_CHANNEL,
            json!({ "botId": "bot-b", "placement": { "side": "left", "y": 0, "displayId": null } }),
        ),
        (BOT_BUBBLE_BRING_BACK_CHANNEL, json!({ "botId": "bot-b" })),
        (BOT_BUBBLE_FORGET_RECENT_CHANNEL, json!({ "botId": "bot-b" })),
    ] {
        assert!(h.invoke(channel, BotBubbleSender::Untrusted, payload).await.unwrap_err().contains("Untrusted"));
    }
}

/// ts: pointer, drag and overlay size calls come only from an overlay
#[tokio::test]
async fn pointer_drag_and_overlay_size_come_only_from_overlay() {
    let (h, log) = harness("darwin", false);
    h.invoke(
        BOT_BUBBLE_SET_INTERACTIVE_CHANNEL,
        BotBubbleSender::Overlay { display_id: 3 },
        json!({ "interactive": true }),
    )
    .await
    .unwrap();
    h.invoke(BOT_BUBBLE_SET_DRAGGING_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "dragging": false }))
        .await
        .unwrap();
    assert_eq!(
        h.invoke(BOT_BUBBLE_OVERLAY_INFO_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, Value::Null)
            .await
            .unwrap(),
        json!({ "displayId": 3, "width": 1440, "height": 875 })
    );
    assert_eq!(*log.lock().unwrap(), vec!["interactive:true".to_owned(), "dragging:false".to_owned()]);
    for channel in
        [BOT_BUBBLE_SET_INTERACTIVE_CHANNEL, BOT_BUBBLE_SET_DRAGGING_CHANNEL, BOT_BUBBLE_OVERLAY_INFO_CHANNEL]
    {
        assert!(
            h.invoke(channel, BotBubbleSender::MainWindow, json!({ "interactive": true }))
                .await
                .unwrap_err()
                .contains("Untrusted")
        );
    }
}

/// ts: a tuck that names the chat it closes leaves a chat opened since alone
#[tokio::test]
async fn tuck_naming_closed_chat_leaves_newly_opened_chat_alone() {
    let (h, _) = harness("darwin", false);
    h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "bot-a" })).await.unwrap();
    h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "bot-b" })).await.unwrap();
    h.invoke(BOT_BUBBLE_OPEN_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "botId": "bot-a" }))
        .await
        .unwrap();
    h.invoke(BOT_BUBBLE_OPEN_CHANNEL, BotBubbleSender::Overlay { display_id: 3 }, json!({ "botId": "bot-b" }))
        .await
        .unwrap();

    let late = h
        .invoke(
            BOT_BUBBLE_OPEN_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "botId": null, "ifOpen": "bot-a" }),
        )
        .await
        .unwrap();
    assert_eq!(late.get("openBotId").unwrap(), &json!("bot-b"));

    let own = h
        .invoke(
            BOT_BUBBLE_OPEN_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "botId": null, "ifOpen": "bot-b" }),
        )
        .await
        .unwrap();
    assert_eq!(own.get("openBotId").unwrap(), &Value::Null);

    assert!(
        h.invoke(
            BOT_BUBBLE_OPEN_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "botId": null, "ifOpen": "../x" })
        )
        .await
        .is_err()
    );
}

/// ts: malformed requests are refused before anything changes
#[tokio::test]
async fn malformed_requests_refused_before_anything_changes() {
    let (h, log) = harness("darwin", false);
    let bad = [
        (BOT_BUBBLE_BUBBLE_CHANNEL, json!("bot-a")),
        (BOT_BUBBLE_BUBBLE_CHANNEL, json!({ "botId": "../escape" })),
        (BOT_BUBBLE_BUBBLE_CHANNEL, json!({ "botId": "bot-a", "side": "top" })),
        (
            BOT_BUBBLE_BUBBLE_CHANNEL,
            json!({ "botId": "bot-a", "sourceRect": { "x": 0, "y": 0, "width": -1, "height": 5 } }),
        ),
        (BOT_BUBBLE_BUBBLE_CHANNEL, json!({ "botId": "bot-a", "extra": true })),
        (
            BOT_BUBBLE_MOVE_CHANNEL,
            json!({ "botId": "bot-a", "placement": { "side": "left", "y": "high", "displayId": null } }),
        ),
        (BOT_BUBBLE_OPEN_CHANNEL, json!({ "botId": 4 })),
        (BOT_BUBBLE_CLOSE_CHANNEL, Value::Null),
    ];
    for (channel, payload) in bad {
        let err = h.invoke(channel, BotBubbleSender::MainWindow, payload).await.unwrap_err();
        assert!(err.contains("Invalid"), "{channel}: unexpected: {err}");
    }
    assert!(
        h.invoke(
            BOT_BUBBLE_SET_INTERACTIVE_CHANNEL,
            BotBubbleSender::Overlay { display_id: 3 },
            json!({ "interactive": "yes" })
        )
        .await
        .unwrap_err()
        .contains("Invalid")
    );
    assert!(
        h.invoke(BOT_BUBBLE_BUBBLE_CHANNEL, BotBubbleSender::MainWindow, json!({ "botId": "someone-else" }))
            .await
            .unwrap_err()
            .contains("no longer exists")
    );
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(
        h.invoke(BOT_BUBBLE_STATE_CHANNEL, BotBubbleSender::MainWindow, Value::Null)
            .await
            .unwrap()
            .get("bubbles")
            .unwrap(),
        &json!([])
    );
}

/// rust-only: the parsers match `renderer/shared/bot-bubbles.ts`.
#[test]
fn an_out_of_range_placement_is_clamped_and_an_oversized_rect_is_refused() {
    assert_eq!(
        parse_bot_bubble_placement(&json!({ "side": "left", "y": 1.4 })),
        Some(BotBubblePlacement { side: BotBubbleSide::Left, y: 1.0, display_id: None })
    );
    assert_eq!(parse_bot_bubble_rect(&json!({ "x": 0, "y": 0, "width": 20_001, "height": 5 })), None);
}
