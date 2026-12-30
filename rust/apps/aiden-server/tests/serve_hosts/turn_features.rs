//! What a turn a paired phone starts does with its choices, and what the phone sees of it.

use aiden_core::EnvSnapshot;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;

use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, enqueue_listing_then_text, fake_provider, issue_input,
    parse_sse_frames, start_host, wait_until, write_json,
};

/// rust-only: the level a phone chose reaches the model (`daemon-chats.ts:1256`), and each step
/// reaches the phone while the turn runs (`daemon-chats.ts:517-519`)
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_s_turn_thinks_as_asked_and_shows_its_steps_live() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_listing_then_text(&provider, "List the files", "read_file", ".", "Listed the folder");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    fixture.add_workspace(WORKSPACE_ID, "project", &fixture.workspace, "full");
    write_json(
        &fixture.agent_dir.join("models.json"),
        &json!({ "providers": { LM_STUDIO_PROVIDER_ID: {
            "api": "openai-completions", "baseUrl": provider.base_url(), "apiKey": "local-test-key",
            "models": [{ "id": E2E_MODEL_ID, "name": "CLI Test", "reasoning": true, "contextWindow": 32000, "maxTokens": 4096 }],
        } } }),
    );
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let phone = phone.credential;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();

    let chat = json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
    let chat = client.post("/api/aiden/v1/chats", &phone, "create-thinking-0001", &chat).await.json();
    let turn = client
        .post(
            &format!("/api/aiden/v1/chats/{}/turns", text(&chat, "id")),
            &phone,
            "turn-thinking-000001",
            &json!({ "text": "List the files", "thinkingLevel": "high" }),
        )
        .await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream = format!("/api/aiden/v1/streams/{}/events", text(&turn.json(), "streamId"));
    let feed = client.open_sse(&stream, &phone).await;
    let frames = wait_until(
        "the end of the turn",
        || async { parse_sse_frames(&feed.text()) },
        |frames| frames.iter().any(|frame| text(frame, "type") == "done"),
    )
    .await;

    let sent: Vec<Value> =
        provider.requests().into_iter().map(|r| r.body).filter(|body| body.get("messages").is_some()).collect();
    let efforts: Vec<String> = sent.iter().map(|body| text(body, "reasoning_effort")).collect();
    assert_eq!(efforts, ["high", "high"]);

    let steps: Vec<String> = frames
        .iter()
        .take_while(|frame| text(frame, "type") != "done")
        .filter_map(|frame| frame.get("payload")?.get("timeline")?.get("steps")?.as_array()?.first().cloned())
        .map(|step| format!("{} {}", text(&step, "toolName"), text(&step, "status")))
        .collect();
    assert_eq!(steps.first().map(String::as_str), Some("read_file pending"), "{frames:?}");
    assert!(steps.iter().any(|step| step == "read_file completed"), "{steps:?}");
    host.stop().await;
}
