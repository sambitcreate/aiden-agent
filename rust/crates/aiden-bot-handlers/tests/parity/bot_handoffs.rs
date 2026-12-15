//! port-of: main/handlers/bot-handoffs.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_handoffs::{
    BOT_ANSWER_HANDOFF_CHANNEL, BOT_OPEN_HANDOFF_CHANNEL, BotHandoffOpenPort, BotHandoffOpened,
    register_bot_handoff_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner};
use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffSource, HandoffOpenUrl,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

const WAIT_ID: &str = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";

struct RecordingOpenPort {
    opened: BotHandoffOpened,
    opens: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl BotHandoffOpenPort for RecordingOpenPort {
    async fn open(&self, bot_id: &str, wait_id: &str, _owner: &RendererDocumentOwner) -> IpcResult<BotHandoffOpened> {
        self.opens.lock().unwrap().push((bot_id.to_owned(), wait_id.to_owned()));
        Ok(self.opened)
    }
}

fn setup(
    opened: BotHandoffOpened,
) -> (
    Arc<BotHandoffs>,
    BotHandlerRegistry,
    BotSignal,
    Arc<Mutex<Vec<(String, String)>>>,
    std::pin::Pin<Box<dyn std::future::Future<Output = aiden_bot_runtime::error::BotResult<BotHandoffAnswer>> + Send>>,
) {
    let handoffs = Arc::new(create_bot_handoffs());
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BotHandlerRegistry::new();
    register_bot_handoff_handlers(
        &mut registry,
        handoffs.clone(),
        Arc::new(RecordingOpenPort { opened, opens: opens.clone() }),
    );
    let signal = BotSignal::new();
    let asked = handoffs.request(BotHandoffRequest {
        bot_id: "bot:chief".to_owned(),
        wait_id: WAIT_ID.to_owned(),
        tool_call_id: "call-1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: None,
        open: Some(HandoffOpenUrl { url: "https://bank.example/verify".to_owned() }),
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: Some(signal.clone()),
    });
    (handoffs, registry, signal, opens, asked)
}

fn answer(extra: Value) -> Value {
    let mut base = json!({ "botId": "bot:chief", "waitId": WAIT_ID, "outcome": "done" });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            base.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
    }
    base
}

/// ts: bots:answerHandoff settles the card once with the person's note; a repeat or stale wait id is refused
#[tokio::test]
async fn answer_handoff_settles_once_with_note_and_refuses_repeat_or_stale() {
    let (handoffs, registry, _signal, _opens, asked) = setup(BotHandoffOpened::External);
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "note": "Code entered." }))).await.unwrap(),
        json!({ "answered": true })
    );
    assert_eq!(
        asked.await.unwrap(),
        BotHandoffAnswer { outcome: BotHandoffOutcome::Done, note: Some("Code entered.".to_owned()) }
    );
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "outcome": "skipped" }))).await.unwrap(),
        json!({ "answered": false })
    );
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "waitId": "0000-stale" }))).await.unwrap(),
        json!({ "answered": false })
    );
    assert!(handoffs.pending(None).is_empty());
}

/// ts: bots:answerHandoff refuses another Bot's card and an answer after the card was withdrawn
#[tokio::test]
async fn answer_handoff_refuses_other_bot_and_withdrawn_card() {
    let (handoffs, registry, signal, _opens, asked) = setup(BotHandoffOpened::External);
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "botId": "bot:other" }))).await.unwrap(),
        json!({ "answered": false })
    );
    assert_eq!(handoffs.pending(None).len(), 1);
    signal.abort("stopped");
    assert!(asked.await.unwrap_err().to_string().contains("stopped"));
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "outcome": "skipped" }))).await.unwrap(),
        json!({ "answered": false })
    );
}

/// ts: Skip without a note reaches the Bot as a plain skip
#[tokio::test]
async fn skip_without_note_reaches_bot_as_plain_skip() {
    let (_handoffs, registry, _signal, _opens, asked) = setup(BotHandoffOpened::External);
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, answer(json!({ "outcome": "skipped" }))).await.unwrap(),
        json!({ "answered": true })
    );
    assert_eq!(asked.await.unwrap(), BotHandoffAnswer { outcome: BotHandoffOutcome::Skipped, note: None });
}

/// ts: hand-off requests that are not well formed are rejected and leave the card waiting
#[tokio::test]
async fn malformed_handoff_requests_are_rejected_and_leave_card_waiting() {
    let (handoffs, registry, _signal, _opens, _asked) = setup(BotHandoffOpened::External);
    let malformed = vec![
        json!(null),
        json!("done"),
        json!([]),
        answer(json!({ "extra": true })),
        answer(json!({ "waitId": "../etc" })),
        answer(json!({ "waitId": "" })),
        answer(json!({ "waitId": 7 })),
        answer(json!({ "botId": "" })),
        answer(json!({ "botId": "../bot" })),
        answer(json!({ "outcome": "allow" })),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID }),
        answer(json!({ "note": "" })),
        answer(json!({ "note": "   " })),
        answer(json!({ "note": 42 })),
        answer(json!({ "note": "x".repeat(4_001) })),
    ];
    for input in malformed {
        let err = registry.invoke_live(BOT_ANSWER_HANDOFF_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid bot"), "unexpected: {err}");
    }
    for input in [
        json!(null),
        json!({ "botId": "bot:chief" }),
        json!({ "botId": "bot:chief", "waitId": WAIT_ID, "url": "https://evil.example" }),
    ] {
        let err = registry.invoke_live(BOT_OPEN_HANDOFF_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid bot"), "unexpected: {err}");
    }
    assert_eq!(handoffs.pending(None).len(), 1);
}

/// ts: bots:openHandoff opens the card for the window that asked and says where it went
#[tokio::test]
async fn open_handoff_opens_card_for_asking_window_and_reports_target() {
    let (_handoffs, registry, _signal, opens, _asked) = setup(BotHandoffOpened::Browser);
    assert_eq!(
        registry
            .invoke_live(BOT_OPEN_HANDOFF_CHANNEL, json!({ "botId": "bot:chief", "waitId": WAIT_ID }))
            .await
            .unwrap(),
        json!({ "opened": "browser" })
    );
    assert_eq!(*opens.lock().unwrap(), vec![("bot:chief".to_owned(), WAIT_ID.to_owned())]);
}
