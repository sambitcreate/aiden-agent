//! rust-only: the `aiden serve` wiring of phone alerts (`/device/push*`, contract revision 76), which
//! main keeps in `packages/cli/src/remote.ts` without a test.

use std::sync::Arc;

use aiden_core::EnvSnapshot;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;

use crate::client::Client;
use crate::push_relay::{Relay, registration};
use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, fake_provider, issue_input, start_host, start_host_alerting,
    wait_until,
};

const API: &str = "/api/aiden/v1";

async fn register(client: &Client, credential: &str) -> (u16, Value) {
    let accepts = json!({ "accepts": ["push:alerts", "runs:observe"] });
    client.post(&format!("{API}/device/capabilities"), credential, "accept-alerts-00001", &accepts).await;
    let authorization = format!("Bearer {credential}");
    let headers = [
        ("authorization", authorization.as_str()),
        ("aiden-protocol-version", "1"),
        ("content-type", "application/json"),
        ("idempotency-key", "register-alerts-0001"),
    ];
    let body = aiden_json::to_string(&registration());
    let answer = client.send("PUT", &format!("{API}/device/push"), &headers, Some(body.as_bytes())).await;
    (answer.status, answer.json())
}

/// A new chat's first turn, run to its end.
async fn finish_a_run(client: &Client, credential: &str, key: &str) {
    let chat = json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
    let created = client.post(&format!("{API}/chats"), credential, &format!("chat-{key}"), &chat).await;
    assert_eq!(created.status, 201);
    let chat = format!("{API}/chats/{}", created.json().get("id").and_then(Value::as_str).unwrap());
    let hello = json!({ "text": "Hello there" });
    assert_eq!(client.post(&format!("{chat}/turns"), credential, &format!("turn-{key}"), &hello).await.status, 202);
    let messages = async || {
        let read = client.get(&chat, credential, &[]).await.json();
        read.get("messages").and_then(Value::as_array).map_or(0, Vec::len)
    };
    wait_until("the reply", messages, |count| *count == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_phone_hears_a_finished_run_until_it_is_revoked() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let relay = Arc::new(Relay::default());
    let (host, client) = start_host_alerting(&fixture, false, EnvSnapshot::default(), Some(relay.clone())).await;
    let client = client.unwrap();
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let desktop = host.registry().issue_device(issue_input("Mac", DeviceType::Mac, "test")).await.unwrap();
    assert_eq!(register(&client, &desktop.credential).await.0, 403, "alerts are for phones");
    let (status, body) = register(&client, &phone.credential).await;
    assert_eq!((status, body.get("enabled")), (200, Some(&Value::Bool(true))), "{body:?}");

    finish_a_run(&client, &desktop.credential, "heard-000000001").await;
    assert_eq!(relay.next(1).await.len(), 1, "one alert, and none for starting or registering");

    assert!(host.revoke_device(&phone.device.id).await.unwrap());
    finish_a_run(&client, &desktop.credential, "unheard-0000001").await;
    host.stop().await;
    assert!(relay.next(0).await.is_empty(), "a revoked phone hears nothing");
}

/// The built-in relay has no address, so a server that is only started offers no alerts.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_a_relay_refuses_a_registration() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    let env = EnvSnapshot::from_pairs([("AIDEN_PUSH_RELAY_TOKEN", "unused")]);
    let (host, client) = start_host(&fixture, false, env).await;
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    assert_ne!(register(&client.unwrap(), &phone.credential).await.0, 200);
    host.stop().await;
}
