//! What a provider says when a durable Bot's turn fails stays on this computer
//! (`main/services/bot-runtime/live-projection.ts:1283-1300`): a paired phone gets a failed turn,
//! whichever way it hears of it.

use std::time::Duration;

use aiden_remote_proto::Capability;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::support::{HttpsSseStream, https_remote_request, start_https_remote, temp_dir};

/// What the provider answers when nothing is scripted.
const ERROR: &str = "no reply left";

/// The next snapshot in which the message `retry` failed.
async fn failed(events: &mut HttpsSseStream, retry: &str) {
    let text = format!(r#""retryText":"{retry}""#);
    loop {
        let event = events.next_event(Duration::from_secs(20)).await.expect("a snapshot of the failed turn");
        assert!(!event.contains(ERROR), "{event}");
        if event.contains(&text) {
            assert!(event.contains("failed_turn"), "{event}");
            return;
        }
    }
}

/// rust-only: the session stream and the answers to Resume, Stop and Dismiss carry no provider error
#[tokio::test]
async fn a_phone_never_gets_what_the_provider_said() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    assert!(host.say("First").await.unwrap().unwrap_err().contains(ERROR));

    let remote = start_https_remote(&host.dir, host.daemon.clone(), Some(host.bots.clone())).await;
    let access = vec![Capability::ChatRead, Capability::ChatWrite, Capability::BotRead, Capability::BotWrite];
    let (_, phone) = remote.issue_device("Phone", Some(access), true, false).await.unwrap();
    let (port, ca) = (remote.port().await, remote.ca_cert_path());
    let events = format!("/bots/{}/session/events", host.bot_id);
    let mut events = HttpsSseStream::open(port, &ca, &events, &phone).await.unwrap();
    assert_eq!(events.status, 200);
    failed(&mut events, "First").await;
    assert!(host.say("Second").await.unwrap().is_err());
    failed(&mut events, "Second").await;

    let post = async |action: &str| -> Value {
        let path = format!("/bots/{}/{action}", host.bot_id);
        let key = uuid::Uuid::new_v4().to_string();
        let key = [("idempotency-key", key.as_str())];
        let (status, answer, seen) =
            https_remote_request(port, &ca, &path, "POST", Some(&phone), Some(&json!({})), &key).await;
        assert_eq!(status / 100, 2, "{action}: {seen}");
        assert!(seen.contains("failed_turn") && !seen.contains(ERROR), "{action}: {seen}");
        answer
    };
    host.script([Reply::Hold]);
    let held = host.say("Third");
    host.wait_asked(3).await;
    // Stop ends a turn for good (bot-session-service.ts:300-310), a pause leaves it to Resume.
    host.cut_off().await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
    // Nothing is scripted, so the turn fails as it goes on.
    assert_eq!(post("resume").await["status"], "failed");
    failed(&mut events, "Third").await;

    host.script([Reply::Hold]);
    let held = host.say("Fourth");
    host.wait_asked(5).await;
    host.cut_off().await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
    post("dismiss").await;

    host.script([Reply::Hold]);
    let held = host.say("Fifth");
    host.wait_asked(6).await;
    post("stop").await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "dismissed");
    remote.stop().await;
    host.close().await;
}
