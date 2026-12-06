//! App-level tests for server `GET /usage` recording and `GET /models` catalog budget.

use std::sync::Arc;

use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_profile::HostProbe;
use aiden_remote_proto::dto;
use aiden_remote_server::server::BindMode;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::client::Client;
use crate::support::{FakeProbe, Profile, WORKSPACE_ID, shape, text};

const API: &str = "/api/aiden/v1";

/// The chat's Pi v4 journal under `rust-runs/pi-compaction-sessions/` (header id match).
fn pi_journal_for(user_data: &std::path::Path, chat_id: &str) -> Option<std::path::PathBuf> {
    let mut dirs = vec![user_data.join("rust-runs").join("pi-compaction-sessions")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|extension| extension == "jsonl") {
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                let header = text.lines().next().and_then(|line| aiden_json::parse(line).ok());
                if header.as_ref().and_then(|header| header.get("id")).and_then(Value::as_str) == Some(chat_id) {
                    return Some(path);
                }
            }
        }
    }
    None
}

async fn start_metered_openai_provider() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");
    let handle = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = [0u8; 8192];
        let mut read_buf = Vec::new();
        loop {
            let Ok(n) = stream.read(&mut buf).await else {
                return;
            };
            if n == 0 {
                break;
            }
            read_buf.extend_from_slice(&buf[..n]);
            if read_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let body = format!(
            concat!(
                "data: {{\"id\":\"chatcmpl-usage-1\",\"object\":\"chat.completion.chunk\",\"created\":1767225600,\"model\":\"{m}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"hello usage\"}},\"finish_reason\":null}}]}}\n\n",
                "data: {{\"id\":\"chatcmpl-usage-1\",\"object\":\"chat.completion.chunk\",\"created\":1767225600,\"model\":\"{m}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}}}\n\n",
                "data: [DONE]\n\n"
            ),
            m = E2E_MODEL_ID,
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    });
    (base_url, handle)
}

async fn pair(host: &aiden_server::host::Host, client: &Client, port: u16) -> String {
    let (_session, _qr, code) = host.begin_pairing(port).unwrap();
    let sealed = client
        .send("POST", &format!("{API}/pairing/manual-bootstrap"), &[("content-type", "application/json")], Some(b"{}"))
        .await;
    assert_eq!(sealed.status, 200);
    let sealed: aiden_remote_crypto::ManualPairingBootstrap =
        serde_json::from_str(&aiden_json::to_string(&sealed.json())).unwrap();
    let opened = aiden_remote_crypto::open_manual_pairing_bootstrap(&sealed, &code).unwrap();
    let qr = aiden_json::parse(std::str::from_utf8(&opened).unwrap()).unwrap();
    let secret = text(qr.get("bootstrap").unwrap(), "secret");
    let body = aiden_json::to_string(&json!({
        "secret": secret.as_str(),
        "deviceName": "Usage iPhone",
        "deviceType": "iphone",
        "clientVersion": "1.0",
    }));
    let paired = client
        .send(
            "POST",
            &format!("{API}/pairing/exchange"),
            &[("content-type", "application/json")],
            Some(body.as_bytes()),
        )
        .await;
    assert_eq!(paired.status, 200, "{}", String::from_utf8_lossy(&paired.decoded()));
    text(&paired.json(), "credential")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_server_turn_records_usage_and_serves_it_from_get_usage() {
    let (base_url, provider_task) = start_metered_openai_provider().await;
    let profile = Profile::new(&base_url);
    let probe: Arc<dyn HostProbe> = Arc::new(FakeProbe { alive: Vec::new() });
    let host = profile.open(probe, true).await.unwrap();
    let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
    let port = running.local_addr.port();
    let client = Client::new(&host.tls.ca_certificate, running.local_addr);
    let cred = pair(&host, &client, port).await;
    assert_eq!(host.effects.startup_sweeps(), 1, "EffectStore initialized at Host::open");

    let created = client
        .post(&format!("{API}/chats"), &cred, "usage-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201, "{}", String::from_utf8_lossy(&created.decoded()));
    let chat_id = text(&created.json(), "id");

    let turn = client
        .post(
            &format!("{API}/chats/{chat_id}/turns"),
            &cred,
            "usage-turn-create-0001",
            &json!({"text": "Count tokens"}),
        )
        .await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream_id = text(&turn.json(), "streamId");

    let (sse_status, sse_body) = client
        .sse_until(&format!("{API}/streams/{stream_id}/events"), &cred, |t| t.contains("\"type\":\"done\""))
        .await;
    assert_eq!(sse_status, 200, "{sse_body}");

    let usage_resp = client.get(&format!("{API}/usage?range=30d"), &cred, &[]).await;
    assert_eq!(usage_resp.status, 200, "{}", String::from_utf8_lossy(&usage_resp.decoded()));
    let usage = usage_resp.json();
    shape::<dto::UsageSummary>(&usage, "usage summary");
    let totals = usage.get("totals").expect("totals");
    assert_eq!(totals.get("requests").and_then(Value::as_f64), Some(1.0));
    assert_eq!(totals.get("completedRequests").and_then(Value::as_f64), Some(1.0));
    assert_eq!(totals.get("reportedTokenRequests").and_then(Value::as_f64), Some(1.0));
    let tokens = totals.get("tokens").expect("tokens");
    assert_eq!(tokens.get("input").and_then(Value::as_f64), Some(11.0));
    assert_eq!(tokens.get("output").and_then(Value::as_f64), Some(7.0));
    assert_eq!(tokens.get("total").and_then(Value::as_f64), Some(18.0));
    let models = usage.get("models").and_then(Value::as_array).expect("models");
    assert_eq!(models.len(), 1);
    assert_eq!(text(&models[0], "providerId"), LM_STUDIO_PROVIDER_ID);
    assert_eq!(text(&models[0], "providerLabel"), "LM Studio (local)");
    assert_eq!(text(&models[0], "modelId"), E2E_MODEL_ID);
    assert_eq!(models[0].get("local").and_then(Value::as_bool), Some(true));
    let journal = pi_journal_for(&profile.user_data, &chat_id);
    assert!(
        journal.is_some(),
        "chat journal persisted as a Pi v4 JSONL journal under rust-runs/pi-compaction-sessions/"
    );
    // Both visible messages (the phone's prompt and the saved reply) carry their
    // `aiden.chat-message.v1` marker, so `syncChatMessagesToPiSession` never re-appends them.
    let chat = client.get(&format!("{API}/chats/{chat_id}"), &cred, &[]).await.json();
    let visible: Vec<(String, String)> = chat
        .get("messages")
        .and_then(Value::as_array)
        .expect("messages")
        .iter()
        .map(|message| (text(message, "role"), text(message, "id")))
        .collect();
    assert_eq!(visible.iter().map(|(role, _)| role.as_str()).collect::<Vec<_>>(), ["user", "assistant"]);
    let journal_text = std::fs::read_to_string(journal.unwrap()).unwrap();
    for (role, id) in &visible {
        let marker = aiden_json::to_string(&json!({"chatMessageId": id.as_str()}));
        assert!(
            journal_text.contains("aiden.chat-message.v1") && journal_text.contains(&marker),
            "the {role} message {id} has its chat-message marker in the journal"
        );
    }
    assert!(!profile.user_data.join(format!("rust-runs/{chat_id}.json")).exists(), "no v0.1 journal is written");

    host.stop(running, std::time::Duration::from_secs(5)).await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn get_models_enforces_the_900_kib_catalog_byte_budget() {
    let profile = Profile::new("http://127.0.0.1:1/v1");
    let padded: Vec<Value> =
        (0..4_500).map(|i| Value::from(format!("model-{i:04}-{}", "x".repeat(200)).as_str())).collect();
    std::fs::write(
        profile.config_dir.join("config.json"),
        format!(
            "{}\n",
            aiden_json::to_string(&json!({
                "providers": [{
                    "id": LM_STUDIO_PROVIDER_ID,
                    "kind": "openai",
                    "label": "Oversized Local",
                    "baseUrl": "http://127.0.0.1:1/v1",
                    "needsKey": false,
                    "deployment": "local",
                    "isPreset": false,
                    "isBuiltin": false,
                }],
                "providerIdAliases": {},
                "mcpServers": [],
                "skills": [],
            }))
        ),
    )
    .unwrap();
    // Discovered models live in this machine's cache, never in the portable intent.
    std::fs::write(
        profile.user_data.join("provider-model-cache.json"),
        aiden_json::to_string(&json!({ "byProvider": { LM_STUDIO_PROVIDER_ID: { "models": Value::Array(padded) } } })),
    )
    .unwrap();
    let probe: Arc<dyn HostProbe> = Arc::new(FakeProbe { alive: Vec::new() });
    let host = profile.open(probe, true).await.unwrap();
    let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
    let port = running.local_addr.port();
    let client = Client::new(&host.tls.ca_certificate, running.local_addr);
    let cred = pair(&host, &client, port).await;

    let response = client.get(&format!("{API}/models"), &cred, &[]).await;
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.decoded()));
    let json_len = response.decoded().len();
    assert!(
        json_len <= aiden_providers::remote_models::MAX_REMOTE_MODEL_CATALOG_BYTES,
        "catalog exceeded MAX_REMOTE_MODEL_CATALOG_BYTES: {json_len} bytes"
    );
    let body = response.json();
    shape::<dto::ModelsResponse>(&body, "models");
    let providers = body.get("providers").and_then(Value::as_array).unwrap();
    assert_eq!(providers.len(), 1);
    let models = providers[0].get("models").and_then(Value::as_array).unwrap();
    assert!(models.len() > 1_000 && models.len() < 4_500, "unexpected model count: {}", models.len());

    host.stop(running, std::time::Duration::from_secs(5)).await;
}
