//! Formulas in a paired computer's Bot chat, through the app's own view and `poll`.

use std::time::Duration;

use super::super::remote_bot_composer::opened;
use super::super::*;

/// Runs the app's `poll`: whether it asks for a new drawing.
fn polled(h: &mut Harness<App>) -> bool {
    let mut asked = false;
    h.update(|s, tx| asked = crate::app::poll(s, 0.0, tx));
    asked
}

/// rust-only (`remote-bot-chat-view.tsx` draws replies with `Markdown`): the window draws the chat
/// again because `poll` says so, with nothing else going on.
#[test]
fn a_paired_bots_formulas_are_typeset() {
    let (_dir, mut h) = opened("idle");
    assert!((0..100).any(|_| !polled(&mut h)), "the open chat comes to rest");
    let tex = "\\left(\\frac{a}{b_{paired}}\\right) \\neq 1";
    let event = serde_json::json!({
        "botId": "bot-remote-1", "epoch": "epoch-1", "seq": 2, "type": "entry",
        "payload": { "entry": {
            "type": "message", "id": "m-9", "role": "assistant", "text": format!("From $5 to $6.\n\n$$\n{tex}\n$$"),
            "createdAt": "2026-12-17T01:09:00.000Z"
        } }
    });
    h.update(|s, tx| {
        remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamEvent {
            host_id: "host-studio".to_owned(),
            bot_id: "bot-remote-1".to_owned(),
            event: RemoteBotSessionEvent::from_wire(&event).expect("a valid event"),
        });
        poll_remote_bot(s, tx);
    });
    let window = aiden_markdown::math::Client::default();
    let (wake, woken) = std::sync::mpsc::channel();
    window.set_waker(Arc::new(move || wake.send(()).unwrap_or_default()));
    let mut rounds = 0;
    let typeset = |h: &Harness<App>| h.all_by_role("img").iter().any(|n| n.name() == Some(tex));
    let mut asked = false;
    while !typeset(&h) {
        rounds += 1;
        assert!(rounds < 12_000, "never typeset: {}", h.tree());
        woken.recv_timeout(Duration::from_millis(5)).unwrap_or_default();
        asked = polled(&mut h);
    }
    // It may have been ready between that `poll` and the drawing; then the next one says so.
    assert!(asked || polled(&mut h), "`poll` asked for no new drawing");
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("From $5 to $6.")), "a price is no formula");
}
