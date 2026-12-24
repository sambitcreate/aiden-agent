//! `GET /inbox/events` on `aiden serve` (contract revision 74): a phone hears which of its lists
//! to read again, never what changed, and stops hearing it once it is revoked.

use aiden_core::EnvSnapshot;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;

use crate::client::Client;
use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, fake_provider, issue_input, parse_sse_frames, start_host,
    wait_until,
};

const API: &str = "/api/aiden/v1";

fn heard(stream: &str) -> Vec<String> {
    parse_sse_frames(stream)
        .iter()
        .filter_map(|frame| frame.get("domains").and_then(Value::as_array).cloned())
        .flatten()
        .filter_map(|domain| domain.as_str().map(str::to_owned))
        .collect()
}

async fn accept_hints(client: &Client, credential: &str, key: &str) -> u16 {
    client
        .post(&format!("{API}/device/capabilities"), credential, key, &json!({ "accepts": ["inbox:events"] }))
        .await
        .status
}

// rust-only: the serve wiring of main's `createAidenRemoteInboxHintTracker` and `inboxHints` service.
#[tokio::test(flavor = "multi_thread")]
async fn a_subscribed_phone_hears_what_changed_on_the_server_until_it_is_revoked() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let desktop = host.registry().issue_device(issue_input("Mac", DeviceType::Mac, "test")).await.unwrap();

    // The feed is opt-in, and only a phone may opt in.
    assert_eq!(client.get(&format!("{API}/inbox/events"), &phone.credential, &[]).await.status, 403);
    assert_eq!(accept_hints(&client, &desktop.credential, "hints-desktop-00001").await, 403);
    assert_eq!(accept_hints(&client, &phone.credential, "hints-phone-0000001").await, 200);

    let feed = client.open_sse(&format!("{API}/inbox/events"), &phone.credential).await;
    assert_eq!(feed.status, 200);
    wait_until("ready", || async { feed.text().contains("event: ready") }, |ready| *ready).await;
    assert!(heard(&feed.text()).is_empty(), "nothing changed yet: {}", feed.text());

    // Another device's chat is announced without its title or id.
    let created = client
        .post(
            &format!("{API}/chats"),
            &desktop.credential,
            "hints-create-chat-01",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();
    wait_until("chats hint", || async { heard(&feed.text()) }, |domains| domains.iter().any(|d| d == "chats")).await;
    assert!(!feed.text().contains(&chat_id), "{}", feed.text());

    assert!(host.revoke_device(&phone.device.id).await.unwrap());
    wait_until("revoked feed closes", || async { feed.is_closed() }, |closed| *closed).await;
    assert_eq!(client.get(&format!("{API}/inbox/events"), &phone.credential, &[]).await.status, 403);
    host.stop().await;
}
