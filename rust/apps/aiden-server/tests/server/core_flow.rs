//! (a) The phone core loop in iOS order over real TLS, against the fake provider, with every
//! body checked against its contract DTO; (d) the same loop leaves only allowed writes behind,
//! and each changed file reads back through its loader.

use std::time::Duration;

use aiden_fake_provider::{E2E_ASSISTANT_RESPONSE, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_remote_proto::dto;
use aiden_server::guard::{ProfileSnapshot, disallowed_writes};

use crate::client::{Client, Response};
use crate::support::{Served, WORKSPACE_ID, shape, text};

const API: &str = "/api/aiden/v1";

pub fn ok(response: &Response, status: u16, label: &str) -> Value {
    assert_eq!(response.status, status, "{label}: {}", String::from_utf8_lossy(&response.decoded()));
    response.json()
}

pub async fn post(client: &Client, path: &str, credential: &str, key: &str, body: &Value) -> Response {
    client.post(&format!("{API}{path}"), credential, key, body).await
}

pub async fn get(client: &Client, path: &str, credential: &str) -> Response {
    client.get(&format!("{API}{path}"), credential, &[]).await
}

/// Polls `GET /streams/{id}` until its state is one of `states`.
async fn wait_for_state(client: &Client, credential: &str, stream: &str, states: &[&str]) -> Value {
    let mut last = Value::Null;
    for _ in 0..400 {
        let status = ok(&get(client, &format!("/streams/{stream}"), credential).await, 200, "stream status");
        if states.contains(&text(&status, "state").as_str()) {
            shape::<dto::StreamStatus>(&status, "stream status");
            return status;
        }
        last = status;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("stream {stream} never reached {states:?}; last {}", aiden_json::to_string(&last));
}

/// The SSE events of a stream until its terminal event.
pub async fn events_until_end(client: &Client, credential: &str, stream: &str) -> Vec<Value> {
    let terminal = |text: &str| {
        ["\"type\":\"done\"", "\"type\":\"error\"", "\"type\":\"cancelled\""].iter().any(|t| text.contains(t))
    };
    let (status, body) = client.sse_until(&format!("{API}/streams/{stream}/events"), credential, terminal).await;
    assert_eq!(status, 200);
    body.split("\n\n")
        .filter(|chunk| chunk.starts_with("id: "))
        .filter_map(|chunk| chunk.lines().find_map(|l| l.strip_prefix("data: ")))
        .map(|data| aiden_json::parse(data).unwrap())
        .collect()
}

pub fn messages(chat: &Value) -> Vec<Value> {
    chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// Seeds one regular chat with a finished exchange (the chat a phone opens first).
pub fn seed_chat(served: &Served) -> String {
    let store = aiden_chats::store::ChatStore::new(served.profile.user_data.join("chats"), Default::default());
    let chat = store
        .create(aiden_chats::store::NewChat {
            workspace_id: Some(WORKSPACE_ID.to_owned()),
            provider_id: Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID.to_owned()),
            model: Some(aiden_fake_provider::E2E_MODEL_ID.to_owned()),
            ..Default::default()
        })
        .unwrap();
    let id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    for (role, content, at) in [
        ("user", "What is Aiden?", 1_767_225_600_000.0),
        ("assistant", "A helper on your computer.", 1_767_225_601_000.0),
    ] {
        let message =
            json!({"id": format!("message-seed-{role}").as_str(), "role": role, "content": content, "createdAt": at});
        let meta = aiden_chats::store::AppendMeta { auto_title: false, ..Default::default() };
        store.append_message(&id, &message, meta).unwrap();
    }
    id
}

/// Steps 1–9 of the iOS core loop. Returns the paired credential.
pub async fn run_core_loop(served: &Served) -> String {
    let client = &served.client;
    let seeded = seed_chat(served);

    // 1. health
    let health = ok(&client.send("GET", &format!("{API}/health"), &[], None).await, 200, "health");
    shape::<dto::Health>(&health, "health");

    // 2. manual setup-code exchange
    let (_session, _qr, code) = served.host.begin_pairing(served.port()).unwrap();
    let sealed = client
        .send("POST", &format!("{API}/pairing/manual-bootstrap"), &[("content-type", "application/json")], Some(b"{}"))
        .await;
    let sealed = ok(&sealed, 200, "manual bootstrap");
    assert!(sealed.get("secret").is_none() && sealed.get("manualCode").is_none());
    let sealed: aiden_remote_crypto::ManualPairingBootstrap =
        serde_json::from_str(&aiden_json::to_string(&sealed)).unwrap();
    let opened = aiden_remote_crypto::open_manual_pairing_bootstrap(&sealed, &code).unwrap();
    let qr = aiden_json::parse(std::str::from_utf8(&opened).unwrap()).unwrap();
    assert_eq!(text(&qr, "kind"), "aiden-pairing-v1");
    let bootstrap = qr.get("bootstrap").unwrap();
    shape::<dto::PairingBootstrap>(bootstrap, "pairing bootstrap");
    assert_eq!(text(bootstrap, "serverSpkiSha256"), served.host.tls.server_spki_sha256);
    let exchange = json!({
        "secret": text(bootstrap, "secret").as_str(),
        "deviceName": "Sambit’s iPhone",
        "deviceType": "iphone",
        "clientVersion": "1.0",
    });
    let body = aiden_json::to_string(&exchange);
    let paired = client
        .send(
            "POST",
            &format!("{API}/pairing/exchange"),
            &[("content-type", "application/json")],
            Some(body.as_bytes()),
        )
        .await;
    let paired = ok(&paired, 200, "pairing exchange");
    shape::<dto::PairingExchangeResponse>(&paired, "pairing exchange");
    let credential = text(&paired, "credential");
    assert!(served.host.pairing.status().and_then(|s| s.device_id).is_some());

    // 3. concurrent /server and /workspaces
    let (server, workspaces) =
        tokio::join!(get(client, "/server", &credential), get(client, "/workspaces", &credential));
    let server = ok(&server, 200, "server");
    shape::<dto::ServerInfo>(&server, "server");
    assert_eq!(
        server.get("host"),
        Some(&json!({"platform": if cfg!(target_os = "macos") { "darwin" } else { "linux" }, "kind": "server"}))
    );
    let workspaces = ok(&workspaces, 200, "workspaces");
    shape::<dto::WorkspaceList>(&workspaces, "workspaces");
    assert!(
        !aiden_json::to_string(&workspaces).contains(served.profile.workspace.to_string_lossy().as_ref()),
        "no folder path leaks"
    );

    // 4. home: chat summaries, models and usage in parallel
    let (summaries, models, usage) = tokio::join!(
        get(client, "/chat-summaries?limit=100", &credential),
        get(client, "/models", &credential),
        get(client, "/usage?range=30d", &credential),
    );
    let summaries = ok(&summaries, 200, "chat summaries");
    shape::<dto::ChatSummaryPage>(&summaries, "chat summaries");
    assert!(aiden_json::to_string(&summaries).contains(&seeded));
    let models = ok(&models, 200, "models");
    shape::<dto::ModelsResponse>(&models, "models");
    assert_eq!(text(models.get("defaults").unwrap(), "modelId"), aiden_fake_provider::E2E_MODEL_ID);
    let usage = ok(&usage, 200, "usage");
    shape::<dto::UsageSummary>(&usage, "usage");

    // 5. read a chat and its messages window
    let chat = ok(&get(client, &format!("/chats/{seeded}"), &credential).await, 200, "chat");
    dto::parse_chat_projection(&chat).unwrap();
    crate::support::assert_no_nulls(&chat, "chat");
    assert_eq!(messages(&chat).len(), 2);
    let window = ok(&get(client, &format!("/chats/{seeded}/messages?limit=1"), &credential).await, 200, "window");
    shape::<dto::ChatMessagesWindow>(&window, "messages window");
    assert_eq!(window.get("hasOlder"), Some(&Value::Bool(true)));

    // 6. create a chat (the new-chat sheet reads its workspace first)
    let workspace = ok(&get(client, &format!("/workspaces/{WORKSPACE_ID}"), &credential).await, 200, "workspace");
    shape::<dto::Workspace>(&workspace, "workspace");
    let created = ok(
        &post(client, "/chats", &credential, "chat-create-key-000001", &json!({"workspaceId": WORKSPACE_ID})).await,
        201,
        "create chat",
    );
    dto::parse_chat_projection(&created).unwrap();
    let chat_id = text(&created, "id");

    // 7. a turn streamed to its end
    let turn = ok(
        &post(
            client,
            &format!("/chats/{chat_id}/turns"),
            &credential,
            "turn-start-key-0000001",
            &json!({"text": "Hello there"}),
        )
        .await,
        202,
        "turn",
    );
    shape::<dto::TurnStartResponse>(&turn, "turn start");
    let stream = text(&turn, "streamId");
    let events = events_until_end(client, &credential, &stream).await;
    assert_eq!(text(events.last().unwrap(), "type"), "done", "{events:?}");
    let reply = ok(&get(client, &format!("/chats/{chat_id}"), &credential).await, 200, "chat after turn");
    let texts: Vec<String> = messages(&reply).iter().map(|m| text(m, "text")).collect();
    assert_eq!(texts, vec!["Hello there".to_owned(), E2E_ASSISTANT_RESPONSE.to_owned()], "one reply, no duplicates");
    wait_for_state(client, &credential, &stream, &["done"]).await;

    // 8. a tool call approved from the phone
    let mut arguments = Object::new();
    arguments.insert("path", "note.txt".into());
    arguments.insert("content", "Written from the phone.".into());
    served
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Write the phone note".to_owned(),
            calls: vec![ScriptedCall { name: "write_file".to_owned(), arguments }],
            final_text: "The note is written.".to_owned(),
        })
        .unwrap();
    let turn = ok(
        &post(
            client,
            &format!("/chats/{chat_id}/turns"),
            &credential,
            "turn-start-key-0000002",
            &json!({"text": "Write the phone note"}),
        )
        .await,
        202,
        "tool turn",
    );
    let stream = text(&turn, "streamId");
    wait_for_state(client, &credential, &stream, &["waiting_for_approval"]).await;
    let snapshot =
        ok(&get(client, &format!("/streams/{stream}/approval"), &credential).await, 200, "approval snapshot");
    shape::<dto::StreamApprovalSnapshot>(&snapshot, "approval snapshot");
    let approval = snapshot.get("approval").unwrap();
    assert_eq!(text(approval, "toolName"), "write_file");
    let approval_id = text(approval, "approvalId");
    let answered = ok(
        &post(
            client,
            &format!("/approvals/{approval_id}/respond"),
            &credential,
            "approval-key-00000001",
            &json!({"decision": "allow"}),
        )
        .await,
        200,
        "approval respond",
    );
    shape::<dto::ApprovalRespondResponse>(&answered, "approval respond");
    let events = events_until_end(client, &credential, &stream).await;
    assert_eq!(text(events.last().unwrap(), "type"), "done", "{events:?}");
    assert_eq!(std::fs::read_to_string(served.profile.workspace.join("note.txt")).unwrap(), "Written from the phone.");

    // 9. cancel a running turn
    let controller = served.provider.enqueue_streamed_reply("Keep talking").unwrap();
    controller.push("Still going");
    let turn = ok(
        &post(
            client,
            &format!("/chats/{chat_id}/turns"),
            &credential,
            "turn-start-key-0000003",
            &json!({"text": "Keep talking"}),
        )
        .await,
        202,
        "cancel turn",
    );
    let stream = text(&turn, "streamId");
    wait_for_state(client, &credential, &stream, &["running"]).await;
    let cancelled =
        post(client, &format!("/streams/{stream}/cancel"), &credential, "cancel-stream-key-0001", &json!({})).await;
    let cancelled = ok(&cancelled, 202, "cancel");
    shape::<dto::StreamStatus>(&cancelled, "cancel");
    wait_for_state(client, &credential, &stream, &["cancelled"]).await;
    credential
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_phone_core_loop_runs_over_tls_in_ios_order() {
    let mut served = Served::start().await;
    run_core_loop(&served).await;
    served.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serving_the_core_loop_writes_only_what_the_server_allowlist_permits() {
    let mut served = Served::start().await;
    let (user_data, config_dir) = (served.profile.user_data.clone(), served.profile.config_dir.clone());
    // The seed chat is the test's own write; snapshot after it.
    let before = ProfileSnapshot::take(&user_data, &config_dir);
    let credential = run_core_loop(&served).await;
    served.stop().await;
    let after = ProfileSnapshot::take(&user_data, &config_dir);
    let changed = after.changed_since(&before);
    assert!(!changed.is_empty(), "the loop saved chats and the state document");
    assert_eq!(disallowed_writes(&changed, &user_data, &config_dir), Vec::<std::path::PathBuf>::new());

    // Every changed file reads back through its loader: JSON files parse, the state document
    // passes Electron's parser, chats reload, and the identity keeps its pin.
    for path in &changed {
        if path.extension().is_some_and(|e| e == "json") {
            let text = std::fs::read_to_string(path).unwrap();
            let value = aiden_json::parse(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()));
            if path.file_name().is_some_and(|n| n == aiden_remote_host::state::STATE_FILE) {
                let document = aiden_remote_host::state::parse_state_document(&value, None).unwrap();
                assert_eq!(document.devices.len(), 1, "the paired phone is stored");
            }
        }
    }
    let pin = served.host.tls.server_spki_sha256.clone();
    let chats = served.host.chats.list(None).unwrap();
    drop(served.host);
    let reopened = Served::start_with(served.provider, served.profile, true).await;
    assert_eq!(reopened.host.tls.server_spki_sha256, pin, "the identity reloads with the same pin");
    assert_eq!(reopened.host.chats.list(None).unwrap(), chats, "chats reload unchanged");
    let server = reopened.client.get(&format!("{API}/server"), &credential, &[]).await;
    assert_eq!(server.status, 200, "the paired device survives a reopen");
}

/// `POST /chats/{chat}/fork` after the seeded assistant reply.
async fn fork_request(client: &Client, credential: &str, chat: &str, revision: &str, key: &str) -> Response {
    let cut = json!({"messageId": "message-seed-assistant", "position": "after"});
    fork_at(client, credential, chat, revision, key, &cut).await
}

/// `POST /chats/{chat}/fork` at `cut`.
pub async fn fork_at(
    client: &Client,
    credential: &str,
    chat: &str,
    revision: &str,
    key: &str,
    cut: &Value,
) -> Response {
    let auth = format!("Bearer {credential}");
    let body = aiden_json::to_string(cut);
    client
        .send(
            "POST",
            &format!("{API}/chats/{chat}/fork"),
            &[
                ("authorization", auth.as_str()),
                ("aiden-protocol-version", "1"),
                ("content-type", "application/json"),
                ("if-match", revision),
                ("idempotency-key", key),
            ],
            Some(body.as_bytes()),
        )
        .await
}

/// The server host wires chat forks (`chat-fork-v1`, `createCliChatForks`): a phone forks a
/// seeded chat after its reply, the copy carries the visible history and lineage, and a stale
/// revision copies nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_forks_a_chat_through_the_server_host() {
    let mut served = Served::start().await;
    let seeded = seed_chat(&served);
    let (_device, credential) = crate::revocation::pair_device(&served, "Fork iPhone").await;
    let client = &served.client;
    let server = ok(&get(client, "/server", &credential).await, 200, "server");
    let features: Vec<&str> =
        server.get("features").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.contains(&"chat-fork-v1"), "{features:?}");
    assert!(!features.contains(&"chat-fork-summary-v1"), "this host does not summarize forks");

    let chat = ok(&get(client, &format!("/chats/{seeded}"), &credential).await, 200, "chat");
    let revision = text(&chat, "revision");
    let stale = fork_request(client, &credential, &seeded, "rev_stale", "fork-stale-key-000001").await;
    assert_eq!(stale.status, 409, "{}", String::from_utf8_lossy(&stale.decoded()));
    let before = ok(&get(client, "/chats", &credential).await, 200, "chats");

    let forked = ok(&fork_request(client, &credential, &seeded, &revision, "fork-server-key-00001").await, 201, "fork");
    let copy = forked.get("chat").unwrap();
    let copy_id = text(copy, "id");
    assert_ne!(copy_id, seeded);
    assert_eq!(copy.get("forkedFrom").and_then(|f| f.get("chatId")).and_then(Value::as_str), Some(seeded.as_str()));
    assert_eq!(
        copy.get("forkedFrom").and_then(|f| f.get("messageId")).and_then(Value::as_str),
        Some("message-seed-assistant")
    );
    let read = ok(&get(client, &format!("/chats/{copy_id}"), &credential).await, 200, "forked chat");
    let contents: Vec<String> = messages(&read).iter().map(|m| text(m, "text")).collect();
    assert_eq!(contents, ["What is Aiden?", "A helper on your computer."]);
    let after = ok(&get(client, "/chats", &credential).await, 200, "chats");
    let count = |list: &Value| list.get("chats").and_then(Value::as_array).map_or(0, Vec::len);
    assert_eq!(count(&after), count(&before) + 1, "the stale request copied nothing; the fork added one chat");
    served.stop().await;
}
