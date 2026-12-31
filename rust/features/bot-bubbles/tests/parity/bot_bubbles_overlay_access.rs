//! port-of: main/windows/bot-bubbles-overlay-access.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_feature_bot_bubbles::overlay_access::{
    BotBubbleOverlayAccess, OverlayAccessError, OverlayIpcHandler, guard_bot_bubble_overlay_handlers,
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
struct FakeEvent {
    from: &'static str,
    display: Option<&'static str>,
    trusted: bool,
}

const OVERLAY: FakeEvent = FakeEvent { from: "overlay", display: Some("right"), trusted: true };
const LEFT_OVERLAY: FakeEvent = FakeEvent { from: "overlay", display: Some("left"), trusted: true };
const UNTRUSTED_OVERLAY: FakeEvent = FakeEvent { from: "overlay", display: Some("right"), trusted: false };
const MAIN: FakeEvent = FakeEvent { from: "main", display: None, trusted: false };

struct TestAccess;

impl BotBubbleOverlayAccess<FakeEvent> for TestAccess {
    fn is_overlay_event(&self, event: &FakeEvent) -> bool {
        event.from == "overlay"
    }

    fn is_trusted_overlay_event(&self, event: &FakeEvent) -> bool {
        event.from == "overlay" && event.trusted
    }

    fn bubbled_bot_ids(&self, event: &FakeEvent) -> HashSet<String> {
        let id = if event.display == Some("left") { "bot-elsewhere" } else { "bot-in" };
        HashSet::from([id.to_owned()])
    }

    fn approval_bot_id(&self, wait_id: &str) -> Option<String> {
        match wait_id {
            "wait-in" => Some("bot-in".to_owned()),
            "wait-out" => Some("bot-out".to_owned()),
            "wait-elsewhere" => Some("bot-elsewhere".to_owned()),
            _ => None,
        }
    }
}

struct AccessHarness {
    handlers: HashMap<String, OverlayIpcHandler<FakeEvent>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl AccessHarness {
    fn new() -> Self {
        let mut handlers: HashMap<String, OverlayIpcHandler<FakeEvent>> = HashMap::new();
        let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let access: Arc<dyn BotBubbleOverlayAccess<FakeEvent>> = Arc::new(TestAccess);
        let mut handle = guard_bot_bubble_overlay_handlers(
            |channel, handler| {
                handlers.insert(channel.to_owned(), handler);
            },
            access,
        );
        for channel in [
            "bots:send",
            "bots:stop",
            "bots:live:subscribe",
            "bots:approve",
            "bots:answerQuestion",
            "bots:bubbles:open",
            "bots:bubbles:bringBack",
            "bots:delete",
            "bots:live:unsubscribe",
            "bots:bubbles:forgetRecent",
            "bots:bubbles:state",
        ] {
            let ch = channel.to_owned();
            let calls_cb = Arc::clone(&calls);
            handle(
                channel,
                Arc::new(move |_event, args| {
                    calls_cb.lock().unwrap().push(format!("{ch} {}", serde_json::to_string(args).unwrap()));
                    Ok(json!("ok"))
                }),
            );
        }
        handle(
            "bots:list",
            Arc::new(|_event, _args| Ok(json!([{ "id": "bot-in" }, { "id": "bot-out" }, { "id": "bot-elsewhere" }]))),
        );
        drop(handle);
        Self { handlers, calls }
    }

    fn invoke(&self, channel: &str, event: FakeEvent, args: &[Value]) -> Result<Value, OverlayAccessError> {
        let handler = self.handlers.get(channel).expect("registered channel");
        handler(&event, args)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

/// ts: an overlay may act on a bubbled Bot
#[test]
fn an_overlay_may_act_on_a_bubbled_bot() {
    let h = AccessHarness::new();
    assert_eq!(h.invoke("bots:send", OVERLAY, &[json!({ "botId": "bot-in", "text": "hi" })]).unwrap(), json!("ok"));
    assert_eq!(h.invoke("bots:stop", OVERLAY, &[json!("bot-in")]).unwrap(), json!("ok"));
    assert_eq!(h.invoke("bots:live:subscribe", OVERLAY, &[json!("bot-in")]).unwrap(), json!("ok"));
    assert_eq!(
        h.invoke("bots:approve", OVERLAY, &[json!({ "waitId": "wait-in", "decision": "allow" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(h.invoke("bots:bubbles:open", OVERLAY, &[json!({ "botId": null })]).unwrap(), json!("ok"));
    assert_eq!(
        h.invoke("bots:bubbles:open", OVERLAY, &[json!({ "botId": null, "ifOpen": "bot-in" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(
        h.invoke("bots:bubbles:open", OVERLAY, &[json!({ "botId": null, "ifOpen": "bot-out" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(h.calls().len(), 7);
}

/// rust-only: a case main had until v0.75.0, "an approval nobody waits on any more reaches the handler, which decides nothing"
#[test]
fn an_approval_nobody_waits_on_any_more_reaches_the_handler_which_decides_nothing() {
    let h = AccessHarness::new();
    assert_eq!(
        h.invoke("bots:approve", OVERLAY, &[json!({ "waitId": "nothing-waits", "decision": "allow" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(h.calls(), vec![r#"bots:approve [{"waitId":"nothing-waits","decision":"allow"}]"#]);
}

/// ts: an overlay can't reach a Bot that isn't bubbled
#[test]
fn an_overlay_cant_reach_a_bot_that_isnt_bubbled() {
    let h = AccessHarness::new();
    let refused: Vec<(&str, Value)> = vec![
        ("bots:send", json!({ "botId": "bot-out", "text": "hi" })),
        ("bots:stop", json!("bot-out")),
        ("bots:live:subscribe", json!("bot-out")),
        ("bots:answerQuestion", json!({ "botId": "bot-out", "waitId": "w", "answer": {} })),
        ("bots:approve", json!({ "waitId": "wait-out", "decision": "allow" })),
        ("bots:bubbles:open", json!({ "botId": "bot-out" })),
        ("bots:bubbles:open", json!({ "botId": "bot-out", "ifOpen": "bot-in" })),
        ("bots:bubbles:bringBack", json!({ "botId": "bot-out" })),
        ("bots:send", json!("not an object")),
    ];
    for (channel, payload) in refused {
        let err = h.invoke(channel, OVERLAY, std::slice::from_ref(&payload)).unwrap_err();
        assert!(err.0.contains("only on its own Bots"), "{channel} {payload}: {}", err.0);
    }
    assert!(h.calls().is_empty());
}

/// ts: an overlay can let go of a closed head's live feed from its trusted page but can't use channels meant for the main window
#[test]
fn an_overlay_can_let_go_of_a_closed_heads_live_feed_but_cant_use_channels_meant_for_the_main_window() {
    let h = AccessHarness::new();
    assert_eq!(
        h.invoke("bots:live:unsubscribe", OVERLAY, &[json!("bot-out")]).unwrap(),
        json!("ok"),
        "a head that just closed still unsubscribes"
    );
    let err1 = h.invoke("bots:delete", OVERLAY, &[json!("bot-in")]).unwrap_err();
    assert!(err1.0.contains("can't do that"), "got: {}", err1.0);
    let err2 = h.invoke("bots:bubbles:forgetRecent", OVERLAY, &[json!({ "botId": "bot-out" })]).unwrap_err();
    assert!(err2.0.contains("can't do that"), "got: {}", err2.0);
    assert_eq!(h.calls(), vec![r#"bots:live:unsubscribe ["bot-out"]"#]);
}

/// ts: the main window is unaffected and other channels pass through
#[test]
fn the_main_window_is_unaffected_and_other_channels_pass_through() {
    let h = AccessHarness::new();
    assert_eq!(h.invoke("bots:send", MAIN, &[json!({ "botId": "bot-out", "text": "hi" })]).unwrap(), json!("ok"));
    assert_eq!(
        h.invoke("bots:approve", MAIN, &[json!({ "waitId": "wait-out", "decision": "deny" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(h.invoke("bots:delete", MAIN, &[json!("bot-out")]).unwrap(), json!("ok"));
    assert_eq!(h.calls().len(), 3);
}

/// ts: an overlay's Bot list holds only bubbled Bots
#[test]
fn an_overlays_bot_list_holds_only_bubbled_bots() {
    let h = AccessHarness::new();
    assert_eq!(h.invoke("bots:list", OVERLAY, &[]).unwrap(), json!([{ "id": "bot-in" }]));
    assert_eq!(
        h.invoke("bots:list", MAIN, &[]).unwrap(),
        json!([{ "id": "bot-in" }, { "id": "bot-out" }, { "id": "bot-elsewhere" }])
    );
}

/// ts: an overlay reaches only the heads on its own display
#[test]
fn an_overlay_reaches_only_the_heads_on_its_own_display() {
    let h = AccessHarness::new();
    let e1 = h.invoke("bots:send", OVERLAY, &[json!({ "botId": "bot-elsewhere", "text": "hi" })]).unwrap_err();
    assert!(e1.0.contains("only on its own Bots"));
    let e2 = h.invoke("bots:live:subscribe", OVERLAY, &[json!("bot-elsewhere")]).unwrap_err();
    assert!(e2.0.contains("only on its own Bots"));
    let e3 =
        h.invoke("bots:approve", OVERLAY, &[json!({ "waitId": "wait-elsewhere", "decision": "allow" })]).unwrap_err();
    assert!(e3.0.contains("only on its own Bots"));
    assert_eq!(h.invoke("bots:list", OVERLAY, &[]).unwrap(), json!([{ "id": "bot-in" }]));
    assert_eq!(
        h.invoke("bots:send", LEFT_OVERLAY, &[json!({ "botId": "bot-elsewhere", "text": "hi" })]).unwrap(),
        json!("ok")
    );
    assert_eq!(h.invoke("bots:list", LEFT_OVERLAY, &[]).unwrap(), json!([{ "id": "bot-elsewhere" }]));
    assert_eq!(h.calls(), vec![r#"bots:send [{"botId":"bot-elsewhere","text":"hi"}]"#]);
}

/// ts: a document in an overlay window that isn't the bubble page can't read or act on any Bot
#[test]
fn a_document_in_an_overlay_window_that_isnt_the_bubble_page_cant_read_or_act_on_any_bot() {
    let h = AccessHarness::new();
    for res in [
        h.invoke("bots:send", UNTRUSTED_OVERLAY, &[json!({ "botId": "bot-in", "text": "hi" })]),
        h.invoke("bots:live:subscribe", UNTRUSTED_OVERLAY, &[json!("bot-in")]),
        h.invoke("bots:approve", UNTRUSTED_OVERLAY, &[json!({ "waitId": "wait-in", "decision": "allow" })]),
        h.invoke("bots:list", UNTRUSTED_OVERLAY, &[]),
        h.invoke("bots:bubbles:state", UNTRUSTED_OVERLAY, &[]),
    ] {
        let err = res.unwrap_err();
        assert!(err.0.contains("Invalid Bot bubble sender"), "got: {}", err.0);
    }
    assert_eq!(
        h.invoke("bots:live:unsubscribe", UNTRUSTED_OVERLAY, &[json!("bot-in")]).unwrap(),
        json!("ok"),
        "letting go of a feed stays safe"
    );
    assert_eq!(h.calls(), vec![r#"bots:live:unsubscribe ["bot-in"]"#]);
}
