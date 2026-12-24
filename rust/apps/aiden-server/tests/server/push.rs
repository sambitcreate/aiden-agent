//! rust-only: phone alerts (`/device/push*`, contract revision 76) of the host over the desktop profile.

use std::sync::Arc;

use aiden_fake_provider::FakeProvider;
use aiden_json::{Value, json};
use aiden_remote_server::server::BindMode;
use aiden_server::host::{Host, HostOptions};

use crate::client::Client;
use crate::push_relay::{Relay, registration};
use crate::revocation::pair_device;
use crate::support::{FakeProbe, Profile, Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

/// A new chat's first turn, by `credential`'s phone, run to its end.
async fn finish_a_run(served: &Served, credential: &str, key: &str) {
    let chat = json!({ "workspaceId": WORKSPACE_ID });
    let created = served.client.post(&format!("{API}/chats"), credential, &format!("chat-{key}"), &chat).await;
    assert_eq!(created.status, 201);
    let turns = format!("{API}/chats/{}/turns", text(&created.json(), "id"));
    let turn = served.client.post(&turns, credential, &format!("turn-{key}"), &json!({ "text": "Hello there" })).await;
    assert_eq!(turn.status, 202);
    let events = format!("{API}/streams/{}/events", text(&turn.json(), "streamId"));
    served.client.sse_until(&events, credential, |seen| seen.contains("\"done\"")).await;
}

async fn register(client: &Client, credential: &str, token: &str) {
    let accepts = json!({ "accepts": ["push:alerts", "runs:observe"] });
    let accepted =
        client.post(&format!("{API}/device/capabilities"), credential, "accept-alerts-00001", &accepts).await;
    assert_eq!(accepted.status, 200, "{}", String::from_utf8_lossy(&accepted.decoded()));
    let authorization = format!("Bearer {credential}");
    let headers = [
        ("authorization", authorization.as_str()),
        ("aiden-protocol-version", "1"),
        ("content-type", "application/json"),
        ("idempotency-key", "register-alerts-0001"),
    ];
    let body = aiden_json::to_string(&registration(token));
    let registered = client.send("PUT", &format!("{API}/device/push"), &headers, Some(body.as_bytes())).await;
    assert_eq!(registered.status, 200, "{}", String::from_utf8_lossy(&registered.decoded()));
    assert_eq!(registered.json().get("enabled"), Some(&Value::Bool(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_phone_hears_a_finished_run_until_it_is_revoked() {
    let provider = FakeProvider::start().unwrap();
    let profile = Profile::new(&provider.base_url());
    let relay = Arc::new(Relay::default());
    let options = profile.options(Arc::new(FakeProbe { alive: Vec::new() }), true);
    let host = Host::open(HostOptions { push_sender: relay.clone(), ..options }).await.unwrap();
    let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
    let client = Client::new(&host.tls.ca_certificate, running.local_addr);
    let mut served = Served { provider, profile, host, running: Some(running), client };
    let (phone, credential) = pair_device(&served, "Alerted iPhone").await;
    let (_other, other) = pair_device(&served, "Other iPhone").await;
    let (token, other_token) = ("a".repeat(64), "b".repeat(64));
    register(&served.client, &credential, &token).await;

    finish_a_run(&served, &other, "heard-000000001").await;
    assert_eq!(relay.next(1).await.len(), 1, "one alert, and none for starting or registering");

    // The other phone's alert shows that this run was told before the host stops.
    register(&served.client, &other, &other_token).await;
    assert!(served.host.revoke_device(&phone).await.unwrap());
    finish_a_run(&served, &other, "heard-by-other-1").await;
    assert_eq!(relay.next(1).await.len(), 1, "a revoked phone hears nothing");
    served.stop().await;
    assert!(relay.next(0).await.is_empty(), "stopping sends nothing");
    assert_eq!(*relay.tokens.lock().unwrap(), [token, other_token]);
}
