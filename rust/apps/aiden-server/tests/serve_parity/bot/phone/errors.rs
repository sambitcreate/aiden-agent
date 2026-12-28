//! What a provider says when a durable Bot's turn fails stays on this computer
//! (`main/services/bot-runtime/live-projection.ts:1283-1300`): a paired phone gets a failed turn,
//! whichever way it hears of it.

use aiden_remote_proto::bot::session::parse_bot_session_state_view;
use serde_json::{Value, json};

use crate::serve_parity::bot::phone::sessions::{next, read};
use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::support::{HttpsSseStream, temp_dir};

/// What the provider answers when nothing is scripted.
const ERROR: &str = "no reply left";

/// Reads on until the message `retry` failed.
async fn failed(events: &mut HttpsSseStream, retry: &str) {
    loop {
        let event = next(events).await;
        let text = event.body.to_string();
        assert!(!text.contains(ERROR), "{text}");
        if text.contains(&format!(r#""retryText":"{retry}""#)) {
            assert!(text.contains("failed_turn"), "{text}");
            return;
        }
    }
}

/// rust-only: the session, its stream and the answers to Resume, Stop and Dismiss carry no provider
/// error. Each answer says only what the Bot does now (aiden-remote-bot-session.ts:4040-4180)
#[tokio::test]
async fn a_phone_never_gets_what_the_provider_said() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    assert!(host.say("First").await.unwrap().unwrap_err().contains(ERROR));
    let phone = Phone::pair(&host).await;
    let mut events = phone.events(&host.path("session/events"), None).await;
    failed(&mut events, "First").await;
    assert!(host.say("Second").await.unwrap().is_err());
    failed(&mut events, "Second").await;

    let post = async |action: &str| -> Value {
        let (status, answer) = phone.post(&host.path(action), &format!("phone-{action}-00001"), json!({})).await;
        assert_eq!(status / 100, 2, "{action}: {answer}");
        read(parse_bot_session_state_view, &answer);
        answer
    };
    host.script([Reply::Hold]);
    let held = host.say("Third");
    host.wait_asked(3).await;
    // Stop ends a turn for good (bot-session-service.ts:300-310), a pause leaves it to Resume.
    host.cut_off().await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
    // A pause closes the conversation, and the phones that watch open it again.
    while next(&mut events).await.kind() != "closed" {}
    let mut events = phone.events(&host.path("session/events"), None).await;
    // Nothing is scripted, so the turn fails as it goes on.
    assert_eq!(post("resume").await["state"], "running");
    failed(&mut events, "Third").await;

    host.script([Reply::Hold]);
    let held = host.say("Fourth");
    host.wait_asked(5).await;
    host.cut_off().await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
    assert_eq!(post("dismiss").await["state"], "idle");

    host.script([Reply::Hold]);
    let held = host.say("Fifth");
    host.wait_asked(6).await;
    let _ = post("stop").await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "dismissed");
    let session = phone.session(&host).await.to_string();
    assert!(session.contains("failed_turn") && !session.contains(ERROR), "{session}");
    phone.remote.stop().await;
    host.close().await;
}
